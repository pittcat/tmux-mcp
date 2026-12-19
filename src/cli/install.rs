//! Bundled Skill and MCP client configuration installer.
//!
//! Both Skills are embedded at compile time so the installed binary works
//! without the source checkout or Python. Supported targets:
//! - global: current user (`~/.claude/skills`, `~/.agents/skills`, Codex config,
//!   Claude CLI user scope)
//! - project (`--dir DIR`): `<DIR>/.claude/skills`, `<DIR>/.agents/skills`,
//!   `<DIR>/.mcp.json`, `<DIR>/.codex/config.toml`
//! - raw skills directory (`--skills-dir DIR`): `<DIR>/<skill-name>/`

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};

use super::help;

const DEFAULT_URL: &str = "http://127.0.0.1:8090/mcp";
const PREFERRED_NAME: &str = "tmux";

struct BundledSkill {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
}

const USER_SKILL: BundledSkill = BundledSkill {
    name: "tmux-mcp",
    files: &[
        ("SKILL.md", include_str!("../../skills/tmux-mcp/SKILL.md")),
        (
            "references/workflows.md",
            include_str!("../../skills/tmux-mcp/references/workflows.md"),
        ),
    ],
};

const DEV_SKILL: BundledSkill = BundledSkill {
    name: "tmux-mcp-dev",
    files: &[(
        "SKILL.md",
        include_str!("../../skills/tmux-mcp-dev/SKILL.md"),
    )],
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Client {
    Claude,
    Codex,
}

impl Client {
    fn parse(raw: &str) -> Result<Vec<Client>> {
        match raw {
            "claude" => Ok(vec![Client::Claude]),
            "codex" => Ok(vec![Client::Codex]),
            "all" => Ok(vec![Client::Claude, Client::Codex]),
            other => bail!("invalid --client value: {other} (expected claude, codex, or all)"),
        }
    }
}

fn parse_skills(raw: &str) -> Result<Vec<&'static BundledSkill>> {
    match raw {
        "user" | "tmux-mcp" => Ok(vec![&USER_SKILL]),
        "dev" | "tmux-mcp-dev" => Ok(vec![&DEV_SKILL]),
        "all" => Ok(vec![&USER_SKILL, &DEV_SKILL]),
        other => bail!("invalid --skill value: {other} (expected user, dev, or all)"),
    }
}

enum Scope {
    Global,
    Project(PathBuf),
    SkillsDir(PathBuf),
}

struct InstallOptions {
    scope: Scope,
    clients: Vec<Client>,
    skills: Vec<&'static BundledSkill>,
    url: String,
    mcp_json: Option<PathBuf>,
    no_config: bool,
    dry_run: bool,
}

pub fn run(args: &[String]) -> Result<()> {
    let Some(options) = parse_options(args)? else {
        print!("{}", help::install_help());
        return Ok(());
    };

    let home = home_dir()?;

    match &options.scope {
        Scope::Global => {
            for client in &options.clients {
                let root = match client {
                    Client::Claude => home.join(".claude").join("skills"),
                    Client::Codex => home.join(".agents").join("skills"),
                };
                for skill in &options.skills {
                    install_skill(skill, &root.join(skill.name), options.dry_run)?;
                }
            }
            if !options.no_config {
                if options.clients.contains(&Client::Codex) {
                    let path = codex_home(&home).join("config.toml");
                    ensure_codex_config(&path, &options.url, options.dry_run)?;
                }
                if options.clients.contains(&Client::Claude) {
                    ensure_claude_global(&home, &options.url, options.dry_run)?;
                }
            }
        }
        Scope::Project(dir) => {
            for client in &options.clients {
                let root = match client {
                    Client::Claude => dir.join(".claude").join("skills"),
                    Client::Codex => dir.join(".agents").join("skills"),
                };
                for skill in &options.skills {
                    install_skill(skill, &root.join(skill.name), options.dry_run)?;
                }
            }
            if !options.no_config {
                if options.clients.contains(&Client::Claude) {
                    let path = dir.join(".mcp.json");
                    ensure_json_config(&path, &options.url, options.dry_run)?;
                }
                if options.clients.contains(&Client::Codex) {
                    let path = dir.join(".codex").join("config.toml");
                    ensure_codex_config(&path, &options.url, options.dry_run)?;
                }
            }
        }
        Scope::SkillsDir(dir) => {
            for skill in &options.skills {
                install_skill(skill, &dir.join(skill.name), options.dry_run)?;
            }
        }
    }

    if let Some(path) = &options.mcp_json {
        ensure_json_config(path, &options.url, options.dry_run)?;
    }

    if options.dry_run {
        println!("[DRY-RUN] no files were written");
    } else {
        println!("[OK] install complete");
    }
    Ok(())
}

