//! `strings`, `xxd`, and `hexdump` implementations.

use anyhow::{bail, Context, Result};
use posixbox_common::{expand_file_args, normalize_path, parse_size, AppResult};
use std::fs::File;
use std::io::{self, Read, Write};

// ---------------------------------------------------------------------------
// strings
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum StringsEncoding {
    Ascii7,
    Ascii8,
    Utf16Le,
    Utf16Be,
}

#[derive(Clone, Copy)]
enum OffsetRadix {
    None,
    Dec,
    Oct,
    Hex,
}

pub fn run_strings(args: &[String]) -> AppResult {
    let mut min_len: usize = 4;
    let mut radix = OffsetRadix::None;
    let mut print_filename = false;
    let mut encoding = StringsEncoding::Ascii7;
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
            println!("Usage: strings [OPTIONS] [FILE...]");
            println!("  -n N         Minimum string length (default: 4)");
            println!("  -t d|o|x     Print offset in decimal, octal, or hex");
            println!("  -f           Print file name before each string");
            println!("  -e s|S|l|b   Encoding: s=7-bit, S=8-bit, l=UTF-16LE, b=UTF-16BE");
            return Ok(0);
        }
        if !end_opts && arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-f" | "--print-file-name" => print_filename = true,
                "-a" | "--all" => {} // default: scan entire file
                "-n" | "--bytes" => {
                    i += 1;
                    min_len = args
                        .get(i)
                        .context("-n requires a length")?
                        .parse()
                        .context("invalid -n length")?;
                }
                "-t" | "--radix" => {
                    i += 1;
                    let r = args.get(i).context("-t requires d, o, or x")?;
                    radix = parse_radix(r)?;
                }
                "-e" | "--encoding" => {
                    i += 1;
                    let e = args.get(i).context("-e requires encoding")?;
                    encoding = parse_encoding(e)?;
                }
                _ if arg.starts_with("-n") && arg.len() > 2 => {
                    min_len = arg[2..].parse().context("invalid -n length")?;
                }
                _ if arg.starts_with("-t") && arg.len() > 2 => {
                    radix = parse_radix(&arg[2..])?;
                }
                _ if arg.starts_with("-e") && arg.len() > 2 => {
                    encoding = parse_encoding(&arg[2..])?;
                }
                _ if arg[1..].chars().all(|c| c.is_ascii_digit()) => {
                    min_len = arg[1..].parse()?;
                }
                _ => bail!("unrecognized option '{arg}'"),
            }
        } else {
            files.push(arg.clone());
        }
        i += 1;
    }

    if min_len == 0 {
        bail!("minimum length must be >= 1");
    }

    let inputs = if files.is_empty() {
        vec!["-".to_string()]
    } else {
        expand_file_args(&files)
    };

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for path in &inputs {
        let data = read_all_bytes(path)?;
        let found = extract_strings(&data, min_len, encoding);
        for (offset, text) in found {
            if print_filename {
                write!(out, "{path}: ")?;
            }
            match radix {
                OffsetRadix::None => {}
                OffsetRadix::Dec => write!(out, "{offset:7} ")?,
                OffsetRadix::Oct => write!(out, "{offset:7o} ")?,
                OffsetRadix::Hex => write!(out, "{offset:7x} ")?,
            }
            writeln!(out, "{text}")?;
        }
    }
    out.flush()?;
    Ok(0)
}

fn parse_radix(s: &str) -> Result<OffsetRadix> {
    match s {
        "d" => Ok(OffsetRadix::Dec),
        "o" => Ok(OffsetRadix::Oct),
        "x" => Ok(OffsetRadix::Hex),
        _ => bail!("invalid radix '{s}' (expected d, o, or x)"),
    }
}

fn parse_encoding(s: &str) -> Result<StringsEncoding> {
    match s {
        "s" => Ok(StringsEncoding::Ascii7),
        "S" => Ok(StringsEncoding::Ascii8),
        "l" => Ok(StringsEncoding::Utf16Le),
        "b" => Ok(StringsEncoding::Utf16Be),
        _ => bail!("invalid encoding '{s}' (expected s, S, l, or b)"),
    }
}

