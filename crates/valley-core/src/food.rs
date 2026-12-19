//! FIFO carried food lots, spoilage, mass accounting, and source rate scaling
//! ported from `archive/ts-browser-life19:src/valley/food.ts`.

use crate::config::ValleyConfig;
use crate::places::thicket_capacity;
pub use crate::tasks::food_kg;
use crate::units::{Kcal, Minute};
use crate::view::PlaceKind;

/// The three foods: berries from bushes, hazelnuts from hazels, and fish from water bodies.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FoodKind {
    Berries = 0,
    Nuts = 1,
    Fish = 2,
}

impl FoodKind {
    pub const ALL: [Self; 3] = [Self::Berries, Self::Nuts, Self::Fish];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Carried or stored food in a lot of one food harvested in a single minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoodLot {
    pub food: FoodKind,
    pub kcal: Kcal,
    pub harvest_tick: Minute,
    /// Taken out of a store into someone's hand; preserved across gifts for consumption accounting.
    pub from_store: bool,
}

impl FoodLot {
    #[inline]
    pub const fn new(food: FoodKind, kcal: Kcal, harvest_tick: Minute) -> Self {
        Self {
            food,
            kcal,
            harvest_tick,
            from_store: false,
        }
    }

    #[inline]
    pub const fn from_store_lot(food: FoodKind, kcal: Kcal, harvest_tick: Minute) -> Self {
        Self {
            food,
            kcal,
            harvest_tick,
            from_store: true,
        }
    }
}

/// Kilocalories grouped by food kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FoodByKind {
    pub berries: i64,
    pub nuts: i64,
    pub fish: i64,
}

/// Kilocalories grouped by origin (fresh berries, fresh nuts, nuts from a store, fish).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FoodBySource {
    pub berries: i64,
    pub nuts: i64,
    pub store: i64,
    pub fish: i64,
}

/// Daily eaten-food counters updated by [`count_eaten`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EatenTotals {
    pub eaten_berries_kcal: i64,
    pub eaten_nuts_kcal: i64,
    pub eaten_store_kcal: i64,
    pub eaten_fish_kcal: i64,
}

/// Result of dropping spoiled lots from a FIFO lot list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoilResult {
    pub lots: Vec<FoodLot>,
    pub spoiled_kcal: i64,
}

/// Result of taking up to `kcal` from the oldest lots first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeResult {
    pub taken: Vec<FoodLot>,
    pub rest: Vec<FoodLot>,
    pub taken_kcal: i64,
}

/// Negative source IDs encode encountered bank IDs; nonnegative IDs identify food plants.
#[inline]
pub const fn food_of_source(bush_count: usize, source: i32) -> FoodKind {
    if source < 0 {
        FoodKind::Fish
    } else if (source as usize) < bush_count {
        FoodKind::Berries
    } else {
        FoodKind::Nuts
    }
}

/// Maximum kilocalories a berry or hazel thicket holds (`Fish` requires a specific water body).
#[inline]
pub fn capacity_of(config: &ValleyConfig, food: FoodKind) -> Kcal {
    match food {
        FoodKind::Berries => thicket_capacity(config, PlaceKind::BerryThicket),
        FoodKind::Nuts => thicket_capacity(config, PlaceKind::HazelThicket),
        FoodKind::Fish => panic!("Fish capacity requires a particular water body"),
    }
}

/// A person's hourly harvest rate at a full source for `food`.
#[inline]
pub const fn full_rate_of(forage_rate: i32, nut_rate: i32, fish_rate: i32, food: FoodKind) -> i32 {
    match food {
        FoodKind::Berries => forage_rate,
        FoodKind::Nuts => nut_rate,
        FoodKind::Fish => fish_rate,
    }
}

/// Hourly harvest rate at a thicket holding `stock`, rounded down against its full capacity.
#[inline]
pub fn rate_at_stock(config: &ValleyConfig, full: i32, food: FoodKind, stock: i32) -> i32 {
    let capacity = capacity_of(config, food).0;
    if capacity > 0 {
        ((i128::from(full) * i128::from(stock)).div_euclid(i128::from(capacity))) as i32
    } else {
        0
    }
}

/// A source is worth working while an hour there yields more than the hour costs.
#[inline]
pub const fn worth_working(config: &ValleyConfig, rate: i32) -> bool {
    rate > config.pick_kcal_per_hour.0
}

/// Total kilocalories across `lots`.
#[inline]
pub fn carried_kcal(lots: &[FoodLot]) -> i64 {
    lots.iter().map(|lot| i64::from(lot.kcal.0)).sum()
}

/// Kilocalories of each food kind across `lots`.
pub fn carried_by_food(lots: &[FoodLot]) -> FoodByKind {
    let mut kcal = FoodByKind::default();
    for lot in lots {
        match lot.food {
            FoodKind::Berries => kcal.berries += i64::from(lot.kcal.0),
            FoodKind::Nuts => kcal.nuts += i64::from(lot.kcal.0),
            FoodKind::Fish => kcal.fish += i64::from(lot.kcal.0),
        }
    }
    kcal
}

