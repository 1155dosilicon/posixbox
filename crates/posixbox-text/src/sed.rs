//! Practical POSIX/GNU `sed` stream editor implementation.

use anyhow::{bail, Context, Result};
use posixbox_common::{expand_file_args, normalize_path, open_input, AppResult};
use regex::{Regex, RegexBuilder};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Cursor, Write};
use std::path::Path;

#[derive(Debug, Clone)]
enum Address {
    Line(usize),
    Step(usize, usize),
    Last,
    Regex(Option<Regex>),
}

#[derive(Debug, Clone)]
enum RangeEnd {
    Addr(Address),
    RelOffset(usize),
    MultipleOf(usize),
}

#[derive(Debug, Clone)]
enum AddrSpec {
    All,
    Single(Address),
    Range(Address, RangeEnd),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeState {
    Inactive,
    Active,
    ActiveUntil(usize),
}

#[derive(Debug, Clone)]
enum Action {
    Substitute {
        regex: Option<Regex>,
        replacement: String,
        global: bool,
        nth: Option<usize>,
        print: bool,
        write_file: Option<String>,
    },
    Delete,
    DeleteFirstLine,
    Print,
    PrintFirstLine,
    List(Option<usize>),
    Quit,
    LineNumber,
    Transliterate {
        src: Vec<char>,
        dst: Vec<char>,
    },
    Append(String),
    Insert(String),
    Change(String),
    ReadFile(String),
    ReadLine(String),
    WriteFile(String),
    HoldCopy,
    HoldAppend,
    GetCopy,
    GetAppend,
    Exchange,
    Next,
    NextAppend,
    Branch(Option<String>),
    TestBranch(Option<String>),
    NotTestBranch(Option<String>),
    Label,
    BlockJump(usize),
}

#[derive(Debug, Clone)]
struct Command {
    addr: AddrSpec,
    negate: bool,
    action: Action,
    range_state: RangeState,
}

#[derive(Debug, Clone)]
struct Script {
    cmds: Vec<Command>,
    labels: HashMap<String, usize>,
}

struct SedRecord {
    text: String,
    has_delim: bool,
}

enum QueuedOut {
    Line(String),
    Raw(Vec<u8>),
}

struct ExecFiles {
    write_files: HashMap<String, File>,
    read_line_files: HashMap<String, Option<Box<dyn BufRead>>>,
}

impl ExecFiles {
    fn open_for_script(script: &Script) -> Result<Self> {
        let mut write_files = HashMap::new();
        for cmd in &script.cmds {
            let wpath = match &cmd.action {
                Action::WriteFile(p) => Some(p.as_str()),
                Action::Substitute { write_file, .. } => write_file.as_deref(),
                _ => None,
            };
            if let Some(p) = wpath {
                if !is_sed_special_out(p) && !write_files.contains_key(p) {
                    let norm = normalize_path(p);
                    let f = File::create(norm.as_ref())
                        .with_context(|| format!("cannot open '{p}' for writing"))?;
                    write_files.insert(p.to_string(), f);
                }
            }
        }
        Ok(Self {
            write_files,
            read_line_files: HashMap::new(),
        })
    }

    fn write_record(
        &mut self,
        path: &str,
        text: &str,
        delim: u8,
        out: &mut dyn Write,
    ) -> Result<()> {
        if matches!(path, "/dev/stdout" | "/dev/fd/1") {
            out.write_all(text.as_bytes())?;
            out.write_all(&[delim])?;
        } else if matches!(path, "/dev/stderr" | "/dev/fd/2") {
            let mut err = io::stderr();
            err.write_all(text.as_bytes())?;
            err.write_all(&[delim])?;
        } else if let Some(f) = self.write_files.get_mut(path) {
            f.write_all(text.as_bytes())?;
            f.write_all(&[delim])?;
        }
        Ok(())
    }

    fn read_next_line(&mut self, path: &str, null_data: bool) -> Option<String> {
        let entry = self
            .read_line_files
            .entry(path.to_string())
            .or_insert_with(|| open_input(path).ok());
        let reader = entry.as_mut()?;
        let delim = if null_data { b'\0' } else { b'\n' };
        let mut raw = Vec::new();
        match reader.read_until(delim, &mut raw) {
            Ok(0) | Err(_) => None,
            Ok(_) => {
                if raw.ends_with(&[delim]) {
                    raw.pop();
                }
                if !null_data && raw.ends_with(b"\r") {
                    raw.pop();
                }
                Some(String::from_utf8_lossy(&raw).into_owned())
            }
        }
    }

    fn flush_all(&mut self) -> Result<()> {
        for f in self.write_files.values_mut() {
            f.flush()?;
        }
        Ok(())
    }
}

fn is_sed_special_out(path: &str) -> bool {
    matches!(
        path,
        "/dev/stdout" | "/dev/stderr" | "/dev/fd/1" | "/dev/fd/2"
    )
}

fn format_sed_io_err(path: &str, err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound => "No such file or directory".to_string(),
        io::ErrorKind::IsADirectory => "Is a directory".to_string(),
        io::ErrorKind::PermissionDenied => {
            if Path::new(path).is_dir() {
                "Is a directory".to_string()
            } else {
                "Permission denied".to_string()
            }
        }
        _ => err.to_string(),
    }
}

fn read_one_sed_record(reader: &mut dyn BufRead, null_data: bool) -> io::Result<Option<SedRecord>> {
    let delim = if null_data { b'\0' } else { b'\n' };
    let mut raw = Vec::new();
    let n = reader.read_until(delim, &mut raw)?;
    if n == 0 {
        return Ok(None);
    }
    let has_delim = raw.ends_with(&[delim]);
    if has_delim {
        raw.pop();
    }
    if !null_data && raw.ends_with(b"\r") {
        raw.pop();
    }
    Ok(Some(SedRecord {
        text: String::from_utf8_lossy(&raw).into_owned(),
        has_delim,
    }))
}

trait SedSource {
    fn next_record(&mut self) -> Result<Option<(SedRecord, bool)>>;
}

struct SliceRecordSource<'a> {
    records: &'a [SedRecord],
    idx: usize,
}

impl<'a> SliceRecordSource<'a> {
    fn new(records: &'a [SedRecord]) -> Self {
        Self { records, idx: 0 }
    }
}

impl SedSource for SliceRecordSource<'_> {
    fn next_record(&mut self) -> Result<Option<(SedRecord, bool)>> {
        if self.idx >= self.records.len() {
            return Ok(None);
        }
        let rec = SedRecord {
            text: self.records[self.idx].text.clone(),
            has_delim: self.records[self.idx].has_delim,
        };
        self.idx += 1;
        let is_last = self.idx >= self.records.len();
        Ok(Some((rec, is_last)))
    }
}

struct SedRecordStream<'a> {
    inputs: &'a [String],
    input_idx: usize,
    current_reader: Option<Box<dyn BufRead>>,
    current_path: String,
    peeked: Option<SedRecord>,
    null_data: bool,
    had_error: bool,
}

impl<'a> SedRecordStream<'a> {
    fn new(inputs: &'a [String], null_data: bool) -> Result<Self> {
        let mut s = Self {
            inputs,
            input_idx: 0,
            current_reader: None,
            current_path: String::new(),
            peeked: None,
            null_data,
            had_error: false,
        };
        s.peeked = s.pull_raw()?;
        Ok(s)
    }