fn extract_strings(data: &[u8], min_len: usize, enc: StringsEncoding) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    match enc {
        StringsEncoding::Ascii7 | StringsEncoding::Ascii8 => {
            let allow_high = matches!(enc, StringsEncoding::Ascii8);
            let mut start = 0usize;
            let mut cur = String::new();
            for (idx, &b) in data.iter().enumerate() {
                let printable =
                    b == b'\t' || (0x20..=0x7e).contains(&b) || (allow_high && b >= 0xa0);
                if printable {
                    if cur.is_empty() {
                        start = idx;
                    }
                    cur.push(b as char);
                } else {
                    if cur.len() >= min_len {
                        out.push((start, std::mem::take(&mut cur)));
                    } else {
                        cur.clear();
                    }
                }
            }
            if cur.len() >= min_len {
                out.push((start, cur));
            }
        }
        StringsEncoding::Utf16Le | StringsEncoding::Utf16Be => {
            let le = matches!(enc, StringsEncoding::Utf16Le);
            let mut i = 0usize;
            let mut start = 0usize;
            let mut cur = String::new();
            while i + 1 < data.len() {
                let unit = if le {
                    u16::from_le_bytes([data[i], data[i + 1]])
                } else {
                    u16::from_be_bytes([data[i], data[i + 1]])
                };
                if unit == b'\t' as u16 || (0x20..=0x7e).contains(&unit) {
                    if cur.is_empty() {
                        start = i;
                    }
                    cur.push(char::from(unit as u8));
                    i += 2;
                } else {
                    if cur.len() >= min_len {
                        out.push((start, std::mem::take(&mut cur)));
                    } else {
                        cur.clear();
                    }
                    i += 2;
                }
            }
            if cur.len() >= min_len {
                out.push((start, cur));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// xxd
// ---------------------------------------------------------------------------

/// xxd numbers follow strtol(base 0): `0x..` hex, otherwise decimal (with K/M suffixes).
fn parse_xxd_num(spec: &str) -> Result<u64> {
    if let Some(hex) = spec.strip_prefix("0x").or_else(|| spec.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).with_context(|| format!("invalid number '{spec}'"));
    }
    parse_size(spec)
}

pub fn run_xxd(args: &[String]) -> AppResult {
    let mut cols: Option<usize> = None;
    let mut group: Option<usize> = None;
    let mut plain = false;
    let mut reverse = false;
    let mut uppercase = false;
    let mut c_include = false;
    let mut bits = false;
    let mut little_endian = false;
    let mut seek_spec: Option<String> = None;
    let mut display_add: usize = 0;
    let mut limit: Option<usize> = None;
    let mut positional = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: xxd [OPTIONS] [INFILE [OUTFILE]]");
            println!("  -b, -bits Binary digit dump (default 6 octets per line)");
            println!("  -c COLS   Format COLS octets per line (default 16; 6 for -b; 12 for -i)");
            println!("  -e        Little-endian dump (default group size 4)");
            println!("  -g BYTES  Group output by BYTES octets (default 2; 1 for -b; 4 for -e)");
            println!("  -l LEN    Stop after LEN octets");
            println!("  -s [+-]SEEK  Start at SEEK bytes offset (-SEEK counts from the end)");
            println!("  -o OFFSET Add OFFSET to the displayed file position");
            println!("  -p        Plain continuous hex dump");
            println!("  -r        Reverse hex dump into binary");
            println!("  -u        Use uppercase hex letters");
            println!("  -i        Output in C include file style");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-p" | "-ps" | "-postscript" | "-plain" => plain = true,
                "-r" | "-revert" => reverse = true,
                "-u" => uppercase = true,
                "-i" | "-include" => c_include = true,
                "-b" | "-bits" => bits = true,
                "-e" => little_endian = true,
                "-c" | "-cols" => {
                    i += 1;
                    cols = Some(args.get(i).context("-c requires value")?.parse()?);
                }
                "-g" | "-groupsize" => {
                    i += 1;
                    group = Some(args.get(i).context("-g requires value")?.parse()?);
                }
                "-l" | "-len" => {
                    i += 1;
                    limit =
                        Some(parse_xxd_num(args.get(i).context("-l requires value")?)? as usize);
                }
                "-s" | "-seek" => {
                    i += 1;
                    seek_spec = Some(args.get(i).context("-s requires value")?.clone());
                }
                "-o" | "-offset" => {
                    i += 1;
                    display_add =
                        parse_xxd_num(args.get(i).context("-o requires value")?)? as usize;
                }
                _ if arg.len() > 2 && arg.starts_with("-c") => {
                    cols = Some(arg[2..].parse()?);
                }
                _ if arg.len() > 2 && arg.starts_with("-g") => {
                    group = Some(arg[2..].parse()?);
                }
                _ if arg.len() > 2 && arg.starts_with("-l") => {
                    limit = Some(parse_xxd_num(&arg[2..])? as usize);
                }
                _ if arg.len() > 2 && arg.starts_with("-s") => {
                    seek_spec = Some(arg[2..].to_string());
                }
                _ if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 2 => {
                    // Combined short flags like `-rp`, `-pu`, `-bu`, `-eu`
                    for ch in arg[1..].chars() {
                        match ch {
                            'p' => plain = true,
                            'r' => reverse = true,
                            'u' => uppercase = true,
                            'i' => c_include = true,
                            'b' => bits = true,
                            'e' => little_endian = true,
                            _ => bail!("unrecognized option '-{ch}'"),
                        }
                    }
                }
                _ => bail!("unrecognized option '{arg}'"),
            }
        } else {
            positional.push(arg.clone());
        }
        i += 1;
    }

    if cols == Some(0) {
        bail!("columns must be >= 1");
    }

    let in_path = positional.first().map(|s| s.as_str()).unwrap_or("-");
    let raw = read_all_bytes(in_path)?;

    let mut out_writer: Box<dyn Write> = if let Some(out_path) = positional.get(1) {
        Box::new(io::BufWriter::new(
            File::create(normalize_path(out_path).as_ref())
                .with_context(|| format!("cannot create '{out_path}'"))?,
        ))
    } else {
        Box::new(io::BufWriter::new(io::stdout()))
    };

    if reverse {
        let decoded = xxd_reverse(&raw, plain)?;
        out_writer.write_all(&decoded)?;
        out_writer.flush()?;
        return Ok(0);
    }

    // `-s N` seeks from the start, `-s +N` likewise, `-s -N` seeks N bytes before the end.
    let seek: usize = match seek_spec.as_deref() {
        None => 0,
        Some(spec) => {
            if let Some(back) = spec.strip_prefix('-') {
                let back = parse_xxd_num(back)
                    .map_err(|_| anyhow::anyhow!("invalid seek '{spec}'"))?
                    as usize;
                raw.len().saturating_sub(back)
            } else {
                let fwd = spec.strip_prefix('+').unwrap_or(spec);
                parse_xxd_num(fwd).map_err(|_| anyhow::anyhow!("invalid seek '{spec}'"))? as usize
            }
        }
    };
    let display_base = seek + display_add;

    let slice = if seek >= raw.len() {
        &[][..]
    } else {
        let end = match limit {
            Some(l) => (seek + l).min(raw.len()),
            None => raw.len(),
        };
        &raw[seek..end]
    };

    if plain {
        let line_bytes = cols.unwrap_or(30);
        for chunk in slice.chunks(line_bytes) {
            for &b in chunk {
                if uppercase {
                    write!(out_writer, "{b:02X}")?;
                } else {
                    write!(out_writer, "{b:02x}")?;
                }
            }
            writeln!(out_writer)?;
        }
    } else if c_include {
        let line_bytes = cols.unwrap_or(12);
        let from_file = in_path != "-";
        let var_name = if from_file {
            let mut name: String = in_path
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            if name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                name.insert_str(0, "__");
            }
            name
        } else {
            String::new()
        };
        if from_file {
            writeln!(out_writer, "unsigned char {var_name}[] = {{")?;
        }
        for (chunk_idx, chunk) in slice.chunks(line_bytes).enumerate() {
            write!(out_writer, "  ")?;
            for (idx, &b) in chunk.iter().enumerate() {
                if idx > 0 {
                    write!(out_writer, ", ")?;
                }
                if uppercase {
                    write!(out_writer, "0x{b:02X}")?;
                } else {
                    write!(out_writer, "0x{b:02x}")?;
                }
            }
            let end_offset = chunk_idx * line_bytes + chunk.len();
            if end_offset < slice.len() {
                writeln!(out_writer, ",")?;
            } else {
                writeln!(out_writer)?;
            }
        }
        if from_file {
            writeln!(out_writer, "}};")?;
            writeln!(out_writer, "unsigned int {var_name}_len = {};", slice.len())?;
        }
    } else if bits {
        let eff_cols = cols.unwrap_or(6);
        let eff_group = group.unwrap_or(1);
        for (line_idx, chunk) in slice.chunks(eff_cols).enumerate() {
            let offset = display_base + line_idx * eff_cols;
            write!(out_writer, "{offset:08x}: ")?;

            let mut bits_str = String::new();
            for j in 0..eff_cols {
                if j < chunk.len() {
                    bits_str.push_str(&format!("{:08b}", chunk[j]));
                } else {
                    bits_str.push_str("        ");
                }
                if eff_group > 0 && (j + 1) % eff_group == 0 {
                    bits_str.push(' ');
                }
            }
            if eff_group == 0 || !eff_cols.is_multiple_of(eff_group) {
                bits_str.push(' ');
            }
            write!(out_writer, "{bits_str} ")?;
            for &b in chunk {
                let ch = if (0x20..=0x7e).contains(&b) {
                    b as char
                } else {
                    '.'
                };
                write!(out_writer, "{ch}")?;
            }
            writeln!(out_writer)?;
        }
    } else if little_endian {
        let eff_cols = cols.unwrap_or(16);
        let eff_group = group.unwrap_or(4);
        let g = if eff_group == 0 { 4 } else { eff_group };
        for (line_idx, chunk) in slice.chunks(eff_cols).enumerate() {
            let offset = display_base + line_idx * eff_cols;
            write!(out_writer, "{offset:08x}: ")?;

            let mut hex_str = String::new();
            let mut base = 0usize;
            while base < eff_cols {
                let grp_end = (base + g).min(eff_cols);
                for idx in (base..grp_end).rev() {
                    if idx < chunk.len() {
                        hex_str.push_str(&format!("{:02x}", chunk[idx]));
                    } else {
                        hex_str.push_str("  ");
                    }
                }
                hex_str.push(' ');
                base = grp_end;
            }
            write!(out_writer, "{hex_str} ")?;
            for &b in chunk {
                let ch = if (0x20..=0x7e).contains(&b) {
                    b as char
                } else {
                    '.'
                };
                write!(out_writer, "{ch}")?;
            }
            writeln!(out_writer)?;
        }
    } else {
        let eff_cols = cols.unwrap_or(16);
        let eff_group = group.unwrap_or(2);
        for (line_idx, chunk) in slice.chunks(eff_cols).enumerate() {
            let offset = display_base + line_idx * eff_cols;
            write!(out_writer, "{offset:08x}: ")?;

            let mut hex_str = String::new();
            for j in 0..eff_cols {
                if j < chunk.len() {
                    if uppercase {
                        hex_str.push_str(&format!("{:02X}", chunk[j]));
                    } else {
                        hex_str.push_str(&format!("{:02x}", chunk[j]));
                    }
                } else {
                    hex_str.push_str("  ");
                }
                if eff_group > 0 && (j + 1) % eff_group == 0 {
                    hex_str.push(' ');
                }
            }
            if eff_group == 0 || !eff_cols.is_multiple_of(eff_group) {
                hex_str.push(' ');
            }
            write!(out_writer, "{hex_str} ")?;
            for &b in chunk {
                let ch = if (0x20..=0x7e).contains(&b) {
                    b as char
                } else {
                    '.'
                };
                write!(out_writer, "{ch}")?;
            }
            writeln!(out_writer)?;
        }
    }

    out_writer.flush()?;
    Ok(0)
}

