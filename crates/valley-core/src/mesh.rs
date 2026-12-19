//! Pure-integer Constrained Delaunay Triangulation (CDT), spatial chunk/bucket indices,
//! walkable regions, and static mesh checks ported from `archive/ts-browser-life19:src/valley/mesh.ts`
//! (plus static nav helpers from `routes.ts` needed by `layout.rs`).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::banks::{
    BankGeometry, bank_water_height, cross_xy, point_segment_dist_sq_le, round_div_half_up,
};
use crate::config::ValleyConfig;
use crate::terrain::{Terrain, height_at};
use crate::units::{Cm, PointCm};
use crate::water::WaterBodyKind;

/// Area type codes matching Life 19.
pub const GROUND_AREA: u8 = 0;
pub const LAKE_AREA: u8 = 1;
pub const RIVER_AREA: u8 = 2;

/// People are whole-cm points; within 1 cm of a walkable triangle counts as standing on it.
pub const NEAR_CM: i32 = 1;

const BUCKET_CM: i32 = 2_000;

/// Mesh construction parameters extracted from [`ValleyConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshSettings {
    pub valley_size_cm: Cm,
    pub mesh_max_edge_cm: Cm,
    pub mesh_height_tolerance_cm: Cm,
    pub shore_tolerance_cm: Cm,
    pub chunk_cm: Cm,
}

impl MeshSettings {
    #[inline]
    pub const fn from_config(config: &ValleyConfig) -> Self {
        Self {
            valley_size_cm: config.valley_size_cm,
            mesh_max_edge_cm: config.mesh_max_edge_cm,
            mesh_height_tolerance_cm: config.mesh_height_tolerance_cm,
            shore_tolerance_cm: config.shore_tolerance_cm,
            chunk_cm: config.chunk_cm,
        }
    }
}

/// Walkable triangle edges crossing between different chunks (CSR layout).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkLinks {
    pub start: Vec<i32>,
    pub chunk: Vec<i32>,
    pub pair_start: Vec<i32>,
    pub pairs: Vec<i32>,
}

impl ChunkLinks {
    pub fn empty() -> Self {
        Self {
            start: Vec::new(),
            chunk: Vec::new(),
            pair_start: Vec::new(),
            pairs: Vec::new(),
        }
    }
}

/// One triangle mesh of land and water, built once per terrain and immutable during a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroundMesh {
    pub size_cm: Cm,
    pub vertices: usize,
    pub vx: Vec<i32>,
    pub vy: Vec<i32>,
    /// Ground height, or water surface for interior water vertices; shore vertices hold water level.
    pub vh: Vec<i32>,
    /// Water depth below `vh`, zero on land and on the shore.
    pub vdepth: Vec<i32>,
    pub triangles: usize,
    /// Three vertex indices per triangle, counter-clockwise. Edge `e` runs `tv[3*t+e] -> tv[3*t+(e+1)%3]`.
    pub tv: Vec<i32>,
    /// Neighbour triangle across each edge, or `-1` on the valley boundary.
    pub tn: Vec<i32>,
    /// `1` where an edge separates ground from water.
    pub shore: Vec<u8>,
    pub area: Vec<u8>,
    /// Index into `water.bodies`, or `-1` for ground.
    pub body: Vec<i32>,
    pub ground: Vec<u8>,
    /// Centroids rounded down.
    pub cx: Vec<i32>,
    pub cy: Vec<i32>,
    /// Twice each triangle's area in square centimetres (exact integer).
    pub area2: Vec<i128>,
    pub chunk_cm: Cm,
    pub chunk_cells: usize,
    pub chunk: Vec<i32>,
    pub chunk_start: Vec<i32>,
    pub chunk_triangles: Vec<i32>,
    pub bucket_cm: Cm,
    pub buckets: usize,
    pub bucket_start: Vec<i32>,
    pub bucket_triangles: Vec<i32>,
    /// Walkable region ID per ground triangle (lowest triangle ID), or `-1` for water.
    pub region: Vec<i32>,
    pub region_area2: BTreeMap<i32, i128>,
    pub main_region: i32,
    /// Simplified shore constraint edges as vertex pairs.
    pub shore_edges: Vec<i32>,
    pub constraint_failures: usize,
}

impl GroundMesh {
    pub fn empty() -> Self {
        Self {
            size_cm: Cm(0),
            vertices: 0,
            vx: Vec::new(),
            vy: Vec::new(),
            vh: Vec::new(),
            vdepth: Vec::new(),
            triangles: 0,
            tv: Vec::new(),
            tn: Vec::new(),
            shore: Vec::new(),
            area: Vec::new(),
            body: Vec::new(),
            ground: Vec::new(),
            cx: Vec::new(),
            cy: Vec::new(),
            area2: Vec::new(),
            chunk_cm: Cm(0),
            chunk_cells: 0,
            chunk: Vec::new(),
            chunk_start: Vec::new(),
            chunk_triangles: Vec::new(),
            bucket_cm: Cm(0),
            buckets: 0,
            bucket_start: Vec::new(),
            bucket_triangles: Vec::new(),
            region: Vec::new(),
            region_area2: BTreeMap::new(),
            main_region: -1,
            shore_edges: Vec::new(),
            constraint_failures: 0,
        }
    }
}

#[inline]
fn orient2d(ax: i32, ay: i32, bx: i32, by: i32, cx: i32, cy: i32) -> i128 {
    cross_xy(ax, ay, bx, by, cx, cy)
}

/// Exact `i128` incircle predicate: positive if `d` lies strictly inside circumcircle of CCW `(a, b, c)`.
#[inline]
fn incircle(a: (i32, i32), b: (i32, i32), c: (i32, i32), d: (i32, i32)) -> i128 {
    let adx = i128::from(a.0 - d.0);
    let ady = i128::from(a.1 - d.1);
    let bdx = i128::from(b.0 - d.0);
    let bdy = i128::from(b.1 - d.1);
    let cdx = i128::from(c.0 - d.0);
    let cdy = i128::from(c.1 - d.1);
    let abdet = adx * bdy - bdx * ady;
    let bcdet = bdx * cdy - cdx * bdy;
    let cadet = cdx * ady - adx * cdy;
    let alift = adx * adx + ady * ady;
    let blift = bdx * bdx + bdy * bdy;
    let clift = cdx * cdx + cdy * cdy;
    alift * bcdet + blift * cadet + clift * abdet
}

#[inline]
fn between(a: i32, b: i32, v: i32) -> bool {
    a.min(b) <= v && v <= a.max(b)
}

#[inline]
fn on_segment(ax: i32, ay: i32, bx: i32, by: i32, x: i32, y: i32) -> bool {
    orient2d(ax, ay, bx, by, x, y) == 0 && between(ax, bx, x) && between(ay, by, y)
}

#[inline]
fn on_open_segment(ax: i32, ay: i32, bx: i32, by: i32, x: i32, y: i32) -> bool {
    !(x == ax && y == ay) && !(x == bx && y == by) && on_segment(ax, ay, bx, by, x, y)
}

fn segment_distance_ratio(px: i32, py: i32, ax: i32, ay: i32, bx: i32, by: i32) -> (u128, u128) {
    let dx = i128::from(bx - ax);
    let dy = i128::from(by - ay);
    let len_sq = dx * dx + dy * dy;
    let apx = i128::from(px - ax);
    let apy = i128::from(py - ay);
    let proj = apx * dx + apy * dy;
    if len_sq == 0 || proj <= 0 {
        return ((apx * apx + apy * apy) as u128, 1);
    }
    if proj >= len_sq {
        let bpx = i128::from(px - bx);
        let bpy = i128::from(py - by);
        return ((bpx * bpx + bpy * bpy) as u128, 1);
    }
    let cr = orient2d(ax, ay, bx, by, px, py).unsigned_abs();
    (cr * cr, len_sq as u128)
}

#[inline]
fn cmp_ratio(n1: u128, d1: u128, n2: u128, d2: u128) -> Ordering {
    let q1 = n1 / d1;
    let q2 = n2 / d2;
    q1.cmp(&q2).then_with(|| {
        let r1 = n1 % d1;
        let r2 = n2 % d2;
        (r1 * d2).cmp(&(r2 * d1))
    })
}

/// Exact integer conflict check: true if two edges cross, touch, or overlap other than at one shared end.
fn edges_conflict(a: [i32; 4], b: [i32; 4]) -> bool {
    let [ax, ay, bx, by] = a;
    let [cx, cy, dx, dy] = b;
    let same_a = (ax == cx && ay == cy) || (ax == dx && ay == dy);
    let same_b = (bx == cx && by == cy) || (bx == dx && by == dy);
    if same_a && same_b {
        return false;
    }
    if same_a || same_b {
        let (ox, oy) = if same_a { (bx, by) } else { (ax, ay) };
        let (qx, qy) = if (same_a && ax == cx && ay == cy) || (!same_a && bx == cx && by == cy) {
            (dx, dy)
        } else {
            (cx, cy)
        };
        return on_segment(ax, ay, bx, by, qx, qy) || on_segment(cx, cy, dx, dy, ox, oy);
    }
    if ax.max(bx) < cx.min(dx)
        || cx.max(dx) < ax.min(bx)
        || ay.max(by) < cy.min(dy)
        || cy.max(dy) < ay.min(by)
    {
        return false;
    }
    let d1 = orient2d(ax, ay, bx, by, cx, cy);
    let d2 = orient2d(ax, ay, bx, by, dx, dy);
    let d3 = orient2d(cx, cy, dx, dy, ax, ay);
    let d4 = orient2d(cx, cy, dx, dy, bx, by);
    if d1 == 0 && between(ax, bx, cx) && between(ay, by, cy) {
        return true;
    }
    if d2 == 0 && between(ax, bx, dx) && between(ay, by, dy) {
        return true;
    }
    if d3 == 0 && between(cx, dx, ax) && between(cy, dy, ay) {
        return true;
    }
    if d4 == 0 && between(cx, dx, bx) && between(cy, dy, by) {
        return true;
    }
    d1.signum() * d2.signum() < 0 && d3.signum() * d4.signum() < 0
}

#[derive(Debug, Clone, Copy)]
struct ShorePoint {
    x: i32,
    y: i32,
    level: i32,
}

struct Chain {
    keys: Vec<u64>,
    edges: Vec<usize>,
    looped: bool,
}

