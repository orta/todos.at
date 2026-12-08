//! Repeating to-dos (SPEC §7): the dates a rule gives, and which occurrence
//! of a template is due. Pure: [`crate::todos`] writes the instances.
//!
//! A rule is an RFC 5545 RRULE value limited to `FREQ` (daily or longer),
//! `INTERVAL`, `BYDAY`, `BYMONTHDAY`, `BYMONTH`, `BYSETPOS`, `COUNT` and
//! date-form `UNTIL`, with weeks starting on Monday. A rule with anything
//! else, or that RFC 5545 forbids, gives no dates. `tests/vectors.rs` checks
//! the dates against the `rrule` npm package.

use crate::datetime::Timestamp;
use crate::merge::Merged;
use crate::schema::Collection;
use crate::syntax::{days_in_month, parse_local_date, LocalDate};
use crate::value::Value;
use crate::views::SpaceObjects;
use std::collections::BTreeMap;

/// How many periods (days, weeks, months or years) to look through for one
/// date. A rule can match nothing (30 February) or start in the year 0, and
/// rules come from other members, so the search has to end: at 54 years,
/// for a daily rule.
const MAX_PERIODS: i64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    freq: Freq,
    interval: i64,
    /// Weekdays (Monday is 0), each with its ordinal, if any.
    by_day: Vec<(Option<i64>, i64)>,
    by_month_day: Vec<i64>,
    by_month: Vec<i64>,
    by_set_pos: Vec<i64>,
    count: Option<i64>,
    until: Option<LocalDate>,
}

/// Monday is 0.
fn weekday(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

fn date(y: i64, m: i64, d: i64) -> Option<LocalDate> {
    LocalDate::new(u16::try_from(y).ok().filter(|y| *y <= 9999)?, u8::try_from(m).ok()?, u8::try_from(d).ok()?)
}

fn month_len(y: i64, m: i64) -> i64 {
    i64::from(days_in_month(y as u32, m as u32))
}

/// A number within ±`max`, and not 0.
fn signed(s: &str, max: i64) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n: i64 = s.parse().ok()?;
    (n != 0 && n.abs() <= max).then_some(n)
}

fn positive(s: &str) -> Option<i64> {
    let ok = !s.is_empty() && s.len() <= 9 && s.bytes().all(|c| c.is_ascii_digit());
    ok.then(|| s.parse().ok()).flatten().filter(|n| *n > 0)
}

impl Rule {
    pub fn parse(s: &str) -> Option<Rule> {
        let s = s.to_ascii_uppercase();
        let mut parts: BTreeMap<&str, &str> = BTreeMap::new();
        for p in s.split(';') {
            let (k, v) = p.split_once('=')?;
            if !matches!(k, "FREQ" | "INTERVAL" | "BYDAY" | "BYMONTHDAY" | "BYMONTH" | "BYSETPOS" | "COUNT" | "UNTIL") || parts.insert(k, v).is_some() {
                return None;
            }
        }
        let list = |k: &str, read: &dyn Fn(&str) -> Option<i64>| parts.get(k).map_or(Some(Vec::new()), |v| v.split(',').map(read).collect::<Option<Vec<i64>>>());
        let freq = match *parts.get("FREQ")? {
            "DAILY" => Freq::Daily,
            "WEEKLY" => Freq::Weekly,
            "MONTHLY" => Freq::Monthly,
            "YEARLY" => Freq::Yearly,
            _ => return None,
        };
        let by_day = parts.get("BYDAY").map_or(Some(Vec::new()), |v| {
            v.split(',')
                .map(|d| {
                    let (n, day) = d.split_at_checked(d.len().checked_sub(2)?)?;
                    let day = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"].iter().position(|x| *x == day)?;
                    let n = if n.is_empty() { None } else { Some(signed(n, 53)?) };
                    Some((n, day as i64))
                })
                .collect::<Option<Vec<_>>>()
        })?;
        let rule = Rule {
            freq,
            interval: parts.get("INTERVAL").map_or(Some(1), |v| positive(v))?,
            by_day,
            by_month_day: list("BYMONTHDAY", &|v| signed(v, 31))?,
            by_month: list("BYMONTH", &|v| positive(v).filter(|m| *m <= 12))?,
            by_set_pos: list("BYSETPOS", &|v| signed(v, 366))?,
            count: parts.get("COUNT").map(|v| positive(v).ok_or(())).transpose().ok()?,
            until: parts.get("UNTIL").map(|v| parse_until(v).ok_or(())).transpose().ok()?,
        };
        let ordinals = rule.by_day.iter().any(|d| d.0.is_some());
        let no_set = rule.by_day.is_empty() && rule.by_month_day.is_empty() && rule.by_month.is_empty();
        let forbidden = ordinals && matches!(freq, Freq::Daily | Freq::Weekly)
            || freq == Freq::Weekly && !rule.by_month_day.is_empty()
            || rule.count.is_some() && rule.until.is_some()
            || no_set && !rule.by_set_pos.is_empty();
        (!forbidden).then_some(rule)
    }

