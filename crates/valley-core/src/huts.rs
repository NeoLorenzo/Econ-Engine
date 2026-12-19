//! Hearth huts, parental shelter inheritance, log laying, abandonment, and daily weathering
//! ported from `archive/ts-browser-life19:src/valley/huts.ts`.

use crate::config::ValleyConfig;
use crate::units::{MINUTES_PER_DAY, Minute, PointCm};

/// A hut standing where it was begun, holding its laid logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hut {
    pub id: usize,
    pub builder_id: usize,
    pub position: PointCm,
    pub logs: i32,
    pub begun_minute: Minute,
    /// The minute its builder's hearth moved away from it, or `None`.
    pub abandoned_minute: Option<Minute>,
}

/// Event emitted when a builder's hearth moves away from their hut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbandonEvent {
    pub minute: Minute,
    pub hut_id: usize,
    pub forager_id: usize,
    pub logs: i32,
}

/// Event emitted when a hut loses one log to the weather at midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeatherEvent {
    pub minute: Minute,
    pub hut_id: usize,
    pub logs_after: i32,
}

/// A person's hut while it is assigned.
#[inline]
pub fn hut_of(huts: &[Hut], hut_id: Option<usize>) -> Option<&Hut> {
    hut_id.and_then(|id| huts.get(id))
}

/// Whether `hut_id` stands complete at `hearth`.
#[inline]
pub fn own_hut_whole(
    config: &ValleyConfig,
    huts: &[Hut],
    hut_id: Option<usize>,
    hearth: PointCm,
) -> bool {
    hut_of(huts, hut_id).is_some_and(|hut| hut.logs >= config.hut_logs && hut.position == hearth)
}

/// Whether a person has a whole hut at `hearth` — their own, or a living parent's sharing `hearth` (Life 19).
/// `parent_huts` contains `(hut_id, hearth)` only for living parents.
pub fn hut_whole(
    config: &ValleyConfig,
    huts: &[Hut],
    hut_id: Option<usize>,
    hearth: PointCm,
    parent_huts: &[(Option<usize>, PointCm)],
) -> bool {
    if own_hut_whole(config, huts, hut_id, hearth) {
        return true;
    }
    parent_huts.iter().any(|&(parent_hut, parent_hearth)| {
        parent_hearth == hearth && own_hut_whole(config, huts, parent_hut, parent_hearth)
    })
}

/// IDs of people whose whole hut may shelter `id`: themselves, plus each living parent.
pub fn shelterers(
    id: usize,
    mother_id: Option<usize>,
    father_id: Option<usize>,
    is_living: impl Fn(usize) -> bool,
) -> Vec<usize> {
    let mut out = vec![id];
    for parent_id in [mother_id, father_id].into_iter().flatten() {
        if is_living(parent_id) {
            out.push(parent_id);
        }
    }
    out
}

/// Whether a whole hut shelters a sleeper where they lie (at their hearth, own or parent's).
#[inline]
pub fn sheltered_at(
    config: &ValleyConfig,
    huts: &[Hut],
    position: PointCm,
    hearth: PointCm,
    hut_id: Option<usize>,
    parent_huts: &[(Option<usize>, PointCm)],
) -> bool {
    position == hearth && hut_whole(config, huts, hut_id, hearth, parent_huts)
}

/// Shelter drive: a group member without a whole hut (own or parent's) wants logs.
#[inline]
pub fn wants_logs(
    config: &ValleyConfig,
    huts: &[Hut],
    group_id: Option<usize>,
    hut_id: Option<usize>,
    hearth: PointCm,
    parent_huts: &[(Option<usize>, PointCm)],
) -> bool {
    group_id.is_some() && !hut_whole(config, huts, hut_id, hearth, parent_huts)
}

/// Abandons `hut_id` if the builder's hearth has moved away from where the hut was begun.
pub fn leave_hut_if_moved(
    huts: &mut [Hut],
    forager_id: usize,
    hut_id: &mut Option<usize>,
    hearth: PointCm,
    minute: Minute,
) -> Option<AbandonEvent> {
    let id = (*hut_id)?;
    let hut = huts.get_mut(id)?;
    if hut.position == hearth {
        return None;
    }
    hut.abandoned_minute = Some(minute);
    let logs = hut.logs;
    *hut_id = None;
    Some(AbandonEvent {
        minute,
        hut_id: id,
        forager_id,
        logs,
    })
}

