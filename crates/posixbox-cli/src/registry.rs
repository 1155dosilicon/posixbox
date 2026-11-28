//! Central registry of all 41 `posixbox` applets and their collision policies.

use posixbox_common::{AppResult, AppletCategory, AppletMeta, CollisionPolicy};

pub const APPLETS: &[AppletMeta] = &[
    // Text, diff & binary inspection (11)
    AppletMeta {
        name: "sed",
        category: AppletCategory::Text,
        summary: "Stream editor for filtering and transforming text",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "awk",
        category: AppletCategory::Text,
        summary: "Pattern scanning and text processing language",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "diff",
        category: AppletCategory::Text,
        summary: "Compare files and directories line by line (unified/context)",
        policy: CollisionPolicy::PowerShellAlias("Compare-Object"),
    },
    AppletMeta {
        name: "patch",
        category: AppletCategory::Text,
        summary: "Apply a unified diff patch to files",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "column",
        category: AppletCategory::Text,
        summary: "Columnate lists into aligned tables",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "rev",
        category: AppletCategory::Text,
        summary: "Reverse lines characterwise",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "dos2unix",
        category: AppletCategory::Text,
        summary: "Convert CRLF line endings to LF",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "unix2dos",
        category: AppletCategory::Text,
        summary: "Convert LF line endings to CRLF",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "strings",
        category: AppletCategory::Text,
        summary: "Print sequences of printable characters in binary files",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "xxd",
        category: AppletCategory::Text,
        summary: "Create a hex dump or do the reverse",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "hexdump",
        category: AppletCategory::Text,
        summary: "Display file contents in hexadecimal and ASCII",
        policy: CollisionPolicy::Clean,
    },
    // Process & system inspection (12)
    AppletMeta {
        name: "ps",
        category: AppletCategory::Process,
        summary: "Report a snapshot of current processes",
        policy: CollisionPolicy::PowerShellAlias("Get-Process"),
    },
    AppletMeta {
        name: "pgrep",
        category: AppletCategory::Process,
        summary: "Look up processes based on name or command line",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "pkill",
        category: AppletCategory::Process,
        summary: "Signal processes based on name or command line",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "kill",
        category: AppletCategory::Process,
        summary: "Send a termination signal to processes by PID",
        policy: CollisionPolicy::PowerShellAlias("Stop-Process"),
    },
    AppletMeta {
        name: "timeout",
        category: AppletCategory::Process,
        summary: "Run a command with a time limit (auto-delegates DOS /t to System32)",
        policy: CollisionPolicy::DosAutoFallback("timeout.exe"),
    },
    AppletMeta {
        name: "free",
        category: AppletCategory::Process,
        summary: "Display amount of free and used memory in the system",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "lscpu",
        category: AppletCategory::Process,
        summary: "Display information about the CPU architecture",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "lsblk",
        category: AppletCategory::Process,
        summary: "List physical block devices and mounted volumes",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "lsof",
        category: AppletCategory::Process,
        summary: "List processes locking files or holding network sockets",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "uname",
        category: AppletCategory::Process,
        summary: "Print system and OS version information",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "id",
        category: AppletCategory::Process,
        summary: "Print real user and group identity/SIDs",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "groups",
        category: AppletCategory::Process,
        summary: "Print the groups the current user belongs to",
        policy: CollisionPolicy::Clean,
    },
    // Filesystem & terminal utilities (11)
    AppletMeta {
        name: "tree",
        category: AppletCategory::Filesystem,
        summary: "List contents of directories in a tree-like format (auto-delegates DOS /F /A)",
        policy: CollisionPolicy::DosAutoFallback("tree.com"),
    },
    AppletMeta {
        name: "which",
        category: AppletCategory::Filesystem,
        summary: "Locate a command in PATH",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "file",
        category: AppletCategory::Filesystem,
        summary: "Determine file type via magic bytes and encoding heuristics",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "watch",
        category: AppletCategory::Filesystem,
        summary: "Execute a program periodically, showing output fullscreen",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "less",
        category: AppletCategory::Filesystem,
        summary: "Interactive terminal pager with search and ANSI color support",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "more",
        category: AppletCategory::Filesystem,
        summary: "Terminal pager (auto-delegates Windows /E /C /P /S /T flags to System32)",
        policy: CollisionPolicy::DosAutoFallback("more.com"),
    },
    AppletMeta {
        name: "dd",
        category: AppletCategory::Filesystem,
        summary: "Convert and copy raw byte streams with block controls",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "sync",
        category: AppletCategory::Filesystem,
        summary: "Flush file or volume buffers to disk",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "shred",
        category: AppletCategory::Filesystem,
        summary: "Overwrite regular files to hide their contents and optionally delete",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "chmod",
        category: AppletCategory::Filesystem,
        summary: "Change common file permissions mapped safely to NTFS ACLs",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "time",
        category: AppletCategory::Filesystem,
        summary: "Measure real, user, and kernel execution time of a command",
        policy: CollisionPolicy::DosAutoFallback("cmd:time"),
    },
    // Network & compression (7)
    AppletMeta {
        name: "ss",
        category: AppletCategory::Network,
        summary: "Investigate active TCP and UDP sockets",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "ip",
        category: AppletCategory::Network,
        summary: "Show network interfaces, addresses, and routing table",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "nc",
        category: AppletCategory::Network,
        summary: "Arbitrary TCP and UDP connections and listeners (netcat)",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "gzip",
        category: AppletCategory::Network,
        summary: "Compress or expand .gz files",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "gunzip",
        category: AppletCategory::Network,
        summary: "Decompress .gz files",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "zcat",
        category: AppletCategory::Network,
        summary: "Decompress .gz files to standard output",
        policy: CollisionPolicy::Clean,
    },
    AppletMeta {
        name: "rsync",
        category: AppletCategory::Network,
        summary: "Fast incremental local file and directory synchronization",
        policy: CollisionPolicy::Clean,
    },
];

pub fn find_meta(name: &str) -> Option<&'static AppletMeta> {
    APPLETS.iter().find(|a| a.name.eq_ignore_ascii_case(name))
}

pub fn dispatch_applet(name: &str, args: &[String]) -> Option<AppResult> {
    let lower = name.to_ascii_lowercase();
    posixbox_text::dispatch(&lower, args)
        .or_else(|| posixbox_proc::dispatch(&lower, args))
        .or_else(|| posixbox_fs::dispatch(&lower, args))
        .or_else(|| posixbox_net::dispatch(&lower, args))
}
