//! Bank memory, KD-tree spatial indexing, and branch-and-bound nearest-bank search
//! ported from `archive/ts-browser-life19:src/valley/bankSearch.ts`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::config::ValleyConfig;
use crate::geometry::distance;
use crate::mesh::GroundMesh;
use crate::routes::{
    BankMemory, Knowledge, KnowledgeCache, NavMap, cached_height, estimate_minutes,
    known_components, route_triangle,
};
use crate::units::{Cm, Minute, PointCm};

/// Spatial KD-tree node over shore access banks, carrying each subtree's minimum ground height.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankTree {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub height: i32,
    pub points: Option<Vec<BankMemory>>,
    /// Ground height at each point in `points`, in the same order.
    pub heights: Option<Vec<i32>>,
    pub left: Option<Box<BankTree>>,
    pub right: Option<Box<BankTree>>,
}

/// Complete bank index across all water bodies and per individual `body_id`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BankIndex {
    pub all: Option<BankTree>,
    pub bodies: BTreeMap<i32, BankTree>,
}

/// Builds a deterministic KD-tree over `points` (leaf size `<= 12`, splitting `x`/`y` by depth).
pub fn index_banks(points: &[BankMemory], mesh: &GroundMesh) -> BankIndex {
    let mut height_cache = BTreeMap::new();
    let mut build = |mut list: Vec<BankMemory>| -> Option<BankTree> {
        build_tree(&mut list, 0, mesh, &mut height_cache)
    };

    let mut by_body: BTreeMap<i32, Vec<BankMemory>> = BTreeMap::new();
    for &p in points {
        by_body.entry(p.body_id).or_default().push(p);
    }

    let all = build(points.to_vec());
    let mut bodies = BTreeMap::new();
    for (id, list) in by_body {
        if let Some(tree) = build(list) {
            bodies.insert(id, tree);
        }
    }
    BankIndex { all, bodies }
}

fn build_tree(
    list: &mut [BankMemory],
    depth: usize,
    mesh: &GroundMesh,
    height_cache: &mut BTreeMap<(i32, i32), i32>,
) -> Option<BankTree> {
    if list.is_empty() {
        return None;
    }
    let mut x0 = i32::MAX;
    let mut y0 = i32::MAX;
    let mut x1 = i32::MIN;
    let mut y1 = i32::MIN;
    let mut height = i32::MAX;
    for p in list.iter() {
        x0 = x0.min(p.point.x.0);
        x1 = x1.max(p.point.x.0);
        y0 = y0.min(p.point.y.0);
        y1 = y1.max(p.point.y.0);
        let h = cached_height(mesh, p.point, height_cache);
        height = height.min(h);
    }
    if list.len() <= 12 {
        let mut points = Vec::with_capacity(list.len());
        let mut heights = Vec::with_capacity(list.len());
        for p in list.iter() {
            heights.push(cached_height(mesh, p.point, height_cache));
            points.push(*p);
        }
        return Some(BankTree {
            x0,
            y0,
            x1,
            y1,
            height,
            points: Some(points),
            heights: Some(heights),
            left: None,
            right: None,
        });
    }
    if depth & 1 == 1 {
        list.sort_by_key(|p| (p.point.y.0, p.id));
    } else {
        list.sort_by_key(|p| (p.point.x.0, p.id));
    }
    let middle = list.len() >> 1;
    let (left_slice, right_slice) = list.split_at_mut(middle);
    let left = build_tree(left_slice, depth + 1, mesh, height_cache).map(Box::new);
    let right = build_tree(right_slice, depth + 1, mesh, height_cache).map(Box::new);
    Some(BankTree {
        x0,
        y0,
        x1,
        y1,
        height,
        points: None,
        heights: None,
        left,
        right,
    })
}

/// Copy-on-write set of remembered banks with incrementally maintained known body IDs.
///
/// Cloning shares the underlying `Arc` collections in O(1); learning a new bank clones
/// once before mutation so earlier snapshots are never modified.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BankMemorySet {
    banks: Arc<BTreeMap<usize, BankMemory>>,
    body_ids: Arc<Vec<i32>>,
    body_seen: Arc<BTreeSet<i32>>,
}

