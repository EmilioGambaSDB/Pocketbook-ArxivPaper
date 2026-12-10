#![allow(clippy::unwrap_used, clippy::expect_used)]

use arxiv2pb_core::{
    ArxivId, ConvertOptions, FigureColor, InvalidArxivId, MathFormat, PaperMeta, SafeFilename,
};
use proptest::prelude::*;

#[test]
fn parses_all_supported_arxiv_and_alphaxiv_forms() {
    let cases = [
        ("1706.03762", "1706.03762", "1706.03762", None),
        ("  2401.12345v2 ", "2401.12345v2", "2401.12345", Some(2)),
        (
            "https://arxiv.org/abs/1706.03762",
            "1706.03762",
            "1706.03762",
            None,
        ),
        (
            "https://arxiv.org/abs/1706.03762v7",
            "1706.03762v7",
            "1706.03762",
            Some(7),
        ),
        (
            "https://arxiv.org/pdf/1706.03762v7.pdf",
            "1706.03762v7",
            "1706.03762",
            Some(7),
        ),
        (
            "https://arxiv.org/pdf/2401.12345",
            "2401.12345",
            "2401.12345",
            None,
        ),
        (
            "https://arxiv.org/html/2401.12345v1#S2",
            "2401.12345v1",
            "2401.12345",
            Some(1),
        ),
        (
            "http://export.arxiv.org/abs/hep-th/9901001v2",
            "hep-th/9901001v2",
            "hep-th/9901001",
            Some(2),
        ),
        (
            "https://ar5iv.labs.arxiv.org/html/1207.0580",
            "1207.0580",
            "1207.0580",
            None,
        ),
        (
            "https://ar5iv.org/abs/1207.0580v3",
            "1207.0580v3",
            "1207.0580",
            Some(3),
        ),
        (
            "https://www.alphaxiv.org/abs/2401.12345",
            "2401.12345",
            "2401.12345",
            None,
        ),
        (
            "https://www.alphaxiv.org/overview/2401.12345v3",
            "2401.12345v3",
            "2401.12345",
            Some(3),
        ),
        (
            "alphaxiv.org/abs/2401.12345?tab=comments",
            "2401.12345",
            "2401.12345",
            None,
        ),
        (
            "https://doi.org/10.48550/arXiv.2401.12345",
            "2401.12345",
            "2401.12345",
            None,
        ),
        ("arXiv: 2401.12345", "2401.12345", "2401.12345", None),
        (
            "arXiv:math.GT/0309136",
            "math.GT/0309136",
            "math.GT/0309136",
            None,
        ),
    ];

    for (raw, full, base, ver) in cases {
        let parsed = ArxivId::parse(raw).expect("valid arXiv input should parse");
        assert_eq!(parsed.as_str(), full);
        assert_eq!(parsed.base(), base);
        assert_eq!(parsed.version(), ver);
    }
}

#[test]
fn rejects_overlong_and_malformed_ids_review_focus_1() {
    let invalid = [
        "",
        "hello",
        "https://example.com/1234",
        "12345.6789012",
        "https://arxiv.org/abs/2401.123456789",
        "arxiv:2401.123456",
        "2401.123456",
        "2401.123",
        "2413.12345", // invalid month 13
        "2400.12345", // invalid month 00
        "2401.12345v0",
        "https://evil-arxiv.org/abs/2401.12345",
        "https://not-alphaxiv.org/abs/2401.12345",
        "https://evil.example/?q=arxiv:2401.12345",
        "unknown-cat/9901001",
    ];
    for raw in invalid {
        let err = ArxivId::parse(raw);
        assert!(
            matches!(err, Err(InvalidArxivId(_))),
            "expected InvalidArxivId for {raw:?}, got {err:?}"
        );
        assert!(ArxivId::find_in_text(raw).is_none());
    }

    let zotero_extra = "Citation Key: vaswani2017\narXiv:2401.12345 [cs.CL]\nNote: ok";
    assert_eq!(
        ArxivId::find_in_text(zotero_extra).unwrap().as_str(),
        "2401.12345"
    );
}

