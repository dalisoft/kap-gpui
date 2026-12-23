//! Pure text formatting shared by the windows.

/// `m:ss`, or `hh:m:ss`-style with hours, matching Kap 3.
pub fn time(seconds: f64) -> String {
    let total = if seconds.is_finite() {
        seconds.max(0.) as u64
    } else {
        0
    };
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// `m:ss.cc`, for trimming where whole seconds are too coarse.
pub fn precise_time(seconds: f64) -> String {
    let seconds = if seconds.is_finite() {
        seconds.max(0.)
    } else {
        0.
    };
    let centis = (seconds * 100.).round() as u64;
    format!("{}.{:02}", time((centis / 100) as f64), centis % 100)
}

/// Decimal units with at most three significant digits, like `pretty-bytes`.
pub fn bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    // 999.5 would print as "1000".
    while value >= 999.5 && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    let digits = match value {
        _ if unit == 0 => 0,
        v if v < 9.995 => 2,
        v if v < 99.95 => 1,
        _ => 0,
    };
    let number = format!("{value:.digits$}");
    let number = if number.contains('.') {
        number.trim_end_matches('0').trim_end_matches('.')
    } else {
        &number
    };
    format!("{number} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(time(0.), "0:00");
        assert_eq!(time(65.9), "1:05");
        assert_eq!(time(3725.), "1:02:05");
        assert_eq!(time(f64::NAN), "0:00");
        assert_eq!(time(-3.), "0:00");
        assert_eq!(precise_time(1.239), "0:01.24");
        assert_eq!(precise_time(59.999), "1:00.00");
    }

    #[test]
    fn sizes() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1000), "1 kB");
        assert_eq!(bytes(1337), "1.34 kB");
        assert_eq!(bytes(45_600_000), "45.6 MB");
        assert_eq!(bytes(999_600), "1 MB");
        assert_eq!(bytes(100_000), "100 kB");
    }
}
