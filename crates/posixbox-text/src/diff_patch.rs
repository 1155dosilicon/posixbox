//! `diff` and `patch` implementations using `similar` (Myers algorithm).

use anyhow::{bail, Context, Result};
use posixbox_common::{format_applet_error, normalize_path, should_use_color, AppResult};
use similar::{ChangeTag, DiffOp, TextDiff};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

// ---------------------------------------------------------------------------
// diff
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct DiffOpts {
    unified: Option<usize>,
    context: Option<usize>,
    brief: bool,
    recursive: bool,
    ignore_case: bool,
    ignore_all_space: bool,
    ignore_space_change: bool,
    ignore_blank_lines: bool,
    new_file: bool,
    color: bool,
    raw_opt_args: Vec<String>,
    report_identical: bool,
    /// `-y`: side-by-side output (GNU sdiff layout).
    side_by_side: bool,
    /// `-W N`: total output width for `-y` (GNU default 130).
    width: usize,
    suppress_common: bool,
    left_column: bool,
    /// `-t`: expand tabs to spaces in the output.
    expand_tabs: bool,
}

pub fn run_diff(args: &[String]) -> AppResult {
    match run_diff_inner(args) {
        Ok(code) => Ok(code),
        Err(err) => {
            eprintln!("{}", format_applet_error("diff", &err));
            Ok(2)
        }
    }
}

