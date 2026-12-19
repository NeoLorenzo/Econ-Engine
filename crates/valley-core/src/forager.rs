//! Complete pure `&ForagerView` agent priority rules, food/wood/water goal search, practice,
//! and leisure walks ported from `archive/ts-browser-life19:src/valley/forager.ts`.
//!
//! Enforces Principle #2 by accepting only a read-only [`ForagerView`] holding the single
//! agent's body, memory, family, and same-minute local observations — never `&ValleyState`.

use std::collections::BTreeMap;

use crate::axes::{HutPlan, sale_price, worth_to};
use crate::bank_search::{body_box, body_distance_bound, nearest_banks_scratch};
use crate::body::water_thresholds_ref;
pub use crate::calendar::{is_daylight, minute_of_day};
use crate::config::ValleyConfig;
use crate::engine::{Forager, TripGoal};
use crate::food::{FoodKind, capacity_of, carried_by_food, carried_kcal, full_rate_of};
use crate::geometry::{distance, distance_sq};
use crate::nature::person_config;
use crate::places::{PlaceTable, crop_of, thicket_capacity};
use crate::routes::{
    KnowledgeCache, NavMap, SharedNavScratch, cached_height, estimate_minutes,
    known_components_ref, nearest_frontier_scratch, route_triangle_scratch,
};
use crate::skills::practice_budget;
use crate::stores::store_kcal;
use crate::tasks::{ActionReason, Load, TaskKind, food_kg, load_kg, speed_for_load};
use crate::trade::{buying_pays, known_terms, selling_pays, spare_wood, wanted_wood};
use crate::units::{Cm, Kcal, Kg, MINUTES_PER_DAY, Minute, PerMille, PointCm};
use crate::view::PlaceKind;
use crate::water::CellHeap;
use crate::ways::{WalkFound, find_walk_scratch};

/// 24×24 spatial grid over berry and hazel places, built once per layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceGrid {
    pub x0: i32,
    pub y0: i32,
    pub size_cm: i32,
    pub columns: usize,
    pub cells: Vec<Vec<usize>>,
}

/// Builds the 24×24 berry/hazel grid once for a layout's [`PlaceTable`].
pub fn build_food_place_grid(places: &PlaceTable) -> PlaceGrid {
    let mut x0 = i32::MAX;
    let mut y0 = i32::MAX;
    let mut x1 = i32::MIN;
    let mut y1 = i32::MIN;
    for id in 0..places.count {
        if !matches!(
            places.kind[id],
            PlaceKind::BerryThicket | PlaceKind::HazelThicket
        ) {
            continue;
        }
        x0 = x0.min(places.x[id]);
        y0 = y0.min(places.y[id]);
        x1 = x1.max(places.x[id]);
        y1 = y1.max(places.y[id]);
    }
    let columns = 24usize;
    if x0 > x1 {
        return PlaceGrid {
            x0: 0,
            y0: 0,
            size_cm: 1,
            columns,
            cells: Vec::new(),
        };
    }
    let span = i64::from(x1 - x0).max(i64::from(y1 - y0)) + 1;
    let size_cm = (((span + columns as i64 - 1).div_euclid(columns as i64)).max(1)) as i32;
    let mut cells = vec![Vec::new(); columns * columns];
    for id in 0..places.count {
        if !matches!(
            places.kind[id],
            PlaceKind::BerryThicket | PlaceKind::HazelThicket
        ) {
            continue;
        }
        let col = ((places.x[id] - x0).div_euclid(size_cm)) as usize;
        let row = ((places.y[id] - y0).div_euclid(size_cm)) as usize;
        cells[row * columns + col].push(id);
    }
    PlaceGrid {
        x0,
        y0,
        size_cm,
        columns,
        cells,
    }
}

/// Precomputes every place's terrain height once for a layout.
pub fn build_place_heights(nav: &NavMap, places: &PlaceTable) -> Vec<i32> {
    let mut cache = BTreeMap::new();
    (0..places.count)
        .map(|id| {
            cached_height(
                &nav.mesh,
                PointCm::new(Cm(places.x[id]), Cm(places.y[id])),
                &mut cache,
            )
        })
        .collect()
}

/// Cached known food place inside one grid cell for fast `food_goal` scanning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KnownFoodEntry {
    pub id: u32,
    pub order: u32,
    pub x: i32,
    pub y: i32,
    pub height: i32,
    pub is_berry: bool,
}

/// Populated known-food cell stored on [`KnowledgeCache`] (rebuilt only when `known_food_rev` changes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KnownFoodCell {
    pub cx0: i32,
    pub cy0: i32,
    pub places: Vec<KnownFoodEntry>,
}

/// Candidate saved only when two reachable food places tie on rational `Score` across rings,
/// replayed in exact row-major order to preserve Stage G's structural `(num, den)` tie-breaking.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FoodTieCandidate {
    pub order: u32,
    pub id: usize,
    pub is_berry: bool,
    pub rate: i32,
    pub stock: i32,
    pub score: Score,
}

/// Exact integer rational score (`num / den`, `den > 0`) representing expected kcal/hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Score {
    num: i64,
    den: i64,
}

impl Score {
    const NEG_ONE: Self = Self { num: -1, den: 1 };

    #[inline]
    const fn whole(val: i64) -> Self {
        Self { num: val, den: 1 }
    }

    #[inline]
    const fn of_rate(rate: i32, travel_minutes: i64) -> Self {
        Self {
            num: 3_600i64 * rate as i64,
            den: travel_minutes * 60 + 3_600,
        }
    }

    #[inline]
    fn gt(self, other: Self) -> bool {
        if self.num.unsigned_abs() < 2_000_000_000
            && other.num.unsigned_abs() < 2_000_000_000
            && (self.den as u64) < 2_000_000_000
            && (other.den as u64) < 2_000_000_000
        {
            self.num * other.den > other.num * self.den
        } else {
            i128::from(self.num) * i128::from(other.den)
                > i128::from(other.num) * i128::from(self.den)
        }
    }

    #[inline]
    fn lt(self, other: Self) -> bool {
        if self.num.unsigned_abs() < 2_000_000_000
            && other.num.unsigned_abs() < 2_000_000_000
            && (self.den as u64) < 2_000_000_000
            && (other.den as u64) < 2_000_000_000
        {
            self.num * other.den < other.num * self.den
        } else {
            i128::from(self.num) * i128::from(other.den)
                < i128::from(other.num) * i128::from(self.den)
        }
    }

    #[inline]
    fn eq_val(self, other: Self) -> bool {
        if self.num.unsigned_abs() < 2_000_000_000
            && other.num.unsigned_abs() < 2_000_000_000
            && (self.den as u64) < 2_000_000_000
            && (other.den as u64) < 2_000_000_000
        {
            self.num * other.den == other.num * self.den
        } else {
            i128::from(self.num) * i128::from(other.den)
                == i128::from(other.num) * i128::from(self.den)
        }
    }

    #[inline]
    fn max(self, other: Self) -> Self {
        if other.gt(self) { other } else { self }
    }

    /// Returns `Some(limit_sq_p1)` such that `Score::of_rate(rate, ceil(floor(sqrt(d_sq))/speed)) >= self`
    /// implies `d_sq < limit_sq_p1` (exact integer bound; zero `isqrt`, zero false pruning).
    /// Returns `None` when `self <= 0` (no distance bound applies).
    #[inline]
    fn max_dist_sq_p1(self, rate: i32, speed: i64) -> Option<u128> {
        if self.num <= 0 {
            return None;
        }
        let lhs = 3_600i128 * i128::from(rate.max(0)) * i128::from(self.den);
        let rhs = lhs.div_euclid(i128::from(self.num));
        if rhs < 3_600 {
            return Some(0);
        }
        let max_t = (rhs - 3_600) / 60;
        let max_cm_p1 = max_t.saturating_mul(i128::from(speed)).saturating_add(1);
        Some((max_cm_p1 as u128).saturating_mul(max_cm_p1 as u128))
    }
}

/// Read-only local projection for a single agent deciding its next task.
/// Fields are private so decision logic can never read unshared world state.
pub struct ForagerView<'a> {
    config: &'a ValleyConfig,
    minute: Minute,
    person: &'a Forager,
    nav: &'a NavMap,
    places: &'a PlaceTable,
    place_heights: &'a [i32],
    place_triangles: &'a [i32],
    food_grid: &'a PlaceGrid,
    store_target_kcal: i64,
    family_day_kcal: i64,
    can_walk: bool,
    milk_only: bool,
    hut_plan: Option<HutPlan>,
    hut_plan_with_spare: Option<HutPlan>,
    parent_huts: Vec<(Option<usize>, PointCm)>,
    seen_company: Vec<(usize, PointCm)>,
    known_flags: Vec<(usize, PointCm)>,
}

impl<'a> ForagerView<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: &'a ValleyConfig,
        minute: Minute,
        person: &'a Forager,
        nav: &'a NavMap,
        places: &'a PlaceTable,
        place_heights: &'a [i32],
        food_grid: &'a PlaceGrid,
        store_target_kcal: i64,
        family_day_kcal: i64,
        can_walk: bool,
        milk_only: bool,
        hut_plan: Option<HutPlan>,
        hut_plan_with_spare: Option<HutPlan>,
        parent_huts: Vec<(Option<usize>, PointCm)>,
        seen_company: Vec<(usize, PointCm)>,
        known_flags: Vec<(usize, PointCm)>,
    ) -> Self {
        Self {
            config,
            minute,
            person,
            nav,
            places,
            place_heights,
            place_triangles: &[],
            food_grid,
            store_target_kcal,
            family_day_kcal,
            can_walk,
            milk_only,
            hut_plan,
            hut_plan_with_spare,
            parent_huts,
            seen_company,
            known_flags,
        }
    }

    #[inline]
    pub fn with_place_triangles(mut self, place_triangles: &'a [i32]) -> Self {
        self.place_triangles = place_triangles;
        self
    }

    #[inline]
    pub const fn person(&self) -> &'a Forager {
        self.person
    }

    #[inline]
    pub const fn minute(&self) -> Minute {
        self.minute
    }
}

/// Whether `person` stands exactly at their hearth.
#[inline]
pub const fn at_hearth(person: &Forager) -> bool {
    person.position.x.0 == person.hearth.x.0 && person.position.y.0 == person.hearth.y.0
}

