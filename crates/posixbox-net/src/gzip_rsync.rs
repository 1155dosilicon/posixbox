//! `gzip`, `gunzip`, `zcat` (via `flate2` + pure-Rust `zlib-rs`) and local `rsync`.

use anyhow::{bail, Context, Result};
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use posixbox_common::{expand_file_args, format_bytes_human, stdout_is_tty, AppResult};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;

// ---------------------------------------------------------------------------
// gzip / gunzip / zcat
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GzipInvocation {
    Gzip,
    Gunzip,
    Zcat,
}

pub fn run_gzip(args: &[String], mode: GzipInvocation) -> AppResult {
    let mut decompress = matches!(mode, GzipInvocation::Gunzip | GzipInvocation::Zcat);
    let mut to_stdout = matches!(mode, GzipInvocation::Zcat);
    let mut keep = matches!(mode, GzipInvocation::Zcat);
    let mut force = false;
    let mut test_only = false;
    let mut list_only = false;
    let mut recursive = false;
    let mut verbose = false;
    let mut quiet = false;
    let mut level: u32 = 6;
    let mut files = Vec::new();
    let mut end_opts = false;

    let tool_name = match mode {
        GzipInvocation::Gzip => "gzip",
        GzipInvocation::Gunzip => "gunzip",
        GzipInvocation::Zcat => "zcat",
    };

    for arg in args {
        if !end_opts && arg == "--" {
            end_opts = true;
            continue;
        }
        if !end_opts && (arg == "-h" || arg == "--help") {
            println!("Usage: {tool_name} [OPTIONS] [FILE...]");
            println!("  -d, --decompress  Decompress");
            println!("  -c, --stdout      Write to standard output, keep original files");
            println!("  -k, --keep        Keep input files");
            println!("  -f, --force       Force overwrite / allow binary output to terminal");
            println!("  -1 .. -9          Compression level (1=fast, 9=best, default 6)");
            println!("  -t, --test        Test compressed file integrity");
            println!("  -l, --list        List compressed file info");
            println!("  -r, --recursive   Operate recursively on directories");
            println!("  -v, --verbose     Verbose output");
            return Ok(0);
        }
        if !end_opts && arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "--decompress" | "--uncompress" => decompress = true,
                "--stdout" | "--to-stdout" => {
                    to_stdout = true;
                    keep = true;
                }
                "--keep" => keep = true,
                "--force" => force = true,
                "--test" => {
                    test_only = true;
                    decompress = true;
                }
                "--list" => list_only = true,
                "--recursive" => recursive = true,
                "--verbose" => verbose = true,
                "--quiet" => quiet = true,
                "--fast" => level = 1,
                "--best" => level = 9,
                s if !s.starts_with("--") => {
                    for ch in s[1..].chars() {
                        match ch {
                            'd' => decompress = true,
                            'c' => {
                                to_stdout = true;
                                keep = true;
                            }
                            'k' => keep = true,
                            'f' => force = true,
                            't' => {
                                test_only = true;
                                decompress = true;
                            }
                            'l' => list_only = true,
                            'r' => recursive = true,
                            'v' => verbose = true,
                            'q' => quiet = true,
                            '1'..='9' => level = (ch as u8 - b'0') as u32,
                            _ => bail!("invalid option '-{ch}'"),
                        }
                    }
                }
                other => bail!("unrecognized option '{other}'"),
            }
        } else {
            files.push(arg.clone());
        }
    }

    if files.is_empty() || (files.len() == 1 && files[0] == "-") {
        if !decompress && !force && stdout_is_tty() {
            bail!("compressed data not written to a terminal. Use -f to force compression.");
        }
        let mut stdin = io::stdin();
        let mut stdout = io::stdout();
        if test_only {
            let mut dec = MultiGzDecoder::new(stdin);
            io::copy(&mut dec, &mut io::sink()).context("corrupt compressed stream")?;
        } else if decompress {
            let mut dec = MultiGzDecoder::new(stdin);
            io::copy(&mut dec, &mut stdout).context("decompression failed")?;
            stdout.flush()?;
        } else {
            let mut enc = GzEncoder::new(stdout, Compression::new(level));
            io::copy(&mut stdin, &mut enc)?;
            enc.finish()?.flush()?;
        }
        return Ok(0);
    }

    let mut targets = Vec::new();
    for p in expand_file_args(&files) {
        let path = PathBuf::from(&p);
        if recursive && path.is_dir() {
            for e in WalkDir::new(&path).into_iter().flatten() {
                if e.file_type().is_file() {
                    targets.push(e.into_path());
                }
            }
        } else {
            targets.push(path);
        }
    }

    if list_only {
        println!(
            "{:>14} {:>14} {:>7} uncompressed_name",
            "compressed", "uncompressed", "ratio"
        );
        for path in &targets {
            let comp_len = fs::metadata(path)
                .with_context(|| format!("cannot stat '{}'", path.display()))?
                .len();
            let f = File::open(path)?;
            let mut dec = MultiGzDecoder::new(f);
            let uncomp_len = io::copy(&mut dec, &mut io::sink())?;
            let ratio = if uncomp_len == 0 {
                0.0
            } else {
                (1.0 - (comp_len as f64 / uncomp_len as f64)) * 100.0
            };
            let out_name = strip_gz_suffix(path);
            println!(
                "{comp_len:>14} {uncomp_len:>14} {ratio:>6.1}% {}",
                out_name.display()
            );
        }
        return Ok(0);
    }

    let mut exit_code: i32 = 0;

    for path in &targets {
        if test_only {
            let f = File::open(path).with_context(|| path.display().to_string())?;
            let mut dec = MultiGzDecoder::new(f);
            io::copy(&mut dec, &mut io::sink())
                .with_context(|| format!("'{}': corrupt data", path.display()))?;
            if verbose {
                eprintln!("{}:\t OK", path.display());
            }
            continue;
        }

        if decompress {
            let mut f = File::open(path).with_context(|| path.display().to_string())?;
            let mut dec = MultiGzDecoder::new(&mut f);
            if to_stdout {
                let mut stdout = io::stdout();
                io::copy(&mut dec, &mut stdout)?;
                stdout.flush()?;
            } else {
                let out_path = strip_gz_suffix(path);
                if out_path == *path {
                    if !quiet {
                        eprintln!("{tool_name}: {}: unknown suffix -- ignored", path.display());
                    }
                    exit_code = exit_code.max(2);
                    continue;
                }
                if out_path.exists() && !force {
                    if !quiet {
                        eprintln!(
                            "{tool_name}: {} already exists;\tnot overwritten",
                            out_path.display()
                        );
                    }
                    exit_code = exit_code.max(2);
                    continue;
                }
                let mut out = File::create(&out_path)?;
                if let Err(err) = io::copy(&mut dec, &mut out) {
                    drop(out);
                    let _ = fs::remove_file(&out_path);
                    return Err(err)
                        .with_context(|| format!("decompression failed for '{}'", path.display()));
                }
                out.flush()?;
                drop(out);
                drop(f);
                if !keep {
                    fs::remove_file(path)?;
                }
                if verbose {
                    eprintln!("{} -> {}", path.display(), out_path.display());
                }
            }
        } else {
            let mut f = File::open(path).with_context(|| path.display().to_string())?;
            if to_stdout {
                if !force && stdout_is_tty() {
                    bail!("compressed data not written to a terminal. Use -f to force.");
                }
                let mut enc = GzEncoder::new(io::stdout(), Compression::new(level));
                io::copy(&mut f, &mut enc)?;
                enc.finish()?.flush()?;
            } else {
                let out_path = PathBuf::from(format!("{}.gz", path.display()));
                if out_path.exists() && !force {
                    if !quiet {
                        eprintln!(
                            "{tool_name}: {} already exists;\tnot overwritten",
                            out_path.display()
                        );
                    }
                    exit_code = exit_code.max(2);
                    continue;
                }
                let out = File::create(&out_path)?;
                let mut enc = GzEncoder::new(out, Compression::new(level));
                io::copy(&mut f, &mut enc)?;
                let mut out = enc.finish()?;
                out.flush()?;
                drop(out);
                drop(f);
                if !keep {
                    fs::remove_file(path)?;
                }
                if verbose {
                    eprintln!("{} -> {}", path.display(), out_path.display());
                }
            }
        }
    }

    Ok(exit_code)
}