fn run_diff_inner(args: &[String]) -> AppResult {
    let mut opts = DiffOpts {
        unified: None,
        context: None,
        brief: false,
        recursive: false,
        ignore_case: false,
        ignore_all_space: false,
        ignore_space_change: false,
        ignore_blank_lines: false,
        new_file: false,
        color: false,
        raw_opt_args: Vec::new(),
        report_identical: false,
        side_by_side: false,
        width: 130,
        suppress_common: false,
        left_column: false,
        expand_tabs: false,
    };
    let mut color_mode = "never".to_string();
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
            println!("Usage: diff [OPTIONS] FILE1 FILE2");
            println!("  -u, --unified[=N]    Output N (default 3) lines of unified context");
            println!("  -c, --context[=N]    Output N (default 3) lines of copied context");
            println!("  -C N                 Output N lines of copied context");
            println!("  -U N                 Output N lines of unified context");
            println!("  -q, --brief          Report only when files differ");
            println!("  -s, --report-identical-files  Report when two files are the same");
            println!("  -r, --recursive      Recursively compare directories");
            println!("  -N, --new-file       Treat absent files as empty");
            println!("  -i, --ignore-case    Ignore case differences");
            println!("  -b                   Ignore changes in amount of white space");
            println!("  -w                   Ignore all white space");
            println!("  -B                   Ignore blank lines");
            println!("  --color[=WHEN]       Colorize output: auto, always, never");
            return Ok(0);
        }
        if !end_opts && arg.starts_with('-') && arg != "-" {
            if let Some(rest) = arg.strip_prefix("--color=") {
                color_mode = rest.to_string();
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--color" {
                color_mode = "auto".to_string();
                opts.raw_opt_args.push(arg.clone());
            } else if let Some(rest) = arg.strip_prefix("--unified=") {
                opts.unified = Some(rest.parse().context("invalid unified context count")?);
                opts.context = None;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--unified" {
                opts.unified = Some(3);
                opts.context = None;
                opts.raw_opt_args.push(arg.clone());
            } else if let Some(rest) = arg.strip_prefix("--context=") {
                opts.context = Some(rest.parse().context("invalid context count")?);
                opts.unified = None;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--context" {
                opts.context = Some(3);
                opts.unified = None;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--side-by-side" {
                opts.side_by_side = true;
                opts.raw_opt_args.push(arg.clone());
            } else if let Some(rest) = arg.strip_prefix("--width=") {
                opts.width = rest.parse().context("invalid width")?;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "-W" || arg == "--width" {
                opts.raw_opt_args.push(arg.clone());
                i += 1;
                let v = args.get(i).context("-W requires a width")?;
                opts.width = v.parse().context("invalid width")?;
                opts.raw_opt_args.push(v.clone());
            } else if arg == "--suppress-common-lines" {
                opts.suppress_common = true;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--left-column" {
                opts.left_column = true;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--expand-tabs" {
                opts.expand_tabs = true;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--report-identical-files" {
                opts.report_identical = true;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--brief" {
                opts.brief = true;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--recursive" {
                opts.recursive = true;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--ignore-case" {
                opts.ignore_case = true;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "--new-file" {
                opts.new_file = true;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "-U" {
                opts.raw_opt_args.push(arg.clone());
                i += 1;
                let v = args.get(i).context("-U requires context lines")?;
                opts.unified = Some(v.parse().context("invalid unified context count")?);
                opts.context = None;
                opts.raw_opt_args.push(v.clone());
            } else if let Some(rest) = arg.strip_prefix("-U") {
                opts.unified = Some(rest.parse().context("invalid unified context count")?);
                opts.context = None;
                opts.raw_opt_args.push(arg.clone());
            } else if arg == "-C" {
                opts.raw_opt_args.push(arg.clone());
                i += 1;
                let v = args.get(i).context("-C requires context lines")?;
                opts.context = Some(v.parse().context("invalid context count")?);
                opts.unified = None;
                opts.raw_opt_args.push(v.clone());
            } else if let Some(rest) = arg.strip_prefix("-C") {
                opts.context = Some(rest.parse().context("invalid context count")?);
                opts.unified = None;
                opts.raw_opt_args.push(arg.clone());
            } else if !arg.starts_with("--") {
                opts.raw_opt_args.push(arg.clone());
                let chars: Vec<char> = arg[1..].chars().collect();
                let mut ci = 0;
                while ci < chars.len() {
                    match chars[ci] {
                        'u' => {
                            opts.unified = Some(3);
                            opts.context = None;
                        }
                        'c' => {
                            opts.context = Some(3);
                            opts.unified = None;
                        }
                        'U' => {
                            let rest: String = chars[ci + 1..].iter().collect();
                            let v = if rest.is_empty() {
                                i += 1;
                                let next = args.get(i).context("-U requires context lines")?;
                                opts.raw_opt_args.push(next.clone());
                                next.clone()
                            } else {
                                rest
                            };
                            opts.unified =
                                Some(v.parse().context("invalid unified context count")?);
                            opts.context = None;
                            break;
                        }
                        'C' => {
                            let rest: String = chars[ci + 1..].iter().collect();
                            let v = if rest.is_empty() {
                                i += 1;
                                let next = args.get(i).context("-C requires context lines")?;
                                opts.raw_opt_args.push(next.clone());
                                next.clone()
                            } else {
                                rest
                            };
                            opts.context = Some(v.parse().context("invalid context count")?);
                            opts.unified = None;
                            break;
                        }
                        'q' => opts.brief = true,
                        's' => opts.report_identical = true,
                        'y' => opts.side_by_side = true,
                        't' => opts.expand_tabs = true,
                        'W' => {
                            let rest: String = chars[ci + 1..].iter().collect();
                            let v = if rest.is_empty() {
                                i += 1;
                                let next = args.get(i).context("-W requires a width")?;
                                opts.raw_opt_args.push(next.clone());
                                next.clone()
                            } else {
                                rest
                            };
                            opts.width = v.parse().context("invalid width")?;
                            break;
                        }
                        'r' => opts.recursive = true,
                        'i' => opts.ignore_case = true,
                        'b' => opts.ignore_space_change = true,
                        'w' => opts.ignore_all_space = true,
                        'B' => opts.ignore_blank_lines = true,
                        'N' => opts.new_file = true,
                        other => bail!("unrecognized option '-{other}'"),
                    }
                    ci += 1;
                }
            } else {
                bail!("unrecognized option '{arg}'");
            }
        } else {
            files.push(arg.clone());
        }
        i += 1;
    }

    if files.len() != 2 {
        eprintln!("diff: expected 2 file operands (got {})", files.len());
        return Ok(2);
    }

    opts.color = should_use_color(&color_mode);

    let p1 = Path::new(&files[0]);
    let p2 = Path::new(&files[1]);
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    let differs = if p1.is_dir() && p2.is_dir() {
        diff_dirs(&files[0], &files[1], &opts, &mut out)?
    } else {
        diff_files(&files[0], &files[1], &opts, false, &mut out)?
    };
    out.flush()?;
    Ok(if differs { 1 } else { 0 })
}

fn join_display_path(dir: &str, name: &str) -> String {
    let sep = if dir.contains('\\') { '\\' } else { '/' };
    if dir.ends_with('/') || dir.ends_with('\\') {
        format!("{dir}{name}")
    } else {
        format!("{dir}{sep}{name}")
    }
}

fn diff_dirs(d1: &str, d2: &str, opts: &DiffOpts, out: &mut dyn Write) -> Result<bool> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(d1).with_context(|| format!("cannot read {d1}"))? {
        names.insert(entry?.file_name());
    }
    for entry in fs::read_dir(d2).with_context(|| format!("cannot read {d2}"))? {
        names.insert(entry?.file_name());
    }

    let mut any_diff = false;
    for name in names {
        let name_str = name.to_string_lossy();
        let p1_str = join_display_path(d1, &name_str);
        let p2_str = join_display_path(d2, &name_str);
        let p1 = Path::new(&p1_str);
        let p2 = Path::new(&p2_str);
        let e1 = p1.exists();
        let e2 = p2.exists();

        if e1 && !e2 {
            if opts.new_file && p1.is_file() {
                if diff_files(&p1_str, "/dev/null", opts, true, out)? {
                    any_diff = true;
                }
            } else {
                writeln!(out, "Only in {d1}: {name_str}")?;
                any_diff = true;
            }
        } else if !e1 && e2 {
            if opts.new_file && p2.is_file() {
                if diff_files("/dev/null", &p2_str, opts, true, out)? {
                    any_diff = true;
                }
            } else {
                writeln!(out, "Only in {d2}: {name_str}")?;
                any_diff = true;
            }
        } else if p1.is_dir() && p2.is_dir() {
            if opts.recursive {
                if diff_dirs(&p1_str, &p2_str, opts, out)? {
                    any_diff = true;
                }
            } else {
                writeln!(out, "Common subdirectories: {p1_str} and {p2_str}")?;
            }
        } else if diff_files(&p1_str, &p2_str, opts, true, out)? {
            any_diff = true;
        }
    }
    Ok(any_diff)
}

fn format_file_mtime(path: &str) -> String {
    let secs = fs::metadata(normalize_path(path).as_ref())
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86400);
    let tod = secs.rem_euclid(86400);
    let hour = tod / 3600;
    let min = (tod % 3600) / 60;
    let sec = tod % 60;
    // Howard Hinnant's civil_from_days algorithm (days since 1970-01-01)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02}.000000000 +0000")
}

fn read_diff_file(path: &str) -> Result<Vec<u8>> {
    if path == "-" {
        let mut buf = Vec::new();
        io::stdin().read_to_end(&mut buf)?;
        // PowerShell 5.1 prepends a UTF-8 BOM to piped text; it is not part of the content.
        if buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
            buf.drain(..3);
        }
        Ok(buf)
    } else if path == "/dev/null" {
        Ok(Vec::new())
    } else {
        fs::read(normalize_path(path).as_ref()).with_context(|| path.to_string())
    }
}

