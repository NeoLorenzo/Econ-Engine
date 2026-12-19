//! Remembered habitual ways, LRU eviction, recheck rules, and structural validation
//! ported from `archive/ts-browser-life19:src/valley/ways.ts`.

use std::collections::BTreeSet;

use crate::config::ValleyConfig;
use crate::mesh::GROUND_AREA;
use crate::nature::{PersonNature, person_config};
use crate::routes::{
    Knowledge, KnowledgeCache, NavMap, PlanKind, Route, SharedNavScratch, WalkEnergyRates,
    corridor_route_with_rates_scratch, knows, line_corridor, plan_corridor_scratch,
    route_triangle_scratch,
};
use crate::units::{Kg, Minute, PointCm};

/// How a walk's corridor was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WalkPlan {
    Way,
    Joined,
    Straight,
    Steered,
}

/// Immutable corridor of triangles walked between two points `a` and `b`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Way {
    pub id: u64,
    pub a: PointCm,
    pub b: PointCm,
    pub corridor: Vec<usize>,
    pub planned_minute: Minute,
    pub revision: u64,
    pub used_minute: Minute,
}

/// Person's remembered habitual ways and monotonic way ID generator.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WayMemory {
    pub ways: Vec<Way>,
    pub next_way_id: u64,
}

/// A planned walk's route and bookkeeping metadata for [`remember_walk`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkFound {
    pub route: Route,
    pub plan: WalkPlan,
    pub corridor: Option<Vec<usize>>,
    pub way_id: Option<u64>,
    pub drop_id: Option<u64>,
    pub rechecked: bool,
    pub habitual: bool,
    pub from: PointCm,
    pub target: PointCm,
}

/// Remembered way from triangle `first` to `target`: most recently used first, ties by lowest ID.
pub fn way_to(ways: &[Way], first: usize, target: PointCm) -> Option<&Way> {
    let mut best: Option<&Way> = None;
    for way in ways {
        if way.a != target && way.b != target {
            continue;
        }
        if let Some(prev) = best
            && (way.used_minute < prev.used_minute
                || (way.used_minute == prev.used_minute && way.id > prev.id))
        {
            continue;
        }
        if way.corridor.contains(&first) {
            best = Some(way);
        }
    }
    best
}

/// Portion of `way` starting at triangle `first` and ending at `target`.
pub fn way_part(way: &Way, first: usize, target: PointCm) -> Vec<usize> {
    let at = way
        .corridor
        .iter()
        .position(|&t| t == first)
        .expect("first triangle must belong to way");
    if way.b == target {
        way.corridor[at..].to_vec()
    } else {
        way.corridor[..=at].iter().copied().rev().collect()
    }
}

/// True when every triangle in `way` is still walkable and known.
pub fn way_valid(nav: &NavMap, knowledge: &Knowledge, way: &Way) -> bool {
    let mesh = &nav.mesh;
    way.corridor
        .iter()
        .all(|&t| mesh.area[t] == GROUND_AREA && knows(knowledge, t))
}

