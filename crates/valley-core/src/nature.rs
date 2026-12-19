//! Bounded integer normals, Cholesky correlations, personality rules, and derived bodies
//! ported from `archive/ts-browser-life19:src/valley/nature.ts`.

use crate::config::{TraitRule, ValleyConfig, integer_cholesky, integer_cholesky_matrix};
use crate::geometry::isqrt_u64;
use crate::growth::{age_factors, range_at};
use crate::rng::random_int;
use crate::units::{Cm, Kcal, Kg, Minute, Ml, PerMille};

/// Ordered Big Five trait names matching TypeScript `TRAITS`.
pub const TRAITS: [&str; 5] = [
    "openness",
    "conscientiousness",
    "extraversion",
    "agreeableness",
    "neuroticism",
];

/// Biological sex encoded identically to Life 19 (`0` = female, `1` = male).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Sex {
    Female = 0,
    Male = 1,
}

impl Sex {
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Big Five personality trait z-scores in thousandths (`-3_000..=3_000`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Personality {
    pub openness: i32,
    pub conscientiousness: i32,
    pub extraversion: i32,
    pub agreeableness: i32,
    pub neuroticism: i32,
}

impl Personality {
    #[inline]
    pub const fn as_array(self) -> [i32; 5] {
        [
            self.openness,
            self.conscientiousness,
            self.extraversion,
            self.agreeableness,
            self.neuroticism,
        ]
    }

    #[inline]
    pub const fn from_array(vals: [i32; 5]) -> Self {
        Self {
            openness: vals[0],
            conscientiousness: vals[1],
            extraversion: vals[2],
            agreeableness: vals[3],
            neuroticism: vals[4],
        }
    }
}

/// Hourly energy expenditure rates for a derived body (matching TS `EnergyRateKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnergyRates {
    pub walk_kcal_per_hour: Kcal,
    pub moderate_walk_kcal_per_hour: Kcal,
    pub steep_walk_kcal_per_hour: Kcal,
    pub pick_kcal_per_hour: Kcal,
    pub gather_kcal_per_hour: Kcal,
    pub chop_kcal_per_hour: Kcal,
    pub make_kcal_per_hour: Kcal,
    pub rest_kcal_per_hour: Kcal,
    pub sleep_kcal_per_hour: Kcal,
    pub fire_sleep_kcal_per_hour: Kcal,
    pub hut_sleep_kcal_per_hour: Kcal,
    pub cold_sleep_kcal_per_hour: Kcal,
}

/// Hydration deficit thresholds scaled to body mass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThirstThresholds {
    pub thirsty: Ml,
    pub urgent: Ml,
    pub fatal: Ml,
}

/// Minimal input needed to derive a full [`PersonNature`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyDraw {
    pub sex: Sex,
    pub adult_height_cm: Cm,
    pub adult_weight_kg: Kg,
    pub adult_grip_kg: Kg,
    pub traits: Personality,
    pub age_milli: i32,
    pub pregnant: bool,
}

/// Complete derived body, metabolic rates, reserves, and personality-scaled bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonNature {
    pub sex: Sex,
    pub adult_height_cm: Cm,
    pub adult_weight_kg: Kg,
    pub adult_grip_kg: Kg,
    pub age_milli: i32,
    pub pregnant: bool,
    pub height_cm: Cm,
    pub weight_kg: Kg,
    pub grip_kg: Kg,
    pub traits: Personality,
    pub reserve_max_kcal: Kcal,
    pub initial_reserve_kcal: Kcal,
    pub hungry_below_kcal: Kcal,
    pub fecund_reserve_kcal: Kcal,
    pub walk_cm_per_second: Cm,
    pub water_base_ml_per_day: Ml,
    pub walk_per_mille: PerMille,
    pub work_per_mille: PerMille,
    pub range_cm: Option<Cm>,
    pub load_capacity_kg: Kg,
    pub rates: EnergyRates,
    pub thirst_thresholds: ThirstThresholds,
    pub company_radius_cm: Cm,
    pub seller_share_input: i32,
    pub give_goodwill_per_mille: PerMille,
    pub wood_stock_target: Kg,
    pub satiation_kcal: Kcal,
    pub dusk_margin_minutes: Minute,
    pub exploring_range_cm: Cm,
    pub expected_stock_per_mille: PerMille,
    pub openness_invent: PerMille,
    pub conscientiousness_practice: PerMille,
}

impl PersonNature {
    #[inline]
    pub const fn body_draw(&self) -> BodyDraw {
        BodyDraw {
            sex: self.sex,
            adult_height_cm: self.adult_height_cm,
            adult_weight_kg: self.adult_weight_kg,
            adult_grip_kg: self.adult_grip_kg,
            traits: self.traits,
            age_milli: self.age_milli,
            pregnant: self.pregnant,
        }
    }
}

#[inline]
const fn clamp_i64(n: i64, low: i64, high: i64) -> i64 {
    let hi = if n < high { n } else { high };
    if hi > low { hi } else { low }
}

/// Evaluates a bounded linear trait rule on z-score `z` (matching JS `Math.floor` and `clamp`).
#[inline]
pub const fn trait_factor(rule: TraitRule, z: i32) -> i32 {
    let raw = (rule.base as i64) + ((rule.effect as i64) * (z as i64)).div_euclid(1_000);
    clamp_i64(raw, rule.low as i64, rule.high as i64) as i32
}

/// Deterministic integer RNG wrapper producing bounded approximate standard normals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NatureDraws {
    pub state: u32,
}

impl NatureDraws {
    #[inline]
    pub const fn new(state: u32) -> Self {
        Self { state }
    }

    #[inline]
    pub fn int(&mut self, max_exclusive: u32) -> i32 {
        let (value, next) = random_int(self.state, max_exclusive);
        self.state = next;
        value as i32
    }

