use std::path::Path;
use std::process::Command;

#[test]
fn mock_agent_reports_its_launch() {
    // `cargo test` builds examples next to the binary.
    let mock = Path::new(env!("CARGO_BIN_EXE_aifx"))
        .with_file_name("examples")
        .join("mockagent");
    let out = Command::new(mock)
        .args(["--model", "x"])
        .env("AIFX_PROBE", "1")
        .env("MOCKAGENT_EXIT", "3")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["args"], serde_json::json!(["--model", "x"]));
    assert_eq!(value["env"]["AIFX_PROBE"], "1");
}