/// Load currently carried by `forager` (wood capped to trip wood, food, log, carried children).
pub fn load_of_forager(forager: &Forager) -> Load {
    let food = carried_by_food(&forager.carried);
    Load {
        wood: Kg(forager.trip_wood.0.min(forager.wood.0)),
        berries_kcal: Kcal(food.berries as i32),
        nuts_kcal: Kcal(food.nuts as i32),
        fish_kcal: Kcal(food.fish as i32),
        log: forager.log,
        child_kg: forager.child_kg,
    }
}

/// Total whole-kilogram load reusing `tasks::{food_kg, load_kg}`.
#[inline]
pub fn forager_load_kg(config: &ValleyConfig, forager: &Forager) -> Kg {
    let _ = food_kg;
    load_kg(config, &load_of_forager(forager))
}

/// Walking speed in cm/s under `forager`'s current load, reusing `tasks::speed_for_load`.
#[inline]
pub fn walk_speed(config: &ValleyConfig, forager: &Forager) -> i32 {
    let pcfg = person_config(config, &forager.nature);
    speed_for_load(&pcfg, forager_load_kg(config, forager)).0
}

/// Hunger flag update with hysteresis.
#[inline]
pub const fn next_hungry(config: &ValleyConfig, energy_kcal: Kcal, hungry: bool) -> bool {
    if energy_kcal.0 < config.hungry_below_kcal.0 {
        true
    } else if energy_kcal.0 >= config.satiated_at_kcal.0 {
        false
    } else {
        hungry
    }
}

/// Plans a walk for `person` to `target`, reusing `cache` and `shared` scratch buffers.
#[allow(clippy::too_many_arguments)]
pub fn route_for_scratch(
    config: &ValleyConfig,
    nav: &NavMap,
    person: &Forager,
    minute: Minute,
    target: PointCm,
    habitual: bool,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Option<WalkFound> {
    find_walk_scratch(
        nav,
        config,
        &person.nature,
        minute,
        person.position,
        &person.memory.knowledge,
        &person.ways.ways,
        target,
        habitual,
        forager_load_kg(config, person),
        kcache,
        shared,
    )
}

/// Plans a walk for `person` to `target`, reusing a remembered way when `habitual`.
pub fn route_for(
    config: &ValleyConfig,
    nav: &NavMap,
    person: &Forager,
    minute: Minute,
    target: PointCm,
    habitual: bool,
    cache: Option<&mut KnowledgeCache>,
) -> Option<WalkFound> {
    let mut owned;
    let kcache = match cache {
        Some(c) => c,
        None => {
            owned = KnowledgeCache::default();
            &mut owned
        }
    };
    let mut shared = SharedNavScratch::default();
    route_for_scratch(
        config,
        nav,
        person,
        minute,
        target,
        habitual,
        kcache,
        &mut shared,
    )
}

/// Precomputed seasonal crop expectation state for one food kind at one minute (zero per-place calendar math).
struct StockExpecter {
    in_window: bool,
    dpy: i64,
    arrival: i64,
    start: i64,
    end: i64,
    days: i64,
    normal: i64,
    capacity: i64,
    grown_today: i64,
    start_minute: i64,
}

impl StockExpecter {
    fn new(config: &ValleyConfig, kind: PlaceKind, minute: Minute) -> Self {
        let window = if kind == PlaceKind::BerryThicket {
            config.berry_season
        } else {
            config.nut_season
        };
        let dpy = i64::from(config.days_per_year);
        let arrival = crate::calendar::arrival_day(config);
        let (start, end) = crate::calendar::window_days(config.days_per_year, window);
        let days = end - start;
        let wd_day = (minute.day() + arrival).rem_euclid(dpy);
        let index = (wd_day >= start && wd_day < end).then_some(wd_day - start);
        let normal_factor = if kind == PlaceKind::BerryThicket {
            config.berry_year_factors.normal
        } else {
            config.hazel_year_factors.normal
        };
        let normal = i64::from(crop_of(config, kind, normal_factor).0);
        let capacity = i64::from(thicket_capacity(config, kind).0);
        let start_minute = crate::calendar::last_window_start_minute(config, window, minute).0;
        let grown_today = match index {
            Some(day_idx) if day_idx >= 0 => {
                (i128::from(normal) * i128::from(day_idx + 1)).div_euclid(i128::from(days)) as i64
            }
            _ => 0,
        };
        Self {
            in_window: index.is_some(),
            dpy,
            arrival,
            start,
            end,
            days,
            normal,
            capacity,
            grown_today,
            start_minute,
        }
    }

    #[inline]
    fn unchecked_stock(&self, share_per_mille: PerMille) -> i32 {
        if !self.in_window {
            0
        } else {
            ((self.capacity.min(self.grown_today) * i64::from(share_per_mille.0)).div_euclid(1_000))
                as i32
        }
    }

    #[inline]
    fn expected(&self, seen: i32, seen_minute: i64, share_per_mille: PerMille) -> i32 {
        if seen >= 0 && seen_minute >= self.start_minute {
            if !self.in_window {
                return seen;
            }
            let seen_day =
                (seen_minute.div_euclid(MINUTES_PER_DAY) + self.arrival).rem_euclid(self.dpy);
            let since_grown = if seen_day >= self.start && seen_day < self.end {
                let d = seen_day - self.start + 1;
                if self.normal < 1_000_000_000_000 {
                    (self.normal * d).div_euclid(self.days)
                } else {
                    (i128::from(self.normal) * i128::from(d)).div_euclid(i128::from(self.days))
                        as i64
                }
            } else {
                0
            };
            return (i64::from(seen) + self.grown_today - since_grown).min(self.capacity) as i32;
        }
        if !self.in_window {
            0
        } else {
            ((self.capacity.min(self.grown_today) * i64::from(share_per_mille.0)).div_euclid(1_000))
                as i32
        }
    }
}

/// Expected stock at a berry or hazel place by the calendar.
pub fn expected_food_stock(
    config: &ValleyConfig,
    kind: PlaceKind,
    seen: i32,
    seen_minute: i64,
    share_per_mille: PerMille,
    minute: Minute,
) -> i32 {
    StockExpecter::new(config, kind, minute).expected(seen, seen_minute, share_per_mille)
}

/// Whether `person` expects nuts at some remembered hazel place.
pub fn expects_nuts(view: &ForagerView<'_>) -> bool {
    let expect = StockExpecter::new(view.config, PlaceKind::HazelThicket, view.minute);
    for id in 0..view.places.count {
        if view.person.memory.known_places[id] >= 0
            && view.places.kind[id] == PlaceKind::HazelThicket
            && expect.expected(
                view.person.memory.place_stock[id],
                view.person.memory.place_checked_minute[id],
                view.person.nature.expected_stock_per_mille,
            ) > 0
        {
            return true;
        }
    }
    false
}

/// Whether the store is below target and nuts are expected at a remembered hazel place.
#[inline]
pub fn has_store_need(view: &ForagerView<'_>) -> bool {
    store_kcal(&view.person.store) < view.store_target_kcal && expects_nuts(view)
}

/// Remaining nut calories a person could carry under their load capacity.
#[inline]
pub fn nut_room_kcal(config: &ValleyConfig, person: &Forager) -> i64 {
    let cap = i64::from(person.nature.load_capacity_kg.0) * i64::from(config.nut_kcal_per_kg.0);
    (cap - carried_by_food(&person.carried).nuts).max(0)
}

/// Pure decision output returned by [`decide_task`]. Side effects from TS `chooseTask`
/// (`spareAxe` promotion, `trip`, `storeTrip`) are returned explicitly for `wake.rs` to apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskChoice {
    pub walk: Option<WalkFound>,
    pub production_per_hour: i32,
    pub expected_stock: i32,
    pub desired_carried_kcal: Option<i64>,
    pub kind: TaskKind,
    pub place_id: Option<usize>,
    pub target: Option<PointCm>,
    pub reason: ActionReason,
    pub practice: bool,
    pub promote_spare_axe: bool,
    pub set_trip: Option<Option<TripGoal>>,
    pub set_store_trip: bool,
}

impl TaskChoice {
    pub fn rest(reason: ActionReason) -> Self {
        Self {
            walk: None,
            production_per_hour: 0,
            expected_stock: 0,
            desired_carried_kcal: None,
            kind: TaskKind::Rest,
            place_id: None,
            target: None,
            reason,
            practice: false,
            promote_spare_axe: false,
            set_trip: None,
            set_store_trip: false,
        }
    }

    fn walk_to(target: PointCm, reason: ActionReason) -> Self {
        Self {
            walk: None,
            production_per_hour: 0,
            expected_stock: 0,
            desired_carried_kcal: None,
            kind: TaskKind::Walk,
            place_id: None,
            target: Some(target),
            reason,
            practice: false,
            promote_spare_axe: false,
            set_trip: None,
            set_store_trip: false,
        }
    }

    fn sleep_night() -> Self {
        Self {
            walk: None,
            production_per_hour: 0,
            expected_stock: 0,
            desired_carried_kcal: None,
            kind: TaskKind::Sleep,
            place_id: None,
            target: None,
            reason: ActionReason::Night,
            practice: false,
            promote_spare_axe: false,
            set_trip: None,
            set_store_trip: false,
        }
    }
}

/// Whether `point` lies within `person`'s hearth range (`None` is no limit).
#[inline]
pub fn in_range(person: &Forager, point: PointCm) -> bool {
    match person.nature.range_cm {
        None => true,
        Some(range) => {
            let r = i64::from(range.0);
            distance_sq(point, person.hearth) <= (r * r) as u64
        }
    }
}

fn estimate_from(
    view: &ForagerView<'_>,
    from: PointCm,
    to: PointCm,
    speed_cm_per_min: i32,
    height_cache: &mut BTreeMap<(i32, i32), i32>,
) -> i64 {
    let climb = cached_height(&view.nav.mesh, to, height_cache)
        - cached_height(&view.nav.mesh, from, height_cache);
    estimate_minutes(view.config, from, to, speed_cm_per_min, climb).0
}

fn must_go_home(
    view: &ForagerView<'_>,
    speed_cm_per_min: i32,
    height_cache: &mut BTreeMap<(i32, i32), i32>,
) -> bool {
    if at_hearth(view.person) {
        return false;
    }
    if !is_daylight(view.config, view.minute) {
        return true;
    }
    let home = estimate_from(
        view,
        view.person.position,
        view.person.hearth,
        speed_cm_per_min,
        height_cache,
    );
    home >= i64::from(view.config.dusk_hour) * 60
        - view.person.nature.dusk_margin_minutes.0
        - minute_of_day(view.minute)
}

