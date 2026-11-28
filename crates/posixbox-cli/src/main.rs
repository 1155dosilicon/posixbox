//! Multi-call entry point for `posixbox`.
//!
//! Dispatches either by `argv[0]` executable stem (e.g., `sed.exe`, `uname.exe`, `less.exe`)
//! or by subcommand (`posixbox sed ...`, `posixbox install`, `posixbox doctor`).

mod manager;
mod registry;

use crate::manager::{
    cmd_disable, cmd_doctor, cmd_enable, cmd_init, cmd_install, cmd_list, cmd_uninstall,
    InstallOptions,
};
use crate::registry::{dispatch_applet, find_meta, APPLETS};
use clap::{Parser, Subcommand};
use posixbox_common::{format_applet_error, init_console};
use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "posixbox",
    version,
    about = "Native Rust multi-call suite of missing Linux CLI utilities for Windows",
    long_about = "posixbox provides 41 Linux/POSIX utilities missing from Windows and Microsoft Coreutils.\nRun any tool directly via `posixbox <command> [args...]` or install hard-link shims with `posixbox install`."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<ManagerCommand>,
}

#[derive(Subcommand)]
enum ManagerCommand {
    /// List all available Linux commands and their collision policies
    List {
        /// Filter by category: text, proc, fs, net
        #[arg(short, long)]
        category: Option<String>,
        /// Custom install directory to inspect
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Install hard-link shims to %LOCALAPPDATA%\Programs\posixbox\bin (skips tools already in PATH)
    Install {
        /// Custom installation directory
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Do not modify user PATH (HKCU\Environment)
        #[arg(long)]
        no_path: bool,
        /// Create shims even if another tool with the same name exists in PATH
        #[arg(long)]
        force: bool,
        /// Install only these comma-separated commands
        #[arg(long, value_delimiter = ',')]
        only: Option<Vec<String>>,
        /// Skip these comma-separated commands
        #[arg(long, value_delimiter = ',')]
        skip: Option<Vec<String>>,
    },
    /// Remove installed posixbox shims and clean up user PATH
    Uninstall {
        /// Custom installation directory
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Do not modify user PATH
        #[arg(long)]
        no_path: bool,
    },
    /// Enable (create shim for) a single command
    Enable {
        /// Command name (e.g. sed, uname, less, more)
        command: String,
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        force: bool,
    },
    /// Disable (remove shim for) a single command
    Disable {
        /// Command name
        command: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Audit PATH, System32, Microsoft Coreutils, and PowerShell alias conflicts
    Doctor {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Print optional interactive shell integration snippet (powershell or cmd)
    Init {
        /// Target shell: powershell or cmd
        shell: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

fn argv0_stem(arg0: &str) -> String {
    Path::new(arg0)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn main() -> ExitCode {
    init_console();

    let raw_args: Vec<String> = env::args().collect();
    let invoker = raw_args
        .first()
        .map(|a| argv0_stem(a))
        .unwrap_or_else(|| "posixbox".to_string());

    // 1. Multi-call dispatch when invoked via a hard-link (e.g. `sed.exe`, `uname.exe`, `less.exe`, `more.exe`)
    if invoker != "posixbox" && find_meta(&invoker).is_some() {
        let applet_args = &raw_args[1..];
        return run_dispatched(&invoker, applet_args);
    }

    // 2. Subcommand applet dispatch: `posixbox <applet> [args...]`
    if let Some(sub) = raw_args.get(1) {
        if find_meta(sub).is_some() {
            let applet_args = &raw_args[2..];
            return run_dispatched(sub, applet_args);
        }
    }

    // 3. Manager CLI (`install`, `uninstall`, `list`, `doctor`, `enable`, `disable`, `init`)
    let cli = Cli::parse();
    let result = match cli.command {
        Some(ManagerCommand::List { category, dir }) => cmd_list(category.as_deref(), dir),
        Some(ManagerCommand::Install {
            dir,
            no_path,
            force,
            only,
            skip,
        }) => cmd_install(InstallOptions {
            dir,
            no_path,
            force,
            only,
            skip,
        }),
        Some(ManagerCommand::Uninstall { dir, no_path }) => cmd_uninstall(dir, no_path),
        Some(ManagerCommand::Enable {
            command,
            dir,
            force,
        }) => cmd_enable(&command, dir, force),
        Some(ManagerCommand::Disable { command, dir }) => cmd_disable(&command, dir),
        Some(ManagerCommand::Doctor { dir }) => cmd_doctor(dir),
        Some(ManagerCommand::Init { shell, dir }) => cmd_init(&shell, dir),
        None => {
            println!(
                "posixbox {} — {} Linux utilities for Windows",
                env!("CARGO_PKG_VERSION"),
                APPLETS.len()
            );
            println!("Usage: posixbox <command> [args...]");
            println!("       posixbox <install|uninstall|list|doctor|enable|disable|init>");
            println!("\nAvailable commands:");
            let names: Vec<&str> = APPLETS.iter().map(|a| a.name).collect();
            for chunk in names.chunks(10) {
                println!("  {}", chunk.join("  "));
            }
            println!(
                "\nRun `posixbox list` for descriptions or `posixbox --help` for manager options."
            );
            Ok(0)
        }
    };

    match result {
        Ok(code) => ExitCode::from(code as u8),
        Err(err) => {
            eprintln!("{}", format_applet_error("posixbox", &err));
            ExitCode::from(1)
        }
    }
}

fn run_dispatched(name: &str, args: &[String]) -> ExitCode {
    match dispatch_applet(name, args) {
        Some(Ok(code)) => ExitCode::from(code as u8),
        Some(Err(err)) => {
            eprintln!("{}", format_applet_error(name, &err));
            ExitCode::from(1)
        }
        None => {
            eprintln!("{name}: applet is registered but not yet implemented");
            ExitCode::from(127)
        }
    }
}
