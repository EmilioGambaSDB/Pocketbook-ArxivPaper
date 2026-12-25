#![forbid(unsafe_code)]

//! Command-line entrypoint for `arxiv2pb` (`convert`, `send`, `zotero-sync`).

mod cli;
mod commands;
mod dotenv;
mod envfile;
mod local_cmd;
mod local_fig;
mod output;
mod pdf_exec;
mod zotero_cmd;

use std::path::Path;
use std::process::ExitCode;

use arxiv2pb_core::HtmlRootMode;
use clap::Parser;
use tracing::{Level, error};

use crate::cli::{Cli, Command};
use crate::commands::{cmd_convert, cmd_send};
use crate::envfile::EnvMap;
use crate::local_cmd::{LocalConvertArgs, cmd_convert_file};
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
    match dispatch(&cli, &env) {
        Ok(code) => ExitCode::from(code),
        Err(cfg_err) => {
            error!("{cfg_err}");
            ExitCode::from(2)
        }
    }
}

fn dispatch(cli: &Cli, env: &EnvMap) -> Result<u8, crate::envfile::ConfigError> {
    match &cli.command {
        Command::Convert { papers, send, opts } => cmd_convert(env, papers, *send, opts),
        Command::ConvertFile {
            files,
            title,
            authors,
            published,
            strict_latexml,
            offline,
            online,
            send,
            opts,
        } => {
            let root_mode = if *strict_latexml {
                HtmlRootMode::LatexMlOnly
            } else {
                HtmlRootMode::ArticleOrBody
            };
            cmd_convert_file(
                env,
                &LocalConvertArgs {
                    files,
                    title: title.as_deref(),
                    authors,
                    published: published.as_deref(),
                    root_mode,
                    offline: *offline,
                    online: *online,
                    send: *send,
                    opts,
                },
                cli.verbose,
            )
        }
        Command::Send { files } => cmd_send(env, files),
        Command::ZoteroSync {
            check_only,
            dry_run,
            no_send,
            opts,
        } => cmd_zotero(env, *check_only, *dry_run, *no_send, opts),
    }
}
