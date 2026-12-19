//! Age-indexed body growth, metabolism, walking, work, range, and mortality curves
//! ported from `archive/ts-browser-life19:src/valley/growth.ts`.

use crate::config::ValleyConfig;
use crate::units::{Cm, Kcal, Kg, MINUTES_PER_DAY, Minute, PerMille};

/// Every per-mille factor of age that a body follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgeFactors {
    pub weight: PerMille,
    pub height: PerMille,
    pub grip: PerMille,
    pub metabolism: PerMille,
    pub walk: PerMille,
    pub work: PerMille,
}

/// A person's age in thousandths of a year at `minute`; year-anchored.
#[inline]
pub fn age_milli(config: &ValleyConfig, birth_minute: Minute, minute: Minute) -> i32 {
    let elapsed = i128::from(minute.0) - i128::from(birth_minute.0);
    let year_minutes = i128::from(MINUTES_PER_DAY) * i128::from(config.days_per_year);
    (1_000i128 * elapsed).div_euclid(year_minutes) as i32
}

/// Whole years of an age expressed in thousandths of a year.
#[inline]
pub const fn age_years(age_milli: i32) -> i32 {
    age_milli.div_euclid(1_000)
}

#[inline]
fn interpolate_at_age(low: i32, high: i32, age_milli: i32) -> i32 {
    let frac = i64::from(age_milli.rem_euclid(1_000));
    let delta = i64::from(high) - i64::from(low);
    low + (delta * frac).div_euclid(1_000) as i32
}

/// Interpolates a table of `PerMille` values indexed by whole years starting at `first`.
pub fn at_age_pm(table: &[PerMille], age_milli: i32, first: i32) -> PerMille {
    assert!(!table.is_empty(), "age table must not be empty");
    let years = age_years(age_milli) - first;
    if years < 0 {
        return table[0];
    }
    let idx = years as usize;
    if idx >= table.len() - 1 {
        return table[table.len() - 1];
    }
    PerMille(interpolate_at_age(
        table[idx].0,
        table[idx + 1].0,
        age_milli,
    ))
}

/// Interpolates a table of `Cm` values indexed by whole years starting at `first`.
pub fn at_age_cm(table: &[Cm], age_milli: i32, first: i32) -> Cm {
    assert!(!table.is_empty(), "age table must not be empty");
    let years = age_years(age_milli) - first;
    if years < 0 {
        return table[0];
    }
    let idx = years as usize;
    if idx >= table.len() - 1 {
        return table[table.len() - 1];
    }
    Cm(interpolate_at_age(
        table[idx].0,
        table[idx + 1].0,
        age_milli,
    ))
}

/// How far from their hearth a person of this age may choose a target; `None` for no limit.
pub fn range_at(range_by_age: &[Cm], age_milli: i32) -> Option<Cm> {
    if range_by_age.is_empty() || age_years(age_milli) - 3 >= range_by_age.len() as i32 {
        return None;
    }
    Some(at_age_cm(range_by_age, age_milli, 3))
}

/// Every per-mille factor of age that the body follows.
pub fn age_factors(config: &ValleyConfig, age_milli: i32) -> AgeFactors {
    AgeFactors {
        weight: at_age_pm(&config.growth_by_age.weight, age_milli, 0),
        height: at_age_pm(&config.growth_by_age.height, age_milli, 0),
        grip: at_age_pm(&config.growth_by_age.grip, age_milli, 0),
        metabolism: at_age_pm(&config.metabolism_by_age, age_milli, 0),
        walk: at_age_pm(&config.walk_by_age, age_milli, 0),
        work: at_age_pm(&config.work_by_age, age_milli, 0),
    }
}

/// Whether a body of this age is still growing toward its adult table values.
#[inline]
pub fn growing(config: &ValleyConfig, age_milli: i32) -> bool {
    let last_year = config
        .growth_by_age
        .weight
        .len()
        .max(config.metabolism_by_age.len())
        .max(config.work_by_age.len()) as i32
        - 1;
    age_years(age_milli) < last_year
}

