# glyphcast

Turns any video into a colour ASCII art video. I made it for music videos: you give it the mp4, it gives you back the same video drawn entirely in text characters, colours kept, original audio on top.

**Try it in your browser: https://nojanpourjafar.github.io/glyphcast/** (runs entirely in the tab with WebAssembly, nothing gets uploaded)

Most ascii video converters I tried pick each character by brightness only, so outlines go mushy and the characters shimmer from one frame to the next. This one tries to fix both.

## how it works

1. ffmpeg decodes the video into raw frames and pipes them in.
2. Each frame is cut into a grid of cells. For every cell I sample a few points (2x3) and compare that little shape against every character in the font, also sampled the same way, then pick the closest one. So a diagonal edge actually becomes `/` instead of whatever character happens to have the right brightness.
3. A character only changes when the new best match beats the current one by a clear margin. That's what stops the shimmer. A scene cut resets everything so cuts still look like cuts.
4. Each cell gets a foreground colour (the pixels under the character's ink) and a dimmed background colour (the rest), so the colours stay close to the original but the characters are still readable.
5. Cells with a lot of detail split into four half-size characters, flat cells stay one character and get a quiet texture (`. : - +`) instead of a wall of `B`s and `Q`s.
6. The frames are drawn with an embedded font (DejaVu Sans Mono) and piped back into ffmpeg, which muxes in the original audio.

It runs on the cpu across all cores with rayon. On my M2 a busy 3 minute 1080p clip takes a bit over a minute.

## setup

You need Rust and ffmpeg (ffmpeg and ffprobe on your PATH, or point `GLYPHCAST_FFMPEG` at it).

```
cargo build --release
```

## run

```
./target/release/glyphcast video.mp4 -o ascii.mp4
```

Options:

```
--cols N                   width of the grid in characters
--colors fgbg|fg           two colours per cell (default) or characters on black
--detail adaptive|fixed    split detailed cells into smaller characters (default) or not
--mode shape|brightness    shape matching (default) or the plain brightness way, for comparison
--no-stabilize             let characters change every frame (shimmer and all)
--encoder x264|vt          x264 by default; vt is the mac hardware encoder, faster but the audio can drift a little
--stats                    print fps, flicker and colour/edge numbers at the end
```

Vertical videos work too, the output is capped at 1920 on the long side.

It won't overwrite the input file, and it doesn't download anything, you bring your own video.

## tests

```
cargo test --release
```

The tests generate their own clips with ffmpeg (test patterns, a slow pan, a hard cut, a sine tone), so nothing copyrighted lives in the repo. They check the audio stays in sync, that flicker is at least half the brightness-only version, that cuts still cut, and that the two-colour mode is closer to the original colours.

## what I'd do next

- more line characters on edges, right now detailed bits lean on `Q` and `B` too much
- style presets (matrix green, amber terminal, braille, blocks)
- pulse on the beat of the music
- a little web page to preview the style on one frame before rendering the whole thing