fn chain_shores(
    shore: &BankGeometry,
    size_cm: i32,
) -> (BTreeMap<u64, ShorePoint>, Vec<Chain>, Vec<i32>) {
    let stride = u64::try_from(size_cm + 1).expect("positive valley size");
    let key = |x: i32, y: i32| {
        u64::try_from(y).expect("y >= 0") * stride + u64::try_from(x).expect("x >= 0")
    };
    let mut points: BTreeMap<u64, ShorePoint> = BTreeMap::new();
    let mut links: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    let mut pairs: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut edges: Vec<(u64, u64)> = Vec::new();
    let mut bodies: Vec<i32> = Vec::new();

    for segment in shore.segments.values() {
        let ka = key(segment.a.x, segment.a.y);
        let kb = key(segment.b.x, segment.b.y);
        if ka == kb {
            continue;
        }
        let pair = if ka < kb { (ka, kb) } else { (kb, ka) };
        if !pairs.insert(pair) {
            continue;
        }
        for p in [&segment.a, &segment.b] {
            let k = key(p.x, p.y);
            points.entry(k).or_insert(ShorePoint {
                x: p.x,
                y: p.y,
                level: p.level,
            });
        }
        let id = edges.len();
        edges.push((ka, kb));
        bodies.push(segment.body);
        links.entry(ka).or_default().push(id);
        links.entry(kb).or_default().push(id);
    }

    let mut used = vec![false; edges.len()];
    let mut chains = Vec::new();
    let walk = |start: u64, mut edge: usize, used: &mut [bool]| -> (Vec<u64>, Vec<usize>) {
        let mut keys = vec![start];
        let mut path = Vec::new();
        let mut at = start;
        while !used[edge] {
            used[edge] = true;
            path.push(edge);
            let (a, b) = edges[edge];
            at = if a == at { b } else { a };
            keys.push(at);
            let next = &links[&at];
            if next.len() != 2 {
                break;
            }
            edge = if next[0] == edge { next[1] } else { next[0] };
        }
        (keys, path)
    };

    for (&k, list) in &links {
        if list.len() != 2 {
            for &edge in list {
                if !used[edge] {
                    let (keys, path) = walk(k, edge, &mut used);
                    chains.push(Chain {
                        keys,
                        edges: path,
                        looped: false,
                    });
                }
            }
        }
    }
    for edge in 0..edges.len() {
        if used[edge] {
            continue;
        }
        let (loop_keys, path) = walk(edges[edge].0, edge, &mut used);
        let mut lowest = 0usize;
        for i in 1..(loop_keys.len() - 1) {
            if loop_keys[i] < loop_keys[lowest] {
                lowest = i;
            }
        }
        let mut keys = Vec::with_capacity(loop_keys.len());
        keys.extend_from_slice(&loop_keys[lowest..(loop_keys.len() - 1)]);
        keys.extend_from_slice(&loop_keys[..lowest]);
        keys.push(loop_keys[lowest]);
        let mut rotated_edges = Vec::with_capacity(path.len());
        rotated_edges.extend_from_slice(&path[lowest..]);
        rotated_edges.extend_from_slice(&path[..lowest]);
        chains.push(Chain {
            keys,
            edges: rotated_edges,
            looped: true,
        });
    }

    (points, chains, bodies)
}

type SimplifiedShores = (Vec<(usize, usize, usize)>, Vec<[i32; 4]>);

fn simplify_shores(
    points: &BTreeMap<u64, ShorePoint>,
    chains: &[Chain],
    tolerance_cm: i32,
) -> SimplifiedShores {
    let tol_sq = (i128::from(tolerance_cm) * i128::from(tolerance_cm)) as u128;
    let mut keep: Vec<Vec<bool>> = chains.iter().map(|c| vec![false; c.keys.len()]).collect();
    let at = |c: usize, i: usize| points[&chains[c].keys[i]];

    let farthest = |c: usize, i: usize, j: usize| -> (Option<usize>, (u128, u128)) {
        let a = at(c, i);
        let b = at(c, j);
        let mut best: Option<usize> = None;
        let mut best_ratio = (0u128, 1u128);
        for k in (i + 1)..j {
            let p = at(c, k);
            let ratio = segment_distance_ratio(p.x, p.y, a.x, a.y, b.x, b.y);
            if best.is_none()
                || cmp_ratio(ratio.0, ratio.1, best_ratio.0, best_ratio.1) == Ordering::Greater
            {
                best_ratio = ratio;
                best = Some(k);
            }
        }
        (best, best_ratio)
    };

    let dp = |c: usize, i: usize, j: usize, keep: &mut [Vec<bool>]| {
        let mut stack = vec![(i, j)];
        while let Some((s, e)) = stack.pop() {
            let (Some(best), (num, den)) = farthest(c, s, e) else {
                continue;
            };
            if cmp_ratio(num, den, tol_sq, 1) != Ordering::Greater {
                continue;
            }
            keep[c][best] = true;
            stack.push((s, best));
            stack.push((best, e));
        }
    };

    for (c, chain) in chains.iter().enumerate() {
        let n = chain.keys.len();
        keep[c][0] = true;
        keep[c][n - 1] = true;
        if chain.looped {
            let a = at(c, 0);
            let mut far = 1usize;
            let mut far_sq = 0i128;
            for k in 1..(n - 1) {
                let p = at(c, k);
                let dx = i128::from(p.x - a.x);
                let dy = i128::from(p.y - a.y);
                let d = dx * dx + dy * dy;
                if d > far_sq {
                    far_sq = d;
                    far = k;
                }
            }
            keep[c][far] = true;
            dp(c, 0, far, &mut keep);
            dp(c, far, n - 1, &mut keep);
            let kept_count = keep[c][..(n - 1)].iter().filter(|&&v| v).count();
            if kept_count < 3 {
                let side = farthest(c, 0, far).0.or_else(|| farthest(c, far, n - 1).0);
                if let Some(mid) = side {
                    keep[c][mid] = true;
                }
            }
        } else {
            dp(c, 0, n - 1, &mut keep);
        }
    }

    for _round in 0..64 {
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        for (c, chain) in chains.iter().enumerate() {
            let mut prev = 0usize;
            for (k, &is_kept) in keep[c].iter().enumerate().take(chain.keys.len()).skip(1) {
                if is_kept {
                    spans.push((c, prev, k));
                    prev = k;
                }
            }
        }
        let coords: Vec<[i32; 4]> = spans
            .iter()
            .map(|&(c, i, j)| {
                let a = at(c, i);
                let b = at(c, j);
                [a.x, a.y, b.x, b.y]
            })
            .collect();
        let mut grid: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        for (s, &[ax, ay, bx, by]) in coords.iter().enumerate() {
            let y0 = ay.min(by).div_euclid(BUCKET_CM);
            let y1 = ay.max(by).div_euclid(BUCKET_CM);
            let x0 = ax.min(bx).div_euclid(BUCKET_CM);
            let x1 = ax.max(bx).div_euclid(BUCKET_CM);
            for gy in y0..=y1 {
                for gx in x0..=x1 {
                    grid.entry((gx, gy)).or_default().push(s);
                }
            }
        }
        let mut bad = vec![false; spans.len()];
        for list in grid.values() {
            for i in 0..list.len() {
                for j in (i + 1)..list.len() {
                    let a = list[i];
                    let b = list[j];
                    if (bad[a] && bad[b]) || !edges_conflict(coords[a], coords[b]) {
                        continue;
                    }
                    bad[a] = true;
                    bad[b] = true;
                }
            }
        }
        let mut split = 0usize;
        for (s, &is_bad) in bad.iter().enumerate() {
            if !is_bad {
                continue;
            }
            let (c, i, j) = spans[s];
            if let Some(best) = farthest(c, i, j).0 {
                keep[c][best] = true;
                split += 1;
            }
        }
        if split == 0 {
            return (spans, coords);
        }
    }
    panic!("shoreline simplification did not settle");
}

fn relief_points(terrain: &Terrain, settings: &MeshSettings) -> Vec<bool> {
    let cells = terrain.cells;
    let points = cells + 1;
    let step = (settings.mesh_max_edge_cm.0 / terrain.cell_cm.0) as usize;
    let tol = i128::from(settings.mesh_height_tolerance_cm.0);
    let mut marked = vec![false; points * points];

    let wet_point = |i: usize, j: usize| -> bool {
        let checks = [
            (i as isize - 1, j as isize - 1),
            (i as isize, j as isize - 1),
            (i as isize - 1, j as isize),
            (i as isize, j as isize),
        ];
        for (ci, cj) in checks {
            if ci >= 0
                && cj >= 0
                && (ci as usize) < cells
                && (cj as usize) < cells
                && terrain.water.body[(cj as usize) * cells + (ci as usize)] < 0
            {
                return false;
            }
        }
        true
    };

    struct SubdivideCtx<'a, F> {
        points: usize,
        height: &'a [i32],
        tol: i128,
        wet_point: &'a F,
    }

    fn subdivide<F: Fn(usize, usize) -> bool>(
        ctx: &SubdivideCtx<'_, F>,
        i0: usize,
        j0: usize,
        k: usize,
        marked: &mut [bool],
    ) {
        let points = ctx.points;
        let height = ctx.height;
        let h = |i: usize, j: usize| i128::from(height[j * points + i]);
        let a = h(i0, j0);
        let b = h(i0 + k, j0);
        let c = h(i0, j0 + k);
        let d = h(i0 + k, j0 + k);
        let ki = k as i128;
        let tol_k = ctx.tol * ki;
        let mut split = false;
        if k > 1 {
            'scan: for j in 0..=k {
                let ji = j as i128;
                for i in 0..=k {
                    if (ctx.wet_point)(i0 + i, j0 + j) {
                        continue;
                    }
                    let ii = i as i128;
                    let main_num = if i >= j {
                        a * ki + (b - a) * ii + (d - b) * ji
                    } else {
                        a * ki + (c - a) * ji + (d - c) * ii
                    };
                    let anti_num = if i + j <= k {
                        a * ki + (b - a) * ii + (c - a) * ji
                    } else {
                        d * ki + (c - d) * (ki - ii) + (b - d) * (ki - ji)
                    };
                    let actual_k = h(i0 + i, j0 + j) * ki;
                    if (main_num - actual_k).abs() > tol_k || (anti_num - actual_k).abs() > tol_k {
                        split = true;
                        break 'scan;
                    }
                }
            }
        }
        if !split {
            marked[j0 * points + i0] = true;
            marked[j0 * points + i0 + k] = true;
            marked[(j0 + k) * points + i0] = true;
            marked[(j0 + k) * points + i0 + k] = true;
            return;
        }
        let half = k / 2;
        subdivide(ctx, i0, j0, half, marked);
        subdivide(ctx, i0 + half, j0, half, marked);
        subdivide(ctx, i0, j0 + half, half, marked);
        subdivide(ctx, i0 + half, j0 + half, half, marked);
    }

    let ctx = SubdivideCtx {
        points,
        height: &terrain.height,
        tol,
        wet_point: &wet_point,
    };
    let mut j = 0usize;
    while j < cells {
        let mut i = 0usize;
        while i < cells {
            subdivide(&ctx, i, j, step, &mut marked);
            i += step;
        }
        j += step;
    }
    marked
}

