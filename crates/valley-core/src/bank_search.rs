//! Bank memory, KD-tree spatial indexing, and branch-and-bound nearest-bank search
//! ported from `archive/ts-browser-life19:src/valley/bankSearch.ts`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::config::ValleyConfig;
use crate::geometry::distance;
use crate::mesh::GroundMesh;
use crate::routes::{
    BankMemory, Knowledge, KnowledgeCache, NavMap, SharedNavScratch, cached_height,
    estimate_minutes, known_components_ref,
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
    /// Dense slot index into `NavMap::access_banks` aligned with `points` (when built from `NavMap`).
    pub slots: Option<Vec<u32>>,
    /// Ground height at each point in `points`, in the same order.
    pub heights: Option<Vec<i32>>,
    pub left: Option<Box<BankTree>>,
    pub right: Option<Box<BankTree>>,
}

/// Flat bounding box for one water body stored in sorted `body_id` order (~80 KB for 3,355 bodies).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyBox {
    pub id: i32,
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub height: i32,
}

/// Complete bank index across all water bodies and per individual `body_id`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BankIndex {
    pub all: Option<BankTree>,
    pub bodies: BTreeMap<i32, BankTree>,
    /// Sorted by `BodyBox::id` so fishing bounds avoid `BTreeMap` pointer chasing without sparse allocation.
    pub body_boxes: Vec<BodyBox>,
}

/// Builds a deterministic KD-tree over `points` (leaf size `<= 12`, splitting `x`/`y` by depth).
pub fn index_banks(points: &[BankMemory], mesh: &GroundMesh) -> BankIndex {
    index_banks_inner(points, mesh, None)
}

/// Builds a deterministic KD-tree carrying dense `NavMap::access_banks` slot indices in leaves.
pub fn index_banks_with_slots(
    points: &[BankMemory],
    mesh: &GroundMesh,
    slot_by_halfedge: &[i32],
) -> BankIndex {
    index_banks_inner(points, mesh, Some(slot_by_halfedge))
}

fn index_banks_inner(
    points: &[BankMemory],
    mesh: &GroundMesh,
    slot_by_halfedge: Option<&[i32]>,
) -> BankIndex {
    let mut height_cache = BTreeMap::new();
    let mut build = |mut list: Vec<BankMemory>| -> Option<BankTree> {
        build_tree(&mut list, 0, mesh, &mut height_cache, slot_by_halfedge)
    };

    let mut by_body: BTreeMap<i32, Vec<BankMemory>> = BTreeMap::new();
    for &p in points {
        by_body.entry(p.body_id).or_default().push(p);
    }

    let all = build(points.to_vec());
    let mut bodies = BTreeMap::new();
    let mut body_boxes: Vec<BodyBox> = Vec::with_capacity(by_body.len());
    for (id, list) in by_body {
        if let Some(tree) = build(list) {
            body_boxes.push(BodyBox {
                id,
                x0: tree.x0,
                y0: tree.y0,
                x1: tree.x1,
                y1: tree.y1,
                height: tree.height,
            });
            bodies.insert(id, tree);
        }
    }
    BankIndex {
        all,
        bodies,
        body_boxes,
    }
}

