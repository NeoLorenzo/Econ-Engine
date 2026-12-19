//! Wake-up perception, chunk occupancy indexing, survey/resurvey rule, and route arrival scheduling
//! ported from `archive/ts-browser-life19:src/valley/perception.ts`.

use std::sync::Arc;

use crate::bank_search::BankMemorySet;
use crate::clock::{WakeEntry, WakeKind, WakePhase, WakeQueue};
use crate::config::ValleyConfig;
use crate::geometry::distance_sq;
use crate::places::{PlaceTable, SpatialIndex, for_each_place_within, place_at, places_within};
use crate::routes::{
    BankMemory, Knowledge, KnowledgeCache, NavMap, Route, SharedNavScratch, TIME_UNITS_PER_MINUTE,
    carry_components_scratch, carry_pieces, chunk_of, knows, learn_triangle,
};
use crate::tasks::{RoutePath, TaskKind, TaskRecord, position_at, position_at_map};
use crate::units::{Minute, Ml, PointCm};
use crate::view::PlaceKind;

/// Another living person seen within `sight_radius_cm` during an observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenPerson {
    pub id: usize,
    pub position: PointCm,
}

/// Stock snapshot recorded when observing while standing inside a resource place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedPlaceStock {
    pub place_id: usize,
    pub food: i32,
    pub wood: i32,
    pub logs: i32,
    pub stones: i32,
}

/// Record of everything observed by one person at `minute`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationEvent {
    pub minute: Minute,
    pub forager_id: usize,
    pub origin: PointCm,
    /// True when the still landscape was surveyed; false when only moving/local state was checked.
    pub surveyed: bool,
    pub places: Vec<usize>,
    pub triangles: Vec<usize>,
    pub banks: Vec<BankMemory>,
    pub people: Vec<usize>,
    pub seen_people: Vec<SeenPerson>,
    pub stock: Option<ObservedPlaceStock>,
}

/// Active or dissolved group flag visible to observers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupFlag {
    pub id: usize,
    pub flag: PointCm,
    pub dissolved: bool,
}

/// Read-only presence snapshot of a person for chunk indexing, observations, and arrival notices.
#[derive(Debug, Clone, Copy)]
pub struct PersonPresence<'a> {
    pub id: usize,
    pub alive: bool,
    pub position: PointCm,
    pub task: Option<&'a TaskRecord>,
    pub water_deficit_ml: Ml,
    pub urgent_thirst_ml: Ml,
}

/// Mutable spatial memory fields updated by [`observe_at`], using `Arc` copy-on-write for
/// triangle knowledge and bank memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonMemory {
    pub id: usize,
    pub knowledge: Arc<Knowledge>,
    pub known_banks: BankMemorySet,
    pub survey: Option<PointCm>,
    pub known_places: Vec<i64>,
    pub place_checked_minute: Vec<i64>,
    pub place_stock: Vec<i32>,
    pub place_wood: Vec<i32>,
    pub place_logs: Vec<i32>,
    pub seen_minute: Vec<i64>,
    pub met_minute: Vec<i64>,
    pub met_position: Vec<Option<PointCm>>,
    pub known_flags: Vec<usize>,
    /// Monotonic counter bumped whenever a previously unknown place is discovered.
    pub known_food_rev: u64,
    /// Unique berry/hazel place IDs that have ever been stood on and checked (`place_checked_minute >= 0`).
    pub checked_food_list: Vec<u32>,
}

impl PersonMemory {
    pub fn new(id: usize, triangle_count: usize, place_count: usize, people_count: usize) -> Self {
        Self {
            id,
            knowledge: Arc::new(Knowledge::new_empty(triangle_count)),
            known_banks: BankMemorySet::new(),
            survey: None,
            known_places: vec![-1; place_count],
            place_checked_minute: vec![-1; place_count],
            place_stock: vec![-1; place_count],
            place_wood: vec![-1; place_count],
            place_logs: vec![-1; place_count],
            seen_minute: vec![-1; people_count],
            met_minute: vec![-1; people_count],
            met_position: vec![None; people_count],
            known_flags: Vec::new(),
            known_food_rev: 0,
            checked_food_list: Vec::new(),
        }
    }

    /// Creates per-person memory using compact bitset bank storage sized to `nav.access_banks`.
    pub fn new_for_nav(id: usize, nav: &NavMap, place_count: usize, people_count: usize) -> Self {
        Self {
            id,
            knowledge: Arc::new(Knowledge::new_empty(nav.mesh.triangles)),
            known_banks: BankMemorySet::for_nav(nav),
            survey: None,
            known_places: vec![-1; place_count],
            place_checked_minute: vec![-1; place_count],
            place_stock: vec![-1; place_count],
            place_wood: vec![-1; place_count],
            place_logs: vec![-1; place_count],
            seen_minute: vec![-1; people_count],
            met_minute: vec![-1; people_count],
            met_position: vec![None; people_count],
            known_flags: Vec::new(),
            known_food_rev: 0,
            checked_food_list: Vec::new(),
        }
    }

    /// Returns a unique mutable handle to `self.knowledge`, copying once when shared.
    #[inline]
    pub fn own_knowledge(&mut self) -> &mut Knowledge {
        Arc::make_mut(&mut self.knowledge)
    }

    /// True when `self` and `other` still share the exact same `Knowledge` allocation.
    #[inline]
    pub fn shares_knowledge_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.knowledge, &other.knowledge)
    }

    /// Learns a bank memory using copy-on-write storage.
    #[inline]
    pub fn learn_bank(&mut self, memory: BankMemory) -> bool {
        self.known_banks.learn(memory)
    }

    /// Learns a bank memory by dense `NavMap::access_banks` slot using compact bitset storage.
    #[inline]
    pub fn learn_bank_slot(&mut self, slot: usize, body_id: i32) -> bool {
        self.known_banks.learn_slot(slot, body_id)
    }
}

