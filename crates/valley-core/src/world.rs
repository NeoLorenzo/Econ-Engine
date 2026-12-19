//! Hourly and midnight world ticks: store spoilage, skills, tie fading, hut weathering,
//! seasonal crops, fish growth, lifecycle events, campfires, and mid-sleep rate updates
//! ported from `archive/ts-browser-life19:src/valley/world.ts`.

use crate::body::first_threshold_minute_map;
use crate::calendar::{day_of_year, is_daylight, minute_of_day, year_of};
use crate::clock::{WakeEntry, WakeKind, WakePhase};
use crate::engine::{
    FireTendEvent, FishRegrowthEvent, HarvestEvent, RateChangeEvent, RegrowthEvent,
    StoreSpoiledEvent, ValleyEvent, ValleyState, ValleyWorkspace,
};
use crate::fire::burn_fires;
use crate::fish::fish_growth;
use crate::forager::at_hearth;
use crate::huts::weather_huts;
use crate::kin::fire_warms;
use crate::lifecycle::lifecycle;
use crate::nature::person_config;
use crate::places::{PlaceStocks, harvest_of, regrow_places};
use crate::skills::skill_day;
use crate::stores::spoil_store;
use crate::tasks::{RateChange, TaskKind};
use crate::ties::fade_ties;
use crate::units::Minute;
use crate::wake::{address, person_wake_with_workspace};
use crate::work::{sleep_cost_of, tend_fire, warmth_of};

/// Advances the world at hourly boundaries (and midnight maintenance when `minute % 1440 == 0`).
pub fn world_wake(state: &mut ValleyState, minute: Minute) -> Vec<ValleyEvent> {
    let mut workspace = ValleyWorkspace::for_valley(state);
    world_wake_with_workspace(state, minute, &mut workspace)
}

