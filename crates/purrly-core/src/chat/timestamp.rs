//! The time shown before each message.

/// A selectable format for the timestamp shown before each message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimestampFormat {
    /// No timestamp is shown.
    Disabled,
    /// 24-hour clock, zero-padded: `09:05` (the default).
    #[default]
    HhMm,
    /// 24-hour clock, no leading zero: `9:05`.
    HMm,
    /// 24-hour clock with seconds, zero-padded: `09:05:07`.
    HhMmSs,
    /// 24-hour clock with seconds, no leading zero: `9:05:07`.
    HMmSs,
    /// 12-hour clock, zero-padded: `09:05 AM`.
    HhMmAmpm,
    /// 12-hour clock, no leading zero: `9:05 AM`.
    HMmAmpm,
    /// 12-hour clock with seconds, zero-padded: `09:05:07 AM`.
    HhMmSsAmpm,
    /// 12-hour clock with seconds, no leading zero: `9:05:07 AM`.
    HMmSsAmpm,
}

impl TimestampFormat {
    pub const ALL: [TimestampFormat; 9] = [
        TimestampFormat::Disabled,
        TimestampFormat::HhMm,
        TimestampFormat::HMm,
        TimestampFormat::HhMmSs,
        TimestampFormat::HMmSs,
        TimestampFormat::HhMmAmpm,
        TimestampFormat::HMmAmpm,
        TimestampFormat::HhMmSsAmpm,
        TimestampFormat::HMmSsAmpm,
    ];

    /// The label shown in the settings dropdown (also an example of the
    /// output, where a clock is involved).
    pub fn label(self) -> &'static str {
        match self {
            TimestampFormat::Disabled => "Disabled",
            TimestampFormat::HhMm => "HH:MM",
            TimestampFormat::HMm => "H:MM",
            TimestampFormat::HhMmSs => "HH:MM:SS",
            TimestampFormat::HMmSs => "H:MM:SS",
            TimestampFormat::HhMmAmpm => "HH:MM AM/PM",
            TimestampFormat::HMmAmpm => "H:MM AM/PM",
            TimestampFormat::HhMmSsAmpm => "HH:MM:SS AM/PM",
            TimestampFormat::HMmSsAmpm => "H:MM:SS AM/PM",
        }
    }

    /// The setting value of this format.
    pub fn key(self) -> &'static str {
        match self {
            TimestampFormat::Disabled => "off",
            TimestampFormat::HhMm => "hh_mm",
            TimestampFormat::HMm => "h_mm",
            TimestampFormat::HhMmSs => "hh_mm_ss",
            TimestampFormat::HMmSs => "h_mm_ss",
            TimestampFormat::HhMmAmpm => "hh_mm_ampm",
            TimestampFormat::HMmAmpm => "h_mm_ampm",
            TimestampFormat::HhMmSsAmpm => "hh_mm_ss_ampm",
            TimestampFormat::HMmSsAmpm => "h_mm_ss_ampm",
        }
    }

    /// Parses a setting value; unknown values fall back to the default.
    pub fn from_key(key: &str) -> TimestampFormat {
        Self::ALL
            .into_iter()
            .find(|f| f.key() == key)
            .unwrap_or_default()
    }

    /// The strftime pattern for this format (`None` when disabled).
    pub fn pattern(self) -> Option<&'static str> {
        match self {
            TimestampFormat::Disabled => None,
            TimestampFormat::HhMm => Some("%H:%M"),
            TimestampFormat::HMm => Some("%-H:%M"),
            TimestampFormat::HhMmSs => Some("%H:%M:%S"),
            TimestampFormat::HMmSs => Some("%-H:%M:%S"),
            TimestampFormat::HhMmAmpm => Some("%I:%M %p"),
            TimestampFormat::HMmAmpm => Some("%-I:%M %p"),
            TimestampFormat::HhMmSsAmpm => Some("%I:%M:%S %p"),
            TimestampFormat::HMmSsAmpm => Some("%-I:%M:%S %p"),
        }
    }
}

/// Local wall-clock time of a unix-millisecond timestamp formatted with the
/// strftime `pattern` (empty string when the timestamp is unknown or the
/// pattern is invalid).
pub fn format_time(ts_ms: u64, pattern: &str) -> String {
    if ts_ms == 0 {
        return String::new();
    }
    let secs = (ts_ms / 1000) as i64;
    let Ok(ts) = jiff::Timestamp::from_second(secs) else {
        return String::new();
    };
    let zoned = ts.to_zoned_datetime(jiff::tz::TimeZone::system());
    jiff::fmt::strtime::format(pattern, &zoned).unwrap_or_default()
}

/// Local wall-clock time of a unix-millisecond timestamp in the given
/// format (empty string when unknown or disabled).
pub fn format_time_with(ts_ms: u64, format: TimestampFormat) -> String {
    match format.pattern() {
        Some(pattern) => format_time(ts_ms, pattern),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{TimestampFormat, format_time, format_time_with};

    #[test]
    fn format_time_is_hh_mm_with_leading_zeros() {
        assert_eq!(format_time(0, "%H:%M"), "");
        let s = format_time(1_700_000_000_000, "%H:%M");
        assert_eq!(s.len(), 5);
        assert_eq!(&s[2..3], ":");
        assert!(s[..2].chars().all(|c| c.is_ascii_digit()));
        assert!(s[3..].chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn timestamp_format_shapes() {
        // A timestamp at a known local wall-clock time is hard to pin down
        // across zones; instead check the shape produced by each pattern.
        let ts = 1_700_000_000_000;
        let hh_mm = format_time(ts, "%H:%M");
        assert_eq!(hh_mm.len(), 5);
        // Seconds appended for the `:ss` variants.
        let ss = format_time(ts, "%H:%M:%S");
        assert_eq!(ss.len(), 8);
        assert!(ss.starts_with(&hh_mm));
        // 12-hour variants end in AM or PM and have the same minutes.
        let ampm = format_time(ts, "%I:%M %p");
        assert!(ampm.ends_with(" AM") || ampm.ends_with(" PM"));
        assert_eq!(&ampm[3..5], &hh_mm[3..5]);
        // No-leading-zero variants drop the first digit when the hour is
        // single-digit; otherwise they match the padded ones.
        let h_mm = format_time(ts, "%-H:%M");
        assert!(h_mm == hh_mm || h_mm.len() == hh_mm.len() - 1);
        let h_ampm = format_time(ts, "%-I:%M %p");
        assert!(h_ampm == ampm || h_ampm.len() == ampm.len() - 1);
    }

    #[test]
    fn disabled_format_outputs_nothing() {
        assert!(format_time_with(1_700_000_000_000, TimestampFormat::Disabled).is_empty());
        assert!(format_time_with(0, TimestampFormat::HhMm).is_empty());
        assert!(!format_time_with(1_700_000_000_000, TimestampFormat::HhMm).is_empty());
    }

    #[test]
    fn format_keys_round_trip() {
        for f in TimestampFormat::ALL {
            assert_eq!(TimestampFormat::from_key(f.key()), f);
        }
        assert_eq!(TimestampFormat::from_key("bogus"), TimestampFormat::HhMm);
        assert_eq!(TimestampFormat::from_key("off"), TimestampFormat::Disabled);
    }
}
