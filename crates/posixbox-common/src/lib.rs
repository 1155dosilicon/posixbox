//! Shared utilities, Windows terminal helpers, DOS fallback execution,
//! size/duration parsers, and applet metadata for `posixbox`.

use anyhow::{bail, Context, Result};
use std::borrow::Cow;
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Every applet returns a Unix-compatible exit code (`0` = success).
pub type AppResult = Result<i32>;

/// Format an applet error with a single `{name}: ` prefix, avoiding duplicates
/// when an inner error already begins with `{name}:`.
pub fn format_applet_error(name: &str, err: &anyhow::Error) -> String {
    // Render the chain like `{err:#}`, but replace localized Windows OS error text
    // ("O sistema não pode encontrar o arquivo especificado. (os error 2)") with the
    // POSIX strerror wording scripts expect ("No such file or directory").
    let mut msg = err
        .chain()
        .map(|cause| match cause.downcast_ref::<std::io::Error>() {
            Some(io_err) => posix_io_message(io_err),
            None => cause.to_string(),
        })
        .collect::<Vec<_>>()
        .join(": ");
    let prefix = format!("{name}:");
    while msg.len() >= prefix.len() && msg[..prefix.len()].eq_ignore_ascii_case(&prefix) {
        msg = msg[prefix.len()..].trim_start().to_string();
    }
    format!("{name}: {msg}")
}

/// POSIX-style reason for the root cause of an error chain (used where an applet builds
/// its own message, e.g. awk's `cannot open file 'x' for reading: <reason>`).
pub fn posix_error_reason(err: &anyhow::Error) -> String {
    match err.root_cause().downcast_ref::<std::io::Error>() {
        Some(io_err) => posix_io_message(io_err),
        None => err.root_cause().to_string(),
    }
}

/// POSIX-style text for an I/O error, independent of the Windows UI language.
pub fn posix_io_message(err: &std::io::Error) -> String {
    use std::io::ErrorKind;
    // Raw Win32 codes first: they are more precise than ErrorKind for a few cases.
    match err.raw_os_error() {
        Some(2) | Some(3) => return "No such file or directory".to_string(),
        Some(5) => return "Permission denied".to_string(),
        Some(32) | Some(33) => {
            return "Device or resource busy (file is in use by another process)".to_string()
        }
        Some(80) | Some(183) => return "File exists".to_string(),
        Some(112) => return "No space left on device".to_string(),
        Some(145) => return "Directory not empty".to_string(),
        Some(267) => return "Not a directory".to_string(),
        _ => {}
    }
    match err.kind() {
        ErrorKind::NotFound => "No such file or directory".to_string(),
        ErrorKind::PermissionDenied => "Permission denied".to_string(),
        ErrorKind::AlreadyExists => "File exists".to_string(),
        ErrorKind::IsADirectory => "Is a directory".to_string(),
        ErrorKind::NotADirectory => "Not a directory".to_string(),
        ErrorKind::DirectoryNotEmpty => "Directory not empty".to_string(),
        ErrorKind::BrokenPipe => "Broken pipe".to_string(),
        ErrorKind::UnexpectedEof => "Unexpected end of file".to_string(),
        _ => {
            let s = err.to_string();
            // Drop the trailing " (os error N)" Rust appends to OS errors.
            match s.rfind(" (os error ") {
                Some(idx) if s.ends_with(')') => s[..idx].to_string(),
                _ => s,
            }
        }
    }
}

/// Collision behavior of a `posixbox` applet on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollisionPolicy {
    /// No conflicting executable in System32 and no PowerShell default alias.
    Clean,
    /// Built-in Windows tool exists in System32 or cmd.exe, but lacks Linux features.
    /// Automatically delegates to System32/cmd when Windows `/switch` syntax is detected.
    DosAutoFallback(&'static str),
    /// Does not exist in System32, but PowerShell defines a default alias (`diff`, `ps`, `kill`).
    /// Safe in `cmd.exe` and non-breaking in PowerShell; optional smart wrapper via `posixbox init powershell`.
    PowerShellAlias(&'static str),
}

/// Logical category of an applet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppletCategory {
    Text,
    Process,
    Filesystem,
    Network,
}

impl AppletCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Process => "proc",
            Self::Filesystem => "fs",
            Self::Network => "net",
        }
    }
}

/// Metadata describing a registered applet.
#[derive(Debug, Clone, Copy)]
pub struct AppletMeta {
    pub name: &'static str,
    pub category: AppletCategory,
    pub summary: &'static str,
    pub policy: CollisionPolicy,
}

