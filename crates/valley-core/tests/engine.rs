//! Stage F wake/world/engine loop and Stage E integration tests ported from
//! `archive/ts-browser-life19:src/valley/{engine,food,stores,huts,fire,ties,social}.test.ts`.

use valley_core::calendar::{last_window_start_minute, minute_of_day};
use valley_core::clock::{WakeEntry, WakeKind, WakePhase, WakeQueue};
use valley_core::config::ValleyConfig;
use valley_core::engine::{
    DeathCause, ValleyEvent, ValleyState, advance_valley, clone_valley, create_valley,
    release_routes, step_valley,
};
use valley_core::food::{FoodKind, FoodLot, carried_kcal};
use valley_core::invariants::check_valley_invariants;
use valley_core::places::crop_of;
use valley_core::stores::store_kcal;
use valley_core::tasks::{ActionReason, TaskKind};
use valley_core::units::{Cm, Kcal, Kg, MINUTES_PER_DAY, Minute, Ml, PointCm};
use valley_core::view::PlaceKind;

fn flat_at(minute: i64, founders: i32, scattered: bool) -> ValleyState {
    let mut cfg = ValleyConfig::flat_land();
    cfg.founders = founders;
    cfg.scattered = scattered;
    let mut s = create_valley(cfg).expect("create flat valley");
    s.minute = Minute(minute);
    s.queue = WakeQueue::new();
    for id in 0..s.foragers.len() {
        s.foragers[id].memory.own_knowledge().fill_all();
        s.foragers[id].last_wake_minute = Minute(minute);
        s.queue.schedule(WakeEntry::new(
            Minute(minute),
            WakePhase::Person,
            id as u32,
            WakeKind::End,
        ));
    }
    let next_hour = (minute.div_euclid(60) + 1) * 60;
    s.queue.schedule(WakeEntry::new(
        Minute(next_hour),
        WakePhase::World,
        0,
        WakeKind::World,
    ));
    s
}

#[test]
fn sleeps_from_dusk_to_dawn_as_one_task() {
    let s = flat_at(1_080, 1, true);
    let asleep = step_valley(&s, Minute(1_081));
    let task = asleep.foragers[0].task.as_ref().expect("sleep task");
    assert_eq!(task.kind, TaskKind::Sleep);
    assert_eq!(task.start_minute, Minute(1_080));
    assert_eq!(task.end_minute, Minute(1_800));
    let night = step_valley(&asleep, Minute(1_799));
    assert_eq!(night.foragers[0].task, asleep.foragers[0].task);
    assert_eq!(night.totals.wake_ups, 1);
}

#[test]
fn walks_home_as_one_task_and_arrives_at_recorded_minute() {
    let mut s = flat_at(1_080, 1, true);
    let home = s.foragers[0].hearth;
    s.foragers[0].position = PointCm::new(Cm(home.x.0 - 20_000), home.y);
    let walking = step_valley(&s, Minute(1_081));
    let task = walking.foragers[0].task.as_ref().expect("walk task");
    assert_eq!(task.kind, TaskKind::Walk);
    let end = task.end_minute;
    let arrived = step_valley(&walking, end);
    assert_eq!(arrived.foragers[0].position, home);
    assert!(arrived.last_interval.iter().any(|e| matches!(
        e,
        ValleyEvent::TaskEnd(t) if t.minute == end && t.forager_id == 0
    )));
}

#[test]
fn midnight_regrowth_leaves_person_queue_entries_unchanged() {
    let s = step_valley(&flat_at(1_080, 1, true), Minute(1_439));
    let pending: Vec<WakeEntry> = s.queue.entries_of(0);
    let after = step_valley(&s, Minute(1_440));
    let pending_after: Vec<WakeEntry> = after.queue.entries_of(0);
    assert_eq!(pending_after, pending);
}

