//! Stone axe making, technique selection, tree felling/cutting, wear, valuation, and axe trade
//! ported from `archive/ts-browser-life19:src/valley/axes.ts`.

use std::collections::BTreeMap;

use crate::calendar::minute_of_day;
use crate::config::ValleyConfig;
use crate::food::{FoodLot, add_lots, carried_kcal, take_oldest};
use crate::geometry::distance;
use crate::huts::{Hut, wants_logs};
use crate::nature::{PersonNature, person_config};
use crate::places::PlaceTable;
use crate::rng::{StreamKind, derive_stream_seed, random_int};
use crate::skills::{
    IdeaEvent, IdeaSource, SECONDS_PER_HOUR, gain_idea, has_idea, knows, success_of,
};
use crate::trade::{may_trade, room_kcal, within_talk};
use crate::units::{Kcal, Kg, Minute, PointCm};
use crate::view::PlaceKind;

/// A finished stone axe with its technique, quality, remaining logs, maker, and creation time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Axe {
    pub id: usize,
    pub technique: usize,
    pub quality: i32,
    pub logs_left: i32,
    pub maker_id: usize,
    pub made_minute: Minute,
}

/// An axe currently being crafted at a hearth (its stone and wood are already committed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxeMaking {
    pub technique: usize,
    pub worked: i64,
    pub needed: i64,
    pub for_sale: bool,
    pub began_minute: Minute,
    pub proficiency: i32,
    pub draw: i32,
    /// Second at which the attempt breaks, or `-1` when it succeeds.
    pub break_at: i64,
    pub practice: bool,
}

/// Best asking price for an axe remembered from a seller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeardAsk {
    pub seller_id: usize,
    pub price: i64,
    pub logs: i32,
    pub ready: bool,
    pub minute: Minute,
}

/// Per-person lifetime axe counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AxeTotals {
    pub made_own: i64,
    pub made_for_sale: i64,
    pub sold: i64,
    pub bought: i64,
    pub worn_out: i64,
    pub kcal_received: i64,
    pub kcal_paid: i64,
    pub logs_cut: i64,
}

/// Valley-wide axe and felling counters mutated by axe operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AxeWorldTotals {
    pub stones_worked: i64,
    pub axe_wood: i64,
    pub axes_made: usize,
    pub axes_worn_out: i64,
    pub logs_cut: i64,
    pub fellen_wood: i64,
    pub axe_sales: i64,
    pub axe_sales_kcal: i64,
}

/// Per-day attempt and breakage counters indexed by technique.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AxeDayTotals {
    pub attempts_by_technique: [i64; 3],
    pub breaks_by_technique: [i64; 3],
}

/// Outcome of [`plan_hut`] for a member choosing shelter/axe work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HutPlan {
    Make,
    Cut { tree_id: usize },
    Stone { stone_id: usize },
    AwaitAxe,
    BuyFood,
    AwaitSale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub tree_id: usize,
    pub axe_id: usize,
    pub quality: i32,
    pub axe_logs_left: i32,
    pub tree_logs_after: i32,
    pub felled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MadeEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub axe: Axe,
    pub proficiency: i32,
    pub for_sale: bool,
    pub began_minute: Minute,
    pub began_proficiency: i32,
    pub draw: i32,
    pub practice: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WornEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub axe_id: usize,
    pub maker_id: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrokeEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub technique: usize,
    pub worked: i64,
    pub practice: bool,
    pub began_minute: Minute,
    pub proficiency: i32,
    pub draw: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DismantledEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub technique: usize,
    pub began_minute: Minute,
    pub proficiency: i32,
    pub draw: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LearntEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub technique: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromiseEvent {
    pub minute: Minute,
    pub promiser_id: usize,
    pub asker_id: usize,
    pub ask: i64,
    pub logs: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaleEvent {
    pub minute: Minute,
    pub seller_id: usize,
    pub buyer_id: usize,
    pub axe: Axe,
    pub price: i64,
    pub ask: i64,
    pub worth: i64,
}

/// Event emitted during [`exchange_axes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxeExchangeEvent {
    Promise(PromiseEvent),
    Sale(SaleEvent),
    Idea(IdeaEvent),
}

/// Outcome of [`work_axe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkAxeResult {
    pub worked: i64,
    pub made: Option<MadeEvent>,
    pub broke: Option<BrokeEvent>,
    pub dismantled: Option<DismantledEvent>,
    pub learnt: Option<LearntEvent>,
}

/// Outcome of [`cut_at`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutResult {
    pub cut: Option<CutEvent>,
    pub worn: Option<WornEvent>,
}

/// Outcome of [`attempt_of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptDraw {
    pub needed: i64,
    pub draw: i32,
    pub break_at: i64,
}

/// Per-person state read and mutated by axe crafting, tree cutting, and axe trade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxeActor {
    pub id: usize,
    pub alive: bool,
    pub position: PointCm,
    pub hearth: PointCm,
    pub group_id: Option<usize>,
    pub hut_id: Option<usize>,
    pub parent_huts: Vec<(Option<usize>, PointCm)>,
    pub nature: PersonNature,
    pub known: u32,
    pub ideas: u32,
    pub experience: Vec<i64>,
    pub proficiency: Vec<i32>,
    pub stone: i32,
    pub wood: Kg,
    pub log: i32,
    pub chop_remainder: i64,
    pub axe: Option<Axe>,
    pub spare_axe: Option<Axe>,
    pub making: Option<AxeMaking>,
    pub promised: bool,
    pub heard_ask: Option<HeardAsk>,
    pub energy_kcal: Kcal,
    pub carried: Vec<FoodLot>,
    pub known_places: Vec<i64>,
    pub place_stock: Vec<i32>,
    pub place_logs: Vec<i32>,
    pub seconds_today_make: i64,
    pub seconds_worked_make: i64,
    pub craft_today: Vec<i64>,
    pub axe_totals: AxeTotals,
}

