//! Small text helpers shared by the item model. All "lengths" that the Windows app measures with .NET
//! `string.Length` are UTF-16 code units, so these helpers count UTF-16 units without allocating.

/// True when `s` is longer than `limit` UTF-16 units. Stops counting as soon as the answer is known.
pub(crate) fn utf16_len_gt(s: &str, limit: usize) -> bool {
    // Every char takes at least as many bytes as UTF-16 units it needs, so a short byte length is conclusive.
    if s.len() <= limit {
        return false;
    }
    s.encode_utf16().take(limit + 1).count() > limit
}

/// Exact UTF-16 length of `s`.
pub(crate) fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The longest prefix of `s` that is at most `max_units` UTF-16 units (never splits a surrogate pair).
pub(crate) fn truncate_utf16(s: &str, max_units: usize) -> &str {
    if s.len() <= max_units {
        return s;
    }
    let mut units = 0usize;
    for (idx, ch) in s.char_indices() {
        units += ch.len_utf16();
        if units > max_units {
            return &s[..idx];
        }
    }
    s
}

/// Case-insensitive substring test (the equivalent of `string.Contains(q, OrdinalIgnoreCase)`).
/// An empty needle matches. ASCII needles are searched without allocating.
pub(crate) fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.is_ascii() {
        let n = needle.as_bytes();
        let first = n[0].to_ascii_lowercase();
        let h = haystack.as_bytes();
        if h.len() < n.len() {
            return false;
        }
        let last_start = h.len() - n.len();
        let mut i = 0;
        while i <= last_start {
            if h[i].to_ascii_lowercase() == first
                && h[i + 1..i + n.len()].iter().zip(&n[1..]).all(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                return true;
            }
            i += 1;
        }
        return false;
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// The file-name part of a path. Both `/` and `\` separate components so histories imported from Windows
/// display correctly on macOS (and vice versa).
pub(crate) fn file_name(path: &str) -> &str {
    match path.rfind(['/', '\\']) {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

/// `.ext` of the final component (with the dot), or "" like `Path.GetExtension`.
pub(crate) fn extension(path: &str) -> &str {
    let name = file_name(path);
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => &name[i..],
        _ => "",
    }
}

/// Formats an integer with `,` thousands separators (`{0:N0}` in the invariant/US culture).
pub(crate) fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A permissive "absolute http(s) URI" check, standing in for
/// `Uri.TryCreate(s, Absolute) && scheme is http|https`. `s` must already be trimmed.
pub(crate) fn is_http_url(s: &str) -> bool {
    let rest = if let Some(r) = strip_prefix_ci(s, "https://") {
        r
    } else if let Some(r) = strip_prefix_ci(s, "http://") {
        r
    } else {
        return false;
    };
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = if let Some(after) = host_port.strip_prefix('[') {
        match after.split_once(']') {
            Some((h, tail)) if !h.is_empty() => match tail {
                "" => (h, ""),
                t if t.starts_with(':') => (h, &t[1..]),
                _ => return false,
            },
            _ => return false,
        }
    } else {
        match host_port.split_once(':') {
            Some((h, p)) => (h, p),
            None => (host_port, ""),
        }
    };
    if host.is_empty() {
        return false;
    }
    if !host_port.starts_with('[')
        && !host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '~' | '%'))
    {
        return false;
    }
    port.is_empty()
        || (port.len() <= 5
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u32>().is_ok_and(|p| p <= 65535))
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}
