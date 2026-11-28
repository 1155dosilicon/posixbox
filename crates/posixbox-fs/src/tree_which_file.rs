//! `tree` (with automatic DOS `/F /A` fallback), `which`, and `file` (magic-bytes classifier).

use anyhow::{bail, Context, Result};
use posixbox_common::{
    expand_file_args, find_in_path, format_bytes_human, is_dos_switch, run_system32_fallback,
    should_use_color, AppResult,
};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// tree
// ---------------------------------------------------------------------------

struct TreeOpts {
    max_depth: Option<usize>,
    show_all: bool,
    dirs_only: bool,
    full_path: bool,
    human_size: bool,
    byte_size: bool,
    dirs_first: bool,
    no_report: bool,
    ascii: bool,
    color: bool,
    include: Option<glob::Pattern>,
    exclude: Option<glob::Pattern>,
}

pub fn run_tree(args: &[String]) -> AppResult {
    // Auto-delegate Windows DOS switches (`/F`, `/A`, `/?`) to System32\tree.com
    if args.iter().any(|a| is_dos_switch(a)) {
        return run_system32_fallback("tree.com", args);
    }

    let mut max_depth: Option<usize> = None;
    let mut show_all = false;
    let mut dirs_only = false;
    let mut full_path = false;
    let mut human_size = false;
    let mut byte_size = false;
    let mut dirs_first = false;
    let mut no_report = false;
    let mut ascii = false;
    let mut color_mode = "auto".to_string();
    let mut include: Option<glob::Pattern> = None;
    let mut exclude: Option<glob::Pattern> = None;
    let mut roots: Vec<PathBuf> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--help" {
            println!("Usage: tree [OPTIONS] [DIR...]");
            println!("  -a               Show hidden files (starting with '.')");
            println!("  -d               List directories only");
            println!("  -f               Print full path prefix for each file");
            println!("  -L LEVEL         Descend only LEVEL directories deep");
            println!("  -s               Print size in bytes");
            println!("  -h               Print size in human-readable format");
            println!("  -P PATTERN       List only files matching glob PATTERN");
            println!("  -I PATTERN       Do not list entries matching glob PATTERN");
            println!("  --dirsfirst      List directories before files");
            println!("  --noreport       Omit file and directory count summary");
            println!("  -A, --ascii      Use ASCII line graphics");
            println!("  -C / -n          Force colorize on / off");
            println!("\nWindows compatibility: DOS switches (/F, /A) auto-delegate to System32\\tree.com.");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-L" => {
                    i += 1;
                    max_depth = Some(args.get(i).context("-L requires a level")?.parse()?);
                }
                "-P" => {
                    i += 1;
                    let p = args.get(i).context("-P requires a pattern")?;
                    include = Some(glob::Pattern::new(p).context("invalid -P glob")?);
                }
                "-I" => {
                    i += 1;
                    let p = args.get(i).context("-I requires a pattern")?;
                    exclude = Some(glob::Pattern::new(p).context("invalid -I glob")?);
                }
                "--dirsfirst" => dirs_first = true,
                "--noreport" => no_report = true,
                "--ascii" => ascii = true,
                _ if arg.starts_with("-L") && arg.len() > 2 => {
                    max_depth = Some(arg[2..].parse()?);
                }
                _ if !arg.starts_with("--") => {
                    for ch in arg[1..].chars() {
                        match ch {
                            'a' => show_all = true,
                            'd' => dirs_only = true,
                            'f' => full_path = true,
                            'h' => human_size = true,
                            's' => byte_size = true,
                            'A' => ascii = true,
                            'C' => color_mode = "always".to_string(),
                            'n' => color_mode = "never".to_string(),
                            _ => bail!("tree: invalid option '-{ch}'"),
                        }
                    }
                }
                _ => bail!("tree: unrecognized option '{arg}'"),
            }
        } else {
            roots.push(PathBuf::from(arg));
        }
        i += 1;
    }

    if roots.is_empty() {
        roots.push(PathBuf::from("."));
    }

    let opts = TreeOpts {
        max_depth,
        show_all,
        dirs_only,
        full_path,
        human_size,
        byte_size,
        dirs_first,
        no_report,
        ascii,
        color: should_use_color(&color_mode),
        include,
        exclude,
    };

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut dir_count = 0usize;
    let mut file_count = 0usize;

    for root in &roots {
        if opts.color {
            writeln!(out, "\x1b[1;34m{}\x1b[0m", root.display())?;
        } else {
            writeln!(out, "{}", root.display())?;
        }
        walk_tree(
            root,
            "",
            1,
            &opts,
            &mut dir_count,
            &mut file_count,
            &mut out,
        )?;
    }

    if !opts.no_report {
        writeln!(out)?;
        if opts.dirs_only {
            writeln!(
                out,
                "{dir_count} {}",
                if dir_count == 1 {
                    "directory"
                } else {
                    "directories"
                }
            )?;
        } else {
            writeln!(
                out,
                "{dir_count} {}, {file_count} {}",
                if dir_count == 1 {
                    "directory"
                } else {
                    "directories"
                },
                if file_count == 1 { "file" } else { "files" }
            )?;
        }
    }
    out.flush()?;
    Ok(0)
}

