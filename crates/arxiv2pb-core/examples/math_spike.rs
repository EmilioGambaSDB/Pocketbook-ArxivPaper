#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::path::Path;
use std::time::Instant;

use arxiv2pb_core::math::{MathJob, RenderTier, normalized_dedup_key, render_equations_parallel};
use html5ever::tokenizer::{
    BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};

struct MathExtractor {
    in_article: bool,
    article_depth: usize,
    math_depth: usize,
    cur_math: String,
    cur_display: bool,
    cur_alttext: String,
    extracted: Vec<MathJob>,
}

struct SinkCell(RefCell<MathExtractor>);

impl MathExtractor {
    fn new() -> Self {
        Self {
            in_article: false,
            article_depth: 0,
            math_depth: 0,
            cur_math: String::new(),
            cur_display: false,
            cur_alttext: String::new(),
            extracted: Vec::new(),
        }
    }

    fn on_start_tag(&mut self, tag: &Tag) {
        let name = tag.name.as_ref();
        if !self.in_article
            && name == "article"
            && tag.attrs.iter().any(|a| {
                &*a.name.local == "class" && a.value.split_whitespace().any(|c| c == "ltx_document")
            })
        {
            self.in_article = true;
            self.article_depth = 1;
            return;
        }
        if !self.in_article {
            return;
        }
        if !tag.self_closing {
            self.article_depth += 1;
        }
        if self.math_depth == 0 && name == "math" {
            self.math_depth = usize::from(!tag.self_closing);
            self.cur_math.clear();
            self.cur_display = tag
                .attrs
                .iter()
                .any(|a| &*a.name.local == "display" && &*a.value == "block");
            self.cur_alttext = tag
                .attrs
                .iter()
                .find(|a| &*a.name.local == "alttext")
                .map(|a| a.value.to_string())
                .unwrap_or_default();
            self.append_tag(name, tag);
            if tag.self_closing {
                self.finish_math();
            }
        } else if self.math_depth > 0 {
            if !tag.self_closing {
                self.math_depth += 1;
            }
            self.append_tag(name, tag);
        }
    }

    fn append_tag(&mut self, name: &str, tag: &Tag) {
        self.cur_math.push('<');
        self.cur_math.push_str(name);
        for a in &tag.attrs {
            self.cur_math.push(' ');
            self.cur_math.push_str(&a.name.local);
            self.cur_math.push_str("=\"");
            push_xml_escaped(&a.value, &mut self.cur_math);
            self.cur_math.push('"');
        }
        if tag.self_closing {
            self.cur_math.push_str("/>");
        } else {
            self.cur_math.push('>');
        }
    }

    fn on_end_tag(&mut self, name: &str) {
        if !self.in_article {
            return;
        }
        if self.math_depth > 0 {
            self.cur_math.push_str("</");
            self.cur_math.push_str(name);
            self.cur_math.push('>');
            self.math_depth -= 1;
            if self.math_depth == 0 {
                self.finish_math();
            }
        }
        self.article_depth = self.article_depth.saturating_sub(1);
        if self.article_depth == 0 {
            self.in_article = false;
        }
    }

    fn finish_math(&mut self) {
        self.extracted.push(MathJob {
            mathml: std::mem::take(&mut self.cur_math),
            alttext: std::mem::take(&mut self.cur_alttext),
            display: self.cur_display,
        });
    }
}

fn push_xml_escaped(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
}

