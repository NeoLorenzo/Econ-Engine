//! Declarative configuration schema for Life 19+.
//!
//! Every timing and rate setting explicitly declares [`Anchor::Day`] or [`Anchor::Year`]
//! alongside `(min, max, default)` bounds so generic tests verify ranges and scaling
//! across `days_per_year = 8, 90, 365`.

use crate::units::{Cm, Kcal, Kg, Minute, Ml, PerMille};

/// Declares whether a timing or rate parameter is fixed to real days or scales with `days_per_year`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Anchor {
    /// Fixed in real minutes, hours, or days regardless of `days_per_year`.
    Day,
    /// Scales proportionally with `days_per_year` (year-anchored durations clamp to >= 1 day).
    Year,
}

/// How a timing or rate parameter scales when `days_per_year` varies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimingScale {
    /// The run's year length in days (`8..=365`); itself `Anchor::Year`.
    YearLengthDays,
    /// Duration fixed in minutes regardless of `days_per_year`.
    FixedMinutes,
    /// Duration fixed in hours regardless of `days_per_year`.
    FixedHours,
    /// Duration fixed in days (`>= 1` day) regardless of `days_per_year`.
    FixedDays,
    /// Rate per real hour or real day regardless of `days_per_year`.
    FixedRate,
    /// Duration in whole years: `(value * days_per_year).max(1)` days.
    YearsToDays,
    /// Duration in thousandths of a year: `((value * days_per_year) / 1_000).max(1)` days.
    MilliYearsToDays,
    /// Season window length in per-mille of a year: at least 1 day.
    SeasonSpanPerMille,
    /// Annual yield defined at 365 days/year: `(value * days_per_year) / 365`.
    AnnualYield365,
    /// Annual rate per mille/percent spread over `days_per_year`.
    AnnualRate,
}

/// Declarative metadata for a timing or rate field on [`ValleyConfig`].
#[derive(Clone, Copy)]
pub struct TimingSpec {
    pub name: &'static str,
    pub anchor: Anchor,
    pub scale: TimingScale,
    pub min: i64,
    pub max: i64,
    pub default: i64,
    pub get: fn(&ValleyConfig) -> i64,
}

impl TimingSpec {
    /// Scales a year-anchored duration in days across `days_per_year`, never falling below 1 day.
    /// Returns `None` for rates or sub-day fixed-minute timings.
    pub fn scaled_days(self, value: i64, days_per_year: i32) -> Option<i64> {
        let dpy = i64::from(days_per_year);
        match self.scale {
            TimingScale::YearLengthDays | TimingScale::FixedDays => Some(value),
            TimingScale::YearsToDays => Some((value * dpy).max(1)),
            TimingScale::MilliYearsToDays => Some(((value * dpy) / 1_000).max(1)),
            TimingScale::SeasonSpanPerMille => Some(((value * dpy) / 1_000).max(1)),
            TimingScale::FixedMinutes
            | TimingScale::FixedHours
            | TimingScale::FixedRate
            | TimingScale::AnnualYield365
            | TimingScale::AnnualRate => None,
        }
    }

    /// Scales an annual yield from its 365-day baseline to the configured `days_per_year`.
    pub fn scaled_annual_365(self, value: i64, days_per_year: i32) -> Option<i64> {
        match self.scale {
            TimingScale::AnnualYield365 => Some((value * i64::from(days_per_year)) / 365),
            _ => None,
        }
    }
}

/// A season window in thousandths of the year from the spring equinox: `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeasonWindow {
    pub start_per_mille: PerMille,
    pub end_per_mille: PerMille,
}

impl SeasonWindow {
    /// Returns `(start_day, end_day)` in `[0, days_per_year]`, guaranteeing `end - start >= 1` day.
    pub const fn window_days(self, days_per_year: i32) -> (i32, i32) {
        let start = (self.start_per_mille.0 * days_per_year) / 1_000;
        let raw_end = (self.end_per_mille.0 * days_per_year) / 1_000;
        let end = if raw_end > start { raw_end } else { start + 1 };
        (start, end)
    }

    #[inline]
    pub const fn len_days(self, days_per_year: i32) -> i32 {
        let (start, end) = self.window_days(days_per_year);
        end - start
    }
}

