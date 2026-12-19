//! Declarative configuration schema for Life 19+.
//!
//! Every timing and rate setting explicitly declares [`Anchor::Day`] or [`Anchor::Year`]
//! alongside `(min, max, default)` bounds so generic tests verify ranges and scaling
//! across `days_per_year = 8, 90, 365`.

use crate::geometry::{isqrt_u64, ring_of};
use crate::units::{Cm, Kcal, Kg, Minute, Ml, PerMille};

/// Exact !Kung Siler mean yearly mortality hazards per million for ages `0..=110`
/// (Gurven & Kaplan 2007, Table 2; `b1 = 0.913`), sourced in `docs/CALIBRATION.md`.
pub const DEFAULT_DEATH_PER_MILLION_BY_AGE: [i32; 111] = [
    233_292, 99_845, 46_309, 24_844, 16_251, 12_827, 11_478, 10_964, 10_787, 10_748, 10_767,
    10_812, 10_871, 10_938, 11_012, 11_092, 11_180, 11_274, 11_376, 11_486, 11_605, 11_733, 11_872,
    12_022, 12_184, 12_359, 12_547, 12_751, 12_972, 13_209, 13_466, 13_744, 14_043, 14_367, 14_717,
    15_094, 15_502, 15_942, 16_418, 16_932, 17_487, 18_086, 18_733, 19_432, 20_187, 21_002, 21_883,
    22_834, 23_861, 24_971, 26_169, 27_463, 28_861, 30_371, 32_001, 33_763, 35_665, 37_719, 39_937,
    42_334, 44_922, 47_717, 50_736, 53_997, 57_518, 61_322, 65_429, 69_866, 74_658, 79_833, 85_423,
    91_460, 97_980, 105_022, 112_628, 120_842, 129_715, 139_297, 149_646, 160_823, 172_896,
    185_934, 200_016, 215_226, 231_652, 249_394, 268_555, 289_251, 311_603, 335_743, 361_817,
    389_977, 420_391, 453_239, 488_717, 527_035, 568_419, 613_116, 661_391, 713_530, 769_842,
    830_661, 896_348, 967_294, 1_043_917, 1_126_674, 1_216_055, 1_312_590, 1_416_852, 1_529_460,
    1_651_080,
];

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
            TimingScale::MilliYearsToDays | TimingScale::SeasonSpanPerMille => {
                Some(((value * dpy) / 1_000).max(1))
            }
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

/// Linear bounded mapping from a trait z-score (in thousandths, `-3000..=3000`) to a per-mille factor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraitRule {
    pub base: i32,
    pub effect: i32,
    pub low: i32,
    pub high: i32,
}

/// Child growth shares (per mille of adult measurement) for ages `0..=18`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrowthByAge {
    pub weight: [PerMille; 19],
    pub height: [PerMille; 19],
    pub grip: [PerMille; 19],
}

/// Stone axe technique tree node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxeTechnique {
    pub name: &'static str,
    pub needs: Option<usize>,
    pub hours: i32,
    pub logs: i32,
}

const TECHNIQUE_NAMES: [&str; 3] = ["flaked", "tranchet", "ground"];

const fn pm_array<const N: usize>(vals: [i32; N]) -> [PerMille; N] {
    let mut out = [PerMille::ZERO; N];
    let mut i = 0;
    while i < N {
        out[i] = PerMille(vals[i]);
        i += 1;
    }
    out
}

/// Integer Cholesky factor `L` (in thousandths) for a correlation matrix `size x size`.
pub fn integer_cholesky_matrix<const N: usize>(
    corr: &[[i32; N]; N],
) -> Result<[[i32; N]; N], String> {
    let mut l = [[0i64; N]; N];
    for i in 0..N {
        for j in 0..=i {
            let mut n = 1_000 * i64::from(corr[i][j]);
            for col in 0..j {
                n -= l[i][col] * l[j][col];
            }
            if i == j {
                if n <= 0 {
                    return Err("correlation matrix must be positive definite".to_string());
                }
                let root = isqrt_u64(n as u64) as i64;
                if root == 0 {
                    return Err("correlation matrix must be positive definite".to_string());
                }
                l[i][j] = root;
            } else {
                l[i][j] = n / l[j][j];
            }
        }
    }

    let mut out = [[0i32; N]; N];
    for i in 0..N {
        for j in 0..N {
            out[i][j] = l[i][j] as i32;
        }
    }
    Ok(out)
}

/// Integer Cholesky factor `L` (in thousandths) for a correlation matrix `size x size`
/// defined by upper-triangle pairs in thousandths (`-999..=999`).
pub fn integer_cholesky<const N: usize>(pairs: &[PerMille]) -> Result<[[i32; N]; N], String> {
    let expected = N * (N - 1) / 2;
    if pairs.len() != expected {
        return Err(format!(
            "expected {expected} correlations, got {}",
            pairs.len()
        ));
    }
    let mut corr = [[0i32; N]; N];
    let mut k = 0usize;
    for (i, row) in corr.iter_mut().enumerate() {
        row[i] = 1_000;
    }
    for i in 0..N {
        for j in (i + 1)..N {
            let v = pairs[k].0;
            k += 1;
            if v.abs() > 999 {
                return Err("correlations must be integers from -999 to 999".to_string());
            }
            corr[i][j] = v;
            corr[j][i] = v;
        }
    }
    integer_cholesky_matrix(&corr)
}