fn walk_tree(
    dir: &Path,
    prefix: &str,
    depth: usize,
    opts: &TreeOpts,
    dir_count: &mut usize,
    file_count: &mut usize,
    out: &mut dyn Write,
) -> Result<()> {
    if let Some(max_d) = opts.max_depth {
        if depth > max_d {
            return Ok(());
        }
    }

    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            writeln!(
                out,
                "{prefix}[error opening dir: {}]",
                posixbox_common::posix_io_message(&e)
            )?;
            return Ok(());
        }
    };

    let mut entries = Vec::new();
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if !opts.show_all && name.starts_with('.') {
            continue;
        }
        if let Some(ref ex) = opts.exclude {
            if ex.matches(&name) {
                continue;
            }
        }
        let meta = match fs::symlink_metadata(item.path()) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_dir = meta.is_dir();
        if opts.dirs_only && !is_dir {
            continue;
        }
        if !is_dir {
            if let Some(ref inc) = opts.include {
                if !inc.matches(&name) {
                    continue;
                }
            }
        }
        entries.push((name, item.path(), meta));
    }

    entries.sort_by(|a, b| {
        if opts.dirs_first {
            let ord = b.2.is_dir().cmp(&a.2.is_dir());
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        a.0.to_lowercase().cmp(&b.0.to_lowercase())
    });

    let total = entries.len();
    for (idx, (name, path, meta)) in entries.into_iter().enumerate() {
        let is_last = idx + 1 == total;
        let branch = if opts.ascii {
            if is_last {
                "`-- "
            } else {
                "|-- "
            }
        } else if is_last {
            "└── "
        } else {
            "├── "
        };

        let size_prefix = if opts.human_size {
            format!("[{:>6}]  ", format_bytes_human(meta.len(), true))
        } else if opts.byte_size {
            format!("[{:>10}]  ", meta.len())
        } else {
            String::new()
        };

        let display_name = if opts.full_path {
            path.to_string_lossy().into_owned()
        } else {
            name
        };

        let is_dir = meta.is_dir();
        let is_symlink = meta.file_type().is_symlink();
        if opts.color {
            let colored = if is_symlink {
                format!("\x1b[1;36m{display_name}\x1b[0m")
            } else if is_dir {
                format!("\x1b[1;34m{display_name}\x1b[0m")
            } else if display_name.ends_with(".exe")
                || display_name.ends_with(".bat")
                || display_name.ends_with(".cmd")
                || display_name.ends_with(".ps1")
            {
                format!("\x1b[1;32m{display_name}\x1b[0m")
            } else {
                display_name
            };
            writeln!(out, "{prefix}{branch}{size_prefix}{colored}")?;
        } else {
            writeln!(out, "{prefix}{branch}{size_prefix}{display_name}")?;
        }

        if is_dir && !is_symlink {
            *dir_count += 1;
            let next_prefix = if opts.ascii {
                if is_last {
                    format!("{prefix}    ")
                } else {
                    format!("{prefix}|   ")
                }
            } else if is_last {
                format!("{prefix}    ")
            } else {
                format!("{prefix}│   ")
            };
            walk_tree(
                &path,
                &next_prefix,
                depth + 1,
                opts,
                dir_count,
                file_count,
                out,
            )?;
        } else {
            *file_count += 1;
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// which
// ---------------------------------------------------------------------------

pub fn run_which(args: &[String]) -> AppResult {
    let mut show_all = false;
    let mut silent = false;
    let mut names = Vec::new();

    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: which [-a] [-s] COMMAND...");
            println!("  -a    Print all matching executables in PATH");
            println!("  -s    Silent mode (exit status only)");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" {
            for ch in arg[1..].chars() {
                match ch {
                    'a' => show_all = true,
                    's' => silent = true,
                    _ => bail!("which: invalid option '-{ch}'"),
                }
            }
        } else {
            names.push(arg.clone());
        }
    }

    if names.is_empty() {
        bail!("which: missing command operand");
    }

    let mut all_found = true;
    for name in &names {
        let hits = find_in_path(name);
        if hits.is_empty() {
            all_found = false;
            if !silent {
                eprintln!("which: no {name} in PATH");
            }
            continue;
        }
        if !silent {
            if show_all {
                for h in hits {
                    println!("{}", h.display());
                }
            } else {
                println!("{}", hits[0].display());
            }
        }
    }

    Ok(if all_found { 0 } else { 1 })
}

// ---------------------------------------------------------------------------
// file (magic bytes + encoding classifier)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct FileClass {
    description: String,
    mime_type: String,
    encoding: String,
}