fn strip_gz_suffix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(base) = s.strip_suffix(".gz") {
        PathBuf::from(base)
    } else if let Some(base) = s.strip_suffix(".tgz") {
        PathBuf::from(format!("{base}.tar"))
    } else if let Some(base) = s.strip_suffix(".GZ") {
        PathBuf::from(base)
    } else {
        path.to_path_buf()
    }
}

// ---------------------------------------------------------------------------
// rsync (fast incremental local synchronization)
// ---------------------------------------------------------------------------

struct RsyncOpts {
    recursive: bool,
    preserve_times: bool,
    verbose: bool,
    dry_run: bool,
    delete: bool,
    update_only: bool,
    checksum: bool,
    human: bool,
    quiet: bool,
    excludes: Vec<glob::Pattern>,
}

struct RsyncStats {
    copied_files: u64,
    skipped_files: u64,
    deleted_entries: u64,
    bytes_transferred: u64,
}

pub fn run_rsync(args: &[String]) -> AppResult {
    let mut opts = RsyncOpts {
        recursive: false,
        preserve_times: false,
        verbose: false,
        dry_run: false,
        delete: false,
        update_only: false,
        checksum: false,
        human: false,
        quiet: false,
        excludes: Vec::new(),
    };
    let mut paths = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--help" {
            println!("Usage: rsync [OPTIONS] SRC... DEST");
            println!("  -a, --archive     Archive mode (recursive + preserve timestamps)");
            println!("  -r, --recursive   Recurse into directories");
            println!("  -t, --times       Preserve modification times");
            println!("  -v, --verbose     Increase verbosity");
            println!("  -n, --dry-run     Perform a trial run with no changes made");
            println!("  --delete          Delete extraneous files from destination directories");
            println!("  -u, --update      Skip files that are newer on the destination");
            println!("  -c, --checksum    Skip based on full byte comparison, not mod-time & size");
            println!("  --exclude=PAT     Exclude files matching glob PAT");
            println!("  -h                Output numbers in human-readable format");
            println!("  -q, --quiet       Suppress non-error messages");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "--archive" => {
                    opts.recursive = true;
                    opts.preserve_times = true;
                }
                "--recursive" => opts.recursive = true,
                "--times" => opts.preserve_times = true,
                "--verbose" => opts.verbose = true,
                "--dry-run" => opts.dry_run = true,
                "--delete" => opts.delete = true,
                "--update" => opts.update_only = true,
                "--checksum" => opts.checksum = true,
                "--progress" => opts.verbose = true,
                "--human-readable" => opts.human = true,
                "--quiet" => opts.quiet = true,
                "--exclude" => {
                    i += 1;
                    let pat = args.get(i).context("--exclude requires a pattern")?;
                    opts.excludes.push(glob::Pattern::new(pat)?);
                }
                s if s.starts_with("--exclude=") => {
                    let pat = &s["--exclude=".len()..];
                    opts.excludes.push(glob::Pattern::new(pat)?);
                }
                s if !s.starts_with("--") => {
                    for ch in s[1..].chars() {
                        match ch {
                            'a' => {
                                opts.recursive = true;
                                opts.preserve_times = true;
                            }
                            'r' => opts.recursive = true,
                            't' => opts.preserve_times = true,
                            'v' => opts.verbose = true,
                            'n' => opts.dry_run = true,
                            'u' => opts.update_only = true,
                            'c' => opts.checksum = true,
                            'h' => opts.human = true,
                            'q' => opts.quiet = true,
                            'z' | 'p' | 'l' | 'P' => {
                                if ch == 'P' {
                                    opts.verbose = true;
                                }
                            }
                            _ => bail!("rsync: invalid option '-{ch}'"),
                        }
                    }
                }
                other => bail!("rsync: unrecognized option '{other}'"),
            }
        } else {
            paths.push(arg.clone());
        }
        i += 1;
    }

    if paths.len() < 2 {
        bail!("rsync: specify at least one SRC and DEST");
    }

    let dest_str = paths.pop().unwrap();
    let dest_root = PathBuf::from(&dest_str);
    let mut stats = RsyncStats {
        copied_files: 0,
        skipped_files: 0,
        deleted_entries: 0,
        bytes_transferred: 0,
    };

    for src_raw in &paths {
        let trailing_slash = src_raw.ends_with('/') || src_raw.ends_with('\\');
        let src_path = Path::new(src_raw);
        if !src_path.exists() {
            bail!("rsync: source '{src_raw}' does not exist");
        }
        if src_path.is_dir() {
            if !opts.recursive {
                if !opts.quiet {
                    eprintln!("rsync: skipping directory '{src_raw}' (use -r or -a)");
                }
                continue;
            }
            let target_dir = if trailing_slash {
                dest_root.clone()
            } else {
                let leaf = src_path
                    .file_name()
                    .context("cannot determine source directory name")?;
                dest_root.join(leaf)
            };
            sync_dir(src_path, &target_dir, &opts, &mut stats)?;
        } else {
            let target_file =
                if dest_root.is_dir() || dest_str.ends_with('/') || dest_str.ends_with('\\') {
                    let name = src_path.file_name().context("missing file name")?;
                    dest_root.join(name)
                } else {
                    dest_root.clone()
                };
            sync_file(src_path, &target_file, &opts, &mut stats)?;
        }
    }

    if opts.verbose && !opts.quiet {
        let bytes_s = if opts.human {
            format_bytes_human(stats.bytes_transferred, true)
        } else {
            format!("{} bytes", stats.bytes_transferred)
        };
        println!(
            "\nsent {bytes_s}  ({} copied, {} skipped, {} deleted){}",
            stats.copied_files,
            stats.skipped_files,
            stats.deleted_entries,
            if opts.dry_run { " [DRY RUN]" } else { "" }
        );
    }

    Ok(0)
}

