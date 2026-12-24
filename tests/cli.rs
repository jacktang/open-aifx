//! Runs the built binary. Refresh golden files with `UPDATE_GOLDEN=1 cargo test`.

use std::path::Path;
use std::process::{Command, Output};

fn aifx(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aifx"))
        .args(args)
        .output()
        .unwrap()
}

fn golden(name: &str, actual: &[u8]) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, actual).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap();
    assert_eq!(String::from_utf8_lossy(actual), expected, "{name}");
}

#[test]
fn help_is_printed_with_and_without_the_flag() {
    for args in [&[][..], &["--help"], &["-h"]] {
        let out = aifx(args);
        assert_eq!(out.status.code(), Some(0));
        assert!(out.stderr.is_empty());
        golden("help.txt", &out.stdout);
    }
}

#[test]
fn version_in_text_and_json() {
    let text = aifx(&["--version"]);
    assert_eq!(text.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&text.stdout).starts_with("aifx 0.0.0 (commit "));

    let json = aifx(&["--version", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["version"], "0.0.0");
    for key in ["commit", "rustc", "target"] {
        assert!(value[key].is_string(), "{key}");
    }
}

#[test]
fn usage_errors_go_to_stderr_with_exit_2() {
    let out = aifx(&["--nope"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--nope"));

    let out = aifx(&["nope", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let value: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(value["error"]["code"], "usage");
    assert_eq!(value["error"]["exit_code"], 2);
}
