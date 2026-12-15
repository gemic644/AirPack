//! Parsing human-readable sizes such as `32m`, `650m`, `1g`, `off` and plain byte counts.

/// Parses a size with an optional binary suffix: `k`, `m`, `g`, `t`, `kib`, `mib`, `gib`, `tib`.
///
/// Returns `None` for anything that is not a positive number with an optional suffix.
pub fn parse(text: &str) -> Option<u64> {
    let t = text.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    let (digits, multiplier) = if let Some(d) = t.strip_suffix("kib") {
        (d, 1024u64)
    } else if let Some(d) = t.strip_suffix("mib") {
        (d, 1024 * 1024)
    } else if let Some(d) = t.strip_suffix("gib") {
        (d, 1024 * 1024 * 1024)
    } else if let Some(d) = t.strip_suffix("tib") {
        (d, 1024u64.pow(4))
    } else if let Some(d) = t.strip_suffix('k') {
        (d, 1024)
    } else if let Some(d) = t.strip_suffix('m') {
        (d, 1024 * 1024)
    } else if let Some(d) = t.strip_suffix('g') {
        (d, 1024 * 1024 * 1024)
    } else if let Some(d) = t.strip_suffix('t') {
        (d, 1024u64.pow(4))
    } else {
        (t.as_str(), 1)
    };
    let value: u64 = digits.trim().parse().ok()?;
    let bytes = value.checked_mul(multiplier)?;
    (bytes > 0).then_some(bytes)
}

/// Parses a size where `off` and `0` mean zero (non-solid, for example).
pub fn parse_or_off(text: &str) -> Option<u64> {
    let t = text.trim().to_ascii_lowercase();
    if t == "off" || t == "0" {
        return Some(0);
    }
    parse(text)
}