#[test]
fn convert_options_validates_bounds() {
    let def = ConvertOptions::default();
    assert_eq!(def.math_format(), MathFormat::Png4Bit);
    assert_eq!(def.figure_color(), FigureColor::Grayscale);
    assert!(
        ConvertOptions::new(MathFormat::Png4Bit, FigureColor::Grayscale, true, 0.0, 1400).is_err()
    );
    assert!(
        ConvertOptions::new(
            MathFormat::Png4Bit,
            FigureColor::Grayscale,
            true,
            f32::NAN,
            1400
        )
        .is_err()
    );
    assert!(
        ConvertOptions::new(MathFormat::Png4Bit, FigureColor::Grayscale, true, 28.0, 10).is_err()
    );
}

#[test]
fn safe_filename_transliterates_and_blocks_reserved() {
    let meta = PaperMeta {
        arxiv_id: ArxivId::parse("1706.03762").unwrap(),
        title: "Łukasz & Théophile's Café — Attention".into(),
        authors: vec!["Adrià Álvaro".into()],
        abstract_text: String::new(),
        published: Some("2017-06-12".into()),
        primary_category: Some("cs.CL".into()),
    };
    assert_eq!(
        SafeFilename::from_paper(&meta, "epub").as_str(),
        "Alvaro 2017 - Lukasz Theophiles Cafe - Attention.epub"
    );

    let reserved = PaperMeta {
        arxiv_id: ArxivId::parse("hep-th/9711200").unwrap(),
        title: String::new(),
        authors: vec!["CON".into()],
        abstract_text: String::new(),
        published: None,
        primary_category: None,
    };
    let name = SafeFilename::from_paper(&reserved, "pdf");
    assert_eq!(name.as_str(), "hep-th_9711200.pdf");
}

proptest! {
    #[test]
    fn valid_new_ids_roundtrip_across_urls(
        yy in 7u8..=99u8,
        mm in 1u8..=12u8,
        num in 0u32..=99999u32,
        five_digits in any::<bool>(),
        ver in proptest::option::of(1u32..=25u32),
    ) {
        let base = if five_digits {
            format!("{yy:02}{mm:02}.{num:05}")
        } else {
            format!("{yy:02}{mm:02}.{:04}", num % 10000)
        };
        let full = match ver {
            Some(v) => format!("{base}v{v}"),
            None => base.clone(),
        };
        let variants = [
            full.clone(),
            format!("https://arxiv.org/abs/{full}"),
            format!("https://arxiv.org/pdf/{full}.pdf"),
            format!("https://www.alphaxiv.org/overview/{full}?tab=comments"),
            format!("https://doi.org/10.48550/arXiv.{full}"),
            format!("arXiv:{full}"),
        ];
        for v in variants {
            let id = ArxivId::parse(&v).unwrap();
            prop_assert_eq!(id.as_str(), full.as_str());
            prop_assert_eq!(id.base(), base.as_str());
            prop_assert_eq!(id.version(), ver);
        }
    }

    #[test]
    fn safe_filename_never_produces_unsafe_path(
        title in "\\PC{0,250}",
        author in "\\PC{0,100}",
        published in proptest::option::of("[0-9]{4}-[0-9]{2}-[0-9]{2}"),
    ) {
        let meta = PaperMeta {
            arxiv_id: ArxivId::parse("2401.12345").unwrap(),
            title,
            authors: if author.is_empty() { vec![] } else { vec![author] },
            abstract_text: String::new(),
            published,
            primary_category: None,
        };
        let sf = SafeFilename::from_paper(&meta, "epub");
        let s = sf.as_str();
        let Some(stem) = s.strip_suffix(".epub") else {
            prop_assert!(false, "missing .epub suffix: {s}");
            unreachable!();
        };
        prop_assert!(!s.contains('/'));
        prop_assert!(!s.contains('\\'));
        prop_assert!(!s.contains('\0'));
        prop_assert!(!s.contains(".."));
        prop_assert!(s != "." && s != "..");
        prop_assert!(s.bytes().all(|b| b.is_ascii() && !b.is_ascii_control()));
        prop_assert!(!stem.is_empty());
        prop_assert!(stem.len() <= 120);
        let upper = stem.to_ascii_uppercase();
        prop_assert!(!matches!(
            upper.as_str(),
            "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
        ));
    }

    #[test]
    fn arxiv_id_parser_never_panics_on_arbitrary_unicode(raw in "\\PC{0,160}") {
        let _ = ArxivId::parse(&raw);
        let _ = ArxivId::find_in_text(&raw);
    }
}
