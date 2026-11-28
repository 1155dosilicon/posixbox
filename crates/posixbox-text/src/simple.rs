//! `column`, `rev`, `dos2unix`, and `unix2dos` implementations.

use anyhow::{bail, Context};
use posixbox_common::{expand_file_args, open_input, AppResult};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use unicode_width::UnicodeWidthStr;

// ---------------------------------------------------------------------------
// rev
// ---------------------------------------------------------------------------

pub fn run_rev(args: &[String]) -> AppResult {
    let mut files = Vec::new();
    let mut end_opts = false;
    for arg in args {
        if !end_opts && arg == "--" {
            end_opts = true;
        } else if !end_opts && (arg == "-h" || arg == "--help") {
            println!("Usage: rev [FILE...]");
            println!("Reverse lines characterwise.");
            return Ok(0);
        } else if !end_opts && arg.starts_with('-') && arg != "-" {
            bail!("unrecognized option '{arg}'");
        } else {
            files.push(arg.clone());
        }
    }

    let inputs = if files.is_empty() {
        vec!["-".to_string()]
    } else {
        expand_file_args(&files)
    };

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for path in &inputs {
        let mut reader = open_input(path)?;
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            let has_nl = line.ends_with('\n');
            let trimmed = line.trim_end_matches(['\r', '\n']);
            let reversed: String = trimmed.chars().rev().collect();
            out.write_all(reversed.as_bytes())?;
            if has_nl {
                out.write_all(b"\n")?;
            }
        }
    }
    out.flush()?;
    Ok(0)
}

// ---------------------------------------------------------------------------
// column
// ---------------------------------------------------------------------------