fn normalize_line_for_cmp(line: &str, opts: &DiffOpts) -> String {
    let mut s = line.trim_end_matches(['\r', '\n']).to_string();
    if opts.ignore_all_space {
        s.retain(|c| !c.is_whitespace());
    } else if opts.ignore_space_change {
        s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    if opts.ignore_case {
        s = s.to_lowercase();
    }
    s
}

fn fmt_unified_range(start: usize, len: usize) -> String {
    if len == 0 {
        format!("{start},0")
    } else if len == 1 {
        format!("{}", start + 1)
    } else {
        format!("{},{len}", start + 1)
    }
}

fn fmt_ctx_range(start: usize, end: usize) -> String {
    if start >= end {
        format!("{start}")
    } else if start + 1 == end {
        format!("{end}")
    } else {
        format!("{},{end}", start + 1)
    }
}

fn write_diff_line(out: &mut dyn Write, prefix: &str, line: &str) -> Result<()> {
    write!(out, "{prefix}{line}")?;
    if !line.ends_with('\n') {
        writeln!(out, "\n\\ No newline at end of file")?;
    }
    Ok(())
}

fn diff_files(
    path1: &str,
    path2: &str,
    opts: &DiffOpts,
    from_dir: bool,
    out: &mut dyn Write,
) -> Result<bool> {
    let differs = diff_files_impl(path1, path2, opts, from_dir, out)?;
    if !differs && opts.report_identical {
        writeln!(out, "Files {path1} and {path2} are identical")?;
    }
    Ok(differs)
}

// ---------------------------------------------------------------------------
// Side-by-side output (`diff -y`), following GNU diffutils' sdiff layout:
// print_1sdiff_line / print_half_line / tab_from_to in src/side.c.
// ---------------------------------------------------------------------------

const SDIFF_TAB: usize = 8;
const SDIFF_GUTTER_MIN: usize = 3;

struct SdiffLayout {
    half_width: usize,
    column2_offset: usize,
    expand_tabs: bool,
}

impl SdiffLayout {
    fn new(width: usize, expand_tabs: bool) -> Self {
        let t = if expand_tabs { 1 } else { SDIFF_TAB };
        let off = (width + t + SDIFF_GUTTER_MIN) / (2 * t) * t;
        let half_width = off
            .saturating_sub(SDIFF_GUTTER_MIN)
            .min(width.saturating_sub(off));
        let column2_offset = if half_width < off { off } else { width };
        Self {
            half_width,
            column2_offset,
            expand_tabs,
        }
    }

    /// Pads from column `from` to `to` (tabs where possible unless expanding).
    fn tab_from_to(&self, out: &mut Vec<u8>, mut from: usize, to: usize) -> usize {
        if !self.expand_tabs {
            let mut tab = from + SDIFF_TAB - from % SDIFF_TAB;
            while tab <= to {
                out.push(b'\t');
                from = tab;
                tab += SDIFF_TAB;
            }
        }
        while from < to {
            out.push(b' ');
            from += 1;
        }
        to
    }

    /// Prints one half of a line, clipped to `half_width` display columns.
    /// Returns the output column reached (relative to the half's start).
    fn print_half_line(&self, out: &mut Vec<u8>, line: &str, indent: usize) -> usize {
        let bound = self.half_width;
        let mut in_pos = 0usize;
        let mut out_pos = 0usize;
        for ch in line.chars() {
            match ch {
                '\n' => break,
                '\t' => {
                    let spaces = SDIFF_TAB - in_pos % SDIFF_TAB;
                    if in_pos == out_pos {
                        let mut tabstop = out_pos + spaces;
                        if self.expand_tabs {
                            tabstop = tabstop.min(bound);
                            while out_pos < tabstop {
                                out.push(b' ');
                                out_pos += 1;
                            }
                        } else if tabstop < bound {
                            out_pos = tabstop;
                            out.push(b'\t');
                        }
                    }
                    in_pos += spaces;
                }
                '\r' => {
                    out.push(b'\r');
                    self.tab_from_to(out, 0, indent);
                    in_pos = 0;
                    out_pos = 0;
                }
                _ => {
                    let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                    if in_pos + w <= bound {
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        in_pos += w;
                        out_pos = in_pos;
                    } else {
                        in_pos += w;
                    }
                }
            }
        }
        out_pos
    }

    fn print_line(&self, out: &mut Vec<u8>, left: Option<&str>, sep: char, right: Option<&str>) {
        let hw = self.half_width;
        let c2o = self.column2_offset;
        let mut col = 0;
        let mut put_newline = false;
        if let Some(l) = left {
            put_newline |= l.ends_with('\n');
            col = self.print_half_line(out, l, 0);
        }
        if sep != ' ' {
            col = self.tab_from_to(out, col, (hw + c2o - 1) / 2) + 1;
            let mut sep = sep;
            if sep == '|' {
                let right_nl = right.is_some_and(|r| r.ends_with('\n'));
                if put_newline != right_nl {
                    sep = if put_newline { '/' } else { '\\' };
                }
            }
            let mut buf = [0u8; 4];
            out.extend_from_slice(sep.encode_utf8(&mut buf).as_bytes());
        }
        if let Some(r) = right {
            put_newline |= r.ends_with('\n');
            if !r.starts_with('\n') {
                col = self.tab_from_to(out, col, c2o);
                self.print_half_line(out, r, col);
            }
        }
        if put_newline {
            out.push(b'\n');
        }
    }
}

/// Renders `diff -y`. Returns whether the inputs differ.
fn render_side_by_side(s1: &str, s2: &str, opts: &DiffOpts, out: &mut Vec<u8>) -> Result<bool> {
    let lines1: Vec<&str> = s1.split_inclusive('\n').collect();
    let lines2: Vec<&str> = s2.split_inclusive('\n').collect();
    // Compare normalized copies (-i/-b/-w) line for line so indices map back to the
    // original lines, which are what gets printed.
    // A final line without '\n' is a different line from the same text with one
    // (GNU marks the pair with '/' or '\'), so keep that distinction in the key.
    let norm = |lines: &[&str]| -> String {
        lines
            .iter()
            .map(|l| {
                let eol = if l.ends_with('\n') { "" } else { "\u{1}" };
                format!("{}{eol}\n", normalize_line_for_cmp(l, opts))
            })
            .collect()
    };
    let (c1, c2) = (norm(&lines1), norm(&lines2));
    let diff = TextDiff::from_lines(&c1, &c2);
    let layout = SdiffLayout::new(opts.width, opts.expand_tabs);
    let mut differs = false;

    for op in diff.ops() {
        match *op {
            DiffOp::Equal {
                old_index,
                new_index,
                len,
            } => {
                if opts.suppress_common {
                    continue;
                }
                for k in 0..len {
                    let l = lines1[old_index + k];
                    if opts.left_column {
                        layout.print_line(out, Some(l), '(', None);
                    } else {
                        layout.print_line(out, Some(l), ' ', Some(lines2[new_index + k]));
                    }
                }
            }
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                differs = true;
                for l in &lines1[old_index..old_index + old_len] {
                    layout.print_line(out, Some(l), '<', None);
                }
            }
            DiffOp::Insert {
                new_index, new_len, ..
            } => {
                differs = true;
                for r in &lines2[new_index..new_index + new_len] {
                    layout.print_line(out, None, '>', Some(r));
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                differs = true;
                let paired = old_len.min(new_len);
                for k in 0..paired {
                    layout.print_line(
                        out,
                        Some(lines1[old_index + k]),
                        '|',
                        Some(lines2[new_index + k]),
                    );
                }
                for l in &lines1[old_index + paired..old_index + old_len] {
                    layout.print_line(out, Some(l), '<', None);
                }
                for r in &lines2[new_index + paired..new_index + new_len] {
                    layout.print_line(out, None, '>', Some(r));
                }
            }
        }
    }
    Ok(differs)
}

fn diff_files_impl(
    path1: &str,
    path2: &str,
    opts: &DiffOpts,
    from_dir: bool,
    out: &mut dyn Write,
) -> Result<bool> {
    let b1 = read_diff_file(path1)?;
    let b2 = read_diff_file(path2)?;

    if memchr::memchr(0, &b1[..b1.len().min(8192)]).is_some()
        || memchr::memchr(0, &b2[..b2.len().min(8192)]).is_some()
    {
        if b1 == b2 {
            return Ok(false);
        }
        writeln!(out, "Binary files {path1} and {path2} differ")?;
        return Ok(true);
    }

    let s1 = String::from_utf8_lossy(&b1).replace("\r\n", "\n");
    let s2 = String::from_utf8_lossy(&b2).replace("\r\n", "\n");

    if opts.side_by_side && !opts.brief {
        let mut rendered = Vec::new();
        let differs = render_side_by_side(&s1, &s2, opts, &mut rendered)?;
        if from_dir && differs {
            if opts.raw_opt_args.is_empty() {
                writeln!(out, "diff {path1} {path2}")?;
            } else {
                writeln!(out, "diff {} {path1} {path2}", opts.raw_opt_args.join(" "))?;
            }
        }
        // In recursive mode identical files stay silent; a top-level -y always prints.
        if differs || !from_dir {
            out.write_all(&rendered)?;
        }
        return Ok(differs);
    }

    let use_norm = opts.ignore_case
        || opts.ignore_all_space
        || opts.ignore_space_change
        || opts.ignore_blank_lines;

    let (cmp1, cmp2) = if use_norm {
        let orig1: Vec<&str> = s1.split_inclusive('\n').collect();
        let orig2: Vec<&str> = s2.split_inclusive('\n').collect();
        let norm1: Vec<String> = orig1
            .iter()
            .filter(|l| !(opts.ignore_blank_lines && l.trim().is_empty()))
            .map(|l| normalize_line_for_cmp(l, opts))
            .collect();
        let norm2: Vec<String> = orig2
            .iter()
            .filter(|l| !(opts.ignore_blank_lines && l.trim().is_empty()))
            .map(|l| normalize_line_for_cmp(l, opts))
            .collect();
        if norm1 == norm2 {
            return Ok(false);
        }
        let c1 = norm1.iter().map(|l| format!("{l}\n")).collect::<String>();
        let c2 = norm2.iter().map(|l| format!("{l}\n")).collect::<String>();
        (c1, c2)
    } else {
        if s1 == s2 {
            return Ok(false);
        }
        (s1, s2)
    };

    if opts.brief {
        writeln!(out, "Files {path1} and {path2} differ")?;
        return Ok(true);
    }

    if from_dir {
        if opts.raw_opt_args.is_empty() {
            writeln!(out, "diff {path1} {path2}")?;
        } else {
            writeln!(out, "diff {} {path1} {path2}", opts.raw_opt_args.join(" "))?;
        }
    }

    let diff = TextDiff::from_lines(&cmp1, &cmp2);

    if let Some(ctx) = opts.unified {
        let mut rendered = Vec::new();
        let t1 = format_file_mtime(path1);
        let t2 = format_file_mtime(path2);
        writeln!(rendered, "--- {path1}\t{t1}")?;
        writeln!(rendered, "+++ {path2}\t{t2}")?;
        for group in diff.grouped_ops(ctx) {
            if group.is_empty() {
                continue;
            }
            let old_start = group.first().unwrap().old_range().start;
            let old_end = group.last().unwrap().old_range().end;
            let new_start = group.first().unwrap().new_range().start;
            let new_end = group.last().unwrap().new_range().end;
            writeln!(
                rendered,
                "@@ -{} +{} @@",
                fmt_unified_range(old_start, old_end - old_start),
                fmt_unified_range(new_start, new_end - new_start)
            )?;
            for op in &group {
                for change in diff.iter_changes(op) {
                    let sign = match change.tag() {
                        ChangeTag::Equal => " ",
                        ChangeTag::Delete => "-",
                        ChangeTag::Insert => "+",
                    };
                    write_diff_line(&mut rendered, sign, change.value())?;
                }
            }
        }
        let rendered_str = String::from_utf8_lossy(&rendered);
        if opts.color {
            for line in rendered_str.split_inclusive('\n') {
                if line.starts_with("+++") || line.starts_with("---") {
                    write!(out, "\x1b[1m{line}\x1b[0m")?;
                } else if line.starts_with("@@") {
                    write!(out, "\x1b[36m{line}\x1b[0m")?;
                } else if line.starts_with('+') {
                    write!(out, "\x1b[32m{line}\x1b[0m")?;
                } else if line.starts_with('-') {
                    write!(out, "\x1b[31m{line}\x1b[0m")?;
                } else {
                    write!(out, "{line}")?;
                }
            }
        } else {
            out.write_all(&rendered)?;
        }
    } else if let Some(ctx) = opts.context {
        let old_lines = diff.old_slices();
        let new_lines = diff.new_slices();
        let t1 = format_file_mtime(path1);
        let t2 = format_file_mtime(path2);
        writeln!(out, "*** {path1}\t{t1}")?;
        writeln!(out, "--- {path2}\t{t2}")?;
        for group in diff.grouped_ops(ctx) {
            if group.is_empty() {
                continue;
            }
            let old_start = group.first().unwrap().old_range().start;
            let old_end = group.last().unwrap().old_range().end;
            let new_start = group.first().unwrap().new_range().start;
            let new_end = group.last().unwrap().new_range().end;
            let has_old_changes = group
                .iter()
                .any(|op| matches!(op, DiffOp::Delete { .. } | DiffOp::Replace { .. }));
            let has_new_changes = group
                .iter()
                .any(|op| matches!(op, DiffOp::Insert { .. } | DiffOp::Replace { .. }));

            writeln!(out, "***************")?;
            writeln!(out, "*** {} ****", fmt_ctx_range(old_start, old_end))?;
            if has_old_changes {
                for op in &group {
                    match *op {
                        DiffOp::Equal { old_index, len, .. } => {
                            for line in &old_lines[old_index..old_index + len] {
                                write_diff_line(out, "  ", line)?;
                            }
                        }
                        DiffOp::Delete {
                            old_index, old_len, ..
                        } => {
                            for line in &old_lines[old_index..old_index + old_len] {
                                write_diff_line(out, "- ", line)?;
                            }
                        }
                        DiffOp::Replace {
                            old_index, old_len, ..
                        } => {
                            for line in &old_lines[old_index..old_index + old_len] {
                                write_diff_line(out, "! ", line)?;
                            }
                        }
                        DiffOp::Insert { .. } => {}
                    }
                }
            }
            writeln!(out, "--- {} ----", fmt_ctx_range(new_start, new_end))?;
            if has_new_changes {
                for op in &group {
                    match *op {
                        DiffOp::Equal { new_index, len, .. } => {
                            for line in &new_lines[new_index..new_index + len] {
                                write_diff_line(out, "  ", line)?;
                            }
                        }
                        DiffOp::Insert {
                            new_index, new_len, ..
                        } => {
                            for line in &new_lines[new_index..new_index + new_len] {
                                write_diff_line(out, "+ ", line)?;
                            }
                        }
                        DiffOp::Replace {
                            new_index, new_len, ..
                        } => {
                            for line in &new_lines[new_index..new_index + new_len] {
                                write_diff_line(out, "! ", line)?;
                            }
                        }
                        DiffOp::Delete { .. } => {}
                    }
                }
            }
        }
    } else {
        // Normal diff output format
        for group in diff.grouped_ops(0) {
            let mut old_start = usize::MAX;
            let mut old_end = 0usize;
            let mut new_start = usize::MAX;
            let mut new_end = 0usize;
            let mut dels = Vec::new();
            let mut ins = Vec::new();

            for op in &group {
                old_start = old_start.min(op.old_range().start);
                old_end = old_end.max(op.old_range().end);
                new_start = new_start.min(op.new_range().start);
                new_end = new_end.max(op.new_range().end);
                for change in diff.iter_changes(op) {
                    match change.tag() {
                        ChangeTag::Delete => dels.push(change.value()),
                        ChangeTag::Insert => ins.push(change.value()),
                        ChangeTag::Equal => {}
                    }
                }
            }
            if dels.is_empty() && ins.is_empty() {
                continue;
            }
            let fmt_range = |start: usize, end: usize| -> String {
                if start + 1 >= end {
                    format!("{}", end.max(start))
                } else {
                    format!("{},{}", start + 1, end)
                }
            };
            let cmd = if dels.is_empty() {
                format!("{}a{}", old_end, fmt_range(new_start, new_end))
            } else if ins.is_empty() {
                format!("{}d{}", fmt_range(old_start, old_end), new_end)
            } else {
                format!(
                    "{}c{}",
                    fmt_range(old_start, old_end),
                    fmt_range(new_start, new_end)
                )
            };
            writeln!(out, "{cmd}")?;
            for l in &dels {
                write_diff_line(out, "< ", l)?;
            }
            if !dels.is_empty() && !ins.is_empty() {
                writeln!(out, "---")?;
            }
            for l in &ins {
                write_diff_line(out, "> ", l)?;
            }
        }
    }

    Ok(true)
}

// ---------------------------------------------------------------------------
// patch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct FileLine {
    text: String,
    has_nl: bool,
}

