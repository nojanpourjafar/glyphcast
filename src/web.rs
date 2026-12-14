//! Browser bindings (feature `web`, target wasm32). The page draws each video frame onto a canvas of
//! `analysis_width() x analysis_height()` pixels, passes its RGBA bytes to `process_rgba`, and paints the
//! returned RGBA frame (`width() x height()`) on the preview canvas.
use crate::glyph::{bloom, EngineOpts, GlyphEngine, Mode, StabiliserCfg, Style};
use crate::render::render;
use crate::types::*;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Engine {
    eng: GlyphEngine,
    spec: GridSpec,
    detail: Detail,
    cfg: (ColorMode, Detail, Style),
    glow: f32,
    out: Frame,
    inp: Frame,
}

type R<T> = std::result::Result<T, JsError>;

fn js(e: Box<dyn std::error::Error + Send + Sync>) -> JsError {
    JsError::new(&e.to_string())
}

#[wasm_bindgen]
impl Engine {
    /// `colors`: 0 = fg only, 1 = fg+bg. `detail`: 0 = fixed, 1 = adaptive. `style`: 0 = letter shapes, 1 = ascii ramp. `src_w/src_h`: the video's pixel size
    /// (only the aspect ratio matters).
    #[wasm_bindgen(constructor)]
    pub fn new(cols: u32, colors: u8, detail: u8, style: u8, glow: f32, src_w: u32, src_h: u32) -> R<Engine> {
        if cols == 0 || src_w == 0 || src_h == 0 {
            return Err(JsError::new("cols and video size must be non-zero"));
        }
        let info = VideoInfo {
            width: src_w,
            height: src_h,
            fps: Rational { num: 30, den: 1 },
            frames: 0,
            duration_s: 0.0,
            has_audio: false,
        };
        let spec = GridSpec::for_video(&info, cols);
        let (cm, dt) = (
            if colors == 0 { ColorMode::Fg } else { ColorMode::FgBg },
            if detail == 0 { Detail::Fixed } else { Detail::Adaptive },
        );
        let st = if style == 0 { Style::Shape } else { Style::Ramp };
        let opts = EngineOpts { colors: cm, detail: dt, style: st, ..EngineOpts::default_s2() };
        let eng = GlyphEngine::with_opts(spec, Mode::Shape, true, StabiliserCfg::default(), opts).map_err(js)?;
        let (aw, ah) = spec.analysis_size_for(dt);
        let (ow, oh) = spec.output_size();
        Ok(Engine { eng, spec, detail: dt, cfg: (cm, dt, st), glow: glow.clamp(0.0, 1.0), out: Frame::new(ow, oh), inp: Frame::new(aw, ah) })
    }
    /// Size of the RGBA frame the page must pass in.
    pub fn analysis_width(&self) -> u32 {
        self.spec.analysis_size_for(self.detail).0
    }
    pub fn analysis_height(&self) -> u32 {
        self.spec.analysis_size_for(self.detail).1
    }
    /// Size of the RGBA frame returned.
    pub fn width(&self) -> u32 {
        self.spec.output_size().0
    }
    pub fn height(&self) -> u32 {
        self.spec.output_size().1
    }
    /// Number of cell rows in the output.
    pub fn rows(&self) -> u32 {
        self.spec.rows
    }
    /// Bloom strength 0..1, applies from the next frame (no rebuild needed).
    pub fn set_glow(&mut self, glow: f32) {
        self.glow = glow.clamp(0.0, 1.0);
    }
    /// Forget temporal state (call after a seek, so the stabiliser does not blend unrelated frames).
    pub fn reset(&mut self) -> R<()> {
        let opts = EngineOpts { colors: self.cfg.0, detail: self.cfg.1, style: self.cfg.2, ..EngineOpts::default_s2() };
        self.eng = GlyphEngine::with_opts(self.spec, Mode::Shape, true, StabiliserCfg::default(), opts).map_err(js)?;
        Ok(())
    }
    /// `rgba` = analysis_width*analysis_height*4 bytes. Returns width*height*4 RGBA bytes (alpha 255).
    pub fn process_rgba(&mut self, rgba: &[u8]) -> R<Vec<u8>> {
        if rgba.len() != self.inp.data.len() / 3 * 4 {
            return Err(JsError::new("wrong input size; use analysis_width/height"));
        }
        for (d, s) in self.inp.data.chunks_exact_mut(3).zip(rgba.chunks_exact(4)) {
            d.copy_from_slice(&s[..3]);
        }
        let grid = self.eng.process(&self.inp).map_err(js)?;
        render(&grid, self.eng.atlas(), &mut self.out).map_err(js)?;
        if self.glow > 0.0 {
            bloom(&mut self.out, self.glow);
        }
        let mut v = Vec::with_capacity(self.out.data.len() / 3 * 4);
        for p in self.out.data.chunks_exact(3) {
            v.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
        Ok(v)
    }
}
