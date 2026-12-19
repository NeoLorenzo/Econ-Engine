//! Personal hearth nut stores, family seasonal store targets, and lot spoilage
//! ported from `archive/ts-browser-life19:src/valley/stores.ts`.

use crate::calendar::days_to_window;
use crate::config::ValleyConfig;
use crate::food::{FoodKind, FoodLot, carried_kcal, spoil, take_oldest};
use crate::growth::{age_milli, day_need};
use crate::nature::trait_factor;
use crate::units::{Kg, MINUTES_PER_DAY, Minute, PerMille, PointCm};

/// Event emitted when carried nut lots are deposited into a person's hearth store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub position: PointCm,
    pub lots: Vec<FoodLot>,
    pub store_kcal: i64,
}

/// Lots removed from a store, each tagged `from_store = true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FromStoreResult {
    pub lots: Vec<FoodLot>,
    pub kcal: i64,
}

/// Minimal snapshot of a living child sharing a parent's hearth for [`family_day_kcal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependentChild {
    pub birth_minute: Minute,
    pub weight_kg: Kg,
    pub work_per_mille: PerMille,
}

/// Total kilocalories held in a person's store.
#[inline]
pub fn store_kcal(store: &[FoodLot]) -> i64 {
    carried_kcal(store)
}

/// Food a person plans to store from `minute` until the next berry season, scaled by body weight,
/// conscientiousness, and optional family daily kcal need (`family_kcal`):
/// `floor(days_to_berries * f_C * (store_kcal_per_day * weight_kg + family * reference_body_kg) / (reference_body_kg * 1_000))`.
pub fn store_target(
    config: &ValleyConfig,
    weight_kg: Kg,
    conscientiousness: i32,
    minute: Minute,
    family_kcal: i64,
) -> i64 {
    let plans = i128::from(trait_factor(
        config.conscientiousness_rule,
        conscientiousness,
    ));
    let days = i128::from(days_to_window(config, config.berry_season, minute));
    let ref_kg = i128::from(config.reference_body_kg.0);
    let num = days
        * plans
        * (i128::from(config.store_kcal_per_day.0) * i128::from(weight_kg.0)
            + i128::from(family_kcal) * ref_kg);
    num.div_euclid(ref_kg * 1_000) as i64
}

/// Daily food a person provides for dependents (Life 19): children at home contribute
/// `floor(day_need * (1_000 - work_per_mille) / 1_000)` (excluding under-solid-food age unless
/// `babies` is true), plus `pregnancy_kcal_per_day` when `pregnancy && pregnant`.
pub fn family_day_kcal(
    config: &ValleyConfig,
    pregnant: bool,
    children_at_home: &[DependentChild],
    minute: Minute,
    babies: bool,
    pregnancy: bool,
) -> i64 {
    let mut total = if pregnancy && pregnant {
        i64::from(config.pregnancy_kcal_per_day.0)
    } else {
        0
    };
    for child in children_at_home {
        let age = age_milli(config, child.birth_minute, minute);
        if !babies && age < config.solid_food_milli_years {
            continue;
        }
        let share = (i128::from(day_need(config, child.weight_kg, age).0)
            * i128::from(1_000 - child.work_per_mille.0))
        .div_euclid(1_000) as i64;
        total += share;
    }
    total
}

/// A person's seasonal store target including infants and pregnancy.
#[inline]
pub fn family_store_target(
    config: &ValleyConfig,
    weight_kg: Kg,
    conscientiousness: i32,
    pregnant: bool,
    children_at_home: &[DependentChild],
    minute: Minute,
) -> i64 {
    let family = family_day_kcal(config, pregnant, children_at_home, minute, true, true);
    store_target(config, weight_kg, conscientiousness, minute, family)
}

/// Moves every carried nut lot into `store` (kept sorted oldest-first by `harvest_tick`).
/// Returns `None` when no nuts are carried.
pub fn put_into_store(
    forager_id: usize,
    position: PointCm,
    carried: &mut Vec<FoodLot>,
    store: &mut Vec<FoodLot>,
    minute: Minute,
) -> Option<StoredEvent> {
    if !carried.iter().any(|lot| lot.food == FoodKind::Nuts) {
        return None;
    }
    let mut deposited = Vec::new();
    let mut kept = Vec::with_capacity(carried.len());
    for lot in carried.drain(..) {
        if lot.food == FoodKind::Nuts {
            deposited.push(FoodLot::new(lot.food, lot.kcal, lot.harvest_tick));
        } else {
            kept.push(lot);
        }
    }
    *carried = kept;
    store.extend_from_slice(&deposited);
    store.sort_by_key(|lot| lot.harvest_tick);
    let total = store_kcal(store);
    Some(StoredEvent {
        minute,
        forager_id,
        position,
        lots: deposited,
        store_kcal: total,
    })
}

/// Takes up to `kcal` from the store's oldest lots, marking each taken lot `from_store = true`.
pub fn take_from_store(store: &mut Vec<FoodLot>, kcal: i64) -> FromStoreResult {
    let taken = take_oldest(store, kcal);
    *store = taken.rest;
    let lots = taken
        .taken
        .into_iter()
        .map(|lot| FoodLot {
            from_store: true,
            ..lot
        })
        .collect();
    FromStoreResult {
        lots,
        kcal: taken.taken_kcal,
    }
}

