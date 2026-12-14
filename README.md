# glyphcast

Turns any video into a colour ASCII art video. I made it for music videos: you give it the mp4, it gives you back the same video drawn entirely in text characters, colours kept, original audio on top.

![glyphcast on a music video](docs/demo.gif)

<sub>clip: Pz' - Havana, 3 seconds, converted with the default settings</sub>

**Try it in your browser: https://nojanpourjafar.github.io/glyphcast/** (runs entirely in the tab with WebAssembly, nothing gets uploaded)

Most ascii video converters I tried pick each character by brightness only, so outlines go mushy and the characters shimmer from one frame to the next. This one tries to fix both.

## how it works

1. ffmpeg decodes the video into raw frames and pipes them in.
2. Each frame gets an edge-preserving blur and a local contrast boost, so subjects pop and flat areas stay clean instead of turning into noise.
3. The frame is cut into a grid of small cells (8x12 px). Each cell picks a character from ` .:-=+o0#` by how bright it is, so it reads like shading. Dark areas keep a faint `.` and `:` texture instead of going dead black.
4. Where there is a strong, long outline the cell gets a line character instead (`| / - \ _`) pointing the way the edge runs, so shapes look drawn.
5. A character only changes when the new pick beats the current one by a clear margin. That stops the shimmer most converters have. A scene cut resets everything so cuts still look like cuts.
6. Each character is drawn in the colour of that spot in the video, slightly toned down, on black. Then a soft glow goes over the whole frame.
7. ffmpeg encodes the frames and muxes the original audio back in.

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
--cols N                   width of the grid in characters (default: picked from the video size)
--style ramp|shape         shading characters (default) or the older letter-shape matching
--colors fg|fgbg           characters on black (default) or full colour behind every character
--glow F                   0 to 1, how much glow goes over the text (default 0.7)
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

- style presets (matrix green, amber terminal, braille, blocks)
- pulse on the beat of the music
