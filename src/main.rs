//! CLI. glyphcast IN -o OUT [--cols N|auto] [--mode shape|brightness] [--no-stabilize]
//! [--encoder x264|vt] [--stats]. Plain std::env::args parsing; exit 2 on usage error.
use glyphcast::glyph::{EngineOpts, Mode, StabiliserCfg, Style};
use glyphcast::pipeline::{run, Options};
use glyphcast::types::{ColorMode, Detail};
use glyphcast::video::Encoder;
use std::process::exit;

const USAGE: &str = "usage: glyphcast IN -o OUT [--cols N] [--mode shape|brightness] [--no-stabilize] [--encoder x264|vt] [--colors fg|fgbg] [--detail adaptive|fixed] [--style ramp|shape] [--glow 0..1] [--stats]";

fn parse() -> Result<(Options, bool), String> {
    let mut a = std::env::args().skip(1);
    let (mut input, mut output, mut stats) = (None, None, false);
    let mut colors = None;
    let mut o = Options {
        input: Default::default(),
        output: Default::default(),
        cols: None,
        mode: Mode::Shape,
        stabilize: true,
        stab: StabiliserCfg::default(),
        encoder: Encoder::X264,
        colors: ColorMode::FgBg,
        detail: Detail::Adaptive,
        style: Style::Ramp,
        glow: EngineOpts::default_s2().glow,
        quality_stats: false,
    };
    while let Some(arg) = a.next() {
        let mut val = |n: &str| a.next().ok_or(format!("{n} needs a value"));
        match arg.as_str() {
            "-o" | "--output" => output = Some(val("-o")?),
            "--cols" => o.cols = Some(val("--cols")?.parse().map_err(|_| "--cols must be a positive integer")?),
            "--mode" => {
                o.mode = match val("--mode")?.as_str() {
                    "shape" => Mode::Shape,
                    "brightness" => Mode::Brightness,
                    m => return Err(format!("unknown mode `{m}` (shape|brightness)")),
                }
            }
            "--encoder" => {
                o.encoder = match val("--encoder")?.as_str() {
                    "x264" => Encoder::X264,
                    "vt" => Encoder::VideoToolbox,
                    m => return Err(format!("unknown encoder `{m}` (x264|vt)")),
                }
            }
            "--colors" => {
                colors = Some(match val("--colors")?.as_str() {
                    "fg" => ColorMode::Fg,
                    "fgbg" => ColorMode::FgBg,
                    m => return Err(format!("unknown colors `{m}` (fg|fgbg)")),
                })
            }
            "--detail" => {
                o.detail = match val("--detail")?.as_str() {
                    "adaptive" => Detail::Adaptive,
                    "fixed" => Detail::Fixed,
                    m => return Err(format!("unknown detail `{m}` (adaptive|fixed)")),
                }
            }
            "--style" => {
                o.style = match val("--style")?.as_str() {
                    "ramp" => Style::Ramp,
                    "shape" => Style::Shape,
                    m => return Err(format!("unknown style `{m}` (ramp|shape)")),
                }
            }
            "--glow" => {
                o.glow = val("--glow")?.parse().ok().filter(|g| (0.0..=1.0).contains(g)).ok_or("--glow must be a number from 0 to 1")?
            }
            "--no-stabilize" => o.stabilize = false,
            "--stats" => stats = true,
            s if s.starts_with('-') => return Err(format!("unknown option `{s}`")),
            _ if input.is_none() => input = Some(arg),
            _ => return Err("more than one input file".into()),
        }
    }
    if o.cols == Some(0) {
        return Err("--cols must be at least 1".into());
    }
    // ramp looks best as text on black; shape keeps the two-colour default
    o.colors = colors.unwrap_or(if o.style == Style::Shape { ColorMode::FgBg } else { ColorMode::Fg });
    o.quality_stats = stats;
    o.input = input.ok_or("missing input file")?.into();
    o.output = output.ok_or("missing -o OUT")?.into();
    Ok((o, stats))
}

fn main() {
    let (opts, stats) = parse().unwrap_or_else(|e| {
        eprintln!("glyphcast: {e}\n{USAGE}");
        exit(2)
    });
    match run(&opts) {
        Ok(s) => {
            if stats {
                print!("{}", s.to_kv());
            }
        }
        Err(e) => {
            eprintln!("glyphcast: {e}");
            exit(1)
        }
    }
}