fn build_tree(
    list: &mut [BankMemory],
    depth: usize,
    mesh: &GroundMesh,
    height_cache: &mut BTreeMap<(i32, i32), i32>,
    slot_by_halfedge: Option<&[i32]>,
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
        let mut slots = slot_by_halfedge.map(|_| Vec::with_capacity(list.len()));
        for p in list.iter() {
            heights.push(cached_height(mesh, p.point, height_cache));
            points.push(*p);
            if let (Some(out), Some(lookup)) = (slots.as_mut(), slot_by_halfedge) {
                let slot = lookup.get(p.id).copied().unwrap_or(-1);
                debug_assert!(slot >= 0);
                out.push(slot as u32);
            }
        }
        return Some(BankTree {
            x0,
            y0,
            x1,
            y1,
            height,
            points: Some(points),
            slots,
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
    let left =
        build_tree(left_slice, depth + 1, mesh, height_cache, slot_by_halfedge).map(Box::new);
    let right =
        build_tree(right_slice, depth + 1, mesh, height_cache, slot_by_halfedge).map(Box::new);
    Some(BankTree {
        x0,
        y0,
        x1,
        y1,
        height,
        points: None,
        slots: None,
        heights: None,
        left,
        right,
    })
}

/// Internal backing storage for [`BankMemorySet`].
///
/// Simulations use the compact `Bitset` representation indexed by `NavMap::access_banks`
/// (~5 KB per person for 42k shore banks instead of ~2 MB of `BTreeMap` nodes).
#[derive(Debug, Clone, PartialEq, Eq)]
enum BankStorage {
    Bitset { bits: Arc<Vec<u64>>, count: usize },
    Map(Arc<BTreeMap<usize, BankMemory>>),
}

impl Default for BankStorage {
    fn default() -> Self {
        Self::Map(Arc::new(BTreeMap::new()))
    }
}

/// Copy-on-write set of remembered banks with incrementally maintained known body IDs.
///
/// Cloning shares the underlying `Arc` collections in O(1); learning a new bank clones
/// once before mutation so earlier snapshots are never modified.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BankMemorySet {
    storage: BankStorage,
    body_ids: Arc<Vec<i32>>,
    body_seen: Arc<BTreeSet<i32>>,
    /// Dense bitset indexed by `BankIndex::body_boxes` slot (~424 B for 3,355 bodies).
    body_slot_bits: Arc<Vec<u64>>,
}

impl BankMemorySet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a compact copy-on-write bitset sized to `bank_count` shore access banks.
    pub fn with_bank_count(bank_count: usize) -> Self {
        let words = (bank_count + 63) >> 6;
        Self {
            storage: BankStorage::Bitset {
                bits: Arc::new(vec![0u64; words]),
                count: 0,
            },
            body_ids: Arc::new(Vec::new()),
            body_seen: Arc::new(BTreeSet::new()),
            body_slot_bits: Arc::new(Vec::new()),
        }
    }

    #[inline]
    pub fn for_nav(nav: &NavMap) -> Self {
        let words = (nav.access_banks.len() + 63) >> 6;
        let bwords = (nav.bank_index.body_boxes.len() + 63) >> 6;
        Self {
            storage: BankStorage::Bitset {
                bits: Arc::new(vec![0u64; words]),
                count: 0,
            },
            body_ids: Arc::new(Vec::new()),
            body_seen: Arc::new(BTreeSet::new()),
            body_slot_bits: Arc::new(vec![0u64; bwords]),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match &self.storage {
            BankStorage::Bitset { count, .. } => *count,
            BankStorage::Map(map) => map.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn contains_slot(&self, slot: usize) -> bool {
        match &self.storage {
            BankStorage::Bitset { bits, .. } => bits
                .get(slot >> 6)
                .is_some_and(|w| ((w >> (slot & 63)) & 1) == 1),
            BankStorage::Map(_) => false,
        }
    }

    #[inline]
    pub fn contains(&self, id: usize) -> bool {
        match &self.storage {
            BankStorage::Map(map) => map.contains_key(&id),
            BankStorage::Bitset { .. } => false,
        }
    }

    #[inline]
    pub fn contains_in(&self, nav: &NavMap, id: usize) -> bool {
        match &self.storage {
            BankStorage::Bitset { .. } => nav
                .bank_slot_by_halfedge
                .get(id)
                .is_some_and(|&slot| slot >= 0 && self.contains_slot(slot as usize)),
            BankStorage::Map(map) => map.contains_key(&id),
        }
    }

    #[inline]
    pub fn get(&self, id: usize) -> Option<&BankMemory> {
        match &self.storage {
            BankStorage::Map(map) => map.get(&id),
            BankStorage::Bitset { .. } => None,
        }
    }

    #[inline]
    pub fn get_in(&self, nav: &NavMap, id: usize) -> Option<BankMemory> {
        match &self.storage {
            BankStorage::Bitset { .. } => {
                let slot = *nav.bank_slot_by_halfedge.get(id)?;
                if slot >= 0 && self.contains_slot(slot as usize) {
                    Some(nav.access_banks[slot as usize])
                } else {
                    None
                }
            }
            BankStorage::Map(map) => map.get(&id).copied(),
        }
    }

    pub fn values(&self) -> impl Iterator<Item = &BankMemory> {
        match &self.storage {
            BankStorage::Map(map) => map.values(),
            BankStorage::Bitset { .. } => {
                panic!("BankMemorySet::values requires Map storage; use for_each_in with &NavMap")
            }
        }
    }

    /// Visits every remembered bank in ascending `bank.id` order (matching `BTreeMap` iteration).
    pub fn for_each_in(&self, nav: &NavMap, mut f: impl FnMut(&BankMemory)) {
        match &self.storage {
            BankStorage::Bitset { bits, .. } => {
                for (wi, &word) in bits.iter().enumerate() {
                    let mut w = word;
                    while w != 0 {
                        let bit = w.trailing_zeros() as usize;
                        let slot = (wi << 6) + bit;
                        if let Some(bank) = nav.access_banks.get(slot) {
                            f(bank);
                        }
                        w &= w - 1;
                    }
                }
            }
            BankStorage::Map(map) => {
                for bank in map.values() {
                    f(bank);
                }
            }
        }
    }

    /// True when `self` and `other` still share the exact same underlying bank storage allocation.
    #[inline]
    pub fn shares_with(&self, other: &Self) -> bool {
        match (&self.storage, &other.storage) {
            (BankStorage::Bitset { bits: a, .. }, BankStorage::Bitset { bits: b, .. }) => {
                Arc::ptr_eq(a, b)
            }
            (BankStorage::Map(a), BankStorage::Map(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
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

    #[inline]
    pub fn contains_body_slot(&self, slot: usize) -> bool {
        self.body_slot_bits
            .get(slot >> 6)
            .is_some_and(|w| ((w >> (slot & 63)) & 1) == 1)
    }

    pub fn clear(&mut self) {
        self.storage = match &self.storage {
            BankStorage::Bitset { bits, .. } => BankStorage::Bitset {
                bits: Arc::new(vec![0u64; bits.len()]),
                count: 0,
            },
            BankStorage::Map(_) => BankStorage::Map(Arc::new(BTreeMap::new())),
        };
        self.body_ids = Arc::new(Vec::new());
        self.body_seen = Arc::new(BTreeSet::new());
        self.body_slot_bits = Arc::new(vec![0u64; self.body_slot_bits.len()]);
    }

    /// Records dense `slot` (`NavMap::access_banks` index) with copy-on-write sharing.
    /// Returns `true` when `slot` was previously unknown.
    #[inline]
    pub fn learn_slot(&mut self, slot: usize, body_id: i32) -> bool {
        let BankStorage::Bitset { bits, count } = &mut self.storage else {
            panic!("learn_slot called on Map-backed BankMemorySet");
        };
        let word_idx = slot >> 6;
        let mask = 1u64 << (slot & 63);
        let was_known = bits.get(word_idx).is_some_and(|w| (w & mask) != 0);
        if was_known {
            return false;
        }
        let owned = Arc::make_mut(bits);
        owned[word_idx] |= mask;
        *count += 1;
        if !self.body_seen.contains(&body_id) {
            Arc::make_mut(&mut self.body_seen).insert(body_id);
            Arc::make_mut(&mut self.body_ids).push(body_id);
        }
        true
    }

    /// Inserts or updates `memory`, copying shared storage once if needed.
    /// Returns `true` when `memory.id` was previously unknown.
    pub fn learn(&mut self, memory: BankMemory) -> bool {
        let BankStorage::Map(map) = &mut self.storage else {
            panic!("learn without NavMap requires Map-backed BankMemorySet");
        };
        let was_known = map.contains_key(&memory.id);
        Arc::make_mut(map).insert(memory.id, memory);
        if !was_known && !self.body_seen.contains(&memory.body_id) {
            Arc::make_mut(&mut self.body_seen).insert(memory.body_id);
            Arc::make_mut(&mut self.body_ids).push(memory.body_id);
        }
        !was_known
    }

    /// Inserts or updates `memory` using `nav` when backed by compact bitset storage.
    pub fn learn_in(&mut self, nav: &NavMap, memory: BankMemory) -> bool {
        match &self.storage {
            BankStorage::Bitset { .. } => {
                let slot = nav.bank_slot_by_halfedge[memory.id];
                debug_assert!(slot >= 0);
                let added = self.learn_slot(slot as usize, memory.body_id);
                if added
                    && let Ok(bslot) = nav
                        .bank_index
                        .body_boxes
                        .binary_search_by_key(&memory.body_id, |b| b.id)
                {
                    let word = bslot >> 6;
                    let bits = Arc::make_mut(&mut self.body_slot_bits);
                    if bits.len() <= word {
                        bits.resize(word + 1, 0);
                    }
                    bits[word] |= 1u64 << (bslot & 63);
                }
                added
            }
            BankStorage::Map(_) => self.learn(memory),
        }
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

/// Finds up to `count` nearest known banks reachable through known ground from `from`,
/// reusing `shared.height_cache` and `knowledge_cache.bank_query`.
#[allow(clippy::too_many_arguments)]
pub fn nearest_banks_scratch(
    nav: &NavMap,
    config: &ValleyConfig,
    from: PointCm,
    knowledge: &Knowledge,
    known_banks: &BankMemorySet,
    speed_cm_per_minute: i32,
    count: usize,
    body_id: Option<i32>,
    knowledge_cache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Vec<BankCandidate> {
    let mut qcache = std::mem::take(&mut knowledge_cache.bank_query);
    let res = nearest_banks_inner(
        nav,
        config,
        from,
        knowledge,
        known_banks,
        speed_cm_per_minute,
        count,
        body_id,
        Some(&mut qcache),
        knowledge_cache,
        shared,
    );
    knowledge_cache.bank_query = qcache;
    res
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
    let mut owned_kcache;
    let kcache = match knowledge_cache {
        Some(c) => c,
        None => {
            owned_kcache = KnowledgeCache::default();
            &mut owned_kcache
        }
    };
    let mut local = kcache.local_scratch.take().unwrap_or_default();
    let res = nearest_banks_inner(
        nav,
        config,
        from,
        knowledge,
        known_banks,
        speed_cm_per_minute,
        count,
        body_id,
        query_cache,
        kcache,
        &mut local,
    );
    kcache.local_scratch = Some(local);
    res
}

#[allow(clippy::too_many_arguments)]
fn nearest_banks_inner(
    nav: &NavMap,
    config: &ValleyConfig,
    from: PointCm,
    knowledge: &Knowledge,
    known_banks: &BankMemorySet,
    speed_cm_per_minute: i32,
    count: usize,
    body_id: Option<i32>,
    mut query_cache: Option<&mut BankQueryCache>,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Vec<BankCandidate> {
    if count == 0 {
        return Vec::new();
    }
    let key = (speed_cm_per_minute, body_id.unwrap_or(-1), count);
    let cacheable = count < 1_024;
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
    let Some(anchor) = crate::routes::route_triangle_scratch(nav, knowledge, from, None, shared)
    else {
        return Vec::new();
    };

    let components = known_components_ref(nav, knowledge, kcache);
    let home = components.component_of(anchor);
    if home < 0 {
        return Vec::new();
    }
    let from_height = cached_height(&nav.mesh, from, &mut shared.height_cache);
    let mut results = Vec::with_capacity(count.min(16));

    visit_tree(
        root,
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
        let slots = tree.slots.as_deref();
        for (idx, (bank, &bank_height)) in points.iter().zip(heights.iter()).enumerate() {
            let memory = match (&known_banks.storage, slots) {
                (BankStorage::Bitset { .. }, Some(sl)) => {
                    if !known_banks.contains_slot(sl[idx] as usize) {
                        continue;
                    }
                    *bank
                }
                _ => match known_banks.get_in(nav, bank.id) {
                    Some(m) => m,
                    None => continue,
                },
            };
            if !crate::routes::knows(knowledge, bank.triangle) {
                continue;
            }
            if components.component_of(bank.triangle) != home {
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
            let cand = BankCandidate {
                bank: memory,
                minutes,
            };
            let pos = results.partition_point(|e| (e.minutes, e.bank.id) <= (minutes, bank.id));
            results.insert(pos, cand);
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
    /// Dense slot indices into `BankIndex::body_boxes` aligned with `cells`.
    pub slot_cells: Vec<Vec<u32>>,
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
            slot_cells: vec![Vec::new(); COLUMNS * COLUMNS],
        };
    };
    let span = i64::from(all.x1 - all.x0).max(i64::from(all.y1 - all.y0)) + 1;
    let size_cm = 1.max((span + COLUMNS as i64 - 1) / COLUMNS as i64) as i32;
    let mut cells = vec![Vec::new(); COLUMNS * COLUMNS];
    let mut slot_cells = vec![Vec::new(); COLUMNS * COLUMNS];
    let cell = |v: i32, origin: i32| -> usize {
        (COLUMNS - 1).min(((v - origin).div_euclid(size_cm)).max(0) as usize)
    };
    for (slot, b) in bank_index.body_boxes.iter().enumerate() {
        let r0 = cell(b.y0, all.y0);
        let r1 = cell(b.y1, all.y0);
        let c0 = cell(b.x0, all.x0);
        let c1 = cell(b.x1, all.x0);
        for row in r0..=r1 {
            for col in c0..=c1 {
                cells[row * COLUMNS + col].push(b.id);
                slot_cells[row * COLUMNS + col].push(slot as u32);
            }
        }
    }
    BodyGrid {
        x0: all.x0,
        y0: all.y0,
        size_cm,
        columns: COLUMNS,
        cells,
        slot_cells,
    }
}

/// Returns the precomputed [`BodyGrid`] stored on `nav`.
#[inline]
pub fn body_grid(nav: &NavMap) -> &BodyGrid {
    &nav.body_grid
}

/// Compact L2-cached bounding box `(x0, y0, x1, y1, min_height)` for `body_id` via binary search
/// over `body_boxes` (~80 KB for 3,355 bodies).
#[inline]
pub fn body_box(nav: &NavMap, body_id: i32) -> Option<(i32, i32, i32, i32, i32)> {
    let boxes = &nav.bank_index.body_boxes;
    let idx = boxes.binary_search_by_key(&body_id, |b| b.id).ok()?;
    let b = boxes[idx];
    Some((b.x0, b.y0, b.x1, b.y1, b.height))
}

/// Single-lookup distance and minute lower bounds for fishing body `body_id` (reuses `from_height`).
#[inline]
pub fn body_offer_bounds(
    nav: &NavMap,
    config: &ValleyConfig,
    from: PointCm,
    from_height: i32,
    hearth: PointCm,
    speed_cm_per_minute: i32,
    body_id: i32,
) -> Option<(Cm, Cm, Minute)> {
    let (x0, y0, x1, y1, min_h) = body_box(nav, body_id)?;
    let cp = PointCm::new(Cm(from.x.0.clamp(x0, x1)), Cm(from.y.0.clamp(y0, y1)));
    let ch = PointCm::new(Cm(hearth.x.0.clamp(x0, x1)), Cm(hearth.y.0.clamp(y0, y1)));
    let dist_p = distance(from, cp);
    let dist_h = distance(hearth, ch);
    let min_b = estimate_minutes(config, from, cp, speed_cm_per_minute, min_h - from_height);
    Some((dist_p, dist_h, min_b))
}

/// Straight-line lower bound from `from` to the box around `body_id`'s banks, or `None` if it has no banks.
#[inline]
pub fn body_distance_bound(nav: &NavMap, from: PointCm, body_id: i32) -> Option<Cm> {
    let (x0, y0, x1, y1, _) = body_box(nav, body_id)?;
    let cp = PointCm::new(Cm(from.x.0.clamp(x0, x1)), Cm(from.y.0.clamp(y0, y1)));
    Some(distance(from, cp))
}

/// Lower bound in minutes from `from` to any bank of `body_id`, reusing `shared.height_cache`.
pub fn body_minutes_bound_scratch(
    nav: &NavMap,
    config: &ValleyConfig,
    from: PointCm,
    speed_cm_per_minute: i32,
    body_id: i32,
    shared: &mut SharedNavScratch,
) -> Option<Minute> {
    let tree = nav.bank_index.bodies.get(&body_id)?;
    let from_height = cached_height(&nav.mesh, from, &mut shared.height_cache);
    Some(tree_bound(
        config,
        tree,
        from,
        from_height,
        speed_cm_per_minute,
    ))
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
    use crate::routes::{build_nav, route_triangle};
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
        let components = known_components_ref(&nav, &knowledge, &mut kcache);
        let home =
            components.component_of(route_triangle(&nav, &knowledge, person_pos, None).unwrap());
        let mut hcache = BTreeMap::new();
        let from_h = cached_height(&nav.mesh, person_pos, &mut hcache);

        let mut expected: Vec<BankCandidate> = known_banks
            .values()
            .filter(|b| {
                route_triangle(&nav, &knowledge, b.point, Some(b.triangle))
                    .is_some_and(|t| components.component_of(t) == home)
            })
            .map(|&bank| {
                let h = cached_height(&nav.mesh, bank.point, &mut hcache);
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