pub fn run_file(args: &[String]) -> AppResult {
    let mut brief = false;
    let mut mime = false;
    let mut mime_type = false;
    let mut mime_encoding = false;
    let mut files = Vec::new();

    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: file [OPTIONS] FILE...");
            println!("  -b, --brief          Do not prepend filenames to output lines");
            println!("  -i, --mime           Output MIME type and charset");
            println!("  --mime-type          Output only the MIME type");
            println!("  --mime-encoding      Output only the MIME encoding");
            return Ok(0);
        }
        match arg.as_str() {
            "-b" | "--brief" => brief = true,
            "-i" | "--mime" => mime = true,
            "--mime-type" => mime_type = true,
            "--mime-encoding" => mime_encoding = true,
            s if s.starts_with('-') && s != "-" && !s.starts_with("--") => {
                for ch in s[1..].chars() {
                    match ch {
                        'b' => brief = true,
                        'i' => mime = true,
                        'L' => {} // follow symlinks default
                        _ => bail!("file: invalid option '-{ch}'"),
                    }
                }
            }
            _ => files.push(arg.clone()),
        }
    }

    if files.is_empty() {
        bail!("file: missing file operand");
    }

    let expanded = expand_file_args(&files);
    for path_str in &expanded {
        let cls = classify_path(Path::new(path_str));
        let val = if mime_type {
            cls.mime_type
        } else if mime_encoding {
            cls.encoding
        } else if mime {
            format!("{}; charset={}", cls.mime_type, cls.encoding)
        } else {
            cls.description
        };
        if brief {
            println!("{val}");
        } else {
            println!("{path_str}: {val}");
        }
    }

    Ok(0)
}

