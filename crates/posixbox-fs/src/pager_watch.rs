//! `less`, `more` (with automatic DOS `/E /C /P /S /T` fallback), and `watch`.

use anyhow::{bail, Context, Result};
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEvent, KeyModifiers},
    execute, queue,
    style::{Attribute, Color, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor},
    terminal::{self, ClearType},
};
use posixbox_common::{
    expand_file_args, is_dos_switch, open_input, parse_duration, run_system32_fallback,
    stdout_is_tty, AppResult,
};
use regex::RegexBuilder;
use std::io::{self, BufRead, Write};
use std::process::Command;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Shared pager engine for `less` and `more`
// ---------------------------------------------------------------------------

struct PagerOpts {
    is_more: bool,
    line_numbers: bool,
    chop_long_lines: bool,
    quit_if_one_screen: bool,
    no_alt_screen: bool,
    ignore_case: bool,
    squeeze_blank: bool,
    start_line: usize,
    initial_search: Option<String>,
    page_rows_override: Option<usize>,
}

pub fn run_less(args: &[String]) -> AppResult {
    let mut opts = PagerOpts {
        is_more: false,
        line_numbers: false,
        chop_long_lines: false,
        quit_if_one_screen: false,
        no_alt_screen: false,
        ignore_case: false,
        squeeze_blank: false,
        start_line: 0,
        initial_search: None,
        page_rows_override: None,
    };
    let mut files = Vec::new();

    for arg in args {
        if arg == "--help" {
            println!("Usage: less [OPTIONS] [FILE...]");
            println!("  -N        Show line numbers");
            println!("  -S        Chop (truncate) long lines instead of wrapping");
            println!("  -R        Preserve ANSI color escape sequences (default)");
            println!("  -F        Quit immediately if entire file fits on one screen");
            println!("  -X        Do not clear screen / leave content on exit");
            println!("  -i        Ignore case in searches");
            println!("  -s        Squeeze consecutive blank lines");
            println!("  +N        Start at line N");
            println!("  +/PAT     Start at first match of PAT");
            println!("\nKeys: j/k/arrows scroll, Space/b page, g/G top/bottom, /? search, n/N next, q quit.");
            return Ok(0);
        }
        if let Some(rest) = arg.strip_prefix("+/") {
            opts.initial_search = Some(rest.to_string());
        } else if let Some(rest) = arg.strip_prefix('+') {
            if let Ok(n) = rest.parse::<usize>() {
                opts.start_line = n.saturating_sub(1);
            }
        } else if arg.starts_with('-') && arg != "-" {
            for ch in arg[1..].chars() {
                match ch {
                    'N' => opts.line_numbers = true,
                    'S' => opts.chop_long_lines = true,
                    'R' | 'r' | 'M' | 'm' => {} // raw ANSI / long prompt supported by default
                    'F' => opts.quit_if_one_screen = true,
                    'X' => opts.no_alt_screen = true,
                    'i' => opts.ignore_case = true,
                    's' => opts.squeeze_blank = true,
                    _ => bail!("less: unrecognized option '-{ch}'"),
                }
            }
        } else {
            files.push(arg.clone());
        }
    }

    run_pager(&files, &opts)
}

