//! Networking, compression (`gzip`/`gunzip`/`zcat`), and local `rsync` applets:
//! `ss`, `ip`, `nc`, `gzip`, `gunzip`, `zcat`, `rsync`.

mod gzip_rsync;
mod nc;
mod ss_ip;

use posixbox_common::AppResult;

pub fn dispatch(name: &str, args: &[String]) -> Option<AppResult> {
    match name {
        "ss" => Some(ss_ip::run_ss(args)),
        "ip" => Some(ss_ip::run_ip(args)),
        "nc" => Some(nc::run_nc(args)),
        "gzip" => Some(gzip_rsync::run_gzip(args, gzip_rsync::GzipInvocation::Gzip)),
        "gunzip" => Some(gzip_rsync::run_gzip(
            args,
            gzip_rsync::GzipInvocation::Gunzip,
        )),
        "zcat" => Some(gzip_rsync::run_gzip(args, gzip_rsync::GzipInvocation::Zcat)),
        "rsync" => Some(gzip_rsync::run_rsync(args)),
        _ => None,
    }
}
