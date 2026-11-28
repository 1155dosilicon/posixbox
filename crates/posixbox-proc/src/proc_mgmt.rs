//! `ps`, `pgrep`, `pkill`, `kill`, and `timeout` (with Win32 Job Objects & DOS auto-fallback).

use anyhow::{bail, Context, Result};
use posixbox_common::{is_dos_switch, parse_duration, run_system32_fallback, AppResult};
use regex::RegexBuilder;
use std::collections::HashSet;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::process::{Command, Stdio};
use std::ptr;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ProcEntry {
    pub pid: u32,
    pub ppid: u32,
    pub threads: u32,
    pub user: String,
    pub name: String,
    /// Full command line (falls back to the image path when it cannot be read).
    pub cmdline: String,
    pub rss_bytes: u64,
    pub vsz_bytes: u64,
    pub cpu_secs: f64,
    pub cpu_pct: f64,
    pub mem_pct: f64,
    pub stat: String,
    pub start_str: String,
    pub creation_100ns: u64,
}

fn query_total_phys_bytes() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: Standard Win32 memory status query with initialized dwLength.
    unsafe {
        let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut ms) != 0 {
            ms.ullTotalPhys
        } else {
            0
        }
    }
}

fn query_now_filetime_100ns() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    // SAFETY: Standard Win32 query writing into a valid FILETIME struct.
    unsafe {
        let mut ft: FILETIME = std::mem::zeroed();
        GetSystemTimeAsFileTime(&mut ft);
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn query_local_offset_secs() -> i64 {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    // SAFETY: Standard Win32 time queries writing into valid SYSTEMTIME structs.
    unsafe {
        let mut local: SYSTEMTIME = std::mem::zeroed();
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut local);
        GetSystemTime(&mut utc);
        let to_secs = |st: &SYSTEMTIME| -> i64 {
            let days = days_from_civil(st.wYear as i64, st.wMonth as u32, st.wDay as u32);
            days * 86_400 + st.wHour as i64 * 3600 + st.wMinute as i64 * 60 + st.wSecond as i64
        };
        let diff = to_secs(&local) - to_secs(&utc);
        // Round to nearest minute in case the second ticked between GetLocalTime and GetSystemTime
        ((diff + if diff >= 0 { 30 } else { -30 }) / 60) * 60
    }
}

fn format_start_time(creation_100ns: u64, now_100ns: u64, local_offset_secs: i64) -> String {
    const EPOCH_DIFF_SECS: i64 = 11_644_473_600;
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if creation_100ns == 0 {
        return "?".to_string();
    }
    let start_local = (creation_100ns / 10_000_000) as i64 - EPOCH_DIFF_SECS + local_offset_secs;
    let now_local = (now_100ns / 10_000_000) as i64 - EPOCH_DIFF_SECS + local_offset_secs;

    let start_days = start_local.div_euclid(86_400);
    let start_tod = start_local.rem_euclid(86_400);
    let (sy, sm, sd) = civil_from_days(start_days);
    let now_days = now_local.div_euclid(86_400);
    let (ny, nm, nd) = civil_from_days(now_days);

    if (sy, sm, sd) == (ny, nm, nd) {
        let hh = start_tod / 3600;
        let mm = (start_tod % 3600) / 60;
        format!("{hh:02}:{mm:02}")
    } else if sy == ny {
        let mon = MONTHS
            .get((sm.saturating_sub(1)) as usize)
            .unwrap_or(&"???");
        format!("{mon}{sd:02}")
    } else {
        format!("{sy}")
    }
}

/// PIDs of `pid`'s parent, grandparent, ... Windows reuses PIDs and keeps the
/// parent PID of exited parents, so a link is only followed when the parent was
/// created no later than the child (otherwise the PID belongs to an unrelated,
/// newer process).
fn ancestor_pids(procs: &[ProcEntry], pid: u32) -> HashSet<u32> {
    let by_pid: std::collections::HashMap<u32, &ProcEntry> =
        procs.iter().map(|p| (p.pid, p)).collect();
    let mut out = HashSet::new();
    let mut cur = match by_pid.get(&pid) {
        Some(p) => *p,
        None => return out,
    };
    while cur.ppid != 0 && cur.ppid != cur.pid {
        let Some(parent) = by_pid.get(&cur.ppid).copied() else {
            break;
        };
        if parent.creation_100ns != 0
            && cur.creation_100ns != 0
            && parent.creation_100ns > cur.creation_100ns
        {
            break; // PID reused by a newer process: not really our parent
        }
        if parent.pid == pid || !out.insert(parent.pid) {
            break; // cycle guard
        }
        cur = parent;
    }
    out
}

/// Full command line of another process via `NtQueryInformationProcess`
/// (`ProcessCommandLineInformation`, Windows 8.1+). Works with a
/// `PROCESS_QUERY_LIMITED_INFORMATION` handle, so no admin rights are needed for
/// the user's own processes. Returns `None` for protected/system processes.
///
/// # Safety
/// `h` must be a valid process handle opened with at least
/// `PROCESS_QUERY_LIMITED_INFORMATION` access.
unsafe fn query_process_cmdline(h: windows_sys::Win32::Foundation::HANDLE) -> Option<String> {
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessCommandLineInformation,
    };
    use windows_sys::Win32::Foundation::UNICODE_STRING;

    // The result is a UNICODE_STRING header followed by the UTF-16 text, with
    // `Buffer` pointing into the same allocation. Use u64 storage for alignment.
    let mut storage: Vec<u64> = vec![0; 512];
    for _ in 0..2 {
        let bytes = (storage.len() * 8) as u32;
        let mut needed: u32 = 0;
        let status = NtQueryInformationProcess(
            h,
            ProcessCommandLineInformation,
            storage.as_mut_ptr().cast(),
            bytes,
            &mut needed,
        );
        if status >= 0 {
            let us = &*(storage.as_ptr() as *const UNICODE_STRING);
            if us.Buffer.is_null() || us.Length == 0 {
                return None;
            }
            let units = std::slice::from_raw_parts(us.Buffer, (us.Length / 2) as usize);
            let text = String::from_utf16_lossy(units);
            let text = text.trim();
            return if text.is_empty() {
                None
            } else {
                Some(text.to_string())
            };
        }
        // STATUS_INFO_LENGTH_MISMATCH / BUFFER_TOO_SMALL: retry once with the size asked for.
        if needed as usize <= storage.len() * 8 {
            return None;
        }
        storage = vec![0; (needed as usize).div_ceil(8)];
    }
    None
}

