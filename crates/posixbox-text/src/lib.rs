//! Text processing, diffing, patching, and binary inspection applets:
//! `sed`, `awk`, `diff`, `patch`, `column`, `rev`, `dos2unix`, `unix2dos`,
//! `strings`, `xxd`, `hexdump`.

mod awk;
mod binary;
mod diff_patch;
mod sed;
mod simple;

use posixbox_common::AppResult;

pub fn dispatch(name: &str, args: &[String]) -> Option<AppResult> {
    match name {
        "sed" => Some(sed::run(args)),
        "awk" => Some(awk::run(args)),
        "diff" => Some(diff_patch::run_diff(args)),
        "patch" => Some(diff_patch::run_patch(args)),
        "column" => Some(simple::run_column(args)),
        "rev" => Some(simple::run_rev(args)),
        "dos2unix" => Some(simple::run_eol(args, false)),
        "unix2dos" => Some(simple::run_eol(args, true)),
        "strings" => Some(binary::run_strings(args)),
        "xxd" => Some(binary::run_xxd(args)),
        "hexdump" => Some(binary::run_hexdump(args)),
        _ => None,
    }
}
