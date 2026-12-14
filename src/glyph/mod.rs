//! Glyph engine: picks a glyph and colours for every cell of a frame.
//! Suggested files: atlas.rs, features.rs, matcher.rs, stabiliser.rs (declare them here).
use crate::types::*;
use rayon::prelude::*;

mod atlas;
mod features;
mod matcher;
mod stabiliser;
pub use atlas::GlyphAtlas;
use stabiliser::CellState;

/// Number of shape samples per cell (2 columns x 3 rows of area-averaged luma, 0..1).
pub const FEAT_DIM: usize = 6;
pub type Feat = [f32; FEAT_DIM];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Nearest glyph by FEAT_DIM-vector distance (structure matching).
    Shape,
    /// Baseline: glyph chosen from mean cell luma only, on a brightness-sorted ramp.
    Brightness,
}

#[derive(Clone, Copy, Debug)]
pub struct StabiliserCfg {
    /// Keep the previous glyph unless best_err < prev_glyph_err * (1 - margin). Default 0.2.
    pub margin: f32,
    /// EMA weight of the new feature vector, 0..1 (1 = no smoothing). Default 0.5.
    pub ema: f32,
    /// Scene cut when mean abs luma diff of the cell means (0..1) exceeds this. Default 0.10.
    pub cut_threshold: f32,
    /// Cell bypasses hysteresis if its raw vector moved more than this (L2). Default 0.35.
    pub motion_bypass: f32,
}
impl Default for StabiliserCfg {
    fn default() -> Self {
        StabiliserCfg { margin: 0.2, ema: 0.5, cut_threshold: 0.10, motion_bypass: 0.35 }
    }
}

/// Engine options. `fixed_fg()` gives the plain one-colour, fixed-grid look.
#[derive(Clone, Copy, Debug)]
pub struct EngineOpts {
    pub colors: ColorMode,
    pub detail: Detail,
    /// Split when the cell's detail score (e.g. best whole-glyph match error, or sub-block variance)
    /// exceeds `split_on`; merge back only when below `split_off` (< split_on): hysteresis. Tune.
    pub split_on: f32,
    pub split_off: f32,
}
impl EngineOpts {
    pub fn fixed_fg() -> Self {
        EngineOpts { colors: ColorMode::Fg, detail: Detail::Fixed, split_on: 0.0, split_off: 0.0 }
    }
    /// CLI defaults: FgBg + Adaptive.
    pub fn default_s2() -> Self {
        EngineOpts { colors: ColorMode::FgBg, detail: Detail::Adaptive, split_on: 0.07, split_off: 0.045 }
    }
}

/// Weight of the new cell colour in the colour EMA (mild: noise averages out, motion is bypassed).
const COLOR_EMA: f32 = 0.4;
/// Scene cut also when this share of cells moved past `motion_bypass`.
/// shortcut: fixed fraction (not in StabiliserCfg), upgrade if real clips mis-fire.
const CUT_MOVED_SHARE: f32 = 0.4;

/// Minimum |luma(fg) - luma(bg)| (0..1) in cells with visible ink; the bright side is lifted to at least
/// LEGIBLE_FLOOR first. shortcut: polarity follows the source (bright side stays bright), upgrade if it flickers.
const LEGIBLE_CONTRAST: f32 = 0.46;
const LEGIBLE_FLOOR: f32 = 0.62;
/// Contrast for low-structure cells drawn with quiet glyphs (. : - = +): a texture, not a wall of letters.
const QUIET_CONTRAST: f32 = 0.18;
/// Glyphs with mean ink below this (space, '.', '`') are "flat": left as a low-contrast fill.
pub const FLAT_INK: f32 = 0.05;

fn luma(c: [f32; 3]) -> f32 {
    (0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]) / 255.0
}

#[derive(Clone, Copy, Default)]
struct Col {
    fg: [f32; 3],
    bg: [f32; 3],
}
impl Col {
    fn smooth(&mut self, new: Col, ema: bool) {
        if !ema {
            *self = new;
            return;
        }
        for k in 0..3 {
            self.fg[k] += COLOR_EMA * (new.fg[k] - self.fg[k]);
            self.bg[k] += COLOR_EMA * (new.bg[k] - self.bg[k]);
        }
    }
    /// `legible`: enforce LEGIBLE_CONTRAST between fg and bg luma (hue kept) so the glyph stands out.
    fn out(&self, boost: f32, contrast: f32) -> ([u8; 3], [u8; 3]) {
        let q = |v: [f32; 3], b: f32| v.map(|x| (x * b).min(255.0).round() as u8);
        if contrast <= 0.0 {
            return (q(self.fg, boost), q(self.bg, 1.0));
        }
        let floor = if contrast >= LEGIBLE_CONTRAST { LEGIBLE_FLOOR } else { 0.0 };
        let (fg_bright, hi, lo) = if luma(self.fg) >= luma(self.bg) { (true, self.fg, self.bg) } else { (false, self.bg, self.fg) };
        // Brighten the bright side (up to channel clip), then dim the dark side to leave the contrast gap.
        let lh = luma(hi);
        let hi = if lh < 1e-3 { [floor * 255.0; 3] } else { hi.map(|v| (v * (floor / lh).max(1.0)).min(255.0)) };
        // Channel clipping (saturated hues) can leave it short: mix toward white for the rest.
        let lh = luma(hi);
        let hi = if lh < floor { let t = (floor - lh) / (1.0 - lh); hi.map(|v| v + (255.0 - v) * t) } else { hi };
        let (lh, ll) = (luma(hi), luma(lo));
        let lo = if ll > 1e-3 { lo.map(|v| v * ((lh - contrast).max(0.0) / ll).min(1.0)) } else { lo };
        let (f, b) = if fg_bright { (hi, lo) } else { (lo, hi) };
        (q(f, 1.0), q(b, 1.0))
    }
}

