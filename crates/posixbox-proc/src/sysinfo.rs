//! `uname`, `id`, `groups`, `free`, and `lscpu` using documented user-mode Win32 APIs.

use anyhow::{bail, Context, Result};
use posixbox_common::{format_bytes_human, parse_duration, AppResult};
use serde::Serialize;
use std::env;
use std::ptr;
use std::thread;
use winreg::enums::HKEY_LOCAL_MACHINE;
use winreg::RegKey;

// ---------------------------------------------------------------------------
// uname
// ---------------------------------------------------------------------------

struct OsVersionInfo {
    kernel: String,
    nodename: String,
    release: String,
    version: String,
    machine: String,
    os: String,
}

fn query_os_version() -> OsVersionInfo {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let cv = hklm.open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");

    let (major, minor, build, ubr, product, display_ver) = match cv {
        Ok(k) => {
            let maj: u32 = k.get_value("CurrentMajorVersionNumber").unwrap_or(10);
            let min: u32 = k.get_value("CurrentMinorVersionNumber").unwrap_or(0);
            let bld: String = k
                .get_value("CurrentBuildNumber")
                .unwrap_or_else(|_| "0".to_string());
            let ubr: u32 = k.get_value("UBR").unwrap_or(0);
            let prod: String = k
                .get_value("ProductName")
                .unwrap_or_else(|_| "Windows".to_string());
            let disp: String = k
                .get_value("DisplayVersion")
                .or_else(|_| k.get_value("ReleaseId"))
                .unwrap_or_default();
            (maj, min, bld, ubr, prod, disp)
        }
        Err(_) => (
            10,
            0,
            "0".to_string(),
            0,
            "Windows".to_string(),
            String::new(),
        ),
    };

    let build_num: u32 = build.parse().unwrap_or(0);
    // Windows 11 still writes "Windows 10 ..." in Registry ProductName for compat; reflect build >= 22000 cleanly
    let normalized_product = if build_num >= 22000 && product.contains("Windows 10") {
        product.replace("Windows 10", "Windows 11")
    } else {
        product
    };

    let nodename = query_hostname();
    let release = if ubr > 0 {
        format!("{major}.{minor}.{build}.{ubr}")
    } else {
        format!("{major}.{minor}.{build}")
    };
    let version = if display_ver.is_empty() {
        format!("{normalized_product} Build {build}")
    } else {
        format!("{normalized_product} {display_ver} Build {build}")
    };

    let machine = match env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        "x86" => "i686",
        other => other,
    }
    .to_string();

    OsVersionInfo {
        kernel: "Windows_NT".to_string(),
        nodename,
        release,
        version,
        machine,
        os: "Windows".to_string(),
    }
}

fn query_hostname() -> String {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNameDnsHostname, GetComputerNameExW,
    };
    let mut len: u32 = 0;
    // SAFETY: Standard two-call Win32 pattern to query required buffer length.
    unsafe {
        GetComputerNameExW(ComputerNameDnsHostname, ptr::null_mut(), &mut len);
        if len > 0 {
            let mut buf = vec![0u16; len as usize];
            if GetComputerNameExW(ComputerNameDnsHostname, buf.as_mut_ptr(), &mut len) != 0 {
                return String::from_utf16_lossy(&buf[..len as usize]);
            }
        }
    }
    env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".to_string())
}

