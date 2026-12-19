//! Second-resolution experience, power-law skill curves, technique ideas, and practice budgets
//! ported from `archive/ts-browser-life19:src/valley/skills.ts`.

use crate::config::ValleyConfig;
use crate::growth::{age_factors, age_milli};
pub use crate::layout::Talents;
use crate::nature::trait_factor;
use crate::rng::{StreamKind, derive_stream_seed, random_int};
use crate::units::{Minute, PerMille};

pub const SECONDS_PER_HOUR: i64 = 3_600;
pub const FORAGE: usize = 0;
pub const WOOD: usize = 1;
pub const TECHNIQUE: usize = 2;

const TECHNIQUE_NAMES: [&str; 3] = ["flaked", "tranchet", "ground"];

/// Seconds worked in each task category today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TaskSeconds {
    pub forage: i64,
    pub gather: i64,
    pub make: i64,
}

#[inline]
pub const fn no_task_seconds() -> TaskSeconds {
    TaskSeconds {
        forage: 0,
        gather: 0,
        make: 0,
    }
}

/// Experience seconds and carry-over remainders for foraging, wood, and each axe technique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExperienceState {
    pub experience: Vec<i64>,
    pub fade_remainder: Vec<i64>,
    pub gain_remainder: Vec<i64>,
}

/// Skills, technique proficiencies, and hourly production rates derived from experience.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedSkills {
    pub forage_skill: i32,
    pub wood_skill: i32,
    pub craft_skill: i32,
    pub proficiency: Vec<i32>,
    pub forage_rate: i32,
    pub nut_rate: i32,
    pub fish_rate: i32,
    pub wood_rate: i32,
}

/// Complete starting skill state for a founder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FounderSkills {
    pub talents: Talents,
    pub learn: Talents,
    pub state: ExperienceState,
    pub ideas: u32,
    pub known: u32,
    pub practiced_today: i64,
    pub skills: DerivedSkills,
    pub craft_today: Vec<i64>,
}

/// How a person acquired the idea of an axe technique.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdeaSource {
    Invented,
    FromAnAxe,
}

/// Event emitted when a person gains the idea of a technique.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdeaEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub technique: usize,
    pub how: IdeaSource,
    pub from_id: Option<usize>,
    pub seconds: i64,
    pub chance: i32,
    pub draw: i32,
}

/// Midnight skill update snapshot emitted per living person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub worked: Vec<i64>,
    pub experience_before: Vec<i64>,
    pub experience: Vec<i64>,
    pub skills: DerivedSkills,
}

/// Mutable per-person skill fields updated at midnight and during axe work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillState {
    pub id: usize,
    pub birth_minute: Minute,
    pub talents: Talents,
    pub learn: Talents,
    pub experience: Vec<i64>,
    pub fade_remainder: Vec<i64>,
    pub gain_remainder: Vec<i64>,
    pub ideas: u32,
    pub known: u32,
    pub practiced_today: i64,
    pub craft_today: Vec<i64>,
    pub seconds_today: TaskSeconds,
    pub skills: DerivedSkills,
    pub openness_invent: PerMille,
    pub conscientiousness_practice: PerMille,
    pub work_per_mille: PerMille,
}

/// Summary of an axe-making attempt passed to [`skill_violations`] without coupling `skills` to `axes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MakingCheck {
    pub technique: usize,
    pub worked: i64,
    pub needed: i64,
    pub break_at: i64,
    pub practice: bool,
}

#[inline]
pub const fn knows(known: u32, technique: usize) -> bool {
    technique < 32 && ((known >> technique) & 1) == 1
}

#[inline]
pub const fn has_idea(ideas: u32, technique: usize) -> bool {
    technique < 32 && ((ideas >> technique) & 1) == 1
}

/// Power-law skill curve: floor with zero experience, halfway at `half_hours`, approaching ceiling.
#[inline]
pub fn skill_of(config: &ValleyConfig, seconds: i64, half_hours: i32) -> i32 {
    let span = i128::from(config.skill_ceiling_percent - config.skill_floor_percent);
    let secs = i128::from(seconds);
    let half = SECONDS_PER_HOUR as i128 * i128::from(half_hours);
    config.skill_floor_percent + ((span * secs).div_euclid(secs + half)) as i32
}

/// Total experience across every axe technique slot.
#[inline]
pub fn general_craft(experience: &[i64]) -> i64 {
    experience.iter().skip(TECHNIQUE).copied().sum()
}

