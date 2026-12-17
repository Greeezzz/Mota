//! Renders a scene to a video file.
//!
//! Frames go straight down a pipe into `ffmpeg`, one after another: there is no
//! intermediate PNG sequence, because a 15-second 60 fps preset at 1080x1920 is
//! 911 frames and about 9 GB of stills. Each frame is converted to H.264 on the
//! way out.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use am_core::scene::Scene;
use am_media::MediaStore;
use am_render::{Frame, Gpu};

use crate::raster;

/// What the command line asked for.
pub struct Options {
    pub out: String,
    /// Frames per second. Defaults to the scene's own rate.
    pub fps: Option<f64>,
    /// Longest side in pixels. Defaults to the scene's own size.
    pub long_side: Option<u32>,
    pub from_ms: Option<f64>,
    pub to_ms: Option<f64>,
}

/// Frames that are not counted in the time breakdown.
const WARM_UP: u32 = 4;

/// How an export ended, for the card that shows it.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The file's name.
    Saved(String),
    Failed(String),
    /// Nobody picked a place to save, or the cancel button was pressed.
    Cancelled,
}

/// What a running export tells the window: how far it is, and whether it
/// should stop. The worker thread writes, the window reads a few times a second.
pub struct Progress {
    pub done: AtomicU32,
    pub total: AtomicU32,
    pub cancel: AtomicBool,
    /// When the first frame started, for the time that is left.
    started: Mutex<Option<Instant>>,
    /// The last few frame counts with their times: the time left goes by
    /// the recent pace, not the average since the start, which the first
    /// frames (a card warming up) make look slower than the rest.
    laps: Mutex<std::collections::VecDeque<(u32, Instant)>>,
    outcome: Mutex<Option<Outcome>>,
    /// Which encoder is doing the work, in words: "NVIDIA GPU", "CPU".
    encoder: Mutex<String>,
    /// Seconds per part of a frame so far (see `prof`), for the card.
    pub parts: Mutex<crate::prof::Profile>,
}

impl Progress {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            done: AtomicU32::new(0),
            total: AtomicU32::new(0),
            cancel: AtomicBool::new(false),
            started: Mutex::new(None),
            laps: Mutex::new(Default::default()),
            outcome: Mutex::new(None),
            encoder: Mutex::new(String::new()),
            parts: Mutex::new(crate::prof::Profile::default()),
        })
    }

    pub fn encoder(&self) -> String {
        self.encoder.lock().map(|e| e.clone()).unwrap_or_default()
    }

    pub fn lap(&self, done: u32) {
        if let Ok(mut laps) = self.laps.lock() {
            laps.push_back((done, Instant::now()));
            while laps.len() > 24 {
                laps.pop_front();
            }
        }
    }

    pub fn finish(&self, outcome: Outcome) {
        if let Ok(mut slot) = self.outcome.lock() {
            *slot = Some(outcome);
        }
    }

    pub fn outcome(&self) -> Option<Outcome> {
        self.outcome.lock().ok().and_then(|slot| slot.clone())
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Seconds left at the recent pace, once there is one to go by.
    pub fn seconds_left(&self) -> Option<f64> {
        let done = self.done.load(Ordering::Relaxed);
        let total = self.total.load(Ordering::Relaxed);
        if total <= done {
            return None;
        }
        let laps = self.laps.lock().ok()?;
        let (first_done, first_at) = *laps.front()?;
        let (last_done, last_at) = *laps.back()?;
        if last_done < first_done + 3 {
            return None;
        }
        let per_frame = (last_at - first_at).as_secs_f64() / (last_done - first_done) as f64;
        Some(per_frame * (total - done) as f64)
    }
}

/// Writes the sound in `source`, started `delay_ms` into the project and cut or
/// padded to `total_ms`, as an mp3 at `out`.
pub fn write_mp3(source: &Path, delay_ms: i64, total_ms: i64, out: &Path) -> Result<(), String> {
    let mut cmd = am_media::quiet("ffmpeg");
    cmd.args(["-y", "-loglevel", "error", "-i"]).arg(source);
    let delay = delay_ms.max(0);
    cmd.args([
        "-vn",
        "-af",
        &format!("adelay={delay}|{delay},apad=whole_dur={:.3}", total_ms as f64 / 1000.0),
        "-t",
        &format!("{:.3}", total_ms as f64 / 1000.0),
        "-ac",
        "2",
        "-c:a",
        "libmp3lame",
        "-q:a",
        "2",
    ])
    .arg(out);
    let done = cmd.output().map_err(|e| format!("ffmpeg: {e} (is it on PATH?)"))?;
    if done.status.success() {
        Ok(())
    } else {
        Err(format!(
            "could not make the mp3: {}",
            String::from_utf8_lossy(&done.stderr).trim()
        ))
    }
}

