//! Decodes the media a scene points at.
//!
//! A layer's `<media>` reference is an `am-internal:///<sha1>` URI; the bytes
//! live in the project package under that hash. Images are decoded in-process
//! with the `image` crate. Video is handed to `ffmpeg`, which this crate keeps
//! running and reads frame after frame, so playing forward costs a decode per
//! frame and only a jump costs a new process. This is the one place this crate
//! shells out.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::{Arc, Mutex};

use image::imageops::FilterType;

/// A decoded picture, 8-bit straight (non-premultiplied) RGBA, row-major.
/// `i / 255.0` for every byte, so reading a texel is a lookup instead of a
/// division. The values are the very ones the division gives.
pub const INV255: [f32; 256] = {
    let mut table = [0.0f32; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = i as f32 / 255.0;
        i += 1;
    }
    table
};

#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            rgba,
        }
    }

    /// Bilinear sample at `(u, v)` in 0..1, returned **premultiplied** because
    /// that is what the compositor blends. Outside 0..1 clamps to the edge, so
    /// a layer stretched past its picture repeats its border rather than
    /// smearing transparency across the frame.
    pub fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        if self.width == 0 || self.height == 0 {
            return [0.0; 4];
        }
        let w = self.width as f32;
        let h = self.height as f32;
        // Pixel centres sit at +0.5, so shift before flooring.
        let x = (u.clamp(0.0, 1.0) * w - 0.5).max(0.0);
        let y = (v.clamp(0.0, 1.0) * h - 0.5).max(0.0);
        let x0 = x.floor() as u32;
        let y0 = y.floor() as u32;
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;

        let texel = |x: u32, y: u32| -> [f32; 4] {
            let o = ((y * self.width + x) * 4) as usize;
            let a = INV255[self.rgba[o + 3] as usize];
            [
                INV255[self.rgba[o] as usize] * a,
                INV255[self.rgba[o + 1] as usize] * a,
                INV255[self.rgba[o + 2] as usize] * a,
                a,
            ]
        };

        let a = texel(x0, y0);
        let b = texel(x1, y0);
        let c = texel(x0, y1);
        let d = texel(x1, y1);
        let mut out = [0.0; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            out[i] = top + (bottom - top) * fy;
        }
        out
    }

    /// Scales the picture down so its long side is at most `max`. A 4K photo on
    /// a layer a sixth of a 720p preview does not need 8 megapixels decoded into
    /// memory, and sampling a downscaled copy looks the same at that size.
    fn fit_within(self, max: u32) -> Self {
        let long = self.width.max(self.height);
        if long <= max || long == 0 {
            return self;
        }
        let scale = max as f32 / long as f32;
        let w = ((self.width as f32 * scale).round() as u32).max(1);
        let h = ((self.height as f32 * scale).round() as u32).max(1);
        let buffer =
            image::RgbaImage::from_raw(self.width, self.height, self.rgba).expect("rgba length");
        let resized = image::imageops::resize(&buffer, w, h, FilterType::Triangle);
        Image::from_rgba(w, h, resized.into_raw())
    }
}

/// What a `<media>` entry turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Image,
    Video,
    Unknown,
}

/// Decoded video frames kept, in bytes.
const FRAME_BUDGET: usize = 192 << 20;

/// Decoders left running between requests. One clip used by two layers at
/// different times needs two, or each would restart the other's.
const DECODERS: usize = 4;

#[derive(Clone)]
struct VideoInfo {
    width: u32,
    height: u32,
    fps: f64,
    path: PathBuf,
}

#[derive(Default)]
struct Cache {
    images: HashMap<String, Option<Arc<Image>>>,
    videos: HashMap<String, Option<VideoInfo>>,
    frames: HashMap<(String, i64), Option<Arc<Image>>>,
    /// Frame keys oldest first, for staying inside [`FRAME_BUDGET`].
    order: VecDeque<(String, i64)>,
    frame_bytes: usize,
    decoders: Vec<Decoder>,
}

