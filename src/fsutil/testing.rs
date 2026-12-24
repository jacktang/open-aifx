//! Runs a test again in a child process so that it can be killed part-way.

use std::ffi::OsStr;
use std::process::{Command, Stdio};

const CHILD: &str = "AIFX_TEST_CRASH_CHILD";

pub fn is_crash_child() -> bool {
    std::env::var_os(CHILD).is_some()
}

pub fn crash_child(test: &str, env: &[(&str, &OsStr)]) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--test-threads=1"])
        .env(CHILD, "1")
        .envs(env.iter().copied())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert!(status.signal().is_some(), "child did not crash: {status}");
}