/// A person at their hearth carrying a log lays it in their hut, beginning a new hut if needed.
pub fn lay_log(
    huts: &mut Vec<Hut>,
    forager_id: usize,
    hut_id: &mut Option<usize>,
    position: PointCm,
    hearth: PointCm,
    carried_log: &mut i32,
    minute: Minute,
) -> bool {
    if *carried_log <= 0 || position != hearth {
        return false;
    }
    let id = match *hut_id {
        Some(existing) => existing,
        None => {
            let new_id = huts.len();
            huts.push(Hut {
                id: new_id,
                builder_id: forager_id,
                position: hearth,
                logs: 0,
                begun_minute: minute,
                abandoned_minute: None,
            });
            *hut_id = Some(new_id);
            new_id
        }
    };
    huts[id].logs += *carried_log;
    *carried_log = 0;
    true
}

/// Whether `hut` weathers on `day` (staggered by `builder_id`).
#[inline]
pub fn weathers_on(config: &ValleyConfig, hut: &Hut, day: i64) -> bool {
    (day + hut.builder_id as i64).rem_euclid(i64::from(config.hut_log_days)) == 0
}

/// Midnight pass: every standing or abandoned hut whose day has come loses one log.
pub fn weather_huts(
    config: &ValleyConfig,
    huts: &mut [Hut],
    rotted_logs: &mut i64,
    minute: Minute,
) -> Vec<WeatherEvent> {
    let day = minute.0.div_euclid(MINUTES_PER_DAY);
    let mut events = Vec::new();
    for hut in huts.iter_mut() {
        if hut.logs <= 0 || !weathers_on(config, hut, day) {
            continue;
        }
        hut.logs -= 1;
        *rotted_logs += 1;
        events.push(WeatherEvent {
            minute,
            hut_id: hut.id,
            logs_after: hut.logs,
        });
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::Cm;

    #[test]
    fn lays_logs_weathers_on_staggered_days_and_abandons_when_hearth_moves() {
        let c = ValleyConfig::flat_land();
        let h0 = PointCm::new(Cm(1_000), Cm(1_000));
        let h1 = PointCm::new(Cm(2_000), Cm(1_000));
        let mut huts = Vec::new();
        let mut hut_a = None;
        let mut hut_b = None;
        let mut log = 1;
        let mut rotted = 0i64;

        // Away from hearth lays nothing.
        assert!(!lay_log(
            &mut huts,
            0,
            &mut hut_a,
            h1,
            h0,
            &mut log,
            Minute(600)
        ));
        assert_eq!(log, 1);

        assert!(lay_log(
            &mut huts,
            0,
            &mut hut_a,
            h0,
            h0,
            &mut log,
            Minute(600)
        ));
        assert_eq!(log, 0);
        assert_eq!(huts[0].logs, 1);

        let mut log_b = c.hut_logs;
        assert!(lay_log(
            &mut huts,
            1,
            &mut hut_b,
            h1,
            h1,
            &mut log_b,
            Minute(600)
        ));
        huts[0].logs = c.hut_logs;
        assert!(wants_logs(&c, &huts, Some(0), None, h0, &[]));
        // Living parent sharing hearth shelters child.
        assert!(!wants_logs(&c, &huts, Some(0), None, h0, &[(hut_a, h0)]));
        assert!(sheltered_at(&c, &huts, h0, h0, None, &[(hut_a, h0)]));
        assert!(!sheltered_at(&c, &huts, h1, h0, None, &[(hut_a, h0)]));

        // Day 59 weathers builder 1 (59 + 1 = 60); day 60 weathers builder 0.
        let e59 = weather_huts(&c, &mut huts, &mut rotted, Minute::from_days(59));
        assert_eq!(e59.len(), 1);
        assert_eq!(e59[0].hut_id, 1);
        assert_eq!(
            huts.iter().map(|h| h.logs).collect::<Vec<_>>(),
            vec![23, 22]
        );

        let e60 = weather_huts(&c, &mut huts, &mut rotted, Minute::from_days(60));
        assert_eq!(e60.len(), 1);
        assert_eq!(e60[0].hut_id, 0);
        assert_eq!(
            huts.iter().map(|h| h.logs).collect::<Vec<_>>(),
            vec![22, 22]
        );
        assert_eq!(rotted, 2);

        // Moving hearth abandons hut and leaves abandoned huts still weathering.
        let abandoned =
            leave_hut_if_moved(&mut huts, 0, &mut hut_a, h1, Minute(601)).expect("abandoned");
        assert_eq!(abandoned.hut_id, 0);
        assert_eq!(abandoned.logs, 22);
        assert_eq!(hut_a, None);
        assert_eq!(huts[0].abandoned_minute, Some(Minute(601)));
        assert_eq!(shelterers(2, Some(0), Some(1), |id| id == 0), vec![2, 0]);
    }
}
