//! Central security allowlists and URL/attribute validators for untrusted LaTeXML HTML.

use url::Url;

use crate::id::ArxivId;
use crate::model::PaperMeta;

pub const SAME_PAPER_HOSTS: &str = "arxiv.org www.arxiv.org export.arxiv.org ar5iv.org www.ar5iv.org ar5iv.labs.arxiv.org alphaxiv.org www.alphaxiv.org";

pub const REMOVE_CLASSES: &str = "ltx_page_header ltx_page_footer ltx_page_navbar ltx_pagination ltx_role_newpage ar5iv-footer ar5iv-toggle-color-scheme ltx_dates ltx_role_email package-alerts section-nav";

pub const REMOVE_IDS: &str = "license-tr watermark-tr";

pub const DROP_SUBTREE_TAGS: &str = "script style noscript iframe frame frameset applet base link meta title head form input button select option optgroup textarea fieldset legend datalist output dialog menu template slot canvas video audio source track map area nav header footer portal marquee";

pub const ALLOWED_HTML_TAGS: &str = "article section aside div p h1 h2 h3 h4 h5 h6 blockquote pre code hr br wbr ul ol li dl dt dd figure figcaption table caption colgroup col thead tbody tfoot tr th td a span em strong b i u s small sub sup cite q abbr dfn kbd samp var mark time bdi bdo del ins img math svg";

pub const ALLOWED_MATHML_TAGS: &str = "math semantics annotation mrow mi mn mo mtext mspace ms mfrac msqrt mroot mstyle merror mpadded mphantom mfenced menclose msub msup msubsup munder mover munderover mmultiscripts mprescripts none mtable mtr mlabeledtr mtd maligngroup malignmark maction";

pub const ALLOWED_SVG_TAGS: &str = "svg g path line rect circle ellipse polygon polyline text tspan defs clipPath linearGradient radialGradient stop marker desc";

pub const ALLOWED_SVG_ATTRS: &str = "viewBox width height version preserveAspectRatio id class transform d x y x1 y1 x2 y2 cx cy r rx ry points fill fill-opacity fill-rule stroke stroke-width stroke-opacity stroke-linecap stroke-linejoin stroke-dasharray stroke-dashoffset stroke-miterlimit opacity font-family font-size font-weight font-style text-anchor dominant-baseline dx dy offset stop-color stop-opacity clip-path marker-start marker-mid marker-end refX refY markerWidth markerHeight orient gradientUnits gradientTransform overflow";

pub const ALLOWED_MATHML_ATTRS: &str = "display alttext id class dir encoding mathvariant mathsize mathcolor mathbackground displaystyle scriptlevel lspace rspace stretchy symmetric maxsize minsize largeop movablelimits accent accentunder fence separator form linethickness numalign denomalign bevelled width height depth linebreak open close separators notation columnalign rowalign columnspacing rowspacing columnlines rowlines frame framespacing equalrows equalcolumns columnspan rowspan align side minlabelspacing";

pub const BLOCK_TAGS: &str = "article aside blockquote dd div dl dt figcaption figure h1 h2 h3 h4 h5 h6 hr li ol p pre section table ul";

pub const INLINE_CONTAINERS: &str = "p pre a h1 h2 h3 h4 h5 h6 span em strong caption b i u s small cite code kbd samp var abbr dfn q sub sup mark time bdi bdo del ins";

pub const FLOW_PARENTS: &str = "article section aside div blockquote figure figcaption li dd td th";

#[inline]
#[must_use]
pub fn has_word(list: &str, needle: &str) -> bool {
    !needle.is_empty() && list.split_ascii_whitespace().any(|w| w == needle)
}

#[must_use]
pub fn clean_id_attr(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|&c| {
            !c.is_whitespace()
                && !c.is_control()
                && !matches!(c, '%' | '#' | '<' | '>' | '"' | '\'' | '\\' | '/' | '?')
        })
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

#[must_use]
pub fn parse_positive_int(val: &str) -> Option<String> {
    parse_bounded_int(val, 8192)
}

fn parse_bounded_int(val: &str, max: u32) -> Option<String> {
    let n: u32 = val.trim().parse().ok()?;
    (1..=max).contains(&n).then(|| n.to_string())
}

#[must_use]
pub fn filter_html_attr(name: &str, raw_val: &str, tag: &str) -> Option<(String, String)> {
    let val = raw_val.trim();
    let out = filter_global_attr(name, val).or_else(|| filter_tag_attr(tag, name, val))?;
    Some((name.to_owned(), out))
}

