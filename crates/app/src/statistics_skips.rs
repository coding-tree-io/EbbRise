//! Long breaks while present in the Statistics window (design B, ADR 0003): the skip rate,
//! its comparison, the line through the days and the skip reasons.

use std::slice;

use crate::logic::{DayStatistics, LongOutcome, SkipReason};
use crate::ui::SkipReasonShare;

/// Long breaks the user was present for, and how many of them were skipped.
fn present_and_skipped(days: &[DayStatistics]) -> (usize, usize) {
    days.iter()
        .flat_map(|day| &day.long_breaks)
        .fold((0, 0), |(all, skipped), outcome| {
            (
                all + 1,
                skipped + usize::from(*outcome == LongOutcome::Skipped),
            )
        })
}

/// The skipped share of the present Long breaks; `None` when none came.
pub(crate) fn skip_rate(days: &[DayStatistics]) -> Option<f32> {
    match present_and_skipped(days) {
        (0, _) => None,
        (all, skipped) => Some(skipped as f32 / all as f32),
    }
}

/// "23 %", or "–" when no Long break came.
pub(crate) fn percent(rate: Option<f32>) -> String {
    rate.map_or_else(
        || "–".to_owned(),
        |rate| format!("{} %", (rate * 100.0).round()),
    )
}

/// "2 of 6 skipped · 7-day average 23 %" for `day`, with `week` the 7 days that end on it.
pub(crate) fn day_compare(day: &DayStatistics, week: &[DayStatistics]) -> String {
    match present_and_skipped(slice::from_ref(day)) {
        (0, _) => "no Long breaks while present".to_owned(),
        (all, skipped) => format!(
            "{skipped} of {all} skipped · 7-day average {}",
            percent(skip_rate(week))
        ),
    }
}

/// "last week 58 %"; empty when the earlier period had no Long break.
pub(crate) fn compare(period: &str, earlier: &[DayStatistics]) -> String {
    skip_rate(earlier)
        .map(|rate| format!("last {period} {}", percent(Some(rate))))
        .unwrap_or_default()
}

/// Each day's skip rate; below 0 for a day with no Long break.
pub(crate) fn day_rates(days: &[DayStatistics]) -> Vec<f32> {
    days.iter()
        .map(|day| skip_rate(slice::from_ref(day)).unwrap_or(-1.0))
        .collect()
}

/// Path commands of the line through `rates` in a 600 × 110 box, the grid the window puts
/// its points on. A day with no Long break leaves a gap.
pub(crate) fn rate_line(rates: &[f32]) -> String {
    let steps = rates.len().saturating_sub(1).max(1) as f32;
    let mut line = String::new();
    let mut open = false;
    for (i, rate) in rates.iter().enumerate() {
        if *rate < 0.0 {
            open = false;
            continue;
        }
        let x = 20.0 + i as f32 * 560.0 / steps;
        let y = 10.0 + (1.0 - rate) * 90.0;
        line += &format!("{} {x:.1} {y:.1} ", if open { "L" } else { "M" });
        open = true;
    }
    line.trim_end().to_owned()
}

/// The reasons given in `days`, most given first; reasons not given are left out.
pub(crate) fn reason_shares(days: &[DayStatistics]) -> Vec<SkipReasonShare> {
    let mut counts = [0_u32; 4];
    for reasons in days.iter().map(|day| &day.skip_reasons) {
        let day = [
            reasons.in_a_meeting,
            reasons.mid_thought,
            reasons.just_moved,
            reasons.no_reason,
        ];
        for (total, count) in counts.iter_mut().zip(day) {
            *total += count;
        }
    }
    let all: u32 = counts.iter().sum();
    let mut shares: Vec<SkipReasonShare> = SkipReason::LABELS
        .iter()
        .zip(counts)
        .filter(|(_, count)| *count > 0)
        .map(|(label, count)| SkipReasonShare {
            label: (*label).into(),
            count: i32::try_from(count).unwrap_or(i32::MAX),
            share: count as f32 / all as f32,
        })
        .collect();
    shares.sort_by_key(|share| std::cmp::Reverse(share.count));
    shares
}

#[cfg(test)]
mod tests {
    use super::*;
    use LongOutcome::{Skipped, Taken};

    fn day(outcomes: &[LongOutcome]) -> DayStatistics {
        DayStatistics {
            long_breaks: outcomes.to_vec(),
            ..DayStatistics::default()
        }
    }

    #[test]
    fn rates_count_only_present_long_breaks() {
        let days = [
            day(&[Taken, Skipped, Taken]),
            day(&[]),
            day(&[Skipped, Taken, Taken, Taken, Taken]),
        ];
        assert_eq!(skip_rate(&days), Some(0.25));
        assert_eq!(skip_rate(&days[1..2]), None);
        assert_eq!(percent(skip_rate(&days)), "25 %");
        assert_eq!(percent(None), "–");
        assert_eq!(day_rates(&days), [1.0 / 3.0, -1.0, 0.2]);
        assert_eq!(
            day_compare(&days[0], &days),
            "1 of 3 skipped · 7-day average 25 %"
        );
        assert_eq!(day_compare(&days[1], &days), "no Long breaks while present");
        assert_eq!(compare("week", &days), "last week 25 %");
        assert_eq!(compare("month", &days[1..2]), "");
    }

    #[test]
    fn the_line_breaks_at_days_without_long_breaks() {
        assert_eq!(
            rate_line(&[0.0, 1.0, -1.0, 0.5, 0.5]),
            "M 20.0 100.0 L 160.0 10.0 M 440.0 55.0 L 580.0 55.0"
        );
        assert_eq!(rate_line(&[-1.0]), "");
        assert_eq!(rate_line(&[0.5]), "M 20.0 55.0");
    }

    #[test]
    fn reasons_come_most_given_first_and_unused_ones_are_left_out() {
        let mut first = day(&[]);
        first.skip_reasons.in_a_meeting = 1;
        first.skip_reasons.mid_thought = 1;
        let mut second = day(&[]);
        second.skip_reasons.mid_thought = 2;
        let shares = reason_shares(&[first, second]);
        let labels: Vec<_> = shares.iter().map(|s| (s.label.as_str(), s.count)).collect();
        assert_eq!(labels, [("Mid-thought", 3), ("In a meeting", 1)]);
        assert_eq!(shares[0].share, 0.75);
    }
}
