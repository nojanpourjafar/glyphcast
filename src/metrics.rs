//! Metrics: flicker, colour error, edge correlation, glyph contrast.
use crate::types::*;

/// Share of cells that changed: split flag differs, or (unsplit) glyph differs, or (split) any sub-glyph differs, 0.0..=1.0. Panics if sizes differ.
pub fn flicker(prev: &CellGrid, cur: &CellGrid) -> f64 {
    assert_eq!((prev.cols, prev.rows), (cur.cols, cur.rows), "grid size mismatch");
    if cur.glyph.is_empty() {
        return 0.0;
    }
    let d = (0..cur.glyph.len())
        .filter(|&i| {
            prev.split[i] != cur.split[i]
                || if cur.split[i] { prev.sub_glyph[i] != cur.sub_glyph[i] } else { prev.glyph[i] != cur.glyph[i] }
        })
        .count();
    d as f64 / cur.glyph.len() as f64
}

/// Accumulates flicker over a run. First pushed grid contributes nothing.
#[derive(Default)]
pub struct FlickerMeter {
    prev: Option<CellGrid>,
    sum: f64,
    n: u64,
    max: f64,
}
impl FlickerMeter {
    pub fn push(&mut self, grid: &CellGrid) {
        if let Some(p) = &self.prev {
            let f = flicker(p, grid);
            self.sum += f;
            self.n += 1;
            self.max = self.max.max(f);
        }
        self.prev = Some(grid.clone());
    }
    pub fn mean(&self) -> f64 {
        if self.n == 0 { 0.0 } else { self.sum / self.n as f64 }
    }
    /// Largest single-frame flicker (the scene-cut frame in a cut clip).
    pub fn max(&self) -> f64 {
        self.max
    }
}

/// Mean absolute colour error, 0..255 per channel, between the rendered output and the source, both
/// compared per cell: output cell mean (box average of the OUT_CELL pixels) vs source cell mean (box
/// average of the analysis-frame cell; works for either analysis size). `out` is at spec.output_size(),
/// `src` at either analysis size. Two-colour cells should cut this by at least a quarter.
pub fn colour_error(out: &Frame, src: &Frame, spec: &GridSpec) -> f64 {
    let (cols, rows) = (spec.cols as usize, spec.rows as usize);
    let mean = |f: &Frame, cx: usize, cy: usize| -> [f64; 3] {
        let (cw, ch) = (f.w as usize / cols, f.h as usize / rows);
        let mut s = [0f64; 3];
        for y in cy * ch..(cy + 1) * ch {
            for x in cx * cw..(cx + 1) * cw {
                for (c, v) in s.iter_mut().enumerate() {
                    *v += f.data[(y * f.w as usize + x) * 3 + c] as f64;
                }
            }
        }
        s.map(|v| v / (cw * ch) as f64)
    };
    let mut e = 0.0;
    for cy in 0..rows {
        for cx in 0..cols {
            let (a, b) = (mean(out, cx, cy), mean(src, cx, cy));
            e += (0..3).map(|c| (a[c] - b[c]).abs()).sum::<f64>() / 3.0;
        }
    }
    e / (cols * rows) as f64
}

/// Luma of `f` box-resampled to w x h (0..1).
fn luma_at(f: &Frame, w: usize, h: usize) -> Vec<f64> {
    let (fw, fh) = (f.w as usize, f.h as usize);
    let mut o = vec![0f64; w * h];
    for y in 0..h {
        let (y0, y1) = (y * fh / h, ((y + 1) * fh / h).max(y * fh / h + 1));
        for x in 0..w {
            let (x0, x1) = (x * fw / w, ((x + 1) * fw / w).max(x * fw / w + 1));
            let mut s = 0.0;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let p = &f.data[(yy * fw + xx) * 3..][..3];
                    s += 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
                }
            }
            o[y * w + x] = s / ((y1 - y0) * (x1 - x0)) as f64 / 255.0;
        }
    }
    o
}

fn sobel(l: &[f64], w: usize, h: usize) -> Vec<f64> {
    let mut m = Vec::with_capacity(w * h);
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let p = |dx: usize, dy: usize| l[(y + dy - 1) * w + x + dx - 1];
            let gx = p(2, 0) + 2.0 * p(2, 1) + p(2, 2) - p(0, 0) - 2.0 * p(0, 1) - p(0, 2);
            let gy = p(0, 2) + 2.0 * p(1, 2) + p(2, 2) - p(0, 0) - 2.0 * p(1, 0) - p(2, 0);
            m.push(gx.hypot(gy));
        }
    }
    m
}

