//! Continuous shoreline clipping and bank collision geometry ported from
//! `archive/ts-browser-life19:src/valley/banks.ts`, using exact integer arithmetic.

use std::collections::{BTreeMap, BTreeSet};

use crate::units::{Cm, Minute, PointCm};
use crate::water::{WaterBodyKind, WaterGrid};

/// Eight ring points around the centre of a cell on the half-cell lattice.
pub const PATCH_RING: [(usize, usize); 8] = [
    (0, 0),
    (1, 0),
    (2, 0),
    (2, 1),
    (2, 2),
    (1, 2),
    (0, 2),
    (0, 1),
];

/// Vertex on a clipped bank patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankVertex {
    pub x: i32,
    pub y: i32,
    pub h: i32,
    pub level: i32,
    pub bodies: Vec<i32>,
}

/// Shoreline segment separating ground and water within a bank patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShoreSegment {
    pub id: usize,
    pub cell: usize,
    pub wet_cell: usize,
    pub body: i32,
    pub a: BankVertex,
    pub b: BankVertex,
}

/// Clipped ground and water triangles packed as `[x, y, height, ...]` triples in centimetres.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankPatch {
    pub ground: Vec<i32>,
    pub water: Vec<i32>,
    pub body: i32,
    pub segments: Vec<ShoreSegment>,
}

/// Immutable bank contours, clipped patches, areas, and static centre-to-centre blockage masks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankGeometry {
    pub cells: usize,
    pub cell_cm: Cm,
    pub body: Vec<i32>,
    pub patch_mask: Vec<bool>,
    pub patches: BTreeMap<usize, BankPatch>,
    pub segments: BTreeMap<usize, ShoreSegment>,
    /// Twice polygon area in square centimetres (exact integer).
    pub area2: Vec<i128>,
    pub blocked: BTreeMap<usize, u16>,
}

/// Dry bank drinking point derived from a shoreline segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankApproach {
    pub id: usize,
    pub segment_id: usize,
    pub body_id: i32,
    pub wet_cell: usize,
    pub dry_cell: usize,
    pub x: i32,
    pub y: i32,
    pub minute: Minute,
}

#[inline]
pub(crate) fn cross_xy(ax: i32, ay: i32, bx: i32, by: i32, cx: i32, cy: i32) -> i128 {
    i128::from(bx - ax) * i128::from(cy - ay) - i128::from(by - ay) * i128::from(cx - ax)
}

/// Exact integer half-up division matching JS `Math.round(num / den)`.
#[inline]
pub(crate) fn round_div_half_up(num: i128, den: i128) -> i128 {
    debug_assert!(den != 0);
    let (n, d) = if den < 0 { (-num, -den) } else { (num, den) };
    (2 * n + d).div_euclid(2 * d)
}

fn push_triangles(polygon: &[BankVertex], into: &mut Vec<i32>, surface: bool) -> i128 {
    let mut area2 = 0i128;
    if polygon.len() < 3 {
        return 0;
    }
    for i in 1..(polygon.len() - 1) {
        let p0 = &polygon[0];
        let p1 = &polygon[i];
        let p2 = &polygon[i + 1];
        let area = cross_xy(p0.x, p0.y, p1.x, p1.y, p2.x, p2.y).abs();
        if area == 0 {
            continue;
        }
        area2 += area;
        for p in [p0, p1, p2] {
            into.push(p.x);
            into.push(p.y);
            into.push(if surface { p.level } else { p.h });
        }
    }
    area2
}

type EdgeKey = ((i32, i32, i32, i32), (i32, i32, i32, i32));

