//! `lsblk` (physical disks & volumes via Storage IOCTLs) and
//! `lsof` (locked files via official Windows Restart Manager API + active sockets via IP Helper).

use crate::proc_mgmt::enumerate_processes;
use anyhow::{bail, Context, Result};
use posixbox_common::{format_bytes_human, AppResult};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::ptr;

// ---------------------------------------------------------------------------
// lsblk
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct VolumeInfo {
    name: String,
    disk_number: Option<u32>,
    partition_number: Option<u32>,
    mountpoints: Vec<String>,
    fs_type: String,
    label: String,
    size_bytes: u64,
    free_bytes: u64,
    readonly: bool,
}

#[derive(Debug, Serialize)]
struct DiskInfo {
    name: String,
    disk_number: u32,
    media_type: String,
    removable: bool,
    size_bytes: u64,
    model: String,
    children: Vec<VolumeInfo>,
}

fn query_volume_disk_number(vol_no_trailing_slash: &str) -> Option<(u32, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{
        IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let wide: Vec<u16> = vol_no_trailing_slash
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: Read-only zero-access open + IOCTL_STORAGE_GET_DEVICE_NUMBER (works without admin).
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return None;
        }
        let mut sdn: STORAGE_DEVICE_NUMBER = std::mem::zeroed();
        let mut returned: u32 = 0;
        let ok = DeviceIoControl(
            h,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            ptr::null(),
            0,
            (&mut sdn as *mut STORAGE_DEVICE_NUMBER).cast(),
            std::mem::size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            &mut returned,
            ptr::null_mut(),
        ) != 0;
        CloseHandle(h);
        if ok {
            Some((sdn.DeviceNumber, sdn.PartitionNumber))
        } else {
            None
        }
    }
}

fn query_physical_disk(disk_num: u32) -> Option<DiskInfo> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
        DEVICE_SEEK_PENALTY_DESCRIPTOR, GET_LENGTH_INFORMATION, IOCTL_DISK_GET_LENGTH_INFO,
        IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let dev_path = format!("\\\\.\\PhysicalDrive{disk_num}");
    let wide: Vec<u16> = dev_path.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: Standard read-only storage property queries via IOCTL_STORAGE_QUERY_PROPERTY.
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return None;
        }

        let mut model = String::new();
        let mut removable = false;
        let mut bus_name = "disk".to_string();

        // 1. StorageDeviceProperty -> vendor/product/removable/bus
        let mut query: STORAGE_PROPERTY_QUERY = std::mem::zeroed();
        query.PropertyId = StorageDeviceProperty;
        query.QueryType = PropertyStandardQuery;
        let mut buf = [0u8; 1024];
        let mut returned: u32 = 0;
        if DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&query as *const STORAGE_PROPERTY_QUERY).cast(),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut returned,
            ptr::null_mut(),
        ) != 0
            && returned as usize >= std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>()
        {
            let desc = &*(buf.as_ptr().cast::<STORAGE_DEVICE_DESCRIPTOR>());
            removable = desc.RemovableMedia;

            let read_cstr = |off: u32| -> String {
                let o = off as usize;
                if o == 0 || o >= returned as usize {
                    return String::new();
                }
                let slice = &buf[o..returned as usize];
                let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
                String::from_utf8_lossy(&slice[..end]).trim().to_string()
            };
            let vendor = read_cstr(desc.VendorIdOffset);
            let product = read_cstr(desc.ProductIdOffset);
            model = match (vendor.is_empty(), product.is_empty()) {
                (true, true) => String::new(),
                (true, false) => product,
                (false, true) => vendor,
                (false, false) => {
                    if product.starts_with(&vendor) {
                        product
                    } else {
                        format!("{vendor} {product}")
                    }
                }
            };
            // BusType: 17 = NVMe, 7 = USB, 11 = SATA, 8 = RAID
            bus_name = match desc.BusType {
                17 => "nvme".to_string(),
                7 => "usb".to_string(),
                8 => "raid".to_string(),
                _ => "disk".to_string(),
            };
        }

        // 2. Seek penalty -> SSD vs HDD
        let mut seek_q: STORAGE_PROPERTY_QUERY = std::mem::zeroed();
        seek_q.PropertyId = StorageDeviceSeekPenaltyProperty;
        seek_q.QueryType = PropertyStandardQuery;
        let mut seek_desc: DEVICE_SEEK_PENALTY_DESCRIPTOR = std::mem::zeroed();
        let mut seek_ret: u32 = 0;
        if DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&seek_q as *const STORAGE_PROPERTY_QUERY).cast(),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            (&mut seek_desc as *mut DEVICE_SEEK_PENALTY_DESCRIPTOR).cast(),
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            &mut seek_ret,
            ptr::null_mut(),
        ) != 0
        {
            if !seek_desc.IncursSeekPenalty && bus_name == "disk" {
                bus_name = "ssd".to_string();
            } else if seek_desc.IncursSeekPenalty && bus_name == "disk" {
                bus_name = "hdd".to_string();
            }
        }

        // 3. Disk length (may require elevation on some systems; falls back to sum of volumes)
        let mut len_info: GET_LENGTH_INFORMATION = std::mem::zeroed();
        let mut len_ret: u32 = 0;
        let size_bytes = if DeviceIoControl(
            h,
            IOCTL_DISK_GET_LENGTH_INFO,
            ptr::null(),
            0,
            (&mut len_info as *mut GET_LENGTH_INFORMATION).cast(),
            std::mem::size_of::<GET_LENGTH_INFORMATION>() as u32,
            &mut len_ret,
            ptr::null_mut(),
        ) != 0
        {
            len_info.Length.max(0) as u64
        } else {
            0
        };

        CloseHandle(h);
        Some(DiskInfo {
            name: format!("disk{disk_num}"),
            disk_number: disk_num,
            media_type: bus_name,
            removable,
            size_bytes,
            model,
            children: Vec::new(),
        })
    }
}