pub fn run_uname(args: &[String]) -> AppResult {
    let mut show_s = false;
    let mut show_n = false;
    let mut show_r = false;
    let mut show_v = false;
    let mut show_m = false;
    let mut show_p = false;
    let mut show_i = false;
    let mut show_o = false;

    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: uname [OPTIONS]");
            println!("  -a, --all                Print all information");
            println!("  -s, --kernel-name        Print kernel name (Windows_NT)");
            println!("  -n, --nodename           Print network node hostname");
            println!("  -r, --kernel-release     Print OS release/build number");
            println!("  -v, --kernel-version     Print OS edition & build version");
            println!("  -m, --machine            Print machine hardware name");
            println!("  -p, --processor          Print processor type");
            println!("  -i, --hardware-platform  Print hardware platform");
            println!("  -o, --operating-system   Print operating system");
            return Ok(0);
        }
        match arg.as_str() {
            "--all" => {
                show_s = true;
                show_n = true;
                show_r = true;
                show_v = true;
                show_m = true;
                show_o = true;
            }
            "--kernel-name" => show_s = true,
            "--nodename" => show_n = true,
            "--kernel-release" => show_r = true,
            "--kernel-version" => show_v = true,
            "--machine" => show_m = true,
            "--processor" => show_p = true,
            "--hardware-platform" => show_i = true,
            "--operating-system" => show_o = true,
            s if s.starts_with('-') && !s.starts_with("--") => {
                for ch in s[1..].chars() {
                    match ch {
                        'a' => {
                            show_s = true;
                            show_n = true;
                            show_r = true;
                            show_v = true;
                            show_m = true;
                            show_o = true;
                        }
                        's' => show_s = true,
                        'n' => show_n = true,
                        'r' => show_r = true,
                        'v' => show_v = true,
                        'm' => show_m = true,
                        'p' => show_p = true,
                        'i' => show_i = true,
                        'o' => show_o = true,
                        _ => bail!("uname: invalid option '-{ch}'"),
                    }
                }
            }
            other => bail!("uname: unrecognized option '{other}'"),
        }
    }

    if !(show_s || show_n || show_r || show_v || show_m || show_p || show_i || show_o) {
        show_s = true;
    }

    let info = query_os_version();
    let mut parts: Vec<&str> = Vec::new();
    if show_s {
        parts.push(&info.kernel);
    }
    if show_n {
        parts.push(&info.nodename);
    }
    if show_r {
        parts.push(&info.release);
    }
    if show_v {
        parts.push(&info.version);
    }
    if show_m {
        parts.push(&info.machine);
    }
    if show_p {
        parts.push(&info.machine);
    }
    if show_i {
        parts.push(&info.machine);
    }
    if show_o {
        parts.push(&info.os);
    }

    println!("{}", parts.join(" "));
    Ok(0)
}

// ---------------------------------------------------------------------------
// id & groups
// ---------------------------------------------------------------------------

struct AccountEntry {
    rid: u32,
    sid_str: String,
    name: String,
}

fn sid_to_account(sid: *mut core::ffi::c_void) -> AccountEntry {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::LookupAccountSidW;

    let mut sid_str = String::new();
    let mut rid = 0u32;

    // SAFETY: `sid` is a valid Windows SID pointer owned by the token buffer.
    unsafe {
        let mut wide_ptr: *mut u16 = ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut wide_ptr) != 0 && !wide_ptr.is_null() {
            let mut len = 0usize;
            while *wide_ptr.add(len) != 0 {
                len += 1;
            }
            sid_str = String::from_utf16_lossy(std::slice::from_raw_parts(wide_ptr, len));
            LocalFree(wide_ptr as *mut core::ffi::c_void);
            if let Some(last) = sid_str.rsplit('-').next() {
                rid = last.parse().unwrap_or(0);
            }
        }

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
        let mut name = sid_str.clone();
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
                    name = acc;
                }
            }
        }

        AccountEntry { rid, sid_str, name }
    }
}

fn query_current_identity() -> Result<(AccountEntry, Vec<AccountEntry>)> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenGroups, TokenUser, TOKEN_GROUPS, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: Standard read-only token queries on the current process.
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            bail!("failed to open current process token");
        }

        let user = {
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
            sid_to_account(tu.User.Sid)
        };

        let mut groups = Vec::new();
        {
            let mut needed: u32 = 0;
            GetTokenInformation(token, TokenGroups, ptr::null_mut(), 0, &mut needed);
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenGroups,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            ) != 0
            {
                let tg = &*(buf.as_ptr().cast::<TOKEN_GROUPS>());
                let count = tg.GroupCount as usize;
                let slice = std::slice::from_raw_parts(tg.Groups.as_ptr(), count);
                for g in slice {
                    let entry = sid_to_account(g.Sid);
                    if !entry.name.starts_with("S-1-5-5-") {
                        groups.push(entry);
                    }
                }
            }
        }

        CloseHandle(token);
        Ok((user, groups))
    }
}

