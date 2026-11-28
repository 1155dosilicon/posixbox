//! `ss` (socket statistics) and `ip` (interfaces, addresses, routes) via Win32 IP Helper API.

use anyhow::{bail, Result};
use posixbox_common::{should_use_color, AppResult};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr;
use unicode_width::UnicodeWidthStr;

// ---------------------------------------------------------------------------
// ss
// ---------------------------------------------------------------------------

struct SockRow {
    netid: &'static str,
    state: &'static str,
    is_v6: bool,
    local: (IpAddr, u16),
    peer: (IpAddr, u16),
    pid: u32,
}

fn tcp_state_ss(code: u32) -> &'static str {
    match code {
        1 => "CLOSED",
        2 => "LISTEN",
        3 => "SYN-SENT",
        4 => "SYN-RECV",
        5 => "ESTAB",
        6 => "FIN-WAIT-1",
        7 => "FIN-WAIT-2",
        8 => "CLOSE-WAIT",
        9 => "CLOSING",
        10 => "LAST-ACK",
        11 => "TIME-WAIT",
        12 => "DELETE-TCB",
        _ => "UNCONN",
    }
}

fn query_pid_names() -> HashMap<u32, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut map = HashMap::new();
    // SAFETY: Standard read-only Toolhelp32 process snapshot iteration.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return map;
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
                map.insert(
                    pe.th32ProcessID,
                    String::from_utf16_lossy(&pe.szExeFile[..nul]),
                );
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    map
}

