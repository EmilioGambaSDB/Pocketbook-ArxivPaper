//! Linear-time HTML tag nesting guard protecting `html5ever` from O(D^2) tree-builder DoS.

/// Returns `Err(depth)` if non-void/non-auto-closing element nesting exceeds `limit`.
pub(crate) fn check_html_depth(bytes: &[u8], limit: usize) -> Result<(), usize> {
    let mut i = 0usize;
    let mut depth = 0usize;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') {
        i += rel;
        if bytes.get(i + 1).is_some_and(|&b| b == b'!' || b == b'?') {
            i = skip_special(bytes, i);
            continue;
        }
        let is_close = bytes.get(i + 1) == Some(&b'/');
        let name_start = i + 1 + usize::from(is_close);
        let Some(&first) = bytes.get(name_start) else {
            break;
        };
        if !first.is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let (tag_buf, tag_len, name_end) = read_tag_name(bytes, name_start);
        let tag = &tag_buf[..tag_len];
        let (after_gt, self_close) = scan_tag_end(bytes, name_end);
        i = after_gt;
        if is_skip_depth_tag(tag) || (!is_close && self_close) {
            continue;
        }
        if is_close {
            depth = depth.saturating_sub(1);
        } else {
            depth += 1;
            if depth > limit {
                return Err(depth);
            }
            if is_raw_text_tag(tag) {
                i = skip_raw_text(bytes, i, tag);
                depth = depth.saturating_sub(1);
            }
        }
    }
    Ok(())
}

fn read_tag_name(bytes: &[u8], start: usize) -> ([u8; 16], usize, usize) {
    let mut buf = [0u8; 16];
    let mut len = 0usize;
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b':' || b == b'_' {
            if len < buf.len() {
                buf[len] = b.to_ascii_lowercase();
                len += 1;
            }
            i += 1;
        } else {
            break;
        }
    }
    // Truncate overlong names cleanly; they are never void/raw-text tags so set a sentinel.
    if i - start > buf.len() {
        return ([b'x'; 16], 16, i);
    }
    (buf, len, i)
}

fn skip_special(bytes: &[u8], start: usize) -> usize {
    if bytes[start..].starts_with(b"<!--") {
        let body = &bytes[start + 4..];
        return body
            .windows(3)
            .position(|w| w == b"-->")
            .map_or(bytes.len(), |p| start + 4 + p + 3);
    }
    if bytes[start..].starts_with(b"<![CDATA[") {
        let body = &bytes[start + 9..];
        return body
            .windows(3)
            .position(|w| w == b"]]>")
            .map_or(bytes.len(), |p| start + 9 + p + 3);
    }
    bytes[start + 1..]
        .iter()
        .position(|&b| b == b'>')
        .map_or(bytes.len(), |p| start + 2 + p)
}

fn scan_tag_end(bytes: &[u8], start: usize) -> (usize, bool) {
    let mut i = start;
    let mut quote = 0u8;
    let mut last_non_ws = 0u8;
    while let Some(&b) = bytes.get(i) {
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
            last_non_ws = b;
        } else if b == b'>' {
            return (i + 1, last_non_ws == b'/');
        } else if !b.is_ascii_whitespace() {
            last_non_ws = b;
        }
        i += 1;
    }
    (bytes.len(), false)
}

fn skip_raw_text(bytes: &[u8], start: usize, tag: &[u8]) -> usize {
    let mut i = start;
    while let Some(rel) = bytes[i..].windows(2).position(|w| w == b"</") {
        let pos = i + rel + 2;
        if bytes.len() >= pos + tag.len() && bytes[pos..pos + tag.len()].eq_ignore_ascii_case(tag) {
            let next = bytes.get(pos + tag.len()).copied();
            if next.is_some_and(|b| b == b'>' || b == b'/' || b.is_ascii_whitespace()) {
                return scan_tag_end(bytes, pos + tag.len()).0;
            }
        }
        i = pos;
    }
    bytes.len()
}

fn is_raw_text_tag(tag: &[u8]) -> bool {
    matches!(tag, b"script" | b"style" | b"textarea" | b"title" | b"xmp")
}

fn is_skip_depth_tag(tag: &[u8]) -> bool {
    matches!(
        tag,
        b"area"
            | b"base"
            | b"br"
            | b"col"
            | b"embed"
            | b"hr"
            | b"img"
            | b"input"
            | b"link"
            | b"meta"
            | b"param"
            | b"source"
            | b"track"
            | b"wbr"
            | b"p"
            | b"li"
            | b"dt"
            | b"dd"
            | b"option"
            | b"optgroup"
            | b"rt"
            | b"rp"
            | b"tr"
            | b"td"
            | b"th"
            | b"thead"
            | b"tbody"
            | b"tfoot"
            | b"colgroup"
    )
}
