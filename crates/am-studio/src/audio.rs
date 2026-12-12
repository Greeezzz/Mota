//! The preset's soundtrack, played under the preview.
//!
//! The file is decoded by `rodio` on the audio thread; this module only has to
//! keep it lined up with the playhead. Nothing here runs during export — the
//! exporter hands the same file to ffmpeg instead.

use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rodio::{Decoder, OutputStream, Sink};

/// How far the audio may drift from the playhead before it is pulled back.
/// A frame at 60 fps is 16 ms, so this is about four frames: audible on a
/// hard cut, invisible while scrubbing.
const TOLERANCE_MS: f64 = 80.0;

/// Never seek more often than this. `try_seek` walks the container back to the
/// nearest packet, and doing that on every frame of a 60 fps preview is what
/// made the window stop answering.
const SEEK_INTERVAL: Duration = Duration::from_millis(250);

pub struct Preview {
    /// Dropping the stream closes the output device, so it is held here.
    _stream: OutputStream,
    sink: Sink,
    path: PathBuf,
    /// Seeking rewinds the whole container, which on a 15 s MP4 costs real
    /// time; do it at most a few times a second or the UI thread hangs.
    last_seek: Option<Instant>,
    /// Seeks that failed in a row. A decoder that cannot seek must not be asked
    /// every frame forever.
    bad_seeks: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_gap_is_worth_a_seek() {
        assert!(
            !needs_seek(1000.0, 1030.0),
            "30 ms of drift is a frame or two"
        );
        assert!(needs_seek(1000.0, 1400.0), "400 ms is audible");
        assert!(needs_seek(1400.0, 1000.0), "and so is being ahead");
    }

    /// The codec, not the device: decoded through the same path the preview
    /// uses, because symphonia needed both AAC and MP4 turned on for this.
    #[test]
    #[ignore = "needs MOTA_AUDIO_SAMPLE"]
    fn decodes_the_preset_sample() {
        let Ok(path) = std::env::var("MOTA_AUDIO_SAMPLE") else {
            return;
        };
        let file = File::open(&path).expect("sample exists");
        let decoder = Decoder::new(file).expect("sample decodes");
        let samples = decoder.take(44100).count();
        println!("decoded {samples} samples from {path}");
        assert!(samples > 0);
    }
}

/// Whether the sound is far enough from the picture to be worth a seek.
/// Seeking is not free (it re-reads the container), so a small drift is left
/// alone and only a real gap is closed.
fn needs_seek(played_ms: f64, playhead_ms: f64) -> bool {
    (played_ms - playhead_ms).abs() > TOLERANCE_MS
}

impl Preview {
    pub fn open(path: PathBuf) -> Result<Preview, String> {
        let stream = rodio::OutputStreamBuilder::open_default_stream()
            .map_err(|e| format!("no audio device: {e}"))?;
        let sink = Sink::connect_new(stream.mixer());
        let mut preview = Preview {
            _stream: stream,
            sink,
            path,
            last_seek: None,
            bad_seeks: 0,
        };
        // Decode once up front: a codec this build cannot read should say so on
        // load, not silently when the user presses play.
        preview.append()?;
        preview.sink.pause();
        Ok(preview)
    }

    fn append(&self) -> Result<(), String> {
        let file = File::open(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        // `File` straight in: wrapped in a `BufReader`, rodio 0.20's symphonia
        // path panicked on AAC-in-MP4 (a seek during probe it never expects).
        let decoder = Decoder::new(file).map_err(|e| format!("decode: {e}"))?;
        self.sink.append(decoder);
        Ok(())
    }

    /// Keeps the soundtrack under the playhead while the scene is playing.
    pub fn follow(&mut self, playhead_ms: f64) {
        let played_ms = self.sink.get_pos().as_secs_f64() * 1000.0;
        if self.sink.empty() {
            // Wrapped around, or the clip is shorter than the scene.
            if self.append().is_err() {
                return;
            }
        }
        if needs_seek(played_ms, playhead_ms)
            && self.bad_seeks < 3
            && self
                .last_seek
                .is_none_or(|at| at.elapsed() >= SEEK_INTERVAL)
        {
            self.last_seek = Some(Instant::now());
            match self
                .sink
                .try_seek(Duration::from_secs_f64(playhead_ms.max(0.0) / 1000.0))
            {
                Ok(()) => self.bad_seeks = 0,
                // Three failures in a row means this decoder cannot seek; the
                // soundtrack keeps playing from wherever it is rather than
                // freezing the frame loop.
                Err(_) => self.bad_seeks = self.bad_seeks.saturating_add(1),
            }
        }
        self.sink.play();
    }

    pub fn pause(&self) {
        self.sink.pause();
    }
}