pub fn run_more(args: &[String]) -> AppResult {
    // Auto-delegate Windows `more.com` DOS switches (`/E`, `/C`, `/P`, `/S`, `/T`, `/?`, `/T4`)
    if args
        .iter()
        .any(|a| is_dos_switch(a) || a.to_ascii_uppercase().starts_with("/T"))
    {
        return run_system32_fallback("more.com", args);
    }

    let mut opts = PagerOpts {
        is_more: true,
        line_numbers: false,
        chop_long_lines: false,
        quit_if_one_screen: true,
        no_alt_screen: false,
        ignore_case: false,
        squeeze_blank: false,
        start_line: 0,
        initial_search: None,
        page_rows_override: None,
    };
    let mut files = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--help" {
            println!("Usage: more [OPTIONS] [FILE...]");
            println!("  -s         Squeeze multiple blank lines into one");
            println!("  -n NUM     Set page size to NUM lines");
            println!("  -NUM       Same as -n NUM");
            println!("  +NUM       Start displaying at line NUM");
            println!("  +/PAT      Start displaying at first line matching PAT");
            println!("\nWindows compatibility: DOS switches (/E, /C, /P, /S, /T) auto-delegate to System32\\more.com.");
            return Ok(0);
        }
        if let Some(rest) = arg.strip_prefix("+/") {
            opts.initial_search = Some(rest.to_string());
        } else if let Some(rest) = arg.strip_prefix('+') {
            if let Ok(n) = rest.parse::<usize>() {
                opts.start_line = n.saturating_sub(1);
            }
        } else if arg == "-n" || arg == "--lines" {
            i += 1;
            opts.page_rows_override = Some(args.get(i).context("-n requires line count")?.parse()?);
        } else if arg.starts_with('-')
            && arg.len() > 1
            && arg[1..].chars().all(|c| c.is_ascii_digit())
        {
            opts.page_rows_override = Some(arg[1..].parse()?);
        } else if arg.starts_with('-') && arg != "-" {
            for ch in arg[1..].chars() {
                match ch {
                    's' => opts.squeeze_blank = true,
                    'd' | 'c' | 'f' | 'p' | 'u' | 'l' => {} // accepted POSIX flags
                    _ => bail!("more: unrecognized option '-{ch}'"),
                }
            }
        } else {
            files.push(arg.clone());
        }
        i += 1;
    }

    run_pager(&files, &opts)
}

fn load_pager_lines(files: &[String], squeeze_blank: bool) -> Result<(String, Vec<String>)> {
    let inputs = if files.is_empty() {
        vec!["-".to_string()]
    } else {
        expand_file_args(files)
    };
    let title = if files.is_empty() {
        "(stdin)".to_string()
    } else {
        files.join(", ")
    };

    let mut lines = Vec::new();
    let mut prev_blank = false;
    for path in &inputs {
        if inputs.len() > 1 {
            lines.push(format!("==> {path} <=="));
        }
        let mut reader = open_input(path)?;
        let mut buf = String::new();
        loop {
            buf.clear();
            let n = reader.read_line(&mut buf)?;
            if n == 0 {
                break;
            }
            let clean = buf.trim_end_matches(['\r', '\n']).to_string();
            let is_blank = clean.trim().is_empty();
            if squeeze_blank && is_blank && prev_blank {
                continue;
            }
            prev_blank = is_blank;
            lines.push(clean);
        }
    }
    Ok((title, lines))
}

fn run_pager(files: &[String], opts: &PagerOpts) -> AppResult {
    let (title, lines) = load_pager_lines(files, opts.squeeze_blank)?;

    // Non-TTY stdout (piped): stream directly like GNU less / POSIX more
    if !stdout_is_tty() {
        let stdout = io::stdout();
        let mut out = io::BufWriter::new(stdout.lock());
        for line in lines.iter().skip(opts.start_line) {
            writeln!(out, "{line}")?;
        }
        out.flush()?;
        return Ok(0);
    }

    let (_, term_h) = terminal::size().unwrap_or((80, 24));
    let view_h = opts
        .page_rows_override
        .unwrap_or_else(|| (term_h as usize).saturating_sub(1).max(1));

    if opts.quit_if_one_screen && lines.len() <= view_h && opts.start_line == 0 {
        let stdout = io::stdout();
        let mut out = io::BufWriter::new(stdout.lock());
        for (idx, line) in lines.iter().enumerate() {
            if opts.line_numbers {
                writeln!(out, "{:>6}  {line}", idx + 1)?;
            } else {
                writeln!(out, "{line}")?;
            }
        }
        out.flush()?;
        return Ok(0);
    }

    let mut stdout = io::stdout();
    terminal::enable_raw_mode()?;
    if !opts.no_alt_screen {
        let _ = execute!(stdout, terminal::EnterAlternateScreen, cursor::Hide);
    }

    let res = pager_event_loop(&mut stdout, &title, &lines, opts);

    if !opts.no_alt_screen {
        let _ = execute!(stdout, cursor::Show, terminal::LeaveAlternateScreen);
    }
    let _ = terminal::disable_raw_mode();
    res
}