fn is_excluded(rel: &Path, name: &str, excludes: &[glob::Pattern]) -> bool {
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    excludes
        .iter()
        .any(|p| p.matches(name) || p.matches(&rel_str))
}

fn sync_dir(
    src_root: &Path,
    dst_root: &Path,
    opts: &RsyncOpts,
    stats: &mut RsyncStats,
) -> Result<()> {
    if !dst_root.exists() && !opts.dry_run {
        fs::create_dir_all(dst_root)?;
    }

    let mut seen_rel: HashSet<PathBuf> = HashSet::new();

    for entry in WalkDir::new(src_root).into_iter() {
        let entry = entry?;
        let path = entry.path();
        if path == src_root {
            continue;
        }
        let rel = path.strip_prefix(src_root)?.to_path_buf();
        let name = entry.file_name().to_string_lossy();
        if is_excluded(&rel, &name, &opts.excludes) {
            continue;
        }
        // Check parent components against exclude patterns too
        if rel
            .ancestors()
            .filter_map(|a| a.file_name())
            .any(|c| is_excluded(&rel, &c.to_string_lossy(), &opts.excludes))
        {
            continue;
        }

        let dst_path = dst_root.join(&rel);
        seen_rel.insert(rel.clone());

        if entry.file_type().is_dir() {
            if !dst_path.exists() {
                if opts.verbose && !opts.quiet {
                    println!("{}/", rel.display());
                }
                if !opts.dry_run {
                    fs::create_dir_all(&dst_path)?;
                }
            }
        } else if entry.file_type().is_file() {
            sync_file(path, &dst_path, opts, stats)?;
        }
    }

    if opts.delete && dst_root.exists() {
        let mut to_delete = Vec::new();
        for entry in WalkDir::new(dst_root)
            .contents_first(true)
            .into_iter()
            .flatten()
        {
            let p = entry.path();
            if p == dst_root {
                continue;
            }
            if let Ok(rel) = p.strip_prefix(dst_root) {
                if !seen_rel.contains(rel) {
                    to_delete.push((
                        p.to_path_buf(),
                        rel.to_path_buf(),
                        entry.file_type().is_dir(),
                    ));
                }
            }
        }
        for (abs, rel, is_dir) in to_delete {
            if opts.verbose && !opts.quiet {
                println!("deleting {}", rel.display());
            }
            stats.deleted_entries += 1;
            if !opts.dry_run {
                if is_dir {
                    let _ = fs::remove_dir_all(&abs);
                } else {
                    let _ = fs::remove_file(&abs);
                }
            }
        }
    }

    Ok(())
}