#[test]
fn interval_partitioning_matches_single_minute_steps_and_preserves_input() {
    let mut cfg = ValleyConfig::flat_land();
    cfg.founders = 2;
    cfg.scattered = false;
    let mut state = create_valley(cfg).expect("create valley");
    for p in &mut state.foragers {
        p.wood = Kg(36);
        p.stone = 1;
        p.memory.own_knowledge().fill_all();
    }
    let before = clone_valley(&state);
    let mut batch = step_valley(&state, Minute(1_440));
    let mut single = clone_valley(&state);
    for minute in 1..=1_440 {
        single = step_valley(&single, Minute(minute));
    }
    batch.last_interval.clear();
    single.last_interval.clear();
    release_routes(&mut batch);
    release_routes(&mut single);
    assert_eq!(batch.minute, single.minute);
    assert_eq!(batch.totals, single.totals);
    assert_eq!(batch.food_stock, single.food_stock);
    assert_eq!(batch.wood_stock, single.wood_stock);
    assert_eq!(batch.log_stock, single.log_stock);
    assert_eq!(batch.stone_stock, single.stone_stock);
    assert_eq!(batch.groups, single.groups);
    assert_eq!(batch.huts, single.huts);
    assert_eq!(batch.foragers, single.foragers);
    assert_eq!(batch.today, single.today);
    assert_eq!(batch.days, single.days);
    assert_eq!(state.minute, before.minute);
    assert_eq!(state.foragers, before.foragers);
}

#[test]
fn advance_valley_in_place_equals_step_valley_and_frees_old_routes() {
    let mut cfg = ValleyConfig::flat_land();
    let mut owned = create_valley(cfg).expect("create valley");
    let mut stepped = clone_valley(&owned);
    for minute in [1, 60, 61, 600, 1_440, 2_000, 2_880] {
        advance_valley(&mut owned, Minute(minute));
        stepped = step_valley(&stepped, Minute(minute));
        assert_eq!(owned.minute, stepped.minute);
        assert_eq!(owned.totals, stepped.totals);
        assert_eq!(owned.foragers, stepped.foragers);
        assert_eq!(owned.days, stepped.days);
    }
    // Second call at same minute releases routes from completed walks.
    advance_valley(&mut owned, Minute(2_880));
    let lowest = owned
        .foragers
        .iter()
        .filter_map(|p| {
            p.task.as_ref().and_then(|t| {
                matches!(t.kind, TaskKind::Walk | TaskKind::Carried)
                    .then_some(t.route_id)
                    .flatten()
            })
        })
        .min()
        .unwrap_or(owned.next_route_id);
    assert!(lowest > 0);
    for &id in owned.routes.keys() {
        assert!(id >= lowest);
    }
    cfg = owned.config.clone();
    assert_eq!(cfg.validate(), Ok(()));
    assert_eq!(check_valley_invariants(&owned), Ok(()));
}

