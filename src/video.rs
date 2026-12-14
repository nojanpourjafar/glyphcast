//! Video I/O via ffmpeg child processes.
use crate::types::*;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread::JoinHandle;

fn tool(env: &str, name: &str, sibling_of: Option<PathBuf>) -> PathBuf {
    if let Some(p) = std::env::var_os(env) {
        return p.into();
    }
    if let Some(f) = sibling_of {
        let s = f.with_file_name(name);
        if s.exists() {
            return s;
        }
    }
    name.into()
}

/// ffmpeg binary: $GLYPHCAST_FFMPEG if set, else "ffmpeg" on PATH.
pub fn ffmpeg_path() -> PathBuf {
    tool("GLYPHCAST_FFMPEG", "ffmpeg", None)
}
/// ffprobe: $GLYPHCAST_FFPROBE, else sibling of $GLYPHCAST_FFMPEG, else "ffprobe" on PATH.
pub fn ffprobe_path() -> PathBuf {
    let sib = std::env::var_os("GLYPHCAST_FFMPEG").map(PathBuf::from);
    tool("GLYPHCAST_FFPROBE", "ffprobe", sib)
}

fn spawn(cmd: &mut Command, path: &Path) -> Result<Child> {
    cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!(
                "cannot run `{}`: not found. Install ffmpeg or set GLYPHCAST_FFMPEG / GLYPHCAST_FFPROBE",
                path.display()
            )
            .into()
        } else {
            format!("cannot run `{}`: {e}", path.display()).into()
        }
    })
}