/// Stand wood, log stock, and felling timestamps updated by [`cut_at`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandState {
    pub log_stock: Vec<i32>,
    pub wood_stock: Vec<i32>,
    pub felled_minute: Vec<Option<Minute>>,
    pub log_regrowth: BTreeMap<usize, Vec<Minute>>,
}

/// Seconds of work to make an axe by `technique` at `proficiency`, rounded up.
#[inline]
pub fn make_seconds(config: &ValleyConfig, technique: usize, proficiency: i32) -> i64 {
    let num =
        i128::from(SECONDS_PER_HOUR) * i128::from(config.axe_techniques[technique].hours) * 100;
    let den = i128::from(proficiency.max(1));
    ((num + den - 1).div_euclid(den)) as i64
}

/// Extra energy cost (kcal) above resting to make an axe by `technique` at `proficiency`, rounded up.
#[inline]
pub fn ask_of(config: &ValleyConfig, technique: usize, proficiency: i32) -> i64 {
    let num = i128::from(make_seconds(config, technique, proficiency))
        * (i128::from(config.make_kcal_per_hour.0) - i128::from(config.rest_kcal_per_hour.0));
    let den = i128::from(SECONDS_PER_HOUR);
    ((num + den - 1).div_euclid(den)) as i64
}

/// Expected axe quality at `proficiency`: three quarters, floored, at least `1`.
#[inline]
pub const fn expected_quality(proficiency: i32) -> i32 {
    let q = (3 * proficiency).div_euclid(4);
    if q > 1 { q } else { 1 }
}

/// Number of logs an axe of `technique` and `quality` cuts before wearing out, at least `1`.
#[inline]
pub fn axe_life(config: &ValleyConfig, technique: usize, quality: i32) -> i32 {
    let logs = ((i128::from(config.axe_techniques[technique].logs) * i128::from(quality))
        .div_euclid(100)) as i32;
    logs.max(1)
}

/// Expected logs cut by an axe made by `technique` at `proficiency`.
#[inline]
pub fn expected_logs(config: &ValleyConfig, technique: usize, proficiency: i32) -> i32 {
    axe_life(config, technique, expected_quality(proficiency))
}

/// Known technique minimizing expected work per log `(make_seconds + stone_seconds) / (success * expected_logs)`.
/// Ties go to the earlier technique index.
pub fn best_technique(
    config: &ValleyConfig,
    known: u32,
    proficiency: &[i32],
    stone_seconds: i64,
) -> usize {
    let mut best = 0usize;
    let mut best_seconds = 0i128;
    let mut best_logs = 0i128;
    for (t, &prof) in proficiency
        .iter()
        .enumerate()
        .take(config.axe_techniques.len())
    {
        if !knows(known, t) {
            continue;
        }
        let seconds = i128::from(make_seconds(config, t, prof)) + i128::from(stone_seconds);
        let logs =
            i128::from(success_of(config, prof)) * i128::from(expected_logs(config, t, prof));
        if logs > 0 && (best_logs == 0 || seconds * best_logs < best_seconds * logs) {
            best = t;
            best_seconds = seconds;
            best_logs = logs;
        }
    }
    best
}

/// What a person asks for an axe of `technique` at their personal energy rate and proficiency.
#[inline]
pub fn ask_for(
    config: &ValleyConfig,
    nature: &PersonNature,
    proficiency: &[i32],
    technique: usize,
) -> i64 {
    let personal = person_config(config, nature);
    ask_of(&personal, technique, proficiency[technique])
}

/// Maker's ask and expected logs for their current best known technique.
pub fn offer_of(config: &ValleyConfig, actor: &AxeActor) -> (i64, i32) {
    let technique = best_technique(config, actor.known, &actor.proficiency, 0);
    (
        ask_for(config, &actor.nature, &actor.proficiency, technique),
        expected_logs(config, technique, actor.proficiency[technique]),
    )
}

/// What an axe cutting `logs` logs is worth to `actor` at their own making cost per log.
pub fn worth_to(config: &ValleyConfig, actor: &AxeActor, logs: i32) -> i64 {
    let technique = best_technique(config, actor.known, &actor.proficiency, 0);
    let ask = i128::from(ask_for(
        config,
        &actor.nature,
        &actor.proficiency,
        technique,
    ));
    let expected = i128::from(expected_logs(
        config,
        technique,
        actor.proficiency[technique],
    ));
    ((ask * i128::from(logs)).div_euclid(expected)) as i64
}

/// Chop progress required to cut one log, in seconds times axe quality.
#[inline]
pub const fn log_cut(config: &ValleyConfig) -> i64 {
    6_000 * config.log_chop_minutes.0
}

/// Whether a member wants logs and holds no axe, spare axe, or axe in progress.
#[inline]
pub fn needs_axe(config: &ValleyConfig, huts: &[Hut], actor: &AxeActor) -> bool {
    wants_logs(
        config,
        huts,
        actor.group_id,
        actor.hut_id,
        actor.hearth,
        &actor.parent_huts,
    ) && actor.axe.is_none()
        && actor.spare_axe.is_none()
        && actor.making.is_none()
}

/// Remembered ask still within `terms_memory_hours` and strictly worth more than its price.
pub fn usable_ask(config: &ValleyConfig, actor: &AxeActor, minute: Minute) -> Option<HeardAsk> {
    let heard = actor.heard_ask?;
    if !config.axe_trade || minute.0 - heard.minute.0 > 60 * i64::from(config.terms_memory_hours) {
        return None;
    }
    (worth_to(config, actor, heard.logs) > heard.price).then_some(heard)
}

/// Sale price between ask and buyer's worth: midpoint rounded down.
#[inline]
pub const fn sale_price(ask: i64, worth: i64) -> i64 {
    (ask + worth).div_euclid(2)
}

