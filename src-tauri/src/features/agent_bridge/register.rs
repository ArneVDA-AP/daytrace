//! One-click setup of `daytrace-mcp` in Claude Code and Claude Desktop (Dayflow's
//! Core/AgentAccess/AgentClientRegistration.swift, MIT, (c) 2025 Jerry Liu), for Windows.
//!
//! - Claude Code: `claude mcp add --scope user --transport stdio daytrace -- <daytrace-mcp.exe>`,
//!   run through the `claude` the CLI provider finds (llm/cli/discover.rs), instead of editing
//!   ~/.claude.json the way Dayflow does. The status is read from that file's user-scope
//!   `mcpServers` (read only).
//! - Claude Desktop: the `daytrace` entry is added to or removed from
//!   claude_desktop_config.json; every other key and server stays. The file is copied to a
//!   timestamped backup first, and a file that isn't a JSON object is left alone. Where the file
//!   is depends on the build of Claude Desktop:
//!   - the Microsoft Store (MSIX) build keeps its data in a profile folder,
//!     %LOCALAPPDATA%\Claude-Data\<package family in lower case>, e.g. claude_pzs8sxrjxfjjc;
//!   - before it moved its data there, the Store build used its package copy of %APPDATA%,
//!     %LOCALAPPDATA%\Packages\Claude_<id>\LocalCache\Roaming\Claude. The move leaves a marker
//!     file `.user-data-left.<family>` in that folder; `.user-data-back.<family>` there means
//!     Claude Desktop went back to it;
//!   - the classic installer reads %APPDATA%\Claude;
//!   - with %APPDATA% on a network share, Claude Desktop can keep its data in
//!     %LOCALAPPDATA%\Claude-Data itself, and with an organization's own model provider in
//!     %LOCALAPPDATA%\Claude-3p.
//!   Daytrace writes the file in every profile folder and every other copy that exists, and
//!   skips a folder that Claude Desktop has left: a write there would report success for a file
//!   nothing reads. Claude Desktop reads the servers from disk again before it saves the file,
//!   so the entry also survives a write while Claude Desktop runs.
//!
//! Only the entry named "daytrace" is ever written or removed.

use crate::llm::cli::{discover, process, CliBackend, CliTool};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const SERVER_NAME: &str = "daytrace";

/// `daytrace-mcp.exe` next to the running app.
pub fn mcp_exe() -> PathBuf {
    let name = if cfg!(windows) { "daytrace-mcp.exe" } else { "daytrace-mcp" };
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(name))).unwrap_or_else(|| PathBuf::from(name))
}

// ---- Claude Desktop config editing (pure) ----

fn parse_object(text: &str) -> Result<Map<String, Value>, String> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err("isn't valid JSON".into()),
    }
}

/// The config text with the daytrace entry added or replaced; everything else kept.
pub fn with_entry(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing.unwrap_or(""))?;
    let servers = root.entry("mcpServers").or_insert_with(|| json!({}));
    let Some(servers) = servers.as_object_mut() else { return Err("has an \"mcpServers\" value that isn't an object".into()) };
    servers.insert(SERVER_NAME.into(), json!({"command": exe, "args": []}));
    Ok(serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default() + "\n")
}

/// The config text without the daytrace entry, or None when there is none.
pub fn without_entry(existing: &str) -> Result<Option<String>, String> {
    let mut root = parse_object(existing)?;
    let Some(servers) = root.get_mut("mcpServers").and_then(Value::as_object_mut) else { return Ok(None) };
    if servers.remove(SERVER_NAME).is_none() {
        return Ok(None);
    }
    Ok(Some(serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default() + "\n"))
}

/// The `command` of the daytrace entry in an MCP config (`mcpServers.daytrace.command`).
pub fn recorded_command(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    v.get("mcpServers")?.get(SERVER_NAME)?.get("command")?.as_str().map(String::from)
}

// ---- where the configs are ----

const DESKTOP_CONFIG: &str = "claude_desktop_config.json";

/// What the button and the status say when no folder of Claude Desktop was found.
const NO_DESKTOP_FOLDER: &str = "Daytrace found no Claude Desktop config folder for this Windows user. It looked in %LOCALAPPDATA%\\Claude-Data, %LOCALAPPDATA%\\Packages\\Claude_...\\LocalCache\\Roaming\\Claude, %APPDATA%\\Claude and %LOCALAPPDATA%\\Claude-3p. Install Claude Desktop, open it once, then try again.";

/// A folder name that is a package family of the Claude Store app (`Claude_<id>`,
/// `AnthropicPBC.Claude_<id>`), in any letter case: the profile folders are in lower case.
fn is_claude_family(name: &str) -> bool {
    let name = name.to_lowercase();
    name.starts_with("claude_") || name.starts_with("anthropicpbc.claude_")
}

/// The subfolders of `dir` named after a Claude package family, sorted: (family in lower case,
/// folder).
fn family_dirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if is_claude_family(&name) && e.path().is_dir() {
                found.push((name.to_lowercase(), e.path()));
            }
        }
    }
    found.sort();
    found
}

/// `folder` holds a marker file `.user-data-<kind>.<family>`. Claude Desktop writes these when it
/// moves its data folder: `left` in the folder it moved out of, `back` when it returned to it.
fn has_marker(folder: &Path, kind: &str) -> bool {
    let prefix = format!(".user-data-{kind}.");
    std::fs::read_dir(folder).is_ok_and(|entries| entries.flatten().any(|e| e.file_name().to_string_lossy().to_lowercase().starts_with(&prefix)))
}

/// Claude Desktop moved its data out of `folder` and did not return to it.
fn left_by_claude(folder: &Path) -> bool {
    has_marker(folder, "left") && !has_marker(folder, "back")
}

