//! Fast structural and conservation invariant framework.
//!
//! Checks explicit accounting conservation (energy, water, food/wood/stone stocks) and
//! structural bounds in O(entities) integer operations — intentionally NOT a duplicate
//! full behavioural replay engine.

use crate::units::{Cm, Kcal, Kg, Minute, Ml, PointCm};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InvariantKind {
    MonotonicClock,
    EnergyConservation,
    WaterConservation,
    FoodStockConservation,
    WoodStockConservation,
    StructuralBounds,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvariantViolation {
    pub kind: InvariantKind,
    pub message: String,
}

impl InvariantViolation {
    fn new(kind: InvariantKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// Conservation balance over a simulation interval for system energy in kilocalories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EnergyAccount {
    /// Total living body reserves + carried food + stored food at interval start.
    pub start_total_kcal: i64,
    /// Food harvested/fished/gathered from places/lake during interval.
    pub harvested_kcal: i64,
    /// Metabolic + task + warming expenditure burned by people.
    pub burned_kcal: i64,
    /// Carried + stored food spoiled during interval.
    pub spoiled_kcal: i64,
    /// Body reserve remaining on people who died during interval.
    pub lost_on_death_kcal: i64,
    /// Total living body reserves + carried food + stored food at interval end.
    pub end_total_kcal: i64,
}

impl EnergyAccount {
    #[inline]
    pub const fn discrepancy_kcal(&self) -> i64 {
        (self.start_total_kcal + self.harvested_kcal)
            - (self.end_total_kcal + self.burned_kcal + self.spoiled_kcal + self.lost_on_death_kcal)
    }
}

/// Conservation balance over an interval for individual or aggregate hydration deficits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WaterAccount {
    pub start_deficit_ml: i64,
    pub metabolic_loss_ml: i64,
    pub activity_loss_ml: i64,
    pub drunk_ml: i64,
    pub died_deficit_ml: i64,
    pub end_deficit_ml: i64,
}

impl WaterAccount {
    #[inline]
    pub const fn discrepancy_ml(&self) -> i64 {
        (self.start_deficit_ml + self.metabolic_loss_ml + self.activity_loss_ml)
            - (self.end_deficit_ml + self.drunk_ml + self.died_deficit_ml)
    }
}

/// Generic integer conservation balance for land/carried/stored commodity stocks (food, wood, stones, logs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StockAccount {
    pub label: &'static str,
    pub start_total: i64,
    pub regrown: i64,
    pub consumed: i64,
    pub spoiled_or_lost: i64,
    pub end_total: i64,
}

impl StockAccount {
    #[inline]
    pub const fn discrepancy(&self) -> i64 {
        (self.start_total + self.regrown) - (self.end_total + self.consumed + self.spoiled_or_lost)
    }
}

/// Structural checks on an entity's bounded state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonBounds {
    pub id: u32,
    pub alive: bool,
    pub position: PointCm,
    pub energy: Kcal,
    pub reserve_max: Kcal,
    pub water_deficit: Ml,
    pub fatal_water: Ml,
    pub carried_wood: Kg,
}

/// Structural checks on a resource place stock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaceBounds {
    pub id: u32,
    pub position: PointCm,
    pub stock: i32,
    pub capacity: i32,
}

/// Lightweight snapshot checked at interval boundaries.
#[derive(Debug, Clone)]
pub struct AccountingSnapshot<'a> {
    pub prev_minute: Minute,
    pub now_minute: Minute,
    pub valley_size: Cm,
    pub energy: EnergyAccount,
    pub water: WaterAccount,
    pub food_stock: StockAccount,
    pub wood_stock: StockAccount,
    pub people: &'a [PersonBounds],
    pub places: &'a [PlaceBounds],
}

