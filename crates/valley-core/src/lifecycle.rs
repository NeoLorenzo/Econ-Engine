//! Person creation, Siler mortality draws, conception, pregnancy, growth, and birth
//! ported from `archive/ts-browser-life19:src/valley/lifecycle.ts`.

use std::collections::BTreeMap;

use crate::body::{energy_at_map, new_hydration};
use crate::calendar::{day_of, minute_of_day};
use crate::config::ValleyConfig;
use crate::engine::{Forager, Pregnancy, ValleyEvent, ValleyState};
use crate::geometry::distance_sq;
use crate::growth::{age_milli, age_years, death_hazard, growing};
use crate::layout::{Talents, ValleyLayout};
use crate::nature::{
    NatureDraws, PersonNature, Sex, body_factor, derive_nature, draw_nature_shared,
    personality_factor,
};
use crate::perception::PersonMemory;
use crate::rng::{StreamKind, derive_stream_seed, random_int};
use crate::routes::{NavMap, chunk_of};
use crate::skills::{
    DerivedSkills, ExperienceState, TECHNIQUE, learn_of, no_task_seconds, skills_of,
};
use crate::tasks::{TaskKind, position_at_map};
use crate::trade::wood_matters;
use crate::units::{Kcal, Kg, MINUTES_PER_DAY, Minute, Ml, PointCm};
use crate::ways::WayMemory;

/// Event emitted when a woman conceives at midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConceivedEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub father_id: usize,
    pub draw: u32,
}

/// Event emitted when a child is born at their mother's midnight wake-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BornEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub mother_id: usize,
    pub father_id: usize,
    pub sex: Sex,
    pub kcal: Kcal,
    pub position: PointCm,
    pub hearth: PointCm,
    pub group_id: Option<usize>,
}

/// Initial skill bundle passed into [`new_person`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitialSkills {
    pub talents: Talents,
    pub learn: Talents,
    pub experience: Vec<i64>,
    pub fade_remainder: Vec<i64>,
    pub gain_remainder: Vec<i64>,
    pub ideas: u32,
    pub known: u32,
    pub practiced_today: i64,
    pub skills: DerivedSkills,
    pub craft_today: Vec<i64>,
}

/// Parameters describing a founder or newborn joining the valley.
#[derive(Debug, Clone)]
pub struct NewPersonParams {
    pub id: usize,
    /// Total people count once this person has joined (sizes per-person arrays).
    pub count: usize,
    pub nature: PersonNature,
    pub skills: InitialSkills,
    pub hearth: PointCm,
    pub at: PointCm,
    pub energy_kcal: Kcal,
    pub water_deficit_ml: Ml,
    pub birth_minute: Minute,
    pub mother_id: Option<usize>,
    pub father_id: Option<usize>,
    pub minute: Minute,
}

/// Builds an [`InitialSkills`] bundle from talents, starting experience, known bitmask, and work factor.
pub fn person_skills(
    config: &ValleyConfig,
    talents: Talents,
    start: ExperienceState,
    known: u32,
    work: crate::units::PerMille,
) -> InitialSkills {
    let craft_today = vec![0i64; config.axe_techniques.len()];
    let skills = skills_of(config, &start.experience, known, work);
    InitialSkills {
        talents,
        learn: learn_of(config, talents),
        experience: start.experience,
        fade_remainder: start.fade_remainder,
        gain_remainder: start.gain_remainder,
        ideas: known,
        known,
        practiced_today: 0,
        skills,
        craft_today,
    }
}

