// glyphcast in the browser: pick a video, tune it on one frame, export it. Everything runs in this tab.
import init, { Engine } from "./pkg/glyphcast.js";

const $ = (id) => document.getElementById(id);
const radio = (name) => document.querySelector(`input[name="${name}"]:checked`)?.id;
let FPS = 30; // measured per clip by detectFps(); 30 where requestVideoFrameCallback is missing
const MAX_COLS = 200;

const el = {
  preview: $("preview"), original: $("original"), stage: $("stage"), work: $("work"), file: $("file"),
  drop: $("drop"), pick: $("pick"), status: $("clip-info"), seek: $("scrub"), cols: $("cols"),
  oCols: $("cols-out"), stab: $("stabilise"), exportBtn: $("export"), error: $("error"),
  box: $("export-run"), prog: $("progress"), expStatus: $("progress-text"), cancel: $("cancel"),
  sample: $("sample"), demo: $("demo"), download: $("download"), note: $("privacy-note"), capFrame: $("caption-frame"), capCells: $("caption-size"),
};
const noteDefault = el.note.textContent;
const ctx = el.preview.getContext("2d");
const octx = el.original.getContext("2d");
const comp = document.createElement("canvas"); // what the export records: the selected view
const cctx = comp.getContext("2d");
const grab = document.createElement("canvas"); // video frame at the engine's analysis size
const gctx = grab.getContext("2d", { willReadFrequently: true });
const video = document.createElement("video");
video.muted = true;
video.playsInline = true;
video.preload = "auto";

let engine = null;
let fileName = "video";
let loaded = false;
let exporting = false;
let ms = 0;

function showError(msg) {
  if (!el.error) return;
  el.error.textContent = msg || "";
  el.error.hidden = !msg;
}
function setNote(msg) {
  if (!el.note) return;
  el.note.textContent = msg || noteDefault;
}
function enable(on) {
  for (const c of el.work.querySelectorAll("input, button")) if (c !== el.cancel) c.disabled = !on;
  el.pick.disabled = el.file.disabled = !on && exporting;
}

function settings() {
  return {
    cols: Math.min(MAX_COLS, Math.max(8, Number(el.cols?.value) || 120)),
    colors: $("colors-fg").checked ? 0 : 1,
    detail: $("detail-fixed").checked ? 0 : 1,
    style: $("style-shape")?.checked ? 0 : 1,
    view: radio("view")?.slice(5) || "ascii",
  };
}

function rebuild() {
  if (!loaded) return;
  const s = settings();
  engine?.free();
  try {
    engine = new Engine(s.cols, s.colors, s.detail, s.style, 0, video.videoWidth, video.videoHeight);
  } catch (e) {
    return showError(`could not start the engine: ${e.message || e}`);
  }
  grab.width = engine.analysis_width();
  grab.height = engine.analysis_height();
  if (el.oCols) el.oCols.textContent = `${s.cols} characters wide`;
  draw(true);
}

/** Draws the video's current frame in the selected view. `fresh` forgets stabiliser state (still frames, seeks). */
function draw(fresh = false) {
  if (!engine || !loaded) return;
  const s = settings();
  const [w, h] = [engine.width(), engine.height()];
  el.stage.dataset.view = s.view;
  for (const c of [el.preview, el.original])
    if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
  const t0 = performance.now();
  if (s.view !== "original") {
    if (fresh || !el.stab.checked) engine.reset();
    gctx.drawImage(video, 0, 0, grab.width, grab.height);
    const px = gctx.getImageData(0, 0, grab.width, grab.height).data;
    const out = engine.process_rgba(px);
    ctx.putImageData(new ImageData(new Uint8ClampedArray(out.buffer), w, h), 0, 0);
    bloom(Number($("glow")?.value ?? 0.7));
  }
  ms = performance.now() - t0;
  if (s.view !== "ascii") octx.drawImage(video, 0, 0, w, h);
  if (exporting) {
    const split = s.view === "split";
    comp.width = split ? w * 2 : w;
    comp.height = h;
    if (s.view === "original") cctx.drawImage(el.original, 0, 0);
    else if (split) { cctx.drawImage(el.original, 0, 0); cctx.drawImage(el.preview, w, 0); }
    else cctx.drawImage(el.preview, 0, 0);
  }
  caption(s);
}