/// Borrowed projection for zero-allocation `plan_hut_ref` inside `local_view_of`.
pub struct AxeActorRef<'a> {
    pub position: PointCm,
    pub hearth: PointCm,
    pub group_id: Option<usize>,
    pub hut_id: Option<usize>,
    pub parent_huts: &'a [(Option<usize>, PointCm)],
    pub nature: &'a PersonNature,
    pub known: u32,
    pub proficiency: &'a [i32],
    pub stone: i32,
    pub wood: Kg,
    pub axe: Option<Axe>,
    pub making: Option<AxeMaking>,
    pub promised: bool,
    pub heard_ask: Option<HeardAsk>,
    pub carried: &'a [FoodLot],
    pub known_places: &'a [i64],
    pub place_stock: &'a [i32],
    pub place_logs: &'a [i32],
}

/// Rules 7 to 10 for choosing hut/axe work using borrowed slices (zero heap cloning).
#[allow(clippy::too_many_arguments)]
pub fn plan_hut_ref(
    config: &ValleyConfig,
    places: &PlaceTable,
    wood_stand_ids: Option<&[u32]>,
    outcrop_ids: Option<&[u32]>,
    huts: &[Hut],
    actor: &AxeActorRef<'_>,
    minute: Minute,
    walk_speed_cm_s: i32,
) -> Option<HutPlan> {
    let need_logs = wants_logs(
        config,
        huts,
        actor.group_id,
        actor.hut_id,
        actor.hearth,
        actor.parent_huts,
    );
    if let Some(making) = actor.making {
        return if !making.practice || (need_logs && actor.axe.is_none()) {
            Some(HutPlan::Make)
        } else {
            None
        };
    }

    let speed_per_min = i128::from((walk_speed_cm_s * 60).max(1));
    let remaining_min = i128::from(config.dusk_hour) * 60
        - i128::from(actor.nature.dusk_margin_minutes.0)
        - i128::from(minute_of_day(minute));

    let eval_id = |id: usize,
                   target_kind: PlaceKind,
                   fallen: bool,
                   best: &mut Option<usize>,
                   best_dist: &mut i32| {
        if actor.known_places[id] < 0 || places.kind[id] != target_kind {
            return;
        }
        let remembered = if target_kind == PlaceKind::WoodStand {
            actor.place_logs[id]
        } else {
            actor.place_stock[id]
        };
        let amount = if remembered < 0 {
            if target_kind == PlaceKind::WoodStand {
                config.stand_logs
            } else {
                config.outcrop_stones
            }
        } else {
            remembered
        };
        if amount <= 0
            || (target_kind == PlaceKind::WoodStand && (amount < config.stand_logs) != fallen)
        {
            return;
        }
        let point = PointCm::new(
            crate::units::Cm(places.x[id]),
            crate::units::Cm(places.y[id]),
        );
        let cm = distance(actor.position, point).0;
        if cm >= *best_dist {
            return;
        }
        let total_cm = i128::from(cm) + i128::from(distance(point, actor.hearth).0);
        if total_cm > (remaining_min - 1) * speed_per_min {
            return;
        }
        *best = Some(id);
        *best_dist = cm;
    };

    let nearest = |target_kind: PlaceKind, fallen: bool| -> Option<usize> {
        let mut best: Option<usize> = None;
        let mut best_dist = i32::MAX;
        let subset = if target_kind == PlaceKind::WoodStand {
            wood_stand_ids
        } else {
            outcrop_ids
        };
        if let Some(ids) = subset {
            for &id in ids {
                eval_id(id as usize, target_kind, fallen, &mut best, &mut best_dist);
            }
        } else {
            for id in 0..places.count {
                eval_id(id, target_kind, fallen, &mut best, &mut best_dist);
            }
        }
        best
    };

    if need_logs && actor.axe.is_some() {
        let stand =
            nearest(PlaceKind::WoodStand, true).or_else(|| nearest(PlaceKind::WoodStand, false));
        if let Some(tree_id) = stand {
            return Some(HutPlan::Cut { tree_id });
        }
    }

    let lacks_axe = need_logs && actor.axe.is_none();
    if lacks_axe
        && let Some(heard) = actor.heard_ask
        && config.axe_trade
        && minute.0 - heard.minute.0 <= 60 * i64::from(config.terms_memory_hours)
    {
        let technique = best_technique(config, actor.known, actor.proficiency, 0);
        let ask = i128::from(ask_for(config, actor.nature, actor.proficiency, technique));
        let expected = i128::from(expected_logs(
            config,
            technique,
            actor.proficiency[technique],
        ));
        let worth = ((ask * i128::from(heard.logs)).div_euclid(expected)) as i64;
        if worth > heard.price {
            if !heard.ready {
                return Some(HutPlan::AwaitAxe);
            }
            let price = sale_price(heard.price, worth);
            return Some(if carried_kcal(actor.carried) < price {
                HutPlan::BuyFood
            } else {
                HutPlan::AwaitSale
            });
        }
    }

    if !lacks_axe && !actor.promised {
        return None;
    }
    if actor.stone < 1 {
        return nearest(PlaceKind::StoneOutcrop, false).map(|stone_id| HutPlan::Stone { stone_id });
    }
    (actor.wood.0 >= config.axe_wood.0).then_some(HutPlan::Make)
}