/// `3m05s`, or `42s` under a minute.
pub fn short_clock(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    if s >= 60 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

/// The H.264 encoders ffmpeg may offer, fastest first.
///
/// A graphics card encodes several times faster than `libx264` and leaves the
/// processor free to draw the frames, so it goes first when it works. Being
/// listed is not enough (a build lists `h264_nvenc` on a machine with no Nvidia
/// card), so each one is tried on a few blank frames before it is trusted.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Encoder {
    Nvenc,
    Amf,
    Qsv,
    VideoToolbox,
    X264,
}

impl Encoder {
    fn name(self) -> &'static str {
        match self {
            Encoder::Nvenc => "h264_nvenc",
            Encoder::Amf => "h264_amf",
            Encoder::Qsv => "h264_qsv",
            Encoder::VideoToolbox => "h264_videotoolbox",
            Encoder::X264 => "libx264",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Encoder::Nvenc => "NVIDIA GPU",
            Encoder::Amf => "AMD GPU",
            Encoder::Qsv => "Intel GPU",
            Encoder::VideoToolbox => "Apple GPU",
            Encoder::X264 => "CPU",
        }
    }

    fn hardware(self) -> bool {
        self != Encoder::X264
    }

    /// Codec, quality and pixel format. Each aims at the same look as
    /// `crf 18`: visually lossless for flat colour work.
    fn args(self) -> &'static [&'static str] {
        match self {
            Encoder::Nvenc => &[
                "-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "19", "-b:v", "0",
                "-pix_fmt", "yuv420p",
            ],
            Encoder::Amf => &[
                "-c:v", "h264_amf", "-quality", "quality", "-rc", "cqp", "-qp_i", "19", "-qp_p",
                "20", "-qp_b", "22", "-pix_fmt", "yuv420p",
            ],
            Encoder::Qsv => &[
                "-c:v", "h264_qsv", "-preset", "medium", "-global_quality", "20", "-pix_fmt",
                "nv12",
            ],
            Encoder::VideoToolbox => &[
                "-c:v", "h264_videotoolbox", "-b:v", "16M", "-pix_fmt", "yuv420p",
            ],
            // `yuv420p` is the one colour space every player accepts.
            Encoder::X264 => &[
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-pix_fmt", "yuv420p",
            ],
        }
    }

    /// Whether ffmpeg can really encode with it on this machine.
    fn works(self) -> bool {
        let listed = am_media::quiet("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(self.name()))
            .unwrap_or(false);
        if !listed {
            return false;
        }
        am_media::quiet("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error"])
            .args(["-f", "lavfi", "-i", "color=c=black:s=256x256:r=30:d=0.2"])
            .args(self.args())
            .args(["-f", "null", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// The encoders to try, in order: the first graphics card that answers, then
/// the processor. `MOTA_ENCODER=cpu` skips the cards, for a driver that
/// misbehaves; `MOTA_ENCODER=nvenc` (or `amf`, `qsv`) asks for one by name.
fn encoders() -> &'static [Encoder] {
    static CHOICE: OnceLock<Vec<Encoder>> = OnceLock::new();
    CHOICE.get_or_init(|| {
        let asked = std::env::var("MOTA_ENCODER").unwrap_or_default().to_lowercase();
        let hardware = [
            Encoder::Nvenc,
            Encoder::Amf,
            Encoder::Qsv,
            Encoder::VideoToolbox,
        ];
        let first = match asked.as_str() {
            "cpu" | "x264" | "software" => None,
            "" | "auto" => hardware.into_iter().find(|e| e.works()),
            name => hardware
                .into_iter()
                .find(|e| e.name().contains(name) && e.works()),
        };
        first
            .into_iter()
            .chain(std::iter::once(Encoder::X264))
            .collect()
    })
}

/// Everything the project can be taken out as, for the Export menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Mp4,
    Mov,
    Mkv,
    Webm,
    Gif,
    Png,
    Mp3,
    Xml,
}

impl Format {
    /// In menu order, with the heading each group sits under.
    pub const MENU: [(&'static str, &'static [Format]); 5] = [
        ("VIDEO", &[Format::Mp4, Format::Mov, Format::Mkv, Format::Webm]),
        ("ANIMATED PICTURE", &[Format::Gif]),
        ("PICTURE", &[Format::Png]),
        ("SOUND", &[Format::Mp3]),
        ("PROJECT", &[Format::Xml]),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Format::Mp4 => "MP4",
            Format::Mov => "MOV",
            Format::Mkv => "MKV",
            Format::Webm => "WebM",
            Format::Gif => "GIF",
            Format::Png => "PNG",
            Format::Mp3 => "MP3",
            Format::Xml => "XML",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Format::Mp4 => "H.264 and AAC, plays everywhere",
            Format::Mov => "H.264 and AAC in a QuickTime file",
            Format::Mkv => "H.264 and AAC in a Matroska file",
            Format::Webm => "VP9 and Opus, made on the processor",
            Format::Gif => "No sound, 540 px and 20 frames a second",
            Format::Png => "The frame under the playhead",
            Format::Mp3 => "Only the sound: the videos' and the song",
            Format::Xml => "The project's scene file, without the media",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Format::Mp4 => "mp4",
            Format::Mov => "mov",
            Format::Mkv => "mkv",
            Format::Webm => "webm",
            Format::Gif => "gif",
            Format::Png => "png",
            Format::Mp3 => "mp3",
            Format::Xml => "xml",
        }
    }
}

