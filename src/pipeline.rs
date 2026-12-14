//! Pipeline: reader thread -> engine (rayon) -> render -> writer thread.
use crate::glyph::{bloom, EngineOpts, GlyphEngine, Mode, StabiliserCfg, Style};
use crate::metrics::{colour_error, edge_correlation, glyph_contrast, FlickerMeter, Stats};
use crate::render::render;
use crate::types::*;
use crate::video::{probe, stream_durations, Encoder, FrameReader, FrameWriter};
use std::path::PathBuf;
use std::sync::mpsc::{channel, sync_channel};
use std::time::Instant;

const DEPTH: usize = 4;
const MAX_SIDE: u32 = 1920;

#[derive(Clone, Debug)]
pub struct Options {
    pub input: PathBuf,
    pub output: PathBuf,
    /// Default 160.
    /// None = auto: one 8 px cell per 8 source pixels, 80..=240 columns.
    pub cols: Option<u32>,
    pub mode: Mode,
    pub stabilize: bool,
    pub stab: StabiliserCfg,
    pub encoder: Encoder,
    pub colors: ColorMode,
    pub detail: Detail,
    pub style: Style,
    /// Bloom strength after rendering, 0 = off (default EngineOpts::default_s2().glow).
    pub glow: f32,
    /// Compute colour_err / edge_corr on every 10th frame (--stats only; costs render-side time).
    pub quality_stats: bool,
}