fn enumerate_volumes() -> Vec<VolumeInfo> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW,
        GetVolumeInformationW, GetVolumePathNamesForVolumeNameW,
    };
    const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;

    let mut volumes = Vec::new();
    let mut name_buf = [0u16; 260];

    // SAFETY: Standard Win32 volume enumeration APIs with bounded stack buffers.
    unsafe {
        let handle = FindFirstVolumeW(name_buf.as_mut_ptr(), name_buf.len() as u32);
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return volumes;
        }

        loop {
            let nul = name_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(name_buf.len());
            let vol_guid = String::from_utf16_lossy(&name_buf[..nul]);

            // Mount points (e.g. "C:\", "D:\")
            let mut mp_buf = [0u16; 1024];
            let mut mp_len: u32 = 0;
            let mut mountpoints = Vec::new();
            if GetVolumePathNamesForVolumeNameW(
                name_buf.as_ptr(),
                mp_buf.as_mut_ptr(),
                mp_buf.len() as u32,
                &mut mp_len,
            ) != 0
            {
                let mut start = 0usize;
                let end = (mp_len as usize).min(mp_buf.len());
                while start < end && mp_buf[start] != 0 {
                    let mut p = start;
                    while p < end && mp_buf[p] != 0 {
                        p += 1;
                    }
                    mountpoints.push(String::from_utf16_lossy(&mp_buf[start..p]));
                    start = p + 1;
                }
            }

            // Filesystem & label
            let mut label_buf = [0u16; 260];
            let mut fs_buf = [0u16; 64];
            let mut flags: u32 = 0;
            let mut fs_type = String::new();
            let mut label = String::new();
            if GetVolumeInformationW(
                name_buf.as_ptr(),
                label_buf.as_mut_ptr(),
                label_buf.len() as u32,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut flags,
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            ) != 0
            {
                let ln = label_buf
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(label_buf.len());
                let fn_len = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
                label = String::from_utf16_lossy(&label_buf[..ln]);
                fs_type = String::from_utf16_lossy(&fs_buf[..fn_len]);
            }

            // Size & free space
            let mut total_bytes: u64 = 0;
            let mut free_bytes: u64 = 0;
            let mut avail_bytes: u64 = 0;
            let _ = GetDiskFreeSpaceExW(
                name_buf.as_ptr(),
                &mut avail_bytes,
                &mut total_bytes,
                &mut free_bytes,
            );

            let trimmed = vol_guid.trim_end_matches('\\');
            let dev_pair = query_volume_disk_number(trimmed);
            let short_name = mountpoints
                .first()
                .map(|m| m.trim_end_matches('\\').to_string())
                .unwrap_or_else(|| {
                    vol_guid
                        .trim_start_matches("\\\\?\\Volume")
                        .trim_end_matches('\\')
                        .to_string()
                });

            volumes.push(VolumeInfo {
                name: short_name,
                disk_number: dev_pair.map(|(d, _)| d),
                partition_number: dev_pair.map(|(_, p)| p),
                mountpoints,
                fs_type,
                label,
                size_bytes: total_bytes,
                free_bytes,
                readonly: (flags & FILE_READ_ONLY_VOLUME) != 0,
            });

            if FindNextVolumeW(handle, name_buf.as_mut_ptr(), name_buf.len() as u32) == 0 {
                break;
            }
        }
        FindVolumeClose(handle);
    }

    volumes
}

