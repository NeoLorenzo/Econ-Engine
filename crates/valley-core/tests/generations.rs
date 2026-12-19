//! Stage F generation tests ported from `archive/ts-browser-life19:src/valley/generations.test.ts`.

use valley_core::calendar::day_of;
use valley_core::clock::{WakeEntry, WakeKind, WakePhase, WakeQueue};
use valley_core::config::ValleyConfig;
use valley_core::engine::{
    DeathCause, DeathEvent, ValleyEvent, ValleyState, clone_valley, create_valley, step_valley,
};
use valley_core::forager::{decide_task, in_range};
use valley_core::growth::{age_milli, age_years};
use valley_core::invariants::{check_interval_invariants, check_valley_invariants};
use valley_core::kin::{are_kin_foragers, can_walk, carrier_of, fire_warms, relatedness_of};
use valley_core::layout::draw_birth_minutes;
use valley_core::lifecycle::{
    birth_due, can_conceive, deliver, nature_at, pregnancy_days, set_nature,
};
use valley_core::nature::Sex;
use valley_core::nursing::{feed_children, milk_only, wants_feed};
use valley_core::stores::DependentChild;
use valley_core::tasks::{ActionReason, TaskKind};
use valley_core::ties::{NO_TIE, Tie, put_tie};
use valley_core::units::{Cm, Kcal, Kg, MINUTES_PER_DAY, Minute, Ml, PointCm};

fn no_deaths_config(founders: i32) -> ValleyConfig {
    let mut cfg = ValleyConfig::flat_land();
    cfg.founders = founders;
    cfg.scattered = false;
    cfg.death_per_million_by_age = [0; 111];
    cfg
}

fn state_at(minute: i64, cfg: ValleyConfig) -> ValleyState {
    let mut s = create_valley(cfg).expect("create valley");
    s.minute = Minute(minute);
    s.queue = WakeQueue::new();
    for id in 0..s.foragers.len() {
        s.foragers[id].memory.own_knowledge().fill_all();
        s.foragers[id].last_wake_minute = Minute(minute);
        s.queue.schedule(WakeEntry::new(
            Minute(minute),
            WakePhase::Person,
            id as u32,
            WakeKind::End,
        ));
    }
    let next_hour = (minute.div_euclid(60) + 1) * 60;
    s.queue.schedule(WakeEntry::new(
        Minute(next_hour),
        WakePhase::World,
        0,
        WakeKind::World,
    ));
    s
}

fn aged(s: &mut ValleyState, id: usize, milli: i32) {
    let year_min = i64::from(s.config.days_per_year) * MINUTES_PER_DAY;
    let delta = (i128::from(milli) * i128::from(year_min) + 999).div_euclid(1_000) as i64;
    let midnight = s.minute.0 - s.minute.0.rem_euclid(MINUTES_PER_DAY);
    s.foragers[id].birth_minute = Minute(midnight - delta);
    let nat = nature_at(&s.config, &s.foragers[id], s.minute);
    set_nature(&mut s.foragers[id], nat, s.minute);
    let max_e = s.foragers[id].nature.reserve_max_kcal;
    if s.foragers[id].energy_kcal > max_e {
        s.foragers[id].energy_kcal = max_e;
    }
}

fn family(people: i32, minute: i64) -> ValleyState {
    let mut s = state_at(minute, no_deaths_config(people));
    let home = s.foragers[0].hearth;
    for id in 0..s.foragers.len() {
        let sex = if id == 0 {
            Sex::Female
        } else if id == 1 {
            Sex::Male
        } else {
            s.foragers[id].nature.sex
        };
        let (h, w, g) = match sex {
            Sex::Female => (
                s.config.woman_height_cm,
                s.config.woman_weight_kg,
                s.config.woman_grip_kg,
            ),
            Sex::Male => (
                s.config.man_height_cm,
                s.config.man_weight_kg,
                s.config.man_grip_kg,
            ),
        };
        let mut draw = s.foragers[id].nature.body_draw();
        draw.sex = sex;
        draw.adult_height_cm = h;
        draw.adult_weight_kg = w;
        draw.adult_grip_kg = g;
        let nat = valley_core::nature::derive_nature(&s.config, &draw);
        set_nature(&mut s.foragers[id], nat, s.minute);
        aged(&mut s, id, 25_000 + 2_000 * id as i32);
        s.foragers[id].position = home;
        s.foragers[id].hearth = home;
        s.foragers[id].energy_kcal = s.foragers[id].nature.reserve_max_kcal;
        s.foragers[id].water_deficit_ml = Ml::ZERO;
    }
    s.foragers[0].partner_id = Some(1);
    s.foragers[1].partner_id = Some(0);
    // Keep founders aligned to the exact conservation ledger after manual fixture edits.
    s.totals.initial_kcal = s.food_stock.iter().map(|&v| i64::from(v)).sum::<i64>()
        + s.fish_kcal
        + s.foragers
            .iter()
            .map(|p| i64::from(p.energy_kcal.0))
            .sum::<i64>();
    s
}

