//! Parallel deduplicated equation materialization (4-bit PNG, SVG, or native MathML) for EPUBs.

use std::collections::HashMap;
use std::io::{Seek, Write};

use rayon::prelude::*;

use crate::dom::{Dom, NodeId};
use crate::math::{MathJob, RenderedEqSvg, normalized_dedup_key, render_normalized_svg};
use crate::model::{ConvertError, ConvertOptions, ConvertStats, Limits, MathFormat};
use crate::raster::{safe_usvg_options, svg_to_gray4_png_with_opts};

use super::EpubArchive;
use super::figures::replace_with_placeholder;

enum EqOutcome {
    Asset {
        href: String,
        alt: String,
        class: &'static str,
        style: String,
    },
    Fallback(String),
}

struct UniqueMathJob {
    norm: MathJob,
    raw_alttext: String,
}

type MathBatch = (Vec<UniqueMathJob>, Vec<(NodeId, usize)>);
type EqRenderResult = Result<(RenderedEqSvg, Vec<u8>), String>;

pub(crate) fn process_math<W: Write + Seek>(
    dom: &mut Dom,
    article: NodeId,
    options: &ConvertOptions,
    archive: &mut EpubArchive<W>,
    stats: &mut ConvertStats,
) -> Result<(), ConvertError> {
    let maths: Vec<NodeId> = dom
        .descendants(article)
        .into_iter()
        .filter(|&id| {
            dom.element(id).is_some_and(|e| e.tag == "math")
                && !dom.has_ancestor(id, |a| a.tag == "math")
        })
        .collect();
    if maths.is_empty() {
        return Ok(());
    }

    if options.math_format() == MathFormat::MathMl {
        for &m_id in &maths {
            if let Some(el) = dom.element_mut(m_id) {
                el.set_attr("xmlns", "http://www.w3.org/1998/Math/MathML");
            }
        }
        stats.math_rendered += maths.len();
        return Ok(());
    }

    let (unique_jobs, node_refs) = collect_unique_math_jobs(dom, &maths)?;
    let outcomes = materialize_equations(&unique_jobs, options, archive)?;
    apply_math_outcomes(dom, &node_refs, &outcomes, stats);
    Ok(())
}

fn collect_unique_math_jobs(dom: &Dom, maths: &[NodeId]) -> Result<MathBatch, ConvertError> {
    let mut key_to_idx: HashMap<MathJob, usize> = HashMap::new();
    let mut unique_jobs: Vec<UniqueMathJob> = Vec::new();
    let mut node_refs: Vec<(NodeId, usize)> = Vec::with_capacity(maths.len());

    for &m_id in maths {
        let (alttext, display) = dom
            .element(m_id)
            .map(|e| {
                (
                    e.attr("alttext").unwrap_or("").to_owned(),
                    e.attr("display") == Some("block"),
                )
            })
            .unwrap_or_default();
        let dedup = normalized_dedup_key(&MathJob {
            mathml: dom.serialize_subtree_xml(m_id),
            alttext: alttext.clone(),
            display,
        });
        let idx = if let Some(&existing) = key_to_idx.get(&dedup) {
            existing
        } else {
            let next = unique_jobs.len();
            if next >= Limits::MAX_UNIQUE_EQUATIONS {
                return Err(ConvertError::TooManyEquations {
                    count: next + 1,
                    limit: Limits::MAX_UNIQUE_EQUATIONS,
                });
            }
            key_to_idx.insert(dedup.clone(), next);
            unique_jobs.push(UniqueMathJob {
                norm: dedup,
                raw_alttext: alttext,
            });
            next
        };
        node_refs.push((m_id, idx));
    }
    Ok((unique_jobs, node_refs))
}

