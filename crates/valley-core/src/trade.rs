//! Wood need rules and bilateral wood-for-food barter within talking distance and group
//! ported from `archive/ts-browser-life19:src/valley/trade.ts`.

use crate::config::{TraitRule, ValleyConfig};
use crate::food::{FoodLot, add_lots, carried_kcal, take_oldest};
use crate::geometry::distance_sq;
use crate::nature::trait_factor;
use crate::units::{Kcal, Kg, Minute, PointCm};

/// Most recent barter terms heard by a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeardTerms {
    pub kcal_per_wood: i32,
    pub minute: Minute,
}

/// Cumulative barter counters for one person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SwapTotals {
    pub wood_sold: i64,
    pub wood_bought: i64,
    pub kcal_received: i64,
    pub kcal_paid: i64,
}

/// Event emitted when wood is exchanged for carried food.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwapEvent {
    pub seller_share_per_mille: i32,
    pub minute: Minute,
    pub position: PointCm,
    pub seller_id: usize,
    pub buyer_id: usize,
    pub wood: Kg,
    pub kcal: i64,
    pub kcal_per_wood: i32,
    pub seller_wood_before: Kg,
    pub seller_room_kcal: i64,
    pub buyer_wood_before: Kg,
    pub buyer_carried_kcal: i64,
}

/// Event emitted when terms are mutually worthwhile but zero whole kg of wood can move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuoteEvent {
    pub minute: Minute,
    pub seller_id: usize,
    pub buyer_id: usize,
    pub kcal_per_wood: i32,
}

/// Output of one person's [`swap`] pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwapResult {
    pub swaps: Vec<SwapEvent>,
    pub quotes: Vec<QuoteEvent>,
}

/// Per-person state inspected and updated by bilateral barter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraderState {
    pub id: usize,
    pub alive: bool,
    pub position: PointCm,
    pub group_id: Option<usize>,
    pub wood: Kg,
    pub wood_stock_target: Kg,
    pub forage_rate: i32,
    pub wood_rate: i32,
    pub reserve_max_kcal: Kcal,
    pub energy_kcal: Kcal,
    pub carried: Vec<FoodLot>,
    pub seller_share_input: i32,
    pub heard_terms: Option<HeardTerms>,
    pub swap_totals: SwapTotals,
}

/// Dark hours per 24-hour day.
#[inline]
pub const fn night_hours(config: &ValleyConfig) -> i64 {
    24 - (config.dusk_hour - config.dawn_hour) as i64
}

/// Firewood burned to sleep warm through one whole night.
#[inline]
pub const fn night_wood(config: &ValleyConfig) -> Kg {
    Kg((night_hours(config) as i32) * config.fire_wood_per_hour.0)
}

/// Default personal firewood stock target in nights of firewood.
#[inline]
pub const fn wood_target(config: &ValleyConfig) -> Kg {
    Kg(config.wood_stock_nights * night_wood(config).0)
}

/// Wood matters when stands hold logs and cold sleep costs more than warm sleep.
#[inline]
pub const fn wood_matters(config: &ValleyConfig) -> bool {
    (config.stand_count as i64) * (config.stand_logs as i64) > 0
        && config.cold_sleep_kcal_per_hour.0 > config.sleep_kcal_per_hour.0
}

#[inline]
pub const fn spare_wood(wood: Kg, target: Kg) -> Kg {
    let diff = wood.0 - target.0;
    Kg(if diff > 0 { diff } else { 0 })
}

#[inline]
pub const fn wanted_wood(wood: Kg, target: Kg) -> Kg {
    let diff = target.0 - wood.0;
    Kg(if diff > 0 { diff } else { 0 })
}

/// Wood need with hysteresis: short below one night's wood, cleared once reaching `target`.
#[inline]
pub const fn next_short_of_wood(
    config: &ValleyConfig,
    wood: Kg,
    short_of_wood: bool,
    target: Kg,
) -> bool {
    if !wood_matters(config) {
        return false;
    }
    if wood.0 < night_wood(config).0 {
        return true;
    }
    if wood.0 >= target.0 {
        return false;
    }
    short_of_wood
}

/// Remaining reserve room for food, counting what is already carried.
#[inline]
pub fn room_kcal(reserve_max_kcal: Kcal, energy_kcal: Kcal, carried: &[FoodLot]) -> i64 {
    (i64::from(reserve_max_kcal.0) - i64::from(energy_kcal.0) - carried_kcal(carried)).max(0)
}

/// Negative when `a` is relatively better at gathering wood than `b`.
#[inline]
pub const fn compare_own_terms(
    a_forage_rate: i32,
    a_wood_rate: i32,
    b_forage_rate: i32,
    b_wood_rate: i32,
) -> i128 {
    (a_forage_rate as i128) * (b_wood_rate as i128)
        - (b_forage_rate as i128) * (a_wood_rate as i128)
}

