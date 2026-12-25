//! Safe, portable ASCII filename derivation for converted papers.

use std::fmt;

use crate::model::PaperMeta;

const MAX_STEM_LEN: usize = 120;

/// Validated, portable single-component filename (no slashes, NULs, control chars, or reserved OS names).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeFilename(String);

impl SafeFilename {
    #[must_use]
    pub fn from_paper(meta: &PaperMeta, ext: &str) -> Self {
        let default_author = if meta.id.arxiv_id().is_some() {
            "arXiv"
        } else {
            "local"
        };
        let first_author = meta
            .authors
            .first()
            .and_then(|a| a.split_whitespace().last())
            .filter(|s| !s.is_empty())
            .unwrap_or(default_author);
        let year = meta
            .published
            .as_deref()
            .and_then(|d| d.get(..4))
            .filter(|y| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit()));
        let raw_stem = match year {
            Some(y) => format!("{first_author} {y} - {}", meta.title),
            None => format!("{first_author} - {}", meta.title),
        };

        let mut stem = sanitize_stem(&raw_stem);
        if stem.is_empty() || is_reserved_stem(&stem) {
            stem = sanitize_stem(&meta.id.filename_fallback());
        }
        if stem.is_empty() || is_reserved_stem(&stem) {
            "arxiv_paper".clone_into(&mut stem);
        }

        let clean_ext: String = ext
            .trim_start_matches('.')
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(16)
            .collect();
        let clean_ext = if clean_ext.is_empty() {
            "epub"
        } else {
            &clean_ext
        };
        Self(format!("{stem}.{clean_ext}"))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SafeFilename {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn sanitize_stem(raw: &str) -> String {
    let mut filtered = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii() {
            if ch.is_ascii_whitespace() {
                filtered.push(' ');
            } else if ch.is_ascii_alphanumeric() || matches!(ch, '.' | ',' | '(' | ')' | '-' | '_')
            {
                filtered.push(ch);
            }
        } else {
            filtered.push_str(transliterate_non_ascii(ch));
        }
    }

    let joined = filtered.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut collapsed = String::with_capacity(joined.len());
    let mut prev_dot = false;
    for ch in joined.chars() {
        if ch == '.' && prev_dot {
            continue;
        }
        prev_dot = ch == '.';
        collapsed.push(ch);
    }
    let truncated: String = collapsed.chars().take(MAX_STEM_LEN).collect();
    truncated
        .trim_matches(|c: char| matches!(c, ' ' | '.' | '-'))
        .to_owned()
}

fn is_reserved_stem(stem: &str) -> bool {
    let up = stem
        .split('.')
        .next()
        .unwrap_or(stem)
        .trim_end()
        .to_ascii_uppercase();
    matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (up.len() == 4
            && (up.starts_with("COM") || up.starts_with("LPT"))
            && up.as_bytes()[3].is_ascii_digit())
}

const fn transliterate_non_ascii(ch: char) -> &'static str {
    match ch {
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'Æ' => "AE",
        'æ' => "ae",
        'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'Ď' | 'Đ' => "D",
        'ď' | 'đ' => "d",
        'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => "E",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => "G",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'Ĥ' | 'Ħ' => "H",
        'ĥ' | 'ħ' => "h",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => "I",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'Ĵ' => "J",
        'ĵ' => "j",
        'Ķ' => "K",
        'ķ' => "k",
        'Ĺ' | 'Ļ' | 'Ľ' | 'Ŀ' | 'Ł' => "L",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'Ñ' | 'Ń' | 'Ņ' | 'Ň' => "N",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ŏ' | 'Ő' => "O",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'Œ' => "OE",
        'œ' => "oe",
        'Ŕ' | 'Ŗ' | 'Ř' => "R",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'Ś' | 'Ŝ' | 'Ş' | 'Š' => "S",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ß' => "s",
        'Ţ' | 'Ť' | 'Ŧ' => "T",
        'ţ' | 'ť' | 'ŧ' => "t",
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "U",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'Ŵ' => "W",
        'ŵ' => "w",
        'Ý' | 'Ÿ' | 'Ŷ' => "Y",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'Ź' | 'Ż' | 'Ž' => "Z",
        'ź' | 'ż' | 'ž' => "z",
        '–' | '—' | '−' => "-",
        _ => "",
    }
}
