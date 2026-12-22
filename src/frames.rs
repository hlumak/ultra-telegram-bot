//! Takes a video apart for those who cannot watch it: a few still pictures,
//! or its sound alone.
//!
//! On a small server `ffmpeg` is most of what this costs, so it opens the file
//! once per picture and goes straight to the moment, on one thread, and only
//! one runs at a time, however many videos there are to look at.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout, timeout_at};
use tracing::debug;

/// The most pictures one video is told by.
const MOST_FRAMES: u32 = 4;
/// The chat waits for them: what is not there by then is left out.
const FRAMES_TIMEOUT: Duration = Duration::from_secs(12);
/// Three minutes of sound take a second or two.
const SOUND_TIMEOUT: Duration = Duration::from_secs(12);
/// What a file may be, as far as `ffmpeg` is to open it. A file of any size
/// can claim to hold a picture of any other, and each pixel takes memory, of
/// which there is little. The formats left out are none that people send, and
/// some of them are lists of other files for `ffmpeg` to open.
struct Bounds {
    formats: &'static str,
    /// The most pixels a picture of it may have.
    pixels: &'static str,
}
/// Decoding a video takes a dozen of its pictures in the memory at once, so
/// those larger than 2560 by 1440 are not opened.
const VIDEO: Bounds = Bounds {
    formats: "mov,matroska,webm,avi,mpeg,mpegts,flv,asf,ogg,gif",
    pixels: "3700000",
};
/// A photo is alone, and one of 24 megapixels may be opened.
const PICTURE: Bounds = Bounds {
    formats: "gif,apng,image2,jpeg_pipe,png_pipe,webp_pipe,webp_anim,bmp_pipe,tiff_pipe",
    pixels: "25000000",
};
/// Makes a picture at most 640 pixels wide and high, and a smaller one no larger.
/// JPEG wants the full range of colors, while most videos keep to a part of it.
const SHRINK: &str = "scale=w='min(640,iw)':h='min(640,ih)'\
    :force_original_aspect_ratio=decrease:out_range=full,format=yuv420p";

/// Whose turn it is to run `ffmpeg`.
static TURN: Semaphore = Semaphore::const_new(1);

/// Up to four JPEG pictures of the video in `file`, `duration` seconds long,
/// in the order they are shown. A still picture is a video of no duration.
pub async fn frames(ffmpeg: &Path, file: &Path, duration: u32) -> Vec<Vec<u8>> {
    let bounds = if duration == 0 { &PICTURE } else { &VIDEO };
    let deadline = Instant::now() + FRAMES_TIMEOUT;
    let mut frames = Vec::new();
    for moment in moments(duration) {
        match timeout_at(deadline, frame(ffmpeg, file, bounds, moment)).await {
            Ok(Ok(frame)) => frames.push(frame),
            Ok(Err(error)) => debug!(?moment, "no frame of the video: {error:#}"),
            Err(_) => {
                debug!(?moment, "no time left for more frames");
                break;
            }
        }
    }
    frames
}

/// The sound of the video in `file`, without its picture, as FLAC. `None` if
/// it has none.
pub async fn sound(ffmpeg: &Path, file: &Path) -> Option<Vec<u8>> {
    let mut command = opening(ffmpeg, file, &VIDEO, Duration::ZERO);
    // Speech is recognized at this rate, whatever it was recorded at.
    command.args(["-vn", "-ac", "1", "-ar", "16000", "-f", "flac", "pipe:1"]);
    match timeout(SOUND_TIMEOUT, run(command)).await {
        Ok(Ok(sound)) => return Some(sound),
        Ok(Err(error)) => debug!("no sound of the video: {error:#}"),
        Err(_) => debug!("the sound of the video takes too long"),
    }
    None
}

/// How far into the video its pictures are taken: at the middles of equal
/// parts, since videos like to begin and end with black.
fn moments(duration: u32) -> Vec<Duration> {
    let count = duration.clamp(1, MOST_FRAMES);
    let whole = Duration::from_secs(duration.into());
    (0..count)
        .map(|index| whole * (2 * index + 1) / (2 * count))
        .collect()
}

/// What the video in `file` shows at `moment`, as a JPEG picture.
async fn frame(ffmpeg: &Path, file: &Path, bounds: &Bounds, moment: Duration) -> Result<Vec<u8>> {
    let mut command = opening(ffmpeg, file, bounds, moment);
    command
        .args(["-frames:v", "1", "-vf", SHRINK, "-threads", "1"])
        .args(["-c:v", "mjpeg", "-q:v", "4"])
        .args(["-f", "image2pipe", "pipe:1"]);
    run(command).await
}