unsafe fn query_process_user(h: windows_sys::Win32::Foundation::HANDLE) -> String {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, LookupAccountSidW, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::OpenProcessToken;

    let mut token: HANDLE = ptr::null_mut();
    if OpenProcessToken(h, TOKEN_QUERY, &mut token) == 0 || token.is_null() {
        return "?".to_string();
    }

    let mut needed: u32 = 0;
    GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
    let mut user = "?".to_string();
    if needed > 0 {
        let mut buf = vec![0u8; needed as usize];
        if GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        ) != 0
        {
            let tu = &*(buf.as_ptr().cast::<TOKEN_USER>());
            let sid = tu.User.Sid;
            let mut name_len: u32 = 0;
            let mut dom_len: u32 = 0;
            let mut use_kind: i32 = 0;
            LookupAccountSidW(
                ptr::null(),
                sid,
                ptr::null_mut(),
                &mut name_len,
                ptr::null_mut(),
                &mut dom_len,
                &mut use_kind,
            );
            if name_len > 0 {
                let mut name_buf = vec![0u16; name_len as usize];
                let mut dom_buf = vec![0u16; dom_len.max(1) as usize];
                if LookupAccountSidW(
                    ptr::null(),
                    sid,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    dom_buf.as_mut_ptr(),
                    &mut dom_len,
                    &mut use_kind,
                ) != 0
                {
                    let acc = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                    if !acc.is_empty() {
                        user = acc;
                    }
                }
            }
        }
    }
    CloseHandle(token);
    user
}

pub fn enumerate_processes() -> Result<Vec<ProcEntry>> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let total_phys = query_total_phys_bytes();
    let now_100ns = query_now_filetime_100ns();
    let local_offset_secs = query_local_offset_secs();
    let self_pid = std::process::id();

    let mut list = Vec::new();
    // SAFETY: Standard Win32 Toolhelp32 snapshot iteration + read-only process queries.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            bail!("CreateToolhelp32Snapshot failed");
        }

        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let nul = pe
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..nul]);

                let mut exe_path = name.clone();
                let mut cmdline: Option<String> = None;
                let mut user = "?".to_string();
                let mut rss_bytes = 0u64;
                let mut vsz_bytes = 0u64;
                let mut cpu_secs = 0.0f64;
                let mut creation_100ns = 0u64;

                if pe.th32ProcessID > 0 {
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pe.th32ProcessID);
                    if !h.is_null() {
                        user = query_process_user(h);

                        let mut buf = [0u16; 1024];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0 {
                            exe_path = String::from_utf16_lossy(&buf[..len as usize]);
                        }
                        cmdline = query_process_cmdline(h);

                        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
                        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                        if K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0 {
                            rss_bytes = pmc.WorkingSetSize as u64;
                            vsz_bytes = pmc.PagefileUsage as u64;
                        }

                        let mut creation: FILETIME = std::mem::zeroed();
                        let mut exit_t: FILETIME = std::mem::zeroed();
                        let mut kernel: FILETIME = std::mem::zeroed();
                        let mut user_t: FILETIME = std::mem::zeroed();
                        if GetProcessTimes(h, &mut creation, &mut exit_t, &mut kernel, &mut user_t)
                            != 0
                        {
                            let ft = |f: FILETIME| -> u64 {
                                ((f.dwHighDateTime as u64) << 32) | (f.dwLowDateTime as u64)
                            };
                            creation_100ns = ft(creation);
                            cpu_secs = (ft(kernel) + ft(user_t)) as f64 / 10_000_000.0;
                        }
                        CloseHandle(h);
                    }
                }

                let cpu_pct = if creation_100ns > 0 && now_100ns > creation_100ns {
                    let elapsed = (now_100ns - creation_100ns) as f64 / 10_000_000.0;
                    if elapsed > 0.001 {
                        (cpu_secs / elapsed * 100.0).min(999.9)
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                let mem_pct = if total_phys > 0 {
                    (rss_bytes as f64 / total_phys as f64 * 100.0).min(100.0)
                } else {
                    0.0
                };
                let stat = if pe.th32ProcessID == self_pid || cpu_pct >= 5.0 {
                    "R".to_string()
                } else {
                    "S".to_string()
                };
                let start_str = format_start_time(creation_100ns, now_100ns, local_offset_secs);

                list.push(ProcEntry {
                    pid: pe.th32ProcessID,
                    ppid: pe.th32ParentProcessID,
                    threads: pe.cntThreads,
                    user,
                    name,
                    cmdline: cmdline.unwrap_or(exe_path),
                    rss_bytes,
                    vsz_bytes,
                    cpu_secs,
                    cpu_pct,
                    mem_pct,
                    stat,
                    start_str,
                    creation_100ns,
                });

                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }

    Ok(list)
}

fn format_cpu_time(secs: f64) -> String {
    let total = secs as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn format_cpu_time_bsd(secs: f64) -> String {
    let total = secs as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m}:{s:02}")
}

struct PsCol {
    header: String,
    right_align: bool,
    min_width: usize,
}

