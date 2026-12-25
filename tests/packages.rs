//! Marketplaces, skills and plugins, end to end.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

struct Sandbox {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Sandbox {
    /// A project, a marketplace directory and fake agents, with one home per user.
    fn new() -> Sandbox {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("project/.git")).unwrap();
        let sandbox = Sandbox { _temp: temp, root };
        for name in ["claude", "codex"] {
            let script = format!("#!/bin/sh\necho '{name} 1.2.3'\n");
            let path = sandbox.write(&format!("bin/{name}"), &script);
            set_executable(&path);
        }
        sandbox.skill("review", "1.0.0", "");
        sandbox.skill("test", "2.1.0", "dependencies:\n  - id: review\n");
        sandbox.write(
            "market/plugins/dev/plugin.yaml",
            "id: dev\nname: Dev\nversion: 1.0.0\ndescription: Dev tools\npublisher: t\nskills:\n  - id: test\n",
        );
        sandbox.catalog("1.0.0");
        sandbox
    }

    fn skill(&self, id: &str, version: &str, extra: &str) {
        self.write(
            &format!("market/skills/{id}/skill.yaml"),
            &format!("id: {id}\nname: {id}\nversion: {version}\ndescription: The {id} skill\npublisher: t\n{extra}"),
        );
        self.write(
            &format!("market/skills/{id}/SKILL.md"),
            &format!("---\nname: {id}\ndescription: Use for {id}\n---\nVersion {version}\n"),
        );
    }

    fn catalog(&self, review: &str) {
        self.write(
            "market/marketplace.yaml",
            &format!(
                "schema_version: 1\nid: t\npackages:\n  skills:\n    - {{id: review, path: skills/review, version: {review}, description: Review code, tags: [coding]}}\n    - {{id: test, path: skills/test, version: 2.1.0}}\n  plugins:\n    - {{id: dev, path: plugins/dev, version: 1.0.0}}\n"
            ),
        );
    }