    /// Irwin-Hall sum of 12 uniforms in `0..1000` shifted by `-5994`, clamped to `-3000..=3000`.
    #[inline]
    pub fn normal(&mut self) -> i32 {
        let mut z = -5_994i32;
        for _ in 0..12 {
            z += self.int(1_000);
        }
        z.clamp(-3_000, 3_000)
    }
}

/// Builds a symmetric `N x N` correlation matrix in thousandths from upper-triangle pairs.
pub fn correlation_matrix<const N: usize>(pairs: &[PerMille]) -> Result<[[i32; N]; N], String> {
    let expected = N * (N - 1) / 2;
    if pairs.len() != expected {
        return Err(format!(
            "Wrong number of correlations: expected {expected}, got {}",
            pairs.len()
        ));
    }
    let mut matrix = [[0i32; N]; N];
    for (i, row) in matrix.iter_mut().enumerate() {
        row[i] = 1_000;
    }
    let mut k = 0usize;
    for i in 0..N {
        for j in (i + 1)..N {
            let v = pairs[k].0;
            k += 1;
            if v.abs() > 999 {
                return Err("Correlations must be integers from -999 to 999".to_string());
            }
            matrix[i][j] = v;
            matrix[j][i] = v;
        }
    }
    Ok(matrix)
}

/// Re-exports matrix-level integer Cholesky factorization from `config`.
#[inline]
pub fn integer_cholesky_from_matrix<const N: usize>(
    matrix: &[[i32; N]; N],
) -> Result<[[i32; N]; N], String> {
    integer_cholesky_matrix(matrix)
}

/// Cholesky factor for `(height, weight, grip)` correlations.
pub fn body_factor(c: &ValleyConfig) -> Result<[[i32; 3]; 3], String> {
    integer_cholesky::<3>(&[
        c.height_weight_per_mille,
        c.height_grip_per_mille,
        c.weight_grip_per_mille,
    ])
}

/// Cholesky factor for the five Big Five personality trait correlations.
pub fn personality_factor(c: &ValleyConfig) -> Result<[[i32; 5]; 5], String> {
    integer_cholesky::<5>(&c.trait_correlations_per_mille)
}

/// Draws `N` correlated bounded normals using lower-triangular Cholesky factor `factor`.
/// Truncates toward zero on division by `1_000` to match TypeScript `Math.trunc`.
pub fn correlated<const N: usize>(draws: &mut NatureDraws, factor: &[[i32; N]; N]) -> [i32; N] {
    let mut z = [0i32; N];
    for slot in &mut z {
        *slot = draws.normal();
    }
    let mut out = [0i32; N];
    for i in 0..N {
        let mut sum = 0i64;
        for j in 0..=i {
            sum += i64::from(factor[i][j]) * i64::from(z[j]);
        }
        out[i] = (sum / 1_000).clamp(-3_000, 3_000) as i32;
    }
    out
}