fn format_ps_table(cols: &[PsCol], rows: &[Vec<String>], no_headers: bool) -> String {
    let mut widths: Vec<usize> = cols
        .iter()
        .map(|c| c.min_width.max(c.header.chars().count()))
        .collect();
    for row in rows {
        for (j, cell) in row.iter().enumerate() {
            if j < widths.len() {
                widths[j] = widths[j].max(cell.chars().count());
            }
        }
    }

    let format_row = |cells: &[String]| -> String {
        let last = cols.len().saturating_sub(1);
        let parts: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(j, val)| {
                let w = widths[j];
                if cols[j].right_align {
                    format!("{val:>w$}")
                } else if j == last {
                    val.clone()
                } else {
                    format!("{val:<w$}")
                }
            })
            .collect();
        parts.join(" ")
    };

    let mut out = String::new();
    if !no_headers {
        let headers: Vec<String> = cols.iter().map(|c| c.header.clone()).collect();
        out.push_str(&format_row(&headers));
        out.push('\n');
    }
    for row in rows {
        out.push_str(&format_row(row));
        out.push('\n');
    }
    out
}

fn ps_custom_col_spec(spec: &str) -> (String, PsCol) {
    let (raw_key, custom_hdr) = match spec.split_once('=') {
        Some((k, h)) => (k.trim().to_ascii_lowercase(), Some(h.to_string())),
        None => (spec.trim().to_ascii_lowercase(), None),
    };
    let (default_hdr, right_align, min_width) = match raw_key.as_str() {
        "pid" => ("PID", true, 5),
        "ppid" => ("PPID", true, 5),
        "thr" | "nlwp" => ("NLWP", true, 4),
        "rss" => ("RSS", true, 5),
        "vsz" => ("VSZ", true, 6),
        "%cpu" | "pcpu" | "cpu" => ("%CPU", true, 4),
        "%mem" | "pmem" | "mem" => ("%MEM", true, 4),
        "c" | "cp" => ("C", true, 2),
        "time" => ("TIME", true, 8),
        "start" | "bsdstart" => ("START", true, 5),
        "stime" => ("STIME", true, 5),
        "user" => ("USER", false, 8),
        "uid" => ("UID", false, 8),
        "tty" | "tt" => ("TTY", false, 3),
        "stat" | "state" | "s" => ("STAT", false, 4),
        "comm" => ("COMM", false, 4),
        "cmd" => ("CMD", false, 3),
        "args" | "command" => ("COMMAND", false, 7),
        _ => ("-", false, 1),
    };
    let header = custom_hdr.unwrap_or_else(|| {
        if default_hdr == "-" {
            raw_key.to_uppercase()
        } else {
            default_hdr.to_string()
        }
    });
    (
        raw_key,
        PsCol {
            header,
            right_align,
            min_width,
        },
    )
}

fn ps_custom_cell(key: &str, p: &ProcEntry) -> String {
    match key {
        "pid" => p.pid.to_string(),
        "ppid" => p.ppid.to_string(),
        "thr" | "nlwp" => p.threads.to_string(),
        "rss" => (p.rss_bytes / 1024).to_string(),
        "vsz" => (p.vsz_bytes / 1024).to_string(),
        "%cpu" | "pcpu" | "cpu" => format!("{:.1}", p.cpu_pct),
        "%mem" | "pmem" | "mem" => format!("{:.1}", p.mem_pct),
        "c" | "cp" => (p.cpu_pct.round() as u32).min(99).to_string(),
        "time" => format_cpu_time(p.cpu_secs),
        "start" | "bsdstart" | "stime" => p.start_str.clone(),
        "user" | "uid" => p.user.clone(),
        "tty" | "tt" => "?".to_string(),
        "stat" | "state" | "s" => p.stat.clone(),
        "comm" => p.name.clone(),
        "args" | "cmd" | "command" => p.cmdline.clone(),
        _ => "-".to_string(),
    }
}

fn format_ps_custom(procs: &[ProcEntry], col_specs: &[String], no_headers: bool) -> String {
    let mut keys = Vec::with_capacity(col_specs.len());
    let mut cols = Vec::with_capacity(col_specs.len());
    for spec in col_specs {
        let (k, c) = ps_custom_col_spec(spec);
        keys.push(k);
        cols.push(c);
    }
    let rows: Vec<Vec<String>> = procs
        .iter()
        .map(|p| keys.iter().map(|k| ps_custom_cell(k, p)).collect())
        .collect();
    format_ps_table(&cols, &rows, no_headers)
}

fn format_ps_aux(procs: &[ProcEntry], no_headers: bool) -> String {
    let cols = [
        PsCol {
            header: "USER".into(),
            right_align: false,
            min_width: 8,
        },
        PsCol {
            header: "PID".into(),
            right_align: true,
            min_width: 5,
        },
        PsCol {
            header: "%CPU".into(),
            right_align: true,
            min_width: 4,
        },
        PsCol {
            header: "%MEM".into(),
            right_align: true,
            min_width: 4,
        },
        PsCol {
            header: "VSZ".into(),
            right_align: true,
            min_width: 6,
        },
        PsCol {
            header: "RSS".into(),
            right_align: true,
            min_width: 5,
        },
        PsCol {
            header: "TTY".into(),
            right_align: false,
            min_width: 3,
        },
        PsCol {
            header: "STAT".into(),
            right_align: false,
            min_width: 4,
        },
        PsCol {
            header: "START".into(),
            right_align: true,
            min_width: 5,
        },
        PsCol {
            header: "TIME".into(),
            right_align: true,
            min_width: 4,
        },
        PsCol {
            header: "COMMAND".into(),
            right_align: false,
            min_width: 7,
        },
    ];
    let rows: Vec<Vec<String>> = procs
        .iter()
        .map(|p| {
            vec![
                p.user.clone(),
                p.pid.to_string(),
                format!("{:.1}", p.cpu_pct),
                format!("{:.1}", p.mem_pct),
                (p.vsz_bytes / 1024).to_string(),
                (p.rss_bytes / 1024).to_string(),
                "?".to_string(),
                p.stat.clone(),
                p.start_str.clone(),
                format_cpu_time_bsd(p.cpu_secs),
                p.cmdline.clone(),
            ]
        })
        .collect();
    format_ps_table(&cols, &rows, no_headers)
}