pub fn edge_correlation(out: &Frame, src: &Frame) -> f64 {
    // Common size = the fixed analysis grid (4x8 px per cell), so fixed and adaptive runs are scored at the same resolution.
    let (w, h) = ((out.w / 3) as usize, (out.h / 3) as usize);
    let (a, b) = (sobel(&luma_at(out, w, h), w, h), sobel(&luma_at(src, w, h), w, h));
    let n = a.len().max(1) as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(&b) {
        cov += (x - ma) * (y - mb);
        va += (x - ma) * (x - ma);
        vb += (y - mb) * (y - mb);
    }
    if va * vb <= 0.0 { 0.0 } else { cov / (va * vb).sqrt() }
}

/// Mean fg/bg luma contrast (0..1) over cells whose glyph has visible ink and is not a quiet texture glyph (split cells: each sub-glyph).
/// Returns 0.0 if there is no such cell.
pub fn glyph_contrast(grid: &CellGrid, atlas: &crate::glyph::GlyphAtlas) -> f64 {
    let l = |c: [u8; 3]| (0.299 * c[0] as f64 + 0.587 * c[1] as f64 + 0.114 * c[2] as f64) / 255.0;
    let (mut s, mut n) = (0.0, 0u64);
    let mut add = |g: u16, f: [u8; 3], b: [u8; 3]| {
        if atlas.ink(g) >= crate::glyph::FLAT_INK && !atlas.is_quiet(g) {
            s += (l(f) - l(b)).abs();
            n += 1;
        }
    };
    for i in 0..grid.glyph.len() {
        if grid.split[i] {
            (0..4).for_each(|k| add(grid.sub_glyph[i][k], grid.sub_fg[i][k], grid.sub_bg[i][k]));
        } else {
            add(grid.glyph[i], grid.fg[i], grid.bg[i]);
        }
    }
    if n == 0 { 0.0 } else { s / n as f64 }
}

/// What `--stats` prints, one `key=value` per line, in this order.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub frames: u64,
    pub wall_s: f64,
    /// frames / wall_s (end-to-end, includes decode and encode).
    pub fps: f64,
    pub mean_flicker: f64,
    pub max_flicker: f64,
    pub video_dur_s: f64,
    pub audio_dur_s: f64,
    /// video_dur_s - audio_dur_s (output file, via ffprobe); 0.0 if no audio.
    pub av_delta_s: f64,
    /// Appended to to_kv() in this order. Computed on every 10th frame, only if --stats.
    pub colour_err: f64,
    pub edge_corr: f64,
    /// Mean share of cells with split == true.
    pub split_share: f64,
    /// Mean |luma(fg) - luma(bg)| (0..1) over cells with visible ink; keep it >= 0.35 so glyphs stay readable.
    pub glyph_contrast: f64,
}
impl Stats {
    /// Lines: frames=, wall_s=, fps=, mean_flicker=, max_flicker=, video_dur_s=, audio_dur_s=, av_delta_s=
    pub fn to_kv(&self) -> String {
        format!(
            "frames={}\nwall_s={:.3}\nfps={:.2}\nmean_flicker={:.5}\nmax_flicker={:.5}\nvideo_dur_s={:.3}\naudio_dur_s={:.3}\nav_delta_s={:.4}\ncolour_err={:.3}\nedge_corr={:.4}\nsplit_share={:.4}\nglyph_contrast={:.4}\n",
            self.frames, self.wall_s, self.fps, self.mean_flicker, self.max_flicker,
            self.video_dur_s, self.audio_dur_s, self.av_delta_s, self.colour_err, self.edge_corr, self.split_share, self.glyph_contrast
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flicker_bounds() {
        let a = CellGrid::new(4, 2);
        let mut b = a.clone();
        assert_eq!(flicker(&a, &b), 0.0);
        b.glyph.fill(7);
        assert_eq!(flicker(&a, &b), 1.0);
        let mut m = FlickerMeter::default();
        m.push(&a);
        m.push(&a);
        m.push(&b);
        assert_eq!((m.mean(), m.max()), (0.5, 1.0));
        // split flag / sub-glyph changes count as flicker
        let mut c = a.clone();
        c.split[0] = true;
        assert_eq!(flicker(&a, &c), 1.0 / 8.0);
        let mut d = c.clone();
        d.sub_glyph[0][3] = 9;
        assert_eq!(flicker(&c, &d), 1.0 / 8.0);
        d.glyph[0] = 5; // whole glyph is ignored while split
        d.sub_glyph[0][3] = 0;
        assert_eq!(flicker(&c, &d), 0.0);
        assert!(Stats::default().to_kv().starts_with("frames=0\nwall_s="));
    }
}