impl BankMemorySet {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.banks.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.banks.is_empty()
    }

    #[inline]
    pub fn contains(&self, id: usize) -> bool {
        self.banks.contains_key(&id)
    }

    #[inline]
    pub fn get(&self, id: usize) -> Option<&BankMemory> {
        self.banks.get(&id)
    }

    pub fn values(&self) -> impl Iterator<Item = &BankMemory> {
        self.banks.values()
    }

    /// True when `self` and `other` still share the exact same underlying map allocation.
    #[inline]
    pub fn shares_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.banks, &other.banks)
    }

    /// Bodies of all known banks in the order each body's first bank was learned.
    #[inline]
    pub fn known_bodies(&self) -> &[i32] {
        &self.body_ids
    }

    #[inline]
    pub fn known_body_set(&self) -> &BTreeSet<i32> {
        &self.body_seen
    }

    pub fn clear(&mut self) {
        self.banks = Arc::new(BTreeMap::new());
        self.body_ids = Arc::new(Vec::new());
        self.body_seen = Arc::new(BTreeSet::new());
    }

    /// Inserts or updates `memory`, copying shared storage once if needed.
    /// Returns `true` when `memory.id` was previously unknown.
    pub fn learn(&mut self, memory: BankMemory) -> bool {
        let was_known = self.banks.contains_key(&memory.id);
        Arc::make_mut(&mut self.banks).insert(memory.id, memory);
        if !was_known && !self.body_seen.contains(&memory.body_id) {
            Arc::make_mut(&mut self.body_seen).insert(memory.body_id);
            Arc::make_mut(&mut self.body_ids).push(memory.body_id);
        }
        !was_known
    }
}

/// Candidate access bank paired with its estimated travel duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankCandidate {
    pub bank: BankMemory,
    pub minutes: Minute,
}

/// Per-person memoization cache for [`nearest_banks`], invalidated on position, knowledge, or bank changes.
#[derive(Debug, Clone, Default)]
pub struct BankQueryCache {
    position: Option<PointCm>,
    revision: u64,
    bank_count: usize,
    /// Answers keyed by `(speed_cm_per_minute, body_id_or_neg1, count)`.
    answers: BTreeMap<(i32, i32, usize), Vec<BankCandidate>>,
}

impl BankQueryCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.position = None;
        self.answers.clear();
    }
}

#[inline]
fn clamped_point(tree: &BankTree, from: PointCm) -> PointCm {
    PointCm::new(
        Cm(from.x.0.clamp(tree.x0, tree.x1)),
        Cm(from.y.0.clamp(tree.y0, tree.y1)),
    )
}

#[inline]
fn tree_bound(
    config: &ValleyConfig,
    tree: &BankTree,
    from: PointCm,
    from_height: i32,
    speed_cm_per_minute: i32,
) -> Minute {
    estimate_minutes(
        config,
        from,
        clamped_point(tree, from),
        speed_cm_per_minute,
        tree.height - from_height,
    )
}

