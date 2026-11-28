//! Filesystem, pager (`less`/`more`), and terminal utility applets:
//! `tree`, `which`, `file`, `watch`, `less`, `more`, `dd`, `sync`, `shred`, `chmod`, `time`.

mod disk_ops;
mod pager_watch;
mod tree_which_file;

use posixbox_common::AppResult;

pub fn dispatch(name: &str, args: &[String]) -> Option<AppResult> {
    match name {
        "tree" => Some(tree_which_file::run_tree(args)),
        "which" => Some(tree_which_file::run_which(args)),
        "file" => Some(tree_which_file::run_file(args)),
        "watch" => Some(pager_watch::run_watch(args)),
        "less" => Some(pager_watch::run_less(args)),
        "more" => Some(pager_watch::run_more(args)),
        "dd" => Some(disk_ops::run_dd(args)),
        "sync" => Some(disk_ops::run_sync(args)),
        "shred" => Some(disk_ops::run_shred(args)),
        "chmod" => Some(disk_ops::run_chmod(args)),
        "time" => Some(disk_ops::run_time(args)),
        _ => None,
    }
}