/// Resolves the media a scene references, by content hash.
///
/// Cheap to hold and safe to share: decoding is lazy and every cache is behind
/// one mutex, so a `&MediaStore` is enough to draw with.
#[derive(Default)]
pub struct MediaStore {
    /// Uppercase content hash to the raw bytes from the package.
    bytes: HashMap<String, Arc<Vec<u8>>>,
    kinds: HashMap<String, Kind>,
    /// A layer can name media by the file's own name instead of its hash
    /// (`amproj:27fd0cf2...jpg`), while the package filed the bytes under the
    /// `<media sig>` hash. This maps the first to the second. Keys are
    /// lowercased full file names — real ones carry dots and underscores
    /// (`ssstik.io_1794731001301.mp4`), so they cannot be split like a stem.
    names: HashMap<String, String>,
    cache: Mutex<Cache>,
    /// Long side video is decoded down to; `None` keeps its own size.
    video_side: Option<u32>,
}

/// Pictures are downscaled to this on the long side. The preview is capped at
/// 720 px, so anything much past that is detail no pixel can show.
const MAX_DECODE_SIDE: u32 = 2048;

impl MediaStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one media file. `mime` decides whether it is treated as video; a
    /// missing mime falls back to the file extension.
    pub fn insert(&mut self, hash: &str, mime: Option<&str>, bytes: Vec<u8>) {
        let key = hash.to_uppercase();
        // New bytes under an old key means every decoded frame of the old file
        // is wrong. Dropping the entry (not caching a failure) makes the next
        // `image` call decode the new bytes.
        if let Ok(mut cache) = self.cache.lock() {
            cache.images.remove(&key);
            cache.videos.remove(&key);
            cache.decoders.retain(|d| d.key != key);
            cache.drop_frames(|hash| hash == key);
        }
        let kind = classify(mime, bytes.get(..16).unwrap_or(&[]));
        self.kinds.insert(key.clone(), kind);
        self.bytes.insert(key, Arc::new(bytes));
    }

    /// Number of media files held.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Points `name` (a file name as a layer's URI spells it) at the file
    /// already inserted under `key`.
    pub fn alias(&mut self, name: &str, key: &str) {
        self.names.insert(name.to_lowercase(), key.to_uppercase());
    }

    /// Puts your own file where the preset had one. The key is kept — a layer
    /// names the media it was authored against, and that name does not change
    /// because the file did. A slot that never had bytes (a bare XML) is filled
    /// the same way.
    ///
    /// Returns false when the URI names nothing at all.
    pub fn replace(&mut self, uri: &str, mime: Option<&str>, bytes: Vec<u8>) -> bool {
        let Some(key) = self.key_of(uri) else {
            return false;
        };
        self.insert(&key, mime, bytes);
        true
    }

    /// The raw file behind a URI, if there is one.
    pub fn bytes(&self, uri: &str) -> Option<&[u8]> {
        self.bytes.get(&self.key_of(uri)?).map(|b| b.as_slice())
    }

    /// A copy of the media as it is now, for a worker thread to render from
    /// while this one goes on being edited. The files and everything already
    /// decoded are shared, so it is cheap; running decoders are not.
    pub fn snapshot(&self) -> Self {
        let cache = self.cache.lock().map(|c| c.fork()).unwrap_or_default();
        Self {
            bytes: self.bytes.clone(),
            kinds: self.kinds.clone(),
            names: self.names.clone(),
            cache: Mutex::new(cache),
            video_side: self.video_side,
        }
    }

    /// Lets go of decoded video and running decoders, for a store that is only
    /// being held in case it is wanted again.
    pub fn trim(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.decoders.clear();
            cache.drop_frames(|_| true);
        }
    }

    /// Decodes video no larger than `side` on its long edge. A preview has no
    /// use for more, and it is several times quicker; an export passes `None`.
    pub fn set_video_side(&mut self, side: Option<u32>) {
        if self.video_side == side {
            return;
        }
        self.video_side = side;
        if let Ok(mut cache) = self.cache.lock() {
            cache.decoders.clear();
            cache.drop_frames(|_| true);
        }
    }

    /// The hash a URI resolves to: by file name when the scene wrote one, by
    /// content hash otherwise.
    pub fn key_of(&self, uri: &str) -> Option<String> {
        if let Some((_, name)) = uri.rsplit_once(':') {
            if let Some(key) = self.names.get(&name.to_lowercase()) {
                return Some(key.clone());
            }
        }
        hash_of(uri)
    }

    pub fn kind_of(&self, uri: &str) -> Option<bool> {
        let key = self.key_of(uri)?;
        match self.kinds.get(&key) {
            Some(Kind::Video) => Some(true),
            Some(_) => Some(false),
            None => None,
        }
    }

    /// Whether any media is a video. Video is read forward by decoders that
    /// are cheap to follow and costly to restart, so it wants its frames asked
    /// for in order.
    pub fn has_video(&self) -> bool {
        self.kinds.values().any(|k| *k == Kind::Video)
    }

    /// Decodes a still picture. Returns `None` for video, for a hash that is not
    /// in the package, and for bytes that no decoder accepted — the last one
    /// also caches the failure, so a broken file costs one attempt, not one per
    /// frame.
    pub fn image(&self, uri: &str) -> Option<Arc<Image>> {
        let key = self.key_of(uri)?;
        if self.kinds.get(&key) == Some(&Kind::Video) {
            return None;
        }
        let mut cache = self.cache.lock().ok()?;
        if let Some(hit) = cache.images.get(&key) {
            return hit.clone();
        }
        let decoded = self
            .bytes
            .get(&key)
            .and_then(|bytes| image::load_from_memory(bytes).ok())
            .map(|img| {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                Arc::new(Image::from_rgba(w, h, rgba.into_raw()).fit_within(MAX_DECODE_SIDE))
            });
        cache.images.insert(key, decoded.clone());
        decoded
    }

    /// The video frame showing at `time_s` seconds into the clip.
    ///
    /// Quantises to the source frame rate, so asking twice inside one frame's
    /// span returns the same picture from the cache. `None` for a still picture:
    /// ffmpeg would open one happily, as a film one frame long.
    pub fn video_frame(&self, uri: &str, time_s: f64) -> Option<Arc<Image>> {
        let key = self.key_of(uri)?;
        if self.kinds.get(&key) == Some(&Kind::Image) {
            return None;
        }
        let info = self.video_info(&key)?;
        let index = (time_s.max(0.0) * info.fps).round() as i64;
        let cache_key = (key.clone(), index);
        // Close enough ahead that reading up to it beats starting again.
        let reach = (info.fps * 2.0) as i64;

        let running = {
            let mut cache = self.cache.lock().ok()?;
            if let Some(hit) = cache.frames.get(&cache_key) {
                return hit.clone();
            }
            let best = cache
                .decoders
                .iter()
                .enumerate()
                .filter(|(_, d)| d.key == key && d.next <= index && index - d.next <= reach)
                .max_by_key(|(_, d)| d.next)
                .map(|(i, _)| i);
            best.map(|i| cache.decoders.remove(i))
        };

        // Decoded outside the lock: other layers go on being served meanwhile.
        let mut decoder = running.or_else(|| Decoder::start(&key, &info, index, self.video_side));
        let frame = decoder.as_mut().and_then(|d| d.frame(index)).map(Arc::new);
        let mut cache = self.cache.lock().ok()?;
        if let (Some(decoder), true) = (decoder, frame.is_some()) {
            if cache.decoders.len() >= DECODERS {
                cache.decoders.remove(0);
            }
            cache.decoders.push(decoder);
        }
        cache.keep(cache_key, frame.clone());
        frame
    }

    fn video_info(&self, key: &str) -> Option<VideoInfo> {
        {
            let mut cache = self.cache.lock().ok()?;
            if let Some(hit) = cache.videos.get(key) {
                return hit.clone();
            }
            let info = self
                .bytes
                .get(key)
                .and_then(|bytes| probe_video(key, bytes));
            cache.videos.insert(key.to_string(), info.clone());
            info
        }
    }
}