fn collect_sockets(want_tcp: bool, want_udp: bool, want_v4: bool, want_v6: bool) -> Vec<SockRow> {
    use windows_sys::Win32::Foundation::NO_ERROR;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    let mut rows = Vec::new();

    // SAFETY: Standard two-call Win32 IP Helper queries using unaligned struct reads.
    unsafe {
        if want_tcp && want_v4 {
            let mut sz = 0u32;
            GetExtendedTcpTable(
                ptr::null_mut(),
                &mut sz,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if sz >= 4 {
                let mut buf = vec![0u8; sz as usize];
                if GetExtendedTcpTable(
                    buf.as_mut_ptr().cast(),
                    &mut sz,
                    0,
                    AF_INET as u32,
                    TCP_TABLE_OWNER_PID_ALL,
                    0,
                ) == NO_ERROR
                {
                    let count = ptr::read_unaligned(buf.as_ptr().cast::<u32>()) as usize;
                    let base = buf.as_ptr().add(4).cast::<MIB_TCPROW_OWNER_PID>();
                    for i in 0..count {
                        let r = ptr::read_unaligned(base.add(i));
                        rows.push(SockRow {
                            netid: "tcp",
                            state: tcp_state_ss(r.dwState),
                            is_v6: false,
                            local: (
                                IpAddr::V4(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes())),
                                u16::from_be(r.dwLocalPort as u16),
                            ),
                            peer: (
                                IpAddr::V4(Ipv4Addr::from(r.dwRemoteAddr.to_ne_bytes())),
                                u16::from_be(r.dwRemotePort as u16),
                            ),
                            pid: r.dwOwningPid,
                        });
                    }
                }
            }
        }
        if want_tcp && want_v6 {
            let mut sz = 0u32;
            GetExtendedTcpTable(
                ptr::null_mut(),
                &mut sz,
                0,
                AF_INET6 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if sz >= 4 {
                let mut buf = vec![0u8; sz as usize];
                if GetExtendedTcpTable(
                    buf.as_mut_ptr().cast(),
                    &mut sz,
                    0,
                    AF_INET6 as u32,
                    TCP_TABLE_OWNER_PID_ALL,
                    0,
                ) == NO_ERROR
                {
                    let count = ptr::read_unaligned(buf.as_ptr().cast::<u32>()) as usize;
                    let base = buf.as_ptr().add(4).cast::<MIB_TCP6ROW_OWNER_PID>();
                    for i in 0..count {
                        let r = ptr::read_unaligned(base.add(i));
                        rows.push(SockRow {
                            netid: "tcp",
                            state: tcp_state_ss(r.dwState),
                            is_v6: true,
                            local: (
                                IpAddr::V6(Ipv6Addr::from(r.ucLocalAddr)),
                                u16::from_be(r.dwLocalPort as u16),
                            ),
                            peer: (
                                IpAddr::V6(Ipv6Addr::from(r.ucRemoteAddr)),
                                u16::from_be(r.dwRemotePort as u16),
                            ),
                            pid: r.dwOwningPid,
                        });
                    }
                }
            }
        }
        if want_udp && want_v4 {
            let mut sz = 0u32;
            GetExtendedUdpTable(
                ptr::null_mut(),
                &mut sz,
                0,
                AF_INET as u32,
                UDP_TABLE_OWNER_PID,
                0,
            );
            if sz >= 4 {
                let mut buf = vec![0u8; sz as usize];
                if GetExtendedUdpTable(
                    buf.as_mut_ptr().cast(),
                    &mut sz,
                    0,
                    AF_INET as u32,
                    UDP_TABLE_OWNER_PID,
                    0,
                ) == NO_ERROR
                {
                    let count = ptr::read_unaligned(buf.as_ptr().cast::<u32>()) as usize;
                    let base = buf.as_ptr().add(4).cast::<MIB_UDPROW_OWNER_PID>();
                    for i in 0..count {
                        let r = ptr::read_unaligned(base.add(i));
                        rows.push(SockRow {
                            netid: "udp",
                            state: "UNCONN",
                            is_v6: false,
                            local: (
                                IpAddr::V4(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes())),
                                u16::from_be(r.dwLocalPort as u16),
                            ),
                            peer: (IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
                            pid: r.dwOwningPid,
                        });
                    }
                }
            }
        }
        if want_udp && want_v6 {
            let mut sz = 0u32;
            GetExtendedUdpTable(
                ptr::null_mut(),
                &mut sz,
                0,
                AF_INET6 as u32,
                UDP_TABLE_OWNER_PID,
                0,
            );
            if sz >= 4 {
                let mut buf = vec![0u8; sz as usize];
                if GetExtendedUdpTable(
                    buf.as_mut_ptr().cast(),
                    &mut sz,
                    0,
                    AF_INET6 as u32,
                    UDP_TABLE_OWNER_PID,
                    0,
                ) == NO_ERROR
                {
                    let count = ptr::read_unaligned(buf.as_ptr().cast::<u32>()) as usize;
                    let base = buf.as_ptr().add(4).cast::<MIB_UDP6ROW_OWNER_PID>();
                    for i in 0..count {
                        let r = ptr::read_unaligned(base.add(i));
                        rows.push(SockRow {
                            netid: "udp",
                            state: "UNCONN",
                            is_v6: true,
                            local: (
                                IpAddr::V6(Ipv6Addr::from(r.ucLocalAddr)),
                                u16::from_be(r.dwLocalPort as u16),
                            ),
                            peer: (IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
                            pid: r.dwOwningPid,
                        });
                    }
                }
            }
        }
    }

    rows
}

fn fmt_endpoint(ip: IpAddr, port: u16, is_peer_wildcard: bool) -> String {
    if is_peer_wildcard {
        return match ip {
            IpAddr::V4(_) => "0.0.0.0:*".to_string(),
            IpAddr::V6(_) => "[::]:*".to_string(),
        };
    }
    match ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    }
}

pub fn run_ss(args: &[String]) -> AppResult {
    let mut tcp = false;
    let mut udp = false;
    let mut listening = false;
    let mut all = false;
    let mut show_proc = false;
    let mut only_v4 = false;
    let mut only_v6 = false;
    let mut no_header = false;

    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: ss [OPTIONS]");
            println!("  -t, --tcp        Display TCP sockets");
            println!("  -u, --udp        Display UDP sockets");
            println!("  -l, --listening  Display listening sockets");
            println!("  -a, --all        Display both listening and non-listening sockets");
            println!("  -n, --numeric    Do not resolve service names (default)");
            println!("  -p, --processes  Show process using socket");
            println!("  -4, --ipv4       Display only IPv4 sockets");
            println!("  -6, --ipv6       Display only IPv6 sockets");
            println!("  -H, --no-header  Suppress header line");
            return Ok(0);
        }
        match arg.as_str() {
            "--tcp" => tcp = true,
            "--udp" => udp = true,
            "--listening" => listening = true,
            "--all" => all = true,
            "--numeric" => {}
            "--processes" => show_proc = true,
            "--ipv4" => only_v4 = true,
            "--ipv6" => only_v6 = true,
            "--no-header" => no_header = true,
            s if s.starts_with('-') && !s.starts_with("--") => {
                for ch in s[1..].chars() {
                    match ch {
                        't' => tcp = true,
                        'u' => udp = true,
                        'l' => listening = true,
                        'a' => all = true,
                        'n' => {}
                        'p' => show_proc = true,
                        '4' => only_v4 = true,
                        '6' => only_v6 = true,
                        'H' => no_header = true,
                        _ => bail!("ss: invalid option '-{ch}'"),
                    }
                }
            }
            other => bail!("ss: unrecognized option '{other}'"),
        }
    }

    let want_tcp = tcp || !udp;
    let want_udp = udp || !tcp;
    let want_v4 = only_v4 || !only_v6;
    let want_v6 = only_v6 || !only_v4;

    let rows = collect_sockets(want_tcp, want_udp, want_v4, want_v6);
    let pid_names = if show_proc {
        query_pid_names()
    } else {
        HashMap::new()
    };

    if !no_header {
        if show_proc {
            println!(
                "{:<6} {:<11} {:<26} {:<26} PROCESS",
                "Netid", "State", "Local Address:Port", "Peer Address:Port"
            );
        } else {
            println!(
                "{:<6} {:<11} {:<26} Peer Address:Port",
                "Netid", "State", "Local Address:Port"
            );
        }
    }

    for r in rows {
        let is_listen_row = r.state == "LISTEN" || r.netid == "udp";
        if listening && !all && !is_listen_row {
            continue;
        }
        if !listening && !all && r.state == "LISTEN" {
            continue;
        }
        let _ = r.is_v6;
        let local_s = fmt_endpoint(r.local.0, r.local.1, false);
        let peer_s = fmt_endpoint(r.peer.0, r.peer.1, r.state == "LISTEN" || r.netid == "udp");

        if show_proc {
            let pname = pid_names
                .get(&r.pid)
                .map(|n| n.as_str())
                .unwrap_or("System");
            println!(
                "{:<6} {:<11} {:<26} {:<26} users:((\"{}\",pid={}))",
                r.netid, r.state, local_s, peer_s, pname, r.pid
            );
        } else {
            println!("{:<6} {:<11} {:<26} {}", r.netid, r.state, local_s, peer_s);
        }
    }

    Ok(0)
}