/// Chunk occupancy index mapping each person to their current chunk (or `-1` if dead).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeopleIndex {
    pub chunk_cells: usize,
    pub person_chunk: Vec<i32>,
    pub people_by_chunk: Vec<Vec<usize>>,
}

impl PeopleIndex {
    pub fn new(chunk_cells: usize, people_count: usize) -> Self {
        Self {
            chunk_cells,
            person_chunk: vec![-1; people_count],
            people_by_chunk: vec![Vec::new(); chunk_cells * chunk_cells],
        }
    }
}

/// Chunk entry discovered along a route, with its relative minute offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteChunkEntry {
    pub chunk: usize,
    pub minute: i64,
}

/// True when the person must survey the still landscape from `origin` (first survey or moved
/// at least `config.resurvey_cm` from their previous survey).
#[inline]
pub fn survey_due(config: &ValleyConfig, last_survey: Option<PointCm>, origin: PointCm) -> bool {
    match last_survey {
        None => true,
        Some(prev) => {
            let r = i64::from(config.resurvey_cm.0);
            distance_sq(prev, origin) >= (r * r) as u64
        }
    }
}

/// People recorded in `chunk` when locations were last indexed, in ascending ID order.
pub fn people_in_chunk(index: &PeopleIndex, chunk: usize) -> Vec<usize> {
    let target = chunk as i32;
    let mut ids = Vec::new();
    for (id, &c) in index.person_chunk.iter().enumerate() {
        if c == target {
            ids.push(id);
        }
    }
    ids
}

/// Visits each person recorded in `chunk` in ascending ID order without allocating.
#[inline]
pub fn for_each_person_in_chunk(index: &PeopleIndex, chunk: usize, mut f: impl FnMut(usize)) {
    let target = chunk as i32;
    for (id, &c) in index.person_chunk.iter().enumerate() {
        if c == target {
            f(id);
        }
    }
}

/// Records each living person's chunk at `minute` backed by a sparse active route map.
pub fn locate_people_iter_map<'a>(
    index: &mut PeopleIndex,
    nav: &NavMap,
    people: impl Iterator<Item = PersonPresence<'a>>,
    routes: &std::collections::BTreeMap<usize, RoutePath>,
    minute: Minute,
) {
    for person in people {
        if index.person_chunk.len() <= person.id {
            index.person_chunk.resize(person.id + 1, -1);
        }
        index.person_chunk[person.id] = if !person.alive {
            -1
        } else if person
            .task
            .is_some_and(|t| matches!(t.kind, TaskKind::Walk | TaskKind::Carried))
        {
            chunk_of(
                nav,
                position_at_map(routes, person.position, person.task, minute),
            ) as i32
        } else {
            chunk_of(nav, person.position) as i32
        };
    }
}

/// Records each living person's chunk at `minute` from an iterator without allocating a `Vec`.
pub fn locate_people_iter<'a>(
    index: &mut PeopleIndex,
    nav: &NavMap,
    people: impl Iterator<Item = PersonPresence<'a>>,
    routes: &[RoutePath],
    minute: Minute,
) {
    for person in people {
        if index.person_chunk.len() <= person.id {
            index.person_chunk.resize(person.id + 1, -1);
        }
        index.person_chunk[person.id] = if !person.alive {
            -1
        } else if person
            .task
            .is_some_and(|t| matches!(t.kind, TaskKind::Walk | TaskKind::Carried))
        {
            chunk_of(
                nav,
                position_at(routes, person.position, person.task, minute),
            ) as i32
        } else {
            chunk_of(nav, person.position) as i32
        };
    }
}

/// Records each living person's chunk at `minute` without rebuilding chunk buckets.
pub fn locate_people(
    index: &mut PeopleIndex,
    nav: &NavMap,
    people: &[PersonPresence<'_>],
    routes: &[RoutePath],
    minute: Minute,
) {
    locate_people_iter(index, nav, people.iter().copied(), routes, minute);
}

/// Locates people and rebuilds the chunk bucket lists.
pub fn reindex_people(
    index: &mut PeopleIndex,
    nav: &NavMap,
    people: &[PersonPresence<'_>],
    routes: &[RoutePath],
    minute: Minute,
) {
    locate_people(index, nav, people, routes, minute);
    let total_chunks = nav.chunk_cells * nav.chunk_cells;
    if index.people_by_chunk.len() != total_chunks {
        index.people_by_chunk.resize_with(total_chunks, Vec::new);
    }
    for bucket in &mut index.people_by_chunk {
        bucket.clear();
    }
    for (id, &chunk) in index.person_chunk.iter().enumerate() {
        if chunk >= 0 {
            index.people_by_chunk[chunk as usize].push(id);
        }
    }
}

/// Context bundle describing the immutable/read-only world state inspected by [`observe_at`].
pub struct ObservationContext<'a> {
    pub config: &'a ValleyConfig,
    pub nav: &'a NavMap,
    pub places: &'a PlaceTable,
    pub place_index: &'a SpatialIndex,
    pub food_stock: &'a [i32],
    pub wood_stock: &'a [i32],
    pub log_stock: &'a [i32],
    pub stone_stock: &'a [i32],
    pub people_index: &'a PeopleIndex,
    pub people: &'a [PersonPresence<'a>],
    pub routes: &'a [RoutePath],
    pub routes_map: Option<&'a std::collections::BTreeMap<usize, RoutePath>>,
    pub groups: &'a [GroupFlag],
}