    /// The days of the period `k` intervals after the anchor's, in order.
    /// `None` past the last year.
    fn period(&self, anchor: LocalDate, k: i64) -> Option<Vec<LocalDate>> {
        let (ay, am, ad) = (i64::from(anchor.year), i64::from(anchor.month), i64::from(anchor.day));
        let start = anchor.days_from_epoch();
        let n = k * self.interval;
        let month_ok = |m: i64| self.by_month.is_empty() || self.by_month.contains(&m);
        let month_day_ok = |d: LocalDate| {
            let (day, len) = (i64::from(d.day), month_len(i64::from(d.year), i64::from(d.month)));
            self.by_month_day.is_empty() || self.by_month_day.iter().any(|w| *w == day || *w == day - len - 1)
        };
        let plain_day_ok = |d: LocalDate| self.by_day.is_empty() || self.by_day.iter().any(|w| w.1 == weekday(d.days_from_epoch()));
        let mut out = Vec::new();
        match self.freq {
            Freq::Daily => {
                let d = LocalDate::from_days(start + n)?;
                if month_ok(i64::from(d.month)) && month_day_ok(d) && plain_day_ok(d) {
                    out.push(d);
                }
            }
            Freq::Weekly => {
                let monday = start - weekday(start) + 7 * n;
                // The first and last weeks of the calendar are cut short.
                LocalDate::from_days(monday).or(LocalDate::from_days(monday + 6))?;
                for i in 0..7 {
                    let wanted = if self.by_day.is_empty() { i == weekday(start) } else { self.by_day.iter().any(|w| w.1 == i) };
                    if let Some(d) = LocalDate::from_days(monday + i).filter(|d| wanted && month_ok(i64::from(d.month))) {
                        out.push(d);
                    }
                }
            }
            Freq::Monthly | Freq::Yearly => {
                let yearly = self.freq == Freq::Yearly;
                let (y, months) = if yearly {
                    (ay + n, 1..=12)
                } else {
                    let m = ay * 12 + am - 1 + n;
                    (m.div_euclid(12), m.rem_euclid(12) + 1..=m.rem_euclid(12) + 1)
                };
                date(y, 1, 1)?;
                let by_anchor = self.by_day.is_empty() && self.by_month_day.is_empty();
                // A yearly ordinal counts through the year, unless the rule
                // names months.
                let in_year = yearly && self.by_month.is_empty();
                for m in months {
                    if !month_ok(m) || yearly && by_anchor && self.by_month.is_empty() && m != am {
                        continue;
                    }
                    let len = month_len(y, m);
                    for d in (1..=len).filter_map(|d| date(y, m, d)) {
                        let nth = |ord: i64| {
                            let (pos, size) = if in_year {
                                let jan = date(y, 1, 1).map_or(0, LocalDate::days_from_epoch);
                                let days = (1..=12).map(|m| month_len(y, m)).sum();
                                (d.days_from_epoch() - jan + 1, days)
                            } else {
                                (i64::from(d.day), len)
                            };
                            if ord > 0 { (pos - 1) / 7 + 1 == ord } else { (size - pos) / 7 + 1 == -ord }
                        };
                        let day_ok = self.by_day.is_empty()
                            || self.by_day.iter().any(|(ord, w)| *w == weekday(d.days_from_epoch()) && ord.is_none_or(nth));
                        if if by_anchor { i64::from(d.day) == ad } else { day_ok && month_day_ok(d) } {
                            out.push(d);
                        }
                    }
                }
            }
        }
        if !self.by_set_pos.is_empty() {
            let len = out.len() as i64;
            let keep = |i: i64| self.by_set_pos.iter().any(|p| *p == i + 1 || *p == i - len);
            out = out.into_iter().enumerate().filter(|(i, _)| keep(*i as i64)).map(|(_, d)| d).collect();
        }
        Some(out)
    }

