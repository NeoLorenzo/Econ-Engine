//! Task records, hourly rates, load accounting, and integer route positioning
//! ported from `archive/ts-browser-life19:src/valley/tasks.ts`.

use crate::body::TIME_UNITS_PER_MINUTE;
use crate::config::ValleyConfig;
use crate::nature::{PersonNature, person_config};
use crate::units::{Cm, Kcal, Kg, Minute, Ml, PointCm};

/// Task kinds corresponding 1:1 to TypeScript `TaskKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskKind {
    Sleep,
    Rest,
    Walk,
    Pick,
    Nuts,
    Fish,
    Drink,
    Gather,
    Cut,
    Make,
    Store,
    EatStore,
    Carried,
}

/// Shelter/fire warmth category matching TypeScript `Warmth`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Warmth {
    FireAndHut,
    Fire,
    Hut,
    Cold,
}

/// Human-readable motivation recorded on a task (matching TypeScript `ActionReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionReason {
    Drinking,
    SeekingWater,
    NoKnownRoute,
    GoingHome,
    Night,
    FillingALoad,
    Satiated,
    WaitingToSwap,
    TooLateToSetOut,
    WaitingForRegrowth,
    Foraging,
    GatheringNuts,
    Fishing,
    Gathering,
    SeekingFood,
    SeekingWood,
    SeekingCompany,
    WaitingForCompany,
    Exploring,
    Searching,
    OutForAWalk,
    GoingHomeToRest,
    TakingALoadHome,
    TakingALogHome,
    MakingAnAxe,
    GoingHomeToMakeAnAxe,
    CuttingALog,
    SeekingATree,
    WaitingForAnAxeBeingMade,
    GoingHomeToWaitForAnAxe,
    PickingFoodToBuyAnAxe,
    TakingFoodHomeToBuyAnAxe,
    WaitingToBuyAnAxe,
    FetchingAStone,
    PickingUpAStone,
    Practising,
    GoingHomeToPractise,
    FetchingAStoneToPractise,
    GatheringNutsForTheStore,
    TakingNutsHomeToStore,
    EatingFromTheStore,
    GoingHomeToEatFromTheStore,
    GatheringFoodForTheFamily,
    WaitingToBeCarried,
    Carried,
}

/// Mid-sleep rate transition (e.g., when a fire burns out overnight).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateChange {
    pub minute: Minute,
    pub energy_per_hour: Kcal,
}

/// Carried load components in whole kg and kcal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Load {
    pub wood: Kg,
    pub berries_kcal: Kcal,
    pub nuts_kcal: Kcal,
    pub fish_kcal: Kcal,
    pub log: i32,
    pub child_kg: Kg,
}

/// Hourly energy and water costs assigned to a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskRates {
    pub energy_per_hour: Kcal,
    pub water_per_hour: Ml,
}

/// Immutable snapshot captured at task start for lazy integration and settlement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRecord {
    pub carrier_id: Option<usize>,
    pub walk_start_minute: Option<Minute>,
    pub child_kg: Option<Kg>,
    pub carried_ids: Vec<usize>,
    pub start_trip_wood: Option<Kg>,
    pub start_load_kg: Option<Kg>,
    pub kind: TaskKind,
    pub start_minute: Minute,
    pub end_minute: Minute,
    pub place_id: Option<usize>,
    pub route_id: Option<usize>,
    pub energy_per_hour: Kcal,
    pub water_per_hour: Ml,
    pub water_base_ml_per_day: Ml,
    pub water_extra_ml_per_kcal: Ml,
    pub rest_kcal_per_hour: Kcal,
    pub drink_ml_per_minute: Ml,
    pub start_energy_kcal: Kcal,
    pub start_energy_remainder: i64,
    pub start_energy_time_remainder: i64,
    pub start_water_time_remainder: i64,
    pub start_water_ml: Ml,
    pub start_water_remainder: i64,
    pub start_water_activity_remainder: i64,
    pub reason: ActionReason,
    pub production_per_hour: i32,
    pub group_id: Option<usize>,
    pub whole_hut: Option<bool>,
    pub rate_changes: Vec<RateChange>,
    pub technique: Option<usize>,
    pub practice: Option<bool>,
    pub store_target: Option<Kcal>,
    pub family_kcal: Option<Kcal>,
    pub store_kcal: Option<Kcal>,
    pub room_kcal: Option<Kcal>,
}

