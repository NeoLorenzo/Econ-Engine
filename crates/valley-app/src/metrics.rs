//! Macro/economic analytics calculations for Life 19 observer panels.

/// Population Gini coefficient over non-negative values (0 = equal, 1 = maximal inequality).
pub fn gini_coefficient(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut clean: Vec<f64> = values
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .map(|v| v.max(0.0))
        .collect();
    if clean.is_empty() {
        return 0.0;
    }
    let sum: f64 = clean.iter().sum();
    if sum <= 0.0 {
        return 0.0;
    }
    clean.sort_by(f64::total_cmp);
    let n = clean.len() as f64;
    let weighted_sum: f64 = clean
        .iter()
        .enumerate()
        .map(|(i, v)| ((2 * i + 1) as f64 - n) * *v)
        .sum();
    (weighted_sum / (n * sum)).clamp(0.0, 1.0)
}

/// Group/camp concentration metrics computed from member counts per active group.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GroupConcentration {
    /// Largest group's share of all living people (0..=1).
    pub top_group_share: f64,
    /// Herfindahl-Hirschman Index over living people (loners counted as size-1 units, 0..=1).
    pub hhi: f64,
}

pub fn group_concentration(group_sizes: &[usize], loners: usize) -> GroupConcentration {
    let total: usize = group_sizes.iter().sum::<usize>() + loners;
    if total == 0 {
        return GroupConcentration::default();
    }
    let total_f = total as f64;
    let max_group = group_sizes
        .iter()
        .copied()
        .max()
        .unwrap_or(if loners > 0 { 1 } else { 0 });
    let mut hhi = 0.0;
    for &sz in group_sizes {
        let share = sz as f64 / total_f;
        hhi += share * share;
    }
    let loner_share = 1.0 / total_f;
    hhi += loners as f64 * loner_share * loner_share;
    GroupConcentration {
        top_group_share: max_group as f64 / total_f,
        hhi: hhi.clamp(0.0, 1.0),
    }
}

/// Savings/buffer days: stored surplus divided by daily energy burn.
#[inline]
pub fn buffer_days(stored_kcal: f64, daily_burn_kcal: f64) -> f64 {
    if daily_burn_kcal <= 1.0 {
        0.0
    } else {
        (stored_kcal.max(0.0) / daily_burn_kcal).min(999.0)
    }
}

/// `(min, median, max)` summary over living values.
pub fn min_median_max(values: &[f64]) -> (f64, f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let min = sorted[0];
    let max = *sorted.last().unwrap_or(&min);
    let mid = sorted.len() / 2;
    let median = if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        0.5 * (sorted[mid - 1] + sorted[mid])
    };
    (min, median, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gini_matches_known_distributions() {
        assert_eq!(gini_coefficient(&[]), 0.0);
        assert_eq!(gini_coefficient(&[0.0, 0.0, 0.0]), 0.0);
        assert!((gini_coefficient(&[100.0, 100.0, 100.0, 100.0]) - 0.0).abs() < 1e-9);
        assert!((gini_coefficient(&[0.0, 0.0, 0.0, 100.0]) - 0.75).abs() < 1e-9);
        assert!((gini_coefficient(&[1.0, 2.0, 3.0, 4.0]) - 0.25).abs() < 1e-9);
    }

    #[test]
    fn group_concentration_handles_groups_and_loners() {
        let equal = group_concentration(&[10, 10], 0);
        assert!((equal.top_group_share - 0.5).abs() < 1e-9);
        assert!((equal.hhi - 0.5).abs() < 1e-9);

        let all_loners = group_concentration(&[], 4);
        assert!((all_loners.top_group_share - 0.25).abs() < 1e-9);
        assert!((all_loners.hhi - 0.25).abs() < 1e-9);

        let one_camp = group_concentration(&[40], 0);
        assert!((one_camp.top_group_share - 1.0).abs() < 1e-9);
        assert!((one_camp.hhi - 1.0).abs() < 1e-9);
    }

    #[test]
    fn buffer_and_quantiles_behave_safely() {
        assert_eq!(buffer_days(100_000.0, 0.0), 0.0);
        assert!((buffer_days(100_000.0, 25_000.0) - 4.0).abs() < 1e-9);
        assert_eq!(
            min_median_max(&[30.0, 10.0, 20.0, 40.0]),
            (10.0, 25.0, 40.0)
        );
        assert_eq!(min_median_max(&[]), (0.0, 0.0, 0.0));
    }
}
