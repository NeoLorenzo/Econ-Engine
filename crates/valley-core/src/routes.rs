//! Known-ground triangle navigation, integer A* corridor search, funnel path smoothing,
//! slope-weighted segments, connected components, and chunk pieces
//! ported from `archive/ts-browser-life19:src/valley/routes.ts`.

use std::collections::{BTreeMap, BTreeSet};

use crate::bank_search::{BankIndex, BodyGrid, build_body_grid, index_banks_with_slots};
use crate::banks::{cross_xy, point_segment_dist_sq_le};
pub use crate::body::TIME_UNITS_PER_MINUTE;
use crate::body::{BodyRoute, BodyRouteSegment};
use crate::config::ValleyConfig;
use crate::geometry::{distance, distance_sq};
use crate::layout::ValleyLayout;
use crate::mesh::{
    ChunkLinks, GROUND_AREA, GroundMesh, MeshSettings, NEAR_CM, build_chunk_links, build_mesh,
    circle_walkable as mesh_circle_walkable, on_walkable_ground as mesh_on_walkable_ground,
    plane_height, triangle_at, triangle_distance_sq_le, walkable_triangle as mesh_walkable_tri,
};
use crate::nature::PersonNature;
use crate::tasks::{RoutePath, RoutePathSegment, speed_for_load};
use crate::terrain::{Terrain, terrain_percent_of};
use crate::units::{Cm, Kcal, Kg, Minute, PointCm};
use crate::water::CellHeap;

/// Integer fixed-point multiplier used inside A* Euclidean distance steps (`1/2048 cm` precision
/// when applied to half-centimetre coordinates).
const ASTAR_SCALE: i128 = 1_024;
/// Fixed-point denominator for exact clamped edge intersection cuts.
const CUT_SCALE: i128 = 1_000_000_000;
/// Maximum cached whole-centimetre ground lookup entries before clearing.
const MAX_GROUND_CACHE: usize = 500_000;

/// Remembered shore access point derived from a mesh shore half-edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankMemory {
    /// Shore half-edge (`3 * t + e`) of the walkable triangle it was set back from.
    pub id: usize,
    pub body_id: i32,
    pub point: PointCm,
    /// Walkable triangle holding `point`.
    pub triangle: usize,
    pub minute: Minute,
}

/// The mesh as people walk it: ground classes per triangle, shore access banks, and chunk links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavMap {
    pub mesh: GroundMesh,
    pub chunk_cm: Cm,
    pub chunk_cells: usize,
    /// Ground class of each triangle, from the layout's ground (outcrops included) at its centroid.
    pub ground: Vec<u8>,
    pub access_banks: Vec<BankMemory>,
    pub bank_chunks: Vec<Vec<BankMemory>>,
    /// Dense slot index into `access_banks` aligned with `bank_chunks`.
    pub bank_chunk_slots: Vec<Vec<u32>>,
    /// Dense slot index in `access_banks` for shore half-edge `3 * t + e`, or `-1`.
    pub bank_slot_by_halfedge: Vec<i32>,
    pub bank_index: BankIndex,
    pub body_grid: BodyGrid,
    pub links: ChunkLinks,
    /// Position of each triangle inside its chunk's slice of `mesh.chunk_triangles`.
    pub slots: Vec<i32>,
    /// Precomputed `cut_path` clamp bound `ceil(CUT_SCALE^2 / floor(sqrt(edge_sq * CUT_SCALE^2)))`
    /// indexed by half-edge `3 * t + e` (`0` for short edges `< 4 cm^2`).
    pub min_s_by_halfedge: Vec<u32>,
    /// Precomputed `(dx, dy)` chunk-grid gap tables (`dx * chunk_cells + dy`).
    pub gap_floor_lut: Vec<i64>,
    pub gap_ceil_lut: Vec<i64>,
    /// Precomputed doubled edge midpoints `vx[a]+vx[b]`, `vy[a]+vy[b]` indexed by half-edge `3*t+e`.
    pub edge_mx2: Vec<i32>,
    pub edge_my2: Vec<i32>,
    /// Opposite edge index (`0..3`) in `mesh.tn[3*t+e]`, or `3` on boundaries.
    pub opp_edge: Vec<u8>,
    /// Exact `scaled_dist_ceil` between midpoint pairs `(0,1), (0,2), (1,2)` of each triangle.
    pub tri_mid_step: Vec<u32>,
}

/// Bitset of seen triangles plus lazily allocated chunk completion flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Knowledge {
    pub triangles: Vec<u8>,
    pub revision: u64,
    pub fully_known: Option<Vec<u8>>,
    pub banks_known: Option<Vec<u8>>,
    /// Per-row bitmask of chunks where both `banks_known` and `fully_known` are set (when `chunk_cells <= 64`).
    pub done_row_mask: Option<Vec<u64>>,
    pub done_chunk_count: u32,
    pub all_chunks_done: bool,
}

impl Knowledge {
    pub fn new_empty(triangle_count: usize) -> Self {
        Self {
            triangles: vec![0u8; knowledge_bytes(triangle_count)],
            revision: 0,
            fully_known: None,
            banks_known: None,
            done_row_mask: None,
            done_chunk_count: 0,
            all_chunks_done: false,
        }
    }

    /// Marks every bit in the triangle knowledge bitset as seen and bumps `revision`.
    pub fn fill_all(&mut self) {
        self.triangles.fill(u8::MAX);
        self.revision += 1;
        self.done_row_mask = None;
        self.done_chunk_count = 0;
        self.all_chunks_done = false;
    }

    /// Clears a single triangle bit (used by tests/fixtures).
    pub fn forget_triangle(&mut self, t: usize) {
        if let Some(byte) = self.triangles.get_mut(t >> 3) {
            *byte &= !(1u8 << (t & 7));
            self.done_row_mask = None;
            self.done_chunk_count = 0;
            self.all_chunks_done = false;
        }
    }
}

/// Slope steepness bucket matching TypeScript `SlopeClass`: `0` flat (`<10%`), `1` moderate (`10..=30%`), `2` steep (`>30%`).
pub type SlopeClass = u8;

/// Hourly walking energy rates by slope class, preserving per-person derived rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkEnergyRates {
    pub flat: Kcal,
    pub moderate_uphill: Kcal,
    pub steep_uphill: Kcal,
}

impl WalkEnergyRates {
    #[inline]
    pub fn from_config(config: &ValleyConfig) -> Self {
        Self {
            flat: config.walk_kcal_per_hour,
            moderate_uphill: Kcal((i64::from(config.walk_kcal_per_hour.0) * 3).div_euclid(2) as i32),
            steep_uphill: Kcal((i64::from(config.walk_kcal_per_hour.0) * 2) as i32),
        }
    }

    #[inline]
    pub fn from_nature(nature: &PersonNature) -> Self {
        Self {
            flat: nature.rates.walk_kcal_per_hour,
            moderate_uphill: nature.rates.moderate_walk_kcal_per_hour,
            steep_uphill: nature.rates.steep_walk_kcal_per_hour,
        }
    }
}

/// One straight piece of a route confined to a single mesh triangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteSegment {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub triangle: usize,
    pub length_cm: Cm,
    pub slope: SlopeClass,
    pub uphill: bool,
    pub ground: u8,
    pub time_units: i64,
    pub kcal: Kcal,
    pub energy_per_hour: Kcal,
}

/// Complete timed route over known walkable triangles.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Route {
    pub segments: Vec<RouteSegment>,
    pub minutes: Minute,
    pub time_units: i64,
    pub kcal: Kcal,
}

impl Route {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn to_body_route(&self) -> BodyRoute {
        BodyRoute {
            segments: self
                .segments
                .iter()
                .map(|s| BodyRouteSegment {
                    time_units: s.time_units,
                    energy_per_hour: s.energy_per_hour,
                })
                .collect(),
        }
    }

    pub fn to_route_path(&self) -> RoutePath {
        RoutePath {
            segments: self
                .segments
                .iter()
                .map(|s| RoutePathSegment {
                    start: PointCm::new(Cm(s.x0), Cm(s.y0)),
                    end: PointCm::new(Cm(s.x1), Cm(s.y1)),
                    time_units: s.time_units,
                })
                .collect(),
        }
    }
}

/// Strategy used to produce a newly planned corridor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanKind {
    Straight,
    Steered,
}

/// Newly planned triangle corridor and plan kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorridorPlan {
    pub corridor: Vec<usize>,
    pub plan: PlanKind,
}

/// Connected components of known walkable triangles (union-find) plus frontier triangles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Components {
    pub revision: u64,
    pub parent: Vec<i32>,
    pub frontier: BTreeSet<usize>,
    /// Packed membership bitset matching `frontier` so `carry_components` skips redundant BTreeSet ops.
    pub frontier_bits: Vec<u8>,
}

impl Components {
    /// Representative ID of the connected known walkable component containing `t`, or `-1`.
    pub fn component_of(&self, t: usize) -> i32 {
        let Some(&p) = self.parent.get(t) else {
            return -1;
        };
        if p < 0 {
            return -1;
        }
        root_of_immutable(&self.parent, t as i32)
    }
}

/// Per-chunk connected pieces of known walkable triangles (indexed by chunk ID, then local slot).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pieces {
    pub revision: u64,
    pub chunks: Vec<Option<Vec<i32>>>,
    /// Cached deduplicated `(from_piece, to_piece, to_chunk)` edges leaving each chunk, invalidated alongside `chunks`.
    pub chunk_edges: Vec<Option<Vec<(i32, i32, u16)>>>,
}

/// Restriction keeping fine A* within one chunk piece.
#[derive(Debug, Clone, Copy)]
pub struct PieceFilter<'a> {
    pub chunk: i32,
    pub labels: &'a [i32],
    pub slots: &'a [i32],
    pub id: i32,
}

/// Reusable integer search arrays (SoA) shared by triangle A* and coarse piece-chain A*.
/// Separate `seen`/`closed` arrays keep inner-loop rejection checks densely packed in L1 cache.
#[derive(Debug, Clone, Default)]
pub struct SearchBuffers {
    costs: Vec<i64>,
    parents: Vec<i32>,
    in_edge: Vec<u8>,
    seen: Vec<u32>,
    closed: Vec<u32>,
    heap: CellHeap,
    stamp: u32,
}