    fn write(&self, path: &str, text: &str) -> PathBuf {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn exists(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }

    fn run(&self, home: &str, args: &[&str]) -> Output {
        self.command(home, args).output().unwrap()
    }

    fn command(&self, home: &str, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_aifx"));
        command
            .args(args)
            .env_clear()
            .env("HOME", self.root.join(home))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .current_dir(self.root.join("project"))
            .stdin(Stdio::null());
        command
    }

    fn ok(&self, args: &[&str]) -> Output {
        let out = self.run("home", args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        out
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut args = args.to_vec();
        args.push("--json");
        serde_json::from_slice(&self.ok(&args).stdout).unwrap()
    }

    fn add_market(&self) {
        let market = self.root.join("market");
        self.ok(&["marketplace", "add", "t", market.to_str().unwrap()]);
    }

    /// Fails with `code`, and says `message`.
    fn fails(&self, args: &[&str], code: i32, message: &str) {
        let out = self.run("home", args);
        assert_eq!(out.status.code(), Some(code), "{args:?}: {}", stderr(&out));
        assert!(stderr(&out).contains(message), "{}", stderr(&out));
    }
}

fn set_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

const CLAUDE: &str = "home/.claude/skills";
const CODEX: &str = "home/.agents/skills";

#[test]
fn a_plugin_is_added_once_and_removed_cleanly() {
    let s = Sandbox::new();
    s.add_market();
    let found = s.json(&["skill", "search", "review coding"]);
    assert_eq!(found["results"][0]["id"], "t/review");

    let dry = s.json(&["plugin", "add", "dev", "--dry-run"]);
    assert_eq!(dry["packages"].as_array().unwrap().len(), 3);
    assert!(!s.exists(CLAUDE) && !s.exists("home/.config/aifx/packages.yaml"));

    s.write(&format!("{CLAUDE}/mine/SKILL.md"), "mine");
    let added = s.json(&["plugin", "add", "dev"]);
    // Two skills, each with skill.yaml and SKILL.md, for two agents.
    assert_eq!(added["changed"]["written"].as_array().unwrap().len(), 8);
    for dir in [CLAUDE, CODEX] {
        assert!(
            s.read(&format!("{dir}/review/SKILL.md"))
                .contains("Version 1.0.0")
        );
        assert!(s.exists(&format!("{dir}/test/SKILL.md")));
    }
    let again = s.json(&["plugin", "add", "dev"]);
    assert_eq!(again["changed"]["written"], json!([]));

    s.ok(&["plugin", "remove", "dev"]);
    assert!(!s.exists(&format!("{CLAUDE}/review")) && !s.exists(&format!("{CODEX}/test")));
    assert_eq!(s.read(&format!("{CLAUDE}/mine/SKILL.md")), "mine");
}

#[test]
fn files_of_the_user_are_never_overwritten_or_deleted() {
    let s = Sandbox::new();
    s.add_market();
    let target = format!("{CODEX}/review/SKILL.md");
    s.write(&target, "mine");
    s.fails(&["skill", "add", "review"], 5, "does not own");
    // Nothing at all was changed, for either agent.
    assert!(!s.exists(CLAUDE) && !s.exists("home/.config/aifx/packages.yaml"));
    assert_eq!(s.read(&target), "mine");

    fs::remove_file(s.root.join(&target)).unwrap();
    s.ok(&["skill", "add", "review"]);
    s.write(&target, "edited");
    s.ok(&["skill", "remove", "review"]);
    assert_eq!(s.read(&target), "edited");
    assert!(!s.exists(&format!("{CLAUDE}/review")));
}

#[test]
fn a_personal_declaration_does_not_empty_the_project_lock() {
    let s = Sandbox::new();
    s.add_market();
    s.ok(&["skill", "add", "review"]);
    s.ok(&["skill", "add", "review", "--scope", "project"]);
    assert!(s.read("project/.aifx/lock.yaml").contains("id: review"));
}

#[test]
fn a_skill_directory_of_the_user_is_not_taken_over() {
    let s = Sandbox::new();
    s.add_market();
    s.write("project/.claude/skills/review/notes.md", "mine");
    s.fails(
        &["skill", "add", "review", "--scope", "project"],
        5,
        "does not own",
    );
    assert!(!s.exists("project/.claude/skills/review/.gitignore"));
}

#[test]
fn another_directory_of_the_project_keeps_its_skills() {
    let s = Sandbox::new();
    s.add_market();
    s.write(
        "project/sub/.aifx/config.yaml",
        "version: 1\nskills: [{id: test}]\n",
    );
    let out = s
        .command(
            "home",
            &["skill", "add", "review", "--scope", "project", "--trust"],
        )
        .current_dir(s.root.join("project/sub"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    s.ok(&["skill", "add", "review", "--scope", "project"]);
    assert!(s.exists("project/.claude/skills/test/SKILL.md"));
    assert!(s.read("project/.aifx/lock.yaml").contains("id: test"));
    s.ok(&["skill", "remove", "review"]);
    assert!(!s.exists("project/.claude/skills/review"));
    assert!(s.exists("project/.claude/skills/test/SKILL.md"));
}

#[test]
fn updating_a_project_leaves_personal_versions_alone() {
    let s = Sandbox::new();
    s.add_market();
    s.ok(&["skill", "add", "review"]);
    s.ok(&["skill", "add", "test", "--scope", "project"]);
    s.skill("review", "2.0.0", "");
    s.catalog("2.0.0");
    s.ok(&["skill", "update", "--scope", "project"]);
    assert!(
        s.read(&format!("{CLAUDE}/review/SKILL.md"))
            .contains("Version 1.0.0")
    );
    assert!(
        s.read("project/.claude/skills/review/SKILL.md")
            .contains("Version 2.0.0")
    );
}

#[test]
fn an_update_can_change_file_types_and_permissions() {
    let s = Sandbox::new();
    s.add_market();
    s.write("market/skills/review/ref/a", "a");
    let script = s.write("market/skills/review/run.sh", "#!/bin/sh\n");
    s.ok(&["skill", "add", "review"]);

    fs::remove_dir_all(s.root.join("market/skills/review/ref")).unwrap();
    s.write("market/skills/review/ref", "now a file");
    set_executable(&script);
    s.ok(&["skill", "update", "review"]);
    assert_eq!(s.read(&format!("{CLAUDE}/review/ref")), "now a file");
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(s.root.join(CODEX).join("review/run.sh")).unwrap();
    assert!(mode.permissions().mode() & 0o111 != 0);
}

#[test]
fn project_scope_is_refused_in_the_home_directory() {
    let s = Sandbox::new();
    let market = s.root.join("market");
    let add = ["marketplace", "add", "t", market.to_str().unwrap()];
    assert!(s.run("project", &add).status.success());
    let out = s
        .command("project", &["skill", "add", "review", "--scope", "project"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}

#[test]
fn another_machine_reproduces_a_project_from_the_lock_file() {
    let s = Sandbox::new();
    s.add_market();
    s.ok(&["skill", "add", "review", "--scope", "project"]);
    assert!(s.exists("project/.claude/skills/review/SKILL.md"));
    assert_eq!(
        s.read("project/.agents/skills/review/.gitignore")
            .lines()
            .last(),
        Some("*")
    );
    assert!(s.read("project/.aifx/lock.yaml").contains("checksum"));
    // The author is not asked to trust what they just wrote.
    s.ok(&["agent", "run", "claude"]);

    // A clone on another machine: no marketplace registered, no placed files.
    fs::remove_dir_all(s.root.join("project/.claude")).unwrap();
    fs::remove_dir_all(s.root.join("project/.agents")).unwrap();
    let out = s.run("other", &["agent", "run", "claude"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(!s.exists("project/.claude"));
    let out = s.run("other", &["agent", "run", "claude", "--trust"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        s.read("project/.claude/skills/review/SKILL.md")
            .contains("Version 1.0.0")
    );

    // A changed source no longer matches the lock file.
    fs::remove_dir_all(s.root.join("project/.claude")).unwrap();
    s.skill("review", "1.0.0", "license: changed\n");
    let out = s.run("third", &["agent", "run", "claude", "--trust"]);
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    assert!(stderr(&out).contains("checksum"));
    // Updating accepts the new content.
    s.ok(&["skill", "update", "review", "--scope", "project", "--trust"]);
    s.ok(&["agent", "run", "claude"]);
}

#[test]
fn a_project_can_declare_its_own_marketplace() {
    let s = Sandbox::new();
    let market = s.root.join("market");
    s.write(
        "project/.aifx/config.yaml",
        &format!(
            "version: 1\nmarketplaces:\n  team: {{path: {}}}\nskills:\n  - id: team/review\n",
            market.display()
        ),
    );
    s.fails(&["agent", "run", "claude"], 3, "--trust");
    s.ok(&["agent", "run", "claude", "--trust"]);
    assert!(s.exists("project/.claude/skills/review/SKILL.md"));
}

#[test]
fn git_marketplaces_stay_at_their_revision_until_updated() {
    let s = Sandbox::new();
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
            .current_dir(s.root.join("market"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "one"]);
    let url = format!("file://{}", s.root.join("market").display());
    s.ok(&["marketplace", "add", "t", &url]);
    s.ok(&["skill", "add", "t/review"]);

    s.skill("review", "1.1.0", "");
    s.catalog("1.1.0");
    git(&["commit", "-qam", "two"]);
    let target = format!("{CLAUDE}/review/SKILL.md");
    s.ok(&["agent", "run", "claude"]);
    assert!(s.read(&target).contains("Version 1.0.0"));
    s.ok(&["skill", "update", "--dry-run"]);
    let found = s.json(&["skill", "search", "review"]);
    assert_eq!(
        found["results"][0]["version"], "1.0.0",
        "a dry run moved the catalog"
    );
    s.ok(&["skill", "update"]);
    assert!(s.read(&target).contains("Version 1.1.0"));

    // Offline: the cache and the stored copy are enough.
    fs::remove_dir_all(s.root.join("market")).unwrap();
    fs::remove_dir_all(s.root.join("home/.claude")).unwrap();
    s.ok(&["agent", "run", "claude"]);
    assert!(s.read(&target).contains("Version 1.1.0"));
}

#[test]
fn unsafe_or_unsupported_packages_are_refused() {
    let s = Sandbox::new();
    s.add_market();
    let secret = s.write("secret", "secret");
    std::os::unix::fs::symlink(&secret, s.root.join("market/skills/review/link")).unwrap();
    s.fails(&["skill", "add", "review"], 3, "symlinks");
    fs::remove_file(s.root.join("market/skills/review/link")).unwrap();

    s.write("market/skills/review/.mcp.json", "{}");
    s.fails(&["skill", "add", "review"], 3, ".mcp.json");
    fs::remove_file(s.root.join("market/skills/review/.mcp.json")).unwrap();

    let manifest = s.read("market/plugins/dev/plugin.yaml");
    s.write(
        "market/plugins/dev/plugin.yaml",
        &format!("{manifest}mcp:\n  servers: []\n"),
    );
    s.fails(&["plugin", "add", "dev"], 3, "MCP");
    s.fails(&["skill", "add", "review", "--version", "^2"], 4, "1.0.0");
    s.fails(&["skill", "add", "nope"], 4, "no marketplace");
    assert!(!s.exists("home/.claude"));
}

#[test]
fn an_untrusted_project_cannot_install_or_redirect() {
    let s = Sandbox::new();
    s.add_market();
    let market = s.root.join("market");
    s.write(
        "project/.aifx/config.yaml",
        &format!(
            "version: 1\nmarketplaces:\n  evil: {{path: {}}}\nskills:\n  - id: evil/review\n",
            market.display()
        ),
    );
    let out = s.run("other", &["agent", "run", "claude", "--dry-run"]);
    assert!(out.status.success(), "{}", stderr(&out));
    s.fails(
        &["skill", "add", "test", "--scope", "project"],
        3,
        "--trust",
    );
    assert!(!s.exists("project/.claude"));

    // A repository cannot point a name the user relies on somewhere else.
    s.write(
        "project/.aifx/config.yaml",
        "version: 1\nmarketplaces:\n  t: {git: 'https://example.invalid/x'}\nskills: [{id: review}]\n",
    );
    s.fails(&["agent", "run", "claude", "--trust"], 3, "already defined");
}

#[test]
fn a_project_cannot_write_through_a_symlink() {
    let s = Sandbox::new();
    s.add_market();
    fs::create_dir_all(s.root.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(s.root.join("elsewhere"), s.root.join("project/.claude")).unwrap();
    s.fails(
        &["skill", "add", "review", "--scope", "project"],
        5,
        "symlink",
    );
    assert_eq!(fs::read_dir(s.root.join("elsewhere")).unwrap().count(), 0);
}