/// Read-only actor snapshot passed to [`start_task`] so starting a task never mutates its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskActor<'a> {
    pub nature: &'a PersonNature,
    pub position: PointCm,
    pub task: Option<&'a TaskRecord>,
    pub energy_kcal: Kcal,
    pub energy_remainder: i64,
    pub energy_time_remainder: i64,
    pub water_deficit_ml: Ml,
    pub water_base_remainder: i64,
    pub water_activity_remainder: i64,
    pub water_time_remainder: i64,
    pub carried_wood: Kg,
    pub trip_wood: Kg,
    pub berries_kcal: Kcal,
    pub nuts_kcal: Kcal,
    pub fish_kcal: Kcal,
    pub log: i32,
    pub child_kg: Kg,
}

/// Parameters specifying the task to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartTaskParams {
    pub kind: TaskKind,
    pub minute: Minute,
    pub end_minute: Minute,
    pub place_id: Option<usize>,
    pub route_id: Option<usize>,
    pub reason: ActionReason,
    pub warmth: Warmth,
}

/// Geometric route segment with exact sub-minute duration for integer position interpolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoutePathSegment {
    pub start: PointCm,
    pub end: PointCm,
    pub time_units: i64,
}

/// Timed sequence of straight route segments used by [`position_along`] and [`position_at`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePath {
    pub segments: Vec<RoutePathSegment>,
}

/// Hourly sleep energy cost matching `work.ts:sleepCostOf` (`FireAndHut` and `None` use base sleep cost).
#[inline]
pub const fn sleep_cost_of(config: &ValleyConfig, warmth: Option<Warmth>) -> Kcal {
    match warmth {
        Some(Warmth::Fire) => config.fire_sleep_kcal_per_hour,
        Some(Warmth::Hut) => config.hut_sleep_kcal_per_hour,
        Some(Warmth::Cold) => config.cold_sleep_kcal_per_hour,
        Some(Warmth::FireAndHut) | None => config.sleep_kcal_per_hour,
    }
}

/// Combined mass of berries, nuts, and fish rounded down once in whole kilograms (`food.ts:foodKg`).
#[inline]
pub fn food_kg(config: &ValleyConfig, berries_kcal: Kcal, nuts_kcal: Kcal, fish_kcal: Kcal) -> Kg {
    let b = i128::from(config.berry_kcal_per_kg.0);
    let n = i128::from(config.nut_kcal_per_kg.0);
    let f = i128::from(config.fish_kcal_per_kg.0);
    let num = i128::from(berries_kcal.0) * n * f
        + i128::from(nuts_kcal.0) * b * f
        + i128::from(fish_kcal.0) * b * n;
    Kg(num.div_euclid(b * n * f) as i32)
}

/// Active trip load excluding spare wood left at home (`forager.ts:loadOf`).
#[inline]
pub fn load_of(actor: &TaskActor<'_>) -> Load {
    Load {
        wood: actor.trip_wood.min(actor.carried_wood),
        berries_kcal: actor.berries_kcal,
        nuts_kcal: actor.nuts_kcal,
        fish_kcal: actor.fish_kcal,
        log: actor.log,
        child_kg: actor.child_kg,
    }
}

/// Total carried load in whole kilograms (`forager.ts:loadKg`).
#[inline]
pub fn load_kg(config: &ValleyConfig, load: &Load) -> Kg {
    Kg(load.wood.0
        + food_kg(config, load.berries_kcal, load.nuts_kcal, load.fish_kcal).0
        + load.log * config.log_kg.0
        + load.child_kg.0)
}

/// Walking speed under `load_mass` in cm/s, floored and clamped to at least `1` (`forager.ts:speedForLoad`).
#[inline]
pub fn speed_for_load(config: &ValleyConfig, load_mass: Kg) -> Cm {
    let ref_body = i128::from(config.reference_body_kg.0);
    let factor =
        1_000 * ref_body - i128::from(config.load_slowdown_per_mille.0) * i128::from(load_mass.0);
    let speed = (i128::from(config.walk_cm_per_second.0) * factor).div_euclid(1_000 * ref_body);
    Cm(1.max(speed as i32))
}