/// Rules 7 to 10 for choosing hut/axe work for a member with no higher-priority need.
pub fn plan_hut(
    config: &ValleyConfig,
    places: &PlaceTable,
    huts: &[Hut],
    actor: &AxeActor,
    minute: Minute,
    walk_speed_cm_s: i32,
) -> Option<HutPlan> {
    plan_hut_ref(
        config,
        places,
        None,
        None,
        huts,
        &AxeActorRef {
            position: actor.position,
            hearth: actor.hearth,
            group_id: actor.group_id,
            hut_id: actor.hut_id,
            parent_huts: &actor.parent_huts,
            nature: &actor.nature,
            known: actor.known,
            proficiency: &actor.proficiency,
            stone: actor.stone,
            wood: actor.wood,
            axe: actor.axe,
            making: actor.making,
            promised: actor.promised,
            heard_ask: actor.heard_ask,
            carried: &actor.carried,
            known_places: &actor.known_places,
            place_stock: &actor.place_stock,
            place_logs: &actor.place_logs,
        },
        minute,
        walk_speed_cm_s,
    )
}

/// Round-trip walking seconds to fetch a stone from the nearest known non-empty outcrop.
pub fn stone_fetch_seconds(config: &ValleyConfig, places: &PlaceTable, actor: &AxeActor) -> i64 {
    if actor.stone > 1 {
        return 0;
    }
    let mut best: Option<i32> = None;
    for id in 0..places.count {
        if actor.known_places[id] < 0
            || places.kind[id] != PlaceKind::StoneOutcrop
            || actor.place_stock[id] == 0
        {
            continue;
        }
        let d = distance(
            actor.hearth,
            PointCm::new(
                crate::units::Cm(places.x[id]),
                crate::units::Cm(places.y[id]),
            ),
        )
        .0;
        best = Some(match best {
            Some(prev) if prev <= d => prev,
            _ => d,
        });
    }
    match best {
        None => 0,
        Some(dist) => {
            let speed = i128::from(actor.nature.walk_cm_per_second.0.max(1));
            let _ = config;
            ((2 * i128::from(dist) + speed - 1).div_euclid(speed)) as i64
        }
    }
}

/// Technique to practice: first untried idea, otherwise the best known technique including stone walk.
pub fn practice_technique(config: &ValleyConfig, places: &PlaceTable, actor: &AxeActor) -> usize {
    for t in 0..config.axe_techniques.len() {
        if has_idea(actor.ideas, t) && !knows(actor.known, t) {
            return t;
        }
    }
    best_technique(
        config,
        actor.known,
        &actor.proficiency,
        stone_fetch_seconds(config, places, actor),
    )
}

/// Draws success or break second for an axe attempt from the `Attempt` stream.
pub fn attempt_of(
    config: &ValleyConfig,
    forager_id: usize,
    technique: usize,
    proficiency: i32,
    minute: Minute,
) -> AttemptDraw {
    let needed = make_seconds(config, technique, proficiency);
    let seed = derive_stream_seed(
        config.seed,
        StreamKind::Attempt {
            minute,
            forager_id: forager_id as u32,
        },
    );
    let (draw, next) = random_int(seed, 1_000);
    if (draw as i32) < success_of(config, proficiency) {
        AttemptDraw {
            needed,
            draw: draw as i32,
            break_at: -1,
        }
    } else {
        let (break_off, _) = random_int(next, needed as u32);
        AttemptDraw {
            needed,
            draw: draw as i32,
            break_at: 1 + i64::from(break_off),
        }
    }
}

/// Combined world and daily counters updated by axe crafting, breaking, felling, and trade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AxeBook {
    pub world: AxeWorldTotals,
    pub day: AxeDayTotals,
}

/// Begins an axe at the hearth, committing one stone and `axe_wood` and drawing its attempt outcome.
pub fn begin_axe(
    config: &ValleyConfig,
    places: &PlaceTable,
    huts: &[Hut],
    book: &mut AxeBook,
    actor: &mut AxeActor,
    minute: Minute,
    practice: bool,
) {
    let technique = if practice {
        practice_technique(config, places, actor)
    } else {
        best_technique(
            config,
            actor.known,
            &actor.proficiency,
            stone_fetch_seconds(config, places, actor),
        )
    };
    let proficiency = actor.proficiency[technique];
    actor.stone -= 1;
    actor.wood = Kg(actor.wood.0 - config.axe_wood.0);
    book.world.stones_worked += 1;
    book.world.axe_wood += i64::from(config.axe_wood.0);
    book.day.attempts_by_technique[technique] += 1;
    let attempt = attempt_of(config, actor.id, technique, proficiency, minute);
    let need_own = wants_logs(
        config,
        huts,
        actor.group_id,
        actor.hut_id,
        actor.hearth,
        &actor.parent_huts,
    ) && actor.axe.is_none();
    actor.making = Some(AxeMaking {
        technique,
        worked: 0,
        needed: attempt.needed,
        for_sale: !practice && !need_own,
        began_minute: minute,
        proficiency,
        draw: attempt.draw,
        break_at: attempt.break_at,
        practice,
    });
}

