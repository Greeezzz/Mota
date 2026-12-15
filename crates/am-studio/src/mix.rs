//! The sound of the video layers, mixed with the soundtrack into one file.
//!
//! The preview plays one sound file and the export puts one under the picture,
//! so the sound of every video layer (and the song, if there is one) is mixed
//! down to a single WAV that both of them use. The mix is rebuilt, off the UI
//! thread, a moment after the layers' places or the songs change.

use std::path::{Path, PathBuf};

use am_core::scene::{Fill, Scene};

use crate::{audio, store, Player};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A video layer's sound: where on the timeline it plays and which part of the
/// footage it is, all in milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Clip {
    pub uri: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub in_ms: i64,
    /// How loud, 1.0 as recorded.
    pub gain: f32,
}

/// Whether the layer shows a video, and so has a sound of its own to set.
pub(crate) fn is_video_layer(scene: &Scene, layer: &am_core::scene::Layer) -> bool {
    matches!(&layer.fill, Fill::Media { uri, .. } if scene.media.iter().any(|m| {
        m.uri == *uri
            && m.mime
                .as_deref()
                .is_some_and(|mime| mime.starts_with("video"))
    }))
}

/// The sound of every shown video layer that is not muted, in layer order.
pub(crate) fn clips(scene: &Scene) -> Vec<Clip> {
    let is_video = |uri: &str| {
        scene.media.iter().any(|m| {
            m.uri == uri
                && m.mime
                    .as_deref()
                    .is_some_and(|mime| mime.starts_with("video"))
        })
    };
    scene
        .all_layers()
        .into_iter()
        .filter(|l| !l.hidden && !l.muted && l.volume > 0.001 && l.end_time > l.start_time)
        // Sound is not stretched with the picture: footage run at another speed is silent.
        .filter(|l| (l.speed - 1.0).abs() < 0.005)
        .filter_map(|l| match &l.fill {
            Fill::Media { uri, .. } if is_video(uri) => Some(Clip {
                uri: uri.clone(),
                start_ms: l.start_time.max(0),
                end_ms: l.end_time,
                // A layer that begins before 0 is heard from where 0 falls in it.
                in_ms: l.in_time + (0 - l.start_time).max(0),
                gain: l.volume,
            }),
            _ => None,
        })
        .collect()
}

/// What one mix is made of, so a changed project can tell it needs another.
pub(crate) fn signature(clips: &[Clip], sizes: &[usize], song: Option<(&Path, i64)>, total_ms: i64) -> String {
    let mut text = format!("{total_ms}");
    for (clip, size) in clips.iter().zip(sizes) {
        text.push_str(&format!(
            "|{}:{}:{}:{}:{:.2}:{size}",
            clip.uri, clip.start_ms, clip.end_ms, clip.in_ms, clip.gain
        ));
    }
    if let Some((path, delay)) = song {
        text.push_str(&format!("|song:{}:{delay}", path.display()));
    }
    text
}

/// One sound that goes into the mix.
pub(crate) struct Source {
    /// A file ffmpeg can read: the video itself, or the song.
    pub file: PathBuf,
    pub start_ms: i64,
    /// `Some((from, length))` for the part of a video to use; a song plays whole.
    pub part: Option<(i64, i64)>,
    /// How loud, 1.0 as recorded.
    pub gain: f32,
}

/// The sound of a video as a WAV beside it, or `None` when it has none.
fn extract(video: &Path) -> Option<PathBuf> {
    let wav = video.with_extension("wav");
    let none = video.with_extension("nosound");
    if none.exists() {
        return None;
    }
    if !wav.exists() {
        let ok = am_media::quiet("ffmpeg")
            .args(["-y", "-loglevel", "error", "-i"])
            .arg(video)
            .args(["-vn", "-map", "0:a:0?", "-ac", "2", "-ar", "44100", "-c:a", "pcm_s16le"])
            .arg(&wav)
            .output()
            .is_ok_and(|out| out.status.success());
        let made = ok && std::fs::metadata(&wav).is_ok_and(|m| m.len() > 1024);
        if !made {
            let _ = std::fs::remove_file(&wav);
            let _ = std::fs::write(&none, b"");
            return None;
        }
    }
    Some(wav)
}