/// Year-to-year crop factors in thousandths of a normal year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropFactors {
    pub poor: PerMille,
    pub normal: PerMille,
    pub good: PerMille,
}

/// All settings required to build and run a deterministic valley.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValleyConfig {
    pub seed: u32,
    pub days_per_year: i32,
    pub founders: i32,
    pub scattered: bool,
    pub valley_size_cm: Cm,
    pub terrain_cell_cm: Cm,
    pub chunk_cm: Cm,
    pub start_area_cm: Cm,
    pub start_spacing_cm: Cm,
    pub reach_cm: Cm,
    pub perception_radius_cm: Cm,
    pub sight_radius_cm: Cm,
    pub resurvey_cm: Cm,
    pub explore_range_cm: Cm,
    pub arrival_per_mille: PerMille,

    // Calendar windows & daylight (Year-anchored seasons, Day-anchored clock hours)
    pub dawn_hour: i32,
    pub dusk_hour: i32,
    pub dusk_margin_minutes: Minute,
    pub berry_season: SeasonWindow,
    pub nut_season: SeasonWindow,

    // Day-anchored durations
    pub way_recheck_minutes: Minute,
    pub pair_familiarity_minutes: Minute,
    pub kin_goodwill_minutes: Minute,
    pub log_chop_minutes: Minute,
    pub practice_minutes_per_day: Minute,
    pub climb_minutes_per_metre: Minute,
    pub berry_shelf_life_hours: i32,
    pub nut_shelf_life_hours: i32,
    pub fish_shelf_life_hours: i32,
    pub terms_memory_hours: i32,
    pub hut_log_days: i32,
    pub leisure_walk_days: i32,
    pub wood_stock_nights: i32,

    // Year-anchored durations
    pub tree_regrowth_years: i32,
    pub experience_half_years: i32,
    pub solid_food_milli_years: i32,
    pub weaning_milli_years: i32,
    pub amenorrhea_milli_years: i32,
    pub pregnancy_milli_years: i32,
    pub pair_from_years: i32,
    pub last_birth_years: i32,

    // Day-anchored energy, food, wood, water, and learning rates
    pub walk_cm_per_second: Cm,
    pub load_slowdown_per_mille: PerMille,
    pub reference_body_kg: Kg,
    pub sleep_kcal_per_hour: Kcal,
    pub fire_sleep_kcal_per_hour: Kcal,
    pub hut_sleep_kcal_per_hour: Kcal,
    pub cold_sleep_kcal_per_hour: Kcal,
    pub rest_kcal_per_hour: Kcal,
    pub walk_kcal_per_hour: Kcal,
    pub pick_kcal_per_hour: Kcal,
    pub gather_kcal_per_hour: Kcal,
    pub chop_kcal_per_hour: Kcal,
    pub make_kcal_per_hour: Kcal,
    pub berry_kcal_per_hour: Kcal,
    pub nut_kcal_per_hour: Kcal,
    pub fish_kcal_per_hour: Kcal,
    pub store_kcal_per_hour: Kcal,
    pub store_kcal_per_day: Kcal,
    pub pregnancy_kcal_per_day: Kcal,
    pub wood_per_hour: Kg,
    pub fire_wood_per_hour: Kg,
    pub campfire_wood_per_hour: Kg,
    pub water_base_ml_per_day: Ml,
    pub water_extra_ml_per_kcal: Ml,
    pub drink_ml_per_second: Ml,
    pub drink_stop_ml: Ml,
    pub thirst_body_per_mille: PerMille,
    pub urgent_thirst_body_per_mille: PerMille,
    pub fatal_water_loss_body_per_mille: PerMille,
    pub berry_loss_per_mille_per_day: PerMille,
    pub nut_loss_per_mille_per_day: PerMille,
    pub tie_fade_per_million_per_day: i32,
    pub invent_per_million_per_hour: i32,

    // Year-anchored biological/ecological yields & rates
    pub berry_thicket_kcal_per_year: Kcal,
    pub hazel_thicket_kcal_per_year: Kcal,
    pub berry_thicket_wood_regrowth_kg_per_year: Kg,
    pub stand_deadfall_kg_per_year: Kg,
    pub fish_growth_percent_per_year: i32,
    pub berry_year_factors: CropFactors,
    pub hazel_year_factors: CropFactors,

    // Body energy reserves
    pub reserve_max_kcal: Kcal,
    pub initial_reserve_kcal: Kcal,
    pub hungry_below_kcal: Kcal,
    pub satiated_at_kcal: Kcal,
    pub fecund_reserve_kcal: Kcal,
}