/// Finds up to `count` nearest known banks reachable through known ground from `from`.
///
/// Branch bounds rely strictly on known candidates' geometry; reachability enforces observed
/// connectivity in `knowledge`.
#[allow(clippy::too_many_arguments)]
pub fn nearest_banks(
    nav: &NavMap,
    config: &ValleyConfig,
    from: PointCm,
    knowledge: &Knowledge,
    known_banks: &BankMemorySet,
    speed_cm_per_minute: i32,
    count: usize,
    body_id: Option<i32>,
    query_cache: Option<&mut BankQueryCache>,
    knowledge_cache: Option<&mut KnowledgeCache>,
) -> Vec<BankCandidate> {
    if count == 0 {
        return Vec::new();
    }
    let key = (speed_cm_per_minute, body_id.unwrap_or(-1), count);
    let cacheable = count < 1_024;
    let mut query_cache = query_cache;
    if let Some(cache) = query_cache.as_deref_mut() {
        if cache.position != Some(from)
            || cache.revision != knowledge.revision
            || cache.bank_count != known_banks.len()
        {
            cache.position = Some(from);
            cache.revision = knowledge.revision;
            cache.bank_count = known_banks.len();
            cache.answers.clear();
        } else if cacheable && let Some(saved) = cache.answers.get(&key) {
            return saved.clone();
        }
    }

    let root = match body_id {
        None => nav.bank_index.all.as_ref(),
        Some(id) => nav.bank_index.bodies.get(&id),
    };
    let Some(root) = root else {
        return Vec::new();
    };
    let Some(anchor) = route_triangle(nav, knowledge, from, None) else {
        return Vec::new();
    };

    let mut owned_kcache;
    let kcache = match knowledge_cache {
        Some(c) => c,
        None => {
            owned_kcache = KnowledgeCache::default();
            &mut owned_kcache
        }
    };
    let components = known_components(nav, knowledge, kcache);
    let home = components.component_of(anchor);
    if home < 0 {
        return Vec::new();
    }
    let from_height = cached_height(&nav.mesh, from, &mut kcache.height_cache);
    let mut results = Vec::with_capacity(count.min(16));

    visit_tree(
        root,
        nav,
        config,
        from,
        from_height,
        knowledge,
        known_banks,
        &components,
        home,
        speed_cm_per_minute,
        count,
        &mut results,
    );

    if cacheable && let Some(cache) = query_cache {
        cache.answers.insert(key, results.clone());
    }
    results
}

#[allow(clippy::too_many_arguments)]
fn visit_tree(
    tree: &BankTree,
    nav: &NavMap,
    config: &ValleyConfig,
    from: PointCm,
    from_height: i32,
    knowledge: &Knowledge,
    known_banks: &BankMemorySet,
    components: &crate::routes::Components,
    home: i32,
    speed_cm_per_minute: i32,
    count: usize,
    results: &mut Vec<BankCandidate>,
) {
    if results.len() == count
        && let Some(last) = results.last()
        && tree_bound(config, tree, from, from_height, speed_cm_per_minute) > last.minutes
    {
        return;
    }

    if let (Some(points), Some(heights)) = (&tree.points, &tree.heights) {
        for (bank, &bank_height) in points.iter().zip(heights.iter()) {
            let Some(memory) = known_banks.get(bank.id) else {
                continue;
            };
            let Some(tri) = route_triangle(nav, knowledge, bank.point, Some(bank.triangle)) else {
                continue;
            };
            if components.component_of(tri) != home {
                continue;
            }
            let minutes = estimate_minutes(
                config,
                from,
                bank.point,
                speed_cm_per_minute,
                bank_height - from_height,
            );
            if results.len() == count
                && let Some(last) = results.last()
                && (minutes > last.minutes || (minutes == last.minutes && bank.id > last.bank.id))
            {
                continue;
            }
            results.push(BankCandidate {
                bank: *memory,
                minutes,
            });
            results.sort_by_key(|entry| (entry.minutes, entry.bank.id));
            if results.len() > count {
                results.pop();
            }
        }
        return;
    }

    let (Some(a), Some(b)) = (&tree.left, &tree.right) else {
        return;
    };
    let ba = tree_bound(config, a, from, from_height, speed_cm_per_minute);
    let bb = tree_bound(config, b, from, from_height, speed_cm_per_minute);
    if ba <= bb {
        visit_tree(
            a,
            nav,
            config,
            from,
            from_height,
            knowledge,
            known_banks,
            components,
            home,
            speed_cm_per_minute,
            count,
            results,
        );
        visit_tree(
            b,
            nav,
            config,
            from,
            from_height,
            knowledge,
            known_banks,
            components,
            home,
            speed_cm_per_minute,
            count,
            results,
        );
    } else {
        visit_tree(
            b,
            nav,
            config,
            from,
            from_height,
            knowledge,
            known_banks,
            components,
            home,
            speed_cm_per_minute,
            count,
            results,
        );
        visit_tree(
            a,
            nav,
            config,
            from,
            from_height,
            knowledge,
            known_banks,
            components,
            home,
            speed_cm_per_minute,
            count,
            results,
        );
    }
}