/// Computes a person's hourly energy and water rates for `kind` and `warmth`.
pub fn task_rates(
    config: &ValleyConfig,
    nature: &PersonNature,
    kind: TaskKind,
    warmth: Warmth,
) -> TaskRates {
    let personal = person_config(config, nature);
    let energy_per_hour = match kind {
        TaskKind::Sleep => sleep_cost_of(&personal, Some(warmth)),
        TaskKind::Walk => personal.walk_kcal_per_hour,
        TaskKind::Pick | TaskKind::Nuts | TaskKind::Fish | TaskKind::Store => {
            personal.pick_kcal_per_hour
        }
        TaskKind::Gather => personal.gather_kcal_per_hour,
        TaskKind::Cut => personal.chop_kcal_per_hour,
        TaskKind::Make => personal.make_kcal_per_hour,
        TaskKind::Rest | TaskKind::Drink | TaskKind::EatStore | TaskKind::Carried => {
            personal.rest_kcal_per_hour
        }
    };
    let activity = i64::from(personal.water_extra_ml_per_kcal.0)
        * i64::from((energy_per_hour.0 - personal.rest_kcal_per_hour.0).max(0));
    let water_per_hour =
        Ml((i64::from(personal.water_base_ml_per_day.0).div_euclid(24) + activity) as i32);
    TaskRates {
        energy_per_hour,
        water_per_hour,
    }
}

/// Builds a [`TaskRecord`] from the actor's current body snapshot without mutating it.
pub fn start_task(
    config: &ValleyConfig,
    actor: &TaskActor<'_>,
    params: StartTaskParams,
) -> Result<TaskRecord, &'static str> {
    if params.end_minute <= params.minute {
        return Err("A task must end at a later safe integer minute");
    }
    let rates = task_rates(config, actor.nature, params.kind, params.warmth);
    let active_load = load_of(actor);
    Ok(TaskRecord {
        carrier_id: None,
        walk_start_minute: None,
        child_kg: None,
        carried_ids: Vec::new(),
        start_trip_wood: Some(actor.trip_wood),
        start_load_kg: Some(load_kg(config, &active_load)),
        kind: params.kind,
        start_minute: params.minute,
        end_minute: params.end_minute,
        place_id: params.place_id,
        route_id: params.route_id,
        energy_per_hour: rates.energy_per_hour,
        water_per_hour: rates.water_per_hour,
        water_base_ml_per_day: actor.nature.water_base_ml_per_day,
        water_extra_ml_per_kcal: config.water_extra_ml_per_kcal,
        rest_kcal_per_hour: actor.nature.rates.rest_kcal_per_hour,
        drink_ml_per_minute: Ml(config.drink_ml_per_second.0 * 60),
        start_energy_kcal: actor.energy_kcal,
        start_energy_remainder: actor.energy_remainder,
        start_energy_time_remainder: actor.energy_time_remainder,
        start_water_time_remainder: actor.water_time_remainder,
        start_water_ml: actor.water_deficit_ml,
        start_water_remainder: actor.water_base_remainder,
        start_water_activity_remainder: actor.water_activity_remainder,
        reason: params.reason,
        production_per_hour: 0,
        group_id: None,
        whole_hut: None,
        rate_changes: Vec::new(),
        technique: None,
        practice: None,
        store_target: None,
        family_kcal: None,
        store_kcal: None,
        room_kcal: None,
    })
}