fn format_ps_ef(procs: &[ProcEntry], no_headers: bool) -> String {
    let cols = [
        PsCol {
            header: "UID".into(),
            right_align: false,
            min_width: 8,
        },
        PsCol {
            header: "PID".into(),
            right_align: true,
            min_width: 5,
        },
        PsCol {
            header: "PPID".into(),
            right_align: true,
            min_width: 5,
        },
        PsCol {
            header: "C".into(),
            right_align: true,
            min_width: 2,
        },
        PsCol {
            header: "STIME".into(),
            right_align: true,
            min_width: 5,
        },
        PsCol {
            header: "TTY".into(),
            right_align: false,
            min_width: 3,
        },
        PsCol {
            header: "TIME".into(),
            right_align: true,
            min_width: 8,
        },
        PsCol {
            header: "CMD".into(),
            right_align: false,
            min_width: 3,
        },
    ];
    let rows: Vec<Vec<String>> = procs
        .iter()
        .map(|p| {
            vec![
                p.user.clone(),
                p.pid.to_string(),
                p.ppid.to_string(),
                (p.cpu_pct.round() as u32).min(99).to_string(),
                p.start_str.clone(),
                "?".to_string(),
                format_cpu_time(p.cpu_secs),
                p.cmdline.clone(),
            ]
        })
        .collect();
    format_ps_table(&cols, &rows, no_headers)
}

fn format_ps_default(procs: &[ProcEntry], no_headers: bool) -> String {
    let cols = [
        PsCol {
            header: "PID".into(),
            right_align: true,
            min_width: 5,
        },
        PsCol {
            header: "TTY".into(),
            right_align: false,
            min_width: 3,
        },
        PsCol {
            header: "TIME".into(),
            right_align: true,
            min_width: 8,
        },
        PsCol {
            header: "CMD".into(),
            right_align: false,
            min_width: 3,
        },
    ];
    let rows: Vec<Vec<String>> = procs
        .iter()
        .map(|p| {
            vec![
                p.pid.to_string(),
                "?".to_string(),
                format_cpu_time(p.cpu_secs),
                p.name.clone(),
            ]
        })
        .collect();
    format_ps_table(&cols, &rows, no_headers)
}

fn parse_ps_col_list(list: &str) -> Vec<String> {
    list.split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

// ---------------------------------------------------------------------------
// ps
// ---------------------------------------------------------------------------

pub fn run_ps(args: &[String]) -> AppResult {
    let mut full = false;
    let mut aux_style = false;
    let mut filter_pids: Option<HashSet<u32>> = None;
    let mut custom_cols: Vec<String> = Vec::new();
    let mut sort_by: Option<String> = None;
    let mut no_headers = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: ps [OPTIONS]");
            println!("  aux             Show all processes in BSD format");
            println!("  -e, -A          Show all processes");
            println!("  -f, -ef         Full SysV format listing");
            println!("  -p PID[,PID..]  Select by process ID(s)");
            println!("  -o COLS         User-defined columns: user,pid,ppid,%cpu,%mem,vsz,rss,tty,stat,start,time,comm,args");
            println!("  --sort=KEY      Sort by pid, ppid, rss, vsz, time, cpu, mem, comm (prefix - for desc)");
            println!("  --no-headers    Omit column header line");
            return Ok(0);
        }
        match arg.as_str() {
            "aux" | "-aux" => {
                aux_style = true;
                full = true;
            }
            "ef" | "-ef" | "-Af" | "-af" => {
                full = true;
            }
            "-e" | "-A" | "-a" => {}
            "-f" => full = true,
            "--no-headers" | "--no-heading" => no_headers = true,
            "-p" => {
                i += 1;
                let list = args.get(i).context("-p requires PID list")?;
                let mut set = filter_pids.unwrap_or_default();
                for part in list.split(',') {
                    set.insert(part.trim().parse().context("invalid PID")?);
                }
                filter_pids = Some(set);
            }
            "-o" | "--format" => {
                i += 1;
                let list = args.get(i).context("-o requires columns")?;
                custom_cols.extend(parse_ps_col_list(list));
            }
            s if s.starts_with("--format=") => {
                custom_cols.extend(parse_ps_col_list(&s["--format=".len()..]));
            }
            s if s.starts_with("--sort=") => {
                sort_by = Some(s["--sort=".len()..].to_string());
            }
            s if s.starts_with("-p") && s.len() > 2 => {
                let mut set = filter_pids.unwrap_or_default();
                for part in s[2..].split(',') {
                    set.insert(part.trim().parse().context("invalid PID")?);
                }
                filter_pids = Some(set);
            }
            s if s.starts_with("-o") && s.len() > 2 => {
                custom_cols.extend(parse_ps_col_list(&s[2..]));
            }
            other => bail!("unrecognized option '{other}'"),
        }
        i += 1;
    }

    let mut procs = enumerate_processes()?;
    if let Some(ref pids) = filter_pids {
        procs.retain(|p| pids.contains(&p.pid));
    }

    if let Some(ref key) = sort_by {
        let (desc, field) = match key.strip_prefix('-') {
            Some(f) => (true, f),
            None => (false, key.trim_start_matches('+')),
        };
        procs.sort_by(|a, b| {
            let ord = match field {
                "pid" => a.pid.cmp(&b.pid),
                "ppid" => a.ppid.cmp(&b.ppid),
                "rss" | "mem" | "%mem" | "pmem" => a.rss_bytes.cmp(&b.rss_bytes),
                "vsz" => a.vsz_bytes.cmp(&b.vsz_bytes),
                "cpu" | "%cpu" | "pcpu" => a
                    .cpu_pct
                    .partial_cmp(&b.cpu_pct)
                    .unwrap_or(std::cmp::Ordering::Equal),
                "time" => a
                    .cpu_secs
                    .partial_cmp(&b.cpu_secs)
                    .unwrap_or(std::cmp::Ordering::Equal),
                "comm" | "cmd" => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                "user" | "uid" => a.user.to_lowercase().cmp(&b.user.to_lowercase()),
                _ => a.pid.cmp(&b.pid),
            };
            if desc {
                ord.reverse()
            } else {
                ord
            }
        });
    } else {
        procs.sort_by_key(|p| p.pid);
    }

    let rendered = if !custom_cols.is_empty() {
        format_ps_custom(&procs, &custom_cols, no_headers)
    } else if aux_style {
        format_ps_aux(&procs, no_headers)
    } else if full {
        format_ps_ef(&procs, no_headers)
    } else {
        format_ps_default(&procs, no_headers)
    };
    print!("{rendered}");

    Ok(0)
}