/// Complete Life 19 configuration required to build and run a deterministic valley.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValleyConfig {
    pub seed: u32,
    pub days_per_year: i32,
    pub founders: i32,
    pub scattered: bool,

    // World dimensions, mesh & sight
    pub valley_size_cm: Cm,
    pub terrain_cell_cm: Cm,
    pub chunk_cm: Cm,
    pub mesh_max_edge_cm: Cm,
    pub mesh_height_tolerance_cm: Cm,
    pub shore_tolerance_cm: Cm,
    pub start_area_cm: Cm,
    pub start_spacing_cm: Cm,
    pub reach_cm: Cm,
    pub perception_radius_cm: Cm,
    pub talk_radius_cm: Cm,
    pub sight_radius_cm: Cm,
    pub resurvey_cm: Cm,
    pub explore_range_cm: Cm,
    pub company_radius_cm: Cm,
    pub ways_remembered: u32,
    pub ties_remembered: u32,
    pub trust_per_mille: PerMille,
    pub arrival_per_mille: PerMille,

    // Terrain landforms & ground surfaces
    pub relief_cm: Cm,
    pub relief_wavelength_cm: Cm,
    pub ice_flow_control_cm: Cm,
    pub ice_flow_turn_steps: i32,
    pub moraine_belt_count: i32,
    pub moraine_min_half_width_cm: Cm,
    pub moraine_max_half_width_cm: Cm,
    pub moraine_min_height_cm: Cm,
    pub moraine_max_height_cm: Cm,
    pub moraine_min_control_cm: Cm,
    pub moraine_max_control_cm: Cm,
    pub drumlin_count: i32,
    pub drumlin_min_length_cm: Cm,
    pub drumlin_max_length_cm: Cm,
    pub drumlin_min_width_cm: Cm,
    pub drumlin_max_width_cm: Cm,
    pub drumlin_min_height_cm: Cm,
    pub drumlin_max_height_cm: Cm,
    pub drumlin_min_aspect_per_mille: PerMille,
    pub kame_count: i32,
    pub kame_min_radius_cm: Cm,
    pub kame_max_radius_cm: Cm,
    pub kame_min_height_cm: Cm,
    pub kame_max_height_cm: Cm,
    pub hummock_cluster_count: i32,
    pub hummock_count: i32,
    pub hummock_min_width_cm: Cm,
    pub hummock_max_width_cm: Cm,
    pub hummock_min_height_cm: Cm,
    pub hummock_max_height_cm: Cm,
    pub small_kettle_count: i32,
    pub large_kettle_count: i32,
    pub small_kettle_min_radius_cm: Cm,
    pub small_kettle_max_radius_cm: Cm,
    pub large_kettle_min_radius_cm: Cm,
    pub large_kettle_max_radius_cm: Cm,
    pub kettle_depth_per_mille: PerMille,
    pub kettle_max_depth_cm: Cm,
    pub tunnel_valley_count: i32,
    pub tunnel_valley_min_width_cm: Cm,
    pub tunnel_valley_max_width_cm: Cm,
    pub tunnel_valley_min_depth_cm: Cm,
    pub tunnel_valley_max_depth_cm: Cm,
    pub tunnel_valley_min_control_cm: Cm,
    pub tunnel_valley_max_control_cm: Cm,
    pub micro_coarse_wavelength_cm: Cm,
    pub micro_coarse_amplitude_cm: Cm,
    pub micro_fine_wavelength_cm: Cm,
    pub micro_fine_amplitude_cm: Cm,
    pub dirt_slope_percent: i32,
    pub stone_slope_percent: i32,
    pub dirt_curvature_cm: Cm,
    pub grass_terrain_percent: i32,
    pub dirt_terrain_percent: i32,
    pub stone_terrain_percent: i32,
    pub moderate_slowdown_per_mille: PerMille,
    pub steep_down_slowdown_per_mille: PerMille,

    // Hydrology & fish
    pub river_catchment_m2: i32,
    pub river_depth_cm: Cm,
    pub drink_bank_height_cm: Cm,
    pub fish_min_area_m2: i32,
    pub fish_kg_per_hectare: i32,
    pub initial_water_deficit_ml: Ml,

    // Places, wood, huts & axes
    pub thicket_count: i32,
    pub thicket_radius_cm: Cm,
    pub hazel_thicket_count: i32,
    pub hazel_thicket_radius_cm: Cm,
    pub stand_count: i32,
    pub stand_radius_cm: Cm,
    pub outcrop_count: i32,
    pub outcrop_radius_cm: Cm,
    pub site_spacing_cm: Cm,
    pub site_margin_cm: Cm,
    pub camp_clearing_cm: Cm,
    pub hut_ring_cm: Cm,
    pub berry_thicket_wood_kg: Kg,
    pub stand_wood_kg: Kg,
    pub stand_logs: i32,
    pub outcrop_stones: i32,
    pub fell_wood: Kg,
    pub wood_load: Kg,
    pub logs_per_tree: i32,
    pub log_kg: Kg,
    pub hut_logs: i32,
    pub axe_wood: Kg,
    pub axe_trade: bool,
    pub berry_kcal_per_kg: Kcal,
    pub nut_kcal_per_kg: Kcal,
    pub fish_kcal_per_kg: Kcal,

    // Bodies & personality
    pub woman_height_cm: Cm,
    pub man_height_cm: Cm,
    pub height_sd_cm: Cm,
    pub woman_weight_kg: Kg,
    pub man_weight_kg: Kg,
    pub weight_sd_kg: Kg,
    pub woman_grip_kg: Kg,
    pub man_grip_kg: Kg,
    pub grip_sd_kg: Kg,
    pub height_weight_per_mille: PerMille,
    pub height_grip_per_mille: PerMille,
    pub weight_grip_per_mille: PerMille,
    pub trait_correlations_per_mille: [PerMille; 10],
    pub reference_body_kg: Kg,
    pub reference_grip_kg: Kg,
    pub extraversion_rule: TraitRule,
    pub agreeableness_rule: TraitRule,
    pub agreeableness_give_rule: TraitRule,
    pub conscientiousness_rule: TraitRule,
    pub neuroticism_rule: TraitRule,
    pub openness_rule: TraitRule,
    pub openness_expect_rule: TraitRule,
    pub openness_invent_rule: TraitRule,
    pub conscientiousness_practice_rule: TraitRule,

    // Skills & axe techniques
    pub skill_floor_percent: i32,
    pub skill_ceiling_percent: i32,
    pub forage_half_hours: i32,
    pub wood_half_hours: i32,
    pub craft_half_hours: i32,
    pub transfer_per_mille: PerMille,
    pub talent_rule: TraitRule,
    pub founder_forage_hours: i32,
    pub founder_wood_hours: i32,
    pub founder_craft_hours: i32,
    pub founder_tranchet_per_mille: PerMille,
    pub founder_ground_per_mille: PerMille,
    pub axe_techniques: [AxeTechnique; 3],
    pub attempt_half_percent: i32,

    // Generations & age tables
    pub founder_age_years: (i32, i32),
    pub growth_by_age: GrowthByAge,
    pub metabolism_by_age: [PerMille; 19],
    pub walk_by_age: [PerMille; 16],
    pub work_by_age: [PerMille; 19],
    pub range_by_age: Vec<Cm>,
    pub carry_below_per_mille: PerMille,
    pub feed_kcal: Kcal,
    pub milk_ml_per_thousand_kcal: Ml,
    pub fecund_per_mille_per_cycle: PerMille,
    pub death_per_million_by_age: [i32; 111],

    // Calendar windows & daylight (Year-anchored seasons, Day-anchored clock hours)
    pub dawn_hour: i32,
    pub dusk_hour: i32,
    pub dusk_margin_minutes: Minute,
    pub berry_season: SeasonWindow,
    pub nut_season: SeasonWindow,
    pub poor_year_per_mille: PerMille,
    pub good_year_per_mille: PerMille,

    // Day-anchored durations
    pub way_recheck_minutes: Minute,
    pub pair_familiarity_minutes: Minute,
    pub kin_goodwill_minutes: Minute,
    pub refusal_grievance_minutes: Minute,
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
            mesh_max_edge_cm: Cm(4_000),
            mesh_height_tolerance_cm: Cm(100),
            shore_tolerance_cm: Cm(100),
            start_area_cm: Cm(80_000),
            start_spacing_cm: Cm(5_000),
            reach_cm: Cm(100),
            perception_radius_cm: Cm(2_500),
            talk_radius_cm: Cm(2_000),
            sight_radius_cm: Cm(100_000),
            resurvey_cm: Cm(10_000),
            explore_range_cm: Cm(150_000),
            company_radius_cm: Cm(60_000),
            ways_remembered: 64,
            ties_remembered: 150,
            trust_per_mille: PerMille(100),
            arrival_per_mille: PerMille(330),

            relief_cm: Cm(3_500),
            relief_wavelength_cm: Cm(120_000),
            ice_flow_control_cm: Cm(100_000),
            ice_flow_turn_steps: 2,
            moraine_belt_count: 3,
            moraine_min_half_width_cm: Cm(5_000),
            moraine_max_half_width_cm: Cm(18_000),
            moraine_min_height_cm: Cm(800),
            moraine_max_height_cm: Cm(2_200),
            moraine_min_control_cm: Cm(15_000),
            moraine_max_control_cm: Cm(30_000),
            drumlin_count: 56,
            drumlin_min_length_cm: Cm(20_000),
            drumlin_max_length_cm: Cm(70_000),
            drumlin_min_width_cm: Cm(5_000),
            drumlin_max_width_cm: Cm(18_000),
            drumlin_min_height_cm: Cm(500),
            drumlin_max_height_cm: Cm(1_800),
            drumlin_min_aspect_per_mille: PerMille(3_000),
            kame_count: 18,
            kame_min_radius_cm: Cm(4_000),
            kame_max_radius_cm: Cm(12_000),
            kame_min_height_cm: Cm(500),
            kame_max_height_cm: Cm(1_500),
            hummock_cluster_count: 4,
            hummock_count: 240,
            hummock_min_width_cm: Cm(1_500),
            hummock_max_width_cm: Cm(5_000),
            hummock_min_height_cm: Cm(200),
            hummock_max_height_cm: Cm(700),
            small_kettle_count: 64,
            large_kettle_count: 12,
            small_kettle_min_radius_cm: Cm(1_500),
            small_kettle_max_radius_cm: Cm(5_500),
            large_kettle_min_radius_cm: Cm(6_000),
            large_kettle_max_radius_cm: Cm(20_000),
            kettle_depth_per_mille: PerMille(125),
            kettle_max_depth_cm: Cm(1_200),
            tunnel_valley_count: 2,
            tunnel_valley_min_width_cm: Cm(12_000),
            tunnel_valley_max_width_cm: Cm(35_000),
            tunnel_valley_min_depth_cm: Cm(600),
            tunnel_valley_max_depth_cm: Cm(2_000),
            tunnel_valley_min_control_cm: Cm(20_000),
            tunnel_valley_max_control_cm: Cm(40_000),
            micro_coarse_wavelength_cm: Cm(6_000),
            micro_coarse_amplitude_cm: Cm(250),
            micro_fine_wavelength_cm: Cm(1_500),
            micro_fine_amplitude_cm: Cm(70),
            dirt_slope_percent: 10,
            stone_slope_percent: 30,
            dirt_curvature_cm: Cm(40),
            grass_terrain_percent: 120,
            dirt_terrain_percent: 120,
            stone_terrain_percent: 150,
            moderate_slowdown_per_mille: PerMille(1_300),
            steep_down_slowdown_per_mille: PerMille(1_300),

            river_catchment_m2: 250_000,
            river_depth_cm: Cm(50),
            drink_bank_height_cm: Cm(100),
            fish_min_area_m2: 1_000,
            fish_kg_per_hectare: 100,
            initial_water_deficit_ml: Ml(0),

            thicket_count: 800,
            thicket_radius_cm: Cm(1_200),
            hazel_thicket_count: 800,
            hazel_thicket_radius_cm: Cm(2_000),
            stand_count: 300,
            stand_radius_cm: Cm(1_500),
            outcrop_count: 100,
            outcrop_radius_cm: Cm(1_000),
            site_spacing_cm: Cm(5_000),
            site_margin_cm: Cm(3_000),
            camp_clearing_cm: Cm(4_000),
            hut_ring_cm: Cm(700),
            berry_thicket_wood_kg: Kg(120),
            stand_wood_kg: Kg(300),
            stand_logs: 36,
            outcrop_stones: 60,
            fell_wood: Kg(10),
            wood_load: Kg(30),
            logs_per_tree: 3,
            log_kg: Kg(35),
            hut_logs: 23,
            axe_wood: Kg(1),
            axe_trade: true,
            berry_kcal_per_kg: Kcal(600),
            nut_kcal_per_kg: Kcal(2_500),
            fish_kcal_per_kg: Kcal(600),

            woman_height_cm: Cm(154),
            man_height_cm: Cm(165),
            height_sd_cm: Cm(6),
            woman_weight_kg: Kg(52),
            man_weight_kg: Kg(62),
            weight_sd_kg: Kg(6),
            woman_grip_kg: Kg(24),
            man_grip_kg: Kg(38),
            grip_sd_kg: Kg(6),
            height_weight_per_mille: PerMille(550),
            height_grip_per_mille: PerMille(350),
            weight_grip_per_mille: PerMille(400),
            trait_correlations_per_mille: pm_array([
                200, 430, 210, -170, 290, 430, -430, 260, -360, -360,
            ]),
            reference_body_kg: Kg(60),
            reference_grip_kg: Kg(31),
            extraversion_rule: TraitRule {
                base: 1_000,
                effect: 500,
                low: 0,
                high: 2_000,
            },
            agreeableness_rule: TraitRule {
                base: 500,
                effect: 250,
                low: 100,
                high: 900,
            },
            agreeableness_give_rule: TraitRule {
                base: 1_000,
                effect: 500,
                low: 0,
                high: 2_000,
            },
            conscientiousness_rule: TraitRule {
                base: 1_000,
                effect: 250,
                low: 500,
                high: 1_750,
            },
            neuroticism_rule: TraitRule {
                base: 1_000,
                effect: 500,
                low: 0,
                high: 4_000,
            },
            openness_rule: TraitRule {
                base: 1_000,
                effect: 500,
                low: 250,
                high: 3_000,
            },
            openness_expect_rule: TraitRule {
                base: 750,
                effect: 250,
                low: 250,
                high: 1_000,
            },
            openness_invent_rule: TraitRule {
                base: 1_000,
                effect: 1_000,
                low: 0,
                high: 3_000,
            },
            conscientiousness_practice_rule: TraitRule {
                base: 1_000,
                effect: 750,
                low: 0,
                high: 3_000,
            },

            skill_floor_percent: 50,
            skill_ceiling_percent: 150,
            forage_half_hours: 16_000,
            wood_half_hours: 5_000,
            craft_half_hours: 300,
            transfer_per_mille: PerMille(300),
            talent_rule: TraitRule {
                base: 1_000,
                effect: 250,
                low: 250,
                high: 1_750,
            },
            founder_forage_hours: 16_425,
            founder_wood_hours: 5_475,
            founder_craft_hours: 150,
            founder_tranchet_per_mille: PerMille(250),
            founder_ground_per_mille: PerMille(100),
            axe_techniques: [
                AxeTechnique {
                    name: "flaked",
                    needs: None,
                    hours: 1,
                    logs: 10,
                },
                AxeTechnique {
                    name: "tranchet",
                    needs: Some(0),
                    hours: 2,
                    logs: 30,
                },
                AxeTechnique {
                    name: "ground",
                    needs: Some(0),
                    hours: 50,
                    logs: 200,
                },
            ],
            attempt_half_percent: 15,

            founder_age_years: (18, 35),
            growth_by_age: GrowthByAge {
                weight: pm_array([
                    60, 170, 210, 240, 270, 300, 330, 370, 410, 450, 490, 540, 600, 670, 740, 810,
                    880, 940, 1_000,
                ]),
                height: pm_array([
                    320, 470, 540, 600, 650, 690, 730, 760, 790, 820, 840, 870, 900, 930, 960, 980,
                    990, 1_000, 1_000,
                ]),
                grip: pm_array([
                    30, 60, 90, 120, 150, 180, 220, 260, 300, 340, 390, 440, 500, 580, 660, 750,
                    840, 920, 1_000,
                ]),
            },
            metabolism_by_age: pm_array([
                2_900, 2_200, 2_100, 2_050, 2_000, 2_000, 1_950, 1_900, 1_800, 1_750, 1_700, 1_600,
                1_550, 1_450, 1_350, 1_250, 1_150, 1_050, 1_000,
            ]),
            walk_by_age: pm_array([
                0, 100, 300, 450, 550, 620, 680, 740, 790, 840, 880, 910, 940, 960, 980, 1_000,
            ]),
            work_by_age: pm_array([
                0, 0, 0, 100, 150, 200, 250, 300, 350, 400, 450, 500, 550, 600, 700, 800, 870, 940,
                1_000,
            ]),
            range_by_age: vec![
                Cm(30_000),
                Cm(40_000),
                Cm(50_000),
                Cm(70_000),
                Cm(90_000),
                Cm(120_000),
                Cm(150_000),
                Cm(200_000),
                Cm(300_000),
            ],
            carry_below_per_mille: PerMille(450),
            feed_kcal: Kcal(400),
            milk_ml_per_thousand_kcal: Ml(1_500),
            fecund_per_mille_per_cycle: PerMille(200),
            death_per_million_by_age: DEFAULT_DEATH_PER_MILLION_BY_AGE,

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
            poor_year_per_mille: PerMille(250),
            good_year_per_mille: PerMille(250),

            way_recheck_minutes: Minute(1_440),
            pair_familiarity_minutes: Minute(10_080),
            kin_goodwill_minutes: Minute(1_440),
            refusal_grievance_minutes: Minute(60),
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
        min: 1,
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
        name: "refusal_grievance_minutes",
        anchor: Anchor::Day,
        scale: TimingScale::FixedMinutes,
        min: 0,
        max: 100_000,
        default: 60,
        get: |c| c.refusal_grievance_minutes.0,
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
        name: "forage_half_hours",
        anchor: Anchor::Day,
        scale: TimingScale::FixedHours,
        min: 1,
        max: 200_000,
        default: 16_000,
        get: |c| i64::from(c.forage_half_hours),
    },
    TimingSpec {
        name: "wood_half_hours",
        anchor: Anchor::Day,
        scale: TimingScale::FixedHours,
        min: 1,
        max: 200_000,
        default: 5_000,
        get: |c| i64::from(c.wood_half_hours),
    },
    TimingSpec {
        name: "craft_half_hours",
        anchor: Anchor::Day,
        scale: TimingScale::FixedHours,
        min: 1,
        max: 200_000,
        default: 300,
        get: |c| i64::from(c.craft_half_hours),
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
    /// Flat 800 m valley with 8 founders and zero relief/landforms (`FLAT_LAND` test fixture).
    pub fn flat_land() -> Self {
        Self {
            founders: 8,
            valley_size_cm: Cm(80_000),
            thicket_count: 32,
            hazel_thicket_count: 32,
            stand_count: 12,
            outcrop_count: 4,
            relief_cm: Cm(0),
            moraine_belt_count: 0,
            drumlin_count: 0,
            kame_count: 0,
            hummock_cluster_count: 0,
            hummock_count: 0,
            small_kettle_count: 0,
            large_kettle_count: 0,
            tunnel_valley_count: 0,
            micro_coarse_amplitude_cm: Cm(0),
            micro_fine_amplitude_cm: Cm(0),
            start_area_cm: Cm(80_000),
            relief_wavelength_cm: Cm(80_000),
            ..Self::default()
        }
    }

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

        self.validate_seasons_and_generations(&mut errors);
        self.validate_terrain_and_mesh(&mut errors);
        self.validate_places_and_work(&mut errors);
        self.validate_bodies_and_skills(&mut errors);

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    fn validate_seasons_and_generations(&self, errors: &mut Vec<String>) {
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

        for (name, factors) in [
            ("berry_year_factors", self.berry_year_factors),
            ("hazel_year_factors", self.hazel_year_factors),
        ] {
            if factors.poor.0 < 0 || factors.poor > factors.normal || factors.normal > factors.good
            {
                errors.push(format!(
                    "{name} must be non-negative and rising poor <= normal <= good"
                ));
            }
        }
        if self.poor_year_per_mille.0 < 0
            || self.good_year_per_mille.0 < 0
            || self.poor_year_per_mille.0 + self.good_year_per_mille.0 > 1_000
        {
            errors
                .push("poor_year_per_mille + good_year_per_mille must be in 0..=1000".to_string());
        }

        let (age_min, age_max) = self.founder_age_years;
        if age_min > age_max {
            errors.push("founder_age_years must satisfy min <= max".to_string());
        } else if age_min < self.pair_from_years {
            errors.push("founder_age_years must start at pair_from_years or later".to_string());
        }

        check_age_table(
            "growth_by_age.weight",
            &self.growth_by_age.weight,
            1,
            1_000,
            true,
            errors,
        );
        check_age_table(
            "growth_by_age.height",
            &self.growth_by_age.height,
            1,
            1_000,
            true,
            errors,
        );
        check_age_table(
            "growth_by_age.grip",
            &self.growth_by_age.grip,
            1,
            1_000,
            true,
            errors,
        );
        check_age_table(
            "metabolism_by_age",
            &self.metabolism_by_age,
            1,
            5_000,
            false,
            errors,
        );
        check_age_table("walk_by_age", &self.walk_by_age, 0, 1_000, true, errors);
        check_age_table("work_by_age", &self.work_by_age, 0, 1_000, true, errors);

        if self.range_by_age.iter().any(|r| r.0 < 0) {
            errors.push("range_by_age entries must not be negative".to_string());
        }
        if self.carry_below_per_mille.0 < 0 || self.carry_below_per_mille.0 > 1_000 {
            errors.push("carry_below_per_mille must be in 0..=1000".to_string());
        }
        if self.solid_food_milli_years > self.weaning_milli_years {
            errors.push("solid_food_milli_years must not exceed weaning_milli_years".to_string());
        }
        if self.pair_from_years < 0 || self.last_birth_years <= self.pair_from_years {
            errors.push("last_birth_years must exceed pair_from_years".to_string());
        }
        if self.fecund_per_mille_per_cycle.0 < 0 || self.fecund_per_mille_per_cycle.0 > 1_000 {
            errors.push("fecund_per_mille_per_cycle must be in 0..=1000".to_string());
        }
        if self.feed_kcal.0 < 1 || self.milk_ml_per_thousand_kcal.0 < 0 {
            errors.push(
                "feed_kcal must be positive and milk_ml_per_thousand_kcal non-negative".to_string(),
            );
        }
        if self.death_per_million_by_age.iter().any(|&v| v < 0) {
            errors.push("death_per_million_by_age entries must not be negative".to_string());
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
    }

    fn validate_terrain_and_mesh(&self, errors: &mut Vec<String>) {
        if self.terrain_cell_cm <= Cm(0)
            || self.valley_size_cm <= Cm(0)
            || self.valley_size_cm.0 % self.terrain_cell_cm.0 != 0
        {
            errors.push(
                "valley_size_cm must be positive and divisible by terrain_cell_cm".to_string(),
            );
        } else {
            if self.terrain_cell_cm.0 % 100 != 0
                || self.valley_size_cm.0 / self.terrain_cell_cm.0 > 2_000
            {
                errors.push(
                    "water grids require whole-metre cells and at most 2000 cells per side"
                        .to_string(),
                );
            }
            for (name, wavelength) in [
                ("relief_wavelength_cm", self.relief_wavelength_cm),
                ("ice_flow_control_cm", self.ice_flow_control_cm),
                (
                    "micro_coarse_wavelength_cm",
                    self.micro_coarse_wavelength_cm,
                ),
                ("micro_fine_wavelength_cm", self.micro_fine_wavelength_cm),
            ] {
                if wavelength <= Cm(0) || wavelength.0 % self.terrain_cell_cm.0 != 0 {
                    errors.push(format!(
                        "{name} must be a positive multiple of terrain_cell_cm"
                    ));
                }
            }
            if self.mesh_max_edge_cm <= Cm(0)
                || self.mesh_max_edge_cm.0 % self.terrain_cell_cm.0 != 0
            {
                errors.push(
                    "mesh_max_edge_cm must be terrain_cell_cm times a power of two".to_string(),
                );
            } else {
                let squares = self.mesh_max_edge_cm.0 / self.terrain_cell_cm.0;
                if squares < 1 || (squares & (squares - 1)) != 0 {
                    errors.push(
                        "mesh_max_edge_cm must be terrain_cell_cm times a power of two".to_string(),
                    );
                }
                if self.valley_size_cm.0 % self.mesh_max_edge_cm.0 != 0 {
                    errors.push("mesh_max_edge_cm must divide valley_size_cm".to_string());
                }
                if self.chunk_cm <= Cm(0) || self.chunk_cm.0 % self.mesh_max_edge_cm.0 != 0 {
                    errors.push("chunk_cm must be a multiple of mesh_max_edge_cm".to_string());
                }
            }
        }

        if self.mesh_height_tolerance_cm <= Cm(0) || self.shore_tolerance_cm <= Cm(0) {
            errors.push("mesh tolerances must be positive".to_string());
        }

        for (name, min, max) in [
            (
                "moraine_half_width_cm",
                self.moraine_min_half_width_cm,
                self.moraine_max_half_width_cm,
            ),
            (
                "moraine_height_cm",
                self.moraine_min_height_cm,
                self.moraine_max_height_cm,
            ),
            (
                "moraine_control_cm",
                self.moraine_min_control_cm,
                self.moraine_max_control_cm,
            ),
            (
                "drumlin_length_cm",
                self.drumlin_min_length_cm,
                self.drumlin_max_length_cm,
            ),
            (
                "drumlin_width_cm",
                self.drumlin_min_width_cm,
                self.drumlin_max_width_cm,
            ),
            (
                "drumlin_height_cm",
                self.drumlin_min_height_cm,
                self.drumlin_max_height_cm,
            ),
            (
                "kame_radius_cm",
                self.kame_min_radius_cm,
                self.kame_max_radius_cm,
            ),
            (
                "kame_height_cm",
                self.kame_min_height_cm,
                self.kame_max_height_cm,
            ),
            (
                "hummock_width_cm",
                self.hummock_min_width_cm,
                self.hummock_max_width_cm,
            ),
            (
                "hummock_height_cm",
                self.hummock_min_height_cm,
                self.hummock_max_height_cm,
            ),
            (
                "small_kettle_radius_cm",
                self.small_kettle_min_radius_cm,
                self.small_kettle_max_radius_cm,
            ),
            (
                "large_kettle_radius_cm",
                self.large_kettle_min_radius_cm,
                self.large_kettle_max_radius_cm,
            ),
            (
                "tunnel_valley_width_cm",
                self.tunnel_valley_min_width_cm,
                self.tunnel_valley_max_width_cm,
            ),
            (
                "tunnel_valley_depth_cm",
                self.tunnel_valley_min_depth_cm,
                self.tunnel_valley_max_depth_cm,
            ),
            (
                "tunnel_valley_control_cm",
                self.tunnel_valley_min_control_cm,
                self.tunnel_valley_max_control_cm,
            ),
        ] {
            if min <= Cm(0) || min > max {
                errors.push(format!("{name}: min must be positive and not exceed max"));
            }
        }

        if self.ice_flow_turn_steps < 0 || self.ice_flow_turn_steps > 4 {
            errors.push("ice_flow_turn_steps must be in 0..=4".to_string());
        }
        if self.drumlin_min_aspect_per_mille.0 < 1_000 {
            errors.push("drumlin_min_aspect_per_mille must be at least 1,000".to_string());
        }
        if self.kettle_depth_per_mille.0 < 0 || self.kettle_depth_per_mille.0 > 1_000 {
            errors.push("kettle_depth_per_mille must be in 0..=1,000".to_string());
        }
        if self.dirt_slope_percent < 0 || self.dirt_slope_percent > self.stone_slope_percent {
            errors.push(
                "dirt_slope_percent must be non-negative and not exceed stone_slope_percent"
                    .to_string(),
            );
        }
        for (name, pct) in [
            ("grass_terrain_percent", self.grass_terrain_percent),
            ("dirt_terrain_percent", self.dirt_terrain_percent),
            ("stone_terrain_percent", self.stone_terrain_percent),
        ] {
            if pct < 100 {
                errors.push(format!("{name} must be at least 100"));
            }
        }
        if self.river_catchment_m2 <= 0
            || self.river_depth_cm <= Cm(0)
            || self.fish_min_area_m2 <= 0
            || self.drink_ml_per_second <= Ml(0)
        {
            errors.push(
                "hydrology catchment, river depth, fish area, and drink rate must be positive"
                    .to_string(),
            );
        }
        if self.drink_bank_height_cm < Cm(0)
            || self.fish_kg_per_hectare < 0
            || self.water_extra_ml_per_kcal < Ml(0)
        {
            errors.push("drink_bank_height_cm, fish_kg_per_hectare, and water_extra_ml_per_kcal must not be negative".to_string());
        }
    }

    fn validate_places_and_work(&self, errors: &mut Vec<String>) {
        if self.thicket_count <= 0
            || self.thicket_radius_cm <= Cm(0)
            || self.hazel_thicket_radius_cm <= Cm(0)
            || self.stand_radius_cm <= Cm(0)
            || self.outcrop_radius_cm <= Cm(0)
            || self.site_spacing_cm <= Cm(0)
            || self.camp_clearing_cm <= Cm(0)
            || self.hut_ring_cm <= Cm(0)
            || self.walk_cm_per_second <= Cm(0)
            || self.reach_cm <= Cm(0)
            || self.perception_radius_cm <= Cm(0)
            || self.talk_radius_cm <= Cm(0)
            || self.sight_radius_cm <= Cm(0)
            || self.resurvey_cm <= Cm(0)
            || self.explore_range_cm <= Cm(0)
            || self.company_radius_cm <= Cm(0)
            || self.stand_wood_kg <= Kg(0)
            || self.stand_logs <= 0
            || self.logs_per_tree <= 0
            || self.log_kg <= Kg(0)
            || self.hut_logs <= 0
            || self.berry_kcal_per_kg <= Kcal(0)
            || self.nut_kcal_per_kg <= Kcal(0)
            || self.fish_kcal_per_kg <= Kcal(0)
        {
            errors.push(
                "positive physical sizes, stocks, speeds, and counts must be > 0".to_string(),
            );
        }

        if self.hazel_thicket_count < 0
            || self.stand_count < 0
            || self.outcrop_count < 0
            || self.site_margin_cm < Cm(0)
            || self.berry_thicket_wood_kg < Kg(0)
            || self.outcrop_stones < 0
            || self.fell_wood < Kg(0)
            || self.wood_load < Kg(0)
            || self.axe_wood < Kg(0)
            || self.load_slowdown_per_mille.0 < 0
        {
            errors.push("non-negative place/load/wood settings must be >= 0".to_string());
        }

        if self.logs_per_tree > 0 && self.stand_logs % self.logs_per_tree != 0 {
            errors.push("stand_logs must be a whole number of logs_per_tree".to_string());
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
        let max_site_radius = self
            .thicket_radius_cm
            .max(self.hazel_thicket_radius_cm)
            .max(self.stand_radius_cm)
            .max(self.outcrop_radius_cm);
        if self.perception_radius_cm <= max_site_radius {
            errors.push("perception_radius_cm must exceed every site radius".to_string());
        }
        if self.site_margin_cm.0.saturating_mul(2) >= self.valley_size_cm.0 {
            errors.push("site_margin_cm must leave room for sites".to_string());
        }
        if self.start_area_cm > self.valley_size_cm || self.start_spacing_cm <= Cm(0) {
            errors
                .push("start_area_cm must fit in valley_size_cm with positive spacing".to_string());
        } else if self.scattered {
            let side = i64::from(self.start_area_cm.0 / self.start_spacing_cm.0) + 1;
            let start_room = side.saturating_mul(side);
            if i64::from(self.founders) > start_room {
                errors.push(format!(
                    "founders ({}) exceeds start area capacity ({start_room})",
                    self.founders
                ));
            }
        } else if self.founders >= 2 {
            let outer = ring_of((self.founders - 1) as usize) * self.hut_ring_cm.0;
            let clear = self.camp_clearing_cm.0 - max_site_radius.0;
            if outer > clear {
                errors.push("grouped band huts must fit inside camp_clearing_cm".to_string());
            }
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

        if self.ways_remembered == 0 || self.ways_remembered > 1_000 {
            errors.push("ways_remembered must be in 1..=1,000".to_string());
        }
        if self.ties_remembered == 0 || self.ties_remembered > 10_000 {
            errors.push("ties_remembered must be in 1..=10,000".to_string());
        }
    }

    fn validate_bodies_and_skills(&self, errors: &mut Vec<String>) {
        for (name, woman, man, sd) in [
            (
                "height_sd_cm",
                self.woman_height_cm.0,
                self.man_height_cm.0,
                self.height_sd_cm.0,
            ),
            (
                "weight_sd_kg",
                self.woman_weight_kg.0,
                self.man_weight_kg.0,
                self.weight_sd_kg.0,
            ),
            (
                "grip_sd_kg",
                self.woman_grip_kg.0,
                self.man_grip_kg.0,
                self.grip_sd_kg.0,
            ),
        ] {
            if sd <= 0 || woman.min(man) - 3 * sd <= 0 {
                errors.push(format!("invalid body means or spread: {name}"));
            }
        }
        if self.reference_body_kg <= Kg(0) || self.reference_grip_kg <= Kg(0) {
            errors.push("reference_body_kg and reference_grip_kg must be positive".to_string());
        }

        let min_weight = self.woman_weight_kg.0.min(self.man_weight_kg.0) - 3 * self.weight_sd_kg.0;
        if min_weight > 0 {
            let thirsty = min_weight * self.thirst_body_per_mille.0;
            let urgent = min_weight * self.urgent_thirst_body_per_mille.0;
            let fatal = min_weight * self.fatal_water_loss_body_per_mille.0;
            if !(0 <= self.initial_water_deficit_ml.0
                && self.initial_water_deficit_ml.0 < thirsty
                && 0 <= self.drink_stop_ml.0
                && self.drink_stop_ml.0 < thirsty
                && thirsty < urgent
                && urgent < fatal)
            {
                errors.push("water deficit and body thirst thresholds must be ordered".to_string());
            }

            let log_speed = (i64::from(self.walk_cm_per_second.0)
                * (1_000 * i64::from(min_weight)
                    - i64::from(self.load_slowdown_per_mille.0) * i64::from(self.log_kg.0)))
            .div_euclid(1_000 * i64::from(min_weight));
            if log_speed < 1 {
                errors.push("a forager must be able to carry a log at >= 1 cm/s".to_string());
            }
        }

        if let Err(e) = integer_cholesky::<3>(&[
            self.height_weight_per_mille,
            self.height_grip_per_mille,
            self.weight_grip_per_mille,
        ]) {
            errors.push(format!("body correlation matrix: {e}"));
        }
        if let Err(e) = integer_cholesky::<5>(&self.trait_correlations_per_mille) {
            errors.push(format!("trait correlation matrix: {e}"));
        }

        for (name, rule) in [
            ("extraversion_rule", self.extraversion_rule),
            ("agreeableness_rule", self.agreeableness_rule),
            ("agreeableness_give_rule", self.agreeableness_give_rule),
            ("conscientiousness_rule", self.conscientiousness_rule),
            ("neuroticism_rule", self.neuroticism_rule),
            ("openness_rule", self.openness_rule),
            ("openness_expect_rule", self.openness_expect_rule),
            ("openness_invent_rule", self.openness_invent_rule),
            (
                "conscientiousness_practice_rule",
                self.conscientiousness_practice_rule,
            ),
        ] {
            if rule.low < 0 || rule.low > rule.high {
                errors.push(format!("invalid {name}: require 0 <= low <= high"));
            }
        }
        if self.talent_rule.low < 1 || self.talent_rule.low > self.talent_rule.high {
            errors.push("invalid talent_rule: require 1 <= low <= high".to_string());
        }

        if self.skill_floor_percent < 1 || self.skill_floor_percent > self.skill_ceiling_percent {
            errors.push(
                "skills must satisfy 1 <= skill_floor_percent <= skill_ceiling_percent".to_string(),
            );
        } else {
            let lowest =
                |base: i32| (i64::from(base) * i64::from(self.skill_floor_percent)).div_euclid(100);
            let highest = |base: i32| {
                (i64::from(base) * i64::from(self.skill_ceiling_percent)).div_euclid(100)
            };
            if lowest(self.wood_per_hour.0) < 1 {
                errors.push("lowest wood gathering rate at skill floor must be >= 1".to_string());
            }
            for (name, rate) in [
                ("berry_kcal_per_hour", self.berry_kcal_per_hour.0),
                ("nut_kcal_per_hour", self.nut_kcal_per_hour.0),
                ("fish_kcal_per_hour", self.fish_kcal_per_hour.0),
            ] {
                if lowest(rate) <= i64::from(self.pick_kcal_per_hour.0) {
                    errors.push(format!(
                        "{name} at skill floor must exceed pick_kcal_per_hour"
                    ));
                }
            }
            let min_wood_minute = (highest(self.wood_per_hour.0) + 59) / 60;
            if min_wood_minute > i64::from(self.stand_wood_kg.0) {
                errors.push(
                    "stand_wood_kg must hold a minute of gathering at fastest rate".to_string(),
                );
            }
            if self.berry_thicket_wood_kg.0 > 0
                && min_wood_minute > i64::from(self.berry_thicket_wood_kg.0)
            {
                errors.push(
                    "berry_thicket_wood_kg must hold a minute of gathering at fastest rate"
                        .to_string(),
                );
            }
        }

        if self.transfer_per_mille.0 < 0 || self.transfer_per_mille.0 > 1_000 {
            errors.push("transfer_per_mille must be in 0..=1,000".to_string());
        }
        if self.founder_forage_hours < 0
            || self.founder_wood_hours < 0
            || self.founder_craft_hours < 0
        {
            errors.push("founder skill hours must not be negative".to_string());
        }
        if self.founder_tranchet_per_mille.0 < 0
            || self.founder_tranchet_per_mille.0 > 1_000
            || self.founder_ground_per_mille.0 < 0
            || self.founder_ground_per_mille.0 > 1_000
        {
            errors.push("founder technique per-mille shares must be in 0..=1,000".to_string());
        }
        if self.attempt_half_percent <= 0 {
            errors.push("attempt_half_percent must be positive".to_string());
        }
        for (idx, tech) in self.axe_techniques.iter().enumerate() {
            let valid_prereq = match (idx, tech.needs) {
                (0, None) => true,
                (i, Some(req)) if i > 0 && req < i => true,
                _ => false,
            };
            if tech.name != TECHNIQUE_NAMES[idx]
                || tech.hours <= 0
                || tech.logs <= 0
                || !valid_prereq
            {
                errors.push(
                    "axe_techniques must be flaked, tranchet, ground in order with valid prerequisites"
                        .to_string(),
                );
                break;
            }
        }
    }
}

fn check_age_table(
    name: &str,
    values: &[PerMille],
    low: i32,
    high: i32,
    rising: bool,
    errors: &mut Vec<String>,
) {
    let valid_range = values.iter().all(|v| v.0 >= low && v.0 <= high);
    let ends_adult = values.last().is_some_and(|v| v.0 == 1_000);
    let monotonic = !rising || values.windows(2).all(|w| w[1] >= w[0]);
    if !valid_range || !ends_adult || !monotonic {
        errors.push(format!(
            "{name} must hold values in {low}..={high} ending at 1,000{}",
            if rising { ", non-decreasing" } else { "" }
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_flat_land_configs_are_valid() {
        assert_eq!(ValleyConfig::default().validate(), Ok(()));
        assert_eq!(ValleyConfig::flat_land().validate(), Ok(()));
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
    fn validation_catches_life19_config_errors() {
        assert!(
            ValleyConfig {
                days_per_year: 7,
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                days_per_year: 366,
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                mesh_max_edge_cm: Cm(3_000),
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                mesh_max_edge_cm: Cm(16_000),
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                stand_logs: 35,
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                founders: 290,
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                founders: 289,
                ..ValleyConfig::default()
            }
            .validate()
            .is_ok()
        );
        assert!(
            ValleyConfig {
                scattered: false,
                founders: 200,
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                hut_sleep_kcal_per_hour: Kcal(65),
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                hungry_below_kcal: Kcal(68_000),
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                fish_kcal_per_hour: Kcal(400),
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ValleyConfig {
                log_kg: Kg(10_000),
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
        // Non-positive-definite correlation matrix must be rejected.
        assert!(
            ValleyConfig {
                height_weight_per_mille: PerMille(900),
                height_grip_per_mille: PerMille(900),
                weight_grip_per_mille: PerMille(-900),
                ..ValleyConfig::default()
            }
            .validate()
            .is_err()
        );
    }
}
