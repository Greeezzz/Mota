//! Draws the preview away from the window's thread, and keeps what it drew.
//!
//! The window only ever picks up finished pictures, so it stays responsive
//! however long a frame takes. While playing, the worker aims a little ahead of
//! the playhead so a slow frame lands in time instead of late. While paused it
//! first sharpens the frame on screen, then draws the ones that follow, so that
//! pressing play starts from frames already made.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use am_core::scene::Scene;
use am_media::MediaStore;
use am_render::Gpu;
use gpui::RenderImage;

/// How much the preview spends on a picture. A slow machine keeps up at
/// `Light`; a fast one can afford `Sharp`. Export is never affected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    Light,
    #[default]
    Normal,
    Sharp,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Light, Quality::Normal, Quality::Sharp];

    /// Long side of the frames that are cached and played.
    fn play_side(self) -> u32 {
        match self {
            Quality::Light => 320,
            Quality::Normal => 540,
            Quality::Sharp => 720,
        }
    }

    /// Long side of the one frame shown while paused.
    fn sharp_side(self) -> u32 {
        match self {
            Quality::Light => 540,
            Quality::Normal => 720,
            Quality::Sharp => 1080,
        }
    }

    /// The preview's own frame rate; a 60 fps project is shown at a part of it.
    fn max_fps(self) -> f64 {
        match self {
            Quality::Light => 20.0,
            Quality::Normal | Quality::Sharp => 30.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Quality::Light => "Light",
            Quality::Normal => "Normal",
            Quality::Sharp => "Sharp",
        }
    }

    /// The next one round the circle, for a button that cycles.
    pub fn next(self) -> Quality {
        match self {
            Quality::Light => Quality::Normal,
            Quality::Normal => Quality::Sharp,
            Quality::Sharp => Quality::Light,
        }
    }

    /// The name it is kept under in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Quality::Light => "light",
            Quality::Normal => "normal",
            Quality::Sharp => "sharp",
        }
    }

    pub fn from_key(key: &str) -> Option<Quality> {
        Quality::ALL.into_iter().find(|q| q.key() == key.trim())
    }
}
/// Finished frames kept, in bytes.
const BUDGET: usize = 256 << 20;

/// Everything a frame depends on, apart from its time.
#[derive(Clone)]
struct Source {
    version: u64,
    scene: Arc<Scene>,
    media: Arc<MediaStore>,
}