// Bloom on the GPU: a blurred copy of the frame added back, like the command line tool's glow.
// Browsers without ctx.filter (Safari) skip it silently. The export records this canvas, so it lands in the file too.
const hasFilter = "filter" in CanvasRenderingContext2D.prototype;
const GLOW_BLUR_PX = 11; // about one glyph cell of spread, in output pixels
const small = document.createElement("canvas"); // blur at 1/4 size: 16x fewer pixels to filter
const sctx = small.getContext("2d");
function bloom(amount) {
  if (!hasFilter || amount <= 0) return;
  const w = Math.ceil(el.preview.width / 4), h = Math.ceil(el.preview.height / 4);
  if (small.width !== w || small.height !== h) { small.width = w; small.height = h; }
  sctx.clearRect(0, 0, w, h);
  sctx.filter = `blur(${GLOW_BLUR_PX / 4}px)`;
  sctx.drawImage(el.preview, 0, 0, w, h);
  ctx.save();
  ctx.globalCompositeOperation = "lighter";
  ctx.globalAlpha = amount;
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(small, 0, 0, el.preview.width, el.preview.height);
  ctx.restore();
}

function caption(s = settings()) {
  const d = video.duration || 0;
  if (el.capFrame)
    el.capFrame.textContent = `frame ${Math.round(video.currentTime * FPS)} / ${Math.round(d * FPS)} · ${video.currentTime.toFixed(1)} s`;
  if (el.capCells && engine) {
    el.capCells.textContent = `${settings().cols} x ${engine.rows()} cells · ${ms.toFixed(1)} ms`;
  }
  if (!seeking) el.seek.value = d ? Math.round((video.currentTime / d) * Number(el.seek.max)) : 0;
}

// --- frame rate -------------------------------------------------------------------------------
const RATES = [23.976, 24, 25, 29.97, 30, 48, 50, 59.94, 60];
/** Plays ~0.4 s muted and reads presentedFrames / mediaTime from requestVideoFrameCallback. Also warms the decoder. */
async function detectFps() {
  FPS = 30;
  if (!hasRVFC) return;
  let first = null, last = null;
  await new Promise((done) => {
    const stop = setTimeout(done, 1500);
    const tick = (_, m) => {
      first ??= m;
      last = m;
      if (m.mediaTime - first.mediaTime > 0.4 || m.presentedFrames - first.presentedFrames > 30) { clearTimeout(stop); done(); }
      else video.requestVideoFrameCallback(tick);
    };
    video.requestVideoFrameCallback(tick);
    video.play().catch(done);
  });
  video.pause();
  const dt = last && first ? last.mediaTime - first.mediaTime : 0;
  const df = last && first ? last.presentedFrames - first.presentedFrames : 0;
  if (dt > 0.1 && df > 1) {
    const raw = df / dt;
    const near = RATES.reduce((a, b) => (Math.abs(b - raw) < Math.abs(a - raw) ? b : a));
    FPS = Math.abs(near - raw) / near < 0.06 ? near : Math.round(raw);
  }
}

// --- loading ---------------------------------------------------------------------------------
async function load(file) {
  showError("");
  if (!file) return;
  if (file.type && !file.type.startsWith("video/")) return unload(), showError("that doesn't look like a video file. try an mp4 or webm.");
  loaded = false;
  stopPlayback();
  const url = URL.createObjectURL(file);
  if (video.src) URL.revokeObjectURL(video.src);
  fileName = file.name.replace(/\.[^.]+$/, "") || "video";
  video.src = url;
  try {
    await new Promise((ok, no) => {
      video.onloadeddata = ok;
      video.onerror = () => no(new Error("decode"));
    });
  } catch {
    unload();
    return showError("that file didn't decode. try an mp4 or webm.");
  }
  video.onerror = () => showError("the video stopped decoding partway through.");
  loaded = true;
  el.work.hidden = false;
  if (el.demo) { el.demo.hidden = true; el.demo.querySelector("video")?.pause(); }
  el.seek.max = 1000;
  enable(true);
  if (el.status)
    el.status.textContent = `${file.name} · ${video.videoWidth} x ${video.videoHeight} · ${video.duration.toFixed(1)} s`;
  await detectFps();
  await seekTo(Math.min(1, video.duration / 2));
  rebuild();
}

