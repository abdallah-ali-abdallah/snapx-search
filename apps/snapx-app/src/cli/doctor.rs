//! Thin CLI projection of the shared read-only diagnostic report.

use std::time::Duration;

use anyhow::Result;
use snapx::diagnostics::{self, DiagnosticContext, DiagnosticOptions, DiagnosticReport};

use super::Arguments;

pub fn run(args: &Arguments) -> Result<i32> {
    // The shared legacy parser consumes the next token for valued flags. Preserve
    // JSON errors even when a missing value consumed `--json` itself.
    let as_json = args.flag("--json") || args.values.values().any(|value| value == "--json");
    let mut options = DiagnosticOptions::default();
    options.deep = args.flag("--deep");
    options.probe_embedding = args.flag("--probe-embedding");
    options.probe_tools = args.flag("--probe-tools");
    let valid_flags = [
        "--json",
        "--deep",
        "--probe-embedding",
        "--probe-tools",
        "--help",
        "-h",
    ];
    let invalid = !args.positional.is_empty()
        || !args.lists.is_empty()
        || args
            .flags
            .iter()
            .any(|flag| !valid_flags.contains(&flag.as_str()))
        || args
            .values
            .keys()
            .any(|key| !["--index", "--timeout-ms"].contains(&key.as_str()));
    let timeout = args.values.get("--timeout-ms").map(|value| {
        value
            .parse::<u64>()
            .ok()
            .filter(|n| (1..=120_000).contains(n))
    });
    if invalid
        || matches!(timeout, Some(None))
        || args
            .values
            .get("--index")
            .is_some_and(|path| path.trim().is_empty() || path.starts_with("--"))
    {
        let report = DiagnosticReport::invalid_arguments(
            "cli",
            "Invalid doctor arguments; use --help. --timeout-ms must be 1..120000",
        );
        output(&report, as_json)?;
        return Ok(2);
    }
    if args.flag("--help") || args.flag("-h") {
        println!("snapx doctor [--json] [--index DIR] [--deep] [--probe-embedding] [--probe-tools] [--timeout-ms N]\n\nDefault checks are read-only metadata checks. --deep hashes local model resources and runs bounded SQLite checks.\nProbes are opt-in; embedding may start the selected runtime and sends only synthetic text.\nExit codes: 0 no check errors, 1 check errors, 2 invalid arguments.");
        return Ok(0);
    }
    if let Some(Some(timeout)) = timeout {
        options.timeout = Duration::from_millis(timeout);
    }
    let mut context = DiagnosticContext::from_environment("cli");
    if args.values.contains_key("--index") {
        context.index_directory = args.index_folder()?;
        context.use_saved_index_directory = false;
    }
    let report = diagnostics::run(&context, &options);
    output(&report, as_json)?;
    Ok(report.exit_code())
}

fn output(report: &DiagnosticReport, json: bool) -> Result<()> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    if json {
        serde_json::to_writer(&mut out, report)?;
        writeln!(out)?;
    } else {
        write!(out, "{}", report.human())?;
    }
    Ok(())
}
