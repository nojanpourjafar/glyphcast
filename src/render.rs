//! Renderer: CellGrid -> output-resolution rgb24 frame.
use crate::glyph::GlyphAtlas;
use crate::types::*;
use rayon::prelude::*;

/// Fills `out` (size = GridSpec::output_size()): per cell, pixel = bg + (fg - bg) * coverage/255.
/// Parallel over cell rows with rayon. Err if out/grid sizes disagree.
pub fn render(grid: &CellGrid, atlas: &GlyphAtlas, out: &mut Frame) -> Result<()> {
    let (cw, ch) = (OUT_CELL_W as usize, OUT_CELL_H as usize);
    let cols = grid.cols as usize;
    let n = cols * grid.rows as usize;
    if out.w as usize != cols * cw
        || out.h as usize != grid.rows as usize * ch
        || out.data.len() != out.w as usize * out.h as usize * 3
        || grid.glyph.len() != n
        || grid.fg.len() != n
        || grid.bg.len() != n
        || grid.split.len() != n
        || grid.sub_glyph.len() != n
        || grid.sub_fg.len() != n
        || grid.sub_bg.len() != n
    {
        return Err("render: grid and output frame sizes disagree".into());
    }
    let bad = |g: u16| g as usize >= atlas.len();
    if grid.glyph.iter().any(|&g| bad(g)) || grid.sub_glyph.iter().flatten().any(|&g| bad(g)) {
        return Err("render: glyph index outside atlas".into());
    }
    let stride = cols * cw * 3;
    out.data.par_chunks_mut(stride * ch).enumerate().for_each(|(row, band)| {
        for col in 0..cols {
            let i = row * cols + col;
            let x0 = col * cw * 3;
            if grid.split[i] {
                let (sw, sh) = (SUB_CELL_W as usize, SUB_CELL_H as usize);
                for q in 0..4 {
                    let at = (q / 2) * sh * stride + x0 + (q % 2) * sw * 3;
                    blit(band, at, stride, sw, sh, atlas.bitmap_half(grid.sub_glyph[i][q]), grid.sub_fg[i][q], grid.sub_bg[i][q]);
                }
            } else {
                blit(band, x0, stride, cw, ch, atlas.bitmap(grid.glyph[i]), grid.fg[i], grid.bg[i]);
            }
        }
    });
    Ok(())
}

/// Draws one `w`x`h` coverage bitmap at byte offset `at` of a cell-row band: bg + (fg - bg) * cov / 255.
#[allow(clippy::too_many_arguments)]
fn blit(band: &mut [u8], at: usize, stride: usize, w: usize, h: usize, bmp: &[u8], fg: [u8; 3], bg: [u8; 3]) {
    for y in 0..h {
        let px = &mut band[at + y * stride..][..w * 3];
        for (p, &c) in px.as_chunks_mut::<3>().0.iter_mut().zip(&bmp[y * w..][..w]) {
            let c = c as i32;
            for k in 0..3 {
                let (f, b) = (fg[k] as i32, bg[k] as i32);
                p[k] = (b + ((f - b) * c + if f >= b { 127 } else { -127 }) / 255) as u8;
            }
        }
    }
}
