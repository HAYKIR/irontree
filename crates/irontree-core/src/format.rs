/// Human-readable byte formatting (SI/IEC hybrid like WizTree/Explorer: B, KB, MB, GB, TB).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KB", b / KIB)
    } else if b < GIB {
        format!("{:.2} MB", b / MIB)
    } else if b < TIB {
        format!("{:.2} GB", b / GIB)
    } else {
        format!("{:.2} TB", b / TIB)
    }
}

pub fn format_signed_bytes(bytes: i64) -> String {
    if bytes == 0 {
        return "0 B".to_string();
    }
    let sign = if bytes > 0 { "+" } else { "-" };
    format!("{}{}", sign, format_bytes(bytes.unsigned_abs()))
}

pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    let len = bytes.len();
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

pub fn format_timestamp(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return "-".to_string();
    }
    use chrono::{DateTime, Local};
    match DateTime::from_timestamp(unix_secs, 0) {
        Some(dt) => {
            let local: DateTime<Local> = dt.into();
            local.format("%Y-%m-%d %H:%M").to_string()
        }
        None => "-".to_string(),
    }
}

/// Converts Windows FILETIME (100-ns intervals since 1601-01-01) to Unix epoch seconds.
#[inline]
pub fn filetime_to_unix(ft: u64) -> i64 {
    const WINDOWS_EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    if ft >= WINDOWS_EPOCH_DIFF_100NS {
        ((ft - WINDOWS_EPOCH_DIFF_100NS) / 10_000_000) as i64
    } else {
        0
    }
}

/// Parses human size filter strings such as "100MB", "1.5gb", "500k", "1048576".
pub fn parse_size_filter(input: &str) -> Option<u64> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let (num_str, mult): (&str, f64) = if let Some(v) = s.strip_suffix("tb") {
        (v, 1024.0 * 1024.0 * 1024.0 * 1024.0)
    } else if let Some(v) = s.strip_suffix('t') {
        (v, 1024.0 * 1024.0 * 1024.0 * 1024.0)
    } else if let Some(v) = s.strip_suffix("gb") {
        (v, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(v) = s.strip_suffix('g') {
        (v, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(v) = s.strip_suffix("mb") {
        (v, 1024.0 * 1024.0)
    } else if let Some(v) = s.strip_suffix('m') {
        (v, 1024.0 * 1024.0)
    } else if let Some(v) = s.strip_suffix("kb") {
        (v, 1024.0)
    } else if let Some(v) = s.strip_suffix('k') {
        (v, 1024.0)
    } else if let Some(v) = s.strip_suffix('b') {
        (v, 1.0)
    } else {
        (s.as_str(), 1.0)
    };
    let val: f64 = num_str.trim().parse().ok()?;
    if val.is_sign_negative() || !val.is_finite() {
        return None;
    }
    Some((val * mult) as u64)
}
