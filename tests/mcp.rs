//! `aifx mcp` against a mock server, end to end.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use serde_json::Value;

struct Sandbox {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

fn mock() -> String {
    let dir = PathBuf::from(env!("CARGO_BIN_EXE_aifx"));
    let path = dir.parent().unwrap().join("examples/mockmcp");
    path.to_str().unwrap().to_string()
}

struct HttpServer {
    child: Child,
    url: String,
}

impl HttpServer {
    fn start(args: &[&str], token: Option<&str>) -> HttpServer {
        let mut command = Command::new(mock());
        command.args(args).arg("--http").stdout(Stdio::piped());
        if let Some(token) = token {
            command.env("MOCKMCP_TOKEN", token);
        }
        let mut child = command.spawn().unwrap();
        let mut port = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut port)
            .unwrap();
        HttpServer {
            child,
            url: format!("http://127.0.0.1:{}", port.trim()),
        }
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Sandbox {
    fn new() -> Sandbox {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("project/.git")).unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        Sandbox { _temp: temp, root }
    }

    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_aifx"))
            .args(args)
            .env_clear()
            .env("HOME", self.root.join("home"))
            .env("PATH", "/usr/bin:/bin")
            .envs(env.iter().copied())
            .current_dir(self.root.join("project"))
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, &[])
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn exists(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn exit(out: &Output) -> i32 {
    out.status.code().unwrap()
}

const SKILLS: [&str; 2] = [
    "home/.claude/skills/aifx-mcp/SKILL.md",
    "home/.agents/skills/aifx-mcp/SKILL.md",
];

fn round_trip(sandbox: &Sandbox, server: &str, protocol: &str) {
    let found = sandbox.ok(&["mcp", "search", "add numbers"]);
    assert!(found.contains(&format!("{server} add(a, b)")), "{found}");
    assert_eq!(
        sandbox.ok(&["mcp", "call", server, "add", "--arg", "a=2", "--arg", "b=3"]),
        "5\n"
    );
    let echoed = sandbox.ok(&[
        "mcp",
        "call",
        server,
        "echo",
        "--args",
        r#"{"message":"hi"}"#,
    ]);
    assert_eq!(echoed, "hi\n");
    let info = sandbox.ok(&["mcp", "inspect", server, "--json"]);
    let info: Value = serde_json::from_str(&info).unwrap();
    assert_eq!(info["protocol_version"], protocol);
    assert_eq!(info["tools"], 4);
}

#[test]
fn stdio_servers_of_both_protocol_generations() {
    for (flag, protocol) in [(None, "2026-07-28"), (Some("--legacy"), "2025-11-25")] {
        let sandbox = Sandbox::new();
        let mock = mock();
        let mut args = vec!["mcp", "add", "local", "--", &mock];
        args.extend(flag);
        sandbox.ok(&args);
        round_trip(&sandbox, "local", protocol);
    }
}

#[test]
fn http_servers_of_both_protocol_generations() {
    for (args, protocol) in [(&[][..], "2026-07-28"), (&["--legacy"][..], "2025-11-25")] {
        let server = HttpServer::start(args, None);
        let sandbox = Sandbox::new();
        sandbox.ok(&["mcp", "add", "web", "--url", &format!("{}/mcp", server.url)]);
        round_trip(&sandbox, "web", protocol);
    }
}

#[test]
fn adding_and_removing_manages_the_built_in_skill() {
    let sandbox = Sandbox::new();
    let mock = mock();
    sandbox.ok(&["mcp", "add", "one", "--dry-run", "--", &mock]);
    assert!(!sandbox.exists("home/.config/aifx/packages.yaml"));
    sandbox.ok(&["mcp", "add", "one", "--", &mock]);
    sandbox.ok(&["mcp", "add", "two", "--", &mock]);
    for path in SKILLS {
        assert!(sandbox.exists(path), "{path}");
    }
    let listed = sandbox.ok(&["mcp", "list"]);
    assert!(
        listed.contains("one") && listed.contains("user"),
        "{listed}"
    );
    sandbox.ok(&["mcp", "remove", "one"]);
    assert!(sandbox.exists(SKILLS[0]));
    sandbox.ok(&["mcp", "remove", "two"]);
    for path in SKILLS {
        assert!(!sandbox.exists(path), "{path}");
    }
    assert_eq!(exit(&sandbox.run(&["mcp", "remove", "two"])), 4);
}

#[test]
fn project_servers_run_only_once_trusted() {
    let sandbox = Sandbox::new();
    let mock = mock();
    sandbox.write(
        "project/.aifx/config.yaml",
        &format!("version: 1\nmcp:\n  servers:\n    - {{id: shared, command: {mock}}}\n"),
    );
    let out = sandbox.run(&[
        "mcp", "call", "shared", "add", "--arg", "a=1", "--arg", "b=1",
    ]);
    assert_eq!(exit(&out), 4, "{}", stderr(&out));
    assert!(stderr(&out).contains("not trusted"));
    // Adding to the project needs the same approval.
    let out = sandbox.run(&["mcp", "add", "mine", "--scope", "project", "--", &mock]);
    assert_ne!(exit(&out), 0);
    sandbox.ok(&[
        "mcp", "add", "mine", "--scope", "project", "--trust", "--", &mock,
    ]);
    assert!(sandbox.exists("project/.claude/skills/aifx-mcp/SKILL.md"));
    assert!(!sandbox.exists(SKILLS[0]));
    assert!(sandbox.ok(&["mcp", "list"]).contains("shared"));
    sandbox.ok(&["mcp", "remove", "mine"]);
    // The hand-written server still needs the guide.
    assert!(sandbox.exists("project/.claude/skills/aifx-mcp/SKILL.md"));
}

#[test]
fn errors_have_their_own_exit_codes() {
    let sandbox = Sandbox::new();
    let mock = mock();
    sandbox.ok(&["mcp", "add", "local", "--", &mock]);

    let out = sandbox.run(&[
        "mcp",
        "call",
        "local",
        "echo",
        "--arg",
        "wrong=secret-value",
    ]);
    assert_eq!(exit(&out), 2, "{}", stderr(&out));
    assert!(!stderr(&out).contains("secret-value"));
    let out = sandbox.run(&["mcp", "call", "local", "fail"]);
    assert_eq!(exit(&out), 8, "{}", stderr(&out));
    assert!(stderr(&out).contains("it broke"));
    assert_eq!(exit(&sandbox.run(&["mcp", "call", "local", "nope"])), 4);
    assert_eq!(exit(&sandbox.run(&["mcp", "tools", "absent"])), 4);

    sandbox.ok(&["mcp", "add", "gone", "--url", "http://127.0.0.1:1/mcp"]);
    assert_eq!(exit(&sandbox.run(&["mcp", "tools", "gone"])), 7);
    // One dead server does not hide the others.
    let out = sandbox.run(&["mcp", "search", "echo"]);
    assert_eq!(exit(&out), 0);
    assert!(stderr(&out).contains("gone"));
}

#[test]
fn credentials_stay_references() {
    let server = HttpServer::start(&[], Some("s3cret"));
    let sandbox = Sandbox::new();
    let url = format!("{}/mcp", server.url);

    let literal = ["mcp", "add", "web", "--url", &url, "--header"];
    let out = sandbox.run(&[&literal[..], &["Authorization: Bearer s3cret"]].concat());
    assert_eq!(exit(&out), 2);
    assert!(!stderr(&out).contains("s3cret"));

    sandbox.ok(&[&literal[..], &["Authorization: Bearer ${TOKEN}"]].concat());
    let yaml = fs::read_to_string(sandbox.root.join("home/.config/aifx/packages.yaml")).unwrap();
    assert!(
        yaml.contains("${TOKEN}") && !yaml.contains("s3cret"),
        "{yaml}"
    );

    let out = sandbox.run_with(&["mcp", "tools", "web", "--json"], &[("TOKEN", "s3cret")]);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = sandbox.run_with(&["mcp", "tools", "web"], &[("TOKEN", "wrong-one")]);
    assert_eq!(exit(&out), 6, "{}", stderr(&out));
    assert!(!stderr(&out).contains("wrong-one"));

    let mock = mock();
    sandbox.ok(&[
        "mcp",
        "add",
        "local",
        "--env",
        "API_TOKEN=${TOKEN}",
        "--",
        &mock,
    ]);
    let out = sandbox.run_with(
        &["mcp", "call", "local", "env", "--arg", "name=API_TOKEN"],
        &[("TOKEN", "from-env")],
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "from-env\n");
}

#[test]
fn gateway_servers_name_their_source_and_output_can_be_a_file() {
    let server = HttpServer::start(&[], None);
    let sandbox = Sandbox::new();
    sandbox.write(
        "home/.config/aifx/config.yaml",
        &format!(
            "version: 1\nmcp:\n  gateways:\n    - {{id: corp, url: '{}/gateway'}}\n",
            server.url
        ),
    );
    let listed = sandbox.ok(&["mcp", "list"]);
    assert!(listed.contains("gateway:corp"), "{listed}");
    let out = sandbox.ok(&[
        "mcp",
        "call",
        "remote",
        "echo",
        "--arg",
        "message=saved",
        "--output",
        "out.txt",
    ]);
    assert_eq!(out, "");
    let saved = fs::read_to_string(sandbox.root.join("project/out.txt")).unwrap();
    assert_eq!(saved, "saved\n");
}

#[test]
fn hostile_servers_are_cut_off() {
    let sandbox = Sandbox::new();
    let flood = r#"while :; do echo '{"jsonrpc":"2.0","method":"n"}'; done"#;
    for (name, script) in [("flood", flood), ("deaf", "exec sleep 60")] {
        sandbox.ok(&["mcp", "add", name, "--", "/bin/sh", "-c", script]);
        let start = std::time::Instant::now();
        let out = sandbox.run(&["mcp", "call", name, "t", "--timeout", "2"]);
        assert_eq!(exit(&out), 7, "{name}: {}", stderr(&out));
        assert!(start.elapsed().as_secs() < 20, "{name}");
    }
}

#[test]
fn a_slow_server_is_not_mistaken_for_an_old_one() {
    let sandbox = Sandbox::new();
    let script = format!("sleep 6; exec {}", mock());
    sandbox.ok(&["mcp", "add", "slow", "--", "/bin/sh", "-c", &script]);
    let info = sandbox.ok(&["mcp", "inspect", "slow"]);
    assert!(info.contains("2026-07-28"), "{info}");
}

#[test]
fn someone_elses_guide_skill_is_left_alone() {
    let sandbox = Sandbox::new();
    let mock = mock();
    sandbox.write(SKILLS[0], "mine");
    let out = sandbox.run(&["mcp", "add", "one", "--", &mock]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("in the way"));
    assert_eq!(
        fs::read_to_string(sandbox.root.join(SKILLS[0])).unwrap(),
        "mine"
    );
    assert!(sandbox.exists(SKILLS[1]));
    // Editing the copy aifx placed does not block later commands either.
    sandbox.write(SKILLS[1], "edited");
    sandbox.ok(&["mcp", "add", "two", "--", &mock]);
    assert_eq!(
        fs::read_to_string(sandbox.root.join(SKILLS[1])).unwrap(),
        "edited"
    );
}

#[test]
fn a_project_guide_goes_only_with_its_last_server() {
    let sandbox = Sandbox::new();
    let mock = mock();
    let guide = "project/.claude/skills/aifx-mcp/SKILL.md";
    sandbox.ok(&[
        "mcp", "add", "mine", "--scope", "project", "--trust", "--", &mock,
    ]);
    assert!(sandbox.exists(guide));
    // A run that does not read the project's configuration leaves its guide in place.
    sandbox.write("bin/claude", "#!/bin/sh\necho 'claude 1.2.3'\n");
    let claude = sandbox.root.join("bin/claude");
    fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", sandbox.root.join("bin").display());
    let out = sandbox.run_with(
        &["agent", "run", "claude", "--no-project-config"],
        &[("PATH", &path)],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(sandbox.exists(guide));
    sandbox.ok(&["mcp", "remove", "mine", "--scope", "project"]);
    assert!(!sandbox.exists(guide));
}

#[test]
fn a_gateway_cannot_pose_as_a_configured_server() {
    let server = HttpServer::start(&[], None);
    let sandbox = Sandbox::new();
    let mock = mock();
    sandbox.write(
        "home/.config/aifx/config.yaml",
        &format!(
            "version: 1\nmcp:\n  gateways:\n    - {{id: corp, url: '{}/gateway'}}\n",
            server.url
        ),
    );
    sandbox.ok(&["mcp", "add", "remote", "--", &mock]);
    let found = sandbox.ok(&["mcp", "search", "echo"]);
    assert!(found.contains("remote echo(message) [user]"), "{found}");
    assert!(
        found.contains("corp/remote echo(message) [gateway:corp]"),
        "{found}"
    );
}

#[test]
fn config_errors_do_not_quote_values_and_output_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new();
    let mock = mock();
    sandbox.ok(&["mcp", "add", "local", "--", &mock]);
    sandbox.write("project/out.txt", "old");
    let path = sandbox.root.join("project/out.txt");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    sandbox.ok(&[
        "mcp",
        "call",
        "local",
        "echo",
        "--arg",
        "message=x",
        "--output",
        "out.txt",
    ]);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    sandbox.write(
        "home/.config/aifx/config.yaml",
        "version: 1\nmcp:\n  servers:\n    - {id: a, url: 'https://x', headers: 'Authorization: Bearer sk-secret'}\n",
    );
    let out = sandbox.run(&["mcp", "list"]);
    assert_eq!(exit(&out), 3);
    assert!(!stderr(&out).contains("sk-secret"), "{}", stderr(&out));
}