fn classify_path(path: &Path) -> FileClass {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            return FileClass {
                description: format!(
                    "cannot open `{}' ({})",
                    path.display(),
                    posixbox_common::posix_io_message(&e)
                ),
                mime_type: "inode/x-corrupted".into(),
                encoding: "binary".into(),
            }
        }
    };

    if meta.file_type().is_symlink() {
        let target = fs::read_link(path)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "?".into());
        return FileClass {
            description: format!("symbolic link to {target}"),
            mime_type: "inode/symlink".into(),
            encoding: "binary".into(),
        };
    }
    if meta.is_dir() {
        return FileClass {
            description: "directory".into(),
            mime_type: "inode/directory".into(),
            encoding: "binary".into(),
        };
    }
    if meta.len() == 0 {
        return FileClass {
            description: "empty".into(),
            mime_type: "inode/x-empty".into(),
            encoding: "binary".into(),
        };
    }

    let mut buf = vec![0u8; 8192];
    let n = match File::open(path).and_then(|mut f| f.read(&mut buf)) {
        Ok(n) => n,
        Err(e) => {
            return FileClass {
                description: format!("unreadable ({e})"),
                mime_type: "application/octet-stream".into(),
                encoding: "binary".into(),
            }
        }
    };
    classify_bytes(&buf[..n])
}

fn has_binary_control_byte(data: &[u8]) -> bool {
    data.iter()
        .any(|&b| b <= 0x06 || (0x0e..=0x1a).contains(&b) || (0x1c..=0x1f).contains(&b))
}