#[derive(Debug)]
struct HunkLine {
    tag: char,
    text: String,
    has_nl: bool,
}

#[derive(Debug)]
struct Hunk {
    old_start: usize,
    lines: Vec<HunkLine>,
}

#[derive(Debug)]
struct FilePatch {
    old_path: String,
    new_path: String,
    hunks: Vec<Hunk>,
}

fn split_file_lines(content: &str) -> Vec<FileLine> {
    let normalized = content.replace("\r\n", "\n");
    normalized
        .split_inclusive('\n')
        .map(|l| {
            if let Some(stripped) = l.strip_suffix('\n') {
                FileLine {
                    text: stripped.to_string(),
                    has_nl: true,
                }
            } else {
                FileLine {
                    text: l.to_string(),
                    has_nl: false,
                }
            }
        })
        .collect()
}

fn join_file_lines(lines: &[FileLine]) -> String {
    let mut text = String::new();
    for fl in lines {
        text.push_str(&fl.text);
        if fl.has_nl {
            text.push('\n');
        }
    }
    text
}

pub fn run_patch(args: &[String]) -> AppResult {
    let mut strip: usize = 0;
    let mut reverse = false;
    let mut dry_run = false;
    let mut silent = false;
    let mut input_file: Option<String> = None;
    let mut output_file: Option<String> = None;
    let mut target_file: Option<String> = None;
    let mut backup = false;
    let mut backup_suffix = String::from(".orig");

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: patch [OPTIONS] [ORIGFILE [PATCHFILE]]");
            println!("  -b, --backup         Back up the original file (suffix .orig)");
            println!(
                "  -z SUF, --suffix=SUF Backup suffix (implies nothing by itself; use with -b)"
            );
            println!("  -p NUM, --strip=NUM  Strip NUM leading path components (default 0)");
            println!("  -i FILE              Read patch from FILE (default: stdin)");
            println!("  -o FILE              Send output to FILE instead of patching in place");
            println!("  -R, --reverse        Reverse the patch");
            println!("  --dry-run            Do not modify any files");
            println!("  -s, --silent         Work silently unless an error occurs");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" {
            if let Some(rest) = arg.strip_prefix("--strip=") {
                strip = rest.parse().context("invalid --strip value")?;
            } else if arg == "-p" {
                i += 1;
                strip = args.get(i).context("-p requires a number")?.parse()?;
            } else if let Some(rest) = arg.strip_prefix("-p") {
                strip = rest.parse().context("invalid -p value")?;
            } else if arg == "-i" || arg == "--input" {
                i += 1;
                input_file = Some(args.get(i).context("-i requires patch file")?.clone());
            } else if arg == "-o" || arg == "--output" {
                i += 1;
                output_file = Some(args.get(i).context("-o requires output file")?.clone());
            } else if let Some(rest) = arg.strip_prefix("--output=") {
                output_file = Some(rest.to_string());
            } else if let Some(rest) = arg.strip_prefix("-o").filter(|r| !r.is_empty()) {
                output_file = Some(rest.to_string());
            } else if arg == "-b" || arg == "--backup" {
                backup = true;
            } else if arg == "-z" || arg == "--suffix" {
                i += 1;
                backup_suffix = args.get(i).context("-z requires a suffix")?.clone();
            } else if let Some(rest) = arg.strip_prefix("--suffix=") {
                backup_suffix = rest.to_string();
            } else if arg == "-f"
                || arg == "--force"
                || arg == "-t"
                || arg == "--batch"
                || arg == "-u"
                || arg == "--unified"
            {
                // Accepted for GNU compatibility: posixbox patch is always non-interactive
                // and only understands unified diffs.
            } else if arg == "-R" || arg == "--reverse" {
                reverse = true;
            } else if arg == "--dry-run" {
                dry_run = true;
            } else if arg == "-s" || arg == "--silent" || arg == "--quiet" {
                silent = true;
            } else {
                bail!("unrecognized option '{arg}'");
            }
        } else if target_file.is_none() {
            target_file = Some(arg.clone());
        } else if input_file.is_none() {
            input_file = Some(arg.clone());
        } else {
            bail!("extra operand '{arg}'");
        }
        i += 1;
    }

    let patch_text = match input_file {
        Some(ref p) => fs::read_to_string(p).with_context(|| format!("cannot read patch '{p}'"))?,
        None => {
            let mut s = String::new();
            io::stdin().read_to_string(&mut s)?;
            // PowerShell 5.1 prepends a BOM when piping; it would hide the first `---` header.
            match s.strip_prefix('\u{feff}') {
                Some(rest) => rest.to_string(),
                None => s,
            }
        }
    };

    let patches = parse_unified_patches(&patch_text)?;
    if patches.is_empty() {
        if !silent {
            println!("patch: no unified diff hunks found");
        }
        return Ok(0);
    }

    for fp in &patches {
        let raw_target = if let Some(ref explicit) = target_file {
            explicit.clone()
        } else if reverse {
            if fp.old_path == "/dev/null" {
                fp.new_path.clone()
            } else {
                fp.old_path.clone()
            }
        } else if fp.new_path == "/dev/null" {
            fp.old_path.clone()
        } else {
            fp.new_path.clone()
        };

        let path = strip_path(&raw_target, strip);
        let is_delete =
            (!reverse && fp.new_path == "/dev/null") || (reverse && fp.old_path == "/dev/null");

        let original_lines: Vec<FileLine> = if path.exists() {
            let content = fs::read_to_string(&path)
                .with_context(|| format!("cannot read target '{}'", path.display()))?;
            split_file_lines(&content)
        } else {
            Vec::new()
        };

        let patched = apply_file_patch(&original_lines, &fp.hunks, reverse)
            .with_context(|| format!("failed to apply patch to '{}'", path.display()))?;

        let to_stdout = output_file.as_deref() == Some("-");
        if !silent {
            let verb = if dry_run { "checking" } else { "patching" };
            let msg = match output_file {
                Some(ref out_p) => format!("{verb} file {out_p} (read from {})", path.display()),
                None => format!("{verb} file {}", path.display()),
            };
            // With `-o -` the patched content owns stdout, so status goes to stderr (GNU).
            if to_stdout {
                eprintln!("{msg}");
            } else {
                println!("{msg}");
            }
        }

        if !dry_run {
            if backup && output_file.is_none() && path.exists() {
                let mut bak = path.clone().into_os_string();
                bak.push(&backup_suffix);
                fs::copy(&path, PathBuf::from(bak))
                    .with_context(|| format!("cannot back up '{}'", path.display()))?;
            }
            if to_stdout {
                let mut out = io::stdout().lock();
                out.write_all(join_file_lines(&patched).as_bytes())?;
                out.flush()?;
            } else if let Some(ref out_p) = output_file {
                fs::write(out_p, join_file_lines(&patched))?;
            } else if is_delete && patched.is_empty() {
                if path.exists() {
                    fs::remove_file(&path)?;
                }
            } else {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent)?;
                    }
                }
                fs::write(&path, join_file_lines(&patched))?;
            }
        }
    }

    Ok(0)
}

