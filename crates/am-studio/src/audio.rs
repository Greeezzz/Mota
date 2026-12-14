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
    // `try_from`, not `new`: it tells the decoder the file length, so it can seek.
    // Without it an MP4 with `moov` at the end, video track first, fails with
    // "Unrecognized format".
    let decoder = Decoder::try_from(file).map_err(|e| format!("decode: {e}"))?;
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
    let debug = std::env::var("MOTA_AUDIO_DEBUG").is_ok();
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

    // The sink cannot be trusted as a clock: `clear()` leaves its reported
    // position where it was, and `try_seek` on an empty sink returns Ok
    // *without* moving the position. Tracking the clock here is what stops the
    // worker from deciding it is always out of sync and rebuilding every frame
    // (which is heard as the soundtrack vanishing after a replay).
    let mut base_ms = 0.0f64;
    let mut since = std::time::Instant::now();
    let mut playing = false;
    let mut last_rebuild = std::time::Instant::now() - Duration::from_secs(1);

    let mut position_ms = |playing: bool, base_ms: f64, since: std::time::Instant| {
        if playing {
            base_ms + since.elapsed().as_secs_f64() * 1000.0
        } else {
            base_ms
        }
    };

    while let Ok(first) = rx.recv() {
        // Drain whatever else arrived while the last command ran and act on the
        // newest: a backlog of stale playheads is worse than none.
        let mut cmd = first;
        while let Ok(next) = rx.try_recv() {
            cmd = next;
        }
        match cmd {
            Cmd::Play(playhead_ms) => {
                let heard_ms = position_ms(playing, base_ms, since);
                let stale = !playing || needs_seek(heard_ms, playhead_ms);
                if stale && last_rebuild.elapsed() >= Duration::from_millis(250) {
                    // Rebuild rather than seek in place: seeking inside
                    // AAC-in-MP4 leaves rodio's decoder reading silence, and a
                    // rebuild is one file open on a thread nobody waits on.
                    sink.clear();
                    if append(&path, &sink).is_err() {
                        continue;
                    }
                    if playhead_ms >= TOLERANCE_MS / 2.0 {
                        let _ = sink.try_seek(Duration::from_secs_f64(playhead_ms / 1000.0));
                    }
                    base_ms = playhead_ms;
                    since = std::time::Instant::now();
                    last_rebuild = since;
                    if debug {
                        eprintln!("audio: rebuild at {playhead_ms:.0} ms");
                    }
                    sink.play();
                    playing = true;
                    continue;
                }
                if !playing {
                    base_ms = playhead_ms;
                    since = std::time::Instant::now();
                    sink.play();
                    playing = true;
                }
            }
            Cmd::Pause => {
                if playing {
                    base_ms = position_ms(playing, base_ms, since);
                    playing = false;
                    sink.pause();
                }
            }
        }
    }
    drop(stream);
}