fn spawn_child(s: &mut ValleyState, mother_id: usize, father_id: usize, milli: i32) -> usize {
    let prev_task = s.foragers[mother_id].task.take();
    let day = day_of(s.minute);
    s.foragers[mother_id].pregnancy = Some(valley_core::engine::Pregnancy { day, father_id });
    let born = deliver(s, mother_id, s.minute);
    s.foragers[mother_id].task = prev_task;
    let kid = born.forager_id;
    aged(s, kid, milli);
    s.foragers[kid].last_fed_minute = -1;
    kid
}

#[test]
fn ages_and_founder_birth_minutes_match_stream_across_year_lengths() {
    for dpy in [90, 365, 8] {
        let cfg = ValleyConfig {
            days_per_year: dpy,
            ..ValleyConfig::default()
        };
        let birth = Minute(-(2 * i64::from(dpy) + i64::from(dpy).div_euclid(4)) * MINUTES_PER_DAY);
        let expected =
            2_000 + (1_000 * (i64::from(dpy).div_euclid(4))).div_euclid(i64::from(dpy)) as i32;
        assert_eq!(age_milli(&cfg, birth, Minute::ZERO), expected);
        assert_eq!(age_years(expected), 2);
    }

    let s = create_valley(ValleyConfig::default()).expect("default valley");
    let expected_births = draw_birth_minutes(&s.config);
    let actual_births: Vec<Minute> = s.foragers.iter().map(|p| p.birth_minute).collect();
    assert_eq!(actual_births, expected_births);
    let (first, last) = s.config.founder_age_years;
    for p in &s.foragers {
        let years = age_years(age_milli(&s.config, p.birth_minute, Minute::ZERO));
        assert!(years >= first && years <= last);
    }
}

#[test]
fn growth_scales_child_body_and_enforces_range_limit() {
    let mut s = family(2, 10 * MINUTES_PER_DAY + 600);
    let kid = spawn_child(&mut s, 0, 1, 0);
    for years in [0, 5, 12] {
        aged(&mut s, kid, years * 1_000);
        let w = i64::from(s.config.growth_by_age.weight[years as usize].0);
        let adult_w = i64::from(s.foragers[kid].nature.adult_weight_kg.0);
        assert_eq!(
            s.foragers[kid].nature.weight_kg,
            Kg(((adult_w * w).div_euclid(1_000)).max(1) as i32)
        );
        assert_eq!(
            s.foragers[kid].nature.reserve_max_kcal,
            Kcal(((i64::from(s.config.reserve_max_kcal.0) * w).div_euclid(1_000)) as i32)
        );
        assert!(s.foragers[kid].nature.load_capacity_kg < s.foragers[0].nature.load_capacity_kg);
    }
    aged(&mut s, kid, 4_000);
    let home = s.foragers[kid].hearth;
    let far = PointCm::new(Cm(home.x.0 + 100_000), home.y);
    assert!(!in_range(&s.foragers[kid], far));
    assert!(in_range(&s.foragers[0], far));
}

#[test]
fn carrier_priority_and_non_walker_task_work() {
    let mut s = family(3, 10 * MINUTES_PER_DAY + 600);
    let baby = spawn_child(&mut s, 0, 1, 200);
    let aunt = 2;
    assert!(!can_walk(&s.config, &s.foragers[baby]));
    assert_eq!(
        carrier_of(&s.config, &s.foragers, &s.foragers[baby]),
        Some(0)
    );
    s.foragers[0].alive = false;
    assert_eq!(
        carrier_of(&s.config, &s.foragers, &s.foragers[baby]),
        Some(1)
    );
    s.foragers[1].alive = false;
    // Aunt 2 is unrelated founder -> no carrier.
    assert_eq!(carrier_of(&s.config, &s.foragers, &s.foragers[baby]), None);
    // Make person 2 the mother of mother 0 (grandmother of baby).
    s.foragers[0].mother_id = Some(aunt);
    assert_eq!(
        carrier_of(&s.config, &s.foragers, &s.foragers[baby]),
        Some(aunt)
    );
    assert!(are_kin_foragers(
        &s.foragers,
        &s.foragers[baby],
        &s.foragers[aunt]
    ));
    assert_eq!(
        relatedness_of(&s.foragers, &s.foragers[baby], &s.foragers[aunt]),
        250
    );

    let view = s.local_view_of(baby, s.minute);
    assert_eq!(decide_task(&view).reason, ActionReason::WaitingToBeCarried);
}