/// Drops stored lots spoiled by `minute` and returns their total kilocalories.
pub fn spoil_store(config: &ValleyConfig, store: &mut Vec<FoodLot>, minute: Minute) -> i64 {
    let result = spoil(config, store, minute);
    if result.spoiled_kcal > 0 {
        *store = result.lots;
    }
    result.spoiled_kcal
}

/// Whole days of food a store holds for its owner at `store_kcal_per_day` scaled by weight.
#[inline]
pub fn store_days(config: &ValleyConfig, weight_kg: Kg, store: &[FoodLot]) -> i64 {
    let denom = 1i128.max(i128::from(config.store_kcal_per_day.0) * i128::from(weight_kg.0));
    let num = i128::from(store_kcal(store)) * i128::from(config.reference_body_kg.0);
    num.div_euclid(denom) as i64
}

/// The minute of the last midnight at or before `minute`.
#[inline]
pub const fn last_midnight(minute: Minute) -> Minute {
    Minute(minute.0 - minute.0.rem_euclid(MINUTES_PER_DAY))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::{Cm, Kcal};

    const NUT_DAY: i64 = 12;
    const LEAN_DAY: i64 = 40;

    #[test]
    fn store_target_scales_with_days_weight_and_conscientiousness() {
        let c = ValleyConfig::default();
        let ref_kg = c.reference_body_kg;
        let nut_min = Minute::from_days(NUT_DAY);
        let lean_min = Minute::from_days(LEAN_DAY);

        let avg_lean = store_target(&c, ref_kg, 0, lean_min, 0);
        assert!(store_target(&c, ref_kg, 0, nut_min, 0) > avg_lean);
        assert_eq!(avg_lean, i64::from(c.store_kcal_per_day.0) * 50);
        assert!(store_target(&c, Kg(80), 0, lean_min, 0) > avg_lean);
        assert!(store_target(&c, ref_kg, 1_000, lean_min, 0) > avg_lean);
        assert_eq!(store_target(&c, ref_kg, -3_000, lean_min, 0), avg_lean / 2);
    }

    #[test]
    fn family_day_kcal_handles_babies_child_work_and_pregnancy() {
        let c = ValleyConfig::default();
        let minute = Minute::from_days(180 + LEAN_DAY); // lean season, 50 days to next berry season
        let infant = DependentChild {
            birth_minute: Minute(minute.0 - (200 * MINUTES_PER_DAY * 90) / 1_000),
            weight_kg: c.reference_body_kg,
            work_per_mille: PerMille(0),
        };
        let older = DependentChild {
            birth_minute: Minute(minute.0 - 5 * 90 * MINUTES_PER_DAY),
            weight_kg: c.reference_body_kg,
            work_per_mille: PerMille(200),
        };
        let children = [infant, older];

        let with_all = family_day_kcal(&c, true, &children, minute, true, true);
        let no_babies = family_day_kcal(&c, true, &children, minute, false, true);
        let no_preg = family_day_kcal(&c, true, &children, minute, false, false);
        assert!(with_all > no_babies);
        assert_eq!(no_babies - no_preg, i64::from(c.pregnancy_kcal_per_day.0));
        assert!(
            family_store_target(&c, c.reference_body_kg, 0, true, &children, minute)
                > store_target(&c, c.reference_body_kg, 0, minute, 0)
        );
    }

    #[test]
    fn put_take_spoil_and_days_preserve_fifo_and_from_store_flag() {
        let c = ValleyConfig::default();
        let pos = PointCm::new(Cm(1_000), Cm(2_000));
        let mut carried = vec![
            FoodLot::new(FoodKind::Berries, Kcal(500), Minute(10)),
            FoodLot::new(FoodKind::Nuts, Kcal(3_000), Minute(20)),
            FoodLot::from_store_lot(FoodKind::Nuts, Kcal(2_000), Minute(5)),
        ];
        let mut store = Vec::new();
        let event = put_into_store(0, pos, &mut carried, &mut store, Minute(30)).expect("stored");
        assert_eq!(event.store_kcal, 5_000);
        assert_eq!(carried.len(), 1);
        assert_eq!(carried[0].food, FoodKind::Berries);
        assert_eq!(store[0].harvest_tick, Minute(5));
        assert!(!store[0].from_store);
        assert_eq!(store_days(&c, c.reference_body_kg, &store), 2);

        let taken = take_from_store(&mut store, 2_500);
        assert_eq!(taken.kcal, 2_500);
        assert!(taken.lots.iter().all(|lot| lot.from_store));
        assert_eq!(store_kcal(&store), 2_500);

        let spoils_at = Minute(20 + i64::from(c.nut_shelf_life_hours) * 60);
        assert_eq!(spoil_store(&c, &mut store, spoils_at), 2_500);
        assert!(store.is_empty());
        assert_eq!(last_midnight(Minute(1_445)), Minute(1_440));
        assert_eq!(last_midnight(Minute(-1)), Minute(-1_440));
    }
}