fn ffprobe(args: &[&str], file: &Path) -> Result<String> {
    let p = ffprobe_path();
    let out = spawn(
        Command::new(&p)
            .args(["-v", "error"])
            .args(args)
            .args(["-of", "default=nw=1"])
            .arg(file)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
        &p,
    )?
    .wait_with_output()?;
    if !out.status.success() {
        return Err(format!(
            "ffprobe failed on {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn kv<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
}
fn num(text: &str, key: &str) -> Option<f64> {
    kv(text, key)?.parse().ok()
}

/// ffprobe the first video stream (r_frame_rate as exact rational) and audio presence.
pub fn probe(input: &Path) -> Result<VideoInfo> {
    let v = ffprobe(
        &["-select_streams", "v:0", "-show_entries", "stream=width,height,r_frame_rate,duration:format=duration"],
        input,
    )?;
    let bad = || format!("{}: no readable video stream", input.display());
    let width = num(&v, "width").ok_or_else(bad)? as u32;
    let height = num(&v, "height").ok_or_else(bad)? as u32;
    let (n, d) = kv(&v, "r_frame_rate").and_then(|r| r.split_once('/')).ok_or_else(bad)?;
    let fps = Rational { num: n.parse()?, den: d.parse()? };
    if fps.num == 0 || fps.den == 0 {
        return Err(format!("{}: unusable frame rate", input.display()).into());
    }
    // stream duration is N/A in some containers; fall back to the container's.
    let duration_s = num(&v, "duration").or_else(|| {
        v.lines().rev().find_map(|l| l.strip_prefix("duration=")?.parse().ok())
    });
    let duration_s = duration_s.unwrap_or(0.0);
    let a = ffprobe(&["-select_streams", "a:0", "-show_entries", "stream=codec_type"], input)?;
    Ok(VideoInfo {
        width,
        height,
        fps,
        frames: (duration_s * fps.as_f64()).round() as u64,
        duration_s,
        has_audio: a.contains("codec_type=audio"),
    })
}

/// (video_s, audio_s) stream durations of a file via ffprobe; audio None if absent.
pub fn stream_durations(file: &Path) -> Result<(f64, Option<f64>)> {
    let dur = |sel: &str| -> Result<Option<f64>> {
        let t = ffprobe(&["-select_streams", sel, "-show_entries", "stream=duration"], file)?;
        Ok(num(&t, "duration"))
    };
    let v = dur("v:0")?.ok_or_else(|| format!("{}: no video duration", file.display()))?;
    Ok((v, dur("a:0")?))
}

/// Drains a child's stderr on a thread so a full pipe cannot deadlock it.
fn drain(child: &mut Child) -> JoinHandle<String> {
    let mut e = child.stderr.take().expect("stderr piped");
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = e.read_to_string(&mut s);
        s
    })
}

/// Decodes to CFR rgb24 at `size` (= GridSpec::analysis_size()).
pub struct FrameReader {
    child: Child,
    out: ChildStdout,
    err: Option<JoinHandle<String>>,
    size: (u32, u32),
}
impl FrameReader {
    pub fn open(input: &Path, info: &VideoInfo, size: (u32, u32)) -> Result<Self> {
        let p = ffmpeg_path();
        let mut child = spawn(
            Command::new(&p)
                .args(["-v", "error", "-nostdin", "-i"])
                .arg(input)
                .args(["-an", "-vf"])
                .arg(format!("fps={}/{},scale={}x{}:flags=area", info.fps.num, info.fps.den, size.0, size.1))
                .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
            &p,
        )?;
        let out = child.stdout.take().expect("stdout piped");
        let err = Some(drain(&mut child));
        Ok(FrameReader { child, out, err, size })
    }

    /// Fills `f` (must already be `size`). Ok(false) at EOF. Reuses the caller's buffer.
    pub fn read_into(&mut self, f: &mut Frame) -> Result<bool> {
        f.w = self.size.0;
        f.h = self.size.1;
        f.data.resize((f.w * f.h * 3) as usize, 0);
        let mut got = 0;
        while got < f.data.len() {
            match self.out.read(&mut f.data[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        if got == f.data.len() {
            return Ok(true);
        }
        let status = self.child.wait()?;
        let stderr = self.err.take().and_then(|h| h.join().ok()).unwrap_or_default();
        if !status.success() {
            return Err(format!("ffmpeg decode failed ({status}): {}", tail(&stderr)).into());
        }
        Ok(false) // a trailing partial frame (got > 0) is dropped
    }

    /// Next frame, or Ok(None) at EOF. Err if ffmpeg exits non-zero (stderr included in message).
    pub fn next_frame(&mut self) -> Result<Option<Frame>> {
        let mut f = Frame::new(self.size.0, self.size.1);
        Ok(self.read_into(&mut f)?.then_some(f))
    }
}
impl Drop for FrameReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoder {
    /// libx264 -preset veryfast -crf 20 (default; works on CI).
    X264,
    /// h264_videotoolbox -b:v 12M (macOS only, opt-in).
    VideoToolbox,
}

/// Encodes rgb24 frames from stdin, CFR, yuv420p, muxing the input's audio untouched.
pub struct FrameWriter {
    child: Child,
    stdin: Option<ChildStdin>,
    err: Option<JoinHandle<String>>,
    size: (u32, u32),
}
/// Last few lines of ffmpeg's stderr, joined for a one-line error.
fn tail(s: &str) -> String {
    let l: Vec<&str> = s.trim().lines().collect();
    l[l.len().saturating_sub(5)..].join(" | ")
}
impl FrameWriter {
    pub fn create(
        output: &Path,
        audio_from: &Path,
        size: (u32, u32),
        scale_to: Option<(u32, u32)>,
        fps: Rational,
        enc: Encoder,
    ) -> Result<Self> {
        let p = ffmpeg_path();
        let mut c = Command::new(&p);
        c.args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s"])
            .arg(format!("{}x{}", size.0, size.1))
            .arg("-r")
            .arg(format!("{}/{}", fps.num, fps.den))
            .args(["-i", "-", "-i"])
            .arg(audio_from)
            .args(["-map", "0:v", "-map", "1:a?"]);
        match enc {
            Encoder::X264 => c.args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20"]),
            Encoder::VideoToolbox => {
                // shortcut: vt can drift ~1.5 frames from the audio over minutes, switch to x264 or fix timestamps when someone needs vt
                eprintln!("glyphcast: warning: --encoder vt can drift up to ~0.05 s from the audio; use x264 for exact sync");
                c.args(["-c:v", "h264_videotoolbox", "-b:v", "12M"])
            }
        };
        // no -shortest: older ffmpeg drops the last video frame(s) with it when the audio ends a hair early
        if let Some((w, h)) = scale_to {
            c.arg("-vf").arg(format!("scale={w}:{h}:flags=lanczos"));
        }
        c.args(["-pix_fmt", "yuv420p", "-c:a", "copy", "-movflags", "+faststart"])
            .arg(output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = spawn(&mut c, &p)?;
        let stdin = child.stdin.take();
        let err = Some(drain(&mut child));
        Ok(FrameWriter { child, stdin, err, size })
    }

    pub fn write_frame(&mut self, f: &Frame) -> Result<()> {
        if (f.w, f.h) != self.size {
            return Err(format!("frame {}x{} != writer {}x{}", f.w, f.h, self.size.0, self.size.1).into());
        }
        let r = self.stdin.as_mut().ok_or("writer already finished")?.write_all(&f.data);
        if let Err(e) = r {
            // The encoder died: report its real stderr, not just the broken pipe.
            drop(self.stdin.take());
            let _ = self.child.wait();
            let stderr = self.err.take().and_then(|h| h.join().ok()).unwrap_or_default();
            return Err(format!("ffmpeg encode failed ({e}): {}", tail(&stderr)).into());
        }
        Ok(())
    }

    /// Close stdin, wait, Err on non-zero exit.
    pub fn finish(mut self) -> Result<()> {
        drop(self.stdin.take());
        let status = self.child.wait()?;
        let stderr = self.err.take().and_then(|h| h.join().ok()).unwrap_or_default();
        if !status.success() {
            return Err(format!("ffmpeg encode failed ({status}): {}", tail(&stderr)).into());
        }
        Ok(())
    }
}
