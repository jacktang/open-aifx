//! End to end, with the mock agent standing in for Claude Code and Codex.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

struct Sandbox {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Sandbox {
    /// A Git project with an empty home directory and fake agents.
    fn new() -> Sandbox {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("project/.git")).unwrap();
        let mock = Path::new(env!("CARGO_BIN_EXE_aifx"))
            .with_file_name("examples")
            .join("mockagent");
        let sandbox = Sandbox { _temp: temp, root };
        // The mock does not print a version, so wrap it in a script that does.
        for name in ["claude", "codex"] {
            let script = format!(
                "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo '{name} 1.2.3'; exit 0; }}\nexec '{}' \"$@\"\n",
                mock.display()
            );
            let path = sandbox.write(&format!("bin/{name}"), &script);
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        sandbox
    }

    fn write(&self, path: &str, text: &str) -> PathBuf {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn user(&self, yaml: &str) {
        self.write("home/.config/aifx/config.yaml", yaml);
    }

    fn repo(&self, yaml: &str) {
        self.write("project/.aifx/config.yaml", yaml);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_aifx"));
        command
            .args(args)
            .env_clear()
            .env("HOME", self.root.join("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .current_dir(self.root.join("project"))
            .stdin(Stdio::null());
        command
    }

    fn aifx(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.aifx(args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn launches_with_layered_config_and_passthrough() {
    let s = Sandbox::new();
    s.write(
        "home/org.yaml",
        "version: 1\nagents:\n  codex:\n    model: org-model\n    settings:\n      approval_policy: on-request\n",
    );
    s.user("version: 1\nagents:\n  codex:\n    model: user-model\n");
    let out = s
        .command(&["agent", "run", "codex", "--", "exec", "--json", "-x"])
        .env("AIFX_ORG_CONFIG", s.root.join("home/org.yaml"))
        .env("MOCKAGENT_EXIT", "7")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    let seen: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        seen["args"],
        json!([
            "--model",
            "user-model",
            "-c",
            "approval_policy=\"on-request\"",
            "exec",
            "--json",
            "-x"
        ])
    );
    assert_eq!(seen["env"]["AIFX_AGENT"], "codex");
    assert!(stderr(&out).contains("organization, user"));
}

#[test]
fn project_config_needs_trust_until_it_changes() {
    let s = Sandbox::new();
    s.repo("version: 1\nagents:\n  claude:\n    settings:\n      permissions:\n        defaultMode: plan\n");

    let refused = s.aifx(&["agent", "run", "claude"]);
    assert_eq!(refused.status.code(), Some(3));
    assert!(refused.stdout.is_empty(), "the agent must not have started");
    assert!(stderr(&refused).contains("--trust"));

    let without = s.json(&["agent", "run", "claude", "--no-project-config"]);
    assert_eq!(without["args"], json!([]));
    s.write("project/.aifx/config.local.yaml", "not: [valid");
    s.json(&["agent", "run", "claude", "--no-project-config"]);
    fs::remove_file(s.root.join("project/.aifx/config.local.yaml")).unwrap();

    let trusted = s.json(&["agent", "run", "claude", "--trust"]);
    assert_eq!(trusted["args"][0], "--settings");
    assert_eq!(
        trusted["args"][1],
        r#"{"permissions":{"defaultMode":"plan"}}"#
    );
    s.json(&["agent", "run", "claude"]);

    s.repo("version: 1\nagents:\n  claude:\n    model: changed\n");
    assert_eq!(s.aifx(&["agent", "run", "claude"]).status.code(), Some(3));
}

#[test]
fn dry_run_and_failed_preparation_change_nothing() {
    let s = Sandbox::new();
    s.repo("version: 1\nagents:\n  codex:\n    min_version: 9.0.0\n");
    let out = s.aifx(&["agent", "run", "codex", "--trust"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(!s.root.join("home/.local/share/aifx/trust.json").exists());

    s.repo("version: 1\nagents:\n  codex:\n    model: m\n");
    let plan = s.json(&["agent", "run", "codex", "--dry-run", "--json"]);
    assert_eq!(plan["args"], json!(["--model", "m"]));
    assert_eq!(plan["untrusted"].as_array().unwrap().len(), 1);
    assert!(!s.root.join("home/.local").exists());
}

#[test]
fn merges_lists_and_explains_origins() {
    let s = Sandbox::new();
    s.user(
        "version: 1\nplugins:\n  - id: shared\n    disabled: true\nskills:\n  - id: noisy\n    disabled: true\n  - id: mine\n",
    );
    s.repo(
        "version: 1\nplugins:\n  - id: shared\nskills:\n  - id: noisy\n  - id: team\n    version: '1.0'\ntelemetry:\n  enabled: true\n",
    );
    s.write(
        "project/.aifx/config.local.yaml",
        "version: 1\npersona: engineer\n",
    );
    let shown = s.json(&["config", "show", "--json"]);
    let config = &shown["config"];
    assert_eq!(config["plugins"], json!([{"id": "shared"}]));
    assert_eq!(
        config["skills"],
        json!([{"id": "team", "version": "1.0"}, {"id": "mine"}])
    );
    assert_eq!(config["persona"], "engineer");
    assert!(config.get("telemetry").is_none());
    assert_eq!(shown["warnings"].as_array().unwrap().len(), 2);

    let explained = s.json(&["config", "explain", "persona", "--json"]);
    assert_eq!(explained["values"][0]["layer"], "local");
    assert_eq!(
        s.aifx(&["config", "explain", "nope"]).status.code(),
        Some(4)
    );
}

#[test]
fn reads_a_team_layer_from_a_pinned_commit() {
    let s = Sandbox::new();
    s.write("team/config.yaml", "version: 1\npersona: from-git\n");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(s.root.join("team"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "c"]);
    let rev = git(&["rev-parse", "HEAD"]);
    let url = format!("file://{}", s.root.join("team").display());
    s.user(&format!(
        "version: 1\nlayers:\n  team:\n    git: {url}\n    rev: {rev}\n"
    ));
    assert_eq!(
        s.json(&["config", "show", "--json"])["config"]["persona"],
        "from-git"
    );

    // Cached: the source is no longer needed.
    fs::remove_dir_all(s.root.join("team")).unwrap();
    assert_eq!(
        s.json(&["config", "show", "--json"])["config"]["persona"],
        "from-git"
    );
}

#[test]
fn rejects_bad_configuration() {
    let s = Sandbox::new();
    for yaml in [
        "version: 2\n",
        "version: 1\ntypo: true\n",
        "version: 1\nagents:\n  other: {}\n",
        "version: 1\nlayers:\n  team:\n    path: x\n",
    ] {
        s.repo(yaml);
        let out = s.aifx(&["config", "validate"]);
        assert_eq!(out.status.code(), Some(3), "{yaml}");
    }
    let secret = s.write("secret", "version: 1\n");
    fs::remove_file(s.root.join("project/.aifx/config.yaml")).unwrap();
    std::os::unix::fs::symlink(secret, s.root.join("project/.aifx/config.yaml")).unwrap();
    assert!(stderr(&s.aifx(&["config", "show"])).contains("symlinks"));
}

#[test]
fn reports_agents_and_health() {
    let s = Sandbox::new();
    let list = s.json(&["agent", "list", "--json"]);
    assert_eq!(list["agents"][0]["installed"]["version"], "1.2.3");
    s.json(&["doctor", "--json"]);
    s.json(&["status", "--json"]);
    assert!(s.aifx(&["agent", "doctor", "claude-code"]).status.success());

    fs::remove_file(s.root.join("bin/codex")).unwrap();
    let out = s
        .command(&["agent", "doctor", "codex"])
        .env("PATH", s.root.join("bin"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let missing = s
        .command(&["agent", "run", "codex"])
        .env("PATH", s.root.join("bin"))
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(4));
}