#[inline]
fn morton_key(x: i32, y: i32) -> u64 {
    let ux = u64::from(x.max(0) as u32);
    let uy = u64::from(y.max(0) as u32);
    let mut code = 0u64;
    for bit in 0..22 {
        code |= ((ux >> bit) & 1) << (2 * bit);
        code |= ((uy >> bit) & 1) << (2 * bit + 1);
    }
    code
}

/// Pure-integer Constrained Delaunay Triangulation over `[0, size_cm]^2`.
/// Bootstraps directly from the 4 bounding corners so no super-triangle is needed.
struct Cdt {
    vx: Vec<i32>,
    vy: Vec<i32>,
    tv: Vec<usize>,
    tn: Vec<i32>,
    constrained: Vec<bool>,
    vert_tri: Vec<usize>,
    last_tri: usize,
}

impl Cdt {
    fn new(vx: Vec<i32>, vy: Vec<i32>, corners: [usize; 4]) -> Self {
        let [bl, br, tr, tl] = corners;
        let n = vx.len();
        let tv = vec![bl, br, tr, bl, tr, tl];
        let tn = vec![-1, -1, 1, 0, -1, -1];
        let constrained = vec![false; 6];
        let mut vert_tri = vec![0usize; n];
        vert_tri[bl] = 0;
        vert_tri[br] = 0;
        vert_tri[tr] = 0;
        vert_tri[tl] = 1;
        Self {
            vx,
            vy,
            tv,
            tn,
            constrained,
            vert_tri,
            last_tri: 0,
        }
    }

    #[inline]
    fn tri_count(&self) -> usize {
        self.tv.len() / 3
    }

    fn set_adj(&mut self, t: usize, e: usize, opp: i32) {
        self.tn[3 * t + e] = opp;
        if opp >= 0 {
            let ou = opp as usize;
            let a = self.tv[3 * t + e];
            let b = self.tv[3 * t + (e + 1) % 3];
            for f in 0..3 {
                if self.tv[3 * ou + f] == b && self.tv[3 * ou + (f + 1) % 3] == a {
                    self.tn[3 * ou + f] = t as i32;
                    break;
                }
            }
        }
    }

    fn opposite_edge(&self, t: usize, opp: usize) -> usize {
        for e in 0..3 {
            if self.tn[3 * t + e] == opp as i32 {
                return e;
            }
        }
        panic!("missing reciprocal adjacency");
    }

    fn push_tri(&mut self, a: usize, b: usize, c: usize) -> usize {
        let id = self.tri_count();
        self.tv.extend_from_slice(&[a, b, c]);
        self.tn.extend_from_slice(&[-1, -1, -1]);
        self.constrained.extend_from_slice(&[false, false, false]);
        self.vert_tri[a] = id;
        self.vert_tri[b] = id;
        self.vert_tri[c] = id;
        id
    }

    fn locate(&mut self, px: i32, py: i32) -> (usize, Option<usize>) {
        let mut t = self.last_tri;
        let max_steps = self.tri_count() + 16;
        for _ in 0..max_steps {
            let a = self.tv[3 * t];
            let b = self.tv[3 * t + 1];
            let c = self.tv[3 * t + 2];
            let s0 = orient2d(self.vx[a], self.vy[a], self.vx[b], self.vy[b], px, py);
            let s1 = orient2d(self.vx[b], self.vy[b], self.vx[c], self.vy[c], px, py);
            let s2 = orient2d(self.vx[c], self.vy[c], self.vx[a], self.vy[a], px, py);
            if s0 >= 0 && s1 >= 0 && s2 >= 0 {
                self.last_tri = t;
                let on_edge = if s0 == 0 {
                    Some(0)
                } else if s1 == 0 {
                    Some(1)
                } else if s2 == 0 {
                    Some(2)
                } else {
                    None
                };
                return (t, on_edge);
            }
            let next = if s0 < 0 && self.tn[3 * t] >= 0 {
                self.tn[3 * t] as usize
            } else if s1 < 0 && self.tn[3 * t + 1] >= 0 {
                self.tn[3 * t + 1] as usize
            } else if s2 < 0 && self.tn[3 * t + 2] >= 0 {
                self.tn[3 * t + 2] as usize
            } else {
                break;
            };
            t = next;
        }
        // Linear fallback if walk ever encounters a boundary or cycle.
        for tri in 0..self.tri_count() {
            let a = self.tv[3 * tri];
            let b = self.tv[3 * tri + 1];
            let c = self.tv[3 * tri + 2];
            let s0 = orient2d(self.vx[a], self.vy[a], self.vx[b], self.vy[b], px, py);
            let s1 = orient2d(self.vx[b], self.vy[b], self.vx[c], self.vy[c], px, py);
            let s2 = orient2d(self.vx[c], self.vy[c], self.vx[a], self.vy[a], px, py);
            if s0 >= 0 && s1 >= 0 && s2 >= 0 {
                self.last_tri = tri;
                let on_edge = if s0 == 0 {
                    Some(0)
                } else if s1 == 0 {
                    Some(1)
                } else if s2 == 0 {
                    Some(2)
                } else {
                    None
                };
                return (tri, on_edge);
            }
        }
        panic!("point ({px}, {py}) outside bounding square");
    }

    /// Flips shared edge `(t, e)` to the opposite diagonal; returns new diagonal `(c, d)`.
    fn flip_edge(&mut self, t: usize, e: usize) -> (usize, usize) {
        let opp = self.tn[3 * t + e];
        debug_assert!(opp >= 0);
        let ou = opp as usize;
        let oe = self.opposite_edge(ou, t);

        let a = self.tv[3 * t + e];
        let b = self.tv[3 * t + (e + 1) % 3];
        let c = self.tv[3 * t + (e + 2) % 3];
        let d = self.tv[3 * ou + (oe + 2) % 3];

        let n_db = self.tn[3 * ou + (oe + 2) % 3];
        let c_db = self.constrained[3 * ou + (oe + 2) % 3];
        let n_bc = self.tn[3 * t + (e + 1) % 3];
        let c_bc = self.constrained[3 * t + (e + 1) % 3];
        let n_ca = self.tn[3 * t + (e + 2) % 3];
        let c_ca = self.constrained[3 * t + (e + 2) % 3];
        let n_ad = self.tn[3 * ou + (oe + 1) % 3];
        let c_ad = self.constrained[3 * ou + (oe + 1) % 3];

        self.tv[3 * t] = d;
        self.tv[3 * t + 1] = b;
        self.tv[3 * t + 2] = c;
        self.constrained[3 * t] = c_db;
        self.constrained[3 * t + 1] = c_bc;
        self.constrained[3 * t + 2] = false;

        self.tv[3 * ou] = c;
        self.tv[3 * ou + 1] = a;
        self.tv[3 * ou + 2] = d;
        self.constrained[3 * ou] = c_ca;
        self.constrained[3 * ou + 1] = c_ad;
        self.constrained[3 * ou + 2] = false;

        self.set_adj(t, 0, n_db);
        self.set_adj(t, 1, n_bc);
        self.set_adj(t, 2, ou as i32);
        self.set_adj(ou, 0, n_ca);
        self.set_adj(ou, 1, n_ad);
        self.set_adj(ou, 2, t as i32);

        self.vert_tri[a] = ou;
        self.vert_tri[b] = t;
        self.vert_tri[c] = t;
        self.vert_tri[d] = ou;
        (c, d)
    }

    fn legalize(&mut self, stack: &mut Vec<(usize, usize)>) {
        while let Some((t, e)) = stack.pop() {
            let opp = self.tn[3 * t + e];
            if opp < 0 || self.constrained[3 * t + e] {
                continue;
            }
            let ou = opp as usize;
            let oe = self.opposite_edge(ou, t);
            let a = self.tv[3 * t + e];
            let b = self.tv[3 * t + (e + 1) % 3];
            let c = self.tv[3 * t + (e + 2) % 3];
            let d = self.tv[3 * ou + (oe + 2) % 3];
            if orient2d(
                self.vx[d], self.vy[d], self.vx[b], self.vy[b], self.vx[c], self.vy[c],
            ) <= 0
                || orient2d(
                    self.vx[c], self.vy[c], self.vx[a], self.vy[a], self.vx[d], self.vy[d],
                ) <= 0
            {
                continue;
            }
            if incircle(
                (self.vx[a], self.vy[a]),
                (self.vx[b], self.vy[b]),
                (self.vx[c], self.vy[c]),
                (self.vx[d], self.vy[d]),
            ) > 0
            {
                let _ = self.flip_edge(t, e);
                stack.push((t, 0));
                stack.push((t, 1));
                stack.push((ou, 0));
                stack.push((ou, 1));
            }
        }
    }