fn clipped(
    points: &[BankVertex],
    wet: bool,
    intersections: &mut BTreeMap<EdgeKey, BankVertex>,
) -> Vec<BankVertex> {
    let mut output = Vec::with_capacity(points.len() + 1);
    let inside = |p: &BankVertex| if wet { p.h <= p.level } else { p.h >= p.level };
    for i in 0..points.len() {
        let a = &points[i];
        let b = &points[(i + 1) % points.len()];
        if inside(a) {
            output.push(a.clone());
        }
        if inside(a) == inside(b) {
            continue;
        }
        let ka = (a.x, a.y, a.h, a.level);
        let kb = (b.x, b.y, b.h, b.level);
        let (key, from, to) = if ka < kb {
            ((ka, kb), a, b)
        } else {
            ((kb, ka), b, a)
        };
        let p = intersections
            .entry(key)
            .or_insert_with(|| {
                let num = i128::from(from.level) - i128::from(from.h);
                let den = (i128::from(to.h) - i128::from(to.level))
                    - (i128::from(from.h) - i128::from(from.level));
                let dx = to.x - from.x;
                let dy = to.y - from.y;
                let (x, y, level) = if dx.abs() >= dy.abs() {
                    let x = from.x + round_div_half_up(i128::from(dx) * num, den) as i32;
                    if dx != 0 {
                        let tx_num = i128::from(x - from.x);
                        let tx_den = i128::from(dx);
                        let y = from.y + round_div_half_up(i128::from(dy) * tx_num, tx_den) as i32;
                        let level = from.level
                            + round_div_half_up(i128::from(to.level - from.level) * tx_num, tx_den)
                                as i32;
                        (x, y, level)
                    } else {
                        (x, from.y, from.level)
                    }
                } else {
                    let y = from.y + round_div_half_up(i128::from(dy) * num, den) as i32;
                    let ty_num = i128::from(y - from.y);
                    let ty_den = i128::from(dy);
                    let x = from.x + round_div_half_up(i128::from(dx) * ty_num, ty_den) as i32;
                    let level = from.level
                        + round_div_half_up(i128::from(to.level - from.level) * ty_num, ty_den)
                            as i32;
                    (x, y, level)
                };
                BankVertex {
                    x,
                    y,
                    h: level,
                    level,
                    bodies: Vec::new(),
                }
            })
            .clone();
        output.push(p);
    }

    let mut deduped: Vec<BankVertex> = Vec::with_capacity(output.len());
    for p in output {
        if deduped
            .last()
            .is_none_or(|prev| prev.x != p.x || prev.y != p.y)
        {
            deduped.push(p);
        }
    }
    deduped
}

fn is_boundary_wet_cell(water: &WaterGrid, id: usize) -> bool {
    let cells = water.cells;
    let body_idx = water.body[id] as usize;
    if water.bodies[body_idx].kind == WaterBodyKind::River {
        return true;
    }
    let x = (id % cells) as isize;
    let y = (id / cells) as isize;
    for dy in -1..=1 {
        for dx in -1..=1 {
            let nx = x + dx;
            let ny = y + dy;
            if nx < 0
                || ny < 0
                || nx >= cells as isize
                || ny >= cells as isize
                || water.body[(ny as usize) * cells + (nx as usize)] < 0
            {
                return true;
            }
        }
    }
    false
}