/// Seller's share of the barter surplus in per mille under `rule`.
#[inline]
pub const fn seller_share(rule: TraitRule, seller_share_input: i32, buyer_share_input: i32) -> i32 {
    trait_factor(rule, buyer_share_input - seller_share_input)
}

/// Exchange rate in kcal per kg of wood agreed by `seller` and `buyer`, rounded down.
pub fn pair_terms(
    seller_forage_rate: i32,
    seller_wood_rate: i32,
    seller_input: i32,
    buyer_forage_rate: i32,
    buyer_wood_rate: i32,
    buyer_input: i32,
    rule: TraitRule,
) -> i32 {
    let denom = 1_000i128 * i128::from(seller_wood_rate) * i128::from(buyer_wood_rate);
    if denom == 0 {
        return 0;
    }
    let share = i128::from(seller_share(rule, seller_input, buyer_input));
    let num = i128::from(seller_forage_rate) * i128::from(buyer_wood_rate) * (1_000 - share)
        + i128::from(buyer_forage_rate) * i128::from(seller_wood_rate) * share;
    num.div_euclid(denom) as i32
}

#[inline]
pub const fn selling_pays(forage_rate: i32, wood_rate: i32, kcal_per_wood: i32) -> bool {
    (wood_rate as i128) * (kcal_per_wood as i128) > (forage_rate as i128)
}

#[inline]
pub const fn buying_pays(forage_rate: i32, wood_rate: i32, kcal_per_wood: i32) -> bool {
    (forage_rate as i128) > (wood_rate as i128) * (kcal_per_wood as i128)
}

#[inline]
pub const fn both_gain(
    seller_forage_rate: i32,
    seller_wood_rate: i32,
    buyer_forage_rate: i32,
    buyer_wood_rate: i32,
    kcal_per_wood: i32,
) -> bool {
    selling_pays(seller_forage_rate, seller_wood_rate, kcal_per_wood)
        && buying_pays(buyer_forage_rate, buyer_wood_rate, kcal_per_wood)
}

/// Terms remembered by a person if heard within `terms_memory_hours`.
#[inline]
pub const fn known_terms(
    config: &ValleyConfig,
    heard_terms: Option<HeardTerms>,
    minute: Minute,
) -> Option<i32> {
    match heard_terms {
        Some(heard) if minute.0 - heard.minute.0 <= 60 * (config.terms_memory_hours as i64) => {
            Some(heard.kcal_per_wood)
        }
        _ => None,
    }
}

/// Whether two positions lie within talking distance (`<= talk_radius_cm`).
#[inline]
pub const fn within_talk(config: &ValleyConfig, a: PointCm, b: PointCm) -> bool {
    let r = config.talk_radius_cm.0 as i64;
    distance_sq(a, b) <= (r * r) as u64
}

/// Whether two people may exchange goods and quotes: only members of the same group.
#[inline]
pub const fn may_trade(a_group: Option<usize>, b_group: Option<usize>) -> bool {
    matches!((a_group, b_group), (Some(a), Some(b)) if a == b)
}

/// Candidate partner indices sorted by most favourable comparative advantage, ties by lowest ID.
pub fn trade_partners(
    config: &ValleyConfig,
    trader_idx: usize,
    traders: &[TraderState],
) -> (bool, Vec<usize>) {
    let trader = &traders[trader_idx];
    let selling = spare_wood(trader.wood, trader.wood_stock_target).0 > 0;
    let buying = wanted_wood(trader.wood, trader.wood_stock_target).0 > 0;
    if !selling && !buying {
        return (selling, Vec::new());
    }
    let mut partners: Vec<usize> = (0..traders.len())
        .filter(|&idx| {
            let other = &traders[idx];
            other.alive
                && other.id != trader.id
                && may_trade(other.group_id, trader.group_id)
                && within_talk(config, other.position, trader.position)
                && if selling {
                    wanted_wood(other.wood, other.wood_stock_target).0 > 0
                        && compare_own_terms(
                            other.forage_rate,
                            other.wood_rate,
                            trader.forage_rate,
                            trader.wood_rate,
                        ) > 0
                } else {
                    spare_wood(other.wood, other.wood_stock_target).0 > 0
                        && compare_own_terms(
                            other.forage_rate,
                            other.wood_rate,
                            trader.forage_rate,
                            trader.wood_rate,
                        ) < 0
                }
        })
        .collect();
    partners.sort_by(|&a, &b| {
        let ta = &traders[a];
        let tb = &traders[b];
        let cmp = if selling {
            compare_own_terms(tb.forage_rate, tb.wood_rate, ta.forage_rate, ta.wood_rate)
        } else {
            compare_own_terms(ta.forage_rate, ta.wood_rate, tb.forage_rate, tb.wood_rate)
        };
        cmp.cmp(&0).then_with(|| ta.id.cmp(&tb.id))
    });
    (selling, partners)
}

