#![cfg(feature = "localvqe")]

use brownie_voice::{INPUT_BYTES, OUTPUT_BYTES};
use std::{
    env,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn run(model: &Path, payload: &[u8]) -> Output {
    let mut process = Command::new(env!("CARGO_BIN_EXE_brownie-voice-vqe"))
        .env_clear()
        .arg(model)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process.stdin.take().unwrap().write_all(payload).unwrap();
    process.wait_with_output().unwrap()
}

#[test]
fn refuses_non_pipe_descriptors_before_opening_the_model() {
    for null_input in [true, false] {
        let result = Command::new(env!("CARGO_BIN_EXE_brownie-voice-vqe"))
            .env_clear()
            .arg("unused")
            .stdin(if null_input {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(if null_input {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert_eq!(result.stderr, b"BROWNIE Voice stopped (InvalidInput)\n");
    }
}

#[test]
fn relative_model_path_is_rejected_without_disclosure() {
    let result = run(Path::new("private-model-name.gguf"), &[]);
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&result.stderr).contains("private-model-name"));
}

#[test]
#[ignore = "supply BROWNIE_VOICE_MODEL and use --include-ignored"]
fn native_startup_and_shutdown_cannot_pollute_the_pcm_channel() {
    let model = env::var_os("BROWNIE_VOICE_MODEL").expect("required for native tests");
    for n in [0, 1, 3] {
        let result = run(Path::new(&model), &vec![0; n * INPUT_BYTES]);
        assert!(result.status.success());
        assert_eq!(result.stdout, vec![0; n * OUTPUT_BYTES]);
        assert!(result.stderr.is_empty());
    }
}

#[test]
#[ignore = "supply BROWNIE_VOICE_MODEL and use --include-ignored"]
fn native_rejects_malformed_records_without_audio_or_model_paths() {
    let model = env::var_os("BROWNIE_VOICE_MODEL").expect("required for native tests");
    for data in [vec![0; INPUT_BYTES - 1], vec![2; INPUT_BYTES]] {
        let result = run(Path::new(&model), &data);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let diagnostic = String::from_utf8(result.stderr).unwrap();
        assert!(diagnostic.starts_with("BROWNIE Voice stopped ("));
        assert!(!diagnostic.contains('/'));
    }
}