/// The content hash inside an `am-internal:///HASH.ext` URI, uppercased.
fn hash_of(uri: &str) -> Option<String> {
    let rest = uri
        .strip_prefix("am-internal:///")
        .or_else(|| uri.rsplit('/').next())?;
    // `am:9B1F....mp4` and `amproj:name.jpg` carry a scheme before the stem.
    let rest = rest.rsplit_once(':').map_or(rest, |(_, after)| after);
    let stem = rest.split('.').next()?;
    if stem.is_empty() {
        None
    } else {
        Some(stem.to_uppercase())
    }
}

/// Video is recognised by MIME first, then by the file's own magic bytes, so a
/// package that lost its `type=` attribute still plays.
fn classify(mime: Option<&str>, head: &[u8]) -> Kind {
    if let Some(m) = mime {
        if m.starts_with("video/") {
            return Kind::Video;
        }
        if m.starts_with("image/") {
            return Kind::Image;
        }
    }
    // ISO base media (`ftyp`) at offset 4 covers mp4/mov/m4v.
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return Kind::Video;
    }
    if head.starts_with(&[0x89, b'P', b'N', b'G']) || head.starts_with(&[0xFF, 0xD8]) {
        return Kind::Image;
    }
    if head.starts_with(b"RIFF") && head.len() >= 12 && &head[8..12] == b"WEBP" {
        return Kind::Image;
    }
    Kind::Unknown
}