pub fn run_lsblk(args: &[String]) -> AppResult {
    let mut show_all = false;
    let mut bytes_mode = false;
    let mut fs_mode = false;
    let mut json = false;
    let mut no_headings = false;

    for arg in args {
        if arg == "-h" || arg == "--help" {
            println!("Usage: lsblk [OPTIONS]");
            println!("  -a, --all          Include unmounted volumes");
            println!("  -b, --bytes        Print SIZE in bytes");
            println!("  -f, --fs           Output filesystem and label columns");
            println!("  -J, --json         Use JSON output format");
            println!("  -n, --noheadings   Do not print a header line");
            return Ok(0);
        }
        match arg.as_str() {
            "-a" | "--all" => show_all = true,
            "-b" | "--bytes" => bytes_mode = true,
            "-f" | "--fs" => fs_mode = true,
            "-J" | "--json" => json = true,
            "-n" | "--noheadings" => no_headings = true,
            s if s.starts_with('-') && !s.starts_with("--") => {
                for ch in s[1..].chars() {
                    match ch {
                        'a' => show_all = true,
                        'b' => bytes_mode = true,
                        'f' => fs_mode = true,
                        'J' => json = true,
                        'n' => no_headings = true,
                        _ => bail!("lsblk: invalid option '-{ch}'"),
                    }
                }
            }
            other => bail!("lsblk: unrecognized option '{other}'"),
        }
    }

    let mut disks: BTreeMap<u32, DiskInfo> = BTreeMap::new();
    for idx in 0..32u32 {
        if let Some(d) = query_physical_disk(idx) {
            disks.insert(idx, d);
        }
    }

    let volumes = enumerate_volumes();
    let mut orphan_vols = Vec::new();
    for v in volumes {
        if !show_all && v.mountpoints.is_empty() {
            continue;
        }
        if let Some(dn) = v.disk_number {
            if let Some(disk) = disks.get_mut(&dn) {
                disk.children.push(v);
                continue;
            }
        }
        orphan_vols.push(v);
    }

    for disk in disks.values_mut() {
        disk.children
            .sort_by_key(|v| v.partition_number.unwrap_or(999));
        if disk.size_bytes == 0 {
            disk.size_bytes = disk.children.iter().map(|v| v.size_bytes).sum();
        }
    }

    let disk_list: Vec<DiskInfo> = disks.into_values().collect();
    if json {
        #[derive(Serialize)]
        struct Output {
            blockdevices: Vec<DiskInfo>,
            unattached_volumes: Vec<VolumeInfo>,
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&Output {
                blockdevices: disk_list,
                unattached_volumes: orphan_vols,
            })?
        );
        return Ok(0);
    }

    let fmt_sz = |b: u64| -> String {
        if b == 0 {
            "-".to_string()
        } else if bytes_mode {
            b.to_string()
        } else {
            format_bytes_human(b, true)
        }
    };

    if fs_mode {
        if !no_headings {
            println!(
                "{:<16} {:<8} {:<16} {:>10} {:>10} MOUNTPOINTS",
                "NAME", "FSTYPE", "LABEL", "SIZE", "FSAVAIL"
            );
        }
        for d in &disk_list {
            println!(
                "{:<16} {:<8} {:<16} {:>10}",
                d.name,
                d.media_type,
                d.model,
                fmt_sz(d.size_bytes),
            );
            for (idx, v) in d.children.iter().enumerate() {
                let branch = if idx + 1 == d.children.len() {
                    "└─"
                } else {
                    "├─"
                };
                println!(
                    "{:<16} {:<8} {:<16} {:>10} {:>10} {}",
                    format!("{branch}{}", v.name),
                    v.fs_type,
                    v.label,
                    fmt_sz(v.size_bytes),
                    fmt_sz(v.free_bytes),
                    v.mountpoints.join(",")
                );
            }
        }
    } else {
        if !no_headings {
            println!(
                "{:<16} {:>2} {:>10} {:>2} {:<6} {:<14} MODEL",
                "NAME", "RM", "SIZE", "RO", "TYPE", "MOUNTPOINTS"
            );
        }
        for d in &disk_list {
            println!(
                "{:<16} {:>2} {:>10} {:>2} {:<6} {:<14} {}",
                d.name,
                u8::from(d.removable),
                fmt_sz(d.size_bytes),
                0,
                d.media_type,
                "",
                d.model
            );
            for (idx, v) in d.children.iter().enumerate() {
                let branch = if idx + 1 == d.children.len() {
                    "└─"
                } else {
                    "├─"
                };
                println!(
                    "{:<16} {:>2} {:>10} {:>2} {:<6} {:<14} {}",
                    format!("{branch}{}", v.name),
                    u8::from(d.removable),
                    fmt_sz(v.size_bytes),
                    u8::from(v.readonly),
                    "part",
                    v.mountpoints.join(","),
                    if v.fs_type.is_empty() {
                        String::new()
                    } else {
                        format!("[{}]", v.fs_type)
                    }
                );
            }
        }
        for v in &orphan_vols {
            println!(
                "{:<16} {:>2} {:>10} {:>2} {:<6} {:<14} [{}]",
                v.name,
                0,
                fmt_sz(v.size_bytes),
                u8::from(v.readonly),
                "vol",
                v.mountpoints.join(","),
                v.fs_type
            );
        }
    }

    Ok(0)
}

