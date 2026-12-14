//! Brute-force nearest glyph by squared L2 over the 2x3 vectors.
use super::{Feat, GlyphAtlas};

pub fn dist(a: &Feat, b: &Feat) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// (glyph index, squared error). shortcut: linear scan of ~95 glyphs, upgrade to a k-d tree for big charsets (M2).
/// `quiet` restricts the search to the light glyph set (low-structure cells), if the charset has one.
pub fn nearest_in(atlas: &GlyphAtlas, t: &Feat, quiet: bool) -> (u16, f32) {
    let mut best = (0u16, f32::MAX);
    let mut try_ = |i: u16| {
        let d = dist(t, atlas.feat(i));
        if d < best.1 {
            best = (i, d);
        }
    };
    if quiet && !atlas.quiet().is_empty() {
        atlas.quiet().iter().for_each(|&i| try_(i));
    } else {
        (0..atlas.len() as u16).for_each(try_);
    }
    best
}

/// Baseline: glyph from mean luma only, along the ink-sorted ramp.
pub fn by_brightness(atlas: &GlyphAtlas, mean: f32) -> u16 {
    let r = atlas.ramp();
    r[(mean.clamp(0.0, 1.0) * (r.len() - 1) as f32).round() as usize]
}