/// Where `ffmpeg` lives. An override keeps this working on machines without it
/// on `PATH`, which is most Windows machines.
fn ffmpeg() -> String {
    std::env::var("AM_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_string())
}

/// A child program that does not open a console window of its own. Without
/// this, every `ffmpeg` started by the windowed app flashes a black box on
/// Windows.
pub fn quiet(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Whether `ffmpeg` can be started at all. Without it every video layer stays a
/// flat tint, so the window says so. Asked once: the header draws every frame.
pub fn ffmpeg_available() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| {
        quiet(ffmpeg())
            .arg("-version")
            .output()
            .is_ok_and(|out| out.status.success())
    })
}

/// Pixel size and, for video and sound, length in microseconds: what a saved
/// project writes beside a file.
pub fn describe(path: &Path) -> (Option<(u32, u32)>, Option<u64>) {
    if let Ok(size) = image::image_dimensions(path) {
        return (Some(size), None);
    }
    let duration = quiet(ffmpeg())
        .args(["-hide_banner", "-i"])
        .arg(path)
        .output()
        .ok()
        .and_then(|out| {
            let text = String::from_utf8_lossy(&out.stderr);
            let time = text.split("Duration: ").nth(1)?.split(',').next()?;
            let mut seconds = 0.0;
            for part in time.split(':') {
                seconds = seconds * 60.0 + part.trim().parse::<f64>().ok()?;
            }
            Some((seconds * 1e6) as u64)
        });
    let size = probe_dimensions(path).map(|(w, h, _)| (w, h));
    (size, duration)
}

fn probe_video(key: &str, bytes: &[u8]) -> Option<VideoInfo> {
    let clean: String = key
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(32)
        .collect();
    let path = temp_path(&format!("{clean}-{}", bytes.len()), "mp4");
    let written = std::fs::metadata(&path).is_ok_and(|m| m.len() == bytes.len() as u64);
    if !written && std::fs::write(&path, bytes).is_err() {
        return None;
    }
    let (width, height, fps) = probe_dimensions(&path)?;
    Some(VideoInfo {
        width,
        height,
        fps,
        path,
    })
}

/// Reads the picture size and frame rate out of `ffmpeg -i`. There is no
/// ffprobe-only dependency here on purpose: one tool to find, not two.
fn probe_dimensions(path: &Path) -> Option<(u32, u32, f64)> {
    let out = quiet(ffmpeg())
        .args(["-hide_banner", "-i"])
        .arg(path)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let line = text.lines().find(|l| l.contains("Video:"))?;

    let mut dims = None;
    for token in line.split(|c: char| c == ',' || c == ' ') {
        let token = token.trim();
        if let Some((w, h)) = token.split_once('x') {
            if let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
                if w > 0 && h > 0 {
                    dims = Some((w, h));
                    break;
                }
            }
        }
    }
    let (mut w, mut h) = dims?;
    // A phone clip is often stored on its side; ffmpeg turns it upright as it
    // decodes, so the size to expect is the turned one.
    let turned = text.lines().any(|l| {
        let l = l.trim();
        (l.contains("rotation of") || l.starts_with("rotate"))
            && (l.contains("90") || l.contains("270"))
    });
    if turned {
        std::mem::swap(&mut w, &mut h);
    }

    // "30 fps" or "29.97 fps"
    let fps = line
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|w| w[1] == "fps")
        .and_then(|w| w[0].parse::<f64>().ok())
        .unwrap_or(30.0);

    Some((w, h, if fps > 0.0 { fps } else { 30.0 }))
}