#[derive(Clone, Default)]
struct Slot {
    st: CellState,
    sub: [CellState; 4],
    split: bool,
    col: Col,
    subcol: [Col; 4],
}

#[derive(Default)]
struct Out {
    glyph: u16,
    fg: [u8; 3],
    bg: [u8; 3],
    split: bool,
    sg: [u16; 4],
    sfg: [[u8; 3]; 4],
    sbg: [[u8; 3]; 4],
}

/// 2x2 box downsample (even dims).
fn downsample2(f: &Frame) -> Frame {
    let mut o = Frame::new(f.w / 2, f.h / 2);
    let (w, ow) = (f.w as usize, o.w as usize);
    for (i, p) in o.data.iter_mut().enumerate() {
        let (c, x, y) = (i % 3, (i / 3) % ow, (i / 3) / ow);
        let at = |dx: usize, dy: usize| f.data[((y * 2 + dy) * w + x * 2 + dx) * 3 + c] as u32;
        *p = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
    }
    o
}

/// Glyph for one cell/sub-cell; returns (glyph, moved-past-bypass).
fn pick(atlas: &GlyphAtlas, cfg: &StabiliserCfg, mode: Mode, stab: bool, st: &mut CellState, c: &features::CellFeat, fresh: bool) -> (u16, bool) {
    let t = features::stretch(&c.raw);
    match mode {
        Mode::Brightness => (matcher::by_brightness(atlas, c.mean), false),
        Mode::Shape if stab => st.step(atlas, cfg, &t, fresh),
        Mode::Shape => (matcher::nearest_in(atlas, &t, features::is_flat(&t)).0, false),
    }
}

/// Facade used by the pipeline: features -> match -> (optional) stabilise. Stateful per video.
pub struct GlyphEngine {
    spec: GridSpec,
    mode: Mode,
    stabilize: bool,
    cfg: StabiliserCfg,
    opts: EngineOpts,
    atlas: GlyphAtlas,
    slots: Vec<Slot>,
    prev_means: Vec<f32>,
    /// Stretched vectors of the previous frame.
    last_t: Vec<Feat>,
    cut: bool,
}

