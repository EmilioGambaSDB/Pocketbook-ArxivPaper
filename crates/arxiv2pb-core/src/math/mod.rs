//! Pure-Rust equation rendering via `mathra` (3-tier cascade + `rayon` batching).

pub mod latexml;

use std::fmt;

use rayon::prelude::*;

use self::latexml::{normalize_latexml_mathml, normalize_latexml_tex};

/// Maximum unique equations per paper (layer-5 DoS budget).
pub const MAX_UNIQUE_EQUATIONS: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MathJob {
    pub mathml: String,
    pub alttext: String,
    pub display: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderTier {
    StrictMathMl,
    StrictLatex,
    TolerantMathMl,
    TolerantLatex,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderedEqSvg {
    pub svg: String,
    pub width_em: f32,
    pub height_em: f32,
    pub valign_em: f32,
    pub speech: String,
    pub tier: RenderTier,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathFallback {
    pub readable_text: String,
    pub reason: String,
}

impl fmt::Display for MathFallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "math fallback ({}): {}", self.reason, self.readable_text)
    }
}

/// Canonical deduplication key after stripping LaTeXML per-occurrence `id`/`xref`/annotation noise.
#[must_use]
pub fn normalized_dedup_key(job: &MathJob) -> MathJob {
    MathJob {
        mathml: if job.mathml.is_empty() {
            String::new()
        } else {
            normalize_latexml_mathml(&job.mathml)
        },
        alttext: if job.alttext.is_empty() {
            String::new()
        } else {
            normalize_latexml_tex(&job.alttext)
        },
        display: job.display,
    }
}

/// Renders one equation through the 3-tier `mathra` cascade:
/// 1. Strict `MathMl` (zero warnings)
/// 2. Strict `Latex` on `alttext` (zero warnings)
/// 3. Tolerant best-of-two (`MathMl` vs `Latex`, fewest warnings, clean SVG)
pub fn render_equation_svg(
    job: &MathJob,
    max_width_em: Option<f32>,
) -> Result<RenderedEqSvg, MathFallback> {
    let norm = normalized_dedup_key(job);
    render_normalized_svg(&norm, &job.alttext, max_width_em)
}

pub(crate) fn render_normalized_svg(
    norm: &MathJob,
    raw_alttext: &str,
    max_width_em: Option<f32>,
) -> Result<RenderedEqSvg, MathFallback> {
    let line_break = if norm.display { max_width_em } else { None };

    if !norm.mathml.is_empty()
        && let Some(rendered) = try_mathra(
            &norm.mathml,
            mathra::Input::MathMl,
            norm.display,
            true,
            line_break,
            RenderTier::StrictMathMl,
        )
        && rendered.warnings.is_empty()
    {
        return Ok(rendered);
    }

    if !norm.alttext.is_empty()
        && let Some(rendered) = try_mathra(
            &norm.alttext,
            mathra::Input::Latex,
            norm.display,
            true,
            line_break,
            RenderTier::StrictLatex,
        )
        && rendered.warnings.is_empty()
    {
        return Ok(rendered);
    }

    let tol_mml = (!norm.mathml.is_empty())
        .then(|| {
            try_mathra(
                &norm.mathml,
                mathra::Input::MathMl,
                norm.display,
                false,
                line_break,
                RenderTier::TolerantMathMl,
            )
        })
        .flatten();
    let tol_tex = (!norm.alttext.is_empty())
        .then(|| {
            try_mathra(
                &norm.alttext,
                mathra::Input::Latex,
                norm.display,
                false,
                line_break,
                RenderTier::TolerantLatex,
            )
        })
        .flatten();

    match (tol_mml, tol_tex) {
        (Some(a), Some(b)) => {
            if a.warnings.len() <= b.warnings.len() {
                Ok(a)
            } else {
                Ok(b)
            }
        }
        (Some(a), None) => Ok(a),
        (None, Some(b)) => Ok(b),
        (None, None) => Err(MathFallback {
            readable_text: if norm.alttext.is_empty() {
                raw_alttext.to_owned()
            } else {
                norm.alttext.clone()
            },
            reason: "mathra strict and tolerant modes failed on both MathML and TeX".to_owned(),
        }),
    }
}

/// Renders a batch of normalized/deduplicated equations in parallel using `rayon`.
#[must_use]
pub fn render_equations_parallel(
    jobs: &[MathJob],
    max_width_em: Option<f32>,
) -> Vec<Result<RenderedEqSvg, MathFallback>> {
    jobs.par_iter()
        .map(|job| render_equation_svg(job, max_width_em))
        .collect()
}

fn try_mathra(
    src: &str,
    input: mathra::Input,
    display: bool,
    strict: bool,
    max_width: Option<f32>,
    tier: RenderTier,
) -> Option<RenderedEqSvg> {
    let opts = mathra::Options {
        input,
        display,
        strict,
        max_width,
        ..mathra::Options::default()
    };
    let out = mathra::convert(src, &opts).ok()?;
    if out.svg.is_empty() || !out.svg.contains("<svg") {
        return None;
    }
    let has_drawing = out.svg.contains("<path")
        || out.svg.contains("<use")
        || out.svg.contains("<rect")
        || out.svg.contains("<line");
    if !has_drawing {
        return None;
    }
    let (width_em, height_em, valign_em) = parse_svg_metrics(&out.svg)?;
    let warnings = out
        .warnings
        .into_iter()
        .map(|w| format!("{}: {}", w.rule, w.description))
        .collect();
    Some(RenderedEqSvg {
        svg: out.svg,
        width_em,
        height_em,
        valign_em,
        speech: clean_speech(&out.speech),
        tier,
        warnings,
    })
}

fn clean_speech(raw: &str) -> String {
    let stripped = raw.replace('\u{200b}', " ");
    stripped.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_svg_metrics(svg: &str) -> Option<(f32, f32, f32)> {
    let start = svg.find("<svg")?;
    let end = start + svg[start..].find('>')?;
    let header = &svg[start..end];
    let width_em = extract_em_attr(header, "width=\"")?;
    let height_em = extract_em_attr(header, "height=\"")?;
    let valign_em = extract_style_em(header, "vertical-align:").unwrap_or(0.0);
    Some((width_em, height_em, valign_em))
}

fn extract_em_attr(header: &str, needle: &str) -> Option<f32> {
    let idx = header.find(needle)? + needle.len();
    let rest = &header[idx..];
    let end = rest.find('"')?;
    let val = rest[..end].trim().strip_suffix("em")?;
    val.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn extract_style_em(header: &str, prop: &str) -> Option<f32> {
    let style_start = header.find("style=\"")? + "style=\"".len();
    let style_rest = &header[style_start..];
    let style_end = style_rest.find('"')?;
    let style = &style_rest[..style_end];
    let prop_start = style.find(prop)? + prop.len();
    let after = style[prop_start..].trim_start();
    let em_pos = after.find("em")?;
    after[..em_pos]
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
}