impl Default for ValleyConfig {
    fn default() -> Self {
        Self {
            seed: 20_260_813,
            days_per_year: 90,
            founders: 40,
            scattered: true,
            valley_size_cm: Cm(400_000),
            terrain_cell_cm: Cm(500),
            chunk_cm: Cm(20_000),
            start_area_cm: Cm(80_000),
            start_spacing_cm: Cm(5_000),
            reach_cm: Cm(100),
            perception_radius_cm: Cm(2_500),
            sight_radius_cm: Cm(100_000),
            resurvey_cm: Cm(10_000),
            explore_range_cm: Cm(150_000),
            arrival_per_mille: PerMille(330),

            dawn_hour: 6,
            dusk_hour: 18,
            dusk_margin_minutes: Minute(30),
            berry_season: SeasonWindow {
                start_per_mille: PerMille(330),
                end_per_mille: PerMille(450),
            },
            nut_season: SeasonWindow {
                start_per_mille: PerMille(450),
                end_per_mille: PerMille(580),
            },

            way_recheck_minutes: Minute(1_440),
            pair_familiarity_minutes: Minute(10_080),
            kin_goodwill_minutes: Minute(1_440),
            log_chop_minutes: Minute(30),
            practice_minutes_per_day: Minute(60),
            climb_minutes_per_metre: Minute(1),
            berry_shelf_life_hours: 48,
            nut_shelf_life_hours: 8_760,
            fish_shelf_life_hours: 24,
            terms_memory_hours: 24,
            hut_log_days: 60,
            leisure_walk_days: 7,
            wood_stock_nights: 2,

            tree_regrowth_years: 20,
            experience_half_years: 10,
            solid_food_milli_years: 500,
            weaning_milli_years: 3_000,
            amenorrhea_milli_years: 2_000,
            pregnancy_milli_years: 750,
            pair_from_years: 15,
            last_birth_years: 45,

            walk_cm_per_second: Cm(125),
            load_slowdown_per_mille: PerMille(75),
            reference_body_kg: Kg(60),
            sleep_kcal_per_hour: Kcal(60),
            fire_sleep_kcal_per_hour: Kcal(70),
            hut_sleep_kcal_per_hour: Kcal(75),
            cold_sleep_kcal_per_hour: Kcal(90),
            rest_kcal_per_hour: Kcal(90),
            walk_kcal_per_hour: Kcal(250),
            pick_kcal_per_hour: Kcal(200),
            gather_kcal_per_hour: Kcal(250),
            chop_kcal_per_hour: Kcal(360),
            make_kcal_per_hour: Kcal(150),
            berry_kcal_per_hour: Kcal(1_200),
            nut_kcal_per_hour: Kcal(3_500),
            fish_kcal_per_hour: Kcal(600),
            store_kcal_per_hour: Kcal(6_000),
            store_kcal_per_day: Kcal(2_500),
            pregnancy_kcal_per_day: Kcal(300),
            wood_per_hour: Kg(15),
            fire_wood_per_hour: Kg(1),
            campfire_wood_per_hour: Kg(1),
            water_base_ml_per_day: Ml(2_000),
            water_extra_ml_per_kcal: Ml(1),
            drink_ml_per_second: Ml(10),
            drink_stop_ml: Ml(100),
            thirst_body_per_mille: PerMille(10),
            urgent_thirst_body_per_mille: PerMille(30),
            fatal_water_loss_body_per_mille: PerMille(100),
            berry_loss_per_mille_per_day: PerMille(48),
            nut_loss_per_mille_per_day: PerMille(48),
            tie_fade_per_million_per_day: 3_844,
            invent_per_million_per_hour: 556,

            berry_thicket_kcal_per_year: Kcal(5_400),
            hazel_thicket_kcal_per_year: Kcal(150_000),
            berry_thicket_wood_regrowth_kg_per_year: Kg(12),
            stand_deadfall_kg_per_year: Kg(60),
            fish_growth_percent_per_year: 40,
            berry_year_factors: CropFactors {
                poor: PerMille(500),
                normal: PerMille(1_000),
                good: PerMille(1_400),
            },
            hazel_year_factors: CropFactors {
                poor: PerMille(300),
                normal: PerMille(1_000),
                good: PerMille(1_600),
            },

            reserve_max_kcal: Kcal(70_000),
            initial_reserve_kcal: Kcal(66_000),
            hungry_below_kcal: Kcal(64_000),
            satiated_at_kcal: Kcal(68_000),
            fecund_reserve_kcal: Kcal(56_000),
        }
    }
}