#[derive(Default)]
struct State {
    source: Option<Source>,
    playhead_ms: f64,
    playing: bool,
    /// Draft frames of the current version, by frame index.
    frames: HashMap<u32, Arc<RenderImage>>,
    /// The paused frame at full preview size, with the exact time it shows.
    sharp: Option<(f64, Arc<RenderImage>)>,
    /// The newest picture drawn, shown when the wanted one is not ready.
    latest: Option<Arc<RenderImage>>,
    quality: Quality,
    /// How long a draft frame has been taking.
    cost: Duration,
    /// Goes up whenever a picture arrives.
    revision: u64,
    quit: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

pub struct Preview {
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
    version: u64,
}

fn step_ms(scene: &Scene, quality: Quality) -> f64 {
    1000.0 / (scene.fps as f64).clamp(1.0, quality.max_fps())
}

fn frame_count(scene: &Scene, quality: Quality) -> u32 {
    ((scene.total_time_ms as f64 / step_ms(scene, quality)).ceil() as u32).max(1)
}

/// The frame on screen at `ms`. The nudge keeps 500 ms at 30 fps on frame 15
/// rather than a hair below it.
fn index_at(scene: &Scene, quality: Quality, ms: f64) -> u32 {
    ((ms / step_ms(scene, quality) + 1e-6) as u32).min(frame_count(scene, quality) - 1)
}

fn sized(scene: &Scene, long_side: u32) -> (u32, u32) {
    let long = scene.width.max(scene.height).max(1.0);
    let scale = (long_side as f32 / long).min(1.0);
    (
        ((scene.width * scale).round() as u32).max(1),
        ((scene.height * scale).round() as u32).max(1),
    )
}

/// How many draft frames fit in the budget.
fn capacity(scene: &Scene, quality: Quality) -> u32 {
    let (w, h) = sized(scene, quality.play_side());
    (BUDGET / (w as usize * h as usize * 4).max(1)).max(2) as u32
}

#[derive(Debug, PartialEq)]
enum Job {
    Draft(u32),
    Sharp(f64),
}

/// What is most worth drawing now.
fn next_job(state: &State) -> Option<Job> {
    let scene = &state.source.as_ref()?.scene;
    let quality = state.quality;
    let total = frame_count(scene, quality);
    let step = step_ms(scene, quality);
    let here = index_at(scene, quality, state.playhead_ms);
    let window = capacity(scene, quality).min(total);
    let lead = if state.playing {
        // Enough ahead that the frame is done when the playhead gets there.
        let behind = !state.frames.contains_key(&here);
        let frames = (state.cost.as_secs_f64() * 1000.0 / step).ceil() as u32;
        if behind {
            frames.min(window - 1)
        } else {
            0
        }
    } else {
        if !state.frames.contains_key(&here) {
            return Some(Job::Draft(here));
        }
        if !matches!(&state.sharp, Some((at, _)) if *at == state.playhead_ms) {
            return Some(Job::Sharp(state.playhead_ms));
        }
        0
    };
    (lead..window)
        .map(|ahead| (here + ahead) % total)
        .find(|i| !state.frames.contains_key(i))
        .map(Job::Draft)
}

/// Makes room, dropping the frame the playhead will reach last.
fn keep(state: &mut State, scene: &Scene, index: u32, image: Arc<RenderImage>) {
    let quality = state.quality;
    let total = frame_count(scene, quality);
    let here = index_at(scene, quality, state.playhead_ms);
    state.frames.insert(index, image);
    while state.frames.len() > capacity(scene, quality) as usize {
        let Some(&far) = state
            .frames
            .keys()
            .max_by_key(|&&i| (i + total - here) % total)
        else {
            break;
        };
        state.frames.remove(&far);
    }
}

/// Stands in for a frame that could not be drawn.
fn blank() -> Arc<RenderImage> {
    Arc::new(RenderImage::new(vec![image::Frame::new(
        image::RgbaImage::new(1, 1),
    )]))
}

fn run(shared: Arc<Shared>, gpu: Option<Arc<Gpu>>) {
    loop {
        let (source, job, quality) = {
            let Ok(mut state) = shared.state.lock() else {
                return;
            };
            loop {
                if state.quit {
                    return;
                }
                if let (Some(job), Some(source)) = (next_job(&state), state.source.clone()) {
                    break (source, job, state.quality);
                }
                state = match shared.wake.wait(state) {
                    Ok(state) => state,
                    Err(_) => return,
                };
            }
        };
        let (ms, side) = match job {
            Job::Draft(i) => (
                i as f64 * step_ms(&source.scene, quality),
                quality.play_side(),
            ),
            Job::Sharp(ms) => (ms, quality.sharp_side()),
        };
        let (w, h) = sized(&source.scene, side);
        let started = Instant::now();
        // A scene the rasteriser chokes on must cost one frame, not the preview.
        let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::to_render_image(&crate::raster::render_sized(
                &source.scene,
                ms,
                gpu.as_deref(),
                Some(&source.media),
                w,
                h,
            ))
        }))
        .unwrap_or_else(|_| blank());
        let took = started.elapsed();

        let Ok(mut state) = shared.state.lock() else {
            return;
        };
        // An edit while drawing makes this frame a picture of the past; it is
        // still the newest thing to show until the new one lands.
        let current = state
            .source
            .as_ref()
            .is_some_and(|s| s.version == source.version)
            && state.quality == quality;
        state.latest = Some(image.clone());
        state.revision += 1;
        if current {
            match job {
                Job::Draft(i) => {
                    state.cost = took;
                    keep(&mut state, &source.scene, i, image);
                }
                Job::Sharp(at) => state.sharp = Some((at, image)),
            }
        }
    }
}

