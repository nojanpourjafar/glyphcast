//! Glyph engine: picks a glyph and colours for every cell of a frame.
//! Suggested files: atlas.rs, features.rs, matcher.rs, stabiliser.rs (declare them here).
use crate::types::*;
use crate::par::*;

mod atlas;
mod features;
mod glow;
pub use glow::bloom;
mod matcher;
mod ramp;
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

/// Look of `Mode::Shape`. Ramp (default): density ramp + directional edge glyphs. Shape: nearest glyph by 2x3 shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Ramp,
    Shape,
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
    /// Only used with `Mode::Shape`. Ramp ignores split (the 2x analysis frame still sharpens edge angles).
    pub style: Style,
    /// Bloom strength the pipeline/web applies after rendering via `bloom()` (0 = off).
    pub glow: f32,
}
impl EngineOpts {
    pub fn fixed_fg() -> Self {
        EngineOpts { colors: ColorMode::Fg, detail: Detail::Fixed, split_on: 0.0, split_off: 0.0, style: Style::Shape, glow: 0.0 }
    }
    /// CLI defaults: FgBg + Adaptive.
    pub fn default_s2() -> Self {
        EngineOpts { colors: ColorMode::FgBg, detail: Detail::Adaptive, split_on: 0.07, split_off: 0.045, style: Style::Ramp, glow: 0.5 }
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
/// Ramp + fgbg ("true colour"): background and glyph brightness relative to the cell colour.
const TRUE_BG: f32 = 0.72;
const TRUE_FG: f32 = 1.3;
const TRUE_LIFT: f32 = 45.0;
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
    ramp: ramp::RampCell,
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
    /// Smoothed auto-contrast range of the ramp style.
    tone: Option<(f32, f32)>,
    gamma: Option<f32>,
    luma: Vec<f32>,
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
            tone: None,
            gamma: None,
            luma: Vec::new(),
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
        let ramp = opts.style == Style::Ramp && self.mode == Mode::Shape;
        let subs: Vec<[features::CellFeat; 4]> = if adaptive && !ramp {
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

        if ramp {
            return Ok(self.process_ramp(frame, base, &cells, &moved, fresh));
        }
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
                if adaptive && !ramp {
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
    fn process_ramp(&mut self, frame: &Frame, _base: &Frame, cells: &[features::CellFeat], moved: &[bool], fresh: bool) -> CellGrid {
        let (cols, rows) = (self.spec.cols as usize, self.spec.rows as usize);
        let k = if self.opts.detail == Detail::Adaptive { 2 } else { 1 };
        let (cw, ch) = (k * AN_CELL_W as usize, k * AN_CELL_H as usize);
        // auto-contrast range, smoothed over time, reset on cut
        // edge-preserving smoothing, then CLAHE-like local contrast (clipped detail over a wide box) so subjects pop
        let smooth = ramp::bilateral(&cells.iter().map(|c| c.mean).collect::<Vec<_>>(), cols, rows);
        let enh = ramp::enhance(&smooth, cols, rows, (cols / 16).clamp(3, 10), 0.9, 0.22);
        let (p_lo, p_hi) = ramp::percentiles(&enh);
        let (lo, hi) = match self.tone {
            Some((l, h)) if self.stabilize && !fresh => (l + 0.2 * (p_lo - l), h + 0.2 * (p_hi - h)),
            _ => (p_lo, p_hi),
        };
        self.tone = Some((lo, hi));
        let range = (hi - lo).max(0.5); // stretch gain capped at 2x: overcast scenes stay soft
        // gentle adaptive gamma: median tone lands near the middle of the ramp (dark scenes brighten)
        let mut ns: Vec<f32> = enh.iter().map(|m| ((m - lo) / range).clamp(0.0, 1.0)).collect();
        ns.sort_by(|a, b| a.total_cmp(b));
        let med = ns[ns.len() / 2].clamp(0.05, 0.95);
        let g_new = (0.4f32.ln() / med.ln()).clamp(0.45, 1.1);
        let g_sm = match self.gamma { Some(g) if self.stabilize && !fresh => g + 0.2 * (g_new - g), _ => g_new };
        self.gamma = Some(g_sm);
        self.luma = ramp::luma_plane(frame);
        let mut edges = ramp::edges(&self.luma, frame.w as usize, frame.h as usize, cw, ch, cols, rows);
        let norm = (cw as f32 / AN_CELL_W as f32) / range; // gradient per pixel halves at 2x resolution: compare at 1x
        edges.iter_mut().for_each(|e| e.s *= norm);
        ramp::prune_isolated(&mut edges, cols, rows, ramp::EDGE_ON, ramp::COH_ON);

        let atlas = &self.atlas;
        let look = |c: char| atlas.index_of(c).unwrap_or(0);
        let mut ramp_g: Vec<u16> = ramp::RAMP.chars().map(look).collect();
        ramp_g.sort_by(|&a, &b| atlas.ink(a).total_cmp(&atlas.ink(b))); // monotone in real ink, whatever the font
        let edge_g: Vec<u16> = ramp::EDGE_CHARS.iter().map(|&c| look(c)).collect();
        let (stab, fgbg) = (self.stabilize, self.opts.colors == ColorMode::FgBg);
        let outs: Vec<(u16, [u8; 3], [u8; 3])> = self
            .slots
            .par_iter_mut()
            .enumerate()
            .map(|(i, sl)| {
                let c = &cells[i];
                let n = 0.85 * ((enh[i] - lo) / range).clamp(0.0, 1.0).powf(g_sm); // highlights stay below the top of the ramp
                let pick = sl.ramp.step(n, &edges[i], c.mean < 0.03, fresh || !stab);
                let (g, tone) = match pick {
                    ramp::Pick::Ramp(k) => (ramp_g[k], sl.ramp.tone()),
                    ramp::Pick::Edge(k) => (edge_g[k], sl.ramp.tone()), // a stroke is never brighter than its surroundings
                };
                let new = Col { fg: c.rgb, bg: [0.0; 3] };
                sl.col.smooth(new, stab && !fresh && !moved[i]);
                if fgbg {
                    // true colour: a darker copy of the cell colour fills the cell, a lighter copy draws the glyph,
                    // so the picture reads one to one and the ramp only adds texture
                    let c = sl.col.fg;
                    let bg = c.map(|v| (v * TRUE_BG).round() as u8);
                    let fg = c.map(|v| (v * TRUE_FG + TRUE_LIFT).min(255.0).round() as u8);
                    (g, fg, bg)
                } else {
                    (g, ramp::boosted(sl.col.fg, tone).map(|v| v.round().min(255.0) as u8), [0; 3])
                }
            })
            .collect();
        let mut grid = CellGrid::new(self.spec.cols, self.spec.rows);
        for (i, (g, f, b)) in outs.into_iter().enumerate() {
            (grid.glyph[i], grid.fg[i], grid.bg[i]) = (g, f, b);
        }
        grid
    }
    /// True if the last process() call detected a scene cut (state was reset).
    pub fn last_was_cut(&self) -> bool {
        self.cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::FlickerMeter;

    const AW: usize = AN_CELL_W as usize;
    const AH: usize = AN_CELL_H as usize;
    /// Fill one analysis cell of `f` from a glyph bitmap, box-downsampled to the analysis cell (grey).
    fn paint(f: &mut Frame, a: &GlyphAtlas, g: u16, cx: usize, cy: usize) {
        let bm = a.bitmap(g);
        let (bx, by) = (OUT_CELL_W as usize / AW, OUT_CELL_H as usize / AH);
        for y in 0..AH {
            for x in 0..AW {
                let mut s = 0u32;
                for k in 0..bx * by {
                    s += bm[(y * by + k / bx) * OUT_CELL_W as usize + x * bx + k % bx] as u32;
                }
                let v = (s / (bx * by) as u32).min(255) as u8;
                let o = ((cy * AH + y) * f.w as usize + cx * AW + x) * 3;
                f.data[o..o + 3].fill(v);
            }
        }
    }
    fn spec(c: u32, r: u32) -> GridSpec {
        GridSpec { cols: c, rows: r }
    }
    fn lcg(s: &mut u64) -> f32 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*s >> 33) as f32 / (1u64 << 31) as f32) - 0.5
    }

    #[test]
    fn edges_and_dark() {
        let mut e = GlyphEngine::new(spec(3, 1), Mode::Shape, false, StabiliserCfg::default()).unwrap();
        let a = GlyphAtlas::new("").unwrap();
        let mut f = Frame::new(3 * AN_CELL_W, AN_CELL_H);
        paint(&mut f, &a, a.index_of('/').unwrap(), 0, 0);
        paint(&mut f, &a, a.index_of('\\').unwrap(), 1, 0);
        let g = e.process(&f).unwrap();
        assert_eq!(e.atlas().ch(g.glyph[0]), '/');
        assert_eq!(e.atlas().ch(g.glyph[1]), '\\');
        assert_eq!(e.atlas().ch(g.glyph[2]), ' ', "uniform dark picks space");
        assert!(e.process(&Frame::new(AN_CELL_W, AN_CELL_H)).is_err());
    }

    fn noisy(seed: &mut u64, amp: f32, base: &[u8]) -> Frame {
        let mut f = Frame::new(80, 60);
        for (o, b) in f.data.iter_mut().zip(base) {
            *o = (*b as f32 + lcg(seed) * amp).clamp(0.0, 255.0) as u8;
        }
        f
    }
    fn base_img() -> Vec<u8> {
        // diagonal gradient with a hard diagonal edge, grey
        (0..80 * 60 * 3)
            .map(|i| {
                let (x, y) = ((i / 3) % 80, (i / 3) / 80);
                if (x + y) % 40 < 20 { 40 + (x * 2) as u8 } else { 200 - y as u8 }
            })
            .collect()
    }
    fn run(mode: Mode, stab: bool, amp: f32) -> (f64, f64) {
        let mut e = GlyphEngine::new(spec(20, 10), mode, stab, StabiliserCfg::default()).unwrap();
        let (base, mut seed, mut m) = (base_img(), 7u64, FlickerMeter::default());
        for _ in 0..60 {
            m.push(&e.process(&noisy(&mut seed, amp, &base)).unwrap());
        }
        (m.mean(), m.max())
    }

    #[test]
    fn stabilised_shape_flickers_half_of_brightness_baseline() {
        let (base, _) = run(Mode::Brightness, false, 60.0);
        let (stab, _) = run(Mode::Shape, true, 60.0);
        eprintln!("baseline={base:.4} stabilised={stab:.4}");
        assert!(base > 0.05, "noise must actually flicker the baseline");
        assert!(stab <= 0.5 * base, "{stab} vs {base}");
    }

    #[test]
    fn hysteresis_holds_then_switches() {
        let a = GlyphAtlas::new("").unwrap();
        let (g1, g2) = (a.index_of('/').unwrap(), a.index_of('\\').unwrap());
        let mut e = GlyphEngine::new(spec(1, 1), Mode::Shape, true, StabiliserCfg::default()).unwrap();
        let mut f = Frame::new(AN_CELL_W, AN_CELL_H);
        paint(&mut f, &a, g1, 0, 0);
        assert_eq!(e.process(&f).unwrap().glyph[0], g1);
        // small perturbation keeps the glyph
        for p in f.data.iter_mut().step_by(7) {
            *p = p.saturating_add(12);
        }
        assert_eq!(e.process(&f).unwrap().glyph[0], g1);
        // large change (other diagonal) switches within a few frames
        paint(&mut f, &a, g2, 0, 0);
        let mut got = 0;
        for _ in 0..4 {
            got = e.process(&f).unwrap().glyph[0];
        }
        assert_eq!(got, g2);
    }

    #[test]
    fn scene_cut_resets_all_cells() {
        let mut e = GlyphEngine::new(spec(20, 10), Mode::Shape, true, StabiliserCfg::default()).unwrap();
        let mut seed = 3u64;
        let base = base_img();
        for _ in 0..5 {
            e.process(&noisy(&mut seed, 10.0, &base)).unwrap();
            assert!(!e.last_was_cut());
        }
        let prev = e.process(&noisy(&mut seed, 10.0, &base)).unwrap();
        let mut s2 = 99u64; // unrelated content: random 2x3 levels per cell, mean luma shifted
        let mut inv = vec![0u8; base.len()];
        for c in 0..200usize { // 20 x 10 cells
            let lv: Vec<u8> = (0..6).map(|_| ((lcg(&mut s2) + 0.5) * 255.0) as u8).collect();
            for y in 0..AH {
                for x in 0..AW {
                    let sm = (y * 3 / AH) * 2 + x / (AW / 2);
                    let o = (((c / 20) * AH + y) * 80 + (c % 20) * AW + x) * 3;
                    inv[o..o + 3].fill(lv[sm]);
                }
            }
        }
        let cur = e.process(&noisy(&mut seed, 10.0, &inv)).unwrap();
        assert!(e.last_was_cut());
        let fl = crate::metrics::flicker(&prev, &cur);
        assert!(fl >= 0.9, "cut flicker {fl}");
    }

    #[test]
    fn same_luma_different_structure_cuts() {
        let mut e = GlyphEngine::new(spec(20, 10), Mode::Shape, true, StabiliserCfg::default()).unwrap();
        let mk = |vert: bool| {
            let mut f = Frame::new(80, 60);
            for (i, p) in f.data.chunks_mut(3).enumerate() {
                let (x, y) = (i % 80, i / 80);
                p.fill(if (if vert { x % AW } else { y % AH * AW / AH }) < AW / 2 { 200 } else { 50 });
            }
            f
        };
        e.process(&mk(true)).unwrap();
        e.process(&mk(true)).unwrap();
        assert!(!e.last_was_cut());
        e.process(&mk(false)).unwrap();
        assert!(e.last_was_cut(), "equal mean luma, different structure");
    }

    #[test]
    fn colour_ema_cuts_shimmer() {
        let var = |stab: bool| {
            let mut e = GlyphEngine::new(spec(20, 10), Mode::Shape, stab, StabiliserCfg::default()).unwrap();
            let (base, mut seed) = (base_img(), 5u64);
            let (mut sum, mut sq, mut n) = (0f64, 0f64, 0f64);
            for k in 0..40 {
                let g = e.process(&noisy(&mut seed, 60.0, &base)).unwrap();
                if k >= 10 {
                    let v = g.fg[105][0] as f64;
                    sum += v;
                    sq += v * v;
                    n += 1.0;
                }
            }
            sq / n - (sum / n) * (sum / n)
        };
        let (raw, smooth) = (var(false), var(true));
        assert!(smooth < 0.7 * raw, "{smooth} vs {raw}");
    }

    fn s2(colors: ColorMode, detail: Detail) -> EngineOpts {
        EngineOpts { colors, detail, style: Style::Shape, ..EngineOpts::default_s2() }
    }
    /// Left half of each 4x8 block dark (20), right half bright (230), noise `amp`; `w` x `h` px.
    fn twotone(w: u32, h: u32, amp: f32, seed: &mut u64) -> Frame {
        let mut f = Frame::new(w, h);
        for (i, p) in f.data.chunks_mut(3).enumerate() {
            let x = i % w as usize;
            let base = if x % 4 < 2 { [220.0, 150.0, 60.0] } else { [30.0, 20.0, 10.0] };
            for c in 0..3 {
                p[c] = (base[c] + lcg(seed) * amp).clamp(0.0, 255.0) as u8;
            }
        }
        f
    }
    /// Render the cell colours the way the renderer would, as a flat-colour check: mean of
    /// fg*ink + bg*(1-ink) over the cell.
    fn cell_mean(e: &GlyphEngine, g: &CellGrid, i: usize) -> [f32; 3] {
        let cov: f32 = e.atlas().cov(g.glyph[i]).iter().sum::<f32>() / e.atlas().cov(g.glyph[i]).len() as f32;
        std::array::from_fn(|c| g.fg[i][c] as f32 * cov + g.bg[i][c] as f32 * (1.0 - cov))
    }

    #[test]
    fn fgbg_beats_fg_only_on_two_tone() {
        let sp = spec(4, 2);
        let mut seed = 1u64;
        let f = twotone(16, 12, 0.0, &mut seed);
        let err = |colors| {
            let mut e = GlyphEngine::with_opts(sp, Mode::Shape, false, StabiliserCfg::default(), s2(colors, Detail::Fixed)).unwrap();
            let g = e.process(&f).unwrap();
            let src = [125.0f32, 85.0, 35.0];
            (0..8).map(|i| {
                let m = cell_mean(&e, &g, i);
                (0..3).map(|c| (m[c] - src[c]).abs()).sum::<f32>()
            }).sum::<f32>()
        };
        let (fg, fgbg) = (err(ColorMode::Fg), err(ColorMode::FgBg));
        assert!(fgbg < fg, "fgbg {fgbg} vs fg {fg}");
    }

    #[test]
    fn detailed_cell_splits_flat_does_not_and_is_stable() {
        let sp = spec(2, 1);
        let mut e = GlyphEngine::with_opts(sp, Mode::Shape, true, StabiliserCfg::default(), s2(ColorMode::FgBg, Detail::Adaptive)).unwrap();
        let mut seed = 2u64;
        let mk = |seed: &mut u64, amp: f32| {
            // cell 0: black/white quadrants (detail); cell 1: flat grey
            let mut f = Frame::new(16, 2 * AN_CELL_H);
            for (i, p) in f.data.chunks_mut(3).enumerate() {
                let (x, y) = (i % 16, i / 16);
                let v = if x >= 8 { 128.0 } else if (x < 4) == (y < AH) { 240.0 } else { 15.0 };
                p.fill((v + lcg(seed) * amp).clamp(0.0, 255.0) as u8);
            }
            f
        };
        for _ in 0..30 {
            let g = e.process(&mk(&mut seed, 40.0)).unwrap();
            assert!(g.split[0] && !g.split[1]);
        }
        // changing every pixel's noise leaves the glyph choice stable
        let (a, b) = (e.process(&mk(&mut seed, 40.0)).unwrap(), e.process(&mk(&mut seed, 40.0)).unwrap());
        assert_eq!(crate::metrics::flicker(&a, &b), 0.0);
    }

    #[test]
    fn fgbg_keeps_glyphs_legible() {
        let sp = spec(20, 10);
        let mut e = GlyphEngine::with_opts(sp, Mode::Shape, false, StabiliserCfg::default(), s2(ColorMode::FgBg, Detail::Fixed)).unwrap();
        let mut seed = 4u64;
        let g = e.process(&noisy(&mut seed, 20.0, &base_img())).unwrap();
        let c = crate::metrics::glyph_contrast(&g, e.atlas());
        assert!(c >= 0.35, "contrast {c}");
        // and a mean-preserving fg-only look is not required: dark flat cells stay dark
        let dark = e.process(&Frame::new(80, 60)).unwrap();
        assert!(dark.bg.iter().all(|b| *b == [0, 0, 0]));
    }

    #[test]
    fn flat_bright_cell_uses_quiet_glyph() {
        let mut e = GlyphEngine::new(spec(1, 1), Mode::Shape, true, StabiliserCfg::default()).unwrap();
        let mut f = Frame::new(AN_CELL_W, AN_CELL_H);
        f.data.fill(230);
        let g = e.process(&f).unwrap().glyph[0];
        assert!(e.atlas().is_quiet(g), "got {:?}", e.atlas().ch(g));
    }

    fn ramp_engine(c: u32, r: u32, stab: bool) -> GlyphEngine {
        let o = EngineOpts { colors: ColorMode::Fg, detail: Detail::Fixed, style: Style::Ramp, ..EngineOpts::default_s2() };
        GlyphEngine::with_opts(spec(c, r), Mode::Shape, stab, StabiliserCfg::default(), o).unwrap()
    }

    #[test]
    fn ramp_follows_brightness_and_uses_whole_ramp() {
        let mut e = ramp_engine(10, 1, false);
        let mut f = Frame::new(40, AN_CELL_H);
        for (i, p) in f.data.chunks_mut(3).enumerate() {
            p.fill(10 + ((i % 40) / AW * 26) as u8);
        }
        let g = e.process(&f).unwrap();
        let ink: Vec<f32> = g.glyph.iter().map(|&x| e.atlas().ink(x)).collect();
        assert!(ink.windows(2).all(|w| w[0] <= w[1] + 1e-6), "{ink:?}");
        // tone is slightly blurred and the stretch is capped, so the ends need not hit ' ' and '@' exactly
        assert!(ink[9] > ink[0] + 0.3, "{ink:?}");
    }

    #[test]
    fn ramp_stable_under_noise() {
        let run = |mut e: GlyphEngine, amp: f32| {
            let (base, mut seed, mut m) = (base_img(), 11u64, FlickerMeter::default());
            for _ in 0..60 {
                m.push(&e.process(&noisy(&mut seed, amp, &base)).unwrap());
            }
            m.mean()
        };
        let base = run(GlyphEngine::new(spec(20, 10), Mode::Brightness, false, StabiliserCfg::default()).unwrap(), 60.0);
        let ramp = run(ramp_engine(20, 10, true), 60.0);
        assert!(ramp <= 0.5 * base, "ramp {ramp} vs baseline {base}");
    }

    #[test]
    fn ramp_marks_a_vertical_outline() {
        let mut e = ramp_engine(4, 2, true);
        let mut f = Frame::new(16, 2 * AN_CELL_H);
        for (i, p) in f.data.chunks_mut(3).enumerate() {
            p.fill(if i % 16 < 8 { 30 } else { 220 });
        }
        let g = e.process(&f).unwrap();
        let ch = |i: usize| e.atlas().ch(g.glyph[i]);
        assert!(ch(1) == '|' && ch(5) == '|', "{} {}", ch(1), ch(5));
    }
}
