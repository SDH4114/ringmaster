//! When a schedule runs: `daily 09:00`, `weekdays 18:30`, `mon,thu 10:00`,
//! `hourly :15` or five cron fields. Times are the computer's own.

/// Days looked through for the next time: `0 9 29 2 *` comes every 4 years,
/// once in 8.
const FAR: i64 = 366 * 8 + 1;
const DAY: i64 = 24 * 3600;
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// The computer's clock, or one without summer time for tests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zone {
    Local,
    #[cfg(test)]
    Utc,
}

/// Sets of minutes, hours... as bits.
#[derive(Clone, Debug, PartialEq)]
pub struct When {
    minutes: u64,
    hours: u64,
    /// 1–31 and 1–12.
    dates: u64,
    months: u64,
    /// 0 = Sunday.
    days: u64,
    /// Both the date and the day of the week are limited: cron takes a day
    /// that fits either.
    either: bool,
    /// The five fields as they were typed, if that's how it was said.
    cron: Option<String>,
}

fn bits(from: u32, to: u32) -> u64 {
    (from..=to).fold(0, |b, n| b | 1 << n)
}

fn clock(text: &str) -> Result<(u32, u32), String> {
    let bad = || format!("{text}: a time is like 09:00");
    let (h, m) = text.split_once(':').ok_or_else(bad)?;
    if m.len() != 2 || h.len() > 2 {
        return Err(bad());
    }
    let (h, m) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
    if h > 23 || m > 59 {
        return Err(bad());
    }
    Ok((h, m))
}

/// `mon`, `Monday`; its number.
fn day(text: &str) -> Option<u32> {
    let text = text.to_lowercase();
    let full = [
        "sunday",
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
    ];
    let is = |d: &usize| text.len() >= 3 && full[*d].starts_with(&text);
    (0..7).find(is).map(|d| d as u32)
}

/// A field of cron: `*`, `*/15`, `1-5`, `mon,thu`, `9-17/2`.
fn field(text: &str, from: u32, to: u32, names: &[&str]) -> Result<u64, String> {
    let bad = || format!("{text}: not a cron field ({from}–{to})");
    let one = |t: &str| -> Result<u32, String> {
        let t = t.to_lowercase();
        let named = names.iter().position(|n| **n == t);
        let n = match named {
            // Months count from 1.
            Some(i) => i as u32 + u32::from(names.len() == 12),
            None => t.parse().map_err(|_| bad())?,
        };
        (from..=to).contains(&n).then_some(n).ok_or_else(bad)
    };
    let mut out = 0;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|s| *s > 0).ok_or_else(bad)?),
            None => (part, 1),
        };
        let (a, b) = match range.split_once('-') {
            _ if range == "*" => (from, to),
            Some((a, b)) => (one(a)?, one(b)?),
            None if part.contains('/') => (one(range)?, to),
            None => (one(range)?, one(range)?),
        };
        if a > b {
            return Err(bad());
        }
        out |= (a..=b)
            .step_by(step as usize)
            .fold(0, |bits, n| bits | 1u64 << n);
    }
    Ok(out)
}

