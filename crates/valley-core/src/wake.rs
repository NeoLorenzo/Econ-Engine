//! Individual wake-up settlement, task scheduling, exchange, carrying, and chunk arrivals
//! ported from `archive/ts-browser-life19:src/valley/wake.ts`.

use crate::axes::{
    AxeExchangeEvent, StandState, begin_axe, cut_at, exchange_axes, log_cut, work_axe,
};
use crate::body::{energy_at_map, first_threshold_minute_map, water_at_map, water_thresholds_ref};
use crate::calendar::{is_daylight, minute_of_day};
use crate::clock::{WakeEntry, WakeKind, WakePhase};
use crate::engine::{
    AxeRequestEvent, CarriedEvent, DeathCause, DeathEvent, DeliveryEvent, DrinkEvent,
    ExchangeEvent, FireTendEvent, FishMemory, Forager, MeetEvent, Paid, Produced, TaskEndEvent,
    TaskStartEvent, ValleyEvent, ValleyState, ValleyWorkspace, WalkEvent, measure_task,
    release_route_if_unused,
};
use crate::fire::feed_fire;
use crate::food::{FoodKind, add_lots, carried_kcal, count_eaten, eat_carried, spoil};
use crate::forager::{
    TaskChoice, at_hearth, decide_task_with_workspace, next_hungry, nut_room_kcal,
    route_for_scratch, walk_speed,
};
use crate::geometry::distance_sq;
use crate::huts::{lay_log, leave_hut_if_moved};
use crate::kin::{
    are_kin_foragers, can_walk, carrier_of, children_at_home, closeness, fire_warms,
    lives_with_parent,
};
use crate::lifecycle::{age_of, birth_due, deliver};
use crate::nature::person_config;
use crate::nursing::{feed_children, milk_only, wants_feed};
use crate::perception::{
    GroupFlag, ObservationContext, for_each_person_in_chunk, observe_at_scratch,
    schedule_arrivals_scratch,
};
use crate::places::take_from;
use crate::routes::{chunk_of, estimate_minutes, nearest_frontier_scratch};
use crate::skills::{InventTarget, invent_after, practice_budget};
use crate::social::{GroupEvent, MeetHooks, dissolve_if_alone, meet};
use crate::stores::{
    DependentChild, family_day_kcal, put_into_store, store_kcal, store_target, take_from_store,
};
use crate::tasks::{ActionReason, StartTaskParams, TaskKind, position_at_map, start_task};
use crate::ties::{TieContext, TieEvent, ask, count_together, pair_at};
use crate::trade::{next_short_of_wood, swap};
use crate::units::{Kcal, Kg, MINUTES_PER_DAY, Minute, Ml, PointCm};
use crate::view::PlaceKind;
use crate::ways::{WalkFound, remember_walk};
use crate::work::{tend_fire, warmth_of};