/// Derives every grown body measurement, rate, reserve, and trait-scaled parameter.
pub fn derive_nature(c: &ValleyConfig, body: &BodyDraw) -> PersonNature {
    let traits = body.traits;
    let age = age_factors(c, body.age_milli);
    let age_w = i64::from(age.weight.0);
    let age_h = i64::from(age.height.0);
    let age_g = i64::from(age.grip.0);
    let age_m = i64::from(age.metabolism.0);

    let weight_kg =
        Kg(1.max(((i64::from(body.adult_weight_kg.0) * age_w).div_euclid(1_000)) as i32));
    let height_cm = Cm(((i64::from(body.adult_height_cm.0) * age_h).div_euclid(1_000)) as i32);
    let grip_kg = Kg(0.max(((i64::from(body.adult_grip_kg.0) * age_g).div_euclid(1_000)) as i32));

    let scaled = |value: Kcal| Kcal(((i64::from(value.0) * age_w).div_euclid(1_000)) as i32);
    let reserve_max_kcal = scaled(c.reserve_max_kcal);
    let hungry_below_kcal = scaled(c.hungry_below_kcal);
    let satiated_at_kcal = scaled(c.satiated_at_kcal);
    let extra = if body.pregnant {
        i64::from(c.pregnancy_kcal_per_day.0).div_euclid(24)
    } else {
        0
    };

    let f = i64::from(trait_factor(
        c.conscientiousness_rule,
        traits.conscientiousness,
    ));
    let night = i64::from(24 - c.dusk_hour + c.dawn_hour) * i64::from(c.fire_wood_per_hour.0);
    let mass = i128::from(weight_kg.0) * i128::from(age_m);
    let ref_denom = i128::from(c.reference_body_kg.0) * 1_000;
    let rate_of = |base: Kcal| {
        Kcal(((i128::from(base.0) * mass).div_euclid(ref_denom) + i128::from(extra)) as i32)
    };

    let rates = EnergyRates {
        walk_kcal_per_hour: rate_of(c.walk_kcal_per_hour),
        moderate_walk_kcal_per_hour: Kcal(
            (((i128::from(c.walk_kcal_per_hour.0) * 3 * mass).div_euclid(2 * ref_denom))
                + i128::from(extra)) as i32,
        ),
        steep_walk_kcal_per_hour: Kcal(
            (((i128::from(c.walk_kcal_per_hour.0) * 2 * mass).div_euclid(ref_denom))
                + i128::from(extra)) as i32,
        ),
        pick_kcal_per_hour: rate_of(c.pick_kcal_per_hour),
        gather_kcal_per_hour: rate_of(c.gather_kcal_per_hour),
        chop_kcal_per_hour: rate_of(c.chop_kcal_per_hour),
        make_kcal_per_hour: rate_of(c.make_kcal_per_hour),
        rest_kcal_per_hour: rate_of(c.rest_kcal_per_hour),
        sleep_kcal_per_hour: rate_of(c.sleep_kcal_per_hour),
        fire_sleep_kcal_per_hour: rate_of(c.fire_sleep_kcal_per_hour),
        hut_sleep_kcal_per_hour: rate_of(c.hut_sleep_kcal_per_hour),
        cold_sleep_kcal_per_hour: rate_of(c.cold_sleep_kcal_per_hour),
    };

    let walk_cm_per_second = Cm(1.max(
        ((i64::from(c.walk_cm_per_second.0) * i64::from(age.walk.0)).div_euclid(1_000)) as i32,
    ));
    let water_base_ml_per_day = Ml(((i128::from(c.water_base_ml_per_day.0) * mass)
        .div_euclid(i128::from(body.adult_weight_kg.0) * 1_000))
        as i32);
    let load_capacity_kg = Kg(((i128::from(c.wood_load.0)
        * (i128::from(grip_kg.0) + i128::from(c.reference_grip_kg.0))
        * i128::from(age_w))
    .div_euclid(2 * i128::from(c.reference_grip_kg.0) * 1_000))
        as i32);

    let company_radius_cm = Cm(c.sight_radius_cm.0.min(
        ((i64::from(c.company_radius_cm.0)
            * i64::from(trait_factor(c.extraversion_rule, traits.extraversion)))
        .div_euclid(1_000)) as i32,
    ));
    let wood_stock_target =
        Kg((night + 1).max((i64::from(c.wood_stock_nights) * night * f).div_euclid(1_000)) as i32);
    let satiation_kcal = Kcal(reserve_max_kcal.0.min(
        hungry_below_kcal.0
            + ((i64::from(satiated_at_kcal.0 - hungry_below_kcal.0) * f).div_euclid(1_000)) as i32,
    ));
    let dusk_margin_minutes = Minute(
        1.max(
            (c.dusk_margin_minutes.0
                * i64::from(trait_factor(c.neuroticism_rule, traits.neuroticism)))
            .div_euclid(1_000),
        ),
    );
    let exploring_range_cm = Cm(((i64::from(c.explore_range_cm.0)
        * i64::from(trait_factor(c.openness_rule, traits.openness)))
    .div_euclid(1_000)) as i32);

    PersonNature {
        sex: body.sex,
        adult_height_cm: body.adult_height_cm,
        adult_weight_kg: body.adult_weight_kg,
        adult_grip_kg: body.adult_grip_kg,
        age_milli: body.age_milli,
        pregnant: body.pregnant,
        height_cm,
        weight_kg,
        grip_kg,
        traits,
        reserve_max_kcal,
        initial_reserve_kcal: scaled(c.initial_reserve_kcal),
        hungry_below_kcal,
        fecund_reserve_kcal: scaled(c.fecund_reserve_kcal),
        walk_cm_per_second,
        water_base_ml_per_day,
        walk_per_mille: age.walk,
        work_per_mille: age.work,
        range_cm: range_at(&c.range_by_age, body.age_milli),
        load_capacity_kg,
        rates,
        thirst_thresholds: ThirstThresholds {
            thirsty: Ml(weight_kg.0 * c.thirst_body_per_mille.0),
            urgent: Ml(weight_kg.0 * c.urgent_thirst_body_per_mille.0),
            fatal: Ml(weight_kg.0 * c.fatal_water_loss_body_per_mille.0),
        },
        company_radius_cm,
        seller_share_input: traits.agreeableness,
        give_goodwill_per_mille: PerMille(trait_factor(
            c.agreeableness_give_rule,
            traits.agreeableness,
        )),
        wood_stock_target,
        satiation_kcal,
        dusk_margin_minutes,
        exploring_range_cm,
        expected_stock_per_mille: PerMille(trait_factor(c.openness_expect_rule, traits.openness)),
        openness_invent: PerMille(trait_factor(c.openness_invent_rule, traits.openness)),
        conscientiousness_practice: PerMille(trait_factor(
            c.conscientiousness_practice_rule,
            traits.conscientiousness,
        )),
    }
}

/// Draws a person's sex, correlated adult body, correlated traits, and derives their nature.
pub fn draw_nature(
    c: &ValleyConfig,
    bodies: &mut NatureDraws,
    traits: &mut NatureDraws,
    bf: &[[i32; 3]; 3],
    tf: &[[i32; 5]; 5],
    age_milli: i32,
) -> PersonNature {
    let sex = if bodies.int(2) == 0 {
        Sex::Female
    } else {
        Sex::Male
    };
    let b = correlated(bodies, bf);
    let t = correlated(traits, tf);
    finish_nature(c, sex, b, t, age_milli)
}

/// Draws sex, body, and personality sequentially from one stream (matching TS newborn draws).
pub fn draw_nature_shared(
    c: &ValleyConfig,
    draws: &mut NatureDraws,
    bf: &[[i32; 3]; 3],
    tf: &[[i32; 5]; 5],
    age_milli: i32,
) -> PersonNature {
    let sex = if draws.int(2) == 0 {
        Sex::Female
    } else {
        Sex::Male
    };
    let b = correlated(draws, bf);
    let t = correlated(draws, tf);
    finish_nature(c, sex, b, t, age_milli)
}