/// Constructs every field of a founder or newborn joining the valley.
pub fn new_person(
    config: &ValleyConfig,
    layout: &ValleyLayout,
    nav: &NavMap,
    p: NewPersonParams,
) -> Forager {
    let hydration = new_hydration(config);
    let hungry = p.energy_kcal < p.nature.hungry_below_kcal;
    Forager {
        id: p.id,
        alive: true,
        death_minute: None,
        death_second: None,
        death_causes: Vec::new(),
        position: p.at,
        hearth: p.hearth,
        nature: p.nature,
        nature_minute: p.minute,
        birth_minute: p.birth_minute,
        mother_id: p.mother_id,
        father_id: p.father_id,
        partner_id: None,
        pregnancy: None,
        last_fed_minute: -1,
        child_kg: Kg::ZERO,
        water_deficit_ml: p.water_deficit_ml,
        water_base_remainder: hydration.water_base_remainder,
        water_activity_remainder: hydration.water_activity_remainder,
        water_time_remainder: 0,
        water_lost_ml: i64::from(hydration.water_lost_ml.0),
        water_drunk_ml: i64::from(hydration.water_drunk_ml.0),
        energy_kcal: p.energy_kcal,
        energy_remainder: 0,
        energy_time_remainder: 0,
        hungry,
        thirsty: hydration.thirsty,
        last_wake_minute: p.minute,
        task: None,
        memory: PersonMemory::new_for_nav(p.id, nav, layout.places.count, p.count),
        ways: WayMemory::default(),
        fish_memory: BTreeMap::new(),
        arrival_from: vec![-1; p.count],
        leisure_minute: -1,
        carried: Vec::new(),
        store: Vec::new(),
        store_trip: false,
        wood: Kg::ZERO,
        short_of_wood: wood_matters(config),
        trip_wood: Kg::ZERO,
        trip: None,
        group_id: None,
        joined_minute: None,
        ties: BTreeMap::new(),
        talents: p.skills.talents,
        learn: p.skills.learn,
        experience: p.skills.experience,
        fade_remainder: p.skills.fade_remainder,
        gain_remainder: p.skills.gain_remainder,
        ideas: p.skills.ideas,
        known: p.skills.known,
        practiced_today: p.skills.practiced_today,
        craft_today: p.skills.craft_today,
        skills: p.skills.skills,
        log: 0,
        stone: 0,
        hut_id: None,
        axe: None,
        spare_axe: None,
        making: None,
        chop_remainder: 0,
        promised: false,
        heard_ask: None,
        axe_totals: crate::axes::AxeTotals::default(),
        hut_sleep_minutes: 0,
        seconds_today: no_task_seconds(),
        seconds_worked: no_task_seconds(),
        heard_terms: None,
        pick_remainder: 0,
        gather_remainder: 0,
        fire_hour: None,
        warm: false,
        fire_given: 0,
        warm_by_fire_minutes: 0,
        swap_totals: crate::trade::SwapTotals::default(),
    }
}

/// A person's age now in thousandths of a year.
#[inline]
pub fn age_of(config: &ValleyConfig, person: &Forager, minute: Minute) -> i32 {
    age_milli(config, person.birth_minute, minute)
}

/// A pregnancy's duration in days, at least one.
#[inline]
pub const fn pregnancy_days(config: &ValleyConfig) -> i64 {
    let days =
        (config.pregnancy_milli_years as i64 * config.days_per_year as i64).div_euclid(1_000);
    if days > 1 { days } else { 1 }
}

/// Per-night conception probability in parts per million.
#[inline]
pub const fn conceive_chance(config: &ValleyConfig) -> u32 {
    let raw = (config.fecund_per_mille_per_cycle.0 as i64 * 12_000)
        .div_euclid(config.days_per_year as i64);
    if raw <= 0 {
        0
    } else if raw >= 1_000_000 {
        1_000_000
    } else {
        raw as u32
    }
}

/// Whether a pregnancy comes to term at `minute` (the midnight of its last day or later).
#[inline]
pub fn birth_due(config: &ValleyConfig, person: &Forager, minute: Minute) -> bool {
    person.alive
        && person.pregnancy.is_some_and(|preg| {
            minute_of_day(minute) == 0 && day_of(minute) >= preg.day + pregnancy_days(config)
        })
}

/// The age a body is grown to at `minute`: the age at the last midnight, or at birth if later.
#[inline]
pub fn body_age(config: &ValleyConfig, birth_minute: Minute, minute: Minute) -> i32 {
    let midnight = Minute(minute.0 - minute_of_day(minute));
    age_milli(config, birth_minute, birth_minute.max(midnight))
}

/// A person's nature recomputed for their age at `minute` and current pregnancy status.
pub fn nature_at(config: &ValleyConfig, person: &Forager, minute: Minute) -> PersonNature {
    let mut draw = person.nature.body_draw();
    draw.age_milli = body_age(config, person.birth_minute, minute);
    draw.pregnant = person.pregnancy.is_some();
    derive_nature(config, &draw)
}

/// Sets a person's derived nature in place and stamps the minute its rates changed.
#[inline]
pub fn set_nature(person: &mut Forager, nature: PersonNature, minute: Minute) {
    person.nature = nature;
    person.nature_minute = minute;
}

/// Whether two people stand within talking distance at `minute`.
pub fn within_talk(state: &ValleyState, a: &Forager, b: &Forager, minute: Minute) -> bool {
    let p = position_at_map(&state.route_paths, a.position, a.task.as_ref(), minute);
    let q = position_at_map(&state.route_paths, b.position, b.task.as_ref(), minute);
    let talk = i64::from(state.config.talk_radius_cm.0);
    distance_sq(p, q) <= (talk * talk) as u64
}