/// Pure-integer position along `route` after `elapsed_minutes`, rounding half toward `+inf`
/// to match JavaScript `Math.round`.
pub fn position_along(route: &RoutePath, elapsed_minutes: i64) -> PointCm {
    let last = route
        .segments
        .last()
        .expect("An empty route has no position");
    let mut left = i128::from(elapsed_minutes.max(0)) * i128::from(TIME_UNITS_PER_MINUTE);
    for seg in &route.segments {
        let dur = i128::from(seg.time_units);
        if left <= dur {
            if dur <= 0 {
                return seg.start;
            }
            let dx = i128::from(seg.end.x.0) - i128::from(seg.start.x.0);
            let dy = i128::from(seg.end.y.0) - i128::from(seg.start.y.0);
            let x = seg.start.x.0 + ((2 * left * dx + dur).div_euclid(2 * dur)) as i32;
            let y = seg.start.y.0 + ((2 * left * dy + dur).div_euclid(2 * dur)) as i32;
            return PointCm::new(Cm(x), Cm(y));
        }
        left -= dur;
    }
    last.end
}

#[inline]
fn position_at_with<'a>(
    person_pos: PointCm,
    task: Option<&TaskRecord>,
    minute: Minute,
    lookup: impl Fn(usize) -> Option<&'a RoutePath>,
) -> PointCm {
    if let Some(t) = task
        && matches!(t.kind, TaskKind::Walk | TaskKind::Carried)
        && let Some(route_id) = t.route_id
        && let Some(route) = lookup(route_id)
        && !route.segments.is_empty()
    {
        let origin = t.walk_start_minute.unwrap_or(t.start_minute);
        return position_along(route, minute.0 - origin.0);
    }
    person_pos
}

/// Current world position of a person at `minute`, interpolating along active walk/carried routes.
pub fn position_at(
    routes: &[RoutePath],
    person_pos: PointCm,
    task: Option<&TaskRecord>,
    minute: Minute,
) -> PointCm {
    position_at_with(person_pos, task, minute, |id| routes.get(id))
}

