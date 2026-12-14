//! End-to-end tests on lavfi-generated clips (never committed). Skipped if ffmpeg is missing.
use glyphcast::glyph::{Mode, StabiliserCfg};
use glyphcast::pipeline::{run, Options};
use glyphcast::types::{ColorMode, Detail};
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
        cols: 80,
        mode,
        stabilize,
        stab: StabiliserCfg::default(),
        encoder: Encoder::X264,
        colors: ColorMode::Fg,
        detail: Detail::Fixed,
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
    // rows = round(80*12*360/(640*24)) = 23 (22.5 rounds up)
    let info = probe(&o.output).unwrap();
    assert_eq!((info.width, info.height), (960, 23 * 24));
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