// ---------------------------------------------------------------------------
// ip (addr / link / route)
// ---------------------------------------------------------------------------

struct AdapterSummary {
    index: u32,
    name: String,
    description: String,
    oper_up: bool,
    mtu: u32,
    mac: String,
    link_speed_mbps: u64,
    addrs: Vec<(IpAddr, u8)>,
}

unsafe fn read_pwstr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

fn sockaddr_to_ip(sa: *const windows_sys::Win32::Networking::WinSock::SOCKADDR) -> Option<IpAddr> {
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6};
    if sa.is_null() {
        return None;
    }
    // SAFETY: Caller passes valid SOCKADDR pointer from Win32 IP Helper structs.
    unsafe {
        let family = (*sa).sa_family;
        if family == AF_INET {
            let sin = &*(sa.cast::<SOCKADDR_IN>());
            let octets = sin.sin_addr.S_un.S_addr.to_ne_bytes();
            Some(IpAddr::V4(Ipv4Addr::from(octets)))
        } else if family == AF_INET6 {
            let sin6 = &*(sa.cast::<SOCKADDR_IN6>());
            Some(IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.u.Byte)))
        } else {
            None
        }
    }
}

fn query_adapters() -> Result<Vec<AdapterSummary>> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_PREFIX, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

    let mut result = Vec::new();
    // SAFETY: Standard two-call Win32 GetAdaptersAddresses traversal.
    unsafe {
        let mut sz = 16384u32;
        let mut buf = vec![0u8; sz as usize];
        let mut err = GetAdaptersAddresses(
            AF_UNSPEC as u32,
            GAA_FLAG_INCLUDE_PREFIX,
            ptr::null(),
            buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
            &mut sz,
        );
        if err == ERROR_BUFFER_OVERFLOW {
            buf.resize(sz as usize, 0);
            err = GetAdaptersAddresses(
                AF_UNSPEC as u32,
                GAA_FLAG_INCLUDE_PREFIX,
                ptr::null(),
                buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                &mut sz,
            );
        }
        if err != NO_ERROR {
            bail!("GetAdaptersAddresses failed (error {err})");
        }

        let mut cur = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while !cur.is_null() {
            let a = &*cur;
            let index = a.Anonymous1.Anonymous.IfIndex;
            let name = read_pwstr(a.FriendlyName);
            let description = read_pwstr(a.Description);
            let oper_up = a.OperStatus == 1; // IfOperStatusUp
            let mac_len = (a.PhysicalAddressLength as usize).min(a.PhysicalAddress.len());
            let mac = if mac_len > 0 {
                a.PhysicalAddress[..mac_len]
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .join(":")
            } else {
                "00:00:00:00:00:00".to_string()
            };

            let mut addrs = Vec::new();
            let mut uni = a.FirstUnicastAddress;
            while !uni.is_null() {
                let u = &*uni;
                if let Some(ip) = sockaddr_to_ip(u.Address.lpSockaddr) {
                    addrs.push((ip, u.OnLinkPrefixLength));
                }
                uni = u.Next;
            }

            result.push(AdapterSummary {
                index,
                name,
                description,
                oper_up,
                mtu: a.Mtu,
                mac,
                link_speed_mbps: a.TransmitLinkSpeed / 1_000_000,
                addrs,
            });
            cur = a.Next;
        }
    }

    result.sort_by_key(|a| a.index);
    Ok(result)
}

