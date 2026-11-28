//! `dd`, `sync`, `shred`, `chmod` (safe NTFS ACL mapping), and `time` (with Win32 GetProcessTimes).

use anyhow::{bail, Context, Result};
use posixbox_common::{
    expand_file_args, is_dos_switch, normalize_path, parse_size, run_cmd_builtin_fallback,
    AppResult,
};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr;
use std::time::Instant;

// ---------------------------------------------------------------------------
// dd (with /dev/zero, /dev/urandom, /dev/null and raw-device safety guard)
// ---------------------------------------------------------------------------

struct ZeroReader;
impl Read for ZeroReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(0);
        Ok(buf.len())
    }
}

struct RandomReader;
impl Read for RandomReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        fastrand::fill(buf);
        Ok(buf.len())
    }
}

fn is_raw_windows_device(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with(r"\\.\physicaldrive")
        || lower.starts_with(r"\\.\harddisk")
        || lower.starts_with(r"\\.\volume")
        || lower.starts_with(r"\\?\volume")
        || (lower.starts_with(r"\\.\") && lower.ends_with(':'))
}

pub fn run_dd(args: &[String]) -> AppResult {
    let mut if_path: Option<String> = None;
    let mut of_path: Option<String> = None;
    let mut ibs: usize = 512;
    let mut obs: usize = 512;
    let mut count: Option<u64> = None;
    let mut skip: u64 = 0;
    let mut seek: u64 = 0;
    let mut status_mode = "default".to_string();
    let mut notrunc = false;
    let mut conv_sync = false;
    let mut conv_ucase = false;
    let mut conv_lcase = false;
    let mut conv_fsync = false;
    let mut allow_raw_device = false;

    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: dd [OPERAND...]");
            println!(
                "  if=FILE         Read from FILE (supports /dev/zero, /dev/urandom, /dev/null)"
            );
            println!("  of=FILE         Write to FILE");
            println!("  bs=BYTES        Read and write up to BYTES bytes at a time");
            println!("  ibs=BYTES       Read up to BYTES bytes at a time (default 512)");
            println!("  obs=BYTES       Write BYTES bytes at a time (default 512)");
            println!("  count=N         Copy only N input blocks");
            println!("  skip=N          Skip N ibs-sized blocks at start of input");
            println!("  seek=N          Skip N obs-sized blocks at start of output");
            println!("  status=LEVEL    none, noxfer, or progress");
            println!("  conv=CONVS      notrunc, sync, ucase, lcase, fsync");
            println!("  --allow-raw-device  Explicitly allow writing to raw Windows disk devices");
            return Ok(0);
        }
        if arg == "--allow-raw-device" {
            allow_raw_device = true;
            continue;
        }
        let Some((k, v)) = arg.split_once('=') else {
            bail!("dd: unrecognized operand '{arg}'");
        };
        match k {
            "if" => if_path = Some(v.to_string()),
            "of" => of_path = Some(v.to_string()),
            "bs" => {
                let sz = parse_size(v)? as usize;
                ibs = sz;
                obs = sz;
            }
            "ibs" => ibs = parse_size(v)? as usize,
            "obs" => obs = parse_size(v)? as usize,
            "count" => count = Some(parse_size(v)?),
            "skip" => skip = parse_size(v)?,
            "seek" => seek = parse_size(v)?,
            "status" => status_mode = v.to_string(),
            "conv" => {
                for flag in v.split(',') {
                    match flag {
                        "notrunc" => notrunc = true,
                        "sync" => conv_sync = true,
                        "ucase" => conv_ucase = true,
                        "lcase" => conv_lcase = true,
                        "fsync" => conv_fsync = true,
                        "noerror" => {}
                        other => bail!("dd: invalid conv flag '{other}'"),
                    }
                }
            }
            other => bail!("dd: unrecognized operand '{other}'"),
        }
    }

    if ibs == 0 || obs == 0 {
        bail!("dd: block size must be > 0");
    }

    if let Some(ref of) = of_path {
        if is_raw_windows_device(of) && !allow_raw_device {
            bail!("dd: refusing to write to raw Windows device '{of}' without --allow-raw-device");
        }
    }

    let mut reader: Box<dyn Read> = match if_path.as_deref() {
        None | Some("-") => Box::new(io::stdin()),
        Some("/dev/zero") => Box::new(ZeroReader),
        Some("/dev/urandom") | Some("/dev/random") => Box::new(RandomReader),
        Some(p) => {
            let norm = normalize_path(p);
            let mut f = File::open(norm.as_ref()).with_context(|| format!("cannot open '{p}'"))?;
            if skip > 0 {
                let off = skip.saturating_mul(ibs as u64);
                if f.seek(SeekFrom::Start(off)).is_err() {
                    let mut discard = vec![0u8; ibs];
                    for _ in 0..skip {
                        let _ = f.read(&mut discard)?;
                    }
                }
            }
            Box::new(f)
        }
    };

    // For virtual readers or stdin with skip > 0
    if matches!(
        if_path.as_deref(),
        None | Some("-") | Some("/dev/zero") | Some("/dev/urandom") | Some("/dev/random")
    ) && skip > 0
    {
        let mut discard = vec![0u8; ibs];
        for _ in 0..skip {
            let n = reader.read(&mut discard)?;
            if n == 0 {
                break;
            }
        }
    }

    let mut out_file: Option<File> = None;
    let mut writer: Box<dyn Write> = match of_path.as_deref() {
        None | Some("-") => Box::new(io::stdout()),
        Some(p) => {
            let norm = normalize_path(p);
            let mut opts = OpenOptions::new();
            opts.write(true).create(true);
            if !notrunc && seek == 0 {
                opts.truncate(true);
            }
            let mut f = opts
                .open(norm.as_ref())
                .with_context(|| format!("cannot open '{p}' for writing"))?;
            if seek > 0 {
                f.seek(SeekFrom::Start(seek.saturating_mul(obs as u64)))?;
            }
            if conv_fsync {
                out_file = Some(f.try_clone()?);
            }
            Box::new(f)
        }
    };

    let start = Instant::now();
    let mut buf = vec![0u8; ibs];
    let mut full_in = 0u64;
    let mut part_in = 0u64;
    let mut full_out = 0u64;
    let mut part_out = 0u64;
    let mut total_bytes = 0u64;
    let mut blocks_done = 0u64;

    loop {
        if let Some(max_c) = count {
            if blocks_done >= max_c {
                break;
            }
        }
        let n = read_full_block(&mut reader, &mut buf)?;
        if n == 0 {
            break;
        }
        blocks_done += 1;
        if n == ibs {
            full_in += 1;
        } else {
            part_in += 1;
        }

        let write_len = if conv_sync && n < ibs {
            buf[n..ibs].fill(0);
            ibs
        } else {
            n
        };

        let slice = &mut buf[..write_len];
        if conv_ucase {
            slice.make_ascii_uppercase();
        } else if conv_lcase {
            slice.make_ascii_lowercase();
        }

        for chunk in slice.chunks(obs) {
            writer.write_all(chunk)?;
            if chunk.len() == obs {
                full_out += 1;
            } else {
                part_out += 1;
            }
        }
        total_bytes += write_len as u64;
    }

    writer.flush()?;
    if let Some(f) = out_file {
        f.sync_all()?;
    }

    let elapsed = start.elapsed().as_secs_f64().max(1e-6);
    if status_mode != "none" {
        eprintln!("{full_in}+{part_in} records in");
        eprintln!("{full_out}+{part_out} records out");
        if status_mode != "noxfer" {
            let rate = (total_bytes as f64 / elapsed) / (1024.0 * 1024.0);
            eprintln!("{total_bytes} bytes copied, {elapsed:.4} s, {rate:.1} MiB/s");
        }
    }

    Ok(0)
}