/// The ffmpeg filter graph that lays `parts` on the timeline and adds them up,
/// as one string, and how many inputs it reads.
fn graph(parts: &[(i64, Option<(i64, i64)>, f32)], limiter: bool) -> String {
    let mut graph = String::new();
    let mut labels = String::new();
    for (i, (start, part, gain)) in parts.iter().enumerate() {
        let trim = part.map_or(String::new(), |(from, length)| {
            format!(
                "atrim=start={:.3}:duration={:.3},asetpts=PTS-STARTPTS,",
                from as f64 / 1000.0,
                length as f64 / 1000.0
            )
        });
        let delay = (*start).max(0);
        let loud = if (gain - 1.0).abs() < 0.005 {
            String::new()
        } else {
            format!("volume={gain:.2},")
        };
        graph.push_str(&format!("[{i}:a]{trim}{loud}adelay={delay}|{delay}[a{i}];"));
        labels.push_str(&format!("[a{i}]"));
    }
    // `normalize=0` keeps each sound as loud as it is (ffmpeg 4.4 and newer);
    // older builds get the same by undoing amix's division.
    if limiter {
        graph.push_str(&format!(
            "{labels}amix=inputs={}:duration=longest:normalize=0,alimiter=limit=0.97[m]",
            parts.len()
        ));
    } else {
        graph.push_str(&format!(
            "{labels}amix=inputs={n}:duration=longest,volume={n}[m]",
            n = parts.len()
        ));
    }
    graph
}

/// Mixes the sources into `out`, a WAV `total_ms` long at most. `Ok(false)`
/// when none of them has any sound.
pub(crate) fn build(sources: &[Source], total_ms: i64, out: &Path) -> Result<bool, String> {
    let mut inputs: Vec<(PathBuf, i64, Option<(i64, i64)>, f32)> = Vec::new();
    for source in sources {
        let file = match source.part {
            Some(_) => match extract(&source.file) {
                Some(wav) => wav,
                None => continue,
            },
            None => source.file.clone(),
        };
        inputs.push((file, source.start_ms, source.part, source.gain));
    }
    if inputs.is_empty() {
        return Ok(false);
    }
    let parts: Vec<(i64, Option<(i64, i64)>, f32)> =
        inputs.iter().map(|(_, s, p, g)| (*s, *p, *g)).collect();
    let mut last = String::new();
    for limiter in [true, false] {
        let mut cmd = am_media::quiet("ffmpeg");
        cmd.args(["-y", "-loglevel", "error"]);
        for (file, _, _, _) in &inputs {
            cmd.arg("-i").arg(file);
        }
        // The mix is padded with silence to the project's length.
        let padded = format!(
            "{};[m]apad=whole_dur={:.3}[p]",
            graph(&parts, limiter),
            total_ms as f64 / 1000.0
        );
        cmd.args(["-filter_complex", &padded, "-map", "[p]"]);
        cmd.args(["-t", &format!("{:.3}", total_ms as f64 / 1000.0)]);
        cmd.args(["-ac", "2", "-ar", "44100", "-c:a", "pcm_s16le"]).arg(out);
        match cmd.output() {
            Ok(done) if done.status.success() => return Ok(true),
            Ok(done) => last = String::from_utf8_lossy(&done.stderr).trim().to_string(),
            Err(e) => return Err(format!("ffmpeg: {e}")),
        }
    }
    Err(last)
}

/// How long the layers must hold still before the mix is made again, so that
/// dragging a clip along the timeline does not start one per pixel.
const SETTLE: Duration = Duration::from_millis(400);

/// What the mix last built, is building, and is waiting to build.
#[derive(Default)]
pub(crate) struct State {
    /// The mix playing now: its file and the signature it was made for.
    pub done: Option<(PathBuf, String)>,
    building: Option<String>,
    waiting: Option<(String, Instant)>,
    /// A finished build, left by its thread: the signature it was for, and the
    /// file, or `None` when nothing in the project makes a sound.
    result: Arc<Mutex<Option<(String, Result<Option<PathBuf>, String>)>>>,
    /// The videos written to a file for ffmpeg, by name and size.
    files: std::collections::HashMap<(String, usize), PathBuf>,
    dir: Option<PathBuf>,
    next: u32,
    /// How loud each video's footage is, by name and size; `None` for a film
    /// with no sound.
    peaks: std::collections::HashMap<(String, usize), Option<Arc<Peaks>>>,
    peaking: std::collections::HashSet<(String, usize)>,
    #[allow(clippy::type_complexity)]
    peaked: Arc<Mutex<Vec<((String, usize), Option<Peaks>)>>>,
}