impl Cache {
    fn keep(&mut self, key: (String, i64), frame: Option<Arc<Image>>) {
        let size = frame.as_ref().map_or(0, |f| f.rgba.len());
        if self.frames.insert(key.clone(), frame).is_some() {
            return;
        }
        self.order.push_back(key);
        self.frame_bytes += size;
        while self.frame_bytes > FRAME_BUDGET && self.order.len() > 1 {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(Some(gone)) = self.frames.remove(&old) {
                self.frame_bytes -= gone.rgba.len();
            }
        }
    }

    fn drop_frames(&mut self, gone: impl Fn(&str) -> bool) {
        self.frames.retain(|(hash, _), _| !gone(hash));
        self.order.retain(|(hash, _)| !gone(hash));
        self.frame_bytes = self
            .frames
            .values()
            .map(|f| f.as_ref().map_or(0, |f| f.rgba.len()))
            .sum();
    }

    fn fork(&self) -> Self {
        Self {
            images: self.images.clone(),
            videos: self.videos.clone(),
            frames: self.frames.clone(),
            order: self.order.clone(),
            frame_bytes: self.frame_bytes,
            decoders: Vec::new(),
        }
    }
}

/// One ffmpeg left running, handing out a clip's frames in order.
struct Decoder {
    key: String,
    /// The index of the frame the pipe holds next.
    next: i64,
    width: u32,
    height: u32,
    child: Child,
    out: ChildStdout,
}

impl Decoder {
    /// Starts at frame `index`. `-ss` before `-i` seeks the container, which is
    /// much faster than decoding up to the timestamp; `fps` makes the frames
    /// evenly spaced, so the nth read is `n / fps` seconds further on even for a
    /// recording whose own rate wanders.
    fn start(key: &str, info: &VideoInfo, index: i64, side: Option<u32>) -> Option<Self> {
        let long = info.width.max(info.height).max(1);
        let scale = side.map_or(1.0, |s| (s as f64 / long as f64).min(1.0));
        let width = ((info.width as f64 * scale).round() as u32).max(1);
        let height = ((info.height as f64 * scale).round() as u32).max(1);
        let time = (index as f64 / info.fps).max(0.0);
        let mut child = quiet(ffmpeg())
            .args(["-v", "error", "-nostdin", "-ss", &format!("{time:.4}"), "-i"])
            .arg(&info.path)
            .args(["-an", "-vf", &format!("fps={},scale={width}:{height}", info.fps)])
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let out = child.stdout.take()?;
        Some(Self {
            key: key.to_string(),
            next: index,
            width,
            height,
            child,
            out,
        })
    }

    /// Reads on to frame `index`. `None` once the clip has ended.
    fn frame(&mut self, index: i64) -> Option<Image> {
        let mut rgba = vec![0; (self.width * self.height * 4) as usize];
        while self.next <= index {
            self.out.read_exact(&mut rgba).ok()?;
            self.next += 1;
        }
        Some(Image::from_rgba(self.width, self.height, rgba))
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp_path(key: &str, extension: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("am-studio-media");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("{key}.{extension}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_picture_is_not_played_as_a_film() {
        let mut store = MediaStore::new();
        store.insert("PHOTO", Some("image/png"), png(2, 2, [1, 2, 3, 255]));
        assert!(store.video_frame("amproj:PHOTO.png", 0.0).is_none());
        assert!(store.image("amproj:PHOTO.png").is_some());
    }

    /// Needs ffmpeg, so it is skipped where there is none.
    #[test]
    fn a_clip_reads_the_same_whether_played_or_jumped_to() {
        if !ffmpeg_available() {
            return;
        }
        let path = temp_path("decoder-test", "mp4");
        let made = quiet(ffmpeg())
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .args(["testsrc=size=64x48:rate=10:duration=2", "-pix_fmt", "yuv420p"])
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());
        assert!(made);
        let bytes = std::fs::read(&path).expect("clip");
        let fill = |side| {
            let mut store = MediaStore::new();
            store.insert("CLIP", Some("video/mp4"), bytes.clone());
            store.set_video_side(side);
            store
        };
        let (played, jumped) = (fill(None), fill(None));
        let in_order: Vec<_> = (0..15)
            .map(|i| played.video_frame("am:CLIP.mp4", i as f64 / 10.0).expect("frame"))
            .collect();
        for i in [12usize, 3, 7, 0] {
            let lone = jumped.video_frame("am:CLIP.mp4", i as f64 / 10.0).expect("frame");
            assert_eq!(lone.rgba, in_order[i].rgba, "frame {i}");
        }
        assert_ne!(in_order[0].rgba, in_order[12].rgba);
        assert!(played.video_frame("am:CLIP.mp4", 9.0).is_none());
        let small = fill(Some(32)).video_frame("am:CLIP.mp4", 0.5).expect("frame");
        assert_eq!((small.width, small.height), (32, 24));
    }

    /// An RGBA buffer encoded as a PNG, the way a picked file would arrive.
    fn png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let buffer =
            image::RgbaImage::from_raw(width, height, rgba.repeat((width * height) as usize))
                .expect("buffer");
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode png");
        bytes
    }

