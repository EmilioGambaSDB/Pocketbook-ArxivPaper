#![forbid(unsafe_code)]

//! Command-line entrypoint for `arxiv2pb` (`convert`, `send`, `zotero-sync`).

mod cli;
mod commands;
mod dotenv;
mod envfile;
mod output;
mod zotero_cmd;

use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use tracing::{Level, error};

use crate::cli::{Cli, Command};
use crate::commands::{cmd_convert, cmd_send};
use crate::envfile::EnvMap;
use crate::zotero_cmd::cmd_zotero;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let max_level = if cli.verbose {
        Level::DEBUG
    } else {
        Level::INFO
    };
    tracing_subscriber::fmt()
        .with_max_level(max_level)
        .with_writer(std::io::stderr)
        .without_time()
        .with_target(false)
        .init();

    let env = match EnvMap::load_dotenv(Path::new(".env")) {
        Ok(env) => env,
        Err(cfg_err) => {
            error!("{cfg_err}");
            return ExitCode::from(2);
        }
    };
    let outcome = match &cli.command {
        Command::Convert { papers, send, opts } => cmd_convert(&env, papers, *send, opts),
        Command::Send { files } => cmd_send(&env, files),
        Command::ZoteroSync {
            check_only,
            dry_run,
            no_send,
            opts,
        } => cmd_zotero(&env, *check_only, *dry_run, *no_send, opts),
    };

    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(cfg_err) => {
            error!("{cfg_err}");
            ExitCode::from(2)
        }
    }
}