fn pager_event_loop(
    stdout: &mut io::Stdout,
    title: &str,
    lines: &[String],
    opts: &PagerOpts,
) -> AppResult {
    let mut top: usize = opts.start_line.min(lines.len().saturating_sub(1));
    let mut search_pat: Option<String> = opts.initial_search.clone();
    let mut search_forward = true;
    let mut status_msg = String::new();

    if let Some(ref pat) = search_pat {
        if let Some(found) = find_next_match(lines, top, pat, true, opts.ignore_case) {
            top = found;
        } else {
            status_msg = format!("Pattern not found: {pat}");
        }
    }

    loop {
        let (cols, rows) = terminal::size().unwrap_or((80, 24));
        let cols = cols as usize;
        let view_h = opts
            .page_rows_override
            .unwrap_or_else(|| (rows as usize).saturating_sub(1).max(1))
            .min((rows as usize).saturating_sub(1).max(1));
        let max_top = lines.len().saturating_sub(view_h);
        if top > max_top {
            top = max_top;
        }

        queue!(
            stdout,
            cursor::MoveTo(0, 0),
            terminal::Clear(ClearType::All)
        )?;
        for row in 0..view_h {
            queue!(stdout, cursor::MoveTo(0, row as u16))?;
            if let Some(line) = lines.get(top + row) {
                let mut rendered = if opts.line_numbers {
                    format!("{:>6}  {line}", top + row + 1)
                } else {
                    line.clone()
                };
                if opts.chop_long_lines || !rendered.contains('\x1b') {
                    // Safely clamp visible chars to terminal width to prevent messy double-wraps
                    if rendered.chars().count() > cols {
                        rendered = rendered.chars().take(cols).collect();
                    }
                }
                stdout.write_all(rendered.as_bytes())?;
            } else {
                queue!(stdout, SetForegroundColor(Color::DarkGrey))?;
                stdout.write_all(b"~")?;
                queue!(stdout, ResetColor)?;
            }
        }

        // Status bar on last row
        let bottom_row = rows.saturating_sub(1);
        queue!(
            stdout,
            cursor::MoveTo(0, bottom_row),
            SetBackgroundColor(Color::White),
            SetForegroundColor(Color::Black)
        )?;
        let end_line = (top + view_h).min(lines.len());
        let pct = if lines.is_empty() {
            100
        } else {
            (end_line * 100) / lines.len()
        };
        let bar = if !status_msg.is_empty() {
            status_msg.clone()
        } else if opts.is_more {
            format!(
                "--More--({pct}%) [{title} lines {}-{}/{}]",
                top + 1,
                end_line,
                lines.len()
            )
        } else {
            format!(
                " {title}  lines {}-{}/{} ({pct}%)  [q:quit /:search]",
                top + 1,
                end_line,
                lines.len()
            )
        };
        let clipped: String = bar.chars().take(cols).collect();
        stdout.write_all(clipped.as_bytes())?;
        let pad = cols.saturating_sub(clipped.chars().count());
        for _ in 0..pad {
            stdout.write_all(b" ")?;
        }
        queue!(stdout, ResetColor)?;
        stdout.flush()?;
        status_msg.clear();

        if let Event::Key(KeyEvent {
            code, modifiers, ..
        }) = event::read()?
        {
            if modifiers.contains(KeyModifiers::CONTROL)
                && matches!(code, KeyCode::Char('c') | KeyCode::Char('d'))
            {
                if code == KeyCode::Char('c') {
                    break;
                }
                top = (top + (view_h / 2).max(1)).min(max_top);
                continue;
            }
            match code {
                KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => break,
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Enter => {
                    if opts.is_more && top >= max_top {
                        break;
                    }
                    top = (top + 1).min(max_top);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    top = top.saturating_sub(1);
                }
                KeyCode::PageDown | KeyCode::Char(' ') | KeyCode::Char('f') => {
                    if opts.is_more && top >= max_top {
                        break;
                    }
                    top = (top + view_h).min(max_top);
                }
                KeyCode::PageUp | KeyCode::Char('b') => {
                    top = top.saturating_sub(view_h);
                }
                KeyCode::Char('d') => {
                    top = (top + (view_h / 2).max(1)).min(max_top);
                }
                KeyCode::Char('u') => {
                    top = top.saturating_sub((view_h / 2).max(1));
                }
                KeyCode::Home | KeyCode::Char('g') => top = 0,
                KeyCode::End | KeyCode::Char('G') => top = max_top,
                KeyCode::Char('/') | KeyCode::Char('?') => {
                    let forward = code == KeyCode::Char('/');
                    if let Some(pat) =
                        prompt_search(stdout, bottom_row, if forward { '/' } else { '?' })?
                    {
                        if !pat.is_empty() {
                            search_pat = Some(pat.clone());
                            search_forward = forward;
                            let start = if forward {
                                top + 1
                            } else {
                                top.saturating_sub(1)
                            };
                            if let Some(idx) =
                                find_next_match(lines, start, &pat, forward, opts.ignore_case)
                            {
                                top = idx.min(max_top);
                            } else {
                                status_msg = format!("Pattern not found: {pat}");
                            }
                        }
                    }
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    if let Some(ref pat) = search_pat {
                        let forward = if code == KeyCode::Char('n') {
                            search_forward
                        } else {
                            !search_forward
                        };
                        let start = if forward {
                            top + 1
                        } else {
                            top.saturating_sub(1)
                        };
                        if let Some(idx) =
                            find_next_match(lines, start, pat, forward, opts.ignore_case)
                        {
                            top = idx.min(max_top);
                        } else {
                            status_msg = format!("No more matches for: {pat}");
                        }
                    }
                }
                _ => {}
            }
        }
    }

    Ok(0)
}