/// Enable ANSI VT100 escape sequences and UTF-8 code page on attached Windows consoles.
/// Never alters redirected pipes or files.
pub fn init_console() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, SetConsoleOutputCP,
            ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        };

        // SAFETY: Standard Win32 console queries on process standard handles.
        // Failures (e.g. when redirected to a pipe or no console attached) are safely ignored.
        unsafe {
            if io::stdout().is_terminal() {
                SetConsoleOutputCP(65001);
                let h = GetStdHandle(STD_OUTPUT_HANDLE);
                let mut mode: u32 = 0;
                if GetConsoleMode(h, &mut mode) != 0 {
                    let _ = SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
                }
            }
            if io::stderr().is_terminal() {
                let h = GetStdHandle(STD_ERROR_HANDLE);
                let mut mode: u32 = 0;
                if GetConsoleMode(h, &mut mode) != 0 {
                    let _ = SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
                }
            }
        }
    }
}

/// Returns true if stdout is connected to an interactive terminal.
pub fn stdout_is_tty() -> bool {
    io::stdout().is_terminal()
}

/// Returns true if stdin is connected to an interactive terminal.
pub fn stdin_is_tty() -> bool {
    io::stdin().is_terminal()
}

/// Returns true if color output should be used given `--color=auto|always|never`.
pub fn should_use_color(mode: &str) -> bool {
    match mode {
        "always" => true,
        "never" => false,
        _ => stdout_is_tty() && env::var_os("NO_COLOR").is_none(),
    }
}

/// Translate common POSIX pseudo-paths (`/dev/null`) to their Windows equivalent (`NUL`).
pub fn normalize_path(path: &str) -> Cow<'_, str> {
    if path == "/dev/null" {
        Cow::Borrowed("NUL")
    } else {
        Cow::Borrowed(path)
    }
}

/// Open a file path or `-` / `/dev/stdin` / `/dev/fd/0` as a buffered reader.
/// Text-stdin adapter that drops a single leading UTF-8 BOM (EF BB BF).
/// The check is lazy (first read), so opening stdin never blocks by itself.
pub struct StripLeadingBom<R: BufRead> {
    inner: R,
    checked: bool,
}

impl<R: BufRead> StripLeadingBom<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            checked: false,
        }
    }

    fn skip_bom(&mut self) -> io::Result<()> {
        if !self.checked {
            self.checked = true;
            let buf = self.inner.fill_buf()?;
            if buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
                self.inner.consume(3);
            }
        }
        Ok(())
    }
}

impl<R: BufRead> io::Read for StripLeadingBom<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.skip_bom()?;
        self.inner.read(out)
    }
}

impl<R: BufRead> BufRead for StripLeadingBom<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.skip_bom()?;
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        self.inner.consume(amt);
    }
}

pub fn open_input(path: &str) -> Result<Box<dyn BufRead>> {
    if path == "-" || path == "/dev/stdin" || path == "/dev/fd/0" {
        // Windows PowerShell 5.1 prepends a UTF-8 BOM when piping into native programs
        // while the console code page is UTF-8; text applets must not see it.
        Ok(Box::new(StripLeadingBom::new(BufReader::new(io::stdin()))))
    } else {
        let norm = normalize_path(path);
        let f = File::open(norm.as_ref()).with_context(|| path.to_string())?;
        Ok(Box::new(BufReader::new(f)))
    }
}

/// Expand Windows glob patterns (`*`, `?`) for file arguments when invoked from `cmd.exe`
/// (which does not expand wildcards itself). Preserves literal arguments if they already exist
/// or if no files match the pattern.
pub fn expand_file_args(paths: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        if p == "-" || (!p.contains('*') && !p.contains('?')) || Path::new(p).exists() {
            out.push(p.clone());
            continue;
        }
        match glob::glob(p) {
            Ok(entries) => {
                let mut matched = Vec::new();
                for entry in entries.flatten() {
                    matched.push(entry.to_string_lossy().into_owned());
                }
                if matched.is_empty() {
                    out.push(p.clone());
                } else {
                    matched.sort();
                    out.extend(matched);
                }
            }
            Err(_) => out.push(p.clone()),
        }
    }
    out
}

/// Check if an argument looks like a Windows DOS `/switch` (e.g. `/t`, `/F`, `/A`, `/?`).
/// Paths like `/dev/null` or `/foo/bar` are NOT treated as DOS switches.
pub fn is_dos_switch(arg: &str) -> bool {
    if !arg.starts_with('/') || arg.len() < 2 {
        return false;
    }
    let rest = &arg[1..];
    // `/dev/null` or Unix-like multi-segment path has another `/`
    if rest.contains('/') {
        return false;
    }
    // Single char (`/?`, `/F`, `/A`, `/t`) or known word switches (`/nobreak`)
    rest.len() == 1 || rest.eq_ignore_ascii_case("nobreak")
}

