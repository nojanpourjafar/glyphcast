//! Glyph atlas: rasterised font glyphs at OUT_CELL size plus normalised 2x3 feature vectors.
use super::{Feat, FEAT_DIM};
use crate::types::*;

const FONT: &[u8] = include_bytes!("../../assets/DejaVuSansMono.ttf");
/// Font px size giving a 12 px advance for DejaVu Sans Mono (0.602 em).
const FONT_PX: f32 = 20.0;
const W: usize = OUT_CELL_W as usize;
const H: usize = OUT_CELL_H as usize;

/// Area-averaged 2x3 samples of a coverage bitmap (W x H, 0..255), values 0..1.
fn sample(bm: &[u8]) -> Feat {
    let mut f = [0f32; FEAT_DIM];
    let (cw, ch) = (W / 2, H / 3);
    for (i, v) in f.iter_mut().enumerate() {
        let (cx, cy) = ((i % 2) * cw, (i / 2) * ch);
        let mut s = 0u32;
        for y in cy..cy + ch {
            for x in cx..cx + cw {
                s += bm[y * W + x] as u32;
            }
        }
        *v = s as f32 / (255.0 * (cw * ch) as f32);
    }
    f
}

pub struct GlyphAtlas {
    chars: Vec<char>,
    bitmaps: Vec<Vec<u8>>,
    feats: Vec<Feat>,
    /// Mean of the normalised feature vector (ink density 0..1).
    ink: Vec<f32>,
    /// Indices sorted by ink, ascending.
    ramp: Vec<u16>,
    halves: Vec<Vec<u8>>,
    /// Light glyphs used for low-structure cells (subset of the charset of " .:-=+").
    quiet: Vec<u16>,
    /// Coverage 0..1 at the analysis cell size (AN_CELL_W x AN_CELL_H), 3x3 box of bitmap.
    covs: Vec<[f32; 32]>,
}

impl GlyphAtlas {
    /// Printable ASCII 0x20..=0x7E by default; `charset` overrides (empty = default).
    pub fn new(charset: &str) -> Result<Self> {
        let font = fontdue::Font::from_bytes(FONT, fontdue::FontSettings::default())
            .map_err(|e| format!("font: {e}"))?;
        let lm = font.horizontal_line_metrics(FONT_PX).ok_or("font has no line metrics")?;
        let baseline = ((H as f32 - (lm.ascent - lm.descent)) / 2.0 + lm.ascent).round() as i32;
        let chars: Vec<char> = if charset.is_empty() {
            (0x20u8..=0x7E).map(char::from).collect()
        } else {
            charset.chars().collect()
        };
        if chars.len() > u16::MAX as usize {
            return Err("charset too large".into());
        }
        let mut bitmaps = Vec::with_capacity(chars.len());
        for &c in &chars {
            let (m, cov) = font.rasterize(c, FONT_PX);
            let mut bm = vec![0u8; W * H];
            let top = baseline - m.ymin - m.height as i32;
            for y in 0..m.height {
                for x in 0..m.width {
                    let (px, py) = (m.xmin + x as i32, top + y as i32);
                    if (0..W as i32).contains(&px) && (0..H as i32).contains(&py) {
                        bm[py as usize * W + px as usize] = cov[y * m.width + x];
                    }
                }
            }
            bitmaps.push(bm);
        }
        let mut feats: Vec<Feat> = bitmaps.iter().map(|b| sample(b)).collect();
        // Normalise so the densest sample of any glyph is 1 (uses the full 0..1 range).
        let mx = feats.iter().flatten().cloned().fold(0f32, f32::max).max(1e-6);
        feats.iter_mut().flatten().for_each(|v| *v /= mx);
        let ink: Vec<f32> = feats.iter().map(|f| f.iter().sum::<f32>() / FEAT_DIM as f32).collect();
        let mut ramp: Vec<u16> = (0..chars.len() as u16).collect();
        ramp.sort_by(|&a, &b| ink[a as usize].total_cmp(&ink[b as usize]));
        let halves = bitmaps
            .iter()
            .map(|b| {
                let (hw, hh) = (W / 2, H / 2);
                (0..hw * hh)
                    .map(|i| {
                        let (x, y) = ((i % hw) * 2, (i / hw) * 2);
                        ((b[y * W + x] as u32 + b[y * W + x + 1] as u32 + b[(y + 1) * W + x] as u32 + b[(y + 1) * W + x + 1] as u32 + 2) / 4) as u8
                    })
                    .collect()
            })
            .collect();
        let covs = bitmaps
            .iter()
            .map(|b| {
                std::array::from_fn(|i| {
                    let (x, y) = ((i % 4) * 3, (i / 4) * 3);
                    let s: u32 = (0..9).map(|k| b[(y + k / 3) * W + x + k % 3] as u32).sum();
                    s as f32 / (9.0 * 255.0)
                })
            })
            .collect();
        let quiet = (0..chars.len() as u16).filter(|&i| " .:-=+".contains(chars[i as usize])).collect();
        Ok(GlyphAtlas { chars, bitmaps, feats, ink, ramp, halves, covs, quiet })
    }
    pub fn len(&self) -> usize {
        self.chars.len()
    }
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }
    pub fn ch(&self, idx: u16) -> char {
        self.chars[idx as usize]
    }
    /// Coverage bitmap, OUT_CELL_W*OUT_CELL_H bytes, 255 = full ink.
    pub fn bitmap(&self, idx: u16) -> &[u8] {
        &self.bitmaps[idx as usize]
    }
    /// Half-size coverage bitmap, SUB_CELL_W*SUB_CELL_H bytes (2x2 box downsample of bitmap()).
    pub fn bitmap_half(&self, idx: u16) -> &[u8] {
        &self.halves[idx as usize]
    }
    /// Per-pixel ink coverage 0..1 at the analysis cell size (4x8), row-major.
    pub fn cov(&self, idx: u16) -> &[f32; 32] {
        &self.covs[idx as usize]
    }
    pub fn feat(&self, idx: u16) -> &Feat {
        &self.feats[idx as usize]
    }
    pub fn feats(&self) -> &[Feat] {
        &self.feats
    }
    pub fn ink(&self, idx: u16) -> f32 {
        self.ink[idx as usize]
    }
    /// Glyph indices sorted from emptiest to densest.
    pub fn ramp(&self) -> &[u16] {
        &self.ramp
    }
    pub fn quiet(&self) -> &[u16] {
        &self.quiet
    }
    pub fn is_quiet(&self, idx: u16) -> bool {
        self.quiet.contains(&idx)
    }
    pub fn index_of(&self, c: char) -> Option<u16> {
        self.chars.iter().position(|&x| x == c).map(|i| i as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atlas_shape() {
        let a = GlyphAtlas::new("").unwrap();
        assert_eq!(a.len(), 95);
        assert_eq!(a.bitmap(0).len(), W * H);
        assert!(a.bitmap(0).iter().all(|&v| v == 0), "space is empty");
        let at = a.index_of('@').unwrap();
        assert!(a.bitmap(at).iter().any(|&v| v > 200));
        assert_eq!(a.ramp()[0], 0);
        assert_eq!(a.bitmap_half(at).len(), (SUB_CELL_W * SUB_CELL_H) as usize);
        assert!(a.bitmap_half(at).iter().any(|&v| v > 150));
        assert!(a.cov(0).iter().all(|&v| v == 0.0));
        assert!(a.feats().iter().flatten().all(|v| (0.0..=1.0).contains(v)));
    }
}