fn prompt_search(stdout: &mut io::Stdout, row: u16, prefix: char) -> Result<Option<String>> {
    let mut input = String::new();
    let _ = execute!(stdout, cursor::Show);
    loop {
        queue!(
            stdout,
            cursor::MoveTo(0, row),
            terminal::Clear(ClearType::CurrentLine)
        )?;
        write!(stdout, "{prefix}{input}")?;
        stdout.flush()?;

        if let Event::Key(KeyEvent { code, .. }) = event::read()? {
            match code {
                KeyCode::Enter => {
                    let _ = execute!(stdout, cursor::Hide);
                    return Ok(Some(input));
                }
                KeyCode::Esc => {
                    let _ = execute!(stdout, cursor::Hide);
                    return Ok(None);
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) => input.push(c),
                _ => {}
            }
        }
    }
}

fn find_next_match(
    lines: &[String],
    start: usize,
    pat: &str,
    forward: bool,
    ignore_case: bool,
) -> Option<usize> {
    let re = RegexBuilder::new(pat)
        .case_insensitive(ignore_case)
        .build()
        .ok()?;
    if forward {
        for (i, line) in lines.iter().enumerate().skip(start) {
            if re.is_match(line) {
                return Some(i);
            }
        }
    } else if !lines.is_empty() {
        let mut i = start.min(lines.len() - 1);
        loop {
            if re.is_match(&lines[i]) {
                return Some(i);
            }
            if i == 0 {
                break;
            }
            i -= 1;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// watch
// ---------------------------------------------------------------------------

pub fn run_watch(args: &[String]) -> AppResult {
    let mut interval = Duration::from_secs(2);
    let mut diff_highlight = false;
    let mut no_title = false;
    let mut errexit = false;
    let mut chgexit = false;
    let mut exec_direct = false;
    let mut cmd_parts: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: watch [OPTIONS] COMMAND [ARGS...]");
            println!("  -n, --interval SEC   Seconds to wait between updates (default: 2)");
            println!("  -d, --differences    Highlight changes between updates");
            println!("  -t, --no-title       Turn off header showing interval and command");
            println!("  -e, --errexit        Exit if command has a non-zero exit");
            println!("  -g, --chgexit        Exit when output from command changes");
            println!("  -x, --exec           Execute command directly without cmd /C");
            return Ok(0);
        }
        if cmd_parts.is_empty() && arg.starts_with('-') {
            match arg.as_str() {
                "-n" | "--interval" => {
                    i += 1;
                    let s = args.get(i).context("-n requires an interval")?;
                    interval = parse_duration(s)?;
                }
                "-d" | "--differences" => diff_highlight = true,
                "-t" | "--no-title" => no_title = true,
                "-e" | "--errexit" => errexit = true,
                "-g" | "--chgexit" => chgexit = true,
                "-x" | "--exec" => exec_direct = true,
                "-c" | "--color" => {}
                s if s.starts_with("-n") && s.len() > 2 => {
                    interval = parse_duration(&s[2..])?;
                }
                other => bail!("watch: unrecognized option '{other}'"),
            }
        } else {
            cmd_parts.push(arg.clone());
        }
        i += 1;
    }

    if cmd_parts.is_empty() {
        bail!("watch: missing command");
    }

    let cmd_display = cmd_parts.join(" ");
    let mut stdout = io::stdout();
    let is_tty = stdout_is_tty();
    if is_tty {
        terminal::enable_raw_mode()?;
        let _ = execute!(stdout, terminal::EnterAlternateScreen, cursor::Hide);
    }

    let mut prev_lines: Option<Vec<String>> = None;
    let mut exit_code = 0;

    'watch_loop: loop {
        let output = if exec_direct {
            Command::new(posixbox_common::resolve_command(&cmd_parts[0]))
                .args(&cmd_parts[1..])
                .output()
        } else {
            Command::new("cmd").arg("/C").arg(&cmd_display).output()
        };

        let (code, text) = match output {
            Ok(out) => {
                let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
                if !out.stderr.is_empty() {
                    combined.push_str(&String::from_utf8_lossy(&out.stderr));
                }
                (out.status.code().unwrap_or(1), combined)
            }
            Err(e) => (127, format!("watch: failed to run command: {e}\n")),
        };

        let cur_lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();

        if is_tty {
            let (cols, rows) = terminal::size().unwrap_or((80, 24));
            let cols = cols as usize;
            let rows = rows as usize;
            queue!(
                stdout,
                cursor::MoveTo(0, 0),
                terminal::Clear(ClearType::All)
            )?;
            let mut row_cursor = 0usize;
            if !no_title {
                let hdr = format!(
                    "Every {:.1}s: {}    (exit {}) [q to quit]",
                    interval.as_secs_f64(),
                    cmd_display,
                    code
                );
                let clipped: String = hdr.chars().take(cols).collect();
                queue!(stdout, SetAttribute(Attribute::Bold))?;
                stdout.write_all(clipped.as_bytes())?;
                queue!(stdout, SetAttribute(Attribute::Reset))?;
                row_cursor = 2;
            }

            for (idx, line) in cur_lines.iter().enumerate() {
                if row_cursor >= rows {
                    break;
                }
                queue!(stdout, cursor::MoveTo(0, row_cursor as u16))?;
                if diff_highlight {
                    let prev_chars: Vec<char> = prev_lines
                        .as_ref()
                        .and_then(|p| p.get(idx))
                        .map(|s| s.chars().collect())
                        .unwrap_or_default();
                    for (ci, ch) in line.chars().take(cols).enumerate() {
                        let changed = prev_lines.is_some() && prev_chars.get(ci) != Some(&ch);
                        if changed {
                            queue!(stdout, SetAttribute(Attribute::Reverse))?;
                            write!(stdout, "{ch}")?;
                            queue!(stdout, SetAttribute(Attribute::NoReverse))?;
                        } else {
                            write!(stdout, "{ch}")?;
                        }
                    }
                } else {
                    let clipped: String = line.chars().take(cols).collect();
                    stdout.write_all(clipped.as_bytes())?;
                }
                row_cursor += 1;
            }
            stdout.flush()?;
        } else {
            write!(stdout, "{text}")?;
            stdout.flush()?;
            break;
        }

        if chgexit && prev_lines.as_ref().is_some_and(|p| p != &cur_lines) {
            exit_code = code;
            break;
        }
        if errexit && code != 0 {
            exit_code = code;
            break;
        }
        prev_lines = Some(cur_lines);

        // Sleep until next tick, checking for `q` / `Ctrl-C`
        let deadline = Instant::now() + interval;
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            let poll_dur = rem.min(Duration::from_millis(100));
            if event::poll(poll_dur)? {
                if let Event::Key(KeyEvent {
                    code: k,
                    modifiers: m,
                    ..
                }) = event::read()?
                {
                    if k == KeyCode::Char('q')
                        || k == KeyCode::Esc
                        || (m.contains(KeyModifiers::CONTROL) && k == KeyCode::Char('c'))
                    {
                        break 'watch_loop;
                    }
                }
            }
        }
    }

    if is_tty {
        let _ = execute!(stdout, cursor::Show, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
    Ok(exit_code)
}