/// Whether `woman` can conceive at this midnight (every condition except the random draw).
pub fn can_conceive(state: &ValleyState, woman: &Forager, minute: Minute) -> bool {
    let config = &state.config;
    if !woman.alive
        || woman.nature.sex != Sex::Female
        || woman.pregnancy.is_some()
        || woman.partner_id.is_none()
    {
        return false;
    }
    let age = age_of(config, woman, minute);
    if age_years(age) < config.pair_from_years || age >= config.last_birth_years * 1_000 {
        return false;
    }
    let partner_id = woman.partner_id.unwrap();
    let partner = &state.foragers[partner_id];
    if !partner.alive
        || woman
            .task
            .as_ref()
            .is_none_or(|t| t.kind != TaskKind::Sleep)
        || partner
            .task
            .as_ref()
            .is_none_or(|t| t.kind != TaskKind::Sleep)
    {
        return false;
    }
    if !within_talk(state, woman, partner, minute) {
        return false;
    }
    let energy = match &woman.task {
        Some(task) => energy_at_map(task, minute, Some(&state.body_routes)).kcal,
        None => woman.energy_kcal,
    };
    if energy < woman.nature.fecund_reserve_kcal {
        return false;
    }
    for child in &state.foragers {
        if child.alive
            && child.mother_id == Some(woman.id)
            && age_of(config, child, minute) < config.amenorrhea_milli_years
            && (child.birth_minute.0 > minute.0 - MINUTES_PER_DAY
                || (child.last_fed_minute >= 0
                    && child.last_fed_minute > minute.0 - MINUTES_PER_DAY))
        {
            return false;
        }
    }
    true
}

/// Grows every per-person array and index of `state` when a newborn joins.
pub fn add_person(state: &mut ValleyState, person: Forager) {
    let id = person.id;
    let forage_rate = person.skills.forage_rate;
    let wood_rate = person.skills.wood_rate;
    let energy_kcal = i64::from(person.energy_kcal.0);
    let pos = person.position;

    for other in &mut state.foragers {
        other.memory.seen_minute.push(-1);
        other.memory.met_minute.push(-1);
        other.memory.met_position.push(None);
        other.arrival_from.push(-1);
    }
    state.foragers.push(person);

    let chunk = chunk_of(&state.nav, pos);
    state.people_index.person_chunk.push(chunk as i32);
    state.people_index.people_by_chunk[chunk].push(id);

    state
        .today
        .grow_for_person(forage_rate, wood_rate, energy_kcal);
}

/// Builds a newborn directly from their birth event and `StreamKind::Birth`.
pub fn newborn(
    config: &ValleyConfig,
    layout: &ValleyLayout,
    nav: &NavMap,
    born: &BornEvent,
) -> Forager {
    let mut draws = NatureDraws::new(derive_stream_seed(
        config.seed,
        StreamKind::Birth {
            mother_id: born.mother_id as u32,
            day: day_of(born.minute) as u32,
        },
    ));
    let bf = body_factor(config).expect("validated body correlations");
    let tf = personality_factor(config).expect("validated personality correlations");
    let nature = draw_nature_shared(config, &mut draws, &bf, &tf, 0);
    let talents = Talents {
        forage: draws.normal(),
        wood: draws.normal(),
        craft: draws.normal(),
    };
    let slots = TECHNIQUE + config.axe_techniques.len();
    let start = ExperienceState {
        experience: vec![0; slots],
        fade_remainder: vec![0; slots],
        gain_remainder: vec![0; slots],
    };
    let skills = person_skills(config, talents, start, 1, nature.work_per_mille);
    let mut child = new_person(
        config,
        layout,
        nav,
        NewPersonParams {
            id: born.forager_id,
            count: born.forager_id + 1,
            nature,
            skills,
            hearth: born.hearth,
            at: born.position,
            energy_kcal: born.kcal,
            water_deficit_ml: Ml::ZERO,
            birth_minute: born.minute,
            mother_id: Some(born.mother_id),
            father_id: Some(born.father_id),
            minute: born.minute,
        },
    );
    if let Some(group_id) = born.group_id {
        child.group_id = Some(group_id);
        child.joined_minute = Some(born.minute);
        child.memory.known_flags = vec![group_id];
    }
    child
}

