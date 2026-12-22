//! A calendar day in UTC, enough to date a model and to switch a price.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Day {
    year: i32,
    month: u8,
    day: u8,
}

/// 9999-12-31T23:59:59Z. A larger number is a timestamp in the wrong unit.
const LAST_SECOND: i64 = 253_402_300_799;

impl Day {
    /// `None` for the epoch and before, which vendors use for "unknown", and past the year 9999.
    pub fn from_unix_seconds(seconds: i64) -> Option<Day> {
        if seconds <= 0 || seconds > LAST_SECOND {
            return None;
        }
        // Howard Hinnant's civil_from_days, for days after the epoch.
        let z = seconds / 86_400 + 719_468;
        let era = z / 146_097;
        let doe = z % 146_097;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        Some(Day {
            year: year as i32,
            month: month as u8,
            day: day as u8,
        })
    }

    /// # Panics
    /// When the clock is set to 1970 or earlier, or past the year 9999.
    pub fn of(time: SystemTime) -> Day {
        time.duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|since| Day::from_unix_seconds(since.as_secs() as i64))
            .expect("the clock is outside the years 1970 to 9999")
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl FromStr for Day {
    type Err = String;

    /// Reads `YYYY-MM-DD`, alone or at the front of an ISO timestamp.
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let wrong = || format!("not a date: {raw:?}");
        let date = raw.get(..10).ok_or_else(wrong)?;
        if raw.len() > 10 && !raw[10..].starts_with('T') {
            return Err(wrong());
        }
        let mut parts = date.split('-');
        let mut next = |width: usize| {
            parts
                .next()
                .filter(|part| part.len() == width && part.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|part| part.parse::<i32>().ok())
        };
        match (next(4), next(2), next(2)) {
            (Some(year), Some(month @ 1..=12), Some(day @ 1..=31)) => Ok(Day {
                year,
                month: month as u8,
                day: day as u8,
            }),
            _ => Err(wrong()),
        }
    }
}

impl TryFrom<String> for Day {
    type Error = String;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        raw.parse()
    }
}

impl From<Day> for String {
    fn from(day: Day) -> String {
        day.to_string()
    }
}