fn read_full_block(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

// ---------------------------------------------------------------------------
// sync
// ---------------------------------------------------------------------------

pub fn run_sync(args: &[String]) -> AppResult {
    let mut files = Vec::new();
    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: sync [FILE...]");
            println!("Flush file buffers to disk (via Win32 FlushFileBuffers).");
            return Ok(0);
        }
        if arg == "-d" || arg == "--data" || arg == "-f" || arg == "--file-system" {
            continue;
        }
        if arg.starts_with('-') {
            bail!("sync: unrecognized option '{arg}'");
        }
        files.push(arg.clone());
    }

    if files.is_empty() {
        // Attempt to flush current drive volume (requires elevation on Windows; handle gracefully)
        let cwd = std::env::current_dir()?;
        let drive = cwd.to_string_lossy().chars().take(2).collect::<String>();
        if drive.ends_with(':') {
            let vol_path = format!(r"\\.\{drive}");
            match OpenOptions::new().read(true).write(true).open(&vol_path) {
                Ok(f) => {
                    f.sync_all()?;
                }
                Err(_) => {
                    // Non-elevated users cannot open raw volume for write; exit cleanly with note
                    eprintln!("sync: volume-wide flush on {drive} requires Administrator; pass explicit FILE paths to flush user files.");
                }
            }
        }
        return Ok(0);
    }

    let expanded = expand_file_args(&files);
    for p in &expanded {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(p)
            .or_else(|_| File::open(p))
            .with_context(|| format!("sync: cannot open '{p}'"))?;
        f.sync_all()
            .with_context(|| format!("sync: failed to flush '{p}'"))?;
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// shred (regular files only — refuses directories & devices)
// ---------------------------------------------------------------------------

pub fn run_shred(args: &[String]) -> AppResult {
    let mut iterations: usize = 3;
    let mut zero_pass = false;
    let mut remove = false;
    let mut verbose = false;
    let mut force = false;
    let mut files = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: shred [OPTIONS] FILE...");
            println!("  -n, --iterations=N   Overwrite N times (default: 3)");
            println!("  -z, --zero           Add a final overwrite with zeros");
            println!("  -u, --remove         Truncate and remove file after overwriting");
            println!("  -f, --force          Clear read-only attribute if needed");
            println!("  -v, --verbose        Show progress");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-n" | "--iterations" => {
                    i += 1;
                    iterations = args.get(i).context("-n requires count")?.parse()?;
                }
                "-z" | "--zero" => zero_pass = true,
                "-u" | "--remove" => remove = true,
                "-v" | "--verbose" => verbose = true,
                "-f" | "--force" => force = true,
                s if s.starts_with("--iterations=") => {
                    iterations = s["--iterations=".len()..].parse()?;
                }
                s if s.starts_with("-n") && s.len() > 2 => {
                    iterations = s[2..].parse()?;
                }
                s if !s.starts_with("--") => {
                    for ch in s[1..].chars() {
                        match ch {
                            'z' => zero_pass = true,
                            'u' => remove = true,
                            'v' => verbose = true,
                            'f' => force = true,
                            _ => bail!("shred: invalid option '-{ch}'"),
                        }
                    }
                }
                other => bail!("shred: unrecognized option '{other}'"),
            }
        } else {
            files.push(arg.clone());
        }
        i += 1;
    }

    if files.is_empty() {
        bail!("shred: missing file operand");
    }

    let expanded = expand_file_args(&files);
    for p in &expanded {
        if is_raw_windows_device(p) {
            bail!("shred: refusing to shred device '{p}'");
        }
        let path = Path::new(p);
        let meta =
            fs::symlink_metadata(path).with_context(|| format!("shred: cannot stat '{p}'"))?;
        if !meta.file_type().is_file() {
            bail!("shred: '{p}' is not a regular file");
        }
        if force {
            let mut perms = meta.permissions();
            if perms.readonly() {
                // On Windows, clearing readonly only removes FILE_ATTRIBUTE_READONLY without altering ACLs.
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                fs::set_permissions(path, perms)?;
            }
        }
        let len = meta.len();
        let mut f = OpenOptions::new()
            .write(true)
            .open(path)
            .with_context(|| format!("shred: cannot open '{p}' for writing"))?;

        let total_passes = iterations + usize::from(zero_pass);
        let mut chunk = vec![0u8; 64 * 1024];

        for pass in 0..total_passes {
            let is_zero = zero_pass && pass + 1 == total_passes;
            if verbose {
                eprintln!(
                    "shred: {p}: pass {}/{} ({})...",
                    pass + 1,
                    total_passes,
                    if is_zero { "000000" } else { "random" }
                );
            }
            f.seek(SeekFrom::Start(0))?;
            let mut remaining = len;
            while remaining > 0 {
                let n = remaining.min(chunk.len() as u64) as usize;
                if is_zero {
                    chunk[..n].fill(0);
                } else {
                    fastrand::fill(&mut chunk[..n]);
                }
                f.write_all(&chunk[..n])?;
                remaining -= n as u64;
            }
            f.sync_all()?;
        }
        drop(f);

        if remove {
            fs::remove_file(path).with_context(|| format!("shred: failed to remove '{p}'"))?;
            if verbose {
                eprintln!("shred: {p}: removed");
            }
        }
    }

    Ok(0)
}

