//! Sleep warmth levels, personal fire tending, and cold-sleep checks
//! ported from `archive/ts-browser-life19:src/valley/work.ts`.

use crate::config::ValleyConfig;
pub use crate::tasks::{Warmth, sleep_cost_of};
use crate::trade::wood_matters;
use crate::units::{Kg, Minute};

/// Warmth level for a sleeper based on whether a fire warms them and whether a whole hut shelters them.
#[inline]
pub const fn warmth_of(fire: bool, hut: bool) -> Warmth {
    match (fire, hut) {
        (true, true) => Warmth::FireAndHut,
        (true, false) => Warmth::Fire,
        (false, true) => Warmth::Hut,
        (false, false) => Warmth::Cold,
    }
}

/// Tends an ungrouped person's personal fire at the start of each clock hour.
/// Returns the firewood burned this hour (`Kg::ZERO` if already tended this hour, wood does not
/// matter, or personal wood is insufficient).
pub fn tend_fire(
    config: &ValleyConfig,
    wood: &mut Kg,
    fire_hour: &mut Option<i64>,
    warm: &mut bool,
    minute: Minute,
) -> Kg {
    let hour = minute.0.div_euclid(60);
    if *fire_hour == Some(hour) {
        return Kg::ZERO;
    }
    *fire_hour = Some(hour);
    if wood_matters(config) && wood.0 >= config.fire_wood_per_hour.0 {
        *wood = Kg(wood.0 - config.fire_wood_per_hour.0);
        *warm = true;
        config.fire_wood_per_hour
    } else {
        *warm = false;
        Kg::ZERO
    }
}

/// Whether sleeping with neither fire nor hut costs more energy than the warmest sleep rate.
#[inline]
pub const fn cold_matters(config: &ValleyConfig) -> bool {
    config.cold_sleep_kcal_per_hour.0 > config.sleep_kcal_per_hour.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::Kcal;

    #[test]
    fn warmth_levels_and_sleep_costs_reuse_tasks_helper() {
        let c = ValleyConfig::flat_land();
        assert_eq!(warmth_of(true, true), Warmth::FireAndHut);
        assert_eq!(warmth_of(true, false), Warmth::Fire);
        assert_eq!(warmth_of(false, true), Warmth::Hut);
        assert_eq!(warmth_of(false, false), Warmth::Cold);
        assert_eq!(sleep_cost_of(&c, Some(Warmth::FireAndHut)), Kcal(60));
        assert_eq!(sleep_cost_of(&c, Some(Warmth::Fire)), Kcal(70));
        assert_eq!(sleep_cost_of(&c, Some(Warmth::Hut)), Kcal(75));
        assert_eq!(sleep_cost_of(&c, Some(Warmth::Cold)), Kcal(90));
        assert_eq!(sleep_cost_of(&c, None), Kcal(60));
        assert!(cold_matters(&c));
    }

    #[test]
    fn tend_fire_burns_once_per_hour_when_wood_matters() {
        let c = ValleyConfig::flat_land();
        let mut wood = Kg(1);
        let mut fire_hour = None;
        let mut warm = false;

        assert_eq!(
            tend_fire(&c, &mut wood, &mut fire_hour, &mut warm, Minute(60)),
            Kg(1)
        );
        assert!(warm);
        assert_eq!(wood, Kg(0));
        // Same hour does not burn again or extinguish.
        assert_eq!(
            tend_fire(&c, &mut wood, &mut fire_hour, &mut warm, Minute(119)),
            Kg::ZERO
        );
        assert!(warm);
        // Next hour with empty wood turns fire cold.
        assert_eq!(
            tend_fire(&c, &mut wood, &mut fire_hour, &mut warm, Minute(120)),
            Kg::ZERO
        );
        assert!(!warm);
    }
}
