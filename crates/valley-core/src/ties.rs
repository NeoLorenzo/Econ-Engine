//! Deterministic LRU social ties, daily fading remainders, gifts/refusals, and pairing
//! ported from `archive/ts-browser-life19:src/valley/ties.ts`.

use std::collections::BTreeMap;

use crate::body::{BodyRoute, energy_at, energy_at_map};
use crate::calendar::day_of;
use crate::config::ValleyConfig;
use crate::food::{
    EatenTotals, FoodLot, add_lots, carried_kcal, count_eaten, eat_carried, take_oldest,
};
use crate::growth::age_milli;
use crate::nature::Sex;
use crate::tasks::{TaskKind, TaskRecord};
use crate::trade::{night_wood, wood_matters};
use crate::units::{Kcal, Kg, MINUTES_PER_DAY, Minute, PerMille, PointCm};

/// Ordered map keyed by other person's ID (never `HashMap`, keeping iteration deterministic).
pub type TieMap = BTreeMap<usize, Tie>;

/// Tie record held by one person toward another: familiarity, credit, grievance, and fade remainders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tie {
    pub familiarity: i64,
    pub credit: i64,
    pub grievance: i64,
    pub familiarity_remainder: i64,
    pub credit_remainder: i64,
    pub grievance_remainder: i64,
    pub counted_minute: Option<Minute>,
    pub asked_day: Option<i64>,
}

/// Empty tie not yet held.
pub const NO_TIE: Tie = Tie {
    familiarity: 0,
    credit: 0,
    grievance: 0,
    familiarity_remainder: 0,
    credit_remainder: 0,
    grievance_remainder: 0,
    counted_minute: None,
    asked_day: None,
};

/// Goods that can be requested and gifted between acquaintances, kin, or partners.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GiftGood {
    Food,
    Wood,
}

/// Reason a gift request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefusalReason {
    Goodwill,
    Spare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TogetherEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub other_id: usize,
    pub minutes: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GiftEvent {
    pub minute: Minute,
    pub giver_id: usize,
    pub receiver_id: usize,
    pub good: GiftGood,
    pub amount: i64,
    pub giver_credit: i64,
    pub receiver_credit: i64,
    pub kin_per_mille: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefusalEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub asker_id: usize,
    pub good: GiftGood,
    pub reason: RefusalReason,
    pub grievance: i64,
    pub kin_per_mille: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TieEvent {
    Together(TogetherEvent),
    Gift(GiftEvent),
    Refusal(RefusalEvent),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairedEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub other_id: usize,
}

/// Outcome of [`ask`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AskResult {
    pub events: Vec<TieEvent>,
    pub ate_kcal: i64,
}

/// Per-day gift and refusal counters mutated by [`give`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TieDayTotals {
    pub refusals_made_by_id: Vec<i64>,
    pub refusals_met_by_id: Vec<i64>,
    pub gift_kcal_given_by_id: Vec<i64>,
    pub gift_kcal_received_by_id: Vec<i64>,
    pub gift_wood_given_by_id: Vec<i64>,
    pub gift_wood_received_by_id: Vec<i64>,
    pub pairings: i64,
    pub eaten: EatenTotals,
}

impl TieDayTotals {
    pub fn new(people_count: usize) -> Self {
        Self {
            refusals_made_by_id: vec![0; people_count],
            refusals_met_by_id: vec![0; people_count],
            gift_kcal_given_by_id: vec![0; people_count],
            gift_kcal_received_by_id: vec![0; people_count],
            gift_wood_given_by_id: vec![0; people_count],
            gift_wood_received_by_id: vec![0; people_count],
            pairings: 0,
            eaten: EatenTotals::default(),
        }
    }
}

/// Per-person state read and mutated by ties, asking, giving, fading, and pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TiePerson {
    pub id: usize,
    pub alive: bool,
    pub sex: Sex,
    pub birth_minute: Minute,
    pub partner_id: Option<usize>,
    pub position: PointCm,
    pub task: Option<TaskRecord>,
    pub energy_kcal: Kcal,
    pub hungry: bool,
    pub reserve_max_kcal: Kcal,
    pub satiation_kcal: Kcal,
    pub carried: Vec<FoodLot>,
    pub wood: Kg,
    pub wood_stock_target: Kg,
    pub forage_rate: i32,
    pub wood_rate: i32,
    pub give_goodwill_per_mille: PerMille,
    pub ties: TieMap,
}

#[inline]
pub fn tie_of(ties: &TieMap, other_id: usize) -> Tie {
    ties.get(&other_id).copied().unwrap_or(NO_TIE)
}