/// Complete declarative table of every timing and rate setting on [`ValleyConfig`].
pub const TIMING_SPECS: &[TimingSpec] = &[
    TimingSpec {
        name: "days_per_year",
        anchor: Anchor::Year,
        scale: TimingScale::YearLengthDays,
        min: 8,
        max: 365,
        default: 90,
        get: |c| i64::from(c.days_per_year),
    },
    TimingSpec {
        name: "dusk_margin_minutes",
        anchor: Anchor::Day,
        scale: TimingScale::FixedMinutes,
        min: 0,
        max: 240,
        default: 30,
        get: |c| c.dusk_margin_minutes.0,
    },
    TimingSpec {
        name: "way_recheck_minutes",
        anchor: Anchor::Day,
        scale: TimingScale::FixedMinutes,
        min: 1,
        max: 100_800,
        default: 1_440,
        get: |c| c.way_recheck_minutes.0,
    },
    TimingSpec {
        name: "pair_familiarity_minutes",
        anchor: Anchor::Day,
        scale: TimingScale::FixedMinutes,
        min: 0,
        max: 1_000_000,
        default: 10_080,
        get: |c| c.pair_familiarity_minutes.0,
    },
    TimingSpec {
        name: "kin_goodwill_minutes",
        anchor: Anchor::Day,
        scale: TimingScale::FixedMinutes,
        min: 0,
        max: 100_000,
        default: 1_440,
        get: |c| c.kin_goodwill_minutes.0,
    },
    TimingSpec {
        name: "log_chop_minutes",
        anchor: Anchor::Day,
        scale: TimingScale::FixedMinutes,
        min: 1,
        max: 600,
        default: 30,
        get: |c| c.log_chop_minutes.0,
    },
    TimingSpec {
        name: "practice_minutes_per_day",
        anchor: Anchor::Day,
        scale: TimingScale::FixedMinutes,
        min: 0,
        max: 1_440,
        default: 60,
        get: |c| c.practice_minutes_per_day.0,
    },
    TimingSpec {
        name: "climb_minutes_per_metre",
        anchor: Anchor::Day,
        scale: TimingScale::FixedMinutes,
        min: 0,
        max: 60,
        default: 1,
        get: |c| c.climb_minutes_per_metre.0,
    },
    TimingSpec {
        name: "berry_shelf_life_hours",
        anchor: Anchor::Day,
        scale: TimingScale::FixedHours,
        min: 0,
        max: 8_760,
        default: 48,
        get: |c| i64::from(c.berry_shelf_life_hours),
    },
    TimingSpec {
        name: "nut_shelf_life_hours",
        anchor: Anchor::Day,
        scale: TimingScale::FixedHours,
        min: 1,
        max: 87_600,
        default: 8_760,
        get: |c| i64::from(c.nut_shelf_life_hours),
    },
    TimingSpec {
        name: "fish_shelf_life_hours",
        anchor: Anchor::Day,
        scale: TimingScale::FixedHours,
        min: 0,
        max: 720,
        default: 24,
        get: |c| i64::from(c.fish_shelf_life_hours),
    },
    TimingSpec {
        name: "terms_memory_hours",
        anchor: Anchor::Day,
        scale: TimingScale::FixedHours,
        min: 0,
        max: 8_760,
        default: 24,
        get: |c| i64::from(c.terms_memory_hours),
    },
    TimingSpec {
        name: "hut_log_days",
        anchor: Anchor::Day,
        scale: TimingScale::FixedDays,
        min: 1,
        max: 3_650,
        default: 60,
        get: |c| i64::from(c.hut_log_days),
    },
    TimingSpec {
        name: "leisure_walk_days",
        anchor: Anchor::Day,
        scale: TimingScale::FixedDays,
        min: 1,
        max: 365,
        default: 7,
        get: |c| i64::from(c.leisure_walk_days),
    },
    TimingSpec {
        name: "wood_stock_nights",
        anchor: Anchor::Day,
        scale: TimingScale::FixedDays,
        min: 1,
        max: 365,
        default: 2,
        get: |c| i64::from(c.wood_stock_nights),
    },
    TimingSpec {
        name: "berry_season_span_per_mille",
        anchor: Anchor::Year,
        scale: TimingScale::SeasonSpanPerMille,
        min: 1,
        max: 1_000,
        default: 120,
        get: |c| i64::from(c.berry_season.end_per_mille.0 - c.berry_season.start_per_mille.0),
    },
    TimingSpec {
        name: "nut_season_span_per_mille",
        anchor: Anchor::Year,
        scale: TimingScale::SeasonSpanPerMille,
        min: 1,
        max: 1_000,
        default: 130,
        get: |c| i64::from(c.nut_season.end_per_mille.0 - c.nut_season.start_per_mille.0),
    },
    TimingSpec {
        name: "tree_regrowth_years",
        anchor: Anchor::Year,
        scale: TimingScale::YearsToDays,
        min: 1,
        max: 200,
        default: 20,
        get: |c| i64::from(c.tree_regrowth_years),
    },
    TimingSpec {
        name: "experience_half_years",
        anchor: Anchor::Year,
        scale: TimingScale::YearsToDays,
        min: 1,
        max: 100,
        default: 10,
        get: |c| i64::from(c.experience_half_years),
    },
    TimingSpec {
        name: "solid_food_milli_years",
        anchor: Anchor::Year,
        scale: TimingScale::MilliYearsToDays,
        min: 1,
        max: 5_000,
        default: 500,
        get: |c| i64::from(c.solid_food_milli_years),
    },
    TimingSpec {
        name: "weaning_milli_years",
        anchor: Anchor::Year,
        scale: TimingScale::MilliYearsToDays,
        min: 1,
        max: 10_000,
        default: 3_000,
        get: |c| i64::from(c.weaning_milli_years),
    },
    TimingSpec {
        name: "amenorrhea_milli_years",
        anchor: Anchor::Year,
        scale: TimingScale::MilliYearsToDays,
        min: 1,
        max: 10_000,
        default: 2_000,
        get: |c| i64::from(c.amenorrhea_milli_years),
    },
    TimingSpec {
        name: "pregnancy_milli_years",
        anchor: Anchor::Year,
        scale: TimingScale::MilliYearsToDays,
        min: 1,
        max: 5_000,
        default: 750,
        get: |c| i64::from(c.pregnancy_milli_years),
    },
    TimingSpec {
        name: "sleep_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 10,
        max: 500,
        default: 60,
        get: |c| i64::from(c.sleep_kcal_per_hour.0),
    },
    TimingSpec {
        name: "fire_sleep_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 10,
        max: 500,
        default: 70,
        get: |c| i64::from(c.fire_sleep_kcal_per_hour.0),
    },
    TimingSpec {
        name: "hut_sleep_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 10,
        max: 500,
        default: 75,
        get: |c| i64::from(c.hut_sleep_kcal_per_hour.0),
    },
    TimingSpec {
        name: "cold_sleep_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 10,
        max: 1_000,
        default: 90,
        get: |c| i64::from(c.cold_sleep_kcal_per_hour.0),
    },
    TimingSpec {
        name: "rest_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 10,
        max: 500,
        default: 90,
        get: |c| i64::from(c.rest_kcal_per_hour.0),
    },
    TimingSpec {
        name: "walk_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 50,
        max: 2_000,
        default: 250,
        get: |c| i64::from(c.walk_kcal_per_hour.0),
    },
    TimingSpec {
        name: "pick_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 50,
        max: 2_000,
        default: 200,
        get: |c| i64::from(c.pick_kcal_per_hour.0),
    },
    TimingSpec {
        name: "gather_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 50,
        max: 2_000,
        default: 250,
        get: |c| i64::from(c.gather_kcal_per_hour.0),
    },
    TimingSpec {
        name: "chop_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 50,
        max: 2_000,
        default: 360,
        get: |c| i64::from(c.chop_kcal_per_hour.0),
    },
    TimingSpec {
        name: "make_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 50,
        max: 2_000,
        default: 150,
        get: |c| i64::from(c.make_kcal_per_hour.0),
    },
    TimingSpec {
        name: "berry_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 100,
        max: 20_000,
        default: 1_200,
        get: |c| i64::from(c.berry_kcal_per_hour.0),
    },
    TimingSpec {
        name: "nut_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 100,
        max: 50_000,
        default: 3_500,
        get: |c| i64::from(c.nut_kcal_per_hour.0),
    },
    TimingSpec {
        name: "fish_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 100,
        max: 20_000,
        default: 600,
        get: |c| i64::from(c.fish_kcal_per_hour.0),
    },
    TimingSpec {
        name: "store_kcal_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 100,
        max: 50_000,
        default: 6_000,
        get: |c| i64::from(c.store_kcal_per_hour.0),
    },
    TimingSpec {
        name: "store_kcal_per_day",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 0,
        max: 20_000,
        default: 2_500,
        get: |c| i64::from(c.store_kcal_per_day.0),
    },
    TimingSpec {
        name: "pregnancy_kcal_per_day",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 0,
        max: 5_000,
        default: 300,
        get: |c| i64::from(c.pregnancy_kcal_per_day.0),
    },
    TimingSpec {
        name: "wood_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 1,
        max: 500,
        default: 15,
        get: |c| i64::from(c.wood_per_hour.0),
    },
    TimingSpec {
        name: "fire_wood_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 1,
        max: 100,
        default: 1,
        get: |c| i64::from(c.fire_wood_per_hour.0),
    },
    TimingSpec {
        name: "campfire_wood_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 1,
        max: 100,
        default: 1,
        get: |c| i64::from(c.campfire_wood_per_hour.0),
    },
    TimingSpec {
        name: "water_base_ml_per_day",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 100,
        max: 20_000,
        default: 2_000,
        get: |c| i64::from(c.water_base_ml_per_day.0),
    },
    TimingSpec {
        name: "berry_loss_per_mille_per_day",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 0,
        max: 1_000,
        default: 48,
        get: |c| i64::from(c.berry_loss_per_mille_per_day.0),
    },
    TimingSpec {
        name: "nut_loss_per_mille_per_day",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 0,
        max: 1_000,
        default: 48,
        get: |c| i64::from(c.nut_loss_per_mille_per_day.0),
    },
    TimingSpec {
        name: "tie_fade_per_million_per_day",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 0,
        max: 1_000_000,
        default: 3_844,
        get: |c| i64::from(c.tie_fade_per_million_per_day),
    },
    TimingSpec {
        name: "invent_per_million_per_hour",
        anchor: Anchor::Day,
        scale: TimingScale::FixedRate,
        min: 0,
        max: 1_000_000,
        default: 556,
        get: |c| i64::from(c.invent_per_million_per_hour),
    },
    TimingSpec {
        name: "berry_thicket_kcal_per_year",
        anchor: Anchor::Year,
        scale: TimingScale::AnnualYield365,
        min: 0,
        max: 1_000_000,
        default: 5_400,
        get: |c| i64::from(c.berry_thicket_kcal_per_year.0),
    },
    TimingSpec {
        name: "hazel_thicket_kcal_per_year",
        anchor: Anchor::Year,
        scale: TimingScale::AnnualYield365,
        min: 0,
        max: 5_000_000,
        default: 150_000,
        get: |c| i64::from(c.hazel_thicket_kcal_per_year.0),
    },
    TimingSpec {
        name: "berry_thicket_wood_regrowth_kg_per_year",
        anchor: Anchor::Year,
        scale: TimingScale::AnnualYield365,
        min: 0,
        max: 10_000,
        default: 12,
        get: |c| i64::from(c.berry_thicket_wood_regrowth_kg_per_year.0),
    },
    TimingSpec {
        name: "stand_deadfall_kg_per_year",
        anchor: Anchor::Year,
        scale: TimingScale::AnnualYield365,
        min: 0,
        max: 50_000,
        default: 60,
        get: |c| i64::from(c.stand_deadfall_kg_per_year.0),
    },
    TimingSpec {
        name: "fish_growth_percent_per_year",
        anchor: Anchor::Year,
        scale: TimingScale::AnnualRate,
        min: 0,
        max: 500,
        default: 40,
        get: |c| i64::from(c.fish_growth_percent_per_year),
    },
];