    /// Putting your own picture where the preset had one: the bytes change, the
    /// key does not, and the decoded cache is not allowed to keep the old frame.
    #[test]
    fn a_picture_can_be_replaced_behind_its_own_uri() {
        let mut store = MediaStore::new();
        // An `am-internal:///` uri resolves to its stem, uppercased: that is the
        // key the package filed the bytes under.
        store.insert("PHOTO", Some("image/png"), png(2, 2, [255, 0, 0, 255]));
        let uri = "am-internal:///photo.png";
        assert_eq!(
            store.image(uri).expect("decodes").sample(0.5, 0.5)[0],
            1.0,
            "red to start with"
        );

        assert!(
            store.replace(uri, Some("image/png"), png(4, 4, [0, 255, 0, 255])),
            "the uri resolves"
        );
        let replaced = store.image(uri).expect("re-decodes");
        assert_eq!(replaced.width, 4, "the new file's size is what is decoded");
        assert_eq!(
            replaced.sample(0.5, 0.5)[1],
            1.0,
            "and it is the new picture, not the cached one"
        );

        assert!(
            store.replace(
                "am-internal:///nobody.png",
                Some("image/png"),
                png(2, 2, [0, 0, 0, 255])
            ),
            "an empty slot can be filled"
        );
        assert!(!store.replace("", None, Vec::new()), "no uri, no slot");
    }

    fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Image {
        Image::from_rgba(width, height, rgba.repeat((width * height) as usize))
    }

    #[test]
    fn hash_comes_out_of_the_uri() {
        assert_eq!(
            hash_of("am-internal:///9969fe59a1e2.png").as_deref(),
            Some("9969FE59A1E2")
        );
        assert_eq!(hash_of("a/b/DEADBEEF").as_deref(), Some("DEADBEEF"));
        assert_eq!(hash_of(""), None);
    }

    /// Premultiplied, because that is what the compositor blends: a half-alpha
    /// red is (0.5, 0, 0, 0.5), not (1, 0, 0, 0.5).
    #[test]
    fn sampling_returns_premultiplied_colour() {
        let img = solid(4, 4, [255, 0, 0, 128]);
        let px = img.sample(0.5, 0.5);
        assert!(
            (px[0] - 0.502).abs() < 0.01,
            "red should be premultiplied: {px:?}"
        );
        assert_eq!(px[1], 0.0);
        assert!((px[3] - 0.502).abs() < 0.01, "alpha: {px:?}");
    }