/// Resolve the path to an executable inside `%SystemRoot%\System32`.
pub fn system32_path(name: &str) -> PathBuf {
    let root = env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join(name)
}

/// Execute a native Windows binary from `System32` inheriting stdio and returning its exit code.
pub fn run_system32_fallback(exe_name: &str, args: &[String]) -> AppResult {
    let exe = system32_path(exe_name);
    let status = Command::new(&exe)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .with_context(|| format!("failed to delegate to {}", exe.display()))?;
    Ok(status.code().unwrap_or(1))
}

/// Execute a built-in `cmd.exe` command inheriting stdio and returning its exit code.
pub fn run_cmd_builtin_fallback(builtin: &str, args: &[String]) -> AppResult {
    let comspec = env::var_os("COMSPEC").unwrap_or_else(|| system32_path("cmd.exe").into());
    let mut cmd = Command::new(&comspec);
    cmd.arg("/C").arg(builtin).args(args);
    let status = cmd
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .with_context(|| format!("failed to delegate to cmd builtin '{builtin}'"))?;
    Ok(status.code().unwrap_or(1))
}

/// Parse a POSIX/GNU byte size such as `512`, `4K`, `10M`, `1G`, `2KiB`, `10MB`, `1b` (512), `c` (1), `w` (2).
pub fn parse_size(raw: &str) -> Result<u64> {
    let s = raw.trim();
    if s.is_empty() {
        bail!("empty size value");
    }
    let idx = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (num_str, suffix) = s.split_at(idx);
    if num_str.is_empty() {
        bail!("invalid size '{raw}'");
    }
    let base: u64 = num_str
        .parse()
        .with_context(|| format!("invalid integer in size '{raw}'"))?;
    let mult: u64 = match suffix {
        "" | "c" | "B" => 1,
        "w" => 2,
        "b" => 512,
        "kB" | "KB" => 1_000,
        "K" | "k" | "KiB" | "kiB" => 1024,
        "MB" => 1_000_000,
        "M" | "m" | "MiB" => 1024 * 1024,
        "GB" => 1_000_000_000,
        "G" | "g" | "GiB" => 1024 * 1024 * 1024,
        "TB" => 1_000_000_000_000,
        "T" | "t" | "TiB" => 1024_u64.pow(4),
        _ => bail!("unknown size suffix '{suffix}' in '{raw}'"),
    };
    base.checked_mul(mult)
        .with_context(|| format!("size overflow for '{raw}'"))
}

/// Parse a POSIX/GNU duration string such as `5`, `0.5s`, `250ms`, `2m`, `1h`, `1d`.
pub fn parse_duration(raw: &str) -> Result<Duration> {
    let s = raw.trim();
    if s.is_empty() {
        bail!("empty duration value");
    }
    let idx = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let (num_str, suffix) = s.split_at(idx);
    let value: f64 = num_str
        .parse()
        .with_context(|| format!("invalid duration '{raw}'"))?;
    if !value.is_finite() || value < 0.0 {
        bail!("duration must be non-negative: '{raw}'");
    }
    let secs = match suffix {
        "" | "s" => value,
        "ms" => value / 1000.0,
        "m" => value * 60.0,
        "h" => value * 3600.0,
        "d" => value * 86400.0,
        _ => bail!("unknown duration suffix '{suffix}' in '{raw}'"),
    };
    Ok(Duration::from_secs_f64(secs))
}

/// Format byte count in compact human-readable form (binary IEC `Ki`/`Mi`/`Gi` or SI `K`/`M`/`G`).
pub fn format_bytes_human(bytes: u64, binary: bool) -> String {
    let base: f64 = if binary { 1024.0 } else { 1000.0 };
    let units: &[&str] = if binary {
        &["B", "Ki", "Mi", "Gi", "Ti", "Pi"]
    } else {
        &["B", "K", "M", "G", "T", "P"]
    };
    if bytes < base as u64 {
        return format!("{bytes}B");
    }
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= base && idx + 1 < units.len() {
        val /= base;
        idx += 1;
    }
    if val >= 100.0 {
        format!("{val:.0}{}", units[idx])
    } else if val >= 10.0 {
        format!("{val:.1}{}", units[idx])
    } else {
        format!("{val:.2}{}", units[idx])
    }
}