    fn insert_point(&mut self, p: usize, stack: &mut Vec<(usize, usize)>) {
        let px = self.vx[p];
        let py = self.vy[p];
        let (t, on_edge) = self.locate(px, py);
        stack.clear();

        match on_edge {
            None => {
                let a = self.tv[3 * t];
                let b = self.tv[3 * t + 1];
                let c = self.tv[3 * t + 2];
                let n0 = self.tn[3 * t];
                let n1 = self.tn[3 * t + 1];
                let n2 = self.tn[3 * t + 2];

                let t1 = self.push_tri(b, c, p);
                let t2 = self.push_tri(c, a, p);

                self.tv[3 * t] = a;
                self.tv[3 * t + 1] = b;
                self.tv[3 * t + 2] = p;
                self.vert_tri[a] = t;
                self.vert_tri[b] = t;
                self.vert_tri[c] = t1;
                self.vert_tri[p] = t;

                self.set_adj(t, 0, n0);
                self.set_adj(t, 1, t1 as i32);
                self.set_adj(t, 2, t2 as i32);
                self.set_adj(t1, 0, n1);
                self.set_adj(t1, 1, t2 as i32);
                self.set_adj(t1, 2, t as i32);
                self.set_adj(t2, 0, n2);
                self.set_adj(t2, 1, t as i32);
                self.set_adj(t2, 2, t1 as i32);

                stack.push((t, 0));
                stack.push((t1, 0));
                stack.push((t2, 0));
            }
            Some(e) => {
                let opp = self.tn[3 * t + e];
                let u = self.tv[3 * t + e];
                let v = self.tv[3 * t + (e + 1) % 3];
                let w = self.tv[3 * t + (e + 2) % 3];
                let n_vw = self.tn[3 * t + (e + 1) % 3];
                let n_wu = self.tn[3 * t + (e + 2) % 3];

                if opp < 0 {
                    let t1 = self.push_tri(p, v, w);
                    self.tv[3 * t] = u;
                    self.tv[3 * t + 1] = p;
                    self.tv[3 * t + 2] = w;
                    self.vert_tri[u] = t;
                    self.vert_tri[v] = t1;
                    self.vert_tri[w] = t;
                    self.vert_tri[p] = t;

                    self.set_adj(t, 0, -1);
                    self.set_adj(t, 1, t1 as i32);
                    self.set_adj(t, 2, n_wu);
                    self.set_adj(t1, 0, -1);
                    self.set_adj(t1, 1, n_vw);
                    self.set_adj(t1, 2, t as i32);

                    stack.push((t, 2));
                    stack.push((t1, 1));
                } else {
                    let ou = opp as usize;
                    let oe = self.opposite_edge(ou, t);
                    let z = self.tv[3 * ou + (oe + 2) % 3];
                    let n_uz = self.tn[3 * ou + (oe + 1) % 3];
                    let n_zv = self.tn[3 * ou + (oe + 2) % 3];

                    let t1 = self.push_tri(p, v, w);
                    let o1 = self.push_tri(p, u, z);

                    self.tv[3 * t] = u;
                    self.tv[3 * t + 1] = p;
                    self.tv[3 * t + 2] = w;
                    self.tv[3 * ou] = v;
                    self.tv[3 * ou + 1] = p;
                    self.tv[3 * ou + 2] = z;

                    self.vert_tri[u] = t;
                    self.vert_tri[v] = ou;
                    self.vert_tri[w] = t;
                    self.vert_tri[z] = ou;
                    self.vert_tri[p] = t;

                    self.set_adj(t, 0, o1 as i32);
                    self.set_adj(t, 1, t1 as i32);
                    self.set_adj(t, 2, n_wu);
                    self.set_adj(t1, 0, ou as i32);
                    self.set_adj(t1, 1, n_vw);
                    self.set_adj(t1, 2, t as i32);
                    self.set_adj(ou, 0, t1 as i32);
                    self.set_adj(ou, 1, o1 as i32);
                    self.set_adj(ou, 2, n_zv);
                    self.set_adj(o1, 0, t as i32);
                    self.set_adj(o1, 1, n_uz);
                    self.set_adj(o1, 2, ou as i32);

                    stack.push((t, 2));
                    stack.push((t1, 1));
                    stack.push((ou, 2));
                    stack.push((o1, 1));
                }
            }
        }
        self.legalize(stack);
    }

    /// Visits triangles incident to vertex `u`, stopping early when `visit` returns `Some`.
    fn find_in_fan<R>(
        &self,
        u: usize,
        mut visit: impl FnMut(usize, usize) -> Option<R>,
    ) -> Option<R> {
        let start = self.vert_tri[u];
        let mut curr = start;
        let mut seen = 0usize;
        // Walk CCW around u (stepping across edge going into u).
        loop {
            let pos = (0..3)
                .find(|&e| self.tv[3 * curr + e] == u)
                .expect("vert_tri must contain vertex");
            if let Some(res) = visit(curr, pos) {
                return Some(res);
            }
            let prev_edge = (pos + 2) % 3;
            let next = self.tn[3 * curr + prev_edge];
            seen += 1;
            if next < 0 || next as usize == start || seen > self.tri_count() {
                break;
            }
            curr = next as usize;
        }
        // If we hit a boundary on the CCW sweep, also sweep CW from start.
        let mut curr = start;
        let mut seen = 0usize;
        loop {
            let pos = (0..3)
                .find(|&e| self.tv[3 * curr + e] == u)
                .expect("vert_tri must contain vertex");
            let next = self.tn[3 * curr + pos];
            seen += 1;
            if next < 0 || next as usize == start || seen > self.tri_count() {
                break;
            }
            curr = next as usize;
            let npos = (0..3)
                .find(|&e| self.tv[3 * curr + e] == u)
                .expect("neighbor must contain vertex");
            if let Some(res) = visit(curr, npos) {
                return Some(res);
            }
        }
        None
    }

    fn find_edge(&self, a: usize, b: usize) -> Option<(usize, usize)> {
        self.find_in_fan(a, |t, pos| {
            if self.tv[3 * t + (pos + 1) % 3] == b {
                Some((t, pos))
            } else {
                None
            }
        })
    }

    fn mark_constrained(&mut self, u: usize, v: usize) {
        if let Some((t, e)) = self.find_edge(u, v) {
            self.constrained[3 * t + e] = true;
            let opp = self.tn[3 * t + e];
            if opp >= 0 {
                let ou = opp as usize;
                let oe = self.opposite_edge(ou, t);
                self.constrained[3 * ou + oe] = true;
            }
        } else if let Some((t, e)) = self.find_edge(v, u) {
            self.constrained[3 * t + e] = true;
            let opp = self.tn[3 * t + e];
            if opp >= 0 {
                let ou = opp as usize;
                let oe = self.opposite_edge(ou, t);
                self.constrained[3 * ou + oe] = true;
            }
        }
    }

    fn strictly_crosses(&self, u: usize, v: usize, a: usize, b: usize) -> bool {
        if a == u || a == v || b == u || b == v {
            return false;
        }
        let d1 = orient2d(
            self.vx[u], self.vy[u], self.vx[v], self.vy[v], self.vx[a], self.vy[a],
        );
        let d2 = orient2d(
            self.vx[u], self.vy[u], self.vx[v], self.vy[v], self.vx[b], self.vy[b],
        );
        let d3 = orient2d(
            self.vx[a], self.vy[a], self.vx[b], self.vy[b], self.vx[u], self.vy[u],
        );
        let d4 = orient2d(
            self.vx[a], self.vy[a], self.vx[b], self.vy[b], self.vx[v], self.vy[v],
        );
        d1.signum() * d2.signum() < 0 && d3.signum() * d4.signum() < 0
    }

