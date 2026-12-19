//! Closed-form lazy energy and hydration integration plus threshold crossings
//! ported from `archive/ts-browser-life19:src/valley/body.ts`.

use std::collections::BTreeMap;

use crate::config::ValleyConfig;
use crate::tasks::{TaskKind, TaskRecord};
use crate::units::{Kcal, Kg, MINUTES_PER_DAY, Minute, Ml};

/// Integer sub-minute ticks retained for route segments so mesh edge lengths never skew timing.
pub const TIME_UNITS_PER_MINUTE: i64 = 60_000;

/// Body-mass-scaled hydration thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaterThresholds {
    pub thirsty: Ml,
    pub urgent: Ml,
    pub fatal: Ml,
}

/// Computes hydration thresholds for a body weighing `weight`.
#[inline]
pub const fn water_thresholds(config: &ValleyConfig, weight: Kg) -> WaterThresholds {
    WaterThresholds {
        thirsty: Ml(weight.0 * config.thirst_body_per_mille.0),
        urgent: Ml(weight.0 * config.urgent_thirst_body_per_mille.0),
        fatal: Ml(weight.0 * config.fatal_water_loss_body_per_mille.0),
    }
}

/// Computes hydration thresholds using `config.reference_body_kg`.
#[inline]
pub const fn water_thresholds_ref(config: &ValleyConfig) -> WaterThresholds {
    water_thresholds(config, config.reference_body_kg)
}

/// Route segment timing and energy rate consumed by lazy body integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyRouteSegment {
    pub time_units: i64,
    pub energy_per_hour: Kcal,
}

/// Route timing sequence indexed by `TaskRecord::route_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyRoute {
    pub segments: Vec<BodyRouteSegment>,
}

/// Energy reserve and carried sub-kcal / sub-minute remainders at a queried minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnergyState {
    pub kcal: Kcal,
    pub remainder: i64,
    pub time_remainder: i64,
}

/// Water deficit and carried remainders at a queried minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaterState {
    pub ml: Ml,
    pub remainder: i64,
    pub activity_remainder: i64,
    pub time_remainder: i64,
    pub loss: Ml,
    pub drink: Ml,
}

/// Threshold event that interrupts a running task before its scheduled end minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Crossing {
    Hungry,
    Thirsty,
    Severe,
    FatalEnergy,
    FatalWater,
}

impl Crossing {
    #[inline]
    pub const fn is_fatal(self) -> bool {
        matches!(self, Self::FatalEnergy | Self::FatalWater)
    }
}

/// Earliest threshold crossing during a task, recording simultaneous fatal causes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdCrossing {
    pub minute: Minute,
    pub crossing: Crossing,
    pub causes: Vec<Crossing>,
}

/// Per-person hydration state initialized at start of life or simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hydration {
    pub water_deficit_ml: Ml,
    pub water_base_remainder: i64,
    pub water_activity_remainder: i64,
    pub water_lost_ml: Ml,
    pub water_drunk_ml: Ml,
    pub thirsty: bool,
}

/// Constructs initial hydration state from configuration.
#[inline]
pub const fn new_hydration(config: &ValleyConfig) -> Hydration {
    Hydration {
        water_deficit_ml: config.initial_water_deficit_ml,
        water_base_remainder: 0,
        water_activity_remainder: 0,
        water_lost_ml: Ml::ZERO,
        water_drunk_ml: Ml::ZERO,
        thirsty: false,
    }
}