/// Constructs continuous bank patches and shoreline contours once from hydrology samples.
pub fn build_banks(water: &WaterGrid, corners: &[i32]) -> BankGeometry {
    let cells = water.cells;
    let cell_cm = water.cell_cm;
    let half = cell_cm.0 / 2;
    let points = cells + 1;
    let body = water.body.clone();
    let mut patches = BTreeMap::new();
    let mut segments = BTreeMap::new();
    let mut area2 = vec![0i128; water.bodies.len()];
    let blocked: BTreeMap<usize, u16> = BTreeMap::new();
    let mut candidates = BTreeSet::new();

    for id in 0..body.len() {
        if body[id] < 0 {
            continue;
        }
        if !is_boundary_wet_cell(water, id) {
            area2[body[id] as usize] += 2 * i128::from(cell_cm.0) * i128::from(cell_cm.0);
            continue;
        }
        let x = (id % cells) as isize;
        let y = (id / cells) as isize;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let nx = x + dx;
                let ny = y + dy;
                if nx >= 0 && ny >= 0 && nx < cells as isize && ny < cells as isize {
                    candidates.insert((ny as usize) * cells + (nx as usize));
                }
            }
        }
    }

    // Interior wet cells included by a neighbour are accounted through their patches instead.
    for &id in &candidates {
        if body[id] >= 0 && !is_boundary_wet_cell(water, id) {
            area2[body[id] as usize] -= 2 * i128::from(cell_cm.0) * i128::from(cell_cm.0);
        }
    }

    let mut node_cache: BTreeMap<usize, BankVertex> = BTreeMap::new();
    let mut get_node = |gx: usize, gy: usize| -> BankVertex {
        let key = gy * (2 * cells + 1) + gx;
        if let Some(saved) = node_cache.get(&key) {
            return saved.clone();
        }
        let x = (gx as i32) * half;
        let y = (gy as i32) * half;
        let i = gx / 2;
        let j = gy / 2;
        let ix = i.min(cells - 1);
        let jy = j.min(cells - 1);
        // fx2, fy2 are exact half-cell units in {0, 1, 2}, giving exact denominator 4.
        let fx2 = (gx - 2 * ix) as i128;
        let fy2 = (gy - 2 * jy) as i128;
        let c00 = i128::from(corners[jy * points + ix]);
        let c10 = i128::from(corners[jy * points + ix + 1]);
        let c01 = i128::from(corners[(jy + 1) * points + ix]);
        let c11 = i128::from(corners[(jy + 1) * points + ix + 1]);
        let mut h = (c00 * (2 - fx2) * (2 - fy2)
            + c10 * fx2 * (2 - fy2)
            + c01 * (2 - fx2) * fy2
            + c11 * fx2 * fy2)
            .div_euclid(4) as i32;

        let mut incident: Vec<usize> = Vec::with_capacity(4);
        let xs: &[isize] = if gx % 2 == 1 {
            &[i as isize]
        } else {
            &[i as isize - 1, i as isize]
        };
        let ys: &[isize] = if gy % 2 == 1 {
            &[j as isize]
        } else {
            &[j as isize - 1, j as isize]
        };
        for &cy in ys {
            for &cx in xs {
                if cx >= 0 && cy >= 0 && cx < cells as isize && cy < cells as isize {
                    let cid = (cy as usize) * cells + (cx as usize);
                    if body[cid] >= 0 {
                        incident.push(cid);
                    }
                }
            }
        }

        let mut level = h;
        if !incident.is_empty() {
            let lake_cell = incident
                .iter()
                .copied()
                .find(|&id| water.bodies[body[id] as usize].kind == WaterBodyKind::Lake);
            level = match lake_cell {
                Some(lake) => water.level[lake],
                None => {
                    let sum: i64 = incident.iter().map(|&id| i64::from(water.level[id])).sum();
                    sum.div_euclid(incident.len() as i64) as i32
                }
            };
            // Bed centres and shared submerged edges preserve connected channels and confluences.
            if (gx % 2 == 1 && gy % 2 == 1) || incident.len() == xs.len() * ys.len() {
                let bed_sum: i64 = incident.iter().map(|&id| i64::from(water.bed[id])).sum();
                let bed_avg = bed_sum.div_euclid(incident.len() as i64) as i32;
                h = (level - 1).min(bed_avg);
            }
        }

        let result = BankVertex {
            x,
            y,
            h,
            level,
            bodies: incident.into_iter().map(|id| body[id]).collect(),
        };
        node_cache.insert(key, result.clone());
        result
    };

    let mut patch_mask = vec![false; body.len()];
    let mut intersections: BTreeMap<EdgeKey, BankVertex> = BTreeMap::new();

    for &cell in &candidates {
        patch_mask[cell] = true;
        let x = cell % cells;
        let y = cell / cells;
        let mut source = if body[cell] >= 0 { cell as i32 } else { -1i32 };
        let mut best = i32::MAX;
        if source < 0 {
            for dy in -1..=1isize {
                for dx in -1..=1isize {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    if nx < 0 || ny < 0 || nx >= cells as isize || ny >= cells as isize {
                        continue;
                    }
                    let id = (ny as usize) * cells + (nx as usize);
                    if body[id] < 0 {
                        continue;
                    }
                    let d = (dx * dx + dy * dy) as i32;
                    if d < best || (d == best && (id as i32) < source) {
                        source = id as i32;
                        best = d;
                    }
                }
            }
        }
        let source_u = source as usize;
        let owner = body[source_u];
        let is_lake = water.bodies[owner as usize].kind == WaterBodyKind::Lake;
        let ring: Vec<BankVertex> = PATCH_RING
            .iter()
            .map(|&(dx, dy)| get_node(2 * x + dx, 2 * y + dy))
            .collect();
        let centre = get_node(2 * x + 1, 2 * y + 1);
        let mut ground = Vec::new();
        let mut wet = Vec::new();
        let mut shore = Vec::new();

        for i in 0..8 {
            let mut triangle = [centre.clone(), ring[i].clone(), ring[(i + 1) % 8].clone()];
            if is_lake {
                let spill = water.level[source_u];
                for p in &mut triangle {
                    p.level = spill;
                }
            }
            let connected = body[cell] >= 0
                || triangle
                    .iter()
                    .any(|p| p.h < p.level && p.bodies.contains(&owner));
            let any_wet = triangle.iter().any(|p| p.h < p.level);
            if !any_wet {
                push_triangles(&triangle, &mut ground, false);
                continue;
            }
            let submerged = clipped(&triangle, true, &mut intersections);
            let dry = clipped(&triangle, false, &mut intersections);
            if connected {
                area2[owner as usize] += push_triangles(&submerged, &mut wet, true);
            }
            push_triangles(&submerged, &mut ground, false);
            push_triangles(&dry, &mut ground, false);
            if !connected {
                continue;
            }
            let edge: Vec<&BankVertex> = submerged.iter().filter(|p| p.h == p.level).collect();
            if edge.len() >= 2 {
                let a = edge[0];
                let b = edge[edge.len() - 1];
                if a.x != b.x || a.y != b.y {
                    let segment = ShoreSegment {
                        id: cell * 8 + i,
                        cell,
                        wet_cell: source_u,
                        body: owner,
                        a: a.clone(),
                        b: b.clone(),
                    };
                    segments.insert(segment.id, segment.clone());
                    shore.push(segment);
                }
            }
        }

        patches.insert(
            cell,
            BankPatch {
                ground,
                water: wet,
                body: owner,
                segments: shore,
            },
        );
    }

    let mut geometry = BankGeometry {
        cells,
        cell_cm,
        body,
        patch_mask,
        patches,
        segments,
        area2,
        blocked,
    };

    // Static centre-to-centre edge safety is independent of what any person has learned.
    let mut initial_blocked: BTreeMap<usize, u16> = BTreeMap::new();
    for &cell in &candidates {
        let x = cell % cells;
        let y = cell / cells;
        let cx = (x as i32) * cell_cm.0 + half;
        let cy = (y as i32) * cell_cm.0 + half;
        if bank_water_height(&geometry, PointCm::new(Cm(cx), Cm(cy)), Some(&water.level)).is_some()
        {
            continue;
        }
        let mut mask = 0u16;
        for dy in -1..=1isize {
            for dx in -1..=1isize {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                if nx < 0
                    || ny < 0
                    || nx >= cells as isize
                    || ny >= cells as isize
                    || geometry.body[(ny as usize) * cells + (nx as usize)] >= 0
                {
                    continue;
                }
                let ncx = (nx as i32) * cell_cm.0 + half;
                let ncy = (ny as i32) * cell_cm.0 + half;
                let mut wet_edge = false;
                'offsets: for ox in -1..=1 {
                    for oy in -1..=1 {
                        if bank_segment_wet(
                            &geometry,
                            PointCm::new(Cm(cx + ox), Cm(cy + oy)),
                            PointCm::new(Cm(ncx + ox), Cm(ncy + oy)),
                        ) {
                            wet_edge = true;
                            break 'offsets;
                        }
                    }
                }
                if wet_edge {
                    mask |= 1u16 << ((dy + 1) * 3 + dx + 1);
                }
            }
        }
        if mask != 0 {
            initial_blocked.insert(cell, mask);
        }
    }

    let mut symmetric_blocked = initial_blocked.clone();
    for (cell, mask) in initial_blocked {
        let x = cell % cells;
        let y = cell / cells;
        for dy in -1..=1isize {
            for dx in -1..=1isize {
                if (mask & (1u16 << ((dy + 1) * 3 + dx + 1))) == 0 {
                    continue;
                }
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                if nx >= 0 && ny >= 0 && nx < cells as isize && ny < cells as isize {
                    let other = (ny as usize) * cells + (nx as usize);
                    let bit = 1u16 << ((1 - dy) * 3 + 1 - dx);
                    *symmetric_blocked.entry(other).or_insert(0) |= bit;
                }
            }
        }
    }
    geometry.blocked = symmetric_blocked;
    geometry
}

