//! Real-time `vise.log` viewer/parser, pre-launch runner diagnostics, and live
//! DevBridge hot-reload / VFS rescan helpers for VISE Studio 1.4.0.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::Serialize;
use vise_project::packager::MAX_SCRIPTS;

use crate::commands::active_devbridge_settings;
use crate::state::StudioState;
use crate::v7_authoring::validate_package_dir_on_disk;

type Result<T> = std::result::Result<T, String>;

const MAX_LOG_TAIL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_RETURNED_LINES: usize = 2000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViseLogEntryDto {
    pub line_no: usize,
    pub level: String,
    pub subsystem: String,
    pub message: String,
    pub raw: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViseLogPageDto {
    pub found: bool,
    pub path: Option<String>,
    pub file_size: u64,
    pub truncated: bool,
    pub total_lines: usize,
    pub matched_lines: usize,
    pub error_count: usize,
    pub warn_count: usize,
    pub subsystems: Vec<String>,
    pub entries: Vec<ViseLogEntryDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticCheckDto {
    pub severity: String,
    pub category: String,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerDiagnosticsDto {
    pub ok: bool,
    pub runner_path: String,
    pub summary: String,
    pub packages_checked: usize,
    pub total_scripts: usize,
    pub script_limit: usize,
    pub log_errors: usize,
    pub log_warnings: usize,
    pub checks: Vec<DiagnosticCheckDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotReloadResultDto {
    pub ok: bool,
    pub endpoint: String,
    pub reloaded: bool,
    pub vfs_rescanned: bool,
    pub detail: String,
}

pub fn locate_vise_log(runner_root: &Path) -> Option<PathBuf> {
    for rel in ["vise.log", "plugins/vise.log", "logs/vise.log"] {
        let candidate = runner_root.join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn classify_line(raw: &str) -> (&'static str, String, String) {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let low = trimmed.to_ascii_lowercase();

    let level = if low.contains("[error]")
        || low.contains("[fatal]")
        || low.contains("[err]")
        || low.contains("sync_error")
        || low.contains(" failed")
        || low.contains("fatal:")
        || low.contains("exception")
        || low.contains("rejected")
    {
        "error"
    } else if low.contains("[warn]")
        || low.contains("[warning]")
        || low.contains("warning:")
        || low.contains("skipped")
        || low.contains("overlap")
        || low.contains("standby:")
        || low.contains("budget full")
    {
        "warn"
    } else if low.contains("[debug]") || low.contains("[trace]") {
        "debug"
    } else {
        "info"
    };

    let subsystem = detect_subsystem(trimmed, &low);
    (level, subsystem, trimmed.to_string())
}

fn detect_subsystem(line: &str, low: &str) -> String {
    for (needle, name) in [
        ("[vise-vfs]", "vise-vfs"),
        ("[vise-textures]", "vise-textures"),
        ("vise-textures", "vise-textures"),
        ("[vise-menu]", "vise-menu"),
        ("[vise-console]", "vise-console"),
        ("[luau]", "luau"),
        ("luau:", "luau"),
        ("[modshop]", "modshop"),
        ("modshop", "modshop"),
        ("[devbridge]", "devbridge"),
        ("dev_bridge", "devbridge"),
        ("[gameui]", "gameui"),
        ("[core]", "core"),
        ("[vise]", "core"),
    ] {
        if low.contains(needle) {
            return name.into();
        }
    }
    // Extract first [tag] that doesn't look like a timestamp or severity level.
    let mut rest = line;
    while let Some(start) = rest.find('[') {
        let after = &rest[start + 1..];
        let Some(end) = after.find(']') else { break };
        let tag = after[..end].trim();
        let tag_low = tag.to_ascii_lowercase();
        let is_level = matches!(tag_low.as_str(), "info" | "warn" | "warning" | "error" | "err" | "debug" | "trace" | "fatal");
        let is_timestamp = tag.chars().next().is_some_and(|c| c.is_ascii_digit());
        if !tag.is_empty() && tag.len() <= 24 && !is_level && !is_timestamp {
            return tag_low;
        }
        rest = &after[end + 1..];
    }
    "core".into()
}

pub fn read_vise_log(
    runner_root: &Path,
    level_filter: Option<&str>,
    subsystem_filter: Option<&str>,
    query: Option<&str>,
    limit: usize,
) -> Result<ViseLogPageDto> {
    let Some(path) = locate_vise_log(runner_root) else {
        return Ok(ViseLogPageDto {
            found: false,
            path: None,
            file_size: 0,
            truncated: false,
            total_lines: 0,
            matched_lines: 0,
            error_count: 0,
            warn_count: 0,
            subsystems: Vec::new(),
            entries: Vec::new(),
        });
    };

    let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
    let file_size = meta.len();
    let mut file = File::open(&path).map_err(|e| e.to_string())?;
    let truncated = file_size > MAX_LOG_TAIL_BYTES;
    if truncated {
        file.seek(SeekFrom::Start(file_size - MAX_LOG_TAIL_BYTES))
            .map_err(|e| e.to_string())?;
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines_iter = text.lines();
    if truncated {
        // Drop potentially split first line when seeking into a huge file.
        let _ = lines_iter.next();
    }

    let lvl_f = level_filter
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let sub_f = subsystem_filter
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let q_f = query.unwrap_or("").trim().to_ascii_lowercase();
    let cap = limit.clamp(1, MAX_RETURNED_LINES);

    let mut total_lines = 0usize;
    let mut error_count = 0usize;
    let mut warn_count = 0usize;
    let mut subsystems = BTreeSet::new();
    let mut matched = Vec::new();

    for (idx, raw_line) in lines_iter.enumerate() {
        if raw_line.trim().is_empty() {
            continue;
        }
        total_lines += 1;
        let (level, subsystem, message) = classify_line(raw_line);
        if level == "error" {
            error_count += 1;
        } else if level == "warn" {
            warn_count += 1;
        }
        subsystems.insert(subsystem.clone());

        if !lvl_f.is_empty() && lvl_f != "all" && level != lvl_f {
            continue;
        }
        if !sub_f.is_empty() && sub_f != "all" && subsystem != sub_f {
            continue;
        }
        if !q_f.is_empty() && !message.to_ascii_lowercase().contains(&q_f) {
            continue;
        }
        matched.push(ViseLogEntryDto {
            line_no: idx + 1,
            level: level.into(),
            subsystem,
            message: message.clone(),
            raw: message,
        });
    }

    let matched_lines = matched.len();
    if matched.len() > cap {
        let drop_n = matched.len() - cap;
        matched.drain(0..drop_n);
    }

    Ok(ViseLogPageDto {
        found: true,
        path: Some(path.display().to_string()),
        file_size,
        truncated,
        total_lines,
        matched_lines,
        error_count,
        warn_count,
        subsystems: subsystems.into_iter().collect(),
        entries: matched,
    })
}

fn check(severity: &str, category: &str, title: impl Into<String>, detail: impl Into<String>) -> DiagnosticCheckDto {
    DiagnosticCheckDto {
        severity: severity.into(),
        category: category.into(),
        title: title.into(),
        detail: detail.into(),
    }
}

fn count_luau_scripts(dir: &Path, depth: u32) -> usize {
    if depth > 6 || !dir.is_dir() {
        return 0;
    }
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let mut n = 0usize;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if p.file_name().and_then(|s| s.to_str()).is_some_and(|s| s.starts_with('.')) {
                continue;
            }
            n += count_luau_scripts(&p, depth + 1);
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("luau"))
        {
            n += 1;
        }
    }
    n
}

pub fn run_runner_diagnostics(runner_root: &Path) -> Result<RunnerDiagnosticsDto> {
    if !runner_root.is_dir() {
        return Err(format!("Runner directory not found: {}", runner_root.display()));
    }
    let mut checks = Vec::new();

    // 1. vise.ini & DevBridge
    let ini_path = if runner_root.join("vise.ini").is_file() {
        Some(runner_root.join("vise.ini"))
    } else if runner_root.join("plugins/vise.ini").is_file() {
        Some(runner_root.join("plugins/vise.ini"))
    } else {
        None
    };
    let mut plugin_watch_enabled = false;
    match ini_path {
        Some(ref p) => {
            if let Ok(settings) = vise_push::dev_bridge_settings_from_ini(p) {
                if settings.enabled {
                    checks.push(check(
                        "ok",
                        "devbridge",
                        "DevBridge configured",
                        format!("{} ({}:{})", p.file_name().unwrap_or_default().to_string_lossy(), settings.host, settings.port),
                    ));
                } else {
                    checks.push(check(
                        "warn",
                        "devbridge",
                        "DevBridge disabled in vise.ini",
                        "Set enabled = true under [dev_bridge] in vise.ini for live script hot-reload and REPL.",
                    ));
                }
            }
            if let Ok(text) = fs::read_to_string(p) {
                let low = text.to_ascii_lowercase();
                if low.contains("enable_plugin_watch") && (low.contains("enable_plugin_watch=1") || low.contains("enable_plugin_watch = 1") || low.contains("enable_plugin_watch=true") || low.contains("enable_plugin_watch = true")) {
                    plugin_watch_enabled = true;
                }
            }
        }
        None => {
            checks.push(check(
                "warn",
                "config",
                "vise.ini not found",
                "No vise.ini found in runner root or plugins/. VISE will run with defaults.",
            ));
        }
    }

    // 2. Core plugins & coexistence checks
    let plugins_dir = runner_root.join("plugins");
    let has_vfs = plugins_dir.join("vise-vfs.asi").is_file();
    let has_tex = plugins_dir.join("vise-textures.asi").is_file();
    let has_texswap = plugins_dir.join("texswap.asi").is_file();
    if has_vfs {
        checks.push(check("ok", "plugins", "vise-vfs.asi present", "VFS overrides, streaming assets, and labels/ enabled."));
    } else {
        checks.push(check("warn", "plugins", "vise-vfs.asi missing", "Package overrides, stream/ assets, and labels/ require plugins/vise-vfs.asi."));
    }
    if has_tex && has_texswap {
        checks.push(check(
            "error",
            "plugins",
            "texswap.asi conflicts with vise-textures.asi",
            "Both plugins hook the same DirectStorage factory/queue slots. Remove plugins/texswap.asi and keep .dgtex files in mods/textures/ or packages/.",
        ));
    } else if has_tex {
        checks.push(check("ok", "plugins", "vise-textures.asi present", "DirectStorage runtime .dgtex texture loader installed."));
    }
    if has_tex && plugin_watch_enabled {
        checks.push(check(
            "warn",
            "plugins",
            "enable_plugin_watch skips early vise-textures start",
            "Disable enable_plugin_watch in vise.ini so vise-textures hooks DirectStorage before the game opens early .ttpf pools.",
        ));
    }

    // 3. Validate installed packages/ and count total scripts
    let mut packages_checked = 0usize;
    let mut total_scripts = count_luau_scripts(&runner_root.join("scripts"), 0);
    let packages_dir = runner_root.join("packages");
    if packages_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(&packages_dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue };
                if name.starts_with('.') {
                    continue;
                }
                packages_checked += 1;
                match validate_package_dir_on_disk(&path) {
                    Ok(report) => {
                        total_scripts += report.budget.script_count;
                        if !report.ok {
                            let first = report
                                .errors
                                .first()
                                .map(|e| e.message.as_str())
                                .unwrap_or("invalid package");
                            checks.push(check(
                                "error",
                                "packages",
                                format!("Package '{name}' has {} error(s)", report.errors.len()),
                                first,
                            ));
                        } else if !report.warnings.is_empty() {
                            checks.push(check(
                                "warn",
                                "packages",
                                format!("Package '{name}' has {} warning(s)", report.warnings.len()),
                                report.warnings[0].message.clone(),
                            ));
                        }
                    }
                    Err(err) => {
                        checks.push(check("error", "packages", format!("Package '{name}' unreadable"), err));
                    }
                }
            }
        }
    }
    if total_scripts > MAX_SCRIPTS {
        checks.push(check(
            "error",
            "scripts",
            format!("Total Luau scripts ({total_scripts}) exceeds VISE 1.4 cap ({MAX_SCRIPTS})"),
            "Reduce or consolidate scripts across packages/ and scripts/ to stay within 512 scripts.",
        ));
    } else {
        checks.push(check(
            "ok",
            "scripts",
            format!("{total_scripts} / {MAX_SCRIPTS} Luau scripts across runner"),
            format!("Checked {packages_checked} installed package(s)."),
        ));
    }

    // 4. vise.log summary
    let log_page = read_vise_log(runner_root, None, None, None, 10)?;
    if log_page.found {
        if log_page.error_count > 0 {
            checks.push(check(
                "warn",
                "log",
                format!("vise.log has {} error(s), {} warning(s)", log_page.error_count, log_page.warn_count),
                "Open the vise.log tab in the Console drawer and filter by Errors to inspect.",
            ));
        } else {
            checks.push(check(
                "ok",
                "log",
                format!("vise.log clean ({} lines, {} warning(s))", log_page.total_lines, log_page.warn_count),
                log_page.path.unwrap_or_default(),
            ));
        }
    } else {
        checks.push(check("info", "log", "No vise.log yet", "vise.log will appear after launching the runner once."));
    }

    let err_n = checks.iter().filter(|c| c.severity == "error").count();
    let warn_n = checks.iter().filter(|c| c.severity == "warn").count();
    let summary = if err_n > 0 {
        format!("{err_n} error(s), {warn_n} warning(s) across {packages_checked} package(s)")
    } else if warn_n > 0 {
        format!("Ready with {warn_n} warning(s) across {packages_checked} package(s)")
    } else {
        format!("All checks passed ({packages_checked} package(s), {total_scripts}/{MAX_SCRIPTS} scripts)")
    };

    Ok(RunnerDiagnosticsDto {
        ok: err_n == 0,
        runner_path: runner_root.display().to_string(),
        summary,
        packages_checked,
        total_scripts,
        script_limit: MAX_SCRIPTS,
        log_errors: log_page.error_count,
        log_warnings: log_page.warn_count,
        checks,
    })
}

#[tauri::command]
pub async fn studio_read_vise_log(
    runner_root: Option<String>,
    level: Option<String>,
    subsystem: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
    state: tauri::State<'_, StudioState>,
) -> Result<ViseLogPageDto> {
    let selected = state.runner.lock().map_err(|e| e.to_string())?.clone();
    let root = runner_root
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or(selected)
        .ok_or_else(|| "Select a VISE runner first to read vise.log.".to_string())?;
    let cap = limit.unwrap_or(300);
    tauri::async_runtime::spawn_blocking(move || {
        read_vise_log(&root, level.as_deref(), subsystem.as_deref(), query.as_deref(), cap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn studio_runner_diagnostics(
    runner_root: Option<String>,
    state: tauri::State<'_, StudioState>,
) -> Result<RunnerDiagnosticsDto> {
    let selected = state.runner.lock().map_err(|e| e.to_string())?.clone();
    let root = runner_root
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or(selected)
        .ok_or_else(|| "Select a VISE runner first to run diagnostics.".to_string())?;
    tauri::async_runtime::spawn_blocking(move || run_runner_diagnostics(&root))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn studio_devbridge_hot_reload(
    runner_root: Option<String>,
    rescan_vfs: Option<bool>,
    state: tauri::State<'_, StudioState>,
) -> Result<HotReloadResultDto> {
    let settings = active_devbridge_settings(&state, runner_root.as_deref());
    let want_rescan = rescan_vfs.unwrap_or(true);
    tauri::async_runtime::spawn_blocking(move || {
        let endpoint = format!("{}:{}", settings.host, settings.port);
        let reload_msg = match settings.reload() {
            Ok(msg) => msg,
            Err(err) => {
                return Ok(HotReloadResultDto {
                    ok: false,
                    endpoint,
                    reloaded: false,
                    vfs_rescanned: false,
                    detail: err.to_string(),
                });
            }
        };
        let mut vfs_rescanned = false;
        let mut detail = if reload_msg.trim().is_empty() {
            "Scripts reloaded".to_string()
        } else {
            reload_msg.trim().to_string()
        };
        if want_rescan {
            let code = "if vise and vise.vfs and type(vise.vfs.rescan) == 'function' then vise.vfs.rescan() return 'vfs_rescanned' end return 'no_vfs_api'";
            if let Ok(resp) = settings.eval_luau(code) {
                if resp.contains("vfs_rescanned") {
                    vfs_rescanned = true;
                    detail.push_str(" · VFS rescanned");
                }
            }
        }
        Ok(HotReloadResultDto {
            ok: true,
            endpoint,
            reloaded: true,
            vfs_rescanned,
            detail,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_runner(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vise-diag-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("plugins")).unwrap();
        fs::create_dir_all(dir.join("packages")).unwrap();
        dir
    }

    #[test]
    fn parses_and_filters_vise_log_by_level_subsystem_and_query() {
        let dir = temp_runner("log");
        fs::write(
            dir.join("vise.log"),
            concat!(
                "[2027-01-02 10:00:00] [INFO] [vise-vfs] mounted 12 overrides\n",
                "[2027-01-02 10:00:01] [WARN] [vise-vfs] byte ranges: overlap on levels.rpf\n",
                "[2027-01-02 10:00:02] [ERROR] [vise-textures] failed to open pool ttdb_ui.ttpf\n",
                "[2027-01-02 10:00:03] [INFO] [luau] loaded 4 scripts\n",
            ),
        )
        .unwrap();

        let all = read_vise_log(&dir, None, None, None, 100).unwrap();
        assert!(all.found);
        assert_eq!(all.total_lines, 4);
        assert_eq!(all.error_count, 1);
        assert_eq!(all.warn_count, 1);
        assert!(all.subsystems.contains(&"vise-vfs".to_string()));
        assert!(all.subsystems.contains(&"vise-textures".to_string()));

        let errs = read_vise_log(&dir, Some("error"), None, None, 100).unwrap();
        assert_eq!(errs.entries.len(), 1);
        assert_eq!(errs.entries[0].subsystem, "vise-textures");

        let vfs = read_vise_log(&dir, None, Some("vise-vfs"), Some("overlap"), 100).unwrap();
        assert_eq!(vfs.entries.len(), 1);
        assert_eq!(vfs.entries[0].level, "warn");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn runner_diagnostics_flags_texswap_conflict_and_broken_package() {
        let dir = temp_runner("health");
        fs::write(dir.join("plugins/vise-vfs.asi"), b"stub").unwrap();
        fs::write(dir.join("plugins/vise-textures.asi"), b"stub").unwrap();
        fs::write(dir.join("plugins/texswap.asi"), b"stub").unwrap();
        let pkg = dir.join("packages/broken_mod");
        fs::create_dir_all(&pkg).unwrap();
        fs::write(pkg.join("vise.mod.json"), br#"{"schema":"wrong","id":"broken_mod"}"#).unwrap();

        let diag = run_runner_diagnostics(&dir).unwrap();
        assert!(!diag.ok);
        assert_eq!(diag.packages_checked, 1);
        assert_eq!(diag.script_limit, 512);
        assert!(diag.checks.iter().any(|c| c.severity == "error" && c.title.contains("texswap.asi")));
        assert!(diag.checks.iter().any(|c| c.severity == "error" && c.title.contains("broken_mod")));

        let _ = fs::remove_dir_all(&dir);
    }
}