pub fn run_id(args: &[String]) -> AppResult {
    let mut only_u = false;
    let mut only_g = false;
    let mut only_groups = false;
    let mut name_mode = false;
    let mut show_sid = false;

    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: id [OPTIONS]");
            println!("  -u, --user     Print only effective user ID (RID)");
            println!("  -g, --group    Print only primary group ID");
            println!("  -G, --groups   Print all group IDs");
            println!("  -n, --name     Print name instead of numeric ID (with -u/-g/-G)");
            println!("  --sid          Print full Windows SID string");
            return Ok(0);
        }
        match arg.as_str() {
            "--user" => only_u = true,
            "--group" => only_g = true,
            "--groups" => only_groups = true,
            "--name" => name_mode = true,
            "--sid" => show_sid = true,
            s if s.starts_with('-') && !s.starts_with("--") => {
                for ch in s[1..].chars() {
                    match ch {
                        'u' => only_u = true,
                        'g' => only_g = true,
                        'G' => only_groups = true,
                        'n' => name_mode = true,
                        'r' => {} // effective == real on Windows
                        _ => bail!("id: invalid option '-{ch}'"),
                    }
                }
            }
            other => bail!("id: unrecognized argument '{other}'"),
        }
    }

    let (user, groups) = query_current_identity()?;
    let primary = groups.first().unwrap_or(&user);

    if show_sid {
        println!("{} ({})", user.sid_str, user.name);
        return Ok(0);
    }
    if only_u {
        if name_mode {
            println!("{}", user.name);
        } else {
            println!("{}", user.rid);
        }
        return Ok(0);
    }
    if only_g {
        if name_mode {
            println!("{}", primary.name);
        } else {
            println!("{}", primary.rid);
        }
        return Ok(0);
    }
    if only_groups {
        let items: Vec<String> = groups
            .iter()
            .map(|g| {
                if name_mode {
                    g.name.clone()
                } else {
                    g.rid.to_string()
                }
            })
            .collect();
        println!("{}", items.join(" "));
        return Ok(0);
    }

    let grp_str: Vec<String> = groups
        .iter()
        .map(|g| format!("{}({})", g.rid, g.name))
        .collect();
    println!(
        "uid={}({}) gid={}({}) groups={}",
        user.rid,
        user.name,
        primary.rid,
        primary.name,
        grp_str.join(",")
    );
    Ok(0)
}

pub fn run_groups(args: &[String]) -> AppResult {
    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: groups");
            println!("Print the group memberships of the current user.");
            return Ok(0);
        }
    }
    let (_, groups) = query_current_identity()?;
    let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
    println!("{}", names.join(" "));
    Ok(0)
}

// ---------------------------------------------------------------------------
// free
// ---------------------------------------------------------------------------

struct MemSnapshot {
    total_phys: u64,
    avail_phys: u64,
    used_phys: u64,
    cache_bytes: u64,
    swap_total: u64,
    swap_used: u64,
    swap_free: u64,
}

/// Reads `\Memory\Free & Zero Page List Bytes` through PDH using the English counter
/// path (works on any Windows display language, no admin rights needed).
fn free_zero_page_list_bytes() -> Option<u64> {
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
        PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_LARGE,
    };
    let path: Vec<u16> = "\\Memory\\Free & Zero Page List Bytes\0"
        .encode_utf16()
        .collect();
    // SAFETY: PDH query lifecycle; the query handle is always closed before returning,
    // `path` is NUL-terminated and outlives the call, out-params point to locals.
    unsafe {
        let mut query = std::ptr::null_mut();
        if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
            return None;
        }
        let mut counter = std::ptr::null_mut();
        let mut result = None;
        if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) == 0
            && PdhCollectQueryData(query) == 0
        {
            let mut value: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
            if PdhGetFormattedCounterValue(counter, PDH_FMT_LARGE, std::ptr::null_mut(), &mut value)
                == 0
                && value.CStatus == 0
                && value.Anonymous.largeValue >= 0
            {
                result = Some(value.Anonymous.largeValue as u64);
            }
        }
        PdhCloseQuery(query);
        result
    }
}