#[inline]
fn in_triangle(data: &[i32], i: usize, p: PointCm) -> bool {
    let ax = data[i];
    let ay = data[i + 1];
    let bx = data[i + 3];
    let by = data[i + 4];
    let cx = data[i + 6];
    let cy = data[i + 7];
    let s = cross_xy(ax, ay, bx, by, p.x.0, p.y.0);
    let t = cross_xy(bx, by, cx, cy, p.x.0, p.y.0);
    let u = cross_xy(cx, cy, ax, ay, p.x.0, p.y.0);
    (s >= 0 && t >= 0 && u >= 0) || (s <= 0 && t <= 0 && u <= 0)
}

/// Exact rational plane height `(numerator, positive_denominator)` inside a packed triangle strip.
pub fn triangle_height_exact(data: &[i32], x: i32, y: i32) -> Option<(i128, i128)> {
    let p = PointCm::new(Cm(x), Cm(y));
    let mut i = 0usize;
    while i + 8 < data.len() {
        if in_triangle(data, i, p) {
            let ax = data[i];
            let ay = data[i + 1];
            let bx = data[i + 3];
            let by = data[i + 4];
            let cx = data[i + 6];
            let cy = data[i + 7];
            let total = cross_xy(ax, ay, bx, by, cx, cy);
            if total != 0 {
                let num = cross_xy(x, y, bx, by, cx, cy) * i128::from(data[i + 2])
                    + cross_xy(ax, ay, x, y, cx, cy) * i128::from(data[i + 5])
                    + cross_xy(ax, ay, bx, by, x, y) * i128::from(data[i + 8]);
                return Some(if total < 0 {
                    (-num, -total)
                } else {
                    (num, total)
                });
            }
        }
        i += 9;
    }
    None
}

/// Floored integer height at `(x, y)` inside a packed triangle strip.
pub fn triangle_height(data: &[i32], x: i32, y: i32) -> Option<i32> {
    let (num, den) = triangle_height_exact(data, x, y)?;
    Some(num.div_euclid(den) as i32)
}