/// Applies up to `seconds` of work on `actor.making`, handling breaks, dismantling, first-learn, and quality draw.
pub fn work_axe(
    config: &ValleyConfig,
    book: &mut AxeBook,
    actor: &mut AxeActor,
    seconds: i64,
    minute: Minute,
) -> WorkAxeResult {
    let making = actor
        .making
        .expect("work_axe requires an active axe making");
    let end = if making.break_at >= 0 {
        making.break_at
    } else {
        making.needed
    };
    let worked = seconds.min(end - making.worked);
    let technique = making.technique;
    actor.seconds_today_make += worked;
    actor.seconds_worked_make += worked;
    actor.craft_today[technique] += worked;

    if making.worked + worked < end {
        actor.making = Some(AxeMaking {
            worked: making.worked + worked,
            ..making
        });
        return WorkAxeResult {
            worked,
            made: None,
            broke: None,
            dismantled: None,
            learnt: None,
        };
    }

    actor.making = None;
    if making.break_at >= 0 {
        actor.wood = Kg(actor.wood.0 + config.axe_wood.0);
        book.world.axe_wood -= i64::from(config.axe_wood.0);
        book.day.breaks_by_technique[technique] += 1;
        return WorkAxeResult {
            worked,
            made: None,
            broke: Some(BrokeEvent {
                minute,
                forager_id: actor.id,
                technique,
                worked: end,
                practice: making.practice,
                began_minute: making.began_minute,
                proficiency: making.proficiency,
                draw: making.draw,
            }),
            dismantled: None,
            learnt: None,
        };
    }

    let first = !knows(actor.known, technique);
    if first {
        actor.known |= 1u32 << technique;
    }
    let learnt = first.then_some(LearntEvent {
        minute,
        forager_id: actor.id,
        technique,
    });

    if making.practice && actor.axe.is_some() && actor.spare_axe.is_some() {
        actor.stone += 1;
        actor.wood = Kg(actor.wood.0 + config.axe_wood.0);
        book.world.stones_worked -= 1;
        book.world.axe_wood -= i64::from(config.axe_wood.0);
        return WorkAxeResult {
            worked,
            made: None,
            broke: None,
            dismantled: Some(DismantledEvent {
                minute,
                forager_id: actor.id,
                technique,
                began_minute: making.began_minute,
                proficiency: making.proficiency,
                draw: making.draw,
            }),
            learnt,
        };
    }

    let proficiency = actor.proficiency[technique];
    let low = proficiency.div_euclid(2);
    let seed = derive_stream_seed(
        config.seed,
        StreamKind::Axe {
            minute: Minute(actor.axe_totals.made_own + actor.axe_totals.made_for_sale),
            forager_id: actor.id as u32,
        },
    );
    let (draw, _) = random_int(seed, (proficiency - low + 1) as u32);
    let quality = 1.max(low + draw as i32);
    let axe = Axe {
        id: book.world.axes_made,
        technique,
        quality,
        logs_left: axe_life(config, technique, quality),
        maker_id: actor.id,
        made_minute: minute,
    };
    book.world.axes_made += 1;
    let for_sale = if making.practice {
        actor.axe.is_some()
    } else {
        making.for_sale
    };
    if for_sale {
        actor.spare_axe = Some(axe);
        actor.promised = false;
        actor.axe_totals.made_for_sale += 1;
    } else {
        actor.axe = Some(axe);
        actor.axe_totals.made_own += 1;
    }
    WorkAxeResult {
        worked,
        made: Some(MadeEvent {
            minute,
            forager_id: actor.id,
            axe,
            proficiency,
            for_sale,
            began_minute: making.began_minute,
            began_proficiency: making.proficiency,
            draw: making.draw,
            practice: making.practice,
        }),
        broke: None,
        dismantled: None,
        learnt,
    }
}

/// Applies `seconds` of chopping at `tree_id`, felling standing trees, dropping crown wood, and wearing the axe.
pub fn cut_at(
    config: &ValleyConfig,
    stands: &mut StandState,
    world_totals: &mut AxeWorldTotals,
    actor: &mut AxeActor,
    tree_id: usize,
    seconds: i64,
    minute: Minute,
) -> CutResult {
    let Some(axe) = actor.axe else {
        return CutResult {
            cut: None,
            worn: None,
        };
    };
    if stands.log_stock[tree_id] <= 0 {
        return CutResult {
            cut: None,
            worn: None,
        };
    }
    actor.chop_remainder += seconds * i64::from(axe.quality);
    let cut_needed = log_cut(config);
    if actor.chop_remainder < cut_needed {
        return CutResult {
            cut: None,
            worn: None,
        };
    }
    actor.chop_remainder -= cut_needed;
    let felled = stands.log_stock[tree_id] % config.logs_per_tree == 0;
    if felled {
        stands.felled_minute[tree_id] = Some(minute);
        stands.wood_stock[tree_id] += config.fell_wood.0;
        world_totals.fellen_wood += i64::from(config.fell_wood.0);
    }
    stands.log_stock[tree_id] -= 1;
    if stands.log_stock[tree_id] % config.logs_per_tree == 0 {
        let felled_at = stands.felled_minute[tree_id].expect("felled timestamp set");
        stands
            .log_regrowth
            .entry(tree_id)
            .or_default()
            .push(felled_at);
        stands.felled_minute[tree_id] = None;
    }
    actor.log = 1;
    world_totals.logs_cut += 1;
    actor.axe_totals.logs_cut += 1;
    let used = Axe {
        logs_left: axe.logs_left - 1,
        ..axe
    };
    let cut = Some(CutEvent {
        minute,
        forager_id: actor.id,
        tree_id,
        axe_id: axe.id,
        quality: axe.quality,
        axe_logs_left: used.logs_left,
        tree_logs_after: stands.log_stock[tree_id],
        felled,
    });
    let worn = if used.logs_left > 0 {
        actor.axe = Some(used);
        None
    } else {
        actor.axe = None;
        actor.chop_remainder = 0;
        world_totals.axes_worn_out += 1;
        actor.axe_totals.worn_out += 1;
        Some(WornEvent {
            minute,
            forager_id: actor.id,
            axe_id: axe.id,
            maker_id: axe.maker_id,
        })
    };
    CutResult { cut, worn }
}

const fn better_ask(a: HeardAsk, b: HeardAsk) -> bool {
    if a.ready != b.ready {
        a.ready
    } else if a.price != b.price {
        a.price < b.price
    } else {
        a.logs > b.logs
    }
}

fn hear_ask(actor: &mut AxeActor, ask: HeardAsk) {
    let replace = match actor.heard_ask {
        None => true,
        Some(old) => {
            old.seller_id == ask.seller_id
                || ask.minute.0 - old.minute.0 > 60
                || better_ask(ask, old)
        }
    };
    if replace {
        actor.heard_ask = Some(ask);
    }
}

