//! Shim installer, hard-link manager, PATH integration (HKCU only),
//! conflict doctor, and shell init snippet generator.

use crate::registry::{find_meta, APPLETS};
use anyhow::{bail, Context, Result};
use posixbox_common::{find_in_path, system32_path, AppResult, CollisionPolicy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const MANIFEST_NAME: &str = "posixbox-manifest.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallManifest {
    pub version: String,
    pub install_dir: PathBuf,
    pub enabled: BTreeSet<String>,
}

pub fn default_install_dir() -> PathBuf {
    if let Some(local) = dirs::data_local_dir() {
        local.join("Programs").join("posixbox").join("bin")
    } else {
        PathBuf::from("C:\\ProgramData\\posixbox\\bin")
    }
}

fn manifest_path(dir: &Path) -> PathBuf {
    dir.join(MANIFEST_NAME)
}

fn load_manifest(dir: &Path) -> Option<InstallManifest> {
    let raw = fs::read_to_string(manifest_path(dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_manifest(dir: &Path, manifest: &InstallManifest) -> Result<()> {
    let json = serde_json::to_string_pretty(manifest)?;
    fs::write(manifest_path(dir), json)
        .with_context(|| format!("failed to write {}", manifest_path(dir).display()))
}

fn is_under_system32(path: &Path) -> bool {
    let sys32 = system32_path("")
        .to_string_lossy()
        .to_ascii_lowercase()
        .trim_end_matches('\\')
        .to_string();
    let p = path.to_string_lossy().to_ascii_lowercase();
    p.starts_with(&sys32)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.canonicalize()
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_ascii_lowercase()
            .trim_end_matches('\\')
            .to_string()
    };
    norm(a) == norm(b)
}

/// Find external (non-System32, non-posixbox-dir) executables in PATH for `name`.
fn find_external_conflict(name: &str, install_dir: &Path) -> Option<PathBuf> {
    for candidate in find_in_path(name) {
        if let Some(parent) = candidate.parent() {
            if same_dir(parent, install_dir) {
                continue;
            }
        }
        if is_under_system32(&candidate) {
            continue;
        }
        return Some(candidate);
    }
    None
}

fn create_shim(target_exe: &Path, link_path: &Path) -> Result<()> {
    if link_path.exists() {
        fs::remove_file(link_path)
            .with_context(|| format!("cannot replace existing shim {}", link_path.display()))?;
    }
    if fs::hard_link(target_exe, link_path).is_err() {
        fs::copy(target_exe, link_path).with_context(|| {
            format!(
                "failed to create shim {} from {}",
                link_path.display(),
                target_exe.display()
            )
        })?;
    }
    Ok(())
}

pub fn cmd_list(category_filter: Option<&str>, dir: Option<PathBuf>) -> AppResult {
    let install_dir = dir.unwrap_or_else(default_install_dir);
    let manifest = load_manifest(&install_dir);

    println!(
        "{:<10} {:<6} {:<16} {:<10} DESCRIPTION",
        "COMMAND", "GROUP", "POLICY", "SHIM"
    );
    println!("{}", "-".repeat(86));

    let mut count = 0usize;
    for app in APPLETS {
        if let Some(cat) = category_filter {
            if !app.category.as_str().eq_ignore_ascii_case(cat) {
                continue;
            }
        }
        let policy = match app.policy {
            CollisionPolicy::Clean => "clean",
            CollisionPolicy::DosAutoFallback(_) => "dos-fallback",
            CollisionPolicy::PowerShellAlias(_) => "ps-alias",
        };
        let shim_state = match &manifest {
            Some(m) if m.enabled.contains(app.name) => "enabled",
            Some(_) => "disabled",
            None => "-",
        };
        println!(
            "{:<10} {:<6} {:<16} {:<10} {}",
            app.name,
            app.category.as_str(),
            policy,
            shim_state,
            app.summary
        );
        count += 1;
    }
    println!("\nTotal: {count} commands");
    Ok(0)
}

pub struct InstallOptions {
    pub dir: Option<PathBuf>,
    pub no_path: bool,
    pub force: bool,
    pub only: Option<Vec<String>>,
    pub skip: Option<Vec<String>>,
}

pub fn cmd_install(opts: InstallOptions) -> AppResult {
    let install_dir = opts.dir.unwrap_or_else(default_install_dir);
    fs::create_dir_all(&install_dir)
        .with_context(|| format!("cannot create {}", install_dir.display()))?;

    let current_exe = env::current_exe().context("cannot determine current posixbox executable")?;
    let target_exe = install_dir.join("posixbox.exe");

    let already_in_place = target_exe.exists()
        && current_exe
            .canonicalize()
            .ok()
            .zip(target_exe.canonicalize().ok())
            .is_some_and(|(a, b)| a == b);

    if !already_in_place {
        fs::copy(&current_exe, &target_exe).with_context(|| {
            format!(
                "failed to copy {} to {}",
                current_exe.display(),
                target_exe.display()
            )
        })?;
    }

    let only_set: Option<BTreeSet<String>> = opts
        .only
        .map(|v| v.into_iter().map(|s| s.to_ascii_lowercase()).collect());
    let skip_set: BTreeSet<String> = opts
        .skip
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let mut enabled = BTreeSet::new();
    let mut skipped_external = Vec::new();

    for app in APPLETS {
        if let Some(only) = &only_set {
            if !only.contains(app.name) {
                continue;
            }
        }
        if skip_set.contains(app.name) {
            continue;
        }
        if !opts.force {
            if let Some(ext) = find_external_conflict(app.name, &install_dir) {
                skipped_external.push((app.name, ext));
                continue;
            }
        }
        let shim = install_dir.join(format!("{}.exe", app.name));
        create_shim(&target_exe, &shim)?;
        enabled.insert(app.name.to_string());
    }

    let manifest = InstallManifest {
        version: env!("CARGO_PKG_VERSION").to_string(),
        install_dir: install_dir.clone(),
        enabled: enabled.clone(),
    };
    save_manifest(&install_dir, &manifest)?;

    if !opts.no_path {
        add_to_user_path(&install_dir)?;
        register_uninstall_entry(&install_dir, &target_exe, &manifest.version)?;
    }

    println!(
        "Installed posixbox {} into {}",
        manifest.version,
        install_dir.display()
    );
    println!("  Created {} command shims.", enabled.len());
    if !skipped_external.is_empty() {
        println!(
            "  Skipped {} commands already provided in PATH (use --force to link anyway):",
            skipped_external.len()
        );
        for (name, path) in skipped_external {
            println!("    - {name:<10} (provided by {})", path.display());
        }
    }
    if opts.no_path {
        println!("  Skipped modifying user PATH (--no-path).");
    } else {
        println!(
            "  Ensured {} is present in user PATH (HKCU\\Environment).",
            install_dir.display()
        );
        println!("  Note: System32 takes precedence over user PATH for timeout/tree/more.");
        println!("        Run `posixbox init powershell` to optionally enable smart wrappers & precedence in your shell.");
    }
    Ok(0)
}

pub fn cmd_uninstall(dir: Option<PathBuf>, no_path: bool) -> AppResult {
    let install_dir = dir.unwrap_or_else(default_install_dir);
    let mut removed = 0usize;

    if let Some(manifest) = load_manifest(&install_dir) {
        for name in &manifest.enabled {
            let shim = install_dir.join(format!("{name}.exe"));
            if shim.exists() && fs::remove_file(&shim).is_ok() {
                removed += 1;
            }
        }
        let _ = fs::remove_file(manifest_path(&install_dir));
    } else {
        // Fallback: remove known applet shims if manifest is missing
        for app in APPLETS {
            let shim = install_dir.join(format!("{}.exe", app.name));
            if shim.exists() && fs::remove_file(&shim).is_ok() {
                removed += 1;
            }
        }
    }

    let target_exe = install_dir.join("posixbox.exe");
    if target_exe.exists() && fs::remove_file(&target_exe).is_err() {
        // Windows refuses to delete a running image, which is the normal case when
        // the installed `posixbox uninstall` runs itself. A running .exe can still be
        // renamed, so move it into %TEMP% (cleaned up later) to empty the directory.
        let parked =
            std::env::temp_dir().join(format!("posixbox-uninstalled-{}.exe", std::process::id()));
        if fs::rename(&target_exe, &parked).is_ok() {
            eprintln!(
                "note: posixbox.exe is in use; moved it to {} (safe to delete).",
                parked.display()
            );
        } else {
            eprintln!(
                "warning: could not remove {} (in use); delete it manually after this command exits.",
                target_exe.display()
            );
        }
    }

    // Remove the now-empty install directory and, for the default layout
    // (`...\Programs\posixbox\bin`), its empty parent. `remove_dir` only ever
    // deletes empty directories, so anything the user put there is kept.
    if fs::remove_dir(&install_dir).is_ok() {
        if let Some(parent) = install_dir.parent() {
            let is_default_layout = install_dir.file_name().is_some_and(|n| n == "bin")
                && parent.file_name().is_some_and(|n| n == "posixbox");
            if is_default_layout {
                let _ = fs::remove_dir(parent);
            }
        }
    }

    if !no_path {
        remove_from_user_path(&install_dir)?;
        unregister_uninstall_entry()?;
    }

    println!(
        "Uninstalled posixbox from {} ({removed} shims removed).",
        install_dir.display()
    );
    Ok(0)
}

pub fn cmd_enable(name: &str, dir: Option<PathBuf>, force: bool) -> AppResult {
    let Some(meta) = find_meta(name) else {
        bail!("unknown posixbox command '{name}'. Run `posixbox list` to see available commands.");
    };
    let install_dir = dir.unwrap_or_else(default_install_dir);
    let target_exe = install_dir.join("posixbox.exe");
    if !target_exe.exists() {
        bail!(
            "posixbox is not installed in {}. Run `posixbox install` first.",
            install_dir.display()
        );
    }
    if !force {
        if let Some(ext) = find_external_conflict(meta.name, &install_dir) {
            bail!(
                "'{}' is already provided by {}. Pass --force to create the shim anyway.",
                meta.name,
                ext.display()
            );
        }
    }
    let shim = install_dir.join(format!("{}.exe", meta.name));
    create_shim(&target_exe, &shim)?;

    let mut manifest = load_manifest(&install_dir).unwrap_or(InstallManifest {
        version: env!("CARGO_PKG_VERSION").to_string(),
        install_dir: install_dir.clone(),
        enabled: BTreeSet::new(),
    });
    manifest.enabled.insert(meta.name.to_string());
    save_manifest(&install_dir, &manifest)?;

    println!("Enabled '{}': {}", meta.name, shim.display());
    Ok(0)
}

pub fn cmd_disable(name: &str, dir: Option<PathBuf>) -> AppResult {
    let Some(meta) = find_meta(name) else {
        bail!("unknown posixbox command '{name}'.");
    };
    let install_dir = dir.unwrap_or_else(default_install_dir);
    let shim = install_dir.join(format!("{}.exe", meta.name));
    if shim.exists() {
        fs::remove_file(&shim).with_context(|| format!("failed to remove {}", shim.display()))?;
    }
    if let Some(mut manifest) = load_manifest(&install_dir) {
        manifest.enabled.remove(meta.name);
        save_manifest(&install_dir, &manifest)?;
    }
    println!("Disabled '{}'.", meta.name);
    Ok(0)
}

pub fn cmd_doctor(dir: Option<PathBuf>) -> AppResult {
    let install_dir = dir.unwrap_or_else(default_install_dir);
    let manifest = load_manifest(&install_dir);

    println!("posixbox doctor — environment & collision audit");
    println!("  Install directory : {}", install_dir.display());
    println!(
        "  Manifest status   : {}",
        if let Some(m) = &manifest {
            format!("installed v{} ({} shims)", m.version, m.enabled.len())
        } else {
            "not installed (run `posixbox install`)".to_string()
        }
    );

    let in_path = env::var_os("PATH")
        .map(|p| env::split_paths(&p).any(|d| same_dir(&d, &install_dir)))
        .unwrap_or(false);
    println!(
        "  In current PATH   : {}",
        if in_path { "yes" } else { "no" }
    );
    println!();

    println!(
        "{:<10} {:<14} {:<10} PATH RESOLUTION",
        "COMMAND", "POLICY", "ACTIVE"
    );
    println!("{}", "-".repeat(86));

    let mut clean_count = 0usize;
    let mut external_count = 0usize;
    let mut sys32_count = 0usize;

    for app in APPLETS {
        let matches = find_in_path(app.name);
        let first = matches.first();
        let active = if let Some(m) = first {
            if m.parent().is_some_and(|p| same_dir(p, &install_dir)) {
                "posixbox"
            } else if is_under_system32(m) {
                sys32_count += 1;
                "System32"
            } else {
                external_count += 1;
                "external"
            }
        } else {
            "missing"
        };

        if matches!(app.policy, CollisionPolicy::Clean) && active != "external" {
            clean_count += 1;
        }

        let policy_label = match app.policy {
            CollisionPolicy::Clean => "clean",
            CollisionPolicy::DosAutoFallback(_) => "dos-fallback",
            CollisionPolicy::PowerShellAlias(_) => "ps-alias",
        };
        let resolved = match first {
            Some(p) => p.display().to_string(),
            None => match app.policy {
                CollisionPolicy::PowerShellAlias(alias) => {
                    format!("(not in PATH; PowerShell alias -> {alias})")
                }
                _ => "(not in PATH)".to_string(),
            },
        };
        println!(
            "{:<10} {:<14} {:<10} {}",
            app.name, policy_label, active, resolved
        );
    }

    println!();
    println!(
        "Summary: {} clean/safe, {} shadowed by System32 (timeout/tree/more), {} provided by external tools.",
        clean_count, sys32_count, external_count
    );
    println!("Tip: `posixbox <cmd> ...` always works directly without modifying PATH.");
    println!("     `posixbox init powershell` prints optional interactive shell helpers.");
    Ok(0)
}

pub fn cmd_init(shell: &str, dir: Option<PathBuf>) -> AppResult {
    let install_dir = dir.unwrap_or_else(default_install_dir);
    let dir_str = install_dir.display().to_string();

    match shell.to_ascii_lowercase().as_str() {
        "powershell" | "pwsh" | "ps" => {
            println!(
                r#"# posixbox interactive shell integration for PowerShell 5.1 & PowerShell 7+
# Add this output to your $PROFILE (or run: posixbox init powershell | Out-String | Invoke-Expression)

$__posixboxBin = '{dir_str}'
if ((Test-Path $__posixboxBin) -and -not (($env:PATH -split ';') | Select-Object -First 1 | Where-Object {{ $_ -ieq $__posixboxBin }})) {{
    # Prepend only in this interactive shell so timeout/tree/more auto-fallback works
    # without affecting Windows services, installers, or non-interactive scripts.
    $env:PATH = "$__posixboxBin;$env:PATH"
}}

# Smart wrappers for commands shadowed by default PowerShell aliases (diff, ps, kill):
# Uses posixbox when POSIX flags/args are passed; preserves PowerShell cmdlets for objects/pipelines.
if (Test-Path (Join-Path $__posixboxBin 'posixbox.exe')) {{
    Remove-Item Alias:diff -Force -ErrorAction SilentlyContinue
    function global:diff {{
        if ($MyInvocation.ExpectingInput -or ($args | Where-Object {{ $_ -isnot [string] }})) {{
            Compare-Object @args
        }} else {{
            & (Join-Path $__posixboxBin 'posixbox.exe') diff @args
        }}
    }}

    Remove-Item Alias:ps -Force -ErrorAction SilentlyContinue
    function global:ps {{
        if ($args.Count -eq 0 -or ($args[0] -is [string] -and ($args[0].StartsWith('-') -or $args[0] -eq 'aux' -or $args[0] -eq 'ef'))) {{
            & (Join-Path $__posixboxBin 'posixbox.exe') ps @args
        }} else {{
            Get-Process @args
        }}
    }}

    Remove-Item Alias:kill -Force -ErrorAction SilentlyContinue
    function global:kill {{
        if ($args.Count -gt 0 -and $args[0] -is [string] -and ($args[0].StartsWith('-') -or $args[0] -match '^\d+$')) {{
            & (Join-Path $__posixboxBin 'posixbox.exe') kill @args
        }} else {{
            Stop-Process @args
        }}
    }}
}}"#
            );
            Ok(0)
        }
        "cmd" => {
            println!("@echo off");
            println!("rem Add posixbox to the front of PATH for this cmd.exe session");
            println!(
                "rem (timeout/tree/more automatically delegate DOS /switches back to System32)"
            );
            println!("set \"PATH={dir_str};%PATH%\"");
            Ok(0)
        }
        other => {
            bail!("unsupported shell '{other}'. Supported shells: powershell, cmd")
        }
    }
}

fn add_to_user_path(dir: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let env_key = hkcu
            .open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)
            .context("failed to open HKCU\\Environment")?;

        let (current, kind) = read_user_path(&env_key)?;
        let target = dir.to_string_lossy().to_string();
        let already = current.split(';').any(|p| {
            p.trim_end_matches('\\')
                .eq_ignore_ascii_case(target.trim_end_matches('\\'))
        });

        if !already {
            let updated = if current.trim().is_empty() {
                target
            } else if current.ends_with(';') {
                format!("{current}{target}")
            } else {
                format!("{current};{target}")
            };
            write_user_path(&env_key, &updated, kind)?;
            broadcast_env_change();
        }
    }
    Ok(())
}

