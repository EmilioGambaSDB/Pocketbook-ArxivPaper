//! Strict allowlist HTML, MathML, SVG, attribute, and URL sanitizer for untrusted LaTeXML pages.

use url::Url;

use crate::html::arena::{Arena, Attr, NodeId, Ns};
use crate::id::ArxivId;
use crate::model::{ConvertError, PaperMeta};

/// Exact arXiv/ar5iv/alphaXiv hosts eligible for same-paper anchor rewriting.
const SAME_PAPER_HOSTS: &[&str] = &[
    "arxiv.org",
    "www.arxiv.org",
    "export.arxiv.org",
    "ar5iv.org",
    "www.ar5iv.org",
    "ar5iv.labs.arxiv.org",
    "alphaxiv.org",
    "www.alphaxiv.org",
];

/// LaTeXML & arXiv/ar5iv web-viewer chrome classes removed completely (with descendants).
const REMOVE_CLASSES: &[&str] = &[
    "ltx_page_header",
    "ltx_page_footer",
    "ltx_page_navbar",
    "ltx_pagination",
    "ltx_role_newpage",
    "ar5iv-footer",
    "ar5iv-toggle-color-scheme",
    "ltx_dates",
    "ltx_role_email",
    "package-alerts",
    "section-nav",
];

const REMOVE_IDS: &[&str] = &["license-tr", "watermark-tr"];

/// Tags whose entire subtree is dropped unconditionally.
const DROP_SUBTREE_TAGS: &[&str] = &[
    "script", "style", "noscript", "iframe", "frame", "frameset", "applet", "base", "link", "meta",
    "title", "head", "form", "input", "button", "select", "option", "optgroup", "textarea",
    "fieldset", "legend", "datalist", "output", "dialog", "menu", "template", "slot", "canvas",
    "video", "audio", "source", "track", "map", "area", "nav", "header", "footer", "portal",
    "marquee",
];

/// Strict HTML element allowlist for EPUB 3.3 XHTML 5.
const ALLOWED_HTML_TAGS: &[&str] = &[
    "article",
    "section",
    "aside",
    "div",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "blockquote",
    "pre",
    "code",
    "hr",
    "br",
    "wbr",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "figure",
    "figcaption",
    "table",
    "caption",
    "colgroup",
    "col",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
    "a",
    "span",
    "em",
    "strong",
    "b",
    "i",
    "u",
    "s",
    "small",
    "sub",
    "sup",
    "cite",
    "q",
    "abbr",
    "dfn",
    "kbd",
    "samp",
    "var",
    "mark",
    "time",
    "bdi",
    "bdo",
    "del",
    "ins",
    "img",
    "math",
    "svg",
];

/// Strict Presentation MathML element allowlist.
const ALLOWED_MATHML_TAGS: &[&str] = &[
    "math",
    "semantics",
    "annotation",
    "mrow",
    "mi",
    "mn",
    "mo",
    "mtext",
    "mspace",
    "ms",
    "mfrac",
    "msqrt",
    "mroot",
    "mstyle",
    "merror",
    "mpadded",
    "mphantom",
    "mfenced",
    "menclose",
    "msub",
    "msup",
    "msubsup",
    "munder",
    "mover",
    "munderover",
    "mmultiscripts",
    "mprescripts",
    "none",
    "mtable",
    "mtr",
    "mlabeledtr",
    "mtd",
    "maligngroup",
    "malignmark",
    "mglyph",
    "maction",
];

/// Strict pure-vector SVG element allowlist (no `<script>`, `<image>`, `<foreignObject>`, `<use>`, `<a>`).
const ALLOWED_SVG_TAGS: &[&str] = &[
    "svg",
    "g",
    "path",
    "line",
    "rect",
    "circle",
    "ellipse",
    "polygon",
    "polyline",
    "text",
    "tspan",
    "defs",
    "clipPath",
    "linearGradient",
    "radialGradient",
    "stop",
    "marker",
    "title",
    "desc",
];

const ALLOWED_SVG_ATTRS: &[&str] = &[
    "xmlns",
    "viewBox",
    "width",
    "height",
    "version",
    "preserveAspectRatio",
    "id",
    "class",
    "transform",
    "d",
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "points",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-miterlimit",
    "opacity",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "text-anchor",
    "dominant-baseline",
    "dx",
    "dy",
    "offset",
    "stop-color",
    "stop-opacity",
    "clip-path",
    "marker-start",
    "marker-mid",
    "marker-end",
    "refX",
    "refY",
    "markerWidth",
    "markerHeight",
    "orient",
    "gradientUnits",
    "gradientTransform",
    "overflow",
];

