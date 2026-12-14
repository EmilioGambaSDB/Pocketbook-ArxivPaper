//! `zotero-sync` subcommand handler.

use arxiv2pb_core::ConvertOptions;
use arxiv2pb_net::{InboxItem, SafeHttpClient, SmtpConfig, ZoteroInbox, send_files};
use tracing::{error, info, warn};

use crate::cli::ConvertArgs;
use crate::commands::convert_one_paper;
use crate::envfile::{ConfigError, EnvMap};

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
    let mut failures = 0u32;
    for item in &mut items {
        if !sync_zotero_item(
            &client,
            &inbox,
            item,
            args,
            &options,
            smtp.as_ref(),
            dry_run,
        ) {
            failures += 1;
        }
    }
    Ok(u8::from(failures > 0))
}

fn sync_zotero_item(
    client: &SafeHttpClient,
    inbox: &ZoteroInbox<'_>,
    item: &mut InboxItem,
    args: &ConvertArgs,
    options: &ConvertOptions,
    smtp: Option<&SmtpConfig>,
    dry_run: bool,
) -> bool {
    let Some(arxiv_id) = item.arxiv_id.clone() else {
        warn!("Skipping {:?}: no arXiv ID found", item.title);
        if !dry_run && let Err(err) = inbox.mark(item, false) {
            error!("Failed to mark Zotero item {}: {err}", item.key);
        }
        return false;
    };
    if dry_run {
        println!("would convert {arxiv_id}: {}", item.title);
        return true;
    }

    let delivered = convert_one_paper(client, &arxiv_id, &args.output, options, !args.no_pdf)
        .and_then(|path| {
            if let Some(cfg) = smtp {
                send_files(std::slice::from_ref(&path), cfg)
                    .map_err(|e| format!("{arxiv_id}: SMTP delivery failed: {e}"))?;
            }
            Ok(path)
        });
    match delivered {
        Ok(path) => match inbox.mark(item, true) {
            Ok(()) => {
                println!("{}", path.display());
                true
            }
            Err(err) => {
                error!("{arxiv_id}: delivered but Zotero re-tag failed: {err}");
                false
            }
        },
        Err(msg) => {
            error!("{msg} ({})", item.title);
            if let Err(err) = inbox.mark(item, false) {
                error!("Failed to mark Zotero item {} failed: {err}", item.key);
            }
            false
        }
    }
}