/// Runs the whole conversion (bounded channels, depth ~4). Always returns Stats; the CLI prints
/// them only with --stats. av_delta_s comes from video::stream_durations(output).
pub fn run(opts: &Options) -> Result<Stats> {
    let t0 = Instant::now();
    if opts.cols == Some(0) {
        return Err("--cols must be at least 1".into());
    }
    same_file_check(&opts.input, &opts.output)?;
    let info = probe(&opts.input)?;
    // Cap the output's long side at 1920 (portrait input would otherwise be 3408 tall): fewer columns.
    let (tw, th) = target_size(&info);
    let mut cols = opts.cols.unwrap_or_else(|| ((tw as f64 / OUT_CELL_W as f64).round() as u32).clamp(80, 240));
    let mut spec = GridSpec::for_video(&info, cols);
    while cols > 1 && spec.output_size().0.max(spec.output_size().1) > MAX_SIDE {
        cols -= 1;
        spec = GridSpec::for_video(&info, cols);
    }
    let (an, out_size) = (spec.analysis_size_for(opts.detail), spec.output_size());
    let mut engine = GlyphEngine::with_opts(
        spec,
        opts.mode,
        opts.stabilize,
        opts.stab,
        EngineOpts { colors: opts.colors, detail: opts.detail, style: opts.style, ..EngineOpts::default_s2() },
    )?;
    let mut reader = FrameReader::open(&opts.input, &info, an)?;
    // A frame smaller than the source is scaled up (lanczos) in the encoder so the video keeps its size.
    let scale = (out_size.0 < tw || out_size.1 < th).then_some((tw, th));
    let mut writer = FrameWriter::create(&opts.output, &opts.input, out_size, scale, info.fps, opts.encoder)?;

    // Buffers circulate: free_* channels return them so the hot path never allocates frames.
    let (in_tx, in_rx) = sync_channel::<Result<Frame>>(DEPTH);
    let (in_free_tx, in_free_rx) = channel::<Frame>();
    let (out_tx, out_rx) = sync_channel::<Frame>(DEPTH);
    let (out_free_tx, out_free_rx) = channel::<Frame>();
    for _ in 0..DEPTH + 2 {
        in_free_tx.send(Frame::new(an.0, an.1))?;
        out_free_tx.send(Frame::new(out_size.0, out_size.1))?;
    }

    let mut meter = FlickerMeter::default();
    let mut frames = 0u64;
    let (mut split_sum, mut q_n, mut q_col, mut q_edge, mut q_ct) = (0.0f64, 0u32, 0.0f64, 0.0f64, 0.0f64);
    let work = std::thread::scope(|s| -> Result<()> {
        s.spawn(move || {
            while let Ok(mut f) = in_free_rx.recv() {
                match reader.read_into(&mut f) {
                    Ok(true) => {
                        if in_tx.send(Ok(f)).is_err() {
                            break;
                        }
                    }
                    Ok(false) => break,
                    Err(e) => {
                        let _ = in_tx.send(Err(e));
                        break;
                    }
                }
            }
        });
        let w = s.spawn(move || -> Result<()> {
            while let Ok(f) = out_rx.recv() {
                writer.write_frame(&f)?;
                let _ = out_free_tx.send(f);
            }
            writer.finish()
        });
        let mut prod = || -> Result<()> {
            while let Ok(item) = in_rx.recv() {
                let f = item?;
                let grid = engine.process(&f)?;
                // writer died: its error is reported below, stop feeding it.
                let Ok(mut o) = out_free_rx.recv() else { break };
                render(&grid, engine.atlas(), &mut o)?;
                if opts.glow > 0.0 {
                    bloom(&mut o, opts.glow);
                }
                if opts.quality_stats && frames.is_multiple_of(10) {
                    q_col += colour_error(&o, &f, &spec);
                    q_edge += edge_correlation(&o, &f);
                    q_ct += glyph_contrast(&grid, engine.atlas());
                    q_n += 1;
                }
                split_sum += grid.split.iter().filter(|&&b| b).count() as f64 / grid.split.len() as f64;
                let _ = in_free_tx.send(f);
                meter.push(&grid);
                frames += 1;
                if out_tx.send(o).is_err() {
                    break;
                }
            }
            Ok(())
        };
        let r = prod();
        drop(out_tx); // lets the writer finish; also unblocks it if we bailed on an error
        drop(in_rx);
        let wr = w.join().map_err(|_| "writer thread panicked")?;
        wr.and(r)
    });
    work?;

    let wall_s = t0.elapsed().as_secs_f64();
    let (video_dur_s, audio) = stream_durations(&opts.output)?;
    let audio_dur_s = audio.unwrap_or(0.0);
    Ok(Stats {
        frames,
        wall_s,
        fps: frames as f64 / wall_s,
        mean_flicker: meter.mean(),
        max_flicker: meter.max(),
        video_dur_s,
        audio_dur_s,
        av_delta_s: if audio.is_some() { video_dur_s - audio_dur_s } else { 0.0 },
        colour_err: q_col / q_n.max(1) as f64,
        edge_corr: q_edge / q_n.max(1) as f64,
        split_share: split_sum / frames.max(1) as f64,
        glyph_contrast: q_ct / q_n.max(1) as f64,
    })
}

/// Refuses an output that resolves to the input (ffmpeg -y would overwrite the source mid-decode).
/// The output may not exist yet, so compare canonical parent + file name.
fn same_file_check(input: &std::path::Path, output: &std::path::Path) -> Result<()> {
    let inp = std::fs::canonicalize(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let name = output.file_name().ok_or("output path has no file name")?;
    let parent = match output.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => std::path::Path::new("."),
    };
    let parent = std::fs::canonicalize(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let out = parent.join(name);
    // canonicalising resolves a symlinked output too, when it exists
    let out = std::fs::canonicalize(&out).unwrap_or(out);
    if out == inp {
        return Err(format!("output {} is the same file as the input", output.display()).into());
    }
    Ok(())
}

/// Source size with the long side capped at MAX_SIDE, aspect kept, both dimensions even.
fn target_size(info: &VideoInfo) -> (u32, u32) {
    let k = (MAX_SIDE as f64 / info.width.max(info.height) as f64).min(1.0);
    let even = |v: u32| (((v as f64 * k).round() as u32) & !1).max(2);
    (even(info.width), even(info.height))
}
