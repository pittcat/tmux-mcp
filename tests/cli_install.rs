//! Integration tests for the binary CLI help and bundled installer.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_tmux-mcp-server");
const MANIFEST_DIR: &str = env!("CARGO_MANIFEST_DIR");

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("failed to run tmux-mcp-server")
}

fn run_with_env(args: &[&str], envs: &[(&str, &str)], removed: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    for key in removed {
        command.env_remove(key);
    }
    command.output().expect("failed to run tmux-mcp-server")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn repo_skill(path: &str) -> String {
    fs::read_to_string(Path::new(MANIFEST_DIR).join("skills").join(path))
        .expect("failed to read repository skill file")
}

#[test]
fn help_documents_configuration_and_install() {
    for args in [vec!["help"], vec!["--help"], vec!["-h"]] {
        let output = run(&args);
        assert!(output.status.success(), "{}", stderr(&output));
        let text = stdout(&output);
        for needle in [
            "tmux-mcp-server install",
            "--global",
            "--dir",
            "--skills-dir",
            "--mcp-json",
            "TMUX_MCP_BIND_ADDR",
            "http://127.0.0.1:8090/mcp",
            "tmux-mcp-dev",
            ".claude/skills",
            ".agents/skills",
            ".mcp.json",
            ".codex/config.toml",
            "mcpServers",
            "claude mcp add --scope user",
        ] {
            assert!(text.contains(needle), "help missing {needle:?}:\n{text}");
        }
    }

    let output = run(&["install", "--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    for needle in [
        "--global",
        "--dir",
        "--skills-dir",
        "--client claude|codex|all",
        "--skill user|dev|all",
        "--url",
        "--mcp-json",
        "--dry-run",
    ] {
        assert!(
            text.contains(needle),
            "install help missing {needle:?}:\n{text}"
        );
    }
}

#[test]
fn unknown_command_and_option_fail_with_usage_hint() {
    let output = run(&["bogus"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("tmux-mcp-server help"));

    let output = run(&["install", "--bogus"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("install --help"));
}

#[test]
fn project_install_writes_bundled_skills_and_configs_idempotently() {
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("my project");
    fs::create_dir_all(&project).unwrap();
    let url = "http://127.0.0.1:8090/mcp";

    let output = run_with_env(
        &[
            "install",
            "--dir",
            project.to_str().unwrap(),
            "--client",
            "all",
            "--skill",
            "all",
        ],
        &[("HOME", temp.path().to_str().unwrap())],
        &["CODEX_HOME"],
    );
    assert!(output.status.success(), "{}", stderr(&output));

    assert_eq!(
        fs::read_to_string(project.join(".claude/skills/tmux-mcp/SKILL.md")).unwrap(),
        repo_skill("tmux-mcp/SKILL.md")
    );
    assert_eq!(
        fs::read_to_string(project.join(".claude/skills/tmux-mcp/references/workflows.md"))
            .unwrap(),
        repo_skill("tmux-mcp/references/workflows.md")
    );
    assert_eq!(
        fs::read_to_string(project.join(".claude/skills/tmux-mcp-dev/SKILL.md")).unwrap(),
        repo_skill("tmux-mcp-dev/SKILL.md")
    );
    assert_eq!(
        fs::read_to_string(project.join(".agents/skills/tmux-mcp/SKILL.md")).unwrap(),
        repo_skill("tmux-mcp/SKILL.md")
    );
    assert_eq!(
        fs::read_to_string(project.join(".agents/skills/tmux-mcp-dev/SKILL.md")).unwrap(),
        repo_skill("tmux-mcp-dev/SKILL.md")
    );

    let mcp_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(project.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(mcp_json["mcpServers"]["tmux"]["type"], "http");
    assert_eq!(mcp_json["mcpServers"]["tmux"]["url"], url);

    let codex_config = fs::read_to_string(project.join(".codex/config.toml")).unwrap();
    assert!(codex_config.contains("[mcp_servers.tmux]"));
    assert!(codex_config.contains(&format!("url = \"{url}\"")));

    let before_json = fs::read(project.join(".mcp.json")).unwrap();
    let before_toml = fs::read(project.join(".codex/config.toml")).unwrap();
    let before_skill = fs::read(project.join(".claude/skills/tmux-mcp/SKILL.md")).unwrap();

    let output = run_with_env(
        &[
            "install",
            "--dir",
            project.to_str().unwrap(),
            "--client",
            "all",
            "--skill",
            "all",
        ],
        &[("HOME", temp.path().to_str().unwrap())],
        &["CODEX_HOME"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(fs::read(project.join(".mcp.json")).unwrap(), before_json);
    assert_eq!(
        fs::read(project.join(".codex/config.toml")).unwrap(),
        before_toml
    );
    assert_eq!(
        fs::read(project.join(".claude/skills/tmux-mcp/SKILL.md")).unwrap(),
        before_skill
    );
    assert_eq!(
        fs::read_to_string(project.join(".codex/config.toml"))
            .unwrap()
            .matches("[mcp_servers.tmux]")
            .count(),
        1
    );
}

#[test]
fn project_install_preserves_existing_client_config() {
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("proj");
    fs::create_dir_all(project.join(".codex")).unwrap();
    fs::write(
        project.join(".mcp.json"),
        r#"{
  "custom": true,
  "mcpServers": {
    "other": { "type": "http", "url": "http://127.0.0.1:7000/mcp" }
  }
}
"#,
    )
    .unwrap();
    fs::write(
        project.join(".codex/config.toml"),
        "# keep this comment\nmodel = \"x\"\n\n[mcp_servers.other]\nurl = \"http://127.0.0.1:7000/mcp\"\n",
    )
    .unwrap();

    let url = "http://127.0.0.1:8123/mcp";
    let output = run_with_env(
        &[
            "install",
            "--dir",
            project.to_str().unwrap(),
            "--client",
            "all",
            "--url",
            url,
        ],
        &[("HOME", temp.path().to_str().unwrap())],
        &["CODEX_HOME"],
    );
    assert!(output.status.success(), "{}", stderr(&output));

    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(project.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(parsed["custom"], true);
    assert_eq!(
        parsed["mcpServers"]["other"]["url"],
        "http://127.0.0.1:7000/mcp"
    );
    assert_eq!(parsed["mcpServers"]["tmux"]["url"], url);

    let codex = fs::read_to_string(project.join(".codex/config.toml")).unwrap();
    assert!(codex.contains("# keep this comment"));
    assert!(codex.contains("model = \"x\""));
    assert!(codex.contains("[mcp_servers.other]"));
    assert!(codex.contains("[mcp_servers.tmux]"));
    assert!(codex.contains(&format!("url = \"{url}\"")));
}

#[test]
fn existing_equivalent_url_is_reused_and_conflicts_are_rejected() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().to_str().unwrap();

    let reuse = temp.path().join("reuse");
    fs::create_dir_all(&reuse).unwrap();
    fs::write(
        reuse.join(".mcp.json"),
        r#"{"mcpServers":{"tmux-mcp":{"type":"http","url":"http://127.0.0.1:8090/mcp/"}}}"#,
    )
    .unwrap();
    let before = fs::read(reuse.join(".mcp.json")).unwrap();
    let output = run_with_env(
        &[
            "install",
            "--dir",
            reuse.to_str().unwrap(),
            "--client",
            "claude",
        ],
        &[("HOME", home)],
        &["CODEX_HOME"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(fs::read(reuse.join(".mcp.json")).unwrap(), before);

    let conflict = temp.path().join("conflict");
    fs::create_dir_all(&conflict).unwrap();
    fs::write(
        conflict.join(".mcp.json"),
        r#"{"mcpServers":{"tmux":{"type":"http","url":"http://127.0.0.1:9999/mcp"}}}"#,
    )
    .unwrap();
    let before = fs::read(conflict.join(".mcp.json")).unwrap();
    let output = run_with_env(
        &[
            "install",
            "--dir",
            conflict.to_str().unwrap(),
            "--client",
            "claude",
        ],
        &[("HOME", home)],
        &["CODEX_HOME"],
    );
    assert!(!output.status.success());
    assert_eq!(fs::read(conflict.join(".mcp.json")).unwrap(), before);

    let codex_conflict = temp.path().join("codex-conflict");
    fs::create_dir_all(codex_conflict.join(".codex")).unwrap();
    fs::write(
        codex_conflict.join(".codex/config.toml"),
        "[mcp_servers.tmux]\nurl = \"http://127.0.0.1:9999/mcp\"\n",
    )
    .unwrap();
    let before = fs::read(codex_conflict.join(".codex/config.toml")).unwrap();
    let output = run_with_env(
        &[
            "install",
            "--dir",
            codex_conflict.to_str().unwrap(),
            "--client",
            "codex",
        ],
        &[("HOME", home)],
        &["CODEX_HOME"],
    );
    assert!(!output.status.success());
    assert_eq!(
        fs::read(codex_conflict.join(".codex/config.toml")).unwrap(),
        before
    );
}

#[test]
fn dry_run_does_not_write() {
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("proj");
    fs::create_dir_all(&project).unwrap();
    let output = run_with_env(
        &[
            "install",
            "--dir",
            project.to_str().unwrap(),
            "--client",
            "all",
            "--skill",
            "all",
            "--dry-run",
        ],
        &[("HOME", temp.path().to_str().unwrap())],
        &["CODEX_HOME"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!project.join(".claude").exists());
    assert!(!project.join(".agents").exists());
    assert!(!project.join(".mcp.json").exists());
    assert!(!project.join(".codex").exists());
    assert!(stdout(&output).contains("[DRY-RUN]"));
}

#[test]
fn global_install_writes_skills_codex_config_and_mcp_json() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let empty_path = temp.path().join("empty-bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&empty_path).unwrap();
    let json_path = temp.path().join("custom/mcp.json");

    let output = run_with_env(
        &[
            "install",
            "--global",
            "--client",
            "all",
            "--skill",
            "all",
            "--mcp-json",
            json_path.to_str().unwrap(),
        ],
        &[
            ("HOME", home.to_str().unwrap()),
            ("PATH", empty_path.to_str().unwrap()),
        ],
        &["CODEX_HOME"],
    );
    assert!(output.status.success(), "{}", stderr(&output));

    assert_eq!(
        fs::read_to_string(home.join(".claude/skills/tmux-mcp/SKILL.md")).unwrap(),
        repo_skill("tmux-mcp/SKILL.md")
    );
    assert_eq!(
        fs::read_to_string(home.join(".agents/skills/tmux-mcp-dev/SKILL.md")).unwrap(),
        repo_skill("tmux-mcp-dev/SKILL.md")
    );
    let codex = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(codex.contains("[mcp_servers.tmux]"));
    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(
        parsed["mcpServers"]["tmux"]["url"],
        "http://127.0.0.1:8090/mcp"
    );
    let text = stdout(&output);
    assert!(text.contains("claude mcp add --scope user --transport http tmux"));

    // Default scope (no --global) is global.
    let output = run_with_env(
        &["install", "--client", "codex", "--skill", "user"],
        &[
            ("HOME", home.to_str().unwrap()),
            ("PATH", empty_path.to_str().unwrap()),
        ],
        &["CODEX_HOME"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(home.join(".agents/skills/tmux-mcp/SKILL.md").is_file());
}

#[test]
fn global_install_uses_claude_cli_when_available() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let bin_dir = temp.path().join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();

    let fake_claude = bin_dir.join("claude");
    fs::write(
        &fake_claude,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/claude-calls.log\"\nexit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let url = "http://127.0.0.1:8456/mcp";
    let output = run_with_env(
        &[
            "install", "--global", "--client", "claude", "--skill", "user", "--url", url,
        ],
        &[
            ("HOME", home.to_str().unwrap()),
            ("PATH", bin_dir.to_str().unwrap()),
        ],
        &["CODEX_HOME"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let calls = fs::read_to_string(home.join("claude-calls.log")).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(
        lines,
        vec![
            "mcp",
            "add",
            "--scope",
            "user",
            "--transport",
            "http",
            "tmux",
            url
        ]
    );
}

#[test]
fn raw_skills_dir_installs_only_skill_directories() {
    let temp = TempDir::new().unwrap();
    let raw = temp.path().join("skills-target");
    let output = run_with_env(
        &[
            "install",
            "--skills-dir",
            raw.to_str().unwrap(),
            "--skill",
            "all",
            "--no-config",
        ],
        &[("HOME", temp.path().to_str().unwrap())],
        &["CODEX_HOME"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(raw.join("tmux-mcp/SKILL.md")).unwrap(),
        repo_skill("tmux-mcp/SKILL.md")
    );
    assert_eq!(
        fs::read_to_string(raw.join("tmux-mcp/references/workflows.md")).unwrap(),
        repo_skill("tmux-mcp/references/workflows.md")
    );
    assert_eq!(
        fs::read_to_string(raw.join("tmux-mcp-dev/SKILL.md")).unwrap(),
        repo_skill("tmux-mcp-dev/SKILL.md")
    );
    assert!(!raw.join(".claude").exists());
    assert!(!raw.join(".mcp.json").exists());
}