/// Hours a food keeps once harvested; `0` means it keeps indefinitely.
#[inline]
pub const fn shelf_life_of(config: &ValleyConfig, food: FoodKind) -> i32 {
    match food {
        FoodKind::Berries => config.berry_shelf_life_hours,
        FoodKind::Nuts => config.nut_shelf_life_hours,
        FoodKind::Fish => config.fish_shelf_life_hours,
    }
}

/// Kilocalories of `food` per kilogram.
#[inline]
pub const fn kcal_per_kg_of(config: &ValleyConfig, food: FoodKind) -> Kcal {
    match food {
        FoodKind::Berries => config.berry_kcal_per_kg,
        FoodKind::Nuts => config.nut_kcal_per_kg,
        FoodKind::Fish => config.fish_kcal_per_kg,
    }
}

/// Whether `lot` has spoiled by `minute` according to its food's shelf life.
#[inline]
pub const fn spoiled_by(config: &ValleyConfig, lot: &FoodLot, minute: Minute) -> bool {
    let hours = shelf_life_of(config, lot.food);
    hours > 0 && lot.harvest_tick.0 <= minute.0 - 60 * (hours as i64)
}

/// Minutes from `minute` until the earliest lot spoils, or `None` if empty or all keep.
pub fn spoils_in(config: &ValleyConfig, lots: &[FoodLot], minute: Minute) -> Option<i64> {
    let mut soonest: Option<i64> = None;
    for lot in lots {
        let hours = shelf_life_of(config, lot.food);
        if hours == 0 {
            continue;
        }
        let left = (lot.harvest_tick.0 + 60 * i64::from(hours) - minute.0).max(0);
        soonest = Some(match soonest {
            Some(prev) if prev <= left => prev,
            _ => left,
        });
    }
    soonest
}

/// Drops all lots spoiled by `minute`, returning the remaining lots and total spoiled kcal.
pub fn spoil(config: &ValleyConfig, lots: &[FoodLot], minute: Minute) -> SpoilResult {
    if !lots.iter().any(|lot| spoiled_by(config, lot, minute)) {
        return SpoilResult {
            lots: lots.to_vec(),
            spoiled_kcal: 0,
        };
    }
    let kept: Vec<FoodLot> = lots
        .iter()
        .copied()
        .filter(|lot| !spoiled_by(config, lot, minute))
        .collect();
    let spoiled_kcal = carried_kcal(lots) - carried_kcal(&kept);
    SpoilResult {
        lots: kept,
        spoiled_kcal,
    }
}

/// Takes up to `kcal` from the oldest lots first without mutating the input slice.
/// Taken lots preserve food kind, harvest tick, and `from_store`.
pub fn take_oldest(lots: &[FoodLot], kcal: i64) -> TakeResult {
    let mut taken = Vec::new();
    let mut rest = Vec::new();
    let mut wanted = kcal.max(0);
    for &lot in lots {
        let available = i64::from(lot.kcal.0);
        let part = wanted.min(available);
        wanted -= part;
        if part > 0 {
            taken.push(FoodLot {
                kcal: Kcal(part as i32),
                ..lot
            });
        }
        if available > part {
            rest.push(if part > 0 {
                FoodLot {
                    kcal: Kcal((available - part) as i32),
                    ..lot
                }
            } else {
                lot
            });
        }
    }
    let taken_kcal = carried_kcal(&taken);
    TakeResult {
        taken,
        rest,
        taken_kcal,
    }
}

/// Appends `added` to `lots`, stably sorted oldest-first by `harvest_tick`.
pub fn add_lots(lots: &[FoodLot], added: &[FoodLot]) -> Vec<FoodLot> {
    if added.is_empty() {
        return lots.to_vec();
    }
    let mut combined = Vec::with_capacity(lots.len() + added.len());
    combined.extend_from_slice(lots);
    combined.extend_from_slice(added);
    combined.sort_by_key(|lot| lot.harvest_tick);
    combined
}

/// Eats up to `room` kilocalories from the oldest carried lots first.
#[inline]
pub fn eat_carried(lots: &[FoodLot], room: i64) -> TakeResult {
    take_oldest(lots, room)
}

/// Kilocalories of lots grouped by where the food originated (`from_store` overrides food kind).
pub fn by_source(lots: &[FoodLot]) -> FoodBySource {
    let mut kcal = FoodBySource::default();
    for lot in lots {
        let amount = i64::from(lot.kcal.0);
        if lot.from_store {
            kcal.store += amount;
        } else {
            match lot.food {
                FoodKind::Berries => kcal.berries += amount,
                FoodKind::Nuts => kcal.nuts += amount,
                FoodKind::Fish => kcal.fish += amount,
            }
        }
    }
    kcal
}