fn strip_path(raw: &str, strip: usize) -> PathBuf {
    let cleaned = raw.split('\t').next().unwrap_or(raw).trim();
    if strip == 0 {
        return PathBuf::from(cleaned);
    }
    let parts: Vec<&str> = cleaned.split(['/', '\\']).collect();
    if strip >= parts.len() {
        PathBuf::from(parts.last().copied().unwrap_or(cleaned))
    } else {
        parts[strip..].iter().collect()
    }
}

fn parse_unified_patches(text: &str) -> Result<Vec<FilePatch>> {
    let lines: Vec<&str> = text.lines().collect();
    let mut patches = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        if lines[i].starts_with("--- ") && i + 1 < lines.len() && lines[i + 1].starts_with("+++ ") {
            let old_path = lines[i][4..]
                .split('\t')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            let new_path = lines[i + 1][4..]
                .split('\t')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            i += 2;

            let mut hunks = Vec::new();
            while i < lines.len() {
                if lines[i].starts_with("--- ") {
                    break;
                }
                if lines[i].starts_with("@@ ") {
                    let old_start = parse_hunk_header(lines[i])?;
                    i += 1;
                    let mut hlines: Vec<HunkLine> = Vec::new();
                    while i < lines.len() {
                        let l = lines[i];
                        if l.starts_with("@@ ") || l.starts_with("--- ") || l.starts_with("diff ") {
                            break;
                        }
                        if l.starts_with("\\ No newline") || l.starts_with("\\ ") {
                            if let Some(last) = hlines.last_mut() {
                                last.has_nl = false;
                            }
                            i += 1;
                            continue;
                        }
                        if let Some(rest) = l.strip_prefix(' ') {
                            hlines.push(HunkLine {
                                tag: ' ',
                                text: rest.to_string(),
                                has_nl: true,
                            });
                        } else if let Some(rest) = l.strip_prefix('-') {
                            hlines.push(HunkLine {
                                tag: '-',
                                text: rest.to_string(),
                                has_nl: true,
                            });
                        } else if let Some(rest) = l.strip_prefix('+') {
                            hlines.push(HunkLine {
                                tag: '+',
                                text: rest.to_string(),
                                has_nl: true,
                            });
                        } else if l.is_empty() {
                            hlines.push(HunkLine {
                                tag: ' ',
                                text: String::new(),
                                has_nl: true,
                            });
                        } else {
                            break;
                        }
                        i += 1;
                    }
                    hunks.push(Hunk {
                        old_start,
                        lines: hlines,
                    });
                } else {
                    i += 1;
                }
            }
            if !hunks.is_empty() {
                patches.push(FilePatch {
                    old_path,
                    new_path,
                    hunks,
                });
            }
        } else {
            i += 1;
        }
    }
    Ok(patches)
}

