use brownie_llm::FAKE_LLM_MODEL;
use serde_json::{json, Value};
use std::{ffi::OsString, sync::Mutex};

static ENV_LOCK: Mutex<()> = Mutex::new(());
struct Environment(Vec<(OsString, OsString)>);
impl Environment {
    fn isolated() -> Self {
        let saved: Vec<_> = std::env::vars_os()
            .filter(|(key, _)| key.to_str().is_some_and(|key| key.starts_with("BROWNIE_")))
            .collect();
        for (key, _) in &saved {
            std::env::remove_var(key);
        }
        Self(saved)
    }
}
impl Drop for Environment {
    fn drop(&mut self) {
        for (key, _) in std::env::vars_os()
            .filter(|(key, _)| key.to_str().is_some_and(|key| key.starts_with("BROWNIE_")))
        {
            std::env::remove_var(key);
        }
        for (key, value) in &self.0 {
            std::env::set_var(key, value);
        }
    }
}
fn rpc(method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    serde_json::from_str(&brownie_runtime::handle_jsonrpc_input_line(&request.to_string()).unwrap())
        .unwrap()
}

// Fake runs are opt-in only: BROWNIE_LLM_PROVIDER=fake on the environment is
// the single explicit path to a fake task run. Provider selection otherwise
// fails closed (no silent fallback to Fake), but llm.status still reports the
// configured provider and model metadata so operators can see what a task run
// would attempt. will_fallback_to_fake is therefore always false.
enum RunExpectation<'a> {
    // The run executes with the explicitly opted-in Fake provider and both
    // request passes carry the effective Fake model metadata.
    FakeCompleted { model: &'a str },
    // Provider selection fails closed before any LLM request is created.
    FailClosed { failure_class: &'a str },
}

#[allow(clippy::too_many_arguments)]
fn check(
    profile: Option<Value>,
    provider_override: Option<&str>,
    extra_env: &[(&str, &str)],
    expected_provider: &str,
    expected_source: &str,
    expected_model: &str,
    expected_enabled: bool,
    expected_run: RunExpectation<'_>,
) {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _environment = Environment::isolated();
    let workspace = tempfile::tempdir().unwrap();
    std::env::set_var("BROWNIE_WORKSPACE_ROOT", workspace.path());
    std::fs::write(
        workspace.path().join("README.md"),
        "Synthetic Fake metadata fixture.\n",
    )
    .unwrap();
    if let Some(profile) = profile {
        std::fs::create_dir_all(workspace.path().join(".brownie")).unwrap();
        std::fs::write(workspace.path().join(".brownie/config.json"), json!({
            "version":1,"active_profile":"model-fixture","llm":{"profiles":{"model-fixture":profile}}
        }).to_string()).unwrap();
    }
    if let Some(value) = provider_override {
        std::env::set_var("BROWNIE_LLM_PROVIDER", value);
    }
    for (key, value) in extra_env {
        std::env::set_var(key, value);
    }
    let status = rpc("llm.status", json!({}));
    assert!(status.get("error").is_none(), "{status}");
    assert_eq!(status["result"]["provider"], expected_provider);
    assert_eq!(status["result"]["config_source"], expected_source);
    assert_eq!(status["result"]["model"], expected_model);
    assert_eq!(status["result"]["enabled"], expected_enabled);
    assert_eq!(
        status["result"]["will_fallback_to_fake"], false,
        "no provider path may silently fall back to Fake: {status}"
    );
    let config = rpc("runtime.config.get", json!({}));
    assert_eq!(
        config["result"]["llm_status"]["model"],
        status["result"]["model"]
    );
    let diagnostics = rpc("runtime.diagnostics.get", json!({}));
    assert_eq!(
        diagnostics["result"]["llm_status"]["model"],
        status["result"]["model"]
    );
    let modes = rpc("mode.list", json!({}));
    let readonly = modes["result"]["modes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|mode| {
            mode["permissions"]["read_only"] == true
                && mode["permissions"]["workspace_write"] == false
        })
        .unwrap();
    let started = rpc(
        "task.start",
        json!({"goal":"Read README.md and summarize it.","mode_id":readonly["mode_id"]}),
    );
    assert!(started.get("error").is_none(), "{started}");
    let task = &started["result"];
    let run = rpc("task.run", json!({"task_id":task["task_id"]}));
    let events = rpc("run.events", json!({"run_id":task["run_id"]}));
    let requests: Vec<_> = events["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
            event["kind"] == "LlmRequestCreated" || event["kind"] == "SecondPassLlmRequestCreated"
        })
        .collect();
    match expected_run {
        RunExpectation::FakeCompleted { model } => {
            assert_eq!(run["result"]["status"], "Completed", "{run}");
            assert_eq!(requests.len(), 2, "both actual request passes are required");
            for event in requests {
                assert_eq!(event["payload"]["provider"], "Fake");
                assert_eq!(
                    event["payload"]["model"], model,
                    "persisted request metadata must identify the effective Fake model"
                );
            }
        }
        RunExpectation::FailClosed { failure_class } => {
            assert_eq!(run["result"]["status"], "Failed", "{run}");
            assert_eq!(run["result"]["agent_loop"]["final_state"], "Failed");
            let failure = &run["result"]["llm_provider_failure"];
            assert_eq!(failure["failure_class"], failure_class, "{run}");
            assert!(
                requests.is_empty(),
                "fail closed provider selection must not create LLM requests: {events}"
            );
        }
    }
}

#[test]
fn unconfigured_runtime_reports_unknown_and_fails_closed() {
    check(
        None,
        None,
        &[],
        "Unknown",
        "Default",
        "",
        false,
        RunExpectation::FailClosed {
            failure_class: "configuration_invalid",
        },
    );
}
#[test]
fn workspace_fake_without_model_retains_default_metadata() {
    check(
        Some(json!({"provider":"fake"})),
        None,
        &[],
        "Fake",
        "WorkspaceConfig",
        FAKE_LLM_MODEL,
        true,
        RunExpectation::FailClosed {
            failure_class: "configuration_invalid",
        },
    );
}
#[test]
fn workspace_custom_fake_model_requires_explicit_opt_in() {
    check(
        Some(json!({"provider":"fake","model":"custom-fake-model"})),
        None,
        &[],
        "Fake",
        "WorkspaceConfig",
        "custom-fake-model",
        true,
        RunExpectation::FailClosed {
            failure_class: "configuration_invalid",
        },
    );
}
#[test]
fn explicit_fake_environment_override_keeps_its_default_model() {
    check(
        Some(json!({"provider":"fake","model":"custom-fake-model"})),
        Some("fake"),
        &[],
        "Fake",
        "Env",
        FAKE_LLM_MODEL,
        true,
        RunExpectation::FakeCompleted {
            model: FAKE_LLM_MODEL,
        },
    );
}
#[test]
fn blank_environment_override_keeps_workspace_model_metadata() {
    check(
        Some(json!({"provider":"fake","model":"custom-fake-model"})),
        Some(" \t "),
        &[],
        "Fake",
        "WorkspaceConfig",
        "custom-fake-model",
        true,
        RunExpectation::FailClosed {
            failure_class: "configuration_invalid",
        },
    );
}
#[test]
fn nonstrict_real_provider_without_api_key_stays_disabled() {
    check(
        Some(
            json!({"provider":"openai-compatible","base_url":"http://127.0.0.1:9/v1",
        "model":"configured-real-model","strict":false}),
        ),
        None,
        &[],
        "OpenAiCompatible",
        "WorkspaceConfig",
        "configured-real-model",
        false,
        RunExpectation::FailClosed {
            failure_class: "configuration_missing",
        },
    );
}
