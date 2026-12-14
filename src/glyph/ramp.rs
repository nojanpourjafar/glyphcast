//! "Ramp" style: brightness -> fixed density ramp (auto-contrast), directional glyphs on real edges.
use crate::par::*;
use crate::types::*;

/// Darkest to brightest.
pub const RAMP: &str = " .:-=+*#%@";
pub const EDGE_CHARS: [char; 5] = ['-', '\\', '|', '/', '_'];

/// Edge strength (in units of the frame's contrast range) to switch an edge glyph on / keep it.
const EDGE_ON: f32 = 0.10;
const EDGE_OFF: f32 = 0.07;

const COH_ON: f32 = 0.7;
const COH_OFF: f32 = 0.5;
/// Tone EMA weight and the extra distance (in ramp steps) a tone must move before the glyph changes.
const TONE_EMA: f32 = 0.5;
const TONE_HYST: f32 = 0.3;

#[derive(Clone, Copy, Default)]
pub struct Edge {
    /// RMS gradient of the cell in luma units per pixel.
    pub s: f32,
    /// 0 (isotropic / noise) .. 1 (one clean direction).
    pub coh: f32,
    /// Direction of the edge line, radians in [0, pi), image coordinates (y down).
    pub phi: f32,
    /// Gradient mass sits in the lower part of the cell.
    pub low: f32,
}

pub fn luma_plane(f: &Frame) -> Vec<f32> {
    f.data.chunks(3).map(|p| (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) / 255.0).collect()
}

/// Sobel structure tensor per cell (cw x ch pixels), borders clamped.
pub fn edges(l: &[f32], w: usize, h: usize, cw: usize, ch: usize, cols: usize, rows: usize) -> Vec<Edge> {
    (0..cols * rows)
        .into_par_iter()
        .map(|i| {
            let (x0, y0) = ((i % cols) * cw, (i / cols) * ch);
            let at = |x: usize, y: usize, dx: i32, dy: i32| {
                let (xx, yy) = ((x as i32 + dx).clamp(0, w as i32 - 1) as usize, (y as i32 + dy).clamp(0, h as i32 - 1) as usize);
                l[yy * w + xx]
            };
            let (mut txx, mut tyy, mut txy, mut m, mut my) = (0f32, 0f32, 0f32, 0f32, 0f32);
            for y in y0..y0 + ch {
                for x in x0..x0 + cw {
                    let p = |dx, dy| at(x, y, dx, dy);
                    let gx = (p(1, -1) + 2.0 * p(1, 0) + p(1, 1) - p(-1, -1) - 2.0 * p(-1, 0) - p(-1, 1)) / 8.0;
                    let gy = (p(-1, 1) + 2.0 * p(0, 1) + p(1, 1) - p(-1, -1) - 2.0 * p(0, -1) - p(1, -1)) / 8.0;
                    txx += gx * gx;
                    tyy += gy * gy;
                    txy += gx * gy;
                    let g2 = gx * gx + gy * gy;
                    m += g2;
                    my += g2 * (y - y0) as f32;
                }
            }
            let n = (cw * ch) as f32;
            let (txx, tyy, txy) = (txx / n, tyy / n, txy / n);
            let tr = txx + tyy;
            let theta = 0.5 * (2.0 * txy).atan2(txx - tyy);
            Edge {
                s: tr.sqrt(),
                coh: if tr > 1e-9 { ((txx - tyy).powi(2) + 4.0 * txy * txy).sqrt() / tr } else { 0.0 },
                phi: (theta + std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::PI),
                low: if m > 1e-9 { my / m / ch as f32 } else { 0.5 },
            }
        })
        .collect()
}

/// Local-contrast change on the cell means (unsharp mask; negative `amount` blends toward the blur over a (2r+1)^2 cell box): detail survives the coarse grid.
pub fn enhance(means: &[f32], cols: usize, rows: usize, r: usize, amount: f32) -> Vec<f32> {
    let blur = |src: &[f32], horiz: bool| -> Vec<f32> {
        (0..cols * rows)
            .map(|i| {
                let (x, y) = ((i % cols) as i32, (i / cols) as i32);
                let (mut s, mut n) = (0.0, 0.0);
                for d in -(r as i32)..=r as i32 {
                    let (xx, yy) = if horiz { (x + d, y) } else { (x, y + d) };
                    if xx >= 0 && yy >= 0 && (xx as usize) < cols && (yy as usize) < rows {
                        s += src[yy as usize * cols + xx as usize];
                        n += 1.0;
                    }
                }
                s / n
            })
            .collect()
    };
    let b = blur(&blur(means, true), false);
    means.iter().zip(&b).map(|(m, b)| m + amount * (m - b)).collect()
}