/// Adds eaten lots into the day's per-source eaten counters.
pub fn count_eaten(totals: &mut EatenTotals, lots: &[FoodLot]) {
    let kcal = by_source(lots);
    totals.eaten_berries_kcal += kcal.berries;
    totals.eaten_nuts_kcal += kcal.nuts;
    totals.eaten_store_kcal += kcal.store;
    totals.eaten_fish_kcal += kcal.fish;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fish::fish_rate;
    use crate::units::Kg;

    #[test]
    fn carried_food_spoils_by_own_shelf_life() {
        let config = ValleyConfig::flat_land();
        let lots = [
            FoodLot::new(FoodKind::Nuts, Kcal(100), Minute(0)),
            FoodLot::new(FoodKind::Fish, Kcal(50), Minute(0)),
            FoodLot::new(FoodKind::Berries, Kcal(30), Minute(0)),
        ];
        assert_eq!(spoils_in(&config, &lots, Minute(0)), Some(24 * 60));
        assert_eq!(spoil(&config, &lots, Minute(24 * 60)).spoiled_kcal, 50);
        assert_eq!(spoil(&config, &lots, Minute(48 * 60)).spoiled_kcal, 80);
        assert_eq!(spoil(&config, &lots, Minute(8_759 * 60)).lots.len(), 1);
        assert!(spoil(&config, &lots, Minute(8_760 * 60)).lots.is_empty());
    }

    #[test]
    fn retains_stock_dependent_thicket_slowdown_and_fish_rate() {
        let config = ValleyConfig::flat_land();
        let berries = thicket_capacity(&config, PlaceKind::BerryThicket).0;
        let nuts = thicket_capacity(&config, PlaceKind::HazelThicket).0;
        assert_eq!(
            rate_at_stock(&config, 1_200, FoodKind::Berries, berries),
            1_200
        );
        assert_eq!(
            rate_at_stock(&config, 1_200, FoodKind::Berries, berries / 2),
            600
        );
        assert_eq!(rate_at_stock(&config, 3_500, FoodKind::Nuts, nuts), 3_500);
        assert_eq!(fish_rate(600, 900_000, 1_800_000), 300);
        assert!(!worth_working(&config, config.pick_kcal_per_hour.0));
        assert!(worth_working(&config, config.pick_kcal_per_hour.0 + 1));
    }

    #[test]
    fn eats_oldest_lots_without_mutating_input_and_preserves_order_on_add() {
        let lots = [
            FoodLot::new(FoodKind::Berries, Kcal(100), Minute(10)),
            FoodLot::new(FoodKind::Nuts, Kcal(200), Minute(20)),
        ];
        let eaten = eat_carried(&lots, 150);
        assert_eq!(eaten.taken_kcal, 150);
        assert_eq!(
            eaten.rest,
            vec![FoodLot::new(FoodKind::Nuts, Kcal(150), Minute(20))]
        );
        assert_eq!(
            eaten.taken,
            vec![
                FoodLot::new(FoodKind::Berries, Kcal(100), Minute(10)),
                FoodLot::new(FoodKind::Nuts, Kcal(50), Minute(20)),
            ]
        );
        assert_eq!(lots[0].kcal, Kcal(100));

        let same_tick = FoodLot::new(FoodKind::Fish, Kcal(40), Minute(10));
        let merged = add_lots(&lots, &[same_tick]);
        assert_eq!(merged[0].food, FoodKind::Berries);
        assert_eq!(merged[1].food, FoodKind::Fish);
        assert_eq!(merged[2].food, FoodKind::Nuts);
    }

    #[test]
    fn counts_mass_via_tasks_food_kg_and_eaten_by_source() {
        let config = ValleyConfig::flat_land();
        assert_eq!(food_kg(&config, Kcal(600), Kcal(2_500), Kcal(600)), Kg(3));
        assert_eq!(food_of_source(32, -1), FoodKind::Fish);
        assert_eq!(food_of_source(32, 31), FoodKind::Berries);
        assert_eq!(food_of_source(32, 32), FoodKind::Nuts);

        let lots = [
            FoodLot::new(FoodKind::Berries, Kcal(100), Minute(0)),
            FoodLot::from_store_lot(FoodKind::Nuts, Kcal(200), Minute(0)),
            FoodLot::new(FoodKind::Nuts, Kcal(300), Minute(1)),
            FoodLot::new(FoodKind::Fish, Kcal(400), Minute(2)),
        ];
        let by_kind = carried_by_food(&lots);
        assert_eq!(
            by_kind,
            FoodByKind {
                berries: 100,
                nuts: 500,
                fish: 400
            }
        );
        let mut eaten = EatenTotals::default();
        count_eaten(&mut eaten, &lots);
        assert_eq!(
            eaten,
            EatenTotals {
                eaten_berries_kcal: 100,
                eaten_nuts_kcal: 300,
                eaten_store_kcal: 200,
                eaten_fish_kcal: 400,
            }
        );
    }
}
