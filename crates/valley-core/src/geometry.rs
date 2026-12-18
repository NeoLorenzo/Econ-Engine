//! Exact integer geometry helpers ported from `archive/ts-browser-life19:src/valley/geometry.ts`
//! plus square-spiral hearth ring geometry from `config.ts`.

use crate::units::{Cm, PointCm, Seconds};

/// Exact floor integer square root (`floor(sqrt(n))`).
#[inline]
pub const fn isqrt_u64(n: u64) -> u64 {
    n.isqrt()
}

/// Exact floor integer square root for non-negative `i64`.
#[inline]
pub fn isqrt_i64(n: i64) -> i64 {
    assert!(n >= 0, "isqrt_i64 requires a non-negative integer");
    (n as u64).isqrt() as i64
}

/// Squared Euclidean distance between two centimetre points in overflow-safe `u64`.
#[inline]
pub const fn distance_sq_xy(ax: i32, ay: i32, bx: i32, by: i32) -> u64 {
    let dx = (ax as i64) - (bx as i64);
    let dy = (ay as i64) - (by as i64);
    ((dx * dx) + (dy * dy)) as u64
}

/// Squared Euclidean distance between two [`PointCm`] coordinates.
#[inline]
pub const fn distance_sq(a: PointCm, b: PointCm) -> u64 {
    distance_sq_xy(a.x.0, a.y.0, b.x.0, b.y.0)
}

/// Straight-line distance rounded down to whole centimetres.
#[inline]
pub const fn distance(a: PointCm, b: PointCm) -> Cm {
    Cm(distance_sq(a, b).isqrt() as i32)
}

/// Straight-line distance rounded up to whole centimetres.
#[inline]
pub const fn distance_up(a: PointCm, b: PointCm) -> Cm {
    let sq = distance_sq(a, b);
    let root = sq.isqrt();
    if root * root == sq {
        Cm(root as i32)
    } else {
        Cm((root + 1) as i32)
    }
}

/// Whole seconds to walk `dist` at `walk_cm_per_second`, rounded up (`ceil(dist / speed)`).
#[inline]
pub fn walk_seconds(dist: Cm, walk_cm_per_second: Cm) -> Seconds {
    assert!(dist.0 >= 0, "walk distance must not be negative");
    assert!(walk_cm_per_second.0 > 0, "walking speed must be positive");
    let d = i64::from(dist.0);
    let speed = i64::from(walk_cm_per_second.0);
    if d == 0 {
        Seconds::ZERO
    } else {
        Seconds((d + speed - 1) / speed)
    }
}

/// Moves from `from` towards `to` by at most `step` centimetres, truncating toward zero so it never overshoots.
pub const fn step_towards(from: PointCm, to: PointCm, step: Cm) -> PointCm {
    let d = distance(from, to);
    if d.0 <= step.0 || d.0 == 0 {
        return to;
    }
    let dx = (to.x.0 as i64) - (from.x.0 as i64);
    let dy = (to.y.0 as i64) - (from.y.0 as i64);
    let step64 = step.0 as i64;
    let d64 = d.0 as i64;
    PointCm::new(
        Cm(from.x.0 + ((dx * step64) / d64) as i32),
        Cm(from.y.0 + ((dy * step64) / d64) as i32),
    )
}

/// Returns the first `count` points of the square spiral round a camp flag:
/// 8 points on ring 1, 16 on ring 2, and `8 * k` on ring `k`.
pub fn spiral_offsets(count: usize) -> Vec<(i32, i32)> {
    let mut points = Vec::with_capacity(count);
    let mut ring = 1i32;
    while points.len() < count {
        for x in -ring..=ring {
            points.push((x, -ring));
        }
        for y in (-ring + 1)..=ring {
            points.push((ring, y));
        }
        for x in (-ring..ring).rev() {
            points.push((x, ring));
        }
        for y in (-ring + 1..ring).rev() {
            points.push((-ring, y));
        }
        ring += 1;
    }
    points.truncate(count);
    points
}

