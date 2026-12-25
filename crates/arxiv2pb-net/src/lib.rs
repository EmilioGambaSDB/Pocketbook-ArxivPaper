#![forbid(unsafe_code)]
#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

//! Untrusted network and delivery boundary (`arxiv2pb-net`).
//!
//! Enforces HTTPS-only outbound allowlists, global-IP DNS resolution, manual hop-by-hop redirect
//! checks, bounded response reads, concurrent arXiv/figure retrieval, Zotero API v3 sync, and
//! TLS-enforced Send-to-PocketBook SMTP delivery.

pub mod arxiv;
pub mod mail;
pub mod policy;
pub mod zotero;

pub use arxiv::{
    ArxivEndpoints, FetchedPaper, HttpFigureFetcher, PublicImageFetcher, fetch_paper, fetch_pdf,
};
pub use mail::{SmtpConfig, send_files};
pub use policy::{
    AllowlistedUrl, HttpResponse, NetError, PolicyError, PublicHttpsUrl, SafeHttpClient,
};
pub use zotero::{InboxItem, LibraryType, ZoteroConfig, ZoteroInbox};