// ---------------------------------------------------------------------------
// pgrep & pkill
// ---------------------------------------------------------------------------

struct MatchOpts {
    full: bool,
    ignore_case: bool,
    exact: bool,
    invert: bool,
    newest: bool,
    oldest: bool,
    pattern: String,
}

fn match_processes(opts: &MatchOpts) -> Result<Vec<ProcEntry>> {
    let pat = if opts.exact {
        format!("^(?:{})$", opts.pattern)
    } else {
        opts.pattern.clone()
    };
    let re = RegexBuilder::new(&pat)
        .case_insensitive(opts.ignore_case)
        .build()
        .with_context(|| format!("invalid pattern '{}'", opts.pattern))?;

    let self_pid = std::process::id();
    let all = enumerate_processes()?;
    // Never match our own ancestors (the shell that ran us, its parent, ...).
    // Shells and AI agents run `bash -c "... pkill -f PATTERN ..."`, so the parent
    // shell's command line always contains PATTERN; procps would kill that shell.
    // Only needed for -f: matching by name never hits the pattern by accident.
    let ancestors = if opts.full {
        ancestor_pids(&all, self_pid)
    } else {
        HashSet::new()
    };
    // Git Bash/MSYS emulates fork+exec by keeping stub processes that carry the
    // *parent shell's* command line (subshells, pipeline members, `(cmd &)`).
    // They are part of the caller's own command, so skip exact copies too.
    let ancestor_cmdlines: HashSet<String> = all
        .iter()
        .filter(|p| ancestors.contains(&p.pid))
        .map(|p| p.cmdline.clone())
        .collect();
    let mut matched: Vec<ProcEntry> = all
        .into_iter()
        .filter(|p| p.pid != self_pid && p.pid != 0 && !ancestors.contains(&p.pid))
        .filter(|p| !ancestor_cmdlines.contains(&p.cmdline))
        .filter(|p| {
            let hay = if opts.full { &p.cmdline } else { &p.name };
            let hit = re.is_match(hay);
            if opts.invert {
                !hit
            } else {
                hit
            }
        })
        .collect();

    if opts.newest && !matched.is_empty() {
        let best = matched
            .into_iter()
            .max_by_key(|p| (p.creation_100ns, p.pid))
            .unwrap();
        return Ok(vec![best]);
    }
    if opts.oldest && !matched.is_empty() {
        let best = matched
            .into_iter()
            .min_by_key(|p| (p.creation_100ns, p.pid))
            .unwrap();
        return Ok(vec![best]);
    }

    matched.sort_by_key(|p| p.pid);
    Ok(matched)
}

pub fn run_pgrep(args: &[String]) -> AppResult {
    let mut full = false;
    let mut ignore_case = false;
    let mut exact = false;
    let mut invert = false;
    let mut newest = false;
    let mut oldest = false;
    let mut list_name = false;
    let mut list_full = false;
    let mut count_only = false;
    let mut delim = "\n".to_string();
    let mut pattern: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: pgrep [OPTIONS] PATTERN");
            println!("  -f        Match against full executable path");
            println!("  -i        Case-insensitive match");
            println!("  -x        Match exact process name");
            println!("  -l        List PID and process name");
            println!("  -a        List PID and full path");
            println!("  -c        Print count of matching processes");
            println!("  -v        Invert match");
            println!("  -n        Select only the newest matching process");
            println!("  -o        Select only the oldest matching process");
            println!("  -d DELIM  Use DELIM between PIDs (default newline)");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" && pattern.is_none() {
            if arg == "-d" {
                i += 1;
                delim = args.get(i).context("-d requires delimiter")?.clone();
            } else if !arg.starts_with("--") {
                for ch in arg[1..].chars() {
                    match ch {
                        'f' => full = true,
                        'i' => ignore_case = true,
                        'x' => exact = true,
                        'l' => list_name = true,
                        'a' => list_full = true,
                        'c' => count_only = true,
                        'v' => invert = true,
                        'n' => newest = true,
                        'o' => oldest = true,
                        _ => bail!("pgrep: invalid option '-{ch}'"),
                    }
                }
            } else {
                bail!("pgrep: unrecognized option '{arg}'");
            }
        } else {
            pattern = Some(arg.clone());
        }
        i += 1;
    }

    let pat = pattern.context("pgrep: missing pattern")?;
    let matched = match_processes(&MatchOpts {
        full,
        ignore_case,
        exact,
        invert,
        newest,
        oldest,
        pattern: pat,
    })?;

    if count_only {
        println!("{}", matched.len());
    } else if !matched.is_empty() {
        let lines: Vec<String> = matched
            .iter()
            .map(|p| {
                if list_full {
                    format!("{} {}", p.pid, p.cmdline)
                } else if list_name {
                    format!("{} {}", p.pid, p.name)
                } else {
                    p.pid.to_string()
                }
            })
            .collect();
        if delim == "\n" {
            for l in lines {
                println!("{l}");
            }
        } else {
            println!("{}", lines.join(&delim));
        }
    }

    Ok(if matched.is_empty() { 1 } else { 0 })
}