#[inline]
fn integral_with<'a>(
    task: &TaskRecord,
    minute: Minute,
    lookup: impl Fn(usize) -> Option<&'a BodyRoute>,
) -> (i128, i128) {
    let clamped_end = minute.min(task.end_minute);
    let elapsed_min = (clamped_end.0 - task.start_minute.0).max(0);
    let mut left = i128::from(elapsed_min) * i128::from(TIME_UNITS_PER_MINUTE);
    let mut energy = 0i128;
    let mut activity = 0i128;
    let rest_rate = i128::from(task.rest_kcal_per_hour.0);
    let extra_ml = i128::from(task.water_extra_ml_per_kcal.0);

    let charge =
        |left: &mut i128, energy: &mut i128, activity: &mut i128, units: i128, rate: Kcal| {
            let r = i128::from(rate.0);
            *energy += units * r;
            *activity += units * extra_ml * (r - rest_rate).max(0);
            *left -= units;
        };

    if task.kind == TaskKind::Walk {
        let route = task
            .route_id
            .and_then(lookup)
            .expect("a walking body requires its recorded route");
        for segment in &route.segments {
            let take = left.min(i128::from(segment.time_units));
            charge(
                &mut left,
                &mut energy,
                &mut activity,
                take,
                segment.energy_per_hour,
            );
            if left <= 0 {
                break;
            }
        }
        // Arrival is rounded to an integer wake-up minute; any remaining fraction is standing.
        if left > 0 {
            let take = left;
            charge(
                &mut left,
                &mut energy,
                &mut activity,
                take,
                task.rest_kcal_per_hour,
            );
        }
    } else if task.kind == TaskKind::Sleep && !task.rate_changes.is_empty() {
        let mut cursor = task.start_minute;
        let mut rate = task.energy_per_hour;
        for change in &task.rate_changes {
            if change.minute > clamped_end {
                break;
            }
            let units =
                i128::from((change.minute.0 - cursor.0).max(0)) * i128::from(TIME_UNITS_PER_MINUTE);
            charge(&mut left, &mut energy, &mut activity, units, rate);
            cursor = change.minute;
            rate = change.energy_per_hour;
        }
        if left > 0 {
            let take = left;
            charge(&mut left, &mut energy, &mut activity, take, rate);
        }
    } else {
        let take = left;
        charge(
            &mut left,
            &mut energy,
            &mut activity,
            take,
            task.energy_per_hour,
        );
    }

    (energy, activity)
}

/// Evaluates exact energy reserve and remainders at `minute` in closed form using a lookup closure.
#[inline]
fn energy_at_with<'a>(
    task: &TaskRecord,
    minute: Minute,
    lookup: impl Fn(usize) -> Option<&'a BodyRoute>,
) -> EnergyState {
    let time_units = i128::from(TIME_UNITS_PER_MINUTE);
    let unit = 60 * time_units;
    let (energy, _) = integral_with(task, minute, lookup);
    let owed = i128::from(task.start_energy_remainder) * time_units
        + i128::from(task.start_energy_time_remainder)
        + energy;
    let time_remainder = owed.rem_euclid(time_units) as i64;
    let kcal = Kcal((i128::from(task.start_energy_kcal.0) - owed.div_euclid(unit)) as i32);
    let remainder = owed.rem_euclid(unit).div_euclid(time_units) as i64;
    EnergyState {
        kcal,
        remainder,
        time_remainder,
    }
}

/// Evaluates exact energy reserve and remainders at `minute` in closed form.
pub fn energy_at(task: &TaskRecord, minute: Minute, routes: Option<&[BodyRoute]>) -> EnergyState {
    energy_at_with(task, minute, |id| routes.and_then(|list| list.get(id)))
}

/// Evaluates exact energy reserve and remainders at `minute` against a sparse active route map.
pub fn energy_at_map(
    task: &TaskRecord,
    minute: Minute,
    routes: Option<&BTreeMap<usize, BodyRoute>>,
) -> EnergyState {
    energy_at_with(task, minute, |id| routes.and_then(|map| map.get(&id)))
}

#[inline]
fn water_at_with<'a>(
    task: &TaskRecord,
    minute: Minute,
    lookup: impl Fn(usize) -> Option<&'a BodyRoute>,
) -> WaterState {
    let time_units = i128::from(TIME_UNITS_PER_MINUTE);
    let unit = 60 * time_units;
    let elapsed = (minute.min(task.end_minute).0 - task.start_minute.0).max(0);
    let base = i128::from(task.start_water_remainder)
        + i128::from(elapsed) * i128::from(task.water_base_ml_per_day.0);
    let (_, raw_activity) = integral_with(task, minute, lookup);
    let activity = i128::from(task.start_water_activity_remainder) * time_units
        + i128::from(task.start_water_time_remainder)
        + raw_activity;
    let loss = (base.div_euclid(i128::from(MINUTES_PER_DAY)) + activity.div_euclid(unit)) as i32;
    let drink = if task.kind == TaskKind::Drink {
        let cap = i128::from(task.start_water_ml.0) + i128::from(loss);
        let rate_total = i128::from(elapsed) * i128::from(task.drink_ml_per_minute.0);
        cap.min(rate_total) as i32
    } else {
        0
    };
    WaterState {
        ml: Ml(task.start_water_ml.0 + loss - drink),
        remainder: base.rem_euclid(i128::from(MINUTES_PER_DAY)) as i64,
        activity_remainder: activity.rem_euclid(unit).div_euclid(time_units) as i64,
        time_remainder: activity.rem_euclid(time_units) as i64,
        loss: Ml(loss),
        drink: Ml(drink),
    }
}

