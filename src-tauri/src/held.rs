// When a meeting took place. A recording knows; for an imported file it is a guess, which the user can correct.
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use std::fs::Metadata;

/// Runs of digits, each with the text before it.
fn numbers(s: &str) -> Vec<(String, String)> {
    let (mut out, mut gap, mut run) = (Vec::new(), String::new(), String::new());
    for c in s.chars().chain([' ']) {
        if c.is_ascii_digit() {
            run.push(c);
        } else {
            if !run.is_empty() {
                out.push((std::mem::take(&mut gap), std::mem::take(&mut run)));
            }
            gap.push(c);
        }
    }
    out
}

/// A date in a file name, and the time that follows it: "20261225_1030", "2026-12-25 10.30.05", "2026年12月25日".
fn in_name(name: &str) -> Option<(NaiveDate, Option<NaiveDateTime>)> {
    let n = numbers(name);
    let int = |s: &str| s.parse::<u32>().ok();
    for i in 0..n.len() {
        // One string of digits for the date, and what may be the time after it.
        let short = |k: usize| {
            n.get(k)
                .filter(|x| x.1.len() <= 2 && x.0.chars().count() == 1)
        };
        let (day, rest, next) = match n[i].1.len() {
            8 | 12 | 14 => (n[i].1[..8].to_string(), n[i].1[8..].to_string(), i + 1),
            4 => match (short(i + 1), short(i + 2)) {
                (Some(m), Some(d)) => (
                    format!("{}{:0>2}{:0>2}", n[i].1, m.1, d.1),
                    String::new(),
                    i + 3,
                ),
                _ => continue,
            },
            _ => continue,
        };
        let date = NaiveDate::parse_from_str(&day, "%Y%m%d").ok();
        let Some(date) = date.filter(|_| day.starts_with("20")) else {
            continue;
        };
        let near = |k: usize| n.get(k).filter(|x| x.0.chars().count() <= 4);
        let time = if !rest.is_empty() {
            rest
        } else {
            match near(next).map(|x| x.1.as_str()) {
                Some(t) if t.len() == 4 || t.len() == 6 => t.to_string(),
                Some(h) if h.len() <= 2 => match short(next + 1) {
                    Some(m) if m.1.len() == 2 => {
                        let s = short(next + 2).filter(|s| s.1.len() == 2);
                        format!("{h:0>2}{}{}", m.1, s.map_or("", |s| &s.1))
                    }
                    _ => String::new(),
                },
                _ => String::new(),
            }
        };
        let part = |k: usize| time.get(k..k + 2).and_then(int);
        let at = part(0)
            .zip(part(2))
            .and_then(|(h, m)| date.and_hms_opt(h, m, part(4).unwrap_or(0)));
        return Some((date, at));
    }
    None
}

/// From the name of the file if it has a date, else from the older of the two times the system keeps:
/// copying a file renews one of them.
fn guess(name: &str, file: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
    let past = |t: &DateTime<Utc>| *t <= now;
    let file = file.filter(past);
    let named = in_name(name).and_then(|(date, at)| match at {
        // Zoom names its files in UTC.
        Some(at) if name.starts_with("GMT") => Some(at.and_utc()),
        Some(at) => Local
            .from_local_datetime(&at)
            .earliest()
            .map(|t| t.to_utc()),
        None => match file {
            Some(f) if f.with_timezone(&Local).date_naive() == date => Some(f),
            _ => {
                let start = Local.from_local_datetime(&date.and_hms_opt(0, 0, 0)?);
                start.earliest().map(|t| t.to_utc())
            }
        },
    });
    named.filter(past).or(file).unwrap_or(now)
}

pub fn of_file(name: &str, file: Option<Metadata>) -> DateTime<Utc> {
    let times = file.map(|m| [m.created().ok(), m.modified().ok()]);
    let oldest = times.into_iter().flatten().flatten().min();
    guess(name, oldest.map(DateTime::from), Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_when_an_imported_meeting_took_place() {
        let local = |s: &str| {
            let t = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap();
            Local.from_local_datetime(&t).unwrap().to_utc()
        };
        let (file, now) = (local("2026-12-25 15:00:00"), local("2026-12-28 09:00:00"));
        for (name, want) in [
            ("定例_20261224_1030", "2026-12-24 10:30:00"),
            ("20261224103005", "2026-12-24 10:30:05"),
            ("2026-12-24 10.30.05", "2026-12-24 10:30:05"),
            ("録音 2026-12-24 at 9.05.10", "2026-12-24 09:05:10"),
            ("2026年12月24日 定例", "2026-12-24 00:00:00"),
            ("20261225 定例 3", "2026-12-25 15:00:00"),
            ("定例", "2026-12-25 15:00:00"),
            ("品番 12345678", "2026-12-25 15:00:00"),
            ("20261399", "2026-12-25 15:00:00"),
            ("20291224_1030", "2026-12-25 15:00:00"),
            ("20261224_9999", "2026-12-24 00:00:00"),
        ] {
            assert_eq!(guess(name, Some(file), now), local(want), "{name}");
        }
        assert_eq!(
            guess("GMT20261224-010203_Recording", Some(file), now).to_rfc3339(),
            "2026-12-24T01:02:03+00:00"
        );
        assert_eq!(guess("定例", None, now), now);
    }
}