/// Resolves a command name the way POSIX `execvp` does: a bare name is looked up
/// in `PATH` order (with `PATHEXT`); anything containing a path separator is used
/// as given. Windows' own `CreateProcess` search (used by `std::process::Command`)
/// checks System32 *before* `PATH`, so `timeout 5 bash` would otherwise run the WSL
/// launcher `System32\bash.exe`, and `timeout 5 find` the DOS `find.exe`, even when
/// the user's `PATH` puts other tools first. Falls back to the bare name.
pub fn resolve_command(name: &str) -> std::ffi::OsString {
    if name.contains(['/', '\\', ':']) {
        return name.into();
    }
    match find_in_path(name).into_iter().next() {
        Some(p) => p.into_os_string(),
        None => name.into(),
    }
}

/// Search `PATH` for executables matching `name` (using `PATHEXT` on Windows).
pub fn find_in_path(name: &str) -> Vec<PathBuf> {
    let mut results = Vec::new();
    let path_var = match env::var_os("PATH") {
        Some(v) => v,
        None => return results,
    };
    let pathext_var = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    let exts: Vec<String> = pathext_var
        .split(';')
        .filter(|e| !e.is_empty())
        .map(|e| e.to_ascii_lowercase())
        .collect();

    let name_has_ext = Path::new(name).extension().is_some();

    for dir in env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if name_has_ext {
            let candidate = dir.join(name);
            if candidate.is_file() {
                results.push(candidate);
            }
        } else {
            // Check exact file (e.g. extensionless script) then PATHEXT extensions
            for ext in &exts {
                let candidate = dir.join(format!("{name}{ext}"));
                if candidate.is_file() {
                    results.push(candidate);
                }
            }
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes_correctly() {
        assert_eq!(parse_size("512").unwrap(), 512);
        assert_eq!(parse_size("1b").unwrap(), 512);
        assert_eq!(parse_size("4K").unwrap(), 4096);
        assert_eq!(parse_size("4kB").unwrap(), 4000);
        assert_eq!(parse_size("2M").unwrap(), 2 * 1024 * 1024);
        assert_eq!(parse_size("1G").unwrap(), 1024 * 1024 * 1024);
        assert!(parse_size("abc").is_err());
    }

    #[test]
    fn parses_durations_correctly() {
        assert_eq!(parse_duration("5").unwrap(), Duration::from_secs(5));
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("1.5s").unwrap(), Duration::from_millis(1500));
        assert_eq!(parse_duration("2m").unwrap(), Duration::from_secs(120));
        assert!(parse_duration("-1s").is_err());
    }

    #[test]
    fn detects_dos_switches_accurately() {
        assert!(is_dos_switch("/t"));
        assert!(is_dos_switch("/F"));
        assert!(is_dos_switch("/A"));
        assert!(is_dos_switch("/?"));
        assert!(is_dos_switch("/nobreak"));
        assert!(!is_dos_switch("/dev/null"));
        assert!(!is_dos_switch("-L"));
        assert!(!is_dos_switch("/usr/bin"));
    }

    #[test]
    fn formats_human_bytes() {
        assert_eq!(format_bytes_human(512, true), "512B");
        assert_eq!(format_bytes_human(1024, true), "1.00Ki");
        assert_eq!(format_bytes_human(1536, true), "1.50Ki");
        assert_eq!(format_bytes_human(1_500_000, false), "1.50M");
    }

    #[test]
    fn expands_globs_safely() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        File::create(&a).unwrap();
        File::create(&b).unwrap();

        let pat = dir.path().join("*.txt").to_string_lossy().into_owned();
        let expanded = expand_file_args(&[pat, "-".to_string()]);
        assert_eq!(expanded.len(), 3);
        assert!(expanded[0].ends_with("a.txt"));
        assert!(expanded[1].ends_with("b.txt"));
        assert_eq!(expanded[2], "-");
    }

    #[test]
    fn formats_applet_error_without_duplicate_prefix() {
        let e1 = anyhow::anyhow!("unrecognized option '-z'");
        assert_eq!(
            format_applet_error("sed", &e1),
            "sed: unrecognized option '-z'"
        );
        let e2 = anyhow::anyhow!("sed: unsupported command 'Q'");
        assert_eq!(
            format_applet_error("sed", &e2),
            "sed: unsupported command 'Q'"
        );
        let e3 = anyhow::anyhow!("awk: awk: syntax error");
        assert_eq!(format_applet_error("awk", &e3), "awk: syntax error");
    }

    #[test]
    fn strip_leading_bom_only_once() {
        use std::io::Read;
        let data: &[u8] = b"\xEF\xBB\xBFabc\xEF\xBB\xBF";
        let mut r = StripLeadingBom::new(io::BufReader::new(data));
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"abc\xEF\xBB\xBF");

        let plain: &[u8] = b"xyz";
        let mut r = StripLeadingBom::new(io::BufReader::new(plain));
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        assert_eq!(line, "xyz");
    }
}
