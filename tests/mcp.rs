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

/// A fake `claude` and `codex` on PATH, so that both count as installed.
fn with_agents(sandbox: &Sandbox) -> String {
    use std::os::unix::fs::PermissionsExt;
    for agent in ["claude", "codex"] {
        sandbox.write(&format!("bin/{agent}"), "#!/bin/sh\necho 9.9.9\n");
        let path = sandbox.root.join("bin").join(agent);
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    format!("{}:/usr/bin:/bin", sandbox.root.join("bin").display())
}

fn read(sandbox: &Sandbox, path: &str) -> String {
    fs::read_to_string(sandbox.root.join(path)).unwrap()
}

#[test]
fn adding_a_server_configures_both_agents_and_keeps_what_is_there() {
    let sandbox = Sandbox::new();
    let path = with_agents(&sandbox);
    let env = [("PATH", path.as_str())];
    let claude = r#"{"numStartups": 3, "mcpServers": {"mine": {"command": "x"}}}"#;
    let codex = "# mine\nmodel = \"m\"\n";
    sandbox.write("home/.claude.json", claude);
    sandbox.write("home/.codex/config.toml", codex);
    let mock = mock();
    let out = sandbox.run_with(
        &[
            "mcp",
            "add",
            "tickets",
            "--env",
            "A_TOKEN=${TOKEN}",
            "--",
            &mock,
        ],
        &env,
    );
    assert!(out.status.success(), "{}", stderr(&out));

    let json: Value = serde_json::from_str(&read(&sandbox, "home/.claude.json")).unwrap();
    assert_eq!(json["numStartups"], 3);
    assert_eq!(json["mcpServers"]["mine"]["command"], "x");
    let entry = &json["mcpServers"]["tickets"];
    assert_eq!(
        entry["args"],
        serde_json::json!(["__mcp", "--user", "tickets"])
    );
    assert!(entry["command"].as_str().unwrap().ends_with("aifx"));
    let toml = read(&sandbox, "home/.codex/config.toml");
    assert!(toml.starts_with(codex), "{toml}");
    assert!(
        toml.contains("[mcp_servers.tickets]") && toml.contains("\"TOKEN\""),
        "{toml}"
    );
    assert!(!toml.contains("A_TOKEN"), "{toml}");

    let out = sandbox.run_with(&["mcp", "remove", "tickets"], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(read(&sandbox, "home/.codex/config.toml"), codex);
    let json: Value = serde_json::from_str(&read(&sandbox, "home/.claude.json")).unwrap();
    assert!(json["mcpServers"].get("tickets").is_none());
    assert_eq!(json["mcpServers"]["mine"]["command"], "x");
}

#[test]
fn foreign_and_edited_entries_are_left_alone_and_missing_ones_repaired() {
    let sandbox = Sandbox::new();
    let path = with_agents(&sandbox);
    let env = [("PATH", path.as_str())];
    let theirs = "[mcp_servers.tickets]\ncommand = \"theirs\"\n";
    sandbox.write("home/.codex/config.toml", theirs);
    let mock = mock();
    let out = sandbox.run_with(&["mcp", "add", "tickets", "--", &mock], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("left as it is"), "{}", stderr(&out));
    assert_eq!(read(&sandbox, "home/.codex/config.toml"), theirs);

    fs::remove_file(sandbox.root.join("home/.claude.json")).unwrap();
    let out = sandbox.run_with(&["doctor"], &env);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("tickets for claude: missing"), "{text}");
    let out = sandbox.run_with(&["doctor", "--repair"], &env);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("tickets for claude: configured"), "{text}");
    assert!(sandbox.exists("home/.claude.json"));

    // A file aifx cannot read is not rewritten.
    sandbox.write("home/.claude.json", "{ broken");
    let out = sandbox.run_with(&["mcp", "add", "more", "--", &mock], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(read(&sandbox, "home/.claude.json"), "{ broken");
}

#[test]
fn project_servers_go_into_project_files_and_no_install_stays_out() {
    let sandbox = Sandbox::new();
    let path = with_agents(&sandbox);
    let env = [("PATH", path.as_str())];
    let mock = mock();
    for args in [
        &[
            "mcp", "add", "shared", "--scope", "project", "--trust", "--", &mock,
        ][..],
        &["mcp", "add", "quiet", "--no-install", "--", &mock][..],
    ] {
        let out = sandbox.run_with(args, &env);
        assert!(out.status.success(), "{}", stderr(&out));
    }
    let json = read(&sandbox, "project/.mcp.json");
    assert!(json.contains(r#""command": "aifx""#), "{json}");
    assert!(read(&sandbox, "project/.codex/config.toml").contains("[mcp_servers.shared]"));
    assert!(!sandbox.exists("home/.claude.json"));
    assert!(sandbox.ok(&["mcp", "list"]).contains("quiet"));
    let out = sandbox.run_with(&["mcp", "remove", "shared"], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!sandbox.exists("project/.mcp.json"));
    assert!(!sandbox.exists("project/.codex/config.toml"));
}

/// What an agent does with the entry: start it and speak MCP over its standard streams.
fn converse(
    sandbox: &Sandbox,
    args: &[&str],
    requests: &[Value],
    env: &[(&str, &str)],
) -> Vec<Value> {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_aifx"))
        .args(args)
        .env_clear()
        .env("HOME", sandbox.root.join("home"))
        .env("PATH", "/usr/bin:/bin")
        .envs(env.iter().copied())
        .current_dir(sandbox.root.join("project"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut replies = Vec::new();
    for request in requests {
        writeln!(stdin, "{request}").unwrap();
        if request.get("id").is_some() {
            let line = lines.next().expect("a reply").unwrap();
            replies.push(serde_json::from_str(&line).unwrap());
        }
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
    replies
}

#[test]
fn the_proxy_serves_stdio_and_http_servers() {
    use serde_json::json;
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": {"name": "echo", "arguments": {"message": "hi"}}}),
    ];
    let server = HttpServer::start(&["--legacy"], Some("s3cret"));
    let sandbox = Sandbox::new();
    let mock = mock();
    sandbox.ok(&["mcp", "add", "local", "--", &mock, "--legacy"]);
    sandbox.ok(&[
        "mcp",
        "add",
        "web",
        "--url",
        &format!("{}/mcp", server.url),
        "--header",
        "Authorization: Bearer ${TOKEN}",
    ]);
    for name in ["local", "web"] {
        let replies = converse(
            &sandbox,
            &["__mcp", "--user", name],
            &requests,
            &[("TOKEN", "s3cret")],
        );
        assert_eq!(
            replies[1]["result"]["content"][0]["text"], "hi",
            "{name}: {replies:?}"
        );
    }
    // Refused credentials come back as a protocol error, without the value.
    let replies = converse(
        &sandbox,
        &["__mcp", "web"],
        &requests[..1],
        &[("TOKEN", "wrong")],
    );
    assert!(
        replies[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("refused")
    );
    assert!(!replies[0].to_string().contains("wrong"));

    // A project's server is run only once the project is trusted.
    sandbox.write(
        "project/.aifx/config.yaml",
        &format!("version: 1\nmcp:\n  servers:\n    - {{id: theirs, command: {mock}}}\n"),
    );
    assert_eq!(exit(&sandbox.run(&["__mcp", "theirs"])), 4);
}

#[test]
fn files_aifx_did_not_make_are_never_removed() {
    let sandbox = Sandbox::new();
    let path = with_agents(&sandbox);
    let env = [("PATH", path.as_str())];
    let run = |args: &[&str]| {
        let out = sandbox.run_with(args, &env);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    };
    let link = |name: &str, target: &str| {
        let link = sandbox.root.join("home").join(name);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, link).unwrap();
    };
    sandbox.write("home/dot/claude.json", "{\"mcpServers\":{}}");
    link(".claude.json", "dot/claude.json");
    // Dangling: nothing is at the other end yet.
    link(".codex/config.toml", "../dot/config.toml");
    fs::create_dir_all(sandbox.root.join("home/dot")).unwrap();
    let mock = mock();
    for _ in 0..2 {
        run(&["mcp", "add", "t", "--", &mock]);
        assert!(read(&sandbox, "home/dot/config.toml").contains("mcp_servers.t"));
        run(&["mcp", "remove", "t"]);
        assert!(sandbox.exists("home/dot/claude.json"));
        for name in [".claude.json", ".codex/config.toml"] {
            let meta = fs::symlink_metadata(sandbox.root.join("home").join(name)).unwrap();
            assert!(meta.is_symlink(), "{name}");
        }
    }
}

#[test]
fn removing_a_personal_server_leaves_the_project_alone() {
    let sandbox = Sandbox::new();
    let path = with_agents(&sandbox);
    let env = [("PATH", path.as_str())];
    let mock = mock();
    for scope in ["project", "user"] {
        let out = sandbox.run_with(
            &["mcp", "add", "t", "--scope", scope, "--trust", "--", &mock],
            &env,
        );
        assert!(out.status.success(), "{}", stderr(&out));
    }
    // Changed by someone else, so no longer trusted.
    let yaml = read(&sandbox, "project/.aifx/packages.yaml") + "# edited\n";
    sandbox.write("project/.aifx/packages.yaml", &yaml);
    let before = read(&sandbox, "project/.mcp.json");
    let out = sandbox.run_with(&["mcp", "remove", "t", "--scope", "user"], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(read(&sandbox, "project/.mcp.json"), before);
    assert!(sandbox.exists("project/.codex/config.toml"));
}

#[test]
fn the_proxy_renews_a_session_and_does_not_outlive_the_agent() {
    use serde_json::json;
    let server = HttpServer::start(&["--legacy", "--sessions"], None);
    let sandbox = Sandbox::new();
    sandbox.ok(&["mcp", "add", "web", "--url", &format!("{}/mcp", server.url)]);
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": {"name": "echo", "arguments": {"message": "again"}}}),
    ];
    let replies = converse(&sandbox, &["__mcp", "web"], &requests, &[]);
    assert_eq!(
        replies[1]["result"]["content"][0]["text"], "again",
        "{replies:?}"
    );

    // A server that accepts and never answers.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", silent.local_addr().unwrap());
    sandbox.ok(&["mcp", "add", "silent", "--url", &url]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_aifx"))
        .args(["__mcp", "silent"])
        .env_clear()
        .env("HOME", sandbox.root.join("home"))
        .current_dir(sandbox.root.join("project"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    std::io::Write::write_all(
        &mut child.stdin.take().unwrap(),
        format!("{request}\n").as_bytes(),
    )
    .unwrap();
    let start = std::time::Instant::now();
    child.wait().unwrap();
    assert!(start.elapsed().as_secs() < 30);
}
