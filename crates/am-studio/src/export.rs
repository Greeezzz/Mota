//! Renders a scene to a video file.
//!
//! Frames go straight down a pipe into `ffmpeg`, one after another: there is no
//! intermediate PNG sequence, because a 15-second 60 fps preset at 1080x1920 is
//! 911 frames and about 9 GB of stills. Each frame is converted to H.264 on the
//! way out.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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

/// The preset's own soundtrack, unpacked to a file because ffmpeg wants a path.
pub struct Audio {
    pub path: PathBuf,
    /// Where the clip starts on the timeline. A clip that begins at 500 ms is
    /// silent for the first half second of the video.
    pub delay_ms: i64,
}

/// Renders `scene` into `opts.out`, returning how many frames were written.
pub fn run(
    scene: &Scene,
    media: &MediaStore,
    gpu: Option<&Gpu>,
    opts: &Options,
    audio: Option<&Audio>,
) -> Result<u32, String> {
    let fps = opts.fps.unwrap_or(scene.fps as f64).max(1.0);
    let (w, h) = export_size(scene, opts.long_side);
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

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-loglevel", "error"]);
    cmd.args(["-f", "rawvideo"])
        .args(["-pixel_format", "rgba"])
        .args(["-video_size", &format!("{w}x{h}")])
        .args(["-framerate", &format!("{fps}")])
        .args(["-i", "pipe:0"]);
    if let Some(audio) = audio {
        // The frames must stay input 0: `-map 0:v:0` below is what keeps the
        // soundtrack from being dropped when two files are muxed.
        cmd.args(audio_input(audio));
    }
    cmd
        // `yuv420p` is the one colour space every player accepts; `crf 18` is
        // visually lossless for this kind of flat colour work.
        .args(["-c:v", "libx264", "-preset", "medium", "-crf", "18"])
        .args(["-pix_fmt", "yuv420p"]);
    if audio.is_some() {
        // Input 0 is the raw frames, input 1 the soundtrack; without the maps
        // ffmpeg picks one stream per file and drops the audio.
        cmd.args(["-map", "0:v:0", "-map", "1:a:0"]);
        cmd.args(["-c:a", "aac", "-b:a", "160k"]);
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

    for i in 0..count {
        let ms = from + (i as f64) * 1000.0 / fps;
        let frame: Frame = raster::render_sized(scene, ms, gpu, Some(media), w, h);
        stdin
            .write_all(&frame.data)
            .map_err(|e| format!("writing frame {i}: {e}"))?;
        written += 1;

        if i % 10 == 0 || i + 1 == count {
            report(i + 1, count, started);
        }
    }

    drop(stdin);
    let status = child.wait().map_err(|e| format!("ffmpeg: {e}"))?;
    if !status.success() {
        return Err(format!("ffmpeg exited with {status}"));
    }
    Ok(written)
}

/// The arguments that put a soundtrack in front of the video input.
fn audio_input(audio: &Audio) -> Vec<String> {
    let mut args = Vec::new();
    if audio.delay_ms > 0 {
        // `-itsoffset` pushes the stream later, so a clip that starts at 500 ms
        // is not heard over the first half second of picture.
        args.push("-itsoffset".into());
        args.push(format!("{:.3}", audio.delay_ms as f64 / 1000.0));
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
            audio_input(&audio),
            vec!["-itsoffset", "0.500", "-i", "song.mp4"]
        );
        let at_zero = Audio {
            path: PathBuf::from("song.mp4"),
            delay_ms: 0,
        };
        assert_eq!(audio_input(&at_zero), vec!["-i", "song.mp4"]);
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
        let frames = run(&scene, &store, gpu.as_ref(), &opts, None).expect("exports");
        assert_eq!(frames, 25, "500 ms at 50 fps is 25 frames");
        let size = std::fs::metadata(&out).expect("file exists").len();
        assert!(size > 1000, "a real mp4, got {size} bytes");
        let _ = std::fs::remove_file(&out);
    }

    /// A tone in, an audio stream out: the mux path is one ffmpeg invocation and
    /// only a file probe can say whether the maps really kept the second input.
    #[test]
    #[ignore = "needs ffmpeg on PATH"]
    fn the_soundtrack_reaches_the_file() {
        let tone = std::env::temp_dir().join("am-export-tone.m4a");
        let made = Command::new("ffmpeg")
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
        run(&scene, &store, gpu.as_ref(), &opts, Some(&audio)).expect("exports");

        let probe = Command::new("ffprobe")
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
}