/// Inserts or updates a tie with `other_id`. When full, evicts the least familiar tie (lowest ID on ties).
pub fn put_tie(ties: &mut TieMap, cap: usize, other_id: usize, tie: Tie) {
    if !ties.contains_key(&other_id) && ties.len() >= cap {
        if cap == 0 {
            return;
        }
        let weakest = ties
            .iter()
            .min_by_key(|&(&id, held)| (held.familiarity, id))
            .map(|(&id, _)| id);
        if let Some(id) = weakest {
            ties.remove(&id);
        }
    }
    ties.insert(other_id, tie);
}

#[inline]
fn is_standing(task: Option<&TaskRecord>) -> bool {
    task.is_some_and(|t| t.kind != TaskKind::Walk)
}

/// Counts time spent together between waking person `person_idx` (whose task `ended` just finished)
/// and each standing person in `near` (in ID order), adding the overlap to both ties.
pub fn count_together(
    config: &ValleyConfig,
    people: &mut [TiePerson],
    person_idx: usize,
    ended: Option<&TaskRecord>,
    near: &[usize],
    minute: Minute,
) -> Vec<TogetherEvent> {
    let mut events = Vec::new();
    let Some(ended_task) = ended else {
        return events;
    };
    if ended_task.kind == TaskKind::Walk {
        return events;
    }
    let cap = config.ties_remembered as usize;
    let person_id = people[person_idx].id;

    for &other_id in near {
        let Some(other_idx) = people.iter().position(|p| p.id == other_id) else {
            continue;
        };
        if !people[other_idx].alive || !is_standing(people[other_idx].task.as_ref()) {
            continue;
        }
        let other_start = people[other_idx].task.as_ref().unwrap().start_minute.0;
        let mine = tie_of(&people[person_idx].ties, other_id);
        let theirs = tie_of(&people[other_idx].ties, person_id);
        let last = ended_task
            .start_minute
            .0
            .max(other_start)
            .max(mine.counted_minute.map_or(i64::MIN, |m| m.0))
            .max(theirs.counted_minute.map_or(i64::MIN, |m| m.0));
        let minutes = minute.0 - last;
        if minutes <= 0 {
            continue;
        }
        put_tie(
            &mut people[person_idx].ties,
            cap,
            other_id,
            Tie {
                familiarity: mine.familiarity + minutes,
                counted_minute: Some(minute),
                ..mine
            },
        );
        put_tie(
            &mut people[other_idx].ties,
            cap,
            person_id,
            Tie {
                familiarity: theirs.familiarity + minutes,
                counted_minute: Some(minute),
                ..theirs
            },
        );
        events.push(TogetherEvent {
            minute,
            forager_id: person_id,
            other_id,
            minutes,
        });
    }
    events
}

/// Whether `giver` holds enough goodwill (familiarity plus kin bonus) to grant a gift.
#[inline]
pub fn goodwill_covers(
    config: &ValleyConfig,
    give_goodwill_per_mille: PerMille,
    tie: Tie,
    kin_per_mille: i32,
) -> bool {
    let lhs = i128::from(tie.familiarity)
        * i128::from(config.trust_per_mille.0)
        * i128::from(give_goodwill_per_mille.0)
        + i128::from(config.kin_goodwill_minutes.0) * i128::from(kin_per_mille) * 1_000;
    let rhs = (i128::from(tie.credit) + i128::from(tie.grievance)) * 1_000_000;
    lhs >= rhs
}

/// Minutes of a person's own work represented by `amount` of `good`.
#[inline]
pub fn gift_minutes(forage_rate: i32, wood_rate: i32, good: GiftGood, amount: i64) -> i64 {
    let rate = i64::from(match good {
        GiftGood::Food => forage_rate,
        GiftGood::Wood => wood_rate,
    })
    .max(1);
    (i128::from(amount) * 60).div_euclid(i128::from(rate)) as i64
}

fn energy_now(
    person: &TiePerson,
    minute: Minute,
    routes: Option<&[BodyRoute]>,
    routes_map: Option<&BTreeMap<usize, BodyRoute>>,
) -> i64 {
    match person.task.as_ref() {
        Some(task) => {
            let e = match routes_map {
                Some(m) => energy_at_map(task, minute, Some(m)),
                None => energy_at(task, minute, routes),
            };
            i64::from(e.kcal.0).max(0)
        }
        None => i64::from(person.energy_kcal.0),
    }
}

/// What `giver` can spare of `good` at `minute` (carried food above satiation room; wood above stock target).
pub fn spare_of(
    giver: &TiePerson,
    good: GiftGood,
    minute: Minute,
    routes: Option<&[BodyRoute]>,
) -> i64 {
    spare_of_ctx(giver, good, minute, routes, None)
}