fn pad_display_right(s: &str, target_width: usize) -> String {
    let w = UnicodeWidthStr::width(s);
    if w >= target_width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(target_width - w))
    }
}

fn format_ip_brief_addr(
    adapters: &[AdapterSummary],
    want_v4: bool,
    want_v6: bool,
    color: bool,
) -> String {
    let name_w = adapters
        .iter()
        .map(|a| UnicodeWidthStr::width(a.name.as_str()))
        .max()
        .unwrap_or(0)
        .max(15)
        + 1;
    let mut out = String::new();
    for ad in adapters {
        let filtered_addrs: Vec<String> = ad
            .addrs
            .iter()
            .filter(|(ip, _)| match ip {
                IpAddr::V4(_) => want_v4,
                IpAddr::V6(_) => want_v6,
            })
            .map(|(ip, pfx)| format!("{ip}/{pfx}"))
            .collect();
        let state = if ad.oper_up { "UP" } else { "DOWN" };
        let name_col = pad_display_right(&ad.name, name_w);
        let st_padded = format!("{state:<14}");
        let st_col = if color {
            if ad.oper_up {
                format!("\x1b[32m{st_padded}\x1b[0m")
            } else {
                format!("\x1b[31m{st_padded}\x1b[0m")
            }
        } else {
            st_padded
        };
        if filtered_addrs.is_empty() {
            let st_trim = if color {
                if ad.oper_up {
                    format!("\x1b[32m{state}\x1b[0m")
                } else {
                    format!("\x1b[31m{state}\x1b[0m")
                }
            } else {
                state.to_string()
            };
            out.push_str(&format!("{name_col} {st_trim}\n"));
        } else {
            out.push_str(&format!(
                "{name_col} {st_col} {}\n",
                filtered_addrs.join(" ")
            ));
        }
    }
    out
}

fn format_ip_brief_link(adapters: &[AdapterSummary], color: bool) -> String {
    let name_w = adapters
        .iter()
        .map(|a| UnicodeWidthStr::width(a.name.as_str()))
        .max()
        .unwrap_or(0)
        .max(15)
        + 1;
    let mut out = String::new();
    for ad in adapters {
        let state = if ad.oper_up { "UP" } else { "DOWN" };
        let name_col = pad_display_right(&ad.name, name_w);
        let st_padded = format!("{state:<14}");
        let st_col = if color {
            if ad.oper_up {
                format!("\x1b[32m{st_padded}\x1b[0m")
            } else {
                format!("\x1b[31m{st_padded}\x1b[0m")
            }
        } else {
            st_padded
        };
        out.push_str(&format!("{name_col} {st_col} {}\n", ad.mac));
    }
    out
}

