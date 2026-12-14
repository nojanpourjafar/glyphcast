//! Soft bloom over a rendered frame: blur of the frame (computed at 1/4 size) added back.
//! Cheap enough for wasm: a 4x box downsample, two small box blurs, a bilinear upsample.
use crate::types::Frame;

const DOWN: usize = 4;
/// Box-blur radius at 1/4 size (3 -> about 12 px of spread, one glyph cell).
const RADIUS: usize = 3;

/// out = in + amount * blur(in), saturating. `amount` <= 0 does nothing.
pub fn bloom(f: &mut Frame, amount: f32) {
    if amount <= 0.0 || f.w < 8 || f.h < 8 {
        return;
    }
    let (w, h) = (f.w as usize, f.h as usize);
    let (lw, lh) = (w.div_ceil(DOWN), h.div_ceil(DOWN));
    // 1. box downsample: sum whole rows of a block into one u32 row, then fold 4 pixels per block
    let mut a = vec![0f32; lw * lh * 3];
    let mut acc = vec![0u32; w * 3];
    for ly in 0..lh {
        let (y0, y1) = (ly * DOWN, ((ly + 1) * DOWN).min(h));
        acc.fill(0);
        for y in y0..y1 {
            for (s, &v) in acc.iter_mut().zip(&f.data[y * w * 3..(y + 1) * w * 3]) {
                *s += v as u32;
            }
        }
        for lx in 0..lw {
            let (x0, x1) = (lx * DOWN, ((lx + 1) * DOWN).min(w));
            let n = ((y1 - y0) * (x1 - x0)) as f32;
            for c in 0..3 {
                let s: u32 = (x0..x1).map(|x| acc[x * 3 + c]).sum();
                a[(ly * lw + lx) * 3 + c] = s as f32 / n;
            }
        }
    }
    // 2. two box blurs (horizontal then vertical, run twice ~ gaussian)
    let mut b = vec![0f32; a.len()];
    for _ in 0..2 {
        box_blur(&a, &mut b, lw, lh, true);
        box_blur(&b, &mut a, lw, lh, false);
    }
    // 3. bilinear upsample in 1/8 steps (DOWN = 4 gives only phases 1,3,5,7) and add, all integer
    let q: Vec<i32> = a.iter().map(|v| (v * amount * 8.0).round() as i32).collect();
    let phase = |i: usize, n: usize| {
        let p = (i as i32 * 2 + 1 - DOWN as i32) * 8 / (2 * DOWN as i32); // (i+0.5)/DOWN-0.5 in 1/8
        let p = p.clamp(0, (n as i32 - 1) * 8);
        ((p / 8) as usize, p % 8)
    };
    let xs: Vec<(usize, usize, i32)> = (0..w)
        .map(|x| {
            let (x0, wx) = phase(x, lw);
            (x0 * 3, (x0 + 1).min(lw - 1) * 3, wx)
        })
        .collect();
    let mut row = vec![0i32; lw * 3];
    for y in 0..h {
        let (y0, wy) = phase(y, lh);
        let y1 = (y0 + 1).min(lh - 1);
        for (i, r) in row.iter_mut().enumerate() {
            *r = q[y0 * lw * 3 + i] * (8 - wy) + q[y1 * lw * 3 + i] * wy;
        }
        let px = &mut f.data[y * w * 3..(y + 1) * w * 3];
        for (p, &(i0, i1, wx)) in px.chunks_mut(3).zip(&xs) {
            let (l, r) = (&row[i0..i0 + 3], &row[i1..i1 + 3]);
            for c in 0..3 {
                p[c] = p[c].saturating_add(((l[c] * (8 - wx) + r[c] * wx) >> 9).min(255) as u8);
            }
        }
    }
}

fn box_blur(src: &[f32], dst: &mut [f32], w: usize, h: usize, horiz: bool) {
    let (len, lines, step_in, step_line) = if horiz { (w, h, 3, w * 3) } else { (h, w, w * 3, 3) };
    for l in 0..lines {
        for c in 0..3 {
            let base = l * step_line + c;
            // running window sum with clamped edges
            let at = |i: i32| src[base + (i.clamp(0, len as i32 - 1) as usize) * step_in];
            let r = RADIUS as i32;
            let mut s: f32 = (-r..=r).map(at).sum();
            for i in 0..len as i32 {
                dst[base + i as usize * step_in] = s / (2 * r + 1) as f32;
                s += at(i + r + 1) - at(i - r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreads_light_and_never_darkens() {
        let mut f = Frame::new(64, 48);
        for y in 20..24 {
            for x in 30..34 {
                f.data[(y * 64 + x) * 3..][..3].fill(255);
            }
        }
        let before = f.data.clone();
        bloom(&mut f, 0.5);
        assert!(f.data.iter().zip(&before).all(|(a, b)| a >= b));
        assert!(f.data[(22 * 64 + 40) * 3] > 0, "light reaches a neighbour");
        assert_eq!(f.data[(2 * 64 + 2) * 3], 0, "far pixels stay black");
        let mut g = Frame::new(64, 48);
        bloom(&mut g, 0.0);
        assert!(g.data.iter().all(|&v| v == 0));
    }

    /// Dev helper: GC_IN/GC_OUT raw rgb24 files of GC_W x GC_H, GC_AMT amount. Ignored in CI.
    #[test]
    #[ignore]
    fn file_roundtrip() {
        let e = |k: &str| std::env::var(k).unwrap();
        let (w, h): (u32, u32) = (e("GC_W").parse().unwrap(), e("GC_H").parse().unwrap());
        let mut f = Frame::new(w, h);
        f.data = std::fs::read(e("GC_IN")).unwrap();
        let t = std::time::Instant::now();
        bloom(&mut f, e("GC_AMT").parse().unwrap());
        eprintln!("bloom {w}x{h}: {:?}", t.elapsed());
        std::fs::write(e("GC_OUT"), &f.data).unwrap();
    }
}