/// 32x32 square grid over all banks, listing water body IDs whose bank bounding boxes meet each cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyGrid {
    pub x0: i32,
    pub y0: i32,
    pub size_cm: i32,
    pub columns: usize,
    pub cells: Vec<Vec<i32>>,
}

/// Builds the 32x32 [`BodyGrid`] for a [`BankIndex`].
pub fn build_body_grid(bank_index: &BankIndex) -> BodyGrid {
    const COLUMNS: usize = 32;
    let Some(all) = &bank_index.all else {
        return BodyGrid {
            x0: 0,
            y0: 0,
            size_cm: 1,
            columns: COLUMNS,
            cells: vec![Vec::new(); COLUMNS * COLUMNS],
        };
    };
    let span = i64::from(all.x1 - all.x0).max(i64::from(all.y1 - all.y0)) + 1;
    let size_cm = 1.max((span + COLUMNS as i64 - 1) / COLUMNS as i64) as i32;
    let mut cells = vec![Vec::new(); COLUMNS * COLUMNS];
    let cell = |v: i32, origin: i32| -> usize {
        (COLUMNS - 1).min(((v - origin).div_euclid(size_cm)).max(0) as usize)
    };
    for (&body_id, tree) in &bank_index.bodies {
        let r0 = cell(tree.y0, all.y0);
        let r1 = cell(tree.y1, all.y0);
        let c0 = cell(tree.x0, all.x0);
        let c1 = cell(tree.x1, all.x0);
        for row in r0..=r1 {
            for col in c0..=c1 {
                cells[row * COLUMNS + col].push(body_id);
            }
        }
    }
    BodyGrid {
        x0: all.x0,
        y0: all.y0,
        size_cm,
        columns: COLUMNS,
        cells,
    }
}

/// Returns the precomputed [`BodyGrid`] stored on `nav`.
#[inline]
pub fn body_grid(nav: &NavMap) -> &BodyGrid {
    &nav.body_grid
}

/// Straight-line lower bound from `from` to the box around `body_id`'s banks, or `None` if it has no banks.
pub fn body_distance_bound(nav: &NavMap, from: PointCm, body_id: i32) -> Option<Cm> {
    let tree = nav.bank_index.bodies.get(&body_id)?;
    Some(distance(from, clamped_point(tree, from)))
}

