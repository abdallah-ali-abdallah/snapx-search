//! Launch settings and a bounded stdio check for the installed Snapx executable.
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

pub fn is_executable(path: &Path) -> bool {
    path.is_absolute()
        && path.to_str().is_some()
        && path
            .metadata()
            .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
}

pub fn find_program(preferred: &Path) -> Option<PathBuf> {
    let user_install = crate::paths::support().join("bin/snapx");
    [
        preferred.to_path_buf(),
        user_install,
        PathBuf::from("/usr/bin/snapx"),
        PathBuf::from("/usr/local/bin/snapx"),
    ]
    .into_iter()
    .chain(
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .map(|dir| dir.join("snapx")),
    )
    .find(|path| is_executable(path))
}

/// Quote one POSIX shell argument. Config and prompt renderers serialize separately.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn codex_command(program: &str) -> String {
    format!("codex mcp add snapx -- {} mcp", quote(program))
}

pub fn claude_command(program: &str) -> String {
    format!(
        "claude mcp add --transport stdio --scope user snapx -- {} mcp",
        quote(program)
    )
}

pub fn vs_code_config(program: &str) -> String {
    portable_config(program)
}

/// Native Copilot and Cursor use the portable MCP server map.
pub fn portable_config(program: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {"snapx": {"type": "stdio", "command": program, "args": ["mcp"]}}
    }))
    .expect("stdio config is serializable")
}

/// Existing editor-managed VS Code installations keep their separate schema.
pub fn vs_code_legacy_config(program: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "servers": {"snapx": {"type": "stdio", "command": program, "args": ["mcp"]}}
    }))
    .expect("stdio config is serializable")
}

pub fn setup_prompt(program: &str, client: &str, arabic: bool) -> String {
    let path = serde_json::to_string(program).expect("path string serializes");
    let client = serde_json::to_string(client).expect("client string serializes");
    if arabic {
        format!("اربط Snapx المثبت على جهازي بالعميل {client} كخادم MCP محلي باسم snapx عبر stdio. مسار البرنامج كقيمة نصية هو {path} والوسيط الوحيد هو mcp. تحقق من وجود الملف وطريقة إعداد MCP المدعومة في إصدار العميل. إذا كان الوكيل يعمل داخل SSH أو container فتأكد أن البرنامج والمسار متاحان في نفس البيئة. استخدم إعدادات المستخدم والصيغة المناسبة للعميل؛ Copilot الحديث يستخدم mcpServers والإعداد السابق لمحرر VS Code يستخدم servers. احتفظ بكل الإعدادات الأخرى وأنشئ نسخة احتياطية قبل تعديل ملف قائم. أعد استخدام الإدخال المطابق؛ واعرض تعارض الاسم قبل استبدال خادم مختلف. لا تغير مجلدات Snapx أو الموديل أو حالة الإيقاف المؤقت، ولا تثبت خادمًا بديلًا من npm. أعد الاتصال وتحقق من الأدوات search وread_passage وindexed_folders. إذا كان الوصول متاحًا اختبر indexed_folders، ونفذ بحثًا وقراءة مقطع عندما أطلب ذلك. إذا كان الوصول متوقفًا تحقق من رفض الأداة واتركه متوقفًا. أخبرني بما تحقق فعليًا وأي إعادة تشغيل أو موافقة مطلوبة من واجهة العميل.")
    } else {
        format!("Connect the installed Snapx to client {client} as a local stdio MCP server named snapx. The executable path as data is {path}; pass the single argument mcp. Verify the executable and this client's supported setup method and version. For SSH or container agents, verify Snapx and the path exist in that execution environment. Use user settings and the client's correct schema: native Copilot uses mcpServers; legacy VS Code editor configuration uses servers. Preserve all other settings and back up an existing file before editing. Reuse an identical entry; report a conflicting name before replacing a different server. Do not change Snapx folders, model, or paused access; do not install a replacement npm server. Reconnect and verify search, read_passage, and indexed_folders. If access is on, test indexed_folders and search/read a passage when I request it. If access is off, verify the tool is refused and leave access off. Report what actually worked and any restart or client UI approval I need to complete.")
    }
}

pub fn stdio_config(program: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "type": "stdio", "command": program, "args": ["mcp"]
    }))
    .expect("stdio config is serializable")
}

pub fn check(program: &Path) -> Result<()> {
    ensure!(
        is_executable(program),
        "Snapx executable is missing or unavailable"
    );
    let mut command = Command::new(program);
    command
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    snapx::spawn_guard::configure(&mut command, std::process::id(), false);
    let mut child = command.spawn().context("could not start Snapx MCP")?;
    let mut input = child.stdin.take().expect("piped");
    let output = child.stdout.take().expect("piped");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut output = BufReader::new(output);
        let result = (|| -> Result<()> {
            let info = request(
                &mut input,
                &mut output,
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "Snapx Settings", "version": "1"}}
                }),
            )?;
            ensure!(
                info["serverInfo"]["name"] == "snapx",
                "wrong program responded"
            );
            writeln!(
                input,
                "{}",
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
            )?;
            let list = request(
                &mut input,
                &mut output,
                json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/list"
                }),
            )?;
            let tools = list["tools"]
                .as_array()
                .context("Snapx returned no tools")?;
            for name in ["search", "read_passage", "indexed_folders"] {
                ensure!(
                    tools.iter().any(|tool| tool["name"] == name),
                    "Snapx is missing {name}"
                );
            }
            Ok(())
        })();
        let _ = sender.send(result);
    });
    let result = receiver
        .recv_timeout(Duration::from_secs(5))
        .context("Snapx MCP check timed out");
    let _ = child.kill();
    let _ = child.wait();
    result?
}

fn request(input: &mut impl Write, output: &mut impl BufRead, message: Value) -> Result<Value> {
    writeln!(input, "{message}")?;
    input.flush()?;
    let mut line = String::new();
    ensure!(
        output.read_line(&mut line)? > 0,
        "Snapx exited before responding"
    );
    let response: Value = serde_json::from_str(&line).context("invalid MCP response")?;
    ensure!(
        response["id"] == message["id"] && response["jsonrpc"] == "2.0",
        "unexpected MCP response"
    );
    response
        .get("result")
        .cloned()
        .context("Snapx refused the MCP request")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_config_round_trips_paths_and_quotes_the_shell_argument() {
        let path = "/some/App's \"name\"/snapx";
        let config: Value = serde_json::from_str(&vs_code_config(path)).unwrap();
        assert_eq!(config["mcpServers"]["snapx"]["command"], path);
        let legacy: Value = serde_json::from_str(&vs_code_legacy_config(path)).unwrap();
        assert_eq!(legacy["servers"]["snapx"]["command"], path);
        assert!(legacy.get("mcpServers").is_none());
        for arabic in [false, true] {
            let prompt = setup_prompt(path, "Codex", arabic);
            assert!(prompt.contains(&serde_json::to_string(path).unwrap()));
            for tool in ["search", "read_passage", "indexed_folders"] { assert!(prompt.contains(tool)); }
        }
        let output = Command::new("sh")
            .args(["-c", &format!("printf '%s' {}", quote(path))])
            .output()
            .unwrap();
        assert_eq!(output.stdout, path.as_bytes());
    }
}