/// Delivers a birth at the mother's midnight wake-up, transferring the newborn's starting reserve
/// from her body and placing the child at her position, hearth, and group.
pub fn deliver(state: &mut ValleyState, mother_id: usize, minute: Minute) -> BornEvent {
    let pregnancy = state.foragers[mother_id]
        .pregnancy
        .expect("deliver requires an active pregnancy");
    let mut draws = NatureDraws::new(derive_stream_seed(
        state.config.seed,
        StreamKind::Birth {
            mother_id: mother_id as u32,
            day: day_of(minute) as u32,
        },
    ));
    let bf = body_factor(&state.config).expect("validated body correlations");
    let tf = personality_factor(&state.config).expect("validated personality correlations");
    let sized = draw_nature_shared(&state.config, &mut draws, &bf, &tf, 0);
    let mother_energy = state.foragers[mother_id].energy_kcal;
    let kcal = Kcal(sized.initial_reserve_kcal.0.min(mother_energy.0));
    state.foragers[mother_id].energy_kcal = Kcal(mother_energy.0 - kcal.0);
    let mother_pos = state.foragers[mother_id].position;
    let mother_hearth = state.foragers[mother_id].hearth;
    let mother_group = state.foragers[mother_id].group_id;
    let born = BornEvent {
        minute,
        forager_id: state.foragers.len(),
        mother_id,
        father_id: pregnancy.father_id,
        sex: sized.sex,
        kcal,
        position: mother_pos,
        hearth: mother_hearth,
        group_id: mother_group,
    };
    let child = newborn(&state.config, &state.layout, &state.nav, &born);
    if let Some(group_id) = mother_group {
        let group = &mut state.groups[group_id];
        let pos = group
            .members
            .iter()
            .rposition(|&m| m == mother_id)
            .expect("mother must belong to her group");
        let slot = group.hearth_slots[pos];
        group.members.push(child.id);
        group.hearth_slots.push(slot);
        group.given.push(0);
    }
    let child_id = child.id;
    add_person(state, child);
    state.foragers[mother_id].pregnancy = None;
    let updated = nature_at(&state.config, &state.foragers[mother_id], minute);
    set_nature(&mut state.foragers[mother_id], updated, minute);
    state.today.births += 1;
    state.queue.schedule(crate::clock::WakeEntry::new(
        minute,
        crate::clock::WakePhase::Person,
        child_id as u32,
        crate::clock::WakeKind::Address,
    ));
    born
}

/// Midnight `fate:<day>` draws in ID order for everyone living when the lifecycle runs.
pub fn fate_draws(
    config: &ValleyConfig,
    foragers: &[Forager],
    minute: Minute,
) -> BTreeMap<usize, u32> {
    let mut fate = derive_stream_seed(
        config.seed,
        StreamKind::Fate {
            day: day_of(minute) as u32,
        },
    );
    let max_exclusive = 1_000_000u32 * (config.days_per_year as u32);
    let mut draws = BTreeMap::new();
    for person in foragers {
        if person.birth_minute >= minute || person.death_minute.is_some_and(|dm| dm < minute) {
            continue;
        }
        let (val, next) = random_int(fate, max_exclusive);
        fate = next;
        draws.insert(person.id, val);
    }
    draws
}

/// Midnight lifecycle after land, spoilage, skills, and ties: growth, illness draws, births due,
/// and conceptions.
pub fn lifecycle(
    state: &mut ValleyState,
    minute: Minute,
    mut wake: impl FnMut(&mut ValleyState, usize, Option<u32>) -> Vec<ValleyEvent>,
    mut address: impl FnMut(&mut ValleyState, usize),
) -> Vec<ValleyEvent> {
    let mut events = Vec::new();
    let day = day_of(minute);
    let count = state.foragers.len();

    for id in 0..count {
        if !state.foragers[id].alive || !growing(&state.config, state.foragers[id].nature.age_milli)
        {
            continue;
        }
        let next = nature_at(&state.config, &state.foragers[id], minute);
        if next.age_milli == state.foragers[id].nature.age_milli {
            continue;
        }
        set_nature(&mut state.foragers[id], next, minute);
        address(state, id);
    }

    let fates = fate_draws(&state.config, &state.foragers, minute);
    for (id, draw) in fates {
        let hazard = death_hazard(
            &state.config,
            age_of(&state.config, &state.foragers[id], minute),
        );
        if (draw as i64) < i64::from(hazard) {
            events.extend(wake(state, id, Some(draw)));
        }
    }

    for id in 0..count {
        if birth_due(&state.config, &state.foragers[id], minute) {
            events.extend(wake(state, id, None));
        }
    }

    let mut conceive =
        derive_stream_seed(config_seed(state), StreamKind::Conceive { day: day as u32 });
    let chance = conceive_chance(&state.config);
    let after_birth_count = state.foragers.len();
    for id in 0..after_birth_count {
        if !can_conceive(state, &state.foragers[id], minute) {
            continue;
        }
        let (draw, next) = random_int(conceive, 1_000_000);
        conceive = next;
        if draw >= chance {
            continue;
        }
        let father_id = state.foragers[id].partner_id.unwrap();
        events.push(ValleyEvent::Conceived(ConceivedEvent {
            minute,
            forager_id: id,
            father_id,
            draw,
        }));
        state.foragers[id].pregnancy = Some(Pregnancy { day, father_id });
        let updated = nature_at(&state.config, &state.foragers[id], minute);
        set_nature(&mut state.foragers[id], updated, minute);
        state.today.conceptions += 1;
        address(state, id);
    }

    events
}

#[inline]
const fn config_seed(state: &ValleyState) -> u32 {
    state.config.seed
}