/// A child's day of food: `store_kcal_per_day` scaled by grown weight and metabolism at age.
pub fn day_need(config: &ValleyConfig, grown_weight: Kg, age_milli: i32) -> Kcal {
    let metabolism = at_age_pm(&config.metabolism_by_age, age_milli, 0);
    let numerator = i128::from(config.store_kcal_per_day.0)
        * i128::from(grown_weight.0)
        * i128::from(metabolism.0);
    let denom = i128::from(config.reference_body_kg.0) * 1_000;
    Kcal(numerator.div_euclid(denom) as i32)
}

/// The yearly hazard of death drawn at this age, per million.
#[inline]
pub fn death_hazard(config: &ValleyConfig, age_milli: i32) -> i32 {
    let max_idx = (config.death_per_million_by_age.len() - 1) as i32;
    let idx = age_years(age_milli).clamp(0, max_idx) as usize;
    config.death_per_million_by_age[idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_milli_and_years_floor_across_year_lengths() {
        let mut cfg = ValleyConfig::default();
        for dpy in [8, 90, 365] {
            cfg.days_per_year = dpy;
            let one_year = Minute::from_days(i64::from(dpy));
            assert_eq!(age_milli(&cfg, Minute::ZERO, Minute::ZERO), 0);
            assert_eq!(age_milli(&cfg, Minute::ZERO, one_year), 1_000);
            assert_eq!(age_milli(&cfg, one_year, Minute::ZERO), -1_000);
            assert_eq!(age_years(1_999), 1);
            assert_eq!(age_years(-1), -1);
        }
    }

    #[test]
    fn table_interpolation_clamps_ends_and_floors_midpoints() {
        let cfg = ValleyConfig::default();
        // Weight goes 60 -> 170 between age 0 and 1.
        assert_eq!(at_age_pm(&cfg.growth_by_age.weight, -500, 0), PerMille(60));
        assert_eq!(at_age_pm(&cfg.growth_by_age.weight, 0, 0), PerMille(60));
        assert_eq!(at_age_pm(&cfg.growth_by_age.weight, 500, 0), PerMille(115));
        assert_eq!(at_age_pm(&cfg.growth_by_age.weight, 250, 0), PerMille(87));
        assert_eq!(
            at_age_pm(&cfg.growth_by_age.weight, 18_000, 0),
            PerMille(1_000)
        );
        assert_eq!(
            at_age_pm(&cfg.growth_by_age.weight, 40_000, 0),
            PerMille(1_000)
        );

        let f = age_factors(&cfg, 18_000);
        assert_eq!(f.weight, PerMille::ONE);
        assert_eq!(f.height, PerMille::ONE);
        assert_eq!(f.grip, PerMille::ONE);
        assert_eq!(f.metabolism, PerMille::ONE);
        assert_eq!(f.walk, PerMille::ONE);
        assert_eq!(f.work, PerMille::ONE);
    }

    #[test]
    fn range_growing_day_need_and_mortality_match_life19_curves() {
        let cfg = ValleyConfig::default();
        assert_eq!(range_at(&[], 5_000), None);
        assert_eq!(range_at(&cfg.range_by_age, 2_000), Some(Cm(30_000)));
        assert_eq!(range_at(&cfg.range_by_age, 3_500), Some(Cm(35_000)));
        assert_eq!(range_at(&cfg.range_by_age, 11_000), Some(Cm(300_000)));
        assert_eq!(range_at(&cfg.range_by_age, 12_000), None);

        assert!(growing(&cfg, 17_999));
        assert!(!growing(&cfg, 18_000));

        assert_eq!(day_need(&cfg, Kg(60), 18_000), cfg.store_kcal_per_day);
        assert_eq!(
            day_need(&cfg, Kg(30), 0),
            Kcal((2_500 * 30 * 2_900) / (60 * 1_000))
        );

        assert_eq!(death_hazard(&cfg, -1_000), cfg.death_per_million_by_age[0]);
        assert_eq!(death_hazard(&cfg, 0), 233_292);
        assert_eq!(death_hazard(&cfg, 150_000), 1_651_080);
    }
}