/// Current world position of a person at `minute` backed by a sparse active route map.
pub fn position_at_map(
    routes: &std::collections::BTreeMap<usize, RoutePath>,
    person_pos: PointCm,
    task: Option<&TaskRecord>,
    minute: Minute,
) -> PointCm {
    position_at_with(person_pos, task, minute, |id| routes.get(&id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nature::{BodyDraw, Personality, Sex, derive_nature};

    fn ref_nature(cfg: &ValleyConfig) -> PersonNature {
        derive_nature(
            cfg,
            &BodyDraw {
                sex: Sex::Male,
                adult_height_cm: Cm(165),
                adult_weight_kg: cfg.reference_body_kg,
                adult_grip_kg: cfg.reference_grip_kg,
                traits: Personality::default(),
                age_milli: 18_000,
                pregnant: false,
            },
        )
    }

    fn base_actor(nature: &PersonNature) -> TaskActor<'_> {
        TaskActor {
            nature,
            position: PointCm::new(Cm(100), Cm(200)),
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

    #[test]
    fn assigns_existing_hourly_energy_costs_and_sleep_warmth() {
        let cfg = ValleyConfig::flat_land();
        let nature = ref_nature(&cfg);
        for (kind, expected) in [
            (TaskKind::Rest, 90),
            (TaskKind::Drink, 90),
            (TaskKind::Pick, 200),
            (TaskKind::Nuts, 200),
            (TaskKind::Fish, 200),
            (TaskKind::Gather, 250),
            (TaskKind::Cut, 360),
            (TaskKind::Make, 150),
            (TaskKind::Walk, 250),
        ] {
            assert_eq!(
                task_rates(&cfg, &nature, kind, Warmth::Cold).energy_per_hour,
                Kcal(expected),
                "kind={kind:?}"
            );
        }
        assert_eq!(
            task_rates(&cfg, &nature, TaskKind::Sleep, Warmth::FireAndHut).energy_per_hour,
            Kcal(60)
        );
        assert_eq!(
            task_rates(&cfg, &nature, TaskKind::Sleep, Warmth::Fire).energy_per_hour,
            Kcal(70)
        );
        assert_eq!(
            task_rates(&cfg, &nature, TaskKind::Sleep, Warmth::Hut).energy_per_hour,
            Kcal(75)
        );
        assert_eq!(
            task_rates(&cfg, &nature, TaskKind::Sleep, Warmth::Cold).energy_per_hour,
            Kcal(90)
        );
    }

    #[test]
    fn counts_trip_load_food_and_log_without_home_wood() {
        let cfg = ValleyConfig::flat_land();
        let nature = ref_nature(&cfg);
        let mut actor = base_actor(&nature);
        actor.carried_wood = Kg(4);
        actor.trip_wood = Kg(9);
        actor.log = 1;
        actor.berries_kcal = Kcal(1_200);
        actor.nuts_kcal = Kcal(2_500);
        actor.fish_kcal = Kcal(600);

        let load = load_of(&actor);
        assert_eq!(load.wood, Kg(4));
        assert_eq!(load_kg(&cfg, &load), Kg(43));
        assert_eq!(speed_for_load(&cfg, Kg(30)), Cm(120));
        assert_eq!(speed_for_load(&cfg, Kg(35)), Cm(119));
    }

    #[test]
    fn captures_body_snapshot_without_mutating_actor_and_rejects_bad_end() {
        let cfg = ValleyConfig::flat_land();
        let nature = ref_nature(&cfg);
        let actor = base_actor(&nature);
        let before = actor;
        let task = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Rest,
                minute: Minute(5),
                end_minute: Minute(65),
                place_id: None,
                route_id: None,
                reason: ActionReason::Satiated,
                warmth: Warmth::Cold,
            },
        )
        .expect("rest task");
        assert_eq!(task.start_minute, Minute(5));
        assert_eq!(task.end_minute, Minute(65));
        assert_eq!(task.start_energy_kcal, Kcal(66_000));
        assert_eq!(actor, before);

        assert!(
            start_task(
                &cfg,
                &actor,
                StartTaskParams {
                    kind: TaskKind::Rest,
                    minute: Minute(5),
                    end_minute: Minute(5),
                    place_id: None,
                    route_id: None,
                    reason: ActionReason::Satiated,
                    warmth: Warmth::Cold,
                },
            )
            .is_err()
        );
    }

    #[test]
    fn position_along_and_position_at_round_half_up_without_floats() {
        let routes = [RoutePath {
            segments: vec![
                RoutePathSegment {
                    start: PointCm::new(Cm(0), Cm(10)),
                    end: PointCm::new(Cm(1), Cm(0)),
                    time_units: 120_000, // 2 minutes
                },
                RoutePathSegment {
                    start: PointCm::new(Cm(1), Cm(0)),
                    end: PointCm::new(Cm(100), Cm(50)),
                    time_units: 60_000, // 1 minute
                },
            ],
        }];
        // At t = 1m (halfway): x = 0.5 -> 1, y = 5.0 -> 5.
        assert_eq!(position_along(&routes[0], 1), PointCm::new(Cm(1), Cm(5)));
        // Past end clamps to final endpoint.
        assert_eq!(
            position_along(&routes[0], 10),
            PointCm::new(Cm(100), Cm(50))
        );
        // Negative elapsed clamps to start.
        assert_eq!(position_along(&routes[0], -5), PointCm::new(Cm(0), Cm(10)));

        // Carried task uses walk_start_minute when present.
        let cfg = ValleyConfig::flat_land();
        let nature = ref_nature(&cfg);
        let actor = base_actor(&nature);
        let mut carried = start_task(
            &cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Carried,
                minute: Minute(11),
                end_minute: Minute(13),
                place_id: None,
                route_id: Some(0),
                reason: ActionReason::GoingHome,
                warmth: Warmth::Cold,
            },
        )
        .expect("carried");
        carried.walk_start_minute = Some(Minute(10));
        assert_eq!(
            position_at(&routes, actor.position, Some(&carried), Minute(11)),
            PointCm::new(Cm(1), Cm(5))
        );
        // Non-walking task returns actor's standing position.
        assert_eq!(
            position_at(&routes, actor.position, None, Minute(11)),
            actor.position
        );

        // Negative direction half-tie rounds toward +inf matching JS Math.round(9.5) == 10.
        let neg_tie = RoutePath {
            segments: vec![RoutePathSegment {
                start: PointCm::new(Cm(10), Cm(10)),
                end: PointCm::new(Cm(9), Cm(0)),
                time_units: 120_000,
            }],
        };
        assert_eq!(position_along(&neg_tie, 1), PointCm::new(Cm(10), Cm(5)));
    }
}
