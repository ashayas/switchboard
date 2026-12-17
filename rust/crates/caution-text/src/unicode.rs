//! Unicode helpers ported from go-text (paired delimiters, ignorables, script languages).

/// go-text shaping/paired_delims_table.go (open, close pairs; sorted).
pub(crate) static PAIRED_DELIMS: &[u32] = &[
	0x0028, 0x0029,
	0x003c, 0x003e,
	0x005b, 0x005d,
	0x007b, 0x007d,
	0x00ab, 0x00bb,
	0x2018, 0x2019,
	0x201a, 0x201b,
	0x201c, 0x201d,
	0x201e, 0x201f,
	0x2039, 0x203a,
	0x2045, 0x2046,
	0x207d, 0x207e,
	0x208d, 0x208e,
	0x2308, 0x2309,
	0x230a, 0x230b,
	0x2329, 0x232a,
	0x2768, 0x2769,
	0x276a, 0x276b,
	0x276c, 0x276d,
	0x276e, 0x276f,
	0x2770, 0x2771,
	0x2772, 0x2773,
	0x2774, 0x2775,
	0x27c5, 0x27c6,
	0x27e6, 0x27e7,
	0x27e8, 0x27e9,
	0x27ea, 0x27eb,
	0x27ec, 0x27ed,
	0x27ee, 0x27ef,
	0x2983, 0x2984,
	0x2985, 0x2986,
	0x2987, 0x2988,
	0x2989, 0x298a,
	0x298b, 0x298c,
	0x298d, 0x298e,
	0x298f, 0x2990,
	0x2991, 0x2992,
	0x2993, 0x2994,
	0x2995, 0x2996,
	0x2997, 0x2998,
	0x29d8, 0x29d9,
	0x29da, 0x29db,
	0x29fc, 0x29fd,
	0x2e02, 0x2e03,
	0x2e04, 0x2e05,
	0x2e09, 0x2e0a,
	0x2e0c, 0x2e0d,
	0x2e1c, 0x2e1d,
	0x2e20, 0x2e21,
	0x2e22, 0x2e23,
	0x2e24, 0x2e25,
	0x2e26, 0x2e27,
	0x2e28, 0x2e29,
	0x2e42, 0x2e55,
	0x2e56, 0x2e57,
	0x2e58, 0x2e59,
	0x2e5a, 0x2e5b,
	0x2e5c, 0x3008,
	0x3009, 0x300a,
	0x300b, 0x300c,
	0x300d, 0x300e,
	0x300f, 0x3010,
	0x3011, 0x3014,
	0x3015, 0x3016,
	0x3017, 0x3018,
	0x3019, 0x301a,
	0x301b, 0x301d,
	0x301e, 0x301f,
	0xfd3e, 0xfd3f,
	0xfe17, 0xfe18,
	0xfe35, 0xfe36,
	0xfe37, 0xfe38,
	0xfe39, 0xfe3a,
	0xfe3b, 0xfe3c,
	0xfe3d, 0xfe3e,
	0xfe3f, 0xfe40,
	0xfe41, 0xfe42,
	0xfe43, 0xfe44,
	0xfe47, 0xfe48,
	0xfe59, 0xfe5a,
	0xfe5b, 0xfe5c,
	0xfe5d, 0xfe5e,
	0xff08, 0xff09,
	0xff3b, 0xff3d,
	0xff5b, 0xff5d,
	0xff5f, 0xff60,
	0xff62, 0xff63,
];

pub(crate) fn lookup_delim_index(ch: char) -> Option<usize> {
    PAIRED_DELIMS.binary_search(&(ch as u32)).ok()
}

/// harfbuzz `IsDefaultIgnorable` as go-text implements it.
pub(crate) fn is_default_ignorable(ch: char) -> bool {
    let ch = ch as u32;
    let plane = ch >> 16;
    if plane == 0 {
        match ch >> 8 {
            0x00 => ch == 0x00AD,
            0x03 => ch == 0x034F,
            0x06 => ch == 0x061C,
            0x17 => (0x17B4..=0x17B5).contains(&ch),
            0x18 => (0x180B..=0x180E).contains(&ch),
            0x20 => (0x200B..=0x200F).contains(&ch) || (0x202A..=0x202E).contains(&ch) || (0x2060..=0x206F).contains(&ch),
            0xFE => (0xFE00..=0xFE0F).contains(&ch) || ch == 0xFEFF,
            0xFF => (0xFFF0..=0xFFF8).contains(&ch),
            _ => false,
        }
    } else {
        match plane {
            0x01 => (0x1D173..=0x1D17A).contains(&ch),
            0x0E => (0xE0000..=0xE0FFF).contains(&ch),
            _ => false,
        }
    }
}

/// go-text shaping `ignoreFaceChange`: control, separators (bar OGHAM SPACE
/// MARK) and default ignorables keep the current run's face.
pub(crate) fn ignore_face_change(ch: char) -> bool {
    let c = ch as u32;
    let cc = c < 0x20 || (0x7F..=0x9F).contains(&c);
    let zs = matches!(c, 0x20 | 0xA0 | 0x2000..=0x200A | 0x202F | 0x205F | 0x3000);
    cc || zs || c == 0x2028 || c == 0x2029 || is_default_ignorable(ch)
}

/// go-text `language.ScriptToLang` for the scripts it maps (by ISO 15924 tag);
/// `None` means keep the paragraph language ("en").
pub(crate) fn script_lang(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "Arab" => "ar",
        "Armn" => "hy",
        "Beng" => "bn",
        "Cher" => "chr",
        "Copt" => "cop",
        "Cyrl" => "ru",
        "Deva" => "hi",
        "Ethi" => "am",
        "Geor" => "ka",
        "Grek" => "el",
        "Gujr" => "gu",
        "Guru" => "pa",
        "Hang" => "ko",
        "Hebr" => "he",
        "Hira" => "ja",
        "Knda" => "kn",
        "Kana" => "ja",
        "Khmr" => "km",
        "Laoo" => "lo",
        "Latn" => "en",
        "Mlym" => "ml",
        "Mong" => "mn",
        "Mymr" => "my",
        "Orya" => "or",
        "Sinh" => "si",
        "Syrc" => "syr",
        "Taml" => "ta",
        "Telu" => "te",
        "Thaa" => "dv",
        "Thai" => "th",
        "Tibt" => "bo",
        "Cans" => "iu",
        "Tglg" => "tl",
        "Hano" => "hnn",
        "Buhd" => "bku",
        "Tagb" => "tbw",
        "Ugar" => "uga",
        "Bugi" => "bug",
        "Sylo" => "syl",
        "Xpeo" => "peo",
        "Nkoo" => "nqo",
        _ => return None,
    })
}