#[test]
fn two_pickers_cannot_overdraw_a_thicket_and_full_wood_load_heads_home() {
    let mut cfg = ValleyConfig::flat_land();
    cfg.founders = 2;
    let mut s = create_valley(cfg).expect("create valley");
    s.minute = Minute(600);
    s.queue = WakeQueue::new();
    s.food_stock.fill(0);
    s.food_stock[0] = 1_000;
    let pos0 = PointCm::new(Cm(s.layout.places.x[0]), Cm(s.layout.places.y[0]));
    for id in 0..2 {
        let p = &mut s.foragers[id];
        p.position = pos0;
        p.hearth = pos0;
        p.energy_kcal = Kcal(63_000);
        p.hungry = true;
        p.memory.known_places.fill(0);
        p.memory.known_food_rev += 1;
        p.memory.place_checked_minute.fill(600);
        p.memory.checked_food_list = (0..s.layout.places.count)
            .filter(|&pid| {
                matches!(
                    s.layout.places.kind[pid],
                    PlaceKind::BerryThicket | PlaceKind::HazelThicket
                )
            })
            .map(|pid| pid as u32)
            .collect();
        p.memory.place_stock.fill(0);
        p.memory.place_stock[0] = 1_000;
        p.memory.own_knowledge().fill_all();
        s.queue.schedule(WakeEntry::new(
            Minute(600),
            WakePhase::Person,
            id as u32,
            WakeKind::End,
        ));
    }
    let next = step_valley(&s, Minute(900));
    assert!(next.food_stock[0] >= 0);
    assert_eq!(next.totals.gathered_kcal, 1_000);

    let mut w = flat_at(600, 1, true);
    let home = w.foragers[0].hearth;
    w.foragers[0].position = PointCm::new(Cm(home.x.0 - 20_000), home.y);
    let cap = w.foragers[0].nature.load_capacity_kg;
    w.foragers[0].wood = cap;
    w.foragers[0].trip_wood = cap;
    w.foragers[0].hungry = false;
    let w_next = step_valley(&w, Minute(601));
    let wt = w_next.foragers[0].task.as_ref().expect("walk task");
    assert_eq!(wt.kind, TaskKind::Walk);
    assert_eq!(wt.reason, ActionReason::TakingALoadHome);

    // Stops counting trip_wood once home.
    let mut at_home = flat_at(600, 1, true);
    at_home.foragers[0].trip_wood = Kg(10);
    at_home.foragers[0].wood = Kg(10);
    assert_eq!(
        step_valley(&at_home, Minute(601)).foragers[0].trip_wood,
        Kg::ZERO
    );
}

#[test]
fn first_day_bodies_and_meals_match_at_8_and_365_days_per_year() {
    let run = |dpy: i32| {
        let cfg = ValleyConfig {
            founders: 8,
            days_per_year: dpy,
            berry_thicket_kcal_per_year: Kcal::ZERO,
            hazel_thicket_kcal_per_year: Kcal::ZERO,
            ..ValleyConfig::default()
        };
        step_valley(&create_valley(cfg).expect("create valley"), Minute(1_440))
    };
    let r8 = run(8);
    let r365 = run(365);
    assert_eq!(r8.foragers.len(), r365.foragers.len());
    for (a, b) in r8.foragers.iter().zip(r365.foragers.iter()) {
        assert_eq!(a.energy_kcal, b.energy_kcal);
        assert_eq!(a.energy_remainder, b.energy_remainder);
        assert_eq!(a.energy_time_remainder, b.energy_time_remainder);
        assert_eq!(a.water_deficit_ml, b.water_deficit_ml);
        assert_eq!(a.water_base_remainder, b.water_base_remainder);
        assert_eq!(a.water_activity_remainder, b.water_activity_remainder);
        assert_eq!(a.carried, b.carried);
    }
}

#[test]
fn eight_canonical_founders_survive_thirty_days_with_conservation_invariants() {
    let cfg = ValleyConfig {
        founders: 8,
        ..ValleyConfig::default()
    };
    let init = create_valley(cfg).expect("create canonical valley");
    assert_eq!(check_valley_invariants(&init), Ok(()));
    let state = step_valley(&init, Minute(30 * MINUTES_PER_DAY));
    let dehydrated: Vec<usize> = state
        .foragers
        .iter()
        .filter(|p| p.death_causes.contains(&DeathCause::Dehydration))
        .map(|p| p.id)
        .collect();
    assert_eq!(dehydrated, Vec::<usize>::new());
    assert!(state.foragers.iter().all(|p| p.alive));
    assert_eq!(check_valley_invariants(&state), Ok(()));
}