fn try_sale(
    config: &ValleyConfig,
    world_totals: &mut AxeWorldTotals,
    actors: &mut [AxeActor],
    seller_idx: usize,
    buyer_idx: usize,
    minute: Minute,
) -> Vec<AxeExchangeEvent> {
    let axe = actors[seller_idx]
        .spare_axe
        .expect("try_sale requires seller spare axe");
    let ask = ask_for(
        config,
        &actors[seller_idx].nature,
        &actors[seller_idx].proficiency,
        axe.technique,
    );
    let worth = worth_to(config, &actors[buyer_idx], axe.logs_left);
    if worth <= ask {
        return Vec::new();
    }
    let price = sale_price(ask, worth);
    let seller_room = room_kcal(
        actors[seller_idx].nature.reserve_max_kcal,
        actors[seller_idx].energy_kcal,
        &actors[seller_idx].carried,
    );
    if carried_kcal(&actors[buyer_idx].carried) < price || seller_room < price {
        return Vec::new();
    }

    let moved = take_oldest(&actors[buyer_idx].carried, price);
    actors[buyer_idx].carried = moved.rest;
    actors[seller_idx].carried = add_lots(&actors[seller_idx].carried, &moved.taken);
    actors[buyer_idx].axe = Some(axe);
    actors[buyer_idx].heard_ask = None;
    let seller_id = actors[seller_idx].id;
    let buyer_id = actors[buyer_idx].id;

    let mut events = vec![AxeExchangeEvent::Sale(SaleEvent {
        minute,
        seller_id,
        buyer_id,
        axe,
        price,
        ask,
        worth,
    })];
    if !has_idea(actors[buyer_idx].ideas, axe.technique) {
        let buyer = &mut actors[buyer_idx];
        gain_idea(
            config,
            &mut buyer.ideas,
            &buyer.experience,
            &mut buyer.proficiency,
            axe.technique,
        );
        events.push(AxeExchangeEvent::Idea(IdeaEvent {
            minute,
            forager_id: buyer_id,
            technique: axe.technique,
            how: IdeaSource::FromAnAxe,
            from_id: Some(axe.maker_id),
            seconds: 0,
            chance: 0,
            draw: 0,
        }));
    }
    actors[seller_idx].spare_axe = None;
    actors[seller_idx].axe_totals.sold += 1;
    actors[seller_idx].axe_totals.kcal_received += price;
    actors[buyer_idx].axe_totals.bought += 1;
    actors[buyer_idx].axe_totals.kcal_paid += price;
    world_totals.axe_sales += 1;
    world_totals.axe_sales_kcal += price;
    events
}

