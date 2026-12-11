//! Time of day adjustments. No platform code, so it can be tested anywhere.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ScheduleEntry<K: Ord> {
    /// Minutes after midnight
    pub minutes: u16,
    /// Brightness for all monitors
    pub brightness: u32,
    /// Per monitor levels, used when individual levels are enabled
    pub monitors: BTreeMap<K, u32>
}

impl<K: Ord> ScheduleEntry<K> {
    pub fn new(minutes: u16, brightness: u32) -> Self {
        Self {
            minutes,
            brightness,
            monitors: BTreeMap::new()
        }
    }

    pub fn level_for(&self, monitor: &K, individual: bool) -> u32 {
        individual
            .then(|| self.monitors.get(monitor).copied())
            .flatten()
            .unwrap_or(self.brightness)
    }
}

/// One particular occurrence of an entry
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Occurrence<K: Ord> {
    pub day: i64,
    pub entry: ScheduleEntry<K>
}

/// The entry that applies at `minutes` on day `day`: the latest one that has
/// started today, or else the last one from the day before.
pub fn current<K: Ord + Clone>(entries: &[ScheduleEntry<K>], day: i64, minutes: u16) -> Option<Occurrence<K>> {
    let today = entries
        .iter()
        .filter(|e| e.minutes <= minutes)
        .max_by_key(|e| e.minutes)
        .map(|e| (day, e));
    today
        .or_else(|| {
            entries
                .iter()
                .max_by_key(|e| e.minutes)
                .map(|e| (day - 1, e))
        })
        .map(|(day, entry)| Occurrence { day, entry: entry.clone() })
}

/// Remembers what has been applied, so every entry takes effect once and manual
/// changes stay until the next one.
#[derive(Debug)]
pub struct Scheduler<K: Ord> {
    applied: Option<Occurrence<K>>,
    /// Monitors that already got `applied`. `None` if no monitor should get it.
    served: Option<BTreeSet<K>>
}

impl<K: Ord + Clone> Scheduler<K> {
    pub fn new() -> Self {
        Self { applied: None, served: None }
    }

    /// Apply the current entry again at the next opportunity
    pub fn reset(&mut self) {
        self.applied = None;
    }

    /// Don't apply the entry that is in effect right now
    pub fn skip(&mut self, entries: &[ScheduleEntry<K>], day: i64, minutes: u16) {
        self.applied = current(entries, day, minutes);
        self.served = None;
    }

    /// The monitors whose brightness has to be changed now, and to what
    pub fn due<'a>(
        &mut self, entries: &[ScheduleEntry<K>], individual: bool, day: i64, minutes: u16, monitors: impl IntoIterator<Item = &'a K>
    ) -> Vec<(K, u32)>
    where
        K: 'a
    {
        let Some(occurrence) = current(entries, day, minutes) else {
            self.applied = None;
            return Vec::new();
        };
        if self.applied.as_ref() != Some(&occurrence) {
            self.applied = Some(occurrence.clone());
            self.served = Some(BTreeSet::new());
        }
        let Some(served) = &mut self.served else {
            return Vec::new();
        };
        monitors
            .into_iter()
            .filter(|monitor| served.insert((*monitor).clone()))
            .map(|monitor| (monitor.clone(), occurrence.entry.level_for(monitor, individual)))
            .collect()
    }
}

/// Header of the config section that stores an entry
pub fn section_name(minutes: u16) -> String {
    format!("Schedule {}", format_time(minutes))
}

pub fn parse_section_name(section: &str) -> Option<u16> {
    section.strip_prefix("Schedule ").and_then(parse_time)
}

