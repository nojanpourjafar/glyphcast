//! End-to-end tests on lavfi-generated clips (never committed). Skipped if ffmpeg is missing.
use glyphcast::glyph::{Mode, StabiliserCfg, Style};
use glyphcast::pipeline::{run, Options};
use glyphcast::types::{ColorMode, Detail, GridSpec};
use glyphcast::video::{ffmpeg_path, probe, stream_durations, Encoder};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const FPS: f64 = 30.0;
const SINE: [&str; 4] = ["-f", "lavfi", "-i", "sine=f=440:duration=2"];

fn have_ffmpeg() -> bool {
    Command::new(ffmpeg_path()).arg("-version").output().is_ok()
}

fn dir() -> &'static Path {
    static D: OnceLock<PathBuf> = OnceLock::new();
    D.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("glyphcast-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    })
}

/// Generates `name.mp4` (2 s, 640x360@30, sine audio) from extra input/filter args.
fn gen(name: &str, video_args: &[&str], out_args: &[&str]) -> PathBuf {
    let out = dir().join(format!("{name}.mp4"));
    let st = Command::new(ffmpeg_path())
        .args(["-v", "error", "-y"])
        .args(video_args)
        .args(SINE)
        .args(out_args)
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
        .arg(&out)
        .status()
        .unwrap();
    assert!(st.success(), "clip generation failed");
    out
}

/// Generated once per kind: parallel tests must not rewrite a clip another test is reading.
fn clip(kind: &str) -> PathBuf {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = dir().join(format!("{kind}.mp4"));
    if f.exists() {
        return f;
    }
    make_clip(kind)
}

fn make_clip(kind: &str) -> PathBuf {
    let src = "testsrc2=size=640x360:rate=30:duration=2";
    match kind {
        "static" => gen(kind, &["-f", "lavfi", "-i", src], &[]),
        "pan" => gen(kind, &["-f", "lavfi", "-i", &format!("{src},crop=iw-64:ih-64:x='t*8':y=0,scale=640:360")], &[]),
        "portrait" => gen(kind, &["-f", "lavfi", "-i", "testsrc2=size=720x1280:rate=30:duration=1"], &[]),
        _ => gen(
            kind,
            &["-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=1", "-f", "lavfi", "-i",
              "mandelbrot=size=640x360:rate=30"],
            &["-filter_complex", "[1:v]trim=duration=1,setpts=PTS-STARTPTS[b];[0:v][b]concat=n=2:v=1:a=0[v]",
              "-map", "[v]", "-map", "2:a"],
        ),
    }
}

fn opts(input: &Path, tag: &str, mode: Mode, stabilize: bool) -> Options {
    Options {
        input: input.into(),
        output: dir().join(format!("{tag}.mp4")),
        cols: Some(80),
        mode,
        stabilize,
        stab: StabiliserCfg::default(),
        encoder: Encoder::X264,
        colors: ColorMode::Fg,
        detail: Detail::Fixed,
        glow: 0.0, // the metrics below compare glyph/colour decisions, not bloom
        style: Style::Shape, // edge/flicker checks are about shape fidelity; ramp has its own smoke test
        quality_stats: false,
    }
}

fn frames_in(file: &Path) -> u64 {
    let o = Command::new(ffmpeg_path().with_file_name("ffprobe"))
        .args(["-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries",
               "stream=nb_read_frames", "-of", "csv=p=0"])
        .arg(file)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().parse().unwrap()
}

#[test]
fn probe_reads_clip() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    let i = probe(&clip("static")).unwrap();
    assert_eq!((i.width, i.height, i.fps.num, i.fps.den, i.has_audio), (640, 360, 30, 1, true));
}

#[test]
fn missing_input_is_an_error() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    assert!(probe(Path::new("/nonexistent.mp4")).is_err());
}

#[test]
fn e2e_brightness_av_and_frame_count() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    let input = clip("static");
    let o = opts(&input, "e2e", Mode::Brightness, false);
    let s = run(&o).unwrap();
    // the grid's output is the source size here (80 cols x 8 px = 640 wide), derived from the constants
    let src = probe(&input).unwrap();
    let (w, h) = GridSpec::for_video(&src, 80).output_size();
    let info = probe(&o.output).unwrap();
    assert_eq!((info.width, info.height), (w.max(src.width), h.max(src.height)));
    assert!(info.has_audio);
    assert_eq!(frames_in(&o.output), frames_in(&input));
    assert_eq!(s.frames, frames_in(&input));
    let (v, a) = stream_durations(&o.output).unwrap();
    assert!(a.is_some() && (v - a.unwrap()).abs() < 1.0 / FPS, "av delta {} s", s.av_delta_s);
    assert!(s.av_delta_s.abs() < 1.0 / FPS);
}