/// 2nd..98th percentile of the cell means.
pub fn percentiles(means: &[f32]) -> (f32, f32) {
    let mut v = means.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let at = |q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
    (at(0.02), at(0.98))
}

/// Edge-line angle bins: 0 = horizontal, 1 = '\', 2 = vertical, 3 = '/'.
fn bin_of(phi: f32, prev: Option<u8>) -> u8 {
    use std::f32::consts::PI;
    let centre = |b: u8| b as f32 * PI / 4.0;
    let d = |b: u8| {
        let x = (phi - centre(b)).abs();
        x.min(PI - x) // 0 and pi are the same direction
    };
    let best = (0..4u8).min_by(|&a, &b| d(a).total_cmp(&d(b))).unwrap();
    match prev {
        // stay put until clearly past the boundary (22.5 deg) plus 10 deg
        Some(p) if d(p) < PI / 8.0 + 0.17 => p,
        _ => best,
    }
}

#[derive(Clone, Copy, Default)]
pub struct RampCell {
    n: f32,
    idx: usize,
    edge: Option<u8>,
    low: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pick {
    Ramp(usize),
    /// index into EDGE_CHARS
    Edge(usize),
}

impl RampCell {
    /// `n` = auto-contrast tone 0..1, `e` = edge descriptor with `s` already normalised by the contrast range.
    pub fn step(&mut self, n: f32, e: &Edge, fresh: bool) -> Pick {
        let top = (RAMP.len() - 1) as f32;
        let strong = e.s >= EDGE_ON && e.coh >= COH_ON;
        if fresh {
            *self = RampCell { n, idx: (n * top).round() as usize, edge: None, low: e.low > 0.6 };
            self.edge = strong.then(|| bin_of(e.phi, None));
        } else {
            if (n - self.n).abs() > 0.25 {
                self.n = n;
            } else {
                self.n += TONE_EMA * (n - self.n);
            }
            if (self.n * top - self.idx as f32).abs() > 0.5 + TONE_HYST {
                self.idx = (self.n * top).round() as usize;
            }
            self.edge = match self.edge {
                Some(b) if e.s >= EDGE_OFF && e.coh >= COH_OFF => Some(bin_of(e.phi, Some(b))),
                Some(_) => None,
                None if strong => Some(bin_of(e.phi, None)),
                None => None,
            };
            self.low = if self.low { e.low > 0.55 } else { e.low > 0.65 };
        }
        match self.edge {
            Some(0) => Pick::Edge(if self.low { 4 } else { 0 }),
            Some(b) => Pick::Edge(b as usize),
            None => Pick::Ramp(self.idx),
        }
    }
    pub fn tone(&self) -> f32 {
        self.n
    }
}

/// Saturation/brightness boost: keep the hue of `rgb` (0..255), push it away from grey, set brightness from `tone`.
pub fn boosted(rgb: [f32; 3], tone: f32) -> [f32; 3] {
    let mx = rgb.iter().cloned().fold(0.0, f32::max);
    let w = (mx / 60.0).min(1.0); // dark cells have noisy hue: fade to grey
    let k = 255.0 * (0.6 + 0.4 * tone.clamp(0.0, 1.0));
    rgb.map(|v| {
        let h = if mx > 0.0 { v / mx } else { 1.0 };
        (1.0 - w + w * h.powf(1.4)) * k
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bins_and_hysteresis() {
        use std::f32::consts::PI;
        assert_eq!(bin_of(0.0, None), 0);
        assert_eq!(bin_of(PI - 0.05, None), 0);
        assert_eq!(bin_of(PI / 2.0, None), 2);
        assert_eq!(bin_of(PI / 4.0, None), 1);
        assert_eq!(bin_of(3.0 * PI / 4.0, None), 3);
        // just past the boundary: previous bin holds
        assert_eq!(bin_of(PI / 8.0 + 0.05, Some(0)), 0);
        assert_eq!(bin_of(PI / 8.0 + 0.4, Some(0)), 1);
    }

    #[test]
    fn vertical_step_edge_is_pipe() {
        let (w, h) = (8, 16);
        let l: Vec<f32> = (0..w * h).map(|i| if i % w < 4 { 0.1 } else { 0.9 }).collect();
        let e = edges(&l, w, h, 4, 8, 2, 2);
        let mut c = RampCell::default();
        // strength is judged on contrast-normalised s: contrast range here is 0.8
        let en = Edge { s: e[0].s / 0.8, ..e[0] };
        assert_eq!(c.step(0.5, &en, true), Pick::Edge(2));
        assert!(e[2].coh > 0.9);
    }
}