fn mtime_secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn sync_file(src: &Path, dst: &Path, opts: &RsyncOpts, stats: &mut RsyncStats) -> Result<()> {
    if dst.exists() && same_file::is_same_file(src, dst).unwrap_or(false) {
        stats.skipped_files += 1;
        return Ok(());
    }

    let src_meta = fs::metadata(src).with_context(|| format!("cannot stat '{}'", src.display()))?;
    let src_mtime = src_meta.modified().ok();

    if dst.exists() {
        if let Ok(dst_meta) = fs::metadata(dst) {
            let dst_mtime = dst_meta.modified().ok();
            if opts.update_only {
                if let (Some(sm), Some(dm)) = (src_mtime, dst_mtime) {
                    if dm > sm {
                        stats.skipped_files += 1;
                        return Ok(());
                    }
                }
            }
            let same = if opts.checksum {
                src_meta.len() == dst_meta.len() && files_equal(src, dst)?
            } else {
                src_meta.len() == dst_meta.len()
                    && src_mtime.map(mtime_secs) == dst_mtime.map(mtime_secs)
            };
            if same {
                stats.skipped_files += 1;
                return Ok(());
            }
        }
    }

    if opts.verbose && !opts.quiet {
        println!("{}", src.display());
    }
    stats.copied_files += 1;
    stats.bytes_transferred += src_meta.len();

    if !opts.dry_run {
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::copy(src, dst).with_context(|| {
            format!("failed to copy '{}' -> '{}'", src.display(), dst.display())
        })?;
        if opts.preserve_times {
            if let Some(sm) = src_mtime {
                if let Ok(f) = OpenOptions::new().write(true).open(dst) {
                    let _ = f.set_modified(sm);
                }
            }
        }
    }

    Ok(())
}