fn can_visit(
    view: &ForagerView<'_>,
    point: PointCm,
    speed_cm_per_min: i32,
    height_cache: &mut BTreeMap<(i32, i32), i32>,
) -> bool {
    if !in_range(view.person, point) {
        return false;
    }
    let go = estimate_from(
        view,
        view.person.position,
        point,
        speed_cm_per_min,
        height_cache,
    );
    let back = estimate_minutes(view.config, point, view.person.hearth, speed_cm_per_min, 0).0;
    let left = i64::from(view.config.dusk_hour) * 60
        - view.person.nature.dusk_margin_minutes.0
        - minute_of_day(view.minute);
    go + back + 1 < left
}

fn work_at(
    view: &ForagerView<'_>,
    id: usize,
    kind: TaskKind,
    reason: ActionReason,
    rate: i32,
    stock: i32,
) -> TaskChoice {
    let target = if matches!(kind, TaskKind::Drink | TaskKind::Fish) {
        view.person
            .memory
            .known_banks
            .get_in(view.nav, id)
            .expect("known bank must exist")
            .point
    } else {
        PointCm::new(Cm(view.places.x[id]), Cm(view.places.y[id]))
    };
    let reach = if matches!(kind, TaskKind::Drink | TaskKind::Fish) {
        i64::from(view.config.reach_cm.0)
    } else {
        i64::from(view.places.radius_cm[id])
    };
    let here = distance_sq(view.person.position, target) <= (reach * reach) as u64;
    TaskChoice {
        walk: None,
        production_per_hour: rate,
        expected_stock: stock,
        desired_carried_kcal: None,
        kind: if here { kind } else { TaskKind::Walk },
        place_id: Some(id),
        target: if here { None } else { Some(target) },
        reason,
        practice: false,
        promote_spare_axe: false,
        set_trip: None,
        set_store_trip: false,
    }
}