impl ValleyConfig {
    /// Validates all declarative timing/rate bounds and cross-field physical constraints.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        for spec in TIMING_SPECS {
            let val = (spec.get)(self);
            if val < spec.min || val > spec.max {
                errors.push(format!(
                    "{} ({}) out of range [{}..={}]",
                    spec.name, val, spec.min, spec.max
                ));
            }
        }

        if self.founders < 1 || self.founders > 1_000 {
            errors.push("founders must be from 1 to 1,000".to_string());
        }
        if !self.scattered && self.founders < 2 {
            errors.push("a grouped start requires at least 2 founders".to_string());
        }

        if self.dawn_hour < 0 || self.dawn_hour >= self.dusk_hour || self.dusk_hour > 24 {
            errors.push("hours must satisfy 0 <= dawn_hour < dusk_hour <= 24".to_string());
        }

        if self.arrival_per_mille.0 < 0 || self.arrival_per_mille.0 > 999 {
            errors.push("arrival_per_mille must be in 0..=999".to_string());
        }

        for (name, window) in [
            ("berry_season", self.berry_season),
            ("nut_season", self.nut_season),
        ] {
            if window.start_per_mille.0 < 0
                || window.start_per_mille >= window.end_per_mille
                || window.end_per_mille.0 > 1_000
            {
                errors.push(format!(
                    "{name} window must satisfy 0 <= start < end <= 1000"
                ));
            }
        }

        if self.solid_food_milli_years > self.weaning_milli_years {
            errors.push("solid_food_milli_years must not exceed weaning_milli_years".to_string());
        }
        if self.pair_from_years < 0 || self.last_birth_years <= self.pair_from_years {
            errors.push("last_birth_years must exceed pair_from_years".to_string());
        }

        if self.hungry_below_kcal <= Kcal(0)
            || self.hungry_below_kcal >= self.satiated_at_kcal
            || self.satiated_at_kcal > self.reserve_max_kcal
        {
            errors.push(
                "thresholds must satisfy 0 < hungry_below_kcal < satiated_at_kcal <= reserve_max_kcal"
                    .to_string(),
            );
        }
        if self.initial_reserve_kcal <= Kcal(0) || self.initial_reserve_kcal > self.reserve_max_kcal
        {
            errors.push("initial_reserve_kcal must be in 1..=reserve_max_kcal".to_string());
        }
        if self.fecund_reserve_kcal < Kcal(0) || self.fecund_reserve_kcal > self.reserve_max_kcal {
            errors.push("fecund_reserve_kcal must be in 0..=reserve_max_kcal".to_string());
        }

        if self.fire_sleep_kcal_per_hour < self.sleep_kcal_per_hour
            || self.hut_sleep_kcal_per_hour < self.fire_sleep_kcal_per_hour
            || self.cold_sleep_kcal_per_hour < self.hut_sleep_kcal_per_hour
        {
            errors.push(
                "sleep costs must satisfy sleep <= fire_sleep <= hut_sleep <= cold_sleep"
                    .to_string(),
            );
        }

        for (name, cost) in [
            ("pick_kcal_per_hour", self.pick_kcal_per_hour),
            ("gather_kcal_per_hour", self.gather_kcal_per_hour),
            ("chop_kcal_per_hour", self.chop_kcal_per_hour),
            ("make_kcal_per_hour", self.make_kcal_per_hour),
        ] {
            if cost <= self.rest_kcal_per_hour {
                errors.push(format!("{name} must exceed rest_kcal_per_hour"));
            }
        }

        if self.reach_cm >= self.perception_radius_cm {
            errors.push("reach_cm must be less than perception_radius_cm".to_string());
        }
        if self.sight_radius_cm < self.perception_radius_cm {
            errors.push("sight_radius_cm must be at least perception_radius_cm".to_string());
        }
        if self.resurvey_cm > self.sight_radius_cm {
            errors.push("resurvey_cm must not exceed sight_radius_cm".to_string());
        }

        if self.terrain_cell_cm <= Cm(0)
            || self.valley_size_cm <= Cm(0)
            || self.valley_size_cm.0 % self.terrain_cell_cm.0 != 0
        {
            errors.push(
                "valley_size_cm must be positive and divisible by terrain_cell_cm".to_string(),
            );
        }
        if self.chunk_cm <= Cm(0) || self.chunk_cm.0 % self.terrain_cell_cm.0 != 0 {
            errors.push("chunk_cm must be a positive multiple of terrain_cell_cm".to_string());
        }
        if self.start_area_cm > self.valley_size_cm || self.start_spacing_cm <= Cm(0) {
            errors
                .push("start_area_cm must fit in valley_size_cm with positive spacing".to_string());
        }

        if self.thirst_body_per_mille >= self.urgent_thirst_body_per_mille
            || self.urgent_thirst_body_per_mille >= self.fatal_water_loss_body_per_mille
        {
            errors.push("water thresholds must satisfy thirsty < urgent < fatal".to_string());
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        assert_eq!(ValleyConfig::default().validate(), Ok(()));
    }

    #[test]
    fn timing_specs_declare_valid_bounds_and_scale_at_least_one_day() {
        let defaults = ValleyConfig::default();

        for spec in TIMING_SPECS {
            assert!(
                spec.min <= spec.default && spec.default <= spec.max,
                "{} default {} outside [{}..={}]",
                spec.name,
                spec.default,
                spec.min,
                spec.max
            );
            assert_eq!(
                (spec.get)(&defaults),
                spec.default,
                "{} ValleyConfig::default() disagrees with TimingSpec::default",
                spec.name
            );

            match spec.scale {
                TimingScale::FixedMinutes
                | TimingScale::FixedHours
                | TimingScale::FixedDays
                | TimingScale::FixedRate => assert_eq!(
                    spec.anchor,
                    Anchor::Day,
                    "{} uses fixed scale so must declare Anchor::Day",
                    spec.name
                ),
                TimingScale::YearLengthDays
                | TimingScale::YearsToDays
                | TimingScale::MilliYearsToDays
                | TimingScale::SeasonSpanPerMille
                | TimingScale::AnnualYield365
                | TimingScale::AnnualRate => {
                    assert_eq!(
                        spec.anchor,
                        Anchor::Year,
                        "{} uses year-scaled unit so must declare Anchor::Year",
                        spec.name
                    );
                }
            }

            for dpy in [8, 90, 365] {
                if let Some(days_default) = spec.scaled_days(spec.default, dpy) {
                    assert!(
                        days_default >= 1,
                        "{} scaled below 1 day at dpy={dpy}: {days_default}",
                        spec.name
                    );
                }
                if let Some(days_min) = spec.scaled_days(spec.min, dpy) {
                    assert!(
                        days_min >= 1,
                        "{} min scaled below 1 day at dpy={dpy}: {days_min}",
                        spec.name
                    );
                }
                if let Some(yield_default) = spec.scaled_annual_365(spec.default, dpy) {
                    assert!(yield_default >= 0);
                    if spec.default > 0 && dpy >= 90 {
                        assert!(
                            yield_default >= 1,
                            "{} annual yield vanished at dpy={dpy}",
                            spec.name
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn season_windows_stay_at_least_one_day_across_year_lengths() {
        let cfg = ValleyConfig::default();
        for dpy in [8, 90, 365] {
            assert!(cfg.berry_season.len_days(dpy) >= 1);
            assert!(cfg.nut_season.len_days(dpy) >= 1);
        }
    }

    #[test]
    fn validation_rejects_out_of_bounds_and_broken_invariants() {
        let bad_days = ValleyConfig {
            days_per_year: 7,
            ..ValleyConfig::default()
        };
        assert!(bad_days.validate().is_err());

        let bad_sleep = ValleyConfig {
            hut_sleep_kcal_per_hour: Kcal(65),
            ..ValleyConfig::default()
        };
        assert!(bad_sleep.validate().is_err());

        let bad_thresholds = ValleyConfig {
            hungry_below_kcal: Kcal(68_000),
            ..ValleyConfig::default()
        };
        assert!(bad_thresholds.validate().is_err());
    }
}