fn finish_nature(
    c: &ValleyConfig,
    sex: Sex,
    b: [i32; 3],
    t: [i32; 5],
    age_milli: i32,
) -> PersonNature {
    let (h_mean, w_mean, g_mean) = match sex {
        Sex::Female => (c.woman_height_cm.0, c.woman_weight_kg.0, c.woman_grip_kg.0),
        Sex::Male => (c.man_height_cm.0, c.man_weight_kg.0, c.man_grip_kg.0),
    };
    let draw = BodyDraw {
        sex,
        adult_height_cm: Cm(
            h_mean + ((i64::from(c.height_sd_cm.0) * i64::from(b[0])).div_euclid(1_000)) as i32
        ),
        adult_weight_kg: Kg(
            w_mean + ((i64::from(c.weight_sd_kg.0) * i64::from(b[1])).div_euclid(1_000)) as i32
        ),
        adult_grip_kg: Kg(
            g_mean + ((i64::from(c.grip_sd_kg.0) * i64::from(b[2])).div_euclid(1_000)) as i32
        ),
        traits: Personality::from_array(t),
        age_milli,
        pregnant: false,
    };
    derive_nature(c, &draw)
}

/// Produces a personal copy of `c` carrying this person's derived rates, reserves, and speed.
pub fn person_config(c: &ValleyConfig, p: &PersonNature) -> ValleyConfig {
    let mut out = c.clone();
    out.walk_kcal_per_hour = p.rates.walk_kcal_per_hour;
    out.pick_kcal_per_hour = p.rates.pick_kcal_per_hour;
    out.gather_kcal_per_hour = p.rates.gather_kcal_per_hour;
    out.chop_kcal_per_hour = p.rates.chop_kcal_per_hour;
    out.make_kcal_per_hour = p.rates.make_kcal_per_hour;
    out.rest_kcal_per_hour = p.rates.rest_kcal_per_hour;
    out.sleep_kcal_per_hour = p.rates.sleep_kcal_per_hour;
    out.fire_sleep_kcal_per_hour = p.rates.fire_sleep_kcal_per_hour;
    out.hut_sleep_kcal_per_hour = p.rates.hut_sleep_kcal_per_hour;
    out.cold_sleep_kcal_per_hour = p.rates.cold_sleep_kcal_per_hour;
    out.reference_body_kg = p.weight_kg;
    out.wood_load = p.load_capacity_kg;
    out.satiated_at_kcal = p.satiation_kcal;
    out.reserve_max_kcal = p.reserve_max_kcal;
    out.initial_reserve_kcal = p.initial_reserve_kcal;
    out.hungry_below_kcal = p.hungry_below_kcal;
    out.fecund_reserve_kcal = p.fecund_reserve_kcal;
    out.walk_cm_per_second = p.walk_cm_per_second;
    out.water_base_ml_per_day = p.water_base_ml_per_day;
    out
}

/// Verifies that a person's adult bounds, traits, and every derived field match `derive_nature`.
pub fn nature_violations(c: &ValleyConfig, p: &PersonNature) -> Vec<String> {
    let mut errors = Vec::new();
    let (h_mean, w_mean, g_mean) = match p.sex {
        Sex::Female => (c.woman_height_cm.0, c.woman_weight_kg.0, c.woman_grip_kg.0),
        Sex::Male => (c.man_height_cm.0, c.man_weight_kg.0, c.man_grip_kg.0),
    };
    for (name, val, mean, sd) in [
        (
            "adult_height_cm",
            p.adult_height_cm.0,
            h_mean,
            c.height_sd_cm.0,
        ),
        (
            "adult_weight_kg",
            p.adult_weight_kg.0,
            w_mean,
            c.weight_sd_kg.0,
        ),
        ("adult_grip_kg", p.adult_grip_kg.0, g_mean, c.grip_sd_kg.0),
    ] {
        if i64::from(val - mean).abs() > 3 * i64::from(sd) {
            errors.push(format!("Invalid {name}"));
        }
    }
    for (name, score) in TRAITS.iter().zip(p.traits.as_array()) {
        if score.abs() > 3_000 {
            errors.push(format!("Invalid trait score: {name}"));
        }
    }
    let expected = derive_nature(c, &p.body_draw());
    if p != &expected {
        macro_rules! check_field {
            ($field:ident) => {
                if p.$field != expected.$field {
                    errors.push(format!("Incorrect personal {}", stringify!($field)));
                }
            };
        }
        check_field!(height_cm);
        check_field!(weight_kg);
        check_field!(grip_kg);
        check_field!(reserve_max_kcal);
        check_field!(initial_reserve_kcal);
        check_field!(hungry_below_kcal);
        check_field!(fecund_reserve_kcal);
        check_field!(walk_cm_per_second);
        check_field!(water_base_ml_per_day);
        check_field!(walk_per_mille);
        check_field!(work_per_mille);
        check_field!(range_cm);
        check_field!(load_capacity_kg);
        check_field!(rates);
        check_field!(thirst_thresholds);
        check_field!(company_radius_cm);
        check_field!(seller_share_input);
        check_field!(give_goodwill_per_mille);
        check_field!(wood_stock_target);
        check_field!(satiation_kcal);
        check_field!(dusk_margin_minutes);
        check_field!(exploring_range_cm);
        check_field!(expected_stock_per_mille);
        check_field!(openness_invent);
        check_field!(conscientiousness_practice);
    }
    errors
}