#[inline]
fn cell_at(g: &BankGeometry, p: PointCm) -> usize {
    let cells = g.cells as i32;
    let col = p.x.0.div_euclid(g.cell_cm.0).clamp(0, cells - 1) as usize;
    let row = p.y.0.div_euclid(g.cell_cm.0).clamp(0, cells - 1) as usize;
    row * g.cells + col
}

/// Water surface height at `p`, floored to whole cm, or `None` on dry ground.
pub fn bank_water_height(g: &BankGeometry, p: PointCm, levels: Option<&[i32]>) -> Option<i32> {
    let cell = cell_at(g, p);
    if let Some(patch) = g.patches.get(&cell) {
        return triangle_height(&patch.water, p.x.0, p.y.0);
    }
    if g.body[cell] >= 0 {
        Some(levels.map_or(0, |lv| lv[cell]))
    } else {
        None
    }
}

fn segments_intersect(a: PointCm, b: PointCm, cx: i32, cy: i32, dx: i32, dy: i32) -> bool {
    if a.x.0.max(b.x.0) < cx.min(dx)
        || cx.max(dx) < a.x.0.min(b.x.0)
        || a.y.0.max(b.y.0) < cy.min(dy)
        || cy.max(dy) < a.y.0.min(b.y.0)
    {
        return false;
    }
    let d1 = cross_xy(a.x.0, a.y.0, b.x.0, b.y.0, cx, cy).signum();
    let d2 = cross_xy(a.x.0, a.y.0, b.x.0, b.y.0, dx, dy).signum();
    let d3 = cross_xy(cx, cy, dx, dy, a.x.0, a.y.0).signum();
    let d4 = cross_xy(cx, cy, dx, dy, b.x.0, b.y.0).signum();
    d1 * d2 <= 0 && d3 * d4 <= 0
}

fn wet_in_cell(g: &BankGeometry, cell: usize, a: PointCm, b: PointCm) -> bool {
    if !g.patch_mask[cell] {
        return g.body[cell] >= 0;
    }
    let data = &g.patches[&cell].water;
    let mut i = 0usize;
    while i + 8 < data.len() {
        if in_triangle(data, i, a) || in_triangle(data, i, b) {
            return true;
        }
        for e in 0..3 {
            let j = i + 3 * e;
            let k = i + 3 * ((e + 1) % 3);
            if segments_intersect(a, b, data[j], data[j + 1], data[k], data[k + 1]) {
                return true;
            }
        }
        i += 9;
    }
    false
}

/// Supercover traversal testing only the water triangles in cells touched by segment `(a, b)`.
pub fn bank_segment_wet(g: &BankGeometry, a: PointCm, b: PointCm) -> bool {
    let c = i64::from(g.cell_cm.0);
    let dx = i64::from(b.x.0) - i64::from(a.x.0);
    let dy = i64::from(b.y.0) - i64::from(a.y.0);
    let sx = dx.signum();
    let sy = dy.signum();
    let ax = dx.abs();
    let ay = dy.abs();
    let mut x = i64::from(a.x.0).div_euclid(c);
    let mut y = i64::from(a.y.0).div_euclid(c);
    let ex = i64::from(b.x.0).div_euclid(c);
    let ey = i64::from(b.y.0).div_euclid(c);
    let mut tx = if sx > 0 {
        (x + 1) * c - i64::from(a.x.0)
    } else {
        i64::from(a.x.0) - x * c
    };
    let mut ty = if sy > 0 {
        (y + 1) * c - i64::from(a.y.0)
    } else {
        i64::from(a.y.0) - y * c
    };
    let wet = |i: i64, j: i64| -> bool {
        i >= 0
            && j >= 0
            && i < g.cells as i64
            && j < g.cells as i64
            && wet_in_cell(g, (j as usize) * g.cells + (i as usize), a, b)
    };
    for _ in 0..=(2 * g.cells + 2) {
        if wet(x, y)
            || (dx == 0 && i64::from(a.x.0).rem_euclid(c) == 0 && wet(x - 1, y))
            || (dy == 0 && i64::from(a.y.0).rem_euclid(c) == 0 && wet(x, y - 1))
        {
            return true;
        }
        if x == ex && y == ey {
            return false;
        }
        let px = if dx != 0 {
            Some(i128::from(tx) * i128::from(ay))
        } else {
            None
        };
        let py = if dy != 0 {
            Some(i128::from(ty) * i128::from(ax))
        } else {
            None
        };
        match (px, py) {
            (Some(pxv), Some(pyv)) if pxv == pyv => {
                if wet(x + sx, y) || wet(x, y + sy) {
                    return true;
                }
                x += sx;
                y += sy;
                tx += c;
                ty += c;
            }
            (Some(pxv), Some(pyv)) if pxv < pyv => {
                x += sx;
                tx += c;
            }
            (Some(_), None) => {
                x += sx;
                tx += c;
            }
            _ => {
                y += sy;
                ty += c;
            }
        }
    }
    true
}