#[test]
fn nursing_transfers_milk_and_water_conserving_both_ledgers() {
    let mut s = family(2, 10 * MINUTES_PER_DAY + 600);
    let baby = spawn_child(&mut s, 0, 1, 250);
    assert!(milk_only(&s.config, &s.foragers[baby], s.minute));
    s.foragers[baby].energy_kcal = Kcal(s.foragers[baby].nature.hungry_below_kcal.0 - 500);
    s.foragers[baby].hungry = true;
    s.foragers[baby].water_deficit_ml = Ml(400);
    s.foragers[baby].last_wake_minute = s.minute;
    s.foragers[baby].task = None;

    assert!(wants_feed(&s, &s.foragers[baby], s.minute));
    let e_before = s.foragers[0].energy_kcal.0 + s.foragers[baby].energy_kcal.0;
    let w_before = s.foragers[0].water_deficit_ml.0 + s.foragers[baby].water_deficit_ml.0;

    let now = s.minute;
    let (events, waiting) = feed_children(&mut s, 0, now);
    assert_eq!(events.len(), 1);
    assert_eq!(waiting, vec![baby]);
    assert!(events[0].kcal > Kcal::ZERO);
    assert!(events[0].water_ml > Ml::ZERO);
    assert_eq!(
        s.foragers[0].energy_kcal.0 + s.foragers[baby].energy_kcal.0,
        e_before
    );
    assert_eq!(
        s.foragers[0].water_deficit_ml.0 + s.foragers[baby].water_deficit_ml.0,
        w_before
    );
    assert_eq!(s.today.nursed_kcal, i64::from(events[0].kcal.0));
}

#[test]
fn conception_pregnancy_birth_and_parental_fire_warmth() {
    let mut s = family(2, 20 * MINUTES_PER_DAY);
    let preg_days = pregnancy_days(&s.config);
    let due_minute = Minute((20 + preg_days) * MINUTES_PER_DAY);
    s.foragers[0].pregnancy = Some(valley_core::engine::Pregnancy {
        day: 20,
        father_id: 1,
    });
    assert!(!birth_due(
        &s.config,
        &s.foragers[0],
        Minute(due_minute.0 - MINUTES_PER_DAY)
    ));
    assert!(birth_due(&s.config, &s.foragers[0], due_minute));

    let mom_before = s.foragers[0].energy_kcal;
    let now = s.minute;
    let born = deliver(&mut s, 0, now);
    assert_eq!(s.foragers[0].energy_kcal.0, mom_before.0 - born.kcal.0);
    assert_eq!(s.foragers[born.forager_id].energy_kcal, born.kcal);
    assert!(s.foragers[0].pregnancy.is_none());
    assert_eq!(s.foragers[born.forager_id].group_id, s.foragers[0].group_id);

    // Check ungrouped parental fire warmth sharing.
    let child_id = born.forager_id;
    s.foragers[0].group_id = None;
    s.foragers[child_id].group_id = None;
    s.foragers[0].warm = true;
    s.foragers[child_id].warm = false;
    assert!(fire_warms(&s.foragers, &s.groups, &s.foragers[child_id]));

    // Check conception blocked while nursing infant < amenorrhea_milli_years.
    s.foragers[0].energy_kcal = s.foragers[0].nature.fecund_reserve_kcal;
    s.foragers[child_id].last_fed_minute = s.minute.0 - 60;
    assert!(!can_conceive(&s, &s.foragers[0], s.minute));
    let _ = DependentChild {
        birth_minute: s.foragers[child_id].birth_minute,
        weight_kg: s.foragers[child_id].nature.weight_kg,
        work_per_mille: s.foragers[child_id].nature.work_per_mille,
    };
}