fn files_equal(a: &Path, b: &Path) -> Result<bool> {
    let mut fa = File::open(a)?;
    let mut fb = File::open(b)?;
    let mut ba = [0u8; 32 * 1024];
    let mut bb = [0u8; 32 * 1024];
    loop {
        let na = fa.read(&mut ba)?;
        let nb = fb.read(&mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_and_gunzip_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let orig = dir.path().join("sample.txt");
        let payload = "posixbox gzip test payload\n".repeat(100);
        fs::write(&orig, &payload).unwrap();

        run_gzip(&[orig.to_string_lossy().into()], GzipInvocation::Gzip).unwrap();
        let gz = dir.path().join("sample.txt.gz");
        assert!(gz.exists());
        assert!(!orig.exists());

        run_gzip(
            &["-t".into(), gz.to_string_lossy().into()],
            GzipInvocation::Gzip,
        )
        .unwrap();
        run_gzip(&[gz.to_string_lossy().into()], GzipInvocation::Gunzip).unwrap();
        assert!(orig.exists());
        assert!(!gz.exists());
        assert_eq!(fs::read_to_string(&orig).unwrap(), payload);

        // -k keeps original; existing destination without -f returns exit code 2
        let rc_k = run_gzip(
            &["-k".into(), orig.to_string_lossy().into()],
            GzipInvocation::Gzip,
        )
        .unwrap();
        assert_eq!(rc_k, 0);
        assert!(orig.exists() && gz.exists());

        let rc_exists = run_gzip(&[orig.to_string_lossy().into()], GzipInvocation::Gzip).unwrap();
        assert_eq!(rc_exists, 2);
        assert!(orig.exists() && gz.exists());

        // -f overwrites destination and removes source
        let rc_force = run_gzip(
            &["-f".into(), orig.to_string_lossy().into()],
            GzipInvocation::Gzip,
        )
        .unwrap();
        assert_eq!(rc_force, 0);
        assert!(!orig.exists() && gz.exists());

        // gzip -d removes .gz
        let rc_d = run_gzip(
            &["-d".into(), gz.to_string_lossy().into()],
            GzipInvocation::Gzip,
        )
        .unwrap();
        assert_eq!(rc_d, 0);
        assert!(orig.exists() && !gz.exists());
    }

    #[test]
    fn rsync_copies_excludes_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("keep.txt"), "hello").unwrap();
        fs::write(src.join("ignore.log"), "skipme").unwrap();
        fs::write(dst.join("stale.txt"), "old").unwrap();

        let src_arg = format!("{}/", src.display());
        run_rsync(&[
            "-a".into(),
            "--delete".into(),
            "--exclude=*.log".into(),
            src_arg,
            dst.to_string_lossy().into(),
        ])
        .unwrap();

        assert_eq!(fs::read_to_string(dst.join("keep.txt")).unwrap(), "hello");
        assert!(!dst.join("ignore.log").exists());
        assert!(!dst.join("stale.txt").exists());
    }
}