/// Where Claude Desktop can keep its config file, without the folders it has left.
#[derive(Default)]
struct DesktopCandidates {
    /// `%LOCALAPPDATA%\Claude-Data\<family>`: the Store build after it moved its data.
    profiles: Vec<PathBuf>,
    /// `%LOCALAPPDATA%\Claude-Data`: used when %APPDATA% is on a network share.
    data_root: Option<PathBuf>,
    /// `%LOCALAPPDATA%\Packages\<family>\LocalCache\Roaming\Claude`: the Store build before
    /// that move, or after it went back.
    store: Vec<PathBuf>,
    /// `%APPDATA%\Claude`: the classic installer.
    classic: Option<PathBuf>,
    /// `%LOCALAPPDATA%\Claude-3p`: Claude Desktop with an organization's own model provider.
    third_party: Option<PathBuf>,
}

fn desktop_candidates(env: &dyn Fn(&str) -> Option<String>) -> DesktopCandidates {
    let mut c = DesktopCandidates::default();
    if let Some(local) = env("LOCALAPPDATA") {
        let local = Path::new(&local);
        let data = local.join("Claude-Data");
        let profiles = family_dirs(&data);
        let store: Vec<(String, PathBuf)> =
            family_dirs(&local.join("Packages")).into_iter().map(|(family, dir)| (family, dir.join("LocalCache").join("Roaming").join("Claude"))).collect();
        // With a `back` marker in its package copy the Store build reads that copy again, and
        // not the profile folder.
        let went_back = |family: &str| store.iter().any(|(f, dir)| f == family && has_marker(dir, "back"));
        for (family, dir) in &profiles {
            if !went_back(family) {
                c.profiles.push(dir.join(DESKTOP_CONFIG));
            }
        }
        for (family, dir) in &store {
            // The Store build left its package copy when the copy holds the `left` marker, or
            // when a profile folder of the same family exists: that folder gets its name only
            // after the data was moved.
            let moved = profiles.iter().any(|(f, _)| f == family) && !has_marker(dir, "back");
            if !moved && !left_by_claude(dir) {
                c.store.push(dir.join(DESKTOP_CONFIG));
            }
        }
        c.data_root = Some(data.join(DESKTOP_CONFIG));
        c.third_party = Some(local.join("Claude-3p").join(DESKTOP_CONFIG));
    }
    c.classic = env("APPDATA").map(|a| Path::new(&a).join("Claude")).filter(|dir| !left_by_claude(dir)).map(|dir| dir.join(DESKTOP_CONFIG));
    c
}

/// Config files to write, the one the current Store build reads first: the file in every profile
/// folder (made when it is missing; the folder is never made) and every other copy that exists.
/// Next to one of these, the classic file is in the list as soon as its folder exists: a profile
/// folder can be left from a Store build that is no longer installed. When there is none of
/// these: the Store build's package copy, else the classic file when its folder exists. A folder
/// Claude Desktop has left is never in the list. Empty when no folder of Claude Desktop was found.
pub fn desktop_targets(env: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let c = desktop_candidates(env);
    let is_file = |p: &&PathBuf| p.is_file();
    let before = c.profiles.iter().chain(c.data_root.iter().chain(&c.store).filter(is_file));
    let classic = c.classic.iter().filter(|p| p.parent().is_some_and(Path::is_dir));
    let after = c.third_party.iter().filter(is_file);
    if before.clone().next().is_some() || c.classic.iter().any(|p| p.is_file()) || after.clone().next().is_some() {
        return before.chain(classic).chain(after).cloned().collect();
    }
    if let Some(first) = c.store.into_iter().next() {
        return vec![first];
    }
    c.classic.into_iter().filter(|p| p.parent().is_some_and(Path::is_dir)).collect()
}

fn real_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// `~/.claude.json` (or `$CLAUDE_CONFIG_DIR/.claude.json`), where Claude Code keeps user-scope
/// MCP servers.
fn claude_code_config(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(dir) = env("CLAUDE_CONFIG_DIR") {
        return Some(Path::new(&dir).join(".claude.json"));
    }
    env("USERPROFILE").or_else(|| env("HOME")).map(|h| Path::new(&h).join(".claude.json"))
}

/// The Daytrace plugin as Claude Code names it: `<plugin>@<marketplace>`.
const PLUGIN_ID: &str = "daytrace@daytrace";

/// The Daytrace plugin is installed in Claude Code and not switched off: it is listed in
/// `plugins/installed_plugins.json` in Claude Code's config folder (`$CLAUDE_CONFIG_DIR`, else
/// `.claude` in the user folder), and `settings.json` there doesn't set it to false under
/// `enabledPlugins`. Read only. The plugin starts daytrace-mcp by itself, so the settings page
/// says that the plugin or the Claude Code button is enough.
pub fn plugin_installed(env: &dyn Fn(&str) -> Option<String>) -> bool {
    let dir = match env("CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => match env("USERPROFILE").or_else(|| env("HOME")) {
            Some(home) => Path::new(&home).join(".claude"),
            None => return false,
        },
    };
    let read = |file: PathBuf| std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok());
    let listed = read(dir.join("plugins").join("installed_plugins.json")).is_some_and(|v| match &v["plugins"][PLUGIN_ID] {
        Value::Array(installs) => !installs.is_empty(),
        Value::Object(_) => true,
        _ => false,
    });
    let switched_off = read(dir.join("settings.json")).is_some_and(|v| v["enabledPlugins"][PLUGIN_ID] == Value::Bool(false));
    listed && !switched_off
}