/// Evaluates exact water deficit, loss, intake, and remainders at `minute` in closed form.
pub fn water_at(task: &TaskRecord, minute: Minute, routes: Option<&[BodyRoute]>) -> WaterState {
    water_at_with(task, minute, |id| routes.and_then(|list| list.get(id)))
}

/// Evaluates exact water deficit, loss, intake, and remainders at `minute` against a sparse active route map.
pub fn water_at_map(
    task: &TaskRecord,
    minute: Minute,
    routes: Option<&BTreeMap<usize, BodyRoute>>,
) -> WaterState {
    water_at_with(task, minute, |id| routes.and_then(|map| map.get(&id)))
}

fn first_threshold_minute_with<'a>(
    config: &ValleyConfig,
    task: &TaskRecord,
    lookup: impl Fn(usize) -> Option<&'a BodyRoute> + Copy,
) -> Option<ThresholdCrossing> {
    let water = water_thresholds_ref(config);
    let crossed = |name: Crossing, m: Minute| -> bool {
        match name {
            Crossing::FatalEnergy => energy_at_with(task, m, lookup).kcal <= Kcal::ZERO,
            Crossing::FatalWater => water_at_with(task, m, lookup).ml >= water.fatal,
            Crossing::Severe => water_at_with(task, m, lookup).ml >= water.urgent,
            Crossing::Hungry => energy_at_with(task, m, lookup).kcal < config.hungry_below_kcal,
            Crossing::Thirsty => water_at_with(task, m, lookup).ml >= water.thirsty,
        }
    };
    let candidates: &[Crossing] = if task.kind != TaskKind::Sleep {
        &[
            Crossing::FatalEnergy,
            Crossing::FatalWater,
            Crossing::Severe,
            Crossing::Hungry,
            Crossing::Thirsty,
        ]
    } else {
        &[
            Crossing::FatalEnergy,
            Crossing::FatalWater,
            Crossing::Severe,
        ]
    };

    let mut first: Option<Minute> = None;
    let mut crossing = Crossing::Hungry;
    let mut causes = Vec::new();

    for &name in candidates {
        if crossed(name, task.start_minute) || !crossed(name, task.end_minute) {
            continue;
        }
        let mut low = task.start_minute.0 + 1;
        let mut high = task.end_minute.0;
        while low < high {
            let mid = low + (high - low) / 2;
            if crossed(name, Minute(mid)) {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        let hit = Minute(low);
        if first.is_none_or(|prev| hit < prev) {
            first = Some(hit);
            crossing = name;
            causes.clear();
        }
        if first == Some(hit) && name.is_fatal() {
            causes.push(name);
        }
    }

    first.map(|minute| ThresholdCrossing {
        minute,
        crossing,
        causes,
    })
}

/// Finds the earliest minute inside `(start_minute, end_minute]` where a body threshold crosses.
pub fn first_threshold_minute(
    config: &ValleyConfig,
    task: &TaskRecord,
    routes: Option<&[BodyRoute]>,
) -> Option<ThresholdCrossing> {
    first_threshold_minute_with(config, task, |id| routes.and_then(|list| list.get(id)))
}

/// Finds the earliest minute inside `(start_minute, end_minute]` where a body threshold crosses,
/// backed by a sparse active route map.
pub fn first_threshold_minute_map(
    config: &ValleyConfig,
    task: &TaskRecord,
    routes: Option<&BTreeMap<usize, BodyRoute>>,
) -> Option<ThresholdCrossing> {
    first_threshold_minute_with(config, task, |id| routes.and_then(|map| map.get(&id)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nature::{BodyDraw, Personality, Sex, derive_nature};
    use crate::tasks::{ActionReason, RateChange, StartTaskParams, TaskActor, Warmth, start_task};
    use crate::units::{Cm, PointCm};

    fn ref_actor(nature: &crate::nature::PersonNature) -> TaskActor<'_> {
        TaskActor {
            nature,
            position: PointCm::new(Cm(0), Cm(0)),
            task: None,
            energy_kcal: Kcal(66_000),
            energy_remainder: 0,
            energy_time_remainder: 0,
            water_deficit_ml: Ml(0),
            water_base_remainder: 0,
            water_activity_remainder: 0,
            water_time_remainder: 0,
            carried_wood: Kg(0),
            trip_wood: Kg(0),
            berries_kcal: Kcal(0),
            nuts_kcal: Kcal(0),
            fish_kcal: Kcal(0),
            log: 0,
            child_kg: Kg(0),
        }
    }

    fn ref_nature(config: &ValleyConfig) -> crate::nature::PersonNature {
        derive_nature(
            config,
            &BodyDraw {
                sex: Sex::Male,
                adult_height_cm: Cm(165),
                adult_weight_kg: config.reference_body_kg,
                adult_grip_kg: config.reference_grip_kg,
                traits: Personality::default(),
                age_milli: 18_000,
                pregnant: false,
            },
        )
    }

    #[test]
    fn integrates_short_route_edges_exactly_and_charges_standing_after_arrival() {
        let cfg = ValleyConfig::flat_land();
        let nature = ref_nature(&cfg);
        let actor = ref_actor(&nature);
        let task = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Walk,
                minute: Minute(0),
                end_minute: Minute(2),
                place_id: None,
                route_id: Some(0),
                reason: ActionReason::GoingHome,
                warmth: Warmth::Cold,
            },
        )
        .expect("walk task");
        let routes = [BodyRoute {
            segments: vec![
                BodyRouteSegment {
                    time_units: 20_000,
                    energy_per_hour: Kcal(375),
                },
                BodyRouteSegment {
                    time_units: 70_000,
                    energy_per_hour: Kcal(250),
                },
            ],
        }];
        assert_eq!(
            energy_at(&task, Minute(2), Some(&routes)),
            EnergyState {
                kcal: Kcal(65_993),
                remainder: 41,
                time_remainder: 40_000,
            }
        );
        let w = water_at(&task, Minute(2), Some(&routes));
        assert_eq!(w.ml, Ml(6));
        assert_eq!(w.activity_remainder, 41);
        assert_eq!(w.time_remainder, 40_000);
    }

    #[test]
    fn equals_minute_accumulation_including_existing_remainders() {
        let cfg = ValleyConfig::flat_land();
        let nature = ref_nature(&cfg);
        let mut actor = ref_actor(&nature);
        actor.energy_remainder = 17;
        let task = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Pick,
                minute: Minute(0),
                end_minute: Minute(600),
                place_id: Some(0),
                route_id: None,
                reason: ActionReason::Foraging,
                warmth: Warmth::Cold,
            },
        )
        .expect("pick task");
        let mut kcal = 66_000i32;
        let mut remainder = 17i64;
        for minute in 1..=600 {
            let owed = 200 + remainder;
            kcal -= owed.div_euclid(60) as i32;
            remainder = owed.rem_euclid(60);
            assert_eq!(
                energy_at(&task, Minute(minute), None),
                EnergyState {
                    kcal: Kcal(kcal),
                    remainder,
                    time_remainder: 0,
                }
            );
        }
    }

    #[test]
    fn finds_exact_first_threshold_and_coinciding_fatal_causes() {
        let cfg = ValleyConfig::flat_land();
        let nature = ref_nature(&cfg);
        let mut actor = ref_actor(&nature);
        actor.energy_kcal = Kcal(64_010);
        let pick = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Pick,
                minute: Minute(0),
                end_minute: Minute(60),
                place_id: Some(0),
                route_id: None,
                reason: ActionReason::Foraging,
                warmth: Warmth::Cold,
            },
        )
        .expect("pick task");
        assert_eq!(
            first_threshold_minute(&cfg, &pick, None).map(|t| t.minute),
            Some(Minute(4))
        );

        let mut fatal_task = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Rest,
                minute: Minute(0),
                end_minute: Minute(60),
                place_id: None,
                route_id: None,
                reason: ActionReason::Satiated,
                warmth: Warmth::Cold,
            },
        )
        .expect("rest task");
        fatal_task.start_energy_kcal = Kcal(30);
        fatal_task.energy_per_hour = Kcal(60);
        fatal_task.start_water_ml = Ml(5_970);
        fatal_task.water_base_ml_per_day = Ml(1_440);
        fatal_task.water_extra_ml_per_kcal = Ml(0);
        let hit = first_threshold_minute(&cfg, &fatal_task, None).expect("fatal hit");
        assert_eq!(hit.minute, Minute(30));
        assert_eq!(
            hit.causes,
            vec![Crossing::FatalEnergy, Crossing::FatalWater]
        );
    }

    #[test]
    fn water_loss_activity_fractions_and_drinking_work_exactly() {
        let cfg = ValleyConfig::flat_land();
        let nature = ref_nature(&cfg);
        let mut actor = ref_actor(&nature);
        let rest = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Rest,
                minute: Minute(0),
                end_minute: Minute(1_440),
                place_id: None,
                route_id: None,
                reason: ActionReason::Satiated,
                warmth: Warmth::Cold,
            },
        )
        .expect("rest task");
        assert_eq!(water_at(&rest, Minute(1_440), None).ml, Ml(2_000));

        let pick = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Pick,
                minute: Minute(0),
                end_minute: Minute(600),
                place_id: Some(0),
                route_id: None,
                reason: ActionReason::Foraging,
                warmth: Warmth::Cold,
            },
        )
        .expect("pick task");
        for minute in 1..=600i64 {
            let expected = (2_000 * minute).div_euclid(1_440) + (110 * minute).div_euclid(60);
            assert_eq!(
                water_at(&pick, Minute(minute), None).ml,
                Ml(expected as i32)
            );
        }

        // Four hours picking plus twenty hours resting loses 2,440 ml.
        let first = water_at(&pick, Minute(240), None);
        actor.water_deficit_ml = first.ml;
        actor.water_base_remainder = first.remainder;
        actor.water_activity_remainder = first.activity_remainder;
        actor.water_time_remainder = first.time_remainder;
        let rest_after = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Rest,
                minute: Minute(240),
                end_minute: Minute(1_440),
                place_id: None,
                route_id: None,
                reason: ActionReason::Satiated,
                warmth: Warmth::Cold,
            },
        )
        .expect("rest after");
        assert_eq!(water_at(&rest_after, Minute(1_440), None).ml, Ml(2_440));

        // Sleep rate changes transition energy rate cleanly at change minute.
        let mut sleep = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Sleep,
                minute: Minute(0),
                end_minute: Minute(120),
                place_id: None,
                route_id: None,
                reason: ActionReason::Night,
                warmth: Warmth::FireAndHut,
            },
        )
        .expect("sleep");
        sleep.rate_changes.push(RateChange {
            minute: Minute(60),
            energy_per_hour: Kcal(90),
        });
        assert_eq!(energy_at(&sleep, Minute(120), None).kcal, Kcal(65_850));

        // Drinking cannot drive deficit below zero.
        let mut drink = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Drink,
                minute: Minute(0),
                end_minute: Minute(10),
                place_id: None,
                route_id: None,
                reason: ActionReason::Drinking,
                warmth: Warmth::Cold,
            },
        )
        .expect("drink");
        drink.start_water_ml = Ml(100);
        let after_drink = water_at(&drink, Minute(5), None);
        assert_eq!(after_drink.ml, Ml(0));
        assert_eq!(after_drink.drink, Ml(100) + after_drink.loss);

        assert_eq!(
            new_hydration(&cfg).water_deficit_ml,
            cfg.initial_water_deficit_ml
        );
    }
}