    fn pull_raw(&mut self) -> Result<Option<SedRecord>> {
        loop {
            if self.current_reader.is_none() {
                if self.input_idx >= self.inputs.len() {
                    return Ok(None);
                }
                let path = self.inputs[self.input_idx].clone();
                self.input_idx += 1;
                if path == "-" || path == "/dev/stdin" || path == "/dev/fd/0" {
                    self.current_path = path;
                    self.current_reader = Some(Box::new(posixbox_common::StripLeadingBom::new(
                        BufReader::new(io::stdin()),
                    )));
                } else {
                    let norm = normalize_path(&path);
                    if Path::new(norm.as_ref()).is_dir() {
                        eprintln!("sed: read error on {path}: Is a directory");
                        self.had_error = true;
                        continue;
                    }
                    match File::open(norm.as_ref()) {
                        Ok(f) => {
                            self.current_path = path;
                            self.current_reader = Some(Box::new(BufReader::new(f)));
                        }
                        Err(e) => {
                            eprintln!("sed: can't read {path}: {}", format_sed_io_err(&path, &e));
                            self.had_error = true;
                            continue;
                        }
                    }
                }
            }
            let reader = self
                .current_reader
                .as_mut()
                .expect("current_reader is Some");
            match read_one_sed_record(reader.as_mut(), self.null_data) {
                Ok(Some(rec)) => return Ok(Some(rec)),
                Ok(None) => {
                    self.current_reader = None;
                    continue;
                }
                Err(e) => {
                    eprintln!(
                        "sed: read error on {}: {}",
                        self.current_path,
                        format_sed_io_err(&self.current_path, &e)
                    );
                    self.had_error = true;
                    self.current_reader = None;
                    continue;
                }
            }
        }
    }
}

impl SedSource for SedRecordStream<'_> {
    fn next_record(&mut self) -> Result<Option<(SedRecord, bool)>> {
        let Some(cur) = self.peeked.take() else {
            return Ok(None);
        };
        self.peeked = self.pull_raw()?;
        let is_last = self.peeked.is_none();
        Ok(Some((cur, is_last)))
    }
}

pub fn run(args: &[String]) -> AppResult {
    let mut quiet = false;
    let mut extended = false;
    let mut separate = false;
    let mut null_data = false;
    let mut in_place: Option<String> = None;
    let mut scripts: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();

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
            println!("Usage: sed [OPTIONS] [SCRIPT] [FILE...]");
            println!("  -n, --quiet, --silent        Suppress automatic printing of pattern space");
            println!(
                "  -e, --expression=SCRIPT      Add the script to the commands to be executed"
            );
            println!(
                "  -f, --file=SCRIPT_FILE       Add the contents of script-file to the commands"
            );
            println!("  -i, --in-place[=SUFFIX]      Edit files in place (optional backup suffix)");
            println!("  -E, -r, --regexp-extended    Use extended regular expressions");
            println!("  -s, --separate               Consider files as separate streams");
            println!("  -z, --null-data              Separate lines by NUL characters");
            println!("      --posix                  Accepted for GNU compatibility");
            println!("      --debug                  Accepted for GNU compatibility");
            println!("      --version                Output version information and exit");
            return Ok(0);
        }
        if !end_opts && (arg == "--version" || arg == "-V") {
            println!("sed (posixbox) {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }
        if !end_opts && arg.starts_with('-') && arg != "-" {
            if arg == "-n" || arg == "--quiet" || arg == "--silent" {
                quiet = true;
            } else if arg == "-E" || arg == "-r" || arg == "--regexp-extended" {
                extended = true;
            } else if arg == "-s" || arg == "--separate" {
                separate = true;
            } else if arg == "-z" || arg == "--null-data" {
                null_data = true;
            } else if arg == "-u" || arg == "--unbuffered" || arg == "--posix" || arg == "--debug" {
                // Accepted for GNU sed compatibility
            } else if arg == "-e" || arg == "--expression" {
                i += 1;
                scripts.push(args.get(i).context("-e requires a script")?.clone());
            } else if let Some(rest) = arg.strip_prefix("--expression=") {
                scripts.push(rest.to_string());
            } else if let Some(rest) = arg.strip_prefix("-e") {
                scripts.push(rest.to_string());
            } else if arg == "-f" || arg == "--file" {
                i += 1;
                let path = args.get(i).context("-f requires a script file")?;
                let content =
                    fs::read_to_string(path).with_context(|| format!("cannot read '{path}'"))?;
                scripts.push(content);
            } else if let Some(path) = arg.strip_prefix("--file=") {
                let content =
                    fs::read_to_string(path).with_context(|| format!("cannot read '{path}'"))?;
                scripts.push(content);
            } else if let Some(path) = arg.strip_prefix("-f") {
                let content =
                    fs::read_to_string(path).with_context(|| format!("cannot read '{path}'"))?;
                scripts.push(content);
            } else if arg == "-i" || arg == "--in-place" {
                in_place = Some(String::new());
                separate = true;
            } else if let Some(suffix) = arg.strip_prefix("-i") {
                in_place = Some(suffix.to_string());
                separate = true;
            } else if let Some(suffix) = arg.strip_prefix("--in-place=") {
                in_place = Some(suffix.to_string());
                separate = true;
            } else if !arg.starts_with("--") {
                let chars: Vec<(usize, char)> = arg[1..].char_indices().collect();
                let mut ci = 0;
                while ci < chars.len() {
                    let (byte_off, ch) = chars[ci];
                    let rest = &arg[1 + byte_off + ch.len_utf8()..];
                    match ch {
                        'n' => quiet = true,
                        'E' | 'r' => extended = true,
                        's' => separate = true,
                        'z' => null_data = true,
                        'u' => {}
                        'i' => {
                            in_place = Some(rest.to_string());
                            separate = true;
                            break;
                        }
                        'e' => {
                            if rest.is_empty() {
                                i += 1;
                                scripts.push(args.get(i).context("-e requires a script")?.clone());
                            } else {
                                scripts.push(rest.to_string());
                            }
                            break;
                        }
                        'f' => {
                            let path = if rest.is_empty() {
                                i += 1;
                                args.get(i).context("-f requires a script file")?.as_str()
                            } else {
                                rest
                            };
                            let content = fs::read_to_string(path)
                                .with_context(|| format!("cannot read '{path}'"))?;
                            scripts.push(content);
                            break;
                        }
                        _ => bail!("unrecognized option '-{ch}'"),
                    }
                    ci += 1;
                }
            } else {
                bail!("unrecognized option '{arg}'");
            }
        } else if scripts.is_empty() {
            scripts.push(arg.clone());
        } else {
            files.push(arg.clone());
        }
        i += 1;
    }

    if scripts.is_empty() {
        bail!("no script specified");
    }

    let combined = scripts.join("\n");
    let script = parse_script(&combined, extended)?;
    let mut exec_files = ExecFiles::open_for_script(&script)?;

    if let Some(ref backup_suffix) = in_place {
        if files.is_empty() {
            bail!("-i requires at least one file");
        }
        let expanded = expand_file_args(&files);
        let mut had_error = false;
        for path in &expanded {
            let bytes = match fs::read(path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("sed: can't read {path}: {}", format_sed_io_err(path, &e));
                    had_error = true;
                    continue;
                }
            };
            let mut reader = BufReader::new(Cursor::new(bytes));
            let records = read_sed_records(&mut reader, null_data)?;
            let mut out = Vec::new();
            let mut s = script.clone();
            execute_records(
                &records,
                &mut s,
                &mut exec_files,
                quiet,
                null_data,
                &mut out,
            )?;
            if !backup_suffix.is_empty() {
                fs::copy(path, format!("{path}{backup_suffix}"))?;
            }
            fs::write(path, &out).with_context(|| format!("cannot write '{path}'"))?;
        }
        exec_files.flush_all()?;
        return Ok(if had_error { 2 } else { 0 });
    }

    let inputs = if files.is_empty() {
        vec!["-".to_string()]
    } else {
        expand_file_args(&files)
    };

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut had_error = false;

    if separate {
        for path in &inputs {
            let mut stream = SedRecordStream::new(std::slice::from_ref(path), null_data)?;
            let mut s = script.clone();
            execute_stream(
                &mut stream,
                &mut s,
                &mut exec_files,
                quiet,
                null_data,
                &mut out,
            )?;
            if stream.had_error {
                had_error = true;
            }
        }
    } else {
        let mut stream = SedRecordStream::new(&inputs, null_data)?;
        let mut s = script;
        execute_stream(
            &mut stream,
            &mut s,
            &mut exec_files,
            quiet,
            null_data,
            &mut out,
        )?;
        if stream.had_error {
            had_error = true;
        }
    }

    exec_files.flush_all()?;
    out.flush()?;
    Ok(if had_error { 2 } else { 0 })
}