// ---------------------------------------------------------------------------
// chmod (safe NTFS ACL + ReadOnly mapping)
// ---------------------------------------------------------------------------

pub fn run_chmod(args: &[String]) -> AppResult {
    let mut recursive = false;
    let mut verbose = false;
    let mut mode_str: Option<String> = None;
    let mut files = Vec::new();

    let mut end_opts = false;
    for arg in args {
        if !end_opts && arg == "--" {
            end_opts = true;
            continue;
        }
        if !end_opts && (arg == "-h" || arg == "--help") {
            println!("Usage: chmod [OPTIONS] MODE FILE...");
            println!("  -R, --recursive    Change files and directories recursively");
            println!("  -v, --verbose      Output a diagnostic for every file processed");
            println!("\nWindows mapping:");
            println!("  - Owner write bit toggles Windows ReadOnly attribute.");
            println!(
                "  - Private modes (600, 400, 700, go-rwx) restrict NTFS DACL to current user"
            );
            println!("    (compatible with Windows OpenSSH strict key checks).");
            println!("  - Shared modes (644, 755, a+r) restore inherited NTFS permissions.");
            return Ok(0);
        }
        if !end_opts && mode_str.is_none() && (arg == "-R" || arg == "--recursive") {
            recursive = true;
        } else if !end_opts && mode_str.is_none() && (arg == "-v" || arg == "--verbose") {
            verbose = true;
        } else if mode_str.is_none() {
            mode_str = Some(arg.clone());
        } else {
            files.push(arg.clone());
        }
    }

    let mode_raw = mode_str.context("chmod: missing MODE")?;
    if files.is_empty() {
        bail!("chmod: missing FILE operand");
    }

    let spec = parse_chmod_mode(&mode_raw)?;
    if spec.special_bits {
        eprintln!(
            "chmod: note: setuid/setgid/sticky bits have no NTFS equivalent and were ignored"
        );
    }

    let expanded = expand_file_args(&files);
    for p in &expanded {
        let path = Path::new(p);
        if recursive && path.is_dir() {
            for entry in walkdir::WalkDir::new(path).into_iter().flatten() {
                apply_chmod_to_path(entry.path(), &spec, verbose)?;
            }
        } else {
            apply_chmod_to_path(path, &spec, verbose)?;
        }
    }
    Ok(0)
}