#[test]
fn non_kin_pair_but_kin_never_pair() {
    let mut s = family(2, 10 * MINUTES_PER_DAY + 600);
    s.foragers[0].partner_id = None;
    s.foragers[1].partner_id = None;
    let cap = s.config.ties_remembered as usize;
    let fam = s.config.pair_familiarity_minutes.0;
    put_tie(
        &mut s.foragers[0].ties,
        cap,
        1,
        Tie {
            familiarity: fam,
            ..NO_TIE
        },
    );
    put_tie(
        &mut s.foragers[1].ties,
        cap,
        0,
        Tie {
            familiarity: fam,
            ..NO_TIE
        },
    );
    let next = step_valley(&s, Minute(s.minute.0 + 1));
    assert_eq!(next.foragers[0].partner_id, Some(1));
    assert_eq!(next.foragers[1].partner_id, Some(0));
}

#[test]
fn interval_invariant_checker_accepts_valid_day_and_rejects_corrupted_events() {
    let mut s = family(2, 30 * MINUTES_PER_DAY + 600);
    let baby = spawn_child(&mut s, 0, 1, 250);
    let preg_days = pregnancy_days(&s.config);
    s.foragers[0].pregnancy = Some(valley_core::engine::Pregnancy {
        day: 30 - preg_days + 1,
        father_id: 1,
    });
    let updated = nature_at(&s.config, &s.foragers[0], s.minute);
    set_nature(&mut s.foragers[0], updated, s.minute);

    let before = clone_valley(&s);
    let after = step_valley(&s, Minute(31 * MINUTES_PER_DAY + 600));
    assert!(
        after
            .last_interval
            .iter()
            .any(|e| matches!(e, ValleyEvent::Born(_)))
    );
    assert!(
        after
            .last_interval
            .iter()
            .any(|e| matches!(e, ValleyEvent::Fed(_)))
    );
    assert_eq!(check_valley_invariants(&after), Ok(()));
    assert_eq!(check_interval_invariants(&before, &after), Ok(()));

    // Reject negative feed & wrong mother.
    let mut bad_feed = clone_valley(&after);
    for ev in &mut bad_feed.last_interval {
        if let ValleyEvent::Fed(f) = ev {
            f.kcal = Kcal(-5);
            f.mother_id = 1;
        }
    }
    let errs = check_interval_invariants(&before, &bad_feed).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("impossible feed")));

    // Reject baby on milk eating solid food.
    let mut bad_eat = clone_valley(&after);
    for ev in &mut bad_eat.last_interval {
        if let ValleyEvent::TaskEnd(t) = ev
            && t.forager_id == baby
        {
            t.ate_kcal = Some(10);
        }
    }
    let errs = check_interval_invariants(&before, &bad_eat).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.message.contains("a baby on milk ate"))
    );

    // Reject carried away from carrier's walk if a carried start exists.
    if after
        .last_interval
        .iter()
        .any(|e| matches!(e, ValleyEvent::TaskStart(t) if t.task.kind == TaskKind::Carried))
    {
        let mut bad_carried = clone_valley(&after);
        for ev in &mut bad_carried.last_interval {
            if let ValleyEvent::TaskStart(t) = ev
                && t.task.kind == TaskKind::Carried
            {
                t.task.route_id = Some(999_999);
            }
        }
        let errs = check_interval_invariants(&before, &bad_carried).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("carried away from their carrier's walk"))
        );
    }

    // Reject wrongly grown body.
    let mut bad_body = clone_valley(&after);
    bad_body.foragers[baby].nature.age_milli += 1_000;
    let errs = check_interval_invariants(&before, &bad_body).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.message.contains("grown body differs"))
    );

    // Reject kin pairing, birth without pregnancy, bogus illness death.
    let mut bad_misc = clone_valley(&after);
    bad_misc
        .last_interval
        .push(ValleyEvent::Paired(valley_core::ties::PairedEvent {
            minute: Minute(after.minute.0 - 60),
            forager_id: 0,
            other_id: baby,
        }));
    bad_misc.last_interval.push(ValleyEvent::Death(DeathEvent {
        minute: Minute(31 * MINUTES_PER_DAY),
        forager_id: 1,
        second: 0,
        cause: DeathCause::Illness,
        draw: Some(1),
        age_milli: 27_000,
    }));
    let mut not_pregnant = clone_valley(&before);
    not_pregnant.foragers[0].pregnancy = None;
    let errs = check_interval_invariants(&not_pregnant, &bad_misc).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.message.contains("impossible pairing"))
    );
    assert!(
        errs.iter()
            .any(|e| e.message.contains("birth with no pregnancy"))
    );
    assert!(
        errs.iter()
            .any(|e| e.message.contains("Wrong death minute or cause"))
    );
}