pub fn run_ip(args: &[String]) -> AppResult {
    let mut brief = false;
    let mut only_v4 = false;
    let mut only_v6 = false;
    let mut color_mode = "never".to_string();
    let mut positional = Vec::new();

    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: ip [OPTIONS] OBJECT [COMMAND]");
            println!("Objects:");
            println!("  a, addr, address   Show IP addresses on all interfaces");
            println!("  l, link            Show network interfaces and MAC/MTU/status");
            println!("  r, route           Show routing table");
            println!("Options:");
            println!("  -br, --brief       Compact tabular output");
            println!("  -4 / -6            Restrict to IPv4 or IPv6");
            println!("  -c, --color        Colorize output");
            return Ok(0);
        }
        match arg.as_str() {
            "-br" | "-brief" | "--brief" => brief = true,
            "-4" => only_v4 = true,
            "-6" => only_v6 = true,
            "-c" | "--color" => color_mode = "auto".to_string(),
            _ if arg.starts_with('-') => bail!("unrecognized option '{arg}'"),
            _ => positional.push(arg.clone()),
        }
    }

    let color = should_use_color(&color_mode);
    let obj = positional.first().map(|s| s.as_str()).unwrap_or("addr");
    let want_v4 = only_v4 || !only_v6;
    let want_v6 = only_v6 || !only_v4;

    match obj {
        "a" | "addr" | "address" => {
            let adapters = query_adapters()?;
            if brief {
                print!(
                    "{}",
                    format_ip_brief_addr(&adapters, want_v4, want_v6, color)
                );
            } else {
                for ad in adapters {
                    let state = if ad.oper_up { "UP" } else { "DOWN" };
                    println!(
                        "{}: {}: <{}> mtu {} state {}",
                        ad.index, ad.name, state, ad.mtu, state
                    );
                    println!("    link/ether {} ({})", ad.mac, ad.description);
                    for (ip, pfx) in &ad.addrs {
                        match ip {
                            IpAddr::V4(_) if want_v4 => println!("    inet {ip}/{pfx}"),
                            IpAddr::V6(_) if want_v6 => println!("    inet6 {ip}/{pfx}"),
                            _ => {}
                        }
                    }
                }
            }
            Ok(0)
        }
        "l" | "link" => {
            let adapters = query_adapters()?;
            if brief {
                print!("{}", format_ip_brief_link(&adapters, color));
            } else {
                for ad in adapters {
                    let state = if ad.oper_up { "UP" } else { "DOWN" };
                    let speed = if ad.link_speed_mbps > 0 && ad.link_speed_mbps < 1_000_000 {
                        format!(" speed {}Mb/s", ad.link_speed_mbps)
                    } else {
                        String::new()
                    };
                    println!(
                        "{}: {}: <{}> mtu {} state {}{}",
                        ad.index, ad.name, state, ad.mtu, state, speed
                    );
                    println!("    link/ether {} ({})", ad.mac, ad.description);
                }
            }
            Ok(0)
        }
        "r" | "route" => show_routes(want_v4, want_v6),
        other => bail!("unsupported object '{other}' (expected addr, link, or route)"),
    }
}