impl When {
    pub fn parse(text: &str) -> Result<When, String> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let on = |days: u64, (h, m): (u32, u32)| When {
            minutes: 1 << m,
            hours: 1 << h,
            dates: bits(1, 31),
            months: bits(1, 12),
            days,
            either: false,
            cron: None,
        };
        let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
        let lower: Vec<&str> = lower.iter().map(String::as_str).collect();
        match lower[..] {
            [] => Err("When? Like: weekdays 09:00".into()),
            ["hourly"] => Ok(When {
                hours: bits(0, 23),
                ..on(bits(0, 6), (0, 0))
            }),
            ["hourly", at] => {
                let (_, m) = clock(&format!("0{at}"))?;
                Ok(When {
                    hours: bits(0, 23),
                    ..on(bits(0, 6), (0, m))
                })
            }
            ["daily", at] => Ok(on(bits(0, 6), clock(at)?)),
            ["weekdays", at] => Ok(on(bits(1, 5), clock(at)?)),
            ["weekly", at] => Ok(on(1 << 1, clock(at)?)),
            ["daily" | "weekdays" | "weekly"] => Err(format!("{text}: at what time? Like 09:00")),
            ["weekly", days, at] | [days, at] => {
                let mut set = 0;
                for d in days.split(',') {
                    let d = day(d).ok_or_else(|| {
                        format!("{text}: like `weekdays 09:00`, `mon,thu 18:30`, `hourly :15`")
                    })?;
                    set |= 1 << d;
                }
                Ok(on(set, clock(at)?))
            }
            [minutes, hours, dates, months, days] => {
                // 7 is Sunday too.
                let days = field(days, 0, 7, &DAYS)?;
                let days = (days | days >> 7) & bits(0, 6);
                let dates = field(dates, 1, 31, &[])?;
                Ok(When {
                    minutes: field(minutes, 0, 59, &[])?,
                    hours: field(hours, 0, 23, &[])?,
                    months: field(months, 1, 12, &MONTHS)?,
                    either: dates != bits(1, 31) && days != bits(0, 6),
                    dates,
                    days,
                    cron: Some(words.join(" ")),
                })
            }
            _ => Err(format!(
                "{text}: like `weekdays 09:00`, or the five fields of cron"
            )),
        }
    }

    /// For people: "Weekdays at 09:00".
    pub fn words(&self) -> String {
        if let Some(c) = &self.cron {
            return c.clone();
        }
        let m = self.minutes.trailing_zeros();
        if self.hours == bits(0, 23) {
            return match m {
                0 => "Every hour".into(),
                m => format!("Every hour at :{m:02}"),
            };
        }
        let days = match self.days {
            d if d == bits(0, 6) => "Every day".to_string(),
            d if d == bits(1, 5) => "Weekdays".to_string(),
            d => {
                // From Monday on.
                let all = (1..=7).map(|i| i % 7).filter(|i| d & 1 << i != 0);
                let name = |i: usize| DAYS[i][..1].to_uppercase() + &DAYS[i][1..];
                all.map(name).collect::<Vec<_>>().join(", ")
            }
        };
        format!("{days} at {:02}:{m:02}", self.hours.trailing_zeros())
    }

    fn fits(&self, d: &libc::tm) -> bool {
        let date = self.dates & 1 << d.tm_mday != 0;
        let day = self.days & 1 << d.tm_wday != 0;
        let both = match self.either {
            true => date || day,
            false => date && day,
        };
        both && self.months & 1 << (d.tm_mon + 1) != 0
    }

    /// Its times on a day (days since 1970), in order.
    fn times(&self, day: i64, zone: Zone) -> Vec<i64> {
        let date = utc(day * DAY);
        if !self.fits(&date) {
            return Vec::new();
        }
        let hours = (0..24).filter(|h| self.hours & 1 << h != 0);
        let all = hours.flat_map(|h| {
            let minutes = (0..60).filter(|m| self.minutes & 1 << m != 0);
            minutes.map(move |m| (h, m))
        });
        let mut out: Vec<i64> = all.map(|(h, m)| zone.at(&date, h, m)).collect();
        // Summer time: an hour that isn't there falls on the next one.
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The first time after `t`.
    pub fn next(&self, t: i64, zone: Zone) -> Option<i64> {
        let today = zone.day(t);
        (today..today + FAR).find_map(|d| self.times(d, zone).into_iter().find(|x| *x > t))
    }

    /// The last time after `since`, up to `t`.
    pub fn last(&self, since: i64, t: i64, zone: Zone) -> Option<i64> {
        let (from, today) = (zone.day(since), zone.day(t));
        let days = (from.max(today - FAR)..=today).rev();
        let found = |d: i64| self.times(d, zone).into_iter().rev().find(|x| *x <= t);
        days.into_iter().find_map(found).filter(|x| *x > since)
    }
}

/// A moment of the calendar without a time zone.
fn utc(t: i64) -> libc::tm {
    // SAFETY: a plain struct that gmtime_r fills in; zeros are valid.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&(t as libc::time_t), &mut tm);
        tm
    }
}

impl Zone {
    fn parts(self, t: i64) -> libc::tm {
        let mut tm = utc(t);
        if self == Zone::Local {
            // SAFETY: fills in the struct it is given.
            unsafe { libc::localtime_r(&(t as libc::time_t), &mut tm) };
        }
        tm
    }

    /// The day `t` is on here, counted from 1970.
    pub fn day(self, t: i64) -> i64 {
        let mut tm = self.parts(t);
        (tm.tm_hour, tm.tm_min, tm.tm_sec) = (0, 0, 0);
        // SAFETY: timegm reads the struct and puts it in order.
        unsafe { libc::timegm(&mut tm) as i64 / DAY }
    }

    fn at(self, date: &libc::tm, hour: i32, minute: i32) -> i64 {
        let mut tm = *date;
        (tm.tm_hour, tm.tm_min, tm.tm_sec) = (hour, minute, 0);
        // The system knows whether it is summer time.
        tm.tm_isdst = -1;
        // SAFETY: both read the struct and put it in order.
        match self {
            Zone::Local => unsafe { libc::mktime(&mut tm) as i64 },
            #[cfg(test)]
            Zone::Utc => unsafe { libc::timegm(&mut tm) as i64 },
        }
    }
}

/// "today 09:00", "Mon 09:00", "21 Dec 09:00".
pub fn moment(t: i64, now: i64, zone: Zone) -> String {
    let tm = zone.parts(t);
    let away = zone.day(t) - zone.day(now);
    let up = |s: &str| s[..1].to_uppercase() + &s[1..];
    let day = match away {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        -6..=6 => up(DAYS[tm.tm_wday as usize]),
        _ => format!("{} {}", tm.tm_mday, up(MONTHS[tm.tm_mon as usize])),
    };
    format!("{day} {:02}:{:02}", tm.tm_hour, tm.tm_min)
}

