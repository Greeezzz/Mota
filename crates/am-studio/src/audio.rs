//! The preset's soundtrack, played under the preview.
//!
//! Every rodio call happens on one dedicated thread. That is not tidiness: a
//! `try_seek` on an AAC-in-MP4 decoder rewinds the whole container, and doing
//! it from the frame loop froze the window ("not responding") once the scene
//! wrapped and the drift crossed the tolerance. Here the UI only drops commands
//! into a channel it never waits on.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use rodio::{Decoder, Sink};

/// How far the audio may drift from the playhead before it is pulled back.
/// A frame at 60 fps is 16 ms, so this is about four frames: audible on a
/// hard cut, invisible while scrubbing.
const TOLERANCE_MS: f64 = 80.0;

/// What the UI asks the audio thread to do. Late commands are stale by
/// definition, so the thread keeps only the newest of a burst.
enum Cmd {
    /// Match this playhead position and play.
    Play(f64),
    Pause,
}

pub struct Preview {
    tx: Sender<Cmd>,
    /// Held so the thread is joined rather than leaked; dropping the sender
    /// already ends its loop.
    _worker: std::thread::JoinHandle<()>,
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

fn append(path: &Path, sink: &Sink) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // `File` straight in: wrapped in a `BufReader`, rodio 0.20's symphonia path
    // panicked on AAC-in-MP4 (a seek during probe it never expects).
    let decoder = Decoder::new(file).map_err(|e| format!("decode: {e}"))?;
    sink.append(decoder);
    Ok(())
}

impl Preview {
    /// Opens the device and starts the worker. The first decode happens before
    /// returning, so a codec this build cannot read is reported at load rather
    /// than when someone presses space.
    pub fn open(path: PathBuf) -> Result<Preview, String> {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let worker = std::thread::Builder::new()
            .name("mota-audio".into())
            .spawn(move || run_audio(path, rx, ready_tx))
            .map_err(|e| format!("audio thread: {e}"))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Preview {
                tx,
                _worker: worker,
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("audio thread stopped before it started".into()),
        }
    }

    /// Keeps the soundtrack under the playhead while the scene is playing.
    /// Never blocks: a backlog just means the worker is busy, and the newest
    /// position arrives on the next frame.
    pub fn follow(&mut self, playhead_ms: f64) {
        let _ = self.tx.send(Cmd::Play(playhead_ms));
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }
}

fn run_audio(path: PathBuf, rx: Receiver<Cmd>, ready: Sender<Result<(), String>>) {
    let stream = match rodio::OutputStreamBuilder::open_default_stream() {
        Ok(stream) => stream,
        Err(e) => {
            let _ = ready.send(Err(format!("no audio device: {e}")));
            return;
        }
    };
    let sink = Sink::connect_new(stream.mixer());
    if let Err(e) = append(&path, &sink) {
        let _ = ready.send(Err(e));
        return;
    }
    sink.pause();
    let _ = ready.send(Ok(()));

    let mut playing = false;
    let mut bad_seeks: u8 = 0;
    while let Ok(first) = rx.recv() {
        // Drain whatever else arrived while the last command ran and act on the
        // newest: a backlog of stale playheads is worse than none.
        let mut cmd = first;
        while let Ok(next) = rx.try_recv() {
            cmd = next;
        }
        match cmd {
            Cmd::Play(playhead_ms) => {
                if sink.empty() {
                    // Wrapped around, or the clip is shorter than the scene.
                    if append(&path, &sink).is_err() {
                        continue;
                    }
                }
                let played_ms = sink.get_pos().as_secs_f64() * 1000.0;
                if needs_seek(played_ms, playhead_ms) && bad_seeks < 3 {
                    match sink.try_seek(Duration::from_secs_f64(playhead_ms.max(0.0) / 1000.0)) {
                        Ok(()) => bad_seeks = 0,
                        // A decoder that cannot seek keeps playing from where it
                        // is; better a lagging soundtrack than a dead one.
                        Err(_) => bad_seeks = bad_seeks.saturating_add(1),
                    }
                }
                if !playing {
                    sink.play();
                    playing = true;
                }
            }
            Cmd::Pause => {
                if playing {
                    sink.pause();
                    playing = false;
                }
            }
        }
    }
    drop(stream);
}