/// Validates body distributions, trait rules, correlation matrices, and arithmetic overflow safety.
pub fn nature_config_errors(c: &ValleyConfig) -> Vec<String> {
    let mut errors = Vec::new();
    for (name, woman, man, sd) in [
        (
            "height_sd_cm",
            c.woman_height_cm.0,
            c.man_height_cm.0,
            c.height_sd_cm.0,
        ),
        (
            "weight_sd_kg",
            c.woman_weight_kg.0,
            c.man_weight_kg.0,
            c.weight_sd_kg.0,
        ),
        (
            "grip_sd_kg",
            c.woman_grip_kg.0,
            c.man_grip_kg.0,
            c.grip_sd_kg.0,
        ),
    ] {
        if sd <= 0 || i64::from(woman.min(man)) - 3 * i64::from(sd) <= 0 {
            errors.push(format!("Invalid body means or spread: {name}"));
        }
    }
    for (name, val) in [
        ("reference_body_kg", i64::from(c.reference_body_kg.0)),
        ("reference_grip_kg", i64::from(c.reference_grip_kg.0)),
        ("company_radius_cm", i64::from(c.company_radius_cm.0)),
        ("dusk_margin_minutes", c.dusk_margin_minutes.0),
        ("explore_range_cm", i64::from(c.explore_range_cm.0)),
        ("wood_load", i64::from(c.wood_load.0)),
        (
            "water_base_ml_per_day",
            i64::from(c.water_base_ml_per_day.0),
        ),
        (
            "thirst_body_per_mille",
            i64::from(c.thirst_body_per_mille.0),
        ),
        (
            "urgent_thirst_body_per_mille",
            i64::from(c.urgent_thirst_body_per_mille.0),
        ),
        (
            "fatal_water_loss_body_per_mille",
            i64::from(c.fatal_water_loss_body_per_mille.0),
        ),
    ] {
        if val <= 0 {
            errors.push(format!("Invalid {name}"));
        }
    }
    let min_weight =
        i64::from(c.woman_weight_kg.0.min(c.man_weight_kg.0)) - 3 * i64::from(c.weight_sd_kg.0);
    let max_weight =
        i64::from(c.woman_weight_kg.0.max(c.man_weight_kg.0)) + 3 * i64::from(c.weight_sd_kg.0);
    let min_grip =
        i64::from(c.woman_grip_kg.0.min(c.man_grip_kg.0)) - 3 * i64::from(c.grip_sd_kg.0);
    let max_grip =
        i64::from(c.woman_grip_kg.0.max(c.man_grip_kg.0)) + 3 * i64::from(c.grip_sd_kg.0);
    let thirsty = min_weight.saturating_mul(i64::from(c.thirst_body_per_mille.0));
    let urgent = min_weight.saturating_mul(i64::from(c.urgent_thirst_body_per_mille.0));
    let fatal = min_weight.saturating_mul(i64::from(c.fatal_water_loss_body_per_mille.0));
    if !(i64::from(c.initial_water_deficit_ml.0) >= 0
        && i64::from(c.initial_water_deficit_ml.0) < thirsty
        && i64::from(c.drink_stop_ml.0) >= 0
        && i64::from(c.drink_stop_ml.0) < thirsty
        && thirsty < urgent
        && urgent < fatal)
    {
        errors.push("Invalid water deficit thresholds".to_string());
    }

    let night_wood = i64::from(c.wood_stock_nights) * 24 * i64::from(c.fire_wood_per_hour.0);
    for (name, rule, z_span) in [
        ("extraversion_rule", c.extraversion_rule, 3_000i64),
        ("agreeableness_rule", c.agreeableness_rule, 6_000i64),
        ("conscientiousness_rule", c.conscientiousness_rule, 3_000i64),
        ("neuroticism_rule", c.neuroticism_rule, 3_000i64),
        ("openness_rule", c.openness_rule, 3_000i64),
        ("openness_expect_rule", c.openness_expect_rule, 3_000i64),
    ] {
        if rule.low < 0
            || rule.low > rule.high
            || i64::from(rule.effect).checked_mul(z_span).is_none()
        {
            errors.push(format!("Invalid {name}"));
        } else {
            for magnitude in [
                i64::from(c.company_radius_cm.0),
                i64::from(c.explore_range_cm.0),
                c.dusk_margin_minutes.0,
                night_wood,
                i64::from(c.reserve_max_kcal.0),
            ] {
                if magnitude.checked_mul(i64::from(rule.high)).is_none() {
                    errors.push(format!("Unsafe product for {name}"));
                }
            }
        }
    }

    if let Err(e) = body_factor(c) {
        errors.push(e);
    }
    if let Err(e) = personality_factor(c) {
        errors.push(e);
    }

    for (name, woman, man, sd) in [
        (
            "height_sd_cm",
            c.woman_height_cm.0,
            c.man_height_cm.0,
            c.height_sd_cm.0,
        ),
        (
            "weight_sd_kg",
            c.woman_weight_kg.0,
            c.man_weight_kg.0,
            c.weight_sd_kg.0,
        ),
        (
            "grip_sd_kg",
            c.woman_grip_kg.0,
            c.man_grip_kg.0,
            c.grip_sd_kg.0,
        ),
    ] {
        let spread = i64::from(sd).checked_mul(3_000);
        let max_val = i64::from(woman.max(man))
            .checked_add(3 * i64::from(sd))
            .and_then(|v| v.checked_mul(1_000));
        if spread.and_then(|v| v.checked_mul(v)).is_none() || max_val.is_none() {
            errors.push(format!("Unsafe body product: {name}"));
        }
    }

    let ref_grip = i64::from(c.reference_grip_kg.0);
    if i64::from(c.wood_load.0)
        .checked_mul(max_grip + ref_grip)
        .is_none()
        || ref_grip.checked_mul(2).is_none()
    {
        errors.push("Unsafe carrying capacity product".to_string());
    }
    for (range, rule) in [
        (i64::from(c.company_radius_cm.0), c.extraversion_rule),
        (i64::from(c.explore_range_cm.0), c.openness_rule),
    ] {
        if let Some(scaled) = range
            .checked_mul(i64::from(rule.high))
            .map(|v| v.div_euclid(1_000))
        {
            if scaled.checked_mul(scaled).is_none() {
                errors.push("Unsafe personal distance".to_string());
            }
        } else {
            errors.push("Unsafe personal distance".to_string());
        }
    }

    let max_forage_num =
        i64::from(c.berry_kcal_per_hour.0).checked_mul(i64::from(c.skill_ceiling_percent));
    let max_wood_num = i64::from(c.wood_per_hour.0).checked_mul(i64::from(c.skill_ceiling_percent));
    match (max_forage_num, max_wood_num) {
        (Some(fn_), Some(wn)) => {
            let max_forage = (fn_ + 99).div_euclid(100);
            let max_wood = (wn + 99).div_euclid(100);
            if 2i64
                .checked_mul(max_forage)
                .and_then(|v| v.checked_mul(max_wood))
                .and_then(|v| v.checked_mul(1_000))
                .is_none()
                || max_wood
                    .checked_mul(max_wood)
                    .and_then(|v| v.checked_mul(1_000))
                    .is_none()
            {
                errors.push("Unsafe agreeableness price product".to_string());
            }
        }
        _ => errors.push("Unsafe agreeableness price product".to_string()),
    }

    let min_kcal_per_kg = i64::from(
        c.berry_kcal_per_kg
            .0
            .min(c.nut_kcal_per_kg.0)
            .min(c.fish_kcal_per_kg.0),
    );
    let max_food_kg = if min_kcal_per_kg > 0 {
        (i64::from(c.reserve_max_kcal.0) + min_kcal_per_kg - 1).div_euclid(min_kcal_per_kg)
    } else {
        errors.push("Invalid food kcal per kg".to_string());
        0
    };
    let max_load = if ref_grip > 0 {
        (i64::from(c.wood_load.0) * (max_grip + ref_grip)).div_euclid(2 * ref_grip)
            + max_food_kg
            + i64::from(c.log_kg.0)
    } else {
        0
    };
    if i64::from(c.load_slowdown_per_mille.0)
        .checked_mul(max_load)
        .is_none()
        || i64::from(c.walk_cm_per_second.0)
            .checked_mul(1_000)
            .and_then(|v| v.checked_mul(max_weight))
            .is_none()
        || i64::from(c.walk_cm_per_second.0)
            .checked_mul(i64::from(c.load_slowdown_per_mille.0))
            .and_then(|v| v.checked_mul(max_load))
            .is_none()
    {
        errors.push("Unsafe personal walking product".to_string());
    }
    if ref_grip > 0
        && (i64::from(c.wood_load.0) * (min_grip + ref_grip)).div_euclid(2 * ref_grip) < 1
    {
        errors.push("Minimum personal load must be positive".to_string());
    }

    let ref_body = i64::from(c.reference_body_kg.0);
    if ref_body > 0 {
        let extra = i64::from(c.water_extra_ml_per_kcal.0).max(1);
        for rate in [
            i64::from(c.walk_kcal_per_hour.0) * 2,
            i64::from(c.chop_kcal_per_hour.0),
            i64::from(c.gather_kcal_per_hour.0),
            i64::from(c.pick_kcal_per_hour.0),
            i64::from(c.make_kcal_per_hour.0),
            i64::from(c.rest_kcal_per_hour.0),
            i64::from(c.cold_sleep_kcal_per_hour.0),
        ] {
            let safe = rate
                .checked_mul(max_weight)
                .map(|v| v.div_euclid(ref_body))
                .and_then(|v| v.checked_mul(60_000))
                .and_then(|v| v.checked_mul(1_440))
                .and_then(|v| v.checked_mul(extra))
                .is_some();
            if !safe {
                errors.push("Unsafe personal energy rate".to_string());
            }
        }
        let rest_min = (i64::from(c.rest_kcal_per_hour.0) * min_weight).div_euclid(ref_body);
        for rate in [
            c.pick_kcal_per_hour.0,
            c.gather_kcal_per_hour.0,
            c.chop_kcal_per_hour.0,
            c.make_kcal_per_hour.0,
        ] {
            if (i64::from(rate) * min_weight).div_euclid(ref_body) <= rest_min {
                errors.push("Personal work must cost more than resting".to_string());
            }
        }
    }

    errors
}