    /// Enforces segment `(u, v)` using Sloan edge flipping followed by Delaunay restoration.
    fn constrain_one(&mut self, u: usize, v: usize) -> bool {
        if u == v {
            return true;
        }
        let mut work = vec![(u, v)];
        let mut new_edges: Vec<(usize, usize)> = Vec::new();
        let mut ok = true;

        while let Some((su, sv)) = work.pop() {
            if su == sv {
                continue;
            }
            if self.find_edge(su, sv).is_some() || self.find_edge(sv, su).is_some() {
                self.mark_constrained(su, sv);
                continue;
            }

            // Locate starting triangle in fan around su facing sv.
            enum StartStep {
                Collinear(usize),
                Crossing {
                    tri: usize,
                    edge: usize,
                    a: usize,
                    b: usize,
                },
            }
            let start = self.find_in_fan(su, |t, pos| {
                let a = self.tv[3 * t + (pos + 1) % 3];
                let b = self.tv[3 * t + (pos + 2) % 3];
                let oa = orient2d(
                    self.vx[su],
                    self.vy[su],
                    self.vx[sv],
                    self.vy[sv],
                    self.vx[a],
                    self.vy[a],
                );
                let ob = orient2d(
                    self.vx[su],
                    self.vy[su],
                    self.vx[sv],
                    self.vy[sv],
                    self.vx[b],
                    self.vy[b],
                );
                if oa == 0
                    && on_open_segment(
                        self.vx[su],
                        self.vy[su],
                        self.vx[sv],
                        self.vy[sv],
                        self.vx[a],
                        self.vy[a],
                    )
                {
                    return Some(StartStep::Collinear(a));
                }
                if ob == 0
                    && on_open_segment(
                        self.vx[su],
                        self.vy[su],
                        self.vx[sv],
                        self.vy[sv],
                        self.vx[b],
                        self.vy[b],
                    )
                {
                    return Some(StartStep::Collinear(b));
                }
                if oa < 0 && ob > 0 {
                    return Some(StartStep::Crossing {
                        tri: t,
                        edge: (pos + 1) % 3,
                        a,
                        b,
                    });
                }
                None
            });

            let Some(step) = start else {
                ok = false;
                continue;
            };
            let (mut curr_tri, mut curr_edge, first_a, first_b) = match step {
                StartStep::Collinear(mid) => {
                    work.push((mid, sv));
                    work.push((su, mid));
                    continue;
                }
                StartStep::Crossing { tri, edge, a, b } => (tri, edge, a, b),
            };

            let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
            if self.constrained[3 * curr_tri + curr_edge] {
                ok = false;
                continue;
            }
            queue.push_back((first_a, first_b));
            let mut cur_a = first_a;
            let mut cur_b = first_b;
            let mut split_mid: Option<usize> = None;
            let mut blocked = false;

            for _ in 0..=self.tri_count() {
                let opp = self.tn[3 * curr_tri + curr_edge];
                if opp < 0 {
                    blocked = true;
                    break;
                }
                let ou = opp as usize;
                let oe = self.opposite_edge(ou, curr_tri);
                let c = self.tv[3 * ou + (oe + 2) % 3];
                if c == sv {
                    break;
                }
                let oc = orient2d(
                    self.vx[su],
                    self.vy[su],
                    self.vx[sv],
                    self.vy[sv],
                    self.vx[c],
                    self.vy[c],
                );
                if oc == 0
                    && on_open_segment(
                        self.vx[su],
                        self.vy[su],
                        self.vx[sv],
                        self.vy[sv],
                        self.vx[c],
                        self.vy[c],
                    )
                {
                    split_mid = Some(c);
                    break;
                }
                // Edge entered ou as cur_b -> cur_a, opposite vertex c.
                let next_edge = if oc < 0 { (oe + 2) % 3 } else { (oe + 1) % 3 };
                if self.constrained[3 * ou + next_edge] {
                    blocked = true;
                    break;
                }
                if oc < 0 {
                    cur_a = c;
                } else {
                    cur_b = c;
                }
                queue.push_back((cur_a, cur_b));
                curr_tri = ou;
                curr_edge = next_edge;
            }

            if let Some(mid) = split_mid {
                work.push((mid, sv));
                work.push((su, mid));
                continue;
            }
            if blocked {
                ok = false;
                continue;
            }

            let cross_count = queue.len();
            let max_steps = cross_count * cross_count * 4 + 128;
            let mut steps = 0usize;
            while let Some((ea, eb)) = queue.pop_front() {
                steps += 1;
                if steps > max_steps {
                    ok = false;
                    break;
                }
                let found = self.find_edge(ea, eb).or_else(|| self.find_edge(eb, ea));
                let Some((t, e)) = found else {
                    continue;
                };
                if !self.strictly_crosses(su, sv, ea, eb) {
                    continue;
                }
                let opp = self.tn[3 * t + e];
                if opp < 0 || self.constrained[3 * t + e] {
                    ok = false;
                    break;
                }
                let ou = opp as usize;
                let oe = self.opposite_edge(ou, t);
                let a = self.tv[3 * t + e];
                let b = self.tv[3 * t + (e + 1) % 3];
                let c = self.tv[3 * t + (e + 2) % 3];
                let d = self.tv[3 * ou + (oe + 2) % 3];
                if orient2d(
                    self.vx[d], self.vy[d], self.vx[b], self.vy[b], self.vx[c], self.vy[c],
                ) <= 0
                    || orient2d(
                        self.vx[c], self.vy[c], self.vx[a], self.vy[a], self.vx[d], self.vy[d],
                    ) <= 0
                {
                    queue.push_back((ea, eb));
                    continue;
                }
                let (nc, nd) = self.flip_edge(t, e);
                if self.strictly_crosses(su, sv, nc, nd) {
                    queue.push_back((nc, nd));
                } else {
                    new_edges.push((nc.min(nd), nc.max(nd)));
                }
            }
            if self.find_edge(su, sv).is_some() || self.find_edge(sv, su).is_some() {
                self.mark_constrained(su, sv);
            } else {
                ok = false;
            }
        }

        // Restore Delaunay on newly flipped unconstrained edges.
        let mut seen: BTreeSet<(usize, usize)> = new_edges.iter().copied().collect();
        let mut restore: VecDeque<(usize, usize)> = new_edges.into_iter().collect();
        let mut swaps = 0usize;
        let max_swaps = self.tri_count() * 4 + 256;
        while let Some((ea, eb)) = restore.pop_front() {
            seen.remove(&(ea, eb));
            if swaps >= max_swaps {
                break;
            }
            let Some((t, e)) = self.find_edge(ea, eb).or_else(|| self.find_edge(eb, ea)) else {
                continue;
            };
            if self.constrained[3 * t + e] {
                continue;
            }
            let opp = self.tn[3 * t + e];
            if opp < 0 {
                continue;
            }
            let ou = opp as usize;
            let oe = self.opposite_edge(ou, t);
            let a = self.tv[3 * t + e];
            let b = self.tv[3 * t + (e + 1) % 3];
            let c = self.tv[3 * t + (e + 2) % 3];
            let d = self.tv[3 * ou + (oe + 2) % 3];
            if orient2d(
                self.vx[d], self.vy[d], self.vx[b], self.vy[b], self.vx[c], self.vy[c],
            ) <= 0
                || orient2d(
                    self.vx[c], self.vy[c], self.vx[a], self.vy[a], self.vx[d], self.vy[d],
                ) <= 0
            {
                continue;
            }
            if incircle(
                (self.vx[a], self.vy[a]),
                (self.vx[b], self.vy[b]),
                (self.vx[c], self.vy[c]),
                (self.vx[d], self.vy[d]),
            ) > 0
            {
                let _ = self.flip_edge(t, e);
                swaps += 1;
                for (p, q) in [(d, b), (b, c), (c, a), (a, d)] {
                    let key = (p.min(q), p.max(q));
                    if seen.insert(key) {
                        restore.push_back(key);
                    }
                }
            }
        }

        ok
    }

    fn is_constrained(&self, t: usize, e: usize) -> bool {
        self.constrained[3 * t + e]
    }
}

#[derive(Debug, Clone, Copy)]
struct KeptVertex {
    x: i32,
    y: i32,
    h: i32,
    depth: i32,
}

fn csr(
    lists: usize,
    count: usize,
    mut each: impl FnMut(usize, &mut dyn FnMut(usize)),
) -> (Vec<i32>, Vec<i32>) {
    let mut start = vec![0i32; lists + 1];
    for i in 0..count {
        each(i, &mut |list| start[list + 1] += 1);
    }
    for l in 0..lists {
        start[l + 1] += start[l];
    }
    let mut fill = start[..lists].to_vec();
    let mut items = vec![0i32; start[lists] as usize];
    for i in 0..count {
        each(i, &mut |list| {
            let slot = fill[list] as usize;
            items[slot] = i as i32;
            fill[list] += 1;
        });
    }
    (start, items)
}