    /// Which period `d` falls in, rounded down.
    fn period_of(&self, anchor: LocalDate, d: LocalDate) -> i64 {
        let (a, b) = (anchor.days_from_epoch(), d.days_from_epoch());
        let n = match self.freq {
            Freq::Daily => b - a,
            Freq::Weekly => (b - weekday(b) - (a - weekday(a))) / 7,
            Freq::Monthly => (i64::from(d.year) - i64::from(anchor.year)) * 12 + i64::from(d.month) - i64::from(anchor.month),
            Freq::Yearly => i64::from(d.year) - i64::from(anchor.year),
        };
        n.div_euclid(self.interval)
    }

    /// The rule's dates from period `first` on. `COUNT` needs `first` to be 0.
    fn from(&self, anchor: LocalDate, first: i64) -> impl Iterator<Item = LocalDate> + '_ {
        (first..first + MAX_PERIODS)
            .map_while(move |k| self.period(anchor, k))
            .flatten()
            .filter(move |d| *d >= anchor)
            .take_while(|d| self.until.is_none_or(|u| *d <= u))
            .take(self.count.map_or(usize::MAX, |c| c as usize))
    }

    /// The last date on or before `day`.
    pub fn last_by(&self, anchor: LocalDate, day: LocalDate) -> Option<LocalDate> {
        let day = self.until.map_or(day, |u| u.min(day));
        if day < anchor {
            return None;
        }
        if self.count.is_some() {
            return self.from(anchor, 0).take_while(|d| *d <= day).last();
        }
        let k = self.period_of(anchor, day);
        (0..=k).rev().take(MAX_PERIODS as usize).find_map(|k| self.period(anchor, k)?.into_iter().rfind(|d| *d >= anchor && *d <= day))
    }

    /// The first date after `day`.
    pub fn next_after(&self, anchor: LocalDate, day: LocalDate) -> Option<LocalDate> {
        let first = if self.count.is_some() { 0 } else { self.period_of(anchor, day).max(0) };
        self.from(anchor, first).find(|d| *d > day)
    }

    /// `FREQ` × `INTERVAL` after `day`: a month after 31 January is the last
    /// day of February.
    fn step(&self, day: LocalDate) -> Option<LocalDate> {
        let months = match self.freq {
            Freq::Daily => return day.add_days(self.interval),
            Freq::Weekly => return day.add_days(7 * self.interval),
            Freq::Monthly => self.interval,
            Freq::Yearly => 12 * self.interval,
        };
        let m = i64::from(day.year) * 12 + i64::from(day.month) - 1 + months;
        let (y, m) = (m.div_euclid(12), m.rem_euclid(12) + 1);
        date(y, 1, 1)?;
        date(y, m, i64::from(day.day).min(month_len(y, m)))
    }
}

fn parse_until(s: &str) -> Option<LocalDate> {
    if s.len() != 8 || !s.is_ascii() {
        return None;
    }
    parse_local_date(&format!("{}-{}-{}", &s[..4], &s[4..6], &s[6..]))
}

/// The id of a template's instance for a date, or of a copied checklist item.
pub(crate) fn instance_id(id: &str, d: LocalDate) -> String {
    format!("{id}-{:04}{:02}{:02}", d.year, d.month, d.day)
}

/// A template's `repeat` register, read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repeat {
    rule: Rule,
    after_completion: bool,
    anchor: LocalDate,
    pub(crate) deadline_offset_days: Option<i64>,
    paused: bool,
}

impl Repeat {
    /// `None` if it isn't a template, or repeats in a way this version
    /// doesn't know: it then gives no dates.
    pub fn of(m: &Merged) -> Option<Repeat> {
        Repeat::parse(m.get("repeat")?)
    }