/// Integer run-level mean and standard deviation in thousandths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StatSummary {
    pub mean_per_mille: i64,
    pub sd_per_mille: i64,
}

/// Per-sex summary statistics across body measurements and Big Five traits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SexMetrics {
    pub sex: Sex,
    pub count: usize,
    pub height_cm: StatSummary,
    pub weight_kg: StatSummary,
    pub grip_kg: StatSummary,
    pub traits: [StatSummary; 5],
}

fn summarize(values: impl Iterator<Item = i32> + Clone) -> StatSummary {
    let mut n = 0i128;
    let mut total = 0i128;
    let mut squares = 0i128;
    for v in values {
        let vi = i128::from(v);
        n += 1;
        total += vi;
        squares += vi * vi;
    }
    if n == 0 {
        return StatSummary::default();
    }
    let mean_per_mille = ((total * 1_000) / n) as i64;
    let variance_num = (squares * n - total * total).max(0);
    let variance_scaled = (variance_num * 1_000_000) / (n * n);
    let sd_per_mille = isqrt_u64(variance_scaled as u64) as i64;
    StatSummary {
        mean_per_mille,
        sd_per_mille,
    }
}

/// Fixed integer run-level summaries per sex, in thousandths.
pub fn founder_metrics(people: &[PersonNature]) -> [SexMetrics; 2] {
    [Sex::Female, Sex::Male].map(|sex| {
        let group: Vec<&PersonNature> = people.iter().filter(|p| p.sex == sex).collect();
        let traits = [0usize, 1, 2, 3, 4]
            .map(|idx| summarize(group.iter().map(|p| p.traits.as_array()[idx])));
        SexMetrics {
            sex,
            count: group.len(),
            height_cm: summarize(group.iter().map(|p| p.height_cm.0)),
            weight_kg: summarize(group.iter().map(|p| p.weight_kg.0)),
            grip_kg: summarize(group.iter().map(|p| p.grip_kg.0)),
            traits,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::{StreamKind, derive_stream_seed};

    fn neutral() -> Personality {
        Personality::default()
    }

    fn int_stats(values: &[i32]) -> (i64, i64) {
        let s = summarize(values.iter().copied());
        (s.mean_per_mille, s.sd_per_mille)
    }

    fn corr_per_mille(a: &[i32], b: &[i32]) -> i64 {
        let n = a.len() as i128;
        let sum_a: i128 = a.iter().map(|&v| i128::from(v)).sum();
        let sum_b: i128 = b.iter().map(|&v| i128::from(v)).sum();
        let cov_num = n * a
            .iter()
            .zip(b)
            .map(|(&x, &y)| i128::from(x) * i128::from(y))
            .sum::<i128>()
            - sum_a * sum_b;
        let var_a = n * a
            .iter()
            .map(|&x| i128::from(x) * i128::from(x))
            .sum::<i128>()
            - sum_a * sum_a;
        let var_b = n * b
            .iter()
            .map(|&y| i128::from(y) * i128::from(y))
            .sum::<i128>()
            - sum_b * sum_b;
        let denom = ((var_a as u128).saturating_mul(var_b as u128)).isqrt() as i128;
        ((cov_num * 1_000) / denom) as i64
    }

    fn sample_people() -> (Vec<PersonNature>, [Vec<PersonNature>; 2]) {
        let c = ValleyConfig::default();
        let mut bodies = NatureDraws::new(514);
        let mut traits = NatureDraws::new(814);
        let bf = body_factor(&c).expect("body factor");
        let tf = personality_factor(&c).expect("personality factor");
        let mut people = Vec::new();
        let mut by_sex: [Vec<PersonNature>; 2] = [Vec::new(), Vec::new()];
        while by_sex[0].len() < 10_000 || by_sex[1].len() < 10_000 {
            let p = draw_nature(&c, &mut bodies, &mut traits, &bf, &tf, 18_000);
            if by_sex[p.sex.index()].len() < 10_000 {
                by_sex[p.sex.index()].push(p);
            }
            people.push(p);
        }
        (people, by_sex)
    }

    #[test]
    fn draws_bounded_integer_normals_with_expected_mean_and_spread() {
        let mut stream = NatureDraws::new(20_260_813);
        let values: Vec<i32> = (0..10_000).map(|_| stream.normal()).collect();
        let (mean_pm, sd_pm) = int_stats(&values);
        assert!(mean_pm.abs() < 30_000, "mean_pm={mean_pm}");
        assert!((sd_pm - 1_000_000).abs() < 30_000, "sd_pm={sd_pm}");
        assert!(values.iter().all(|&v| v.abs() <= 3_000));
    }

    #[test]
    fn factors_correlation_matrices_and_rejects_indefinite_configs() {
        let c = ValleyConfig::default();
        assert_eq!(
            body_factor(&c).expect("body factor"),
            [[1_000, 0, 0], [550, 835, 0], [350, 248, 903]]
        );
        let expected = [
            [1_000, 0, 0, 0, 0],
            [200, 979, 0, 0, 0],
            [430, 208, 878, 0, 0],
            [210, 396, 99, 888, 0],
            [-170, -404, -231, -159, 854],
        ];
        let actual = personality_factor(&c).expect("personality factor");
        for i in 0..5 {
            for j in 0..5 {
                assert!((actual[i][j] - expected[i][j]).abs() <= 1);
            }
        }

        let bad_mat = correlation_matrix::<3>(&[PerMille(900), PerMille(900), PerMille(-900)])
            .expect("symmetric matrix");
        assert!(
            integer_cholesky_from_matrix(&bad_mat)
                .unwrap_err()
                .contains("positive definite")
        );

        let mut bad_corr = c.clone();
        bad_corr.trait_correlations_per_mille = [
            PerMille(999),
            PerMille(999),
            PerMille(-999),
            PerMille::ZERO,
            PerMille::ZERO,
            PerMille::ZERO,
            PerMille::ZERO,
            PerMille::ZERO,
            PerMille::ZERO,
            PerMille::ZERO,
        ];
        assert!(!nature_config_errors(&bad_corr).is_empty());

        let mut bad_weight = c.clone();
        bad_weight.woman_weight_kg = Kg(18);
        assert!(!nature_config_errors(&bad_weight).is_empty());

        let mut bad_overflow = c.clone();
        bad_overflow.walk_kcal_per_hour = Kcal(i32::MAX);
        bad_overflow.water_extra_ml_per_kcal = Ml(100_000);
        assert!(
            nature_config_errors(&bad_overflow)
                .iter()
                .any(|e| e.contains("Unsafe personal energy rate"))
        );

        assert!(nature_config_errors(&c).is_empty());
    }

    #[test]
    fn matches_within_sex_body_magnitudes_and_correlations() {
        let (_, by_sex) = sample_people();
        for sex in [Sex::Female, Sex::Male] {
            let group = &by_sex[sex.index()];
            let heights: Vec<i32> = group.iter().map(|p| p.height_cm.0).collect();
            let weights: Vec<i32> = group.iter().map(|p| p.weight_kg.0).collect();
            let grips: Vec<i32> = group.iter().map(|p| p.grip_kg.0).collect();
            let means = match sex {
                Sex::Female => [154_000i64, 52_000, 24_000],
                Sex::Male => [165_000i64, 62_000, 38_000],
            };
            for (cols, target) in [
                (&heights, means[0]),
                (&weights, means[1]),
                (&grips, means[2]),
            ] {
                let (mean, sd) = int_stats(cols);
                assert!((mean - target).abs() < 1_000, "sex={sex:?} mean={mean}");
                assert!((sd - 6_000).abs() < 500, "sex={sex:?} sd={sd}");
            }
            assert!((corr_per_mille(&heights, &weights) - 550).abs() < 50);
            assert!((corr_per_mille(&heights, &grips) - 350).abs() < 50);
            assert!((corr_per_mille(&weights, &grips) - 400).abs() < 50);
        }
    }

    #[test]
    fn matches_all_ten_trait_correlations_over_10k_draws() {
        let c = ValleyConfig::default();
        let (people, _) = sample_people();
        let slice = &people[..10_000];
        let cols: [Vec<i32>; 5] = [0usize, 1, 2, 3, 4]
            .map(|idx| slice.iter().map(|p| p.traits.as_array()[idx]).collect());
        let mut k = 0usize;
        for i in 0..5 {
            for j in (i + 1)..5 {
                let r = corr_per_mille(&cols[i], &cols[j]);
                let target = i64::from(c.trait_correlations_per_mille[k].0);
                k += 1;
                assert!(
                    (r - target).abs() < 50,
                    "trait pair ({i},{j}): got {r}, target {target}"
                );
            }
        }
    }

    #[test]
    fn derive_nature_scales_body_traits_pregnancy_and_age() {
        let c = ValleyConfig::default();
        let small = derive_nature(
            &c,
            &BodyDraw {
                sex: Sex::Male,
                adult_height_cm: Cm(165),
                adult_weight_kg: Kg(45),
                adult_grip_kg: Kg(20),
                traits: neutral(),
                age_milli: 18_000,
                pregnant: false,
            },
        );
        let large = derive_nature(
            &c,
            &BodyDraw {
                sex: Sex::Male,
                adult_height_cm: Cm(165),
                adult_weight_kg: Kg(70),
                adult_grip_kg: Kg(40),
                traits: neutral(),
                age_milli: 18_000,
                pregnant: false,
            },
        );
        assert!(large.rates.pick_kcal_per_hour > small.rates.pick_kcal_per_hour);
        assert!(large.thirst_thresholds.urgent > small.thirst_thresholds.urgent);
        assert!(large.load_capacity_kg > small.load_capacity_kg);
        assert_eq!(person_config(&c, &large).reference_body_kg, Kg(70));
        assert!(nature_violations(&c, &large).is_empty());

        let mut broken = large;
        broken.weight_kg = Kg(200);
        assert!(!nature_violations(&c, &broken).is_empty());

        let pregnant = derive_nature(
            &c,
            &BodyDraw {
                sex: Sex::Female,
                adult_height_cm: Cm(154),
                adult_weight_kg: Kg(52),
                adult_grip_kg: Kg(24),
                traits: neutral(),
                age_milli: 22_000,
                pregnant: true,
            },
        );
        let non_pregnant = derive_nature(
            &c,
            &BodyDraw {
                pregnant: false,
                ..pregnant.body_draw()
            },
        );
        assert_eq!(
            pregnant.rates.rest_kcal_per_hour - non_pregnant.rates.rest_kcal_per_hour,
            Kcal(c.pregnancy_kcal_per_day.0 / 24)
        );

        let low_c = derive_nature(
            &c,
            &BodyDraw {
                sex: Sex::Male,
                adult_height_cm: Cm(165),
                adult_weight_kg: Kg(60),
                adult_grip_kg: Kg(31),
                traits: Personality {
                    conscientiousness: -3_000,
                    neuroticism: -2_000,
                    openness: -2_000,
                    extraversion: -2_000,
                    agreeableness: 1_000,
                },
                age_milli: 18_000,
                pregnant: false,
            },
        );
        let high_c = derive_nature(
            &c,
            &BodyDraw {
                traits: Personality {
                    conscientiousness: 2_000,
                    neuroticism: 2_000,
                    openness: 1_000,
                    extraversion: 1_000,
                    agreeableness: -1_000,
                },
                ..low_c.body_draw()
            },
        );
        assert!(low_c.wood_stock_target > Kg(12));
        assert!(high_c.wood_stock_target > low_c.wood_stock_target);
        assert!(high_c.satiation_kcal > low_c.satiation_kcal);
        assert!(high_c.dusk_margin_minutes > low_c.dusk_margin_minutes);
        assert!(low_c.exploring_range_cm < Cm(100_000));
        assert!(high_c.exploring_range_cm > Cm(100_000));
        assert!(high_c.expected_stock_per_mille > low_c.expected_stock_per_mille);
        assert!(high_c.company_radius_cm > low_c.company_radius_cm);
        assert!(low_c.give_goodwill_per_mille > high_c.give_goodwill_per_mille);

        let infant = derive_nature(
            &c,
            &BodyDraw {
                age_milli: 500,
                ..large.body_draw()
            },
        );
        assert!(infant.weight_kg < large.weight_kg);
        assert!(infant.range_cm.is_some());
        assert_eq!(large.range_cm, None);
    }

    #[test]
    fn founder_metrics_computes_exact_integer_summaries_per_sex() {
        let c = ValleyConfig::default();
        let mut bodies = NatureDraws::new(derive_stream_seed(c.seed, StreamKind::Body));
        let mut traits = NatureDraws::new(derive_stream_seed(c.seed, StreamKind::Traits));
        let bf = body_factor(&c).expect("bf");
        let tf = personality_factor(&c).expect("tf");
        let people: Vec<PersonNature> = (0..40)
            .map(|_| draw_nature(&c, &mut bodies, &mut traits, &bf, &tf, 18_000))
            .collect();
        let metrics = founder_metrics(&people);
        assert_eq!(metrics[0].sex, Sex::Female);
        assert_eq!(metrics[1].sex, Sex::Male);
        assert_eq!(metrics[0].count + metrics[1].count, 40);
        assert!(metrics[1].height_cm.mean_per_mille > metrics[0].height_cm.mean_per_mille);
        assert!(metrics[0].weight_kg.sd_per_mille > 0);
        assert_eq!(TRAITS.len(), 5);
    }
}