impl GlyphEngine {
    /// `stabilize = false` -> stateless per frame (used by --no-stabilize and the baseline).
    pub fn new(spec: GridSpec, mode: Mode, stabilize: bool, cfg: StabiliserCfg) -> Result<Self> {
        Self::with_opts(spec, mode, stabilize, cfg, EngineOpts::fixed_fg())
    }
    /// With detail == Adaptive, process() expects a frame of spec.analysis_size_for(Adaptive);
    /// with Fixed, spec.analysis_size().
    pub fn with_opts(spec: GridSpec, mode: Mode, stabilize: bool, cfg: StabiliserCfg, opts: EngineOpts) -> Result<Self> {
        let n = (spec.cols * spec.rows) as usize;
        Ok(GlyphEngine {
            spec,
            mode,
            stabilize,
            cfg,
            opts,
            atlas: GlyphAtlas::new("")?,
            slots: vec![Slot::default(); n],
            prev_means: Vec::new(),
            last_t: vec![[0.0; FEAT_DIM]; n],
            cut: false,
        })
    }
    pub fn atlas(&self) -> &GlyphAtlas {
        &self.atlas
    }
    /// Wrong frame size -> Err. Colour: Fg = mean cell RGB (brightened for ink coverage), bg black;
    /// FgBg = mean under the ink / mean of the rest.
    pub fn process(&mut self, frame: &Frame) -> Result<CellGrid> {
        let opts = self.opts;
        let adaptive = opts.detail == Detail::Adaptive;
        let (w, h) = self.spec.analysis_size_for(opts.detail);
        if frame.w != w || frame.h != h || frame.data.len() != (w * h * 3) as usize {
            return Err(format!("frame {}x{} != analysis size {}x{}", frame.w, frame.h, w, h).into());
        }
        let half;
        let base: &Frame = if adaptive {
            half = downsample2(frame);
            &half
        } else {
            frame
        };
        let cols = self.spec.cols as usize;
        let n = cols * self.spec.rows as usize;
        let cells: Vec<features::CellFeat> = (0..n).into_par_iter().map(|i| features::cell(base, i % cols, i / cols)).collect();
        // Sub-cells TL, TR, BL, BR of every cell (adaptive only), each a full 4x8 block of the 2x frame.
        let subs: Vec<[features::CellFeat; 4]> = if adaptive {
            (0..n)
                .into_par_iter()
                .map(|i| std::array::from_fn(|k| features::cell(frame, 2 * (i % cols) + k % 2, 2 * (i / cols) + k / 2)))
                .collect()
        } else {
            Vec::new()
        };

        let means: Vec<f32> = cells.iter().map(|c| c.mean).collect();
        let ts: Vec<Feat> = cells.iter().map(|c| features::stretch(&c.raw)).collect();
        let had_prev = self.prev_means.len() == means.len();
        let luma_cut = !had_prev
            || self.prev_means.iter().zip(&means).map(|(a, b)| (a - b).abs()).sum::<f32>() / means.len() as f32
                > self.cfg.cut_threshold;
        let moved: Vec<bool> = ts
            .iter()
            .zip(&self.last_t)
            .map(|(t, l)| matcher::dist(t, l).sqrt() > self.cfg.motion_bypass)
            .collect();
        let moved_cut = had_prev && moved.iter().filter(|&&m| m).count() as f32 > CUT_MOVED_SHARE * moved.len() as f32;
        let fresh = luma_cut || moved_cut;
        self.cut = self.stabilize && had_prev && fresh;
        self.prev_means = means;
        self.last_t.copy_from_slice(&ts);

        let (atlas, cfg, mode, stab) = (&self.atlas, &self.cfg, self.mode, self.stabilize);
        let fgbg = opts.colors == ColorMode::FgBg;
        let colour = |f: &Frame, cx: usize, cy: usize, g: u16, c: &features::CellFeat| -> Col {
            if fgbg {
                let (fg, bg) = features::fgbg(f, cx, cy, atlas.cov(g));
                Col { fg, bg }
            } else {
                Col { fg: c.rgb, bg: [0.0; 3] }
            }
        };
        let boost = |g: u16| if fgbg { 1.0 } else { (0.5 / atlas.ink(g).max(0.01)).clamp(1.0, 3.0) };
        let contrast = |g: u16| {
            if !fgbg || atlas.ink(g) < FLAT_INK {
                0.0
            } else if atlas.is_quiet(g) {
                QUIET_CONTRAST
            } else {
                LEGIBLE_CONTRAST
            }
        };
        let outs: Vec<Out> = self
            .slots
            .par_iter_mut()
            .enumerate()
            .map(|(i, sl)| {
                let (cx, cy, c) = (i % cols, i / cols, &cells[i]);
                let (g, _) = pick(atlas, cfg, mode, stab, &mut sl.st, c, fresh);
                sl.col.smooth(colour(base, cx, cy, g, c), stab && !fresh && !moved[i]);
                let (fg, bg) = sl.col.out(boost(g), contrast(g));
                let mut o = Out { glyph: g, fg, bg, ..Default::default() };
                if adaptive {
                    let sm = subs[i].iter().map(|s| s.mean).sum::<f32>() / 4.0;
                    let score = subs[i].iter().map(|s| (s.mean - sm).abs()).sum::<f32>() / 4.0;
                    let was = sl.split;
                    let keep = stab && !fresh && was;
                    sl.split = if keep { score > opts.split_off } else { score > opts.split_on };
                    if sl.split {
                        let sfresh = fresh || !was;
                        for k in 0..4 {
                            let (sc, (sx, sy)) = (&subs[i][k], (2 * cx + k % 2, 2 * cy + k / 2));
                            let (gk, mv) = pick(atlas, cfg, mode, stab, &mut sl.sub[k], sc, sfresh);
                            sl.subcol[k].smooth(colour(frame, sx, sy, gk, sc), stab && !sfresh && !mv);
                            let (f, b) = sl.subcol[k].out(boost(gk), contrast(gk));
                            (o.sg[k], o.sfg[k], o.sbg[k]) = (gk, f, b);
                        }
                    }
                    o.split = sl.split;
                }
                o
            })
            .collect();

        let mut grid = CellGrid::new(self.spec.cols, self.spec.rows);
        for (i, o) in outs.iter().enumerate() {
            grid.glyph[i] = o.glyph;
            grid.fg[i] = o.fg;
            grid.bg[i] = o.bg;
            grid.split[i] = o.split;
            grid.sub_glyph[i] = o.sg;
            grid.sub_fg[i] = o.sfg;
            grid.sub_bg[i] = o.sbg;
        }
        Ok(grid)
    }
    /// True if the last process() call detected a scene cut (state was reset).
    pub fn last_was_cut(&self) -> bool {
        self.cut
    }
}