// ---------------------------------------------------------------------------
// lsof (Restart Manager for locked files + IP Helper for open sockets)
// ---------------------------------------------------------------------------

struct LockedByProc {
    pid: u32,
    app_name: String,
    file: String,
}

fn query_file_lockers(paths: &[String]) -> Result<Vec<LockedByProc>> {
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::RestartManager::{
        RmEndSession, RmGetList, RmRegisterResources, RmStartSession, CCH_RM_SESSION_KEY,
        RM_PROCESS_INFO,
    };

    let mut results = Vec::new();
    for raw_path in paths {
        let abs = Path::new(raw_path)
            .canonicalize()
            .unwrap_or_else(|_| Path::new(raw_path).to_path_buf());
        let cleaned = abs
            .to_string_lossy()
            .trim_start_matches("\\\\?\\")
            .to_string();
        let wide: Vec<u16> = cleaned.encode_utf16().chain(std::iter::once(0)).collect();

        // SAFETY: Official Windows Restart Manager session lifecycle (read-only query).
        unsafe {
            let mut session: u32 = 0;
            let mut key = [0u16; (CCH_RM_SESSION_KEY as usize) + 1];
            if RmStartSession(&mut session, 0, key.as_mut_ptr()) != ERROR_SUCCESS {
                continue;
            }
            let file_ptr = wide.as_ptr();
            if RmRegisterResources(session, 1, &file_ptr, 0, ptr::null(), 0, ptr::null())
                == ERROR_SUCCESS
            {
                let mut needed: u32 = 0;
                let mut count: u32 = 0;
                let mut reason: u32 = 0;
                let err = RmGetList(
                    session,
                    &mut needed,
                    &mut count,
                    ptr::null_mut(),
                    &mut reason,
                );
                if err == ERROR_MORE_DATA && needed > 0 {
                    let mut infos: Vec<RM_PROCESS_INFO> = vec![std::mem::zeroed(); needed as usize];
                    count = needed;
                    if RmGetList(
                        session,
                        &mut needed,
                        &mut count,
                        infos.as_mut_ptr(),
                        &mut reason,
                    ) == ERROR_SUCCESS
                    {
                        for info in &infos[..count as usize] {
                            let nul = info
                                .strAppName
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(info.strAppName.len());
                            let app_name = String::from_utf16_lossy(&info.strAppName[..nul]);
                            results.push(LockedByProc {
                                pid: info.Process.dwProcessId,
                                app_name,
                                file: cleaned.clone(),
                            });
                        }
                    }
                }
            }
            RmEndSession(session);
        }
    }
    Ok(results)
}

