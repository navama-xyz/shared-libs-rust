//! Recording the app window to a video with the system's ffmpeg (FR-45,
//! D-075): MP4, H.264, 30 frames a second by default.
//!
//! The app and this plugin share one process, so the app writes raw RGBA
//! frames straight into ffmpeg's standard input: the plugin starts ffmpeg and
//! hands the app that pipe's file descriptor (`recording.start {fd, fps}`).
//! The app captures the window each frame, draws the agent's pointer, and
//! writes frames at a steady rate; `recording.stop` closes the pipe, and
//! ffmpeg finishes the file.

use std::io::Read;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

pub struct Recording {
    pub path: PathBuf,
    child: Child,
    started: Instant,
}

type CallFn = dyn Fn(&str, Value) -> Result<Value, String> + Send;

/// The H.264 encoder this ffmpeg has, best first.
fn encoder() -> Result<&'static str, String> {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "ffmpeg is not installed: recording needs it (e.g. sudo dnf install ffmpeg)".to_owned())?;
    let list = String::from_utf8_lossy(&out.stdout);
    ["libx264", "libopenh264", "h264_vaapi"]
        .into_iter()
        .find(|e| list.lines().any(|l| l.split_whitespace().nth(1) == Some(*e)))
        .ok_or_else(|| "this ffmpeg has no H.264 encoder (libx264 or libopenh264)".to_owned())
}

/// `~/Videos/<app>-<date>-<time>.mp4`, in local time.
fn default_path(app: &str) -> PathBuf {
    let stamp = Command::new("date")
        .arg("+%Y%m%d-%H%M%S")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            secs.to_string()
        });
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Videos").join(format!("{app}-{stamp}.mp4"))
}

pub fn start(call: &CallFn, app: &str, path: Option<&str>, fps: u32) -> Result<Recording, String> {
    let encoder = encoder()?;
    let path = path.map(PathBuf::from).unwrap_or_else(|| default_path(app));
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    }
    // The frame size in pixels (even, as H.264 needs).
    let size = call("recording.prepare", serde_json::json!({}))?;
    let dim = |k: &str| size.get(k).and_then(Value::as_u64).filter(|v| *v > 0).ok_or("the app gave no frame size");
    let (width, height) = (dim("width")?, dim("height")?);

    let mut child = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{width}x{height}"), "-r", &fps.to_string()])
        .args(["-i", "pipe:0"])
        .args(["-c:v", encoder, "-pix_fmt", "yuv420p"])
        .args(if encoder == "libx264" { &["-preset", "veryfast", "-crf", "20"][..] } else { &[][..] })
        .args(["-movflags", "+faststart"])
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't start ffmpeg: {e}"))?;
    let fd = child.stdin.take().ok_or("ffmpeg has no input")?.into_raw_fd();
    if let Err(e) = call("recording.start", serde_json::json!({ "fd": fd, "fps": fps })) {
        // The app didn't take the pipe: close it, and stop ffmpeg.
        drop(unsafe { OwnedFd::from_raw_fd(fd) });
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(Recording { path, child, started: Instant::now() })
}

pub fn stop(call: &CallFn, mut recording: Recording) -> Result<Value, String> {
    // The app writes its last frames and closes the pipe before answering.
    let stopped = call("recording.stop", serde_json::json!({}));
    let seconds = recording.started.elapsed().as_secs_f64();
    let status = recording.child.wait().map_err(|e| e.to_string())?;
    let mut errors = String::new();
    if let Some(mut stderr) = recording.child.stderr.take() {
        let _ = stderr.read_to_string(&mut errors);
    }
    stopped?;
    if !status.success() {
        return Err(format!("ffmpeg failed: {}", errors.trim()));
    }
    let bytes = std::fs::metadata(&recording.path).map(|m| m.len()).unwrap_or(0);
    Ok(json!({ "path": display(&recording.path), "seconds": (seconds * 10.0).round() / 10.0, "bytes": bytes }))
}

fn display(path: &Path) -> String {
    path.display().to_string()
}