fn filter_global_attr(name: &str, val: &str) -> Option<String> {
    match name {
        "id" => clean_id_attr(val),
        "class" => {
            let joined = val.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
            (!joined.is_empty()).then_some(joined)
        }
        "title" if !val.is_empty() => Some(val.to_owned()),
        "lang" if is_valid_bcp47(val) => Some(val.to_owned()),
        "dir" if matches!(val, "ltr" | "rtl" | "auto") => Some(val.to_owned()),
        _ => None,
    }
}

fn filter_tag_attr(tag: &str, name: &str, val: &str) -> Option<String> {
    match (tag, name) {
        ("img", "alt") => Some(val.to_owned()),
        ("img", "width") => parse_bounded_int(val, 8192),
        ("td" | "th", "colspan" | "rowspan") | ("col" | "colgroup", "span") => {
            parse_bounded_int(val, 1000)
        }
        ("th", "scope") if matches!(val, "row" | "col" | "rowgroup" | "colgroup") => {
            Some(val.to_owned())
        }
        ("ol", "start") | ("li", "value") => val.parse::<i32>().ok().map(|n| n.to_string()),
        ("ol", "type") if matches!(val, "1" | "a" | "A" | "i" | "I") => Some(val.to_owned()),
        ("ol", "reversed") => Some("reversed".to_owned()),
        ("blockquote" | "q", "cite") => {
            let u = Url::parse(val).ok()?;
            (matches!(u.scheme(), "http" | "https")
                && u.username().is_empty()
                && u.password().is_none())
            .then(|| u.into())
        }
        ("time", "datetime") if is_valid_datetime(val) => Some(val.to_owned()),
        _ => None,
    }
}

fn is_valid_bcp47(val: &str) -> bool {
    !val.is_empty()
        && val.len() <= 35
        && val.split('-').enumerate().all(|(i, sub)| {
            !sub.is_empty()
                && sub.len() <= 8
                && if i == 0 {
                    sub.bytes().all(|b| b.is_ascii_alphabetic())
                } else {
                    sub.bytes().all(|b| b.is_ascii_alphanumeric())
                }
        })
}

fn is_valid_datetime(val: &str) -> bool {
    (4..=35).contains(&val.len())
        && val.as_bytes()[0..4].iter().all(u8::is_ascii_digit)
        && val.bytes().all(|b| {
            b.is_ascii_digit() || matches!(b, b'-' | b':' | b'T' | b'Z' | b'.' | b'+' | b' ')
        })
}

/// Extracts a URI scheme ignoring embedded ASCII control/whitespace obfuscation.
#[must_use]
pub fn extract_uri_scheme(raw: &str) -> Option<String> {
    let stripped: String = raw
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect();
    let before = &stripped[..stripped.find(':')?];
    if before.is_empty() || before.contains(['/', '?', '#']) {
        return None;
    }
    Some(before.to_ascii_lowercase())
}

#[must_use]
pub fn is_allowed_img_src(src: &str) -> bool {
    extract_uri_scheme(src).is_none_or(|s| matches!(s.as_str(), "http" | "https"))
}

#[must_use]
pub fn sanitize_anchor_href(raw: &str, effective_base: &str, meta: &PaperMeta) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(frag) = trimmed.strip_prefix('#').map(str::trim) {
        return (!frag.is_empty()).then(|| format!("#{}", encode_spaces(frag)));
    }
    let parsed = if let Some(scheme) = extract_uri_scheme(trimmed) {
        if !matches!(scheme.as_str(), "http" | "https") {
            return None;
        }
        Url::parse(&encode_spaces(trimmed)).ok()?
    } else {
        let joined = Url::parse(effective_base)
            .ok()?
            .join(&encode_spaces(trimmed))
            .ok()?;
        if !matches!(joined.scheme(), "http" | "https") {
            return None;
        }
        joined
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    if let Some(frag) = same_paper_fragment(&parsed, meta) {
        return Some(format!("#{}", encode_spaces(frag)));
    }
    Some(parsed.into())
}

fn same_paper_fragment<'a>(url: &'a Url, meta: &PaperMeta) -> Option<&'a str> {
    let arxiv_id = meta.id.arxiv_id()?;
    let frag = url.fragment().filter(|f| !f.is_empty())?;
    let host = url.host_str()?.to_ascii_lowercase();
    if !has_word(SAME_PAPER_HOSTS, &host) {
        return None;
    }
    let parsed_id = ArxivId::parse(url.as_str()).ok()?;
    (parsed_id.base() == arxiv_id.base()).then_some(frag)
}

fn encode_spaces(s: &str) -> String {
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

pub(crate) fn percent_decode(s: &str) -> String {
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let (bytes, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}