struct SocketRow {
    pid: u32,
    proto: &'static str,
    ip_ver: &'static str,
    local_addr: IpAddr,
    local_port: u16,
    remote: Option<(IpAddr, u16)>,
    state: &'static str,
}

fn tcp_state_name(state: u32) -> &'static str {
    match state {
        1 => "CLOSED",
        2 => "LISTEN",
        3 => "SYN_SENT",
        4 => "SYN_RCVD",
        5 => "ESTABLISHED",
        6 => "FIN_WAIT1",
        7 => "FIN_WAIT2",
        8 => "CLOSE_WAIT",
        9 => "CLOSING",
        10 => "LAST_ACK",
        11 => "TIME_WAIT",
        12 => "DELETE_TCB",
        _ => "UNKNOWN",
    }
}

fn query_sockets() -> Vec<SocketRow> {
    use windows_sys::Win32::Foundation::NO_ERROR;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    let mut rows = Vec::new();

    // SAFETY: Standard two-call Win32 IP Helper table queries with aligned buffers.
    unsafe {
        // TCP IPv4
        let mut sz: u32 = 0;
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
                    let la = IpAddr::V4(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()));
                    let lp = u16::from_be(r.dwLocalPort as u16);
                    let ra = IpAddr::V4(Ipv4Addr::from(r.dwRemoteAddr.to_ne_bytes()));
                    let rp = u16::from_be(r.dwRemotePort as u16);
                    let remote = if r.dwState == 2 { None } else { Some((ra, rp)) };
                    rows.push(SocketRow {
                        pid: r.dwOwningPid,
                        proto: "TCP",
                        ip_ver: "IPv4",
                        local_addr: la,
                        local_port: lp,
                        remote,
                        state: tcp_state_name(r.dwState),
                    });
                }
            }
        }

        // TCP IPv6
        let mut sz6: u32 = 0;
        GetExtendedTcpTable(
            ptr::null_mut(),
            &mut sz6,
            0,
            AF_INET6 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if sz6 >= 4 {
            let mut buf = vec![0u8; sz6 as usize];
            if GetExtendedTcpTable(
                buf.as_mut_ptr().cast(),
                &mut sz6,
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
                    let la = IpAddr::V6(Ipv6Addr::from(r.ucLocalAddr));
                    let lp = u16::from_be(r.dwLocalPort as u16);
                    let ra = IpAddr::V6(Ipv6Addr::from(r.ucRemoteAddr));
                    let rp = u16::from_be(r.dwRemotePort as u16);
                    let remote = if r.dwState == 2 { None } else { Some((ra, rp)) };
                    rows.push(SocketRow {
                        pid: r.dwOwningPid,
                        proto: "TCP",
                        ip_ver: "IPv6",
                        local_addr: la,
                        local_port: lp,
                        remote,
                        state: tcp_state_name(r.dwState),
                    });
                }
            }
        }

        // UDP IPv4
        let mut usz: u32 = 0;
        GetExtendedUdpTable(
            ptr::null_mut(),
            &mut usz,
            0,
            AF_INET as u32,
            UDP_TABLE_OWNER_PID,
            0,
        );
        if usz >= 4 {
            let mut buf = vec![0u8; usz as usize];
            if GetExtendedUdpTable(
                buf.as_mut_ptr().cast(),
                &mut usz,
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
                    let la = IpAddr::V4(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()));
                    let lp = u16::from_be(r.dwLocalPort as u16);
                    rows.push(SocketRow {
                        pid: r.dwOwningPid,
                        proto: "UDP",
                        ip_ver: "IPv4",
                        local_addr: la,
                        local_port: lp,
                        remote: None,
                        state: "",
                    });
                }
            }
        }

        // UDP IPv6
        let mut usz6: u32 = 0;
        GetExtendedUdpTable(
            ptr::null_mut(),
            &mut usz6,
            0,
            AF_INET6 as u32,
            UDP_TABLE_OWNER_PID,
            0,
        );
        if usz6 >= 4 {
            let mut buf = vec![0u8; usz6 as usize];
            if GetExtendedUdpTable(
                buf.as_mut_ptr().cast(),
                &mut usz6,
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
                    let la = IpAddr::V6(Ipv6Addr::from(r.ucLocalAddr));
                    let lp = u16::from_be(r.dwLocalPort as u16);
                    rows.push(SocketRow {
                        pid: r.dwOwningPid,
                        proto: "UDP",
                        ip_ver: "IPv6",
                        local_addr: la,
                        local_port: lp,
                        remote: None,
                        state: "",
                    });
                }
            }
        }
    }

    rows
}