fn spare_of_ctx(
    giver: &TiePerson,
    good: GiftGood,
    minute: Minute,
    routes: Option<&[BodyRoute]>,
    routes_map: Option<&BTreeMap<usize, BodyRoute>>,
) -> i64 {
    match good {
        GiftGood::Wood => (i64::from(giver.wood.0) - i64::from(giver.wood_stock_target.0)).max(0),
        GiftGood::Food => {
            let need_self = (i64::from(giver.satiation_kcal.0)
                - energy_now(giver, minute, routes, routes_map))
            .max(0);
            (carried_kcal(&giver.carried) - need_self).max(0)
        }
    }
}

/// What `asker` still lacks of `good`.
#[inline]
pub fn lack_of(asker: &TiePerson, good: GiftGood) -> i64 {
    match good {
        GiftGood::Wood => (i64::from(asker.wood_stock_target.0) - i64::from(asker.wood.0)).max(0),
        GiftGood::Food => (i64::from(asker.satiation_kcal.0)
            - i64::from(asker.energy_kcal.0)
            - carried_kcal(&asker.carried))
        .max(0),
    }
}

/// Whether `asker` needs to ask for `good` (`lives_with_parent` suppresses wood requests for children at home).
pub fn needs(
    config: &ValleyConfig,
    asker: &TiePerson,
    good: GiftGood,
    minute: Minute,
    lives_with_parent: bool,
) -> bool {
    match good {
        GiftGood::Food => {
            asker.hungry
                && carried_kcal(&asker.carried) == 0
                && age_milli(config, asker.birth_minute, minute) >= config.solid_food_milli_years
        }
        GiftGood::Wood => {
            wood_matters(config) && asker.wood.0 < night_wood(config).0 && !lives_with_parent
        }
    }
}

/// Shared read/write context passed into [`give`] and [`ask`].
pub struct TieContext<'a> {
    pub config: &'a ValleyConfig,
    pub day_totals: &'a mut TieDayTotals,
    pub routes: Option<&'a [BodyRoute]>,
    pub routes_map: Option<&'a BTreeMap<usize, BodyRoute>>,
}

/// `giver`, asked by `asker` for `good`, gives from spare stock or refuses.
pub fn give(
    ctx: &mut TieContext<'_>,
    people: &mut [TiePerson],
    giver_idx: usize,
    asker_idx: usize,
    good: GiftGood,
    minute: Minute,
    kin_per_mille: i32,
) -> TieEvent {
    let config = ctx.config;
    let cap = config.ties_remembered as usize;
    let giver_id = people[giver_idx].id;
    let asker_id = people[asker_idx].id;
    let tie = tie_of(&people[giver_idx].ties, asker_id);
    let amount = spare_of_ctx(&people[giver_idx], good, minute, ctx.routes, ctx.routes_map)
        .min(lack_of(&people[asker_idx], good));

    let refuse =
        |people: &mut [TiePerson], day_totals: &mut TieDayTotals, reason: RefusalReason| {
            let grievance = match reason {
                RefusalReason::Goodwill => config.refusal_grievance_minutes.0,
                RefusalReason::Spare => 0,
            };
            if grievance > 0 {
                let held = tie_of(&people[asker_idx].ties, giver_id);
                put_tie(
                    &mut people[asker_idx].ties,
                    cap,
                    giver_id,
                    Tie {
                        grievance: held.grievance + grievance,
                        ..held
                    },
                );
            }
            day_totals.refusals_made_by_id[giver_id] += 1;
            day_totals.refusals_met_by_id[asker_id] += 1;
            TieEvent::Refusal(RefusalEvent {
                minute,
                forager_id: giver_id,
                asker_id,
                good,
                reason,
                grievance,
                kin_per_mille,
            })
        };

    if amount < 1 {
        return refuse(people, ctx.day_totals, RefusalReason::Spare);
    }
    if !goodwill_covers(
        config,
        people[giver_idx].give_goodwill_per_mille,
        tie,
        kin_per_mille,
    ) {
        return refuse(people, ctx.day_totals, RefusalReason::Goodwill);
    }

    match good {
        GiftGood::Food => {
            let moved = take_oldest(&people[giver_idx].carried, amount);
            people[giver_idx].carried = moved.rest;
            people[asker_idx].carried = add_lots(&people[asker_idx].carried, &moved.taken);
            ctx.day_totals.gift_kcal_given_by_id[giver_id] += amount;
            ctx.day_totals.gift_kcal_received_by_id[asker_id] += amount;
        }
        GiftGood::Wood => {
            people[giver_idx].wood = Kg(people[giver_idx].wood.0 - amount as i32);
            people[asker_idx].wood = Kg(people[asker_idx].wood.0 + amount as i32);
            ctx.day_totals.gift_wood_given_by_id[giver_id] += amount;
            ctx.day_totals.gift_wood_received_by_id[asker_id] += amount;
        }
    }

    let giver_credit = gift_minutes(
        people[giver_idx].forage_rate,
        people[giver_idx].wood_rate,
        good,
        amount,
    );
    let receiver_credit = -gift_minutes(
        people[asker_idx].forage_rate,
        people[asker_idx].wood_rate,
        good,
        amount,
    );
    put_tie(
        &mut people[giver_idx].ties,
        cap,
        asker_id,
        Tie {
            credit: tie.credit + giver_credit,
            ..tie
        },
    );
    let owed = tie_of(&people[asker_idx].ties, giver_id);
    put_tie(
        &mut people[asker_idx].ties,
        cap,
        giver_id,
        Tie {
            credit: owed.credit + receiver_credit,
            ..owed
        },
    );
    TieEvent::Gift(GiftEvent {
        minute,
        giver_id,
        receiver_id: asker_id,
        good,
        amount,
        giver_credit,
        receiver_credit,
        kin_per_mille,
    })
}