/// Exact test whether squared distance from `p` to segment `(ax, ay)-(bx, by)` is `<= r_sq`.
#[inline]
pub(crate) fn point_segment_dist_sq_le(
    px: i32,
    py: i32,
    ax: i32,
    ay: i32,
    bx: i32,
    by: i32,
    r_sq: u128,
) -> bool {
    let dx = i128::from(bx - ax);
    let dy = i128::from(by - ay);
    let len_sq = dx * dx + dy * dy;
    let apx = i128::from(px - ax);
    let apy = i128::from(py - ay);
    let proj = apx * dx + apy * dy;
    if len_sq == 0 || proj <= 0 {
        return (apx * apx + apy * apy) as u128 <= r_sq;
    }
    if proj >= len_sq {
        let bpx = i128::from(px - bx);
        let bpy = i128::from(py - by);
        return (bpx * bpx + bpy * bpy) as u128 <= r_sq;
    }
    let cr = cross_xy(ax, ay, bx, by, px, py).unsigned_abs();
    let len_u = len_sq as u128;
    // Exact comparison cr^2 / len_u <= r_sq.
    let rhs = match r_sq.checked_mul(len_u) {
        Some(v) => v,
        None => return true,
    };
    match cr.checked_mul(cr) {
        Some(lhs) => lhs <= rhs,
        None => {
            // Fallback for extreme coordinates: compare integer quotients first.
            let q1 = cr / len_u;
            let q2 = r_sq / cr;
            q1 < q2
                || (q1 == q2 && {
                    let r1 = cr % len_u;
                    (r1 * cr) / len_u <= r_sq - q1 * cr
                })
        }
    }
}

/// True when any water triangle or wet cell lies within radius `r` of `p`.
pub fn bank_circle_wet(g: &BankGeometry, p: PointCm, r: Cm) -> bool {
    let c = i64::from(g.cell_cm.0);
    let ri = i64::from(r.0);
    let r_sq = (ri * ri) as u128;
    let cells = g.cells as i64;
    let y0 = 0.max((i64::from(p.y.0) - ri + c - 1).div_euclid(c) - 1);
    let y1 = (cells - 1).min((i64::from(p.y.0) + ri).div_euclid(c));
    let x0 = 0.max((i64::from(p.x.0) - ri + c - 1).div_euclid(c) - 1);
    let x1 = (cells - 1).min((i64::from(p.x.0) + ri).div_euclid(c));

    for y in y0..=y1 {
        for x in x0..=x1 {
            let cell = (y as usize) * g.cells + (x as usize);
            if !g.patch_mask[cell] {
                if g.body[cell] >= 0 {
                    let cx = i64::from(p.x.0).clamp(x * c, (x + 1) * c);
                    let cy = i64::from(p.y.0).clamp(y * c, (y + 1) * c);
                    let dx = i64::from(p.x.0) - cx;
                    let dy = i64::from(p.y.0) - cy;
                    if (dx * dx + dy * dy) as u128 <= r_sq {
                        return true;
                    }
                }
                continue;
            }
            let data = &g.patches[&cell].water;
            let mut i = 0usize;
            while i + 8 < data.len() {
                if in_triangle(data, i, p) {
                    return true;
                }
                for e in 0..3 {
                    let j = i + 3 * e;
                    let k = i + 3 * ((e + 1) % 3);
                    if point_segment_dist_sq_le(
                        p.x.0,
                        p.y.0,
                        data[j],
                        data[j + 1],
                        data[k],
                        data[k + 1],
                        r_sq,
                    ) {
                        return true;
                    }
                }
                i += 9;
            }
        }
    }
    false
}

