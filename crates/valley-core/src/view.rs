//! Read-only agent-perspective boundary enforcing Principle #2 (Simulation Rule #1).
//!
//! Decision functions accept `&LocalView`, never `&ValleyState`, ensuring an agent can
//! act only on its own body/memory state, nearby visible entities, and seasonal expectations.

use crate::units::{Cm, Kcal, Kg, Minute, Ml, PointCm};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PersonId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlaceId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BankId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlaceKind {
    BerryThicket,
    HazelThicket,
    WoodStand,
    StoneOutcrop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfSnapshot {
    pub id: PersonId,
    pub now: Minute,
    pub position: PointCm,
    pub hearth: PointCm,
    pub energy: Kcal,
    pub hungry: bool,
    pub water_deficit: Ml,
    pub thirsty: bool,
    pub urgent_thirst: bool,
    pub carried_food: Kcal,
    pub carried_wood: Kg,
    pub load_capacity: Kg,
    pub stored_nuts: Kcal,
    pub store_target: Kcal,
    pub has_axe: bool,
    pub range_limit: Option<Cm>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedPlace {
    pub id: PlaceId,
    pub kind: PlaceKind,
    pub position: PointCm,
    pub last_seen_stock: i32,
    pub last_seen_minute: Minute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedPerson {
    pub id: PersonId,
    pub position: PointCm,
    pub familiarity: Minute,
    pub credit: Minute,
    pub grievance: Minute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedBank {
    pub id: BankId,
    pub position: PointCm,
}

/// Read-only projection of what one individual knows and sees at decision time.
/// Fields are private so decision code cannot reconstruct or mutate world state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalView<'a> {
    me: SelfSnapshot,
    is_daylight: bool,
    places: &'a [ObservedPlace],
    people: &'a [ObservedPerson],
    banks: &'a [ObservedBank],
}

impl<'a> LocalView<'a> {
    pub const fn new(
        me: SelfSnapshot,
        is_daylight: bool,
        places: &'a [ObservedPlace],
        people: &'a [ObservedPerson],
        banks: &'a [ObservedBank],
    ) -> Self {
        Self {
            me,
            is_daylight,
            places,
            people,
            banks,
        }
    }

    #[inline]
    pub const fn me(&self) -> &SelfSnapshot {
        &self.me
    }

    #[inline]
    pub const fn is_daylight(&self) -> bool {
        self.is_daylight
    }

    #[inline]
    pub const fn visible_places(&self) -> &'a [ObservedPlace] {
        self.places
    }

    #[inline]
    pub const fn visible_people(&self) -> &'a [ObservedPerson] {
        self.people
    }

    #[inline]
    pub const fn known_banks(&self) -> &'a [ObservedBank] {
        self.banks
    }
}

/// Pure local decision output produced exclusively from `&LocalView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentIntent {
    Sleep,
    Rest,
    Drink { bank: BankId },
    EatCarried,
    EatStore,
    Forage { place: PlaceId },
    GatherWood { place: PlaceId },
    ReturnHome,
    Explore,
}

/// Baseline bounded local decision rule accepting `&LocalView` only.
pub fn decide_next_action(view: &LocalView<'_>) -> AgentIntent {
    let me = view.me();

    if me.urgent_thirst {
        if let Some(bank) = nearest_bank(me.position, view.known_banks()) {
            return AgentIntent::Drink { bank };
        }
        return AgentIntent::Explore;
    }

    if !view.is_daylight() {
        return if me.position == me.hearth {
            AgentIntent::Sleep
        } else {
            AgentIntent::ReturnHome
        };
    }

    if me.hungry {
        if me.carried_food > Kcal::ZERO {
            return AgentIntent::EatCarried;
        }
        if me.stored_nuts > Kcal::ZERO && me.position == me.hearth {
            return AgentIntent::EatStore;
        }
        if let Some(place) = best_food_place(me.position, view.visible_places()) {
            return AgentIntent::Forage { place };
        }
        return AgentIntent::Explore;
    }

    if me.thirsty {
        if let Some(bank) = nearest_bank(me.position, view.known_banks()) {
            return AgentIntent::Drink { bank };
        }
        return AgentIntent::Explore;
    }

    AgentIntent::Rest
}

fn nearest_bank(from: PointCm, banks: &[ObservedBank]) -> Option<BankId> {
    banks
        .iter()
        .min_by_key(|b| (from.distance_sq(b.position), b.id))
        .map(|b| b.id)
}

fn best_food_place(from: PointCm, places: &[ObservedPlace]) -> Option<PlaceId> {
    places
        .iter()
        .filter(|p| {
            matches!(p.kind, PlaceKind::BerryThicket | PlaceKind::HazelThicket)
                && p.last_seen_stock > 0
        })
        .min_by_key(|p| (from.distance_sq(p.position), p.id))
        .map(|p| p.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_self() -> SelfSnapshot {
        SelfSnapshot {
            id: PersonId(1),
            now: Minute(600),
            position: PointCm::new(Cm(10_000), Cm(10_000)),
            hearth: PointCm::new(Cm(10_000), Cm(10_000)),
            energy: Kcal(65_000),
            hungry: false,
            water_deficit: Ml(0),
            thirsty: false,
            urgent_thirst: false,
            carried_food: Kcal(0),
            carried_wood: Kg(0),
            load_capacity: Kg(25),
            stored_nuts: Kcal(0),
            store_target: Kcal(50_000),
            has_axe: false,
            range_limit: None,
        }
    }

    #[test]
    fn urgent_thirst_overrides_other_needs_using_only_known_banks() {
        let mut me = base_self();
        me.urgent_thirst = true;
        me.hungry = true;
        me.carried_food = Kcal(1_000);
        let banks = [
            ObservedBank {
                id: BankId(2),
                position: PointCm::new(Cm(20_000), Cm(10_000)),
            },
            ObservedBank {
                id: BankId(1),
                position: PointCm::new(Cm(12_000), Cm(10_000)),
            },
        ];
        let view = LocalView::new(me, true, &[], &[], &banks);
        assert_eq!(
            decide_next_action(&view),
            AgentIntent::Drink { bank: BankId(1) }
        );
    }

    #[test]
    fn hungry_person_explores_when_no_known_food_place_has_stock() {
        let mut me = base_self();
        me.hungry = true;
        let places = [ObservedPlace {
            id: PlaceId(4),
            kind: PlaceKind::BerryThicket,
            position: PointCm::new(Cm(11_000), Cm(10_000)),
            last_seen_stock: 0,
            last_seen_minute: Minute(500),
        }];
        let view = LocalView::new(me, true, &places, &[], &[]);
        assert_eq!(decide_next_action(&view), AgentIntent::Explore);
    }
}