/// Proficiency in `technique`: its own experience plus `transfer_per_mille` of all other techniques.
pub fn proficiency_of(config: &ValleyConfig, experience: &[i64], technique: usize) -> i32 {
    let own = experience[TECHNIQUE + technique];
    let others = general_craft(experience) - own;
    let transferred =
        (i128::from(config.transfer_per_mille.0) * i128::from(others)).div_euclid(1_000) as i64;
    skill_of(config, own + transferred, config.craft_half_hours)
}

/// Derives skills, proficiencies, and age-scaled hourly rates from experience and ideas.
pub fn skills_of(
    config: &ValleyConfig,
    experience: &[i64],
    ideas: u32,
    work: PerMille,
) -> DerivedSkills {
    let forage_skill = skill_of(config, experience[FORAGE], config.forage_half_hours);
    let wood_skill = skill_of(config, experience[WOOD], config.wood_half_hours);
    let craft_skill = skill_of(config, general_craft(experience), config.craft_half_hours);
    let work_i = i128::from(work.0);
    let forage = |base: i32| {
        ((i128::from(base) * i128::from(forage_skill) * work_i).div_euclid(100_000)) as i32
    };
    let proficiency = (0..config.axe_techniques.len())
        .map(|technique| {
            if has_idea(ideas, technique) {
                proficiency_of(config, experience, technique)
            } else {
                0
            }
        })
        .collect();
    DerivedSkills {
        forage_skill,
        wood_skill,
        craft_skill,
        proficiency,
        forage_rate: forage(config.berry_kcal_per_hour.0),
        nut_rate: forage(config.nut_kcal_per_hour.0),
        fish_rate: forage(config.fish_kcal_per_hour.0),
        wood_rate: ((i128::from(config.wood_per_hour.0) * i128::from(wood_skill) * work_i)
            .div_euclid(100_000)) as i32,
    }
}

/// Experience gained per second of work for each talent domain, in per mille.
#[inline]
pub const fn learn_of(config: &ValleyConfig, talents: Talents) -> Talents {
    Talents {
        forage: trait_factor(config.talent_rule, talents.forage),
        wood: trait_factor(config.talent_rule, talents.wood),
        craft: trait_factor(config.talent_rule, talents.craft),
    }
}

/// Share of experience lost each midnight per million, rounding half up to match `Math.round`.
#[inline]
pub fn fade_per_million(config: &ValleyConfig) -> i64 {
    let denom = i128::from(config.experience_half_years) * i128::from(config.days_per_year);
    ((2 * 693_147i128 + denom).div_euclid(2 * denom)) as i64
}

#[inline]
const fn learn_at(learn: Talents, slot: usize) -> i32 {
    if slot == FORAGE {
        learn.forage
    } else if slot == WOOD {
        learn.wood
    } else {
        learn.craft
    }
}

/// Pure midnight update for one person's experience: fades each slot, then adds year-anchored,
/// talent-scaled work seconds while carrying exact remainders.
pub fn experience_day(
    config: &ValleyConfig,
    before: &ExperienceState,
    worked: &[i64],
    learn: Talents,
) -> ExperienceState {
    let per_million = i128::from(fade_per_million(config));
    let divisor = i128::from(config.days_per_year) * 1_000;
    let len = before.experience.len();
    let mut experience = Vec::with_capacity(len);
    let mut fade_remainder = Vec::with_capacity(len);
    let mut gain_remainder = Vec::with_capacity(len);
    for slot in 0..len {
        let secs = i128::from(before.experience[slot]);
        let fading = secs * per_million + i128::from(before.fade_remainder[slot]);
        let faded = secs - fading.div_euclid(1_000_000);
        let gaining = i128::from(worked[slot]) * 365 * i128::from(learn_at(learn, slot))
            + i128::from(before.gain_remainder[slot]);
        experience.push((faded + gaining.div_euclid(divisor)) as i64);
        fade_remainder.push(fading.rem_euclid(1_000_000) as i64);
        gain_remainder.push(gaining.rem_euclid(divisor) as i64);
    }
    ExperienceState {
        experience,
        fade_remainder,
        gain_remainder,
    }
}