#[test]
fn stores_gather_eat_and_spoil_in_full_engine_loop() {
    let mut s = flat_at(600, 1, true);
    let hazel_id = (0..s.layout.places.count)
        .find(|&id| s.layout.places.kind[id] == PlaceKind::HazelThicket)
        .expect("hazel thicket");
    let pos = PointCm::new(
        Cm(s.layout.places.x[hazel_id]),
        Cm(s.layout.places.y[hazel_id]),
    );
    let home = s.foragers[0].hearth;
    let year_min = i64::from(s.config.days_per_year) * MINUTES_PER_DAY;
    let mut nut_start = last_window_start_minute(&s.config, s.config.nut_season, s.minute);
    while nut_start.0 < 0 {
        nut_start = Minute(nut_start.0 + year_min);
    }
    s.minute = Minute(nut_start.0 + 600);
    s.queue = WakeQueue::new();
    s.queue.schedule(WakeEntry::new(
        s.minute,
        WakePhase::Person,
        0,
        WakeKind::End,
    ));
    s.queue.schedule(WakeEntry::new(
        Minute(s.minute.0 + 60),
        WakePhase::World,
        0,
        WakeKind::World,
    ));
    s.food_stock[hazel_id] = crop_of(
        &s.config,
        PlaceKind::HazelThicket,
        s.config.hazel_year_factors.normal,
    )
    .0;
    let p = &mut s.foragers[0];
    p.position = pos;
    p.energy_kcal = p.nature.reserve_max_kcal;
    p.hungry = false;
    p.wood = Kg(20);
    p.short_of_wood = false;
    p.memory.known_places[hazel_id] = s.minute.0;
    p.memory.known_food_rev += 1;
    p.memory.place_checked_minute[hazel_id] = s.minute.0;
    p.memory.checked_food_list.push(hazel_id as u32);
    p.memory.place_stock[hazel_id] = s.food_stock[hazel_id];

    let gathered = step_valley(&s, Minute(s.minute.0 + 1));
    assert_eq!(
        gathered.foragers[0].task.as_ref().map(|t| t.kind),
        Some(TaskKind::Store)
    );
    // Eat from store when hungry with no fresh food worth working.
    let mut e = flat_at(600, 1, true);
    e.food_stock.fill(0);
    e.foragers[0].memory.place_stock.fill(0);
    e.foragers[0].memory.known_places.fill(0);
    e.foragers[0].memory.place_checked_minute.fill(600);
    e.foragers[0].store = vec![FoodLot::new(FoodKind::Nuts, Kcal(5_000), Minute(500))];
    e.foragers[0].position = home;
    e.foragers[0].hearth = home;
    e.foragers[0].energy_kcal = Kcal(e.foragers[0].nature.hungry_below_kcal.0 - 500);
    e.foragers[0].hungry = true;
    let ate = step_valley(&e, Minute(660));
    assert!(store_kcal(&ate.foragers[0].store) < 5_000);
    // Spoil stored nuts after shelf life.
    let nut_shelf_days = valley_core::food::shelf_life_of(&e.config, FoodKind::Nuts);
    let spoils_at = Minute(500 + i64::from(nut_shelf_days) * MINUTES_PER_DAY);
    let midnight = Minute((spoils_at.0.div_euclid(MINUTES_PER_DAY) + 1) * MINUTES_PER_DAY);
    let mut sp = flat_at(midnight.0 - 60, 1, true);
    sp.foragers[0].store = vec![FoodLot::new(FoodKind::Nuts, Kcal(1_000), Minute(500))];
    let spoiled = step_valley(&sp, midnight);
    assert_eq!(store_kcal(&spoiled.foragers[0].store), 0);
    assert!(
        spoiled.today.store_spoiled_kcal > 0
            || spoiled.days.last().unwrap().store_spoiled_kcal == 1_000
    );
}