fn materialize_equations<W: Write + Seek>(
    jobs: &[UniqueMathJob],
    options: &ConvertOptions,
    archive: &mut EpubArchive<W>,
) -> Result<Vec<EqOutcome>, ConvertError> {
    let max_w = Some(options.eq_max_width_em());
    let (ext, mime, compress, rendered): (_, _, _, Vec<EqRenderResult>) =
        match options.math_format() {
            // Fused rayon pass: mathra SVG -> immediate 4-bit PNG reusing one usvg::Options
            // per worker thread and dropping intermediate SVGs immediately.
            MathFormat::Png4Bit => (
                "png",
                "image/png",
                false,
                jobs.par_iter()
                    .map_init(safe_usvg_options, |opts, job| {
                        rasterize_png_job(job, max_w, opts)
                    })
                    .collect(),
            ),
            MathFormat::Svg => (
                "svg",
                "image/svg+xml",
                true,
                jobs.par_iter()
                    .map(|job| {
                        render_normalized_svg(&job.norm, &job.raw_alttext, max_w)
                            .map(|mut eq| {
                                let bytes = std::mem::take(&mut eq.svg).into_bytes();
                                (eq, bytes)
                            })
                            .map_err(|fb| fb.readable_text)
                    })
                    .collect(),
            ),
            MathFormat::MathMl => return Ok(Vec::new()),
        };

    let mut out = Vec::with_capacity(rendered.len());
    for (res, job) in rendered.into_iter().zip(jobs.iter()) {
        match res {
            Ok((eq, bytes)) => {
                let href = archive.add_image_asset("eq", ext, mime, &bytes, compress)?;
                let (class, style) = if job.norm.display {
                    ("math display", format!("width:{:.3}em", eq.width_em))
                } else {
                    (
                        "math inline",
                        format!(
                            "height:{:.3}em;vertical-align:{:.3}em",
                            eq.height_em, eq.valign_em
                        ),
                    )
                };
                out.push(EqOutcome::Asset {
                    href,
                    alt: first_non_empty(&[&eq.speech, &job.raw_alttext], "equation")
                        .chars()
                        .take(400)
                        .collect(),
                    class,
                    style,
                });
            }
            Err(fb) => out.push(EqOutcome::Fallback(fb)),
        }
    }
    Ok(out)
}

fn rasterize_png_job(
    job: &UniqueMathJob,
    max_width: Option<f32>,
    opts: &resvg::usvg::Options<'_>,
) -> Result<(RenderedEqSvg, Vec<u8>), String> {
    let mut eq = render_normalized_svg(&job.norm, &job.raw_alttext, max_width)
        .map_err(|fb| fb.readable_text)?;
    let w_px = (eq.width_em * Limits::EQ_PX_PER_EM).ceil().max(1.0) as u32;
    let h_px = (eq.height_em * Limits::EQ_PX_PER_EM).ceil().max(1.0) as u32;
    let png = svg_to_gray4_png_with_opts(&eq.svg, w_px, h_px, png::Compression::Balanced, opts)
        .map_err(|_| first_non_empty(&[&job.raw_alttext, &job.norm.alttext], "[math]"))?;
    eq.svg.clear();
    eq.svg.shrink_to_fit();
    Ok((eq, png))
}

fn apply_math_outcomes(
    dom: &mut Dom,
    node_refs: &[(NodeId, usize)],
    outcomes: &[EqOutcome],
    stats: &mut ConvertStats,
) {
    for &(m_id, idx) in node_refs {
        match outcomes.get(idx) {
            Some(EqOutcome::Asset {
                href,
                alt,
                class,
                style,
            }) => {
                let eid = dom
                    .element(m_id)
                    .and_then(|e| e.attr("id"))
                    .map(str::to_owned);
                let img = dom.el(
                    "img",
                    [
                        ("src", href.as_str()),
                        ("alt", alt),
                        ("class", class),
                        ("style", style),
                    ],
                );
                if let Some(id) = eid
                    && let Some(el) = dom.element_mut(img)
                {
                    el.set_attr("id", id);
                }
                dom.replace(m_id, img);
                stats.math_rendered += 1;
            }
            Some(EqOutcome::Fallback(readable)) => {
                replace_with_placeholder(dom, m_id, "math-fallback", readable);
                stats.math_failed += 1;
            }
            None => {}
        }
    }
}

fn first_non_empty(candidates: &[&str], default: &str) -> String {
    candidates
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or(default)
        .to_owned()
}