const ALLOWED_MATHML_ATTRS: &[&str] = &[
    "xmlns",
    "display",
    "alttext",
    "id",
    "class",
    "dir",
    "encoding",
    "mathvariant",
    "mathsize",
    "mathcolor",
    "mathbackground",
    "displaystyle",
    "scriptlevel",
    "lspace",
    "rspace",
    "stretchy",
    "symmetric",
    "maxsize",
    "minsize",
    "largeop",
    "movablelimits",
    "accent",
    "accentunder",
    "fence",
    "separator",
    "form",
    "linethickness",
    "numalign",
    "denomalign",
    "bevelled",
    "width",
    "height",
    "depth",
    "linebreak",
    "open",
    "close",
    "separators",
    "notation",
    "columnalign",
    "rowalign",
    "columnspacing",
    "rowspacing",
    "columnlines",
    "rowlines",
    "frame",
    "framespacing",
    "equalrows",
    "equalcolumns",
    "columnspan",
    "rowspan",
    "align",
    "side",
    "minlabelspacing",
];

/// Locates `.ltx_document`, resolves a same-origin `<base href>`, and runs the strict allowlist sanitizer.
///
/// Returns `(article_node_id, effective_base_url)`.
pub fn extract_and_sanitize(
    arena: &mut Arena,
    page_url: &str,
    meta: &PaperMeta,
) -> Result<(NodeId, String), ConvertError> {
    let effective_base = resolve_same_origin_base(arena, page_url);
    let article = find_article(arena).ok_or(ConvertError::NotLatexMl)?;

    unwrap_foreign_object_svgs(arena, article);
    convert_objects_and_embeds(arena, article);
    sanitize_subtree(arena, article, &effective_base, meta);

    Ok((article, effective_base))
}

fn find_article(arena: &Arena) -> Option<NodeId> {
    let mut fallback = None;
    for id in arena.descendants(arena.document()) {
        if let Some(el) = arena.element(id)
            && el.has_class("ltx_document")
        {
            if el.tag == "article" {
                return Some(id);
            }
            if fallback.is_none() {
                fallback = Some(id);
            }
        }
    }
    fallback
}

/// Accepts `<base href="...">` ONLY if it resolves to the exact same scheme and host as `page_url`.
fn resolve_same_origin_base(arena: &Arena, page_url: &str) -> String {
    let Ok(base_parsed) = Url::parse(page_url) else {
        return page_url.to_owned();
    };
    for id in arena.descendants(arena.document()) {
        if let Some(el) = arena.element(id)
            && el.tag == "base"
            && let Some(href) = el.attr("href")
        {
            if let Ok(joined) = base_parsed.join(href.trim())
                && joined.scheme() == base_parsed.scheme()
                && joined.host_str() == base_parsed.host_str()
                && joined.port() == base_parsed.port()
            {
                return joined.into();
            }
            break;
        }
    }
    page_url.to_owned()
}

/// LaTeXML wraps TikZ figures & title boxes in `<svg class="ltx_picture">` with HTML/images inside
/// `<foreignObject>`. `resvg` ignores `<foreignObject>`, so unwrap hybrid/HTML SVGs into `<div>`
/// containers preserving their embedded images and reflowable text.
fn unwrap_foreign_object_svgs(arena: &mut Arena, article: NodeId) {
    let svgs: Vec<NodeId> = arena
        .descendants(article)
        .into_iter()
        .filter(|&id| {
            arena.element(id).is_some_and(|e| e.tag == "svg")
                && !arena.has_ancestor(id, |a| a.tag == "math")
        })
        .collect();

    for svg_id in svgs {
        if arena.parent(svg_id).is_none() {
            continue;
        }
        let descs = arena.descendants(svg_id);
        let mut foreign_objects = Vec::new();
        let mut has_embedded_media = false;
        let mut vector_primitives = 0usize;

        for d in descs {
            if let Some(el) = arena.element(d) {
                let lower = el.tag.to_ascii_lowercase();
                if lower == "foreignobject" {
                    foreign_objects.push(d);
                } else if matches!(lower.as_str(), "img" | "object" | "embed") {
                    has_embedded_media = true;
                } else if matches!(
                    lower.as_str(),
                    "path"
                        | "line"
                        | "rect"
                        | "circle"
                        | "ellipse"
                        | "polygon"
                        | "polyline"
                        | "text"
                ) {
                    vector_primitives += 1;
                }
            }
        }

        if !foreign_objects.is_empty() && (has_embedded_media || vector_primitives <= 2) {
            let mut attrs = vec![Attr {
                name: "class".to_owned(),
                value: "ltx_picture_fallback".to_owned(),
            }];
            if let Some(id_val) = arena
                .element(svg_id)
                .and_then(|e| e.attr("id"))
                .map(str::to_owned)
            {
                attrs.push(Attr {
                    name: "id".to_owned(),
                    value: id_val,
                });
            }
            let div = arena.new_element("div", Ns::Html, attrs);
            for fo in foreign_objects {
                arena.reparent_children(fo, div);
            }
            arena.replace_with(svg_id, div);
        }
    }
}