impl Preview {
    pub fn new(gpu: Option<Arc<Gpu>>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let theirs = shared.clone();
        let worker = std::thread::Builder::new()
            .name("preview".into())
            .spawn(move || run(theirs, gpu))
            .ok();
        Self {
            shared,
            worker,
            version: 0,
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> Option<T> {
        self.shared.state.lock().ok().map(|mut state| f(&mut state))
    }

    /// Draws from this scene and media from now on; frames of the old ones go.
    pub fn show(&mut self, scene: Arc<Scene>, media: Arc<MediaStore>) {
        self.version += 1;
        let version = self.version;
        self.with(|state| {
            state.source = Some(Source {
                version,
                scene,
                media,
            });
            state.frames.clear();
            state.sharp = None;
        });
        self.shared.wake.notify_one();
    }

    /// Draws at another quality from now on. What was drawn at the old one is
    /// the wrong size, so it goes.
    pub fn set_quality(&mut self, quality: Quality) {
        self.with(|state| {
            if state.quality != quality {
                state.quality = quality;
                state.frames.clear();
                state.sharp = None;
            }
        });
        self.shared.wake.notify_one();
    }

    pub fn quality(&self) -> Quality {
        self.with(|state| state.quality).unwrap_or_default()
    }

    /// For another project: nothing of the last one is worth showing.
    pub fn forget(&mut self) {
        self.with(|state| {
            state.source = None;
            state.frames.clear();
            state.sharp = None;
            state.latest = None;
        });
    }

    /// Redraws everything from the same scene, after a font arrives.
    pub fn redraw(&mut self) {
        let Some(Some(source)) = self.with(|s| s.source.clone()) else {
            return;
        };
        self.show(source.scene, source.media);
    }

    /// The picture for this moment, or the newest there is while it is drawn.
    pub fn frame(&mut self, playhead_ms: f64, playing: bool) -> Option<Arc<RenderImage>> {
        let (picture, moved) = self.with(|state| {
            let moved = state.playhead_ms != playhead_ms || state.playing != playing;
            state.playhead_ms = playhead_ms;
            state.playing = playing;
            let quality = state.quality;
            let index = state
                .source
                .as_ref()
                .map(|s| index_at(&s.scene, quality, playhead_ms));
            let sharp = state
                .sharp
                .as_ref()
                .filter(|(at, _)| !playing && *at == playhead_ms)
                .map(|(_, image)| image.clone());
            let picture = sharp
                .or_else(|| index.and_then(|i| state.frames.get(&i).cloned()))
                .or_else(|| state.latest.clone());
            (picture, moved)
        })?;
        if moved {
            self.shared.wake.notify_one();
        }
        picture
    }

    pub fn revision(&self) -> u64 {
        self.with(|s| s.revision).unwrap_or(0)
    }

    /// The stretches already drawn, as milliseconds, for the timeline.
    pub fn cached(&self) -> Vec<(f64, f64)> {
        self.with(|state| {
            let Some(source) = &state.source else {
                return Vec::new();
            };
            let step = step_ms(&source.scene, state.quality);
            let mut indices: Vec<u32> = state.frames.keys().copied().collect();
            indices.sort_unstable();
            runs(&indices)
                .into_iter()
                .map(|(a, b)| (a as f64 * step, (b + 1) as f64 * step))
                .collect()
        })
        .unwrap_or_default()
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.with(|s| s.quit = true);
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Sorted numbers folded into first-and-last pairs of consecutive ones.
fn runs(sorted: &[u32]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &i in sorted {
        match out.last_mut() {
            Some((_, end)) if *end + 1 == i => *end = i,
            _ => out.push((i, i)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(playing: bool, at_ms: f64) -> State {
        let scene = am_import::parse_scene(
            r#"<scene width="1080" height="1080" totalTime="1000" fps="60"></scene>"#,
        )
        .expect("parses");
        State {
            source: Some(Source {
                version: 1,
                scene: Arc::new(scene),
                media: Arc::new(MediaStore::new()),
            }),
            playing,
            playhead_ms: at_ms,
            ..State::default()
        }
    }

    #[test]
    fn paused_draws_the_frame_then_sharpens_it_then_reads_ahead() {
        let mut s = state(false, 500.0);
        assert_eq!(next_job(&s), Some(Job::Draft(15)));
        s.frames.insert(15, blank());
        assert_eq!(next_job(&s), Some(Job::Sharp(500.0)));
        s.sharp = Some((500.0, blank()));
        assert_eq!(next_job(&s), Some(Job::Draft(16)));
        for i in 0..30 {
            s.frames.insert(i, blank());
        }
        assert_eq!(next_job(&s), None);
    }

    #[test]
    fn a_slow_frame_is_aimed_ahead_while_playing() {
        let mut s = state(true, 0.0);
        s.cost = Duration::from_millis(100);
        assert_eq!(next_job(&s), Some(Job::Draft(3)));
        s.frames.insert(0, blank());
        assert_eq!(next_job(&s), Some(Job::Draft(1)));
    }

    #[test]
    fn cached_frames_read_as_stretches() {
        assert_eq!(runs(&[0, 1, 2, 7, 9, 10]), vec![(0, 2), (7, 7), (9, 10)]);
    }

    #[test]
    fn light_draws_fewer_and_smaller_frames_than_normal() {
        let scene = am_import::parse_scene(
            r#"<scene width="1080" height="1920" totalTime="1000" fps="60"></scene>"#,
        )
        .expect("parses");
        assert_eq!(frame_count(&scene, Quality::Normal), 30);
        assert_eq!(frame_count(&scene, Quality::Light), 20);
        assert_eq!(sized(&scene, Quality::Light.play_side()), (180, 320));
        assert!(
            capacity(&scene, Quality::Light) > capacity(&scene, Quality::Sharp),
            "a smaller picture lets more of them be kept"
        );
        // The same moment lands on a frame of each rate.
        assert_eq!(index_at(&scene, Quality::Normal, 500.0), 15);
        assert_eq!(index_at(&scene, Quality::Light, 500.0), 10);
    }

    #[test]
    fn a_quality_is_kept_by_its_name() {
        for q in Quality::ALL {
            assert_eq!(Quality::from_key(q.key()), Some(q));
            assert_eq!(Quality::from_key(&format!(" {}\n", q.key())), Some(q));
        }
        assert_eq!(Quality::from_key("ultra"), None);
        assert_eq!(Quality::Sharp.next(), Quality::Light);
    }
}