/// Builds the complete constrained Delaunay ground mesh for a terrain and mesh settings.
pub fn build_mesh(terrain: &Terrain, settings: &MeshSettings) -> GroundMesh {
    let size_cm = settings.valley_size_cm.0;
    let stride = u64::try_from(size_cm + 1).expect("positive valley size");
    let vertex_key = |x: i32, y: i32| {
        u64::try_from(y).expect("y >= 0") * stride + u64::try_from(x).expect("x >= 0")
    };
    let water = &terrain.water;
    let shore = water.shore.as_ref();

    // 1. Shorelines.
    let mut kept: BTreeMap<u64, KeptVertex> = BTreeMap::new();
    let mut shore_spans: Vec<[i32; 4]> = Vec::new();
    let mut span_side: Vec<i8> = Vec::new();
    let mut span_body: Vec<i32> = Vec::new();

    if let Some(shore_geo) = shore {
        let (points, chains, bodies) = chain_shores(shore_geo, size_cm);
        let (spans, coords) = simplify_shores(&points, &chains, settings.shore_tolerance_cm.0);
        shore_spans = coords;
        let wet_at = |x: i32, y: i32| {
            bank_water_height(shore_geo, PointCm::new(Cm(x), Cm(y)), Some(&water.level)).is_some()
        };
        for &(c, i, j) in &spans {
            for &k in &[chains[c].keys[i], chains[c].keys[j]] {
                let p = points[&k];
                kept.insert(
                    k,
                    KeptVertex {
                        x: p.x,
                        y: p.y,
                        h: p.level,
                        depth: 0,
                    },
                );
            }
            let mut vote = 0i128;
            for k in i..j {
                let a = points[&chains[c].keys[k]];
                let b = points[&chains[c].keys[k + 1]];
                let dx = i128::from(b.x - a.x);
                let dy = i128::from(b.y - a.y);
                let len = ((dx * dx + dy * dy) as u128).isqrt() as i128;
                if len == 0 {
                    continue;
                }
                let mut nx = round_div_half_up(-2 * dy, len) as i32;
                let mut ny = round_div_half_up(2 * dx, len) as i32;
                if nx == 0 && ny == 0 {
                    nx = (-dy).signum() as i32;
                    ny = dx.signum() as i32;
                }
                let mx = (a.x + b.x) / 2;
                let my = (a.y + b.y) / 2;
                let left = wet_at(mx + nx, my + ny);
                let right = wet_at(mx - nx, my - ny);
                if left != right {
                    vote += if left { len } else { -len };
                }
            }
            span_side.push(vote.signum() as i8);
            span_body.push(bodies[chains[c].edges[i]]);
        }
    }

    // 2. Relief vertices, dropped within shore_tolerance_cm of any kept shore edge.
    let marked = relief_points(terrain, settings);
    let lattice_points = terrain.cells + 1;
    let mut near: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
    let tol = settings.shore_tolerance_cm.0;
    let tol_sq = (i128::from(tol) * i128::from(tol)) as u128;
    for (s, &[ax, ay, bx, by]) in shore_spans.iter().enumerate() {
        let y0 = (ay.min(by) - tol).div_euclid(BUCKET_CM);
        let y1 = (ay.max(by) + tol).div_euclid(BUCKET_CM);
        let x0 = (ax.min(bx) - tol).div_euclid(BUCKET_CM);
        let x1 = (ax.max(bx) + tol).div_euclid(BUCKET_CM);
        for gy in y0..=y1 {
            for gx in x0..=x1 {
                near.entry((gx, gy)).or_default().push(s);
            }
        }
    }

    let add_relief = |id: usize, refining: bool, kept: &mut BTreeMap<u64, KeptVertex>| -> bool {
        let x = ((id % lattice_points) as i32) * terrain.cell_cm.0;
        let y = ((id / lattice_points) as i32) * terrain.cell_cm.0;
        let k = vertex_key(x, y);
        if kept.contains_key(&k) {
            return false;
        }
        let corner = (x == 0 || x == size_cm) && (y == 0 || y == size_cm);
        if let Some(list) = near.get(&(x.div_euclid(BUCKET_CM), y.div_euclid(BUCKET_CM))) {
            let blocked = list.iter().any(|&s| {
                let [ax, ay, bx, by] = shore_spans[s];
                if corner || refining {
                    on_segment(ax, ay, bx, by, x, y)
                } else {
                    point_segment_dist_sq_le(x, y, ax, ay, bx, by, tol_sq)
                }
            });
            if blocked {
                return false;
            }
        }
        let surface = shore
            .and_then(|s| bank_water_height(s, PointCm::new(Cm(x), Cm(y)), Some(&water.level)));
        let ground = height_at(terrain, x, y);
        let entry = match surface {
            None => KeptVertex {
                x,
                y,
                h: ground,
                depth: 0,
            },
            Some(surf) => KeptVertex {
                x,
                y,
                h: surf,
                depth: (surf - ground).max(0),
            },
        };
        kept.insert(k, entry);
        true
    };

    for (id, &is_marked) in marked.iter().enumerate() {
        if is_marked {
            add_relief(id, false, &mut kept);
        }
    }

    // Guarantee bounding square corners exist for exact CDT bootstrapping.
    for (cx, cy) in [(0, 0), (size_cm, 0), (size_cm, size_cm), (0, size_cm)] {
        let k = vertex_key(cx, cy);
        kept.entry(k).or_insert_with(|| {
            let surface = shore.and_then(|s| {
                bank_water_height(s, PointCm::new(Cm(cx), Cm(cy)), Some(&water.level))
            });
            let ground = height_at(terrain, cx, cy);
            match surface {
                None => KeptVertex {
                    x: cx,
                    y: cy,
                    h: ground,
                    depth: 0,
                },
                Some(surf) => KeptVertex {
                    x: cx,
                    y: cy,
                    h: surf,
                    depth: (surf - ground).max(0),
                },
            }
        });
    }

    // 3. Triangulate, then refine dry lattice points straying beyond mesh_height_tolerance_cm.
    let mut dry_lattice = vec![false; marked.len()];
    for (id, slot) in dry_lattice.iter_mut().enumerate() {
        let x = ((id % lattice_points) as i32) * terrain.cell_cm.0;
        let y = ((id / lattice_points) as i32) * terrain.cell_cm.0;
        *slot = shore.is_none_or(|s| {
            bank_water_height(s, PointCm::new(Cm(x), Cm(y)), Some(&water.level)).is_none()
        });
    }

    let triangulate = |kept: &BTreeMap<u64, KeptVertex>| {
        let vertices = kept.len();
        let mut index: BTreeMap<u64, usize> = BTreeMap::new();
        let mut vx = Vec::with_capacity(vertices);
        let mut vy = Vec::with_capacity(vertices);
        let mut vh = Vec::with_capacity(vertices);
        let mut vdepth = Vec::with_capacity(vertices);
        for (i, (&k, &p)) in kept.iter().enumerate() {
            index.insert(k, i);
            vx.push(p.x);
            vy.push(p.y);
            vh.push(p.h);
            vdepth.push(p.depth);
        }
        let bl = index[&vertex_key(0, 0)];
        let br = index[&vertex_key(size_cm, 0)];
        let tr = index[&vertex_key(size_cm, size_cm)];
        let tl = index[&vertex_key(0, size_cm)];
        let corners = [bl, br, tr, tl];

        let mut insert_order: Vec<(u64, usize)> = (0..vertices)
            .filter(|i| !corners.contains(i))
            .map(|i| (morton_key(vx[i], vy[i]), i))
            .collect();
        insert_order.sort_unstable();

        let mut cdt = Cdt::new(vx.clone(), vy.clone(), corners);
        let mut stack = Vec::with_capacity(32);
        for (_, v) in insert_order {
            cdt.insert_point(v, &mut stack);
        }

        let mut shore_edges = Vec::with_capacity(2 * shore_spans.len());
        let mut constraint_failures = 0usize;
        for &[ax, ay, bx, by] in &shore_spans {
            let a = index[&vertex_key(ax, ay)];
            let b = index[&vertex_key(bx, by)];
            shore_edges.push(a as i32);
            shore_edges.push(b as i32);
            if !cdt.constrain_one(a, b) {
                constraint_failures += 1;
            }
        }
        (
            vertices,
            vx,
            vy,
            vh,
            vdepth,
            cdt,
            shore_edges,
            constraint_failures,
        )
    };

    let mut built = triangulate(&kept);
    let c = terrain.cell_cm.0;
    let h_tol = settings.mesh_height_tolerance_cm.0;
    for _round in 0..8 {
        let mut worst: Vec<usize> = Vec::new();
        {
            let (_, ref vx, ref vy, ref vh, _, ref cdt, _, _) = built;
            for t in 0..cdt.tri_count() {
                let a = cdt.tv[3 * t];
                let b = cdt.tv[3 * t + 1];
                let d = cdt.tv[3 * t + 2];
                let total = orient2d(vx[a], vy[a], vx[b], vy[b], vx[d], vy[d]);
                if total <= 0 {
                    continue;
                }
                let j0 = (vy[a].min(vy[b]).min(vy[d]) + c - 1).div_euclid(c).max(0);
                let j1 = vy[a]
                    .max(vy[b])
                    .max(vy[d])
                    .div_euclid(c)
                    .min(terrain.cells as i32);
                let i0 = (vx[a].min(vx[b]).min(vx[d]) + c - 1).div_euclid(c).max(0);
                let i1 = vx[a]
                    .max(vx[b])
                    .max(vx[d])
                    .div_euclid(c)
                    .min(terrain.cells as i32);
                for j in j0..=j1 {
                    let y = j * c;
                    for i in i0..=i1 {
                        let id = (j as usize) * lattice_points + (i as usize);
                        if !dry_lattice[id] {
                            continue;
                        }
                        let x = i * c;
                        let u = orient2d(x, y, vx[b], vy[b], vx[d], vy[d]);
                        let v = orient2d(vx[a], vy[a], x, y, vx[d], vy[d]);
                        let w = orient2d(vx[a], vy[a], vx[b], vy[b], x, y);
                        if u < 0 || v < 0 || w < 0 {
                            continue;
                        }
                        let h = ((u * i128::from(vh[a])
                            + v * i128::from(vh[b])
                            + w * i128::from(vh[d]))
                        .div_euclid(total)) as i32;
                        if (h - height_at(terrain, x, y)).abs() > h_tol {
                            worst.push(id);
                        }
                    }
                }
            }
        }
        worst.sort_unstable();
        worst.dedup();
        let mut added = 0usize;
        for id in worst {
            if add_relief(id, true, &mut kept) {
                added += 1;
            }
        }
        if added == 0 {
            break;
        }
        built = triangulate(&kept);
    }

    let (vertices, vx, vy, vh, vdepth, cdt, shore_edges, constraint_failures) = built;
    let raw_count = cdt.tri_count();
    let mut order: Vec<(i32, i32, usize)> = Vec::with_capacity(raw_count);
    for t in 0..raw_count {
        let a = cdt.tv[3 * t];
        let b = cdt.tv[3 * t + 1];
        let cc = cdt.tv[3 * t + 2];
        if orient2d(vx[a], vy[a], vx[b], vy[b], vx[cc], vy[cc]) == 0 {
            continue;
        }
        let cx_t = (i64::from(vx[a]) + i64::from(vx[b]) + i64::from(vx[cc])).div_euclid(3) as i32;
        let cy_t = (i64::from(vy[a]) + i64::from(vy[b]) + i64::from(vy[cc])).div_euclid(3) as i32;
        order.push((cy_t, cx_t, t));
    }
    order.sort_unstable();

    let triangles = order.len();
    let mut renumber = vec![-1i32; raw_count];
    for (i, &(_, _, t)) in order.iter().enumerate() {
        renumber[t] = i as i32;
    }

    let mut tv = vec![0i32; 3 * triangles];
    let mut tn = vec![-1i32; 3 * triangles];
    let mut shore_flag = vec![0u8; 3 * triangles];
    let mut cx = vec![0i32; triangles];
    let mut cy = vec![0i32; triangles];
    let mut area2 = vec![0i128; triangles];

    for (i, &(cy_t, cx_t, t)) in order.iter().enumerate() {
        let a = cdt.tv[3 * t];
        let b = cdt.tv[3 * t + 1];
        let cc = cdt.tv[3 * t + 2];
        let ar = orient2d(vx[a], vy[a], vx[b], vy[b], vx[cc], vy[cc]);
        debug_assert!(ar > 0);
        for e in 0..3 {
            tv[3 * i + e] = cdt.tv[3 * t + e] as i32;
            let opp = cdt.tn[3 * t + e];
            if opp >= 0 {
                tn[3 * i + e] = renumber[opp as usize];
            }
            if cdt.is_constrained(t, e) {
                shore_flag[3 * i + e] = 1;
            }
        }
        cx[i] = cx_t;
        cy[i] = cy_t;
        area2[i] = ar.abs();
    }

    // 4. Area types by centroid hydrology, then shore-edge side overrides.
    let mut area = vec![GROUND_AREA; triangles];
    let mut body = vec![-1i32; triangles];
    let mut ground = vec![0u8; triangles];
    for i in 0..triangles {
        let px = cx[i];
        let py = cy[i];
        let cell = (water.cells - 1).min((py / water.cell_cm.0) as usize) * water.cells
            + (water.cells - 1).min((px / water.cell_cm.0) as usize);
        ground[i] = terrain.ground[cell];
        let Some(shore_geo) = shore else {
            continue;
        };
        if bank_water_height(shore_geo, PointCm::new(Cm(px), Cm(py)), Some(&water.level)).is_none()
        {
            continue;
        }
        let b = shore_geo
            .patches
            .get(&cell)
            .map_or(water.body[cell], |p| p.body);
        if b < 0 {
            continue;
        }
        body[i] = b;
        area[i] = if water.bodies[b as usize].kind == WaterBodyKind::Lake {
            LAKE_AREA
        } else {
            RIVER_AREA
        };
    }

    let mut span_of: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for s in 0..span_side.len() {
        span_of.insert(
            (shore_edges[2 * s] as usize, shore_edges[2 * s + 1] as usize),
            s,
        );
    }
    for i in 0..triangles {
        for e in 0..3 {
            if shore_flag[3 * i + e] == 0 {
                continue;
            }
            let a = tv[3 * i + e] as usize;
            let b = tv[3 * i + (e + 1) % 3] as usize;
            let (s, forward) = if let Some(&idx) = span_of.get(&(a, b)) {
                (idx, true)
            } else if let Some(&idx) = span_of.get(&(b, a)) {
                (idx, false)
            } else {
                continue;
            };
            let side = span_side[s];
            if side == 0 {
                continue;
            }
            let wet = if forward { side > 0 } else { side < 0 };
            if wet == (area[i] != GROUND_AREA) {
                continue;
            }
            if wet {
                let b_id = span_body[s];
                body[i] = b_id;
                area[i] = if water.bodies[b_id as usize].kind == WaterBodyKind::Lake {
                    LAKE_AREA
                } else {
                    RIVER_AREA
                };
            } else {
                body[i] = -1;
                area[i] = GROUND_AREA;
            }
        }
    }

    for i in 0..triangles {
        for e in 0..3 {
            let n = tn[3 * i + e];
            shore_flag[3 * i + e] =
                u8::from(n >= 0 && (area[i] == GROUND_AREA) != (area[n as usize] == GROUND_AREA));
        }
    }

    // 5. Chunks and 20 m spatial buckets.
    let chunk_cm = settings.chunk_cm.0;
    let chunk_cells = (size_cm / chunk_cm) as usize + 1;
    let mut chunk = vec![0i32; triangles];
    for i in 0..triangles {
        chunk[i] = ((cy[i] / chunk_cm) as usize * chunk_cells + (cx[i] / chunk_cm) as usize) as i32;
    }
    let (chunk_start, chunk_triangles) = csr(chunk_cells * chunk_cells, triangles, |i, add| {
        add(chunk[i] as usize);
    });

    let buckets = (size_cm as usize).div_ceil(BUCKET_CM as usize);
    let (bucket_start, bucket_triangles) = csr(buckets * buckets, triangles, |i, add| {
        let mut x0 = i32::MAX;
        let mut y0 = i32::MAX;
        let mut x1 = i32::MIN;
        let mut y1 = i32::MIN;
        for e in 0..3 {
            let v = tv[3 * i + e] as usize;
            x0 = x0.min(vx[v]);
            x1 = x1.max(vx[v]);
            y0 = y0.min(vy[v]);
            y1 = y1.max(vy[v]);
        }
        let gy0 = y0.div_euclid(BUCKET_CM).max(0) as usize;
        let gy1 = (buckets - 1).min(y1.div_euclid(BUCKET_CM).max(0) as usize);
        let gx0 = x0.div_euclid(BUCKET_CM).max(0) as usize;
        let gx1 = (buckets - 1).min(x1.div_euclid(BUCKET_CM).max(0) as usize);
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                add(gy * buckets + gx);
            }
        }
    });

    // 6. Walkable regions (flood-fill across non-water neighbours).
    let mut region = vec![-1i32; triangles];
    let mut region_area2: BTreeMap<i32, i128> = BTreeMap::new();
    let mut main_region = -1i32;
    for root in 0..triangles {
        if area[root] != GROUND_AREA || region[root] >= 0 {
            continue;
        }
        let root_i = root as i32;
        region[root] = root_i;
        let mut todo = vec![root];
        let mut total = 0i128;
        let mut cursor = 0usize;
        while cursor < todo.len() {
            let t = todo[cursor];
            cursor += 1;
            total += area2[t];
            for e in 0..3 {
                let n = tn[3 * t + e];
                if n >= 0 {
                    let nu = n as usize;
                    if area[nu] == GROUND_AREA && region[nu] < 0 {
                        region[nu] = root_i;
                        todo.push(nu);
                    }
                }
            }
        }
        region_area2.insert(root_i, total);
        if main_region < 0 || total > region_area2[&main_region] {
            main_region = root_i;
        }
    }

    GroundMesh {
        size_cm: Cm(size_cm),
        vertices,
        vx,
        vy,
        vh,
        vdepth,
        triangles,
        tv,
        tn,
        shore: shore_flag,
        area,
        body,
        ground,
        cx,
        cy,
        area2,
        chunk_cm: Cm(chunk_cm),
        chunk_cells,
        chunk,
        chunk_start,
        chunk_triangles,
        bucket_cm: Cm(BUCKET_CM),
        buckets,
        bucket_start,
        bucket_triangles,
        region,
        region_area2,
        main_region,
        shore_edges,
        constraint_failures,
    }
}

