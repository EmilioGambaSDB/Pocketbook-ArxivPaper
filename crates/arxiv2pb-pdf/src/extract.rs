//! Streaming PDF extraction (`window_size = 1`), image deduplication, and in-memory figure fetcher.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Mutex;

use arxiv2pb_core::{ArxivId, FigureFetchError, FigureFetcher, Limits, fnv1a_64_hex};
use tracing::warn;
use unpdf::{Metadata, Page, PageStreamOptions, ParseEvent, ParseOptions, PdfParser};

use crate::arxiv_id::find_explicit_arxiv_id;
use crate::html::HtmlBuilder;

pub(crate) struct ExtractedPdf {
    pub(crate) metadata: Metadata,
    pub(crate) html: String,
    pub(crate) images: HashMap<String, Vec<u8>>,
    pub(crate) page1_text: String,
    pub(crate) page_count: u32,
}

impl ExtractedPdf {
    pub(crate) fn detect_arxiv_id(&self) -> Option<ArxivId> {
        [
            self.metadata.subject.as_deref(),
            self.metadata.keywords.as_deref(),
            self.metadata.title.as_deref(),
            Some(self.page1_text.as_str()),
        ]
        .into_iter()
        .flatten()
        .find_map(find_explicit_arxiv_id)
    }
}

pub(crate) struct MapFigureFetcher {
    images: Mutex<HashMap<String, Vec<u8>>>,
}

impl MapFigureFetcher {
    pub(crate) fn new(images: HashMap<String, Vec<u8>>) -> Self {
        Self {
            images: Mutex::new(images),
        }
    }
}

impl FigureFetcher for MapFigureFetcher {
    fn fetch_streaming(
        &self,
        urls: &[String],
        on_item: &mut dyn FnMut(usize, Result<Vec<u8>, FigureFetchError>),
    ) {
        for (idx, key) in urls.iter().enumerate() {
            let entry = self.images.lock().ok().and_then(|mut map| map.remove(key));
            let res = entry.ok_or_else(|| FigureFetchError::Failed(format!("missing image {key}")));
            on_item(idx, res);
        }
    }
}

pub(crate) fn extract_pdf(
    bytes: &[u8],
    max_pages: u32,
    fallback_title: &str,
) -> Result<ExtractedPdf, String> {
    let parse_opts = ParseOptions::new()
        .with_resources(true)
        .with_min_image_dimension(64)
        .with_parallel(false);
    let parser = PdfParser::from_bytes_with_options(bytes, parse_opts)
        .map_err(|e| format!("failed to parse PDF: {e}"))?;
    if parser.is_encrypted() {
        return Err("PDF is encrypted and cannot be converted without decryption".to_owned());
    }
    let page_count = parser.page_count();
    if page_count == 0 {
        return Err("PDF has no pages".to_owned());
    }
    if page_count > max_pages {
        return Err(format!(
            "PDF has {page_count} pages, exceeding --max-pages limit ({max_pages})"
        ));
    }

    let stream_opts = PageStreamOptions {
        parallel: false,
        window_size: 1,
        extract_resources: true,
        min_image_dimension: 64,
        ..PageStreamOptions::default()
    };
    let mut state = StreamState::new(fallback_title);
    let quality = parser
        .for_each_page(stream_opts, |event| state.handle_event(event))
        .map_err(|e| format!("failed during streaming PDF extraction: {e}"))?;

    if quality.is_scan_pdf || (state.visible_chars < 100 && state.total_image_ops > 0) {
        return Err(
            "PDF appears to be scanned or image-only (no extractable text layer); OCR is required before converting to EPUB"
                .to_owned(),
        );
    }
    if state.visible_chars == 0 {
        return Err("PDF contains no extractable text".to_owned());
    }
    state.images.retain(|k, _| state.used_images.contains(k));
    Ok(ExtractedPdf {
        metadata: state.metadata,
        html: state.html.finish(),
        images: state.images,
        page1_text: state.page1_text,
        page_count,
    })
}

struct StreamState {
    metadata: Metadata,
    html: HtmlBuilder,
    images: HashMap<String, Vec<u8>>,
    used_images: HashSet<String>,
    page1_text: String,
    visible_chars: u64,
    total_image_ops: u64,
    warned_image_cap: bool,
}

impl StreamState {
    fn new(fallback_title: &str) -> Self {
        Self {
            metadata: Metadata::default(),
            html: HtmlBuilder::new(fallback_title),
            images: HashMap::new(),
            used_images: HashSet::new(),
            page1_text: String::new(),
            visible_chars: 0,
            total_image_ops: 0,
            warned_image_cap: false,
        }
    }

    fn handle_event(&mut self, event: ParseEvent) -> ControlFlow<()> {
        match event {
            ParseEvent::DocumentStart { metadata, .. } => self.metadata = metadata,
            ParseEvent::PageParsed(mut page) => {
                if page.number == 1 {
                    self.page1_text = page.plain_text();
                }
                self.total_image_ops = self
                    .total_image_ops
                    .saturating_add(u64::from(page.image_op_count));
                self.visible_chars = self
                    .visible_chars
                    .saturating_add(count_visible_chars(&page));
                let page_keys =
                    register_page_images(&mut page, &mut self.images, &mut self.warned_image_cap);
                for block in &page.elements {
                    self.html
                        .render_block(block, &page_keys, &mut self.used_images);
                }
            }
            ParseEvent::PageFailed { page, error } => {
                warn!(page, err = %error, "skipping unreadable PDF page");
            }
            ParseEvent::Progress { .. } | ParseEvent::DocumentEnd { .. } => {}
        }
        ControlFlow::Continue(())
    }
}

fn register_page_images(
    page: &mut Page,
    images: &mut HashMap<String, Vec<u8>>,
    warned_cap: &mut bool,
) -> HashMap<String, String> {
    let mut page_keys = HashMap::new();
    for (orig_id, resource) in std::mem::take(&mut page.images) {
        let Some(ext) = accepted_image_ext(&resource.mime_type) else {
            continue;
        };
        if resource.data.is_empty() || resource.data.len() > Limits::MAX_FIGURE_BYTES {
            continue;
        }
        let hash = fnv1a_64_hex(b"pdf-img", &resource.data);
        let key = format!("pdf_img_{hash}.{ext}");
        if !images.contains_key(&key) {
            if images.len() >= Limits::MAX_FIGURES_PER_PAPER {
                if !*warned_cap {
                    warn!(
                        limit = Limits::MAX_FIGURES_PER_PAPER,
                        "PDF figure cap reached; skipping extra images"
                    );
                    *warned_cap = true;
                }
                continue;
            }
            images.insert(key.clone(), resource.data);
        }
        page_keys.insert(orig_id, key);
    }
    page_keys
}

fn accepted_image_ext(mime: &str) -> Option<&'static str> {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

fn count_visible_chars(page: &Page) -> u64 {
    page.plain_text()
        .chars()
        .filter(|c| !c.is_whitespace())
        .count() as u64
}
