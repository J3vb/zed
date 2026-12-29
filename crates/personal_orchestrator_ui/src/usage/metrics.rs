use chrono::{DateTime, Datelike, Days, Local, TimeZone};
use personal_network::coordinator::{Limit, Totals, View};
use personal_quota::UNAVAILABLE;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Period {
    Today,
    Week,
    Month,
    LastThirty,
    All,
}

pub(super) const PERIODS: [(Period, &str); 5] = [
    (Period::Today, "Today"),
    (Period::Week, "This week"),
    (Period::Month, "This month"),
    (Period::LastThirty, "Last 30 days"),
    (Period::All, "All time"),
];

impl Period {
    pub(super) fn view(self, now: DateTime<Local>) -> View {
        let days = match self {
            Self::Today => 0,
            Self::Week => now.weekday().num_days_from_monday(),
            Self::Month => now.day0(),
            Self::LastThirty => 29,
            Self::All => {
                return View::Usage {
                    from: 0,
                    until: i64::MAX as u64,
                };
            }
        };
        let start = now.date_naive() - Days::new(days.into());
        // A clock change can skip midnight. Use the first valid time on that day.
        let from = (0..24)
            .find_map(|hour| {
                let time = start.and_hms_opt(hour, 0, 0)?;
                Local.from_local_datetime(&time).earliest()
            })
            .map_or(0, |time| time.timestamp().max(0) as u64);
        View::Usage {
            from,
            until: now.timestamp().max(0) as u64 + 1,
        }
    }
}

pub(super) fn percent(limit: Limit) -> Option<f64> {
    if limit
        .resets_at
        .is_some_and(|reset| reset <= Local::now().timestamp())
    {
        return None;
    }
    limit.percent.filter(|value| (0.0..=100.0).contains(value))
}

pub(crate) fn remaining(limit: Limit) -> String {
    percent(limit)
        .map(|value| {
            if value > 0. && value < 1. {
                "Less than 1% left".to_owned()
            } else if value > 99. && value < 100. {
                "Over 99% left".to_owned()
            } else {
                format!("{value:.0}% left")
            }
        })
        .unwrap_or_else(|| UNAVAILABLE.to_owned())
}

pub(super) fn tokens(totals: Totals) -> String {
    if totals.missing != 0 || totals.calls == 0 {
        return UNAVAILABLE.to_owned();
    }
    let value = u128::from(totals.input)
        + u128::from(totals.output)
        + u128::from(totals.cache_read)
        + u128::from(totals.cache_write);
    let digits = value.to_string();
    let mut result = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(',')
        }
        result.push(digit);
    }
    result
}

pub(super) fn estimate(microdollars: Option<u128>) -> String {
    match microdollars {
        None => UNAVAILABLE.into(),
        Some(1..=4_999) => "Under $0.01".to_owned(),
        Some(value) => {
            let cents = value.saturating_add(5_000) / 10_000;
            format!("About ${}.{:02}", cents / 100, cents % 100)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_expired_limits_and_incomplete_totals_are_never_estimated() {
        let mut limit = Limit {
            percent: Some(38.0),
            resets_at: None,
        };
        assert_eq!(remaining(limit), "38% left");
        limit.percent = Some(0.25);
        assert_eq!(remaining(limit), "Less than 1% left");
        limit.percent = Some(99.9);
        assert_eq!(remaining(limit), "Over 99% left");
        limit.percent = Some(38.0);
        for invalid in [None, Some(-1.), Some(101.), Some(f64::NAN)] {
            limit.percent = invalid;
            assert_eq!(remaining(limit), UNAVAILABLE);
        }
        limit.percent = Some(70.);
        limit.resets_at = Some(1);
        assert_eq!(remaining(limit), UNAVAILABLE);
        let mut totals = Totals {
            calls: 1,
            input: 1_000_000,
            output: 200,
            cache_read: 30,
            cache_write: 4,
            ..Default::default()
        };
        assert_eq!(tokens(totals), "1,000,234");
        totals.missing = 1;
        assert_eq!(tokens(totals), UNAVAILABLE);
        assert_eq!(estimate(None), UNAVAILABLE);
        assert_eq!(estimate(Some(45_996_000)), "About $46.00");
    }

    #[test]
    fn periods_begin_at_local_midnight_with_monday_as_week_start() {
        let now = Local
            .with_ymd_and_hms(2026, 12, 30, 17, 45, 2)
            .single()
            .expect("Local time");
        for (period, day) in [
            (Period::Today, 30),
            (Period::Week, 28),
            (Period::Month, 1),
            (Period::LastThirty, 1),
        ] {
            let start = Local
                .with_ymd_and_hms(2026, 12, day, 0, 0, 0)
                .single()
                .expect("Local midnight");
            assert_eq!(
                period.view(now),
                View::Usage {
                    from: start.timestamp() as u64,
                    until: now.timestamp() as u64 + 1
                }
            );
        }
    }
}
