//! Clock with strftime formats (`{:%a %d.%b.%y %H:%M}`) and a month
//! calendar (`{calendar}`) for the tooltip.

use std::fmt::Write;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate};

use super::{Actions, Common, Item, Module, Shared};
use crate::markup::format;

pub struct Clock {
    c: Common,
    next: Instant,
    /// The rendered text and tooltip, to tell whether they changed.
    last: String,
}

impl Clock {
    pub fn new(c: Common) -> Self {
        Clock { c, next: Instant::now(), last: String::new() }
    }

    fn seconds(&self) -> bool {
        let f = format!("{}{:?}", self.c.format("", ""), self.c.cfg.tooltip);
        ["%S", "%T", "%r", "%X", "%s", "%c"].iter().any(|s| f.contains(s))
    }

    fn render(&self) -> (String, Option<String>) {
        let now = Local::now();
        let strftime = |spec: &str| {
            let mut s = String::new();
            // An invalid format shows as it is instead of panicking.
            if write!(s, "{}", now.format(spec)).is_err() {
                return spec.to_owned();
            }
            s
        };
        let monday = self.c.cfg.first_weekday.as_deref() == Some("monday");
        let today = self.c.cfg.today_format.as_deref().unwrap_or("<b><u>{}</u></b>");
        let fill = |f: &str| {
            format(f, |k, spec| match k {
                "" => Some(strftime(if spec.is_empty() { "%H:%M" } else { spec })),
                "calendar" => Some(calendar(now.date_naive(), monday, today)),
                _ => None,
            })
        };
        let text = fill(self.c.format("", "{:%H:%M}"));
        let tooltip = self.c.tooltip(None, fill);
        (text, tooltip)
    }
}

/// A month as a text grid: weekday header, then weeks; `today` is markup
/// around today's (padded) day number.
pub fn calendar(date: NaiveDate, monday_first: bool, today: &str) -> String {
    let names = if monday_first { ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] } else { ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"] };
    let first = date.with_day(1).unwrap();
    let offset = if monday_first { first.weekday().num_days_from_monday() } else { first.weekday().num_days_from_sunday() } as usize;
    let next_month = if date.month() == 12 {
        NaiveDate::from_ymd_opt(date.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(date.year(), date.month() + 1, 1)
    }
    .unwrap();
    let days = (next_month - first).num_days() as usize;
    let mut out = names.join(" ");
    let mut col = 0;
    out.push('\n');
    for _ in 0..offset {
        out.push_str("   ");
        col += 1;
    }
    for d in 1..=days {
        let cell = format!("{d:>2}");
        if d == date.day() as usize {
            out.push_str(&format(today, |k, _| k.is_empty().then(|| cell.clone())));
        } else {
            out.push_str(&cell);
        }
        col += 1;
        if col == 7 && d < days {
            out.push('\n');
            col = 0;
        } else if d < days {
            out.push(' ');
        }
    }
    out
}

impl Module for Clock {
    fn deadline(&self) -> Option<Instant> {
        Some(self.next)
    }

    fn tick(&mut self, now: Instant) -> bool {
        // Wake at the next full second or minute.
        let t = Local::now();
        let ms_into = if self.seconds() {
            t.timestamp_subsec_millis() as u64
        } else {
            t.second() as u64 * 1000 + t.timestamp_subsec_millis() as u64
        };
        let period = if self.seconds() { 1000 } else { 60_000 };
        let wait = self.c.cfg.interval.map(|s| (s * 1000.0) as u64).unwrap_or(period - ms_into % period);
        self.next = now + Duration::from_millis(wait.max(50) + 5);
        let (text, tip) = self.render();
        let key = format!("{text}\u{0}{tip:?}");
        let changed = key != self.last;
        self.last = key;
        changed
    }

    fn items(&self, _: &Shared) -> Vec<Item> {
        let (text, tooltip) = self.render();
        vec![self.c.item(&text, &["normal"], tooltip, Actions::default())]
    }
}

use chrono::Timelike;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_grid() {
        // November 2026 starts on a Sunday.
        let d = NaiveDate::from_ymd_opt(2026, 11, 27).unwrap();
        let cal = calendar(d, false, "[{}]");
        let lines: Vec<&str> = cal.lines().collect();
        assert_eq!(lines[0], "Su Mo Tu We Th Fr Sa");
        assert_eq!(lines[1], " 1  2  3  4  5  6  7");
        assert!(lines[4].contains("[27]"));
        let m = calendar(d, true, "{}");
        assert!(m.lines().nth(1).unwrap().starts_with("                   1"));
    }
}