/** Back to the empty state (a failed load must not leave the old clip on screen). */
function unload() {
  loaded = false;
  engine?.free();
  engine = null;
  el.work.hidden = true;
  if (el.demo) el.demo.hidden = false;
  el.status.textContent = "no video yet";
  el.download.hidden = true;
  enable(false);
}

let seeking = false;
function seekTo(t) {
  if (Math.abs(video.currentTime - t) < 1e-3) return Promise.resolve(); // no 'seeked' fires for a no-op seek
  return new Promise((ok) => {
    const done = () => { video.removeEventListener("seeked", done); ok(); };
    video.addEventListener("seeked", done);
    video.currentTime = Math.max(0, Math.min(t, video.duration || 0));
  });
}

// Coalesce scrubbing: always jump to the latest slider position, one seek at a time.
let pending = null, busy = false;
async function scrub(t) {
  pending = t;
  if (busy) return;
  busy = true;
  while (pending !== null && !exporting) {
    const next = pending;
    pending = null;
    await seekTo(next);
    draw(true);
  }
  busy = false;
}

// --- playback / frame loop -------------------------------------------------------------------
const hasRVFC = "requestVideoFrameCallback" in HTMLVideoElement.prototype;
let loopOn = false;
function frameLoop(onFrame) {
  loopOn = true;
  const tick = () => {
    if (!loopOn) return;
    draw(false);
    onFrame?.();
    hasRVFC ? video.requestVideoFrameCallback(tick) : requestAnimationFrame(tick);
  };
  hasRVFC ? video.requestVideoFrameCallback(tick) : requestAnimationFrame(tick);
}
function stopPlayback() {
  loopOn = false;
  video.pause();
}
video.addEventListener("ended", () => { if (!exporting) stopPlayback(); });

// --- export ----------------------------------------------------------------------------------
const MIMES = [
  ["video/mp4;codecs=avc1.42E01E,mp4a.40.2", "mp4"], ["video/mp4;codecs=avc1", "mp4"], ["video/mp4", "mp4"],
  ["video/webm;codecs=vp9,opus", "webm"], ["video/webm;codecs=vp8,opus", "webm"], ["video/webm", "webm"],
];

/** Audio tracks of the playing video: element capture first, then WebAudio, else none. */
let audioCtx = null, mediaSrc = null;
function audioTracks() {
  const cap = video.captureStream?.() ?? video.mozCaptureStream?.();
  const t = cap?.getAudioTracks() ?? [];
  if (t.length) return t;
  try {
    audioCtx ??= new AudioContext();
    mediaSrc ??= audioCtx.createMediaElementSource(video);
    const dest = audioCtx.createMediaStreamDestination();
    mediaSrc.connect(dest); // not connected to the speakers: the export is silent to the user
    audioCtx.resume();
    return dest.stream.getAudioTracks();
  } catch {
    return [];
  }
}

/** Records a throwaway 0.7 s clip at the export size so the encoder is warm before the real one starts
 *  (a cold encoder stalls the first frames and the video drifts behind the audio). Cached per size. */
const warmed = new Map();
function warmEncoder(w, h, mimeType) {
  const key = `${w}x${h}${mimeType}`;
  if (!warmed.has(key))
    warmed.set(key, (async () => {
      try {
        const c = document.createElement("canvas");
        c.width = w; c.height = h;
        const x = c.getContext("2d");
        const rec = new MediaRecorder(c.captureStream(30), { ...(mimeType && { mimeType }), videoBitsPerSecond: 8_000_000 });
        const stopped = new Promise((ok) => (rec.onstop = ok));
        rec.start();
        const t0 = performance.now();
        while (performance.now() - t0 < 700) {
          x.fillStyle = `hsl(${(performance.now() / 3) % 360} 80% 50%)`;
          x.fillRect(0, 0, w, h);
          await new Promise((r) => setTimeout(r, 33));
        }
        rec.stop();
        await stopped;
      } catch { /* warming is best effort */ }
    })());
  return warmed.get(key);
}