/// Computes a dry approach point to a shoreline contour, or `None` if blocked or too steep.
pub fn bank_approach(
    g: &BankGeometry,
    segment: &ShoreSegment,
    reach_cm: Cm,
    max_height_cm: Cm,
    height: impl Fn(i32, i32) -> i32,
    body_id: i32,
    minute: Minute,
) -> Option<BankApproach> {
    let dx = i128::from(segment.b.x - segment.a.x);
    let dy = i128::from(segment.b.y - segment.a.y);
    let len_sq = (dx * dx + dy * dy) as u128;
    let length = len_sq.isqrt() as i128;
    if length == 0 || reach_cm.0 <= 0 {
        return None;
    }
    let inset = i128::from(50.min(reach_cm.0));
    let mx = i128::from(segment.a.x + segment.b.x);
    let my = i128::from(segment.a.y + segment.b.y);
    let level2 = i128::from(segment.a.level) + i128::from(segment.b.level);
    let size = (g.cells as i32) * g.cell_cm.0;
    let reach_sq = (i128::from(reach_cm.0) * i128::from(reach_cm.0)) as u128;

    for sign in [1i128, -1i128] {
        let x = round_div_half_up(mx * length - 2 * sign * dy * inset, 2 * length) as i32;
        let y = round_div_half_up(my * length + 2 * sign * dx * inset, 2 * length) as i32;
        if x < 0 || y < 0 || x >= size || y >= size {
            continue;
        }
        let pt = PointCm::new(Cm(x), Cm(y));
        if bank_circle_wet(g, pt, Cm(1))
            || !point_segment_dist_sq_le(
                x,
                y,
                segment.a.x,
                segment.a.y,
                segment.b.x,
                segment.b.y,
                reach_sq,
            )
            || 2 * i128::from(height(x, y)) - level2 > 2 * i128::from(max_height_cm.0)
        {
            continue;
        }
        return Some(BankApproach {
            id: segment.id,
            segment_id: segment.id,
            body_id,
            wet_cell: segment.wet_cell,
            dry_cell: cell_at(g, pt),
            x,
            y,
            minute,
        });
    }
    None
}

