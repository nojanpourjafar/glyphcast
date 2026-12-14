//! Shared types used across the crate.

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Output cell size in pixels (font is rasterised at this size). about 2:3 aspect (tight line spacing), both even.
pub const OUT_CELL_W: u32 = 8;
pub const OUT_CELL_H: u32 = 12;
/// Analysis cell size in pixels: the reader scales the source to cols*AN_CELL_W x rows*AN_CELL_H.
pub const AN_CELL_W: u32 = 4;
pub const AN_CELL_H: u32 = 6;

/// Sub-glyph size when a cell is split 2x2 (half of OUT_CELL). Atlas provides bitmap_half().
pub const SUB_CELL_W: u32 = OUT_CELL_W / 2;
pub const SUB_CELL_H: u32 = OUT_CELL_H / 2;

/// Cell colouring. FgBg: fg = mean of source pixels under the glyph ink, bg = mean of the rest
/// (cell average then matches the source). Fg: bg stays black (the plain one-colour look).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMode {
    Fg,
    FgBg,
}
/// Adaptive: high-detail cells split into 2x2 half-size glyphs. Fixed: never split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Adaptive,
    Fixed,
}

/// Exact rational frame rate (e.g. 30000/1001). Pass as "num/den" to ffmpeg, never as float.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rational {
    pub num: u32,
    pub den: u32,
}
impl Rational {
    pub fn as_f64(self) -> f64 {
        self.num as f64 / self.den as f64
    }
}

/// What ffprobe says about the input.
#[derive(Clone, Debug)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    /// Estimate (duration * fps); the reader's actual count is authoritative.
    pub frames: u64,
    pub duration_s: f64,
    pub has_audio: bool,
}

/// Packed RGB, 3 bytes per pixel, row-major, no padding: data.len() == w*h*3.
#[derive(Clone, Debug)]
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}
impl Frame {
    pub fn new(w: u32, h: u32) -> Self {
        Frame { w, h, data: vec![0; (w * h * 3) as usize] }
    }
}

/// Grid geometry derived from the source and the requested column count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSpec {
    pub cols: u32,
    pub rows: u32,
}
impl GridSpec {
    /// rows = round(cols * OUT_CELL_W * src_h / (src_w * OUT_CELL_H)), at least 1.
    pub fn for_video(info: &VideoInfo, cols: u32) -> Self {
        let r = (cols as f64 * OUT_CELL_W as f64 * info.height as f64)
            / (info.width as f64 * OUT_CELL_H as f64);
        GridSpec { cols, rows: (r.round() as u32).max(1) }
    }
    /// Size the reader must deliver (rgb24).
    pub fn analysis_size(&self) -> (u32, u32) {
        (self.cols * AN_CELL_W, self.rows * AN_CELL_H)
    }
    /// Size the reader must deliver for a detail mode: Fixed = analysis_size(); Adaptive = 2x in both
    /// axes (cell 8x16 px = four 4x8 blocks, so each potential sub-glyph gets full-size features).
    pub fn analysis_size_for(&self, d: Detail) -> (u32, u32) {
        let (w, h) = self.analysis_size();
        if d == Detail::Adaptive { (w * 2, h * 2) } else { (w, h) }
    }
    /// Size the renderer produces and the writer encodes (always even).
    pub fn output_size(&self) -> (u32, u32) {
        (self.cols * OUT_CELL_W, self.rows * OUT_CELL_H)
    }
}

/// Glyph decision for a whole frame. Row-major vectors of length cols*rows.
#[derive(Clone, Debug, PartialEq)]
pub struct CellGrid {
    pub cols: u32,
    pub rows: u32,
    /// Index into the GlyphAtlas.
    pub glyph: Vec<u16>,
    pub fg: Vec<[u8; 3]>,
    /// Background per cell; black in Fg mode.
    pub bg: Vec<[u8; 3]>,
    /// Adaptive detail: true = cell shows 4 half-size glyphs from the sub_* arrays (the whole-cell
    /// glyph/fg/bg are then ignored by the renderer but must stay valid). Always false in Fixed.
    pub split: Vec<bool>,
    /// Sub-cell order: top-left, top-right, bottom-left, bottom-right. Index into the atlas.
    pub sub_glyph: Vec<[u16; 4]>,
    pub sub_fg: Vec<[[u8; 3]; 4]>,
    pub sub_bg: Vec<[[u8; 3]; 4]>,
}
impl CellGrid {
    pub fn new(cols: u32, rows: u32) -> Self {
        let n = (cols * rows) as usize;
        CellGrid {
            cols,
            rows,
            glyph: vec![0; n],
            fg: vec![[0; 3]; n],
            bg: vec![[0; 3]; n],
            split: vec![false; n],
            sub_glyph: vec![[0; 4]; n],
            sub_fg: vec![[[0; 3]; 4]; n],
            sub_bg: vec![[[0; 3]; 4]; n],
        }
    }
}