fn xxd_reverse(raw: &[u8], plain: bool) -> Result<Vec<u8>> {
    let text = String::from_utf8_lossy(raw);
    let mut out = Vec::new();
    if plain {
        let mut nibbles = Vec::new();
        for ch in text.chars() {
            if let Some(d) = ch.to_digit(16) {
                nibbles.push(d as u8);
            }
        }
        for pair in nibbles.chunks(2) {
            if pair.len() == 2 {
                out.push((pair[0] << 4) | pair[1]);
            }
        }
    } else {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let after_colon = match line.find(':') {
                Some(idx) => &line[idx + 1..],
                None => line,
            };
            // Stop at double-space separating hex from ASCII column
            let hex_part = after_colon.split("  ").next().unwrap_or(after_colon);
            let mut nibbles = Vec::new();
            for ch in hex_part.chars() {
                if let Some(d) = ch.to_digit(16) {
                    nibbles.push(d as u8);
                } else if !ch.is_whitespace() {
                    break;
                }
            }
            for pair in nibbles.chunks(2) {
                if pair.len() == 2 {
                    out.push((pair[0] << 4) | pair[1]);
                }
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// hexdump
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum HexdumpMode {
    Default16,
    Canonical, // -C
    OctalByte, // -b
    CharByte,  // -c
    Dec16,     // -d
    Oct16,     // -o
}

pub fn run_hexdump(args: &[String]) -> AppResult {
    let mut mode = HexdumpMode::Default16;
    let mut length: Option<usize> = None;
    let mut skip: usize = 0;
    let mut verbose = false;
    let mut files = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: hexdump [OPTIONS] [FILE...]");
            println!("  -C        Canonical hex+ASCII display");
            println!("  -b        One-byte octal display");
            println!("  -c        One-byte character display");
            println!("  -d        Two-byte decimal display");
            println!("  -o        Two-byte octal display");
            println!("  -x        Two-byte hexadecimal display (default)");
            println!("  -n LEN    Interpret only LEN bytes");
            println!("  -s OFF    Skip OFF bytes from start");
            println!("  -v        Display all input data (no '*' squeezing)");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-C" | "--canonical" => mode = HexdumpMode::Canonical,
                "-b" => mode = HexdumpMode::OctalByte,
                "-c" => mode = HexdumpMode::CharByte,
                "-d" => mode = HexdumpMode::Dec16,
                "-o" => mode = HexdumpMode::Oct16,
                "-x" => mode = HexdumpMode::Default16,
                "-v" | "--no-squeezing" => verbose = true,
                "-n" | "--length" => {
                    i += 1;
                    length = Some(parse_size(args.get(i).context("-n requires length")?)? as usize);
                }
                "-s" | "--skip" => {
                    i += 1;
                    skip = parse_size(args.get(i).context("-s requires offset")?)? as usize;
                }
                _ if arg.starts_with("-n") && arg.len() > 2 => {
                    length = Some(parse_size(&arg[2..])? as usize);
                }
                _ if arg.starts_with("-s") && arg.len() > 2 => {
                    skip = parse_size(&arg[2..])? as usize;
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

    let mut data = Vec::new();
    for path in &inputs {
        data.extend_from_slice(&read_all_bytes(path)?);
    }

    let slice = if skip >= data.len() {
        &[][..]
    } else {
        let end = match length {
            Some(l) => (skip + l).min(data.len()),
            None => data.len(),
        };
        &data[skip..end]
    };

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    let mut prev_chunk: Option<&[u8]> = None;
    let mut squeezed = false;

    for (line_idx, chunk) in slice.chunks(16).enumerate() {
        if !verbose && prev_chunk == Some(chunk) && chunk.len() == 16 {
            if !squeezed {
                writeln!(out, "*")?;
                squeezed = true;
            }
            continue;
        }
        squeezed = false;
        prev_chunk = Some(chunk);

        let offset = skip + line_idx * 16;
        match mode {
            HexdumpMode::Canonical => {
                write!(out, "{offset:08x}  ")?;
                for j in 0..16 {
                    if j == 8 {
                        write!(out, " ")?;
                    }
                    if j < chunk.len() {
                        write!(out, "{:02x} ", chunk[j])?;
                    } else {
                        write!(out, "   ")?;
                    }
                }
                write!(out, " |")?;
                for &b in chunk {
                    let ch = if (0x20..=0x7e).contains(&b) {
                        b as char
                    } else {
                        '.'
                    };
                    write!(out, "{ch}")?;
                }
                writeln!(out, "|")?;
            }
            HexdumpMode::Default16 => {
                write!(out, "{offset:07x}")?;
                for pair in chunk.chunks(2) {
                    let v = if pair.len() == 2 {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        pair[0] as u16
                    };
                    write!(out, " {v:04x}")?;
                }
                writeln!(out)?;
            }
            HexdumpMode::OctalByte => {
                write!(out, "{offset:07x}")?;
                for &b in chunk {
                    write!(out, " {b:03o}")?;
                }
                writeln!(out)?;
            }
            HexdumpMode::CharByte => {
                write!(out, "{offset:07x}")?;
                for &b in chunk {
                    let s = match b {
                        b'\0' => " \\0".to_string(),
                        b'\n' => " \\n".to_string(),
                        b'\r' => " \\r".to_string(),
                        b'\t' => " \\t".to_string(),
                        0x20..=0x7e => format!("  {}", b as char),
                        _ => format!("{b:03o}"),
                    };
                    write!(out, " {s}")?;
                }
                writeln!(out)?;
            }
            HexdumpMode::Dec16 => {
                write!(out, "{offset:07x}")?;
                for pair in chunk.chunks(2) {
                    let v = if pair.len() == 2 {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        pair[0] as u16
                    };
                    write!(out, " {v:05}")?;
                }
                writeln!(out)?;
            }
            HexdumpMode::Oct16 => {
                write!(out, "{offset:07x}")?;
                for pair in chunk.chunks(2) {
                    let v = if pair.len() == 2 {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        pair[0] as u16
                    };
                    write!(out, " {v:06o}")?;
                }
                writeln!(out)?;
            }
        }
    }

    if !slice.is_empty() {
        let final_off = skip + slice.len();
        if matches!(mode, HexdumpMode::Canonical) {
            writeln!(out, "{final_off:08x}")?;
        } else {
            writeln!(out, "{final_off:07x}")?;
        }
    }
    out.flush()?;
    Ok(0)
}

fn read_all_bytes(path: &str) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    if path == "-" || path == "/dev/stdin" {
        io::stdin().read_to_end(&mut buf)?;
    } else {
        let norm = normalize_path(path);
        let mut f = File::open(norm.as_ref()).with_context(|| format!("cannot open '{path}'"))?;
        f.read_to_end(&mut buf)?;
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_ascii_and_utf16le_strings() {
        let data = b"\x00\x01hello world\x00\x02hi\x00test123";
        let res = extract_strings(data, 4, StringsEncoding::Ascii7);
        assert_eq!(res.len(), 2);
        assert_eq!(res[0], (2, "hello world".to_string()));
        assert_eq!(res[1], (18, "test123".to_string()));

        let wide: Vec<u8> = "PosixBox"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let wres = extract_strings(&wide, 4, StringsEncoding::Utf16Le);
        assert_eq!(wres, vec![(0, "PosixBox".to_string())]);
    }

    #[test]
    fn xxd_reverse_roundtrip() {
        let plain_decoded = xxd_reverse(b"48656c6c6f\n", true).unwrap();
        assert_eq!(plain_decoded, b"Hello");

        let dump = b"00000000: 4865 6c6c 6f21                           Hello!\n";
        let full_decoded = xxd_reverse(dump, false).unwrap();
        assert_eq!(full_decoded, b"Hello!");
    }
}