fn classify_bytes(data: &[u8]) -> FileClass {
    if data.is_empty() {
        return FileClass {
            description: "empty".into(),
            mime_type: "inode/x-empty".into(),
            encoding: "binary".into(),
        };
    }

    // PE / Windows or MS-DOS executable
    if data.starts_with(b"MZ") {
        if data.len() >= 64 {
            let pe_off = u32::from_le_bytes([data[60], data[61], data[62], data[63]]) as usize;
            if pe_off.checked_add(24).is_some_and(|end| end <= data.len())
                && &data[pe_off..pe_off + 4] == b"PE\0\0"
            {
                let machine = u16::from_le_bytes([data[pe_off + 4], data[pe_off + 5]]);
                let chars = u16::from_le_bytes([data[pe_off + 22], data[pe_off + 23]]);
                let is_dll = (chars & 0x2000) != 0;
                let (bits, arch) = match machine {
                    0x8664 => ("PE32+", "x86-64"),
                    0x014c => ("PE32", "Intel 80386"),
                    0xaa64 => ("PE32+", "Aarch64"),
                    _ => ("PE", "unknown"),
                };
                let kind = if is_dll { "DLL" } else { "executable" };
                return FileClass {
                    description: format!("{bits} {kind} ({arch}), for MS Windows"),
                    mime_type: "application/vnd.microsoft.portable-executable".into(),
                    encoding: "binary".into(),
                };
            }
        }
        if data.len() >= 4 && has_binary_control_byte(data) {
            let description = if data.len() >= 26 {
                "MS-DOS executable, MZ for MS-DOS"
            } else {
                ", MZ for MS-DOS"
            };
            return FileClass {
                description: description.into(),
                mime_type: "application/x-dosexec".into(),
                encoding: "binary".into(),
            };
        }
    }

    // ELF
    if data.starts_with(b"\x7fELF") && data.len() >= 6 {
        let bits = match data[4] {
            1 => "32-bit",
            2 => "64-bit",
            _ => "unknown-bit",
        };
        let endian = match data[5] {
            1 => "LSB",
            2 => "MSB",
            _ => "?",
        };
        return FileClass {
            description: format!("ELF {bits} {endian} executable/object"),
            mime_type: "application/x-elf".into(),
            encoding: "binary".into(),
        };
    }

    // WebAssembly
    if data.starts_with(b"\x00asm") {
        return FileClass {
            description: "WebAssembly (wasm) binary module".into(),
            mime_type: "application/wasm".into(),
            encoding: "binary".into(),
        };
    }

    // Archives & compression
    if data.starts_with(b"\x1f\x8b") {
        return FileClass {
            description: "gzip compressed data".into(),
            mime_type: "application/gzip".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"BZh") {
        return FileClass {
            description: "bzip2 compressed data".into(),
            mime_type: "application/x-bzip2".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"\xfd7zXZ\x00") {
        return FileClass {
            description: "XZ compressed data".into(),
            mime_type: "application/x-xz".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"\x28\xb5\x2f\xfd") {
        return FileClass {
            description: "Zstandard compressed data".into(),
            mime_type: "application/zstd".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return FileClass {
            description: "7-zip archive data".into(),
            mime_type: "application/x-7z-compressed".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"PK\x03\x04") || data.starts_with(b"PK\x05\x06") {
        return FileClass {
            description: "Zip archive data".into(),
            mime_type: "application/zip".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"Rar!\x1a\x07") {
        return FileClass {
            description: "RAR archive data".into(),
            mime_type: "application/vnd.rar".into(),
            encoding: "binary".into(),
        };
    }
    if data.len() > 262 && &data[257..262] == b"ustar" {
        return FileClass {
            description: "POSIX tar archive".into(),
            mime_type: "application/x-tar".into(),
            encoding: "binary".into(),
        };
    }

    // Documents & Databases
    if data.starts_with(b"%PDF-") {
        return FileClass {
            description: "PDF document".into(),
            mime_type: "application/pdf".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"SQLite format 3\0") {
        return FileClass {
            description: "SQLite 3.x database".into(),
            mime_type: "application/vnd.sqlite3".into(),
            encoding: "binary".into(),
        };
    }

    // Images & Media
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return FileClass {
            description: "PNG image data".into(),
            mime_type: "image/png".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return FileClass {
            description: "JPEG image data".into(),
            mime_type: "image/jpeg".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return FileClass {
            description: "GIF image data".into(),
            mime_type: "image/gif".into(),
            encoding: "binary".into(),
        };
    }
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return FileClass {
            description: "RIFF (little-endian) data, Web/P image".into(),
            mime_type: "image/webp".into(),
            encoding: "binary".into(),
        };
    }
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WAVE" {
        return FileClass {
            description: "RIFF (little-endian) data, WAVE audio".into(),
            mime_type: "audio/wav".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"BM") && data.len() >= 14 {
        return FileClass {
            description: "PC bitmap (BMP)".into(),
            mime_type: "image/bmp".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"fLaC") {
        return FileClass {
            description: "FLAC audio bitstream data".into(),
            mime_type: "audio/flac".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"OggS") {
        return FileClass {
            description: "Ogg data".into(),
            mime_type: "application/ogg".into(),
            encoding: "binary".into(),
        };
    }
    if data.starts_with(b"ID3") || (data.len() >= 2 && data[0] == 0xff && (data[1] & 0xe0) == 0xe0)
    {
        return FileClass {
            description: "Audio file with ID3 / MPEG ADTS".into(),
            mime_type: "audio/mpeg".into(),
            encoding: "binary".into(),
        };
    }
    if data.len() >= 12 && &data[4..8] == b"ftyp" {
        return FileClass {
            description: "ISO Media, MP4/MOV video".into(),
            mime_type: "video/mp4".into(),
            encoding: "binary".into(),
        };
    }

    // BOM-marked UTF-16
    if data.starts_with(&[0xff, 0xfe]) {
        return FileClass {
            description: "Unicode text, UTF-16, little-endian".into(),
            mime_type: "text/plain".into(),
            encoding: "utf-16le".into(),
        };
    }
    if data.starts_with(&[0xfe, 0xff]) {
        return FileClass {
            description: "Unicode text, UTF-16, big-endian".into(),
            mime_type: "text/plain".into(),
            encoding: "utf-16be".into(),
        };
    }

    // Check text vs binary
    if !has_binary_control_byte(data) {
        let (has_bom, body) = if let Some(rest) = data.strip_prefix(&[0xef, 0xbb, 0xbf]) {
            (true, rest)
        } else {
            (false, data)
        };
        if let Ok(text) = std::str::from_utf8(body) {
            let trimmed = text.trim_start();
            let is_ascii = body.iter().all(|&b| b < 0x80);
            let enc = if is_ascii && !has_bom {
                "us-ascii"
            } else {
                "utf-8"
            };
            let crlf = text.contains("\r\n");
            let eol_note = if crlf {
                ", with CRLF line terminators"
            } else if !text.contains('\n') && !text.contains('\r') {
                ", with no line terminators"
            } else {
                ""
            };

            if let Some(first_line) = trimmed.lines().next() {
                if let Some(shebang) = first_line.strip_prefix("#!") {
                    return FileClass {
                        description: format!(
                            "{} script, {} text executable{eol_note}",
                            shebang.trim(),
                            if is_ascii { "ASCII" } else { "UTF-8 Unicode" }
                        ),
                        mime_type: "text/x-shellscript".into(),
                        encoding: enc.into(),
                    };
                }
            }
            if trimmed.starts_with("<?xml") {
                return FileClass {
                    description: format!("XML document{eol_note}"),
                    mime_type: "text/xml".into(),
                    encoding: enc.into(),
                };
            }
            if trimmed.to_ascii_lowercase().starts_with("<!doctype html")
                || trimmed.to_ascii_lowercase().starts_with("<html")
            {
                return FileClass {
                    description: format!("HTML document{eol_note}"),
                    mime_type: "text/html".into(),
                    encoding: enc.into(),
                };
            }
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && (trimmed.contains(':') || trimmed.ends_with(']'))
            {
                return FileClass {
                    description: format!("JSON text data{eol_note}"),
                    mime_type: "application/json".into(),
                    encoding: enc.into(),
                };
            }

            let prefix = if has_bom {
                "Unicode text, UTF-8 (with BOM) text"
            } else if is_ascii {
                "ASCII text"
            } else {
                "Unicode text, UTF-8 text"
            };
            return FileClass {
                description: format!("{prefix}{eol_note}"),
                mime_type: "text/plain".into(),
                encoding: enc.into(),
            };
        }
    }

    FileClass {
        description: "data".into(),
        mime_type: "application/octet-stream".into(),
        encoding: "binary".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_magic_headers() {
        assert_eq!(
            classify_bytes(b"\x89PNG\r\n\x1a\nxxxx").mime_type,
            "image/png"
        );
        assert_eq!(classify_bytes(b"%PDF-1.7\n").mime_type, "application/pdf");
        assert_eq!(
            classify_bytes(b"\x1f\x8b\x08\x00").mime_type,
            "application/gzip"
        );
        assert_eq!(
            classify_bytes(b"#!/usr/bin/env python3\nprint(1)\n").mime_type,
            "text/x-shellscript"
        );
        assert_eq!(
            classify_bytes(b"hello\r\nworld\r\n").description,
            "ASCII text, with CRLF line terminators"
        );
        assert_eq!(
            classify_bytes(b"hello").description,
            "ASCII text, with no line terminators"
        );
        // Short MZ binary without PE header -> MS-DOS
        let short_mz = classify_bytes(b"MZ\x90\x00");
        assert_eq!(short_mz.description, ", MZ for MS-DOS");
        assert_eq!(short_mz.mime_type, "application/x-dosexec");
        // Longer MZ binary without valid PE header -> MS-DOS executable
        let mut dos_exe = vec![0u8; 64];
        dos_exe[0] = b'M';
        dos_exe[1] = b'Z';
        let dos_cls = classify_bytes(&dos_exe);
        assert_eq!(dos_cls.description, "MS-DOS executable, MZ for MS-DOS");
        assert_eq!(dos_cls.mime_type, "application/x-dosexec");
        // Valid UTF-8 text starting with MZ (no binary control bytes, no newline)
        let utf8_mz = classify_bytes(b"MZ\xc2\x90");
        assert_eq!(
            utf8_mz.description,
            "Unicode text, UTF-8 text, with no line terminators"
        );
        // Valid PE32+ x86-64 executable
        let mut pe = vec![0u8; 128];
        pe[0] = b'M';
        pe[1] = b'Z';
        pe[60..64].copy_from_slice(&64u32.to_le_bytes());
        pe[64..68].copy_from_slice(b"PE\0\0");
        pe[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        let pe_cls = classify_bytes(&pe);
        assert_eq!(
            pe_cls.description,
            "PE32+ executable (x86-64), for MS Windows"
        );
    }
}
