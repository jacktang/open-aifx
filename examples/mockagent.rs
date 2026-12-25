//! Stand-in for a coding agent in tests. Reports how it was launched.
//! `MOCKAGENT_EXIT` sets the exit status.

use std::collections::BTreeMap;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env: BTreeMap<String, String> = std::env::vars()
        .filter(|(k, _)| k.starts_with("AIFX_"))
        .collect();
    let cwd = std::env::current_dir().unwrap();
    println!(
        "{}",
        serde_json::json!({"args": args, "env": env, "cwd": cwd})
    );
    let code = std::env::var("MOCKAGENT_EXIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::process::exit(code);
}