/// Converts LaTeXML `<object data="...">` and `<embed src="...">` into `<img src="...">`.
fn convert_objects_and_embeds(arena: &mut Arena, article: NodeId) {
    let nodes: Vec<NodeId> = arena
        .descendants(article)
        .into_iter()
        .filter(|&id| {
            arena
                .element(id)
                .is_some_and(|e| matches!(e.tag.as_str(), "object" | "embed"))
        })
        .collect();

    for id in nodes {
        let Some(el) = arena.element(id) else {
            continue;
        };
        let src = el
            .attr("data")
            .or_else(|| el.attr("src"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let Some(src) = src else {
            arena.remove_from_parent(id);
            continue;
        };

        let mut attrs = vec![
            Attr {
                name: "src".to_owned(),
                value: src,
            },
            Attr {
                name: "alt".to_owned(),
                value: el.attr("alt").unwrap_or("figure").to_owned(),
            },
            Attr {
                name: "class".to_owned(),
                value: "ltx_graphics".to_owned(),
            },
        ];
        if let Some(elem_id) = el.attr("id").map(str::to_owned) {
            attrs.push(Attr {
                name: "id".to_owned(),
                value: elem_id,
            });
        }
        if let Some(w) = el.attr("width").and_then(parse_positive_int_str) {
            attrs.push(Attr {
                name: "width".to_owned(),
                value: w,
            });
        }
        let img = arena.new_element("img", Ns::Html, attrs);
        arena.replace_with(id, img);
    }
}

fn sanitize_subtree(arena: &mut Arena, article: NodeId, effective_base: &str, meta: &PaperMeta) {
    let nodes = arena.descendants(article);
    for id in nodes {
        if id == article {
            sanitize_element_attrs(arena, id, effective_base, meta);
            continue;
        }
        if arena.parent(id).is_none() {
            continue;
        }
        let Some(el) = arena.element(id) else {
            continue;
        };

        // 1. Drop UI chrome classes, IDs, and forbidden subtree tags completely.
        let is_chrome = REMOVE_CLASSES.iter().any(|c| el.has_class(c))
            || el.attr("id").is_some_and(|v| REMOVE_IDS.contains(&v));
        let lower_tag = el.tag.to_ascii_lowercase();
        if is_chrome || DROP_SUBTREE_TAGS.contains(&lower_tag.as_str()) {
            arena.remove_from_parent(id);
            continue;
        }

        // 2. Unwrap LaTeXML unknown-macro error markers.
        if el.has_class("ltx_ERROR") {
            arena.unwrap_node(id);
            continue;
        }

        // 3. Enforce namespace-specific element allowlists.
        let in_math = el.ns == Ns::MathMl || arena.has_ancestor(id, |a| a.tag == "math");
        let in_svg = !in_math && (el.ns == Ns::Svg || arena.has_ancestor(id, |a| a.tag == "svg"));

        if in_math {
            if !ALLOWED_MATHML_TAGS.contains(&lower_tag.as_str()) {
                if lower_tag == "annotation-xml" {
                    arena.remove_from_parent(id);
                } else {
                    arena.unwrap_node(id);
                }
                continue;
            }
            if let Some(el_mut) = arena.element_mut(id) {
                el_mut.ns = Ns::MathMl;
                el_mut.tag = lower_tag;
            }
            sanitize_mathml_attrs(arena, id);
            continue;
        }

        if in_svg {
            if !ALLOWED_SVG_TAGS.contains(&el.tag.as_str()) {
                // Drop foreignObject / image / use / a / script inside SVG completely.
                arena.remove_from_parent(id);
                continue;
            }
            if let Some(el_mut) = arena.element_mut(id) {
                el_mut.ns = Ns::Svg;
            }
            sanitize_svg_attrs(arena, id);
            continue;
        }

        if !ALLOWED_HTML_TAGS.contains(&lower_tag.as_str()) {
            arena.unwrap_node(id);
            continue;
        }
        if let Some(el_mut) = arena.element_mut(id) {
            el_mut.ns = if lower_tag == "math" {
                Ns::MathMl
            } else if lower_tag == "svg" {
                Ns::Svg
            } else {
                Ns::Html
            };
            el_mut.tag = lower_tag;
        }

        // 4. Sanitize HTML attributes and validate URLs on <a> and <img>.
        sanitize_element_attrs(arena, id, effective_base, meta);
    }
}

fn sanitize_svg_attrs(arena: &mut Arena, id: NodeId) {
    let Some(el) = arena.element_mut(id) else {
        return;
    };
    // Promote safe `fill:none` / `stroke:none` from LaTeXML SVG inline style before dropping `style`.
    let mut extra_fill_none = false;
    let mut extra_stroke_none = false;
    if let Some(style) = el.attr("style") {
        for decl in style.split(';') {
            if let Some((k, v)) = decl.split_once(':') {
                let k = k.trim();
                let v = v.trim();
                if k.eq_ignore_ascii_case("fill") && v.eq_ignore_ascii_case("none") {
                    extra_fill_none = true;
                } else if k.eq_ignore_ascii_case("stroke") && v.eq_ignore_ascii_case("none") {
                    extra_stroke_none = true;
                }
            }
        }
    }

    el.attrs.retain(|a| {
        ALLOWED_SVG_ATTRS.contains(&a.name.as_str())
            && !a.value.to_ascii_lowercase().contains("url(http")
            && !a.value.to_ascii_lowercase().contains("url(file")
            && !a.value.to_ascii_lowercase().contains("javascript:")
    });
    if extra_fill_none && el.attr("fill").is_none() {
        el.set_attr("fill", "none");
    }
    if extra_stroke_none && el.attr("stroke").is_none() {
        el.set_attr("stroke", "none");
    }
}

fn sanitize_mathml_attrs(arena: &mut Arena, id: NodeId) {
    let Some(el) = arena.element_mut(id) else {
        return;
    };
    el.attrs
        .retain(|a| ALLOWED_MATHML_ATTRS.contains(&a.name.as_str()));
}

fn sanitize_element_attrs(arena: &mut Arena, id: NodeId, effective_base: &str, meta: &PaperMeta) {
    let Some(el) = arena.element(id) else {
        return;
    };
    let tag = el.tag.clone();

    if tag == "a" {
        let raw_href = el.attr("href").map(str::to_owned);
        let elem_id = el.attr("id").and_then(clean_id_attr);
        let sanitized = raw_href
            .as_deref()
            .and_then(|h| sanitize_anchor_href(h, effective_base, meta));
        if let Some(safe_href) = sanitized {
            filter_html_attrs(arena, id, &tag);
            if let Some(el_mut) = arena.element_mut(id) {
                el_mut.set_attr("href", safe_href);
            }
        } else if let Some(clean_id) = elem_id {
            // Preserve anchor target id on a <span> so links pointing here don't break.
            if let Some(el_mut) = arena.element_mut(id) {
                "span".clone_into(&mut el_mut.tag);
                el_mut.attrs.retain(|a| a.name == "class");
                el_mut.set_attr("id", clean_id);
            }
        } else {
            arena.unwrap_node(id);
        }
        return;
    }

    if tag == "img" {
        let raw_src = el.attr("src").map(str::trim).map(str::to_owned);
        let valid_src = raw_src.filter(|s| !s.is_empty() && is_allowed_img_src(s));
        let Some(safe_src) = valid_src else {
            arena.remove_from_parent(id);
            return;
        };
        filter_html_attrs(arena, id, &tag);
        if let Some(el_mut) = arena.element_mut(id) {
            el_mut.set_attr("src", safe_src);
            if el_mut.attr("alt").is_none() {
                el_mut.set_attr("alt", "figure");
            }
        }
        return;
    }

    filter_html_attrs(arena, id, &tag);
}

fn filter_html_attrs(arena: &mut Arena, id: NodeId, tag: &str) {
    let Some(el) = arena.element_mut(id) else {
        return;
    };
    let old = std::mem::take(&mut el.attrs);
    el.attrs = old
        .into_iter()
        .filter_map(|attr| filter_single_html_attr(&attr, tag))
        .collect();
}

fn filter_single_html_attr(attr: &Attr, tag: &str) -> Option<Attr> {
    let name = attr.name.as_str();
    let val = attr.value.trim();
    let value = match name {
        "id" => clean_id_attr(val)?,
        "class" => {
            let collapsed: Vec<&str> = val.split_ascii_whitespace().collect();
            if collapsed.is_empty() {
                return None;
            }
            collapsed.join(" ")
        }
        "title" | "lang" | "epub:type" if !val.is_empty() => val.to_owned(),
        "dir" if matches!(val, "ltr" | "rtl" | "auto") => val.to_owned(),
        "alt" if tag == "img" => val.to_owned(),
        "width" if tag == "img" => parse_positive_int_str(val)?,
        "colspan" | "rowspan" if matches!(tag, "td" | "th") => parse_positive_int_str(val)?,
        "scope" if tag == "th" && matches!(val, "row" | "col" | "rowgroup" | "colgroup") => {
            val.to_owned()
        }
        "span" if matches!(tag, "col" | "colgroup") => parse_positive_int_str(val)?,
        "start" if tag == "ol" && val.parse::<i32>().is_ok() => val.to_owned(),
        "type" if tag == "ol" && matches!(val, "1" | "a" | "A" | "i" | "I") => val.to_owned(),
        "reversed" if tag == "ol" => "reversed".to_owned(),
        "value" if tag == "li" && val.parse::<i32>().is_ok() => val.to_owned(),
        "cite" if matches!(tag, "blockquote" | "q") => {
            let u = Url::parse(val).ok()?;
            matches!(u.scheme(), "http" | "https").then(|| u.into())?
        }
        "datetime" if tag == "time" && !val.is_empty() => val.to_owned(),
        _ => return None,
    };
    Some(Attr {
        name: name.to_owned(),
        value,
    })
}

fn clean_id_attr(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn parse_positive_int_str(val: &str) -> Option<String> {
    let trimmed = val.trim();
    let n: u32 = trimmed.parse().ok()?;
    (n >= 1).then(|| n.to_string())
}

/// Checks whether a raw URI string has a forbidden scheme (ignoring ASCII control/whitespace tricks).
fn extract_uri_scheme(raw: &str) -> Option<String> {
    let stripped: String = raw
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect();
    let colon = stripped.find(':')?;
    let before = &stripped[..colon];
    if before.is_empty() || before.contains(['/', '?', '#']) {
        return None;
    }
    Some(before.to_ascii_lowercase())
}

fn is_allowed_img_src(src: &str) -> bool {
    match extract_uri_scheme(src) {
        None => true,
        Some(scheme) => matches!(scheme.as_str(), "http" | "https"),
    }
}

fn sanitize_anchor_href(raw: &str, effective_base: &str, meta: &PaperMeta) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(frag) = trimmed.strip_prefix('#') {
        let frag = frag.trim();
        if frag.is_empty() {
            return None;
        }
        return Some(format!("#{}", percent_encode_spaces(frag)));
    }

    if let Some(scheme) = extract_uri_scheme(trimmed) {
        if !matches!(scheme.as_str(), "http" | "https") {
            return None;
        }
        let encoded = percent_encode_spaces(trimmed);
        let parsed = Url::parse(&encoded).ok()?;
        if let Some(local_frag) = same_paper_fragment(&parsed, meta) {
            return Some(format!("#{}", percent_encode_spaces(local_frag)));
        }
        return Some(parsed.into());
    }

    // Relative link (no scheme, not starting with '#').
    let encoded = percent_encode_spaces(trimmed);
    let base = Url::parse(effective_base).ok()?;
    let joined = base.join(&encoded).ok()?;
    if !matches!(joined.scheme(), "http" | "https") {
        return None;
    }
    if let Some(local_frag) = same_paper_fragment(&joined, meta) {
        return Some(format!("#{}", percent_encode_spaces(local_frag)));
    }
    Some(joined.into())
}

/// Returns `Some(fragment)` ONLY when `url`'s host is an EXACT match in `SAME_PAPER_HOSTS`
/// AND its path refers to `meta.arxiv_id.base()`.
fn same_paper_fragment<'a>(url: &'a Url, meta: &PaperMeta) -> Option<&'a str> {
    let frag = url.fragment().filter(|f| !f.is_empty())?;
    let host = url.host_str()?.to_ascii_lowercase();
    if !SAME_PAPER_HOSTS.contains(&host.as_str()) {
        return None;
    }
    let parsed_id = ArxivId::parse(url.as_str()).ok()?;
    (parsed_id.base() == meta.arxiv_id.base()).then_some(frag)
}

fn percent_encode_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '\t' | '\r' | '\n' => {}
            _ => out.push(ch),
        }
    }
    out
}