fn read_sed_records(reader: &mut dyn BufRead, null_data: bool) -> Result<Vec<SedRecord>> {
    let delim = if null_data { b'\0' } else { b'\n' };
    let mut records = Vec::new();
    loop {
        let mut raw = Vec::new();
        let n = reader.read_until(delim, &mut raw)?;
        if n == 0 {
            break;
        }
        let has_delim = raw.ends_with(&[delim]);
        if has_delim {
            raw.pop();
        }
        if !null_data && raw.ends_with(b"\r") {
            raw.pop();
        }
        records.push(SedRecord {
            text: String::from_utf8_lossy(&raw).into_owned(),
            has_delim,
        });
    }
    Ok(records)
}

fn bre_to_ere(pat: &str) -> String {
    let mut out = String::with_capacity(pat.len());
    let chars: Vec<char> = pat.chars().collect();
    let mut i = 0;
    let mut in_bracket = false;
    while i < chars.len() {
        let c = chars[i];
        if in_bracket {
            out.push(c);
            if c == ']' {
                in_bracket = false;
            }
            i += 1;
            continue;
        }
        if c == '[' {
            in_bracket = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            match next {
                '(' | ')' | '{' | '}' | '+' | '?' | '|' => {
                    out.push(next);
                    i += 2;
                    continue;
                }
                _ => {
                    out.push('\\');
                    out.push(next);
                    i += 2;
                    continue;
                }
            }
        }
        match c {
            '(' | ')' | '{' | '}' | '+' | '?' | '|' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

fn compile_sed_regex(pat: &str, extended: bool, case_insensitive: bool) -> Result<Regex> {
    let eff = if extended {
        pat.to_string()
    } else {
        bre_to_ere(pat)
    };
    RegexBuilder::new(&eff)
        .case_insensitive(case_insensitive)
        .dot_matches_new_line(true)
        .build()
        .with_context(|| format!("invalid sed regex '{pat}'"))
}

fn parse_script(script: &str, extended: bool) -> Result<Script> {
    let chars: Vec<char> = script.chars().collect();
    let mut pos = 0;
    let mut cmds = Vec::new();
    let mut labels = HashMap::new();

    parse_commands(&chars, &mut pos, extended, false, &mut cmds, &mut labels)?;

    for cmd in &cmds {
        let target = match &cmd.action {
            Action::Branch(t) | Action::TestBranch(t) | Action::NotTestBranch(t) => t.as_deref(),
            _ => None,
        };
        if let Some(lbl) = target {
            if !labels.contains_key(lbl) {
                bail!("can't find label for jump to '{lbl}'");
            }
        }
    }

    Ok(Script { cmds, labels })
}

fn parse_commands(
    chars: &[char],
    pos: &mut usize,
    extended: bool,
    in_block: bool,
    cmds: &mut Vec<Command>,
    labels: &mut HashMap<String, usize>,
) -> Result<()> {
    while *pos < chars.len() {
        // Skip whitespace, semicolons, and comments
        while *pos < chars.len() && (chars[*pos].is_whitespace() || chars[*pos] == ';') {
            *pos += 1;
        }
        if *pos >= chars.len() {
            break;
        }
        if chars[*pos] == '#' {
            while *pos < chars.len() && chars[*pos] != '\n' {
                *pos += 1;
            }
            continue;
        }
        if chars[*pos] == '}' {
            if in_block {
                *pos += 1;
                return Ok(());
            }
            bail!("unexpected '}}'");
        }

        let addr1 = parse_address(chars, pos, extended)?;
        skip_spaces(chars, pos);
        let addr = if let Some(a1) = addr1 {
            if *pos < chars.len() && chars[*pos] == ',' {
                *pos += 1;
                skip_spaces(chars, pos);
                let end = parse_range_end(chars, pos, extended)?;
                AddrSpec::Range(a1, end)
            } else {
                AddrSpec::Single(a1)
            }
        } else {
            AddrSpec::All
        };

        // Validate GNU address 0 usage: only valid as `0,/re/` (or `0,//`).
        let initial_range_state = match &addr {
            AddrSpec::Single(Address::Line(0)) => {
                bail!("invalid usage of line address 0");
            }
            AddrSpec::Range(Address::Line(0), RangeEnd::Addr(Address::Regex(_))) => {
                RangeState::Active
            }
            AddrSpec::Range(Address::Line(0), _)
            | AddrSpec::Range(_, RangeEnd::Addr(Address::Line(0))) => {
                bail!("invalid usage of line address 0");
            }
            _ => RangeState::Inactive,
        };

        skip_spaces(chars, pos);
        let negate = if *pos < chars.len() && chars[*pos] == '!' {
            *pos += 1;
            skip_spaces(chars, pos);
            true
        } else {
            false
        };

        if *pos >= chars.len() {
            bail!("missing command after address");
        }

        let cmd_ch = chars[*pos];
        *pos += 1;

        if cmd_ch == '{' {
            let jump_idx = cmds.len();
            cmds.push(Command {
                addr,
                negate,
                action: Action::BlockJump(0),
                range_state: initial_range_state,
            });
            parse_commands(chars, pos, extended, true, cmds, labels)?;
            let end_pc = cmds.len();
            cmds[jump_idx].action = Action::BlockJump(end_pc);
            continue;
        }

        if cmd_ch == ':' {
            let lbl = parse_label_arg(chars, pos);
            if lbl.is_empty() {
                bail!("empty label after ':'");
            }
            labels.insert(lbl, cmds.len());
            cmds.push(Command {
                addr: AddrSpec::All,
                negate: false,
                action: Action::Label,
                range_state: RangeState::Inactive,
            });
            continue;
        }

        let action = match cmd_ch {
            'd' => Action::Delete,
            'D' => Action::DeleteFirstLine,
            'p' => Action::Print,
            'P' => Action::PrintFirstLine,
            'l' => Action::List(parse_list_arg(chars, pos)?),
            'q' => Action::Quit,
            '=' => Action::LineNumber,
            's' => parse_substitute(chars, pos, extended)?,
            'y' => parse_transliterate(chars, pos)?,
            'a' => Action::Append(parse_text_arg(chars, pos)),
            'i' => Action::Insert(parse_text_arg(chars, pos)),
            'c' => Action::Change(parse_text_arg(chars, pos)),
            'r' => Action::ReadFile(parse_filename_arg(chars, pos, 'r')?),
            'R' => Action::ReadLine(parse_filename_arg(chars, pos, 'R')?),
            'w' => Action::WriteFile(parse_filename_arg(chars, pos, 'w')?),
            'h' => Action::HoldCopy,
            'H' => Action::HoldAppend,
            'g' => Action::GetCopy,
            'G' => Action::GetAppend,
            'x' => Action::Exchange,
            'n' => Action::Next,
            'N' => Action::NextAppend,
            'b' => {
                let lbl = parse_label_arg(chars, pos);
                Action::Branch(if lbl.is_empty() { None } else { Some(lbl) })
            }
            't' => {
                let lbl = parse_label_arg(chars, pos);
                Action::TestBranch(if lbl.is_empty() { None } else { Some(lbl) })
            }
            'T' => {
                let lbl = parse_label_arg(chars, pos);
                Action::NotTestBranch(if lbl.is_empty() { None } else { Some(lbl) })
            }
            other => bail!("unsupported command '{other}'"),
        };

        cmds.push(Command {
            addr,
            negate,
            action,
            range_state: initial_range_state,
        });
    }

    if in_block {
        bail!("unmatched '{{'");
    }
    Ok(())
}

fn parse_range_end(chars: &[char], pos: &mut usize, extended: bool) -> Result<RangeEnd> {
    if *pos < chars.len() && chars[*pos] == '+' {
        *pos += 1;
        let start = *pos;
        while *pos < chars.len() && chars[*pos].is_ascii_digit() {
            *pos += 1;
        }
        if *pos == start {
            bail!("expected line offset after '+'");
        }
        let s: String = chars[start..*pos].iter().collect();
        return Ok(RangeEnd::RelOffset(s.parse()?));
    }
    if *pos < chars.len() && chars[*pos] == '~' {
        *pos += 1;
        let start = *pos;
        while *pos < chars.len() && chars[*pos].is_ascii_digit() {
            *pos += 1;
        }
        if *pos == start {
            bail!("expected step number after '~'");
        }
        let s: String = chars[start..*pos].iter().collect();
        return Ok(RangeEnd::MultipleOf(s.parse()?));
    }
    let a2 = parse_address(chars, pos, extended)?.context("expected second address after ','")?;
    Ok(RangeEnd::Addr(a2))
}

fn parse_filename_arg(chars: &[char], pos: &mut usize, cmd_ch: char) -> Result<String> {
    skip_spaces(chars, pos);
    let start = *pos;
    while *pos < chars.len() && chars[*pos] != '\n' {
        *pos += 1;
    }
    let name: String = chars[start..*pos].iter().collect();
    let trimmed = name.trim_end_matches('\r').to_string();
    if trimmed.is_empty() {
        bail!("missing filename after '{cmd_ch}'");
    }
    Ok(trimmed)
}

fn parse_list_arg(chars: &[char], pos: &mut usize) -> Result<Option<usize>> {
    skip_spaces(chars, pos);
    let start = *pos;
    while *pos < chars.len() && chars[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if *pos == start {
        Ok(None)
    } else {
        let s: String = chars[start..*pos].iter().collect();
        Ok(Some(s.parse()?))
    }
}

fn parse_label_arg(chars: &[char], pos: &mut usize) -> String {
    skip_spaces(chars, pos);
    let start = *pos;
    while *pos < chars.len()
        && !chars[*pos].is_whitespace()
        && chars[*pos] != ';'
        && chars[*pos] != '}'
        && chars[*pos] != '#'
    {
        *pos += 1;
    }
    chars[start..*pos].iter().collect()
}

fn skip_spaces(chars: &[char], pos: &mut usize) {
    while *pos < chars.len() && (chars[*pos] == ' ' || chars[*pos] == '\t') {
        *pos += 1;
    }
}

fn parse_address(chars: &[char], pos: &mut usize, extended: bool) -> Result<Option<Address>> {
    if *pos >= chars.len() {
        return Ok(None);
    }
    if chars[*pos] == '$' {
        *pos += 1;
        return Ok(Some(Address::Last));
    }
    if chars[*pos].is_ascii_digit() {
        let start = *pos;
        while *pos < chars.len() && chars[*pos].is_ascii_digit() {
            *pos += 1;
        }
        let s: String = chars[start..*pos].iter().collect();
        let n: usize = s.parse()?;
        if *pos < chars.len() && chars[*pos] == '~' {
            *pos += 1;
            let step_start = *pos;
            while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                *pos += 1;
            }
            if *pos == step_start {
                bail!("expected step number after '~'");
            }
            let step_s: String = chars[step_start..*pos].iter().collect();
            let step: usize = step_s.parse()?;
            return Ok(Some(Address::Step(n, step)));
        }
        return Ok(Some(Address::Line(n)));
    }
    if chars[*pos] == '/' || (chars[*pos] == '\\' && *pos + 1 < chars.len()) {
        let delim = if chars[*pos] == '\\' {
            *pos += 1;
            let d = chars[*pos];
            *pos += 1;
            d
        } else {
            *pos += 1;
            '/'
        };
        let pat = read_delimited(chars, pos, delim)?;
        let case_insensitive = if *pos < chars.len() && (chars[*pos] == 'I' || chars[*pos] == 'i') {
            *pos += 1;
            true
        } else {
            false
        };
        if pat.is_empty() {
            if case_insensitive {
                bail!("cannot specify modifiers on empty regexp");
            }
            return Ok(Some(Address::Regex(None)));
        }
        let re = compile_sed_regex(&pat, extended, case_insensitive)?;
        return Ok(Some(Address::Regex(Some(re))));
    }
    Ok(None)
}

fn read_delimited(chars: &[char], pos: &mut usize, delim: char) -> Result<String> {
    let mut out = String::new();
    while *pos < chars.len() {
        let c = chars[*pos];
        if c == '\\' && *pos + 1 < chars.len() {
            let next = chars[*pos + 1];
            if next == delim {
                out.push(delim);
                *pos += 2;
                continue;
            }
            out.push('\\');
            out.push(next);
            *pos += 2;
            continue;
        }
        if c == delim {
            *pos += 1;
            return Ok(out);
        }
        out.push(c);
        *pos += 1;
    }
    bail!("unterminated delimiter '{delim}' in sed command");
}

fn parse_substitute(chars: &[char], pos: &mut usize, extended: bool) -> Result<Action> {
    if *pos >= chars.len() {
        bail!("incomplete 's' command");
    }
    let delim = chars[*pos];
    *pos += 1;
    let pat = read_delimited(chars, pos, delim)?;
    let repl = read_delimited(chars, pos, delim)?;

    let mut global = false;
    let mut print = false;
    let mut case_insensitive = false;
    let mut nth: Option<usize> = None;
    let mut write_file: Option<String> = None;

    while *pos < chars.len()
        && !chars[*pos].is_whitespace()
        && chars[*pos] != ';'
        && chars[*pos] != '}'
        && chars[*pos] != '#'
    {
        let c = chars[*pos];
        match c {
            'g' => {
                global = true;
                *pos += 1;
            }
            'p' => {
                print = true;
                *pos += 1;
            }
            'i' | 'I' => {
                case_insensitive = true;
                *pos += 1;
            }
            'w' => {
                *pos += 1;
                write_file = Some(parse_filename_arg(chars, pos, 'w')?);
                break;
            }
            '0'..='9' => {
                let start = *pos;
                while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                    *pos += 1;
                }
                let s: String = chars[start..*pos].iter().collect();
                nth = Some(s.parse()?);
            }
            _ => bail!("unknown flag '{c}' in 's' command"),
        }
    }

    let regex = if pat.is_empty() {
        if case_insensitive {
            bail!("cannot specify modifiers on empty regexp");
        }
        None
    } else {
        Some(compile_sed_regex(&pat, extended, case_insensitive)?)
    };

    Ok(Action::Substitute {
        regex,
        replacement: repl,
        global,
        nth,
        print,
        write_file,
    })
}

fn read_y_delimited(chars: &[char], pos: &mut usize, delim: char) -> Result<Vec<char>> {
    let mut out = Vec::new();
    while *pos < chars.len() {
        let c = chars[*pos];
        if c == '\\' && *pos + 1 < chars.len() {
            let next = chars[*pos + 1];
            *pos += 2;
            if next == delim {
                out.push(delim);
            } else {
                let decoded = match next {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'a' => '\x07',
                    'f' => '\x0c',
                    'v' => '\x0b',
                    '\\' => '\\',
                    other => other,
                };
                out.push(decoded);
            }
            continue;
        }
        if c == delim {
            *pos += 1;
            return Ok(out);
        }
        out.push(c);
        *pos += 1;
    }
    bail!("unterminated delimiter '{delim}' in sed 'y' command");
}

fn parse_transliterate(chars: &[char], pos: &mut usize) -> Result<Action> {
    if *pos >= chars.len() {
        bail!("incomplete 'y' command");
    }
    let delim = chars[*pos];
    *pos += 1;
    let src = read_y_delimited(chars, pos, delim)?;
    let dst = read_y_delimited(chars, pos, delim)?;
    if src.len() != dst.len() {
        bail!("'y' transform strings have different lengths");
    }
    Ok(Action::Transliterate { src, dst })
}

fn parse_text_arg(chars: &[char], pos: &mut usize) -> String {
    if *pos < chars.len() && chars[*pos] == '\\' {
        *pos += 1;
        if *pos < chars.len() && chars[*pos] == '\n' {
            *pos += 1;
        }
    } else if *pos < chars.len() && (chars[*pos] == ' ' || chars[*pos] == '\t') {
        *pos += 1;
    }
    let start = *pos;
    while *pos < chars.len() && chars[*pos] != '\n' {
        *pos += 1;
    }
    chars[start..*pos].iter().collect()
}

fn addr_matches(
    addr: &Address,
    line_no: usize,
    is_last: bool,
    pattern_space: &str,
    last_regex: &mut Option<Regex>,
) -> Result<bool> {
    match addr {
        Address::Line(n) => Ok(line_no == *n),
        Address::Step(first, step) => Ok(if *step == 0 {
            line_no == *first
        } else {
            line_no >= *first && (line_no - *first).is_multiple_of(*step)
        }),
        Address::Last => Ok(is_last),
        Address::Regex(Some(re)) => {
            *last_regex = Some(re.clone());
            Ok(re.is_match(pattern_space))
        }
        Address::Regex(None) => {
            let re = last_regex
                .as_ref()
                .context("no previous regular expression")?;
            Ok(re.is_match(pattern_space))
        }
    }
}

fn command_matches(
    cmd: &mut Command,
    line_no: usize,
    is_last: bool,
    pattern_space: &str,
    last_regex: &mut Option<Regex>,
) -> Result<bool> {
    let raw = match &cmd.addr {
        AddrSpec::All => true,
        AddrSpec::Single(a) => addr_matches(a, line_no, is_last, pattern_space, last_regex)?,
        AddrSpec::Range(a1, end) => match cmd.range_state {
            RangeState::Inactive => {
                if addr_matches(a1, line_no, is_last, pattern_space, last_regex)? {
                    cmd.range_state = match end {
                        RangeEnd::Addr(a2) => {
                            if let Address::Line(end_line) = a2 {
                                if line_no >= *end_line {
                                    RangeState::Inactive
                                } else {
                                    RangeState::Active
                                }
                            } else {
                                RangeState::Active
                            }
                        }
                        RangeEnd::RelOffset(n) => {
                            if *n == 0 {
                                RangeState::Inactive
                            } else {
                                RangeState::ActiveUntil(line_no.saturating_add(*n))
                            }
                        }
                        RangeEnd::MultipleOf(n) => {
                            if *n == 0 {
                                RangeState::Inactive
                            } else {
                                let target = line_no.saturating_add(*n - (line_no % *n));
                                RangeState::ActiveUntil(target)
                            }
                        }
                    };
                    true
                } else {
                    false
                }
            }
            RangeState::Active => {
                if let RangeEnd::Addr(a2) = end {
                    let ended = addr_matches(a2, line_no, is_last, pattern_space, last_regex)?
                        || matches!(a2, Address::Line(el) if line_no >= *el);
                    if ended {
                        cmd.range_state = RangeState::Inactive;
                    }
                }
                true
            }
            RangeState::ActiveUntil(target) => {
                if line_no >= target {
                    cmd.range_state = RangeState::Inactive;
                }
                true
            }
        },
    };
    Ok(if cmd.negate { !raw } else { raw })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaseMode {
    None,
    Upper,
    Lower,
}

fn expand_sed_replacement(repl: &str, caps: &regex::Captures<'_>) -> String {
    let mut out = String::with_capacity(repl.len());
    let chars: Vec<char> = repl.chars().collect();
    let mut persistent = CaseMode::None;
    let mut oneshot = CaseMode::None;

    let push_char = |out: &mut String, c: char, persistent: CaseMode, oneshot: &mut CaseMode| {
        let mode = if *oneshot != CaseMode::None {
            let m = *oneshot;
            *oneshot = CaseMode::None;
            m
        } else {
            persistent
        };
        match mode {
            CaseMode::None => out.push(c),
            CaseMode::Upper => {
                for uc in c.to_uppercase() {
                    out.push(uc);
                }
            }
            CaseMode::Lower => {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    };

    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '&' {
            if let Some(m) = caps.get(0) {
                for ch in m.as_str().chars() {
                    push_char(&mut out, ch, persistent, &mut oneshot);
                }
            }
            i += 1;
        } else if c == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            match next {
                'U' => {
                    persistent = CaseMode::Upper;
                    oneshot = CaseMode::None;
                }
                'L' => {
                    persistent = CaseMode::Lower;
                    oneshot = CaseMode::None;
                }
                'E' => {
                    persistent = CaseMode::None;
                    oneshot = CaseMode::None;
                }
                'u' => {
                    oneshot = CaseMode::Upper;
                }
                'l' => {
                    oneshot = CaseMode::Lower;
                }
                '0'..='9' => {
                    let group = (next as u8 - b'0') as usize;
                    if let Some(m) = caps.get(group) {
                        for ch in m.as_str().chars() {
                            push_char(&mut out, ch, persistent, &mut oneshot);
                        }
                    }
                }
                'n' => push_char(&mut out, '\n', persistent, &mut oneshot),
                't' => push_char(&mut out, '\t', persistent, &mut oneshot),
                'r' => push_char(&mut out, '\r', persistent, &mut oneshot),
                '&' | '\\' => push_char(&mut out, next, persistent, &mut oneshot),
                _ => push_char(&mut out, next, persistent, &mut oneshot),
            }
            i += 2;
        } else {
            push_char(&mut out, c, persistent, &mut oneshot);
            i += 1;
        }
    }
    out
}

fn apply_substitute(
    input: &str,
    re: &Regex,
    repl: &str,
    global: bool,
    nth: Option<usize>,
) -> (String, bool) {
    let mut result = String::with_capacity(input.len());
    let mut last_end = 0usize;
    let mut count = 0usize;
    let mut replaced = false;

    for caps in re.captures_iter(input) {
        let m = caps.get(0).unwrap();
        count += 1;
        let should_replace = match (global, nth) {
            (true, None) => true,
            (true, Some(n)) => count >= n,
            (false, None) => count == 1,
            (false, Some(n)) => count == n,
        };
        if should_replace {
            result.push_str(&input[last_end..m.start()]);
            result.push_str(&expand_sed_replacement(repl, &caps));
            last_end = m.end();
            replaced = true;
            if !global && nth.is_none_or(|n| count >= n) {
                break;
            }
        }
    }
    if replaced {
        result.push_str(&input[last_end..]);
        (result, true)
    } else {
        (input.to_string(), false)
    }
}

fn write_line_delim(out: &mut dyn Write, text: &str, delim: u8) -> Result<()> {
    out.write_all(text.as_bytes())?;
    out.write_all(&[delim])?;
    Ok(())
}

fn flush_append_queue(queue: &mut Vec<QueuedOut>, out: &mut dyn Write, delim: u8) -> Result<()> {
    for item in queue.drain(..) {
        match item {
            QueuedOut::Line(text) => write_line_delim(out, &text, delim)?,
            QueuedOut::Raw(bytes) => out.write_all(&bytes)?,
        }
    }
    Ok(())
}

fn write_sed_list(pat: &str, wrap: usize, delim: u8, out: &mut dyn Write) -> Result<()> {
    let mut col = 0usize;
    for &b in pat.as_bytes() {
        let tok: Cow<'static, str> = match b {
            b'\\' => "\\\\".into(),
            0x07 => "\\a".into(),
            0x08 => "\\b".into(),
            0x0c => "\\f".into(),
            b'\n' => "\\n".into(),
            b'\r' => "\\r".into(),
            b'\t' => "\\t".into(),
            0x0b => "\\v".into(),
            0x20..=0x7e => (b as char).to_string().into(),
            _ => format!("\\{b:03o}").into(),
        };
        let len = tok.len();
        if wrap > 0 && col + len >= wrap {
            out.write_all(b"\\\n")?;
            col = 0;
        }
        out.write_all(tok.as_bytes())?;
        col += len;
    }
    out.write_all(b"$")?;
    out.write_all(&[delim])?;
    Ok(())
}

fn execute_records(
    records: &[SedRecord],
    script: &mut Script,
    exec_files: &mut ExecFiles,
    quiet: bool,
    null_data: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let mut src = SliceRecordSource::new(records);
    execute_stream(&mut src, script, exec_files, quiet, null_data, out)
}

fn execute_stream(
    source: &mut dyn SedSource,
    script: &mut Script,
    exec_files: &mut ExecFiles,
    quiet: bool,
    null_data: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let delim = if null_data { b'\0' } else { b'\n' };
    let mut last_regex: Option<Regex> = None;
    let mut hold = String::new();
    let mut line_no = 0usize;

    while let Some((rec, mut is_last)) = source.next_record()? {
        line_no += 1;
        let mut pat = rec.text;
        let mut cur_has_delim = rec.has_delim;
        let mut deleted = false;
        let mut quit_now = false;
        let mut sub_made = false;
        let mut append_queue: Vec<QueuedOut> = Vec::new();
        let mut pc = 0usize;

        while pc < script.cmds.len() {
            if let Action::BlockJump(end_pc) = script.cmds[pc].action {
                if !command_matches(
                    &mut script.cmds[pc],
                    line_no,
                    is_last,
                    &pat,
                    &mut last_regex,
                )? {
                    pc = end_pc;
                } else {
                    pc += 1;
                }
                continue;
            }
            if matches!(script.cmds[pc].action, Action::Label) {
                pc += 1;
                continue;
            }
            if !command_matches(
                &mut script.cmds[pc],
                line_no,
                is_last,
                &pat,
                &mut last_regex,
            )? {
                pc += 1;
                continue;
            }

            let action = script.cmds[pc].action.clone();
            match action {
                Action::Delete => {
                    deleted = true;
                    break;
                }
                Action::DeleteFirstLine => {
                    if let Some(nl) = pat.find('\n') {
                        pat = pat[nl + 1..].to_string();
                        flush_append_queue(&mut append_queue, out, delim)?;
                        pc = 0;
                        continue;
                    } else {
                        deleted = true;
                        break;
                    }
                }
                Action::Print => {
                    write_line_delim(out, &pat, delim)?;
                    pc += 1;
                }
                Action::PrintFirstLine => {
                    let first_line = match pat.find('\n') {
                        Some(nl) => &pat[..nl],
                        None => &pat,
                    };
                    write_line_delim(out, first_line, delim)?;
                    pc += 1;
                }
                Action::List(wrap_opt) => {
                    write_sed_list(&pat, wrap_opt.unwrap_or(70), delim, out)?;
                    pc += 1;
                }
                Action::Quit => {
                    quit_now = true;
                    break;
                }
                Action::LineNumber => {
                    write_line_delim(out, &line_no.to_string(), delim)?;
                    pc += 1;
                }
                Action::Substitute {
                    regex,
                    replacement,
                    global,
                    nth,
                    print,
                    write_file,
                } => {
                    let active_re = match &regex {
                        Some(r) => {
                            last_regex = Some(r.clone());
                            r
                        }
                        None => last_regex
                            .as_ref()
                            .context("no previous regular expression")?,
                    };
                    let (next_pat, did_sub) =
                        apply_substitute(&pat, active_re, &replacement, global, nth);
                    pat = next_pat;
                    if did_sub {
                        sub_made = true;
                        if print {
                            write_line_delim(out, &pat, delim)?;
                        }
                        if let Some(ref wf) = write_file {
                            exec_files.write_record(wf, &pat, delim, out)?;
                        }
                    }
                    pc += 1;
                }
                Action::Transliterate { src, dst } => {
                    pat = pat
                        .chars()
                        .map(|c| {
                            src.iter()
                                .position(|&s| s == c)
                                .map(|i| dst[i])
                                .unwrap_or(c)
                        })
                        .collect();
                    pc += 1;
                }
                Action::Append(text) => {
                    append_queue.push(QueuedOut::Line(text));
                    pc += 1;
                }
                Action::Insert(text) => {
                    write_line_delim(out, &text, delim)?;
                    pc += 1;
                }
                Action::Change(text) => {
                    let emit = match &script.cmds[pc].addr {
                        AddrSpec::Range(_, _) => {
                            script.cmds[pc].range_state == RangeState::Inactive || is_last
                        }
                        _ => true,
                    };
                    if emit {
                        write_line_delim(out, &text, delim)?;
                    }
                    deleted = true;
                    break;
                }
                Action::ReadFile(path) => {
                    let norm = normalize_path(&path);
                    if let Ok(bytes) = fs::read(norm.as_ref()) {
                        if !bytes.is_empty() {
                            append_queue.push(QueuedOut::Raw(bytes));
                        }
                    }
                    pc += 1;
                }
                Action::ReadLine(path) => {
                    if let Some(line) = exec_files.read_next_line(&path, null_data) {
                        append_queue.push(QueuedOut::Line(line));
                    }
                    pc += 1;
                }
                Action::WriteFile(path) => {
                    exec_files.write_record(&path, &pat, delim, out)?;
                    pc += 1;
                }
                Action::HoldCopy => {
                    hold = pat.clone();
                    pc += 1;
                }
                Action::HoldAppend => {
                    hold.push('\n');
                    hold.push_str(&pat);
                    pc += 1;
                }
                Action::GetCopy => {
                    pat = hold.clone();
                    pc += 1;
                }
                Action::GetAppend => {
                    pat.push('\n');
                    pat.push_str(&hold);
                    pc += 1;
                }
                Action::Exchange => {
                    std::mem::swap(&mut pat, &mut hold);
                    pc += 1;
                }
                Action::Next => {
                    if !quiet {
                        out.write_all(pat.as_bytes())?;
                        if cur_has_delim || !is_last {
                            out.write_all(&[delim])?;
                        }
                    }
                    flush_append_queue(&mut append_queue, out, delim)?;
                    let Some((next_rec, next_is_last)) = source.next_record()? else {
                        deleted = true;
                        quit_now = true;
                        break;
                    };
                    line_no += 1;
                    is_last = next_is_last;
                    pat = next_rec.text;
                    cur_has_delim = next_rec.has_delim;
                    sub_made = false;
                    pc += 1;
                }
                Action::NextAppend => {
                    flush_append_queue(&mut append_queue, out, delim)?;
                    let Some((next_rec, next_is_last)) = source.next_record()? else {
                        quit_now = true;
                        break;
                    };
                    line_no += 1;
                    is_last = next_is_last;
                    pat.push('\n');
                    pat.push_str(&next_rec.text);
                    cur_has_delim = next_rec.has_delim;
                    pc += 1;
                }
                Action::Branch(target) => match target {
                    Some(lbl) => pc = script.labels[&lbl],
                    None => break,
                },
                Action::TestBranch(target) => {
                    if sub_made {
                        sub_made = false;
                        match target {
                            Some(lbl) => pc = script.labels[&lbl],
                            None => break,
                        }
                    } else {
                        pc += 1;
                    }
                }
                Action::NotTestBranch(target) => {
                    if !sub_made {
                        match target {
                            Some(lbl) => pc = script.labels[&lbl],
                            None => break,
                        }
                    } else {
                        sub_made = false;
                        pc += 1;
                    }
                }
                Action::Label | Action::BlockJump(_) => unreachable!(),
            }
        }

        if !deleted && !quiet {
            out.write_all(pat.as_bytes())?;
            if cur_has_delim || !is_last {
                out.write_all(&[delim])?;
            }
        }
        flush_append_queue(&mut append_queue, out, delim)?;
        if quit_now {
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval_sed(script: &str, input: &str, quiet: bool, extended: bool) -> String {
        let mut parsed = parse_script(script, extended).unwrap();
        let mut reader = BufReader::new(Cursor::new(input.as_bytes()));
        let records = read_sed_records(&mut reader, false).unwrap();
        let mut exec_files = ExecFiles::open_for_script(&parsed).unwrap();
        let mut out = Vec::new();
        execute_records(
            &records,
            &mut parsed,
            &mut exec_files,
            quiet,
            false,
            &mut out,
        )
        .unwrap();
        exec_files.flush_all().unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn substitute_global_and_backrefs() {
        assert_eq!(
            eval_sed("s/foo/bar/g", "foo baz foo\n", false, false),
            "bar baz bar\n"
        );
        assert_eq!(
            eval_sed(
                r"s/\([a-z]\+\)-\([0-9]\+\)/\2:\1/",
                "abc-42\n",
                false,
                false
            ),
            "42:abc\n"
        );
        assert_eq!(
            eval_sed("s|a/b|x/y|", "path=a/b\n", false, true),
            "path=x/y\n"
        );
    }

    #[test]
    fn ranges_delete_quiet_print_and_transliterate() {
        let text = "one\ntwo\nthree\nfour\n";
        assert_eq!(eval_sed("2,3d", text, false, false), "one\nfour\n");
        assert_eq!(eval_sed("/t/p", text, true, false), "two\nthree\n");
        assert_eq!(eval_sed("y/abc/XYZ/", "cab\n", false, false), "ZXY\n");
    }

    #[test]
    fn step_addresses_blocks_and_hold_flow() {
        let a_txt = "alpha 1 x\nbeta 2 y\ngamma 3 z\ndelta 4 w\nalpha 5 v\n";
        // 1. Step addresses
        assert_eq!(
            eval_sed("1~2p", a_txt, true, false),
            "alpha 1 x\ngamma 3 z\nalpha 5 v\n"
        );
        assert_eq!(
            eval_sed("0~2p", a_txt, true, false),
            "beta 2 y\ndelta 4 w\n"
        );
        assert_eq!(eval_sed("2~0p", a_txt, true, false), "beta 2 y\n");
        assert!(parse_script("1~p", false).is_err());

        // 2. Blocks (including nested & } right after command)
        assert_eq!(
            eval_sed("/a/{s/a/@/;p}", a_txt, true, false),
            "@lpha 1 x\nbet@ 2 y\ng@mma 3 z\ndelt@ 4 w\n@lpha 5 v\n"
        );
        assert_eq!(
            eval_sed("/a/{/1/{s/1/ONE/;p}}", a_txt, true, false),
            "alpha ONE x\n"
        );
        assert_eq!(
            eval_sed("1{s/alpha/ALPHA/}", "alpha\nbeta\n", false, false),
            "ALPHA\nbeta\n"
        );
        assert!(parse_script("{p", false).is_err());
        assert!(parse_script("p}", false).is_err());

        // 3. Hold space & flow commands: h H g G x n N D P b t T :label
        assert_eq!(
            eval_sed("h;n;G;p", a_txt, true, false),
            "beta 2 y\nalpha 1 x\ndelta 4 w\ngamma 3 z\n"
        );
        assert_eq!(
            eval_sed("1h; 1!H; ${g; s/\\n/-/g; p}", "a\nb\nc\n", true, false),
            "a-b-c\n"
        );
        assert_eq!(eval_sed("N;P;D", "a\nb\nc\n", false, false), "a\nb\nc\n");
        assert_eq!(eval_sed("N;P;D", "a\nb\nc\n", true, false), "a\nb\n");
        assert_eq!(
            eval_sed("1{h;d}; 2{x;G;p}", "first\nsecond\n", true, false),
            "first\nsecond\n"
        );
        assert_eq!(
            eval_sed("s/a/A/; t done; s/b/B/; :done", "a\nb\nc\n", false, false),
            "A\nB\nc\n"
        );
        assert_eq!(
            eval_sed("/b/b skip; s/^/>/; :skip", "a\nb\nc\n", false, false),
            ">a\nb\n>c\n"
        );
        assert!(parse_script("b missing", false).is_err());
    }

    #[test]
    fn round2_ranges_io_list_and_null_data() {
        // +N and ~N range ends
        assert_eq!(eval_sed("2,+1p", "a\nb\nc\nd\n", true, false), "b\nc\n");
        assert_eq!(eval_sed("2,+0p", "a\nb\nc\nd\n", true, false), "b\n");
        assert_eq!(
            eval_sed("2,~4p", "1\n2\n3\n4\n5\n6\n", true, false),
            "2\n3\n4\n"
        );
        assert_eq!(
            eval_sed("4,~4p", "1\n2\n3\n4\n5\n6\n7\n8\n", true, false),
            "4\n5\n6\n7\n8\n"
        );
        assert_eq!(eval_sed("2,~0p", "1\n2\n3\n", true, false), "2\n");

        // l command: escapes and 70-col wrapping
        assert_eq!(eval_sed("l", "l1\tx\nl2\n", true, false), "l1\\tx$\nl2$\n");
        assert_eq!(
            eval_sed("l", "a\\b\r\t\x01\x7f\n", true, false),
            "a\\\\b\\r\\t\\001\\177$\n"
        );
        let seventy = "A".repeat(70) + "\n";
        assert_eq!(
            eval_sed("l", &seventy, true, false),
            format!("{}\\\nA$\n", "A".repeat(69))
        );
        let sixty_nine = "A".repeat(69) + "\n";
        assert_eq!(
            eval_sed("l", &sixty_nine, true, false),
            format!("{}$\n", "A".repeat(69))
        );

        // r, R, w, s///w
        let dir = tempfile::tempdir().unwrap();
        let f1 = dir.path().join("f1.txt");
        let rf = dir.path().join("rf.txt");
        let w1 = dir.path().join("w1.txt");
        let w2 = dir.path().join("w2.txt");
        fs::write(&f1, "x\n").unwrap();
        fs::write(&rf, "r1\nr2\n").unwrap();
        let f1_s = f1.to_string_lossy().replace('\\', "/");
        let rf_s = rf.to_string_lossy().replace('\\', "/");
        let w1_s = w1.to_string_lossy().replace('\\', "/");
        let w2_s = w2.to_string_lossy().replace('\\', "/");

        assert_eq!(
            eval_sed(&format!("1r {f1_s}"), "a\nb\n", false, false),
            "a\nx\nb\n"
        );
        assert_eq!(
            eval_sed(&format!("R {rf_s}"), "a\nb\nc\n", false, false),
            "a\nr1\nb\nr2\nc\n"
        );
        assert_eq!(eval_sed(&format!("1w {w1_s}"), "a\nb\n", true, false), "");
        assert_eq!(fs::read_to_string(&w1).unwrap(), "a\n");
        assert_eq!(
            eval_sed(&format!("s/b/B/w {w2_s}"), "a\nb\n", true, false),
            ""
        );
        assert_eq!(fs::read_to_string(&w2).unwrap(), "B\n");
        assert_eq!(
            eval_sed("s/b/B/w /dev/stdout", "a\nb\n", true, false),
            "B\n"
        );

        // -z null-data mode
        let mut parsed = parse_script("s/^/>/", false).unwrap();
        let mut reader = BufReader::new(Cursor::new(b"a\0b\0".as_slice()));
        let recs = read_sed_records(&mut reader, true).unwrap();
        let mut exec_files = ExecFiles::open_for_script(&parsed).unwrap();
        let mut out = Vec::new();
        execute_records(&recs, &mut parsed, &mut exec_files, false, true, &mut out).unwrap();
        assert_eq!(out, b">a\0>b\0");
    }

    #[test]
    fn round3_zero_addr_empty_re_case_and_y_escapes() {
        let kv = "k1 v1\nk2 v2\nk1 v3\n";
        let l3 = "x\ny\nz\n";

        // 0,/re/ matches already on line 1 and stops after first match
        assert_eq!(
            eval_sed("0,/k1/s//K1/", kv, false, false),
            "K1 v1\nk2 v2\nk1 v3\n"
        );
        assert_eq!(eval_sed("0,/k1/p", kv, true, false), "k1 v1\n");
        assert_eq!(eval_sed("0,/k2/p", kv, true, false), "k1 v1\nk2 v2\n");
        assert_eq!(eval_sed("0,/k1/!p", kv, true, false), "k2 v2\nk1 v3\n");
        assert_eq!(eval_sed("0,/nomatch/p", kv, true, false), kv);
        assert_eq!(eval_sed("1,/k1/p", kv, true, false), kv);
        // Invalid uses of line address 0
        assert!(parse_script("0p", false).is_err());
        assert!(parse_script("0,2p", false).is_err());
        assert!(parse_script("0,$p", false).is_err());
        assert!(parse_script("0,+1p", false).is_err());

        // Empty regex // reuses last regex (addresses and s///)
        assert_eq!(eval_sed("/k2/{s//K2/;p}", kv, true, false), "K2 v2\n");
        assert_eq!(
            eval_sed("/k1/,//p", "x\nk1 a\nmid\nk1 b\ny\n", true, false),
            "k1 a\nmid\nk1 b\n"
        );
        assert_eq!(eval_sed("/x/!{s//Y/;p}", "a\nx\n", true, false), "a\n");
        assert!(parse_script("//Ip", false).is_err());
        assert!(parse_script("s//X/I", false).is_err());

        // Case escapes \U \L \E \u \l
        assert_eq!(
            eval_sed(r"s/(k)([0-9])/\U\1\E\2/", kv, false, true),
            "K1 v1\nK2 v2\nK1 v3\n"
        );
        assert_eq!(eval_sed(r"s/.*/\u&/", l3, false, false), "X\nY\nZ\n");
        assert_eq!(
            eval_sed(r"s/(\w+) (\w+)/\L\1 \U\2/", "ABC def\n", false, true),
            "abc DEF\n"
        );
        assert_eq!(
            eval_sed(r"s/(.*)/\U\l\1/", "hello WORLD\n", false, true),
            "hELLO WORLD\n"
        );
        assert_eq!(
            eval_sed(r"s/(.*)/\L\u\1/", "HELLO world\n", false, true),
            "Hello world\n"
        );
        assert_eq!(eval_sed(r"s/.*/\u\L&/", "aBC\n", false, false), "abc\n");
        assert_eq!(eval_sed(r"s/.*/\l\U&/", "Abc\n", false, false), "ABC\n");
        assert_eq!(
            eval_sed(r"s/(x?)(abc)/\u\1\2/", "abc\n", false, true),
            "Abc\n"
        );
        assert_eq!(eval_sed(r"s/abc/\u\Eabc/", "abc\n", false, false), "abc\n");
        assert_eq!(
            eval_sed(r"s/abc/\\Uabc/", "abc\n", false, false),
            "\\Uabc\n"
        );

        // y/src/dst/ escapes
        assert_eq!(eval_sed(r"N;y/\n/,/", "a\nb\n", false, false), "a,b\n");
        assert_eq!(eval_sed(r"y/\t/ /", "a\tb\n", false, false), "a b\n");
        assert_eq!(eval_sed(r"y/\\/\//", "a\\b\n", false, false), "a/b\n");
        assert_eq!(eval_sed(r"y/\//-/", "a/b\n", false, false), "a-b\n");
        assert_eq!(
            eval_sed(r"y/\a\f\v\r/AFVR/", "x\x07\x0c\x0b\ry\n", false, false),
            "xAFVRy\n"
        );
    }
}