/// Waking person `asker_idx` asks nearby known people (kin/partners first, then strongest net tie)
/// for food and then wood, at most once per calendar day per person, and eats gifted food.
pub fn ask(
    ctx: &mut TieContext<'_>,
    people: &mut [TiePerson],
    asker_idx: usize,
    near: &[usize],
    minute: Minute,
    lives_with_parent: bool,
    closeness_of: impl Fn(usize, usize) -> i32,
) -> AskResult {
    let config = ctx.config;
    let mut events = Vec::new();
    let today = day_of(minute);
    let cap = config.ties_remembered as usize;
    let asker_id = people[asker_idx].id;

    for good in [GiftGood::Food, GiftGood::Wood] {
        if !needs(config, &people[asker_idx], good, minute, lives_with_parent) {
            continue;
        }
        let mut asked: Vec<(usize, usize)> = near
            .iter()
            .filter_map(|&other_id| {
                let other_idx = people.iter().position(|p| p.id == other_id)?;
                let other = &people[other_idx];
                let held = tie_of(&people[asker_idx].ties, other_id);
                let has_good = match good {
                    GiftGood::Food => carried_kcal(&other.carried) > 0,
                    GiftGood::Wood => other.wood.0 > 0,
                };
                if other.alive
                    && (held.familiarity > 0 || closeness_of(asker_id, other_id) > 0)
                    && held.asked_day != Some(today)
                    && has_good
                {
                    Some((other_id, other_idx))
                } else {
                    None
                }
            })
            .collect();
        asked.sort_by(|&(id_a, _), &(id_b, _)| {
            let x = tie_of(&people[asker_idx].ties, id_a);
            let y = tie_of(&people[asker_idx].ties, id_b);
            closeness_of(asker_id, id_b)
                .cmp(&closeness_of(asker_id, id_a))
                .then_with(|| (y.familiarity - y.grievance).cmp(&(x.familiarity - x.grievance)))
                .then_with(|| id_a.cmp(&id_b))
        });

        for (giver_id, giver_idx) in asked {
            if !needs(config, &people[asker_idx], good, minute, lives_with_parent) {
                break;
            }
            let held = tie_of(&people[asker_idx].ties, giver_id);
            put_tie(
                &mut people[asker_idx].ties,
                cap,
                giver_id,
                Tie {
                    asked_day: Some(today),
                    ..held
                },
            );
            let kin_pm = closeness_of(giver_id, asker_id);
            events.push(give(
                ctx, people, giver_idx, asker_idx, good, minute, kin_pm,
            ));
        }
    }

    if !events
        .iter()
        .any(|e| matches!(e, TieEvent::Gift(g) if g.good == GiftGood::Food))
    {
        return AskResult {
            events,
            ate_kcal: 0,
        };
    }
    let room = i64::from(people[asker_idx].reserve_max_kcal.0)
        - i64::from(people[asker_idx].energy_kcal.0);
    let eaten = eat_carried(&people[asker_idx].carried, room);
    people[asker_idx].carried = eaten.rest;
    people[asker_idx].energy_kcal = Kcal(people[asker_idx].energy_kcal.0 + eaten.taken_kcal as i32);
    count_eaten(&mut ctx.day_totals.eaten, &eaten.taken);
    AskResult {
        events,
        ate_kcal: eaten.taken_kcal,
    }
}