pub fn run_column(args: &[String]) -> AppResult {
    let mut table = false;
    let mut fill_rows = false;
    let mut sep_chars: Option<String> = None;
    let mut out_sep = "  ".to_string();
    let mut headers: Option<Vec<String>> = None;
    let mut keep_empty = false;
    let mut term_width: usize = 80;
    let mut right_spec: Option<String> = None;
    let mut files = Vec::new();

    let mut i = 0;
    let mut end_opts = false;
    while i < args.len() {
        let arg = &args[i];
        if !end_opts && arg == "--" {
            end_opts = true;
            i += 1;
            continue;
        }
        if !end_opts && (arg == "-h" || arg == "--help") {
            println!("Usage: column [OPTIONS] [FILE...]");
            println!("  -t, --table              Create a table from input lines");
            println!("  -s, --separator CHARS    Input delimiter characters (default: whitespace)");
            println!("  -o, --output-separator S Output column separator (default: two spaces)");
            println!("  -N, --table-columns LIST Comma-separated column header names");
            println!("  -n                       Do not merge adjacent delimiter characters");
            println!("  -c, --output-width COLS  Output width for fill mode (default: 80)");
            println!("  -x, --fillrows           Fill rows before filling columns");
            println!("  -R, --table-right LIST   Right-align these columns (numbers or -N names)");
            return Ok(0);
        }
        if !end_opts && arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-t" | "--table" => table = true,
                "-x" | "--fillrows" => fill_rows = true,
                "-n" => keep_empty = true,
                "-s" | "--separator" => {
                    i += 1;
                    sep_chars = Some(args.get(i).context("-s requires a separator")?.clone());
                }
                "-o" | "--output-separator" => {
                    i += 1;
                    out_sep = args.get(i).context("-o requires a separator")?.clone();
                }
                "-N" | "--table-columns" => {
                    i += 1;
                    let list = args.get(i).context("-N requires column names")?;
                    headers = Some(list.split(',').map(|s| s.to_string()).collect());
                }
                "-R" | "--table-right" => {
                    i += 1;
                    right_spec = Some(args.get(i).context("-R requires a column list")?.clone());
                }
                _ if arg.starts_with("--table-right=") => {
                    right_spec = Some(arg["--table-right=".len()..].to_string());
                }
                "-c" | "--output-width" => {
                    i += 1;
                    term_width = args
                        .get(i)
                        .context("-c requires width")?
                        .parse()
                        .context("invalid width")?;
                }
                _ if arg.starts_with("--output-width=") => {
                    term_width = arg["--output-width=".len()..]
                        .parse()
                        .context("invalid width")?;
                }
                _ if arg.starts_with("-s") && arg.len() > 2 => {
                    sep_chars = Some(arg[2..].to_string());
                }
                _ if arg.starts_with("-o") && arg.len() > 2 => {
                    out_sep = arg[2..].to_string();
                }
                _ if arg.starts_with("-N") && arg.len() > 2 => {
                    headers = Some(arg[2..].split(',').map(|s| s.to_string()).collect());
                }
                _ if arg.starts_with("-c") && arg.len() > 2 => {
                    term_width = arg[2..].parse().context("invalid width")?;
                }
                _ => bail!("unrecognized option '{arg}'"),
            }
        } else {
            files.push(arg.clone());
        }
        i += 1;
    }

    let inputs = if files.is_empty() {
        vec!["-".to_string()]
    } else {
        expand_file_args(&files)
    };

    let mut lines = Vec::new();
    for path in &inputs {
        let reader = open_input(path)?;
        for line in reader.lines() {
            lines.push(line?);
        }
    }

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    if table {
        // Columns to right-align: 1-based numbers or names given with -N.
        let mut right_cols = std::collections::HashSet::new();
        if let Some(spec) = right_spec.as_deref() {
            for item in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if let Ok(n) = item.parse::<usize>() {
                    if n == 0 {
                        bail!("invalid column number '0' in -R");
                    }
                    right_cols.insert(n - 1);
                } else if let Some(pos) = headers
                    .as_ref()
                    .and_then(|h| h.iter().position(|name| name == item))
                {
                    right_cols.insert(pos);
                } else {
                    bail!("undefined column name '{item}'");
                }
            }
        }
        let mut rows: Vec<Vec<String>> = Vec::new();
        if let Some(hdr) = headers {
            rows.push(hdr);
        }
        for line in &lines {
            let cols = split_columns(line, sep_chars.as_deref(), keep_empty);
            if !cols.is_empty() || keep_empty {
                rows.push(cols);
            }
        }
        let max_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        let mut widths = vec![0usize; max_cols];
        for row in &rows {
            for (c, cell) in row.iter().enumerate() {
                widths[c] = widths[c].max(UnicodeWidthStr::width(cell.as_str()));
            }
        }
        for row in &rows {
            for (c, cell) in row.iter().enumerate() {
                let w = UnicodeWidthStr::width(cell.as_str());
                let pad = widths[c].saturating_sub(w);
                let last = c + 1 >= row.len();
                if right_cols.contains(&c) {
                    out.write_all(" ".repeat(pad).as_bytes())?;
                    out.write_all(cell.as_bytes())?;
                } else {
                    out.write_all(cell.as_bytes())?;
                    if !last {
                        out.write_all(" ".repeat(pad).as_bytes())?;
                    }
                }
                if !last {
                    out.write_all(out_sep.as_bytes())?;
                }
            }
            out.write_all(b"\n")?;
        }
    } else {
        // Fill mode (util-linux column without -t: tab-stop aligned on 8-column boundaries)
        let non_empty: Vec<&str> = lines
            .iter()
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .collect();
        if !non_empty.is_empty() {
            let max_w = non_empty
                .iter()
                .map(|s| UnicodeWidthStr::width(*s))
                .max()
                .unwrap_or(0);
            let col_w = (max_w + 8) & !7;
            let num_cols = (term_width / col_w).max(1);
            let num_rows = non_empty.len().div_ceil(num_cols);
            for r in 0..num_rows {
                for c in 0..num_cols {
                    let (idx, has_next) = if fill_rows {
                        let idx = r * num_cols + c;
                        let has_next = c + 1 < num_cols && idx + 1 < non_empty.len();
                        (idx, has_next)
                    } else {
                        let idx = c * num_rows + r;
                        let has_next = c + 1 < num_cols && (c + 1) * num_rows + r < non_empty.len();
                        (idx, has_next)
                    };
                    if idx >= non_empty.len() {
                        continue;
                    }
                    let item = non_empty[idx];
                    out.write_all(item.as_bytes())?;
                    if has_next {
                        let w = UnicodeWidthStr::width(item);
                        let tabs = col_w.saturating_sub(w).div_ceil(8).max(1);
                        for _ in 0..tabs {
                            out.write_all(b"\t")?;
                        }
                    }
                }
                out.write_all(b"\n")?;
            }
        }
    }
    out.flush()?;
    Ok(0)
}