/// Shape + stabiliser vs the brightness baseline.
#[test]
fn flicker_halved_and_cut_is_clean() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    for kind in ["static", "pan"] {
        let c = clip(kind);
        let base = run(&opts(&c, &format!("{kind}-base"), Mode::Brightness, false)).unwrap();
        let new = run(&opts(&c, &format!("{kind}-new"), Mode::Shape, true)).unwrap();
        assert!(new.mean_flicker <= 0.5 * base.mean_flicker + 1e-9,
            "{kind}: {} vs baseline {}", new.mean_flicker, base.mean_flicker);
    }
    let c = clip("cut");
    // shape mode keeps flat areas' glyph across a cut, so compare against shape unstabilised
    let base = run(&opts(&c, "cut-base", Mode::Shape, false)).unwrap();
    let new = run(&opts(&c, "cut-new", Mode::Shape, true)).unwrap();
    assert!(new.max_flicker >= 0.9 * base.max_flicker, "cut: {} vs {}", new.max_flicker, base.max_flicker);
}

#[test]
fn output_equal_to_input_is_refused() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    let input = clip("static");
    let before = std::fs::metadata(&input).unwrap().len();
    let mut o = opts(&input, "unused", Mode::Brightness, false);
    o.output = dir().join(".").join("static.mp4");
    let e = run(&o).unwrap_err().to_string();
    assert!(e.contains("same file"), "{e}");
    assert_eq!(std::fs::metadata(&input).unwrap().len(), before);
}

fn s2(c: &Path, tag: &str, colors: ColorMode, detail: Detail) -> glyphcast::metrics::Stats {
    let mut o = opts(c, tag, Mode::Shape, true);
    (o.colors, o.detail, o.quality_stats) = (colors, detail, true);
    run(&o).unwrap()
}

/// Two-colour cells cut colour error by 25% at no more than 1.5x wall time.
#[test]
fn fgbg_colour_error_and_time() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    let c = clip("static");
    let fg = s2(&c, "colour-fg", ColorMode::Fg, Detail::Fixed);
    let bg = s2(&c, "colour-fgbg", ColorMode::FgBg, Detail::Fixed);
    assert!(bg.colour_err <= 0.75 * fg.colour_err, "colour_err fgbg {} vs fg {}", bg.colour_err, fg.colour_err);
    // wall time includes ffprobe/clip startup, so allow slack on a 2 s clip
    assert!(bg.wall_s <= 1.5 * fg.wall_s + 0.5, "wall fgbg {} vs fg {}", bg.wall_s, fg.wall_s);
}

/// Adaptive detail beats the fixed grid on edge fidelity; flicker stays at most half the baseline.
#[test]
fn adaptive_edges_and_flicker() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    for kind in ["static", "pan"] {
        let c = clip(kind);
        let fixed = s2(&c, "detail-fixed", ColorMode::FgBg, Detail::Fixed);
        let ad = s2(&c, "detail-ad", ColorMode::FgBg, Detail::Adaptive);
        let base = run(&opts(&c, "detail-base", Mode::Brightness, false)).unwrap();
        assert!(ad.edge_corr > fixed.edge_corr, "{kind}: edge adaptive {} vs fixed {}", ad.edge_corr, fixed.edge_corr);
        assert!(ad.mean_flicker <= 0.5 * base.mean_flicker + 1e-9, "{kind}: flicker {} vs base {}", ad.mean_flicker, base.mean_flicker);
    }
}

/// portrait input must not blow the output past 1920 on the long side.
#[test]
fn portrait_output_is_capped() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    let mut o = opts(&clip("portrait"), "portrait-out", Mode::Brightness, false);
    o.cols = Some(160);
    run(&o).unwrap();
    let i = probe(&o.output).unwrap();
    assert!(i.width.max(i.height) <= 1920 && i.width.is_multiple_of(2) && i.height.is_multiple_of(2), "{}x{}", i.width, i.height);
}

#[test]
fn ramp_style_renders() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    let mut o = opts(&clip("static"), "ramp", Mode::Shape, true);
    o.style = Style::Ramp;
    let s = run(&o).unwrap();
    assert!(s.frames > 0 && s.mean_flicker < 0.5, "ramp: {} frames, flicker {}", s.frames, s.mean_flicker);
}

/// A grid smaller than the source is scaled up so the video keeps the source size.
#[test]
fn small_grid_is_scaled_to_source_size() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    let mut o = opts(&clip("static"), "upscale", Mode::Brightness, false);
    o.cols = Some(40);
    run(&o).unwrap();
    let i = probe(&o.output).unwrap();
    assert_eq!((i.width, i.height), (640, 360));
}

/// No --cols: auto picks columns from the source width (640 px -> 80 cols, the lower clamp).
#[test]
fn auto_cols_keeps_source_size() {
    if !have_ffmpeg() { eprintln!("skip: no ffmpeg"); return; }
    let mut o = opts(&clip("static"), "auto", Mode::Brightness, false);
    o.cols = None;
    run(&o).unwrap();
    let i = probe(&o.output).unwrap();
    assert_eq!((i.width, i.height), (640, 360));
}