#[test]
fn fires_groups_and_swaps_integrate_cleanly_in_engine_loop() {
    // Shared campfire burns wood hourly at night and changes sleep rate without hourly person wake-ups.
    let mut s = flat_at(1_200, 2, false);
    s.groups[0].fire_wood = Kg(1);
    s.groups[0].fire_lit = false;
    s.queue = WakeQueue::new();
    s.queue.schedule(WakeEntry::new(
        Minute(1_200),
        WakePhase::World,
        0,
        WakeKind::World,
    ));
    for id in 0..2 {
        s.queue.schedule(WakeEntry::new(
            Minute(1_200),
            WakePhase::Person,
            id,
            WakeKind::End,
        ));
    }
    let after = step_valley(&s, Minute(1_261));
    assert_eq!(after.groups[0].fire_wood, Kg::ZERO);
    assert!(!after.groups[0].fire_lit);
    assert!(
        after
            .last_interval
            .iter()
            .any(|e| matches!(e, ValleyEvent::RateChange(_)))
    );
    assert!(minute_of_day(after.minute) == 1_261);

    // Group founding without moving either person.
    let mut g = flat_at(600, 2, true);
    let p0 = g.foragers[0].position;
    g.foragers[1].position = p0;
    g.foragers[1].hearth = p0;
    let founded = step_valley(&g, Minute(601));
    assert_eq!(founded.groups.len(), 1);
    assert!(founded.last_interval.iter().any(|e| matches!(
        e,
        ValleyEvent::GroupFounded(f) if f.founder_ids == [0, 1] && f.flag == p0
    )));
    assert!(founded.last_interval.iter().any(|e| matches!(
        e,
        ValleyEvent::TaskStart(ts) if ts.forager_id == 0 && ts.minute == Minute(600) && ts.position == p0
    )));

    // Dissolution on death returns fire wood to sole survivor.
    let mut d = flat_at(600, 2, false);
    d.groups[0].fire_wood = Kg(7);
    let survivor_wood_before = d.foragers[1].wood;
    d.foragers[0].energy_kcal = Kcal(0);
    let dissolved = step_valley(&d, Minute(601));
    assert!(!dissolved.foragers[0].alive);
    assert!(dissolved.groups[0].dissolved_minute.is_some());
    assert_eq!(dissolved.foragers[1].wood.0, survivor_wood_before.0 + 7);

    // Swap conserves wood and timestamped food and wakes counterparty same minute.
    let mut sw = flat_at(600, 2, false);
    let shared = sw.foragers[0].position;
    sw.foragers[1].position = shared;
    sw.foragers[0].wood = Kg(20);
    sw.foragers[0].energy_kcal = Kcal(sw.foragers[0].nature.hungry_below_kcal.0 - 500);
    sw.foragers[0].hungry = true;
    sw.foragers[0].skills.forage_rate = 300;
    sw.foragers[0].skills.wood_rate = 6;
    sw.foragers[1].wood = Kg(0);
    sw.foragers[1].short_of_wood = true;
    sw.foragers[1].energy_kcal = sw.foragers[1].nature.reserve_max_kcal;
    sw.foragers[1].carried = vec![FoodLot::new(FoodKind::Berries, Kcal(2_000), Minute(550))];
    sw.foragers[1].skills.forage_rate = 800;
    sw.foragers[1].skills.wood_rate = 2;
    let total_wood = sw.foragers[0].wood.0 + sw.foragers[1].wood.0 + sw.groups[0].fire_wood.0;
    let total_carried =
        carried_kcal(&sw.foragers[0].carried) + carried_kcal(&sw.foragers[1].carried);
    let swapped = step_valley(&sw, Minute(601));
    assert_eq!(
        swapped.foragers[0].wood.0 + swapped.foragers[1].wood.0 + swapped.groups[0].fire_wood.0,
        total_wood
    );
    let after_kcal = swapped.foragers[0].energy_kcal.0
        + swapped.foragers[1].energy_kcal.0
        + carried_kcal(&swapped.foragers[0].carried) as i32
        + carried_kcal(&swapped.foragers[1].carried) as i32
        + swapped.totals.metabolized_kcal as i32;
    let before_kcal = sw.foragers[0].energy_kcal.0
        + sw.foragers[1].energy_kcal.0
        + total_carried as i32
        + sw.totals.metabolized_kcal as i32;
    assert_eq!(after_kcal, before_kcal);
    // Keep unused Ml import honest via explicit dehydration check.
    assert!(swapped.foragers[1].water_deficit_ml >= Ml::ZERO);
}