fn split_columns(line: &str, sep: Option<&str>, keep_empty: bool) -> Vec<String> {
    match sep {
        None => line.split_whitespace().map(|s| s.to_string()).collect(),
        Some(chars) => {
            let delim_set: Vec<char> = chars.chars().collect();
            if keep_empty {
                line.split(|c| delim_set.contains(&c))
                    .map(|s| s.to_string())
                    .collect()
            } else {
                line.split(|c| delim_set.contains(&c))
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .collect()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// dos2unix / unix2dos
// ---------------------------------------------------------------------------

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BomMode {
    Remove,
    Keep,
    Add,
}

pub fn run_eol(args: &[String], to_dos: bool) -> AppResult {
    let tool = if to_dos { "unix2dos" } else { "dos2unix" };
    let mut new_file_mode = false;
    let mut force_binary = false;
    let mut quiet = false;
    // GNU dos2unix 7.x removes UTF-8 BOM by default; unix2dos keeps it.
    let mut bom_mode = if to_dos {
        BomMode::Keep
    } else {
        BomMode::Remove
    };
    let mut paths = Vec::new();

    let mut end_opts = false;
    for arg in args {
        if !end_opts && arg == "--" {
            end_opts = true;
            continue;
        }
        if !end_opts && (arg == "-h" || arg == "--help") {
            println!("Usage: {tool} [OPTIONS] [FILE...]");
            println!("  -n IN OUT         Convert IN and write result to OUT");
            println!("  -f                Force conversion of binary files");
            println!("  -q                Quiet mode");
            println!("  -b, --keep-bom    Keep Byte Order Mark (UTF-8 BOM)");
            println!("  -m, --add-bom     Add Byte Order Mark (UTF-8 BOM)");
            println!("  -r, --remove-bom  Remove Byte Order Mark (UTF-8 BOM)");
            return Ok(0);
        }
        if !end_opts && arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "--keep-bom" => bom_mode = BomMode::Keep,
                "--add-bom" => bom_mode = BomMode::Add,
                "--remove-bom" => bom_mode = BomMode::Remove,
                "--quiet" => quiet = true,
                "--force" => force_binary = true,
                "--newfile" => new_file_mode = true,
                "--keepdate" => {}
                _ if arg.starts_with("--") => bail!("unrecognized option '{arg}'"),
                _ => {
                    for ch in arg[1..].chars() {
                        match ch {
                            'n' => new_file_mode = true,
                            'f' => force_binary = true,
                            'q' => quiet = true,
                            'b' => bom_mode = BomMode::Keep,
                            'm' => bom_mode = BomMode::Add,
                            'r' => bom_mode = BomMode::Remove,
                            'k' => {} // accepted for compatibility
                            _ => bail!("unrecognized option '-{ch}'"),
                        }
                    }
                }
            }
        } else {
            paths.push(arg.clone());
        }
    }

    if paths.is_empty() {
        let mut buf = Vec::new();
        io::stdin().read_to_end(&mut buf)?;
        let converted = convert_eol_with_bom(&buf, to_dos, bom_mode);
        io::stdout().write_all(&converted)?;
        return Ok(0);
    }

    if new_file_mode {
        if paths.len() % 2 != 0 {
            bail!("-n requires pairs of INFILE OUTFILE");
        }
        for pair in paths.chunks(2) {
            let data = fs::read(&pair[0]).with_context(|| format!("cannot read '{}'", pair[0]))?;
            if !force_binary && looks_binary(&data) {
                if !quiet {
                    eprintln!("{tool}: skipping binary file '{}'", pair[0]);
                }
                continue;
            }
            let out = convert_eol_with_bom(&data, to_dos, bom_mode);
            fs::write(&pair[1], &out).with_context(|| format!("cannot write '{}'", pair[1]))?;
        }
        return Ok(0);
    }

    let expanded = expand_file_args(&paths);
    for p in &expanded {
        if p == "-" {
            let mut buf = Vec::new();
            io::stdin().read_to_end(&mut buf)?;
            io::stdout().write_all(&convert_eol_with_bom(&buf, to_dos, bom_mode))?;
            continue;
        }
        let path = Path::new(p);
        let data = fs::read(path).with_context(|| format!("cannot read '{p}'"))?;
        if !force_binary && looks_binary(&data) {
            if !quiet {
                eprintln!("{tool}: skipping binary file '{p}'");
            }
            continue;
        }
        let converted = convert_eol_with_bom(&data, to_dos, bom_mode);
        fs::write(path, &converted).with_context(|| format!("cannot write '{p}'"))?;
        if !quiet {
            eprintln!("{tool}: converting file {p} ...");
        }
    }
    Ok(0)
}

fn looks_binary(data: &[u8]) -> bool {
    let check_len = data.len().min(8192);
    memchr::memchr(0, &data[..check_len]).is_some()
}

pub fn convert_eol_with_bom(data: &[u8], to_dos: bool, bom_mode: BomMode) -> Vec<u8> {
    let has_bom = data.starts_with(UTF8_BOM);
    let body = if has_bom {
        &data[UTF8_BOM.len()..]
    } else {
        data
    };
    let converted_body = convert_eol(body, to_dos);
    let emit_bom = match bom_mode {
        BomMode::Add => true,
        BomMode::Keep => has_bom,
        BomMode::Remove => false,
    };
    if emit_bom {
        let mut out = Vec::with_capacity(UTF8_BOM.len() + converted_body.len());
        out.extend_from_slice(UTF8_BOM);
        out.extend_from_slice(&converted_body);
        out
    } else {
        converted_body
    }
}

pub fn convert_eol(data: &[u8], to_dos: bool) -> Vec<u8> {
    if !to_dos {
        // Strip \r immediately preceding \n
        let mut out = Vec::with_capacity(data.len());
        let mut i = 0;
        while i < data.len() {
            if data[i] == b'\r' && i + 1 < data.len() && data[i + 1] == b'\n' {
                i += 1;
                continue;
            }
            out.push(data[i]);
            i += 1;
        }
        out
    } else {
        // Convert bare \n to \r\n without doubling existing \r\n
        let mut out = Vec::with_capacity(data.len() + data.len() / 16);
        let mut prev = 0u8;
        for &b in data {
            if b == b'\n' && prev != b'\r' {
                out.push(b'\r');
            }
            out.push(b);
            prev = b;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_crlf_and_lf() {
        assert_eq!(convert_eol(b"a\r\nb\r\n", false), b"a\nb\n");
        assert_eq!(convert_eol(b"a\nb\r\nc\n", true), b"a\r\nb\r\nc\r\n");
    }

    #[test]
    fn splits_columns_with_and_without_empty() {
        assert_eq!(split_columns("a,,b", Some(","), false), vec!["a", "b"]);
        assert_eq!(split_columns("a,,b", Some(","), true), vec!["a", "", "b"]);
    }

    #[test]
    fn handles_utf8_bom_modes() {
        let with_bom_crlf = b"\xef\xbb\xbfa\r\n";
        let with_bom_lf = b"\xef\xbb\xbfa\n";
        assert_eq!(
            convert_eol_with_bom(with_bom_crlf, false, BomMode::Remove),
            b"a\n"
        );
        assert_eq!(
            convert_eol_with_bom(with_bom_crlf, false, BomMode::Keep),
            b"\xef\xbb\xbfa\n"
        );
        assert_eq!(
            convert_eol_with_bom(b"a\r\n", false, BomMode::Add),
            b"\xef\xbb\xbfa\n"
        );
        assert_eq!(
            convert_eol_with_bom(with_bom_crlf, false, BomMode::Add),
            b"\xef\xbb\xbfa\n"
        );
        assert_eq!(
            convert_eol_with_bom(with_bom_lf, true, BomMode::Keep),
            b"\xef\xbb\xbfa\r\n"
        );
        assert_eq!(
            convert_eol_with_bom(b"a\n", true, BomMode::Add),
            b"\xef\xbb\xbfa\r\n"
        );
        assert_eq!(
            convert_eol_with_bom(with_bom_lf, true, BomMode::Remove),
            b"a\r\n"
        );
    }
}