// ---- status ----

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClientStatus {
    /// The client is installed (Claude Code: its CLI was found; Claude Desktop: its folder).
    pub installed: bool,
    /// Where the CLI or config file is, for display.
    pub location: Option<String>,
    /// The daytrace entry's command, when one is configured.
    pub recorded_command: Option<String>,
    /// Why the client can't be set up from here, in plain words.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccess {
    pub mcp_path: String,
    pub mcp_installed: bool,
    /// The folder that goes on PATH.
    pub install_dir: String,
    pub on_path: bool,
    /// PATH can be changed from here (Windows).
    pub path_supported: bool,
    pub claude_code: ClientStatus,
    pub claude_desktop: ClientStatus,
    pub plugin_marketplace_command: String,
    pub plugin_install_command: String,
    /// The Daytrace plugin is installed in Claude Code, which then starts daytrace-mcp by itself.
    pub plugin_installed: bool,
}

/// The `claude` CLI to use: the path set for the Claude Code provider (main or fallback), else a
/// search.
pub fn claude_backend(settings: &crate::config::Settings) -> CliBackend {
    use crate::config::ProviderKind;
    let path = if settings.provider == ProviderKind::ClaudeCli {
        settings.base_url.clone()
    } else if settings.fallback_provider == Some(ProviderKind::ClaudeCli) {
        settings.fallback_base_url.clone()
    } else {
        String::new()
    };
    CliBackend::new(CliTool::Claude, &path, "")
}

/// The command of the daytrace entry for the status, or None as soon as one of `targets` has no
/// entry: Claude Desktop may read that file, so the page must offer the Add button. When the
/// entries differ, the one that isn't `exe` is given, so that the page offers the update.
fn desktop_recorded(targets: &[PathBuf], exe: &Path) -> Option<String> {
    let commands = targets.iter().map(|p| std::fs::read_to_string(p).ok().and_then(|t| recorded_command(&t))).collect::<Option<Vec<String>>>()?;
    let exe = exe.to_string_lossy();
    commands.iter().find(|c| !c.eq_ignore_ascii_case(&exe)).or(commands.first()).cloned()
}

pub fn status(settings: &crate::config::Settings) -> AgentAccess {
    let exe = mcp_exe();
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let claude = claude_backend(settings).executable();
    let code_config = claude_code_config(&real_env);
    let code_recorded = code_config.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| recorded_command(&t));
    let desktop = desktop_targets(&real_env);
    let desktop_recorded = desktop_recorded(&desktop, &exe);
    AgentAccess {
        mcp_path: exe.to_string_lossy().to_string(),
        mcp_installed: exe.is_file(),
        install_dir: dir.to_string_lossy().to_string(),
        on_path: super::path::is_linked(&dir),
        path_supported: cfg!(windows),
        claude_code: ClientStatus {
            installed: claude.is_ok(),
            location: claude.as_ref().ok().map(|p| p.to_string_lossy().to_string()),
            recorded_command: code_recorded,
            problem: claude.err().map(|e| e.to_string()),
        },
        claude_desktop: ClientStatus {
            installed: !desktop.is_empty(),
            location: desktop.first().map(|p| p.to_string_lossy().to_string()),
            recorded_command: desktop_recorded,
            problem: desktop.is_empty().then(|| NO_DESKTOP_FOLDER.to_string()),
        },
        plugin_marketplace_command: "/plugin marketplace add ArneVDA-AP/daytrace".into(),
        plugin_install_command: format!("/plugin install {PLUGIN_ID}"),
        plugin_installed: plugin_installed(&real_env),
    }
}

// ---- actions ----

fn run_claude(backend: &CliBackend, args: Vec<String>) -> impl std::future::Future<Output = anyhow::Result<process::ProcessOutput>> + '_ {
    async move {
        let program = backend.executable()?;
        std::fs::create_dir_all(backend.work_root())?;
        let spec = process::ProcessSpec { program, args, cwd: Some(backend.work_root().to_path_buf()), timeout: Duration::from_secs(60), ..Default::default() };
        backend.runner().run(spec).await
    }
}

fn output_text(out: &process::ProcessOutput) -> String {
    let text = format!("{}\n{}", crate::llm::cli::output::strip_ansi(&out.stdout).trim(), out.stderr.trim());
    text.trim().to_string()
}

/// Adds daytrace-mcp to Claude Code's user-scope MCP servers (replacing an older daytrace entry).
pub async fn add_to_claude_code(backend: &CliBackend, exe: &Path) -> anyhow::Result<String> {
    if !exe.is_file() {
        anyhow::bail!("daytrace-mcp isn't next to Daytrace ({}). Install Daytrace again to get it.", exe.display());
    }
    let add = || {
        let mut a: Vec<String> = ["mcp", "add", "--scope", "user", "--transport", "stdio", SERVER_NAME, "--"].iter().map(|s| s.to_string()).collect();
        a.push(exe.to_string_lossy().to_string());
        a
    };
    let out = run_claude(backend, add()).await.map_err(|e| not_found(backend, e))?;
    if out.code == Some(0) {
        return Ok("Added to Claude Code for all your projects. New Claude Code sessions can read your timeline.".into());
    }
    if output_text(&out).to_lowercase().contains("already exists") {
        let removed = run_claude(backend, vec!["mcp".into(), "remove".into(), "--scope".into(), "user".into(), SERVER_NAME.into()]).await?;
        if removed.code != Some(0) {
            anyhow::bail!("Claude Code already has a daytrace server and didn't let Daytrace replace it: {}", output_text(&removed));
        }
        let again = run_claude(backend, add()).await?;
        if again.code == Some(0) {
            return Ok("Updated the daytrace server in Claude Code. New Claude Code sessions use it.".into());
        }
        anyhow::bail!("Claude Code didn't add the server: {}", output_text(&again));
    }
    anyhow::bail!("Claude Code didn't add the server: {}", output_text(&out))
}