/// Reads HKCU\Environment\Path *unexpanded*, together with its registry type.
/// A missing value is an empty PATH; any other failure is an error, so a read
/// problem can never turn into overwriting the user's PATH with a single entry.
#[cfg(windows)]
fn read_user_path(env_key: &winreg::RegKey) -> Result<(String, winreg::enums::RegType)> {
    use winreg::enums::RegType;
    match env_key.get_raw_value("Path") {
        Ok(raw) => {
            let units: Vec<u16> = raw
                .bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            let text = String::from_utf16_lossy(&units)
                .trim_end_matches('\0')
                .to_string();
            match raw.vtype {
                RegType::REG_SZ | RegType::REG_EXPAND_SZ => Ok((text, raw.vtype)),
                other => {
                    bail!("HKCU\\Environment\\Path has unexpected type {other:?}; not modifying it")
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok((String::new(), RegType::REG_EXPAND_SZ))
        }
        Err(e) => Err(e).context("failed to read HKCU\\Environment\\Path"),
    }
}

/// Writes PATH back keeping REG_EXPAND_SZ (needed for entries like `%LOCALAPPDATA%\x`).
#[cfg(windows)]
fn write_user_path(
    env_key: &winreg::RegKey,
    value: &str,
    kind: winreg::enums::RegType,
) -> Result<()> {
    use winreg::enums::RegType;
    let vtype = if kind == RegType::REG_EXPAND_SZ || value.contains('%') {
        RegType::REG_EXPAND_SZ
    } else {
        RegType::REG_SZ
    };
    let bytes: Vec<u8> = value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    env_key
        .set_raw_value(
            "Path",
            &winreg::RegValue {
                bytes: bytes.into(),
                vtype,
            },
        )
        .context("failed to update HKCU\\Environment\\Path")
}

#[cfg(windows)]
const UNINSTALL_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\posixbox";

fn register_uninstall_entry(install_dir: &Path, target_exe: &Path, version: &str) -> Result<()> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu
            .create_subkey(UNINSTALL_SUBKEY)
            .context("failed to open HKCU Uninstall registry key")?;
        let install_location = install_dir
            .parent()
            .filter(|p| {
                install_dir.file_name().is_some_and(|n| n == "bin")
                    && p.file_name().is_some_and(|n| n == "posixbox")
            })
            .unwrap_or(install_dir);
        let exe_str = target_exe.to_string_lossy();
        key.set_value("DisplayName", &"posixbox")?;
        key.set_value("DisplayVersion", &version)?;
        key.set_value("Publisher", &"1155dosilicon")?;
        key.set_value("DisplayIcon", &format!("\"{exe_str}\",0"))?;
        key.set_value(
            "InstallLocation",
            &install_location.to_string_lossy().as_ref(),
        )?;
        key.set_value("UninstallString", &format!("\"{exe_str}\" uninstall"))?;
        key.set_value("NoModify", &1u32)?;
        key.set_value("NoRepair", &1u32)?;
    }
    #[cfg(not(windows))]
    {
        let _ = (install_dir, target_exe, version);
    }
    Ok(())
}

