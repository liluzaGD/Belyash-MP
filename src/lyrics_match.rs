//! Track and artist comparisons shared by the two text providers.
pub(crate) fn normalize(value: &str) -> String {
    let mut out = String::new();
    for c in value.to_lowercase().chars() {
        match c {
            '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' => {}
            'ё' => out.push('е'),
            c if c.is_alphanumeric() => out.push(c),
            _ if !out.is_empty() && !out.ends_with(' ') => out.push(' '),
            _ => {}
        }
    }
    out.trim_end().to_owned()
}

pub(crate) fn base(value: &str) -> &str {
    let mut s = value.trim();
    for sep in [
        " (", " [", " feat.", " ft.", " Feat.", " FT.", " feat ", " prod.",
    ] {
        if let Some((head, _)) = s.split_once(sep)
            && !head.is_empty()
        {
            s = head.trim_end();
        }
    }
    s
}

pub(crate) fn first_artist(value: &str) -> &str {
    let mut s = base(value);
    for sep in [",", " & ", " x ", " × ", ";"] {
        if let Some((head, _)) = s.split_once(sep)
            && !head.is_empty()
        {
            s = head.trim_end();
        }
    }
    s
}