/// `path` under the extension of `format`, unless it already ends in one of the
/// video kinds (a name typed as `clip.mov` stays that, whatever was picked).
pub fn named_for(path: &Path, format: Format) -> PathBuf {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    let known = ["mp4", "mov", "mkv", "webm", "gif", "m4v"];
    let video = matches!(
        format,
        Format::Mp4 | Format::Mov | Format::Mkv | Format::Webm | Format::Gif
    );
    if (video && known.contains(&ext.as_str())) || ext == format.ext() {
        path.to_path_buf()
    } else {
        let mut named = path.as_os_str().to_owned();
        named.push(".");
        named.push(format.ext());
        PathBuf::from(named)
    }
}

/// What kind of file an export makes, by the name it is saved under.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Container {
    /// mp4, mov, mkv and the like: H.264 and AAC.
    Video,
    /// VP9 and Opus. Always on the processor.
    Webm,
    /// A picture that moves, with no sound: small and slow-framed.
    Gif,
}

impl Container {
    pub fn of(path: &str) -> Self {
        match Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_lowercase)
            .as_deref()
        {
            Some("webm") => Container::Webm,
            Some("gif") => Container::Gif,
            _ => Container::Video,
        }
    }

    fn takes_sound(self) -> bool {
        self != Container::Gif
    }

    /// A GIF is drawn smaller and at fewer frames a second; a long side and a
    /// frame rate asked for come first.
    fn long_side(self, asked: Option<u32>) -> Option<u32> {
        match self {
            Container::Gif => Some(asked.unwrap_or(540)),
            _ => asked,
        }
    }

    fn fps(self, scene_fps: f64) -> f64 {
        match self {
            Container::Gif => scene_fps.min(20.0),
            _ => scene_fps,
        }
    }

    /// Codec and quality for what is not H.264.
    fn args(self) -> &'static [&'static str] {
        match self {
            Container::Webm => &[
                "-c:v", "libvpx-vp9", "-crf", "30", "-b:v", "0", "-deadline", "realtime",
                "-cpu-used", "6", "-row-mt", "1", "-pix_fmt", "yuv420p",
            ],
            // One palette for the whole picture, then each frame drawn from it.
            Container::Gif => &[
                "-vf",
                "split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=5",
                "-loop", "0",
            ],
            Container::Video => &[],
        }
    }
}

/// The preset's own soundtrack, unpacked to a file because ffmpeg wants a path.
pub struct Audio {
    pub path: PathBuf,
    /// Where the clip starts on the timeline. A clip that begins at 500 ms is
    /// silent for the first half second of the video.
    pub delay_ms: i64,
}