pub(crate) fn world_wake_with_workspace(
    state: &mut ValleyState,
    minute: Minute,
    workspace: &mut ValleyWorkspace,
) -> Vec<ValleyEvent> {
    let record = state.record_events;
    let mut events = if record {
        vec![ValleyEvent::World { minute }]
    } else {
        Vec::new()
    };

    if minute_of_day(minute) == 0 {
        // Stored lots spoil first, owners alive or dead.
        for id in 0..state.foragers.len() {
            let kcal = spoil_store(&state.config, &mut state.foragers[id].store, minute);
            if kcal == 0 {
                continue;
            }
            state.totals.spoiled_kcal += kcal;
            state.today.store_spoiled_kcal += kcal;
            events.push(ValleyEvent::StoreSpoiled(StoreSpoiledEvent {
                minute,
                forager_id: id,
                kcal,
            }));
        }

        // Daily skill fading and experience gain for living people.
        for id in 0..state.foragers.len() {
            if !state.foragers[id].alive {
                continue;
            }
            let mut ss = state.foragers[id].skill_state();
            let ev = skill_day(&state.config, &mut ss, minute);
            state.foragers[id].apply_skill_state(ss);
            events.push(ValleyEvent::Skills(ev));
        }

        // Daily tie fading.
        {
            let mut tie_people = state.tie_people();
            fade_ties(&state.config, &mut tie_people);
            state.apply_tie_people(tie_people);
        }

        // Daily hut weathering.
        for ev in weather_huts(
            &state.config,
            &mut state.huts,
            &mut state.totals.rotted_logs,
            minute,
        ) {
            events.push(ValleyEvent::Weather(ev));
        }

        // New year's harvest draw.
        if day_of_year(&state.config, minute) == 0 {
            let harvest = harvest_of(&state.config, year_of(&state.config, minute));
            state.harvest = harvest;
            events.push(ValleyEvent::Harvest(HarvestEvent { minute, harvest }));
        }

        // Seasonal plant regrowth.
        let mut stocks = PlaceStocks {
            food_stock: std::mem::take(&mut state.food_stock),
            wood_stock: std::mem::take(&mut state.wood_stock),
            log_stock: std::mem::take(&mut state.log_stock),
            log_regrowth: std::mem::take(&mut state.log_regrowth),
        };
        let mut regrowth_events = Vec::new();
        let grown = regrow_places(
            &state.config,
            &state.layout.places,
            &mut stocks,
            minute,
            Some(&mut |place_id, g| {
                if g.kcal != 0 || g.lost != 0 || g.wood != 0 || g.logs != 0 {
                    regrowth_events.push(ValleyEvent::Regrowth(RegrowthEvent {
                        minute,
                        place_id,
                        kcal: g.kcal,
                        lost: g.lost,
                        wood: g.wood,
                        logs: g.logs,
                    }));
                }
            }),
        );
        state.food_stock = stocks.food_stock;
        state.wood_stock = stocks.wood_stock;
        state.log_stock = stocks.log_stock;
        state.log_regrowth = stocks.log_regrowth;
        events.extend(regrowth_events);

        state.totals.regrown_kcal += grown.kcal;
        state.totals.lost_kcal += grown.lost[0] + grown.lost[1];
        state.totals.regrown_wood += grown.wood;
        state.totals.regrown_logs += grown.logs;
        state.today.crop_berries_kcal += grown.crop[0];
        state.today.crop_nuts_kcal += grown.crop[1];
        state.today.lost_berries_kcal += grown.lost[0];
        state.today.lost_nuts_kcal += grown.lost[1];
        state.today.overflow_berries_kcal += grown.overflow[0];
        state.today.overflow_nuts_kcal += grown.overflow[1];

        // Logistic fish growth (year-anchored at 365 periods/year matching TS world.ts).
        for fish in &mut state.fish {
            let growth = fish_growth(
                fish.capacity,
                fish.stock,
                fish.remainder,
                i64::from(state.config.fish_growth_percent_per_year),
                365,
            );
            fish.stock += growth.grown;
            fish.grown += growth.grown;
            fish.remainder = growth.remainder;
            state.fish_kcal += growth.grown;
            state.totals.fish_grown_kcal += growth.grown;
            state.today.fish_grown_kcal += growth.grown;
            events.push(ValleyEvent::FishRegrowth(FishRegrowthEvent {
                minute,
                body_id: fish.body_id,
                kcal: growth.grown,
                remainder: growth.remainder,
            }));
        }

        // Midnight lifecycle: growth, illness deaths, births due, conceptions.
        let lc_events = lifecycle(
            state,
            minute,
            |st, id, fate| {
                workspace.ensure_people(id + 1);
                person_wake_with_workspace(st, id, minute, WakeKind::Address, fate, workspace)
            },
            |st, id| address(st, id, minute),
        );
        if record {
            events.extend(lc_events);
        }
    }

    // Shared group campfires.
    let fires = burn_fires(&state.config, &mut state.groups, minute);
    for fire in fires {
        state.totals.burned_wood += i64::from(fire.burned.0);
        state.today.burned_wood += i64::from(fire.burned.0);
        events.push(ValleyEvent::Fire(fire));
    }

    // Personal fires and sleep rate updates.
    let daylight = is_daylight(&state.config, minute);
    let count = state.foragers.len();
    for id in 0..count {
        if !state.foragers[id].alive
            || state.foragers[id]
                .task
                .as_ref()
                .is_none_or(|t| t.kind != TaskKind::Sleep)
        {
            continue;
        }
        if !daylight && state.foragers[id].group_id.is_none() && at_hearth(&state.foragers[id]) {
            let p = &mut state.foragers[id];
            let burned = tend_fire(
                &state.config,
                &mut p.wood,
                &mut p.fire_hour,
                &mut p.warm,
                minute,
            );
            state.totals.burned_wood += i64::from(burned.0);
            state.today.burned_wood += i64::from(burned.0);
            events.push(ValleyEvent::FireTend(FireTendEvent {
                minute,
                forager_id: id,
                burned,
                lit: p.warm,
            }));
        }
        if state.foragers[id].nature_minute == minute {
            continue;
        }
        let fire = fire_warms(&state.foragers, &state.groups, &state.foragers[id]);
        let sheltered = state.sheltered_at(id);
        let pcfg = person_config(&state.config, &state.foragers[id].nature);
        let rate = sleep_cost_of(&pcfg, Some(warmth_of(fire, sheltered)));
        let previous = state.foragers[id]
            .task
            .as_ref()
            .unwrap()
            .rate_changes
            .last()
            .map_or_else(
                || state.foragers[id].task.as_ref().unwrap().energy_per_hour,
                |c| c.energy_per_hour,
            );
        if rate != previous {
            let task = state.foragers[id].task.as_mut().unwrap();
            task.rate_changes.push(RateChange {
                minute,
                energy_per_hour: rate,
            });
            events.push(ValleyEvent::RateChange(RateChangeEvent {
                minute,
                forager_id: id,
                energy_per_hour: rate,
            }));
            let end_minute = task.end_minute;
            let threshold = first_threshold_minute_map(&pcfg, task, Some(&state.body_routes));
            state
                .queue
                .cancel_person(id as u32, Some(WakeKind::Threshold));
            if let Some(t) = threshold
                && t.minute < end_minute
            {
                state.queue.schedule(WakeEntry::new(
                    minute.max(t.minute),
                    WakePhase::Person,
                    id as u32,
                    WakeKind::Threshold,
                ));
            }
        }
    }

    events
}