/// Finds a route corridor to `target`, reusing `kcache` and `shared` scratch buffers.
#[allow(clippy::too_many_arguments)]
pub fn find_walk_scratch(
    nav: &NavMap,
    config: &ValleyConfig,
    nature: &PersonNature,
    minute: Minute,
    from: PointCm,
    knowledge: &Knowledge,
    ways: &[Way],
    target: PointCm,
    habitual: bool,
    load_kg: Kg,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Option<WalkFound> {
    let first = route_triangle_scratch(nav, knowledge, from, None, shared)?;
    let last = route_triangle_scratch(nav, knowledge, target, None, shared)?;
    let personal = person_config(config, nature);
    let rates = WalkEnergyRates::from_nature(nature);

    let make = |corridor: Option<Vec<usize>>,
                plan: WalkPlan,
                way_id: Option<u64>,
                drop_id: Option<u64>,
                rechecked: bool,
                shared: &mut SharedNavScratch| WalkFound {
        route: corridor
            .as_deref()
            .map(|c| {
                corridor_route_with_rates_scratch(
                    nav, &personal, rates, load_kg, c, from, target, shared,
                )
            })
            .unwrap_or_else(Route::empty),
        plan,
        corridor,
        way_id,
        drop_id,
        rechecked,
        habitual,
        from,
        target,
    };

    if from == target {
        return Some(make(None, WalkPlan::Straight, None, None, false, shared));
    }

    let mut drop_id = None;
    let mut rechecked = false;
    if habitual && way_to(ways, first, target).is_some() {
        let way = way_to(ways, first, target).expect("checked");
        let valid = way_valid(nav, knowledge, way);
        rechecked = valid
            && (minute.0 - way.planned_minute.0) >= config.way_recheck_minutes.0
            && way.revision != knowledge.revision;
        if !valid || rechecked {
            drop_id = Some(way.id);
        } else {
            let start = if way.b == target { way.a } else { way.b };
            let plan = if from == start {
                WalkPlan::Way
            } else {
                WalkPlan::Joined
            };
            return Some(make(
                Some(way_part(way, first, target)),
                plan,
                Some(way.id),
                None,
                false,
                shared,
            ));
        }
    }

    let planned = plan_corridor_scratch(nav, knowledge, first, last, from, target, kcache, shared)?;
    let plan = match planned.plan {
        PlanKind::Straight => WalkPlan::Straight,
        PlanKind::Steered => WalkPlan::Steered,
    };
    Some(make(
        Some(planned.corridor),
        plan,
        None,
        drop_id,
        rechecked,
        shared,
    ))
}

/// Finds a route corridor to `target`, reusing a remembered habitual way unless invalid or due
/// for recheck, else planning straight or steered over known ground.
#[allow(clippy::too_many_arguments)]
pub fn find_walk(
    nav: &NavMap,
    config: &ValleyConfig,
    nature: &PersonNature,
    minute: Minute,
    from: PointCm,
    knowledge: &Knowledge,
    ways: &[Way],
    target: PointCm,
    habitual: bool,
    load_kg: Kg,
    cache: Option<&mut KnowledgeCache>,
) -> Option<WalkFound> {
    let mut owned_cache;
    let kcache = match cache {
        Some(c) => c,
        None => {
            owned_cache = KnowledgeCache::default();
            &mut owned_cache
        }
    };
    let mut shared = SharedNavScratch::default();
    find_walk_scratch(
        nav,
        config,
        nature,
        minute,
        from,
        knowledge,
        ways,
        target,
        habitual,
        load_kg,
        kcache,
        &mut shared,
    )
}

/// Updates `memory` after a walk: drops invalidated/rechecked way, refreshes a reused way's LRU
/// timestamp, or remembers a new habitual straight/steered plan while enforcing `ways_remembered`.
pub fn remember_walk(
    config: &ValleyConfig,
    knowledge_revision: u64,
    memory: &mut WayMemory,
    walk: &WalkFound,
    minute: Minute,
) {
    if let Some(drop_id) = walk.drop_id {
        memory.ways.retain(|w| w.id != drop_id);
    }
    if let Some(way_id) = walk.way_id {
        if let Some(way) = memory.ways.iter_mut().find(|w| w.id == way_id) {
            way.used_minute = minute;
        }
        return;
    }
    if walk.habitual
        && let Some(corridor) = &walk.corridor
        && matches!(walk.plan, WalkPlan::Straight | WalkPlan::Steered)
    {
        let a = walk.from;
        let b = walk.target;
        memory
            .ways
            .retain(|w| !((w.a == a && w.b == b) || (w.a == b && w.b == a)));
        let id = memory.next_way_id;
        memory.next_way_id += 1;
        memory.ways.push(Way {
            id,
            a,
            b,
            corridor: corridor.clone(),
            planned_minute: minute,
            revision: knowledge_revision,
            used_minute: minute,
        });
        let limit = config.ways_remembered as usize;
        while memory.ways.len() > limit {
            let stalest_idx = memory
                .ways
                .iter()
                .enumerate()
                .min_by_key(|(_, w)| (w.used_minute, w.id))
                .expect("non-empty ways")
                .0;
            memory.ways.remove(stalest_idx);
        }
    }
}

/// Structural integrity check for a person's remembered ways, covering count limit, knowledge,
/// walkability, triangle adjacency, duplicates, endpoints, and optional straight-line verification.
pub fn way_violations(
    nav: &NavMap,
    config: &ValleyConfig,
    knowledge: &Knowledge,
    ways: &[Way],
    straight_way_id: Option<u64>,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mesh = &nav.mesh;
    if ways.len() > config.ways_remembered as usize {
        errors.push(format!(
            "too many ways remembered: {} > {}",
            ways.len(),
            config.ways_remembered
        ));
    }
    for way in ways {
        if way.corridor.is_empty() {
            errors.push(format!("way {} does not hold its ends", way.id));
            continue;
        }
        let first = way.corridor[0];
        let last = *way.corridor.last().expect("non-empty");
        if crate::routes::route_triangle(nav, knowledge, way.a, None) != Some(first)
            || crate::routes::route_triangle(nav, knowledge, way.b, None) != Some(last)
        {
            errors.push(format!("way {} does not hold its ends", way.id));
        }
        let mut seen = BTreeSet::new();
        for (i, &t) in way.corridor.iter().enumerate() {
            if t >= mesh.triangles || mesh.area[t] != GROUND_AREA || !knows(knowledge, t) {
                errors.push(format!("way {} crosses unknown or wet ground", way.id));
                break;
            }
            if !seen.insert(t) {
                errors.push(format!("way {} holds a triangle twice", way.id));
            }
            if i > 0 {
                let prev = way.corridor[i - 1];
                let adjacent = (0..3).any(|e| mesh.tn[3 * prev + e] == t as i32);
                if !adjacent {
                    errors.push(format!("way {} has a gap", way.id));
                }
            }
        }
        if straight_way_id == Some(way.id) {
            let expected = line_corridor(mesh, first, last, way.a, way.b, |t| {
                mesh.area[t] == GROUND_AREA && knows(knowledge, t)
            });
            if expected.as_deref() != Some(way.corridor.as_slice()) {
                errors.push(format!("way {} is not the line between its ends", way.id));
            }
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nature::{BodyDraw, Personality, Sex, derive_nature};
    use crate::routes::{
        build_nav, corridor_route, piece_chain, piece_of, plan_corridor, route_triangle,
        triangle_point,
    };
    use crate::terrain::generate_terrain;
    use crate::units::Cm;

    const HOME: PointCm = PointCm::new(Cm(1_000), Cm(30_000));
    const THICKET: PointCm = PointCm::new(Cm(61_000), Cm(30_000));

    struct Fixture {
        config: ValleyConfig,
        nature: PersonNature,
        nav: NavMap,
        knowledge: Knowledge,
        ways: WayMemory,
        minute: Minute,
        pos: PointCm,
    }

    impl Fixture {
        fn new() -> Self {
            let config = ValleyConfig::flat_land();
            let nature = derive_nature(
                &config,
                &BodyDraw {
                    sex: Sex::Male,
                    adult_height_cm: Cm(165),
                    adult_weight_kg: config.reference_body_kg,
                    adult_grip_kg: config.reference_grip_kg,
                    traits: Personality::default(),
                    age_milli: 18_000,
                    pregnant: false,
                },
            );
            let terrain = generate_terrain(&config).expect("terrain");
            let ground = terrain.ground.clone();
            let nav = build_nav(&config, &terrain, &ground);
            let mut knowledge = Knowledge::new_empty(nav.mesh.triangles);
            knowledge.fill_all();
            Self {
                config,
                nature,
                nav,
                knowledge,
                ways: WayMemory::default(),
                minute: Minute(0),
                pos: HOME,
            }
        }

        fn walk(&self, to: PointCm, habitual: bool) -> WalkFound {
            find_walk(
                &self.nav,
                &self.config,
                &self.nature,
                self.minute,
                self.pos,
                &self.knowledge,
                &self.ways.ways,
                to,
                habitual,
                Kg(0),
                None,
            )
            .expect("walk")
        }

        fn go(&mut self, to: PointCm, habitual: bool) -> WalkFound {
            let found = self.walk(to, habitual);
            remember_walk(
                &self.config,
                self.knowledge.revision,
                &mut self.ways,
                &found,
                self.minute,
            );
            found
        }

        fn forget(&mut self, pred: impl Fn(i32, i32) -> bool) {
            for t in 0..self.nav.mesh.triangles {
                if pred(self.nav.mesh.cx[t], self.nav.mesh.cy[t]) {
                    self.knowledge.forget_triangle(t);
                }
            }
            self.knowledge.revision += 1;
            self.knowledge.fully_known = None;
            self.knowledge.banks_known = None;
        }
    }

    #[test]
    fn walks_remembered_way_again_and_back_the_other_way() {
        let mut fx = Fixture::new();
        let first = fx.go(THICKET, true);
        assert_eq!(first.plan, WalkPlan::Straight);
        assert_eq!(fx.ways.ways.len(), 1);
        let again = fx.go(THICKET, true);
        assert_eq!(again.plan, WalkPlan::Way);
        assert_eq!(again.corridor, first.corridor);

        fx.pos = THICKET;
        let back = fx.go(HOME, true);
        assert_eq!(back.plan, WalkPlan::Way);
        let mut rev = first.corridor.expect("corridor");
        rev.reverse();
        assert_eq!(back.corridor, Some(rev));
        assert_eq!(fx.ways.ways.len(), 1);
    }

    #[test]
    fn joins_a_way_part_way_but_plans_afresh_from_off_it() {
        let mut fx = Fixture::new();
        let corridor = fx.go(THICKET, true).corridor.expect("corridor");
        let middle_idx = corridor.len() >> 1;
        let middle = corridor[middle_idx];
        fx.pos = triangle_point(&fx.nav.mesh, middle);
        let joined = fx.walk(THICKET, true);
        assert_eq!(joined.plan, WalkPlan::Joined);
        assert_eq!(joined.corridor.as_deref(), Some(&corridor[middle_idx..]));

        let off = (0..3)
            .map(|e| fx.nav.mesh.tn[3 * middle + e])
            .find(|&t| t >= 0 && !corridor.contains(&(t as usize)))
            .expect("off triangle") as usize;
        fx.pos = triangle_point(&fx.nav.mesh, off);
        assert!(matches!(
            fx.walk(THICKET, true).plan,
            WalkPlan::Straight | WalkPlan::Steered
        ));
    }

    #[test]
    fn keeps_way_until_day_passed_and_new_ground_seen() {
        let mut fx = Fixture::new();
        fx.forget(|x, y| x > 29_000 && x < 31_000 && y > 12_000 && y < 50_000);
        let long = fx.go(THICKET, true);
        fx.knowledge.fill_all();
        fx.minute = Minute(fx.minute.0 + 600);
        assert_eq!(fx.walk(THICKET, true).plan, WalkPlan::Way);
        fx.minute = Minute(fx.minute.0 + 840);
        let rechecked = fx.go(THICKET, true);
        assert!(rechecked.rechecked);
        assert!(rechecked.route.minutes < long.route.minutes);
        assert_eq!(fx.ways.ways.len(), 1);
        fx.minute = Minute(fx.minute.0 + 2_000);
        assert_eq!(fx.walk(THICKET, true).plan, WalkPlan::Way);
    }

    #[test]
    fn forgets_least_recently_used_way_and_replaces_same_ends() {
        let mut fx = Fixture::new();
        fx.config.ways_remembered = 2;
        let targets = [
            THICKET,
            PointCm::new(Cm(61_000), Cm(60_000)),
            PointCm::new(Cm(30_000), Cm(70_000)),
        ];
        for target in targets {
            fx.go(target, true);
            fx.minute = Minute(fx.minute.0 + 10);
        }
        assert_eq!(
            fx.ways.ways.iter().map(|w| w.b).collect::<Vec<_>>(),
            targets[1..].to_vec()
        );
        fx.go(targets[1], true);
        fx.pos = targets[2];
        fx.minute = Minute(fx.minute.0 + 2_000);
        fx.knowledge.revision += 1;
        fx.go(HOME, true);
        assert_eq!(fx.ways.ways.len(), 2);
    }

    #[test]
    fn keeps_same_corridor_under_load_at_slower_pace() {
        let mut fx = Fixture::new();
        let corridor = fx.go(THICKET, true).corridor.expect("corridor");
        let light = corridor_route(&fx.nav, &fx.config, Kg(0), &corridor, HOME, THICKET);
        let heavy = corridor_route(&fx.nav, &fx.config, Kg(25), &corridor, HOME, THICKET);
        let light_tris: Vec<_> = light.segments.iter().map(|s| s.triangle).collect();
        let heavy_tris: Vec<_> = heavy.segments.iter().map(|s| s.triangle).collect();
        assert_eq!(heavy_tris, light_tris);
        assert!(heavy.time_units > light.time_units);
    }

    #[test]
    fn new_plans_handle_straight_steered_vertex_pieces_and_chunk_links() {
        let fx = Fixture::new();
        let first = route_triangle(&fx.nav, &fx.knowledge, HOME, None).unwrap();
        let last = route_triangle(&fx.nav, &fx.knowledge, THICKET, None).unwrap();
        let straight = plan_corridor(&fx.nav, &fx.knowledge, first, last, HOME, THICKET).unwrap();
        assert_eq!(straight.plan, PlanKind::Straight);
        assert_eq!(
            Some(straight.corridor),
            line_corridor(&fx.nav.mesh, first, last, HOME, THICKET, |_| true)
        );

        // A line passing through a vertex counts as blocked and steers instead.
        let vt = route_triangle(
            &fx.nav,
            &fx.knowledge,
            PointCm::new(Cm(30_000), Cm(30_000)),
            None,
        )
        .unwrap();
        let v = fx.nav.mesh.tv[3 * vt] as usize;
        let vf = PointCm::new(Cm(fx.nav.mesh.vx[v] - 1_500), Cm(fx.nav.mesh.vy[v] - 700));
        let vt_end = PointCm::new(Cm(fx.nav.mesh.vx[v] + 1_500), Cm(fx.nav.mesh.vy[v] + 700));
        let v_plan = plan_corridor(
            &fx.nav,
            &fx.knowledge,
            route_triangle(&fx.nav, &fx.knowledge, vf, None).unwrap(),
            route_triangle(&fx.nav, &fx.knowledge, vt_end, None).unwrap(),
            vf,
            vt_end,
        )
        .unwrap();
        assert_eq!(v_plan.plan, PlanKind::Steered);

        // Steer round a wall of unknown ground across the line.
        let mut wall_fx = Fixture::new();
        wall_fx.forget(|x, y| x > 9_000 && x < 11_000 && y < 70_000);
        let wf = PointCm::new(Cm(1_000), Cm(10_000));
        let wt = PointCm::new(Cm(30_000), Cm(10_000));
        let steered = plan_corridor(
            &wall_fx.nav,
            &wall_fx.knowledge,
            route_triangle(&wall_fx.nav, &wall_fx.knowledge, wf, None).unwrap(),
            route_triangle(&wall_fx.nav, &wall_fx.knowledge, wt, None).unwrap(),
            wf,
            wt,
        )
        .unwrap();
        assert_eq!(steered.plan, PlanKind::Steered);
        assert!(
            steered
                .corridor
                .iter()
                .all(|&t| knows(&wall_fx.knowledge, t))
        );
        assert!(
            steered
                .corridor
                .iter()
                .any(|&t| wall_fx.nav.mesh.cy[t] > 70_000)
        );
        let unique: BTreeSet<_> = steered.corridor.iter().copied().collect();
        assert_eq!(unique.len(), steered.corridor.len());

        // Splits a chunk into separate pieces where known ground is disconnected.
        let left = route_triangle(&wall_fx.nav, &wall_fx.knowledge, wf, None).unwrap();
        let right = route_triangle(
            &wall_fx.nav,
            &wall_fx.knowledge,
            PointCm::new(Cm(15_000), Cm(10_000)),
            None,
        )
        .unwrap();
        let below = route_triangle(
            &wall_fx.nav,
            &wall_fx.knowledge,
            PointCm::new(Cm(1_000), Cm(2_000)),
            None,
        )
        .unwrap();
        assert_eq!(wall_fx.nav.mesh.chunk[left], wall_fx.nav.mesh.chunk[right]);
        assert_ne!(
            piece_of(&wall_fx.nav, &wall_fx.knowledge, left),
            piece_of(&wall_fx.nav, &wall_fx.knowledge, right)
        );
        assert_eq!(
            piece_of(&wall_fx.nav, &wall_fx.knowledge, left),
            piece_of(&wall_fx.nav, &wall_fx.knowledge, below)
        );

        // Crosses into the next piece via the crossing nearest the line to the target.
        let mut gap_fx = Fixture::new();
        gap_fx.forget(|x, y| {
            x > 18_000 && x < 22_000 && (4_000..20_000).contains(&y) && !(y > 12_000 && y < 16_000)
        });
        let gf = PointCm::new(Cm(5_000), Cm(10_000));
        let gt = PointCm::new(Cm(35_000), Cm(10_000));
        let g_plan = plan_corridor(
            &gap_fx.nav,
            &gap_fx.knowledge,
            route_triangle(&gap_fx.nav, &gap_fx.knowledge, gf, None).unwrap(),
            route_triangle(&gap_fx.nav, &gap_fx.knowledge, gt, None).unwrap(),
            gf,
            gt,
        )
        .unwrap();
        assert_eq!(g_plan.plan, PlanKind::Steered);
        let crossing: Vec<_> = g_plan
            .corridor
            .into_iter()
            .filter(|&t| gap_fx.nav.mesh.cx[t] > 18_000 && gap_fx.nav.mesh.cx[t] < 22_000)
            .collect();
        assert!(!crossing.is_empty());
        assert!(
            crossing
                .iter()
                .all(|&t| gap_fx.nav.mesh.cy[t] > 12_000 && gap_fx.nav.mesh.cy[t] < 16_000)
        );

        // Goes round an obstacle inside one piece without leaving it.
        let mut box_fx = Fixture::new();
        box_fx.forget(|x, y| x > 8_000 && x < 12_000 && y > 8_000 && y < 12_000);
        let bf = PointCm::new(Cm(2_000), Cm(10_000));
        let bt = PointCm::new(Cm(18_000), Cm(10_000));
        let b_first = route_triangle(&box_fx.nav, &box_fx.knowledge, bf, None).unwrap();
        let b_last = route_triangle(&box_fx.nav, &box_fx.knowledge, bt, None).unwrap();
        let b_piece = piece_of(&box_fx.nav, &box_fx.knowledge, b_first);
        assert_eq!(
            piece_chain(&box_fx.nav, &box_fx.knowledge, b_first, b_last),
            Some(vec![b_piece as usize])
        );
        let b_plan =
            plan_corridor(&box_fx.nav, &box_fx.knowledge, b_first, b_last, bf, bt).unwrap();
        assert_eq!(b_plan.plan, PlanKind::Steered);
        assert!(
            b_plan
                .corridor
                .iter()
                .all(|&t| piece_of(&box_fx.nav, &box_fx.knowledge, t) == b_piece)
        );

        // Steers between two pieces of one chunk through the next chunk.
        let mut split_fx = Fixture::new();
        split_fx.forget(|x, y| x > 9_000 && x < 11_000 && y < 21_000);
        let sf = PointCm::new(Cm(1_000), Cm(5_000));
        let st = PointCm::new(Cm(15_000), Cm(5_000));
        let s_first = route_triangle(&split_fx.nav, &split_fx.knowledge, sf, None).unwrap();
        let s_last = route_triangle(&split_fx.nav, &split_fx.knowledge, st, None).unwrap();
        assert_eq!(
            split_fx.nav.mesh.chunk[s_first],
            split_fx.nav.mesh.chunk[s_last]
        );
        let s_plan =
            plan_corridor(&split_fx.nav, &split_fx.knowledge, s_first, s_last, sf, st).unwrap();
        assert_eq!(s_plan.plan, PlanKind::Steered);
        assert!(
            s_plan
                .corridor
                .iter()
                .any(|&t| split_fx.nav.mesh.chunk[t] != split_fx.nav.mesh.chunk[s_first])
        );

        // Links chunks only across ground known on both sides.
        let mut cut_fx = Fixture::new();
        cut_fx.forget(|x, _| x > 14_000 && x < 26_000);
        let cf = route_triangle(&cut_fx.nav, &cut_fx.knowledge, HOME, None).unwrap();
        let ct = route_triangle(&cut_fx.nav, &cut_fx.knowledge, THICKET, None).unwrap();
        assert_eq!(piece_chain(&cut_fx.nav, &cut_fx.knowledge, cf, ct), None);
    }

    #[test]
    fn checker_rejects_invalid_ways() {
        let mut fx = Fixture::new();
        let _ = fx.go(THICKET, true);
        assert_eq!(
            way_violations(
                &fx.nav,
                &fx.config,
                &fx.knowledge,
                &fx.ways.ways,
                Some(fx.ways.ways[0].id)
            ),
            Vec::<String>::new()
        );

        // Unknown triangle
        let mut bad_know = fx.knowledge.clone();
        bad_know.forget_triangle(fx.ways.ways[0].corridor[1]);
        let errs = way_violations(&fx.nav, &fx.config, &bad_know, &fx.ways.ways, None);
        assert!(
            errs.iter()
                .any(|e| e.contains("crosses unknown or wet ground"))
        );

        // Gap
        let mut gapped = fx.ways.ways[0].clone();
        gapped.corridor.remove(1);
        let errs = way_violations(&fx.nav, &fx.config, &fx.knowledge, &[gapped], None);
        assert!(
            errs.iter()
                .any(|e| e.contains("has a gap") || e.contains("does not hold its ends"))
        );

        // Too many ways
        let mut tight_cfg = fx.config.clone();
        tight_cfg.ways_remembered = 0;
        let errs = way_violations(&fx.nav, &tight_cfg, &fx.knowledge, &fx.ways.ways, None);
        assert!(errs.iter().any(|e| e.contains("too many ways")));

        // Duplicate triangle and off straight line
        let mut dup = fx.ways.ways[0].clone();
        let c0 = dup.corridor[0];
        let c1 = dup.corridor[1];
        dup.corridor.insert(2, c0);
        dup.corridor.insert(3, c1);
        let dup_id = dup.id;
        let errs = way_violations(&fx.nav, &fx.config, &fx.knowledge, &[dup], Some(dup_id));
        assert!(errs.iter().any(|e| e.contains("holds a triangle twice")));
        assert!(
            errs.iter()
                .any(|e| e.contains("is not the line between its ends"))
        );
    }
}
