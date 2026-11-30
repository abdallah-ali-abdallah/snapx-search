use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use super::Settings;

pub const DIMENSIONS: usize = 128;
pub(super) const REFERENCE_MAX_PIXELS: u64 = 32_000_000;
pub(super) const REFERENCE_MAX_SIDE: u32 = 8192;

#[derive(Clone, Deserialize)]
pub(crate) struct Face {
    #[serde(rename = "box")]
    pub bounds: [f32; 4],
    pub score: f32,
    pub vector: Vec<f32>,
}

pub struct Detector {
    child: Child,
    input: ChildStdin,
    replies: Receiver<String>,
}

fn command() -> Result<Command> {
    if let Some(python) = std::env::var_os("SNAPX_FACE_PYTHON") {
        let mut command = Command::new(python);
        command.arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("app/data/faces/worker.py"));
        return Ok(command);
    }
    command_at(&crate::paths::support().join("faces"))
}

fn command_at(dir: &Path) -> Result<Command> {
    let python = dir.join("venv/bin/python");
    let worker = dir.join("worker.py");
    if !python.is_file() || !worker.is_file() {
        bail!("Face inference runtime is missing. Install face models from the setup wizard or Face indexing settings.");
    }
    let mut command = Command::new(python);
    command.arg(worker);
    Ok(command)
}

pub fn available() -> bool {
    command().is_ok()
}

impl Detector {
    pub fn start() -> Result<Self> {
        Self::spawn(command()?)
    }

    pub(crate) fn start_at(directory: &Path) -> Result<Self> {
        Self::spawn(command_at(directory)?)
    }

    pub(super) fn start_for_reference() -> Result<Self> {
        let mut command = command()?;
        command
            .env(
                "OPENCV_IO_MAX_IMAGE_PIXELS",
                REFERENCE_MAX_PIXELS.to_string(),
            )
            .env("OPENCV_IO_MAX_IMAGE_WIDTH", REFERENCE_MAX_SIDE.to_string())
            .env("OPENCV_IO_MAX_IMAGE_HEIGHT", REFERENCE_MAX_SIDE.to_string());
        Self::spawn(command)
    }

    fn spawn(mut command: Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Could not start the face worker")?;
        let input = child.stdin.take().expect("face worker stdin is piped");
        let stdout = child.stdout.take().expect("face worker stdout is piped");
        let (sender, replies) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line.len() > 8 * 1024 * 1024 || sender.send(line).is_err() {
                    break;
                }
            }
        });
        let worker = Self {
            child,
            input,
            replies,
        };
        if worker.reply()?["ready"] != true {
            bail!("Face worker did not initialize");
        }
        Ok(worker)
    }

    fn reply(&self) -> Result<Value> {
        let reply = self
            .replies
            .recv_timeout(Duration::from_secs(45))
            .context("Face worker stopped or timed out")?;
        let value: Value = serde_json::from_str(&reply).context("Invalid face worker reply")?;
        if let Some(error) = value["error"].as_str() {
            bail!("{error}");
        }
        Ok(value)
    }

    pub(crate) fn detect(&mut self, image: &Path, options: &Settings) -> Result<Vec<Face>> {
        let path = image
            .to_str()
            .context("Face image path is not valid UTF-8")?;
        writeln!(
            self.input,
            "{}",
            json!({"path":path, "min_face":options.min_face, "confidence":options.confidence})
        )?;
        self.input.flush()?;
        let faces: Vec<Face> = serde_json::from_value(self.reply()?["faces"].clone())?;
        if faces.iter().any(|face| {
            face.vector.len() != DIMENSIONS
                || !face.vector.iter().all(|v| v.is_finite())
                || !face.bounds.iter().all(|v| v.is_finite())
                || !face.score.is_finite()
        }) {
            bail!("Face worker returned invalid geometry or embeddings");
        }
        Ok(faces)
    }
}

impl Drop for Detector {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