/// Observes places, banks, triangles, people, and group flags around `origin` at `minute`.
pub fn observe_at(
    ctx: &ObservationContext<'_>,
    memory: &mut PersonMemory,
    origin: PointCm,
    minute: Minute,
    cache: Option<&mut KnowledgeCache>,
) -> ObservationEvent {
    let mut owned_cache;
    let kcache = match cache {
        Some(c) => c,
        None => {
            owned_cache = KnowledgeCache::default();
            &mut owned_cache
        }
    };
    let mut scratch = SharedNavScratch::default();
    observe_at_scratch(ctx, memory, origin, minute, kcache, &mut scratch, true)
}

/// Fast-path [`observe_at`] reusing `kcache` and `shared`, skipping event vector allocation when `record_events` is false.
pub fn observe_at_scratch(
    ctx: &ObservationContext<'_>,
    memory: &mut PersonMemory,
    origin: PointCm,
    minute: Minute,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
    record_events: bool,
) -> ObservationEvent {
    let config = ctx.config;
    let nav = ctx.nav;
    let mesh = &nav.mesh;
    let radius = config.sight_radius_cm.0;
    let radius_i64 = i64::from(radius);
    let sq = (radius_i64 * radius_i64) as u64;
    let talk_sq = (i64::from(config.talk_radius_cm.0) * i64::from(config.talk_radius_cm.0)) as u64;
    let chunk_cm = nav.chunk_cm.0;
    let chunk_cells = nav.chunk_cells;
    let valley_size = config.valley_size_cm.0;

    let surveying = survey_due(config, memory.survey, origin);
    if surveying {
        memory.survey = Some(origin);
    }
    let places = if surveying {
        if record_events {
            let v = places_within(ctx.places, ctx.place_index, origin.x.0, origin.y.0, radius);
            for &id in &v {
                if memory.known_places[id] < 0 {
                    memory.known_food_rev += 1;
                }
                memory.known_places[id] = minute.0;
            }
            v
        } else {
            for_each_place_within(
                ctx.places,
                ctx.place_index,
                origin.x.0,
                origin.y.0,
                radius,
                |id| {
                    if memory.known_places[id] < 0 {
                        memory.known_food_rev += 1;
                    }
                    memory.known_places[id] = minute.0;
                },
            );
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let mut observation = ObservationEvent {
        minute,
        forager_id: memory.id,
        origin,
        surveyed: surveying,
        places,
        triangles: Vec::new(),
        banks: Vec::new(),
        people: Vec::new(),
        seen_people: Vec::new(),
        stock: None,
    };

    if let Some(place_id) = place_at(ctx.places, ctx.place_index, origin.x.0, origin.y.0) {
        let kind = ctx.places.kind[place_id];
        let food = ctx.food_stock[place_id];
        let wood = ctx.wood_stock[place_id];
        let logs = ctx.log_stock[place_id];
        let stones = ctx.stone_stock.get(place_id).copied().unwrap_or(0);
        if memory.place_checked_minute[place_id] < 0
            && matches!(kind, PlaceKind::BerryThicket | PlaceKind::HazelThicket)
        {
            memory.checked_food_list.push(place_id as u32);
        }
        memory.place_checked_minute[place_id] = minute.0;
        memory.place_stock[place_id] = match kind {
            PlaceKind::BerryThicket | PlaceKind::HazelThicket => food,
            PlaceKind::WoodStand => wood,
            PlaceKind::StoneOutcrop => stones,
        };
        memory.place_wood[place_id] = wood;
        memory.place_logs[place_id] = logs;
        if record_events {
            observation.stock = Some(ObservedPlaceStock {
                place_id,
                food,
                wood,
                logs,
                stones,
            });
        }
    }

    if kcache.views_revision != memory.knowledge.revision {
        kcache.views_seen.clear();
        kcache.views_revision = memory.knowledge.revision;
    }

    let view_key = (origin.x.0, origin.y.0, radius);
    let already_viewed = kcache.views_seen.contains(&view_key);
    let max_chunk = chunk_cells as i32 - 1;
    let total_chunks = chunk_cells * chunk_cells;
    shared.added_triangles.clear();

    if surveying && !already_viewed && !memory.knowledge.all_chunks_done {
        let cy0 = 0.max((origin.y.0 - radius).div_euclid(chunk_cm));
        let cy1 = max_chunk.min((origin.y.0 + radius).div_euclid(chunk_cm));
        let cx0 = 0.max((origin.x.0 - radius).div_euclid(chunk_cm));
        let cx1 = max_chunk.min((origin.x.0 + radius).div_euclid(chunk_cm));
        let use_row_mask = chunk_cells <= 64;
        let span_mask = if use_row_mask {
            let width = (cx1 - cx0 + 1) as u32;
            let raw = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            raw << (cx0 as u32)
        } else {
            0
        };

        for cy in cy0..=cy1 {
            if use_row_mask
                && memory
                    .knowledge
                    .done_row_mask
                    .as_ref()
                    .is_some_and(|rows| (rows[cy as usize] & span_mask) == span_mask)
            {
                continue;
            }
            for cx in cx0..=cx1 {
                let chunk = (cy as usize) * chunk_cells + (cx as usize);
                if use_row_mask
                    && memory
                        .knowledge
                        .done_row_mask
                        .as_ref()
                        .is_some_and(|rows| (rows[cy as usize] & (1u64 << (cx as u32))) != 0)
                {
                    continue;
                }
                let banks_done = memory
                    .knowledge
                    .banks_known
                    .as_ref()
                    .is_some_and(|flags| flags[chunk] != 0);
                if !banks_done {
                    let banks_slice = &nav.bank_chunks[chunk];
                    let slots_slice = &nav.bank_chunk_slots[chunk];
                    for (bi, &bank) in banks_slice.iter().enumerate() {
                        let slot = slots_slice[bi] as usize;
                        let known = memory.known_banks.contains_slot(slot)
                            || memory.known_banks.contains(bank.id);
                        if !known && distance_sq(bank.point, origin) <= sq {
                            let mut learned = bank;
                            learned.minute = minute;
                            memory.known_banks.learn_in(nav, learned);
                            if record_events {
                                observation.banks.push(learned);
                            }
                        }
                    }
                }

                let dx0 = (i64::from(cx * chunk_cm) - i64::from(origin.x.0)).abs();
                let dx1 =
                    (i64::from(valley_size.min((cx + 1) * chunk_cm)) - i64::from(origin.x.0)).abs();
                let dy0 = (i64::from(cy * chunk_cm) - i64::from(origin.y.0)).abs();
                let dy1 =
                    (i64::from(valley_size.min((cy + 1) * chunk_cm)) - i64::from(origin.y.0)).abs();
                let dx = dx0.max(dx1);
                let dy = dy0.max(dy1);
                let whole = ((dx * dx + dy * dy) as u64) <= sq;

                let mut banks_now_done = banks_done;
                if whole && !banks_done {
                    let flags = memory
                        .own_knowledge()
                        .banks_known
                        .get_or_insert_with(|| vec![0u8; total_chunks]);
                    flags[chunk] = 1;
                    banks_now_done = true;
                }

                let chunk_done = memory
                    .knowledge
                    .fully_known
                    .as_ref()
                    .is_some_and(|flags| flags[chunk] != 0);
                if chunk_done {
                    if banks_now_done && use_row_mask {
                        let km = memory.own_knowledge();
                        let rows = km
                            .done_row_mask
                            .get_or_insert_with(|| vec![0u64; chunk_cells]);
                        let bit = 1u64 << (cx as u32);
                        if (rows[cy as usize] & bit) == 0 {
                            rows[cy as usize] |= bit;
                            km.done_chunk_count += 1;
                            if km.done_chunk_count as usize == total_chunks {
                                km.all_chunks_done = true;
                            }
                        }
                    }
                    continue;
                }

                // A chunk wholly in sight is marked at once; otherwise test each triangle's centroid.
                let mut complete = true;
                let start = mesh.chunk_start[chunk] as usize;
                let end = mesh.chunk_start[chunk + 1] as usize;
                let added_before = shared.added_triangles.len();
                for k in start..end {
                    let t = mesh.chunk_triangles[k] as usize;
                    if knows(&memory.knowledge, t) {
                        continue;
                    }
                    let visible = if whole {
                        true
                    } else {
                        let tx = i64::from(mesh.cx[t]) - i64::from(origin.x.0);
                        let ty = i64::from(mesh.cy[t]) - i64::from(origin.y.0);
                        ((tx * tx + ty * ty) as u64) <= sq
                    };
                    if visible {
                        shared.added_triangles.push(t);
                    } else {
                        complete = false;
                    }
                }
                if shared.added_triangles.len() > added_before || complete {
                    let km = memory.own_knowledge();
                    for &t in &shared.added_triangles[added_before..] {
                        learn_triangle(km, t);
                    }
                    if complete {
                        let flags = km
                            .fully_known
                            .get_or_insert_with(|| vec![0u8; total_chunks]);
                        flags[chunk] = 1;
                        if banks_now_done && use_row_mask {
                            let rows = km
                                .done_row_mask
                                .get_or_insert_with(|| vec![0u64; chunk_cells]);
                            let bit = 1u64 << (cx as u32);
                            if (rows[cy as usize] & bit) == 0 {
                                rows[cy as usize] |= bit;
                                km.done_chunk_count += 1;
                                if km.done_chunk_count as usize == total_chunks {
                                    km.all_chunks_done = true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !shared.added_triangles.is_empty() {
        memory.own_knowledge().revision += 1;
        let added = std::mem::take(&mut shared.added_triangles);
        carry_components_scratch(nav, &memory.knowledge, kcache, &added, shared);
        carry_pieces(nav, kcache, memory.knowledge.revision, &added);
        kcache.views_revision = memory.knowledge.revision;
        if record_events {
            observation.triangles.extend_from_slice(&added);
        }
        shared.added_triangles = added;
    }
    if surveying {
        kcache.views_seen.insert(view_key);
    }

    let x0 = (origin.x.0 - radius).div_euclid(chunk_cm);
    let x1 = (origin.x.0 + radius).div_euclid(chunk_cm);
    let y0 = (origin.y.0 - radius).div_euclid(chunk_cm);
    let y1 = (origin.y.0 + radius).div_euclid(chunk_cm);
    let cells_i32 = chunk_cells as i32;
    for (id, &chunk) in ctx.people_index.person_chunk.iter().enumerate() {
        if chunk < 0 {
            continue;
        }
        let cx = chunk % cells_i32;
        let cy = chunk / cells_i32;
        if cx < x0 || cx > x1 || cy < y0 || cy > y1 {
            continue;
        }
        if id == memory.id {
            continue;
        }
        let Some(other) = ctx.people.get(id) else {
            continue;
        };
        if !other.alive {
            continue;
        }
        let point = match ctx.routes_map {
            Some(m) => position_at_map(m, other.position, other.task, minute),
            None => position_at(ctx.routes, other.position, other.task, minute),
        };
        let d_sq = distance_sq(point, origin);
        if d_sq > sq {
            continue;
        }
        if record_events {
            observation.seen_people.push(SeenPerson {
                id,
                position: point,
            });
        }
        memory.seen_minute[id] = minute.0;
        if memory.met_position.len() <= id {
            memory.met_position.resize(id + 1, None);
        }
        memory.met_position[id] = Some(point);
        if d_sq <= talk_sq {
            memory.met_minute[id] = minute.0;
            observation.people.push(id);
        }
    }

    for group in ctx.groups {
        if !group.dissolved
            && distance_sq(group.flag, origin) <= sq
            && !memory.known_flags.contains(&group.id)
        {
            memory.known_flags.push(group.id);
        }
    }

    observation
}

#[derive(Debug, Clone, Copy)]
struct RationalT {
    num: i128,
    den: i128,
}

impl RationalT {
    fn cmp_exact(self, other: Self) -> core::cmp::Ordering {
        (self.num * other.den).cmp(&(other.num * self.den))
    }
}

fn collect_axis_crossings(a: i32, b: i32, size: i32, out: &mut Vec<RationalT>) {
    if a == b {
        return;
    }
    let lo = a.min(b);
    let hi = a.max(b);
    let mut line = (lo.div_euclid(size) + 1) * size;
    let den = i128::from(b - a);
    while line < hi {
        let mut num = i128::from(line - a);
        let mut d = den;
        if d < 0 {
            num = -num;
            d = -d;
        }
        out.push(RationalT { num, den: d });
        line += size;
    }
}

/// Lists every chunk entered along `route` in traversal order into `result`, reusing `shared`.
pub fn chunks_of_route_into(
    nav: &NavMap,
    route: &Route,
    shared: &mut SharedNavScratch,
    result: &mut Vec<RouteChunkEntry>,
) {
    result.clear();
    let chunk_count = nav.chunk_cells * nav.chunk_cells;
    let stamp = shared.next_chunk_stamp(chunk_count);
    let seen = &mut shared.seen_chunk_stamp;
    let size = nav.chunk_cm.0;
    let cells = nav.chunk_cells as i32;
    let mut units = 0i128;
    let mut cuts = Vec::with_capacity(16);

    let add = |x: i128,
               y: i128,
               den: i128,
               at: i128,
               seen: &mut [u32],
               result: &mut Vec<RouteChunkEntry>| {
        let size_128 = i128::from(size);
        let cx = ((cells - 1) as i128).min(x.div_euclid(den * size_128).max(0));
        let cy = ((cells - 1) as i128).min(y.div_euclid(den * size_128).max(0));
        let chunk = (cy * i128::from(cells) + cx) as usize;
        if seen[chunk] != stamp {
            seen[chunk] = stamp;
            result.push(RouteChunkEntry {
                chunk,
                minute: at.div_euclid(i128::from(TIME_UNITS_PER_MINUTE)) as i64,
            });
        }
    };

    for seg in &route.segments {
        let sx0 = seg.x0.div_euclid(size).clamp(0, cells - 1);
        let sy0 = seg.y0.div_euclid(size).clamp(0, cells - 1);
        let sx1 = seg.x1.div_euclid(size).clamp(0, cells - 1);
        let sy1 = seg.y1.div_euclid(size).clamp(0, cells - 1);
        if sx0 == sx1 && sy0 == sy1 {
            // Fast path: entire segment lies within one chunk (no boundary crossings!).
            let chunk = (sy0 * cells + sx0) as usize;
            if seen[chunk] != stamp {
                seen[chunk] = stamp;
                result.push(RouteChunkEntry {
                    chunk,
                    minute: units.div_euclid(i128::from(TIME_UNITS_PER_MINUTE)) as i64,
                });
            }
            units += i128::from(seg.time_units);
            continue;
        }
        let dx = i128::from(seg.x1) - i128::from(seg.x0);
        let dy = i128::from(seg.y1) - i128::from(seg.y0);
        let x0 = i128::from(seg.x0);
        let y0 = i128::from(seg.y0);
        let seg_units = i128::from(seg.time_units);

        cuts.clear();
        cuts.push(RationalT { num: 0, den: 1 });
        cuts.push(RationalT { num: 1, den: 1 });
        collect_axis_crossings(seg.x0, seg.x1, size, &mut cuts);
        collect_axis_crossings(seg.y0, seg.y1, size, &mut cuts);
        for i in 1..cuts.len() {
            let value = cuts[i];
            let mut j = i;
            while j > 0 && cuts[j - 1].cmp_exact(value) == core::cmp::Ordering::Greater {
                cuts[j] = cuts[j - 1];
                j -= 1;
            }
            cuts[j] = value;
        }

        add(x0, y0, 1, units, seen, result);
        for pair in cuts.windows(2) {
            let t0 = pair[0];
            let t1 = pair[1];
            let mid_num = t0.num * t1.den + t1.num * t0.den;
            let mid_den = 2 * t0.den * t1.den;
            let at = units + (t0.num * seg_units).div_euclid(t0.den);
            add(
                x0 * mid_den + mid_num * dx,
                y0 * mid_den + mid_num * dy,
                mid_den,
                at,
                seen,
                result,
            );
        }
        units += seg_units;
        add(
            i128::from(seg.x1),
            i128::from(seg.y1),
            1,
            units,
            seen,
            result,
        );
    }
}

/// Lists every chunk entered along `route` in traversal order using `shared`'s stamp buffer.
pub fn chunks_of_route_scratch(
    nav: &NavMap,
    route: &Route,
    shared: &mut SharedNavScratch,
) -> Vec<RouteChunkEntry> {
    let mut result = Vec::new();
    chunks_of_route_into(nav, route, shared, &mut result);
    result
}

/// Lists every chunk entered along `route` in traversal order with exact integer entry minute.
pub fn chunks_of_route(nav: &NavMap, route: &Route) -> Vec<RouteChunkEntry> {
    let mut scratch = SharedNavScratch::default();
    chunks_of_route_scratch(nav, route, &mut scratch)
}

/// Schedules chunk-entry arrival wake-ups reusing `shared`'s chunk stamp and entry buffers.
#[allow(clippy::too_many_arguments)]
pub fn schedule_arrivals_scratch(
    queue: &mut WakeQueue,
    nav: &NavMap,
    people_index: &PeopleIndex,
    people: &[PersonPresence<'_>],
    walker_id: usize,
    route_id: Option<usize>,
    route: &Route,
    start_minute: Minute,
    shared: &mut SharedNavScratch,
) {
    let mut entries = std::mem::take(&mut shared.route_entries);
    chunks_of_route_into(nav, route, shared, &mut entries);
    schedule_arrivals_from_entries(
        queue,
        people_index,
        people,
        walker_id,
        route_id,
        &entries,
        start_minute,
    );
    shared.route_entries = entries;
}

/// Schedules chunk-entry arrival wake-ups for `walker_id` and non-sleeping (or urgently thirsty
/// sleeping) living observers in every entered chunk after the starting chunk.
#[allow(clippy::too_many_arguments)]
pub fn schedule_arrivals(
    queue: &mut WakeQueue,
    nav: &NavMap,
    people_index: &PeopleIndex,
    people: &[PersonPresence<'_>],
    walker_id: usize,
    route_id: Option<usize>,
    route: &Route,
    start_minute: Minute,
) {
    let entries = chunks_of_route(nav, route);
    schedule_arrivals_from_entries(
        queue,
        people_index,
        people,
        walker_id,
        route_id,
        &entries,
        start_minute,
    );
}

fn schedule_arrivals_from_entries(
    queue: &mut WakeQueue,
    people_index: &PeopleIndex,
    people: &[PersonPresence<'_>],
    walker_id: usize,
    route_id: Option<usize>,
    entries: &[RouteChunkEntry],
    start_minute: Minute,
) {
    let Some((_, rest)) = entries.split_first() else {
        return;
    };
    for entry in rest {
        let minute = Minute(start_minute.0 + entry.minute);
        let mut walker_notice = WakeEntry::new(
            minute,
            WakePhase::Person,
            walker_id as u32,
            WakeKind::Arrival,
        );
        walker_notice.walker_id = Some(walker_id as u32);
        walker_notice.chunk = Some(entry.chunk as u32);
        walker_notice.route_id = route_id.map(|r| r as u32);
        walker_notice.walk_start_minute = Some(start_minute);
        queue.schedule(walker_notice);

        for (id, &chunk) in people_index.person_chunk.iter().enumerate() {
            if chunk != entry.chunk as i32 || id == walker_id {
                continue;
            }
            let Some(person) = people.get(id) else {
                continue;
            };
            let sleeping = person.task.is_some_and(|t| t.kind == TaskKind::Sleep);
            if !person.alive || (sleeping && person.water_deficit_ml < person.urgent_thirst_ml) {
                continue;
            }
            let mut notice =
                WakeEntry::new(minute, WakePhase::Person, id as u32, WakeKind::Arrival);
            notice.walker_id = Some(walker_id as u32);
            notice.chunk = Some(entry.chunk as u32);
            notice.route_id = route_id.map(|r| r as u32);
            notice.walk_start_minute = Some(start_minute);
            queue.schedule(notice);
        }
    }
}

/// Checks whether a recorded `surveyed` flag violates the resurvey distance rule.
#[inline]
pub fn survey_violation(
    config: &ValleyConfig,
    last_survey: Option<PointCm>,
    origin: PointCm,
    surveyed: bool,
) -> Option<&'static str> {
    if survey_due(config, last_survey, origin) != surveyed {
        Some("survey taken against the rule")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nature::{BodyDraw, Personality, Sex, derive_nature};
    use crate::places::{PlaceStocks, PlaceTable, build_places};
    use crate::routes::{build_nav, known_route};
    use crate::tasks::{ActionReason, StartTaskParams, TaskActor, Warmth, start_task};
    use crate::terrain::generate_terrain;
    use crate::units::{Cm, Kcal, Kg};

    struct TestWorld {
        config: ValleyConfig,
        nav: NavMap,
        places: PlaceTable,
        place_index: SpatialIndex,
        stocks: PlaceStocks,
        stone_stock: Vec<i32>,
    }

    impl TestWorld {
        fn new(config: ValleyConfig) -> Self {
            let terrain = generate_terrain(&config).expect("terrain");
            let ground = terrain.ground.clone();
            let nav = build_nav(&config, &terrain, &ground);
            let p0 = [PointCm::new(Cm(15_000), Cm(15_000))];
            let p1 = [PointCm::new(Cm(20_000), Cm(15_000))];
            let places = build_places(&config, [&p0, &p1, &[], &[]]);
            let cell_cm = config.chunk_cm;
            let place_index = crate::layout::build_index_slice(
                &places.x,
                &places.y,
                cell_cm,
                config.valley_size_cm,
                0,
                places.count,
            );
            let stocks = PlaceStocks::initial_for_valley(&config, &places);
            let stone_stock = vec![0i32; places.count];
            Self {
                config,
                nav,
                places,
                place_index,
                stocks,
                stone_stock,
            }
        }
    }

    fn ref_nature(config: &ValleyConfig) -> crate::nature::PersonNature {
        derive_nature(
            config,
            &BodyDraw {
                sex: Sex::Male,
                adult_height_cm: Cm(165),
                adult_weight_kg: config.reference_body_kg,
                adult_grip_kg: config.reference_grip_kg,
                traits: Personality::default(),
                age_milli: 18_000,
                pregnant: false,
            },
        )
    }

    fn make_task(
        config: &ValleyConfig,
        nature: &crate::nature::PersonNature,
        pos: PointCm,
        kind: TaskKind,
        end_minute: Minute,
        reason: ActionReason,
    ) -> TaskRecord {
        let actor = TaskActor {
            nature,
            position: pos,
            task: None,
            energy_kcal: Kcal(66_000),
            energy_remainder: 0,
            energy_time_remainder: 0,
            water_deficit_ml: Ml(0),
            water_base_remainder: 0,
            water_activity_remainder: 0,
            water_time_remainder: 0,
            carried_wood: Kg(0),
            trip_wood: Kg(0),
            berries_kcal: Kcal(0),
            nuts_kcal: Kcal(0),
            fish_kcal: Kcal(0),
            log: 0,
            child_kg: Kg(0),
        };
        start_task(
            config,
            &actor,
            StartTaskParams {
                kind,
                minute: Minute(0),
                end_minute,
                place_id: None,
                route_id: None,
                reason,
                warmth: Warmth::Cold,
            },
        )
        .expect("task")
    }

    #[test]
    fn schedules_later_chunk_entries_at_their_derived_minute() {
        let world = TestWorld::new(ValleyConfig::flat_land());
        let nature = ref_nature(&world.config);
        let walker_pos = PointCm::new(Cm(1_000), Cm(21_000));
        let rester_pos = PointCm::new(Cm(61_000), Cm(21_000));
        let rester_task = make_task(
            &world.config,
            &nature,
            rester_pos,
            TaskKind::Rest,
            Minute(60),
            ActionReason::Satiated,
        );
        let people = [
            PersonPresence {
                id: 0,
                alive: true,
                position: walker_pos,
                task: None,
                water_deficit_ml: Ml(0),
                urgent_thirst_ml: nature.thirst_thresholds.urgent,
            },
            PersonPresence {
                id: 1,
                alive: true,
                position: rester_pos,
                task: Some(&rester_task),
                water_deficit_ml: Ml(0),
                urgent_thirst_ml: nature.thirst_thresholds.urgent,
            },
        ];
        let mut knowledge = Knowledge::new_empty(world.nav.mesh.triangles);
        knowledge.fill_all();
        let mut index = PeopleIndex::new(world.nav.chunk_cells, people.len());
        reindex_people(&mut index, &world.nav, &people, &[], Minute(0));
        let route = known_route(
            &world.nav,
            &knowledge,
            &world.config,
            Kg(0),
            walker_pos,
            rester_pos,
        )
        .expect("route");
        let mut queue = WakeQueue::new();
        schedule_arrivals(
            &mut queue,
            &world.nav,
            &index,
            &people,
            0,
            Some(0),
            &route,
            Minute(0),
        );
        let arrivals: Vec<_> = queue
            .entries_of(1)
            .into_iter()
            .filter(|e| e.kind == WakeKind::Arrival)
            .collect();
        assert!(!arrivals.is_empty());
        assert!(arrivals[0].minute > Minute(0));
    }

    #[test]
    fn does_not_wake_people_in_the_chunk_a_walk_starts_from() {
        let world = TestWorld::new(ValleyConfig::flat_land());
        let nature = ref_nature(&world.config);
        let walker_pos = PointCm::new(Cm(21_000), Cm(21_000));
        let rester_pos = PointCm::new(Cm(21_500), Cm(21_000));
        let rester_task = make_task(
            &world.config,
            &nature,
            rester_pos,
            TaskKind::Rest,
            Minute(60),
            ActionReason::Satiated,
        );
        let people = [
            PersonPresence {
                id: 0,
                alive: true,
                position: walker_pos,
                task: None,
                water_deficit_ml: Ml(0),
                urgent_thirst_ml: nature.thirst_thresholds.urgent,
            },
            PersonPresence {
                id: 1,
                alive: true,
                position: rester_pos,
                task: Some(&rester_task),
                water_deficit_ml: Ml(0),
                urgent_thirst_ml: nature.thirst_thresholds.urgent,
            },
        ];
        let mut knowledge = Knowledge::new_empty(world.nav.mesh.triangles);
        knowledge.fill_all();
        let mut index = PeopleIndex::new(world.nav.chunk_cells, people.len());
        reindex_people(&mut index, &world.nav, &people, &[], Minute(0));
        let route = known_route(
            &world.nav,
            &knowledge,
            &world.config,
            Kg(0),
            walker_pos,
            PointCm::new(Cm(23_000), Cm(21_000)),
        )
        .expect("route");
        let mut queue = WakeQueue::new();
        schedule_arrivals(
            &mut queue,
            &world.nav,
            &index,
            &people,
            0,
            Some(0),
            &route,
            Minute(0),
        );
        assert!(
            queue
                .entries_of(1)
                .into_iter()
                .all(|e| e.kind != WakeKind::Arrival)
        );
    }

    #[test]
    fn learns_place_locations_but_stock_only_where_it_stands() {
        let world = TestWorld::new(ValleyConfig::flat_land());
        let p0 = PointCm::new(Cm(world.places.x[0]), Cm(world.places.y[0]));
        let mut memory = PersonMemory::new(0, world.nav.mesh.triangles, world.places.count, 1);
        let index = PeopleIndex::new(world.nav.chunk_cells, 1);
        let ctx = ObservationContext {
            config: &world.config,
            nav: &world.nav,
            places: &world.places,
            place_index: &world.place_index,
            food_stock: &world.stocks.food_stock,
            wood_stock: &world.stocks.wood_stock,
            log_stock: &world.stocks.log_stock,
            stone_stock: &world.stone_stock,
            people_index: &index,
            people: &[],
            routes: &[],
            routes_map: None,
            groups: &[],
        };
        let obs = observe_at(&ctx, &mut memory, p0, Minute(1), None);
        assert!(obs.surveyed);
        assert_eq!(memory.known_places[0], 1);
        assert_eq!(memory.place_stock[0], world.stocks.food_stock[0]);
        assert_eq!(memory.known_places[1], 1);
        assert_eq!(memory.place_stock[1], -1);
    }

    #[test]
    fn sees_nothing_beyond_its_sight_radius() {
        let mut config = ValleyConfig::flat_land();
        config.sight_radius_cm = Cm(3_000);
        config.resurvey_cm = Cm(3_000);
        let world = TestWorld::new(config);
        let origin = PointCm::new(Cm(world.places.x[0] + 3_001), Cm(world.places.y[0]));
        let mut memory = PersonMemory::new(0, world.nav.mesh.triangles, world.places.count, 1);
        let index = PeopleIndex::new(world.nav.chunk_cells, 1);
        let ctx = ObservationContext {
            config: &world.config,
            nav: &world.nav,
            places: &world.places,
            place_index: &world.place_index,
            food_stock: &world.stocks.food_stock,
            wood_stock: &world.stocks.wood_stock,
            log_stock: &world.stocks.log_stock,
            stone_stock: &world.stone_stock,
            people_index: &index,
            people: &[],
            routes: &[],
            routes_map: None,
            groups: &[],
        };
        let _ = observe_at(&ctx, &mut memory, origin, Minute(0), None);
        assert_eq!(memory.known_places[0], -1);
    }

    #[test]
    fn wakes_a_rester_but_not_a_sleeper_including_entry_in_departure_minute() {
        let world = TestWorld::new(ValleyConfig::flat_land());
        let nature = ref_nature(&world.config);
        let walker_pos = PointCm::new(Cm(19_950), Cm(21_000));
        let rester_pos = PointCm::new(Cm(20_100), Cm(21_000));
        let sleeper_pos = PointCm::new(Cm(20_200), Cm(21_000));
        let rester_task = make_task(
            &world.config,
            &nature,
            rester_pos,
            TaskKind::Rest,
            Minute(60),
            ActionReason::Satiated,
        );
        let sleeper_task = make_task(
            &world.config,
            &nature,
            sleeper_pos,
            TaskKind::Sleep,
            Minute(360),
            ActionReason::Night,
        );
        let people = [
            PersonPresence {
                id: 0,
                alive: true,
                position: walker_pos,
                task: None,
                water_deficit_ml: Ml(0),
                urgent_thirst_ml: nature.thirst_thresholds.urgent,
            },
            PersonPresence {
                id: 1,
                alive: true,
                position: rester_pos,
                task: Some(&rester_task),
                water_deficit_ml: Ml(0),
                urgent_thirst_ml: nature.thirst_thresholds.urgent,
            },
            PersonPresence {
                id: 2,
                alive: true,
                position: sleeper_pos,
                task: Some(&sleeper_task),
                water_deficit_ml: Ml(0),
                urgent_thirst_ml: nature.thirst_thresholds.urgent,
            },
        ];
        let mut knowledge = Knowledge::new_empty(world.nav.mesh.triangles);
        knowledge.fill_all();
        let mut index = PeopleIndex::new(world.nav.chunk_cells, people.len());
        reindex_people(&mut index, &world.nav, &people, &[], Minute(0));
        let route = known_route(
            &world.nav,
            &knowledge,
            &world.config,
            Kg(0),
            walker_pos,
            PointCm::new(Cm(23_000), Cm(21_000)),
        )
        .expect("route");
        let mut queue = WakeQueue::new();
        schedule_arrivals(
            &mut queue,
            &world.nav,
            &index,
            &people,
            0,
            Some(0),
            &route,
            Minute(0),
        );
        assert!(
            queue
                .entries_of(1)
                .into_iter()
                .any(|e| e.kind == WakeKind::Arrival && e.minute == Minute(0))
        );
        assert!(
            queue
                .entries_of(2)
                .into_iter()
                .all(|e| e.kind != WakeKind::Arrival)
        );
    }

    #[test]
    fn surveys_still_landscape_again_only_after_moving_100m() {
        let world = TestWorld::new(ValleyConfig::flat_land());
        let home = PointCm::new(Cm(1_000), Cm(30_000));
        let mut memory = PersonMemory::new(0, world.nav.mesh.triangles, world.places.count, 1);
        memory.own_knowledge().fill_all();
        let index = PeopleIndex::new(world.nav.chunk_cells, 1);
        let mut kcache = KnowledgeCache::default();
        let ctx = ObservationContext {
            config: &world.config,
            nav: &world.nav,
            places: &world.places,
            place_index: &world.place_index,
            food_stock: &world.stocks.food_stock,
            wood_stock: &world.stocks.wood_stock,
            log_stock: &world.stocks.log_stock,
            stone_stock: &world.stone_stock,
            people_index: &index,
            people: &[],
            routes: &[],
            routes_map: None,
            groups: &[],
        };
        assert!(observe_at(&ctx, &mut memory, home, Minute(0), Some(&mut kcache)).surveyed);
        let k = memory.own_knowledge();
        for t in 0..world.nav.mesh.triangles {
            let dx = i64::from(world.nav.mesh.cx[t]) - 1_000;
            let dy = i64::from(world.nav.mesh.cy[t]) - 30_000;
            if dx * dx + dy * dy < 20_000 * 20_000 {
                k.forget_triangle(t);
            }
        }
        k.revision += 1;
        k.fully_known = None;
        k.banks_known = None;

        let near = observe_at(
            &ctx,
            &mut memory,
            PointCm::new(Cm(9_000), Cm(30_000)),
            Minute(1),
            Some(&mut kcache),
        );
        assert!(!near.surveyed);
        assert!(near.triangles.is_empty());
        assert!(
            survey_violation(
                &world.config,
                Some(home),
                PointCm::new(Cm(9_000), Cm(30_000)),
                true
            )
            .is_some()
        );

        let far = observe_at(
            &ctx,
            &mut memory,
            PointCm::new(Cm(11_000), Cm(30_000)),
            Minute(2),
            Some(&mut kcache),
        );
        assert!(far.surveyed);
        assert!(!far.triangles.is_empty());
    }
}