fn query_memory() -> Result<MemSnapshot> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetPerformanceInfo, PERFORMANCE_INFORMATION,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    // SAFETY: Standard Win32 memory status queries with properly initialized struct sizes.
    unsafe {
        let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut ms) == 0 {
            bail!("GlobalMemoryStatusEx failed");
        }

        let mut pi: PERFORMANCE_INFORMATION = std::mem::zeroed();
        pi.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
        let has_pi = K32GetPerformanceInfo(&mut pi, pi.cb) != 0;

        let page_size = if has_pi { pi.PageSize as u64 } else { 4096 };
        let cache_bytes = if has_pi {
            (pi.SystemCache as u64).saturating_mul(page_size)
        } else {
            0
        };

        let total_phys = ms.ullTotalPhys;
        let avail_phys = ms.ullAvailPhys;
        let used_phys = total_phys.saturating_sub(avail_phys);
        // Windows "Available" = Free + Zero + Standby page lists. Linux `free` maps best as
        // free = Free+Zero lists, buff/cache = Standby (reclaimable cache) = available - free.
        // When the PDH counter is unavailable, fall back to SystemCache clamped to
        // AvailPhys (SystemCache also counts non-reclaimable modified pages).
        let cache_bytes = match free_zero_page_list_bytes() {
            Some(free) => avail_phys.saturating_sub(free.min(avail_phys)),
            None => cache_bytes.min(avail_phys),
        };

        // Windows PageFile = commit limit minus physical RAM
        let swap_total = ms.ullTotalPageFile.saturating_sub(total_phys);
        let commit_used = ms.ullTotalPageFile.saturating_sub(ms.ullAvailPageFile);
        let swap_used = commit_used.saturating_sub(used_phys).min(swap_total);
        let swap_free = swap_total.saturating_sub(swap_used);

        Ok(MemSnapshot {
            total_phys,
            avail_phys,
            used_phys,
            cache_bytes,
            swap_total,
            swap_used,
            swap_free,
        })
    }
}

