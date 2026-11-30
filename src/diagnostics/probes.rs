//! Explicit bounded probes. Captured output is validated, never copied into reports.

use std::{
    io::{Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use base64::Engine as _;
use serde_json::{json, Value};

use super::{DiagnosticContext, DiagnosticOptions, EmbeddingSource};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        // The child owns its process group: terminate descendants which kept pipes open too.
        unsafe {
            libc::kill(-(self.0.id() as i32), libc::SIGKILL);
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn nonblocking(fd: i32) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        Err("Cannot monitor probe output".into())
    } else {
        Ok(())
    }
}

pub(super) fn command(
    mut command: Command,
    input: &[u8],
    options: &DiagnosticOptions,
) -> Result<Vec<u8>, String> {
    if options.cancelled() {
        return Err("Probe was cancelled before execution".into());
    }
    let deadline = Instant::now() + options.timeout;
    let mut process = Process(
        command
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| "Could not start the probe executable".to_string())?,
    );
    // All current probe requests are smaller than PIPE_BUF; never send user data.
    if !input.is_empty() {
        process
            .0
            .stdin
            .as_mut()
            .ok_or("Probe input unavailable")?
            .write_all(input)
            .map_err(|_| "Could not send the probe request")?;
    }
    process.0.stdin.take();
    let mut output = process.0.stdout.take().ok_or("Probe output unavailable")?;
    let mut errors = process
        .0
        .stderr
        .take()
        .ok_or("Probe error stream unavailable")?;
    nonblocking(output.as_raw_fd())?;
    nonblocking(errors.as_raw_fd())?;
    let mut stdout = Vec::new();
    let mut total = 0usize;
    let mut closed = [false; 2];
    loop {
        if options.cancelled() {
            return Err("Probe was cancelled; its process group was terminated".into());
        }
        if Instant::now() >= deadline {
            return Err("Probe timed out; its process group was terminated".into());
        }
        for (index, stream) in [&mut output as &mut dyn Read, &mut errors as &mut dyn Read]
            .into_iter()
            .enumerate()
        {
            if closed[index] {
                continue;
            }
            loop {
                let mut buffer = [0u8; 8192];
                match stream.read(&mut buffer) {
                    Ok(0) => {
                        closed[index] = true;
                        break;
                    }
                    Ok(count) => {
                        total = total.saturating_add(count);
                        if total > options.max_output_bytes {
                            return Err("Probe output exceeded the configured byte limit".into());
                        }
                        if index == 0 {
                            stdout.extend_from_slice(&buffer[..count]);
                        }
                        if Instant::now() >= deadline {
                            return Err("Probe timed out; its process group was terminated".into());
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => return Err("Could not read probe output".into()),
                }
            }
        }
        if closed.iter().all(|closed| *closed) {
            if let Some(status) = process
                .0
                .try_wait()
                .map_err(|_| "Could not inspect probe completion")?
            {
                return if status.success() {
                    Ok(stdout)
                } else {
                    Err(format!(
                        "Probe exited unsuccessfully (status {})",
                        status.code().unwrap_or(-1)
                    ))
                };
            }
        }
        std::thread::sleep(
            Duration::from_millis(2).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

fn validate_vector(value: &Value) -> Result<(), String> {
    let rows = value["data"]
        .as_array()
        .filter(|rows| rows.len() == 1)
        .ok_or("Probe reply must contain exactly one embedding")?;
    let vector = rows[0]["embedding"]
        .as_array()
        .ok_or("Probe reply has no embedding vector")?;
    if vector.len() != crate::vectors::DIMENSION {
        return Err(format!(
            "Probe returned {} dimensions; this index requires {}",
            vector.len(),
            crate::vectors::DIMENSION
        ));
    }
    let mut norm = 0.0;
    for number in vector {
        let value = number
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or("Probe vector contains an invalid number")?;
        norm += value * value;
    }
    if !norm.is_finite() || norm <= 0.0 {
        return Err("Probe vector is zero or non-finite".into());
    }
    Ok(())
}

pub(super) fn embedding(
    source: &EmbeddingSource,
    context: &DiagnosticContext,
    options: &DiagnosticOptions,
) -> Result<(), String> {
    if options.cancelled() {
        return Err("Embedding probe was cancelled".into());
    }
    match source {
        EmbeddingSource::Http { endpoint, model } => {
            // The engine's exact existing address policy; no new global networking rules.
            let url = crate::local_url::local_url(endpoint).map_err(|_| {
                "Embedding endpoint does not satisfy the existing local-address policy"
            })?;
            let agent = ureq::AgentBuilder::new()
                .try_proxy_from_env(false)
                .redirects(0)
                .timeout(options.timeout)
                .build();
            let response = agent
                .post(url.as_str())
                .send_json(json!({"model":model,"input":["snapx diagnostic probe"]}))
                .map_err(|error| match error {
                    ureq::Error::Status(status, _) => {
                        format!("Embedding probe answered HTTP {status}")
                    }
                    _ => "Embedding request failed or timed out".into(),
                })?;
            let mut bytes = Vec::new();
            response
                .into_reader()
                .take(options.max_output_bytes as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "Embedding reply failed or timed out")?;
            if bytes.len() > options.max_output_bytes {
                return Err("Embedding reply exceeded the configured byte limit".into());
            }
            let value: Value =
                serde_json::from_slice(&bytes).map_err(|_| "Embedding reply is not valid JSON")?;
            validate_vector(&value)
        }
        EmbeddingSource::Native => {
            let engine = context
                .engine_executable
                .as_ref()
                .ok_or("No engine executable is available for an isolated model probe")?;
            let mut cmd = Command::new(engine);
            cmd.args(["worker", "--text-only"])
                .env_remove("SNAPX_EMBED_URL")
                .env_remove("SNAPX_EMBED_MODEL");
            if let Some(folder) = context
                .model_directories
                .iter()
                .find(|folder| folder.join(crate::model_files::TEXT.name).is_file())
            {
                cmd.env("SNAPX_MODELS", folder);
            }
            let bytes = command(cmd, b"{\"id\":1,\"op\":\"text\",\"inputs\":[\"snapx diagnostic probe\"]}\n{\"id\":2,\"op\":\"quit\"}\n", options)?;
            let mut ready = false;
            let mut valid = false;
            for line in bytes
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
            {
                let reply: Value = serde_json::from_slice(line)
                    .map_err(|_| "Model worker returned invalid JSON")?;
                if reply["ready"] == true {
                    ready = reply["info"]["dim"].as_u64() == Some(crate::vectors::DIMENSION as u64);
                }
                if reply["id"] == 1
                    && reply["ok"] == true
                    && reply["dim"].as_u64() == Some(crate::vectors::DIMENSION as u64)
                {
                    let encoded = reply["vectors"]
                        .as_str()
                        .ok_or("Model worker omitted its vector")?;
                    let vector = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|_| "Model worker returned invalid vector encoding")?;
                    if vector.len() != crate::vectors::DIMENSION * 4 {
                        return Err("Model worker returned an invalid vector length".into());
                    }
                    let floats: Vec<f32> = vector
                        .chunks_exact(4)
                        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                        .collect();
                    validate_vector(&json!({"data":[{"embedding":floats}]}))?;
                    valid = true;
                }
            }
            if ready && valid {
                Ok(())
            } else {
                Err("Model worker did not complete the embedding probe".into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn worker(directory: &std::path::Path, reply: &str) -> std::path::PathBuf {
        let path = directory.join("worker");
        fs::write(
            &path,
            format!("#!/bin/sh\ncat >/dev/null\ncat <<'SNAPX_REPLY'\n{reply}\nSNAPX_REPLY\n"),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[test]
    fn isolated_native_worker_validates_wire_vectors_without_loading_a_real_model() {
        let directory = tempfile::tempdir().unwrap();
        let mut context = DiagnosticContext::new(
            "test",
            directory.path().join("settings"),
            directory.path().join("index"),
        );
        let bytes: Vec<u8> = (0..crate::vectors::DIMENSION)
            .flat_map(|_| 1.0f32.to_le_bytes())
            .collect();
        let ready = json!({"ready":true,"info":{"dim":768}}).to_string();
        let reply=json!({"id":1,"ok":true,"dim":768,"vectors":base64::engine::general_purpose::STANDARD.encode(bytes)}).to_string();
        context.engine_executable = Some(worker(directory.path(), &format!("{ready}\n{reply}")));
        assert!(embedding(
            &EmbeddingSource::Native,
            &context,
            &DiagnosticOptions::default()
        )
        .is_ok());
        for reply in [
            "not-json".into(),
            "{}".into(),
            format!("{ready}\n{}", json!({"id":1,"ok":true,"dim":768})),
            format!(
                "{ready}\n{}",
                json!({"id":1,"ok":true,"dim":768,"vectors":"bad-base64!"})
            ),
            format!(
                "{ready}\n{}",
                json!({"id":1,"ok":true,"dim":768,"vectors":"AAAAAA=="})
            ),
        ] {
            context.engine_executable = Some(worker(directory.path(), &reply));
            assert!(embedding(
                &EmbeddingSource::Native,
                &context,
                &DiagnosticOptions::default()
            )
            .is_err());
        }
        context.engine_executable = None;
        assert!(embedding(
            &EmbeddingSource::Native,
            &context,
            &DiagnosticOptions::default()
        )
        .is_err());
        let mut command = Command::new(directory.path().join("missing"));
        command.arg("--version");
        assert!(super::command(command, &[], &DiagnosticOptions::default()).is_err());
    }

    #[test]
    fn vector_validation_and_cancelled_commands_never_claim_readiness() {
        for reply in [
            json!({}),
            json!({"data":[{},{}]}),
            json!({"data":[{"embedding":[1,2]}]}),
            json!({"data":[{"embedding":vec![Value::Null;768]}]}),
        ] {
            assert!(validate_vector(&reply).is_err());
        }
        let options = DiagnosticOptions::default();
        options
            .cancellation
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(super::command(Command::new("/bin/sleep"), &[], &options).is_err());
        let directory = tempfile::tempdir().unwrap();
        let context = DiagnosticContext::new(
            "test",
            directory.path().join("settings"),
            directory.path().join("index"),
        );
        assert!(embedding(&EmbeddingSource::Native, &context, &options).is_err());
    }
}