/// Independent structural checks for immutable bank geometry.
pub fn bank_violations(g: &BankGeometry, water: &WaterGrid) -> Vec<String> {
    let mut errors = Vec::new();
    let mut areas = vec![0i128; water.bodies.len()];
    let cell_cm = i128::from(g.cell_cm.0);

    for cell in 0..g.body.len() {
        let Some(patch) = g.patches.get(&cell) else {
            if g.body[cell] >= 0 {
                areas[g.body[cell] as usize] += 2 * cell_cm * cell_cm;
            }
            continue;
        };
        if patch.body < 0 || (patch.body as usize) >= areas.len() {
            errors.push("Invalid bank body".to_string());
            continue;
        }
        let x0 = ((cell % g.cells) as i32) * g.cell_cm.0;
        let y0 = ((cell / g.cells) as i32) * g.cell_cm.0;
        let x1 = x0 + g.cell_cm.0;
        let y1 = y0 + g.cell_cm.0;
        for data in [&patch.ground, &patch.water] {
            if data.len() % 9 != 0 {
                errors.push("Incomplete bank triangle".to_string());
            }
            let mut i = 0usize;
            while i + 2 < data.len() {
                if data[i] < x0 || data[i] > x1 || data[i + 1] < y0 || data[i + 1] > y1 {
                    errors.push("Bank triangle outside its patch".to_string());
                }
                i += 3;
            }
        }
        let body_info = &water.bodies[patch.body as usize];
        let mut i = 0usize;
        while i + 8 < patch.water.len() {
            let d = &patch.water;
            let area = cross_xy(d[i], d[i + 1], d[i + 3], d[i + 4], d[i + 6], d[i + 7]).abs();
            if area == 0 {
                errors.push("Degenerate wet triangle".to_string());
            }
            areas[patch.body as usize] += area;
            if body_info.kind == WaterBodyKind::Lake {
                let spill = water.level[body_info.cells[0]];
                for offset in [2usize, 5, 8] {
                    if d[i + offset] != spill {
                        errors.push("Uneven lake contour".to_string());
                    }
                }
            }
            i += 9;
        }
        for segment in &patch.segments {
            if g.segments.get(&segment.id) != Some(segment)
                || segment.cell != cell
                || segment.id < cell * 8
                || segment.id >= cell * 8 + 8
                || water.body[segment.wet_cell] != patch.body
            {
                errors.push("Invalid shore segment identity".to_string());
            }
            for p in [&segment.a, &segment.b] {
                let exact_match = triangle_height_exact(&patch.ground, p.x, p.y)
                    .is_some_and(|(num, den)| num == i128::from(p.level) * den);
                if !exact_match {
                    errors.push(format!(
                        "Shore {} at {},{}: ground {:?}, water {}",
                        segment.id,
                        p.x,
                        p.y,
                        triangle_height(&patch.ground, p.x, p.y),
                        p.level
                    ));
                }
            }
        }
    }

    for (body_idx, &area) in areas.iter().enumerate() {
        if area != g.area2[body_idx] || water.bodies[body_idx].area_m2 != (area / 20_000) as i64 {
            errors.push("Invalid continuous water area".to_string());
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::water::derive_water;

    fn bowl() -> (WaterGrid, Vec<i32>, BankGeometry) {
        let cells = 5usize;
        let cell_cm = Cm(500);
        let mut corners = vec![200i32; 36];
        corners[2] = 0;
        for y in 2..=3 {
            for x in 2..=3 {
                corners[y * 6 + x] = -200;
            }
        }
        let mut centres = vec![0i32; 25];
        for y in 0..5 {
            for x in 0..5 {
                centres[y * 5 + x] = (corners[y * 6 + x]
                    + corners[y * 6 + x + 1]
                    + corners[(y + 1) * 6 + x]
                    + corners[(y + 1) * 6 + x + 1])
                    .div_euclid(4);
            }
        }
        let water = derive_water(cells, cell_cm, &centres, 1_000_000, Cm(80)).expect("bowl water");
        let shore = build_banks(&water, &corners);
        (water, corners, shore)
    }

    #[test]
    fn clips_level_lake_with_diagonal_shared_centimetre_contours() {
        let (water, corners, shore) = bowl();
        assert_eq!(build_banks(&water, &corners), shore);
        assert!(!shore.segments.is_empty());
        assert!(
            shore
                .segments
                .values()
                .any(|s| s.a.x != s.b.x && s.a.y != s.b.y)
        );
        for (&cell, patch) in &shore.patches {
            let level = water.level[water.bodies[patch.body as usize].cells[0]];
            let mut i = 2usize;
            while i < patch.water.len() {
                assert_eq!(patch.water[i], level);
                i += 3;
            }
            for segment in &patch.segments {
                assert_eq!(
                    triangle_height(&patch.ground, segment.a.x, segment.a.y),
                    Some(segment.a.h)
                );
                assert_eq!(segment.a.h, segment.a.level);
                assert!(segment.id >= cell * 8);
            }
        }
    }

    #[test]
    fn uses_same_water_for_point_segment_and_footprint_collision() {
        let (_, _, shore) = bowl();
        assert!(bank_water_height(&shore, PointCm::new(Cm(1_250), Cm(1_250)), None).is_some());
        assert!(bank_segment_wet(
            &shore,
            PointCm::new(Cm(0), Cm(1_250)),
            PointCm::new(Cm(2_500), Cm(1_250))
        ));
        assert!(!bank_segment_wet(
            &shore,
            PointCm::new(Cm(10), Cm(10)),
            PointCm::new(Cm(2_490), Cm(10))
        ));
        assert!(bank_circle_wet(
            &shore,
            PointCm::new(Cm(1_250), Cm(1_250)),
            Cm(1)
        ));
        assert!(!bank_circle_wet(
            &shore,
            PointCm::new(Cm(10), Cm(10)),
            Cm(1)
        ));
    }

    #[test]
    fn checks_polygon_areas_and_rejects_broken_contour_records() {
        let (mut water, _, mut shore) = bowl();
        for (body, &area) in shore.area2.iter().enumerate() {
            water.bodies[body].area_m2 = (area / 20_000) as i64;
        }
        assert!(bank_violations(&shore, &water).is_empty());

        let target_cell = *shore
            .patches
            .iter()
            .find(|(_, p)| !p.water.is_empty())
            .expect("wet patch")
            .0;
        shore.patches.get_mut(&target_cell).expect("patch").water[0] += 10_000;
        assert!(
            bank_violations(&shore, &water)
                .iter()
                .any(|e| e.contains("outside its patch"))
        );
    }

    #[test]
    fn keeps_cut_river_connected_through_junction_and_open_outlet() {
        let cells = 5usize;
        let mut bed = vec![0i32; 25];
        for y in 0..5 {
            for x in 0..5 {
                bed[y * 5 + x] = (4 - y as i32) * 50 + if x == 2 { 0 } else { 100 };
            }
        }
        let water = derive_water(cells, Cm(500), &bed, 50, Cm(80)).expect("river water");
        let mut corners = vec![0i32; 36];
        for y in 0..=5 {
            for x in 0..=5 {
                corners[y * 6 + x] = bed[y.min(4) * 5 + x.min(4)];
            }
        }
        let shore = build_banks(&water, &corners);
        assert!(water.bodies.iter().any(|b| b.kind == WaterBodyKind::River));
        let mut connections = 0usize;
        for id in 0..25 {
            if water.body[id] < 0 {
                continue;
            }
            let px = (id % 5) as i32 * 500 + 250;
            let py = (id / 5) as i32 * 500 + 250;
            assert!(bank_water_height(&shore, PointCm::new(Cm(px), Cm(py)), None).is_some());
            let next = water.parent[id];
            if next >= 0 && water.body[next as usize] >= 0 {
                let nu = next as usize;
                let qx = (nu % 5) as i32 * 500 + 250;
                let qy = (nu / 5) as i32 * 500 + 250;
                for t in [1, 2, 3] {
                    let sx = px + ((qx - px) * t) / 4;
                    let sy = py + ((qy - py) * t) / 4;
                    assert!(
                        bank_water_height(&shore, PointCm::new(Cm(sx), Cm(sy)), None).is_some()
                    );
                }
                connections += 1;
            }
        }
        assert!(connections > 0);
    }
}