/// `ffmpeg` with `file` opened at `moment`; what to make of it is to follow.
fn opening(ffmpeg: &Path, file: &Path, bounds: &Bounds, moment: Duration) -> Command {
    let mut command = Command::new(ffmpeg);
    command
        .args(["-nostdin", "-loglevel", "error", "-filter_threads", "1"])
        .args(["-format_whitelist", bounds.formats])
        .args(["-max_pixels", bounds.pixels])
        // Said before the file, this is about reading it; said after, about writing.
        .args(["-threads", "1"]);
    // Some still pictures come out empty when a moment of them is asked for.
    if !moment.is_zero() {
        // Before the file it jumps to the moment instead of watching up to it.
        command.args(["-ss", &moment.as_secs_f64().to_string()]);
    }
    command.arg("-i").arg(file);
    command
}

/// Runs `ffmpeg` when its turn comes and gives what it writes.
async fn run(mut command: Command) -> Result<Vec<u8>> {
    let _turn = TURN.acquire().await?;
    let output = command
        .stdin(Stdio::null())
        // Giving up on it must also stop it.
        .kill_on_drop(true)
        .output()
        .await
        .context("cannot run ffmpeg")?;

    let complaint = String::from_utf8_lossy(&output.stderr);
    let complaint = complaint.lines().next().unwrap_or("it says nothing");
    ensure!(output.status.success(), "ffmpeg failed: {complaint}");
    // A moment after the end is no failure to ffmpeg: it just writes nothing.
    ensure!(!output.stdout.is_empty(), "there is nothing there");
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::Duration;

    use tempfile::TempDir;
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;

    use super::{frames, moments, sound};

    /// Where `ffmpeg` is on the machine of a developer: anywhere on the `PATH`.
    const FFMPEG: &str = "ffmpeg";

    /// Makes the file `name` in `dir` out of `ffmpeg`'s test pattern, which
    /// shows other pixels every second. `output` says what it is written as.
    fn drawn(dir: &TempDir, name: &str, pattern: &str, output: &[&str]) -> PathBuf {
        let path = dir.path().join(name);
        let made = Command::new(FFMPEG)
            .args(["-nostdin", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg(pattern)
            .args(output)
            .arg(&path)
            .status()
            .unwrap();
        assert!(made.success());
        path
    }

    /// The width and height of a JPEG picture.
    fn size(jpeg: &[u8]) -> (usize, usize) {
        assert!(jpeg.starts_with(b"\xFF\xD8\xFF"), "not a JPEG");
        let mut decoder = JpegDecoder::new(ZCursor::new(jpeg));
        decoder.decode().unwrap();
        decoder.dimensions().unwrap()
    }

    /// The moments of a video of `duration` seconds, in milliseconds.
    fn milliseconds(duration: u32) -> Vec<u128> {
        (moments(duration).iter())
            .map(Duration::as_millis)
            .collect()
    }

    #[test]
    fn the_moments_are_the_middles_of_equal_parts() {
        assert_eq!(milliseconds(4), [500, 1500, 2500, 3500]);
        assert_eq!(milliseconds(10), [1250, 3750, 6250, 8750]);
        assert_eq!(milliseconds(u32::MAX).len(), 4);
    }

    #[test]
    fn a_short_video_has_fewer_moments_and_a_picture_one() {
        assert_eq!(milliseconds(3), [500, 1500, 2500]);
        assert_eq!(milliseconds(2), [500, 1500]);
        assert_eq!(milliseconds(1), [500]);
        assert_eq!(milliseconds(0), [0]);
    }

    #[tokio::test]
    async fn without_ffmpeg_there_are_no_frames() {
        let nowhere = Path::new("no-ffmpeg-here");
        assert_eq!(frames(nowhere, Path::new("clip.mp4"), 4).await.len(), 0);
    }

    #[tokio::test]
    #[ignore = "needs ffmpeg"]
    async fn a_video_is_seen_as_four_small_pictures_that_differ() {
        let dir = tempfile::tempdir().unwrap();
        // What phones and Telegram make: H.264 whose colors keep to the limited range.
        let h264 = [
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-color_range",
            "tv",
        ];
        for (pattern, expected) in [
            ("testsrc=size=1280x720:rate=10:duration=4", (640, 360)),
            ("testsrc=size=720x1280:rate=10:duration=4", (360, 640)),
            ("testsrc=size=320x240:rate=10:duration=4", (320, 240)),
        ] {
            let name = format!("{}x{}.mp4", expected.0, expected.1);
            let clip = drawn(&dir, &name, pattern, &h264);

            let seen = frames(Path::new(FFMPEG), &clip, 4).await;

            assert_eq!(seen.len(), 4, "{pattern}");
            for frame in &seen {
                assert_eq!(size(frame), expected, "{pattern}");
            }
            assert!(seen.windows(2).all(|pair| pair[0] != pair[1]), "{pattern}");
        }
    }

    #[tokio::test]
    #[ignore = "needs ffmpeg"]
    async fn a_moment_after_the_end_of_the_video_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let clip = drawn(&dir, "clip.mp4", "testsrc=rate=10:duration=2", &[]);

        // The moments are 0.5, 1.5, 2.5 and 3.5.
        assert_eq!(frames(Path::new(FFMPEG), &clip, 4).await.len(), 2);
    }

    #[tokio::test]
    #[ignore = "needs ffmpeg"]
    async fn a_picture_is_its_own_only_frame() {
        let dir = tempfile::tempdir().unwrap();
        for format in ["png", "jpg", "webp", "gif", "bmp", "tiff"] {
            let pattern = "testsrc=size=1000x500:rate=1:duration=1";
            let still = drawn(
                &dir,
                &format!("still.{format}"),
                pattern,
                &["-frames:v", "1"],
            );
            // The files of the bot have no extension: what is in them tells.
            let nameless = dir.path().join(format);
            std::fs::copy(&still, &nameless).unwrap();

            for still in [still, nameless] {
                let seen = frames(Path::new(FFMPEG), &still, 0).await;

                assert_eq!(seen.len(), 1, "{}", still.display());
                assert_eq!(size(&seen[0]), (640, 320), "{}", still.display());
            }
        }
    }

    #[tokio::test]
    #[ignore = "needs ffmpeg"]
    async fn a_picture_too_large_for_the_memory_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let pattern = "color=size=6000x5000:rate=1:duration=1";
        let huge = drawn(&dir, "huge.png", pattern, &["-frames:v", "1"]);

        assert_eq!(frames(Path::new(FFMPEG), &huge, 0).await.len(), 0);
    }

    #[tokio::test]
    #[ignore = "needs ffmpeg"]
    async fn a_video_larger_than_people_send_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        // To decode a video takes many times the memory of one picture of it.
        let video = |size: &str| format!("testsrc=size={size}:rate=2:duration=2");
        let large = drawn(&dir, "large.mp4", &video("3840x2160"), &[]);
        let usual = drawn(&dir, "usual.mp4", &video("2560x1440"), &[]);

        assert_eq!(frames(Path::new(FFMPEG), &large, 2).await.len(), 0);
        assert_eq!(frames(Path::new(FFMPEG), &usual, 2).await.len(), 2);
        // Nor does it get in by being called a picture.
        assert_eq!(frames(Path::new(FFMPEG), &large, 0).await.len(), 0);
    }

    #[tokio::test]
    #[ignore = "needs ffmpeg"]
    async fn the_sound_of_a_video_comes_without_its_picture() {
        let dir = tempfile::tempdir().unwrap();
        let pattern = "testsrc=size=640x640:rate=10:duration=2[out0];sine=duration=2[out1]";
        let video = drawn(&dir, "round.mp4", pattern, &[]);
        let silent = drawn(&dir, "silent.mp4", "testsrc=rate=10:duration=1", &[]);

        let heard = sound(Path::new(FFMPEG), &video).await.unwrap();
        let path = dir.path().join("heard");
        std::fs::write(&path, &heard).unwrap();

        assert!(heard.starts_with(b"fLaC"));
        assert_eq!(frames(Path::new(FFMPEG), &path, 2).await.len(), 0);
        assert_eq!(sound(Path::new(FFMPEG), &silent).await, None);
    }

    #[tokio::test]
    #[ignore = "needs ffmpeg"]
    async fn a_file_that_only_names_other_files_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        drawn(&dir, "secret.mp4", "testsrc=rate=10:duration=1", &[]);
        let list = dir.path().join("list");
        std::fs::write(&list, "ffconcat version 1.0\nfile secret.mp4\n").unwrap();

        assert_eq!(frames(Path::new(FFMPEG), &list, 0).await.len(), 0);
    }
}