#[derive(Debug)]
struct ChmodSpec {
    readonly: Option<bool>,
    restrict_to_owner: Option<bool>, // Some(true) => owner-only DACL (600/400/700), Some(false) => restore inheritance
    owner_write_acl: bool,
    special_bits: bool,
}

fn parse_chmod_mode(raw: &str) -> Result<ChmodSpec> {
    let trimmed = raw.trim();
    if trimmed.chars().all(|c| ('0'..='7').contains(&c))
        && !trimmed.is_empty()
        && trimmed.len() <= 4
    {
        let val = u32::from_str_radix(trimmed, 8)?;
        let special_bits = (val & 0o7000) != 0;
        let owner = (val >> 6) & 7;
        let group = (val >> 3) & 7;
        let other = val & 7;
        let owner_writable = (owner & 2) != 0;
        let private = group == 0 && other == 0;
        return Ok(ChmodSpec {
            readonly: Some(!owner_writable),
            restrict_to_owner: Some(private),
            owner_write_acl: owner_writable,
            special_bits,
        });
    }

    // Symbolic mode (e.g. +x, -w, u+rw, go-rwx, a+r)
    let mut readonly: Option<bool> = None;
    let mut restrict_to_owner: Option<bool> = None;
    let mut owner_write_acl = true;
    let mut special_bits = false;

    for clause in trimmed.split(',') {
        let op_idx = clause
            .find(['+', '-', '='])
            .with_context(|| format!("chmod: invalid mode '{raw}'"))?;
        let who = &clause[..op_idx];
        let op = clause.as_bytes()[op_idx] as char;
        let perms = &clause[op_idx + 1..];

        let affects_owner = who.is_empty() || who.contains('u') || who.contains('a');
        let affects_others = who.contains('g') || who.contains('o') || who.contains('a');

        if perms.contains('s') || perms.contains('t') {
            special_bits = true;
        }
        if affects_owner {
            if perms.contains('w') {
                match op {
                    '+' | '=' => {
                        readonly = Some(false);
                        owner_write_acl = true;
                    }
                    '-' => {
                        readonly = Some(true);
                        owner_write_acl = false;
                    }
                    _ => {}
                }
            } else if op == '=' {
                readonly = Some(true);
                owner_write_acl = false;
            }
        }
        if affects_others && !affects_owner {
            if op == '-' && (perms.contains('r') || perms.contains('w') || perms.contains('x')) {
                restrict_to_owner = Some(true);
            } else if op == '+' && perms.contains('r') {
                restrict_to_owner = Some(false);
            }
        } else if who.contains('a') && op == '+' && perms.contains('r') {
            restrict_to_owner = Some(false);
        }
    }

    Ok(ChmodSpec {
        readonly,
        restrict_to_owner,
        owner_write_acl,
        special_bits,
    })
}