let cancelled = false; // set by the cancel button; every await in startExport checks it
let endWait = null; // resolves the wait for the end of playback, so cancel can't leave it hanging
async function startExport() {
  if (!loaded || exporting) return;
  if (!window.MediaRecorder) return showError("this browser can't record video (no MediaRecorder). try a recent Chrome, Firefox or Safari.");
  showError("");
  setNote("");
  if (el.download) el.download.hidden = true;
  stopPlayback();
  exporting = true;
  enable(false);
  cancelled = false;
  endWait = null;
  el.cancel.disabled = false;
  el.cancel.onclick = () => { cancelled = true; video.pause(); endWait?.(); };
  el.prog.value = 0;
  el.expStatus.textContent = "getting ready";
  el.box.hidden = false;
  const finish = () => {
    video.muted = true;
    video.onended = null;
    exporting = false;
    enable(true);
    el.box.hidden = true;
  };
  // Warm up before recording: decoder, wasm and first-frame paths are slow once, which would
  // otherwise show up as a gap between the audio (already rolling) and the first video frames.
  await detectFps();
  await seekTo(0);
  draw(true);
  const probe0 = performance.now();
  for (let i = 0; i < 6; i++) draw(i === 0);
  const frameMs = (performance.now() - probe0) / 6;
  const mime = MIMES.find(([m]) => MediaRecorder.isTypeSupported(m)) ?? ["", "webm"];
  await warmEncoder(comp.width, comp.height, mime[0]);
  await seekTo(0);
  if (cancelled) { finish(); draw(true); return; }
  const slow = frameMs * 1.25 > 1000 / FPS;
  // 0 = no timer: one recorded frame per drawn frame, so timer and paints can't drift apart and skip
  const stream = comp.captureStream(0);
  const vtrack = stream.getVideoTracks()[0];
  const grab = () => (vtrack.requestFrame ? vtrack.requestFrame() : null);
  video.muted = false;
  video.volume = 1;
  const tracks = audioTracks();
  tracks.forEach((t) => stream.addTrack(t));
  if (!tracks.length) setNote("this browser wouldn't hand over the clip's sound, so the export is silent.");
  else if (slow) setNote(`this clip at this size takes about ${frameMs.toFixed(0)} ms a frame here, more than the ${(1000 / FPS).toFixed(0)} ms the video allows, so the export will skip frames. fewer columns, or the fixed detail setting, keeps every frame.`);

  let rec;
  try {
    rec = new MediaRecorder(stream, { ...(mime[0] && { mimeType: mime[0] }), videoBitsPerSecond: 8_000_000 });
  } catch (e) {
    finish();
    return showError(`couldn't start recording: ${e.message || e}`);
  }
  const chunks = [];
  rec.ondataavailable = (e) => e.data.size && chunks.push(e.data);
  const finished = new Promise((ok) => (rec.onstop = ok));

  const total = Math.max(1, video.duration);
  let drawn = 0;
  const update = () => {
    drawn++;
    grab();
    const p = Math.min(100, Math.round((video.currentTime / total) * 100));
    el.prog.max = 100;
    el.prog.value = p;
    el.expStatus.textContent = `rendering ${p}% · keep this tab in front`;
  };
  // No frame is drawn before play(): audio and video tracks both start at the first played sample.
  rec.start(1000);
  const t0 = performance.now();
  try { await video.play(); } catch (e) {
    cancelled = true;
    showError(`the browser wouldn't play the clip for export: ${e.message || e}`);
  }
  if (!cancelled) {
    frameLoop(update);
    await new Promise((ok) => { endWait = ok; video.onended = ok; if (video.paused) ok(); });
  }
  loopOn = false;
  const elapsed = (performance.now() - t0) / 1000;
  if (!cancelled) {
    draw(false); // repaint so the last frame is stamped at the very end of the audio
    grab();
    await new Promise((r) => setTimeout(r, 120)); // let it reach the recorder
  }
  if (rec.state !== "inactive") rec.stop();
  await finished;

  stream.getTracks().forEach((t) => t.stop());
  finish();
  if (!cancelled && chunks.length) {
    const blob = new Blob(chunks, { type: rec.mimeType || "video/webm" });
    const ext = (rec.mimeType || "").includes("mp4") ? "mp4" : "webm";
    const got = drawn / Math.max(elapsed, 0.1);
    if (got < FPS * 0.9)
      setNote(`this export averaged ${got.toFixed(0)} frames a second against the clip's ${FPS.toFixed(0)}, so some frames were skipped. the sound is still in sync. fewer columns or fixed detail renders faster.`);
    URL.revokeObjectURL(el.download.href);
    el.download.href = URL.createObjectURL(blob);
    el.download.download = `${fileName}-glyphcast.${ext}`;
    el.download.textContent = `download ${fileName}-glyphcast.${ext} (${(blob.size / 1e6).toFixed(1)} MB, ${Math.min(got, FPS).toFixed(0)} fps)`;
    el.download.hidden = false;
    el.prog.value = 100;
    el.expStatus.textContent = "done";
  }
  await seekTo(0);
  draw(true);
}

