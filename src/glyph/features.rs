//! Per-cell features from an analysis frame (cell = AN_CELL_W x AN_CELL_H px, 2x3 luma samples).
use super::{Feat, FEAT_DIM};
use crate::types::*;

pub struct CellFeat {
    /// Raw 2x3 luma samples, 0..1.
    pub raw: Feat,
    pub mean: f32,
    pub rgb: [f32; 3],
}

const CW: usize = AN_CELL_W as usize;
const CH: usize = AN_CELL_H as usize;
// Row bounds of the 3 sample rows inside the cell.
const ROWS: [usize; 4] = [0, CH / 3, CH * 2 / 3, CH];

/// Contrast stretch: scale so the brightest sample reaches 1 (gain capped at 1.5: more distorts thin glyph shapes).
pub fn stretch(raw: &Feat) -> Feat {
    let hi = raw.iter().cloned().fold(0f32, f32::max).max(1.0 / 1.5);
    let mut t = *raw;
    t.iter_mut().for_each(|v| *v = (*v / hi).min(1.0));
    t
}

/// Low-structure cell: the 6 samples span less than this luma range (0..1).
const FLAT_RANGE: f32 = 0.12;
pub fn is_flat(v: &Feat) -> bool {
    let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |(l, h), &x| (l.min(x), h.max(x)));
    hi - lo < FLAT_RANGE
}

pub fn cell(frame: &Frame, cx: usize, cy: usize) -> CellFeat {
    let stride = frame.w as usize * 3;
    let (mut s, mut n) = ([0f32; FEAT_DIM], [0f32; FEAT_DIM]);
    let mut rgb = [0f32; 3];
    for y in 0..CH {
        let r = (0..3).find(|&r| y < ROWS[r + 1]).unwrap();
        let row = (cy * CH + y) * stride + cx * CW * 3;
        for x in 0..CW {
            let p = &frame.data[row + x * 3..row + x * 3 + 3];
            let l = (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) / 255.0;
            let i = r * 2 + x / (CW / 2);
            s[i] += l;
            n[i] += 1.0;
            (0..3).for_each(|c| rgb[c] += p[c] as f32);
        }
    }
    let raw: Feat = std::array::from_fn(|i| s[i] / n[i]);
    let px = (CW * CH) as f32;
    CellFeat { raw, mean: raw.iter().zip(&n).map(|(a, b)| a * b).sum::<f32>() / px, rgb: rgb.map(|v| v / px) }
}

/// Colours of the 4x8 block at (cx, cy) given glyph ink coverage `cov`: fg = mean under the ink
/// (coverage-weighted), bg = mean of the rest. Falls back to fg = bg = block mean when either side
/// has under half a pixel of weight (ink ~0 or ~1).
pub fn fgbg(frame: &Frame, cx: usize, cy: usize, cov: &[f32; super::atlas::COV_N]) -> ([f32; 3], [f32; 3]) {
    let stride = frame.w as usize * 3;
    let (mut fs, mut bs, mut m) = ([0f32; 3], [0f32; 3], [0f32; 3]);
    let (mut fw, mut bw) = (0f32, 0f32);
    for y in 0..CH {
        let row = (cy * CH + y) * stride + cx * CW * 3;
        for x in 0..CW {
            let w = cov[y * CW + x];
            fw += w;
            bw += 1.0 - w;
            for c in 0..3 {
                let p = frame.data[row + x * 3 + c] as f32;
                fs[c] += w * p;
                bs[c] += (1.0 - w) * p;
                m[c] += p;
            }
        }
    }
    if fw < 0.5 || bw < 0.5 {
        let m = m.map(|v| v / (CW * CH) as f32);
        return (m, m);
    }
    (fs.map(|v| v / fw), bs.map(|v| v / bw))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uniform_cell() {
        let mut f = Frame::new(AN_CELL_W, AN_CELL_H);
        f.data.fill(255);
        let c = cell(&f, 0, 0);
        assert!(c.raw.iter().all(|v| (v - 1.0).abs() < 1e-3));
        assert!((c.mean - 1.0).abs() < 1e-3);
    }
}