fn apply_chmod_to_path(path: &Path, spec: &ChmodSpec, verbose: bool) -> Result<()> {
    let meta =
        fs::metadata(path).with_context(|| format!("chmod: cannot access '{}'", path.display()))?;

    // Clear readonly first if we are about to adjust ACLs
    if spec.restrict_to_owner.is_some() && meta.permissions().readonly() {
        let mut p = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        let _ = fs::set_permissions(path, p);
    }

    if let Some(private) = spec.restrict_to_owner {
        set_ntfs_owner_dacl(path, private, spec.owner_write_acl)?;
    }

    if let Some(ro) = spec.readonly {
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_readonly(ro);
        fs::set_permissions(path, perms)
            .with_context(|| format!("chmod: failed to set attributes on '{}'", path.display()))?;
    }

    if verbose {
        println!("mode of '{}' updated", path.display());
    }
    Ok(())
}

fn set_ntfs_owner_dacl(path: &Path, private_owner_only: bool, owner_write: bool) -> Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W, SET_ACCESS, SE_FILE_OBJECT,
        TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenUser, ACL, DACL_SECURITY_INFORMATION, NO_INHERITANCE,
        PROTECTED_DACL_SECURITY_INFORMATION, TOKEN_QUERY, TOKEN_USER,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    };
    use windows_sys::Win32::Storage::FileSystem::{FILE_ALL_ACCESS, FILE_GENERIC_READ};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let wide_path: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: Standard documented Win32 Security API calls updating only the target file's DACL.
    unsafe {
        if !private_owner_only {
            // Re-enable standard parent inheritance cleanly (equivalent to 644/755 on Windows)
            let err = SetNamedSecurityInfoW(
                wide_path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            if err != ERROR_SUCCESS {
                bail!(
                    "SetNamedSecurityInfoW failed on '{}' (error {err})",
                    path.display()
                );
            }
            return Ok(());
        }

        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            bail!("failed to query current process token");
        }
        let mut needed: u32 = 0;
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        let mut buf = vec![0u8; needed as usize];
        if GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        ) == 0
        {
            CloseHandle(token);
            bail!("GetTokenInformation(TokenUser) failed");
        }
        let tu = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let user_sid = tu.User.Sid;

        let access_mask = if owner_write {
            FILE_ALL_ACCESS
        } else {
            FILE_GENERIC_READ
        };

        let mut ea: EXPLICIT_ACCESS_W = std::mem::zeroed();
        ea.grfAccessPermissions = access_mask;
        ea.grfAccessMode = SET_ACCESS;
        ea.grfInheritance = NO_INHERITANCE;
        ea.Trustee = TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: user_sid.cast(),
        };

        let mut new_dacl: *mut ACL = ptr::null_mut();
        let acl_err = SetEntriesInAclW(1, &ea, ptr::null(), &mut new_dacl);
        if acl_err != ERROR_SUCCESS {
            CloseHandle(token);
            bail!("SetEntriesInAclW failed (error {acl_err})");
        }

        let set_err = SetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_dacl,
            ptr::null_mut(),
        );

        if !new_dacl.is_null() {
            LocalFree(new_dacl.cast());
        }
        CloseHandle(token);

        if set_err != ERROR_SUCCESS {
            bail!(
                "SetNamedSecurityInfoW failed on '{}' (error {set_err})",
                path.display()
            );
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// time (wall + exact Win32 GetProcessTimes + automatic DOS fallback for `/t`)
// ---------------------------------------------------------------------------

pub fn run_time(args: &[String]) -> AppResult {
    // Only delegate if no args or the very first argument is a DOS switch (`/t`, `/?`)
    if args.is_empty() || is_dos_switch(&args[0]) {
        return run_cmd_builtin_fallback("time", args);
    }

    let mut posix = false;
    let mut pos = 0;
    while pos < args.len() {
        let arg = &args[pos];
        if arg == "--help" {
            println!("Usage: time [-p] COMMAND [ARG...]");
            println!("  -p    Use POSIX output format (real/user/sys in seconds)");
            println!("\nWindows compatibility: `time /t` auto-delegates to cmd builtin `time`.");
            return Ok(0);
        }
        if arg == "-p" {
            posix = true;
            pos += 1;
        } else if arg == "--" {
            pos += 1;
            break;
        } else {
            break;
        }
    }

    if pos >= args.len() {
        return run_cmd_builtin_fallback("time", args);
    }

    let cmd_name = &args[pos];
    let cmd_args = &args[pos + 1..];

    let start = Instant::now();
    let mut child = Command::new(posixbox_common::resolve_command(cmd_name))
        .args(cmd_args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("time: failed to execute '{cmd_name}'"))?;

    let status = child.wait()?;
    let real = start.elapsed().as_secs_f64();

    let (user_s, sys_s) = query_child_cpu_times(child.as_raw_handle());

    if posix {
        eprintln!("real {real:.2}");
        eprintln!("user {user_s:.2}");
        eprintln!("sys {sys_s:.2}");
    } else {
        eprintln!();
        eprintln!("real\t{}", fmt_bash_time(real));
        eprintln!("user\t{}", fmt_bash_time(user_s));
        eprintln!("sys\t{}", fmt_bash_time(sys_s));
    }

    Ok(status.code().unwrap_or(1))
}

fn fmt_bash_time(secs: f64) -> String {
    let mins = (secs / 60.0).floor() as u64;
    let rem = secs - (mins as f64 * 60.0);
    format!("{mins}m{rem:.3}s")
}

fn query_child_cpu_times(handle: *mut core::ffi::c_void) -> (f64, f64) {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;

    // SAFETY: `handle` is still owned by `Child` until dropped after `wait()`.
    unsafe {
        let mut c: FILETIME = std::mem::zeroed();
        let mut e: FILETIME = std::mem::zeroed();
        let mut k: FILETIME = std::mem::zeroed();
        let mut u: FILETIME = std::mem::zeroed();
        if GetProcessTimes(handle, &mut c, &mut e, &mut k, &mut u) != 0 {
            let ft = |f: FILETIME| -> f64 {
                (((f.dwHighDateTime as u64) << 32) | (f.dwLowDateTime as u64)) as f64 / 10_000_000.0
            };
            return (ft(u), ft(k));
        }
    }
    (0.0, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dd_dev_zero_and_shred_and_chmod_work_safely() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("zeros.bin");

        // dd from /dev/zero
        let code = run_dd(&[
            "if=/dev/zero".into(),
            format!("of={}", out.display()),
            "bs=1K".into(),
            "count=4".into(),
            "status=none".into(),
        ])
        .unwrap();
        assert_eq!(code, 0);
        let data = fs::read(&out).unwrap();
        assert_eq!(data.len(), 4096);
        assert!(data.iter().all(|&b| b == 0));

        // dd refuses raw device without explicit opt-in
        assert!(run_dd(&[
            "if=/dev/zero".into(),
            r"of=\\.\PhysicalDrive0".into(),
            "count=1".into(),
        ])
        .is_err());

        // chmod 600 & 444 & 644
        assert_eq!(
            run_chmod(&["600".into(), out.to_string_lossy().into()]).unwrap(),
            0
        );
        assert_eq!(
            run_chmod(&["444".into(), out.to_string_lossy().into()]).unwrap(),
            0
        );
        assert!(fs::metadata(&out).unwrap().permissions().readonly());
        assert_eq!(
            run_chmod(&["644".into(), out.to_string_lossy().into()]).unwrap(),
            0
        );
        assert!(!fs::metadata(&out).unwrap().permissions().readonly());

        // shred -n 1 -z -u
        assert_eq!(
            run_shred(&[
                "-n".into(),
                "1".into(),
                "-z".into(),
                "-u".into(),
                out.to_string_lossy().into()
            ])
            .unwrap(),
            0
        );
        assert!(!out.exists());
    }
}