fn parse_hunk_header(line: &str) -> Result<usize> {
    // @@ -old_start,old_count +new_start,new_count @@
    let minus = line.find('-').context("malformed hunk header")?;
    let after = &line[minus + 1..];
    let end = after.find([',', ' ']).unwrap_or(after.len());
    let num: usize = after[..end].parse().context("invalid hunk line number")?;
    Ok(num)
}

fn apply_file_patch(original: &[FileLine], hunks: &[Hunk], reverse: bool) -> Result<Vec<FileLine>> {
    let mut lines = original.to_vec();
    let mut delta: isize = 0;

    for (h_idx, hunk) in hunks.iter().enumerate() {
        let mut expected_old: Vec<String> = Vec::new();
        let mut replacement: Vec<FileLine> = Vec::new();

        for hl in &hunk.lines {
            let eff_tag = if reverse {
                match hl.tag {
                    '+' => '-',
                    '-' => '+',
                    other => other,
                }
            } else {
                hl.tag
            };
            match eff_tag {
                ' ' => {
                    expected_old.push(hl.text.clone());
                    replacement.push(FileLine {
                        text: hl.text.clone(),
                        has_nl: hl.has_nl,
                    });
                }
                '-' => expected_old.push(hl.text.clone()),
                '+' => replacement.push(FileLine {
                    text: hl.text.clone(),
                    has_nl: hl.has_nl,
                }),
                _ => {}
            }
        }

        let target_idx = if hunk.old_start == 0 {
            0isize
        } else {
            (hunk.old_start as isize - 1) + delta
        }
        .max(0) as usize;

        let match_pos = find_hunk_position(&lines, &expected_old, target_idx)
            .with_context(|| format!("Hunk #{} FAILED at line {}", h_idx + 1, hunk.old_start))?;

        let old_len = expected_old.len();
        let new_len = replacement.len();
        lines.splice(match_pos..match_pos + old_len, replacement);
        delta += new_len as isize - old_len as isize;
    }

    Ok(lines)
}