/// Verifies all conservation and structural invariants, returning every violation found.
pub fn check_world_invariants(
    snapshot: &AccountingSnapshot<'_>,
) -> Result<(), Vec<InvariantViolation>> {
    let mut violations = Vec::new();

    if snapshot.now_minute < snapshot.prev_minute {
        violations.push(InvariantViolation::new(
            InvariantKind::MonotonicClock,
            format!(
                "clock moved backwards: {} -> {}",
                snapshot.prev_minute, snapshot.now_minute
            ),
        ));
    }

    let energy_diff = snapshot.energy.discrepancy_kcal();
    if energy_diff != 0 {
        violations.push(InvariantViolation::new(
            InvariantKind::EnergyConservation,
            format!("energy conservation discrepancy: {energy_diff} kcal"),
        ));
    }

    let water_diff = snapshot.water.discrepancy_ml();
    if water_diff != 0 {
        violations.push(InvariantViolation::new(
            InvariantKind::WaterConservation,
            format!("water conservation discrepancy: {water_diff} ml"),
        ));
    }

    let food_diff = snapshot.food_stock.discrepancy();
    if food_diff != 0 {
        violations.push(InvariantViolation::new(
            InvariantKind::FoodStockConservation,
            format!(
                "{} stock conservation discrepancy: {food_diff}",
                snapshot.food_stock.label
            ),
        ));
    }

    let wood_diff = snapshot.wood_stock.discrepancy();
    if wood_diff != 0 {
        violations.push(InvariantViolation::new(
            InvariantKind::WoodStockConservation,
            format!(
                "{} stock conservation discrepancy: {wood_diff}",
                snapshot.wood_stock.label
            ),
        ));
    }

    for person in snapshot.people {
        if !in_bounds(person.position, snapshot.valley_size) {
            violations.push(InvariantViolation::new(
                InvariantKind::StructuralBounds,
                format!(
                    "person {} out of valley bounds: {:?}",
                    person.id, person.position
                ),
            ));
        }
        if person.water_deficit < Ml::ZERO {
            violations.push(InvariantViolation::new(
                InvariantKind::StructuralBounds,
                format!(
                    "person {} has negative water deficit {}",
                    person.id, person.water_deficit
                ),
            ));
        }
        if person.carried_wood < Kg::ZERO {
            violations.push(InvariantViolation::new(
                InvariantKind::StructuralBounds,
                format!(
                    "person {} has negative wood {}",
                    person.id, person.carried_wood
                ),
            ));
        }
        if person.alive {
            if person.energy <= Kcal::ZERO || person.energy > person.reserve_max {
                violations.push(InvariantViolation::new(
                    InvariantKind::StructuralBounds,
                    format!(
                        "living person {} energy {} outside 1..={}",
                        person.id, person.energy, person.reserve_max
                    ),
                ));
            }
            if person.water_deficit >= person.fatal_water {
                violations.push(InvariantViolation::new(
                    InvariantKind::StructuralBounds,
                    format!(
                        "living person {} water deficit {} reached fatal {}",
                        person.id, person.water_deficit, person.fatal_water
                    ),
                ));
            }
        }
    }

    for place in snapshot.places {
        if !in_bounds(place.position, snapshot.valley_size) {
            violations.push(InvariantViolation::new(
                InvariantKind::StructuralBounds,
                format!(
                    "place {} out of valley bounds: {:?}",
                    place.id, place.position
                ),
            ));
        }
        if place.stock < 0 || place.stock > place.capacity {
            violations.push(InvariantViolation::new(
                InvariantKind::StructuralBounds,
                format!(
                    "place {} stock {} outside 0..={}",
                    place.id, place.stock, place.capacity
                ),
            ));
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

#[inline]
const fn in_bounds(pos: PointCm, valley_size: Cm) -> bool {
    pos.x.0 >= 0 && pos.x.0 <= valley_size.0 && pos.y.0 >= 0 && pos.y.0 <= valley_size.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn balanced_snapshot<'a>(
        people: &'a [PersonBounds],
        places: &'a [PlaceBounds],
    ) -> AccountingSnapshot<'a> {
        AccountingSnapshot {
            prev_minute: Minute(0),
            now_minute: Minute(60),
            valley_size: Cm(400_000),
            energy: EnergyAccount {
                start_total_kcal: 66_000,
                harvested_kcal: 500,
                burned_kcal: 250,
                spoiled_kcal: 0,
                lost_on_death_kcal: 0,
                end_total_kcal: 66_250,
            },
            water: WaterAccount {
                start_deficit_ml: 0,
                metabolic_loss_ml: 83,
                activity_loss_ml: 160,
                drunk_ml: 200,
                died_deficit_ml: 0,
                end_deficit_ml: 43,
            },
            food_stock: StockAccount {
                label: "food",
                start_total: 10_000,
                regrown: 200,
                consumed: 500,
                spoiled_or_lost: 50,
                end_total: 9_650,
            },
            wood_stock: StockAccount {
                label: "wood",
                start_total: 1_000,
                regrown: 10,
                consumed: 5,
                spoiled_or_lost: 0,
                end_total: 1_005,
            },
            people,
            places,
        }
    }

    #[test]
    fn balanced_snapshot_passes() {
        let people = [PersonBounds {
            id: 0,
            alive: true,
            position: PointCm::new(Cm(200_000), Cm(200_000)),
            energy: Kcal(66_000),
            reserve_max: Kcal(70_000),
            water_deficit: Ml(43),
            fatal_water: Ml(6_000),
            carried_wood: Kg(0),
        }];
        let places = [PlaceBounds {
            id: 0,
            position: PointCm::new(Cm(150_000), Cm(180_000)),
            stock: 500,
            capacity: 5_400,
        }];
        let snap = balanced_snapshot(&people, &places);
        assert_eq!(check_world_invariants(&snap), Ok(()));
    }

    #[test]
    fn detects_energy_water_stock_and_clock_violations() {
        let people = [PersonBounds {
            id: 0,
            alive: true,
            position: PointCm::new(Cm(200_000), Cm(200_000)),
            energy: Kcal(66_000),
            reserve_max: Kcal(70_000),
            water_deficit: Ml(43),
            fatal_water: Ml(6_000),
            carried_wood: Kg(0),
        }];
        let places = [PlaceBounds {
            id: 0,
            position: PointCm::new(Cm(150_000), Cm(180_000)),
            stock: 6_000,
            capacity: 5_400,
        }];
        let mut snap = balanced_snapshot(&people, &places);
        snap.now_minute = Minute(-1);
        snap.energy.end_total_kcal += 1;
        snap.water.end_deficit_ml -= 1;
        snap.food_stock.end_total += 1;
        snap.wood_stock.end_total -= 1;

        let errs = check_world_invariants(&snap).expect_err("must detect all violations");
        let kinds: Vec<InvariantKind> = errs.iter().map(|e| e.kind).collect();
        assert!(kinds.contains(&InvariantKind::MonotonicClock));
        assert!(kinds.contains(&InvariantKind::EnergyConservation));
        assert!(kinds.contains(&InvariantKind::WaterConservation));
        assert!(kinds.contains(&InvariantKind::FoodStockConservation));
        assert!(kinds.contains(&InvariantKind::WoodStockConservation));
        assert!(kinds.contains(&InvariantKind::StructuralBounds));
    }
}