fn parse_options(args: &[String]) -> Result<Option<InstallOptions>> {
    let mut scope: Option<Scope> = None;
    let mut clients_raw: Option<String> = None;
    let mut skills_raw = "user".to_string();
    let mut url = DEFAULT_URL.to_string();
    let mut mcp_json: Option<PathBuf> = None;
    let mut no_config = false;
    let mut dry_run = false;

    let mut index = 0;
    while index < args.len() {
        let raw = &args[index];
        let (flag, inline) = match raw.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (raw.as_str(), None),
        };

        let mut take_value = |flag: &str| -> Result<String> {
            if let Some(value) = inline.clone() {
                return Ok(value);
            }
            index += 1;
            args.get(index)
                .cloned()
                .ok_or_else(|| anyhow!("{flag} requires a value"))
        };

        match flag {
            "--global" => set_scope(&mut scope, Scope::Global)?,
            "--dir" | "--project" => {
                let value = take_value(flag)?;
                let dir = expand_path(&value)?;
                if !dir.is_dir() {
                    bail!("project directory does not exist: {}", dir.display());
                }
                set_scope(&mut scope, Scope::Project(dir))?;
            }
            "--skills-dir" => {
                let value = take_value(flag)?;
                let dir = expand_path(&value)?;
                if dir.exists() && !dir.is_dir() {
                    bail!("--skills-dir target is not a directory: {}", dir.display());
                }
                set_scope(&mut scope, Scope::SkillsDir(dir))?;
            }
            "--client" => clients_raw = Some(take_value(flag)?),
            "--skill" => skills_raw = take_value(flag)?,
            "--url" => url = take_value(flag)?,
            "--mcp-json" => {
                let value = take_value(flag)?;
                let path = expand_path(&value)?;
                if path.exists() && path.is_dir() {
                    bail!("--mcp-json target is a directory: {}", path.display());
                }
                mcp_json = Some(path);
            }
            "--no-config" => no_config = true,
            "--dry-run" => dry_run = true,
            "-h" | "--help" => return Ok(None),
            other => bail!(
                "unknown install option: {other}\n\nRun `tmux-mcp-server install --help` for usage."
            ),
        }
        index += 1;
    }

    if no_config && mcp_json.is_some() {
        bail!("--no-config cannot be combined with --mcp-json");
    }

    let url = url.trim().to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("--url must start with http:// or https://");
    }

    let clients = Client::parse(clients_raw.as_deref().unwrap_or("all"))?;
    let skills = parse_skills(&skills_raw)?;

    Ok(Some(InstallOptions {
        scope: scope.unwrap_or(Scope::Global),
        clients,
        skills,
        url,
        mcp_json,
        no_config,
        dry_run,
    }))
}

fn set_scope(slot: &mut Option<Scope>, scope: Scope) -> Result<()> {
    if slot.is_some() {
        bail!("specify only one of --global, --dir, or --skills-dir");
    }
    *slot = Some(scope);
    Ok(())
}

fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .ok_or_else(|| anyhow!("cannot determine home directory (HOME is not set)"))
}

fn codex_home(home: &Path) -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))
}

fn expand_path(raw: &str) -> Result<PathBuf> {
    let path = if raw == "~" {
        home_dir()?
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home_dir()?.join(rest)
    } else {
        PathBuf::from(raw)
    };
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory {}", parent.display()))?;
        }
    }
    let file_name = path
        .file_name()
        .ok_or_else(|| anyhow!("path has no file name: {}", path.display()))?
        .to_string_lossy();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{file_name}.tmp-{}-{nanos}-{counter}",
        std::process::id()
    ));
    fs::write(&temp, data)
        .with_context(|| format!("failed to write temporary file {}", temp.display()))?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("failed to replace {}", path.display()));
    }
    Ok(())
}

