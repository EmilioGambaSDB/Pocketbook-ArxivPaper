//! Pure-Rust equation rendering via `mathra` (3-tier cascade).

pub mod latexml;

use std::fmt;

use self::latexml::{
    MAX_MATH_DEPTH, exceeds_latex_depth, normalize_latexml_mathml, normalize_latexml_tex,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MathJob {
    pub mathml: String,
    pub alttext: String,
    pub display: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderedEqSvg {
    pub svg: String,
    pub width_em: f32,
    pub height_em: f32,
    pub valign_em: f32,
    pub speech: String,
    pub warning_count: usize,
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
    let line_break = norm.display.then_some(max_width_em).flatten();
    let run = |src: &str, input, strict| {
        if src.is_empty()
            || (input == mathra::Input::MathMl && contains_dtd(src))
            || (input == mathra::Input::Latex && exceeds_latex_depth(src, MAX_MATH_DEPTH))
        {
            return None;
        }
        try_mathra(src, input, norm.display, strict, line_break)
    };

    for (src, input) in [
        (&norm.mathml, mathra::Input::MathMl),
        (&norm.alttext, mathra::Input::Latex),
    ] {
        if let Some(eq) = run(src, input, true)
            && eq.warning_count == 0
        {
            return Ok(eq);
        }
    }

    let tol_mml = run(&norm.mathml, mathra::Input::MathMl, false);
    if let Some(eq) = &tol_mml
        && eq.warning_count == 0
    {
        return Ok(tol_mml.unwrap_or_else(unreachable_fallback));
    }
    let tol_tex = run(&norm.alttext, mathra::Input::Latex, false);
    match (tol_mml, tol_tex) {
        (Some(a), Some(b)) if a.warning_count <= b.warning_count => Ok(a),
        (Some(_) | None, Some(b)) => Ok(b),
        (Some(a), None) => Ok(a),
        (None, None) => {
            let text = [norm.alttext.as_str(), raw_alttext]
                .into_iter()
                .map(str::trim)
                .find(|s| !s.is_empty())
                .unwrap_or("[math]");
            Err(MathFallback {
                readable_text: text.to_owned(),
                reason: "mathra strict and tolerant modes failed on both MathML and TeX".to_owned(),
            })
        }
    }
}

fn contains_dtd(src: &str) -> bool {
    let upper = src.as_bytes();
    upper
        .windows(8)
        .any(|w| w.eq_ignore_ascii_case(b"<!entity"))
        || upper
            .windows(9)
            .any(|w| w.eq_ignore_ascii_case(b"<!doctype"))
}

fn unreachable_fallback() -> RenderedEqSvg {
    RenderedEqSvg {
        svg: String::new(),
        width_em: 0.0,
        height_em: 0.0,
        valign_em: 0.0,
        speech: String::new(),
        warning_count: usize::MAX,
    }
}

fn try_mathra(
    src: &str,
    input: mathra::Input,
    display: bool,
    strict: bool,
    max_width: Option<f32>,
) -> Option<RenderedEqSvg> {
    let opts = mathra::Options {
        input,
        display,
        strict,
        max_width,
        ..mathra::Options::default()
    };
    let out = mathra::convert(src, &opts).ok()?;
    let has_drawing = out.svg.contains("<svg")
        && [
            "<path",
            "<use",
            "<rect",
            "<line ",
            "<line>",
            "<circle",
            "<ellipse",
            "<polyline",
            "<polygon",
        ]
        .iter()
        .any(|tok| out.svg.contains(tok));
    if !has_drawing {
        return None;
    }
    let (width_em, height_em, valign_em) = parse_svg_metrics(&out.svg)?;
    Some(RenderedEqSvg {
        svg: out.svg,
        width_em,
        height_em,
        valign_em,
        speech: clean_speech(&out.speech),
        warning_count: out.warnings.len(),
    })
}

fn clean_speech(raw: &str) -> String {
    raw.replace('\u{200b}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_svg_metrics(svg: &str) -> Option<(f32, f32, f32)> {
    let start = svg.find("<svg")?;
    let header = &svg[start..start + svg[start..].find('>')?];
    let width_em = extract_em_attr(header, "width")?;
    let height_em = extract_em_attr(header, "height")?;
    let valign_em = extract_style_em(header, "vertical-align").unwrap_or(0.0);
    Some((width_em, height_em, valign_em))
}

fn extract_em_attr(header: &str, attr_name: &str) -> Option<f32> {
    let needle = format!("{attr_name}=\"");
    let mut rest = header;
    while let Some(pos) = rest.find(&needle) {
        let preceded_ok = pos == 0 || rest.as_bytes()[pos - 1].is_ascii_whitespace();
        let after = &rest[pos + needle.len()..];
        if preceded_ok {
            let val = after[..after.find('"')?].trim().strip_suffix("em")?;
            return val
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0);
        }
        rest = after;
    }
    None
}

fn extract_style_em(header: &str, prop: &str) -> Option<f32> {
    let style_rest = &header[header.find("style=\"")? + "style=\"".len()..];
    let style = &style_rest[..style_rest.find('"')?];
    for decl in style.split(';') {
        if let Some((k, v)) = decl.split_once(':')
            && k.trim().eq_ignore_ascii_case(prop)
            && let Some(num) = v.trim().strip_suffix("em")
            && !num.ends_with('r')
        {
            return num.trim().parse::<f32>().ok().filter(|n| n.is_finite());
        }
    }
    None
}