pub fn run_pkill(args: &[String]) -> AppResult {
    let mut full = false;
    let mut ignore_case = false;
    let mut exact = false;
    let mut invert = false;
    let mut newest = false;
    let mut oldest = false;
    let mut echo = false;
    let mut signal = WinSignal::Term;
    let mut pattern: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: pkill [OPTIONS] [-SIGNAL] PATTERN");
            println!("  -f, -i, -x, -v, -n, -o   Same matching options as pgrep");
            println!("  -e, --echo               Display what is killed");
            println!("  -9, -KILL, -TERM, -INT   Signal to send (default: TERM)");
            return Ok(0);
        }
        if arg.starts_with('-') && arg != "-" && pattern.is_none() {
            if let Some(sig) = parse_signal(&arg[1..]) {
                signal = sig;
            } else if arg == "-e" || arg == "--echo" {
                echo = true;
            } else if arg == "--signal" {
                i += 1;
                let s = args.get(i).context("--signal requires value")?;
                signal = parse_signal(s).with_context(|| format!("unknown signal '{s}'"))?;
            } else if !arg.starts_with("--") {
                for ch in arg[1..].chars() {
                    match ch {
                        'f' => full = true,
                        'i' => ignore_case = true,
                        'x' => exact = true,
                        'v' => invert = true,
                        'n' => newest = true,
                        'o' => oldest = true,
                        'e' => echo = true,
                        _ => bail!("pkill: invalid option '-{ch}'"),
                    }
                }
            } else {
                bail!("pkill: unrecognized option '{arg}'");
            }
        } else {
            pattern = Some(arg.clone());
        }
        i += 1;
    }

    let pat = pattern.context("pkill: missing pattern")?;
    let matched = match_processes(&MatchOpts {
        full,
        ignore_case,
        exact,
        invert,
        newest,
        oldest,
        pattern: pat,
    })?;

    if matched.is_empty() {
        return Ok(1);
    }

    let mut any_ok = false;
    for p in &matched {
        match send_signal_to_pid(p.pid, signal) {
            Ok(()) => {
                any_ok = true;
                if echo {
                    println!("{} killed (pid {})", p.name, p.pid);
                }
            }
            Err(e) => eprintln!("pkill: pid {} ({}): {e:#}", p.pid, p.name),
        }
    }
    Ok(if any_ok { 0 } else { 1 })
}

// ---------------------------------------------------------------------------
// kill
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WinSignal {
    Zero, // Existence check only
    Int,  // 2
    Term, // 15
    Kill, // 9
}

fn parse_signal(raw: &str) -> Option<WinSignal> {
    let s = raw.trim().to_ascii_uppercase();
    let s = s.strip_prefix("SIG").unwrap_or(&s);
    match s {
        "0" => Some(WinSignal::Zero),
        "2" | "INT" => Some(WinSignal::Int),
        "15" | "TERM" | "HUP" | "1" | "QUIT" | "3" => Some(WinSignal::Term),
        "9" | "KILL" => Some(WinSignal::Kill),
        _ => None,
    }
}

fn send_signal_to_pid(pid: u32, sig: WinSignal) -> Result<()> {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };

    if pid == 0 || pid == 4 {
        bail!("refusing to signal protected system PID {pid}");
    }

    if sig == WinSignal::Zero {
        // SAFETY: Read-only existence probe via OpenProcess.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                bail!("no such process (or access denied): {pid}");
            }
            CloseHandle(h);
        }
        return Ok(());
    }

    if matches!(sig, WinSignal::Term | WinSignal::Int) {
        // Attempt graceful WM_CLOSE on any top-level windows belonging to `pid`
        struct CloseCtx {
            pid: u32,
            posted: bool,
        }
        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam as *mut CloseCtx);
            let mut win_pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut win_pid);
            if win_pid == ctx.pid {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                ctx.posted = true;
            }
            1
        }

        let mut ctx = CloseCtx { pid, posted: false };
        // SAFETY: `ctx` outlives the synchronous EnumWindows call on the same thread.
        unsafe {
            EnumWindows(Some(enum_cb), (&mut ctx as *mut CloseCtx) as LPARAM);
        }
        if ctx.posted {
            // Give the process a brief grace window to exit cleanly
            // SAFETY: Waiting on a synchronize handle opened for `pid`.
            unsafe {
                let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
                if !h.is_null() {
                    let wait = WaitForSingleObject(h, 500);
                    CloseHandle(h);
                    if wait == 0 {
                        return Ok(());
                    }
                }
            }
        }
    }

    // Forceful termination (or console process without top-level windows)
    // SAFETY: Standard Win32 TerminateProcess on user-specified PID.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            bail!("cannot open PID {pid} for termination (no such process or access denied)");
        }
        let exit_code = match sig {
            WinSignal::Kill => 137,
            WinSignal::Int => 130,
            WinSignal::Term => 143,
            WinSignal::Zero => 0,
        };
        let ok = TerminateProcess(h, exit_code) != 0;
        CloseHandle(h);
        if !ok {
            bail!("TerminateProcess failed for PID {pid}");
        }
    }
    Ok(())
}

pub fn run_kill(args: &[String]) -> AppResult {
    let mut signal = WinSignal::Term;
    let mut pids: Vec<u32> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: kill [-s SIGNAL | -SIGNAL] PID...");
            println!("       kill -l");
            println!("Signals: 0 (check), 2/INT, 9/KILL, 15/TERM (default)");
            return Ok(0);
        }
        if arg == "-l" || arg == "--list" {
            println!(" 1) HUP   2) INT   3) QUIT  9) KILL  15) TERM");
            return Ok(0);
        }
        if arg == "-s" || arg == "--signal" {
            i += 1;
            let s = args.get(i).context("-s requires a signal name or number")?;
            signal = parse_signal(s).with_context(|| format!("unknown signal '{s}'"))?;
        } else if let Some(rest) = arg.strip_prefix('-') {
            if let Some(sig) = parse_signal(rest) {
                signal = sig;
            } else {
                bail!("kill: unknown signal or option '{arg}'");
            }
        } else {
            let pid: u32 = arg
                .parse()
                .with_context(|| format!("kill: invalid PID '{arg}'"))?;
            pids.push(pid);
        }
        i += 1;
    }

    if pids.is_empty() {
        bail!("kill: not enough arguments (specify at least one PID)");
    }

    let mut failed = false;
    for pid in pids {
        if let Err(e) = send_signal_to_pid(pid, signal) {
            eprintln!("kill: {e:#}");
            failed = true;
        }
    }
    Ok(if failed { 1 } else { 0 })
}