fn install_skill(skill: &BundledSkill, dest: &Path, dry_run: bool) -> Result<()> {
    for (relative, contents) in skill.files {
        let path = dest.join(relative);
        if dry_run {
            println!("[DRY-RUN] would write {}", path.display());
        } else {
            write_atomic(&path, contents.as_bytes())?;
        }
    }
    if dry_run {
        println!(
            "[DRY-RUN] would install skill {} at {}",
            skill.name,
            dest.display()
        );
    } else {
        println!("[OK] installed skill {} at {}", skill.name, dest.display());
    }
    Ok(())
}

fn normalize_url(raw: &str) -> String {
    let mut text = raw.trim().to_string();
    while text.ends_with('/') {
        text.pop();
    }
    if let Some((scheme, rest)) = text.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        let (host, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, ""),
        };
        format!("{scheme}://{}{path}", host.to_ascii_lowercase())
    } else {
        text
    }
}

enum ExistingRegistration {
    SameNameSameUrl,
    EquivalentUrl(String),
    None,
}

fn inspect_json_registrations(
    servers: &Map<String, Value>,
    url: &str,
    path: &Path,
) -> Result<ExistingRegistration> {
    let target = normalize_url(url);
    if let Some(entry) = servers.get(PREFERRED_NAME) {
        let existing = entry.get("url").and_then(Value::as_str);
        if existing.map(normalize_url).as_deref() == Some(target.as_str()) {
            return Ok(ExistingRegistration::SameNameSameUrl);
        }
        bail!(
            "MCP JSON {} already has a \"{}\" registration pointing to a different URL; \
             update or remove it manually",
            path.display(),
            PREFERRED_NAME
        );
    }
    for (name, entry) in servers {
        if let Some(existing) = entry.get("url").and_then(Value::as_str) {
            if normalize_url(existing) == target {
                return Ok(ExistingRegistration::EquivalentUrl(name.clone()));
            }
        }
    }
    Ok(ExistingRegistration::None)
}

fn ensure_json_config(path: &Path, url: &str, dry_run: bool) -> Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };

    let mut root: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&text)
            .with_context(|| format!("invalid JSON in {}", path.display()))?
    };
    let root_object = root.as_object_mut().ok_or_else(|| {
        anyhow!(
            "invalid JSON in {}: top-level value must be an object",
            path.display()
        )
    })?;
    let servers = root_object.entry("mcpServers").or_insert_with(|| json!({}));
    let server_map = servers.as_object_mut().ok_or_else(|| {
        anyhow!(
            "invalid JSON in {}: \"mcpServers\" must be an object",
            path.display()
        )
    })?;

    match inspect_json_registrations(server_map, url, path)? {
        ExistingRegistration::SameNameSameUrl => {
            println!(
                "[OK] MCP JSON {} already registers \"{PREFERRED_NAME}\" ({url})",
                path.display()
            );
            return Ok(());
        }
        ExistingRegistration::EquivalentUrl(name) => {
            println!(
                "[OK] reusing existing \"{name}\" registration in {} ({url})",
                path.display()
            );
            return Ok(());
        }
        ExistingRegistration::None => {}
    }

    server_map.insert(
        PREFERRED_NAME.to_string(),
        json!({ "type": "http", "url": url }),
    );
    let mut output = serde_json::to_string_pretty(&root)?;
    output.push('\n');

    if dry_run {
        println!("[DRY-RUN] would write MCP JSON config {}", path.display());
    } else {
        write_atomic(path, output.as_bytes())?;
        println!("[OK] wrote MCP JSON config {}", path.display());
    }
    Ok(())
}

fn parse_toml_string(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        out.push(match escaped {
                            'n' => '\n',
                            't' => '\t',
                            other => other,
                        });
                    }
                }
                '"' => return Some(out),
                other => out.push(other),
            }
        }
        None
    } else if let Some(rest) = raw.strip_prefix('\'') {
        rest.find('\'').map(|index| rest[..index].to_string())
    } else {
        None
    }
}