    #[test]
    fn sampling_clamps_instead_of_wrapping() {
        let mut img = Image::from_rgba(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        img.rgba[7] = 255;
        assert_eq!(img.sample(-1.0, 0.5), img.sample(0.0, 0.5));
        assert_eq!(img.sample(2.0, 0.5), img.sample(1.0, 0.5));
    }

    /// Two pixels side by side must average, not snap to one of them — that is
    /// the difference between bilinear and nearest.
    #[test]
    fn sampling_interpolates_between_pixels() {
        let img = Image::from_rgba(2, 1, vec![0, 0, 0, 255, 255, 255, 255, 255]);
        let mid = img.sample(0.5, 0.5);
        assert!(
            (mid[0] - 0.5).abs() < 0.06,
            "halfway between black and white should be mid grey, got {mid:?}"
        );
    }

    #[test]
    fn png_bytes_decode_to_a_picture() {
        let mut png = Vec::new();
        {
            let buffer = image::RgbaImage::from_raw(3, 2, [10u8, 20, 30, 255].repeat(6)).unwrap();
            let dynamic = image::DynamicImage::ImageRgba8(buffer);
            dynamic
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
        }

        let mut store = MediaStore::new();
        store.insert("AABBCCDDEEFF0011", Some("image/png"), png);
        let img = store
            .image("am-internal:///aabbccddeeff0011.png")
            .expect("decoded");
        assert_eq!((img.width, img.height), (3, 2));
        assert_eq!(
            img.sample(0.5, 0.5)[0..3],
            [10.0 / 255.0, 20.0 / 255.0, 30.0 / 255.0]
        );
    }

    #[test]
    fn an_unknown_hash_is_none_not_a_panic() {
        let store = MediaStore::new();
        assert!(store.image("am-internal:///NOPE.png").is_none());
        assert!(store.video_frame("am-internal:///NOPE.mp4", 0.0).is_none());
    }

    /// A share can name media by the file's original name while the package
    /// filed it under the content hash, so the store has to know both. The name
    /// carries dots (`ssstik.io_1794731001301.mp4`), which is why it is matched
    /// whole rather than split at the first dot like a hash stem.
    #[test]
    fn a_file_name_finds_the_bytes_filed_under_its_hash() {
        let mut png = Vec::new();
        {
            let buffer = image::RgbaImage::from_raw(3, 2, [10u8, 20, 30, 255].repeat(6)).unwrap();
            image::DynamicImage::ImageRgba8(buffer)
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
        }
        let mut store = MediaStore::new();
        store.insert(
            "07429E1980B73610286577156E9425F8E6DDE4C1",
            Some("image/png"),
            png,
        );
        store.alias(
            "ssstik.io_1794731001301.png",
            "07429E1980B73610286577156E9425F8E6DDE4C1",
        );
        assert_eq!(
            store.kind_of("amproj:ssstik.io_1794731001301.png"),
            Some(false)
        );
        let img = store
            .image("amproj:ssstik.io_1794731001301.png")
            .expect("decodes through the alias");
        assert_eq!((img.width, img.height), (3, 2));
        // And the hash still works on its own.
        assert!(store
            .image("am:07429E1980B73610286577156E9425F8E6DDE4C1.png")
            .is_some());
    }

    #[test]
    fn mime_decides_image_or_video() {
        assert_eq!(classify(Some("video/mp4"), &[]), Kind::Video);
        assert_eq!(classify(Some("image/png"), &[]), Kind::Image);
        // No mime: fall back to the magic bytes.
        assert_eq!(classify(None, b"\x00\x00\x00\x18ftypisom"), Kind::Video);
        assert_eq!(classify(None, &[0x89, b'P', b'N', b'G']), Kind::Image);
        assert_eq!(classify(None, b"junk"), Kind::Unknown);
    }

    /// Video decoding needs `ffmpeg` on PATH, so this is opt-in:
    /// `cargo test -p am-media -- --ignored`.
    ///
    /// It builds a moving test pattern, then asks for two different times and
    /// requires different pictures — a frame at 0.0 and a frame at 0.8 seconds
    /// of a 10 fps clip. Equal pictures would mean the time was ignored.
    #[test]
    #[ignore = "needs ffmpeg on PATH"]
    fn video_frames_follow_the_time() {
        let source = temp_path("SELFTEST", "mp4");
        let status = quiet(ffmpeg())
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=10:duration=1",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .expect("run ffmpeg");
        assert!(status.success(), "ffmpeg could not build the test clip");

        let bytes = std::fs::read(&source).expect("read clip");
        let _ = std::fs::remove_file(&source);

        let mut store = MediaStore::new();
        store.insert("FAKEFAKEFAKEFAKE", Some("video/mp4"), bytes);

        let first = store
            .video_frame("am-internal:///FAKEFAKEFAKEFAKE.mp4", 0.0)
            .expect("frame at 0.0s");
        let later = store
            .video_frame("am-internal:///FAKEFAKEFAKEFAKE.mp4", 0.8)
            .expect("frame at 0.8s");

        assert_eq!((first.width, first.height), (64, 64));
        assert_ne!(
            first.rgba, later.rgba,
            "two times half a second apart must not give the same picture"
        );

        // Asking again for the same time must hit the cache and return the same
        // bytes, not a re-decode that could differ.
        let again = store
            .video_frame("am-internal:///FAKEFAKEFAKEFAKE.mp4", 0.0)
            .expect("cached frame");
        assert_eq!(again.rgba, first.rgba, "the same time is the same frame");
    }
}