// ---------------------------------------------------------------------------
// timeout (with Win32 Job Objects + automatic DOS fallback to System32)
// ---------------------------------------------------------------------------

fn should_delegate_timeout_to_dos(args: &[String]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    // Only inspect leading DOS switches for `timeout` itself (never switches belonging to COMMAND like `cmd /C`)
    if is_dos_switch(first) || first.to_ascii_lowercase().starts_with("/t") {
        return true;
    }
    // Single bare integer (`timeout 5`) has no COMMAND -> Windows DOS sleep syntax
    if args.len() == 1 && first.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    // `timeout 5 /nobreak`
    if args.len() == 2 && first.chars().all(|c| c.is_ascii_digit()) && is_dos_switch(&args[1]) {
        return true;
    }
    false
}

pub fn run_timeout(args: &[String]) -> AppResult {
    if should_delegate_timeout_to_dos(args) {
        return run_system32_fallback("timeout.exe", args);
    }

    let mut preserve_status = false;
    let mut kill_after: Option<Duration> = None;
    let mut signal: i32 = 15;
    let mut pos = 0;

    while pos < args.len() {
        let arg = &args[pos];
        if arg == "--" {
            pos += 1;
            break;
        }
        if arg == "-h" || arg == "--help" {
            println!("Usage: timeout [OPTIONS] DURATION COMMAND [ARG...]");
            println!("  -s, --signal=SIG         Signal on timeout (accepted for compatibility)");
            println!("  -k, --kill-after=DUR     Force-kill grace duration");
            println!("  --preserve-status        Exit with command's status even on timeout");
            println!("  --foreground             Accepted for compatibility");
            println!(
                "\nWindows compatibility: DOS syntax (`timeout /t 5 /nobreak`) is automatically"
            );
            println!("delegated to C:\\Windows\\System32\\timeout.exe.");
            return Ok(0);
        }
        if arg == "--preserve-status" {
            preserve_status = true;
        } else if arg == "--foreground" || arg == "-v" || arg == "--verbose" {
            // accepted for compatibility
        } else if arg == "-s" || arg == "--signal" {
            pos += 1;
            signal = parse_timeout_signal(args.get(pos).context("-s requires a signal")?)?;
        } else if let Some(rest) = arg.strip_prefix("--signal=") {
            signal = parse_timeout_signal(rest)?;
        } else if let Some(rest) = arg.strip_prefix("-s") {
            signal = parse_timeout_signal(rest)?;
        } else if arg == "-k" || arg == "--kill-after" {
            pos += 1;
            let v = args.get(pos).context("-k requires duration")?;
            kill_after = Some(parse_duration(v)?);
        } else if let Some(rest) = arg.strip_prefix("--kill-after=") {
            kill_after = Some(parse_duration(rest)?);
        } else if arg.starts_with('-') {
            bail!("timeout: unrecognized option '{arg}'");
        } else {
            break;
        }
        pos += 1;
    }

    if pos + 2 > args.len() {
        bail!("timeout: usage: timeout [OPTIONS] DURATION COMMAND [ARG...]");
    }

    let duration = parse_duration(&args[pos])?;
    let cmd_name = &args[pos + 1];
    let cmd_args = &args[pos + 2..];

    run_with_job_timeout(
        cmd_name,
        cmd_args,
        duration,
        kill_after,
        preserve_status,
        signal,
    )
}

/// Parses a GNU timeout signal spec (name with or without `SIG`, or number).
fn parse_timeout_signal(spec: &str) -> Result<i32> {
    let upper = spec.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    let num = match name {
        "HUP" => 1,
        "INT" => 2,
        "QUIT" => 3,
        "KILL" => 9,
        "USR1" => 10,
        "USR2" => 12,
        "ALRM" => 14,
        "TERM" => 15,
        other => other
            .parse::<i32>()
            .ok()
            .filter(|n| (1..=64).contains(n))
            .with_context(|| format!("timeout: {spec}: invalid signal"))?,
    };
    Ok(num)
}

/// Exit status GNU timeout reports when the time limit expires.
fn timeout_expired_status(signal: i32, preserve_status: bool) -> i32 {
    if preserve_status || signal == 9 {
        128 + signal
    } else {
        124
    }
}