impl SearchBuffers {
    fn prepare(&mut self, count: usize) -> u32 {
        if self.costs.len() != count {
            self.costs.resize(count, 0);
            self.parents.resize(count, -1);
            self.in_edge.resize(count, 3);
            self.seen.resize(count, 0);
            self.closed.resize(count, 0);
            self.stamp = 0;
        }
        if self.stamp == u32::MAX {
            self.seen.fill(0);
            self.closed.fill(0);
            self.stamp = 0;
        }
        self.stamp += 1;
        self.heap.clear();
        self.stamp
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroundCacheEntry {
    inside: Vec<usize>,
    near: Vec<usize>,
}

/// Reusable integer search and geometry scratch workspace shared across all agents in one valley.
///
/// Hoisting this out of per-person caches cuts memory by ~40× on 40-founder valleys while keeping
/// every search 100% deterministic because each call stamps or clears what it uses.
#[derive(Debug, Clone, Default)]
pub struct SharedNavScratch {
    /// Single AoS search workspace shared by triangle A* and coarse piece-chain A*.
    pub search_buffers: SearchBuffers,
    pub height_cache: BTreeMap<(i32, i32), i32>,
    pub ground_cache: BTreeMap<(i32, i32), GroundCacheEntry>,
    pub(crate) portals: Vec<(usize, usize)>,
    pub(crate) portal_min_s: Vec<u32>,
    pub(crate) funnel_pts: Vec<(PointCm, PointCm)>,
    pub(crate) funnel_path: Vec<PointCm>,
    pub(crate) cut_pieces: Vec<CutPiece>,
    pub(crate) added_triangles: Vec<usize>,
    pub(crate) seen_chunk_stamp: Vec<u32>,
    pub(crate) chunk_stamp: u32,
    pub(crate) body_stamp: Vec<u32>,
    pub(crate) body_stamp_val: u32,
    pub(crate) carry_stamp: Vec<u32>,
    pub(crate) carry_stamp_val: u32,
    pub(crate) route_entries: Vec<crate::perception::RouteChunkEntry>,
    pub(crate) food_ties: Vec<crate::forager::FoodTieCandidate>,
    /// Bounded cache of exact in-chunk A* corridors for `fully_known` chunks (immutable across all agents).
    pub(crate) full_chunk_corridors: BTreeMap<FullChunkCorridorKey, Vec<usize>>,
}

type FullChunkCorridorKey = (u32, u32, i32, i32, i32, i32);

type AccessBankBuild = (
    Vec<BankMemory>,
    Vec<Vec<BankMemory>>,
    Vec<Vec<u32>>,
    Vec<i32>,
);

impl SharedNavScratch {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn next_carry_stamp(&mut self, count: usize) -> u32 {
        if self.carry_stamp.len() != count {
            self.carry_stamp.resize(count, 0);
            self.carry_stamp_val = 0;
        }
        if self.carry_stamp_val == u32::MAX {
            self.carry_stamp.fill(0);
            self.carry_stamp_val = 0;
        }
        self.carry_stamp_val += 1;
        self.carry_stamp_val
    }

    pub(crate) fn next_body_stamp(&mut self, max_id: usize) -> u32 {
        if self.body_stamp.len() <= max_id {
            self.body_stamp.resize(max_id + 1, 0);
        }
        if self.body_stamp_val == u32::MAX {
            self.body_stamp.fill(0);
            self.body_stamp_val = 0;
        }
        self.body_stamp_val += 1;
        self.body_stamp_val
    }

    pub(crate) fn next_chunk_stamp(&mut self, chunk_count: usize) -> u32 {
        if self.seen_chunk_stamp.len() != chunk_count {
            self.seen_chunk_stamp.resize(chunk_count, 0);
            self.chunk_stamp = 0;
        }
        if self.chunk_stamp == u32::MAX {
            self.seen_chunk_stamp.fill(0);
            self.chunk_stamp = 0;
        }
        self.chunk_stamp += 1;
        self.chunk_stamp
    }
}

/// Lightweight per-person navigation cache (no large search buffers; those live on [`SharedNavScratch`]).
#[derive(Debug, Clone, Default)]
pub struct KnowledgeCache {
    pub components: Option<Components>,
    pub pieces: Option<Pieces>,
    pub frontier_cache: BTreeMap<(i32, i32, u64), Option<PointCm>>,
    pub views_revision: u64,
    pub views_seen: BTreeSet<(i32, i32, i32)>,
    pub bank_query: crate::bank_search::BankQueryCache,
    pub(crate) known_food_rev: u64,
    pub(crate) known_food_grid: Vec<u16>,
    pub(crate) known_food_cells: Vec<crate::forager::KnownFoodCell>,
    /// Fallback scratch used only by standalone callers that omit a [`SharedNavScratch`].
    pub(crate) local_scratch: Option<Box<SharedNavScratch>>,
}

impl KnowledgeCache {
    #[inline]
    fn scratch_mut(&mut self) -> &mut SharedNavScratch {
        self.local_scratch
            .get_or_insert_with(|| Box::new(SharedNavScratch::default()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PointHalfCm {
    pub x2: i64,
    pub y2: i64,
}

impl PointHalfCm {
    #[inline]
    pub(crate) fn from_cm(p: PointCm) -> Self {
        Self {
            x2: i64::from(p.x.0) * 2,
            y2: i64::from(p.y.0) * 2,
        }
    }
}

#[inline]
pub const fn knowledge_bytes(triangle_count: usize) -> usize {
    (triangle_count + 7) >> 3
}

#[inline]
pub fn knows(knowledge: &Knowledge, t: usize) -> bool {
    knowledge
        .triangles
        .get(t >> 3)
        .is_some_and(|byte| ((byte >> (t & 7)) & 1) == 1)
}

#[inline]
pub fn learn_triangle(knowledge: &mut Knowledge, t: usize) {
    if let Some(byte) = knowledge.triangles.get_mut(t >> 3) {
        *byte |= 1u8 << (t & 7);
    }
}

#[inline]
pub fn chunk_of(nav: &NavMap, point: PointCm) -> usize {
    let cx = (nav.chunk_cells - 1).min(point.x.0.div_euclid(nav.chunk_cm.0).max(0) as usize);
    let cy = (nav.chunk_cells - 1).min(point.y.0.div_euclid(nav.chunk_cm.0).max(0) as usize);
    cy * nav.chunk_cells + cx
}

#[inline]
pub fn mesh_settings(config: &ValleyConfig) -> MeshSettings {
    MeshSettings::from_config(config)
}

#[inline]
fn round_div_i128(num: i128, den: i128) -> i128 {
    debug_assert!(den > 0);
    (2 * num + den).div_euclid(2 * den)
}

#[inline]
fn isqrt_ceil_u128(n: u128) -> u128 {
    let root = n.isqrt();
    if root * root == n { root } else { root + 1 }
}

#[inline]
fn scaled_dist_sq(ax2: i64, ay2: i64, bx2: i64, by2: i64) -> u128 {
    let dx = (i128::from(bx2) - i128::from(ax2)) * ASTAR_SCALE;
    let dy = (i128::from(by2) - i128::from(ay2)) * ASTAR_SCALE;
    (dx * dx + dy * dy) as u128
}

#[inline]
fn isqrt_ceil_u64(n: u64) -> u64 {
    let root = n.isqrt();
    if root * root == n { root } else { root + 1 }
}

#[inline]
fn scaled_dist_floor(ax2: i64, ay2: i64, bx2: i64, by2: i64) -> i64 {
    let dx = (bx2 - ax2).wrapping_mul(ASTAR_SCALE as i64);
    let dy = (by2 - ay2).wrapping_mul(ASTAR_SCALE as i64);
    if (bx2 - ax2).unsigned_abs() < 2_900_000 && (by2 - ay2).unsigned_abs() < 2_900_000 {
        let sq = (dx as u64).wrapping_mul(dx as u64) + (dy as u64).wrapping_mul(dy as u64);
        sq.isqrt() as i64
    } else {
        scaled_dist_sq(ax2, ay2, bx2, by2).isqrt() as i64
    }
}

#[inline]
fn scaled_dist_ceil(ax2: i64, ay2: i64, bx2: i64, by2: i64) -> i64 {
    let dx = (bx2 - ax2).wrapping_mul(ASTAR_SCALE as i64);
    let dy = (by2 - ay2).wrapping_mul(ASTAR_SCALE as i64);
    if (bx2 - ax2).unsigned_abs() < 2_900_000 && (by2 - ay2).unsigned_abs() < 2_900_000 {
        let sq = (dx as u64).wrapping_mul(dx as u64) + (dy as u64).wrapping_mul(dy as u64);
        isqrt_ceil_u64(sq) as i64
    } else {
        isqrt_ceil_u128(scaled_dist_sq(ax2, ay2, bx2, by2)) as i64
    }
}

#[inline]
pub(crate) fn cross_xy_i64(ax: i64, ay: i64, bx: i64, by: i64, cx: i64, cy: i64) -> i128 {
    let dx1 = bx - ax;
    let dy1 = by - ay;
    let dx2 = cx - ax;
    let dy2 = cy - ay;
    const LIM: u64 = 1_000_000_000;
    if dx1.unsigned_abs() < LIM
        && dy1.unsigned_abs() < LIM
        && dx2.unsigned_abs() < LIM
        && dy2.unsigned_abs() < LIM
    {
        i128::from(dx1 * dy2 - dy1 * dx2)
    } else {
        i128::from(dx1) * i128::from(dy2) - i128::from(dy1) * i128::from(dx2)
    }
}

#[inline]
fn mul_u128_wide(a: u128, b: u128) -> (u128, u128) {
    let mask = u128::from(u64::MAX);
    let a0 = a & mask;
    let a1 = a >> 64;
    let b0 = b & mask;
    let b1 = b >> 64;
    let p0 = a0 * b0;
    let p1 = a0 * b1;
    let p2 = a1 * b0;
    let p3 = a1 * b1;
    let mid = (p0 >> 64) + (p1 & mask) + (p2 & mask);
    let lo = (p0 & mask) | (mid << 64);
    let hi = p3 + (p1 >> 64) + (p2 >> 64) + (mid >> 64);
    (hi, lo)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RationalSq {
    num: u128,
    den: u128,
}

impl RationalSq {
    #[inline]
    fn cmp_exact(self, other: Self) -> core::cmp::Ordering {
        if self.num <= u128::from(u64::MAX)
            && self.den <= u128::from(u64::MAX)
            && other.num <= u128::from(u64::MAX)
            && other.den <= u128::from(u64::MAX)
        {
            (self.num * other.den).cmp(&(other.num * self.den))
        } else {
            mul_u128_wide(self.num, other.den).cmp(&mul_u128_wide(other.num, self.den))
        }
    }
}

fn segment_distance_sq_half(p: PointHalfCm, a: PointHalfCm, b: PointHalfCm) -> RationalSq {
    let dx = b.x2 - a.x2;
    let dy = b.y2 - a.y2;
    let apx = p.x2 - a.x2;
    let apy = p.y2 - a.y2;
    const LIM: u64 = 1_000_000_000;
    if dx.unsigned_abs() < LIM
        && dy.unsigned_abs() < LIM
        && apx.unsigned_abs() < LIM
        && apy.unsigned_abs() < LIM
    {
        let len_sq = dx * dx + dy * dy;
        let proj = apx * dx + apy * dy;
        if len_sq == 0 || proj <= 0 {
            return RationalSq {
                num: (apx * apx + apy * apy) as u128,
                den: 1,
            };
        }
        if proj >= len_sq {
            let bpx = p.x2 - b.x2;
            let bpy = p.y2 - b.y2;
            return RationalSq {
                num: (bpx * bpx + bpy * bpy) as u128,
                den: 1,
            };
        }
        let cr = (dx * apy - dy * apx).unsigned_abs() as u128;
        return RationalSq {
            num: cr * cr,
            den: len_sq as u128,
        };
    }
    let dx = i128::from(dx);
    let dy = i128::from(dy);
    let len_sq = dx * dx + dy * dy;
    let apx = i128::from(apx);
    let apy = i128::from(apy);
    let proj = apx * dx + apy * dy;
    if len_sq == 0 || proj <= 0 {
        return RationalSq {
            num: (apx * apx + apy * apy) as u128,
            den: 1,
        };
    }
    if proj >= len_sq {
        let bpx = i128::from(p.x2) - i128::from(b.x2);
        let bpy = i128::from(p.y2) - i128::from(b.y2);
        return RationalSq {
            num: (bpx * bpx + bpy * bpy) as u128,
            den: 1,
        };
    }
    let cr = (dx * apy - dy * apx).unsigned_abs();
    RationalSq {
        num: cr * cr,
        den: len_sq as u128,
    }
}

#[inline]
fn triangle_contains_half(mesh: &GroundMesh, t: usize, p: PointHalfCm) -> bool {
    let base = 3 * t;
    let a = mesh.tv[base] as usize;
    let b = mesh.tv[base + 1] as usize;
    let c = mesh.tv[base + 2] as usize;
    let ax2 = i64::from(mesh.vx[a]) * 2;
    let ay2 = i64::from(mesh.vy[a]) * 2;
    let bx2 = i64::from(mesh.vx[b]) * 2;
    let by2 = i64::from(mesh.vy[b]) * 2;
    let cx2 = i64::from(mesh.vx[c]) * 2;
    let cy2 = i64::from(mesh.vy[c]) * 2;
    cross_xy_i64(ax2, ay2, bx2, by2, p.x2, p.y2) >= 0
        && cross_xy_i64(bx2, by2, cx2, cy2, p.x2, p.y2) >= 0
        && cross_xy_i64(cx2, cy2, ax2, ay2, p.x2, p.y2) >= 0
}

/// Exact test whether `(x, y)` lies inside closed triangle `t` (0 distance) or within `r_sq`.
pub fn triangle_distance_zero(mesh: &GroundMesh, t: usize, x: i32, y: i32) -> bool {
    triangle_contains_half(mesh, t, PointHalfCm::from_cm(PointCm::new(Cm(x), Cm(y))))
}

/// Exact lowest-numbered walkable triangle holding `p` (and known when `knowledge` is `Some`),
/// else the lowest within [`NEAR_CM`].
pub fn walkable_triangle(
    mesh: &GroundMesh,
    knowledge: Option<&Knowledge>,
    p: PointCm,
) -> Option<usize> {
    if knowledge.is_none() {
        return mesh_walkable_tri(mesh, p);
    }
    let know = knowledge.expect("checked Some");
    let bc = mesh.bucket_cm.0;
    let b_max = mesh.buckets as i32 - 1;
    let by0 = (p.y.0 - NEAR_CM).div_euclid(bc).max(0);
    let by1 = (p.y.0 + NEAR_CM).div_euclid(bc).min(b_max);
    let bx0 = (p.x.0 - NEAR_CM).div_euclid(bc).max(0);
    let bx1 = (p.x.0 + NEAR_CM).div_euclid(bc).min(b_max);
    let near_sq = (NEAR_CM * NEAR_CM) as u128;
    let mut best: Option<usize> = None;
    let mut best_near: Option<usize> = None;
    for by in by0..=by1 {
        for bx in bx0..=bx1 {
            let bucket = (by as usize) * mesh.buckets + (bx as usize);
            let s = mesh.bucket_start[bucket] as usize;
            let e = mesh.bucket_start[bucket + 1] as usize;
            for &t_i32 in &mesh.bucket_triangles[s..e] {
                let t = t_i32 as usize;
                if best.is_some_and(|b| t >= b) || mesh.area[t] != GROUND_AREA || !knows(know, t) {
                    continue;
                }
                if triangle_distance_zero(mesh, t, p.x.0, p.y.0) {
                    best = Some(t);
                } else if best.is_none()
                    && best_near.is_none_or(|b| t < b)
                    && triangle_distance_sq_le(mesh, t, p.x.0, p.y.0, near_sq)
                {
                    best_near = Some(t);
                }
            }
        }
    }
    best.or(best_near)
}

#[inline]
pub fn on_walkable_ground(mesh: &GroundMesh, p: PointCm) -> bool {
    mesh_on_walkable_ground(mesh, p)
}

#[inline]
pub fn circle_walkable(mesh: &GroundMesh, p: PointCm, radius_cm: Cm) -> bool {
    mesh_circle_walkable(mesh, p, radius_cm)
}

fn ground_at_cached<'a>(
    mesh: &GroundMesh,
    p: PointCm,
    cache: &'a mut BTreeMap<(i32, i32), GroundCacheEntry>,
) -> &'a GroundCacheEntry {
    let key = (p.x.0, p.y.0);
    if cache.len() >= MAX_GROUND_CACHE && !cache.contains_key(&key) {
        cache.clear();
    }
    cache.entry(key).or_insert_with(|| {
        let mut inside = Vec::new();
        let mut near = Vec::new();
        let bc = mesh.bucket_cm.0;
        let b_max = mesh.buckets as i32 - 1;
        let by0 = (p.y.0 - NEAR_CM).div_euclid(bc).max(0);
        let by1 = (p.y.0 + NEAR_CM).div_euclid(bc).min(b_max);
        let bx0 = (p.x.0 - NEAR_CM).div_euclid(bc).max(0);
        let bx1 = (p.x.0 + NEAR_CM).div_euclid(bc).min(b_max);
        let near_sq = (NEAR_CM * NEAR_CM) as u128;
        for by in by0..=by1 {
            for bx in bx0..=bx1 {
                let bucket = (by as usize) * mesh.buckets + (bx as usize);
                let s = mesh.bucket_start[bucket] as usize;
                let e = mesh.bucket_start[bucket + 1] as usize;
                for &t_i32 in &mesh.bucket_triangles[s..e] {
                    let t = t_i32 as usize;
                    if mesh.area[t] != GROUND_AREA {
                        continue;
                    }
                    if triangle_distance_zero(mesh, t, p.x.0, p.y.0) {
                        inside.push(t);
                    } else if triangle_distance_sq_le(mesh, t, p.x.0, p.y.0, near_sq) {
                        near.push(t);
                    }
                }
            }
        }
        inside.sort_unstable();
        inside.dedup();
        near.sort_unstable();
        near.dedup();
        GroundCacheEntry { inside, near }
    })
}

/// Known walkable triangle holding `point`, using `known_triangle` directly when supplied.
pub fn route_triangle(
    nav: &NavMap,
    knowledge: &Knowledge,
    point: PointCm,
    known_triangle: Option<usize>,
) -> Option<usize> {
    if let Some(t) = known_triangle {
        return knows(knowledge, t).then_some(t);
    }
    walkable_triangle(&nav.mesh, Some(knowledge), point)
}

/// Cached variant of [`route_triangle`] reusing `shared.ground_cache`.
pub fn route_triangle_scratch(
    nav: &NavMap,
    knowledge: &Knowledge,
    point: PointCm,
    known_triangle: Option<usize>,
    shared: &mut SharedNavScratch,
) -> Option<usize> {
    if let Some(t) = known_triangle {
        knows(knowledge, t).then_some(t)
    } else {
        let found = ground_at_cached(&nav.mesh, point, &mut shared.ground_cache);
        let mut out = None;
        for &t in &found.inside {
            if knows(knowledge, t) {
                out = Some(t);
                break;
            }
        }
        out.or_else(|| found.near.iter().find(|&&t| knows(knowledge, t)).copied())
    }
}

/// Cached variant of [`route_triangle`] reusing `cache`'s local fallback ground cache.
pub fn route_triangle_cached(
    nav: &NavMap,
    knowledge: &Knowledge,
    point: PointCm,
    known_triangle: Option<usize>,
    cache: &mut KnowledgeCache,
) -> Option<usize> {
    route_triangle_scratch(nav, knowledge, point, known_triangle, cache.scratch_mut())
}

/// A whole-centimetre point inside triangle `t`: its centroid, or failing that its first vertex.
pub fn triangle_point(mesh: &GroundMesh, t: usize) -> PointCm {
    if triangle_distance_zero(mesh, t, mesh.cx[t], mesh.cy[t]) {
        PointCm::new(Cm(mesh.cx[t]), Cm(mesh.cy[t]))
    } else {
        let v = mesh.tv[3 * t] as usize;
        PointCm::new(Cm(mesh.vx[v]), Cm(mesh.vy[v]))
    }
}

fn compute_slots(mesh: &GroundMesh) -> Vec<i32> {
    let mut slots = vec![0i32; mesh.triangles];
    let chunks = mesh.chunk_cells * mesh.chunk_cells;
    for c in 0..chunks {
        let s = mesh.chunk_start[c] as usize;
        let e = mesh.chunk_start[c + 1] as usize;
        for (offset, &t) in mesh.chunk_triangles[s..e].iter().enumerate() {
            slots[t as usize] = offset as i32;
        }
    }
    slots
}

fn build_access_banks(
    config: &ValleyConfig,
    terrain: &Terrain,
    mesh: &GroundMesh,
    chunk_cm: Cm,
    chunk_cells: usize,
) -> AccessBankBuild {
    let mut access_banks = Vec::new();
    let mut bank_chunks = vec![Vec::new(); chunk_cells * chunk_cells];
    let mut bank_chunk_slots = vec![Vec::new(); chunk_cells * chunk_cells];
    let mut bank_slot_by_halfedge = vec![-1i32; 3 * mesh.triangles];
    let inset = i128::from(config.reach_cm.0.min(50));
    if inset <= 0 {
        return (
            access_banks,
            bank_chunks,
            bank_chunk_slots,
            bank_slot_by_halfedge,
        );
    }
    let reach_sq = (i128::from(config.reach_cm.0) * i128::from(config.reach_cm.0)) as u128;
    const SCALE: i128 = 1_000_000;

    for t in 0..mesh.triangles {
        if mesh.area[t] != GROUND_AREA {
            continue;
        }
        for e in 0..3 {
            let other = mesh.tn[3 * t + e];
            if mesh.shore[3 * t + e] == 0 || other < 0 {
                continue;
            }
            let other_u = other as usize;
            if mesh.area[other_u] == GROUND_AREA {
                continue;
            }
            let body_idx = mesh.body[other_u];
            if body_idx < 0 {
                continue;
            }
            let a = mesh.tv[3 * t + e] as usize;
            let b = mesh.tv[3 * t + (e + 1) % 3] as usize;
            let ax = i128::from(mesh.vx[a]);
            let ay = i128::from(mesh.vy[a]);
            let bx = i128::from(mesh.vx[b]);
            let by = i128::from(mesh.vy[b]);
            let dx = bx - ax;
            let dy = by - ay;
            let len_sq = (dx * dx + dy * dy) as u128;
            if len_sq == 0 {
                continue;
            }
            let len_s = (len_sq * (SCALE * SCALE) as u128).isqrt() as i128;
            // The walkable triangle lies left of its counter-clockwise shore edge.
            let px =
                round_div_i128((2 * ax + dx) * len_s - 2 * dy * inset * SCALE, 2 * len_s) as i32;
            let py =
                round_div_i128((2 * ay + dy) * len_s + 2 * dx * inset * SCALE, 2 * len_s) as i32;
            let Some(at) = triangle_at(mesh, px, py) else {
                continue;
            };
            if mesh.area[at] != GROUND_AREA {
                continue;
            }
            let level = (i64::from(mesh.vh[a]) + i64::from(mesh.vh[b])).div_euclid(2) as i32;
            if plane_height(mesh, at, px, py, false) - level > config.drink_bank_height_cm.0 {
                continue;
            }
            if !point_segment_dist_sq_le(
                px, py, mesh.vx[a], mesh.vy[a], mesh.vx[b], mesh.vy[b], reach_sq,
            ) {
                continue;
            }
            let bank = BankMemory {
                id: 3 * t + e,
                body_id: terrain.water.bodies[body_idx as usize].id,
                point: PointCm::new(Cm(px), Cm(py)),
                triangle: at,
                minute: Minute::ZERO,
            };
            let slot = access_banks.len() as u32;
            bank_slot_by_halfedge[bank.id] = slot as i32;
            let cx = (chunk_cells - 1).min(px.div_euclid(chunk_cm.0).max(0) as usize);
            let cy = (chunk_cells - 1).min(py.div_euclid(chunk_cm.0).max(0) as usize);
            let cidx = cy * chunk_cells + cx;
            bank_chunks[cidx].push(bank);
            bank_chunk_slots[cidx].push(slot);
            access_banks.push(bank);
        }
    }
    (
        access_banks,
        bank_chunks,
        bank_chunk_slots,
        bank_slot_by_halfedge,
    )
}

/// Builds a [`NavMap`] from an existing mesh, ground classes, and chunk links without rebuilding the mesh.
pub fn build_nav_from_mesh(
    config: &ValleyConfig,
    terrain: &Terrain,
    mesh: GroundMesh,
    ground: Vec<u8>,
    links: ChunkLinks,
) -> NavMap {
    let chunk_cm = config.chunk_cm;
    let chunk_cells = mesh.chunk_cells;
    let slots = compute_slots(&mesh);
    let (access_banks, bank_chunks, bank_chunk_slots, bank_slot_by_halfedge) =
        build_access_banks(config, terrain, &mesh, chunk_cm, chunk_cells);
    let bank_index = index_banks_with_slots(&access_banks, &mesh, &bank_slot_by_halfedge);
    let body_grid = build_body_grid(&bank_index);
    let mut min_s_by_halfedge = vec![0u32; mesh.triangles * 3];
    let mut edge_mx2 = vec![0i32; mesh.triangles * 3];
    let mut edge_my2 = vec![0i32; mesh.triangles * 3];
    let mut opp_edge = vec![3u8; mesh.triangles * 3];
    let mut tri_mid_step = vec![0u32; mesh.triangles * 3];
    for t in 0..mesh.triangles {
        let base = 3 * t;
        for e in 0..3 {
            let next_e = if e == 2 { 0 } else { e + 1 };
            let r = mesh.tv[base + e] as usize;
            let l = mesh.tv[base + next_e] as usize;
            edge_mx2[base + e] = mesh.vx[r] + mesh.vx[l];
            edge_my2[base + e] = mesh.vy[r] + mesh.vy[l];
            let nb = mesh.tn[base + e];
            if nb >= 0 {
                let nb_base = 3 * (nb as usize);
                for ne in 0..3 {
                    if mesh.tn[nb_base + ne] == t as i32 {
                        opp_edge[base + e] = ne as u8;
                        break;
                    }
                }
            }
            let edx = i128::from(mesh.vx[l]) - i128::from(mesh.vx[r]);
            let edy = i128::from(mesh.vy[l]) - i128::from(mesh.vy[r]);
            let edge_sq = (edx * edx + edy * edy) as u128;
            if edge_sq >= 4 {
                let edge_s = (edge_sq * (CUT_SCALE * CUT_SCALE) as u128).isqrt() as i128;
                let min_s = (CUT_SCALE * CUT_SCALE + edge_s - 1).div_euclid(edge_s);
                min_s_by_halfedge[base + e] = min_s as u32;
            }
        }
        let m0x = i64::from(edge_mx2[base]);
        let m0y = i64::from(edge_my2[base]);
        let m1x = i64::from(edge_mx2[base + 1]);
        let m1y = i64::from(edge_my2[base + 1]);
        let m2x = i64::from(edge_mx2[base + 2]);
        let m2y = i64::from(edge_my2[base + 2]);
        tri_mid_step[base] = scaled_dist_ceil(m0x, m0y, m1x, m1y) as u32;
        tri_mid_step[base + 1] = scaled_dist_ceil(m0x, m0y, m2x, m2y) as u32;
        tri_mid_step[base + 2] = scaled_dist_ceil(m1x, m1y, m2x, m2y) as u32;
    }
    let mut gap_floor_lut = vec![0i64; chunk_cells * chunk_cells];
    let mut gap_ceil_lut = vec![0i64; chunk_cells * chunk_cells];
    for dx in 0..chunk_cells {
        for dy in 0..chunk_cells {
            gap_floor_lut[dx * chunk_cells + dy] = scaled_dist_floor(0, 0, dx as i64, dy as i64);
            gap_ceil_lut[dx * chunk_cells + dy] = scaled_dist_ceil(0, 0, dx as i64, dy as i64);
        }
    }
    NavMap {
        mesh,
        chunk_cm,
        chunk_cells,
        ground,
        access_banks,
        bank_chunks,
        bank_chunk_slots,
        bank_slot_by_halfedge,
        bank_index,
        body_grid,
        links,
        slots,
        min_s_by_halfedge,
        gap_floor_lut,
        gap_ceil_lut,
        edge_mx2,
        edge_my2,
        opp_edge,
        tri_mid_step,
    }
}

/// Builds a [`NavMap`] moving the mesh, ground classes, and chunk links out of `layout` without cloning.
pub(crate) fn nav_from_layout_take(config: &ValleyConfig, layout: &mut ValleyLayout) -> NavMap {
    let mesh = std::mem::replace(&mut layout.mesh, GroundMesh::empty());
    let ground = std::mem::take(&mut layout.nav_ground);
    let links = std::mem::replace(&mut layout.chunk_links, ChunkLinks::empty());
    build_nav_from_mesh(config, &layout.terrain, mesh, ground, links)
}

/// Builds a [`NavMap`] reusing the mesh already constructed inside a [`ValleyLayout`].
pub fn nav_from_layout(config: &ValleyConfig, layout: &ValleyLayout) -> NavMap {
    build_nav_from_mesh(
        config,
        &layout.terrain,
        layout.mesh.clone(),
        layout.nav_ground.clone(),
        layout.chunk_links.clone(),
    )
}

/// Builds the complete [`NavMap`] for a terrain and layout ground grid (port of `routes.ts:buildNav`).
pub fn build_nav(config: &ValleyConfig, terrain: &Terrain, layout_ground: &[u8]) -> NavMap {
    let mesh = build_mesh(terrain, &mesh_settings(config));
    let mut ground = vec![0u8; mesh.triangles];
    let cells = terrain.cells;
    let cell_cm = terrain.cell_cm.0;
    for (t, slot) in ground.iter_mut().enumerate() {
        let col = (cells - 1).min(mesh.cx[t].div_euclid(cell_cm).max(0) as usize);
        let row = (cells - 1).min(mesh.cy[t].div_euclid(cell_cm).max(0) as usize);
        *slot = layout_ground[row * cells + col];
    }
    let links = build_chunk_links(&mesh);
    build_nav_from_mesh(config, terrain, mesh, ground, links)
}

/// Classifies a segment's rise against its horizontal length into flat/moderate/steep.
#[inline]
pub fn slope_class(rise: i32, length_cm: Cm) -> (SlopeClass, bool) {
    let len = i64::from(length_cm.0.max(1));
    let abs_rise = i64::from(rise).abs();
    let slope = if abs_rise * 100 < len * 10 {
        0
    } else if abs_rise * 100 <= len * 30 {
        1
    } else {
        2
    };
    (slope, rise > 0)
}

/// Slope class of a straight piece lying inside `triangle`.
pub fn segment_slope(
    mesh: &GroundMesh,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    triangle: usize,
) -> (SlopeClass, bool) {
    let rise =
        plane_height(mesh, triangle, x1, y1, false) - plane_height(mesh, triangle, x0, y0, false);
    let len = distance(PointCm::new(Cm(x0), Cm(y0)), PointCm::new(Cm(x1), Cm(y1)));
    slope_class(rise, len)
}

/// Exact sub-minute duration of a segment, rounded up (`ceil`).
#[inline]
pub fn segment_time_units(
    config: &ValleyConfig,
    length_cm: Cm,
    slope: SlopeClass,
    uphill: bool,
    ground: u8,
    speed_cm_per_second: i32,
) -> i64 {
    let slowdown = if slope == 1 && uphill {
        i64::from(config.moderate_slowdown_per_mille.0)
    } else if slope == 2 {
        if uphill {
            2_000
        } else {
            i64::from(config.steep_down_slowdown_per_mille.0)
        }
    } else {
        1_000
    };
    let len = i64::from(length_cm.0);
    let pct = i64::from(terrain_percent_of(config, ground));
    if (0..1_000_000_000).contains(&len) && pct < 10_000 && slowdown < 10_000 {
        let num = len * pct * slowdown;
        let den = i64::from(speed_cm_per_second.max(1)) * 100;
        (num + den - 1).div_euclid(den)
    } else {
        let num = i128::from(len) * i128::from(pct) * i128::from(slowdown);
        let den = i128::from(speed_cm_per_second.max(1)) * 100;
        ((num + den - 1).div_euclid(den)) as i64
    }
}

/// Fast exact rise `height(x1, y1) - height(x0, y0)` on triangle `t`, computing triangle area once.
#[inline]
fn triangle_rise(mesh: &GroundMesh, t: usize, x0: i32, y0: i32, x1: i32, y1: i32) -> i32 {
    let base = 3 * t;
    let a = mesh.tv[base] as usize;
    let b = mesh.tv[base + 1] as usize;
    let c = mesh.tv[base + 2] as usize;
    let (ax, ay) = (i64::from(mesh.vx[a]), i64::from(mesh.vy[a]));
    let (bx, by) = (i64::from(mesh.vx[b]), i64::from(mesh.vy[b]));
    let (cx, cy) = (i64::from(mesh.vx[c]), i64::from(mesh.vy[c]));
    let (ha, hb, hc) = (
        i64::from(mesh.vh[a]),
        i64::from(mesh.vh[b]),
        i64::from(mesh.vh[c]),
    );
    let (p0x, p0y) = (i64::from(x0), i64::from(y0));
    let (p1x, p1y) = (i64::from(x1), i64::from(y1));
    let total = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
    let max_coord = ax
        .abs()
        .max(ay.abs())
        .max(bx.abs())
        .max(by.abs())
        .max(cx.abs())
        .max(cy.abs());
    let max_h = ha.abs().max(hb.abs()).max(hc.abs());
    if total != 0 && max_coord < 1_000_000 && max_h < 1_000_000 {
        let w0a = (bx - p0x) * (cy - p0y) - (by - p0y) * (cx - p0x);
        let w0b = (p0x - ax) * (cy - ay) - (p0y - ay) * (cx - ax);
        let w0c = (bx - ax) * (p0y - ay) - (by - ay) * (p0x - ax);
        let h0 = (w0a * ha + w0b * hb + w0c * hc).div_euclid(total) as i32;
        let w1a = (bx - p1x) * (cy - p1y) - (by - p1y) * (cx - p1x);
        let w1b = (p1x - ax) * (cy - ay) - (p1y - ay) * (cx - ax);
        let w1c = (bx - ax) * (p1y - ay) - (by - ay) * (p1x - ax);
        let h1 = (w1a * ha + w1b * hb + w1c * hc).div_euclid(total) as i32;
        h1 - h0
    } else {
        plane_height(mesh, t, x1, y1, false) - plane_height(mesh, t, x0, y0, false)
    }
}

/// Rounded-up whole minutes for a segment.
pub fn segment_minutes(
    config: &ValleyConfig,
    length_cm: Cm,
    slope: SlopeClass,
    uphill: bool,
    ground: u8,
    speed_cm_per_second: i32,
) -> Minute {
    let units = i128::from(segment_time_units(
        config,
        length_cm,
        slope,
        uphill,
        ground,
        speed_cm_per_second,
    ));
    let per = i128::from(TIME_UNITS_PER_MINUTE);
    Minute(((units + per - 1).div_euclid(per)) as i64)
}

/// Hourly energy rate for walking at `slope` and `uphill` using `rates`.
#[inline]
pub const fn segment_energy_rate_for(
    rates: WalkEnergyRates,
    slope: SlopeClass,
    uphill: bool,
) -> Kcal {
    if slope == 1 && uphill {
        rates.moderate_uphill
    } else if slope == 2 && uphill {
        rates.steep_uphill
    } else {
        rates.flat
    }
}

/// Hourly energy rate using config-level walking energy (`routes.ts:segmentEnergyRate`).
#[inline]
pub fn segment_energy_rate(config: &ValleyConfig, slope: SlopeClass, uphill: bool) -> Kcal {
    segment_energy_rate_for(WalkEnergyRates::from_config(config), slope, uphill)
}

/// Energy spent walking `minutes` at `slope` and `uphill`, rounded down.
#[inline]
pub fn segment_kcal(config: &ValleyConfig, minutes: i64, slope: SlopeClass, uphill: bool) -> Kcal {
    let rate = i128::from(segment_energy_rate(config, slope, uphill).0);
    Kcal(((rate * i128::from(minutes)).div_euclid(60)) as i32)
}

/// Admissible straight-line + climb travel-time estimate in whole minutes.
pub fn estimate_minutes(
    config: &ValleyConfig,
    from: PointCm,
    to: PointCm,
    speed_cm_per_minute: i32,
    climb_cm: i32,
) -> Minute {
    let dist = i128::from(distance(from, to).0);
    let speed = i128::from(speed_cm_per_minute.max(1));
    let horiz = (dist + speed - 1).div_euclid(speed);
    let climb = i128::from(config.climb_minutes_per_metre.0) * i128::from(climb_cm.max(0));
    let vert = (climb + 99).div_euclid(100);
    Minute((horiz + vert) as i64)
}

/// Walking speed in cm/s under `load_kg`, delegating to [`crate::tasks::speed_for_load`].
#[inline]
pub fn loaded_speed(config: &ValleyConfig, load_kg: Kg) -> i32 {
    speed_for_load(config, load_kg).0
}

/// Surface height of `mesh` at `p`, memoized in `cache`.
pub fn cached_height(mesh: &GroundMesh, p: PointCm, cache: &mut BTreeMap<(i32, i32), i32>) -> i32 {
    let key = (p.x.0, p.y.0);
    if let Some(&h) = cache.get(&key) {
        return h;
    }
    let h = match walkable_triangle(mesh, None, p) {
        Some(t) => plane_height(mesh, t, p.x.0, p.y.0, false),
        None => {
            let t = triangle_at(mesh, p.x.0, p.y.0).unwrap_or(0);
            plane_height(mesh, t, p.x.0, p.y.0, false)
        }
    };
    cache.insert(key, h);
    h
}

/// Pure-integer A* over known walkable triangles between shared edge midpoints, ties by triangle ID.
pub fn corridor_of(
    mesh: &GroundMesh,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    from: PointCm,
    to: PointCm,
    within: Option<PieceFilter<'_>>,
) -> Option<Vec<usize>> {
    let mut buffers = SearchBuffers::default();
    corridor_of_half(
        mesh,
        knowledge,
        first,
        last,
        PointHalfCm::from_cm(from),
        PointHalfCm::from_cm(to),
        within,
        &mut buffers,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn corridor_of_half(
    mesh: &GroundMesh,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    from: PointHalfCm,
    to: PointHalfCm,
    within: Option<PieceFilter<'_>>,
    buffers: &mut SearchBuffers,
) -> Option<Vec<usize>> {
    if within.is_some() {
        corridor_of_half_inner::<true>(
            mesh, None, knowledge, first, last, from, to, within, buffers,
        )
    } else {
        corridor_of_half_inner::<false>(
            mesh, None, knowledge, first, last, from, to, within, buffers,
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn corridor_of_half_nav(
    nav: &NavMap,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    from: PointHalfCm,
    to: PointHalfCm,
    within: Option<PieceFilter<'_>>,
    buffers: &mut SearchBuffers,
) -> Option<Vec<usize>> {
    if within.is_some() {
        corridor_of_half_inner::<true>(
            &nav.mesh,
            Some(nav),
            knowledge,
            first,
            last,
            from,
            to,
            within,
            buffers,
        )
    } else {
        corridor_of_half_inner::<false>(
            &nav.mesh,
            Some(nav),
            knowledge,
            first,
            last,
            from,
            to,
            within,
            buffers,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn corridor_of_half_inner<const FILTERED: bool>(
    mesh: &GroundMesh,
    nav: Option<&NavMap>,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    from: PointHalfCm,
    to: PointHalfCm,
    within: Option<PieceFilter<'_>>,
    buffers: &mut SearchBuffers,
) -> Option<Vec<usize>> {
    let stamp = buffers.prepare(mesh.triangles);
    let costs = &mut buffers.costs;
    let parents = &mut buffers.parents;
    let in_edge = &mut buffers.in_edge;
    let seen = &mut buffers.seen;
    let closed = &mut buffers.closed;
    seen[first] = stamp;
    costs[first] = 0;
    parents[first] = -1;
    in_edge[first] = 3;
    let heap = &mut buffers.heap;
    heap.push(
        first as u32,
        scaled_dist_floor(from.x2, from.y2, to.x2, to.y2),
    );
    let to_x2 = to.x2;
    let to_y2 = to.y2;
    let know_bytes = knowledge.triangles.as_slice();
    let filter = within;
    let nav_fast = nav.filter(|n| n.tri_mid_step.len() == mesh.triangles * 3);

    while !heap.is_empty() {
        let t = heap.pop_id() as usize;
        if closed[t] == stamp {
            continue;
        }
        closed[t] = stamp;
        if t == last {
            break;
        }
        let base_cost = costs[t];
        let e_in = in_edge[t] as usize;
        let tri_base = 3 * t;
        for e in 0..3 {
            let next_i32 = mesh.tn[tri_base + e];
            if next_i32 < 0 {
                continue;
            }
            let next = next_i32 as usize;
            if closed[next] == stamp || ((know_bytes[next >> 3] >> (next & 7)) & 1) == 0 {
                continue;
            }
            if mesh.area[next] != GROUND_AREA {
                continue;
            }
            if FILTERED {
                let f = filter.expect("FILTERED");
                if mesh.chunk[next] != f.chunk || f.labels[f.slots[next] as usize] != f.id {
                    continue;
                }
            }
            let (mx2, my2, step, next_in_edge) = if let Some(nv) = nav_fast {
                let he = tri_base + e;
                let mx2 = i64::from(nv.edge_mx2[he]);
                let my2 = i64::from(nv.edge_my2[he]);
                let step = if e_in < 3 {
                    if e_in == e {
                        0
                    } else {
                        i64::from(nv.tri_mid_step[tri_base + (e_in + e - 1)])
                    }
                } else {
                    scaled_dist_ceil(from.x2, from.y2, mx2, my2)
                };
                (mx2, my2, step, nv.opp_edge[he])
            } else {
                let a = mesh.tv[tri_base + e] as usize;
                let b = mesh.tv[tri_base + if e == 2 { 0 } else { e + 1 }] as usize;
                let mx2 = i64::from(mesh.vx[a]) + i64::from(mesh.vx[b]);
                let my2 = i64::from(mesh.vy[a]) + i64::from(mesh.vy[b]);
                let (ptx2, pty2) = if e_in < 3 {
                    let pa = mesh.tv[tri_base + e_in] as usize;
                    let pb = mesh.tv[tri_base + if e_in == 2 { 0 } else { e_in + 1 }] as usize;
                    (
                        i64::from(mesh.vx[pa]) + i64::from(mesh.vx[pb]),
                        i64::from(mesh.vy[pa]) + i64::from(mesh.vy[pb]),
                    )
                } else {
                    (from.x2, from.y2)
                };
                let step = scaled_dist_ceil(ptx2, pty2, mx2, my2);
                let mut ne = 3u8;
                for k in 0..3 {
                    if mesh.tn[3 * next + k] == t as i32 {
                        ne = k as u8;
                        break;
                    }
                }
                (mx2, my2, step, ne)
            };
            let cost = base_cost.saturating_add(step);
            if seen[next] != stamp
                || cost < costs[next]
                || (cost == costs[next] && (t as i32) < parents[next])
            {
                seen[next] = stamp;
                costs[next] = cost;
                parents[next] = t as i32;
                in_edge[next] = next_in_edge;
                let h = scaled_dist_floor(mx2, my2, to_x2, to_y2);
                heap.push(next as u32, cost.saturating_add(h));
            }
        }
    }

    if closed[last] != stamp {
        return None;
    }
    let mut corridor = vec![last];
    while *corridor.last().expect("non-empty") != first {
        let prev = parents[*corridor.last().expect("non-empty")];
        corridor.push(prev as usize);
    }
    corridor.reverse();
    Some(corridor)
}

/// Shared edge from each corridor triangle to the next, as `(left_vertex, right_vertex)`.
pub fn portals_of(mesh: &GroundMesh, corridor: &[usize]) -> Vec<(usize, usize)> {
    let mut portals = Vec::with_capacity(corridor.len().saturating_sub(1));
    portals_of_into(mesh, corridor, &mut portals);
    portals
}

fn portals_of_with_min_s(
    nav: &NavMap,
    corridor: &[usize],
    portals: &mut Vec<(usize, usize)>,
    min_s: &mut Vec<u32>,
) {
    let mesh = &nav.mesh;
    let lut = &nav.min_s_by_halfedge;
    portals.clear();
    min_s.clear();
    let cap = corridor.len().saturating_sub(1);
    portals.reserve(cap);
    min_s.reserve(cap);
    for pair in corridor.windows(2) {
        let t = pair[0];
        let next = pair[1] as i32;
        let base = 3 * t;
        for e in 0..3 {
            if mesh.tn[base + e] == next {
                portals.push((
                    mesh.tv[base + if e == 2 { 0 } else { e + 1 }] as usize,
                    mesh.tv[base + e] as usize,
                ));
                min_s.push(lut[base + e]);
                break;
            }
        }
    }
}

fn portals_of_into(mesh: &GroundMesh, corridor: &[usize], portals: &mut Vec<(usize, usize)>) {
    portals.clear();
    portals.reserve(corridor.len().saturating_sub(1));
    for pair in corridor.windows(2) {
        let t = pair[0];
        let next = pair[1] as i32;
        for e in 0..3 {
            if mesh.tn[3 * t + e] == next {
                // Leaving a CCW triangle across edge a -> b: b is left, a is right.
                portals.push((
                    mesh.tv[3 * t + (e + 1) % 3] as usize,
                    mesh.tv[3 * t + e] as usize,
                ));
                break;
            }
        }
    }
}

/// Simple stupid funnel algorithm (Mononen): shortest polyline inside `portals` from `from` to `to`.
pub fn funnel(
    mesh: &GroundMesh,
    portals: &[(usize, usize)],
    from: PointCm,
    to: PointCm,
) -> Vec<PointCm> {
    let mut pts = Vec::new();
    let mut path = Vec::new();
    funnel_into(mesh, portals, from, to, &mut pts, &mut path);
    path
}

fn funnel_into(
    mesh: &GroundMesh,
    portals: &[(usize, usize)],
    from: PointCm,
    to: PointCm,
    pts: &mut Vec<(PointCm, PointCm)>,
    path: &mut Vec<PointCm>,
) {
    pts.clear();
    pts.reserve(portals.len() + 2);
    pts.push((from, from));
    for &(l, r) in portals {
        pts.push((
            PointCm::new(Cm(mesh.vx[l]), Cm(mesh.vy[l])),
            PointCm::new(Cm(mesh.vx[r]), Cm(mesh.vy[r])),
        ));
    }
    pts.push((to, to));

    let side = |a: PointCm, b: PointCm, c: PointCm| {
        cross_xy_i64(
            i64::from(a.x.0),
            i64::from(a.y.0),
            i64::from(b.x.0),
            i64::from(b.y.0),
            i64::from(c.x.0),
            i64::from(c.y.0),
        )
    };
    path.clear();
    path.push(from);
    let mut apex = from;
    let mut left = from;
    let mut right = from;
    let mut left_index = 0usize;
    let mut right_index = 0usize;

    let mut i = 1usize;
    while i < pts.len() {
        let (l, r) = pts[i];
        // Tighten the right side: the new right end must not lie right of the current right.
        if side(apex, right, r) >= 0 {
            if apex == right || side(apex, left, r) < 0 {
                right = r;
                right_index = i;
            } else {
                if *path.last().expect("non-empty") != left {
                    path.push(left);
                }
                apex = left;
                let apex_index = left_index;
                left = apex;
                right = apex;
                left_index = apex_index;
                right_index = apex_index;
                i = apex_index + 1;
                continue;
            }
        }
        if side(apex, left, l) <= 0 {
            if apex == left || side(apex, right, l) > 0 {
                left = l;
                left_index = i;
            } else {
                if *path.last().expect("non-empty") != right {
                    path.push(right);
                }
                apex = right;
                let apex_index = right_index;
                left = apex;
                right = apex;
                left_index = apex_index;
                right_index = apex_index;
                i = apex_index + 1;
                continue;
            }
        }
        i += 1;
    }

    if *path.last().expect("non-empty") != to {
        path.push(to);
    }
}

/// Raw triangle-confined path piece before timing/energy metadata is attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutPiece {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub triangle: usize,
}

/// Cuts `path` wherever it crosses a corridor edge so each piece lies in one flat triangle.
/// Cut points are rounded to whole centimetres and kept at least 1 cm from their edge endpoints.
pub fn cut_path(
    mesh: &GroundMesh,
    corridor: &[usize],
    portals: &[(usize, usize)],
    path: &[PointCm],
) -> Vec<CutPiece> {
    let mut pieces = Vec::new();
    cut_path_into(mesh, corridor, portals, None, path, &mut pieces);
    pieces
}

fn cut_path_into(
    mesh: &GroundMesh,
    corridor: &[usize],
    portals: &[(usize, usize)],
    portal_min_s: Option<&[u32]>,
    path: &[PointCm],
    pieces: &mut Vec<CutPiece>,
) {
    pieces.clear();
    let Some(&(mut cur)) = path.first() else {
        return;
    };
    let mut ci = 0usize;
    let emit = |pieces: &mut Vec<CutPiece>, cur: &mut PointCm, tri: usize, p: PointCm| {
        if p != *cur {
            pieces.push(CutPiece {
                x0: cur.x.0,
                y0: cur.y.0,
                x1: p.x.0,
                y1: p.y.0,
                triangle: tri,
            });
        }
        *cur = p;
    };

    for &target in &path[1..] {
        let target_half = PointHalfCm::from_cm(target);
        while ci + 1 < corridor.len() && !triangle_contains_half(mesh, corridor[ci], target_half) {
            let (l, r) = portals[ci];
            let ax = i64::from(mesh.vx[r]);
            let ay = i64::from(mesh.vy[r]);
            let bx = i64::from(mesh.vx[l]);
            let by = i64::from(mesh.vy[l]);
            let edx = bx - ax;
            let edy = by - ay;
            let cur_x = i64::from(cur.x.0);
            let cur_y = i64::from(cur.y.0);
            let tgt_x = i64::from(target.x.0);
            let tgt_y = i64::from(target.y.0);
            let (px, py) = if edx.unsigned_abs() < 1_000_000
                && edy.unsigned_abs() < 1_000_000
                && (tgt_x - cur_x).unsigned_abs() < 1_000_000
                && (tgt_y - cur_y).unsigned_abs() < 1_000_000
            {
                let edge_sq = (edx * edx + edy * edy) as u64;
                let s_scaled = if edge_sq < 4 {
                    CUT_SCALE as i64 / 2
                } else {
                    let da = (tgt_x - cur_x) * (ay - cur_y) - (tgt_y - cur_y) * (ax - cur_x);
                    let db = (tgt_x - cur_x) * (by - cur_y) - (tgt_y - cur_y) * (bx - cur_x);
                    let (mut num, mut den) = if da == db {
                        (1i64, 2i64)
                    } else {
                        (da, da - db)
                    };
                    if den < 0 {
                        num = -num;
                        den = -den;
                    }
                    let cs = CUT_SCALE as i64;
                    let raw = if num.unsigned_abs() < 9_000_000_000 {
                        (num * cs).div_euclid(den)
                    } else {
                        ((i128::from(num) * CUT_SCALE).div_euclid(i128::from(den))) as i64
                    };
                    let min_s = if let Some(lut) = portal_min_s {
                        i64::from(lut[ci])
                    } else {
                        let edge_s =
                            ((edge_sq as u128) * (CUT_SCALE * CUT_SCALE) as u128).isqrt() as i64;
                        ((CUT_SCALE * CUT_SCALE + i128::from(edge_s) - 1)
                            .div_euclid(i128::from(edge_s))) as i64
                    };
                    let max_s = cs - min_s;
                    raw.clamp(min_s, max_s)
                };
                let cs = CUT_SCALE as i64;
                let px = ax + (2 * s_scaled * edx + cs).div_euclid(2 * cs);
                let py = ay + (2 * s_scaled * edy + cs).div_euclid(2 * cs);
                (px as i32, py as i32)
            } else {
                let ax = i128::from(ax);
                let ay = i128::from(ay);
                let edx = i128::from(edx);
                let edy = i128::from(edy);
                let da = cross_xy(
                    cur.x.0, cur.y.0, target.x.0, target.y.0, mesh.vx[r], mesh.vy[r],
                );
                let db = cross_xy(
                    cur.x.0, cur.y.0, target.x.0, target.y.0, mesh.vx[l], mesh.vy[l],
                );
                let edge_sq = (edx * edx + edy * edy) as u128;
                let s_scaled = if edge_sq < 4 {
                    CUT_SCALE / 2
                } else {
                    let (mut num, mut den) = if da == db {
                        (1i128, 2i128)
                    } else {
                        (da, da - db)
                    };
                    if den < 0 {
                        num = -num;
                        den = -den;
                    }
                    let raw = (num * CUT_SCALE).div_euclid(den);
                    let edge_s = (edge_sq * (CUT_SCALE * CUT_SCALE) as u128).isqrt() as i128;
                    let min_s = (CUT_SCALE * CUT_SCALE + edge_s - 1).div_euclid(edge_s);
                    let max_s = CUT_SCALE - min_s;
                    raw.clamp(min_s, max_s)
                };
                let px = ax + round_div_i128(s_scaled * edx, CUT_SCALE);
                let py = ay + round_div_i128(s_scaled * edy, CUT_SCALE);
                (px as i32, py as i32)
            };
            emit(pieces, &mut cur, corridor[ci], PointCm::new(Cm(px), Cm(py)));
            ci += 1;
        }
        emit(pieces, &mut cur, corridor[ci], target);
    }
}

fn ensure_pieces<'a>(
    cache: &'a mut KnowledgeCache,
    knowledge: &Knowledge,
    chunk_count: usize,
) -> &'a mut Pieces {
    if cache.pieces.as_ref().is_none_or(|saved| {
        saved.revision != knowledge.revision || saved.chunks.len() != chunk_count
    }) {
        cache.pieces = Some(Pieces {
            revision: knowledge.revision,
            chunks: vec![None; chunk_count],
            chunk_edges: vec![None; chunk_count],
        });
    }
    cache.pieces.as_mut().expect("initialized above")
}

fn compute_chunk_pieces(
    mesh: &GroundMesh,
    slots: &[i32],
    knowledge: &Knowledge,
    c: usize,
) -> Vec<i32> {
    let start = mesh.chunk_start[c] as usize;
    let end = mesh.chunk_start[c + 1] as usize;
    let mut labels = vec![-1i32; end - start];
    let mut todo = Vec::new();
    let open = |t: usize| mesh.area[t] == GROUND_AREA && knows(knowledge, t);
    // Triangles are listed in ascending ID order, so each piece's first triangle is its lowest.
    for i in 0..labels.len() {
        let root = mesh.chunk_triangles[start + i] as usize;
        if labels[i] >= 0 || !open(root) {
            continue;
        }
        labels[i] = root as i32;
        todo.clear();
        todo.push(root);
        while let Some(t) = todo.pop() {
            for e in 0..3 {
                let next_i32 = mesh.tn[3 * t + e];
                if next_i32 < 0 {
                    continue;
                }
                let next = next_i32 as usize;
                if mesh.chunk[next] != c as i32 || labels[slots[next] as usize] >= 0 || !open(next)
                {
                    continue;
                }
                labels[slots[next] as usize] = root as i32;
                todo.push(next);
            }
        }
    }
    labels
}

fn chunk_pieces<'a>(
    nav: &NavMap,
    knowledge: &Knowledge,
    pieces: &'a mut Pieces,
    c: usize,
) -> &'a [i32] {
    if pieces.chunks[c].is_none() {
        pieces.chunks[c] = Some(compute_chunk_pieces(&nav.mesh, &nav.slots, knowledge, c));
    }
    pieces.chunks[c].as_deref().expect("initialized above")
}

/// The piece of known walkable ground inside its chunk containing triangle `t`, or `-1`.
pub fn piece_of(nav: &NavMap, knowledge: &Knowledge, t: usize) -> i32 {
    let c = nav.mesh.chunk[t] as usize;
    let labels = compute_chunk_pieces(&nav.mesh, &nav.slots, knowledge, c);
    labels[nav.slots[t] as usize]
}

/// Cached variant of [`piece_of`].
pub fn piece_of_cached(
    nav: &NavMap,
    knowledge: &Knowledge,
    t: usize,
    cache: &mut KnowledgeCache,
) -> i32 {
    let c = nav.mesh.chunk[t] as usize;
    let pieces = ensure_pieces(cache, knowledge, nav.chunk_cells * nav.chunk_cells);
    let labels = chunk_pieces(nav, knowledge, pieces, c);
    labels[nav.slots[t] as usize]
}

/// Carries cached chunk pieces forward after `added` triangles are learnt, dropping only touched chunks.
pub fn carry_pieces(
    nav: &NavMap,
    cache: &mut KnowledgeCache,
    after_revision: u64,
    added: &[usize],
) {
    let Some(saved) = cache.pieces.as_mut() else {
        return;
    };
    let expected = saved.revision + u64::from(!added.is_empty());
    if expected != after_revision {
        cache.pieces = None;
        return;
    }
    for &t in added {
        let c = nav.mesh.chunk[t] as usize;
        if let Some(slot) = saved.chunks.get_mut(c) {
            *slot = None;
        }
        if let Some(edge_slot) = saved.chunk_edges.get_mut(c) {
            *edge_slot = None;
        }
        let ls = nav.links.start[c] as usize;
        let le = nav.links.start[c + 1] as usize;
        for &n_i32 in &nav.links.chunk[ls..le] {
            let n = n_i32 as usize;
            if let Some(edge_slot) = saved.chunk_edges.get_mut(n) {
                *edge_slot = None;
            }
        }
    }
    saved.revision = after_revision;
}

/// Coarse A* over linked chunk pieces, costed between chunk grid centres with ties by piece ID.
pub fn piece_chain(
    nav: &NavMap,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
) -> Option<Vec<usize>> {
    let mut cache = KnowledgeCache::default();
    piece_chain_cached(nav, knowledge, first, last, &mut cache)
}

/// Cached variant of [`piece_chain`] reusing `shared.chain_buffers`.
pub fn piece_chain_scratch(
    nav: &NavMap,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    cache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Option<Vec<usize>> {
    piece_chain_inner(nav, knowledge, first, last, cache, shared)
}

/// Cached variant of [`piece_chain`].
pub fn piece_chain_cached(
    nav: &NavMap,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    cache: &mut KnowledgeCache,
) -> Option<Vec<usize>> {
    let mut local = cache.local_scratch.take().unwrap_or_default();
    let res = piece_chain_scratch(nav, knowledge, first, last, cache, &mut local);
    cache.local_scratch = Some(local);
    res
}

fn piece_chain_inner(
    nav: &NavMap,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    cache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Option<Vec<usize>> {
    let mesh = &nav.mesh;
    let links = &nav.links;
    let cells_u = mesh.chunk_cells;
    let chunk_count = mesh.chunk_cells * mesh.chunk_cells;
    let slots = &nav.slots;
    let pieces = ensure_pieces(cache, knowledge, chunk_count);
    let c_first = mesh.chunk[first] as usize;
    let from = chunk_pieces(nav, knowledge, pieces, c_first)[slots[first] as usize];
    let c_last = mesh.chunk[last] as usize;
    let to = chunk_pieces(nav, knowledge, pieces, c_last)[slots[last] as usize];
    if from < 0 || to < 0 {
        return None;
    }
    if from == to {
        return Some(vec![from as usize]);
    }

    let gap_floor = |a: usize, b: usize| -> i64 {
        let dx = (a % cells_u).abs_diff(b % cells_u);
        let dy = (a / cells_u).abs_diff(b / cells_u);
        nav.gap_floor_lut[dx * cells_u + dy]
    };
    let gap_ceil = |a: usize, b: usize| -> i64 {
        let dx = (a % cells_u).abs_diff(b % cells_u);
        let dy = (a / cells_u).abs_diff(b / cells_u);
        nav.gap_ceil_lut[dx * cells_u + dy]
    };

    let buffers = &mut shared.search_buffers;
    let stamp = buffers.prepare(mesh.triangles);
    let costs = &mut buffers.costs;
    let parents = &mut buffers.parents;
    let seen = &mut buffers.seen;
    let closed = &mut buffers.closed;
    let heap = &mut buffers.heap;
    let from_u = from as usize;
    let to_u = to as usize;
    let goal = mesh.chunk[to_u] as usize;
    seen[from_u] = stamp;
    costs[from_u] = 0;
    parents[from_u] = -1;
    heap.push(from as u32, gap_floor(mesh.chunk[from_u] as usize, goal));

    while !heap.is_empty() {
        let p = heap.pop_id() as usize;
        if closed[p] == stamp {
            continue;
        }
        closed[p] = stamp;
        if p == to_u {
            break;
        }
        let c = mesh.chunk[p] as usize;
        let base_cost = costs[p];
        if pieces.chunk_edges[c].is_none() {
            if pieces.chunks[c].is_none() {
                pieces.chunks[c] = Some(compute_chunk_pieces(mesh, slots, knowledge, c));
            }
            let link_start = links.start[c] as usize;
            let link_end = links.start[c + 1] as usize;
            for &n_i32 in &links.chunk[link_start..link_end] {
                let n = n_i32 as usize;
                if pieces.chunks[n].is_none() {
                    pieces.chunks[n] = Some(compute_chunk_pieces(mesh, slots, knowledge, n));
                }
            }
            let here = pieces.chunks[c].as_deref().expect("initialized");
            let mut edges = Vec::new();
            for k in link_start..link_end {
                let n = links.chunk[k] as usize;
                let there = pieces.chunks[n].as_deref().expect("initialized");
                let ps = links.pair_start[k] as usize;
                let pe = links.pair_start[k + 1] as usize;
                for j in ps..pe {
                    let t = links.pairs[2 * j] as usize;
                    let fp = here[slots[t] as usize];
                    if fp < 0 {
                        continue;
                    }
                    let u = links.pairs[2 * j + 1] as usize;
                    let tq = there[slots[u] as usize];
                    if tq < 0 {
                        continue;
                    }
                    edges.push((fp, tq, n as u16));
                }
            }
            edges.sort_unstable();
            edges.dedup();
            pieces.chunk_edges[c] = Some(edges);
        }
        let edges = pieces.chunk_edges[c].as_deref().expect("initialized");
        let p_i32 = p as i32;
        let start_idx = edges.partition_point(|&(fp, _, _)| fp < p_i32);
        for &(fp, q, n_u16) in &edges[start_idx..] {
            if fp != p_i32 {
                break;
            }
            let q_u = q as usize;
            if closed[q_u] == stamp {
                continue;
            }
            let n = n_u16 as usize;
            let cost = base_cost.saturating_add(gap_ceil(c, n));
            if seen[q_u] != stamp
                || cost < costs[q_u]
                || (cost == costs[q_u] && p_i32 < parents[q_u])
            {
                seen[q_u] = stamp;
                costs[q_u] = cost;
                parents[q_u] = p_i32;
                let h = gap_floor(n, goal);
                heap.push(q as u32, cost.saturating_add(h));
            }
        }
    }

    if closed[to_u] != stamp {
        return None;
    }
    let mut chain = Vec::new();
    let mut cur = to;
    while cur >= 0 {
        chain.push(cur as usize);
        cur = parents[cur as usize];
    }
    chain.reverse();
    Some(chain)
}

/// Triangles crossed by the straight line from `from` to `to`, starting in `first` and ending in `last`,
/// passing `open` on every entered triangle. Returns `None` if blocked, outside `first`, or hitting a vertex.
pub fn line_corridor(
    mesh: &GroundMesh,
    first: usize,
    last: usize,
    from: PointCm,
    to: PointCm,
    open: impl Fn(usize) -> bool,
) -> Option<Vec<usize>> {
    line_corridor_half(
        mesh,
        first,
        last,
        PointHalfCm::from_cm(from),
        PointHalfCm::from_cm(to),
        open,
    )
}

pub(crate) fn line_corridor_half(
    mesh: &GroundMesh,
    first: usize,
    last: usize,
    from: PointHalfCm,
    to: PointHalfCm,
    open: impl Fn(usize) -> bool,
) -> Option<Vec<usize>> {
    if !triangle_contains_half(mesh, first, from) {
        return None;
    }
    let mut corridor = vec![first];
    let mut t = first;
    while !triangle_contains_half(mesh, t, to) {
        // Leaving a CCW triangle across edge a -> b: a lies right of the line (< 0) and b left (> 0).
        let mut next: i32 = -1;
        for e in 0..3 {
            let a = mesh.tv[3 * t + e] as usize;
            let b = mesh.tv[3 * t + (e + 1) % 3] as usize;
            if cross_xy_i64(
                from.x2,
                from.y2,
                to.x2,
                to.y2,
                i64::from(mesh.vx[a]) * 2,
                i64::from(mesh.vy[a]) * 2,
            ) < 0
                && cross_xy_i64(
                    from.x2,
                    from.y2,
                    to.x2,
                    to.y2,
                    i64::from(mesh.vx[b]) * 2,
                    i64::from(mesh.vy[b]) * 2,
                ) > 0
            {
                next = mesh.tn[3 * t + e];
                break;
            }
        }
        if next < 0 {
            return None;
        }
        let next_u = next as usize;
        if !open(next_u) {
            return None;
        }
        corridor.push(next_u);
        t = next_u;
    }
    (t == last).then_some(corridor)
}

fn shared_midpoint_half(mesh: &GroundMesh, t: usize, u: usize) -> PointHalfCm {
    let target = u as i32;
    let mut e = 0usize;
    while mesh.tn[3 * t + e] != target {
        e += 1;
    }
    let a = mesh.tv[3 * t + e] as usize;
    let b = mesh.tv[3 * t + (e + 1) % 3] as usize;
    PointHalfCm {
        x2: i64::from(mesh.vx[a]) + i64::from(mesh.vx[b]),
        y2: i64::from(mesh.vy[a]) + i64::from(mesh.vy[b]),
    }
}

/// Steered corridor along a coarse chain of chunk pieces.
pub fn steered_corridor(
    nav: &NavMap,
    knowledge: &Knowledge,
    chain: &[usize],
    first: usize,
    last: usize,
    from: PointCm,
    to: PointCm,
) -> Vec<usize> {
    let mut cache = KnowledgeCache::default();
    steered_corridor_cached(nav, knowledge, chain, first, last, from, to, &mut cache)
}

#[allow(clippy::too_many_arguments)]
pub fn steered_corridor_scratch(
    nav: &NavMap,
    knowledge: &Knowledge,
    chain: &[usize],
    first: usize,
    last: usize,
    from: PointCm,
    to: PointCm,
    cache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Vec<usize> {
    let mesh = &nav.mesh;
    let links = &nav.links;
    let slots = &nav.slots;
    let chunk_count = mesh.chunk_cells * mesh.chunk_cells;
    let pieces = ensure_pieces(cache, knowledge, chunk_count);
    let mut corridor = Vec::new();
    let mut entry = PointHalfCm::from_cm(from);
    let to_half = PointHalfCm::from_cm(to);
    let mut entry_triangle = first;

    for i in 0..chain.len() {
        let id = chain[i] as i32;
        let c = mesh.chunk[chain[i]] as usize;
        if pieces.chunks[c].is_none() {
            pieces.chunks[c] = Some(compute_chunk_pieces(mesh, slots, knowledge, c));
        }

        let mut exit = to_half;
        let mut exit_triangle = last;
        let mut across = 0usize;
        if i + 1 < chain.len() {
            let next_id = chain[i + 1] as i32;
            let n = mesh.chunk[chain[i + 1]] as usize;
            if pieces.chunks[n].is_none() {
                pieces.chunks[n] = Some(compute_chunk_pieces(mesh, slots, knowledge, n));
            }
            let here = pieces.chunks[c].as_deref().expect("initialized");
            let there = pieces.chunks[n].as_deref().expect("initialized");
            let mut best: Option<RationalSq> = None;
            let link_start = links.start[c] as usize;
            let link_end = links.start[c + 1] as usize;
            for k in link_start..link_end {
                if links.chunk[k] as usize != n {
                    continue;
                }
                let ps = links.pair_start[k] as usize;
                let pe = links.pair_start[k + 1] as usize;
                for j in ps..pe {
                    let t = links.pairs[2 * j] as usize;
                    let u = links.pairs[2 * j + 1] as usize;
                    if here[slots[t] as usize] != id || there[slots[u] as usize] != next_id {
                        continue;
                    }
                    let m = shared_midpoint_half(mesh, t, u);
                    let d = segment_distance_sq_half(m, entry, to_half);
                    let better = match best {
                        None => true,
                        Some(b) => match d.cmp_exact(b) {
                            core::cmp::Ordering::Less => true,
                            core::cmp::Ordering::Equal => t < exit_triangle,
                            core::cmp::Ordering::Greater => false,
                        },
                    };
                    if better {
                        best = Some(d);
                        exit = m;
                        exit_triangle = t;
                        across = u;
                    }
                }
            }
        }

        let here = pieces.chunks[c].as_deref().expect("initialized");
        let stretch = line_corridor_half(mesh, entry_triangle, exit_triangle, entry, exit, |t| {
            mesh.chunk[t] == c as i32 && here[slots[t] as usize] == id
        })
        .unwrap_or_else(|| {
            let chunk_full = knowledge
                .fully_known
                .as_ref()
                .is_some_and(|flags| flags[c] != 0);
            let key = (
                entry_triangle as u32,
                exit_triangle as u32,
                entry.x2 as i32,
                entry.y2 as i32,
                exit.x2 as i32,
                exit.y2 as i32,
            );
            if chunk_full && let Some(cached) = shared.full_chunk_corridors.get(&key) {
                return cached.clone();
            }
            let built = corridor_of_half_nav(
                nav,
                knowledge,
                entry_triangle,
                exit_triangle,
                entry,
                exit,
                Some(PieceFilter {
                    chunk: c as i32,
                    labels: here,
                    slots,
                    id,
                }),
                &mut shared.search_buffers,
            )
            .expect("linked piece chain guarantees an in-piece corridor");
            if chunk_full && shared.full_chunk_corridors.len() < 8_192 {
                shared.full_chunk_corridors.insert(key, built.clone());
            }
            built
        });
        corridor.extend(stretch);
        entry = exit;
        entry_triangle = across;
    }
    corridor
}

#[allow(clippy::too_many_arguments)]
pub fn steered_corridor_cached(
    nav: &NavMap,
    knowledge: &Knowledge,
    chain: &[usize],
    first: usize,
    last: usize,
    from: PointCm,
    to: PointCm,
    cache: &mut KnowledgeCache,
) -> Vec<usize> {
    let mut local = cache.local_scratch.take().unwrap_or_default();
    let res = steered_corridor_scratch(
        nav, knowledge, chain, first, last, from, to, cache, &mut local,
    );
    cache.local_scratch = Some(local);
    res
}

/// Plans a new corridor over known ground: straight if unobstructed and known, else steered along pieces.
pub fn plan_corridor(
    nav: &NavMap,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    from: PointCm,
    to: PointCm,
) -> Option<CorridorPlan> {
    let mut cache = KnowledgeCache::default();
    plan_corridor_cached(nav, knowledge, first, last, from, to, &mut cache)
}

/// Cached variant of [`plan_corridor`] reusing `shared`.
#[allow(clippy::too_many_arguments)]
pub fn plan_corridor_scratch(
    nav: &NavMap,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    from: PointCm,
    to: PointCm,
    cache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Option<CorridorPlan> {
    plan_corridor_inner(nav, knowledge, first, last, from, to, cache, shared)
}

/// Cached variant of [`plan_corridor`].
pub fn plan_corridor_cached(
    nav: &NavMap,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    from: PointCm,
    to: PointCm,
    cache: &mut KnowledgeCache,
) -> Option<CorridorPlan> {
    let mut local = cache.local_scratch.take().unwrap_or_default();
    let res = plan_corridor_scratch(nav, knowledge, first, last, from, to, cache, &mut local);
    cache.local_scratch = Some(local);
    res
}

#[allow(clippy::too_many_arguments)]
fn plan_corridor_inner(
    nav: &NavMap,
    knowledge: &Knowledge,
    first: usize,
    last: usize,
    from: PointCm,
    to: PointCm,
    cache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Option<CorridorPlan> {
    let comp = known_components_ref(nav, knowledge, cache);
    let c_first = comp.component_of(first);
    if c_first != comp.component_of(last) || c_first < 0 {
        return None;
    }
    if let Some(straight) = line_corridor(&nav.mesh, first, last, from, to, |t| {
        nav.mesh.area[t] == GROUND_AREA && knows(knowledge, t)
    }) {
        return Some(CorridorPlan {
            corridor: straight,
            plan: PlanKind::Straight,
        });
    }
    let chain = piece_chain_scratch(nav, knowledge, first, last, cache, shared)?;
    let corridor =
        steered_corridor_scratch(nav, knowledge, &chain, first, last, from, to, cache, shared);
    Some(CorridorPlan {
        corridor,
        plan: PlanKind::Steered,
    })
}

/// Shortest route over everything the person knows (without a coarse piece plan).
pub fn known_route(
    nav: &NavMap,
    knowledge: &Knowledge,
    config: &ValleyConfig,
    load_kg: Kg,
    from: PointCm,
    to: PointCm,
) -> Option<Route> {
    known_route_with_rates(
        nav,
        knowledge,
        config,
        WalkEnergyRates::from_config(config),
        load_kg,
        from,
        None,
        to,
        None,
        None,
    )
}

/// Shortest route over known ground with explicit per-person energy rates, triangle hints, and cache.
#[allow(clippy::too_many_arguments)]
pub fn known_route_with_rates(
    nav: &NavMap,
    knowledge: &Knowledge,
    config: &ValleyConfig,
    rates: WalkEnergyRates,
    load_kg: Kg,
    from: PointCm,
    from_triangle: Option<usize>,
    to: PointCm,
    to_triangle: Option<usize>,
    cache: Option<&mut KnowledgeCache>,
) -> Option<Route> {
    let mut owned_cache;
    let kcache = match cache {
        Some(c) => c,
        None => {
            owned_cache = KnowledgeCache::default();
            &mut owned_cache
        }
    };
    let mut local = kcache.local_scratch.take().unwrap_or_default();
    let first = route_triangle_scratch(nav, knowledge, from, from_triangle, &mut local)?;
    let last = route_triangle_scratch(nav, knowledge, to, to_triangle, &mut local)?;
    if from == to {
        kcache.local_scratch = Some(local);
        return Some(Route::empty());
    }
    let (c_first, c_last) = {
        let comp = known_components_ref(nav, knowledge, kcache);
        (comp.component_of(first), comp.component_of(last))
    };
    if c_first != c_last {
        kcache.local_scratch = Some(local);
        return None;
    }
    let corridor = corridor_of_half_nav(
        nav,
        knowledge,
        first,
        last,
        PointHalfCm::from_cm(from),
        PointHalfCm::from_cm(to),
        None,
        &mut local.search_buffers,
    );
    let res = corridor.map(|c| {
        corridor_route_with_rates_scratch(nav, config, rates, load_kg, &c, from, to, &mut local)
    });
    kcache.local_scratch = Some(local);
    res
}

/// Funnel-smoothed, slope-timed route along `corridor` using config-level walking energy rates.
pub fn corridor_route(
    nav: &NavMap,
    config: &ValleyConfig,
    load_kg: Kg,
    corridor: &[usize],
    from: PointCm,
    to: PointCm,
) -> Route {
    corridor_route_with_rates(
        nav,
        config,
        WalkEnergyRates::from_config(config),
        load_kg,
        corridor,
        from,
        to,
    )
}

/// Funnel-smoothed, slope-timed route along `corridor` reusing `shared` scratch vectors.
#[allow(clippy::too_many_arguments)]
pub fn corridor_route_with_rates_scratch(
    nav: &NavMap,
    config: &ValleyConfig,
    rates: WalkEnergyRates,
    load_kg: Kg,
    corridor: &[usize],
    from: PointCm,
    to: PointCm,
    shared: &mut SharedNavScratch,
) -> Route {
    corridor_route_with_rates_inner(nav, config, rates, load_kg, corridor, from, to, shared)
}

/// Funnel-smoothed, slope-timed route along `corridor` using explicit walking energy rates.
pub fn corridor_route_with_rates(
    nav: &NavMap,
    config: &ValleyConfig,
    rates: WalkEnergyRates,
    load_kg: Kg,
    corridor: &[usize],
    from: PointCm,
    to: PointCm,
) -> Route {
    let mut scratch = SharedNavScratch::default();
    corridor_route_with_rates_scratch(
        nav,
        config,
        rates,
        load_kg,
        corridor,
        from,
        to,
        &mut scratch,
    )
}

#[allow(clippy::too_many_arguments)]
fn corridor_route_with_rates_inner(
    nav: &NavMap,
    config: &ValleyConfig,
    rates: WalkEnergyRates,
    load_kg: Kg,
    corridor: &[usize],
    from: PointCm,
    to: PointCm,
    shared: &mut SharedNavScratch,
) -> Route {
    if from == to {
        return Route::empty();
    }
    let mesh = &nav.mesh;
    portals_of_with_min_s(nav, corridor, &mut shared.portals, &mut shared.portal_min_s);
    funnel_into(
        mesh,
        &shared.portals,
        from,
        to,
        &mut shared.funnel_pts,
        &mut shared.funnel_path,
    );
    cut_path_into(
        mesh,
        corridor,
        &shared.portals,
        Some(&shared.portal_min_s),
        &shared.funnel_path,
        &mut shared.cut_pieces,
    );
    let speed = loaded_speed(config, load_kg);
    let mut segments = Vec::with_capacity(shared.cut_pieces.len());
    let mut time_units = 0i64;
    let mut energy = 0i128;

    for &piece in &shared.cut_pieces {
        let dx = i64::from(piece.x1) - i64::from(piece.x0);
        let dy = i64::from(piece.y1) - i64::from(piece.y0);
        let length_cm = Cm(((dx * dx + dy * dy) as u64).isqrt() as i32);
        if length_cm.0 == 0 {
            continue;
        }
        let rise = triangle_rise(mesh, piece.triangle, piece.x0, piece.y0, piece.x1, piece.y1);
        let (slope, uphill) = slope_class(rise, length_cm);
        let ground = nav.ground[piece.triangle];
        let duration = segment_time_units(config, length_cm, slope, uphill, ground, speed);
        let energy_per_hour = segment_energy_rate_for(rates, slope, uphill);
        let kcal = Kcal(
            ((i64::from(energy_per_hour.0) * duration).div_euclid(60 * TIME_UNITS_PER_MINUTE))
                as i32,
        );
        segments.push(RouteSegment {
            x0: piece.x0,
            y0: piece.y0,
            x1: piece.x1,
            y1: piece.y1,
            triangle: piece.triangle,
            length_cm,
            slope,
            uphill,
            ground,
            time_units: duration,
            kcal,
            energy_per_hour,
        });
        time_units += duration;
        energy += i128::from(energy_per_hour.0) * i128::from(duration);
    }

    let per_min = i128::from(TIME_UNITS_PER_MINUTE);
    Route {
        segments,
        time_units,
        minutes: Minute(((i128::from(time_units) + per_min - 1).div_euclid(per_min)) as i64),
        kcal: Kcal((energy.div_euclid(60 * per_min)) as i32),
    }
}

/// Pure-integer position along `route` after `elapsed_time_units`, rounding half toward `+inf`.
pub fn position_along_units(route: &Route, elapsed_time_units: i64) -> PointCm {
    let last = route
        .segments
        .last()
        .expect("An empty route has no position");
    let mut left = i128::from(elapsed_time_units.max(0));
    for seg in &route.segments {
        let dur = i128::from(seg.time_units);
        if left <= dur {
            if dur <= 0 {
                return PointCm::new(Cm(seg.x0), Cm(seg.y0));
            }
            let dx = i128::from(seg.x1) - i128::from(seg.x0);
            let dy = i128::from(seg.y1) - i128::from(seg.y0);
            let x = seg.x0 + ((2 * left * dx + dur).div_euclid(2 * dur)) as i32;
            let y = seg.y0 + ((2 * left * dy + dur).div_euclid(2 * dur)) as i32;
            return PointCm::new(Cm(x), Cm(y));
        }
        left -= dur;
    }
    PointCm::new(Cm(last.x1), Cm(last.y1))
}

/// Pure-integer position along `route` after `elapsed_minutes`, matching [`crate::tasks::position_along`].
#[inline]
pub fn position_along(route: &Route, elapsed_minutes: i64) -> PointCm {
    position_along_units(
        route,
        elapsed_minutes.max(0).saturating_mul(TIME_UNITS_PER_MINUTE),
    )
}

fn root_of_immutable(parent: &[i32], mut t: i32) -> i32 {
    while parent[t as usize] != t {
        t = parent[t as usize];
    }
    t
}

fn root_of_mut(parent: &mut [i32], mut t: usize) -> usize {
    while parent[t] as usize != t {
        let p = parent[t] as usize;
        parent[t] = parent[p];
        t = parent[t] as usize;
    }
    t
}

fn touches_unknown(mesh: &GroundMesh, knowledge: &Knowledge, t: usize) -> bool {
    for e in 0..3 {
        let next = mesh.tn[3 * t + e];
        if next >= 0 && !knows(knowledge, next as usize) {
            return true;
        }
    }
    false
}

pub(crate) fn compute_components_pub(nav: &NavMap, knowledge: &Knowledge) -> Components {
    compute_components(nav, knowledge)
}

fn compute_components(nav: &NavMap, knowledge: &Knowledge) -> Components {
    let mesh = &nav.mesh;
    let mut parent = vec![-1i32; mesh.triangles];
    let mut frontier = BTreeSet::new();
    let mut frontier_bits = vec![0u8; knowledge_bytes(mesh.triangles)];
    let mut todo = Vec::new();
    for root in 0..mesh.triangles {
        if parent[root] >= 0 || mesh.area[root] != GROUND_AREA || !knows(knowledge, root) {
            continue;
        }
        parent[root] = root as i32;
        todo.clear();
        todo.push(root);
        let mut idx = 0usize;
        while idx < todo.len() {
            let t = todo[idx];
            idx += 1;
            if touches_unknown(mesh, knowledge, t) {
                frontier.insert(t);
                frontier_bits[t >> 3] |= 1u8 << (t & 7);
            }
            for e in 0..3 {
                let next_i32 = mesh.tn[3 * t + e];
                if next_i32 < 0 {
                    continue;
                }
                let next = next_i32 as usize;
                if parent[next] >= 0 || mesh.area[next] != GROUND_AREA || !knows(knowledge, next) {
                    continue;
                }
                parent[next] = root as i32;
                todo.push(next);
            }
        }
    }
    Components {
        revision: knowledge.revision,
        parent,
        frontier,
        frontier_bits,
    }
}

/// Borrows the cached [`Components`] for `knowledge`, rebuilding only when its revision changed.
pub fn known_components_ref<'a>(
    nav: &NavMap,
    knowledge: &Knowledge,
    cache: &'a mut KnowledgeCache,
) -> &'a Components {
    let needs_build = cache
        .components
        .as_ref()
        .is_none_or(|saved| saved.revision != knowledge.revision);
    if needs_build {
        let built = compute_components(nav, knowledge);
        cache.components = Some(built);
    }
    cache.components.as_ref().expect("initialized above")
}

/// Returns a cloned copy of the cached [`Components`] for `knowledge`, rebuilding only when its revision changed.
pub fn known_components(
    nav: &NavMap,
    knowledge: &Knowledge,
    cache: &mut KnowledgeCache,
) -> Components {
    known_components_ref(nav, knowledge, cache).clone()
}

/// Incrementally updates cached components after `added` triangles are learnt.
pub fn carry_components(
    nav: &NavMap,
    after: &Knowledge,
    cache: &mut KnowledgeCache,
    added: &[usize],
) {
    let mut scratch = SharedNavScratch::default();
    carry_components_scratch(nav, after, cache, added, &mut scratch);
}

/// Incrementally updates cached components using `shared`'s stamp buffer and `frontier_bits` to skip
/// duplicate rechecks and unchanged `BTreeSet` operations.
pub fn carry_components_scratch(
    nav: &NavMap,
    after: &Knowledge,
    cache: &mut KnowledgeCache,
    added: &[usize],
    shared: &mut SharedNavScratch,
) {
    let Some(saved) = cache.components.as_mut() else {
        return;
    };
    let expected = saved.revision + u64::from(!added.is_empty());
    if expected != after.revision {
        cache.components = None;
        return;
    }
    let mesh = &nav.mesh;
    for &t in added {
        if mesh.area[t] == GROUND_AREA {
            saved.parent[t] = t as i32;
        }
    }
    for &t in added {
        if saved.parent[t] < 0 {
            continue;
        }
        for e in 0..3 {
            let next_i32 = mesh.tn[3 * t + e];
            if next_i32 < 0 {
                continue;
            }
            let next = next_i32 as usize;
            if saved.parent[next] < 0 {
                continue;
            }
            let a = root_of_mut(&mut saved.parent, t);
            let b = root_of_mut(&mut saved.parent, next);
            if a != b {
                saved.parent[a.max(b)] = a.min(b) as i32;
            }
        }
    }
    let stamp = shared.next_carry_stamp(mesh.triangles);
    let stamps = &mut shared.carry_stamp;
    let recheck = |t: usize,
                   parent: &[i32],
                   frontier: &mut BTreeSet<usize>,
                   frontier_bits: &mut [u8],
                   stamps: &mut [u32]| {
        if stamps[t] == stamp {
            return;
        }
        stamps[t] = stamp;
        if parent[t] < 0 {
            return;
        }
        let byte = &mut frontier_bits[t >> 3];
        let mask = 1u8 << (t & 7);
        let was_in = (*byte & mask) != 0;
        let now_in = touches_unknown(mesh, after, t);
        if now_in != was_in {
            if now_in {
                *byte |= mask;
                frontier.insert(t);
            } else {
                *byte &= !mask;
                frontier.remove(&t);
            }
        }
    };
    for &t in added {
        recheck(
            t,
            &saved.parent,
            &mut saved.frontier,
            &mut saved.frontier_bits,
            stamps,
        );
        for e in 0..3 {
            let next = mesh.tn[3 * t + e];
            if next >= 0 {
                recheck(
                    next as usize,
                    &saved.parent,
                    &mut saved.frontier,
                    &mut saved.frontier_bits,
                    stamps,
                );
            }
        }
    }
    saved.revision = after.revision;
}

/// Nearest reachable known walkable triangle adjacent to an unknown triangle, reusing `shared`.
pub fn nearest_frontier_scratch(
    nav: &NavMap,
    knowledge: &Knowledge,
    from: PointCm,
    cache: &mut KnowledgeCache,
    shared: &mut SharedNavScratch,
) -> Option<PointCm> {
    let key = (from.x.0, from.y.0, knowledge.revision);
    if let Some(&saved) = cache.frontier_cache.get(&key) {
        return saved;
    }
    let first = route_triangle_scratch(nav, knowledge, from, None, shared)?;
    let components = known_components_ref(nav, knowledge, cache);
    let label = components.component_of(first);
    let mut best: Option<PointCm> = None;
    let mut best_sq = u64::MAX;
    let mut best_id = usize::MAX;
    for &t in &components.frontier {
        if components.component_of(t) != label {
            continue;
        }
        let p = triangle_point(&nav.mesh, t);
        let sq = distance_sq(p, from);
        if sq > 0 && (sq < best_sq || (sq == best_sq && t < best_id)) {
            best_sq = sq;
            best_id = t;
            best = Some(p);
        }
    }
    cache.frontier_cache.insert(key, best);
    best
}

/// Nearest reachable known walkable triangle adjacent to an unknown triangle.
pub fn nearest_frontier(
    nav: &NavMap,
    knowledge: &Knowledge,
    from: PointCm,
    cache: &mut KnowledgeCache,
) -> Option<PointCm> {
    let mut local = cache.local_scratch.take().unwrap_or_default();
    let res = nearest_frontier_scratch(nav, knowledge, from, cache, &mut local);
    cache.local_scratch = Some(local);
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::banks::build_banks;
    use crate::tasks::position_along as task_position_along;
    use crate::terrain::generate_terrain;
    use crate::water::derive_water;

    fn fixture(with_lake: bool) -> (ValleyConfig, NavMap, Knowledge) {
        let config = ValleyConfig::flat_land();
        let mut terrain = generate_terrain(&config).expect("terrain");
        if with_lake {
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
        }
        let ground = terrain.ground.clone();
        let nav = build_nav(&config, &terrain, &ground);
        let mut knowledge = Knowledge::new_empty(nav.mesh.triangles);
        knowledge.fill_all();
        (config, nav, knowledge)
    }

    fn forget(nav: &NavMap, knowledge: &mut Knowledge, pred: impl Fn(i32, i32) -> bool) {
        for t in 0..nav.mesh.triangles {
            if pred(nav.mesh.cx[t], nav.mesh.cy[t]) {
                knowledge.forget_triangle(t);
            }
        }
        knowledge.revision += 1;
    }

    #[test]
    fn bends_round_a_known_lake_without_entering_water() {
        let (config, nav, knowledge) = fixture(true);
        let from = PointCm::new(Cm(250), Cm(750));
        let to = PointCm::new(Cm(23_000), Cm(750));
        let path = known_route(&nav, &knowledge, &config, Kg(0), from, to).expect("route");
        assert!(path.segments.len() > 1);
        for s in &path.segments {
            assert_eq!(nav.mesh.area[s.triangle], GROUND_AREA);
            let mid_x = (s.x0 + s.x1) / 2;
            let mid_y = (s.y0 + s.y1) / 2;
            assert!(!(mid_x > 501 && mid_x < 20_499 && mid_y > 501 && mid_y < 999));
        }
    }

    #[test]
    fn bends_round_a_5m_pond_only_by_about_its_width() {
        let config = ValleyConfig::flat_land();
        let mut terrain = generate_terrain(&config).expect("terrain");
        let cells = terrain.cells;
        let mut bed = vec![0i32; cells * cells];
        bed[40 * cells + 40] = -100;
        let mut water = derive_water(
            cells,
            terrain.cell_cm,
            &bed,
            config.river_catchment_m2.into(),
            config.river_depth_cm,
        )
        .expect("water");
        water.shore = Some(build_banks(&water, &terrain.height));
        terrain.water = water;
        let ground = terrain.ground.clone();
        let nav = build_nav(&config, &terrain, &ground);
        let mut knowledge = Knowledge::new_empty(nav.mesh.triangles);
        knowledge.fill_all();
        let path = known_route(
            &nav,
            &knowledge,
            &config,
            Kg(0),
            PointCm::new(Cm(10_000), Cm(20_250)),
            PointCm::new(Cm(30_000), Cm(20_250)),
        )
        .expect("route");
        let length: i64 = path.segments.iter().map(|s| i64::from(s.length_cm.0)).sum();
        assert!(length > 20_000, "length={length}");
        assert!(length < 20_600, "length={length}");
    }

    #[test]
    fn does_not_use_unseen_ground_and_takes_shorter_crossing_once_seen() {
        let (config, nav, mut knowledge) = fixture(false);
        forget(&nav, &mut knowledge, |_, _| true);
        assert!(
            known_route(
                &nav,
                &knowledge,
                &config,
                Kg(0),
                PointCm::new(Cm(1_000), Cm(1_000)),
                PointCm::new(Cm(21_000), Cm(1_000)),
            )
            .is_none()
        );
        knowledge.fill_all();
        assert!(
            known_route(
                &nav,
                &knowledge,
                &config,
                Kg(0),
                PointCm::new(Cm(1_000), Cm(1_000)),
                PointCm::new(Cm(21_000), Cm(1_000)),
            )
            .is_some()
        );

        forget(&nav, &mut knowledge, |x, y| {
            x > 9_000 && x < 11_000 && y > 12_000 && y < 70_000
        });
        let before = known_route(
            &nav,
            &knowledge,
            &config,
            Kg(0),
            PointCm::new(Cm(1_000), Cm(30_000)),
            PointCm::new(Cm(21_000), Cm(30_000)),
        )
        .expect("detour");
        knowledge.fill_all();
        let after = known_route(
            &nav,
            &knowledge,
            &config,
            Kg(0),
            PointCm::new(Cm(1_000), Cm(30_000)),
            PointCm::new(Cm(21_000), Cm(30_000)),
        )
        .expect("direct");
        assert!(after.minutes < before.minutes);
    }

    #[test]
    fn cuts_walk_into_joined_pieces_inside_their_triangles() {
        let (config, nav, knowledge) = fixture(true);
        let path = known_route(
            &nav,
            &knowledge,
            &config,
            Kg(0),
            PointCm::new(Cm(250), Cm(750)),
            PointCm::new(Cm(61_000), Cm(41_000)),
        )
        .expect("route");
        let near_sq = (NEAR_CM * NEAR_CM) as u128;
        for (i, s) in path.segments.iter().enumerate() {
            assert!(triangle_distance_sq_le(
                &nav.mesh, s.triangle, s.x0, s.y0, near_sq
            ));
            assert!(triangle_distance_sq_le(
                &nav.mesh, s.triangle, s.x1, s.y1, near_sq
            ));
            if i > 0 {
                let prev = path.segments[i - 1];
                assert_eq!((s.x0, s.y0), (prev.x1, prev.y1));
            }
        }
    }

    #[test]
    fn times_segments_and_costs_walking_by_slope_class() {
        let (config, nav, knowledge) = fixture(false);
        assert_eq!(
            segment_minutes(&config, Cm(12_500), 0, false, 0, 125),
            Minute(2)
        );
        assert_eq!(
            segment_minutes(&config, Cm(12_500), 1, true, 0, 125),
            Minute(3)
        );
        assert_eq!(
            segment_minutes(&config, Cm(12_500), 2, true, 0, 125),
            Minute(4)
        );
        assert_eq!(segment_kcal(&config, 60, 1, true), Kcal(375));
        assert_eq!(segment_kcal(&config, 60, 2, false), Kcal(250));

        let path = known_route(
            &nav,
            &knowledge,
            &config,
            Kg(0),
            PointCm::new(Cm(1_000), Cm(1_000)),
            PointCm::new(Cm(61_000), Cm(1_000)),
        )
        .expect("route");
        assert_eq!(path.minutes, Minute(10));
    }

    #[test]
    fn places_walker_on_polyline_with_exact_endpoints_and_matches_tasks() {
        let (config, nav, knowledge) = fixture(true);
        let from = PointCm::new(Cm(250), Cm(750));
        let to = PointCm::new(Cm(23_000), Cm(750));
        let path = known_route(&nav, &knowledge, &config, Kg(0), from, to).expect("route");
        let route_path = path.to_route_path();
        assert_eq!(position_along(&path, 0), from);
        assert_eq!(position_along(&path, path.minutes.0), to);
        for m in 0..=path.minutes.0 {
            assert_eq!(
                position_along(&path, m),
                task_position_along(&route_path, m)
            );
        }

        let total_units = path.time_units;
        let step = TIME_UNITS_PER_MINUTE / 10;
        let mut u = 0i64;
        while u < total_units {
            let p = position_along_units(&path, u);
            let hp = PointHalfCm::from_cm(p);
            let on_polyline = path.segments.iter().any(|s| {
                let d = segment_distance_sq_half(
                    hp,
                    PointHalfCm::from_cm(PointCm::new(Cm(s.x0), Cm(s.y0))),
                    PointHalfCm::from_cm(PointCm::new(Cm(s.x1), Cm(s.y1))),
                );
                // Distance <= 1 cm means squared half-cm distance <= 4.
                d.cmp_exact(RationalSq { num: 4, den: 1 }) != core::cmp::Ordering::Greater
            });
            assert!(on_polyline, "u={u}, point={p:?}");
            u += step;
        }

        let body_route = path.to_body_route();
        assert_eq!(body_route.segments.len(), path.segments.len());
    }

    #[test]
    fn keeps_forward_and_return_paths_exact_across_unrelated_searches_and_loads() {
        let (config, nav, knowledge) = fixture(false);
        let a = PointCm::new(Cm(1_000), Cm(1_000));
        let b = PointCm::new(Cm(61_000), Cm(21_000));
        let mut cache = KnowledgeCache::default();
        let rates = WalkEnergyRates::from_config(&config);
        for load in [Kg(0), Kg(30), Kg(0)] {
            for reverse in [false, true] {
                let (s, e) = if reverse { (b, a) } else { (a, b) };
                let first = known_route_with_rates(
                    &nav,
                    &knowledge,
                    &config,
                    rates,
                    load,
                    s,
                    None,
                    e,
                    None,
                    Some(&mut cache),
                );
                let _ = known_route_with_rates(
                    &nav,
                    &knowledge,
                    &config,
                    rates,
                    load,
                    e,
                    None,
                    s,
                    None,
                    Some(&mut cache),
                );
                let second = known_route_with_rates(
                    &nav,
                    &knowledge,
                    &config,
                    rates,
                    load,
                    s,
                    None,
                    e,
                    None,
                    Some(&mut cache),
                );
                assert_eq!(second, first);
            }
        }
    }
}