fn show_routes(want_v4: bool, want_v6: bool) -> AppResult {
    use windows_sys::Win32::Foundation::NO_ERROR;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIpForwardTable2, MIB_IPFORWARD_TABLE2,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_INET};

    let if_names: HashMap<u32, String> = query_adapters()
        .unwrap_or_default()
        .into_iter()
        .map(|a| (a.index, a.name))
        .collect();

    let sock_inet_to_ip = |si: &SOCKADDR_INET| -> Option<IpAddr> {
        // SAFETY: SOCKADDR_INET starts with si_family discriminating Ipv4/Ipv6.
        unsafe {
            if si.si_family == AF_INET {
                let octets = si.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes();
                Some(IpAddr::V4(Ipv4Addr::from(octets)))
            } else if si.si_family == AF_INET6 {
                Some(IpAddr::V6(Ipv6Addr::from(si.Ipv6.sin6_addr.u.Byte)))
            } else {
                None
            }
        }
    };

    // SAFETY: Standard Win32 GetIpForwardTable2 + FreeMibTable lifecycle.
    unsafe {
        let mut table_ptr: *mut MIB_IPFORWARD_TABLE2 = ptr::null_mut();
        let family = if want_v4 && !want_v6 {
            AF_INET
        } else if want_v6 && !want_v4 {
            AF_INET6
        } else {
            AF_UNSPEC
        };
        let err = GetIpForwardTable2(family, &mut table_ptr);
        if err != NO_ERROR || table_ptr.is_null() {
            bail!("GetIpForwardTable2 failed (error {err})");
        }

        let count = (*table_ptr).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table_ptr).Table.as_ptr(), count);
        for row in rows {
            let Some(dst) = sock_inet_to_ip(&row.DestinationPrefix.Prefix) else {
                continue;
            };
            let pfx = row.DestinationPrefix.PrefixLength;
            let dst_str = if pfx == 0 && dst.is_unspecified() {
                "default".to_string()
            } else {
                format!("{dst}/{pfx}")
            };
            let dev = if_names
                .get(&row.InterfaceIndex)
                .map(|s| s.as_str())
                .unwrap_or("?");
            let via = sock_inet_to_ip(&row.NextHop)
                .filter(|ip| !ip.is_unspecified())
                .map(|ip| format!(" via {ip}"))
                .unwrap_or_default();
            println!("{dst_str}{via} dev {dev} metric {}", row.Metric);
        }

        FreeMibTable(table_ptr.cast());
    }

    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_live_adapters_and_sockets() {
        let adapters = query_adapters().unwrap();
        assert!(!adapters.is_empty());
        let _ = collect_sockets(true, true, true, false);
    }

    #[test]
    fn aligns_ip_brief_columns_with_long_unicode_names() {
        let adapters = vec![
            AdapterSummary {
                index: 1,
                name: "Wi-Fi".into(),
                description: "Wireless".into(),
                oper_up: true,
                mtu: 1500,
                mac: "aa:bb:cc:dd:ee:01".into(),
                link_speed_mbps: 1000,
                addrs: vec![(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), 24)],
            },
            AdapterSummary {
                index: 2,
                name: "Conexão de Rede Bluetooth 2".into(),
                description: "Bluetooth".into(),
                oper_up: false,
                mtu: 1500,
                mac: "aa:bb:cc:dd:ee:02".into(),
                link_speed_mbps: 0,
                addrs: vec![(IpAddr::V4(Ipv4Addr::new(169, 254, 1, 2)), 16)],
            },
            AdapterSummary {
                index: 3,
                name: "vEthernet (Default Switch Long Name)".into(),
                description: "Hyper-V".into(),
                oper_up: true,
                mtu: 1500,
                mac: "aa:bb:cc:dd:ee:03".into(),
                link_speed_mbps: 10000,
                addrs: vec![(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 20)],
            },
        ];

        let addr_out = format_ip_brief_addr(&adapters, true, true, false);
        let addr_lines: Vec<&str> = addr_out.lines().collect();
        assert_eq!(addr_lines.len(), 3);
        let state_cols: Vec<usize> = addr_lines
            .iter()
            .map(|l| {
                let byte_pos = l.find("UP").or_else(|| l.find("DOWN")).unwrap();
                UnicodeWidthStr::width(&l[..byte_pos])
            })
            .collect();
        assert_eq!(state_cols[0], state_cols[1]);
        assert_eq!(state_cols[1], state_cols[2]);

        let link_out = format_ip_brief_link(&adapters, false);
        let link_lines: Vec<&str> = link_out.lines().collect();
        assert_eq!(link_lines.len(), 3);
        let mac_cols: Vec<usize> = link_lines
            .iter()
            .map(|l| {
                let byte_pos = l.find("aa:bb:").unwrap();
                UnicodeWidthStr::width(&l[..byte_pos])
            })
            .collect();
        assert_eq!(mac_cols[0], mac_cols[1]);
        assert_eq!(mac_cols[1], mac_cols[2]);
    }
}