/// Starting experience for a founder scaled by their own learning rates and known techniques.
pub fn founder_experience(config: &ValleyConfig, learn: Talents, known: u32) -> ExperienceState {
    let hours = |value: i32, per_mille: i32| -> i64 {
        ((i128::from(value) * i128::from(SECONDS_PER_HOUR) * i128::from(per_mille))
            .div_euclid(1_000)) as i64
    };
    let mut experience = Vec::with_capacity(TECHNIQUE + config.axe_techniques.len());
    experience.push(hours(config.founder_forage_hours, learn.forage));
    experience.push(hours(config.founder_wood_hours, learn.wood));
    for technique in 0..config.axe_techniques.len() {
        experience.push(if knows(known, technique) {
            hours(config.founder_craft_hours, learn.craft)
        } else {
            0
        });
    }
    let slots = experience.len();
    ExperienceState {
        experience,
        fade_remainder: vec![0; slots],
        gain_remainder: vec![0; slots],
    }
}

/// Complete founder skills initialized at valley creation.
pub fn founder_skills(
    config: &ValleyConfig,
    talents: Talents,
    known: u32,
    work: PerMille,
) -> FounderSkills {
    let learn = learn_of(config, talents);
    let state = founder_experience(config, learn, known);
    let skills = skills_of(config, &state.experience, known, work);
    FounderSkills {
        talents,
        learn,
        state,
        ideas: known,
        known,
        practiced_today: 0,
        skills,
        craft_today: vec![0; config.axe_techniques.len()],
    }
}

/// Seconds worked today ordered by experience slot (`forage`, `gather`, then each technique).
pub fn worked_today(seconds_today: TaskSeconds, craft_today: &[i64]) -> Vec<i64> {
    let mut out = Vec::with_capacity(TECHNIQUE + craft_today.len());
    out.push(seconds_today.forage);
    out.push(seconds_today.gather);
    out.extend_from_slice(craft_today);
    out
}

/// Midnight skill tick for one living person, updating experience, rates, and clearing daily counters.
pub fn skill_day(config: &ValleyConfig, person: &mut SkillState, minute: Minute) -> SkillsEvent {
    let worked = worked_today(person.seconds_today, &person.craft_today);
    let experience_before = person.experience.clone();
    let before = ExperienceState {
        experience: person.experience.clone(),
        fade_remainder: person.fade_remainder.clone(),
        gain_remainder: person.gain_remainder.clone(),
    };
    let next = experience_day(config, &before, &worked, person.learn);
    let work = age_factors(config, age_milli(config, person.birth_minute, minute)).work;
    let skills = skills_of(config, &next.experience, person.ideas, work);
    person.experience = next.experience.clone();
    person.fade_remainder = next.fade_remainder;
    person.gain_remainder = next.gain_remainder;
    person.skills = skills.clone();
    person.work_per_mille = work;
    person.seconds_today = no_task_seconds();
    person.craft_today = vec![0; config.axe_techniques.len()];
    person.practiced_today = 0;
    SkillsEvent {
        minute,
        forager_id: person.id,
        worked,
        experience_before,
        experience: next.experience,
        skills,
    }
}

/// Chance per mille that an axe attempt succeeds at `proficiency` (half at `attempt_half_percent` above floor).
#[inline]
pub fn success_of(config: &ValleyConfig, proficiency: i32) -> i32 {
    let d = i128::from((proficiency - config.skill_floor_percent).max(0));
    let half = i128::from(config.attempt_half_percent);
    ((1_000 * d * d).div_euclid(d * d + half * half)) as i32
}

/// Grants the idea of `technique` and updates its proficiency from current experience.
pub fn gain_idea(
    config: &ValleyConfig,
    ideas: &mut u32,
    experience: &[i64],
    proficiency: &mut [i32],
    technique: usize,
) {
    *ideas |= 1u32 << technique;
    if let Some(slot) = proficiency.get_mut(technique) {
        *slot = proficiency_of(config, experience, technique);
    }
}

/// Whether a person could invent `technique`: no idea yet, and prerequisite known (if any).
#[inline]
pub fn thinkable(config: &ValleyConfig, ideas: u32, known: u32, technique: usize) -> bool {
    let needs = config.axe_techniques[technique].needs;
    !has_idea(ideas, technique) && needs.is_none_or(|req| knows(known, req))
}