fn find_hunk_position(lines: &[FileLine], expected: &[String], hint: usize) -> Option<usize> {
    if expected.is_empty() {
        return Some(hint.min(lines.len()));
    }
    let matches_at = |pos: usize| -> bool {
        pos + expected.len() <= lines.len()
            && lines[pos..pos + expected.len()]
                .iter()
                .zip(expected.iter())
                .all(|(fl, exp)| fl.text == *exp)
    };
    if matches_at(hint) {
        return Some(hint);
    }
    for offset in 1..=50 {
        if hint >= offset && matches_at(hint - offset) {
            return Some(hint - offset);
        }
        if matches_at(hint + offset) {
            return Some(hint + offset);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_and_patch_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let f1 = dir.path().join("a.txt");
        let f2 = dir.path().join("b.txt");
        let orig = "line1\nline2\nline3\nline4\n";
        let updated = "line1\nline2 modified\nline3\nline4\nline5\n";
        fs::write(&f1, orig).unwrap();
        fs::write(&f2, updated).unwrap();

        let opts = DiffOpts {
            unified: Some(3),
            context: None,
            brief: false,
            recursive: false,
            ignore_case: false,
            ignore_all_space: false,
            ignore_space_change: false,
            ignore_blank_lines: false,
            new_file: false,
            color: false,
            raw_opt_args: Vec::new(),
            report_identical: false,
            side_by_side: false,
            width: 130,
            suppress_common: false,
            left_column: false,
            expand_tabs: false,
        };
        let mut buf = Vec::new();
        let changed = diff_files(
            &f1.to_string_lossy(),
            &f2.to_string_lossy(),
            &opts,
            false,
            &mut buf,
        )
        .unwrap();
        assert!(changed);

        let patch_str = String::from_utf8(buf).unwrap();
        let patches = parse_unified_patches(&patch_str).unwrap();
        assert_eq!(patches.len(), 1);

        let orig_lines = split_file_lines(orig);
        let fwd = apply_file_patch(&orig_lines, &patches[0].hunks, false).unwrap();
        assert_eq!(join_file_lines(&fwd), updated);

        let rev = apply_file_patch(&fwd, &patches[0].hunks, true).unwrap();
        assert_eq!(join_file_lines(&rev), orig);
    }

    #[test]
    fn diff_missing_file_returns_exit_code_2() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("exists.txt");
        let missing = dir.path().join("nope.txt");
        fs::write(&existing, "hello\n").unwrap();

        let code = run_diff(&[
            existing.to_string_lossy().into_owned(),
            missing.to_string_lossy().into_owned(),
        ])
        .unwrap();
        assert_eq!(code, 2);
    }

    #[test]
    fn context_diff_noeol_path_joining_and_patch_noeol() {
        assert_eq!(join_display_path("d1", "f"), "d1/f");
        assert_eq!(join_display_path("d1/", "f"), "d1/f");
        assert_eq!(join_display_path(r"d1\sub", "f"), r"d1\sub\f");

        let dir = tempfile::tempdir().unwrap();
        let n1 = dir.path().join("n1");
        let n2 = dir.path().join("n2");
        fs::write(&n1, "1\n2\n3\n4\n5\n6\n7\n8\n").unwrap();
        fs::write(&n2, "1\n2\nX\n4\n5\n6\n7\nY\n").unwrap();

        let opts_c1 = DiffOpts {
            unified: None,
            context: Some(1),
            brief: false,
            recursive: false,
            ignore_case: false,
            ignore_all_space: false,
            ignore_space_change: false,
            ignore_blank_lines: false,
            new_file: false,
            color: false,
            raw_opt_args: Vec::new(),
            report_identical: false,
            side_by_side: false,
            width: 130,
            suppress_common: false,
            left_column: false,
            expand_tabs: false,
        };
        let mut buf = Vec::new();
        assert!(diff_files(
            &n1.to_string_lossy(),
            &n2.to_string_lossy(),
            &opts_c1,
            false,
            &mut buf
        )
        .unwrap());
        let out = String::from_utf8(buf).unwrap();
        let body: String = out.lines().skip(2).collect::<Vec<_>>().join("\n");
        assert_eq!(
            body,
            "***************\n*** 2,4 ****\n  2\n! 3\n  4\n--- 2,4 ----\n  2\n! X\n  4\n***************\n*** 7,8 ****\n  7\n! 8\n--- 7,8 ----\n  7\n! Y"
        );

        // Insert-only context diff omits old section body
        let add1 = dir.path().join("add1");
        let add2 = dir.path().join("add2");
        fs::write(&add1, "1\n2\n3\n").unwrap();
        fs::write(&add2, "1\n2\n3\n4\n").unwrap();
        let mut buf2 = Vec::new();
        assert!(diff_files(
            &add1.to_string_lossy(),
            &add2.to_string_lossy(),
            &opts_c1,
            false,
            &mut buf2
        )
        .unwrap());
        let out2 = String::from_utf8(buf2).unwrap();
        let body2: String = out2.lines().skip(2).collect::<Vec<_>>().join("\n");
        assert_eq!(body2, "***************\n*** 3 ****\n--- 3,4 ----\n  3\n+ 4");

        // No-newline-at-EOF across unified, normal, context, and patch roundtrip
        let e1 = dir.path().join("e1");
        let e2 = dir.path().join("e2");
        fs::write(&e1, "a\n").unwrap();
        fs::write(&e2, "a").unwrap();

        let mut ubuf = Vec::new();
        let mut opts_u = opts_c1.clone();
        opts_u.unified = Some(3);
        opts_u.context = None;
        assert!(diff_files(
            &e1.to_string_lossy(),
            &e2.to_string_lossy(),
            &opts_u,
            false,
            &mut ubuf
        )
        .unwrap());
        let ustr = String::from_utf8(ubuf).unwrap();
        assert!(ustr.contains("@@ -1 +1 @@\n-a\n+a\n\\ No newline at end of file\n"));

        let patches = parse_unified_patches(&ustr).unwrap();
        let fwd = apply_file_patch(&split_file_lines("a\n"), &patches[0].hunks, false).unwrap();
        assert_eq!(join_file_lines(&fwd), "a");
        let rev = apply_file_patch(&fwd, &patches[0].hunks, true).unwrap();
        assert_eq!(join_file_lines(&rev), "a\n");
    }
}
