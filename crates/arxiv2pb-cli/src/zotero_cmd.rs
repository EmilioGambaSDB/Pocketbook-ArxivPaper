//! `zotero-sync` subcommand handler.

use std::collections::HashSet;
use std::path::PathBuf;

use arxiv2pb_core::ConvertOptions;
use arxiv2pb_net::{InboxItem, SafeHttpClient, SmtpConfig, ZoteroInbox, send_files};
use tracing::{error, info, warn};

use crate::cli::ConvertArgs;
use crate::commands::convert_one_paper;
use crate::envfile::{ConfigError, EnvMap};
use crate::output::{FailKind, PaperError, ensure_out_dir};

struct SyncCtx<'a> {
    client: &'a SafeHttpClient,
    inbox: &'a ZoteroInbox<'a>,
    args: &'a ConvertArgs,
    options: &'a ConvertOptions,
    smtp: Option<&'a SmtpConfig>,
    dry_run: bool,
    used_paths: HashSet<PathBuf>,
}

pub(crate) fn cmd_zotero(
    env: &EnvMap,
    check_only: bool,
    dry_run: bool,
    no_send: bool,
    args: &ConvertArgs,
) -> Result<u8, ConfigError> {
    let options = args.to_options()?;
    let client = SafeHttpClient::new();
    let inbox = ZoteroInbox::new(&client, env.zotero_config()?);

    if check_only {
        return match inbox.pending_count() {
            Ok(n) => {
                println!("{n}");
                Ok(0)
            }
            Err(err) => {
                error!("Zotero check failed: {err}");
                Ok(1)
            }
        };
    }

    let mut items = match inbox.pending() {
        Ok(items) => items,
        Err(err) => {
            error!("Zotero inbox query failed: {err}");
            return Ok(1);
        }
    };
    info!("Zotero inbox: {} item(s)", items.len());
    if items.is_empty() {
        return Ok(0);
    }

    let smtp = if dry_run || no_send {
        None
    } else {
        Some(env.smtp_config()?)
    };
    if !dry_run {
        ensure_out_dir(&args.output)?;
    }
    let mut ctx = SyncCtx {
        client: &client,
        inbox: &inbox,
        args,
        options: &options,
        smtp: smtp.as_ref(),
        dry_run,
        used_paths: HashSet::new(),
    };
    let mut failures = 0u32;
    for item in &mut items {
        if !sync_zotero_item(&mut ctx, item) {
            failures += 1;
        }
    }
    Ok(u8::from(failures > 0))
}

fn sync_zotero_item(ctx: &mut SyncCtx<'_>, item: &mut InboxItem) -> bool {
    let Some(arxiv_id) = item.arxiv_id.clone() else {
        if ctx.dry_run {
            println!("would skip (no arXiv ID): {}", item.title);
            return true;
        }
        warn!("Skipping {:?}: no arXiv ID found", item.title);
        if let Err(err) = ctx.inbox.mark(item, false) {
            error!("Failed to mark Zotero item {}: {err}", item.key);
        }
        return false;
    };
    if ctx.dry_run {
        println!("would convert {arxiv_id}: {}", item.title);
        return true;
    }

    let delivered = convert_one_paper(
        ctx.client,
        &arxiv_id,
        &ctx.args.output,
        ctx.options,
        !ctx.args.no_pdf,
        &mut ctx.used_paths,
    )
    .and_then(|path| {
        if let Some(cfg) = ctx.smtp {
            send_files(std::slice::from_ref(&path), cfg).map_err(|e| PaperError {
                kind: FailKind::Transient,
                message: format!("{arxiv_id}: SMTP delivery failed: {e}"),
            })?;
        }
        Ok(path)
    });
    match delivered {
        Ok(path) => match ctx.inbox.mark(item, true) {
            Ok(()) => {
                println!("{}", path.display());
                true
            }
            Err(err) => {
                error!("{arxiv_id}: delivered but Zotero re-tag failed: {err}");
                false
            }
        },
        Err(err) => {
            error!("{} ({})", err.message, item.title);
            if err.kind == FailKind::Permanent {
                if let Err(mark_err) = ctx.inbox.mark(item, false) {
                    error!("Failed to mark Zotero item {} failed: {mark_err}", item.key);
                }
            } else {
                warn!(
                    "Leaving inbox tag intact for {} after transient error",
                    item.key
                );
            }
            false
        }
    }
}