/// Builds CSR inter-chunk walkable edge lists for a mesh.
pub fn build_chunk_links(mesh: &GroundMesh) -> ChunkLinks {
    let mut by_chunk: BTreeMap<i32, BTreeMap<i32, Vec<i32>>> = BTreeMap::new();
    for t in 0..mesh.triangles {
        if mesh.area[t] != GROUND_AREA {
            continue;
        }
        let tc = mesh.chunk[t];
        for e in 0..3 {
            let u = mesh.tn[3 * t + e];
            if u < 0 {
                continue;
            }
            let uu = u as usize;
            if mesh.area[uu] != GROUND_AREA || mesh.chunk[uu] == tc {
                continue;
            }
            let pairs = by_chunk
                .entry(tc)
                .or_default()
                .entry(mesh.chunk[uu])
                .or_default();
            pairs.push(t as i32);
            pairs.push(u);
        }
    }

    let chunks = mesh.chunk_cells * mesh.chunk_cells;
    let mut start = vec![0i32; chunks + 1];
    let mut chunk = Vec::new();
    let mut pair_start = vec![0i32];
    let mut pairs = Vec::new();
    for (c, slot) in start.iter_mut().enumerate().take(chunks) {
        *slot = chunk.len() as i32;
        if let Some(neighbours) = by_chunk.get(&(c as i32)) {
            for (&other, list) in neighbours {
                chunk.push(other);
                pairs.extend_from_slice(list);
                pair_start.push((pairs.len() / 2) as i32);
            }
        }
    }
    start[chunks] = chunk.len() as i32;
    ChunkLinks {
        start,
        chunk,
        pair_start,
        pairs,
    }
}

#[inline]
fn contains(mesh: &GroundMesh, t: usize, x: i32, y: i32) -> bool {
    let a = mesh.tv[3 * t] as usize;
    let b = mesh.tv[3 * t + 1] as usize;
    let c = mesh.tv[3 * t + 2] as usize;
    orient2d(mesh.vx[a], mesh.vy[a], mesh.vx[b], mesh.vy[b], x, y) >= 0
        && orient2d(mesh.vx[b], mesh.vy[b], mesh.vx[c], mesh.vy[c], x, y) >= 0
        && orient2d(mesh.vx[c], mesh.vy[c], mesh.vx[a], mesh.vy[a], x, y) >= 0
}

/// Lowest-numbered triangle holding `(x, y)`, or `None` outside the valley.
pub fn triangle_at(mesh: &GroundMesh, x: i32, y: i32) -> Option<usize> {
    if x < 0 || y < 0 || x > mesh.size_cm.0 || y > mesh.size_cm.0 {
        return None;
    }
    let bx = (mesh.buckets - 1).min((x / mesh.bucket_cm.0) as usize);
    let by = (mesh.buckets - 1).min((y / mesh.bucket_cm.0) as usize);
    let bucket = by * mesh.buckets + bx;
    let s = mesh.bucket_start[bucket] as usize;
    let e = mesh.bucket_start[bucket + 1] as usize;
    for &t in &mesh.bucket_triangles[s..e] {
        let tu = t as usize;
        if contains(mesh, tu, x, y) {
            return Some(tu);
        }
    }
    None
}

/// Interpolated height on triangle `t`'s plane at `(x, y)`, floored. When `bed` is true, subtracts water depth.
pub fn plane_height(mesh: &GroundMesh, t: usize, x: i32, y: i32, bed: bool) -> i32 {
    let a = mesh.tv[3 * t] as usize;
    let b = mesh.tv[3 * t + 1] as usize;
    let c = mesh.tv[3 * t + 2] as usize;
    let (ax, ay) = (mesh.vx[a], mesh.vy[a]);
    let (bx, by) = (mesh.vx[b], mesh.vy[b]);
    let (cxv, cyv) = (mesh.vx[c], mesh.vy[c]);
    let ha = i128::from(mesh.vh[a] - if bed { mesh.vdepth[a] } else { 0 });
    let hb = i128::from(mesh.vh[b] - if bed { mesh.vdepth[b] } else { 0 });
    let hc = i128::from(mesh.vh[c] - if bed { mesh.vdepth[c] } else { 0 });
    let total = orient2d(ax, ay, bx, by, cxv, cyv);
    let num = orient2d(x, y, bx, by, cxv, cyv) * ha
        + orient2d(ax, ay, x, y, cxv, cyv) * hb
        + orient2d(ax, ay, bx, by, x, y) * hc;
    num.div_euclid(total) as i32
}

/// Surface height of the mesh at `(x, y)`: ground on land, water surface on water.
pub fn mesh_height(mesh: &GroundMesh, x: i32, y: i32) -> i32 {
    let px = x.clamp(0, mesh.size_cm.0);
    let py = y.clamp(0, mesh.size_cm.0);
    match triangle_at(mesh, px, py) {
        Some(t) => plane_height(mesh, t, x, y, false),
        None => 0,
    }
}

#[inline]
pub fn walkable(mesh: &GroundMesh, t: Option<usize>) -> bool {
    t.is_some_and(|idx| mesh.area[idx] == GROUND_AREA)
}

#[inline]
pub fn walkable_at(mesh: &GroundMesh, p: PointCm) -> bool {
    walkable(mesh, triangle_at(mesh, p.x.0, p.y.0))
}

/// Exact test whether squared distance from `(x, y)` to closed triangle `t` is `<= r_sq`.
pub fn triangle_distance_sq_le(mesh: &GroundMesh, t: usize, x: i32, y: i32, r_sq: u128) -> bool {
    if contains(mesh, t, x, y) {
        return true;
    }
    for e in 0..3 {
        let a = mesh.tv[3 * t + e] as usize;
        let b = mesh.tv[3 * t + (e + 1) % 3] as usize;
        if point_segment_dist_sq_le(x, y, mesh.vx[a], mesh.vy[a], mesh.vx[b], mesh.vy[b], r_sq) {
            return true;
        }
    }
    false
}