pub fn run_lsof(args: &[String]) -> AppResult {
    let mut net_mode = false;
    let mut filter_proto: Option<String> = None;
    let mut filter_port: Option<u16> = None;
    let mut filter_pid: Option<u32> = None;
    let mut files = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            println!("Usage: lsof [OPTIONS] [FILE...]");
            println!(
                "  FILE...            Show processes locking FILE(s) (via Windows Restart Manager)"
            );
            println!("  -i [PROTO][:PORT]  Show network sockets (e.g. -i :8080, -i tcp:443)");
            println!("  -p PID             Filter sockets by process ID");
            println!("  -n, -P             Numeric addresses and ports (default)");
            return Ok(0);
        }
        if arg == "-n" || arg == "-P" || arg == "-nP" || arg == "-Pn" {
            // numeric by default
        } else if arg == "-i" {
            net_mode = true;
            if let Some(next) = args.get(i + 1) {
                if !next.starts_with('-')
                    && (next.starts_with(':')
                        || next.eq_ignore_ascii_case("tcp")
                        || next.eq_ignore_ascii_case("udp")
                        || next.contains(':'))
                {
                    i += 1;
                    parse_lsof_i(next, &mut filter_proto, &mut filter_port)?;
                }
            }
        } else if let Some(rest) = arg.strip_prefix("-i") {
            net_mode = true;
            if !rest.is_empty() {
                parse_lsof_i(rest, &mut filter_proto, &mut filter_port)?;
            }
        } else if arg == "-p" {
            i += 1;
            filter_pid = Some(args.get(i).context("-p requires PID")?.parse()?);
            net_mode = true;
        } else if let Some(rest) = arg.strip_prefix("-p") {
            filter_pid = Some(rest.parse()?);
            net_mode = true;
        } else if arg.starts_with('-') {
            bail!("lsof: unrecognized option '{arg}'");
        } else {
            files.push(arg.clone());
        }
        i += 1;
    }

    let pid_names: HashMap<u32, String> = enumerate_processes()
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.pid, p.name))
        .collect();

    if !files.is_empty() {
        let lockers = query_file_lockers(&files)?;
        if lockers.is_empty() {
            return Ok(1);
        }
        println!("{:<22} {:>7} {:<8} NAME", "COMMAND", "PID", "TYPE");
        for l in lockers {
            let cmd = pid_names.get(&l.pid).cloned().unwrap_or(l.app_name);
            println!("{:<22} {:>7} {:<8} {}", cmd, l.pid, "REG", l.file);
        }
        return Ok(0);
    }

    // Default or `-i` / `-p`: show open network sockets
    let _ = net_mode;
    let sockets = query_sockets();
    println!(
        "{:<22} {:>7} {:<6} {:<5} NAME",
        "COMMAND", "PID", "TYPE", "NODE"
    );
    let mut printed = 0usize;
    for s in sockets {
        if let Some(pid) = filter_pid {
            if s.pid != pid {
                continue;
            }
        }
        if let Some(ref proto) = filter_proto {
            if !s.proto.eq_ignore_ascii_case(proto) {
                continue;
            }
        }
        if let Some(port) = filter_port {
            let remote_match = s.remote.is_some_and(|(_, rp)| rp == port);
            if s.local_port != port && !remote_match {
                continue;
            }
        }
        let cmd = pid_names
            .get(&s.pid)
            .map(|c| c.as_str())
            .unwrap_or("System");
        let name = match s.remote {
            Some((ra, rp)) => format!(
                "{}:{}->{}:{} ({})",
                fmt_ip(s.local_addr),
                s.local_port,
                fmt_ip(ra),
                rp,
                s.state
            ),
            None => {
                if s.state.is_empty() {
                    format!("{}:{}", fmt_ip(s.local_addr), s.local_port)
                } else {
                    format!("{}:{} ({})", fmt_ip(s.local_addr), s.local_port, s.state)
                }
            }
        };
        println!(
            "{:<22} {:>7} {:<6} {:<5} {}",
            cmd, s.pid, s.ip_ver, s.proto, name
        );
        printed += 1;
    }

    Ok(if printed > 0 { 0 } else { 1 })
}

fn fmt_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) if v4.is_unspecified() => "*".to_string(),
        IpAddr::V6(v6) if v6.is_unspecified() => "[::]".to_string(),
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

fn parse_lsof_i(spec: &str, proto: &mut Option<String>, port: &mut Option<u16>) -> Result<()> {
    if let Some((p, port_str)) = spec.split_once(':') {
        if !p.is_empty() {
            *proto = Some(p.to_ascii_uppercase());
        }
        if !port_str.is_empty() {
            *port = Some(
                port_str
                    .parse()
                    .with_context(|| format!("invalid port '{port_str}'"))?,
            );
        }
    } else if spec.eq_ignore_ascii_case("tcp") || spec.eq_ignore_ascii_case("udp") {
        *proto = Some(spec.to_ascii_uppercase());
    } else if let Ok(p) = spec.parse::<u16>() {
        *port = Some(p);
    } else {
        bail!("lsof: invalid -i specification '{spec}'");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_volumes_and_sockets_without_panic() {
        let vols = enumerate_volumes();
        assert!(!vols.is_empty());
        let _socks = query_sockets();
    }
}