// --- wiring ----------------------------------------------------------------------------------
function wire() {
  el.pick.addEventListener("click", () => el.file.click());
  el.sample?.addEventListener("click", async () => {
    showError("");
    try {
      const r = await fetch("sample.mp4");
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      await load(new File([await r.blob()], "sample.mp4", { type: "video/mp4" }));
    } catch (e) {
      showError(`couldn't load the sample: ${e.message || e}`);
    }
  });
  el.file.addEventListener("change", () => load(el.file.files[0]));
  for (const ev of ["dragenter", "dragover"])
    el.drop.addEventListener(ev, (e) => { e.preventDefault(); el.drop.classList.add("is-over"); });
  for (const ev of ["dragleave", "drop"])
    el.drop.addEventListener(ev, (e) => { e.preventDefault(); el.drop.classList.remove("is-over"); });
  el.drop.addEventListener("drop", (e) => load(e.dataTransfer?.files?.[0]));

  el.seek?.addEventListener("input", () => {
    seeking = true;
    if (loaded) scrub((Number(el.seek.value) / Number(el.seek.max)) * video.duration);
  });
  el.seek?.addEventListener("change", () => (seeking = false));
  el.exportBtn?.addEventListener("click", startExport);

  let t;
  el.cols?.addEventListener("input", () => { clearTimeout(t); t = setTimeout(rebuild, 40); });
  for (const n of ["colors", "detail", "style"])
    for (const r of document.querySelectorAll(`input[name="${n}"]`)) r.addEventListener("change", rebuild);
  for (const r of document.querySelectorAll('input[name="view"]')) r.addEventListener("change", () => draw(true));
  $("glow")?.addEventListener("input", () => draw(true));
  el.stab.addEventListener("change", () => draw(true));
}

async function main() {
  if (!document.querySelector('link[rel~="icon"]')) {
    const l = document.createElement("link");
    l.rel = "icon";
    l.type = "image/svg+xml";
    l.href = "favicon.svg";
    document.head.append(l);
  }
  if (el.cols) {
    el.cols.max = String(MAX_COLS);
    el.cols.value = String(matchMedia("(max-width: 700px)").matches ? 80 : 120);
    if (el.oCols) el.oCols.textContent = `${el.cols.value} characters wide`;
  }
  enable(false);
  el.box.hidden = true;
  el.download.hidden = true;
  showError("");
  wire();
  try {
    await init();
  } catch (e) {
    return showError(`couldn't load the engine (webassembly): ${e.message || e}`);
  }
  window.glyphcast = { load }; // lets tests and the console feed a File without a picker
}
main();