fn ensure_codex_config(path: &Path, url: &str, dry_run: bool) -> Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };

    let mut current: Option<String> = None;
    let mut registrations: Vec<(String, Option<String>)> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') && !trimmed.starts_with("[[") {
            let inner = trimmed.trim_start_matches('[').trim_end_matches(']').trim();
            if let Some(rest) = inner.strip_prefix("mcp_servers.") {
                if !rest.contains('.') {
                    let name = rest.trim().trim_matches('"').to_string();
                    current = Some(name.clone());
                    registrations.push((name, None));
                    continue;
                }
            }
            current = None;
        } else if let Some(name) = &current {
            if let Some((key, value)) = trimmed.split_once('=') {
                if key.trim() == "url" {
                    if let Some(entry) = registrations
                        .iter_mut()
                        .rev()
                        .find(|entry| entry.0.as_str() == name.as_str())
                    {
                        entry.1 = parse_toml_string(value);
                    }
                }
            }
        }
    }

    let target = normalize_url(url);
    if let Some((_, existing)) = registrations.iter().find(|entry| entry.0 == PREFERRED_NAME) {
        if existing.as_deref().map(normalize_url).as_deref() == Some(target.as_str()) {
            println!(
                "[OK] Codex MCP config {} already registers \"{PREFERRED_NAME}\" ({url})",
                path.display()
            );
            return Ok(());
        }
        bail!(
            "Codex config {} already has a \"{}\" MCP server pointing to a different URL; \
             update or remove it manually",
            path.display(),
            PREFERRED_NAME
        );
    }
    if let Some((name, _)) = registrations
        .iter()
        .find(|entry| entry.1.as_deref().map(normalize_url).as_deref() == Some(target.as_str()))
    {
        println!(
            "[OK] reusing existing Codex MCP server \"{name}\" in {} ({url})",
            path.display()
        );
        return Ok(());
    }

    let mut output = text;
    if !output.is_empty() {
        if !output.ends_with('\n') {
            output.push('\n');
        }
        output.push('\n');
    }
    output.push_str(&format!(
        "[mcp_servers.{PREFERRED_NAME}]\nurl = {}\n",
        serde_json::to_string(url)?
    ));

    if dry_run {
        println!("[DRY-RUN] would write Codex MCP config {}", path.display());
    } else {
        write_atomic(path, output.as_bytes())?;
        println!("[OK] wrote Codex MCP config {}", path.display());
    }
    Ok(())
}

fn ensure_claude_global(home: &Path, url: &str, dry_run: bool) -> Result<()> {
    let path = home.join(".claude.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    if !text.trim().is_empty() {
        let root: Value = serde_json::from_str(&text)
            .with_context(|| format!("invalid JSON in {}", path.display()))?;
        if let Some(servers) = root.get("mcpServers").and_then(Value::as_object) {
            match inspect_json_registrations(servers, url, &path)? {
                ExistingRegistration::SameNameSameUrl => {
                    println!(
                        "[OK] Claude global MCP config already registers \"{PREFERRED_NAME}\" ({url})"
                    );
                    return Ok(());
                }
                ExistingRegistration::EquivalentUrl(name) => {
                    println!(
                        "[OK] reusing existing Claude global MCP registration \"{name}\" ({url})"
                    );
                    return Ok(());
                }
                ExistingRegistration::None => {}
            }
        }
    }

    let command = format!("claude mcp add --scope user --transport http {PREFERRED_NAME} {url}");
    if dry_run {
        println!("[DRY-RUN] would run: {command}");
        return Ok(());
    }
    if let Some(claude) = find_in_path("claude") {
        let status = Command::new(&claude)
            .args([
                "mcp",
                "add",
                "--scope",
                "user",
                "--transport",
                "http",
                PREFERRED_NAME,
                url,
            ])
            .status()
            .with_context(|| format!("failed to run {}", claude.display()))?;
        if !status.success() {
            bail!("`{command}` failed (exit {status}); register the server manually:\n  {command}");
        }
        println!("[OK] registered Claude global MCP server \"{PREFERRED_NAME}\" ({url})");
    } else {
        println!(
            "[WARN] Claude Code CLI ('claude') was not found on PATH; register the server manually:"
        );
        println!("  {command}");
        println!("Or add this entry to an MCP JSON file:");
        println!("{}", mcp_json_snippet(url));
    }
    Ok(())
}

fn mcp_json_snippet(url: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "tmux": {
                "type": "http",
                "url": url,
            }
        }
    }))
    .unwrap_or_default()
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        let Ok(metadata) = fs::metadata(&candidate) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        return Some(candidate);
    }
    None
}