/// Removes the daytrace server from Claude Code's user scope.
pub async fn remove_from_claude_code(backend: &CliBackend) -> anyhow::Result<String> {
    let out = run_claude(backend, vec!["mcp".into(), "remove".into(), "--scope".into(), "user".into(), SERVER_NAME.into()]).await.map_err(|e| not_found(backend, e))?;
    if out.code == Some(0) {
        return Ok("Removed from Claude Code.".into());
    }
    anyhow::bail!("Claude Code didn't remove the server: {}", output_text(&out))
}

fn not_found(backend: &CliBackend, e: anyhow::Error) -> anyhow::Error {
    if e.downcast_ref::<process::SpawnFailed>().is_some_and(|s| s.not_found) {
        let custom = (!backend.path_override.is_empty()).then_some(backend.path_override.as_str());
        return anyhow::anyhow!(discover::not_found_message(CliTool::Claude, custom));
    }
    e
}

/// Copies `file` to `<file>.daytrace-backup-<time>` and returns the backup's path.
pub(super) fn backup(file: &Path) -> anyhow::Result<PathBuf> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let name = format!("{}.daytrace-backup-{stamp}", file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    let to = file.with_file_name(name);
    std::fs::copy(file, &to)?;
    Ok(to)
}

/// Writes through a temporary file in the same folder and a rename.
pub(super) fn write_atomic(file: &Path, text: &str) -> anyhow::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let tmp = file.with_file_name(format!("{name}.daytrace-{}.tmp", std::process::id()));
    std::fs::write(&tmp, text)?;
    if let Err(e) = std::fs::rename(&tmp, file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// The text of a config file, or None when there is no file. A file that is there and can't be
/// read is an error: taken for a missing one, it would be replaced without a backup.
fn read_config(file: &Path) -> anyhow::Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => anyhow::bail!("{} isn't UTF-8 text, so Daytrace left it alone. Save it as UTF-8, then try again.", file.display()),
        Err(e) => anyhow::bail!("Daytrace can't read {} ({e}), so it left it alone.", file.display()),
    }
}

/// Adds the daytrace entry to each Claude Desktop config in `targets`. All files are read and
/// checked before the first one is written.
pub fn add_to_claude_desktop(targets: &[PathBuf], exe: &Path) -> anyhow::Result<String> {
    if !exe.is_file() {
        anyhow::bail!("daytrace-mcp isn't next to Daytrace ({}). Install Daytrace again to get it.", exe.display());
    }
    if targets.is_empty() {
        anyhow::bail!(NO_DESKTOP_FOLDER);
    }
    let mut next = Vec::new();
    for file in targets {
        let existing = read_config(file)?;
        let text = with_entry(existing.as_deref(), &exe.to_string_lossy())
            .map_err(|why| anyhow::anyhow!("{} {why}, so Daytrace left it alone. Fix or remove it in Claude Desktop (Settings > Developer > Edit Config), then try again.", file.display()))?;
        next.push((file, existing.is_some(), text));
    }
    let mut backups = Vec::new();
    for (file, exists, text) in next {
        if exists {
            backups.push(backup(file)?);
        }
        write_atomic(file, &text)?;
    }
    // The files are named, so that a write to a folder Claude Desktop doesn't read can be seen.
    let wrote = targets.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(" and ");
    let mut m = format!("Added to Claude Desktop. Daytrace wrote {wrote}. Quit Claude Desktop from its tray icon and open it again to load it.");
    if !backups.is_empty() {
        m.push_str(&format!(" The previous file was copied to {}.", backups.iter().map(|b| b.display().to_string()).collect::<Vec<_>>().join(" and ")));
    }
    Ok(m)
}