/// Whether `person` is alive, unpaired, and at least `pair_from_years` old.
#[inline]
pub fn may_pair(config: &ValleyConfig, person: &TiePerson, minute: Minute) -> bool {
    person.alive
        && person.partner_id.is_none()
        && age_milli(config, person.birth_minute, minute) >= config.pair_from_years * 1_000
}

/// Most familiar eligible mate in `person`'s ties (opposite sex, free to pair, non-kin,
/// familiarity `>= pair_familiarity_minutes`, lowest ID on ties).
pub fn most_familiar_mate(
    config: &ValleyConfig,
    people: &[TiePerson],
    person: &TiePerson,
    minute: Minute,
    are_kin: &impl Fn(usize, usize) -> bool,
) -> Option<usize> {
    let mut best_id: Option<usize> = None;
    let mut best_fam = -1i64;
    for (&other_id, &tie) in &person.ties {
        let Some(other) = people.iter().find(|p| p.id == other_id) else {
            continue;
        };
        if other.sex == person.sex
            || tie.familiarity < config.pair_familiarity_minutes.0
            || !may_pair(config, other, minute)
            || are_kin(person.id, other_id)
        {
            continue;
        }
        if tie.familiarity > best_fam
            || (tie.familiarity == best_fam && best_id.is_none_or(|b| other_id < b))
        {
            best_id = Some(other_id);
            best_fam = tie.familiarity;
        }
    }
    best_id
}

/// Pairs `people[person_idx]` with a nearby mutual top eligible mate.
pub fn pair_at(
    config: &ValleyConfig,
    day_totals: &mut TieDayTotals,
    people: &mut [TiePerson],
    person_idx: usize,
    near: &[usize],
    minute: Minute,
    are_kin: impl Fn(usize, usize) -> bool,
) -> Vec<PairedEvent> {
    if !may_pair(config, &people[person_idx], minute) {
        return Vec::new();
    }
    let person_id = people[person_idx].id;
    let Some(mate_id) = most_familiar_mate(config, people, &people[person_idx], minute, &are_kin)
    else {
        return Vec::new();
    };
    if !near.contains(&mate_id) {
        return Vec::new();
    }
    let Some(mate_idx) = people.iter().position(|p| p.id == mate_id) else {
        return Vec::new();
    };
    if most_familiar_mate(config, people, &people[mate_idx], minute, &are_kin) != Some(person_id) {
        return Vec::new();
    }
    people[person_idx].partner_id = Some(mate_id);
    people[mate_idx].partner_id = Some(person_id);
    day_totals.pairings += 1;
    vec![PairedEvent {
        minute,
        forager_id: person_id,
        other_id: mate_id,
    }]
}

/// Fades a signed tie value by `per_million`, carrying the exact fractional remainder.
#[inline]
pub fn fade_value(value: i64, remainder: i64, per_million: i64) -> (i64, i64) {
    let loss = i128::from(value.unsigned_abs()) * i128::from(per_million) + i128::from(remainder);
    let whole = loss.div_euclid(1_000_000) as i64;
    let rem = (loss - i128::from(whole) * 1_000_000) as i64;
    (value - value.signum() * whole, rem)
}

/// Fades all ties in `ties` by one day; removes entries whose familiarity, credit, and grievance reach 0.
pub fn fade_map(ties: &mut TieMap, per_million: i64) {
    let mut dropped = Vec::new();
    for (&id, tie) in ties.iter_mut() {
        let (fam, fam_r) = fade_value(tie.familiarity, tie.familiarity_remainder, per_million);
        let (cred, cred_r) = fade_value(tie.credit, tie.credit_remainder, per_million);
        let (griev, griev_r) = fade_value(tie.grievance, tie.grievance_remainder, per_million);
        if fam == 0 && cred == 0 && griev == 0 {
            dropped.push(id);
        } else {
            tie.familiarity = fam;
            tie.familiarity_remainder = fam_r;
            tie.credit = cred;
            tie.credit_remainder = cred_r;
            tie.grievance = griev;
            tie.grievance_remainder = griev_r;
        }
    }
    for id in dropped {
        ties.remove(&id);
    }
}

/// Fades every living person's tie map by one midnight step.
pub fn fade_ties(config: &ValleyConfig, people: &mut [TiePerson]) {
    let per_million = i64::from(config.tie_fade_per_million_per_day);
    for person in people.iter_mut() {
        if person.alive {
            fade_map(&mut person.ties, per_million);
        }
    }
}

/// Number of people `ties` recorded spending time with during `(midnight - 1 day, midnight]`.
pub fn companions_on(ties: &TieMap, midnight: Minute) -> usize {
    ties.values()
        .filter(|tie| {
            tie.counted_minute
                .is_some_and(|m| m.0 > midnight.0 - MINUTES_PER_DAY && m.0 <= midnight.0)
        })
        .count()
}