/// Lowest-numbered walkable triangle holding `p`, or within [`NEAR_CM`] of it.
pub fn walkable_triangle(mesh: &GroundMesh, p: PointCm) -> Option<usize> {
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
                if best.is_some_and(|b| t >= b) || mesh.area[t] != GROUND_AREA {
                    continue;
                }
                if contains(mesh, t, p.x.0, p.y.0) {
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
    walkable_triangle(mesh, p).is_some()
}

/// True when `p` and the disk of `radius_cm` around it lie entirely on walkable ground inside the valley.
pub fn circle_walkable(mesh: &GroundMesh, p: PointCm, radius_cm: Cm) -> bool {
    let r = radius_cm.0;
    if p.x.0 - r < 0 || p.y.0 - r < 0 || p.x.0 + r > mesh.size_cm.0 || p.y.0 + r > mesh.size_cm.0 {
        return false;
    }
    if !on_walkable_ground(mesh, p) {
        return false;
    }
    let bc = mesh.bucket_cm.0;
    let b_max = mesh.buckets as i32 - 1;
    let r_sq = (i128::from(r) * i128::from(r)) as u128;
    let by0 = (p.y.0 - r).div_euclid(bc).max(0);
    let by1 = (p.y.0 + r).div_euclid(bc).min(b_max);
    let bx0 = (p.x.0 - r).div_euclid(bc).max(0);
    let bx1 = (p.x.0 + r).div_euclid(bc).min(b_max);
    for by in by0..=by1 {
        for bx in bx0..=bx1 {
            let bucket = (by as usize) * mesh.buckets + (bx as usize);
            let s = mesh.bucket_start[bucket] as usize;
            let e = mesh.bucket_start[bucket + 1] as usize;
            for &t_i32 in &mesh.bucket_triangles[s..e] {
                let t = t_i32 as usize;
                if mesh.area[t] != GROUND_AREA
                    && triangle_distance_sq_le(mesh, t, p.x.0, p.y.0, r_sq)
                {
                    return false;
                }
            }
        }
    }
    true
}

/// Independent checks verifying an immutable mesh against the terrain and hydrology it was built from.
pub fn mesh_violations(
    mesh: &GroundMesh,
    terrain: &Terrain,
    settings: &MeshSettings,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut total = 0i128;
    let size = mesh.size_cm.0;

    for t in 0..mesh.triangles {
        let a = mesh.tv[3 * t] as usize;
        let b = mesh.tv[3 * t + 1] as usize;
        let c = mesh.tv[3 * t + 2] as usize;
        let ar = orient2d(
            mesh.vx[a], mesh.vy[a], mesh.vx[b], mesh.vy[b], mesh.vx[c], mesh.vy[c],
        );
        if ar <= 0 {
            errors.push(format!("Triangle {t} is not counter-clockwise"));
        }
        total += ar;
        for e in 0..3 {
            let n = mesh.tn[3 * t + e];
            let from = mesh.tv[3 * t + e] as usize;
            let to = mesh.tv[3 * t + (e + 1) % 3] as usize;
            if n < 0 {
                let on_edge = (mesh.vx[from] == mesh.vx[to]
                    && (mesh.vx[from] == 0 || mesh.vx[from] == size))
                    || (mesh.vy[from] == mesh.vy[to]
                        && (mesh.vy[from] == 0 || mesh.vy[from] == size));
                if !on_edge {
                    errors.push(format!("Triangle {t} has no neighbour inside the valley"));
                }
                continue;
            }
            let nu = n as usize;
            let mutual = (0..3).any(|f| {
                mesh.tn[3 * nu + f] == t as i32
                    && mesh.tv[3 * nu + f] as usize == to
                    && mesh.tv[3 * nu + (f + 1) % 3] as usize == from
            });
            if !mutual {
                errors.push(format!("Triangles {t} and {n} are not mutual neighbours"));
            }
            if mesh.shore[3 * t + e] != 0
                && (mesh.area[t] == GROUND_AREA) == (mesh.area[nu] == GROUND_AREA)
            {
                errors.push(format!(
                    "Shore edge of triangle {t} does not part water from ground"
                ));
            }
            if mesh.shore[3 * t + e] == 0
                && mesh.area[t] == GROUND_AREA
                && mesh.area[nu] != GROUND_AREA
            {
                errors.push(format!(
                    "Ground triangle {t} meets water across an edge that is not a shore"
                ));
            }
        }
        if mesh.area[t] != GROUND_AREA && mesh.body[t] < 0 {
            errors.push(format!("Water triangle {t} has no body"));
        }
    }

    let expected_area2 = 2 * i128::from(size) * i128::from(size);
    if total != expected_area2 {
        errors.push("Triangle areas do not sum to the valley".to_string());
    }

    // Heights: every dry terrain lattice point stays within mesh_height_tolerance_cm.
    let shore = terrain.water.shore.as_ref();
    let c = terrain.cell_cm.0;
    let mut worst = 0i32;
    let mut y = 0;
    while y <= size {
        let mut x = 0;
        while x <= size {
            if shore.is_some_and(|s| {
                bank_water_height(s, PointCm::new(Cm(x), Cm(y)), Some(&terrain.water.level))
                    .is_some()
            }) {
                x += c;
                continue;
            }
            if let Some(t) = triangle_at(mesh, x, y)
                && mesh.area[t] == GROUND_AREA
            {
                worst = worst
                    .max((plane_height(mesh, t, x, y, false) - height_at(terrain, x, y)).abs());
            }
            x += c;
        }
        y += c;
    }
    if worst > settings.mesh_height_tolerance_cm.0 {
        errors.push(format!("Mesh heights stray {worst} cm from the terrain"));
    }

    if let Some(shore_geo) = shore {
        let r = settings.shore_tolerance_cm.0;
        let r_sq = (i128::from(r) * i128::from(r)) as u128;
        let mut grid: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        for s in 0..(mesh.shore_edges.len() / 2) {
            let a = mesh.shore_edges[2 * s] as usize;
            let b = mesh.shore_edges[2 * s + 1] as usize;
            let gy0 = (mesh.vy[a].min(mesh.vy[b]) - r).div_euclid(BUCKET_CM);
            let gy1 = (mesh.vy[a].max(mesh.vy[b]) + r).div_euclid(BUCKET_CM);
            let gx0 = (mesh.vx[a].min(mesh.vx[b]) - r).div_euclid(BUCKET_CM);
            let gx1 = (mesh.vx[a].max(mesh.vx[b]) + r).div_euclid(BUCKET_CM);
            for gy in gy0..=gy1 {
                for gx in gx0..=gx1 {
                    grid.entry((gx, gy)).or_default().push(s);
                }
            }
        }
        let mut far = 0usize;
        for segment in shore_geo.segments.values() {
            for p in [&segment.a, &segment.b] {
                let near_any = grid
                    .get(&(p.x.div_euclid(BUCKET_CM), p.y.div_euclid(BUCKET_CM)))
                    .is_some_and(|list| {
                        list.iter().any(|&s| {
                            let a = mesh.shore_edges[2 * s] as usize;
                            let b = mesh.shore_edges[2 * s + 1] as usize;
                            point_segment_dist_sq_le(
                                p.x, p.y, mesh.vx[a], mesh.vy[a], mesh.vx[b], mesh.vy[b], r_sq,
                            )
                        })
                    });
                if !near_any {
                    far += 1;
                }
            }
        }
        if far > 0 {
            errors.push(format!(
                "{far} shore points lie beyond shore_tolerance_cm of the mesh's shore"
            ));
        }
        for s in 0..(mesh.shore_edges.len() / 2) {
            let a = mesh.shore_edges[2 * s] as usize;
            if mesh.vdepth[a] != 0 {
                errors.push(format!("Shore vertex {a} lies under water"));
            }
        }
    }

    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::banks::build_banks;
    use crate::terrain::generate_terrain;
    use crate::water::derive_water;

    fn add_test_lake(cfg: &ValleyConfig, mut terrain: Terrain) -> Terrain {
        let mut bed = vec![0i32; terrain.cells * terrain.cells];
        for x in 1..=40 {
            bed[terrain.cells + x] = -100;
        }
        let mut water = derive_water(
            terrain.cells,
            terrain.cell_cm,
            &bed,
            i64::from(cfg.river_catchment_m2),
            cfg.river_depth_cm,
        )
        .expect("test lake water");
        let shore = build_banks(&water, &terrain.height);
        for (index, body) in water.bodies.iter_mut().enumerate() {
            body.area_m2 = (shore.area2[index] / 20_000) as i64;
        }
        water.shore = Some(shore);
        terrain.water = water;
        terrain
    }

    #[test]
    fn covers_flat_land_with_40m_triangles_and_passes_checks() {
        let cfg = ValleyConfig::flat_land();
        let terrain = generate_terrain(&cfg).expect("flat terrain");
        let settings = MeshSettings::from_config(&cfg);
        let mesh = build_mesh(&terrain, &settings);
        assert_eq!(mesh.vertices, 21 * 21);
        assert_eq!(mesh.triangles, 2 * 20 * 20);
        assert_eq!(mesh.constraint_failures, 0);
        assert_eq!(
            mesh_violations(&mesh, &terrain, &settings),
            Vec::<String>::new()
        );
    }

    #[test]
    fn lays_lake_flat_walled_by_shore_edges() {
        let cfg = ValleyConfig::flat_land();
        let terrain = add_test_lake(&cfg, generate_terrain(&cfg).expect("flat terrain"));
        let settings = MeshSettings::from_config(&cfg);
        let mesh = build_mesh(&terrain, &settings);
        assert_eq!(mesh.constraint_failures, 0);
        assert_eq!(
            mesh_violations(&mesh, &terrain, &settings),
            Vec::<String>::new()
        );

        let mut lake_tris = 0usize;
        for t in 0..mesh.triangles {
            if mesh.area[t] != LAKE_AREA {
                continue;
            }
            lake_tris += 1;
            let body_idx = mesh.body[t] as usize;
            let level = if terrain.water.bodies[body_idx].kind == WaterBodyKind::Lake {
                mesh.vh[mesh.tv[3 * t] as usize]
            } else {
                -1
            };
            for e in 0..3 {
                assert_eq!(mesh.vh[mesh.tv[3 * t + e] as usize], level);
                let n = mesh.tn[3 * t + e];
                if n >= 0 && mesh.area[n as usize] == GROUND_AREA {
                    assert_eq!(mesh.shore[3 * t + e], 1);
                }
            }
        }
        assert!(lake_tris > 0);
    }

    #[test]
    fn meets_vertices_exactly_and_is_linear_on_small_moraine_terrain() {
        let cfg = ValleyConfig {
            valley_size_cm: Cm(120_000),
            relief_wavelength_cm: Cm(60_000),
            small_kettle_count: 6,
            large_kettle_count: 1,
            drumlin_count: 12,
            hummock_count: 30,
            ..ValleyConfig::default()
        };
        let terrain = generate_terrain(&cfg).expect("small terrain");
        let settings = MeshSettings::from_config(&cfg);
        let mesh = build_mesh(&terrain, &settings);
        assert_eq!(mesh.constraint_failures, 0);
        assert_eq!(
            mesh_violations(&mesh, &terrain, &settings),
            Vec::<String>::new()
        );

        for t in (0..mesh.triangles).step_by(997) {
            let a = mesh.tv[3 * t] as usize;
            let b = mesh.tv[3 * t + 1] as usize;
            assert_eq!(
                plane_height(&mesh, t, mesh.vx[a], mesh.vy[a], false),
                mesh.vh[a]
            );
            if (mesh.vx[a] + mesh.vx[b]) % 2 != 0 || (mesh.vy[a] + mesh.vy[b]) % 2 != 0 {
                continue;
            }
            let mid = plane_height(
                &mesh,
                t,
                (mesh.vx[a] + mesh.vx[b]) / 2,
                (mesh.vy[a] + mesh.vy[b]) / 2,
                false,
            );
            let avg = (mesh.vh[a] + mesh.vh[b]).div_euclid(2);
            assert!((mid - avg).abs() <= 1);
        }
    }
}