/// Removes the daytrace entry from each Claude Desktop config in `targets` that has one.
pub fn remove_from_claude_desktop(targets: &[PathBuf]) -> anyhow::Result<String> {
    let mut next = Vec::new();
    for file in targets {
        let Some(existing) = read_config(file)? else { continue };
        if let Some(text) = without_entry(&existing).map_err(|why| anyhow::anyhow!("{} {why}, so Daytrace left it alone.", file.display()))? {
            next.push((file, text));
        }
    }
    for (file, text) in &next {
        backup(file)?;
        write_atomic(file, text)?;
    }
    Ok(if next.is_empty() { "Claude Desktop had no daytrace server.".into() } else { "Removed from Claude Desktop. Restart Claude Desktop to apply it.".into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::cli::discover::SysEnv;
    use crate::llm::cli::process::FakeRunner;
    use std::sync::Arc;

    #[test]
    fn desktop_entry_merge_keeps_everything_else() {
        let before = r#"{"globalShortcut":"Ctrl+Space","mcpServers":{"files":{"command":"npx","args":["-y","server-files"]}}}"#;
        let after = with_entry(Some(before), r"C:\Users\me\AppData\Local\Daytrace\daytrace-mcp.exe").unwrap();
        let v: Value = serde_json::from_str(&after).unwrap();
        assert_eq!(v["globalShortcut"], "Ctrl+Space");
        assert_eq!(v["mcpServers"]["files"]["args"], json!(["-y", "server-files"]));
        assert_eq!(v["mcpServers"]["daytrace"], json!({"command": r"C:\Users\me\AppData\Local\Daytrace\daytrace-mcp.exe", "args": []}));
        assert_eq!(recorded_command(&after).as_deref(), Some(r"C:\Users\me\AppData\Local\Daytrace\daytrace-mcp.exe"));
        // Again: replaced, not duplicated.
        let twice = with_entry(Some(&after), "D:\\daytrace-mcp.exe").unwrap();
        assert_eq!(serde_json::from_str::<Value>(&twice).unwrap()["mcpServers"].as_object().unwrap().len(), 2);
        // A new or empty file.
        assert_eq!(serde_json::from_str::<Value>(&with_entry(None, "x").unwrap()).unwrap(), json!({"mcpServers": {"daytrace": {"command": "x", "args": []}}}));
        assert!(with_entry(Some("  "), "x").is_ok());
        // Files Daytrace must not touch.
        assert!(with_entry(Some("{ not json"), "x").is_err());
        assert!(with_entry(Some("[1,2]"), "x").is_err());
        assert!(with_entry(Some(r#"{"mcpServers":[]}"#), "x").is_err());

        let removed = without_entry(&after).unwrap().unwrap();
        let v: Value = serde_json::from_str(&removed).unwrap();
        assert!(v["mcpServers"].get("daytrace").is_none());
        assert_eq!(v["mcpServers"]["files"]["command"], "npx");
        assert_eq!(without_entry(before).unwrap(), None);
        assert_eq!(without_entry("{}").unwrap(), None);
    }

    #[test]
    fn desktop_files_get_a_backup_and_msix_wins_when_alone() {
        let dir = tempfile::tempdir().unwrap();
        let roaming = dir.path().join("Roaming");
        let local = dir.path().join("Local");
        let env = |k: &str| match k {
            "APPDATA" => Some(roaming.to_string_lossy().to_string()),
            "LOCALAPPDATA" => Some(local.to_string_lossy().to_string()),
            _ => None,
        };
        // Not installed: nothing to write.
        assert!(desktop_targets(&env).is_empty());
        // Classic install (folder only): the classic file.
        std::fs::create_dir_all(roaming.join("Claude")).unwrap();
        assert_eq!(desktop_targets(&env), vec![roaming.join("Claude").join("claude_desktop_config.json")]);
        // MSIX installed, no files yet: the packaged copy.
        let pkg = local.join("Packages").join("Claude_pzs8sxrjxfjjc");
        std::fs::create_dir_all(&pkg).unwrap();
        let msix_file = pkg.join("LocalCache").join("Roaming").join("Claude").join("claude_desktop_config.json");
        assert_eq!(desktop_targets(&env), vec![msix_file.clone()]);
        // Both files exist: both.
        std::fs::create_dir_all(msix_file.parent().unwrap()).unwrap();
        std::fs::write(&msix_file, r#"{"mcpServers":{"other":{"command":"o"}}}"#).unwrap();
        std::fs::write(roaming.join("Claude").join("claude_desktop_config.json"), "{}").unwrap();
        let targets = desktop_targets(&env);
        assert_eq!(targets.len(), 2);

        let exe = dir.path().join("daytrace-mcp.exe");
        assert!(add_to_claude_desktop(&targets, &exe).unwrap_err().to_string().contains("isn't next to Daytrace"));
        std::fs::write(&exe, b"").unwrap();
        let msg = add_to_claude_desktop(&targets, &exe).unwrap();
        assert!(msg.starts_with("Added to Claude Desktop."), "{msg}");
        assert!(msg.contains(".daytrace-backup-"), "{msg}");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&msix_file).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["other"]["command"], "o");
        assert_eq!(v["mcpServers"]["daytrace"]["command"], exe.to_string_lossy().as_ref());
        let backups: Vec<_> = std::fs::read_dir(msix_file.parent().unwrap()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("daytrace-backup")).collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read_to_string(backups[0].path()).unwrap(), r#"{"mcpServers":{"other":{"command":"o"}}}"#);

        // A broken file is left alone, the others are not written either.
        std::fs::write(&msix_file, "{ broken").unwrap();
        let e = add_to_claude_desktop(&targets, &exe).unwrap_err().to_string();
        assert!(e.contains("isn't valid JSON, so Daytrace left it alone"), "{e}");
        assert_eq!(std::fs::read_to_string(&msix_file).unwrap(), "{ broken");

        std::fs::write(&msix_file, "{}").unwrap();
        assert_eq!(remove_from_claude_desktop(&targets).unwrap(), "Removed from Claude Desktop. Restart Claude Desktop to apply it.");
        assert_eq!(remove_from_claude_desktop(&targets).unwrap(), "Claude Desktop had no daytrace server.");
        assert!(add_to_claude_desktop(&[], &exe).unwrap_err().to_string().contains("found no Claude Desktop config folder"));
    }

    /// A Windows user folder in a temp folder, to lay out the folders of Claude Desktop in.
    struct Pc {
        dir: tempfile::TempDir,
    }

    const FAMILY: &str = "Claude_pzs8sxrjxfjjc";
    const OTHER_FAMILY: &str = "AnthropicPBC.Claude_fnn82j28hfe8t";
    /// A config as an older Daytrace left it in a folder Claude Desktop no longer reads.
    const OLD: &str = r#"{"mcpServers":{"daytrace":{"args":[],"command":"C:\\old\\daytrace-mcp.exe"}}}"#;
    /// A config of Claude Desktop with another server and a setting.
    const LIVE: &str = r#"{"mcpServers":{"other":{"command":"o"}},"preferences":{"menuBarEnabled":false}}"#;

    impl Pc {
        fn new() -> Self {
            let pc = Pc { dir: tempfile::tempdir().unwrap() };
            std::fs::create_dir_all(pc.local()).unwrap();
            std::fs::create_dir_all(pc.roaming()).unwrap();
            pc
        }
        fn local(&self) -> PathBuf {
            self.dir.path().join("Local")
        }
        fn roaming(&self) -> PathBuf {
            self.dir.path().join("Roaming")
        }
        fn env(&self) -> impl Fn(&str) -> Option<String> {
            let (local, roaming) = (self.local(), self.roaming());
            move |k: &str| match k {
                "LOCALAPPDATA" => Some(local.to_string_lossy().to_string()),
                "APPDATA" => Some(roaming.to_string_lossy().to_string()),
                _ => None,
            }
        }
        /// The profile folder of the Store build, `Claude-Data\<family in lower case>`.
        fn profile(&self, family: &str) -> PathBuf {
            self.local().join("Claude-Data").join(family.to_lowercase())
        }
        /// The Store build's package copy of `%APPDATA%\Claude`.
        fn store(&self, family: &str) -> PathBuf {
            self.local().join("Packages").join(family).join("LocalCache").join("Roaming").join("Claude")
        }
        fn classic(&self) -> PathBuf {
            self.roaming().join("Claude")
        }
        fn exe(&self) -> PathBuf {
            let exe = self.dir.path().join("daytrace-mcp.exe");
            std::fs::write(&exe, b"").unwrap();
            exe
        }
        fn targets(&self) -> Vec<PathBuf> {
            desktop_targets(&self.env())
        }
        /// What the button does: the targets, then the write.
        fn add(&self) -> anyhow::Result<String> {
            add_to_claude_desktop(&self.targets(), &self.exe())
        }
    }

    fn cfg(folder: &Path) -> PathBuf {
        folder.join("claude_desktop_config.json")
    }

    /// Makes `folder` and puts a config with `text` in it.
    fn put(folder: &Path, text: &str) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(cfg(folder), text).unwrap();
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        names.sort();
        names
    }

    /// The `command` of the daytrace entry in the config in `folder`.
    fn entry(folder: &Path) -> Option<String> {
        recorded_command(&std::fs::read_to_string(cfg(folder)).ok()?)
    }

    #[test]
    fn desktop_writes_go_to_the_folder_claude_reads() {
        // Nothing of Claude Desktop: no target, the button says where it looked, nothing is made.
        // The data folder and the 3p folder without a config in them are not a place to write.
        let pc = Pc::new();
        std::fs::create_dir_all(pc.local().join("Claude-Data")).unwrap();
        std::fs::write(pc.local().join("Claude-Data").join("README.txt"), "x").unwrap();
        std::fs::create_dir_all(pc.local().join("Claude-Data").join("~copying.claude_pzs8sxrjxfjjc")).unwrap();
        std::fs::create_dir_all(pc.local().join("Claude-3p")).unwrap();
        assert!(pc.targets().is_empty(), "nothing installed: {:?}", pc.targets());
        let e = pc.add().unwrap_err().to_string();
        assert!(e.contains("found no Claude Desktop config folder") && e.contains("%LOCALAPPDATA%\\Claude-Data") && e.contains("%APPDATA%\\Claude"), "{e}");
        assert_eq!(names(&pc.local().join("Claude-Data")), ["README.txt", "~copying.claude_pzs8sxrjxfjjc"]);
        assert!(names(&pc.local().join("Claude-3p")).is_empty());

        // The Store build with its profile folder and no config yet: the file is made there.
        let pc = Pc::new();
        std::fs::create_dir_all(pc.profile(FAMILY)).unwrap();
        assert_eq!(pc.targets(), [cfg(&pc.profile(FAMILY))], "profile folder alone");
        let msg = pc.add().unwrap();
        assert!(msg.contains(&cfg(&pc.profile(FAMILY)).display().to_string()), "the message names the file: {msg}");
        assert_eq!(entry(&pc.profile(FAMILY)), Some(pc.exe().to_string_lossy().to_string()));
        assert_eq!(names(&pc.local()), ["Claude-Data"], "no other folder is made");

        // The profile folder next to the package copy the Store build left (marker file): the
        // write goes to the profile folder and the old copy is not touched.
        let pc = Pc::new();
        put(&pc.profile(FAMILY), LIVE);
        put(&pc.store(FAMILY), OLD);
        std::fs::write(pc.store(FAMILY).join(".user-data-left.claude_pzs8sxrjxfjjc"), r#"{"v":1,"kind":"update_hidden"}"#).unwrap();
        let msg = pc.add().unwrap();
        assert_eq!(std::fs::read_to_string(cfg(&pc.store(FAMILY))).unwrap(), OLD, "the left copy must not change");
        assert_eq!(names(&pc.store(FAMILY)), [".user-data-left.claude_pzs8sxrjxfjjc", "claude_desktop_config.json"], "no backup or temp file in the left folder");
        assert_eq!(pc.targets(), [cfg(&pc.profile(FAMILY))], "left package copy with its marker");
        assert!(msg.contains(&cfg(&pc.profile(FAMILY)).display().to_string()) && !msg.contains(&pc.store(FAMILY).display().to_string()), "{msg}");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(cfg(&pc.profile(FAMILY))).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["daytrace"]["command"], pc.exe().to_string_lossy().as_ref());
        assert_eq!(v["mcpServers"]["other"]["command"], "o");
        assert_eq!(v["preferences"]["menuBarEnabled"], false);
        assert_eq!(names(&pc.profile(FAMILY)).iter().filter(|n| n.contains(".daytrace-backup-")).count(), 1, "one backup next to the live file");
        // Remove takes the entry out of the live file only.
        assert_eq!(remove_from_claude_desktop(&pc.targets()).unwrap(), "Removed from Claude Desktop. Restart Claude Desktop to apply it.");
        assert_eq!(entry(&pc.profile(FAMILY)), None);
        assert_eq!(std::fs::read_to_string(cfg(&pc.store(FAMILY))).unwrap(), OLD);

        // The same without the marker: a profile folder of the same family is enough.
        let pc = Pc::new();
        put(&pc.profile(FAMILY), LIVE);
        put(&pc.store(FAMILY), OLD);
        pc.add().unwrap();
        assert_eq!(std::fs::read_to_string(cfg(&pc.store(FAMILY))).unwrap(), OLD, "the copy of a moved family must not change");
        assert_eq!(names(&pc.store(FAMILY)), ["claude_desktop_config.json"]);
        assert_eq!(pc.targets(), [cfg(&pc.profile(FAMILY))], "package copy of a family that has a profile folder");
        assert_eq!(entry(&pc.profile(FAMILY)), Some(pc.exe().to_string_lossy().to_string()));

        // Claude Desktop went back to its package copy (`back` marker): that copy is read, the
        // profile folder is not.
        let pc = Pc::new();
        put(&pc.profile(FAMILY), OLD);
        put(&pc.store(FAMILY), LIVE);
        std::fs::write(pc.store(FAMILY).join(".user-data-back.claude_pzs8sxrjxfjjc"), "").unwrap();
        pc.add().unwrap();
        assert_eq!(std::fs::read_to_string(cfg(&pc.profile(FAMILY))).unwrap(), OLD, "the profile folder Claude went back from must not change");
        assert_eq!(pc.targets(), [cfg(&pc.store(FAMILY))], "package copy with a back marker");
        assert_eq!(entry(&pc.store(FAMILY)), Some(pc.exe().to_string_lossy().to_string()));

        // The Store build before the move (no data folder): its package copy, made when missing.
        let pc = Pc::new();
        std::fs::create_dir_all(pc.local().join("Packages").join(FAMILY)).unwrap();
        assert_eq!(pc.targets(), [cfg(&pc.store(FAMILY))], "package folder alone");
        pc.add().unwrap();
        assert_eq!(entry(&pc.store(FAMILY)), Some(pc.exe().to_string_lossy().to_string()));
        // A left package copy without a profile folder is no target, and there is no other.
        let pc = Pc::new();
        put(&pc.store(FAMILY), OLD);
        std::fs::write(pc.store(FAMILY).join(".user-data-left.claude_pzs8sxrjxfjjc"), "").unwrap();
        let added = pc.add();
        assert_eq!(std::fs::read_to_string(cfg(&pc.store(FAMILY))).unwrap(), OLD, "a left copy without a profile folder must not change");
        assert!(added.is_err() && pc.targets().is_empty(), "left package copy alone: {:?}", pc.targets());

        // The classic installer alone: its file; not when Claude Desktop left that folder.
        let pc = Pc::new();
        std::fs::create_dir_all(pc.classic()).unwrap();
        assert_eq!(pc.targets(), [cfg(&pc.classic())], "classic folder alone");
        pc.add().unwrap();
        assert_eq!(entry(&pc.classic()), Some(pc.exe().to_string_lossy().to_string()));
        std::fs::write(pc.classic().join(".user-data-left.claude_pzs8sxrjxfjjc"), "").unwrap();
        assert!(pc.targets().is_empty(), "left classic folder: {:?}", pc.targets());

        // Every place at once: the profile folder first (the status shows the first one), then
        // the copies that exist, in a fixed order. A package copy of another family has not moved.
        let pc = Pc::new();
        put(&pc.profile(FAMILY), LIVE);
        put(&pc.local().join("Claude-Data"), LIVE);
        put(&pc.store(FAMILY), OLD);
        put(&pc.store(OTHER_FAMILY), LIVE);
        put(&pc.classic(), "{}");
        put(&pc.local().join("Claude-3p"), "{}");
        let expected =
            [cfg(&pc.profile(FAMILY)), cfg(&pc.local().join("Claude-Data")), cfg(&pc.store(OTHER_FAMILY)), cfg(&pc.classic()), cfg(&pc.local().join("Claude-3p"))];
        assert_eq!(pc.targets(), expected, "order of the targets");
        assert!(pc.targets()[0].starts_with(pc.local().join("Claude-Data").join("claude_pzs8sxrjxfjjc")));
        let msg = pc.add().unwrap();
        for file in &expected {
            assert!(msg.contains(&file.display().to_string()), "{msg}");
            assert_eq!(recorded_command(&std::fs::read_to_string(file).unwrap()), Some(pc.exe().to_string_lossy().to_string()), "{}", file.display());
        }
        assert_eq!(std::fs::read_to_string(cfg(&pc.store(FAMILY))).unwrap(), OLD);
        // The second family's profile folder, in lower case, takes its package copy off the list.
        std::fs::create_dir_all(pc.profile(OTHER_FAMILY)).unwrap();
        let targets = pc.targets();
        assert_eq!(targets[..2], [cfg(&pc.profile(OTHER_FAMILY)), cfg(&pc.profile(FAMILY))]);
        assert!(!targets.contains(&cfg(&pc.store(OTHER_FAMILY))), "{targets:?}");
    }

    #[test]
    fn a_classic_folder_next_to_a_profile_folder_gets_the_entry() {
        // The profile folder can be left from a Store build, and the classic app reads its own
        // folder, which has no config yet.
        let pc = Pc::new();
        put(&pc.profile(FAMILY), LIVE);
        std::fs::create_dir_all(pc.classic()).unwrap();
        pc.add().unwrap();
        let exe = pc.exe().to_string_lossy().to_string();
        assert_eq!(entry(&pc.classic()), Some(exe.clone()), "classic folder without a config");
        assert_eq!(entry(&pc.profile(FAMILY)), Some(exe));
    }

    #[test]
    fn status_is_connected_only_when_every_config_has_the_entry() {
        // An older Daytrace wrote the classic file; the Store build reads the profile folder.
        let pc = Pc::new();
        put(&pc.profile(FAMILY), LIVE);
        put(&pc.classic(), OLD);
        assert_eq!(desktop_recorded(&pc.targets(), &pc.exe()), None, "the profile file has no entry");
        // One entry starts another daytrace-mcp: that one is given, whatever its place.
        put(&pc.profile(FAMILY), &with_entry(Some(LIVE), &pc.exe().to_string_lossy()).unwrap());
        assert_eq!(desktop_recorded(&pc.targets(), &pc.exe()).as_deref(), Some(r"C:\old\daytrace-mcp.exe"));
        pc.add().unwrap();
        assert_eq!(desktop_recorded(&pc.targets(), &pc.exe()), Some(pc.exe().to_string_lossy().to_string()));
        assert_eq!(desktop_recorded(&[], &pc.exe()), None);
    }

    #[test]
    fn a_config_that_cannot_be_read_stops_the_write_to_every_file() {
        // UTF-16, as Windows PowerShell's Out-File saves it. It is the second target.
        let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain(LIVE.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        for broken in [utf16, b"{ broken".to_vec()] {
            let pc = Pc::new();
            put(&pc.profile(FAMILY), OLD);
            put(&pc.classic(), "");
            std::fs::write(cfg(&pc.classic()), &broken).unwrap();
            let e = pc.add().unwrap_err().to_string();
            assert!(e.contains("left it alone") && e.contains(&cfg(&pc.classic()).display().to_string()), "{e}");
            assert!(remove_from_claude_desktop(&pc.targets()).unwrap_err().to_string().contains("left it alone"));
            assert_eq!(std::fs::read(cfg(&pc.classic())).unwrap(), broken, "the unreadable file must not change");
            assert_eq!(std::fs::read_to_string(cfg(&pc.profile(FAMILY))).unwrap(), OLD, "no file is written when one can't be");
        }
    }

    #[test]
    fn plugin_is_seen_when_installed_and_not_switched_off() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let env = |k: &str| (k == "USERPROFILE").then(|| home.to_string_lossy().to_string());
        let claude = dir.path().join(".claude");
        // No Claude Code, or no plugin list.
        assert!(!plugin_installed(&env));
        assert!(!plugin_installed(&|_| None));
        std::fs::create_dir_all(claude.join("plugins")).unwrap();
        let list = claude.join("plugins").join("installed_plugins.json");
        // Other plugins only, an empty record, a file that isn't JSON.
        std::fs::write(&list, r#"{"version":2,"plugins":{"other@daytrace":[{"scope":"user"}],"daytrace@elsewhere":[{"scope":"user"}]}}"#).unwrap();
        assert!(!plugin_installed(&env));
        std::fs::write(&list, r#"{"version":2,"plugins":{"daytrace@daytrace":[]}}"#).unwrap();
        assert!(!plugin_installed(&env));
        std::fs::write(&list, "{ broken").unwrap();
        assert!(!plugin_installed(&env));
        // Installed.
        std::fs::write(&list, r#"{"version":2,"plugins":{"daytrace@daytrace":[{"scope":"user","version":"1"}]}}"#).unwrap();
        assert!(plugin_installed(&env));
        std::fs::write(claude.join("settings.json"), r#"{"enabledPlugins":{"daytrace@daytrace":true}}"#).unwrap();
        assert!(plugin_installed(&env));
        // Switched off in Claude Code's settings.
        std::fs::write(claude.join("settings.json"), r#"{"enabledPlugins":{"daytrace@daytrace":false}}"#).unwrap();
        assert!(!plugin_installed(&env));
        // CLAUDE_CONFIG_DIR names the folder itself.
        let other = dir.path().join("cfg");
        std::fs::create_dir_all(other.join("plugins")).unwrap();
        std::fs::write(other.join("plugins").join("installed_plugins.json"), r#"{"plugins":{"daytrace@daytrace":[{"scope":"user"}]}}"#).unwrap();
        let env = |k: &str| match k {
            "CLAUDE_CONFIG_DIR" => Some(other.to_string_lossy().to_string()),
            "USERPROFILE" => Some(home.to_string_lossy().to_string()),
            _ => None,
        };
        assert!(plugin_installed(&env));
    }

    struct Env;
    impl SysEnv for Env {
        fn var(&self, _key: &str) -> Option<String> {
            None
        }
        fn is_file(&self, path: &str) -> bool {
            Path::new(path).is_file()
        }
        fn is_dir(&self, path: &str) -> bool {
            Path::new(path).is_dir()
        }
    }

    #[tokio::test]
    async fn claude_code_add_replaces_an_older_entry() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("claude");
        std::fs::write(&claude, b"").unwrap();
        let exe = dir.path().join("daytrace-mcp.exe");
        std::fs::write(&exe, b"").unwrap();
        let runner = Arc::new(FakeRunner::new(vec![
            FakeRunner::exit(1, "", "MCP server daytrace already exists in user config"),
            FakeRunner::ok("Removed MCP server daytrace from user config"),
            FakeRunner::ok("Added stdio MCP server daytrace"),
        ]));
        let backend = CliBackend::with_parts(CliTool::Claude, &claude.to_string_lossy(), "", runner.clone(), Arc::new(Env), dir.path().join("work"), false);
        let m = add_to_claude_code(&backend, &exe).await.unwrap();
        assert!(m.starts_with("Updated the daytrace server"), "{m}");
        let calls = runner.calls();
        let exe_s = exe.to_string_lossy().to_string();
        assert_eq!(calls[0].args, ["mcp", "add", "--scope", "user", "--transport", "stdio", "daytrace", "--", exe_s.as_str()]);
        assert_eq!(calls[1].args, ["mcp", "remove", "--scope", "user", "daytrace"]);
        assert_eq!(calls[2].args, calls[0].args);

        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::exit(1, "", "error: unknown option")]));
        let backend = CliBackend::with_parts(CliTool::Claude, &claude.to_string_lossy(), "", runner, Arc::new(Env), dir.path().join("work"), false);
        assert!(add_to_claude_code(&backend, &exe).await.unwrap_err().to_string().contains("unknown option"));
    }
}
