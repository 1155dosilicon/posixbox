//! Process management and system inspection applets using native Win32 APIs:
//! `uname`, `id`, `groups`, `free`, `lscpu`, `ps`, `pgrep`, `pkill`, `kill`,
//! `timeout`, `lsblk`, `lsof`.

mod proc_mgmt;
mod storage_open;
mod sysinfo;

use posixbox_common::AppResult;

pub fn dispatch(name: &str, args: &[String]) -> Option<AppResult> {
    match name {
        "uname" => Some(sysinfo::run_uname(args)),
        "id" => Some(sysinfo::run_id(args)),
        "groups" => Some(sysinfo::run_groups(args)),
        "free" => Some(sysinfo::run_free(args)),
        "lscpu" => Some(sysinfo::run_lscpu(args)),
        "ps" => Some(proc_mgmt::run_ps(args)),
        "pgrep" => Some(proc_mgmt::run_pgrep(args)),
        "pkill" => Some(proc_mgmt::run_pkill(args)),
        "kill" => Some(proc_mgmt::run_kill(args)),
        "timeout" => Some(proc_mgmt::run_timeout(args)),
        "lsblk" => Some(storage_open::run_lsblk(args)),
        "lsof" => Some(storage_open::run_lsof(args)),
        _ => None,
    }
}