/// The loudness of a film's sound from start to end, one byte a bar.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Peaks {
    pub bars: Vec<u8>,
    pub duration_ms: i64,
}

impl Peaks {
    /// The loudest of the bars between `from` and `to` ms of the footage, 0 to 255.
    pub(crate) fn between(&self, from: i64, to: i64) -> u8 {
        if self.bars.is_empty() || self.duration_ms <= 0 {
            return 0;
        }
        let at = |ms: i64| {
            ((ms.clamp(0, self.duration_ms) as f64 / self.duration_ms as f64) * self.bars.len() as f64)
                as usize
        };
        let (a, b) = (at(from).min(self.bars.len() - 1), at(to).min(self.bars.len()));
        self.bars[a..b.max(a + 1).min(self.bars.len())]
            .iter()
            .copied()
            .max()
            .unwrap_or(0)
    }
}

/// Reads a film's sound at a low rate and keeps the loudest of each stretch.
fn count_peaks(file: &Path) -> Option<Peaks> {
    const RATE: i64 = 4000;
    let out = am_media::quiet("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(file)
        .args(["-vn", "-map", "0:a:0?", "-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "-"])
        .output()
        .ok()?;
    let samples: Vec<i16> = out
        .stdout
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    if samples.len() < RATE as usize / 20 {
        return None;
    }
    // A bar a twentieth of a second, but never more than 3000 of them.
    let bars = (samples.len() / (RATE as usize / 20)).clamp(1, 3000);
    let step = samples.len().div_ceil(bars);
    let bars: Vec<u8> = samples
        .chunks(step)
        .map(|chunk| {
            let loud = chunk.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f32 / 32768.0;
            // A square root, so quiet speech still shows beside loud music.
            (loud.sqrt() * 255.0).round().clamp(0.0, 255.0) as u8
        })
        .collect();
    Some(Peaks {
        bars,
        duration_ms: samples.len() as i64 * 1000 / RATE,
    })
}

impl State {
    /// A different project is open: nothing built before is its mix.
    pub(crate) fn forget(&mut self) {
        self.done = None;
        self.building = None;
        self.waiting = None;
        if let Ok(mut slot) = self.result.lock() {
            *slot = None;
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(dir) = &self.dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl Player {
    /// The work folder, made on first use.
    fn mix_dir(&mut self) -> PathBuf {
        self.mix
            .dir
            .get_or_insert_with(|| {
                let dir = std::env::temp_dir().join(format!("mota-mix-{}", std::process::id()));
                let _ = std::fs::create_dir_all(&dir);
                dir
            })
            .clone()
    }

    /// What the mix would be made of now, and the signature of that; an empty
    /// signature when no video layer has a sound to add.
    fn mix_wanted(&self) -> (Vec<Clip>, String) {
        let Some(loaded) = &self.loaded else {
            return (Vec::new(), String::new());
        };
        let found = clips(&loaded.scene);
        if found.is_empty() {
            return (found, String::new());
        }
        let sizes: Vec<usize> = found
            .iter()
            .map(|c| loaded.media.bytes(&c.uri).map_or(0, |b| b.len()))
            .collect();
        let song = loaded
            .soundtrack
            .as_deref()
            .map(|path| (path, loaded.soundtrack_delay_ms));
        let sig = signature(&found, &sizes, song, loaded.scene.total_time_ms);
        (found, sig)
    }

    /// The sources of a mix: the song, then each video's footage, written to a
    /// file first when it has not been yet.
    fn mix_sources(&mut self, found: &[Clip]) -> Vec<Source> {
        let dir = self.mix_dir();
        let mut sources = Vec::new();
        let Some(loaded) = &self.loaded else {
            return sources;
        };
        if let Some(song) = &loaded.soundtrack {
            sources.push(Source {
                file: song.clone(),
                start_ms: loaded.soundtrack_delay_ms,
                part: None,
                gain: 1.0,
            });
        }
        let wanted: Vec<(String, i64, i64, i64, f32)> = found
            .iter()
            .map(|c| (c.uri.clone(), c.start_ms, c.end_ms, c.in_ms, c.gain))
            .collect();
        for (uri, start_ms, end_ms, in_ms, gain) in wanted {
            let Some(file) = self.video_file(&uri) else {
                continue;
            };
            sources.push(Source {
                file,
                start_ms,
                part: Some((in_ms, end_ms - start_ms)),
                gain,
            });
        }
        sources
    }

    /// A video's bytes as a file ffmpeg can read, written once.
    fn video_file(&mut self, uri: &str) -> Option<PathBuf> {
        let dir = self.mix_dir();
        let loaded = self.loaded.as_ref()?;
        let bytes = loaded.media.bytes(uri)?;
        let key = (uri.to_string(), bytes.len());
        if let Some(file) = self.mix.files.get(&key) {
            return Some(file.clone());
        }
        let ext = crate::slots::file_name(uri)
            .rsplit('.')
            .next()
            .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or("mp4");
        let file = dir.join(format!("v-{}.{ext}", store::hash(bytes)));
        if !file.exists() {
            std::fs::write(&file, bytes).ok()?;
        }
        self.mix.files.insert(key, file.clone());
        Some(file)
    }

    /// How loud a video is, bar by bar, for the timeline, once it is known.
    pub(crate) fn peaks_of(&self, uri: &str) -> Option<Arc<Peaks>> {
        let len = self.loaded.as_ref()?.media.bytes(uri)?.len();
        self.mix.peaks.get(&(uri.to_string(), len))?.clone()
    }

    /// Starts a count of the loudness of each video layer's footage that has
    /// none yet, and takes in the ones that have finished. True when some did.
    fn tick_peaks(&mut self) -> bool {
        let done: Vec<_> = self
            .mix
            .peaked
            .lock()
            .map(|mut got| std::mem::take(&mut *got))
            .unwrap_or_default();
        let changed = !done.is_empty();
        for (key, peaks) in done {
            self.mix.peaking.remove(&key);
            self.mix.peaks.insert(key, peaks.map(Arc::new));
        }
        let uris: Vec<String> = match &self.loaded {
            Some(loaded) => loaded
                .scene
                .all_layers()
                .into_iter()
                .filter(|l| is_video_layer(&loaded.scene, l))
                .filter_map(|l| match &l.fill {
                    Fill::Media { uri, .. } => Some(uri.clone()),
                    _ => None,
                })
                .collect(),
            None => return changed,
        };
        for uri in uris {
            let Some(len) = self.loaded.as_ref().and_then(|l| l.media.bytes(&uri)).map(|b| b.len())
            else {
                continue;
            };
            let key = (uri.clone(), len);
            if self.mix.peaks.contains_key(&key) || self.mix.peaking.contains(&key) {
                continue;
            }
            let Some(file) = self.video_file(&uri) else {
                continue;
            };
            self.mix.peaking.insert(key.clone());
            let slot = self.mix.peaked.clone();
            std::thread::spawn(move || {
                let peaks = count_peaks(&file);
                if let Ok(mut got) = slot.lock() {
                    got.push((key, peaks));
                }
            });
        }
        changed
    }

    /// Called often: takes a finished mix into use, and starts the next one a
    /// moment after the layers stop changing. True when something changed.
    pub(crate) fn tick_mix(&mut self) -> bool {
        let mut changed = self.tick_peaks();
        let (found, wanted) = self.mix_wanted();
        let finished = self.mix.result.lock().ok().and_then(|mut slot| slot.take());
        if let Some((sig, outcome)) = finished {
            self.mix.building = None;
            match outcome {
                Ok(path) if sig == wanted => {
                    match path {
                        Some(path) => {
                            self.mix.done = Some((path.clone(), sig));
                            self.play_file(Some(path));
                        }
                        // Nothing in the video layers makes a sound.
                        None => {
                            self.mix.done = None;
                            self.play_file(None);
                        }
                    }
                    changed = true;
                }
                Ok(_) => {}
                Err(reason) => {
                    eprintln!("sound of the videos not mixed: {reason}");
                    self.notice = Some("could not mix the sound of the videos".into());
                    // Do not try the same mix again until something changes.
                    self.mix.done = Some((PathBuf::new(), sig));
                }
            }
        }
        if wanted.is_empty() {
            // The videos are gone: back to the song alone.
            if self.mix.done.take().is_some() {
                self.play_file(None);
                changed = true;
            }
            self.mix.waiting = None;
            return changed;
        }
        if self.mix.done.as_ref().is_some_and(|(_, sig)| *sig == wanted)
            || self.mix.building.as_ref() == Some(&wanted)
        {
            self.mix.waiting = None;
            return changed;
        }
        match &self.mix.waiting {
            Some((sig, since)) if *sig == wanted => {
                if since.elapsed() < SETTLE || self.mix.building.is_some() {
                    return changed;
                }
            }
            _ => {
                self.mix.waiting = Some((wanted, Instant::now()));
                return changed;
            }
        }
        // Settled: build it.
        self.mix.waiting = None;
        let sources = self.mix_sources(&found);
        let total = self.loaded.as_ref().map_or(0, |l| l.scene.total_time_ms);
        let dir = self.mix_dir();
        self.mix.next += 1;
        let out = dir.join(format!("mix-{}.wav", self.mix.next));
        let slot = self.mix.result.clone();
        self.mix.building = Some(wanted.clone());
        std::thread::spawn(move || {
            let outcome = build(&sources, total, &out).map(|any| any.then_some(out));
            if let Ok(mut slot) = slot.lock() {
                *slot = Some((wanted, outcome));
            }
        });
        changed
    }

    /// Puts `mix` under the preview, or the song alone when it is `None`.
    fn play_file(&mut self, mix: Option<PathBuf>) {
        self.audio = None;
        if std::env::var_os("MOTA_NO_AUDIO").is_some() {
            return;
        }
        let path = mix.or_else(|| self.loaded.as_ref().and_then(|l| l.soundtrack.clone()));
        if let Some(path) = path {
            match audio::Preview::open(path) {
                Ok(preview) => self.audio = Some(preview),
                Err(reason) => eprintln!("sound not played: {reason}"),
            }
        }
    }

    /// The file and delay the export puts under the picture: the mix when the
    /// video layers have a sound, else the song. Makes the mix first, here and
    /// now, if it is not ready.
    pub(crate) fn export_sound(&mut self) -> Option<(PathBuf, i64)> {
        let (found, wanted) = self.mix_wanted();
        if wanted.is_empty() {
            return self
                .loaded
                .as_ref()
                .and_then(|l| l.soundtrack.clone().map(|p| (p, l.soundtrack_delay_ms)));
        }
        if let Some((path, sig)) = &self.mix.done {
            if *sig == wanted && path.exists() {
                return Some((path.clone(), 0));
            }
        }
        let sources = self.mix_sources(&found);
        let total = self.loaded.as_ref().map_or(0, |l| l.scene.total_time_ms);
        let dir = self.mix_dir();
        self.mix.next += 1;
        let out = dir.join(format!("mix-{}.wav", self.mix.next));
        match build(&sources, total, &out) {
            Ok(true) => {
                self.mix.done = Some((out.clone(), wanted));
                Some((out, 0))
            }
            _ => self
                .loaded
                .as_ref()
                .and_then(|l| l.soundtrack.clone().map(|p| (p, l.soundtrack_delay_ms))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_layer_is_heard_where_it_is_and_from_where_it_is_cut() {
        let scene = am_import::parse_scene(
            r##"<scene width="100" height="100" totalTime="9000" fps="30">
  <media uri="amproj:a.mp4" type="video/mp4"/>
  <media uri="amproj:b.png" type="image/png"/>
  <shape id="1" startTime="1000" endTime="4000" inTime="500" fillType="media" fillVideo="amproj:a.mp4" s=".rect"/>
  <shape id="2" startTime="0" endTime="9000" fillType="media" fillImage="amproj:b.png" s=".rect"/>
  <shape id="3" startTime="2000" endTime="3000" hidden="true" fillType="media" fillVideo="amproj:a.mp4" s=".rect"/>
</scene>"##,
        )
        .expect("parses");
        let found = clips(&scene);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (found[0].start_ms, found[0].end_ms, found[0].in_ms),
            (1000, 4000, 500)
        );
    }

    #[test]
    fn a_muted_or_silenced_video_layer_adds_nothing_and_a_quiet_one_is_quieter() {
        let scene = am_import::parse_scene(
            r##"<scene title="t" width="100" height="100" totalTime="5000" fps="30">
  <media uri="amproj:a.mp4" filename="a.mp4" title="a" type="video/mp4" size="1" sig="x" />
  <shape id="1" startTime="0" endTime="1000" fillType="media" fillVideo="amproj:a.mp4" s=".rect"/>
  <shape id="2" startTime="0" endTime="1000" fillType="media" fillVideo="amproj:a.mp4" volume="0.5" s=".rect"/>
  <shape id="3" startTime="0" endTime="1000" fillType="media" fillVideo="amproj:a.mp4" muted="true" s=".rect"/>
  <shape id="4" startTime="0" endTime="1000" fillType="media" fillVideo="amproj:a.mp4" volume="0.00" s=".rect"/>
</scene>"##,
        )
        .expect("parses");
        let gains: Vec<f32> = clips(&scene).iter().map(|c| c.gain).collect();
        assert_eq!(gains, vec![1.0, 0.5]);
        assert!(scene.all_layers().iter().all(|l| is_video_layer(&scene, l)));
    }

    #[test]
    fn the_graph_lays_each_sound_at_its_place() {
        let g = graph(&[(0, None, 1.0), (1500, Some((250, 3000)), 0.5)], true);
        assert!(g.contains("[0:a]adelay=0|0[a0];"), "{g}");
        assert!(
            g.contains("[1:a]atrim=start=0.250:duration=3.000,asetpts=PTS-STARTPTS,volume=0.50,adelay=1500|1500[a1];"),
            "{g}"
        );
        assert!(g.ends_with("[a0][a1]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.97[m]"), "{g}");
    }

    /// A tone then silence shows as loud then flat, and a film with no sound as none.
    #[test]
    fn the_loudness_of_a_film_follows_its_sound() {
        if !am_media::ffmpeg_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("mota-peaks-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let film = dir.join("tone.mp4");
        let made = am_media::quiet("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=red:s=64x64:d=2:r=10"])
            .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=1,apad=whole_dur=2", "-shortest"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .arg(&film)
            .status()
            .is_ok_and(|s| s.success());
        let mute = dir.join("mute.mp4");
        let made_mute = am_media::quiet("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=blue:s=64x64:d=2:r=10"])
            .args(["-an", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&mute)
            .status()
            .is_ok_and(|s| s.success());
        if !(made && made_mute) {
            return;
        }
        let peaks = count_peaks(&film).expect("it has a sound");
        assert!((peaks.duration_ms - 2000).abs() < 150, "{}", peaks.duration_ms);
        assert!(peaks.between(100, 800) > 60, "{}", peaks.between(100, 800));
        assert!(peaks.between(1300, 1900) < 10, "{}", peaks.between(1300, 1900));
        assert!(count_peaks(&mute).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real thing: a tone in a video comes out of the mix, at its place.
    #[test]
    fn a_videos_sound_reaches_the_mix() {
        if !am_media::ffmpeg_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("mota-mix-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("tone.mp4");
        let made = am_media::quiet("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=red:s=64x64:d=2:r=10"])
            .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-shortest"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .arg(&video)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            return;
        }
        let out = dir.join("mix.wav");
        let sources = [Source {
            file: video,
            start_ms: 1000,
            part: Some((0, 2000)),
            gain: 1.0,
        }];
        assert_eq!(build(&sources, 5000, &out), Ok(true));
        // Five seconds of 44.1 kHz stereo 16-bit, give or take the header.
        let size = std::fs::metadata(&out).unwrap().len();
        assert!((size as i64 - 5 * 44100 * 4).abs() < 4096, "{size}");
        // Silent for the first second, then the tone.
        let bytes = std::fs::read(&out).unwrap();
        // ffmpeg may put a LIST chunk before the data, so find the data.
        let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
        let samples: Vec<i16> = bytes[at..]
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        let loud = |from: usize, to: usize| samples[from * 88200..to * 88200].iter().map(|s| s.unsigned_abs() as u64).max().unwrap();
        assert!(loud(0, 1) < 50, "{}", loud(0, 1));
        assert!(loud(1, 2) > 1000, "{}", loud(1, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