/// Lower bound in minutes from `from` to any bank of `body_id`, or `None` if it has no banks.
pub fn body_minutes_bound(
    nav: &NavMap,
    config: &ValleyConfig,
    from: PointCm,
    speed_cm_per_minute: i32,
    body_id: i32,
) -> Option<Minute> {
    let tree = nav.bank_index.bodies.get(&body_id)?;
    let mut height_cache = BTreeMap::new();
    let from_height = cached_height(&nav.mesh, from, &mut height_cache);
    Some(tree_bound(
        config,
        tree,
        from,
        from_height,
        speed_cm_per_minute,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::banks::build_banks;
    use crate::routes::build_nav;
    use crate::terrain::generate_terrain;
    use crate::water::derive_water;

    fn test_lake_nav() -> (ValleyConfig, NavMap, Knowledge, BankMemorySet) {
        let config = ValleyConfig::flat_land();
        let mut terrain = generate_terrain(&config).expect("terrain");
        let cells = terrain.cells;
        let mut bed = vec![0i32; cells * cells];
        for x in 1..=40 {
            bed[cells + x] = -100;
        }
        let mut water = derive_water(
            cells,
            terrain.cell_cm,
            &bed,
            config.river_catchment_m2.into(),
            config.river_depth_cm,
        )
        .expect("water");
        let shore = build_banks(&water, &terrain.height);
        for (idx, body) in water.bodies.iter_mut().enumerate() {
            body.area_m2 = (shore.area2[idx] / 20_000) as i64;
        }
        water.shore = Some(shore);
        terrain.water = water;
        let ground = terrain.ground.clone();
        let nav = build_nav(&config, &terrain, &ground);
        let mut knowledge = Knowledge::new_empty(nav.mesh.triangles);
        knowledge.fill_all();
        let mut known_banks = BankMemorySet::new();
        for &bank in &nav.access_banks {
            known_banks.learn(bank);
        }
        (config, nav, knowledge, known_banks)
    }

    #[test]
    fn matches_exhaustive_estimate_ordering_around_obstructing_water() {
        let (config, nav, knowledge, known_banks) = test_lake_nav();
        let person_pos = PointCm::new(Cm(250), Cm(750));
        let mut kcache = KnowledgeCache::default();
        let components = known_components(&nav, &knowledge, &mut kcache);
        let home =
            components.component_of(route_triangle(&nav, &knowledge, person_pos, None).unwrap());
        let from_h = cached_height(&nav.mesh, person_pos, &mut kcache.height_cache);

        let mut expected: Vec<BankCandidate> = known_banks
            .values()
            .filter(|b| {
                route_triangle(&nav, &knowledge, b.point, Some(b.triangle))
                    .is_some_and(|t| components.component_of(t) == home)
            })
            .map(|&bank| {
                let h = cached_height(&nav.mesh, bank.point, &mut kcache.height_cache);
                BankCandidate {
                    bank,
                    minutes: estimate_minutes(&config, person_pos, bank.point, 7_500, h - from_h),
                }
            })
            .collect();
        expected.sort_by_key(|entry| (entry.minutes, entry.bank.id));
        expected.truncate(3);

        assert_eq!(expected.len(), 3);
        let mut qcache = BankQueryCache::new();
        let actual = nearest_banks(
            &nav,
            &config,
            person_pos,
            &knowledge,
            &known_banks,
            7_500,
            3,
            None,
            Some(&mut qcache),
            Some(&mut kcache),
        );
        assert_eq!(actual, expected);
        // Cached lookup returns identical results.
        let cached = nearest_banks(
            &nav,
            &config,
            person_pos,
            &knowledge,
            &known_banks,
            7_500,
            3,
            None,
            Some(&mut qcache),
            Some(&mut kcache),
        );
        assert_eq!(cached, expected);
    }

    #[test]
    fn updates_after_clone_learns_new_bank_without_mutating_original() {
        let (config, nav, knowledge, mut original) = test_lake_nav();
        let first = nav.access_banks[0];
        let last = *nav.access_banks.last().expect("banks");
        original.clear();
        original.learn(last);

        let mut cloned = original.clone();
        assert!(cloned.shares_with(&original));

        let mut learned = first;
        learned.minute = Minute(0);
        assert!(cloned.learn(learned));
        assert!(!cloned.shares_with(&original));
        assert_eq!(original.len(), 1);
        assert_eq!(cloned.len(), 2);

        let result = nearest_banks(
            &nav,
            &config,
            PointCm::new(Cm(250), Cm(750)),
            &knowledge,
            &cloned,
            7_500,
            3,
            None,
            None,
            None,
        );
        assert_eq!(result.len(), 2);
        assert_eq!(original.known_bodies(), &[last.body_id]);
        assert_eq!(cloned.known_bodies(), &[last.body_id]);
    }

    #[test]
    fn builds_body_grid_and_distance_bounds_for_known_and_missing_bodies() {
        let (config, nav, _, _) = test_lake_nav();
        let body_id = nav.access_banks[0].body_id;
        let from = PointCm::new(Cm(250), Cm(750));
        let grid = body_grid(&nav);
        assert_eq!(grid.columns, 32);
        assert!(grid.cells.iter().any(|c| c.contains(&body_id)));
        assert!(body_distance_bound(&nav, from, body_id).is_some());
        assert!(body_minutes_bound(&nav, &config, from, 7_500, body_id).is_some());
        assert_eq!(body_distance_bound(&nav, from, 999_999), None);
        assert_eq!(
            body_minutes_bound(&nav, &config, from, 7_500, 999_999),
            None
        );
    }
}