/// Chance per million of inventing a thinkable technique after `seconds` of axe work.
#[inline]
pub fn invent_chance(config: &ValleyConfig, openness_invent: PerMille, seconds: i64) -> i32 {
    let num = i128::from(seconds)
        * i128::from(config.invent_per_million_per_hour)
        * 365
        * i128::from(openness_invent.0);
    let den = i128::from(SECONDS_PER_HOUR) * i128::from(config.days_per_year) * 1_000;
    (num.div_euclid(den) as i32).min(1_000_000)
}

/// Borrowed person fields updated by [`invent_after`].
pub struct InventTarget<'a> {
    pub forager_id: usize,
    pub openness_invent: PerMille,
    pub ideas: &'a mut u32,
    pub known: u32,
    pub experience: &'a [i64],
    pub proficiency: &'a mut [i32],
}

/// After a stint of `seconds` of axe work, draws once per thinkable technique from the `Invent` stream.
pub fn invent_after(
    config: &ValleyConfig,
    target: InventTarget<'_>,
    seconds: i64,
    minute: Minute,
) -> Vec<IdeaEvent> {
    if seconds <= 0 {
        return Vec::new();
    }
    let chance = invent_chance(config, target.openness_invent, seconds);
    let mut state = derive_stream_seed(
        config.seed,
        StreamKind::Invent {
            minute,
            forager_id: target.forager_id as u32,
        },
    );
    let mut events = Vec::new();
    for t in 0..config.axe_techniques.len() {
        if !thinkable(config, *target.ideas, target.known, t) {
            continue;
        }
        let (value, next) = random_int(state, 1_000_000);
        state = next;
        let draw = value as i32;
        if draw >= chance {
            continue;
        }
        gain_idea(
            config,
            target.ideas,
            target.experience,
            target.proficiency,
            t,
        );
        events.push(IdeaEvent {
            minute,
            forager_id: target.forager_id,
            technique: t,
            how: IdeaSource::Invented,
            from_id: None,
            seconds,
            chance,
            draw,
        });
    }
    events
}

/// Daily free-time practice budget in minutes scaled by conscientiousness.
#[inline]
pub fn practice_budget(config: &ValleyConfig, conscientiousness_practice: PerMille) -> i64 {
    ((i128::from(config.practice_minutes_per_day.0) * i128::from(conscientiousness_practice.0))
        .div_euclid(1_000)) as i64
}

/// Structural consistency checks on one person's talents, experience, ideas, practice, and axes.
pub fn skill_violations(
    config: &ValleyConfig,
    person: &SkillState,
    making: Option<MakingCheck>,
    axe_technique: Option<usize>,
    spare_axe_technique: Option<usize>,
) -> Vec<String> {
    let mut errors = Vec::new();
    let tech_count = config.axe_techniques.len();
    let slots = TECHNIQUE + tech_count;
    let valid_counts = |values: &[i64], len: usize, below: Option<i64>| {
        values.len() == len
            && values
                .iter()
                .all(|&v| v >= 0 && below.is_none_or(|lim| v < lim))
    };

    if person.learn != learn_of(config, person.talents) {
        errors.push(format!("person {}: talent and learning differ", person.id));
    }
    if !valid_counts(&person.experience, slots, None)
        || !valid_counts(&person.fade_remainder, slots, Some(1_000_000))
        || !valid_counts(
            &person.gain_remainder,
            slots,
            Some(i64::from(config.days_per_year) * 1_000),
        )
    {
        errors.push(format!("person {}: invalid experience", person.id));
    }
    let all = (1u32 << tech_count) - 1;
    if (person.ideas & !all) != 0 || (person.known & !person.ideas) != 0 || !knows(person.known, 0)
    {
        errors.push(format!(
            "person {}: impossible ideas or techniques known",
            person.id
        ));
    }
    if person.practiced_today < 0
        || person.practiced_today > practice_budget(config, person.conscientiousness_practice)
    {
        errors.push(format!(
            "person {}: practised more than their budget",
            person.id
        ));
    }

    let expected = skills_of(
        config,
        &person.experience,
        person.ideas,
        person.work_per_mille,
    );
    for (name, matches) in [
        (
            "forageSkill",
            person.skills.forage_skill == expected.forage_skill,
        ),
        ("woodSkill", person.skills.wood_skill == expected.wood_skill),
        (
            "craftSkill",
            person.skills.craft_skill == expected.craft_skill,
        ),
        (
            "proficiency",
            person.skills.proficiency == expected.proficiency,
        ),
        (
            "forageRate",
            person.skills.forage_rate == expected.forage_rate,
        ),
        ("nutRate", person.skills.nut_rate == expected.nut_rate),
        ("fishRate", person.skills.fish_rate == expected.fish_rate),
        ("woodRate", person.skills.wood_rate == expected.wood_rate),
    ] {
        if !matches {
            errors.push(format!(
                "person {}: {name} differs from experience",
                person.id
            ));
        }
    }

    if !valid_counts(&person.craft_today, tech_count, None)
        || person.craft_today.iter().sum::<i64>() != person.seconds_today.make
    {
        errors.push(format!(
            "person {}: craft seconds differ from making seconds",
            person.id
        ));
    }
    for technique in [
        making.map(|m| m.technique),
        axe_technique,
        spare_axe_technique,
    ]
    .into_iter()
    .flatten()
    {
        if technique >= tech_count {
            errors.push(format!("person {}: an axe has no technique", person.id));
        }
    }
    if let Some(m) = making {
        if !has_idea(person.ideas, m.technique) {
            errors.push(format!(
                "person {}: making an axe by a technique not among their ideas",
                person.id
            ));
        }
        if !knows(person.known, m.technique) && !m.practice {
            errors.push(format!(
                "person {}: an untried technique attempted outside practice",
                person.id
            ));
        }
        let limit = if m.break_at >= 0 {
            m.break_at
        } else {
            m.needed
        };
        if !(m.worked >= 0 && m.worked <= limit && m.break_at <= m.needed) {
            errors.push(format!(
                "person {}: an axe in progress past its end",
                person.id
            ));
        }
    }
    errors
}