    /// Whether this version can follow a `repeat` register's value.
    pub(crate) fn is_known(v: &Value) -> bool {
        Repeat::parse(v).is_some()
    }

    fn parse(r: &Value) -> Option<Repeat> {
        let after_completion = match r.get("mode").and_then(Value::as_str).unwrap_or("schedule") {
            "schedule" => false,
            "afterCompletion" => true,
            _ => return None,
        };
        Some(Repeat {
            rule: Rule::parse(r.get("rule")?.as_str()?)?,
            after_completion,
            anchor: parse_local_date(r.get("anchor")?.as_str()?)?,
            deadline_offset_days: match r.get("deadlineOffsetDays") {
                Some(Value::Integer(n)) => Some(*n),
                _ => None,
            },
            paused: r.get("paused") == Some(&Value::Bool(true)),
        })
    }
}

/// One instance of a template: when it stopped being open, if it has.
type Instances = BTreeMap<LocalDate, Option<LocalDate>>;

/// Every template's instances in a space.
pub(crate) struct Repeats {
    instances: BTreeMap<(Collection, String), Instances>,
}

impl Repeats {
    /// `utc_offset_minutes` is the viewer's: an instance is completed on a
    /// local date (§7), and `status.at` is an instant.
    pub fn read(s: &SpaceObjects, utc_offset_minutes: i32) -> Repeats {
        let local = |t: &Timestamp| LocalDate::from_days((t.ms + i64::from(utc_offset_minutes) * 60_000).div_euclid(86_400_000));
        let mut instances: BTreeMap<(Collection, String), Instances> = BTreeMap::new();
        for c in [Collection::Item, Collection::Project] {
            let Some(objects) = s.objects.get(&c) else { continue };
            if !objects.values().any(|m| m.get("repeat").is_some()) {
                continue;
            }
            for (id, m) in objects {
                let Some((template, day)) = instance_of(id, m) else { continue };
                let closed = match &m.deleted {
                    Some(d) => Some(local(&d.at).unwrap_or(day)),
                    None => matches!(s.state(c, id), "completed" | "canceled").then(|| {
                        let at = m.get("status").and_then(|v| v.get("at")?.as_str()).and_then(Timestamp::parse);
                        at.and_then(|t| local(&t)).unwrap_or(day)
                    }),
                };
                instances.entry((c, template)).or_default().insert(day, closed);
            }
        }
        Repeats { instances }
    }

    fn of(&self, c: Collection, id: &str) -> Option<&Instances> {
        self.instances.get(&(c, id.to_owned()))
    }

    /// In `afterCompletion` mode, the occurrence after the latest instance:
    /// none while that one is open.
    fn following(&self, r: &Repeat, c: Collection, id: &str) -> Option<LocalDate> {
        match self.of(c, id).and_then(BTreeMap::last_key_value) {
            None => Some(r.anchor),
            // Completed early, or in another time zone: never before itself.
            Some((day, closed)) => r.rule.step((*closed)?.max(*day)),
        }
    }

    /// The occurrence to materialize on `today`: the most recent one due, if
    /// it has no instance. Earlier ones that were missed are skipped.
    pub fn due(&self, r: &Repeat, c: Collection, id: &str, today: LocalDate) -> Option<LocalDate> {
        if r.paused {
            None
        } else if r.after_completion {
            self.following(r, c, id).filter(|d| *d <= today)
        } else {
            r.rule.last_by(r.anchor, today).filter(|d| self.of(c, id).is_none_or(|i| !i.contains_key(d)))
        }
    }

    /// Up to `limit` occurrences after `day` that have no instance.
    pub fn after(&self, r: &Repeat, c: Collection, id: &str, day: LocalDate, limit: usize) -> Vec<LocalDate> {
        if r.paused {
            return Vec::new();
        }
        if r.after_completion {
            return self.following(r, c, id).into_iter().filter(|d| *d > day).take(limit).collect();
        }
        let first = if r.rule.count.is_some() { 0 } else { r.rule.period_of(r.anchor, day).max(0) };
        let made = self.of(c, id);
        r.rule.from(r.anchor, first).filter(|d| *d > day && made.is_none_or(|i| !i.contains_key(d))).take(limit).collect()
    }
}

