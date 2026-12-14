//! Per-cell temporal stabiliser: EMA on feature vectors, hysteresis, motion bypass, scene-cut reset.
use super::features::is_flat;
use super::matcher::{dist, nearest_in};
use super::{Feat, GlyphAtlas, StabiliserCfg, FEAT_DIM};

/// Absolute error gain a switch must also bring: relative margins alone flip near-identical dim glyphs on noise.
const MIN_GAIN: f32 = 0.01;

#[derive(Clone, Copy)]
pub struct CellState {
    ema: Feat,
    last_raw: Feat,
    glyph: u16,
}
impl Default for CellState {
    fn default() -> Self {
        CellState { ema: [0.0; FEAT_DIM], last_raw: [0.0; FEAT_DIM], glyph: 0 }
    }
}

impl CellState {
    /// `t` is the contrast-stretched raw vector; `fresh` = first frame or scene cut (no history).
    pub fn step(&mut self, atlas: &GlyphAtlas, cfg: &StabiliserCfg, t: &Feat, fresh: bool) -> (u16, bool) {
        let moved = dist(t, &self.last_raw).sqrt();
        self.last_raw = *t;
        if fresh {
            self.ema = *t;
            self.glyph = nearest_in(atlas, t, is_flat(t)).0;
            return (self.glyph, false);
        }
        for (e, v) in self.ema.iter_mut().zip(t) {
            *e += cfg.ema * (v - *e);
        }
        let (best, err) = nearest_in(atlas, &self.ema, is_flat(&self.ema));
        let prev_err = dist(&self.ema, atlas.feat(self.glyph));
        if moved > cfg.motion_bypass || err < prev_err * (1.0 - cfg.margin) && prev_err - err > MIN_GAIN {
            self.glyph = best;
        }
        (self.glyph, moved > cfg.motion_bypass)
    }
}