/// Standing structural invariant checks across every person's ties.
pub fn tie_violations(config: &ValleyConfig, people: &[TiePerson], minute: Minute) -> Vec<String> {
    let mut errors = Vec::new();
    let today = day_of(minute);
    let cap = config.ties_remembered as usize;
    for p in people {
        if p.ties.len() > cap {
            errors.push(format!("person {}: too many ties", p.id));
        }
        for (&other_id, &tie) in &p.ties {
            if other_id == p.id || !people.iter().any(|o| o.id == other_id) {
                errors.push(format!("person {}: a tie to an impossible person", p.id));
            }
            if tie.familiarity < 0
                || tie.grievance < 0
                || tie.counted_minute.is_some_and(|m| m > minute)
                || tie.asked_day.is_some_and(|d| d > today)
            {
                errors.push(format!("person {}: an impossible tie", p.id));
            }
            if let Some(other) = people.iter().find(|o| o.id == other_id)
                && let Some(&theirs) = other.ties.get(&p.id)
                && theirs.familiarity_remainder == tie.familiarity_remainder
                && (theirs.familiarity != tie.familiarity
                    || theirs.counted_minute != tie.counted_minute)
            {
                errors.push(format!(
                    "person {}: time together differs from person {}'s",
                    p.id, other_id
                ));
            }
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::food::FoodKind;
    use crate::nature::{BodyDraw, Personality, derive_nature};
    use crate::tasks::{ActionReason, StartTaskParams, TaskActor, Warmth, start_task};
    use crate::units::{Cm, Ml};

    fn rest_task(cfg: &ValleyConfig, start: i64, end: i64, energy_kcal: Kcal) -> TaskRecord {
        let nature = derive_nature(
            cfg,
            &BodyDraw {
                sex: Sex::Female,
                adult_height_cm: Cm(160),
                adult_weight_kg: cfg.reference_body_kg,
                adult_grip_kg: cfg.reference_grip_kg,
                traits: Personality::default(),
                age_milli: 18_000,
                pregnant: false,
            },
        );
        let actor = TaskActor {
            nature: &nature,
            position: PointCm::new(Cm(40_000), Cm(40_000)),
            task: None,
            energy_kcal,
            energy_remainder: 0,
            energy_time_remainder: 0,
            water_deficit_ml: Ml(0),
            water_base_remainder: 0,
            water_activity_remainder: 0,
            water_time_remainder: 0,
            carried_wood: Kg::ZERO,
            trip_wood: Kg::ZERO,
            berries_kcal: Kcal::ZERO,
            nuts_kcal: Kcal::ZERO,
            fish_kcal: Kcal::ZERO,
            log: 0,
            child_kg: Kg::ZERO,
        };
        start_task(
            cfg,
            &actor,
            StartTaskParams {
                kind: TaskKind::Rest,
                minute: Minute(start),
                end_minute: Minute(end),
                place_id: None,
                route_id: None,
                reason: ActionReason::Satiated,
                warmth: Warmth::Cold,
            },
        )
        .expect("rest")
    }

    fn person(id: usize, sex: Sex) -> TiePerson {
        TiePerson {
            id,
            alive: true,
            sex,
            birth_minute: Minute(-20 * 90 * MINUTES_PER_DAY),
            partner_id: None,
            position: PointCm::new(Cm(40_000 + id as i32 * 100), Cm(40_000)),
            task: None,
            energy_kcal: Kcal(66_000),
            hungry: false,
            reserve_max_kcal: Kcal(70_000),
            satiation_kcal: Kcal(68_000),
            carried: Vec::new(),
            wood: Kg::ZERO,
            wood_stock_target: Kg(24),
            forage_rate: 1_200,
            wood_rate: 15,
            give_goodwill_per_mille: PerMille(1_000),
            ties: TieMap::new(),
        }
    }

    fn know(people: &mut [TiePerson], a: usize, b: usize, tie: Tie) {
        put_tie(&mut people[a].ties, 150, b, tie);
    }

    #[test]
    fn counts_time_together_once_and_skips_walkers() {
        let c = ValleyConfig::flat_land();
        let mut people = vec![person(0, Sex::Female), person(1, Sex::Male)];
        let ended = rest_task(&c, 540, 600, Kcal(66_000));
        people[1].task = Some(rest_task(&c, 560, 660, Kcal(66_000)));
        let ev = count_together(&c, &mut people, 0, Some(&ended), &[1], Minute(600));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].minutes, 40);
        assert_eq!(tie_of(&people[0].ties, 1).familiarity, 40);
        assert_eq!(tie_of(&people[1].ties, 0).familiarity, 40);

        let again = rest_task(&c, 600, 630, Kcal(66_000));
        let ev2 = count_together(&c, &mut people, 0, Some(&again), &[1], Minute(630));
        assert_eq!(ev2[0].minutes, 30);
        let b_task = people[1].task.clone();
        assert!(count_together(&c, &mut people, 1, b_task.as_ref(), &[0], Minute(630)).is_empty());
        assert_eq!(tie_of(&people[1].ties, 0).familiarity, 70);
        assert_eq!(companions_on(&people[0].ties, Minute(1_440)), 1);

        let mut walk_task = again.clone();
        walk_task.kind = TaskKind::Walk;
        assert!(count_together(&c, &mut people, 0, Some(&walk_task), &[1], Minute(640)).is_empty());
    }

    #[test]
    fn fades_symmetrically_and_evicts_least_familiar_tie() {
        let (mut v, mut r) = (1_000_000i64, 0i64);
        let (mut dv, mut dr) = (-1_000_000i64, 0i64);
        for _ in 0..180 {
            (v, r) = fade_value(v, r, 3_844);
            (dv, dr) = fade_value(dv, dr, 3_844);
        }
        assert!((v - 500_000).abs() < 5_000);
        assert_eq!(dv, -v);

        let (mut small, mut sr) = (3i64, 0i64);
        for _ in 0..2_000 {
            (small, sr) = fade_value(small, sr, 3_844);
        }
        assert_eq!(small, 0);

        let mut ties = TieMap::new();
        put_tie(
            &mut ties,
            2,
            1,
            Tie {
                familiarity: 50,
                ..NO_TIE
            },
        );
        put_tie(
            &mut ties,
            2,
            2,
            Tie {
                familiarity: 10,
                ..NO_TIE
            },
        );
        put_tie(
            &mut ties,
            2,
            3,
            Tie {
                familiarity: 20,
                ..NO_TIE
            },
        );
        assert_eq!(ties.keys().copied().collect::<Vec<_>>(), vec![1, 3]);
    }

    #[test]
    fn asks_gives_refuses_and_pairs_following_goodwill_and_daily_limits() {
        let c = ValleyConfig::flat_land();
        let mut people = vec![
            person(0, Sex::Female),
            person(1, Sex::Male),
            person(2, Sex::Female),
            person(3, Sex::Male),
        ];
        let mut totals = TieDayTotals::new(4);

        // Gift oldest-first up to satiation room, recording mutual credit.
        people[0].hungry = true;
        people[0].energy_kcal = Kcal(60_000);
        people[1].carried = vec![FoodLot::new(FoodKind::Berries, Kcal(3_000), Minute(600))];
        people[1].energy_kcal = Kcal(70_000);
        people[1].task = Some(rest_task(&c, 600, 660, Kcal(70_000)));
        know(
            &mut people,
            0,
            1,
            Tie {
                familiarity: 600,
                ..NO_TIE
            },
        );
        know(
            &mut people,
            1,
            0,
            Tie {
                familiarity: 600,
                ..NO_TIE
            },
        );
        let mut ctx = TieContext {
            config: &c,
            day_totals: &mut totals,
            routes: None,
            routes_map: None,
        };
        let res = ask(&mut ctx, &mut people, 0, &[1], Minute(600), false, |_, _| 0);
        match res.events[0] {
            TieEvent::Gift(g) => {
                assert_eq!(g.amount, 3_000);
                assert_eq!(res.ate_kcal, 3_000);
                assert_eq!(people[0].energy_kcal, Kcal(63_000));
                assert_eq!(tie_of(&people[1].ties, 0).credit, 150);
                assert_eq!(tie_of(&people[0].ties, 1).credit, -150);
            }
            other => panic!("expected gift, got {other:?}"),
        }

        // Asking order respects net tie, ignores strangers, and enforces once per day.
        people[0].hungry = true;
        people[0].energy_kcal = Kcal(60_000);
        people[0].carried.clear();
        people[1].carried = vec![FoodLot::new(FoodKind::Berries, Kcal(100), Minute(600))];
        people[2].carried = vec![FoodLot::new(FoodKind::Berries, Kcal(100), Minute(600))];
        people[3].carried = vec![FoodLot::new(FoodKind::Berries, Kcal(100), Minute(600))];
        people[0].ties.clear();
        know(
            &mut people,
            0,
            2,
            Tie {
                familiarity: 600,
                grievance: 300,
                ..NO_TIE
            },
        );
        know(
            &mut people,
            0,
            3,
            Tie {
                familiarity: 500,
                ..NO_TIE
            },
        );
        let first = ask(
            &mut ctx,
            &mut people,
            0,
            &[1, 2, 3],
            Minute(600),
            false,
            |_, _| 0,
        );
        let order: Vec<usize> = first
            .events
            .iter()
            .filter_map(|e| match e {
                TieEvent::Refusal(r) => Some(r.forager_id),
                _ => None,
            })
            .collect();
        assert_eq!(order, vec![3, 2]);
        assert!(
            ask(
                &mut ctx,
                &mut people,
                0,
                &[1, 2, 3],
                Minute(700),
                false,
                |_, _| 0
            )
            .events
            .is_empty()
        );
        assert_eq!(
            ask(
                &mut ctx,
                &mut people,
                0,
                &[1, 2, 3],
                Minute(1_440 + 600),
                false,
                |_, _| 0
            )
            .events
            .len(),
            2
        );

        // Goodwill refusal adds grievance; spare refusal adds none.
        let mut p3 = vec![
            person(0, Sex::Female),
            person(1, Sex::Male),
            person(2, Sex::Female),
        ];
        let mut t3 = TieDayTotals::new(3);
        p3[0].hungry = true;
        p3[0].energy_kcal = Kcal(60_000);
        p3[1].carried = vec![FoodLot::new(FoodKind::Berries, Kcal(3_000), Minute(600))];
        p3[2].energy_kcal = Kcal(60_000);
        p3[2].carried = vec![FoodLot::new(FoodKind::Berries, Kcal(1_000), Minute(600))];
        know(
            &mut p3,
            0,
            1,
            Tie {
                familiarity: 600,
                ..NO_TIE
            },
        );
        know(
            &mut p3,
            0,
            2,
            Tie {
                familiarity: 100,
                ..NO_TIE
            },
        );
        know(
            &mut p3,
            1,
            0,
            Tie {
                familiarity: 600,
                credit: 100,
                ..NO_TIE
            },
        );
        know(
            &mut p3,
            2,
            0,
            Tie {
                familiarity: 600,
                ..NO_TIE
            },
        );
        let mut ctx3 = TieContext {
            config: &c,
            day_totals: &mut t3,
            routes: None,
            routes_map: None,
        };
        let ref_ev = ask(&mut ctx3, &mut p3, 0, &[1, 2], Minute(600), false, |_, _| 0).events;
        assert!(matches!(
            ref_ev[0],
            TieEvent::Refusal(RefusalEvent {
                forager_id: 1,
                reason: RefusalReason::Goodwill,
                grievance: 60,
                ..
            })
        ));
        assert!(matches!(
            ref_ev[1],
            TieEvent::Refusal(RefusalEvent {
                forager_id: 2,
                reason: RefusalReason::Spare,
                grievance: 0,
                ..
            })
        ));
        assert_eq!(tie_of(&p3[0].ties, 1).grievance, 60);
        assert_eq!(tie_of(&p3[0].ties, 2).grievance, 0);

        // Mutual pairing above familiarity threshold.
        know(
            &mut p3,
            0,
            1,
            Tie {
                familiarity: 12_000,
                ..NO_TIE
            },
        );
        know(
            &mut p3,
            1,
            0,
            Tie {
                familiarity: 12_000,
                ..NO_TIE
            },
        );
        let paired = pair_at(&c, &mut t3, &mut p3, 0, &[1], Minute(600), |_, _| false);
        assert_eq!(paired.len(), 1);
        assert_eq!(p3[0].partner_id, Some(1));
        assert_eq!(p3[1].partner_id, Some(0));
        assert_eq!(t3.pairings, 1);
    }

    #[test]
    fn tie_violations_catch_self_ties_overflow_and_asymmetric_time_together() {
        let mut c = ValleyConfig::flat_land();
        c.ties_remembered = 1;
        let mut people = vec![
            person(0, Sex::Female),
            person(1, Sex::Male),
            person(2, Sex::Female),
        ];
        people[0].ties.insert(
            0,
            Tie {
                familiarity: 5,
                ..NO_TIE
            },
        );
        people[1].ties.insert(
            0,
            Tie {
                familiarity: 5,
                ..NO_TIE
            },
        );
        people[1].ties.insert(
            2,
            Tie {
                familiarity: 5,
                ..NO_TIE
            },
        );
        people[2].ties.insert(
            1,
            Tie {
                familiarity: 6,
                ..NO_TIE
            },
        );
        let errors = tie_violations(&c, &people, Minute(600)).join("; ");
        assert!(errors.contains("a tie to an impossible person"));
        assert!(errors.contains("too many ties"));
        assert!(errors.contains("time together differs"));
    }
}