/// The template and date an object is an instance of. A deleted one has only
/// its id to say so.
pub(crate) fn instance_of(id: &str, m: &Merged) -> Option<(String, LocalDate)> {
    if let Some(i) = m.get("instanceOf") {
        return Some((i.get("template")?.as_str()?.to_owned(), parse_local_date(i.get("date")?.as_str()?)?));
    }
    if !m.is_deleted() {
        return None;
    }
    let (template, day) = id.rsplit_once('-')?;
    Some((template.to_owned(), parse_until(day)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> LocalDate {
        parse_local_date(s).unwrap()
    }

    #[test]
    fn refuses_rules_it_does_not_know() {
        for bad in [
            "", "FREQ", "FREQ=HOURLY", "INTERVAL=2", "FREQ=DAILY;FREQ=DAILY", "FREQ=DAILY;INTERVAL=0", "FREQ=DAILY;INTERVAL=-1", "FREQ=DAILY;WKST=SU",
            "FREQ=WEEKLY;BYDAY=XX", "FREQ=WEEKLY;BYDAY=2MO", "FREQ=WEEKLY;BYDAY=", "FREQ=WEEKLY;BYDAY=é", "FREQ=MONTHLY;BYDAY=0MO", "FREQ=MONTHLY;BYDAY=54MO",
            "FREQ=MONTHLY;BYMONTHDAY=32", "FREQ=MONTHLY;BYMONTHDAY=0", "FREQ=WEEKLY;BYMONTHDAY=1", "FREQ=YEARLY;BYMONTH=13", "FREQ=YEARLY;BYMONTH=-1",
            "FREQ=DAILY;BYSETPOS=1", "FREQ=DAILY;COUNT=0", "FREQ=DAILY;COUNT=2;UNTIL=20261231", "FREQ=DAILY;UNTIL=20260230", "FREQ=DAILY;UNTIL=20261231T000000Z",
            "RRULE:FREQ=DAILY", "FREQ=DAILY;",
        ] {
            assert_eq!(Rule::parse(bad), None, "{bad}");
        }
        assert!(Rule::parse("freq=weekly;byday=mo,th").is_some());
    }

    /// Rules come from other members: none may hang or overflow.
    #[test]
    fn ends_on_rules_that_match_nothing() {
        for rule in [
            "FREQ=MONTHLY;BYMONTH=2;BYMONTHDAY=30", "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30", "FREQ=DAILY;BYMONTH=2;BYMONTHDAY=31", "FREQ=DAILY;BYMONTH=2;BYMONTHDAY=31;COUNT=5",
        ] {
            let r = Rule::parse(rule).unwrap();
            for anchor in ["0000-01-01", "2026-01-01", "9999-12-31"] {
                assert_eq!(r.last_by(d(anchor), d("9999-12-31")), None, "{rule}");
                assert_eq!(r.next_after(d(anchor), d(anchor)), None, "{rule}");
            }
        }
        for freq in ["DAILY", "WEEKLY", "MONTHLY", "YEARLY"] {
            let r = Rule::parse(&format!("FREQ={freq};INTERVAL=999999999")).unwrap();
            assert_eq!(r.last_by(d("0000-01-01"), d("9999-12-31")), Some(d("0000-01-01")));
            assert_eq!(r.next_after(d("0000-01-01"), d("0000-01-01")), None);
            assert_eq!(r.step(d("2026-01-01")), None);
            let r = Rule::parse(&format!("FREQ={freq}")).unwrap();
            assert_eq!(r.next_after(d("0000-01-01"), d("9999-12-31")), None);
        }
    }

    #[test]
    fn steps_stay_in_the_month() {
        let monthly = Rule::parse("FREQ=MONTHLY").unwrap();
        assert_eq!(monthly.step(d("2026-01-31")), Some(d("2026-02-28")));
        assert_eq!(monthly.step(d("2026-12-31")), Some(d("2027-01-31")));
        assert_eq!(Rule::parse("FREQ=YEARLY").unwrap().step(d("2024-02-29")), Some(d("2025-02-28")));
        assert_eq!(Rule::parse("FREQ=WEEKLY;INTERVAL=2").unwrap().step(d("2026-12-24")), Some(d("2027-01-07")));
    }
}