/// Validates skill, technique, and talent-rule settings on `config`.
pub fn skill_config_errors(config: &ValleyConfig) -> Vec<String> {
    let mut errors = Vec::new();
    if !(config.skill_floor_percent >= 1
        && config.skill_floor_percent <= config.skill_ceiling_percent)
    {
        errors.push("Skills must satisfy 1 <= skill_floor_percent <= skill_ceiling_percent".into());
    }
    if !(config.transfer_per_mille.0 >= 0 && config.transfer_per_mille.0 <= 1_000) {
        errors.push("transfer_per_mille must be from 0 to 1,000".into());
    }
    for (name, val) in [
        ("founder_forage_hours", config.founder_forage_hours),
        ("founder_wood_hours", config.founder_wood_hours),
        ("founder_craft_hours", config.founder_craft_hours),
    ] {
        if val < 0 {
            errors.push(format!("{name} must not be negative"));
        }
    }
    for (name, val) in [
        (
            "founder_tranchet_per_mille",
            config.founder_tranchet_per_mille.0,
        ),
        (
            "founder_ground_per_mille",
            config.founder_ground_per_mille.0,
        ),
    ] {
        if !(0..=1_000).contains(&val) {
            errors.push(format!("{name} must be from 0 to 1,000"));
        }
    }
    let invent_safe = config.invent_per_million_per_hour >= 0
        && 86_400i64
            .checked_mul(i64::from(config.invent_per_million_per_hour))
            .and_then(|v| v.checked_mul(365))
            .and_then(|v| v.checked_mul(3_000))
            .is_some();
    if !invent_safe {
        errors.push(
            "invent_per_million_per_hour must be non-negative and keep a day of work exact".into(),
        );
    }
    if !(0..=1_440).contains(&config.practice_minutes_per_day.0) {
        errors.push("practice_minutes_per_day must be from 0 to 1,440".into());
    }
    let bad_techniques = config.axe_techniques.iter().enumerate().any(|(idx, tech)| {
        tech.name != TECHNIQUE_NAMES[idx]
            || tech.hours <= 0
            || tech.logs <= 0
            || tech.needs.is_some_and(|n| n >= idx)
            || (idx == 0 && tech.needs.is_some())
    });
    if bad_techniques {
        errors.push(
            "axe_techniques must be flaked, tranchet and ground in order, each needing an earlier one or none".into(),
        );
    }
    let rule = config.talent_rule;
    if rule.low < 1 || rule.low > rule.high || i64::from(rule.effect).checked_mul(3_000).is_none() {
        errors.push("Invalid talent_rule".into());
    } else {
        let high_days = i64::from(rule.high + 999) / 1_000;
        let lifetime = (100i64 * 365 * 86_400).checked_mul(high_days);
        let half_denom = (i64::from(config.experience_half_years) * 8).max(1);
        let per_million = (693_147 + half_denom - 1) / half_denom;
        let span = i64::from(config.skill_ceiling_percent - config.skill_floor_percent);
        let fits = lifetime
            .and_then(|l| l.checked_mul(per_million))
            .and_then(|v| v.checked_add(1_000_000))
            .is_some()
            && lifetime.and_then(|l| l.checked_mul(span)).is_some()
            && (86_400i64 * 365)
                .checked_mul(i64::from(rule.high))
                .and_then(|v| v.checked_add(365_000))
                .is_some();
        if !fits {
            errors.push("A lifetime of experience exceeds exact integer limits".into());
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nature::{BodyDraw, Personality, Sex, derive_nature};
    use crate::units::{Cm, Kg};

    const NONE: [i64; 5] = [0, 0, 0, 0, 0];
    const AVG: Talents = Talents {
        forage: 1_000,
        wood: 1_000,
        craft: 1_000,
    };

    fn fresh(experience: [i64; 5]) -> ExperienceState {
        ExperienceState {
            experience: experience.to_vec(),
            fade_remainder: vec![0; 5],
            gain_remainder: vec![0; 5],
        }
    }

    #[test]
    fn power_law_curve_shows_diminishing_returns_without_reaching_ceiling() {
        let c = ValleyConfig::default();
        assert_eq!(skill_of(&c, 0, 300), 50);
        assert_eq!(skill_of(&c, 300 * SECONDS_PER_HOUR, 300), 100);
        assert!(skill_of(&c, 1_000_000_000_000, 300) < 150);
        let gains: Vec<i32> = (0..4)
            .map(|block| {
                skill_of(&c, (block + 1) * 300 * SECONDS_PER_HOUR, 300)
                    - skill_of(&c, block * 300 * SECONDS_PER_HOUR, 300)
            })
            .collect();
        for i in 1..gains.len() {
            assert!(gains[i] < gains[i - 1]);
        }
    }

    #[test]
    fn halves_unused_experience_in_ten_years_at_90_and_365_days_per_year() {
        let base = ValleyConfig::default();
        for dpy in [90, 365] {
            let c = ValleyConfig {
                days_per_year: dpy,
                ..base.clone()
            };
            let mut state = fresh([1_000_000_000, 0, 0, 0, 0]);
            for _ in 0..(10 * dpy) {
                state = experience_day(&c, &state, &NONE, AVG);
            }
            let diff = (state.experience[0] - 500_000_000).abs();
            assert!(diff < 5_000_000, "dpy={dpy} exp={}", state.experience[0]);
        }
    }

    #[test]
    fn anchors_experience_to_year_scales_by_talent_and_transfers_craft() {
        let c = ValleyConfig::default();
        let worked = [SECONDS_PER_HOUR, 0, 0, 0, 0];
        let gain = |dpy: i32, learn: Talents| {
            let cfg = ValleyConfig {
                days_per_year: dpy,
                ..c.clone()
            };
            experience_day(&cfg, &fresh(NONE), &worked, learn).experience[0]
        };
        let g90 = gain(90, AVG);
        let g365 = gain(365, AVG);
        assert!((g90 * 90 - g365 * 365).abs() <= 365);

        let talented = learn_of(
            &c,
            Talents {
                forage: 1_000,
                wood: 0,
                craft: 0,
            },
        );
        assert_eq!(talented.forage, 1_250);
        assert_eq!(gain(365, talented), (g365 * 5) / 4);
        assert_eq!(
            founder_experience(&c, talented, 1).experience[0],
            (founder_experience(&c, AVG, 1).experience[0] * 5) / 4
        );

        let hours = 200 * SECONDS_PER_HOUR;
        let from_ground = proficiency_of(&c, &[0, 0, 0, 0, hours], 1);
        assert!(from_ground > proficiency_of(&c, &NONE, 1));
        assert!(from_ground < proficiency_of(&c, &[0, 0, 0, hours, 0], 1));
    }

    #[test]
    fn success_invention_openness_and_practice_budget_match_life17() {
        let c = ValleyConfig::default();
        assert_eq!(success_of(&c, 50), 0);
        assert_eq!(success_of(&c, 63), 428);
        assert_eq!(success_of(&c, 120), 956);

        let mut sure = c.clone();
        sure.invent_per_million_per_hour = 1_000_000;
        let exp = [0i64; 5];
        let mut ideas = 1u32;
        let mut prof = vec![50, 0, 0];
        let events = invent_after(
            &sure,
            InventTarget {
                forager_id: 0,
                openness_invent: PerMille(1_000),
                ideas: &mut ideas,
                known: 1,
                experience: &exp,
                proficiency: &mut prof,
            },
            3_600,
            Minute(600),
        );
        assert_eq!(
            events
                .iter()
                .map(|e| (e.technique, e.how))
                .collect::<Vec<_>>(),
            vec![(1, IdeaSource::Invented), (2, IdeaSource::Invented)]
        );
        assert_eq!(ideas, 7);
        assert_eq!(prof[2], proficiency_of(&c, &exp, 2));

        let mut chain = sure.clone();
        chain.axe_techniques[2].needs = Some(1);
        let mut ideas2 = 1u32;
        let mut prof2 = vec![50, 0, 0];
        let events2 = invent_after(
            &chain,
            InventTarget {
                forager_id: 0,
                openness_invent: PerMille(1_000),
                ideas: &mut ideas2,
                known: 1,
                experience: &exp,
                proficiency: &mut prof2,
            },
            3_600,
            Minute(600),
        );
        assert_eq!(
            events2.iter().map(|e| e.technique).collect::<Vec<_>>(),
            vec![1]
        );

        let c1 = invent_chance(&c, PerMille(1_000), 3_600);
        let c2 = invent_chance(&c, PerMille(2_000), 3_600);
        assert!((c2 - 2 * c1).abs() <= 1);

        let nature = |openness: i32, conscientiousness: i32| {
            derive_nature(
                &c,
                &BodyDraw {
                    sex: Sex::Male,
                    adult_height_cm: Cm(165),
                    adult_weight_kg: Kg(60),
                    adult_grip_kg: Kg(31),
                    age_milli: 18_000,
                    pregnant: false,
                    traits: Personality {
                        openness,
                        conscientiousness,
                        ..Personality::default()
                    },
                },
            )
        };
        assert_eq!(
            [
                nature(-1_000, 0).openness_invent.0,
                nature(0, 0).openness_invent.0,
                nature(1_000, 0).openness_invent.0,
            ],
            [0, 1_000, 2_000]
        );
        assert_eq!(
            practice_budget(&c, nature(0, 1_000).conscientiousness_practice),
            105
        );
        assert_eq!(
            practice_budget(&c, nature(0, -2_000).conscientiousness_practice),
            0
        );
        assert!(skill_config_errors(&c).is_empty());
    }

    #[test]
    fn skill_violations_catch_inconsistent_rates_ideas_and_making_attempts() {
        let c = ValleyConfig::default();
        let fs = founder_skills(
            &c,
            Talents {
                forage: 0,
                wood: 0,
                craft: 0,
            },
            1,
            PerMille(1_000),
        );
        let mut person = SkillState {
            id: 0,
            birth_minute: Minute(0),
            talents: fs.talents,
            learn: fs.learn,
            experience: fs.state.experience,
            fade_remainder: fs.state.fade_remainder,
            gain_remainder: fs.state.gain_remainder,
            ideas: fs.ideas,
            known: fs.known,
            practiced_today: fs.practiced_today,
            craft_today: fs.craft_today,
            seconds_today: no_task_seconds(),
            skills: fs.skills,
            openness_invent: PerMille(1_000),
            conscientiousness_practice: PerMille(1_000),
            work_per_mille: PerMille(1_000),
        };
        assert!(skill_violations(&c, &person, None, None, None).is_empty());

        person.skills.forage_skill += 1;
        assert!(
            skill_violations(&c, &person, None, None, None)
                .iter()
                .any(|e| e.contains("forageSkill differs"))
        );
        person.skills.forage_skill -= 1;

        person.known = 4;
        assert!(
            skill_violations(&c, &person, None, None, None)
                .iter()
                .any(|e| e.contains("impossible ideas or techniques known"))
        );
        person.known = 1;

        person.practiced_today = 1_441;
        assert!(
            skill_violations(&c, &person, None, None, None)
                .iter()
                .any(|e| e.contains("practised more than their budget"))
        );
        person.practiced_today = 0;

        let bad_making = MakingCheck {
            technique: 2,
            worked: 0,
            needed: 1_000,
            break_at: -1,
            practice: false,
        };
        assert!(
            skill_violations(&c, &person, Some(bad_making), None, None)
                .iter()
                .any(|e| e.contains("not among their ideas"))
        );
    }
}