/// Days since 1970-01-01 of a calendar date
pub fn day_number(year: i64, month: i64, day: i64) -> i64 {
    // Howard Hinnant's days_from_civil
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = (month + 9) % 12;
    let day_of_year = (153 * month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub fn format_time(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

pub fn parse_time(text: &str) -> Option<u16> {
    let (hours, minutes) = text.trim().split_once(':')?;
    let (hours, minutes) = (hours.parse::<u16>().ok()?, minutes.parse::<u16>().ok()?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTES_PER_DAY: u16 = 24 * 60;

    fn entries() -> Vec<ScheduleEntry<&'static str>> {
        // Deliberately not in order
        vec![ScheduleEntry::new(19 * 60 + 30, 30), ScheduleEntry::new(7 * 60, 80)]
    }

    fn level(day: i64, minutes: u16) -> (i64, u32) {
        let found = current(&entries(), day, minutes).unwrap();
        (found.day, found.entry.brightness)
    }

    #[test]
    fn picks_the_latest_started_entry() {
        assert_eq!(level(10, 7 * 60), (10, 80));
        assert_eq!(level(10, 12 * 60), (10, 80));
        assert_eq!(level(10, 19 * 60 + 29), (10, 80));
        assert_eq!(level(10, 19 * 60 + 30), (10, 30));
        assert_eq!(level(10, MINUTES_PER_DAY - 1), (10, 30));
    }

    #[test]
    fn wraps_to_the_previous_day() {
        assert_eq!(level(10, 0), (9, 30));
        assert_eq!(level(10, 6 * 60 + 59), (9, 30));
    }

    #[test]
    fn same_evening_entry_is_one_occurrence_across_midnight() {
        assert_eq!(current(&entries(), 10, 23 * 60), current(&entries(), 11, 60));
    }

    #[test]
    fn a_single_entry_fires_once_a_day() {
        let one = vec![ScheduleEntry::<u8>::new(600, 50)];
        assert_ne!(current(&one, 1, 600), current(&one, 2, 600));
        assert_eq!(current(&one, 1, 600), current(&one, 2, 599));
    }

    #[test]
    fn empty_schedule() {
        assert_eq!(current::<u8>(&[], 1, 600), None);
    }

    #[test]
    fn individual_levels() {
        let mut entry = ScheduleEntry::new(0, 40);
        entry.monitors.insert("a", 70);
        assert_eq!(entry.level_for(&"a", true), 70);
        assert_eq!(entry.level_for(&"a", false), 40);
        assert_eq!(entry.level_for(&"b", true), 40);
    }

    const A: &str = "a";
    const B: &str = "b";

    fn due(scheduler: &mut Scheduler<&'static str>, day: i64, minutes: u16, monitors: &[&'static str]) -> Vec<(&'static str, u32)> {
        scheduler.due(&entries(), false, day, minutes, monitors)
    }

    #[test]
    fn applies_each_entry_once() {
        let mut s = Scheduler::new();
        assert_eq!(due(&mut s, 10, 480, &[A, B]), [(A, 80), (B, 80)]);
        // Manual changes are left alone until the next entry
        assert_eq!(due(&mut s, 10, 481, &[A, B]), []);
        assert_eq!(due(&mut s, 10, 1170, &[A, B]), [(A, 30), (B, 30)]);
        assert_eq!(due(&mut s, 10, 1439, &[A, B]), []);
        assert_eq!(due(&mut s, 11, 0, &[A, B]), []);
        assert_eq!(due(&mut s, 11, 420, &[A, B]), [(A, 80), (B, 80)]);
    }

    #[test]
    fn serves_monitors_that_show_up_later() {
        let mut s = Scheduler::new();
        assert_eq!(due(&mut s, 10, 480, &[]), []);
        assert_eq!(due(&mut s, 10, 480, &[A]), [(A, 80)]);
        assert_eq!(due(&mut s, 10, 480, &[A, B]), [(B, 80)]);
        // Unplugging and replugging doesn't override manual changes
        assert_eq!(due(&mut s, 10, 481, &[A]), []);
        assert_eq!(due(&mut s, 10, 482, &[A, B]), []);
    }

    #[test]
    fn catches_up_after_sleeping_over_several_entries() {
        let mut s = Scheduler::new();
        due(&mut s, 10, 480, &[A]);
        assert_eq!(due(&mut s, 12, 1200, &[A]), [(A, 30)]);
    }

    #[test]
    fn skipping_waits_for_the_next_entry() {
        let mut s = Scheduler::new();
        s.skip(&entries(), 10, 480);
        assert_eq!(due(&mut s, 10, 481, &[A]), []);
        assert_eq!(due(&mut s, 10, 1170, &[A]), [(A, 30)]);
    }

    #[test]
    fn reset_applies_again() {
        let mut s = Scheduler::new();
        s.skip(&entries(), 10, 480);
        s.reset();
        assert_eq!(due(&mut s, 10, 481, &[A]), [(A, 80)]);
        s.reset();
        assert_eq!(due(&mut s, 10, 482, &[A]), [(A, 80)]);
    }

    #[test]
    fn editing_the_entry_in_effect_applies_it() {
        let mut s = Scheduler::new();
        due(&mut s, 10, 480, &[A]);
        let mut edited = entries();
        edited[1].brightness = 55;
        assert_eq!(s.due(&edited, false, 10, 481, &[A]), [(A, 55)]);
    }

    #[test]
    fn uses_individual_levels_when_enabled() {
        let mut list = entries();
        list[1].monitors.insert(B, 5);
        let mut s = Scheduler::new();
        assert_eq!(s.due(&list, true, 10, 480, &[A, B]), [(A, 80), (B, 5)]);
    }

    #[test]
    fn section_names() {
        assert_eq!(section_name(1170), "Schedule 19:30");
        assert_eq!(parse_section_name("Schedule 19:30"), Some(1170));
        assert_eq!(parse_section_name("General"), None);
        assert_eq!(parse_section_name("Schedule 99:00"), None);
    }

    #[test]
    fn day_numbers() {
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2000, 3, 1), 11017);
        assert_eq!(day_number(2026, 12, 10), 20797);
        assert_eq!(day_number(2027, 1, 1) - day_number(2026, 12, 31), 1);
        assert_eq!(day_number(2028, 3, 1) - day_number(2028, 2, 28), 2);
    }

    #[test]
    fn times() {
        assert_eq!(parse_time("07:05"), Some(425));
        assert_eq!(parse_time("7:5"), Some(425));
        assert_eq!(format_time(425), "07:05");
        for bad in ["24:00", "12:60", "12", "a:b", "-1:00"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }
}