/// Runs axe announcements, promises, and sales for `actors[trader_idx]` with same-group members
/// standing within talking distance.
pub fn exchange_axes(
    config: &ValleyConfig,
    huts: &[Hut],
    world_totals: &mut AxeWorldTotals,
    actors: &mut [AxeActor],
    trader_idx: usize,
    minute: Minute,
) -> Vec<AxeExchangeEvent> {
    if !config.axe_trade || actors[trader_idx].group_id.is_none() {
        return Vec::new();
    }
    let mut events = Vec::new();
    let trader_id = actors[trader_idx].id;
    let trader_group = actors[trader_idx].group_id;
    let trader_pos = actors[trader_idx].position;
    let near: Vec<usize> = (0..actors.len())
        .filter(|&idx| {
            let other = &actors[idx];
            other.alive
                && other.id != trader_id
                && may_trade(other.group_id, trader_group)
                && within_talk(config, other.position, trader_pos)
        })
        .collect();

    if let Some(heard) = actors[trader_idx].heard_ask
        && let Some(&seller_idx) = near.iter().find(|&&idx| actors[idx].id == heard.seller_id)
        && actors[seller_idx].spare_axe.is_none()
        && !actors[seller_idx].promised
    {
        actors[trader_idx].heard_ask = None;
    }

    if let Some(spare) = actors[trader_idx].spare_axe {
        let ask = ask_for(
            config,
            &actors[trader_idx].nature,
            &actors[trader_idx].proficiency,
            spare.technique,
        );
        let logs = spare.logs_left;
        let announced = HeardAsk {
            seller_id: trader_id,
            price: ask,
            logs,
            ready: true,
            minute,
        };
        for &other_idx in &near {
            hear_ask(&mut actors[other_idx], announced);
        }
        for &other_idx in &near {
            if !needs_axe(config, huts, &actors[other_idx]) {
                continue;
            }
            let sale = try_sale(config, world_totals, actors, trader_idx, other_idx, minute);
            if !sale.is_empty() {
                events.extend(sale);
                break;
            }
        }
    } else if actors[trader_idx].promised {
        let (ask, logs) = offer_of(config, &actors[trader_idx]);
        let announced = HeardAsk {
            seller_id: trader_id,
            price: ask,
            logs,
            ready: false,
            minute,
        };
        for &other_idx in &near {
            hear_ask(&mut actors[other_idx], announced);
        }
    }

    if !needs_axe(config, huts, &actors[trader_idx]) {
        return events;
    }

    if !near
        .iter()
        .any(|&idx| actors[idx].spare_axe.is_some() || actors[idx].promised)
    {
        let mut makers: Vec<(usize, i64, i32)> = near
            .iter()
            .copied()
            .filter(|&idx| {
                let other = &actors[idx];
                !wants_logs(
                    config,
                    huts,
                    other.group_id,
                    other.hut_id,
                    other.hearth,
                    &other.parent_huts,
                ) && other.making.is_none()
                    && !other.promised
                    && other.spare_axe.is_none()
            })
            .map(|idx| {
                let (ask, logs) = offer_of(config, &actors[idx]);
                (idx, ask, logs)
            })
            .filter(|&(_, ask, logs)| worth_to(config, &actors[trader_idx], logs) > ask)
            .collect();
        makers.sort_by(|&(idx_a, ask_a, _), &(idx_b, ask_b, _)| {
            ask_a
                .cmp(&ask_b)
                .then_with(|| actors[idx_a].id.cmp(&actors[idx_b].id))
        });
        if let Some(&(promiser_idx, ask, logs)) = makers.first() {
            let promiser_id = actors[promiser_idx].id;
            actors[promiser_idx].promised = true;
            hear_ask(
                &mut actors[trader_idx],
                HeardAsk {
                    seller_id: promiser_id,
                    price: ask,
                    logs,
                    ready: false,
                    minute,
                },
            );
            events.push(AxeExchangeEvent::Promise(PromiseEvent {
                minute,
                promiser_id,
                asker_id: trader_id,
                ask,
                logs,
            }));
        }
    }

    for &other_idx in &near {
        let Some(spare) = actors[other_idx].spare_axe else {
            continue;
        };
        let ask = ask_for(
            config,
            &actors[other_idx].nature,
            &actors[other_idx].proficiency,
            spare.technique,
        );
        let seller_id = actors[other_idx].id;
        hear_ask(
            &mut actors[trader_idx],
            HeardAsk {
                seller_id,
                price: ask,
                logs: spare.logs_left,
                ready: true,
                minute,
            },
        );
        let sale = try_sale(config, world_totals, actors, other_idx, trader_idx, minute);
        if !sale.is_empty() {
            events.extend(sale);
            break;
        }
    }

    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::food::FoodKind;
    use crate::nature::{BodyDraw, Personality, Sex, derive_nature};
    use crate::places::build_places;
    use crate::units::Cm;

    fn actor(id: usize, cfg: &ValleyConfig, known: u32, prof: [i32; 3]) -> AxeActor {
        let nature = derive_nature(
            cfg,
            &BodyDraw {
                sex: Sex::Male,
                adult_height_cm: Cm(165),
                adult_weight_kg: cfg.reference_body_kg,
                adult_grip_kg: cfg.reference_grip_kg,
                traits: Personality::default(),
                age_milli: 18_000,
                pregnant: false,
            },
        );
        let pos = PointCm::new(Cm(40_000), Cm(40_000));
        AxeActor {
            id,
            alive: true,
            position: pos,
            hearth: pos,
            group_id: Some(0),
            hut_id: None,
            parent_huts: Vec::new(),
            nature,
            known,
            ideas: known,
            experience: vec![0; 5],
            proficiency: prof.to_vec(),
            stone: 0,
            wood: Kg(24),
            log: 0,
            chop_remainder: 0,
            axe: None,
            spare_axe: None,
            making: None,
            promised: false,
            heard_ask: None,
            energy_kcal: Kcal(60_000),
            carried: Vec::new(),
            known_places: vec![0; 2],
            place_stock: vec![60; 2],
            place_logs: vec![36; 2],
            seconds_today_make: 0,
            seconds_worked_make: 0,
            craft_today: vec![0; 3],
            axe_totals: AxeTotals::default(),
        }
    }

    fn whole_hut(id: usize, builder: usize, pos: PointCm, cfg: &ValleyConfig) -> Hut {
        Hut {
            id,
            builder_id: builder,
            position: pos,
            logs: cfg.hut_logs,
            begun_minute: Minute::ZERO,
            abandoned_minute: None,
        }
    }

    #[test]
    fn make_seconds_ask_life_and_best_technique_match_life11() {
        let c = ValleyConfig::flat_land();
        assert_eq!(make_seconds(&c, 2, 100), 180_000);
        assert_eq!(make_seconds(&c, 2, 50), 360_000);
        assert_eq!(make_seconds(&c, 0, 100), 3_600);
        assert_eq!(ask_of(&c, 2, 50), 6_000);
        assert_eq!(ask_of(&c, 2, 100), 3_000);
        assert_eq!(ask_of(&c, 1, 100), 120);
        assert_eq!(expected_logs(&c, 2, 50), 74);
        assert_eq!(axe_life(&c, 2, 45), 90);
        assert_eq!(axe_life(&c, 2, 1), 2);
        assert_eq!(axe_life(&c, 0, 1), 1);
        assert_eq!(axe_life(&c, 1, 100), 30);

        assert_eq!(best_technique(&c, 7, &[100, 100, 100], 0), 1);
        assert_eq!(best_technique(&c, 7, &[100, 100, 100], 720_000), 2);
        assert_eq!(best_technique(&c, 1, &[100, 100, 100], 720_000), 0);

        // With failure risk, surer flaked beats tranchet; with low attempt_half_percent, tranchet wins.
        assert_eq!(best_technique(&c, 3, &[70, 60, 0], 0), 0);
        let mut easy = c.clone();
        easy.attempt_half_percent = 1;
        assert_eq!(best_technique(&easy, 3, &[70, 60, 0], 0), 1);
    }

    #[test]
    fn begin_work_break_dismantle_and_learn_preserve_resources() {
        let c = ValleyConfig::flat_land();
        let places = build_places(&c, [&[], &[], &[], &[]]);
        let huts = [];
        let mut book = AxeBook::default();
        let mut p = actor(0, &c, 1, [100, 50, 0]);
        p.ideas = 3; // has idea of tranchet (1), does not know it yet
        p.stone = 1;

        begin_axe(&c, &places, &huts, &mut book, &mut p, Minute(600), true);
        let making = p.making.expect("making");
        assert_eq!(making.technique, 1);
        assert!(making.practice);
        assert_eq!(p.stone, 0);
        assert_eq!(p.wood, Kg(23));
        assert_eq!(
            attempt_of(&c, 0, 1, making.proficiency, Minute(600)).draw,
            making.draw
        );

        // Force break at 100 s -> stone lost, wood returned, seconds recorded.
        p.making = Some(AxeMaking {
            break_at: 100,
            ..making
        });
        let broke = work_axe(&c, &mut book, &mut p, 500, Minute(700));
        assert_eq!(broke.worked, 100);
        assert!(broke.broke.is_some());
        assert_eq!(p.wood, Kg(24));
        assert_eq!(p.craft_today[1], 100);
        assert_eq!(book.world.axe_wood, 0);

        // Complete practice axe with both hands full -> dismantled, stone/wood returned, learnt!
        p.stone = 1;
        let held = Axe {
            id: 90,
            technique: 0,
            quality: 60,
            logs_left: 10,
            maker_id: 0,
            made_minute: Minute::ZERO,
        };
        p.axe = Some(held);
        p.spare_axe = Some(Axe { id: 91, ..held });
        let before = book.world;
        begin_axe(&c, &places, &huts, &mut book, &mut p, Minute(800), true);
        let m2 = p.making.unwrap();
        p.making = Some(AxeMaking { break_at: -1, ..m2 });
        let res = work_axe(&c, &mut book, &mut p, m2.needed, Minute(900));
        assert!(res.made.is_none());
        assert!(res.dismantled.is_some());
        assert_eq!(res.learnt.unwrap().technique, 1);
        assert_eq!(p.known, 3);
        assert_eq!(p.stone, 1);
        assert_eq!(p.wood, Kg(24));
        assert_eq!(book.world.stones_worked, before.stones_worked);
        assert_eq!(book.world.axe_wood, before.axe_wood);
    }

    #[test]
    fn cuts_logs_fells_whole_trees_records_regrowth_and_wears_out_axe() {
        let c = ValleyConfig::flat_land();
        let mut stands = StandState {
            log_stock: vec![36],
            wood_stock: vec![300],
            felled_minute: vec![None],
            log_regrowth: BTreeMap::new(),
        };
        let mut totals = AxeWorldTotals::default();
        let mut p = actor(0, &c, 1, [100, 0, 0]);
        p.axe = Some(Axe {
            id: 0,
            technique: 0,
            quality: 100,
            logs_left: 2,
            maker_id: 0,
            made_minute: Minute::ZERO,
        });

        let c1 = cut_at(&c, &mut stands, &mut totals, &mut p, 0, 1_800, Minute(600));
        assert!(c1.cut.unwrap().felled);
        assert_eq!(stands.log_stock[0], 35);
        assert_eq!(stands.wood_stock[0], 310);
        assert_eq!(p.axe.unwrap().logs_left, 1);

        p.log = 0;
        let c2 = cut_at(&c, &mut stands, &mut totals, &mut p, 0, 1_800, Minute(630));
        assert!(c2.worn.is_some());
        assert!(p.axe.is_none());
        assert_eq!(p.chop_remainder, 0);

        p.log = 0;
        p.axe = Some(Axe {
            id: 1,
            technique: 0,
            quality: 100,
            logs_left: 2,
            maker_id: 0,
            made_minute: Minute(630),
        });
        cut_at(&c, &mut stands, &mut totals, &mut p, 0, 1_800, Minute(660));
        p.log = 0;
        let c4 = cut_at(&c, &mut stands, &mut totals, &mut p, 0, 1_800, Minute(690));
        assert!(c4.cut.unwrap().felled);
        assert_eq!(stands.log_regrowth.get(&0), Some(&vec![Minute(600)]));
        assert_eq!(stands.felled_minute[0], Some(Minute(690)));
        assert_eq!(stands.log_stock[0], 32);
        assert_eq!(stands.wood_stock[0], 320);
    }

    #[test]
    fn sells_axe_at_midpoint_conserving_food_and_draws_cheapest_promise() {
        let c = ValleyConfig::flat_land();
        let mut totals = AxeWorldTotals::default();
        let mut seller = actor(0, &c, 4, [0, 0, 150]);
        let mut buyer = actor(1, &c, 2, [0, 60, 0]);
        seller.hut_id = Some(0);
        seller.spare_axe = Some(Axe {
            id: 0,
            technique: 2,
            quality: 100,
            logs_left: 200,
            maker_id: 0,
            made_minute: Minute::ZERO,
        });
        buyer.carried = vec![FoodLot::new(FoodKind::Nuts, Kcal(10_000), Minute::ZERO)];
        let huts = [whole_hut(0, 0, seller.hearth, &c)];
        let mut actors = [seller, buyer];
        let events = exchange_axes(&c, &huts, &mut totals, &mut actors, 1, Minute::ZERO);
        let sale = events.iter().find_map(|e| match e {
            AxeExchangeEvent::Sale(s) => Some(*s),
            _ => None,
        });
        let sale = sale.expect("sale");
        let expected_ask = ask_of(&person_config(&c, &actors[0].nature), 2, 150);
        let expected_worth = worth_to(&c, &actors[1], 200);
        assert_eq!(sale.price, (expected_ask + expected_worth) / 2);
        assert_eq!(
            carried_kcal(&actors[0].carried) + carried_kcal(&actors[1].carried),
            10_000
        );
        assert_eq!(actors[1].ideas, 6);
        assert_eq!(actors[1].known, 2);

        // Promise goes to cheapest mutually worthwhile maker.
        let b0 = actor(0, &c, 1, [50, 0, 0]);
        let mut m1 = actor(1, &c, 1, [100, 0, 0]);
        let mut m2 = actor(2, &c, 1, [150, 0, 0]);
        m1.hut_id = Some(0);
        m2.hut_id = Some(1);
        let huts2 = [
            whole_hut(0, 1, m1.hearth, &c),
            whole_hut(1, 2, m2.hearth, &c),
        ];
        let mut trio = [b0, m1, m2];
        let evs = exchange_axes(&c, &huts2, &mut totals, &mut trio, 0, Minute(600));
        assert!(matches!(
            evs.first(),
            Some(AxeExchangeEvent::Promise(p)) if p.promiser_id == 2 && p.asker_id == 0
        ));
        assert!(trio[2].promised);
    }
}