impl TokenSink for SinkCell {
    type Handle = ();

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<()> {
        let mut st = self.0.borrow_mut();
        match token {
            Token::TagToken(tag) => match tag.kind {
                TagKind::StartTag => st.on_start_tag(&tag),
                TagKind::EndTag => st.on_end_tag(tag.name.as_ref()),
            },
            Token::CharacterTokens(chars) if st.math_depth > 0 => {
                push_xml_escaped(&chars, &mut st.cur_math);
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn extract_math_jobs(html: &str) -> Vec<MathJob> {
    let sink = SinkCell(RefCell::new(MathExtractor::new()));
    let tok = Tokenizer::new(sink, TokenizerOpts::default());
    let queue = BufferQueue::default();
    queue.push_back(html.into());
    let _ = tok.feed(&queue);
    tok.end();
    tok.sink.0.into_inner().extracted
}

#[derive(Default)]
struct PaperCounts {
    strict_mml: usize,
    strict_tex: usize,
    tolerant_mml: usize,
    tolerant_tex: usize,
    failed: usize,
}

fn run_paper(
    pid: &str,
    base_dir: &str,
    warning_counts: &mut BTreeMap<String, usize>,
    sample_failures: &mut Vec<String>,
    sample_warnings: &mut Vec<String>,
) -> Result<(usize, PaperCounts), Box<dyn std::error::Error>> {
    let html_path = Path::new(base_dir).join(pid).join("paper.html");
    let html = fs::read_to_string(&html_path)?;
    let jobs = extract_math_jobs(&html);

    let mut unique: Vec<MathJob> = Vec::new();
    let mut seen: HashMap<MathJob, usize> = HashMap::new();
    let mut indices: Vec<usize> = Vec::with_capacity(jobs.len());
    for job in &jobs {
        let key = normalized_dedup_key(job);
        if let Some(&idx) = seen.get(&key) {
            indices.push(idx);
        } else {
            let idx = unique.len();
            seen.insert(key.clone(), idx);
            unique.push(key);
            indices.push(idx);
        }
    }

    let t0 = Instant::now();
    let results = render_equations_parallel(&unique, Some(28.0));
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut counts = PaperCounts::default();
    let mut sample_shown = false;
    for &idx in &indices {
        match &results[idx] {
            Ok(r) => {
                if !sample_shown && unique[idx].display && r.svg.len() > 400 {
                    sample_shown = true;
                    let lines = r.svg.matches("data-line=").count();
                    println!(
                        "  sample display ({pid}): w={:.2}em h={:.2}em valign={:.2}em lines={lines} svg={}B speech={:?}",
                        r.width_em,
                        r.height_em,
                        r.valign_em,
                        r.svg.len(),
                        r.speech
                    );
                }
                match r.tier {
                    RenderTier::StrictMathMl => counts.strict_mml += 1,
                    RenderTier::StrictLatex => counts.strict_tex += 1,
                    RenderTier::TolerantMathMl | RenderTier::TolerantLatex => {
                        if matches!(r.tier, RenderTier::TolerantMathMl) {
                            counts.tolerant_mml += 1;
                        } else {
                            counts.tolerant_tex += 1;
                        }
                        for w in &r.warnings {
                            let code = w.split(':').next().unwrap_or(w).to_owned();
                            *warning_counts.entry(code).or_default() += 1;
                            if sample_warnings.len() < 20 {
                                sample_warnings.push(format!(
                                    "[{pid} {:?}] {w} | tex={}",
                                    r.tier, unique[idx].alttext
                                ));
                            }
                        }
                    }
                }
            }
            Err(e) => {
                counts.failed += 1;
                if sample_failures.len() < 20 {
                    let snippet: String = unique[idx].mathml.chars().take(180).collect();
                    sample_failures.push(format!("[{pid}] {e} | mml={snippet}"));
                }
            }
        }
    }

    let rendered = jobs.len() - counts.failed;
    let strict_ok = counts.strict_mml + counts.strict_tex;
    let clean_pct = 100.0 * rendered as f64 / jobs.len().max(1) as f64;
    let zero_warn_pct = 100.0 * strict_ok as f64 / jobs.len().max(1) as f64;
    println!(
        "{pid}: total={} unique={} | strict_mml={} strict_tex={} tol_mml={} tol_tex={} fail={} | rendered={clean_pct:.2}% zero_warn={zero_warn_pct:.2}% | {elapsed_ms:.1} ms",
        jobs.len(),
        unique.len(),
        counts.strict_mml,
        counts.strict_tex,
        counts.tolerant_mml,
        counts.tolerant_tex,
        counts.failed,
    );
    Ok((jobs.len(), counts))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let base_dir = env::args()
        .nth(1)
        .unwrap_or_else(|| ".cache/bench-papers".to_owned());
    let paper_ids = [
        "1706.03762",
        "2312.00752",
        "2401.04088",
        "1207.0580",
        "2612.15457",
        "2612.15470",
    ];

    let mut grand_total = 0usize;
    let mut grand_rendered = 0usize;
    let mut grand_strict = 0usize;
    let mut warning_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut sample_failures: Vec<String> = Vec::new();
    let mut sample_warnings: Vec<String> = Vec::new();

    for pid in paper_ids {
        let (total, counts) = run_paper(
            pid,
            &base_dir,
            &mut warning_counts,
            &mut sample_failures,
            &mut sample_warnings,
        )?;
        grand_total += total;
        grand_rendered += total - counts.failed;
        grand_strict += counts.strict_mml + counts.strict_tex;
    }

    let total_rendered_pct = 100.0 * grand_rendered as f64 / grand_total.max(1) as f64;
    let total_strict_pct = 100.0 * grand_strict as f64 / grand_total.max(1) as f64;
    println!("\n=== AGGREGATE ===");
    println!(
        "Total={grand_total} Rendered={grand_rendered} ({total_rendered_pct:.2}%) StrictZeroWarn={grand_strict} ({total_strict_pct:.2}%)"
    );
    println!("Top tolerant warning codes: {warning_counts:?}");
    if !sample_failures.is_empty() {
        println!("\nSample failures:");
        for s in &sample_failures {
            println!("  {s}");
        }
    }
    if !sample_warnings.is_empty() {
        println!("\nSample tolerant warnings:");
        for s in &sample_warnings {
            println!("  {s}");
        }
    }
    Ok(())
}