fn explore(
    view: &ForagerView<'_>,
    reason: ActionReason,
    ignore_margin: bool,
    speed_cm_per_min: i32,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> TaskChoice {
    if let Some(point) = nearest_frontier_scratch(
        view.nav,
        &view.person.memory.knowledge,
        view.person.position,
        kcache,
        shared,
    ) && (ignore_margin || can_visit(view, point, speed_cm_per_min, &mut shared.height_cache))
    {
        return TaskChoice::walk_to(point, reason);
    }
    if !ignore_margin && !at_hearth(view.person) {
        TaskChoice::walk_to(view.person.hearth, ActionReason::GoingHome)
    } else {
        TaskChoice::rest(ActionReason::NoKnownRoute)
    }
}

fn water_goal(
    view: &ForagerView<'_>,
    severe: bool,
    speed_cm_per_min: i32,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> TaskChoice {
    water_goal_inner(view, severe, speed_cm_per_min, kcache, shared)
}

fn water_goal_inner(
    view: &ForagerView<'_>,
    severe: bool,
    speed_cm_per_min: i32,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> TaskChoice {
    let banks = nearest_banks_scratch(
        view.nav,
        view.config,
        view.person.position,
        &view.person.memory.knowledge,
        &view.person.memory.known_banks,
        speed_cm_per_min,
        3,
        None,
        kcache,
        shared,
    );
    let reach_sq = (i64::from(view.config.reach_cm.0) * i64::from(view.config.reach_cm.0)) as u64;
    let daylight = i64::from(view.config.dusk_hour) * 60
        - view.person.nature.dusk_margin_minutes.0
        - minute_of_day(view.minute);
    let mut searches = 0usize;
    for candidate in banks {
        let bank = candidate.bank;
        let here = distance_sq(view.person.position, bank.point) <= reach_sq;
        if here {
            return work_at(view, bank.id, TaskKind::Drink, ActionReason::Drinking, 0, 0);
        }
        if !severe && (!in_range(view.person, bank.point) || view.milk_only) {
            continue;
        }
        let back = estimate_minutes(
            view.config,
            bank.point,
            view.person.hearth,
            speed_cm_per_min,
            0,
        )
        .0;
        if !severe && candidate.minutes.0 + back + 1 > daylight {
            continue;
        }
        if searches >= 3 {
            break;
        }
        searches += 1;
        if let Some(walk) = route_for_scratch(
            view.config,
            view.nav,
            view.person,
            view.minute,
            bank.point,
            true,
            kcache,
            shared,
        ) {
            let mut choice = work_at(
                view,
                bank.id,
                TaskKind::Drink,
                ActionReason::SeekingWater,
                0,
                0,
            );
            choice.walk = Some(walk);
            return choice;
        }
    }
    explore(
        view,
        ActionReason::SeekingWater,
        severe,
        speed_cm_per_min,
        kcache,
        shared,
    )
}

#[inline]
fn reachability_place(
    view: &ForagerView<'_>,
    place_id: Option<usize>,
    point: PointCm,
    first: &mut Option<Option<usize>>,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> bool {
    let f = *first.get_or_insert_with(|| {
        route_triangle_scratch(
            view.nav,
            &view.person.memory.knowledge,
            view.person.position,
            None,
            shared,
        )
    });
    let Some(first_t) = f else {
        return false;
    };
    let last_t = if let Some(pid) = place_id
        && let Some(&tri) = view.place_triangles.get(pid)
        && tri >= 0
        && crate::routes::knows(&view.person.memory.knowledge, tri as usize)
    {
        tri as usize
    } else {
        let Some(t) =
            route_triangle_scratch(view.nav, &view.person.memory.knowledge, point, None, shared)
        else {
            return false;
        };
        t
    };
    let comps = known_components_ref(view.nav, &view.person.memory.knowledge, kcache);
    let c_first = comps.component_of(first_t);
    let c_last = comps.component_of(last_t);
    c_first >= 0 && c_first == c_last
}

#[inline]
fn reachability(
    view: &ForagerView<'_>,
    point: PointCm,
    first: &mut Option<Option<usize>>,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> bool {
    reachability_place(view, None, point, first, kcache, shared)
}

/// Exact integer ceil division for non-negative numerators and positive denominators.
#[inline]
const fn ceil_div(num: i128, den: i128) -> i64 {
    if num <= 0 {
        0
    } else {
        ((num + den - 1).div_euclid(den)) as i64
    }
}

/// Best remembered food source by one hour's expected food after the walk.
pub fn food_goal(view: &ForagerView<'_>, for_store: bool, to_pay: bool) -> Option<TaskChoice> {
    let speed = walk_speed(view.config, view.person) * 60;
    let mut kcache = KnowledgeCache::default();
    let mut shared = SharedNavScratch::default();
    let mut first_tri = None;
    food_goal_inner(
        view,
        for_store,
        to_pay,
        speed,
        &mut kcache,
        &mut shared,
        &mut first_tri,
    )
}

#[allow(clippy::too_many_arguments)]
fn consider_food_candidate(
    view: &ForagerView<'_>,
    id: usize,
    kind: TaskKind,
    target: PointCm,
    rate: i32,
    stock: i32,
    known_target_height: Option<i32>,
    speed: i32,
    person_height: i32,
    daylight: i64,
    pick_cost: i32,
    best: &mut Option<TaskChoice>,
    best_score: &mut Score,
    best_id: &mut usize,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
    first_tri: &mut Option<Option<usize>>,
) {
    let person = view.person;
    let rate_score = Score::whole(i64::from(rate));
    if rate <= pick_cost || rate_score.lt(*best_score) || !in_range(person, target) {
        return;
    }
    let lower_travel = estimate_minutes(view.config, person.position, target, speed, 0).0;
    if Score::of_rate(rate, lower_travel).lt(*best_score) {
        return;
    }
    let th = match known_target_height {
        Some(h) => h,
        None => cached_height(&view.nav.mesh, target, &mut shared.height_cache),
    };
    let travel = estimate_minutes(
        view.config,
        person.position,
        target,
        speed,
        th - person_height,
    )
    .0;
    let home = estimate_minutes(view.config, target, person.hearth, speed, 0).0;
    if travel + home + 1 > daylight {
        return;
    }
    let score = Score::of_rate(rate, travel);
    let place_hint = if matches!(kind, TaskKind::Pick | TaskKind::Nuts | TaskKind::Store) {
        Some(id)
    } else {
        None
    };
    if (score.gt(*best_score) || (score == *best_score && id < *best_id))
        && reachability_place(view, place_hint, target, first_tri, kcache, shared)
    {
        *best_score = score;
        *best_id = id;
        *best = Some(if kind == TaskKind::EatStore {
            if at_hearth(person) {
                TaskChoice {
                    walk: None,
                    production_per_hour: rate,
                    expected_stock: stock,
                    desired_carried_kcal: None,
                    kind,
                    place_id: None,
                    target: None,
                    reason: ActionReason::EatingFromTheStore,
                    practice: false,
                    promote_spare_axe: false,
                    set_trip: None,
                    set_store_trip: false,
                }
            } else {
                TaskChoice::walk_to(person.hearth, ActionReason::GoingHomeToEatFromTheStore)
            }
        } else {
            let reason = match kind {
                TaskKind::Pick => ActionReason::Foraging,
                TaskKind::Nuts => ActionReason::GatheringNuts,
                TaskKind::Store => ActionReason::GatheringNutsForTheStore,
                _ => ActionReason::Fishing,
            };
            work_at(view, id, kind, reason, rate, stock)
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn food_goal_inner(
    view: &ForagerView<'_>,
    for_store: bool,
    to_pay: bool,
    speed: i32,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
    first_tri: &mut Option<Option<usize>>,
) -> Option<TaskChoice> {
    food_goal_body(view, for_store, to_pay, speed, kcache, shared, first_tri)
}

#[allow(clippy::too_many_arguments)]
fn food_goal_body(
    view: &ForagerView<'_>,
    for_store: bool,
    to_pay: bool,
    speed: i32,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
    first_tri: &mut Option<Option<usize>>,
) -> Option<TaskChoice> {
    let person = view.person;
    let mut best: Option<TaskChoice> = None;
    let mut best_score = Score::NEG_ONE;
    let mut best_id = usize::MAX;
    let person_height = cached_height(&view.nav.mesh, person.position, &mut shared.height_cache);
    let daylight = i64::from(view.config.dusk_hour) * 60
        - person.nature.dusk_margin_minutes.0
        - minute_of_day(view.minute);
    let pick_cost = person.nature.rates.pick_kcal_per_hour.0;

    let fish_rate_at = |body_id: i32| -> i32 {
        match person.fish_memory.get(&body_id) {
            Some(mem) if mem.capacity > 0 => {
                (i128::from(person.skills.fish_rate) * i128::from(mem.stock))
                    .div_euclid(i128::from(mem.capacity)) as i32
            }
            Some(_) => 0,
            None => (i128::from(person.skills.fish_rate)
                * i128::from(person.nature.expected_stock_per_mille.0))
            .div_euclid(1_000) as i32,
        }
    };

    let stored = if for_store || to_pay {
        0
    } else {
        store_kcal(&person.store)
    };

    let mut floor = Score::NEG_ONE;
    if !for_store {
        let score_of = |target: PointCm,
                        rate: i32,
                        first_tri: &mut Option<Option<usize>>,
                        kcache: &mut KnowledgeCache,
                        shared: &mut SharedNavScratch|
         -> Score {
            if rate <= pick_cost {
                return Score::NEG_ONE;
            }
            let th = cached_height(&view.nav.mesh, target, &mut shared.height_cache);
            let travel = estimate_minutes(
                view.config,
                person.position,
                target,
                speed,
                th - person_height,
            )
            .0;
            let home = estimate_minutes(view.config, target, person.hearth, speed, 0).0;
            if travel + home + 1 > daylight {
                return Score::NEG_ONE;
            }
            if reachability(view, target, first_tri, kcache, shared) {
                Score::of_rate(rate, travel)
            } else {
                Score::NEG_ONE
            }
        };
        if stored > 0 {
            floor = score_of(
                person.hearth,
                view.config.store_kcal_per_hour.0,
                first_tri,
                kcache,
                shared,
            );
        }
        if person.skills.fish_rate > pick_cost {
            let nearest = nearest_banks_scratch(
                view.nav,
                view.config,
                person.position,
                &person.memory.knowledge,
                &person.memory.known_banks,
                speed,
                1,
                None,
                kcache,
                shared,
            );
            // The globally nearest bank is already the nearest bank for its own body_id.
            if let Some(nb) = nearest.first() {
                floor = floor.max(score_of(
                    nb.bank.point,
                    fish_rate_at(nb.bank.body_id),
                    first_tri,
                    kcache,
                    shared,
                ));
            }
        }
    }

    let full_berries = full_rate_of(
        person.skills.forage_rate,
        person.skills.nut_rate,
        person.skills.fish_rate,
        FoodKind::Berries,
    );
    let full_nuts = full_rate_of(
        person.skills.forage_rate,
        person.skills.nut_rate,
        person.skills.fish_rate,
        FoodKind::Nuts,
    );
    let _fullest = if for_store {
        full_nuts
    } else {
        full_berries.max(full_nuts)
    };
    let grid = view.food_grid;
    let places = view.places;
    let expect_berries = StockExpecter::new(view.config, PlaceKind::BerryThicket, view.minute);
    let expect_nuts = StockExpecter::new(view.config, PlaceKind::HazelThicket, view.minute);
    let ub_berry_stock = expect_berries.unchecked_stock(person.nature.expected_stock_per_mille);
    let ub_nut_stock = expect_nuts.unchecked_stock(person.nature.expected_stock_per_mille);
    let berry_cap = capacity_of(view.config, FoodKind::Berries).0;
    let nut_cap = capacity_of(view.config, FoodKind::Nuts).0;
    let ub_berry_rate = if berry_cap > 0 {
        ((i64::from(full_berries) * i64::from(ub_berry_stock)).div_euclid(i64::from(berry_cap)))
            as i32
    } else {
        0
    };
    let ub_nut_rate = if nut_cap > 0 {
        ((i64::from(full_nuts) * i64::from(ub_nut_stock)).div_euclid(i64::from(nut_cap))) as i32
    } else {
        0
    };
    let ub_max_rate = if for_store {
        ub_nut_rate
    } else {
        ub_berry_rate.max(ub_nut_rate)
    };
    let speed_i128 = i128::from(speed.max(1));
    let speed_i64 = i64::from(speed.max(1));
    let known_places = &person.memory.known_places;
    let place_stock = &person.memory.place_stock;
    let place_checked = &person.memory.place_checked_minute;
    let expected_pm = person.nature.expected_stock_per_mille;
    let px = person.position.x.0;
    let py = person.position.y.0;
    let cols = grid.columns as i32;
    let cell_size = grid.size_cm.max(1);

    if cols > 0 && !grid.cells.is_empty() {
        let cell_count = grid.cells.len();
        if kcache.known_food_rev != person.memory.known_food_rev
            || kcache.known_food_grid.len() != cell_count
        {
            kcache.known_food_grid.clear();
            kcache.known_food_grid.resize(cell_count, u16::MAX);
            kcache.known_food_cells.clear();
            let mut cell = 0usize;
            for row in 0..cols {
                for col in 0..cols {
                    let ids = &grid.cells[cell];
                    if !ids.is_empty() {
                        let mut list = Vec::new();
                        for (idx_in_cell, &id) in ids.iter().enumerate() {
                            if known_places[id] >= 0 {
                                list.push(KnownFoodEntry {
                                    id: id as u32,
                                    order: ((cell as u32) << 12) | (idx_in_cell as u32),
                                    x: places.x[id],
                                    y: places.y[id],
                                    height: view.place_heights[id],
                                    is_berry: places.kind[id] == PlaceKind::BerryThicket,
                                });
                            }
                        }
                        if !list.is_empty() {
                            kcache.known_food_grid[cell] = kcache.known_food_cells.len() as u16;
                            kcache.known_food_cells.push(KnownFoodCell {
                                cx0: grid.x0 + col * cell_size,
                                cy0: grid.y0 + row * cell_size,
                                places: list,
                            });
                        }
                    }
                    cell += 1;
                }
            }
            kcache.known_food_rev = person.memory.known_food_rev;
        }

        if !kcache.known_food_cells.is_empty() {
            let pcol = ((px - grid.x0).div_euclid(cell_size)).clamp(0, cols - 1);
            let prow = ((py - grid.y0).div_euclid(cell_size)).clamp(0, cols - 1);
            let last_ring = pcol.max(cols - 1 - pcol).max(prow).max(cols - 1 - prow);
            let mut best_order = u32::MAX;
            let mut best_is_berry = false;
            let mut best_stock = 0i32;
            let mut best_rate = 0i32;
            let mut tie_seen = false;
            shared.food_ties.clear();

            // Exact squared-distance bounds for UNCHECKED places (checked places run separately below).
            let mut bound_for = best_score;
            let mut thresh_for = floor.max(best_score);
            let mut max_sq_ub_max = thresh_for.max_dist_sq_p1(ub_max_rate, speed_i64);
            let mut max_sq_ub_berries = best_score.max_dist_sq_p1(ub_berry_rate, speed_i64);
            let mut max_sq_ub_nuts = best_score.max_dist_sq_p1(ub_nut_rate, speed_i64);
            let ub_berry_score = Score::whole(i64::from(ub_berry_rate));
            let ub_nut_score = Score::whole(i64::from(ub_nut_rate));

            if ub_max_rate > pick_cost {
                let mut visit_cell = |col: i32,
                                      row: i32,
                                      best: &mut Option<TaskChoice>,
                                      best_score: &mut Score,
                                      best_id: &mut usize,
                                      shared: &mut SharedNavScratch,
                                      first_tri: &mut Option<Option<usize>>,
                                      bound_for: &mut Score,
                                      thresh_for: &mut Score,
                                      max_sq_ub_max: &mut Option<u128>,
                                      max_sq_ub_berries: &mut Option<u128>,
                                      max_sq_ub_nuts: &mut Option<u128>,
                                      best_order: &mut u32,
                                      best_is_berry: &mut bool,
                                      best_stock: &mut i32,
                                      best_rate: &mut i32,
                                      tie_seen: &mut bool| {
                    if col < 0 || row < 0 || col >= cols || row >= cols {
                        return;
                    }
                    let cell = (row as usize) * grid.columns + (col as usize);
                    let kf_idx = kcache.known_food_grid[cell];
                    if kf_idx == u16::MAX {
                        return;
                    }
                    let kf = &kcache.known_food_cells[kf_idx as usize];
                    let nx = px.clamp(kf.cx0, kf.cx0 + cell_size);
                    let ny = py.clamp(kf.cy0, kf.cy0 + cell_size);
                    let dx = i64::from(px - nx);
                    let dy = i64::from(py - ny);
                    let min_d_sq = (dx * dx + dy * dy) as u128;
                    if let Some(lim) = *max_sq_ub_max
                        && min_d_sq >= lim
                    {
                        return;
                    }
                    for entry in &kf.places {
                        let id = entry.id as usize;
                        // Checked places are handled in the compact `checked_food_list` pass below.
                        if place_checked[id] >= 0 {
                            continue;
                        }
                        if for_store && entry.is_berry {
                            continue;
                        }
                        let (stock, rate, rate_score, max_sq_kind) = if entry.is_berry {
                            (
                                ub_berry_stock,
                                ub_berry_rate,
                                ub_berry_score,
                                *max_sq_ub_berries,
                            )
                        } else {
                            (ub_nut_stock, ub_nut_rate, ub_nut_score, *max_sq_ub_nuts)
                        };
                        if stock <= 0 || rate <= pick_cost || rate_score.lt(*best_score) {
                            continue;
                        }
                        let tdx = i64::from(px - entry.x);
                        let tdy = i64::from(py - entry.y);
                        let d_sq = (tdx * tdx + tdy * tdy) as u128;
                        if let Some(lim) = max_sq_kind
                            && d_sq >= lim
                        {
                            continue;
                        }
                        let target = PointCm::new(Cm(entry.x), Cm(entry.y));
                        if !in_range(person, target) {
                            continue;
                        }
                        let travel = estimate_minutes(
                            view.config,
                            person.position,
                            target,
                            speed,
                            entry.height - person_height,
                        )
                        .0;
                        let home = estimate_minutes(view.config, target, person.hearth, speed, 0).0;
                        if travel + home + 1 > daylight {
                            continue;
                        }
                        let score = Score::of_rate(rate, travel);
                        let is_gt = score.gt(*best_score);
                        let is_eq = !is_gt && score.eq_val(*best_score);
                        if !is_gt && !is_eq {
                            continue;
                        }
                        if is_eq
                            && !*tie_seen
                            && score == *best_score
                            && id >= *best_id
                            && entry.order > *best_order
                        {
                            continue;
                        }
                        let f = *first_tri.get_or_insert_with(|| {
                            route_triangle_scratch(
                                view.nav,
                                &view.person.memory.knowledge,
                                view.person.position,
                                None,
                                shared,
                            )
                        });
                        let Some(first_t) = f else {
                            continue;
                        };
                        let last_t = if let Some(&tri) = view.place_triangles.get(id)
                            && tri >= 0
                            && crate::routes::knows(&view.person.memory.knowledge, tri as usize)
                        {
                            tri as usize
                        } else {
                            let Some(t) = route_triangle_scratch(
                                view.nav,
                                &view.person.memory.knowledge,
                                target,
                                None,
                                shared,
                            ) else {
                                continue;
                            };
                            t
                        };
                        let comps = {
                            let needs_build = kcache.components.as_ref().is_none_or(|s| {
                                s.revision != view.person.memory.knowledge.revision
                            });
                            if needs_build {
                                let built = crate::routes::compute_components_pub(
                                    view.nav,
                                    &view.person.memory.knowledge,
                                );
                                kcache.components = Some(built);
                            }
                            kcache.components.as_ref().expect("built")
                        };
                        let c_first = comps.component_of(first_t);
                        let c_last = comps.component_of(last_t);
                        if c_first < 0 || c_first != c_last {
                            continue;
                        }
                        let task_kind = if entry.is_berry {
                            TaskKind::Pick
                        } else if for_store {
                            TaskKind::Store
                        } else {
                            TaskKind::Nuts
                        };
                        if is_gt {
                            *best_score = score;
                            *best_id = id;
                            *best_order = entry.order;
                            *best_is_berry = entry.is_berry;
                            *best_stock = stock;
                            *best_rate = rate;
                            let reason = if entry.is_berry {
                                ActionReason::Foraging
                            } else if for_store {
                                ActionReason::GatheringNutsForTheStore
                            } else {
                                ActionReason::GatheringNuts
                            };
                            *best = Some(work_at(view, id, task_kind, reason, rate, stock));
                            *tie_seen = false;
                            shared.food_ties.clear();
                            if *best_score != *bound_for {
                                *bound_for = *best_score;
                                *max_sq_ub_berries =
                                    best_score.max_dist_sq_p1(ub_berry_rate, speed_i64);
                                *max_sq_ub_nuts = best_score.max_dist_sq_p1(ub_nut_rate, speed_i64);
                            }
                            let new_thresh = floor.max(*best_score);
                            if new_thresh != *thresh_for {
                                *thresh_for = new_thresh;
                                *max_sq_ub_max = new_thresh.max_dist_sq_p1(ub_max_rate, speed_i64);
                            }
                        } else {
                            if !*tie_seen {
                                shared.food_ties.push(FoodTieCandidate {
                                    order: *best_order,
                                    id: *best_id,
                                    is_berry: *best_is_berry,
                                    rate: *best_rate,
                                    stock: *best_stock,
                                    score: *best_score,
                                });
                                *tie_seen = true;
                            }
                            shared.food_ties.push(FoodTieCandidate {
                                order: entry.order,
                                id,
                                is_berry: entry.is_berry,
                                rate,
                                stock,
                                score,
                            });
                        }
                    }
                };

                for ring in 0..=last_ring {
                    if ring >= 2
                        && let Some(lim) = max_sq_ub_max
                    {
                        let min_cm = i64::from(ring - 1) * i64::from(cell_size);
                        let min_sq = (min_cm as u128) * (min_cm as u128);
                        if min_sq >= lim {
                            break;
                        }
                    }
                    if ring == 0 {
                        visit_cell(
                            pcol,
                            prow,
                            &mut best,
                            &mut best_score,
                            &mut best_id,
                            shared,
                            first_tri,
                            &mut bound_for,
                            &mut thresh_for,
                            &mut max_sq_ub_max,
                            &mut max_sq_ub_berries,
                            &mut max_sq_ub_nuts,
                            &mut best_order,
                            &mut best_is_berry,
                            &mut best_stock,
                            &mut best_rate,
                            &mut tie_seen,
                        );
                    } else {
                        for c in (pcol - ring)..=(pcol + ring) {
                            visit_cell(
                                c,
                                prow - ring,
                                &mut best,
                                &mut best_score,
                                &mut best_id,
                                shared,
                                first_tri,
                                &mut bound_for,
                                &mut thresh_for,
                                &mut max_sq_ub_max,
                                &mut max_sq_ub_berries,
                                &mut max_sq_ub_nuts,
                                &mut best_order,
                                &mut best_is_berry,
                                &mut best_stock,
                                &mut best_rate,
                                &mut tie_seen,
                            );
                            visit_cell(
                                c,
                                prow + ring,
                                &mut best,
                                &mut best_score,
                                &mut best_id,
                                shared,
                                first_tri,
                                &mut bound_for,
                                &mut thresh_for,
                                &mut max_sq_ub_max,
                                &mut max_sq_ub_berries,
                                &mut max_sq_ub_nuts,
                                &mut best_order,
                                &mut best_is_berry,
                                &mut best_stock,
                                &mut best_rate,
                                &mut tie_seen,
                            );
                        }
                        for r in (prow - ring + 1)..=(prow + ring - 1) {
                            visit_cell(
                                pcol - ring,
                                r,
                                &mut best,
                                &mut best_score,
                                &mut best_id,
                                shared,
                                first_tri,
                                &mut bound_for,
                                &mut thresh_for,
                                &mut max_sq_ub_max,
                                &mut max_sq_ub_berries,
                                &mut max_sq_ub_nuts,
                                &mut best_order,
                                &mut best_is_berry,
                                &mut best_stock,
                                &mut best_rate,
                                &mut tie_seen,
                            );
                            visit_cell(
                                pcol + ring,
                                r,
                                &mut best,
                                &mut best_score,
                                &mut best_id,
                                shared,
                                first_tri,
                                &mut bound_for,
                                &mut thresh_for,
                                &mut max_sq_ub_max,
                                &mut max_sq_ub_berries,
                                &mut max_sq_ub_nuts,
                                &mut best_order,
                                &mut best_is_berry,
                                &mut best_stock,
                                &mut best_rate,
                                &mut tie_seen,
                            );
                        }
                    }
                }
            }

            // Checked food places (usually only ~10–60 per person); preserve exact Stage G row-major order.
            for &id_u32 in &person.memory.checked_food_list {
                let id = id_u32 as usize;
                let kind = places.kind[id];
                let is_berry = kind == PlaceKind::BerryThicket;
                if for_store && is_berry {
                    continue;
                }
                let (full, cap) = if is_berry {
                    (full_berries, berry_cap)
                } else {
                    (full_nuts, nut_cap)
                };
                if full <= pick_cost {
                    continue;
                }
                let target = PointCm::new(Cm(places.x[id]), Cm(places.y[id]));
                if !in_range(person, target) {
                    continue;
                }
                let stock = if is_berry {
                    expect_berries.expected(place_stock[id], place_checked[id], expected_pm)
                } else {
                    expect_nuts.expected(place_stock[id], place_checked[id], expected_pm)
                };
                if stock <= 0 {
                    continue;
                }
                let rate = if cap > 0 {
                    ((i64::from(full) * i64::from(stock)).div_euclid(i64::from(cap))) as i32
                } else {
                    0
                };
                if rate <= pick_cost || Score::whole(i64::from(rate)).lt(best_score) {
                    continue;
                }
                let tdx = i64::from(px - target.x.0);
                let tdy = i64::from(py - target.y.0);
                let dist_cm = ((tdx * tdx + tdy * tdy) as u64).isqrt() as i64;
                let lower_travel = if dist_cm <= 0 {
                    0
                } else {
                    (dist_cm + speed_i64 - 1) / speed_i64
                };
                if Score::of_rate(rate, lower_travel).lt(best_score) {
                    continue;
                }
                let travel = estimate_minutes(
                    view.config,
                    person.position,
                    target,
                    speed,
                    view.place_heights[id] - person_height,
                )
                .0;
                let home = estimate_minutes(view.config, target, person.hearth, speed, 0).0;
                if travel + home + 1 > daylight {
                    continue;
                }
                let score = Score::of_rate(rate, travel);
                let is_gt = score.gt(best_score);
                let is_eq = !is_gt && score.eq_val(best_score);
                if !is_gt && !is_eq {
                    continue;
                }
                if !reachability_place(view, Some(id), target, first_tri, kcache, shared) {
                    continue;
                }
                let col = ((target.x.0 - grid.x0).div_euclid(cell_size)).clamp(0, cols - 1);
                let row = ((target.y.0 - grid.y0).div_euclid(cell_size)).clamp(0, cols - 1);
                let cell = (row as usize) * grid.columns + (col as usize);
                let idx_in_cell = grid.cells[cell]
                    .iter()
                    .position(|&pid| pid == id)
                    .unwrap_or(0);
                let order = ((cell as u32) << 12) | (idx_in_cell as u32);
                if is_gt {
                    best_score = score;
                    best_id = id;
                    best_order = order;
                    best_is_berry = is_berry;
                    best_stock = stock;
                    best_rate = rate;
                    let task_kind = if is_berry {
                        TaskKind::Pick
                    } else if for_store {
                        TaskKind::Store
                    } else {
                        TaskKind::Nuts
                    };
                    let reason = if is_berry {
                        ActionReason::Foraging
                    } else if for_store {
                        ActionReason::GatheringNutsForTheStore
                    } else {
                        ActionReason::GatheringNuts
                    };
                    best = Some(work_at(view, id, task_kind, reason, rate, stock));
                    tie_seen = false;
                    shared.food_ties.clear();
                } else {
                    if !tie_seen {
                        shared.food_ties.push(FoodTieCandidate {
                            order: best_order,
                            id: best_id,
                            is_berry: best_is_berry,
                            rate: best_rate,
                            stock: best_stock,
                            score: best_score,
                        });
                        tie_seen = true;
                    }
                    shared.food_ties.push(FoodTieCandidate {
                        order,
                        id,
                        is_berry,
                        rate,
                        stock,
                        score,
                    });
                }
            }

            if !shared.food_ties.is_empty() {
                shared.food_ties.sort_unstable_by_key(|t| t.order);
                best = None;
                best_score = Score::NEG_ONE;
                best_id = usize::MAX;
                for t in &shared.food_ties {
                    if t.score.gt(best_score) || (t.score == best_score && t.id < best_id) {
                        best_score = t.score;
                        best_id = t.id;
                        let task_kind = if t.is_berry {
                            TaskKind::Pick
                        } else if for_store {
                            TaskKind::Store
                        } else {
                            TaskKind::Nuts
                        };
                        let reason = if t.is_berry {
                            ActionReason::Foraging
                        } else if for_store {
                            ActionReason::GatheringNutsForTheStore
                        } else {
                            ActionReason::GatheringNuts
                        };
                        best = Some(work_at(view, t.id, task_kind, reason, t.rate, t.stock));
                    }
                }
            }
        }
    }

    if for_store {
        return best;
    }

    if stored > 0 {
        consider_food_candidate(
            view,
            places.count,
            TaskKind::EatStore,
            person.hearth,
            view.config.store_kcal_per_hour.0,
            stored as i32,
            None,
            speed,
            person_height,
            daylight,
            pick_cost,
            &mut best,
            &mut best_score,
            &mut best_id,
            kcache,
            shared,
            first_tri,
        );
    }

    if Score::whole(i64::from(person.skills.fish_rate)).gt(best_score) {
        let least = floor.max(best_score);
        let known_bodies = person.memory.known_banks.known_body_set();
        let unfished = (i128::from(person.skills.fish_rate)
            * i128::from(person.nature.expected_stock_per_mille.0))
        .div_euclid(1_000) as i32;
        let mut top_rate = unfished;
        for &body_id in person.fish_memory.keys() {
            if known_bodies.contains(&body_id) {
                top_rate = top_rate.max(fish_rate_at(body_id));
            }
        }
        let mut ready = CellHeap::with_capacity(8);
        let offer_box = |body_id: i32,
                         x0: i32,
                         y0: i32,
                         x1: i32,
                         y1: i32,
                         min_h_cm: i32,
                         ready: &mut CellHeap| {
            let rate = fish_rate_at(body_id);
            if Score::whole(i64::from(rate)).lt(least) || rate <= pick_cost {
                return;
            }
            let cp = PointCm::new(
                Cm(person.position.x.0.clamp(x0, x1)),
                Cm(person.position.y.0.clamp(y0, y1)),
            );
            let dist_p = distance(person.position, cp);
            let min_p = ceil_div(i128::from(dist_p.0), speed_i128);
            if Score::of_rate(rate, min_p).lt(least) {
                return;
            }
            let ch = PointCm::new(
                Cm(person.hearth.x.0.clamp(x0, x1)),
                Cm(person.hearth.y.0.clamp(y0, y1)),
            );
            let dist_h = distance(person.hearth, ch);
            let min_h = ceil_div(i128::from(dist_h.0), speed_i128);
            if min_p + min_h + 1 > daylight {
                return;
            }
            let bound = estimate_minutes(
                view.config,
                person.position,
                cp,
                speed,
                min_h_cm - person_height,
            );
            ready.push(body_id as u32, bound.0);
        };
        let offer = |body_id: i32, ready: &mut CellHeap| {
            let Some((x0, y0, x1, y1, min_h_cm)) = body_box(view.nav, body_id) else {
                return;
            };
            offer_box(body_id, x0, y0, x1, y1, min_h_cm, ready);
        };

        if Score::whole(i64::from(unfished)).lt(least) {
            let mut pending: Vec<(i32, i64)> = person
                .fish_memory
                .keys()
                .copied()
                .filter(|&body_id| {
                    known_bodies.contains(&body_id) && fish_rate_at(body_id) > pick_cost
                })
                .filter_map(|body_id| {
                    let d = body_distance_bound(view.nav, person.position, body_id)?;
                    Some((body_id, ceil_div(i128::from(d.0), speed_i128)))
                })
                .collect();
            pending.sort_by_key(|&(id, mins)| (mins, id));
            let mut next = 0usize;
            loop {
                let nearest_bound = ready.min_priority().unwrap_or(i64::MAX);
                while next < pending.len() && pending[next].1 <= nearest_bound {
                    offer(pending[next].0, &mut ready);
                    next += 1;
                }
                let Some((body_idx, bound)) = ready.pop() else {
                    break;
                };
                if Score::whole(i64::from(top_rate)).lt(best_score)
                    || Score::whole(i64::from(top_rate)).eq_val(best_score)
                    || Score::of_rate(top_rate, bound).lt(best_score)
                {
                    break;
                }
                let body_id = body_idx as i32;
                let possible = fish_rate_at(body_id);
                if Score::whole(i64::from(possible)).lt(best_score)
                    || Score::whole(i64::from(possible)).eq_val(best_score)
                    || Score::of_rate(possible, bound).lt(best_score)
                {
                    continue;
                }
                let cand = nearest_banks_scratch(
                    view.nav,
                    view.config,
                    person.position,
                    &person.memory.knowledge,
                    &person.memory.known_banks,
                    speed,
                    1,
                    Some(body_id),
                    kcache,
                    shared,
                );
                if let Some(c) = cand.first() {
                    let rate = fish_rate_at(body_id);
                    let stock = person
                        .fish_memory
                        .get(&body_id)
                        .map_or(rate.div_euclid(60), |m| m.stock);
                    consider_food_candidate(
                        view,
                        c.bank.id,
                        TaskKind::Fish,
                        c.bank.point,
                        rate,
                        stock,
                        None,
                        speed,
                        person_height,
                        daylight,
                        pick_cost,
                        &mut best,
                        &mut best_score,
                        &mut best_id,
                        kcache,
                        shared,
                        first_tri,
                    );
                }
            }
        } else {
            let waters = &view.nav.body_grid;
            let cols = waters.columns as i32;
            let col = ((person.position.x.0 - waters.x0).div_euclid(waters.size_cm.max(1)))
                .clamp(0, cols - 1);
            let row = ((person.position.y.0 - waters.y0).div_euclid(waters.size_cm.max(1)))
                .clamp(0, cols - 1);
            let last_ring = col.max(cols - 1 - col).max(row).max(cols - 1 - row);
            let mut ring = 0i32;
            let bstamp = shared.next_body_stamp(view.nav.bank_index.body_boxes.len());
            let ring_minutes = |r: i32| -> i64 {
                ceil_div(
                    i128::from((r - 1).max(0)) * i128::from(waters.size_cm),
                    speed_i128,
                )
            };
            let take_cell =
                |c: i32, r: i32, ready: &mut CellHeap, shared: &mut SharedNavScratch| {
                    if c < 0 || r < 0 || c >= cols || r >= cols {
                        return;
                    }
                    let idx = (r as usize) * waters.columns + (c as usize);
                    if let Some(cell) = waters.slot_cells.get(idx) {
                        let boxes = &view.nav.bank_index.body_boxes;
                        let known_banks = &person.memory.known_banks;
                        for &slot_u32 in cell {
                            let slot = slot_u32 as usize;
                            if shared.body_stamp[slot] != bstamp {
                                shared.body_stamp[slot] = bstamp;
                                if known_banks.contains_body_slot(slot) {
                                    let b = boxes[slot];
                                    offer_box(b.id, b.x0, b.y0, b.x1, b.y1, b.height, ready);
                                }
                            }
                        }
                    }
                };
            loop {
                let nearest_bound = ready.min_priority().unwrap_or(i64::MAX);
                while ring <= last_ring && ring_minutes(ring) <= nearest_bound {
                    let rm = ring_minutes(ring);
                    if Score::of_rate(top_rate, rm).lt(least)
                        || top_rate <= pick_cost
                        || rm + 1 > daylight
                    {
                        ring = last_ring + 1;
                        break;
                    }
                    if ring == 0 {
                        take_cell(col, row, &mut ready, shared);
                    } else {
                        for c in (col - ring)..=(col + ring) {
                            take_cell(c, row - ring, &mut ready, shared);
                            take_cell(c, row + ring, &mut ready, shared);
                        }
                        for r in (row - ring + 1)..=(row + ring - 1) {
                            take_cell(col - ring, r, &mut ready, shared);
                            take_cell(col + ring, r, &mut ready, shared);
                        }
                    }
                    ring += 1;
                }
                let Some((body_idx, bound)) = ready.pop() else {
                    break;
                };
                if Score::whole(i64::from(top_rate)).lt(best_score)
                    || Score::whole(i64::from(top_rate)).eq_val(best_score)
                    || Score::of_rate(top_rate, bound).lt(best_score)
                {
                    break;
                }
                let body_id = body_idx as i32;
                let possible = fish_rate_at(body_id);
                if Score::whole(i64::from(possible)).lt(best_score)
                    || Score::whole(i64::from(possible)).eq_val(best_score)
                    || Score::of_rate(possible, bound).lt(best_score)
                {
                    continue;
                }
                let cand = nearest_banks_scratch(
                    view.nav,
                    view.config,
                    person.position,
                    &person.memory.knowledge,
                    &person.memory.known_banks,
                    speed,
                    1,
                    Some(body_id),
                    kcache,
                    shared,
                );
                if let Some(c) = cand.first() {
                    let rate = fish_rate_at(body_id);
                    let stock = person
                        .fish_memory
                        .get(&body_id)
                        .map_or(rate.div_euclid(60), |m| m.stock);
                    consider_food_candidate(
                        view,
                        c.bank.id,
                        TaskKind::Fish,
                        c.bank.point,
                        rate,
                        stock,
                        None,
                        speed,
                        person_height,
                        daylight,
                        pick_cost,
                        &mut best,
                        &mut best_score,
                        &mut best_id,
                        kcache,
                        shared,
                        first_tri,
                    );
                }
            }
        }
    }

    best
}

fn wood_goal(
    view: &ForagerView<'_>,
    speed: i32,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
    first_tri: &mut Option<Option<usize>>,
) -> Option<TaskChoice> {
    let person = view.person;
    let mut best: Option<usize> = None;
    let mut best_minutes = i64::MAX;
    let mut best_stock = 0i32;
    let person_height = cached_height(&view.nav.mesh, person.position, &mut shared.height_cache);
    let daylight = i64::from(view.config.dusk_hour) * 60
        - person.nature.dusk_margin_minutes.0
        - minute_of_day(view.minute);

    for id in 0..view.places.count {
        if person.memory.known_places[id] < 0 {
            continue;
        }
        let kind = view.places.kind[id];
        if !matches!(kind, PlaceKind::BerryThicket | PlaceKind::WoodStand) {
            continue;
        }
        let stock = if person.memory.place_wood[id] < 0 {
            let full = if kind == PlaceKind::BerryThicket {
                view.config.berry_thicket_wood_kg.0
            } else {
                view.config.stand_wood_kg.0
            };
            (i128::from(full) * i128::from(person.nature.expected_stock_per_mille.0))
                .div_euclid(1_000) as i32
        } else {
            person.memory.place_wood[id]
        };
        if stock <= 0 {
            continue;
        }
        let target = PointCm::new(Cm(view.places.x[id]), Cm(view.places.y[id]));
        let travel = estimate_minutes(
            view.config,
            person.position,
            target,
            speed,
            view.place_heights[id] - person_height,
        )
        .0;
        if travel >= best_minutes
            || !in_range(person, target)
            || !reachability_place(view, Some(id), target, first_tri, kcache, shared)
        {
            continue;
        }
        let back = estimate_minutes(view.config, target, person.hearth, speed, 0).0;
        if travel + back + 1 > daylight {
            continue;
        }
        best = Some(id);
        best_minutes = travel;
        best_stock = stock;
    }

    best.map(|id| {
        work_at(
            view,
            id,
            TaskKind::Gather,
            if person.trip_wood.0 > 0 {
                ActionReason::FillingALoad
            } else {
                ActionReason::Gathering
            },
            person.skills.wood_rate,
            best_stock,
        )
    })
}

fn non_walker_task(view: &ForagerView<'_>, severe: bool) -> TaskChoice {
    let reach_sq = (i64::from(view.config.reach_cm.0) * i64::from(view.config.reach_cm.0)) as u64;
    if (severe || view.person.thirsty) && !view.milk_only {
        let mut found_id: Option<usize> = None;
        view.person
            .memory
            .known_banks
            .for_each_in(view.nav, |bank| {
                if found_id.is_none() && distance_sq(view.person.position, bank.point) <= reach_sq {
                    found_id = Some(bank.id);
                }
            });
        if let Some(bank_id) = found_id {
            return work_at(view, bank_id, TaskKind::Drink, ActionReason::Drinking, 0, 0);
        }
    }
    if !is_daylight(view.config, view.minute) {
        return TaskChoice::sleep_night();
    }
    TaskChoice::rest(ActionReason::WaitingToBeCarried)
}

/// Family food need (Life 19): spare food carried beyond self-satiation falls short of the day's
/// food for children at home who eat solid food.
#[inline]
pub fn family_food_need(person: &Forager, family_day_kcal: i64) -> i64 {
    if family_day_kcal <= 0 {
        return 0;
    }
    let spare = carried_kcal(&person.carried)
        - (i64::from(person.nature.satiation_kcal.0) - i64::from(person.energy_kcal.0)).max(0);
    if spare < family_day_kcal {
        family_day_kcal
    } else {
        0
    }
}

/// Complete Life 19 priority decision rule accepting `&ForagerView` only (never `&ValleyState`).
pub fn decide_task(view: &ForagerView<'_>) -> TaskChoice {
    let mut kcache = KnowledgeCache::default();
    decide_task_with_cache(view, &mut kcache)
}

/// Same bounded decision rule as [`decide_task`], reusing a caller-owned [`KnowledgeCache`].
pub fn decide_task_with_cache(view: &ForagerView<'_>, kcache: &mut KnowledgeCache) -> TaskChoice {
    let mut shared = SharedNavScratch::default();
    decide_task_with_workspace(view, kcache, &mut shared)
}

/// Same bounded decision rule reusing both per-person `kcache` and valley-shared `shared` buffers.
pub fn decide_task_with_workspace(
    view: &ForagerView<'_>,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> TaskChoice {
    let person = view.person;
    let pcfg = person_config(view.config, &person.nature);
    let severe = person.water_deficit_ml >= water_thresholds_ref(&pcfg).urgent;
    if !view.can_walk {
        return non_walker_task(view, severe);
    }
    let speed = walk_speed(view.config, person) * 60;
    let mut first_tri = None;

    if severe {
        return water_goal(view, true, speed, kcache, shared);
    }
    if must_go_home(view, speed, &mut shared.height_cache) {
        return TaskChoice::walk_to(person.hearth, ActionReason::GoingHome);
    }
    if !is_daylight(view.config, view.minute) {
        return TaskChoice::sleep_night();
    }
    if minute_of_day(view.minute)
        >= i64::from(view.config.dusk_hour) * 60 - person.nature.dusk_margin_minutes.0
    {
        return TaskChoice::rest(ActionReason::TooLateToSetOut);
    }
    if person.thirsty {
        return water_goal(view, false, speed, kcache, shared);
    }
    if person.log > 0 && !at_hearth(person) {
        return TaskChoice::walk_to(person.hearth, ActionReason::TakingALogHome);
    }
    if !person.hungry
        && person.trip_wood.0 >= person.nature.load_capacity_kg.0
        && !at_hearth(person)
    {
        return TaskChoice::walk_to(person.hearth, ActionReason::TakingALoadHome);
    }
    if !person.hungry
        && person.trip_wood.0 > 0
        && person.trip_wood.0 < person.nature.load_capacity_kg.0
    {
        return wood_goal(view, speed, kcache, shared, &mut first_tri).unwrap_or_else(|| {
            explore(
                view,
                ActionReason::SeekingWood,
                false,
                speed,
                kcache,
                shared,
            )
        });
    }
    if !person.hungry && person.store_trip && !at_hearth(person) {
        let home = TaskChoice::walk_to(person.hearth, ActionReason::TakingNutsHomeToStore);
        return if nut_room_kcal(view.config, person) <= 0 {
            home
        } else {
            food_goal_inner(view, true, false, speed, kcache, shared, &mut first_tri)
                .unwrap_or(home)
        };
    }

    let store_choice = if !person.hungry && !person.short_of_wood && has_store_need(view) {
        food_goal_inner(view, true, false, speed, kcache, shared, &mut first_tri)
    } else {
        None
    };

    if !person.hungry && !person.short_of_wood && store_choice.is_none() {
        let mut promote_spare_axe = false;
        if person.group_id.is_none() {
            let talk_sq = (i64::from(view.config.talk_radius_cm.0)
                * i64::from(view.config.talk_radius_cm.0)) as u64;
            let comp_sq = (i64::from(person.nature.company_radius_cm.0)
                * i64::from(person.nature.company_radius_cm.0)) as u64;
            let mut seen: Vec<(usize, PointCm)> = view
                .seen_company
                .iter()
                .copied()
                .filter(|&(_, point)| {
                    distance_sq(point, person.position) <= comp_sq
                        && can_visit(view, point, speed, &mut shared.height_cache)
                })
                .collect();
            seen.sort_by_key(|&(id, point)| (distance_sq(point, person.position), id));
            if let Some((_, point)) = seen
                .into_iter()
                .find(|&(_, point)| distance_sq(point, person.position) > talk_sq)
            {
                return TaskChoice::walk_to(point, ActionReason::SeekingCompany);
            }
            let mut flags = Vec::new();
            for &(id, flag) in &view.known_flags {
                if distance_sq(flag, person.position) <= comp_sq
                    && can_visit(view, flag, speed, &mut shared.height_cache)
                {
                    let mins =
                        estimate_from(view, person.position, flag, speed, &mut shared.height_cache);
                    flags.push((mins, id, flag));
                }
            }
            flags.sort_by_key(|&(mins, id, _)| (mins, id));
            if let Some((_, _, flag)) = flags.first().copied() {
                return if person.position == flag {
                    TaskChoice::rest(ActionReason::WaitingForCompany)
                } else {
                    TaskChoice::walk_to(flag, ActionReason::SeekingCompany)
                };
            }
        } else {
            let plan = if person.nature.work_per_mille.0 < 1_000 {
                None
            } else if person.axe.is_none() && person.spare_axe.is_some() {
                promote_spare_axe = true;
                view.hut_plan_with_spare
            } else {
                view.hut_plan
            };
            if let Some(hut_plan) = plan {
                let mut choice = match hut_plan {
                    HutPlan::Make => {
                        if at_hearth(person) {
                            TaskChoice {
                                kind: TaskKind::Make,
                                reason: ActionReason::MakingAnAxe,
                                ..TaskChoice::rest(ActionReason::MakingAnAxe)
                            }
                        } else {
                            TaskChoice::walk_to(person.hearth, ActionReason::GoingHomeToMakeAnAxe)
                        }
                    }
                    HutPlan::Cut { tree_id } => work_at(
                        view,
                        tree_id,
                        TaskKind::Cut,
                        ActionReason::CuttingALog,
                        0,
                        0,
                    ),
                    HutPlan::Stone { stone_id } => work_at(
                        view,
                        stone_id,
                        TaskKind::Gather,
                        ActionReason::PickingUpAStone,
                        60,
                        1,
                    ),
                    HutPlan::BuyFood => {
                        let mut c = food_goal_inner(
                            view,
                            false,
                            true,
                            speed,
                            kcache,
                            shared,
                            &mut first_tri,
                        )
                        .unwrap_or_else(|| TaskChoice::rest(ActionReason::WaitingToBuyAnAxe));
                        if c.kind != TaskKind::Rest
                            && let Some(ask) = person.heard_ask
                        {
                            let actor = person.axe_actor(view.parent_huts.clone());
                            c.desired_carried_kcal = Some(sale_price(
                                ask.price,
                                worth_to(view.config, &actor, ask.logs),
                            ));
                            c.reason = ActionReason::PickingFoodToBuyAnAxe;
                        }
                        c
                    }
                    HutPlan::AwaitAxe | HutPlan::AwaitSale => {
                        if at_hearth(person) {
                            TaskChoice::rest(ActionReason::WaitingForAnAxeBeingMade)
                        } else {
                            TaskChoice::walk_to(
                                person.hearth,
                                ActionReason::GoingHomeToWaitForAnAxe,
                            )
                        }
                    }
                };
                choice.promote_spare_axe = promote_spare_axe;
                return choice;
            }
        }

        if let Some(frontier) = nearest_frontier_scratch(
            view.nav,
            &person.memory.knowledge,
            person.position,
            kcache,
            shared,
        ) {
            let exp_sq = (i64::from(person.nature.exploring_range_cm.0)
                * i64::from(person.nature.exploring_range_cm.0)) as u64;
            if in_range(person, frontier)
                && distance_sq(frontier, person.hearth) <= exp_sq
                && estimate_from(
                    view,
                    person.position,
                    frontier,
                    speed,
                    &mut shared.height_cache,
                ) + estimate_minutes(view.config, frontier, person.hearth, speed, 0).0
                    + 1
                    < i64::from(view.config.dusk_hour) * 60
                        - person.nature.dusk_margin_minutes.0
                        - minute_of_day(view.minute)
            {
                let mut c = TaskChoice::walk_to(frontier, ActionReason::Exploring);
                c.promote_spare_axe = promote_spare_axe;
                return c;
            }
        }
        if let Some(mut practice) = practice_choice(view, speed) {
            practice.promote_spare_axe = promote_spare_axe;
            return practice;
        }
        if !at_hearth(person) {
            let mut c = TaskChoice::walk_to(person.hearth, ActionReason::GoingHomeToRest);
            c.promote_spare_axe = promote_spare_axe;
            return c;
        }
        if let Some(mut walk) = leisure_walk(view, speed, kcache, shared) {
            walk.promote_spare_axe = promote_spare_axe;
            return walk;
        }
        let mut r = TaskChoice::rest(ActionReason::Satiated);
        r.promote_spare_axe = promote_spare_axe;
        return r;
    }

    if person.hungry || person.short_of_wood {
        let work = choose_work(view.config, person, view.minute);
        match work {
            Work::Wait => return TaskChoice::rest(ActionReason::WaitingToSwap),
            Work::Do {
                good,
                for_trade,
                trip,
            } => {
                let actual_good = if good == Good::Wood
                    && person.trip_wood.0 >= person.nature.load_capacity_kg.0
                {
                    Good::Food
                } else {
                    good
                };
                let mut choice = if actual_good == Good::Food {
                    food_goal_inner(
                        view,
                        false,
                        for_trade && !person.hungry,
                        speed,
                        kcache,
                        shared,
                        &mut first_tri,
                    )
                    .unwrap_or_else(|| {
                        explore(
                            view,
                            ActionReason::SeekingFood,
                            false,
                            speed,
                            kcache,
                            shared,
                        )
                    })
                } else {
                    wood_goal(view, speed, kcache, shared, &mut first_tri).unwrap_or_else(|| {
                        explore(
                            view,
                            ActionReason::SeekingWood,
                            false,
                            speed,
                            kcache,
                            shared,
                        )
                    })
                };
                if for_trade && actual_good == Good::Food {
                    let terms =
                        known_terms(view.config, person.heard_terms, view.minute).unwrap_or(0);
                    choice.desired_carried_kcal = Some(
                        i64::from(wanted_wood(person.wood, person.nature.wood_stock_target).0)
                            * i64::from(terms),
                    );
                }
                choice.set_trip = Some(trip);
                return choice;
            }
            Work::None => {}
        }
    }

    let family = family_food_need(person, view.family_day_kcal);
    if family > 0
        && let Some(mut choice) =
            food_goal_inner(view, false, false, speed, kcache, shared, &mut first_tri)
    {
        choice.desired_carried_kcal = Some(family);
        if !matches!(choice.kind, TaskKind::Walk | TaskKind::EatStore) {
            choice.reason = ActionReason::GatheringFoodForTheFamily;
        }
        return choice;
    }

    if let Some(mut choice) = store_choice {
        choice.set_store_trip = true;
        return choice;
    }

    TaskChoice::rest(ActionReason::Satiated)
}

fn practice_choice(view: &ForagerView<'_>, speed: i32) -> Option<TaskChoice> {
    let person = view.person;
    if person.nature.work_per_mille.0 < 1_000
        || person.practiced_today
            >= practice_budget(view.config, person.nature.conscientiousness_practice)
    {
        return None;
    }
    let home = |reason: ActionReason, practice: bool| -> TaskChoice {
        if at_hearth(person) {
            TaskChoice {
                walk: None,
                production_per_hour: 0,
                expected_stock: 0,
                desired_carried_kcal: None,
                kind: TaskKind::Make,
                place_id: None,
                target: None,
                reason,
                practice,
                promote_spare_axe: false,
                set_trip: None,
                set_store_trip: false,
            }
        } else {
            TaskChoice::walk_to(person.hearth, ActionReason::GoingHomeToPractise)
        }
    };
    if let Some(making) = person.making {
        return making
            .practice
            .then(|| home(ActionReason::Practising, true));
    }
    if person.wood.0 < view.config.axe_wood.0 {
        return None;
    }
    if person.stone >= 1 {
        return Some(home(ActionReason::Practising, true));
    }
    let speed_i128 = i128::from(speed.max(1));
    let left = i64::from(view.config.dusk_hour) * 60
        - person.nature.dusk_margin_minutes.0
        - minute_of_day(view.minute);
    let mut best: Option<usize> = None;
    let mut best_cm = i32::MAX;
    for id in 0..view.places.count {
        if person.memory.known_places[id] < 0
            || view.places.kind[id] != PlaceKind::StoneOutcrop
            || person.memory.place_stock[id] == 0
        {
            continue;
        }
        let target = PointCm::new(Cm(view.places.x[id]), Cm(view.places.y[id]));
        let cm = distance(person.position, target).0;
        let back = distance(target, person.hearth).0;
        if back > person.nature.exploring_range_cm.0 {
            continue;
        }
        if i128::from(cm) + i128::from(back) + speed_i128 > i128::from(left) * speed_i128 {
            continue;
        }
        if cm < best_cm {
            best = Some(id);
            best_cm = cm;
        }
    }
    best.map(|id| {
        work_at(
            view,
            id,
            TaskKind::Gather,
            ActionReason::FetchingAStoneToPractise,
            60,
            1,
        )
    })
}

fn leisure_walk(
    view: &ForagerView<'_>,
    speed: i32,
    kcache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Option<TaskChoice> {
    let person = view.person;
    if person.leisure_minute >= 0
        && view.minute.0.div_euclid(MINUTES_PER_DAY)
            - person.leisure_minute.div_euclid(MINUTES_PER_DAY)
            < i64::from(view.config.leisure_walk_days)
    {
        return None;
    }
    let left = i64::from(view.config.dusk_hour) * 60
        - person.nature.dusk_margin_minutes.0
        - minute_of_day(view.minute);
    let home = person.hearth;
    let mut ways: Vec<_> = person
        .ways
        .ways
        .iter()
        .filter(|w| w.a == home || w.b == home)
        .collect();
    ways.sort_by_key(|w| (w.used_minute, w.id));
    for way in ways {
        let far = if way.a == home { way.b } else { way.a };
        if !in_range(person, far) {
            continue;
        }
        if 2 * estimate_minutes(view.config, home, far, speed, 0).0 + 1 >= left {
            continue;
        }
        if let Some(walk) = route_for_scratch(
            view.config,
            view.nav,
            person,
            view.minute,
            far,
            true,
            kcache,
            shared,
        ) {
            let mut choice = TaskChoice::walk_to(far, ActionReason::OutForAWalk);
            choice.walk = Some(walk);
            return Some(choice);
        }
    }
    None
}

/// Whether `person` is currently filling an incomplete wood load.
#[inline]
pub const fn filling_load(person: &Forager) -> bool {
    person.trip_wood.0 > 0 && person.trip_wood.0 < person.nature.load_capacity_kg.0
}

/// Whether `person` carries a full wood load.
#[inline]
pub const fn carrying_full_load(person: &Forager) -> bool {
    person.nature.load_capacity_kg.0 > 0 && person.trip_wood.0 >= person.nature.load_capacity_kg.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Good {
    Food,
    Wood,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    Do {
        good: Good,
        for_trade: bool,
        trip: Option<TripGoal>,
    },
    Wait,
    None,
}

/// Choice of food vs. wood work (including bilateral trade trips).
pub fn choose_work(config: &ValleyConfig, person: &Forager, minute: Minute) -> Work {
    if !person.hungry && filling_load(person) {
        return Work::Do {
            good: Good::Wood,
            for_trade: false,
            trip: None,
        };
    }
    if !person.hungry && !person.short_of_wood {
        return Work::None;
    }
    let terms = known_terms(config, person.heard_terms, minute);
    let carried = carried_kcal(&person.carried);
    if person.hungry {
        if let Some(kcal_per_wood) = terms
            && selling_pays(
                person.skills.forage_rate,
                person.skills.wood_rate,
                kcal_per_wood,
            )
        {
            let spare = spare_wood(person.wood, person.nature.wood_stock_target).0;
            if let Some(trip) = person.trip
                && spare < trip.goal_spare_wood
            {
                return Work::Do {
                    good: Good::Wood,
                    for_trade: true,
                    trip: Some(trip),
                };
            }
            if spare == 0 {
                let request = (i64::from(person.nature.satiation_kcal.0)
                    - i64::from(person.energy_kcal.0)
                    - carried)
                    .max(0);
                let goal_spare_wood =
                    ceil_div(i128::from(request), i128::from(kcal_per_wood)) as i32;
                if goal_spare_wood > 0 {
                    return Work::Do {
                        good: Good::Wood,
                        for_trade: true,
                        trip: Some(TripGoal { goal_spare_wood }),
                    };
                }
            }
        }
        return Work::Do {
            good: Good::Food,
            for_trade: false,
            trip: None,
        };
    }
    if let Some(kcal_per_wood) = terms
        && buying_pays(
            person.skills.forage_rate,
            person.skills.wood_rate,
            kcal_per_wood,
        )
    {
        if carried
            < i64::from(wanted_wood(person.wood, person.nature.wood_stock_target).0)
                * i64::from(kcal_per_wood)
        {
            return Work::Do {
                good: Good::Food,
                for_trade: true,
                trip: None,
            };
        }
        return Work::Wait;
    }
    Work::Do {
        good: Good::Wood,
        for_trade: false,
        trip: None,
    }
}
