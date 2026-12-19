//! Nursing feeds and milk/water transfer between mother and infant
//! ported from `archive/ts-browser-life19:src/valley/nursing.ts`.

use crate::body::water_thresholds_ref;
use crate::config::ValleyConfig;
use crate::engine::{Forager, ValleyState};
use crate::forager::next_hungry;
use crate::geometry::distance_sq;
use crate::lifecycle::age_of;
use crate::nature::person_config;
use crate::tasks::position_at_map;
use crate::units::{Kcal, Minute, Ml};

/// Event emitted when a mother nurses one of her children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FedEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub mother_id: usize,
    pub kcal: Kcal,
    pub water_ml: Ml,
}

/// Whether a person is under weaning age.
#[inline]
pub fn nursling(config: &ValleyConfig, person: &Forager, minute: Minute) -> bool {
    age_of(config, person, minute) < config.weaning_milli_years
}

/// Whether a person is under solid-food age: they neither eat a food lot nor drink at a bank.
#[inline]
pub fn milk_only(config: &ValleyConfig, person: &Forager, minute: Minute) -> bool {
    age_of(config, person, minute) < config.solid_food_milli_years
}

/// A person's living mother within talking distance at `minute`, not on a walk; else `None`.
pub fn mother_in_reach(state: &ValleyState, child: &Forager, minute: Minute) -> Option<usize> {
    let mother_id = child.mother_id?;
    let mother = &state.foragers[mother_id];
    if !mother.alive
        || mother
            .task
            .as_ref()
            .is_some_and(|t| t.kind == crate::tasks::TaskKind::Walk)
    {
        return None;
    }
    let a = position_at_map(
        &state.route_paths,
        mother.position,
        mother.task.as_ref(),
        minute,
    );
    let b = position_at_map(
        &state.route_paths,
        child.position,
        child.task.as_ref(),
        minute,
    );
    let talk = i64::from(state.config.talk_radius_cm.0);
    (distance_sq(a, b) <= (talk * talk) as u64).then_some(mother_id)
}

/// Whether a child, their body paid at this wake-up, wants a feed: under weaning age, hungry or
/// thirsty, their mother living and within reach, and not yet fed this minute.
pub fn wants_feed(state: &ValleyState, child: &Forager, minute: Minute) -> bool {
    if child.last_fed_minute == minute.0 || !nursling(&state.config, child, minute) {
        return false;
    }
    let pcfg = person_config(&state.config, &child.nature);
    let thirsty = child.water_deficit_ml >= water_thresholds_ref(&pcfg).thirsty;
    let hungry = next_hungry(&pcfg, child.energy_kcal, child.hungry);
    if !hungry && !thirsty {
        return false;
    }
    mother_in_reach(state, child, minute).is_some()
}

/// The kcal and ml of a feed: as much as brings the child to satiation, at most `feed_kcal` and
/// the mother's current energy reserve.
pub fn feed_amount(config: &ValleyConfig, mother: &Forager, child: &Forager) -> (Kcal, Ml) {
    let room = i64::from(child.nature.satiation_kcal.0) - i64::from(child.energy_kcal.0);
    let kcal = i64::from(config.feed_kcal.0)
        .min(room)
        .min(i64::from(mother.energy_kcal.0))
        .max(0);
    let milk_ml = (i128::from(kcal) * i128::from(config.milk_ml_per_thousand_kcal.0))
        .div_euclid(1_000) as i64;
    let ml = i64::from(child.water_deficit_ml.0).min(milk_ml).max(0);
    (Kcal(kcal as i32), Ml(ml as i32))
}

/// At a mother's wake-up (her body paid): feeds each of her children who woke this minute wanting
/// a feed and waits for it. Moves energy and water between their bodies and returns the feed
/// events and IDs of all waiting children to address again.
pub fn feed_children(
    state: &mut ValleyState,
    mother_id: usize,
    minute: Minute,
) -> (Vec<FedEvent>, Vec<usize>) {
    let mut events = Vec::new();
    let mut waiting = Vec::new();
    let count = state.foragers.len();
    for child_id in 0..count {
        let is_waiting = {
            let child = &state.foragers[child_id];
            child.mother_id == Some(mother_id)
                && child.alive
                && child.task.is_none()
                && child.last_wake_minute == minute
                && child.last_fed_minute != minute.0
        };
        if !is_waiting {
            continue;
        }
        waiting.push(child_id);
        if !wants_feed(state, &state.foragers[child_id], minute) {
            continue;
        }
        let (kcal, ml) = feed_amount(
            &state.config,
            &state.foragers[mother_id],
            &state.foragers[child_id],
        );
        state.foragers[child_id].last_fed_minute = minute.0;
        state.foragers[mother_id].energy_kcal =
            Kcal(state.foragers[mother_id].energy_kcal.0 - kcal.0);
        state.foragers[child_id].energy_kcal =
            Kcal(state.foragers[child_id].energy_kcal.0 + kcal.0);
        state.foragers[child_id].water_deficit_ml =
            Ml(state.foragers[child_id].water_deficit_ml.0 - ml.0);
        state.foragers[mother_id].water_deficit_ml =
            Ml(state.foragers[mother_id].water_deficit_ml.0 + ml.0);
        state.today.nursed_kcal += i64::from(kcal.0);
        events.push(FedEvent {
            minute,
            forager_id: child_id,
            mother_id,
            kcal,
            water_ml: ml,
        });
    }
    (events, waiting)
}