fn run_with_job_timeout(
    cmd_name: &str,
    cmd_args: &[String],
    timeout: Duration,
    _kill_after: Option<Duration>,
    preserve_status: bool,
    signal: i32,
) -> AppResult {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    let spawned = Command::new(posixbox_common::resolve_command(cmd_name))
        .args(cmd_args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            // GNU: 127 if the command cannot be found, 126 if it cannot be executed.
            let (code, reason) = match e.kind() {
                io::ErrorKind::NotFound => (127, "No such file or directory".to_string()),
                io::ErrorKind::PermissionDenied => (126, "Permission denied".to_string()),
                _ => (126, e.to_string()),
            };
            eprintln!("timeout: failed to run command '{cmd_name}': {reason}");
            return Ok(code);
        }
    };

    let child_handle = child.as_raw_handle();

    // Create a Job Object so the child AND any spawned grandchildren are cleanly terminated on timeout.
    // SAFETY: Standard Win32 Job Object lifecycle; handle is always closed before returning.
    let job = unsafe {
        let j = CreateJobObjectW(ptr::null(), ptr::null());
        if !j.is_null() {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                j,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            AssignProcessToJobObject(j, child_handle);
        }
        j
    };

    let wait_ms = if timeout.is_zero() {
        windows_sys::Win32::System::Threading::INFINITE
    } else {
        timeout.as_millis().min(u32::MAX as u128 - 1) as u32
    };

    // SAFETY: `child_handle` is owned by `child` and valid until `child.wait()`.
    let wait_res = unsafe { WaitForSingleObject(child_handle, wait_ms) };

    if wait_res == WAIT_OBJECT_0 {
        let status = child.wait()?;
        if !job.is_null() {
            // SAFETY: Close job handle after process exited.
            unsafe { CloseHandle(job) };
        }
        return Ok(status.code().unwrap_or(0));
    }

    if wait_res == WAIT_TIMEOUT {
        if !job.is_null() {
            // SAFETY: Terminates the entire process tree inside the job object.
            unsafe {
                TerminateJobObject(job, (128 + signal) as u32);
                CloseHandle(job);
            }
        } else {
            let _ = child.kill();
        }
        let _ = child.wait()?;
        return Ok(timeout_expired_status(signal, preserve_status));
    }

    if !job.is_null() {
        // SAFETY: Cleanup job handle on unexpected wait return.
        unsafe { CloseHandle(job) };
    }
    let status = child.wait()?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_live_processes_including_self() {
        let procs = enumerate_processes().unwrap();
        let me = std::process::id();
        assert!(procs.iter().any(|p| p.pid == me));
    }

    #[test]
    fn timeout_dos_detection_is_accurate() {
        assert!(should_delegate_timeout_to_dos(&[
            "/t".into(),
            "5".into(),
            "/nobreak".into()
        ]));
        assert!(should_delegate_timeout_to_dos(&["5".into()]));
        assert!(!should_delegate_timeout_to_dos(&[
            "2s".into(),
            "cmd".into(),
            "/c".into(),
            "echo hi".into()
        ]));
    }

    #[test]
    fn formats_ps_custom_aux_and_ef_with_proper_alignment() {
        let procs = vec![
            ProcEntry {
                pid: 4,
                ppid: 0,
                threads: 100,
                user: "?".into(),
                name: "System".into(),
                cmdline: "System".into(),
                rss_bytes: 144 * 1024,
                vsz_bytes: 2048 * 1024,
                cpu_secs: 65.0,
                cpu_pct: 1.5,
                mem_pct: 0.2,
                stat: "S".into(),
                start_str: "?".into(),
                creation_100ns: 0,
            },
            ProcEntry {
                pid: 123456,
                ppid: 7776,
                threads: 4,
                user: "alice".into(),
                name: "posixbox.exe".into(),
                cmdline: "D:\\posixbox\\posixbox.exe".into(),
                rss_bytes: 45120 * 1024,
                vsz_bytes: 120000 * 1024,
                cpu_secs: 3661.0,
                cpu_pct: 12.3,
                mem_pct: 1.4,
                stat: "R".into(),
                start_str: "14:05".into(),
                creation_100ns: 1,
            },
        ];

        // ps -o pid,ppid,rss,comm: numeric headers right-aligned with values, text left-aligned
        let custom = format_ps_custom(
            &procs,
            &["pid".into(), "ppid".into(), "rss".into(), "comm".into()],
            false,
        );
        let lines: Vec<&str> = custom.lines().collect();
        assert_eq!(lines[0], "   PID  PPID   RSS COMM");
        assert_eq!(lines[1], "     4     0   144 System");
        assert_eq!(lines[2], "123456  7776 45120 posixbox.exe");

        // ps aux: BSD columns
        let aux = format_ps_aux(&procs, false);
        let aux_lines: Vec<&str> = aux.lines().collect();
        assert_eq!(
            aux_lines[0].split_whitespace().collect::<Vec<_>>(),
            vec![
                "USER", "PID", "%CPU", "%MEM", "VSZ", "RSS", "TTY", "STAT", "START", "TIME",
                "COMMAND"
            ]
        );
        assert!(aux_lines[1].starts_with("?       "));
        assert!(aux_lines[2].starts_with("alice   "));
        assert!(aux_lines[2].ends_with("61:01 D:\\posixbox\\posixbox.exe"));

        // ps -ef: SysV columns
        let ef = format_ps_ef(&procs, false);
        let ef_lines: Vec<&str> = ef.lines().collect();
        assert_eq!(
            ef_lines[0].split_whitespace().collect::<Vec<_>>(),
            vec!["UID", "PID", "PPID", "C", "STIME", "TTY", "TIME", "CMD"]
        );
        assert!(ef_lines[2].contains("14:05 ?   01:01:01 D:\\posixbox\\posixbox.exe"));
    }

    fn proc(pid: u32, ppid: u32, created: u64) -> ProcEntry {
        ProcEntry {
            pid,
            ppid,
            threads: 1,
            user: "?".into(),
            name: format!("p{pid}.exe"),
            cmdline: format!("p{pid}.exe"),
            rss_bytes: 0,
            vsz_bytes: 0,
            cpu_secs: 0.0,
            cpu_pct: 0.0,
            mem_pct: 0.0,
            stat: "S".into(),
            start_str: "?".into(),
            creation_100ns: created,
        }
    }

    #[test]
    fn ancestor_chain_stops_at_reused_pids_and_cycles() {
        // 10 -> 20 -> 30 (self). 10's parent PID 5 now belongs to a process created
        // *after* 10, so it is a reused PID and must not be treated as an ancestor.
        let procs = vec![
            proc(5, 0, 900),
            proc(10, 5, 100),
            proc(20, 10, 200),
            proc(30, 20, 300),
            proc(40, 30, 400), // a child of self: never an ancestor
        ];
        let a = ancestor_pids(&procs, 30);
        assert_eq!(a, HashSet::from([20, 10]));

        // A parent-PID cycle (possible with PID reuse) terminates.
        let cyc = vec![proc(1, 2, 0), proc(2, 1, 0)];
        assert_eq!(ancestor_pids(&cyc, 1), HashSet::from([2]));

        // Unknown self PID -> no ancestors.
        assert!(ancestor_pids(&procs, 999).is_empty());
    }
}