/// Point `slot` (0-indexed) of the square spiral round a camp flag.
pub fn spiral_offset(slot: usize) -> (i32, i32) {
    let mut remaining = slot;
    let mut ring = 1i32;
    loop {
        let side = (2 * ring) as usize;
        let per_ring = 4 * side;
        if remaining < per_ring {
            return if remaining <= side {
                (-ring + remaining as i32, -ring)
            } else if remaining <= 2 * side {
                (ring, -ring + (remaining - side) as i32)
            } else if remaining <= 3 * side {
                (ring - (remaining - 2 * side) as i32, ring)
            } else {
                (-ring, ring - (remaining - 3 * side) as i32)
            };
        }
        remaining -= per_ring;
        ring += 1;
    }
}

/// The square spiral ring (starting at 1) containing `slot`.
#[inline]
pub fn ring_of(slot: usize) -> i32 {
    let (dx, dy) = spiral_offset(slot);
    dx.abs().max(dy.abs())
}

/// Slot `slot` round a camp flag projected onto circle `ring * hut_ring_cm`, exact across platforms.
pub fn ring_offset(hut_ring_cm: Cm, slot: usize) -> PointCm {
    let (dx, dy) = spiral_offset(slot);
    let radius = i128::from(ring_of(slot)) * i128::from(hut_ring_cm.0);
    let sq = u128::try_from(i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy))
        .expect("non-negative squared norm");
    let length = (sq * 100_000_000u128).isqrt() as i128;
    PointCm::new(
        Cm(((i128::from(dx) * radius * 10_000) / length) as i32),
        Cm(((i128::from(dy) * radius * 10_000) / length) as i32),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isqrt_and_distances_match_exact_integer_bounds() {
        assert_eq!(isqrt_u64(0), 0);
        assert_eq!(isqrt_u64(1), 1);
        assert_eq!(isqrt_u64(15), 3);
        assert_eq!(isqrt_u64(16), 4);
        assert_eq!(isqrt_i64(25), 5);

        let a = PointCm::new(Cm(0), Cm(0));
        let b = PointCm::new(Cm(300), Cm(400));
        assert_eq!(distance(a, b), Cm(500));
        assert_eq!(distance_up(a, b), Cm(500));

        let c = PointCm::new(Cm(100), Cm(100));
        assert_eq!(distance(a, c), Cm(141));
        assert_eq!(distance_up(a, c), Cm(142));
    }

    #[test]
    fn walk_seconds_and_step_towards_never_overshoot() {
        assert_eq!(walk_seconds(Cm(0), Cm(125)), Seconds(0));
        assert_eq!(walk_seconds(Cm(125), Cm(125)), Seconds(1));
        assert_eq!(walk_seconds(Cm(126), Cm(125)), Seconds(2));

        let start = PointCm::new(Cm(0), Cm(0));
        let goal = PointCm::new(Cm(300), Cm(400));
        assert_eq!(
            step_towards(start, goal, Cm(250)),
            PointCm::new(Cm(150), Cm(200))
        );
        assert_eq!(step_towards(start, goal, Cm(500)), goal);
        assert_eq!(step_towards(start, goal, Cm(900)), goal);
    }

    #[test]
    fn spiral_offsets_match_life19_square_spiral() {
        let points = spiral_offsets(9);
        assert_eq!(
            points,
            vec![
                (-1, -1),
                (0, -1),
                (1, -1),
                (1, 0),
                (1, 1),
                (0, 1),
                (-1, 1),
                (-1, 0),
                (-2, -2),
            ]
        );
        for (idx, pt) in points.iter().enumerate() {
            assert_eq!(spiral_offset(idx), *pt);
        }
        assert_eq!(ring_of(0), 1);
        assert_eq!(ring_of(7), 1);
        assert_eq!(ring_of(8), 2);
        // Cardinal slot 1=(0,-1) sits directly at (0, -700); diagonal slot 0=(-1,-1) projects onto circle 700.
        assert_eq!(ring_offset(Cm(700), 1), PointCm::new(Cm(0), Cm(-700)));
        let diag = ring_offset(Cm(700), 0);
        assert_eq!(diag, PointCm::new(Cm(-494), Cm(-494)));
    }
}