#[inline]
const fn ceil_div(num: i128, den: i128) -> i64 {
    if num <= 0 {
        0
    } else {
        ((num + den - 1).div_euclid(den)) as i64
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Charge {
    spent: i64,
    loss: i64,
    drink: i64,
}

fn body_wake(state: &mut ValleyState, id: usize, minute: Minute) -> Charge {
    let Some(task) = state.foragers[id].task.as_ref() else {
        return Charge::default();
    };
    let energy = energy_at_map(task, minute, Some(&state.body_routes));
    let water = water_at_map(task, minute, Some(&state.body_routes));
    let clamped_energy = energy.kcal.0.max(0);
    let person = &mut state.foragers[id];
    let spent = i64::from(person.energy_kcal.0) - i64::from(clamped_energy);
    person.energy_kcal = Kcal(clamped_energy);
    person.energy_remainder = energy.remainder;
    person.energy_time_remainder = energy.time_remainder;
    person.water_deficit_ml = water.ml;
    person.water_base_remainder = water.remainder;
    person.water_activity_remainder = water.activity_remainder;
    person.water_time_remainder = water.time_remainder;
    person.water_lost_ml += i64::from(water.loss.0);
    person.water_drunk_ml += i64::from(water.drink.0);
    state.totals.metabolized_kcal += spent;
    Charge {
        spent,
        loss: i64::from(water.loss.0),
        drink: i64::from(water.drink.0),
    }
}

fn habitual_target(state: &ValleyState, person: &Forager, choice: &TaskChoice) -> bool {
    let Some(target) = choice.target else {
        return false;
    };
    if target == person.hearth {
        return true;
    }
    let Some(place_id) = choice.place_id else {
        return false;
    };
    if let Some(bank) = person.memory.known_banks.get_in(&state.nav, place_id)
        && bank.point == target
    {
        return true;
    }
    place_id < state.layout.places.count
        && state.layout.places.x[place_id] == target.x.0
        && state.layout.places.y[place_id] == target.y.0
}

fn schedule_task(
    state: &mut ValleyState,
    id: usize,
    minute: Minute,
    workspace: &mut ValleyWorkspace,
) -> Vec<ValleyEvent> {
    let record = state.record_events;
    let mut choice = {
        let view = state.local_view_of(id, minute);
        decide_task_with_workspace(&view, &mut workspace.persons[id], &mut workspace.nav)
    };
    if choice.promote_spare_axe
        && state.foragers[id].axe.is_none()
        && let Some(spare) = state.foragers[id].spare_axe.take()
    {
        state.foragers[id].axe = Some(spare);
    }
    if let Some(trip) = choice.set_trip {
        state.foragers[id].trip = trip;
    }
    if choice.set_store_trip {
        state.foragers[id].store_trip = true;
    }

    let mut route_id: Option<usize> = None;
    let mut found: Option<WalkFound> = None;
    let mut end = minute.0 + 60;

    if choice.kind == TaskKind::Walk
        && let Some(target) = choice.target
    {
        let habitual = habitual_target(state, &state.foragers[id], &choice);
        let mut walk = choice.walk.take().or_else(|| {
            route_for_scratch(
                &state.config,
                &state.nav,
                &state.foragers[id],
                minute,
                target,
                habitual,
                &mut workspace.persons[id],
                &mut workspace.nav,
            )
        });
        if walk.is_none()
            && let Some(frontier) = nearest_frontier_scratch(
                &state.nav,
                &state.foragers[id].memory.knowledge,
                state.foragers[id].position,
                &mut workspace.persons[id],
                &mut workspace.nav,
            )
        {
            walk = route_for_scratch(
                &state.config,
                &state.nav,
                &state.foragers[id],
                minute,
                frontier,
                false,
                &mut workspace.persons[id],
                &mut workspace.nav,
            );
            choice.target = Some(frontier);
            choice.place_id = None;
        }
        if let Some(w) = walk
            && !w.route.segments.is_empty()
        {
            let rev = state.foragers[id].memory.knowledge.revision;
            remember_walk(&state.config, rev, &mut state.foragers[id].ways, &w, minute);
            if choice.reason == ActionReason::OutForAWalk {
                state.foragers[id].leisure_minute = minute.0;
            }
            let rid = state.next_route_id;
            state.next_route_id += 1;
            end = minute.0 + w.route.minutes.0;
            state.body_routes.insert(rid, w.route.to_body_route());
            state.route_paths.insert(rid, w.route.to_route_path());
            state.routes.insert(rid, w.route.clone());
            route_id = Some(rid);
            found = Some(w);
        } else {
            choice = TaskChoice::rest(ActionReason::NoKnownRoute);
        }
    }

    let mod_min = minute_of_day(minute);
    let dusk_min = i64::from(state.config.dusk_hour) * 60;
    let dawn_min = i64::from(state.config.dawn_hour) * 60;

    if choice.kind == TaskKind::Sleep {
        end = minute.0 - mod_min
            + if mod_min < dawn_min {
                0
            } else {
                MINUTES_PER_DAY
            }
            + dawn_min;
    }
    if choice.kind == TaskKind::Rest && is_daylight(&state.config, minute) {
        end = end.min(minute.0 - mod_min + dusk_min);
    }
    if choice.kind == TaskKind::Drink {
        let num = (i64::from(state.foragers[id].water_deficit_ml.0)
            - i64::from(state.config.drink_stop_ml.0))
        .max(0) as i128
            * 1_440;
        let den = i128::from(state.config.drink_ml_per_second.0) * 60 * 1_440
            - i128::from(state.foragers[id].nature.water_base_ml_per_day.0);
        end = minute.0 + ceil_div(num, den.max(1)).max(1);
    }
    if matches!(
        choice.kind,
        TaskKind::Pick | TaskKind::Nuts | TaskKind::Fish | TaskKind::Gather | TaskKind::Store
    ) {
        let person = &state.foragers[id];
        let rate = i128::from(choice.production_per_hour);
        let stock = i128::from(choice.expected_stock);
        let room = match choice.kind {
            TaskKind::Gather => {
                i128::from((person.nature.load_capacity_kg.0 - person.trip_wood.0).max(0))
            }
            TaskKind::Store => i128::from(nut_room_kcal(&state.config, person)),
            _ => i128::from(
                (i64::from(person.nature.reserve_max_kcal.0)
                    - i64::from(person.energy_kcal.0)
                    - carried_kcal(&person.carried)
                    + choice.desired_carried_kcal.unwrap_or(0))
                .max(0),
            ),
        };
        let net = match choice.kind {
            TaskKind::Gather | TaskKind::Store => rate,
            _ => rate - i128::from(person.nature.rates.pick_kcal_per_hour.0),
        };
        let duration = ceil_div(stock * 60, rate.max(1)).min(ceil_div(room * 60, net.max(1)));
        let home = if at_hearth(person) {
            0
        } else {
            estimate_minutes(
                &state.config,
                person.position,
                person.hearth,
                walk_speed(&state.config, person) * 60,
                0,
            )
            .0
        };
        let left = dusk_min - person.nature.dusk_margin_minutes.0 - mod_min - home;
        end = minute.0 + duration.min(left).max(1);
    }
    if choice.kind == TaskKind::EatStore {
        let person = &state.foragers[id];
        let rate = i128::from(state.config.store_kcal_per_hour.0);
        let room = (i64::from(person.nature.reserve_max_kcal.0)
            - i64::from(person.energy_kcal.0)
            - carried_kcal(&person.carried))
        .max(0) as i128;
        let stored = store_kcal(&person.store) as i128;
        let net = (rate - i128::from(person.nature.rates.rest_kcal_per_hour.0)).max(1);
        end = minute.0
            + ceil_div(stored * 60, rate.max(1))
                .min(ceil_div(room * 60, net))
                .max(1);
    }

    let mut before_events = Vec::new();
    if choice.kind == TaskKind::Make {
        if state.foragers[id].making.is_none() {
            let mut book = state.axe_book();
            let mut actor = state.foragers[id].axe_actor(state.parent_huts(id));
            begin_axe(
                &state.config,
                &state.layout.places,
                &state.huts,
                &mut book,
                &mut actor,
                minute,
                choice.practice,
            );
            state.apply_axe_book(book);
            state.foragers[id].apply_axe_actor(actor);
        }
        let making = state.foragers[id].making.unwrap();
        let target_secs = if making.break_at >= 0 {
            making.break_at
        } else {
            making.needed
        };
        let left_secs = (target_secs - making.worked).max(0);
        let dusk_left = dusk_min - state.foragers[id].nature.dusk_margin_minutes.0 - mod_min;
        let practice_left = if choice.practice {
            practice_budget(
                &state.config,
                state.foragers[id].nature.conscientiousness_practice,
            ) - state.foragers[id].practiced_today
        } else {
            i64::MAX
        };
        end = minute.0
            + ceil_div(i128::from(left_secs), 60)
                .min(dusk_left)
                .min(practice_left)
                .max(1);
    }
    if choice.kind == TaskKind::Cut {
        let person = &state.foragers[id];
        let axe_q = i128::from(person.axe.expect("cut requires an axe").quality.max(1));
        let cut_left = i128::from((log_cut(&state.config) - person.chop_remainder).max(0));
        let home = estimate_minutes(
            &state.config,
            person.position,
            person.hearth,
            walk_speed(&state.config, person) * 60,
            0,
        )
        .0;
        let dusk_left = dusk_min - person.nature.dusk_margin_minutes.0 - mod_min - home;
        end = minute.0 + ceil_div(cut_left, axe_q * 60).min(dusk_left).max(1);
    }
    if choice.kind == TaskKind::Gather
        && choice
            .place_id
            .is_some_and(|pid| state.layout.places.kind[pid] == PlaceKind::StoneOutcrop)
    {
        end = minute.0 + 1;
    }
    if choice.kind == TaskKind::Sleep && state.foragers[id].group_id.is_none() {
        let person = &mut state.foragers[id];
        let burned = tend_fire(
            &state.config,
            &mut person.wood,
            &mut person.fire_hour,
            &mut person.warm,
            minute,
        );
        if burned.0 > 0 {
            state.totals.burned_wood += i64::from(burned.0);
            state.today.burned_wood += i64::from(burned.0);
            before_events.push(ValleyEvent::FireTend(FireTendEvent {
                minute,
                forager_id: id,
                burned,
                lit: person.warm,
            }));
        }
    }

    let fire = fire_warms(&state.foragers, &state.groups, &state.foragers[id]);
    let sheltered = state.sheltered_at(id);
    let warmth = warmth_of(fire, sheltered);
    let pcfg = person_config(&state.config, &state.foragers[id].nature);
    let mut task = {
        let actor = state.foragers[id].task_actor();
        start_task(
            &state.config,
            &actor,
            StartTaskParams {
                kind: choice.kind,
                minute,
                end_minute: Minute(end.max(minute.0 + 1)),
                place_id: if choice.kind == TaskKind::Walk {
                    None
                } else {
                    choice.place_id
                },
                route_id,
                reason: choice.reason,
                warmth,
            },
        )
        .expect("task end minute must exceed start minute")
    };
    task.group_id = state.foragers[id].group_id;
    task.whole_hut = Some(sheltered);
    task.production_per_hour = choice.production_per_hour;
    if choice.kind == TaskKind::Store {
        let children = state.dependent_children(id);
        let person = &state.foragers[id];
        let fam = family_day_kcal(
            &state.config,
            person.nature.pregnant,
            &children,
            minute,
            true,
            true,
        );
        let target = store_target(
            &state.config,
            person.nature.weight_kg,
            person.nature.traits.conscientiousness,
            minute,
            fam,
        );
        task.family_kcal = Some(Kcal(fam as i32));
        task.store_target = Some(Kcal(target as i32));
        task.store_kcal = Some(Kcal(store_kcal(&person.store) as i32));
        task.room_kcal = Some(Kcal(nut_room_kcal(&state.config, person) as i32));
    }
    if choice.kind == TaskKind::Make {
        task.technique = state.foragers[id].making.map(|m| m.technique);
        task.practice = Some(choice.practice);
    }

    state.queue.schedule(WakeEntry::new(
        task.end_minute,
        WakePhase::Person,
        id as u32,
        WakeKind::End,
    ));
    if let Some(threshold) = first_threshold_minute_map(&pcfg, &task, Some(&state.body_routes))
        && threshold.minute < task.end_minute
    {
        state.queue.schedule(WakeEntry::new(
            threshold.minute,
            WakePhase::Person,
            id as u32,
            WakeKind::Threshold,
        ));
    }

    let pos = state.foragers[id].position;
    let task_snapshot = record.then(|| task.clone());
    state.foragers[id].task = Some(task);

    let mut events = before_events;
    if let Some(snap) = task_snapshot {
        events.push(ValleyEvent::TaskStart(TaskStartEvent {
            minute,
            forager_id: id,
            task: snap,
            position: pos,
            ate_kcal: None,
            spoiled_kcal: None,
        }));
    }

    if choice.kind == TaskKind::Walk
        && let (Some(rid), Some(w)) = (route_id, found)
    {
        if record {
            events.push(ValleyEvent::Walk(WalkEvent {
                minute,
                forager_id: id,
                route_id: rid,
                plan: w.plan,
                rechecked: w.rechecked,
                way_id: w.way_id,
            }));
        }
        let mut queue = std::mem::take(&mut state.queue);
        let presences = state.presences();
        schedule_arrivals_scratch(
            &mut queue,
            &state.nav,
            &state.people_index,
            &presences,
            id,
            Some(rid),
            &state.routes[&rid],
            minute,
            &mut workspace.nav,
        );
        state.queue = queue;
    }

    events
}

fn credit_task(
    state: &mut ValleyState,
    id: usize,
    task: &crate::tasks::TaskRecord,
    minute: Minute,
    events: &mut Vec<ValleyEvent>,
) -> Produced {
    measure_task(state, id, minute);
    let elapsed = minute.0 - task.start_minute.0;
    let mut produced = Produced::default();

    if matches!(
        task.kind,
        TaskKind::Pick | TaskKind::Nuts | TaskKind::Fish | TaskKind::Store
    ) {
        let owed =
            state.foragers[id].pick_remainder + i64::from(task.production_per_hour) * elapsed;
        let cap = if task.kind == TaskKind::Store {
            i64::from(task.room_kcal.map_or(0, |k| k.0))
        } else {
            i64::MAX
        };
        let wanted = owed.div_euclid(60).min(cap) as i32;
        if task.kind == TaskKind::Fish {
            let pid = task.place_id.expect("fish requires bank id");
            let body_id = state.foragers[id]
                .memory
                .known_banks
                .get_in(&state.nav, pid)
                .expect("known bank must exist")
                .body_id;
            let fish = state
                .fish
                .iter_mut()
                .find(|b| b.body_id == body_id)
                .expect("fish body must exist");
            let caught = i64::from(wanted.max(0)).min(fish.stock);
            fish.stock -= caught;
            fish.caught += caught;
            state.fish_kcal -= caught;
            let fstock = fish.stock as i32;
            let fcap = fish.capacity as i32;
            state.foragers[id].fish_memory.insert(
                body_id,
                FishMemory {
                    stock: fstock,
                    capacity: fcap,
                    minute,
                },
            );
            *state.today.fish_catch_by_body.entry(body_id).or_insert(0) += caught;
            state.foragers[id].pick_remainder = if fstock > 0 { owed.rem_euclid(60) } else { 0 };
            produced.kcal = caught;
        } else {
            let pid = task.place_id.expect("forage requires place id");
            let taken = take_from(&mut state.food_stock, pid, wanted.max(0));
            state.foragers[id].pick_remainder = if state.food_stock[pid] > 0 {
                owed.rem_euclid(60)
            } else {
                0
            };
            produced.kcal = i64::from(taken);
        }
        if produced.kcal > 0 {
            let food = match task.kind {
                TaskKind::Pick => FoodKind::Berries,
                TaskKind::Fish => FoodKind::Fish,
                _ => FoodKind::Nuts,
            };
            let added = add_lots(
                &state.foragers[id].carried,
                &[crate::food::FoodLot::new(
                    food,
                    Kcal(produced.kcal as i32),
                    minute,
                )],
            );
            state.foragers[id].carried = added;
        }
        state.totals.gathered_kcal += produced.kcal;
        state.today.gathered_kcal += produced.kcal;
        match task.kind {
            TaskKind::Pick => state.today.gathered_berries_kcal += produced.kcal,
            TaskKind::Nuts | TaskKind::Store => state.today.gathered_nuts_kcal += produced.kcal,
            TaskKind::Fish => state.today.gathered_fish_kcal += produced.kcal,
            _ => {}
        }
        state.foragers[id].seconds_today.forage += elapsed * 60;
        state.foragers[id].seconds_worked.forage += elapsed * 60;
    }

    if task.kind == TaskKind::EatStore {
        let wanted = (i64::from(state.config.store_kcal_per_hour.0) * elapsed).div_euclid(60);
        let taken = take_from_store(&mut state.foragers[id].store, wanted);
        if taken.kcal > 0 {
            let added = add_lots(&state.foragers[id].carried, &taken.lots);
            state.foragers[id].carried = added;
            events.push(ValleyEvent::FromStore {
                minute,
                forager_id: id,
                kcal: taken.kcal,
            });
        }
    }

    if task.kind == TaskKind::Make && state.foragers[id].making.is_some() {
        let mut book = state.axe_book();
        let mut actor = state.foragers[id].axe_actor(state.parent_huts(id));
        let result = work_axe(&state.config, &mut book, &mut actor, elapsed * 60, minute);
        state.apply_axe_book(book);
        state.foragers[id].apply_axe_actor(actor);
        if task.practice == Some(true) {
            state.foragers[id].practiced_today += elapsed;
        }
        if let Some(made) = result.made {
            events.push(ValleyEvent::Made(made));
            state.today.axes_made += 1;
            if made.for_sale {
                state.today.axes_made_for_sale += 1;
            }
            state.today.axes_made_by_id[id] += 1;
            state.today.axes_made_by_technique[made.axe.technique] += 1;
        }
        if let Some(broke) = result.broke {
            events.push(ValleyEvent::Broke(broke));
        }
        if let Some(dismantled) = result.dismantled {
            events.push(ValleyEvent::Dismantled(dismantled));
        }
        if let Some(learnt) = result.learnt {
            events.push(ValleyEvent::Learnt(learnt));
        }
        let ideas_events = {
            let p = &mut state.foragers[id];
            invent_after(
                &state.config,
                InventTarget {
                    forager_id: id,
                    openness_invent: p.nature.openness_invent,
                    ideas: &mut p.ideas,
                    known: p.known,
                    experience: &p.experience,
                    proficiency: &mut p.skills.proficiency,
                },
                result.worked,
                minute,
            )
        };
        for ev in ideas_events {
            events.push(ValleyEvent::Idea(ev));
        }
    }

    if task.kind == TaskKind::Cut {
        let pid = task.place_id.expect("cut requires stand id");
        let mut stands = StandState {
            log_stock: std::mem::take(&mut state.log_stock),
            wood_stock: std::mem::take(&mut state.wood_stock),
            felled_minute: std::mem::take(&mut state.felled_minute),
            log_regrowth: std::mem::take(&mut state.log_regrowth),
        };
        let mut world_totals = state.axe_world_totals();
        let mut actor = state.foragers[id].axe_actor(state.parent_huts(id));
        let result = cut_at(
            &state.config,
            &mut stands,
            &mut world_totals,
            &mut actor,
            pid,
            elapsed * 60,
            minute,
        );
        state.log_stock = stands.log_stock;
        state.wood_stock = stands.wood_stock;
        state.felled_minute = stands.felled_minute;
        state.log_regrowth = stands.log_regrowth;
        state.apply_axe_world_totals(world_totals);
        state.foragers[id].apply_axe_actor(actor);
        if let Some(cut) = result.cut {
            produced.logs = 1;
            events.push(ValleyEvent::Cut(cut));
        }
        if let Some(worn) = result.worn {
            events.push(ValleyEvent::Worn(worn));
        }
    }

    if task.kind == TaskKind::Gather
        && let Some(pid) = task.place_id
    {
        if state.layout.places.kind[pid] == PlaceKind::StoneOutcrop {
            if elapsed > 0 {
                let s = take_from(&mut state.stone_stock, pid, 1);
                produced.stones = s;
                state.foragers[id].stone += s;
            }
            return produced;
        }
        let owed =
            state.foragers[id].gather_remainder + i64::from(task.production_per_hour) * elapsed;
        let room =
            (state.foragers[id].nature.load_capacity_kg.0 - state.foragers[id].trip_wood.0).max(0);
        let taken = take_from(
            &mut state.wood_stock,
            pid,
            (owed.div_euclid(60) as i32).min(room),
        );
        state.foragers[id].gather_remainder = if state.wood_stock[pid] > 0 {
            owed.rem_euclid(60)
        } else {
            0
        };
        produced.wood = taken;
        state.foragers[id].wood = Kg(state.foragers[id].wood.0 + taken);
        state.foragers[id].trip_wood = Kg(state.foragers[id].trip_wood.0 + taken);
        state.totals.gathered_wood += i64::from(taken);
        state.today.gathered_wood += i64::from(taken);
        state.today.gathered_wood_by_id[id] += i64::from(taken);
        state.foragers[id].seconds_today.gather += elapsed * 60;
        state.foragers[id].seconds_worked.gather += elapsed * 60;
    }

    produced
}

fn exchange(state: &mut ValleyState, id: usize, minute: Minute, events: &mut Vec<ValleyEvent>) {
    let group_id = state.foragers[id].group_id;
    let at = position_at_map(
        &state.route_paths,
        state.foragers[id].position,
        state.foragers[id].task.as_ref(),
        minute,
    );
    let talk_sq = (i64::from(state.config.talk_radius_cm.0)
        * i64::from(state.config.talk_radius_cm.0)) as u64;

    // Only materialize traders and axe actors for `id` and living same-group people within talking range.
    let mut participants: Vec<(usize, PointCm)> = Vec::new();
    let mut has_other = false;
    for other in &state.foragers {
        if other.group_id != group_id {
            continue;
        }
        if other.id == id {
            participants.push((other.id, at));
            continue;
        }
        if !other.alive {
            continue;
        }
        let point = position_at_map(
            &state.route_paths,
            other.position,
            other.task.as_ref(),
            minute,
        );
        if distance_sq(point, at) <= talk_sq {
            has_other = true;
            participants.push((other.id, point));
        }
    }
    if !has_other {
        return;
    }

    let mut local_idx = 0usize;
    let mut traders = Vec::with_capacity(participants.len());
    let mut axe_actors = Vec::with_capacity(participants.len());
    for (idx, &(oid, point)) in participants.iter().enumerate() {
        if oid == id {
            local_idx = idx;
        }
        let other = &state.foragers[oid];
        let other_parents = state.parent_huts(oid);
        let energy = match &other.task {
            Some(task) => Kcal(
                energy_at_map(task, minute, Some(&state.body_routes))
                    .kcal
                    .0
                    .max(0),
            ),
            None => other.energy_kcal,
        };
        let water = match &other.task {
            Some(task) => water_at_map(task, minute, Some(&state.body_routes)).ml,
            None => other.water_deficit_ml,
        };
        let pcfg = person_config(&state.config, &other.nature);
        let alive_now =
            other.alive && energy > Kcal::ZERO && water < water_thresholds_ref(&pcfg).fatal;
        let mut t = other.trader_state();
        t.position = point;
        t.energy_kcal = energy;
        t.alive = alive_now;
        traders.push(t);
        let mut a = other.axe_actor_lite(other_parents);
        a.position = point;
        a.energy_kcal = energy;
        a.alive = alive_now;
        axe_actors.push(a);
    }

    let exchanged = swap(&state.config, local_idx, &mut traders, minute);
    if state.record_events {
        for q in exchanged.quotes {
            events.push(ValleyEvent::Quote(q));
        }
    }
    let mut to_address = Vec::new();
    for tr in exchanged.swaps {
        if state.record_events {
            events.push(ValleyEvent::Exchange(ExchangeEvent(tr)));
        }
        state.totals.swapped_wood += i64::from(tr.wood.0);
        state.totals.swapped_kcal += tr.kcal;
        state.today.swaps += 1;
        state.today.swapped_wood += i64::from(tr.wood.0);
        state.today.swapped_kcal += tr.kcal;
        state.totals.first_swap_minute.get_or_insert(minute);
        to_address.push(if tr.seller_id == id {
            tr.buyer_id
        } else {
            tr.seller_id
        });
    }

    // Keep axe actors aligned with carried food/wood updated by swaps.
    for idx in 0..participants.len() {
        axe_actors[idx].carried = traders[idx].carried.clone();
        axe_actors[idx].wood = traders[idx].wood;
    }

    let mut world_totals = state.axe_world_totals();
    let axe_events = exchange_axes(
        &state.config,
        &state.huts,
        &mut world_totals,
        &mut axe_actors,
        local_idx,
        minute,
    );
    state.apply_axe_world_totals(world_totals);
    for ev in axe_events {
        match ev {
            AxeExchangeEvent::Promise(p) => {
                if state.record_events {
                    events.push(ValleyEvent::Promise(p));
                    events.push(ValleyEvent::AxeRequest(AxeRequestEvent {
                        minute,
                        forager_id: p.asker_id,
                        other_id: p.promiser_id,
                    }));
                }
                to_address.push(p.promiser_id);
            }
            AxeExchangeEvent::Sale(s) => {
                if state.record_events {
                    events.push(ValleyEvent::Sale(s));
                }
                state.today.axes_sold += 1;
                state.today.axes_sold_by_id[s.seller_id] += 1;
                state.today.axes_bought_by_id[s.buyer_id] += 1;
                to_address.push(if s.seller_id == id {
                    s.buyer_id
                } else {
                    s.seller_id
                });
            }
            AxeExchangeEvent::Idea(ie) => {
                if state.record_events {
                    events.push(ValleyEvent::Idea(ie));
                }
            }
        }
    }

    for (idx, &(oid, _)) in participants.iter().enumerate() {
        let owner = &mut state.foragers[oid];
        owner.swap_totals = traders[idx].swap_totals;
        owner.heard_terms = traders[idx].heard_terms;
        // Take carried/wood from axe_actors (which includes both swap and axe-sale updates).
        owner.carried = std::mem::take(&mut axe_actors[idx].carried);
        owner.wood = axe_actors[idx].wood;
        owner.axe = axe_actors[idx].axe;
        owner.spare_axe = axe_actors[idx].spare_axe;
        owner.ideas = axe_actors[idx].ideas;
        owner.skills.proficiency = std::mem::take(&mut axe_actors[idx].proficiency);
        owner.heard_ask = axe_actors[idx].heard_ask;
        owner.promised = axe_actors[idx].promised;
        owner.axe_totals = axe_actors[idx].axe_totals;
    }

    for other_id in to_address {
        address(state, other_id, minute);
    }
}

/// Settles one person's wake-up at `minute`. `fate` is supplied only by the midnight lifecycle
/// when the `fate:<day>` draw falls below the person's illness hazard.
pub fn person_wake(
    state: &mut ValleyState,
    id: usize,
    minute: Minute,
    kind: WakeKind,
    fate: Option<u32>,
) -> Vec<ValleyEvent> {
    let mut workspace = ValleyWorkspace::for_valley(state);
    person_wake_with_workspace(state, id, minute, kind, fate, &mut workspace)
}

pub(crate) fn person_wake_with_workspace(
    state: &mut ValleyState,
    id: usize,
    minute: Minute,
    _kind: WakeKind,
    fate: Option<u32>,
    workspace: &mut ValleyWorkspace,
) -> Vec<ValleyEvent> {
    if !state.foragers[id].alive {
        return Vec::new();
    }
    let record = state.record_events;
    state.queue.cancel_person(id as u32, None);
    let mut events = Vec::new();
    let ended_task = state.foragers[id].task.take();
    let mut ended_index: Option<usize> = None;
    let mut finished_route_id: Option<usize> = None;

    if let Some(task) = ended_task.as_ref() {
        // Put task back briefly so `body_wake`, `measure_task`, and `credit_task` see exact state.
        state.foragers[id].task = Some(task.clone());
        let charge = body_wake(state, id, minute);
        if task.kind == TaskKind::Drink && charge.drink > 0 {
            let pid = task.place_id.expect("drink requires bank id");
            let bank = state.foragers[id]
                .memory
                .known_banks
                .get_in(&state.nav, pid)
                .expect("known bank must exist");
            *state.water_withdrawals.entry(bank.body_id).or_insert(0) += charge.drink;
            if record {
                events.push(ValleyEvent::Drink(DrinkEvent {
                    minute,
                    forager_id: id,
                    bank_id: bank.id,
                    body_id: bank.body_id,
                    seconds: (minute.0 - task.start_minute.0) * 60,
                    volume_ml: Ml(charge.drink as i32),
                    deficit_before_ml: task.start_water_ml,
                    deficit_after_ml: state.foragers[id].water_deficit_ml,
                    loss_ml: Ml(charge.loss as i32),
                }));
            }
        }
        let produced = credit_task(state, id, task, minute, &mut events);
        let point = position_at_map(
            &state.route_paths,
            state.foragers[id].position,
            Some(task),
            minute,
        );
        state.foragers[id].position = point;
        if record {
            ended_index = Some(events.len());
            events.push(ValleyEvent::TaskEnd(TaskEndEvent {
                minute,
                forager_id: id,
                task: task.clone(),
                position: point,
                produced,
                paid: Paid {
                    kcal: charge.spent,
                    water_loss_ml: charge.loss,
                    drank_ml: charge.drink,
                },
                ate_kcal: None,
                spoiled_kcal: None,
            }));
        }
        if task.kind == TaskKind::Walk {
            for &child_id in &task.carried_ids {
                address(state, child_id, minute);
            }
        }
        if task.kind == TaskKind::Carried {
            state.today.carried_minutes += minute.0 - task.start_minute.0;
        }
        if matches!(task.kind, TaskKind::Walk | TaskKind::Carried) {
            finished_route_id = task.route_id;
        }
    }

    state.foragers[id].task = None;
    if let Some(rid) = finished_route_id {
        release_route_if_unused(state, rid);
    }
    state.foragers[id].last_wake_minute = minute;
    state.totals.wake_ups += 1;
    state.today.wake_ups_by_id[id] += 1;

    if birth_due(&state.config, &state.foragers[id], minute) {
        events.push(ValleyEvent::Born(deliver(state, id, minute)));
    }

    let starved = state.foragers[id].energy_kcal <= Kcal::ZERO;
    let pcfg = person_config(&state.config, &state.foragers[id].nature);
    let parched = state.foragers[id].water_deficit_ml >= water_thresholds_ref(&pcfg).fatal;
    if starved || parched || fate.is_some() {
        let illness = !starved && !parched;
        state.today.deaths += 1;
        if starved {
            state.today.starvation_deaths += 1;
        }
        if parched {
            state.today.dehydration_deaths += 1;
        }
        if illness {
            state.today.illness_deaths += 1;
        }
        let mut causes = Vec::new();
        if starved {
            causes.push(DeathCause::Starvation);
        }
        if parched {
            causes.push(DeathCause::Dehydration);
        }
        let age_m = age_of(&state.config, &state.foragers[id], minute);
        let cause = if illness {
            DeathCause::Illness
        } else if starved && parched {
            DeathCause::StarvationAndDehydration
        } else if starved {
            DeathCause::Starvation
        } else {
            DeathCause::Dehydration
        };
        let partner = state.foragers[id].partner_id;
        let group_id = state.foragers[id].group_id;
        {
            let person = &mut state.foragers[id];
            person.alive = false;
            person.death_minute = Some(minute);
            person.death_second = Some(0);
            person.death_causes = causes;
            person.partner_id = None;
            person.pregnancy = None;
        }
        if let Some(pid) = partner {
            state.foragers[pid].partner_id = None;
        }
        events.push(ValleyEvent::Death(DeathEvent {
            minute,
            forager_id: id,
            second: 0,
            cause,
            draw: if illness { fate } else { None },
            age_milli: age_m,
        }));
        let waiting_children: Vec<usize> = state
            .foragers
            .iter()
            .filter(|c| {
                c.mother_id == Some(id)
                    && c.alive
                    && c.task.is_none()
                    && c.last_wake_minute == minute
            })
            .map(|c| c.id)
            .collect();
        for child_id in waiting_children {
            address(state, child_id, minute);
        }
        if let Some(gid) = group_id {
            let mut members = state.social_members();
            let dissolved = dissolve_if_alone(&mut state.groups, &mut members, gid, minute);
            state.apply_social_members(members);
            if let Some(d) = dissolved {
                state.today.dissolutions += 1;
                events.push(ValleyEvent::GroupDissolved(d));
                if let Some(survivor) = d.survivor_id {
                    address(state, survivor, minute);
                }
            }
        }
        state.locate_people_in_place(minute);
        return events;
    }

    let spoiled = spoil(&state.config, &state.foragers[id].carried, minute);
    state.foragers[id].carried = spoiled.lots;
    state.totals.spoiled_kcal += spoiled.spoiled_kcal;
    state.today.spoiled_kcal += spoiled.spoiled_kcal;

    let (eaten_kcal, eaten_lots) = if milk_only(&state.config, &state.foragers[id], minute) {
        (0, Vec::new())
    } else {
        let room = i64::from(state.foragers[id].nature.reserve_max_kcal.0)
            - i64::from(state.foragers[id].energy_kcal.0);
        let eaten = eat_carried(&state.foragers[id].carried, room);
        state.foragers[id].carried = eaten.rest;
        state.foragers[id].energy_kcal =
            Kcal(state.foragers[id].energy_kcal.0 + eaten.taken_kcal as i32);
        (eaten.taken_kcal, eaten.taken)
    };
    count_eaten(&mut state.today.eaten, &eaten_lots);

    if at_hearth(&state.foragers[id]) {
        let pos = state.foragers[id].position;
        let person = &mut state.foragers[id];
        if let Some(stored) =
            put_into_store(id, pos, &mut person.carried, &mut person.store, minute)
        {
            events.push(ValleyEvent::Stored(stored));
        }
        person.store_trip = false;
    }

    if let Some(idx) = ended_index
        && let ValleyEvent::TaskEnd(end_ev) = &mut events[idx]
    {
        end_ev.ate_kcal = Some(eaten_kcal);
        end_ev.spoiled_kcal = Some(spoiled.spoiled_kcal);
    }

    let was_hungry = state.foragers[id].hungry;
    let was_thirsty = state.foragers[id].thirsty;
    let set_flags = |p: &mut Forager, config: &crate::config::ValleyConfig| {
        let pcfg = person_config(config, &p.nature);
        p.hungry = next_hungry(&pcfg, p.energy_kcal, was_hungry);
        let mut t = was_thirsty;
        if p.water_deficit_ml >= water_thresholds_ref(&pcfg).thirsty {
            t = true;
        } else if p.water_deficit_ml <= config.drink_stop_ml {
            t = false;
        }
        p.thirsty = t;
    };
    set_flags(&mut state.foragers[id], &state.config);
    state.foragers[id].short_of_wood = next_short_of_wood(
        &state.config,
        state.foragers[id].wood,
        state.foragers[id].short_of_wood,
        state.foragers[id].nature.wood_stock_target,
    );
    if at_hearth(&state.foragers[id]) {
        state.foragers[id].trip_wood = Kg::ZERO;
    }

    if wants_feed(state, &state.foragers[id], minute) {
        let mother_id = state.foragers[id].mother_id.expect("wants_feed has mother");
        address(state, mother_id, minute);
        state.foragers[id].hungry = was_hungry;
        state.foragers[id].thirsty = was_thirsty;
        return events;
    }

    let (fed_events, waiting) = feed_children(state, id, minute);
    let did_feed = !fed_events.is_empty();
    for fe in fed_events {
        events.push(ValleyEvent::Fed(fe));
    }
    for child_id in waiting {
        address(state, child_id, minute);
    }
    if did_feed {
        set_flags(&mut state.foragers[id], &state.config);
    }

    state.locate_people_in_place(minute);
    let observation = {
        let group_flags: Vec<GroupFlag> = state
            .groups
            .iter()
            .map(|g| GroupFlag {
                id: g.id,
                flag: g.flag,
                dissolved: g.dissolved_minute.is_some(),
            })
            .collect();
        let pos = state.foragers[id].position;
        let mut memory = std::mem::replace(
            &mut state.foragers[id].memory,
            crate::perception::PersonMemory::new(id, 0, 0, 0),
        );
        let presences = state.presences();
        let ctx = ObservationContext {
            config: &state.config,
            nav: &state.nav,
            places: &state.layout.places,
            place_index: &state.layout.place_index,
            food_stock: &state.food_stock,
            wood_stock: &state.wood_stock,
            log_stock: &state.log_stock,
            stone_stock: &state.stone_stock,
            people_index: &state.people_index,
            people: &presences,
            routes: &[],
            routes_map: Some(&state.route_paths),
            groups: &group_flags,
        };
        let ev = observe_at_scratch(
            &ctx,
            &mut memory,
            pos,
            minute,
            &mut workspace.persons[id],
            &mut workspace.nav,
            record,
        );
        state.foragers[id].memory = memory;
        ev
    };
    let seen_people = if record {
        let p = observation.people.clone();
        events.push(ValleyEvent::Observation(observation));
        p
    } else {
        observation.people
    };

    // Social meeting / founding / joining (only ungrouped people can found or join).
    let meeting = if state.foragers[id].group_id.is_none() {
        let mut members = state.social_members();
        let lives_fn = |pid: usize| lives_with_parent(&state.foragers, &state.foragers[pid]);
        let children_fn = |pid: usize| children_at_home(&state.foragers, &state.foragers[pid]);
        let ws_cell = core::cell::RefCell::new(&mut *workspace);
        let route_fn = |pid: usize, target: PointCm| {
            let mut ws = ws_cell.borrow_mut();
            ws.ensure_people(pid + 1);
            let ValleyWorkspace { nav, persons } = &mut **ws;
            route_for_scratch(
                &state.config,
                &state.nav,
                &state.foragers[pid],
                minute,
                target,
                false,
                &mut persons[pid],
                nav,
            )
            .is_some()
        };
        let hooks = MeetHooks {
            lives_with_parent: &lives_fn,
            children_at_home: &children_fn,
            can_route: &route_fn,
        };
        let ev = meet(
            &state.config,
            &state.nav,
            &mut state.groups,
            &mut members,
            id,
            minute,
            &hooks,
        );
        state.apply_social_members(members);
        ev
    } else {
        None
    };
    if let Some(ev) = meeting {
        match &ev {
            GroupEvent::Found(f) => {
                state.today.foundings += 1;
                let mut wake_ids = f.founder_ids.to_vec();
                wake_ids.extend(f.children.iter().copied());
                events.push(ValleyEvent::GroupFounded(f.clone()));
                for oid in wake_ids {
                    if oid != id {
                        address(state, oid, minute);
                    }
                }
            }
            GroupEvent::Join(j) => {
                state.today.joinings += 1;
                let mut wake_ids = vec![j.met_id];
                wake_ids.extend(j.children.iter().copied());
                events.push(ValleyEvent::GroupJoined(j.clone()));
                for oid in wake_ids {
                    if oid != id {
                        address(state, oid, minute);
                    }
                }
            }
            GroupEvent::Dissolve(_) => {}
        }
    }

    let hearth = state.foragers[id].hearth;
    if let Some(abandoned) = leave_hut_if_moved(
        &mut state.huts,
        id,
        &mut state.foragers[id].hut_id,
        hearth,
        minute,
    ) {
        events.push(ValleyEvent::Abandon(abandoned));
    }

    for &other_id in &seen_people {
        events.push(ValleyEvent::Meet(MeetEvent {
            minute,
            forager_id: id,
            other_id,
        }));
        let point = position_at_map(
            &state.route_paths,
            state.foragers[other_id].position,
            state.foragers[other_id].task.as_ref(),
            minute,
        );
        state.foragers[other_id].position = point;
        if state.foragers[other_id].last_wake_minute != minute {
            address(state, other_id, minute);
        }
    }

    // Ties: time together, pairing (skip completely when neither overlap nor pairing is possible).
    let can_count = ended_task
        .as_ref()
        .is_some_and(|t| t.kind != TaskKind::Walk);
    let can_pair = {
        let p = &state.foragers[id];
        p.partner_id.is_none()
            && crate::growth::age_milli(&state.config, p.birth_minute, minute)
                >= state.config.pair_from_years * 1_000
            && seen_people.iter().any(|&oid| {
                let o = &state.foragers[oid];
                o.alive
                    && o.partner_id.is_none()
                    && o.nature.sex != p.nature.sex
                    && crate::growth::age_milli(&state.config, o.birth_minute, minute)
                        >= state.config.pair_from_years * 1_000
                    && {
                        let extra = if can_count {
                            ended_task
                                .as_ref()
                                .map_or(0, |t| (minute.0 - t.start_minute.0).max(0))
                        } else {
                            0
                        };
                        p.ties.get(&oid).map_or(0, |t| t.familiarity) + extra
                            >= state.config.pair_familiarity_minutes.0
                    }
            })
    };
    if !seen_people.is_empty() && (can_count || can_pair) {
        let mut ids = Vec::with_capacity(1 + seen_people.len());
        ids.push(id);
        if can_pair {
            ids.extend_from_slice(&seen_people);
            for &tid in state.foragers[id].ties.keys() {
                ids.push(tid);
            }
            for &pid in &seen_people {
                if state.foragers[pid].partner_id.is_none() {
                    for &tid in state.foragers[pid].ties.keys() {
                        ids.push(tid);
                    }
                }
            }
        } else {
            for &pid in &seen_people {
                let o = &state.foragers[pid];
                if o.alive && o.task.as_ref().is_some_and(|t| t.kind != TaskKind::Walk) {
                    ids.push(pid);
                }
            }
            if ids.len() == 1 {
                // No standing living neighbours to overlap with and pairing is ineligible.
                ids.clear();
            }
        }
        if !ids.is_empty() {
            ids.sort_unstable();
            ids.dedup();
            let local_id = ids.binary_search(&id).expect("id present");
            let mut tie_people: Vec<crate::ties::TiePerson> = ids
                .iter()
                .map(|&pid| state.foragers[pid].tie_person())
                .collect();
            if can_count {
                let together = count_together(
                    &state.config,
                    &mut tie_people,
                    local_id,
                    ended_task.as_ref(),
                    &seen_people,
                    minute,
                );
                if record {
                    for ev in together {
                        events.push(ValleyEvent::Together(ev));
                    }
                }
            }
            if can_pair {
                let mut tie_day = state.tie_day_totals();
                let paired = pair_at(
                    &state.config,
                    &mut tie_day,
                    &mut tie_people,
                    local_id,
                    &seen_people,
                    minute,
                    |a, b| {
                        are_kin_foragers(&state.foragers, &state.foragers[a], &state.foragers[b])
                    },
                );
                state.apply_tie_day_totals(tie_day);
                if record {
                    for ev in paired {
                        events.push(ValleyEvent::Paired(ev));
                    }
                }
            }
            for (pid, tp) in ids.into_iter().zip(tie_people) {
                state.foragers[pid].apply_tie_person(tp);
            }
        }
    }

    if let Some(gid) = state.foragers[id].group_id
        && state
            .foragers
            .iter()
            .any(|o| o.id != id && o.alive && o.group_id == Some(gid))
    {
        exchange(state, id, minute, &mut events);
    }

    let asked_ate = if seen_people.is_empty() {
        0
    } else {
        let lwp = lives_with_parent(&state.foragers, &state.foragers[id]);
        let mut ids = Vec::with_capacity(1 + seen_people.len());
        ids.push(id);
        ids.extend_from_slice(&seen_people);
        ids.sort_unstable();
        ids.dedup();
        let local_id = ids.binary_search(&id).expect("id present");
        let mut tie_people: Vec<crate::ties::TiePerson> = ids
            .iter()
            .map(|&pid| state.foragers[pid].tie_person())
            .collect();
        let mut tie_day = state.tie_day_totals();
        let mut ctx = TieContext {
            config: &state.config,
            day_totals: &mut tie_day,
            routes: None,
            routes_map: Some(&state.body_routes),
        };
        let asked = ask(
            &mut ctx,
            &mut tie_people,
            local_id,
            &seen_people,
            minute,
            lwp,
            |a, b| closeness(&state.foragers, &state.foragers[a], &state.foragers[b]),
        );
        state.apply_tie_day_totals(tie_day);
        for (pid, tp) in ids.into_iter().zip(tie_people) {
            state.foragers[pid].apply_tie_person(tp);
        }
        if record {
            for ev in asked.events {
                match ev {
                    TieEvent::Together(t) => events.push(ValleyEvent::Together(t)),
                    TieEvent::Gift(g) => events.push(ValleyEvent::Gift(g)),
                    TieEvent::Refusal(r) => events.push(ValleyEvent::Refusal(r)),
                }
            }
        }
        asked.ate_kcal
    };
    if let Some(idx) = ended_index
        && let ValleyEvent::TaskEnd(end_ev) = &mut events[idx]
    {
        end_ev.ate_kcal = Some(end_ev.ate_kcal.unwrap_or(0) + asked_ate);
    }

    if at_hearth(&state.foragers[id]) {
        let logs = state.foragers[id].log;
        let laid = {
            let p = &mut state.foragers[id];
            lay_log(
                &mut state.huts,
                id,
                &mut p.hut_id,
                p.position,
                p.hearth,
                &mut p.log,
                minute,
            )
        };
        if laid {
            events.push(ValleyEvent::Delivery(DeliveryEvent {
                minute,
                forager_id: id,
                logs,
                hut_id: state.foragers[id].hut_id,
            }));
        }
        if let Some(gid) = state.foragers[id].group_id {
            let p = &mut state.foragers[id];
            if let Some(fed) = feed_fire(
                &state.config,
                &mut state.groups[gid],
                id,
                &mut p.wood,
                &mut p.fire_given,
                p.nature.wood_stock_target,
                minute,
            ) {
                state.today.fire_given_by_id[id] += i64::from(fed.wood.0);
                events.push(ValleyEvent::FeedFire(fed));
            }
        }
    }

    let pcfg = person_config(&state.config, &state.foragers[id].nature);
    state.foragers[id].hungry = next_hungry(
        &pcfg,
        state.foragers[id].energy_kcal,
        state.foragers[id].hungry,
    );
    state.foragers[id].short_of_wood = next_short_of_wood(
        &state.config,
        state.foragers[id].wood,
        state.foragers[id].short_of_wood,
        state.foragers[id].nature.wood_stock_target,
    );

    let started = match carrying(state, id, minute) {
        Some(carrier_id) => carried(state, id, carrier_id, minute),
        None => carry_and_schedule(state, id, minute, workspace),
    };
    let mut started = started;
    if ended_index.is_none()
        && let Some(ValleyEvent::TaskStart(first)) = started
            .iter_mut()
            .find(|e| matches!(e, ValleyEvent::TaskStart(_)))
    {
        first.ate_kcal = Some(eaten_kcal + asked_ate);
        first.spoiled_kcal = Some(spoiled.spoiled_kcal);
    }
    events.extend(started);
    events
}

/// Validates and fans out a route chunk arrival wake-up.
pub fn arrival(state: &mut ValleyState, entry: WakeEntry) -> bool {
    let Some(walker_id_u32) = entry.walker_id else {
        return true;
    };
    let walker_id = walker_id_u32 as usize;
    let valid = {
        let walker = &state.foragers[walker_id];
        walker.alive
            && walker.task.as_ref().is_some_and(|t| {
                t.kind == TaskKind::Walk
                    && t.route_id.map(|r| r as u32) == entry.route_id
                    && Some(t.start_minute) == entry.walk_start_minute
            })
    };
    if !valid {
        return false;
    }
    let id = entry.id as usize;
    let chunk = entry.chunk.expect("arrival has chunk") as usize;
    if id == walker_id {
        state.locate_people_in_place(entry.minute);
        let mut to_schedule = Vec::new();
        for_each_person_in_chunk(&state.people_index, chunk, |other_id| {
            if other_id == id {
                return;
            }
            let other = &state.foragers[other_id];
            if !other.alive {
                return;
            }
            if other
                .task
                .as_ref()
                .is_some_and(|t| t.kind == TaskKind::Sleep)
            {
                let pcfg = person_config(&state.config, &other.nature);
                let ml = water_at_map(
                    other.task.as_ref().unwrap(),
                    entry.minute,
                    Some(&state.body_routes),
                )
                .ml;
                if ml < water_thresholds_ref(&pcfg).urgent {
                    return;
                }
            }
            if other.arrival_from[walker_id] == entry.minute.0 {
                return;
            }
            to_schedule.push(other_id);
        });
        for other_id in to_schedule {
            let mut next = entry;
            next.id = other_id as u32;
            state.queue.schedule(next);
        }
        return false;
    }

    let pos = position_at_map(
        &state.route_paths,
        state.foragers[id].position,
        state.foragers[id].task.as_ref(),
        entry.minute,
    );
    if chunk_of(&state.nav, pos) != chunk {
        return false;
    }
    if state.foragers[id].arrival_from[walker_id] == entry.minute.0 {
        return false;
    }
    state.foragers[id].arrival_from[walker_id] = entry.minute.0;
    let person = &state.foragers[id];
    if let Some(task) = &person.task
        && task.kind == TaskKind::Sleep
    {
        let pcfg = person_config(&state.config, &person.nature);
        let ml = water_at_map(task, entry.minute, Some(&state.body_routes)).ml;
        return ml >= water_thresholds_ref(&pcfg).urgent;
    }
    true
}

fn carrying(state: &ValleyState, id: usize, minute: Minute) -> Option<usize> {
    if can_walk(&state.config, &state.foragers[id]) {
        return None;
    }
    let carrier_id = carrier_of(&state.config, &state.foragers, &state.foragers[id])?;
    let task = state.foragers[carrier_id].task.as_ref()?;
    if task.kind == TaskKind::Walk && task.carried_ids.contains(&id) && task.end_minute > minute {
        Some(carrier_id)
    } else {
        None
    }
}

fn carried(
    state: &mut ValleyState,
    id: usize,
    carrier_id: usize,
    minute: Minute,
) -> Vec<ValleyEvent> {
    let walk = state.foragers[carrier_id]
        .task
        .as_ref()
        .expect("carrier must be walking");
    let end_minute = walk.end_minute;
    let route_id = walk.route_id;
    let walk_start = walk.start_minute;
    state.foragers[id].child_kg = Kg::ZERO;
    let sheltered = state.sheltered_at(id);
    let pcfg = person_config(&state.config, &state.foragers[id].nature);
    let mut task = {
        let actor = state.foragers[id].task_actor();
        start_task(
            &state.config,
            &actor,
            StartTaskParams {
                kind: TaskKind::Carried,
                minute,
                end_minute,
                place_id: None,
                route_id,
                reason: ActionReason::Carried,
                warmth: crate::tasks::Warmth::Cold,
            },
        )
        .expect("carried task end minute must exceed start minute")
    };
    task.carrier_id = Some(carrier_id);
    task.walk_start_minute = Some(walk_start);
    task.group_id = state.foragers[id].group_id;
    task.whole_hut = Some(sheltered);

    state.queue.schedule(WakeEntry::new(
        end_minute,
        WakePhase::Person,
        id as u32,
        WakeKind::End,
    ));
    if let Some(threshold) = first_threshold_minute_map(&pcfg, &task, Some(&state.body_routes))
        && threshold.minute < end_minute
    {
        state.queue.schedule(WakeEntry::new(
            threshold.minute,
            WakePhase::Person,
            id as u32,
            WakeKind::Threshold,
        ));
    }

    let pos = state.foragers[id].position;
    let task_snapshot = task.clone();
    state.foragers[id].task = Some(task);
    vec![
        ValleyEvent::Carried(CarriedEvent {
            minute,
            forager_id: id,
            carrier_id,
            end_minute,
        }),
        ValleyEvent::TaskStart(TaskStartEvent {
            minute,
            forager_id: id,
            task: task_snapshot,
            position: pos,
            ate_kcal: None,
            spoiled_kcal: None,
        }),
    ]
}

fn carry_and_schedule(
    state: &mut ValleyState,
    id: usize,
    minute: Minute,
    workspace: &mut ValleyWorkspace,
) -> Vec<ValleyEvent> {
    let children = carried_by(state, id, minute);
    let total_child_kg: i32 = children
        .iter()
        .map(|&cid| state.foragers[cid].nature.weight_kg.0)
        .sum();
    state.foragers[id].child_kg = Kg(total_child_kg);
    let mut started = schedule_task(state, id, minute, workspace);
    if !children.is_empty()
        && let Some(task) = state.foragers[id].task.as_mut()
        && task.kind == TaskKind::Walk
    {
        task.carried_ids = children.clone();
        task.child_kg = Some(Kg(total_child_kg));
        let carried_ids = task.carried_ids.clone();
        for ev in &mut started {
            if let ValleyEvent::TaskStart(ts) = ev
                && ts.forager_id == id
                && ts.minute == minute
            {
                ts.task.carried_ids = carried_ids.clone();
                ts.task.child_kg = Some(Kg(total_child_kg));
            }
        }
        for child_id in children {
            address(state, child_id, minute);
        }
    }
    started
}

fn carried_by(state: &ValleyState, id: usize, minute: Minute) -> Vec<usize> {
    let person = &state.foragers[id];
    if !can_walk(&state.config, person) {
        return Vec::new();
    }
    let talk_sq = (i64::from(state.config.talk_radius_cm.0)
        * i64::from(state.config.talk_radius_cm.0)) as u64;
    let mut children = Vec::new();
    let mut kg = 0i32;
    for child in &state.foragers {
        if !child.alive || child.id == id || can_walk(&state.config, child) {
            continue;
        }
        let at = position_at_map(
            &state.route_paths,
            child.position,
            child.task.as_ref(),
            minute,
        );
        if distance_sq(at, person.position) > talk_sq {
            continue;
        }
        if carrier_of(&state.config, &state.foragers, child) != Some(id) {
            continue;
        }
        if kg + child.nature.weight_kg.0 > person.nature.load_capacity_kg.0 {
            continue;
        }
        kg += child.nature.weight_kg.0;
        children.push(child.id);
    }
    children
}

pub(crate) fn address(state: &mut ValleyState, id: usize, minute: Minute) {
    if !state.foragers[id].alive {
        return;
    }
    state
        .queue
        .cancel_person(id as u32, Some(WakeKind::Address));
    state.queue.schedule(WakeEntry::new(
        minute,
        WakePhase::Person,
        id as u32,
        WakeKind::Address,
    ));
}

pub(crate) fn dependent_children_of(state: &ValleyState, id: usize) -> Vec<DependentChild> {
    children_at_home(&state.foragers, &state.foragers[id])
        .into_iter()
        .map(|cid| {
            let c = &state.foragers[cid];
            DependentChild {
                birth_minute: c.birth_minute,
                weight_kg: c.nature.weight_kg,
                work_per_mille: c.nature.work_per_mille,
            }
        })
        .collect()
}