pub fn run_free(args: &[String]) -> AppResult {
    let mut divisor: u64 = 1024;
    let mut human = false;
    let mut si = false;
    let mut show_total = false;
    let mut interval: Option<std::time::Duration> = None;
    let mut count: Option<usize> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--help" {
            println!("Usage: free [OPTIONS]");
            println!("  -b, --bytes      Show output in bytes");
            println!("  -k, --kibi       Show output in kibibytes (default)");
            println!("  -m, --mebi       Show output in mebibytes");
            println!("  -g, --gibi       Show output in gibibytes");
            println!("  -h, --human      Show human-readable output");
            println!("  --si             Use powers of 1000 instead of 1024");
            println!("  -t, --total      Show total for RAM + swap");
            println!("  -s N             Repeat printing every N seconds");
            println!("  -c N             Repeat printing N times");
            return Ok(0);
        }
        match arg.as_str() {
            "-b" | "--bytes" => divisor = 1,
            "-k" | "--kibi" => divisor = 1024,
            "-m" | "--mebi" => divisor = 1024 * 1024,
            "-g" | "--gibi" => divisor = 1024 * 1024 * 1024,
            "-h" | "--human" => human = true,
            "--si" => si = true,
            "-t" | "--total" => show_total = true,
            "-s" | "--seconds" => {
                i += 1;
                interval = Some(parse_duration(args.get(i).context("-s requires seconds")?)?);
            }
            "-c" | "--count" => {
                i += 1;
                count = Some(args.get(i).context("-c requires count")?.parse()?);
            }
            _ => bail!("free: unrecognized option '{arg}'"),
        }
        i += 1;
    }

    let effective_div = if si {
        match divisor {
            1024 => 1000,
            1_048_576 => 1_000_000,
            1_073_741_824 => 1_000_000_000,
            d => d,
        }
    } else {
        divisor
    };

    let fmt = |v: u64| -> String {
        if human {
            format_bytes_human(v, !si)
        } else {
            (v / effective_div).to_string()
        }
    };

    let iterations = count.unwrap_or(if interval.is_some() { usize::MAX } else { 1 });
    for iter in 0..iterations {
        let snap = query_memory()?;
        let free_only = snap.avail_phys.saturating_sub(snap.cache_bytes);
        println!(
            "{:<10} {:>12} {:>12} {:>12} {:>12} {:>12}",
            "", "total", "used", "free", "buff/cache", "available"
        );
        println!(
            "{:<10} {:>12} {:>12} {:>12} {:>12} {:>12}",
            "Mem:",
            fmt(snap.total_phys),
            fmt(snap.used_phys),
            fmt(free_only),
            fmt(snap.cache_bytes),
            fmt(snap.avail_phys),
        );
        println!(
            "{:<10} {:>12} {:>12} {:>12}",
            "Swap:",
            fmt(snap.swap_total),
            fmt(snap.swap_used),
            fmt(snap.swap_free),
        );
        if show_total {
            println!(
                "{:<10} {:>12} {:>12} {:>12}",
                "Total:",
                fmt(snap.total_phys + snap.swap_total),
                fmt(snap.used_phys + snap.swap_used),
                fmt(free_only + snap.swap_free),
            );
        }
        if let Some(dur) = interval {
            if iter + 1 < iterations {
                println!();
                thread::sleep(dur);
            }
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// lscpu
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct CpuSummary {
    architecture: String,
    byte_order: String,
    logical_cpus: usize,
    physical_cores: usize,
    sockets: usize,
    numa_nodes: usize,
    vendor_id: String,
    model_name: String,
    base_mhz: u32,
    l1d_bytes: u64,
    l1i_bytes: u64,
    l2_bytes: u64,
    l3_bytes: u64,
}

fn query_cpu_summary() -> Result<CpuSummary> {
    use windows_sys::Win32::System::SystemInformation::{
        CacheData, CacheInstruction, CacheUnified, GetLogicalProcessorInformationEx, RelationAll,
        RelationCache, RelationNumaNode, RelationProcessorCore, RelationProcessorPackage,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let cpu0 = hklm.open_subkey("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0");
    let (model_name, vendor_id, base_mhz) = match cpu0 {
        Ok(k) => {
            let model: String = k
                .get_value("ProcessorNameString")
                .unwrap_or_else(|_| "Unknown".to_string());
            let vendor: String = k
                .get_value("VendorIdentifier")
                .unwrap_or_else(|_| "Unknown".to_string());
            let mhz: u32 = k.get_value("~MHz").unwrap_or(0);
            (model.trim().to_string(), vendor.trim().to_string(), mhz)
        }
        Err(_) => ("Unknown".to_string(), "Unknown".to_string(), 0),
    };

    let mut logical_cpus = 0usize;
    let mut physical_cores = 0usize;
    let mut sockets = 0usize;
    let mut numa_nodes = 0usize;
    let mut l1d_bytes = 0u64;
    let mut l1i_bytes = 0u64;
    let mut l2_bytes = 0u64;
    let mut l3_bytes = 0u64;

    // SAFETY: Standard two-call Win32 pattern walking variable-length SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX records.
    unsafe {
        let mut needed: u32 = 0;
        GetLogicalProcessorInformationEx(RelationAll, ptr::null_mut(), &mut needed);
        if needed > 0 {
            let mut buf = vec![0u8; needed as usize];
            if GetLogicalProcessorInformationEx(
                RelationAll,
                buf.as_mut_ptr()
                    .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(),
                &mut needed,
            ) != 0
            {
                let mut offset = 0usize;
                while offset < needed as usize {
                    let rec = &*(buf
                        .as_ptr()
                        .add(offset)
                        .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>());
                    if rec.Size == 0 {
                        break;
                    }
                    if rec.Relationship == RelationProcessorCore {
                        physical_cores += 1;
                        let p = &rec.Anonymous.Processor;
                        let groups = p.GroupCount as usize;
                        let masks = std::slice::from_raw_parts(p.GroupMask.as_ptr(), groups);
                        for mask in masks {
                            logical_cpus += mask.Mask.count_ones() as usize;
                        }
                    } else if rec.Relationship == RelationProcessorPackage {
                        sockets += 1;
                    } else if rec.Relationship == RelationNumaNode {
                        numa_nodes += 1;
                    } else if rec.Relationship == RelationCache {
                        let c = &rec.Anonymous.Cache;
                        match (c.Level, c.Type) {
                            (1, t) if t == CacheData => l1d_bytes += c.CacheSize as u64,
                            (1, t) if t == CacheInstruction => l1i_bytes += c.CacheSize as u64,
                            (2, _) => l2_bytes += c.CacheSize as u64,
                            (3, t) if t == CacheUnified || t == CacheData => {
                                l3_bytes += c.CacheSize as u64;
                            }
                            _ => {}
                        }
                    }
                    offset += rec.Size as usize;
                }
            }
        }
    }

    if logical_cpus == 0 {
        logical_cpus = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
    }
    if physical_cores == 0 {
        physical_cores = logical_cpus;
    }
    if sockets == 0 {
        sockets = 1;
    }
    if numa_nodes == 0 {
        numa_nodes = 1;
    }

    Ok(CpuSummary {
        architecture: env::consts::ARCH.to_string(),
        byte_order: if cfg!(target_endian = "little") {
            "Little Endian".to_string()
        } else {
            "Big Endian".to_string()
        },
        logical_cpus,
        physical_cores,
        sockets,
        numa_nodes,
        vendor_id,
        model_name,
        base_mhz,
        l1d_bytes,
        l1i_bytes,
        l2_bytes,
        l3_bytes,
    })
}

pub fn run_lscpu(args: &[String]) -> AppResult {
    let mut json = false;
    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: lscpu [OPTIONS]");
            println!("  -J, --json    Output CPU information as JSON");
            return Ok(0);
        }
        match arg.as_str() {
            "-J" | "--json" => json = true,
            other => bail!("lscpu: unrecognized option '{other}'"),
        }
    }

    let info = query_cpu_summary()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(0);
    }

    let threads_per_core = (info.logical_cpus / info.physical_cores.max(1)).max(1);
    let cores_per_socket = (info.physical_cores / info.sockets.max(1)).max(1);

    println!("{:<22} {}", "Architecture:", info.architecture);
    println!("{:<22} {}", "Byte Order:", info.byte_order);
    println!("{:<22} {}", "CPU(s):", info.logical_cpus);
    println!("{:<22} {}", "Thread(s) per core:", threads_per_core);
    println!("{:<22} {}", "Core(s) per socket:", cores_per_socket);
    println!("{:<22} {}", "Socket(s):", info.sockets);
    println!("{:<22} {}", "NUMA node(s):", info.numa_nodes);
    println!("{:<22} {}", "Vendor ID:", info.vendor_id);
    println!("{:<22} {}", "Model name:", info.model_name);
    if info.base_mhz > 0 {
        println!("{:<22} {:.1}", "CPU MHz:", info.base_mhz as f64);
    }
    if info.l1d_bytes > 0 {
        println!(
            "{:<22} {}",
            "L1d cache:",
            format_bytes_human(info.l1d_bytes, true)
        );
    }
    if info.l1i_bytes > 0 {
        println!(
            "{:<22} {}",
            "L1i cache:",
            format_bytes_human(info.l1i_bytes, true)
        );
    }
    if info.l2_bytes > 0 {
        println!(
            "{:<22} {}",
            "L2 cache:",
            format_bytes_human(info.l2_bytes, true)
        );
    }
    if info.l3_bytes > 0 {
        println!(
            "{:<22} {}",
            "L3 cache:",
            format_bytes_human(info.l3_bytes, true)
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_live_windows_sysinfo_safely() {
        let os = query_os_version();
        assert_eq!(os.kernel, "Windows_NT");
        assert!(!os.nodename.is_empty());

        let mem = query_memory().unwrap();
        assert!(mem.total_phys > 0);
        // Linux `free` invariants: buff/cache is reclaimable (<= available) and the
        // displayed columns add up to the total.
        assert!(mem.cache_bytes <= mem.avail_phys);
        let free_only = mem.avail_phys - mem.cache_bytes;
        assert_eq!(mem.used_phys + free_only + mem.cache_bytes, mem.total_phys);

        let cpu = query_cpu_summary().unwrap();
        assert!(cpu.logical_cpus >= 1);
        assert!(cpu.physical_cores >= 1);

        let (user, _) = query_current_identity().unwrap();
        assert!(!user.name.is_empty());
    }
}