fn unregister_uninstall_entry() -> Result<()> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Err(e) = hkcu.delete_subkey_all(UNINSTALL_SUBKEY) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e).context("failed to remove HKCU Uninstall registry key");
            }
        }
    }
    Ok(())
}

fn remove_from_user_path(dir: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(env_key) = hkcu.open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE) {
            let (current, kind) = read_user_path(&env_key)?;
            let target = dir.to_string_lossy().to_string();
            let filtered: Vec<&str> = current
                .split(';')
                .filter(|p| {
                    !p.is_empty()
                        && !p
                            .trim_end_matches('\\')
                            .eq_ignore_ascii_case(target.trim_end_matches('\\'))
                })
                .collect();
            let updated = filtered.join(";");
            if updated != current {
                write_user_path(&env_key, &updated, kind)?;
                broadcast_env_change();
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn broadcast_env_change() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    let wide: Vec<u16> = "Environment\0".encode_utf16().collect();
    // SAFETY: Broadcasts a standard WM_SETTINGCHANGE notification for "Environment" with a short timeout.
    unsafe {
        let mut _result: usize = 0;
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            wide.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1000,
            &mut _result,
        );
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::{read_user_path, write_user_path};
    use winreg::enums::{RegType, HKEY_CURRENT_USER};
    use winreg::RegKey;

    /// Uses a throwaway HKCU\Software\posixbox-test-<pid> key; never touches Environment.
    #[test]
    fn user_path_roundtrip_preserves_expand_sz() {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let sub = format!(r"Software\posixbox-test-{}", std::process::id());
        let (key, _) = hkcu.create_subkey(&sub).unwrap();

        // Missing value reads as empty, not as an error.
        let (empty, _) = read_user_path(&key).unwrap();
        assert!(empty.is_empty());

        let original = r"%LOCALAPPDATA%\agy\bin;C:\tools";
        write_user_path(&key, original, RegType::REG_EXPAND_SZ).unwrap();
        let (text, kind) = read_user_path(&key).unwrap();
        assert_eq!(text, original, "value must stay unexpanded");
        assert_eq!(kind, RegType::REG_EXPAND_SZ);

        // Appending keeps the type (this is exactly what `install` does).
        let appended = format!(r"{text};C:\posixbox\bin");
        write_user_path(&key, &appended, kind).unwrap();
        assert_eq!(
            key.get_raw_value("Path").unwrap().vtype,
            RegType::REG_EXPAND_SZ
        );

        // A REG_SZ value containing `%` is upgraded so the variable expands.
        write_user_path(&key, r"%USERPROFILE%\bin", RegType::REG_SZ).unwrap();
        assert_eq!(
            key.get_raw_value("Path").unwrap().vtype,
            RegType::REG_EXPAND_SZ
        );

        // Plain REG_SZ without variables stays REG_SZ.
        write_user_path(&key, r"C:\a;C:\b", RegType::REG_SZ).unwrap();
        assert_eq!(key.get_raw_value("Path").unwrap().vtype, RegType::REG_SZ);

        // Unexpected types are refused instead of being overwritten.
        key.set_value("Path", &42u32).unwrap();
        assert!(read_user_path(&key).is_err());

        drop(key);
        hkcu.delete_subkey_all(&sub).unwrap();
    }
}