/// "35 s", "4 min", "1 h 20 min".
pub fn took(seconds: i64) -> String {
    match seconds.max(0) {
        s @ 0..60 => format!("{s} s"),
        s @ 60..3600 => format!("{} min", s / 60),
        s if s % 3600 < 60 => format!("{} h", s / 3600),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-23, a Wednesday, at 12:00.
    const NOON: i64 = 1_798_027_200;
    const HOUR: i64 = 3600;

    fn when(text: &str) -> When {
        When::parse(text).unwrap()
    }

    fn next(text: &str) -> i64 {
        when(text).next(NOON, Zone::Utc).unwrap() - NOON
    }

    #[test]
    fn the_next_time() {
        assert_eq!(next("hourly"), HOUR);
        assert_eq!(next("hourly :15"), 15 * 60);
        assert_eq!(next("daily 12:00"), DAY, "not the time it is now");
        assert_eq!(next("Daily 12:01"), 60);
        assert_eq!(next("weekdays 09:00"), 21 * HOUR);
        assert_eq!(next("weekly 9:00"), 4 * DAY + 21 * HOUR, "Monday");
        assert_eq!(next("weekly sat 12:00"), 3 * DAY);
        assert_eq!(next("mon,Friday 12:00"), 2 * DAY);
        assert_eq!(next("0 18 * * 1-5"), 6 * HOUR);
        assert_eq!(next("*/20 * * * *"), 20 * 60);
        assert_eq!(next("0 9-17/4 * * *"), HOUR);
        assert_eq!(next("0 12 1 jan *"), 9 * DAY);
        assert_eq!(next("0 12 * * 7"), 4 * DAY);
        // Either the date or the day, like cron.
        assert_eq!(next("0 12 25 * sat"), 2 * DAY);
        // 29 February 2028.
        assert_eq!(next("0 12 29 2 *"), 433 * DAY);
        assert_eq!(when("0 0 31 2 *").next(NOON, Zone::Utc), None);
    }

    #[test]
    fn the_last_time_that_was_missed() {
        let last = |text: &str, since: i64| when(text).last(NOON - since, NOON, Zone::Utc);
        assert_eq!(last("daily 09:00", DAY), Some(NOON - 3 * HOUR));
        assert_eq!(last("daily 09:00", 3 * HOUR), None, "that one is known");
        assert_eq!(last("daily 12:00", HOUR), Some(NOON));
        assert_eq!(last("daily 18:00", HOUR), None);
        assert_eq!(
            last("hourly", 10 * DAY),
            Some(NOON),
            "only the last of many"
        );
        assert_eq!(last("weekly 12:00", 9 * DAY), Some(NOON - 2 * DAY));
    }

    #[test]
    fn follows_the_clock_here() {
        // Whatever the zone of this computer: at that time by its clock.
        let w = when("daily 09:30");
        let mut t = NOON;
        for _ in 0..400 {
            let n = w.next(t, Zone::Local).unwrap();
            let shown = crate::tabstatus::strftime("%H:%M", n);
            // Never on the day an hour is left out.
            assert!(shown == "09:30", "{shown}");
            assert!(n > t && n - t <= DAY + HOUR);
            assert_eq!(w.last(t, n, Zone::Local), Some(n));
            t = n;
        }
    }

    #[test]
    fn says_it_in_words() {
        for (text, words) in [
            ("hourly", "Every hour"),
            ("hourly :05", "Every hour at :05"),
            ("daily 9:00", "Every day at 09:00"),
            ("weekdays 18:30", "Weekdays at 18:30"),
            ("weekly 09:00", "Mon at 09:00"),
            ("sun,thu,mon 10:00", "Mon, Thu, Sun at 10:00"),
            ("0  18 * * 1-5", "0 18 * * 1-5"),
        ] {
            assert_eq!(when(text).words(), words);
        }
    }

    #[test]
    fn names_moments() {
        for (away, name) in [
            (0, "today 12:00"),
            (21 * HOUR, "tomorrow 09:00"),
            (-DAY, "yesterday 12:00"),
            (3 * DAY, "Sat 12:00"),
            (-6 * DAY, "Thu 12:00"),
            (9 * DAY, "1 Jan 12:00"),
        ] {
            assert_eq!(moment(NOON + away, NOON, Zone::Utc), name);
        }
        let all = [-5, 59, 61, HOUR, HOUR + 1200].map(took);
        assert_eq!(all, ["0 s", "59 s", "1 min", "1 h", "1 h 20 min"]);
    }

    #[test]
    fn says_what_is_wrong() {
        for text in [
            "",
            "daily",
            "daily 24:00",
            "daily 9",
            "daily 9:5",
            "often 09:00",
            "hourly 15",
            "mon tue 09:00",
            "60 * * * *",
            "*/0 * * * *",
            "5-1 * * * *",
            "* * 0 * *",
            "* * * *",
        ] {
            assert!(When::parse(text).is_err(), "{text}");
        }
    }
}