/// Whole kilograms of wood that can change hands given surplus, need, carried food, and seller room.
pub fn swap_wood(seller: &TraderState, buyer: &TraderState, kcal_per_wood: i32) -> Kg {
    if kcal_per_wood <= 0 {
        return Kg::ZERO;
    }
    let price = i64::from(kcal_per_wood);
    let max_buy = carried_kcal(&buyer.carried).div_euclid(price);
    let max_room =
        room_kcal(seller.reserve_max_kcal, seller.energy_kcal, &seller.carried).div_euclid(price);
    Kg(
        i64::from(spare_wood(seller.wood, seller.wood_stock_target).0)
            .min(i64::from(
                wanted_wood(buyer.wood, buyer.wood_stock_target).0,
            ))
            .min(max_buy)
            .min(max_room) as i32,
    )
}

/// Executes bilateral wood-for-food barter for `traders[trader_idx]` against eligible partners.
/// Everyone living within talking distance in the same group hears the terms of each swap.
pub fn swap(
    config: &ValleyConfig,
    trader_idx: usize,
    traders: &mut [TraderState],
    minute: Minute,
) -> SwapResult {
    let mut result = SwapResult::default();
    if !wood_matters(config) {
        return result;
    }
    let (selling, partners) = trade_partners(config, trader_idx, traders);
    for partner_idx in partners {
        let (seller_idx, buyer_idx) = if selling {
            (trader_idx, partner_idx)
        } else {
            (partner_idx, trader_idx)
        };
        let kcal_per_wood = pair_terms(
            traders[seller_idx].forage_rate,
            traders[seller_idx].wood_rate,
            traders[seller_idx].seller_share_input,
            traders[buyer_idx].forage_rate,
            traders[buyer_idx].wood_rate,
            traders[buyer_idx].seller_share_input,
            config.agreeableness_rule,
        );
        if !both_gain(
            traders[seller_idx].forage_rate,
            traders[seller_idx].wood_rate,
            traders[buyer_idx].forage_rate,
            traders[buyer_idx].wood_rate,
            kcal_per_wood,
        ) {
            continue;
        }
        let wood = swap_wood(&traders[seller_idx], &traders[buyer_idx], kcal_per_wood);
        if wood.0 < 1 {
            result.quotes.push(QuoteEvent {
                minute,
                seller_id: traders[seller_idx].id,
                buyer_id: traders[buyer_idx].id,
                kcal_per_wood,
            });
            let heard = Some(HeardTerms {
                kcal_per_wood,
                minute,
            });
            traders[trader_idx].heard_terms = heard;
            traders[partner_idx].heard_terms = heard;
            continue;
        }
        let kcal = i64::from(wood.0) * i64::from(kcal_per_wood);
        let share = seller_share(
            config.agreeableness_rule,
            traders[seller_idx].seller_share_input,
            traders[buyer_idx].seller_share_input,
        );
        let seller_room = room_kcal(
            traders[seller_idx].reserve_max_kcal,
            traders[seller_idx].energy_kcal,
            &traders[seller_idx].carried,
        );
        let buyer_carried = carried_kcal(&traders[buyer_idx].carried);
        let made = SwapEvent {
            seller_share_per_mille: share,
            minute,
            position: traders[trader_idx].position,
            seller_id: traders[seller_idx].id,
            buyer_id: traders[buyer_idx].id,
            wood,
            kcal,
            kcal_per_wood,
            seller_wood_before: traders[seller_idx].wood,
            seller_room_kcal: seller_room,
            buyer_wood_before: traders[buyer_idx].wood,
            buyer_carried_kcal: buyer_carried,
        };
        let moved = take_oldest(&traders[buyer_idx].carried, kcal);
        traders[buyer_idx].carried = moved.rest;
        traders[seller_idx].carried = add_lots(&traders[seller_idx].carried, &moved.taken);
        traders[seller_idx].wood = Kg(traders[seller_idx].wood.0 - wood.0);
        traders[buyer_idx].wood = Kg(traders[buyer_idx].wood.0 + wood.0);
        traders[seller_idx].swap_totals.wood_sold += i64::from(wood.0);
        traders[seller_idx].swap_totals.kcal_received += kcal;
        traders[buyer_idx].swap_totals.wood_bought += i64::from(wood.0);
        traders[buyer_idx].swap_totals.kcal_paid += kcal;

        let heard = Some(HeardTerms {
            kcal_per_wood,
            minute,
        });
        let trader_pos = traders[trader_idx].position;
        let trader_group = traders[trader_idx].group_id;
        traders[trader_idx].heard_terms = heard;
        for other in traders.iter_mut() {
            if other.alive
                && may_trade(other.group_id, trader_group)
                && within_talk(config, other.position, trader_pos)
            {
                other.heard_terms = heard;
            }
        }
        result.swaps.push(made);
        let done = if selling {
            spare_wood(
                traders[trader_idx].wood,
                traders[trader_idx].wood_stock_target,
            )
            .0 == 0
                || room_kcal(
                    traders[trader_idx].reserve_max_kcal,
                    traders[trader_idx].energy_kcal,
                    &traders[trader_idx].carried,
                ) == 0
        } else {
            wanted_wood(
                traders[trader_idx].wood,
                traders[trader_idx].wood_stock_target,
            )
            .0 == 0
                || carried_kcal(&traders[trader_idx].carried) == 0
        };
        if done {
            break;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::food::FoodKind;
    use crate::units::Cm;

    fn trader(
        id: usize,
        group_id: Option<usize>,
        x: i32,
        rates: (i32, i32),
        wood: i32,
        energy: i32,
        carried: Vec<FoodLot>,
    ) -> TraderState {
        TraderState {
            id,
            alive: true,
            position: PointCm::new(Cm(x), Cm(40_000)),
            group_id,
            wood: Kg(wood),
            wood_stock_target: Kg(24),
            forage_rate: rates.0,
            wood_rate: rates.1,
            reserve_max_kcal: Kcal(70_000),
            energy_kcal: Kcal(energy),
            carried,
            seller_share_input: 0,
            heard_terms: None,
            swap_totals: SwapTotals::default(),
        }
    }

    #[test]
    fn conserves_wood_and_timestamped_food_in_worthwhile_swap() {
        let c = ValleyConfig::flat_land();
        let mut traders = vec![
            trader(0, Some(0), 40_000, (600, 20), 40, 60_000, Vec::new()),
            trader(
                1,
                Some(0),
                40_500,
                (1_200, 10),
                0,
                70_000,
                vec![FoodLot::new(FoodKind::Nuts, Kcal(5_000), Minute(100))],
            ),
        ];
        let res = swap(&c, 0, &mut traders, Minute(600));
        assert_eq!(res.swaps.len(), 1);
        assert_eq!(traders[0].wood.0 + traders[1].wood.0, 40);
        assert_eq!(
            carried_kcal(&traders[0].carried) + carried_kcal(&traders[1].carried),
            5_000
        );
        assert_eq!(traders[0].carried[0].harvest_tick, Minute(100));
        assert_eq!(
            known_terms(&c, traders[1].heard_terms, Minute(600)),
            Some(res.swaps[0].kcal_per_wood)
        );
        assert_eq!(
            known_terms(&c, traders[1].heard_terms, Minute(600 + 25 * 60)),
            None
        );
    }

    #[test]
    fn blocks_swaps_across_groups_or_beyond_talk_radius_and_emits_quote_when_short() {
        let c = ValleyConfig::flat_land();
        let mut ungrouped = vec![
            trader(0, None, 40_000, (600, 20), 40, 60_000, Vec::new()),
            trader(
                1,
                None,
                40_500,
                (1_200, 10),
                0,
                70_000,
                vec![FoodLot::new(FoodKind::Nuts, Kcal(5_000), Minute(0))],
            ),
        ];
        assert!(swap(&c, 0, &mut ungrouped, Minute(600)).swaps.is_empty());

        ungrouped[0].group_id = Some(0);
        ungrouped[1].group_id = Some(1);
        assert!(swap(&c, 0, &mut ungrouped, Minute(600)).swaps.is_empty());

        ungrouped[1].group_id = Some(0);
        ungrouped[1].position = PointCm::new(Cm(50_000), Cm(40_000));
        assert!(swap(&c, 0, &mut ungrouped, Minute(600)).swaps.is_empty());

        // Within talk radius & same group, but buyer has no food -> emits quote.
        ungrouped[1].position = PointCm::new(Cm(40_500), Cm(40_000));
        ungrouped[1].carried.clear();
        let quoted = swap(&c, 0, &mut ungrouped, Minute(600));
        assert!(quoted.swaps.is_empty());
        assert_eq!(quoted.quotes.len(), 1);
    }

    #[test]
    fn wood_need_hysteresis_behaves_between_night_wood_and_target() {
        let c = ValleyConfig::flat_land();
        assert_eq!(night_hours(&c), 12);
        assert_eq!(night_wood(&c), Kg(12));
        assert_eq!(wood_target(&c), Kg(24));
        assert!(next_short_of_wood(&c, Kg(11), false, Kg(24)));
        assert!(next_short_of_wood(&c, Kg(18), true, Kg(24)));
        assert!(!next_short_of_wood(&c, Kg(18), false, Kg(24)));
        assert!(!next_short_of_wood(&c, Kg(24), true, Kg(24)));
    }
}