/// Renders `scene` into `opts.out`, returning how many frames were written.
///
/// A graphics-card encoder that stops partway (a driver that cannot take this
/// size, say) is not the end: the same export starts again on the processor.
pub fn run(
    scene: &Scene,
    media: &MediaStore,
    gpu: Option<&Gpu>,
    opts: &Options,
    audio: Option<&Audio>,
    progress: Option<&Progress>,
) -> Result<u32, String> {
    // Only H.264 has cards to try; the other kinds are made on the processor.
    let list: &[Encoder] = if Container::of(&opts.out) == Container::Video {
        encoders()
    } else {
        &[Encoder::X264]
    };
    for (n, encoder) in list.iter().enumerate() {
        match run_with(*encoder, scene, media, gpu, opts, audio, progress) {
            Err(why) if why != "cancelled" && encoder.hardware() && n + 1 < list.len() => {
                eprintln!("{} failed ({why}); trying {}", encoder.name(), list[n + 1].name());
            }
            other => return other,
        }
    }
    Err("no encoder".into())
}

fn run_with(
    encoder: Encoder,
    scene: &Scene,
    media: &MediaStore,
    gpu: Option<&Gpu>,
    opts: &Options,
    audio: Option<&Audio>,
    progress: Option<&Progress>,
) -> Result<u32, String> {
    let container = Container::of(&opts.out);
    let fps = opts.fps.unwrap_or(container.fps(scene.fps as f64)).max(1.0);
    let (w, h) = export_size(scene, container.long_side(opts.long_side));
    let audio = audio.filter(|_| container.takes_sound());
    let from = opts.from_ms.unwrap_or(0.0).max(0.0);
    let to = opts
        .to_ms
        .unwrap_or(scene.total_time_ms as f64)
        .min(scene.total_time_ms as f64);
    if to <= from {
        return Err(format!("empty range: {from} .. {to} ms"));
    }
    let count = (((to - from) / 1000.0) * fps).round().max(1.0) as u32;

    if let Some(parent) = Path::new(&opts.out).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }

    let mut cmd = am_media::quiet("ffmpeg");
    cmd.args(["-y", "-loglevel", "error"]);
    cmd.args(["-f", "rawvideo"])
        .args(["-pixel_format", "rgba"])
        .args(["-video_size", &format!("{w}x{h}")])
        .args(["-framerate", &format!("{fps}")])
        .args(["-i", "pipe:0"]);
    if let Some(audio) = audio {
        // The frames must stay input 0: `-map 0:v:0` below is what keeps the
        // soundtrack from being dropped when two files are muxed.
        cmd.args(audio_input(audio, from));
    }
    if container == Container::Video {
        cmd.args(encoder.args());
    } else {
        cmd.args(container.args());
    }
    if audio.is_some() {
        // Input 0 is the raw frames, input 1 the soundtrack; without the maps
        // ffmpeg picks one stream per file and drops the audio.
        cmd.args(["-map", "0:v:0", "-map", "1:a:0"]);
        if container == Container::Webm {
            cmd.args(["-c:a", "libopus", "-b:a", "128k"]);
        } else {
            cmd.args(["-c:a", "aac", "-b:a", "160k"]);
        }
        // A fifteen-second song must not stretch a two-second graphic into a
        // fifteen-second file: the picture decides where the export ends.
        cmd.arg("-shortest");
    }
    let mut child = cmd
        .arg(&opts.out)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg: {e} (is it on PATH?)"))?;

    let mut stdin = child.stdin.take().ok_or("ffmpeg gave no stdin")?;
    let started = Instant::now();
    let mut written = 0u32;
    if let Some(progress) = progress {
        progress.total.store(count, Ordering::Relaxed);
        progress.done.store(0, Ordering::Relaxed);
        if let Ok(mut slot) = progress.started.lock() {
            *slot = Some(started);
        }
        if let Ok(mut slot) = progress.encoder.lock() {
            *slot = encoder.label().to_string();
        }
    }

    // The pipe takes a frame only as fast as ffmpeg eats one, so a thread
    // does the writing and the next frames are drawn meanwhile.
    let (to_pipe, frames) = std::sync::mpsc::sync_channel::<Vec<u8>>(3);
    let writer = std::thread::spawn(move || -> Result<(), String> {
        for data in frames {
            stdin.write_all(&data).map_err(|e| e.to_string())?;
        }
        Ok(())
    });

    crate::prof::counting(true);
    let drawing_nanos = std::sync::atomic::AtomicU64::new(0);
    let mut waiting = std::time::Duration::ZERO;
    let mut stopped = false;
    let workers = frame_workers(media);
    // Frames are drawn by several threads at once, each waiting on the
    // graphics card at different moments, and put back in order here. How far
    // ahead of the one being written they may get is bounded: a frame is
    // several megabytes.
    let next = std::sync::atomic::AtomicU32::new(0);
    let emitted = std::sync::atomic::AtomicU32::new(0);
    let halt = std::sync::atomic::AtomicBool::new(false);
    let ahead = workers * 2;
    std::thread::scope(|scope| {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<(u32, Vec<u8>)>();
        for _ in 0..workers {
            let done_tx = done_tx.clone();
            let (next, emitted, halt, drawing_nanos) = (&next, &emitted, &halt, &drawing_nanos);
            scope.spawn(move || {
                crate::prof::join();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count || halt.load(Ordering::Relaxed) {
                        break;
                    }
                    crate::prof::pause();
                    while i >= emitted.load(Ordering::Relaxed) + ahead {
                        if halt.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    crate::prof::resume();
                    let ms = from + (i as f64) * 1000.0 / fps;
                    let drew = Instant::now();
                    let frame: Frame = raster::render_sized(scene, ms, gpu, Some(media), w, h);
                    drawing_nanos.fetch_add(drew.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    if done_tx.send((i, frame.data)).is_err() {
                        break;
                    }
                }
                crate::prof::counting(false);
            });
        }
        drop(done_tx);

        let mut pending: std::collections::BTreeMap<u32, Vec<u8>> = Default::default();
        while written < count {
            if let Some(data) = pending.remove(&written) {
                let sent = Instant::now();
                if to_pipe.send(data).is_err() {
                    break; // the writer gave up: its error is read below
                }
                waiting += sent.elapsed();
                written += 1;
                emitted.store(written, Ordering::Relaxed);
                if let Some(progress) = progress {
                    progress.done.store(written, Ordering::Relaxed);
                    // The first frames pay for the card warming up; judge the rest.
                    if written == WARM_UP {
                        crate::prof::clear();
                    }
                    if let Ok(mut parts) = progress.parts.lock() {
                        *parts = crate::prof::profile();
                    }
                    progress.lap(written);
                }
                if written % 10 == 1 || written == count {
                    report(written, count, started);
                }
                continue;
            }
            if progress.is_some_and(|p| p.cancelled()) {
                stopped = true;
                break;
            }
            match done_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok((i, data)) => {
                    pending.insert(i, data);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        halt.store(true, Ordering::Relaxed);
    });
    let drawing = std::time::Duration::from_nanos(drawing_nanos.load(Ordering::Relaxed));

    drop(to_pipe);
    let shares = crate::prof::profile();
    crate::prof::counting(false);
    let wrote = writer.join().map_err(|_| "the writer thread stopped".to_string())?;
    if stopped {
        let _ = child.kill();
        let _ = child.wait();
        // A half-written mp4 will not play: better no file than that one.
        let _ = std::fs::remove_file(&opts.out);
        return Err("cancelled".into());
    }
    let status = child.wait().map_err(|e| format!("ffmpeg: {e}"))?;
    if !status.success() {
        return Err(format!("ffmpeg ({}) exited with {status}", encoder.name()));
    }
    wrote.map_err(|e| format!("writing frames: {e}"))?;
    if written < count {
        return Err(format!("only {written} of {count} frames were written"));
    }
    eprintln!(
        "encoder {}: drawing {:.1}s, waiting for the encoder {:.1}s",
        encoder.name(),
        drawing.as_secs_f64(),
        waiting.as_secs_f64()
    );
    eprintln!(
        "{}  ({:.1} effect passes a frame)",
        crate::prof::describe(&shares),
        shares.passes as f64 / written.saturating_sub(WARM_UP).max(1) as f64
    );
    Ok(written)
}

/// How many frames are drawn at once: a graphics card is waited on a good part
/// of every frame, and another frame's drawing fits in that wait. Video is read
/// forward by decoders that are costly to restart, so it stays one at a time.
/// `MOTA_FRAME_THREADS` overrides.
fn frame_workers(media: &MediaStore) -> u32 {
    if let Some(n) = std::env::var("MOTA_FRAME_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
    {
        return n.clamp(1, 8);
    }
    if media.has_video() {
        return 1;
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
    (cores / 2).clamp(1, 4)
}

/// The arguments that put a soundtrack in front of the video input.
fn audio_input(audio: &Audio, from_ms: f64) -> Vec<String> {
    let mut args = Vec::new();
    // The picture starts at `from_ms`, so the sound is cut to start there too:
    // a clip that begins before it is skipped into, one that begins after it
    // is still waited for.
    let skip = (from_ms - audio.delay_ms as f64).max(0.0);
    let wait = (audio.delay_ms as f64 - from_ms).max(0.0);
    if skip > 0.0 {
        args.push("-ss".into());
        args.push(format!("{:.3}", skip / 1000.0));
    }
    if wait > 0.0 {
        // `-itsoffset` pushes the stream later, so a clip that starts at 500 ms
        // is not heard over the first half second of picture.
        args.push("-itsoffset".into());
        args.push(format!("{:.3}", wait / 1000.0));
    }
    args.push("-i".into());
    args.push(audio.path.to_string_lossy().to_string());
    args
}

/// The output size: the scene's own pixels unless a long side was asked for.
fn export_size(scene: &Scene, long_side: Option<u32>) -> (u32, u32) {
    let base_long = scene.width.max(scene.height).max(1.0);
    let scale = match long_side {
        Some(px) => (px as f32 / base_long).min(4.0),
        None => 1.0,
    };
    // H.264 with 4:2:0 chroma needs even sides; an odd width is rejected
    // outright by libx264, so round to the nearest even number rather than
    // letting the encoder fail three frames in.
    let even = |px: f32| (((px / 2.0).round() as u32) * 2).max(2);
    (even(scene.width * scale), even(scene.height * scale))
}

/// One line every ten frames, with an estimate the user can plan around.
fn report(done: u32, total: u32, started: Instant) {
    let elapsed = started.elapsed().as_secs_f64();
    let per_frame = elapsed / done as f64;
    let left = per_frame * (total - done) as f64;
    eprintln!(
        "  {done}/{total} frames  {:.1} fps  {per_frame:.3}s each  eta {}",
        done as f64 / elapsed.max(1e-9),
        clock(left)
    );
}

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}m{:02}s", s / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_import::parse_scene;

    const XML: &str = r##"<scene width="180" height="320" totalTime="500" fps="50">
  <shape id="1" label="box" startTime="0" endTime="500" fillType="color" s=".rect">
    <transform><location value="90,160"/></transform>
    <fillColor value="#FFFF0000"/>
    <property name="size" type="vec2" value="40,40"/>
  </shape>
</scene>"##;

    #[test]
    fn a_clip_that_starts_late_is_offset_not_trimmed() {
        let audio = Audio {
            path: PathBuf::from("song.mp4"),
            delay_ms: 500,
        };
        assert_eq!(
            audio_input(&audio, 0.0),
            vec!["-itsoffset", "0.500", "-i", "song.mp4"]
        );
        // Starting the picture at 2 s skips into the clip, and one that begins
        // after that is waited for less.
        assert_eq!(
            audio_input(&audio, 2000.0),
            vec!["-ss", "1.500", "-i", "song.mp4"]
        );
        assert_eq!(
            audio_input(&audio, 200.0),
            vec!["-itsoffset", "0.300", "-i", "song.mp4"]
        );
        let at_zero = Audio {
            path: PathBuf::from("song.mp4"),
            delay_ms: 0,
        };
        assert_eq!(audio_input(&at_zero, 0.0), vec!["-i", "song.mp4"]);
        assert_eq!(
            audio_input(&at_zero, 1000.0),
            vec!["-ss", "1.000", "-i", "song.mp4"]
        );
    }

    #[test]
    fn size_defaults_to_the_scene_and_honours_a_long_side() {
        let scene = parse_scene(XML).expect("parses");
        assert_eq!(export_size(&scene, None), (180, 320));
        assert_eq!(export_size(&scene, Some(160)), (90, 160));
    }

    /// The whole path, through ffmpeg: five frames at 50 fps of a 500 ms scene,
    /// then the file is opened again to count what actually landed in it.
    #[test]
    #[ignore = "needs ffmpeg on PATH"]
    fn writes_a_playable_file_of_the_expected_length() {
        let scene = parse_scene(XML).expect("parses");
        let store = MediaStore::new();
        let gpu = Gpu::new();
        let out = std::env::temp_dir().join("am-export-test.mp4");
        let opts = Options {
            out: out.to_string_lossy().to_string(),
            fps: None,
            long_side: Some(160),
            from_ms: None,
            to_ms: None,
        };
        let frames = run(&scene, &store, gpu.as_ref(), &opts, None, None).expect("exports");
        assert_eq!(frames, 25, "500 ms at 50 fps is 25 frames");
        let size = std::fs::metadata(&out).expect("file exists").len();
        assert!(size > 1000, "a real mp4, got {size} bytes");
        let _ = std::fs::remove_file(&out);
    }

    /// The sound alone comes out as an mp3, as long as the project.
    #[test]
    fn the_sound_is_written_as_an_mp3_as_long_as_the_project() {
        if !am_media::ffmpeg_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("mota-mp3-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tone = dir.join("tone.wav");
        let made = am_media::quiet("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=1"])
            .arg(&tone)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            return;
        }
        let out = dir.join("out.mp3");
        if write_mp3(&tone, 500, 3000, &out).is_err() {
            // This ffmpeg has no mp3 encoder; nothing to say about the rest.
            return;
        }
        let probe = am_media::quiet("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=codec_name:format=duration"])
            .args(["-of", "default=nw=1:nk=1"])
            .arg(&out)
            .output()
            .expect("ffprobe runs");
        let text = String::from_utf8_lossy(&probe.stdout).to_string();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("mp3"), "{text}");
        let seconds: f64 = lines.next().and_then(|l| l.parse().ok()).expect("a duration");
        assert!((seconds - 3.0).abs() < 0.2, "{seconds}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picked_name_gets_the_extension_of_the_format() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(named_for(&p("a"), Format::Mp4), p("a.mp4"));
        assert_eq!(named_for(&p("a.mp4"), Format::Mp4), p("a.mp4"));
        // A name typed with another video kind stays as typed.
        assert_eq!(named_for(&p("a.MOV"), Format::Mp4), p("a.MOV"));
        assert_eq!(named_for(&p("a.final"), Format::Mkv), p("a.final.mkv"));
        // But a picture is not given a video's name, nor the reverse.
        assert_eq!(named_for(&p("a.mp4"), Format::Png), p("a.mp4.png"));
        assert_eq!(named_for(&p("a.png"), Format::Mp3), p("a.png.mp3"));
        assert_eq!(named_for(&p("a.mp3"), Format::Mp3), p("a.mp3"));
    }

    #[test]
    fn the_file_name_decides_what_is_made() {
        assert_eq!(Container::of("a.mp4"), Container::Video);
        assert_eq!(Container::of("a.MOV"), Container::Video);
        assert_eq!(Container::of("a.mkv"), Container::Video);
        assert_eq!(Container::of("dir.gif/a.webm"), Container::Webm);
        assert_eq!(Container::of("a.GIF"), Container::Gif);
        assert_eq!(Container::of("a"), Container::Video);
        // A GIF is smaller and slower than the project; a size asked for wins.
        assert_eq!(Container::Gif.long_side(None), Some(540));
        assert_eq!(Container::Gif.long_side(Some(300)), Some(300));
        assert_eq!(Container::Video.long_side(None), None);
        assert_eq!(Container::Gif.fps(60.0), 20.0);
        assert_eq!(Container::Gif.fps(12.0), 12.0);
        assert_eq!(Container::Webm.fps(60.0), 60.0);
    }

    /// A webm and a gif really come out, as the kind their name says.
    #[test]
    #[ignore = "needs ffmpeg on PATH"]
    fn webm_and_gif_are_written_as_what_they_are_called() {
        let scene = parse_scene(XML).expect("parses");
        let store = MediaStore::new();
        let gpu = Gpu::new();
        let tone = std::env::temp_dir().join("am-export-kinds.m4a");
        let made = am_media::quiet("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi"])
            .args(["-i", "sine=frequency=440:duration=2", "-c:a", "aac"])
            .arg(&tone)
            .status()
            .expect("ffmpeg makes the tone");
        assert!(made.success());
        let audio = Audio {
            path: tone.clone(),
            delay_ms: 0,
        };
        for (name, codec, has_sound) in [("webm", "vp9", true), ("gif", "gif", false)] {
            let out = std::env::temp_dir().join(format!("am-export-kind.{name}"));
            let opts = Options {
                out: out.to_string_lossy().to_string(),
                fps: None,
                long_side: Some(160),
                from_ms: None,
                to_ms: None,
            };
            run(&scene, &store, gpu.as_ref(), &opts, Some(&audio), None).expect("exports");
            let probe = am_media::quiet("ffprobe")
                .args(["-v", "error", "-show_entries", "stream=codec_name", "-of", "csv=p=0"])
                .arg(&out)
                .output()
                .expect("ffprobe runs");
            let codecs = String::from_utf8_lossy(&probe.stdout).to_string();
            assert!(codecs.contains(codec), "{name}: {codecs:?}");
            assert_eq!(codecs.contains("opus"), has_sound, "{name}: {codecs:?}");
            let _ = std::fs::remove_file(&out);
        }
        let _ = std::fs::remove_file(&tone);
    }

    /// A tone in, an audio stream out: the mux path is one ffmpeg invocation and
    /// only a file probe can say whether the maps really kept the second input.
    #[test]
    #[ignore = "needs ffmpeg on PATH"]
    fn the_soundtrack_reaches_the_file() {
        let tone = std::env::temp_dir().join("am-export-tone.m4a");
        let made = am_media::quiet("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi"])
            .args(["-i", "sine=frequency=440:duration=2"])
            .args(["-c:a", "aac"])
            .arg(&tone)
            .status()
            .expect("ffmpeg makes the tone");
        assert!(made.success(), "tone was not written");

        let scene = parse_scene(XML).expect("parses");
        let store = MediaStore::new();
        let gpu = Gpu::new();
        let out = std::env::temp_dir().join("am-export-audio.mp4");
        let opts = Options {
            out: out.to_string_lossy().to_string(),
            fps: None,
            long_side: Some(160),
            from_ms: None,
            to_ms: None,
        };
        let audio = Audio {
            path: tone.clone(),
            delay_ms: 0,
        };
        run(&scene, &store, gpu.as_ref(), &opts, Some(&audio), None).expect("exports");

        let probe = am_media::quiet("ffprobe")
            .args(["-v", "error", "-select_streams", "a"])
            .args(["-show_entries", "stream=codec_name"])
            .args(["-of", "csv=p=0"])
            .arg(&out)
            .output()
            .expect("ffprobe runs");
        let codecs = String::from_utf8_lossy(&probe.stdout);
        assert!(
            codecs.contains("aac"),
            "no audio stream in the export, got {codecs:?}"
        );
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&tone);
    }

    /// A way to time a real project and to prove a change leaves the picture
    /// alone: `MOTA_BENCH=<file.alight> MOTA_BENCH_OUT=<file.mp4>` exports
    /// `MOTA_BENCH_FRAMES` frames (30 by default) from the middle of it and
    /// prints the time breakdown. Compare two builds with ffmpeg's framemd5.
    #[test]
    #[ignore = "needs MOTA_BENCH and ffmpeg"]
    fn bench_a_real_project() {
        let Ok(path) = std::env::var("MOTA_BENCH") else {
            return;
        };
        let pkg = am_import::open_package(&path).expect("opens");
        let mut store = crate::media_store_for(&pkg);
        store.set_video_side(None);
        crate::install_package_fonts(&pkg);
        let gpu = Gpu::new();
        let frames: f64 = std::env::var("MOTA_BENCH_FRAMES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30.0);
        let from: f64 = std::env::var("MOTA_BENCH_FROM")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5000.0);
        let to = from + frames * 1000.0 / (pkg.scene.fps as f64).max(1.0);
        let opts = Options {
            out: std::env::var("MOTA_BENCH_OUT").unwrap_or_else(|_| "/tmp/mota-bench.mp4".into()),
            fps: None,
            long_side: std::env::var("MOTA_BENCH_SIDE").ok().and_then(|v| v.parse().ok()),
            from_ms: Some(from),
            to_ms: Some(to),
        };
        let t = Instant::now();
        let n = run(&pkg.scene, &store, gpu.as_ref(), &opts, None, None).expect("exports");
        println!("{n} frames in {:.2}s", t.elapsed().as_secs_f64());
    }
}
