//! Explicit, root-coordinated integration against the ACTUAL installed server and
//! model. Not a stub and not part of ordinary cargo test: starts an owned process,
//! loads its GGUF, performs one tiny typed inference, then stops only that process.
use serde_json::{json, Value};
use snapx::launcher_runtime::decision_runtime::{ManagedConfig, ManagedDecision, RuntimeState};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
#[test]
#[ignore = "Real managed GGUF/GPU integration; run serially only after runtime coordination"]
fn actual_managed_llama_cpp_d3_loads_and_answers_typed_question() {
    assert_eq!(
        std::env::var("SNAPX_RUN_MANAGED_REAL").as_deref(),
        Ok("1"),
        "Set SNAPX_RUN_MANAGED_REAL=1 explicitly after reserving the runtime/GPU slot"
    );
    let text = std::env::var_os("SNAPX_MANAGED_MODEL")
        .map(PathBuf::from)
        .expect("Set SNAPX_MANAGED_MODEL to the model GGUF path");
    let executable = std::env::var_os("SNAPX_MANAGED_EXECUTABLE")
        .map(PathBuf::from)
        .expect("Set SNAPX_MANAGED_EXECUTABLE to the llama-server path");
    let projector = std::env::var_os("SNAPX_MANAGED_PROJECTOR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    let config = ManagedConfig {
        executable,
        model: text,
        projector,
        device: std::env::var("SNAPX_MANAGED_DEVICE").ok(),
        idle_seconds: 30,
        alias: "snapx-managed-real-test".into(),
        ..Default::default()
    };
    config.validate().unwrap();
    let manager = ManagedDecision::new();
    manager.configure(Some(config.clone())).unwrap();
    assert_eq!(manager.snapshot().state, RuntimeState::Stopped);
    let started = Instant::now();
    let ready = manager.ensure_ready().unwrap();
    let cold_ms = started.elapsed().as_secs_f64() * 1000.;
    assert_eq!(manager.snapshot().state, RuntimeState::Ready);
    let again = manager.ensure_ready().unwrap();
    assert_eq!(again.pid, ready.pid);
    let agent = ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout(Duration::from_secs(30))
        .build();
    let mut answers = Vec::new();
    for (language, state, instructions, criteria) in [
        (
            "en",
            "The explicit label is alpha.",
            "Select the label explicitly present in the state.",
            json!({"alpha":"State says alpha","beta":"State says beta"}),
        ),
        (
            "ar",
            "العلامة المكتوبة هي ألفا.",
            "أي علامة مذكورة صراحة في الحالة؟",
            json!({"alpha":"ألفا","beta":"بيتا"}),
        ),
    ] {
        let question = json!({"model":ready.model,"state":state,"questions":{"label":{"type":"choice","instructions":instructions,"criteria":criteria}}});
        let started = Instant::now();
        let answer: Value = agent
            .post(&ready.endpoint)
            .send_json(question)
            .unwrap()
            .into_json()
            .unwrap();
        let request_ms = started.elapsed().as_secs_f64() * 1000.;
        assert_eq!(answer["answers"]["label"]["type"], "choice");
        assert_eq!(
            answer["answers"]["label"]["choice"], "alpha",
            "{language}: {answer}"
        );
        let confidence = answer["answers"]["label"]["confidence"].as_f64().unwrap();
        assert!(confidence.is_finite() && (0.0..=1.0).contains(&confidence));
        let probabilities = answer["answers"]["label"]["probabilities"]
            .as_object()
            .unwrap();
        assert_eq!(probabilities.len(), 2);
        let sum: f64 = probabilities
            .values()
            .map(|v| {
                v.as_f64()
                    .filter(|p| p.is_finite() && (0.0..=1.0).contains(p))
                    .unwrap()
            })
            .sum();
        assert!((sum - 1.).abs() < 0.01);
        answers.push(json!({"language":language,"request_ms":request_ms,"answer":answer}));
    }
    manager.stop();
    assert!(manager.snapshot().pid.is_none());
    assert!(
        !std::path::Path::new(&format!("/proc/{}", ready.pid)).exists(),
        "Owned real child was not reaped"
    );
    manager.configure(None).unwrap();
    assert_eq!(manager.snapshot().state, RuntimeState::Off);
    println!(
        "{}",
        json!({"proof":"actual self-hosted llama.cpp executable plus actual D3 GGUF","executable":config.executable,"model":config.model,"projector":config.projector,"pid":ready.pid,"endpoint":ready.endpoint,"cold_start_ms":cold_ms,"typed_answers":answers,"stopped":true})
    );
}
