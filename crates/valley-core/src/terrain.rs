//! Immutable young-moraine landscape generation ported from
//! `archive/ts-browser-life19:src/valley/terrain.ts`, using pure integer arithmetic.

use crate::banks::{build_banks, triangle_height};
use crate::config::ValleyConfig;
use crate::geometry::distance_sq_xy;
use crate::rng::{mix_seed, normalize_seed, random_int};
use crate::units::Cm;
use crate::water::{WaterGrid, cardinal_cells, derive_water};

const TERRAIN_STREAM_SALT: u32 = 0x5445_5252;
const BROAD_STREAM_SALT: u32 = 0x4252_4f41;
const FLOW_STREAM_SALT: u32 = 0x464c_4f57;
const ZONE_STREAM_SALT: u32 = 0x5a4f_4e45;
const MORAINE_STREAM_SALT: u32 = 0x4d4f_5241;
const DRUMLIN_STREAM_SALT: u32 = 0x4452_554d;
const KAME_STREAM_SALT: u32 = 0x4b41_4d45;
const HUMMOCK_STREAM_SALT: u32 = 0x4855_4d4d;
const KETTLE_STREAM_SALT: u32 = 0x4b45_5454;
const VALLEY_STREAM_SALT: u32 = 0x5641_4c4c;
const MICRO_COARSE_STREAM_SALT: u32 = 0x4d43_524f;
const MICRO_FINE_STREAM_SALT: u32 = 0x4d46_494e;

const PROFILE_SCALE: u128 = 1_000_000;

const DIRECTIONS: [(i32, i32); 16] = [
    (1024, 0),
    (946, 392),
    (724, 724),
    (392, 946),
    (0, 1024),
    (-392, 946),
    (-724, 724),
    (-946, 392),
    (-1024, 0),
    (-946, -392),
    (-724, -724),
    (-392, -946),
    (0, -1024),
    (392, -946),
    (724, -724),
    (946, -392),
];

/// Surface type codes matching Life 19.
pub const GRASS: u8 = 0;
pub const DIRT: u8 = 1;
pub const STONE: u8 = 2;

/// Typed ground surface classification.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ground {
    Grass = GRASS,
    Dirt = DIRT,
    Stone = STONE,
}

impl Ground {
    #[inline]
    pub const fn from_code(code: u8) -> Self {
        match code {
            DIRT => Self::Dirt,
            STONE => Self::Stone,
            _ => Self::Grass,
        }
    }

    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Grass => "grass",
            Self::Dirt => "dirt",
            Self::Stone => "stone",
        }
    }
}

/// Elliptical mound or kettle lobe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandformLobe {
    pub x: i32,
    pub y: i32,
    pub radius_x: i32,
    pub radius_y: i32,
    pub height: i32,
    pub direction: u8,
}

/// Ridge or tunnel-valley polyline segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoraineSegment {
    pub from_x: i32,
    pub from_y: i32,
    pub to_x: i32,
    pub to_y: i32,
    pub left_width: i32,
    pub right_width: i32,
    pub height: i32,
    pub gap: bool,
}

/// Streamlined glacial drumlin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drumlin {
    pub x: i32,
    pub y: i32,
    pub length: i32,
    pub width: i32,
    pub height: i32,
    pub direction: u8,
}

/// Dead-ice kettle depression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kettle {
    pub x: i32,
    pub y: i32,
    pub radius: i32,
    pub depth: i32,
    pub lobes: Vec<LandformLobe>,
}

/// Landform zone mask kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerrainZoneKind {
    DrumlinField,
    DeadIce,
    TillPlain,
}

/// Coherent landform region mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerrainZone {
    pub kind: TerrainZoneKind,
    pub x: i32,
    pub y: i32,
    pub radius_x: i32,
    pub radius_y: i32,
}

/// Carved meltwater tunnel valley.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelValley {
    pub segments: Vec<MoraineSegment>,
}

/// Immutable valley height lattice, derived ground classes, hydrology, and landforms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terrain {
    pub water: WaterGrid,
    pub cell_cm: Cm,
    pub cells: usize,
    /// Heights at `(cells + 1) * (cells + 1)` lattice points, row-major, in whole cm.
    pub height: Vec<i32>,
    /// Ground code (`GRASS`, `DIRT`, `STONE`) of each cell before outcrops are laid on it.
    pub ground: Vec<u8>,
    pub flow_directions: Vec<u8>,
    pub flow_columns: usize,
    pub zones: Vec<TerrainZone>,
    pub moraines: Vec<Vec<MoraineSegment>>,
    pub drumlins: Vec<Drumlin>,
    pub kames: Vec<Vec<LandformLobe>>,
    pub hummocks: Vec<LandformLobe>,
    pub kettles: Vec<Kettle>,
    pub tunnel_valleys: Vec<TunnelValley>,
}

impl Terrain {
    /// Empty placeholder terrain used after simulation navigation and renderer backgrounds are built.
    pub fn empty() -> Self {
        Self {
            water: crate::water::WaterGrid::empty(),
            cell_cm: Cm(0),
            cells: 0,
            height: Vec::new(),
            ground: Vec::new(),
            flow_directions: Vec::new(),
            flow_columns: 0,
            zones: Vec::new(),
            moraines: Vec::new(),
            drumlins: Vec::new(),
            kames: Vec::new(),
            hummocks: Vec::new(),
            kettles: Vec::new(),
            tunnel_valleys: Vec::new(),
        }
    }
}

/// Failure when terrain landforms cannot be generated for a configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerrainError(pub String);

impl core::fmt::Display for TerrainError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

#[inline]
pub const fn derive_terrain_seed(seed: u32) -> u32 {
    normalize_seed(mix_seed(normalize_seed(seed) ^ TERRAIN_STREAM_SALT))
}

#[inline]
pub const fn derive_terrain_stream_seed(seed: u32, salt: u32) -> u32 {
    normalize_seed(mix_seed(derive_terrain_seed(seed) ^ salt))
}

struct StreamDraw {
    state: u32,
}

impl StreamDraw {
    fn new(seed: u32, salt: u32) -> Self {
        Self {
            state: derive_terrain_stream_seed(seed, salt),
        }
    }

    #[inline]
    fn int(&mut self, max_exclusive: u32) -> u32 {
        let (val, next) = random_int(self.state, max_exclusive);
        self.state = next;
        val
    }

    #[inline]
    fn between(&mut self, min: i32, max: i32) -> i32 {
        let span = u32::try_from(max - min + 1).expect("invalid range in draw_between");
        min + (self.int(span) as i32)
    }
}

/// Smoothstep or linear integer value noise in whole centimetres.
fn value_noise(
    rng: &mut StreamDraw,
    points: usize,
    wavelength: usize,
    amplitude: i32,
    centred: bool,
    smooth: bool,
) -> Vec<i32> {
    let lattice = (points - 1).div_ceil(wavelength) + 1;
    let mut values = vec![0i32; lattice * lattice];
    for val in &mut values {
        if centred {
            let span = u32::try_from(2 * amplitude + 1).expect("non-negative noise span");
            *val = (rng.int(span) as i32) - amplitude;
        } else {
            let span = u32::try_from(amplitude + 1).expect("non-negative noise span");
            *val = rng.int(span) as i32;
        }
    }

    let wl = wavelength as i128;
    let denominator = if smooth { wl * wl * wl } else { wl };
    let mut step = vec![0i128; wavelength + 1];
    for (t, slot) in step.iter_mut().enumerate() {
        let ti = t as i128;
        *slot = if smooth {
            ti * ti * (3 * wl - 2 * ti)
        } else {
            ti
        };
    }
    let lerp = |a: i32, b: i32, t: usize| -> i32 {
        a + ((i128::from(b - a) * step[t]).div_euclid(denominator)) as i32
    };

    let mut field = vec![0i32; points * points];
    for j in 0..points {
        let gy = (lattice - 2).min(j / wavelength);
        let ty = j - gy * wavelength;
        for i in 0..points {
            let gx = (lattice - 2).min(i / wavelength);
            let tx = i - gx * wavelength;
            let top = lerp(values[gy * lattice + gx], values[gy * lattice + gx + 1], tx);
            let bottom = lerp(
                values[(gy + 1) * lattice + gx],
                values[(gy + 1) * lattice + gx + 1],
                tx,
            );
            field[j * points + i] = lerp(top, bottom, ty);
        }
    }
    field
}

#[inline]
fn in_zone(zone: &TerrainZone, x: i32, y: i32) -> bool {
    let dx = i128::from(x - zone.x);
    let dy = i128::from(y - zone.y);
    let rx = i128::from(zone.radius_x);
    let ry = i128::from(zone.radius_y);
    dx * dx * ry * ry + dy * dy * rx * rx <= rx * rx * ry * ry
}

#[inline]
fn quadratic_lobe_contribution(
    along_scaled: i128,
    across_scaled: i128,
    rx_scaled: i128,
    ry_scaled: i128,
    height: i32,
) -> i32 {
    if rx_scaled <= 0 || ry_scaled <= 0 || height <= 0 {
        return 0;
    }
    let along2 = (along_scaled * along_scaled) as u128;
    let across2 = (across_scaled * across_scaled) as u128;
    let rx2 = (rx_scaled * rx_scaled) as u128;
    let ry2 = (ry_scaled * ry_scaled) as u128;
    let num = along2 * ry2 + across2 * rx2;
    let den = rx2 * ry2;
    if num >= den {
        return 0;
    }
    let q_a = (along2 * PROFILE_SCALE) / rx2;
    let q_b = (across2 * PROFILE_SCALE) / ry2;
    let rem = PROFILE_SCALE.saturating_sub(q_a + q_b);
    ((u128::from(height as u32) * rem * rem) / (PROFILE_SCALE * PROFILE_SCALE)) as i32
}

fn paint_lobe(field: &mut [i32], points: usize, cell_cm: i32, lobe: &LandformLobe) {
    let (ux, uy) = DIRECTIONS[lobe.direction as usize];
    let reach = lobe.radius_x.max(lobe.radius_y);
    let cells = (points - 1) as i32;
    let i0 = 0.max((lobe.x - reach + cell_cm - 1).div_euclid(cell_cm));
    let i1 = cells.min((lobe.x + reach).div_euclid(cell_cm));
    let j0 = 0.max((lobe.y - reach + cell_cm - 1).div_euclid(cell_cm));
    let j1 = cells.min((lobe.y + reach).div_euclid(cell_cm));
    let rx_s = i128::from(lobe.radius_x) * 1_024;
    let ry_s = i128::from(lobe.radius_y) * 1_024;

    for j in j0..=j1 {
        let dy = i128::from(j * cell_cm - lobe.y);
        for i in i0..=i1 {
            let dx = i128::from(i * cell_cm - lobe.x);
            let along = dx * i128::from(ux) + dy * i128::from(uy);
            let across = -dx * i128::from(uy) + dy * i128::from(ux);
            let contribution = quadratic_lobe_contribution(along, across, rx_s, ry_s, lobe.height);
            if contribution > 0 {
                let idx = (j as usize) * points + (i as usize);
                if contribution > field[idx] {
                    field[idx] = contribution;
                }
            }
        }
    }
}

fn paint_drumlin(field: &mut [i32], points: usize, cell_cm: i32, drumlin: &Drumlin) {
    let (ux, uy) = DIRECTIONS[drumlin.direction as usize];
    let cells = (points - 1) as i32;
    let reach = drumlin.length;
    let head = drumlin.length / 3;
    let tail = (2 * drumlin.length) / 3;
    let i0 = 0.max((drumlin.x - reach + cell_cm - 1).div_euclid(cell_cm));
    let i1 = cells.min((drumlin.x + reach).div_euclid(cell_cm));
    let j0 = 0.max((drumlin.y - reach + cell_cm - 1).div_euclid(cell_cm));
    let j1 = cells.min((drumlin.y + reach).div_euclid(cell_cm));
    // Scale by 2 so half_width = width / 2 stays an exact integer.
    let head_s = i128::from(head) * 2_048;
    let tail_s = i128::from(tail) * 2_048;
    let half_w_s = i128::from(drumlin.width) * 1_024;

    for j in j0..=j1 {
        let dy = i128::from(j * cell_cm - drumlin.y);
        for i in i0..=i1 {
            let dx = i128::from(i * cell_cm - drumlin.x);
            let along = 2 * (dx * i128::from(ux) + dy * i128::from(uy));
            let across = 2 * (-dx * i128::from(uy) + dy * i128::from(ux));
            let rx_s = if along < 0 { head_s } else { tail_s };
            let contribution =
                quadratic_lobe_contribution(along, across, rx_s, half_w_s, drumlin.height);
            if contribution > 0 {
                let idx = (j as usize) * points + (i as usize);
                if contribution > field[idx] {
                    field[idx] = contribution;
                }
            }
        }
    }
}

fn segment_distance_ratio(x: i32, y: i32, seg: &MoraineSegment) -> (u128, u128) {
    let dx = i128::from(seg.to_x - seg.from_x);
    let dy = i128::from(seg.to_y - seg.from_y);
    let len_sq = dx * dx + dy * dy;
    let apx = i128::from(x - seg.from_x);
    let apy = i128::from(y - seg.from_y);
    let proj = apx * dx + apy * dy;
    if len_sq == 0 || proj <= 0 {
        return ((apx * apx + apy * apy) as u128, 1);
    }
    if proj >= len_sq {
        let bpx = i128::from(x - seg.to_x);
        let bpy = i128::from(y - seg.to_y);
        return ((bpx * bpx + bpy * bpy) as u128, 1);
    }
    let cr = (dx * apy - dy * apx).unsigned_abs();
    (cr * cr, len_sq as u128)
}

fn paint_segments(
    field: &mut [i32],
    points: usize,
    cell_cm: i32,
    segments: &[MoraineSegment],
    subtract: bool,
) {
    let cells = (points - 1) as i32;
    for seg in segments {
        if seg.gap {
            continue;
        }
        let reach = seg.left_width.max(seg.right_width);
        let i0 = 0.max((seg.from_x.min(seg.to_x) - reach + cell_cm - 1).div_euclid(cell_cm));
        let i1 = cells.min((seg.from_x.max(seg.to_x) + reach).div_euclid(cell_cm));
        let j0 = 0.max((seg.from_y.min(seg.to_y) - reach + cell_cm - 1).div_euclid(cell_cm));
        let j1 = cells.min((seg.from_y.max(seg.to_y) + reach).div_euclid(cell_cm));
        let dx = i128::from(seg.to_x - seg.from_x);
        let dy = i128::from(seg.to_y - seg.from_y);

        for j in j0..=j1 {
            let y = j * cell_cm;
            for i in i0..=i1 {
                let x = i * cell_cm;
                let side = dx * i128::from(y - seg.from_y) - dy * i128::from(x - seg.from_x);
                let width = if side >= 0 {
                    seg.left_width
                } else {
                    seg.right_width
                };
                if width <= 0 || seg.height <= 0 {
                    continue;
                }
                let width_sq = u128::from(width as u32) * u128::from(width as u32);
                let (d2_num, d2_den) = segment_distance_ratio(x, y, seg);
                let limit = width_sq * d2_den;
                if d2_num >= limit {
                    continue;
                }
                let scaled_q_sq = (d2_num * (PROFILE_SCALE * PROFILE_SCALE)) / limit;
                let q_scaled = scaled_q_sq.isqrt();
                let rem = PROFILE_SCALE.saturating_sub(q_scaled);
                let contribution = if subtract || side >= 0 {
                    (u128::from(seg.height as u32) * rem * rem) / (PROFILE_SCALE * PROFILE_SCALE)
                } else {
                    (u128::from(seg.height as u32) * rem * rem * rem)
                        / (PROFILE_SCALE * PROFILE_SCALE * PROFILE_SCALE)
                } as i32;
                let idx = (j as usize) * points + (i as usize);
                if contribution > field[idx] {
                    field[idx] = contribution;
                }
            }
        }
    }
}

/// Generates one coherent glacial assemblage, derives ground surfaces, and builds water & banks.
pub fn generate_terrain(config: &ValleyConfig) -> Result<Terrain, TerrainError> {
    let cell_cm = config.terrain_cell_cm.0;
    let size = config.valley_size_cm.0;
    let cells = (size / cell_cm) as usize;
    let points = cells + 1;
    let camp = size / 2;

    let mut broad_rng = StreamDraw::new(config.seed, BROAD_STREAM_SALT);
    let broad = value_noise(
        &mut broad_rng,
        points,
        (config.relief_wavelength_cm.0 / cell_cm) as usize,
        config.relief_cm.0,
        false,
        true,
    );

    let flow_columns = (size + config.ice_flow_control_cm.0 - 1)
        .div_euclid(config.ice_flow_control_cm.0) as usize
        + 1;
    let mut flow_directions = vec![0u8; flow_columns * flow_columns];
    let mut flow_rng = StreamDraw::new(config.seed, FLOW_STREAM_SALT);
    let base_direction = flow_rng.int(16) as i32;
    let turn_span = u32::try_from(2 * config.ice_flow_turn_steps + 1).expect("turn steps >= 0");
    for slot in &mut flow_directions {
        let delta = (flow_rng.int(turn_span) as i32) - config.ice_flow_turn_steps;
        *slot = (base_direction + delta + 16).rem_euclid(16) as u8;
    }
    let direction_at = |x: i32, y: i32| -> u8 {
        let col =
            (flow_columns - 1).min(x.div_euclid(config.ice_flow_control_cm.0).max(0) as usize);
        let row =
            (flow_columns - 1).min(y.div_euclid(config.ice_flow_control_cm.0).max(0) as usize);
        flow_directions[row * flow_columns + col]
    };

    let mut zone_rng = StreamDraw::new(config.seed, ZONE_STREAM_SALT);
    let mut zones = vec![
        TerrainZone {
            kind: TerrainZoneKind::TillPlain,
            x: ((39 * i64::from(size)) / 50) as i32,
            y: ((39 * i64::from(size)) / 50) as i32,
            radius_x: ((21 * i64::from(size)) / 50) as i32,
            radius_y: ((3 * i64::from(size)) / 10) as i32,
        },
        TerrainZone {
            kind: TerrainZoneKind::DrumlinField,
            x: size / 2,
            y: size / 2,
            radius_x: size / 3,
            radius_y: size / 4,
        },
    ];
    let size_u = u32::try_from(size + 1).expect("valley size fits u32");
    zones.push(TerrainZone {
        kind: TerrainZoneKind::DrumlinField,
        x: zone_rng.int(size_u) as i32,
        y: zone_rng.int(size_u) as i32,
        radius_x: size / 4,
        radius_y: size / 5,
    });
    for _ in 0..config.hummock_cluster_count {
        zones.push(TerrainZone {
            kind: TerrainZoneKind::DeadIce,
            x: zone_rng.int(size_u) as i32,
            y: zone_rng.int(size_u) as i32,
            radius_x: size / 8,
            radius_y: size / 8,
        });
    }
    let till_plain = zones[0];
    let allowed = |x: i32, y: i32, kind: TerrainZoneKind| -> bool {
        !in_zone(&till_plain, x, y) && zones.iter().any(|z| z.kind == kind && in_zone(z, x, y))
    };

    let mut moraines = Vec::with_capacity(config.moraine_belt_count.max(0) as usize);
    let mut moraine_rng = StreamDraw::new(config.seed, MORAINE_STREAM_SALT);
    let offset_span = u32::try_from((2 * i64::from(size)) / 3 + 1).expect("offset span");
    let offset_half = ((i64::from(size)) / 3) as i32;
    let bend_limit = size / 8;
    for _ in 0..config.moraine_belt_count {
        let direction = (base_direction + 4 + (moraine_rng.int(3) as i32) - 1 + 16).rem_euclid(16);
        let (ux, uy) = DIRECTIONS[direction as usize];
        let (vx, vy) = (-uy, ux);
        let offset = (moraine_rng.int(offset_span) as i32) - offset_half;
        let spacing = moraine_rng.between(
            config.moraine_min_control_cm.0,
            config.moraine_max_control_cm.0,
        );
        let controls = ((3 * i64::from(size)) + i64::from(spacing) - 1)
            .div_euclid(i64::from(spacing)) as usize;
        let mut vertices = Vec::with_capacity(controls + 1);
        let mut bend = 0i32;
        let bend_span = u32::try_from(spacing / 2 + 1).expect("bend span");
        let bend_quarter = spacing / 4;
        for k in 0..=controls {
            let along =
                -i64::from(size) + (3 * i64::from(size) * (k as i64)).div_euclid(controls as i64);
            bend += (moraine_rng.int(bend_span) as i32) - bend_quarter;
            bend = bend.clamp(-bend_limit, bend_limit);
            let off = i64::from(offset + bend);
            let vx_p = i64::from(size / 2)
                + (i64::from(ux) * along + i64::from(vx) * off).div_euclid(1_024);
            let vy_p = i64::from(size / 2)
                + (i64::from(uy) * along + i64::from(vy) * off).div_euclid(1_024);
            vertices.push((vx_p as i32, vy_p as i32));
        }
        let mut segments = Vec::with_capacity(vertices.len().saturating_sub(1));
        for pair in vertices.windows(2) {
            let half = moraine_rng.between(
                config.moraine_min_half_width_cm.0,
                config.moraine_max_half_width_cm.0,
            );
            segments.push(MoraineSegment {
                from_x: pair[0].0,
                from_y: pair[0].1,
                to_x: pair[1].0,
                to_y: pair[1].1,
                left_width: half,
                right_width: cell_cm.max((i64::from(half) * 55 / 100) as i32),
                height: moraine_rng.between(
                    config.moraine_min_height_cm.0,
                    config.moraine_max_height_cm.0,
                ),
                gap: moraine_rng.int(5) == 0,
            });
        }
        moraines.push(segments);
    }

    let mut drumlins = Vec::with_capacity(config.drumlin_count.max(0) as usize);
    let mut drumlin_rng = StreamDraw::new(config.seed, DRUMLIN_STREAM_SALT);
    let add_drumlin = |rng: &mut StreamDraw, list: &mut Vec<Drumlin>, x: i32, y: i32| {
        let length = rng.between(
            config.drumlin_min_length_cm.0,
            config.drumlin_max_length_cm.0,
        );
        let max_width = config.drumlin_max_width_cm.0.min(
            (i64::from(length) * 1_000 / i64::from(config.drumlin_min_aspect_per_mille.0)) as i32,
        );
        let width = rng.between(
            config.drumlin_min_width_cm.0,
            config.drumlin_min_width_cm.0.max(max_width),
        );
        list.push(Drumlin {
            x,
            y,
            length,
            width,
            height: rng.between(
                config.drumlin_min_height_cm.0,
                config.drumlin_max_height_cm.0,
            ),
            direction: direction_at(x, y),
        });
    };

    let central_dir = direction_at(camp, camp);
    let (central_u, central_v) = DIRECTIONS[central_dir as usize];
    let central_count = config.drumlin_count.clamp(0, 12) as usize;
    for id in 0..central_count {
        let along = (((id / 3) as i64) * 2 - 3) * 9_000;
        let across = ((id % 3) as i64 - 1) * 16_000 + ((id / 3) as i64 % 2) * 4_000;
        let x = i64::from(camp)
            + (i64::from(central_u) * along - i64::from(central_v) * across).div_euclid(1_024);
        let y = i64::from(camp)
            + (i64::from(central_v) * along + i64::from(central_u) * across).div_euclid(1_024);
        add_drumlin(&mut drumlin_rng, &mut drumlins, x as i32, y as i32);
    }
    let drumlin_target = config.drumlin_count.max(0) as usize;
    for _ in 0..100_000 {
        if drumlins.len() >= drumlin_target {
            break;
        }
        let x = drumlin_rng.int(size_u) as i32;
        let y = drumlin_rng.int(size_u) as i32;
        if !allowed(x, y, TerrainZoneKind::DrumlinField) {
            continue;
        }
        add_drumlin(&mut drumlin_rng, &mut drumlins, x, y);
    }
    if drumlins.len() < drumlin_target {
        return Err(TerrainError(
            "The drumlins cannot all be placed".to_string(),
        ));
    }

    let make_irregular = |rng: &mut StreamDraw,
                          x: i32,
                          y: i32,
                          radius: i32,
                          height: i32,
                          count: usize|
     -> Vec<LandformLobe> {
        let mut lobes = Vec::with_capacity(count);
        let rad_u = u32::try_from(radius).expect("positive radius");
        let half_r = radius / 2;
        for _ in 0..count {
            let lx = x + (rng.int(rad_u) as i32) - half_r;
            let ly = y + (rng.int(rad_u) as i32) - half_r;
            let rx = (i64::from(radius) * i64::from(65 + rng.int(51) as i32) / 100) as i32;
            let ry = (i64::from(radius) * i64::from(65 + rng.int(51) as i32) / 100) as i32;
            let h = (i64::from(height) * i64::from(70 + rng.int(31) as i32) / 100) as i32;
            let dir = rng.int(16) as u8;
            lobes.push(LandformLobe {
                x: lx,
                y: ly,
                radius_x: rx,
                radius_y: ry,
                height: h,
                direction: dir,
            });
        }
        lobes
    };

    let mut kames = Vec::with_capacity(config.kame_count.max(0) as usize);
    let mut kame_rng = StreamDraw::new(config.seed, KAME_STREAM_SALT);
    let kame_target = config.kame_count.max(0) as usize;
    for _ in 0..100_000 {
        if kames.len() >= kame_target {
            break;
        }
        let x = kame_rng.int(size_u) as i32;
        let y = kame_rng.int(size_u) as i32;
        if !allowed(x, y, TerrainZoneKind::DeadIce) {
            continue;
        }
        let radius = kame_rng.between(config.kame_min_radius_cm.0, config.kame_max_radius_cm.0);
        let height = kame_rng.between(config.kame_min_height_cm.0, config.kame_max_height_cm.0);
        let count = 3 + kame_rng.int(3) as usize;
        kames.push(make_irregular(&mut kame_rng, x, y, radius, height, count));
    }

    let mut hummocks = Vec::with_capacity(config.hummock_count.max(0) as usize);
    let mut hummock_rng = StreamDraw::new(config.seed, HUMMOCK_STREAM_SALT);
    let hummock_target = config.hummock_count.max(0) as usize;
    for _ in 0..200_000 {
        if hummocks.len() >= hummock_target {
            break;
        }
        let x = hummock_rng.int(size_u) as i32;
        let y = hummock_rng.int(size_u) as i32;
        if !allowed(x, y, TerrainZoneKind::DeadIce) {
            continue;
        }
        let width =
            hummock_rng.between(config.hummock_min_width_cm.0, config.hummock_max_width_cm.0);
        let ry = (i64::from(width) * i64::from(65 + hummock_rng.int(36) as i32) / 100) as i32;
        let height = hummock_rng.between(
            config.hummock_min_height_cm.0,
            config.hummock_max_height_cm.0,
        );
        let dir = hummock_rng.int(16) as u8;
        hummocks.push(LandformLobe {
            x,
            y,
            radius_x: width,
            radius_y: ry,
            height,
            direction: dir,
        });
    }

    let mut kettles = Vec::new();
    let mut kettle_rng = StreamDraw::new(config.seed, KETTLE_STREAM_SALT);
    let mut add_kettles = |count: i32, min_r: i32, max_r: i32| {
        let target = count.max(0) as usize;
        let mut added = 0usize;
        for _ in 0..100_000 {
            if added >= target {
                break;
            }
            let x = kettle_rng.int(size_u) as i32;
            let y = kettle_rng.int(size_u) as i32;
            let radius = kettle_rng.between(min_r, max_r);
            let min_clear = i64::from(config.camp_clearing_cm.0 + radius);
            if !allowed(x, y, TerrainZoneKind::DeadIce)
                || distance_sq_xy(x, y, camp, camp) < (min_clear * min_clear) as u64
            {
                continue;
            }
            let depth = config.kettle_max_depth_cm.0.min(
                (i64::from(radius) * i64::from(config.kettle_depth_per_mille.0) / 1_000) as i32,
            );
            let lobe_count = 2 + kettle_rng.int(2) as usize;
            let lobes = make_irregular(&mut kettle_rng, x, y, radius, depth, lobe_count);
            kettles.push(Kettle {
                x,
                y,
                radius,
                depth,
                lobes,
            });
            added += 1;
        }
    };
    add_kettles(
        config.small_kettle_count,
        config.small_kettle_min_radius_cm.0,
        config.small_kettle_max_radius_cm.0,
    );
    add_kettles(
        config.large_kettle_count,
        config.large_kettle_min_radius_cm.0,
        config.large_kettle_max_radius_cm.0,
    );

    let mut tunnel_valleys = Vec::with_capacity(config.tunnel_valley_count.max(0) as usize);
    let mut valley_rng = StreamDraw::new(config.seed, VALLEY_STREAM_SALT);
    let step_span = u32::try_from(size / 5).expect("valley step span");
    let step_half = size / 10;
    for _ in 0..config.tunnel_valley_count {
        let x0 = valley_rng.int(size_u) as i32;
        let controls = 10 + valley_rng.int(6) as i64;
        let mut prev = (x0, -(size / 10));
        let mut segments = Vec::with_capacity(controls as usize);
        for k in 1..=controls {
            let nx = (prev.0 + (valley_rng.int(step_span) as i32) - step_half)
                .clamp(-(size / 4), ((5 * i64::from(size)) / 4) as i32);
            let ny = (-i64::from(size) * controls + 12 * i64::from(size) * k)
                .div_euclid(10 * controls) as i32;
            let width = valley_rng.between(
                config.tunnel_valley_min_width_cm.0,
                config.tunnel_valley_max_width_cm.0,
            );
            let right_w =
                (i64::from(width) * i64::from(70 + valley_rng.int(31) as i32) / 100) as i32;
            let depth = valley_rng.between(
                config.tunnel_valley_min_depth_cm.0,
                config.tunnel_valley_max_depth_cm.0,
            );
            segments.push(MoraineSegment {
                from_x: prev.0,
                from_y: prev.1,
                to_x: nx,
                to_y: ny,
                left_width: width,
                right_width: right_w,
                height: depth,
                gap: false,
            });
            prev = (nx, ny);
        }
        tunnel_valleys.push(TunnelValley { segments });
    }

    let n_pts = points * points;
    let mut moraine_height = vec![0i32; n_pts];
    for belt in &moraines {
        paint_segments(&mut moraine_height, points, cell_cm, belt, false);
    }
    let mut drumlin_height = vec![0i32; n_pts];
    for drumlin in &drumlins {
        paint_drumlin(&mut drumlin_height, points, cell_cm, drumlin);
    }
    let mut local_height = vec![0i32; n_pts];
    for kame in &kames {
        for lobe in kame {
            paint_lobe(&mut local_height, points, cell_cm, lobe);
        }
    }
    for hummock in &hummocks {
        paint_lobe(&mut local_height, points, cell_cm, hummock);
    }
    let mut kettle_depth = vec![0i32; n_pts];
    for kettle in &kettles {
        for lobe in &kettle.lobes {
            paint_lobe(&mut kettle_depth, points, cell_cm, lobe);
        }
    }
    let mut valley_depth = vec![0i32; n_pts];
    for valley in &tunnel_valleys {
        paint_segments(&mut valley_depth, points, cell_cm, &valley.segments, true);
    }

    let mut mc_rng = StreamDraw::new(config.seed, MICRO_COARSE_STREAM_SALT);
    let micro_coarse = value_noise(
        &mut mc_rng,
        points,
        (config.micro_coarse_wavelength_cm.0 / cell_cm) as usize,
        config.micro_coarse_amplitude_cm.0,
        true,
        false,
    );
    let mut mf_rng = StreamDraw::new(config.seed, MICRO_FINE_STREAM_SALT);
    let micro_fine = value_noise(
        &mut mf_rng,
        points,
        (config.micro_fine_wavelength_cm.0 / cell_cm) as usize,
        config.micro_fine_amplitude_cm.0,
        true,
        false,
    );

    let mut height = vec![0i32; n_pts];
    for idx in 0..n_pts {
        height[idx] = broad[idx]
            + moraine_height[idx]
            + drumlin_height[idx]
            + local_height[idx]
            + micro_coarse[idx]
            + micro_fine[idx]
            - kettle_depth[idx]
            - valley_depth[idx];
    }

    let mut centres = vec![0i32; cells * cells];
    for j in 0..cells {
        for i in 0..cells {
            let sum = i64::from(height[j * points + i])
                + i64::from(height[j * points + i + 1])
                + i64::from(height[(j + 1) * points + i])
                + i64::from(height[(j + 1) * points + i + 1]);
            centres[j * cells + i] = sum.div_euclid(4) as i32;
        }
    }

    let mut ground = vec![GRASS; cells * cells];
    for j in 0..cells {
        for i in 0..cells {
            let a = height[j * points + i];
            let b = height[j * points + i + 1];
            let c = height[(j + 1) * points + i];
            let d = height[(j + 1) * points + i + 1];
            let slope = cell_slope_percent(cell_cm, a, b, c, d);
            let centre = centres[j * cells + i];
            let left = centres[j * cells + i.saturating_sub(1)];
            let right = centres[j * cells + (cells - 1).min(i + 1)];
            let up = centres[j.saturating_sub(1) * cells + i];
            let down = centres[(cells - 1).min(j + 1) * cells + i];
            let avg = (i64::from(left) + i64::from(right) + i64::from(up) + i64::from(down))
                .div_euclid(4) as i32;
            let curvature = (centre - avg).abs();
            let kind = if slope >= config.stone_slope_percent {
                STONE
            } else if slope >= config.dirt_slope_percent || curvature >= config.dirt_curvature_cm.0
            {
                DIRT
            } else {
                GRASS
            };
            ground[j * cells + i] = kind;
        }
    }

    let mut water = derive_water(
        cells,
        Cm(cell_cm),
        &centres,
        i64::from(config.river_catchment_m2),
        config.river_depth_cm,
    )
    .map_err(|e| TerrainError(e.0))?;
    let shore = build_banks(&water, &height);
    for (index, body) in water.bodies.iter_mut().enumerate() {
        body.area_m2 = (shore.area2[index] / 20_000) as i64;
    }
    water.shore = Some(shore);

    for id in 0..centres.len() {
        if water.body[id] >= 0 {
            continue;
        }
        let adjacent = cardinal_cells(cells, id);
        if !adjacent
            .as_slice()
            .iter()
            .any(|&next| water.body[next] >= 0)
        {
            continue;
        }
        let mut bank_slope = 0i32;
        let mut bed_sum = 0i64;
        for &next in adjacent.as_slice() {
            let s = (100 * i64::from((centres[id] - water.bed[next]).abs())) / i64::from(cell_cm);
            bank_slope = bank_slope.max(s as i32);
            bed_sum += i64::from(water.bed[next]);
        }
        let avg_bed = bed_sum.div_euclid(adjacent.as_slice().len() as i64) as i32;
        let curvature = (centres[id] - avg_bed).abs();
        if bank_slope >= config.stone_slope_percent {
            ground[id] = STONE;
        } else if bank_slope >= config.dirt_slope_percent || curvature >= config.dirt_curvature_cm.0
        {
            ground[id] = ground[id].max(DIRT);
        }
    }

    Ok(Terrain {
        water,
        cell_cm: Cm(cell_cm),
        cells,
        height,
        ground,
        flow_directions,
        flow_columns,
        zones,
        moraines,
        drumlins,
        kames,
        hummocks,
        kettles,
        tunnel_valleys,
    })
}

/// Cell slope in whole percent: larger of mean rises along x and y divided by cell width.
#[inline]
pub fn cell_slope_percent(cell_cm: i32, a: i32, b: i32, c: i32, d: i32) -> i32 {
    let along_x = (i64::from(b) + i64::from(d) - i64::from(a) - i64::from(c)).abs();
    let along_y = (i64::from(c) + i64::from(d) - i64::from(a) - i64::from(b)).abs();
    ((100 * along_x.max(along_y)) / (2 * i64::from(cell_cm))) as i32
}

/// Ground height at `(x, y)` by bilinear interpolation between lattice corners, floored.
pub fn height_at(terrain: &Terrain, x: i32, y: i32) -> i32 {
    let cell_cm = terrain.cell_cm.0;
    let cells = terrain.cells;
    let size = (cells as i32) * cell_cm;
    let px = x.clamp(0, size);
    let py = y.clamp(0, size);
    let i = (cells - 1).min((px / cell_cm) as usize);
    let j = (cells - 1).min((py / cell_cm) as usize);
    let cell = j * cells + i;
    if let Some(shore) = &terrain.water.shore
        && let Some(patch) = shore.patches.get(&cell)
    {
        return triangle_height(&patch.ground, px, py).unwrap_or(terrain.water.bed[cell]);
    }
    if terrain.water.body[cell] >= 0 {
        return terrain.water.bed[cell];
    }
    let fx = i128::from(px - (i as i32) * cell_cm);
    let fy = i128::from(py - (j as i32) * cell_cm);
    let c = i128::from(cell_cm);
    let gx = c - fx;
    let gy = c - fy;
    let points = cells + 1;
    let a = i128::from(terrain.height[j * points + i]);
    let b = i128::from(terrain.height[j * points + i + 1]);
    let cc = i128::from(terrain.height[(j + 1) * points + i]);
    let d = i128::from(terrain.height[(j + 1) * points + i + 1]);
    (a * gx * gy + b * fx * gy + cc * gx * fy + d * fx * fy).div_euclid(c * c) as i32
}

/// Terrain cell index holding `(x, y)` (clamped to the valley).
#[inline]
pub fn cell_of(terrain: &Terrain, x: i32, y: i32) -> usize {
    let cell_cm = terrain.cell_cm.0;
    let cells = terrain.cells as i32;
    let i = x.div_euclid(cell_cm).clamp(0, cells - 1) as usize;
    let j = y.div_euclid(cell_cm).clamp(0, cells - 1) as usize;
    j * terrain.cells + i
}

/// Slope in whole percent of the terrain cell holding `(x, y)`.
pub fn slope_at(terrain: &Terrain, x: i32, y: i32) -> i32 {
    let cell = cell_of(terrain, x, y);
    let points = terrain.cells + 1;
    let i = cell % terrain.cells;
    let j = cell / terrain.cells;
    let h = &terrain.height;
    cell_slope_percent(
        terrain.cell_cm.0,
        h[j * points + i],
        h[j * points + i + 1],
        h[(j + 1) * points + i],
        h[(j + 1) * points + i + 1],
    )
}

/// Pandolf terrain factor of a ground code, in percent.
#[inline]
pub const fn terrain_percent_of(config: &ValleyConfig, ground: u8) -> i32 {
    match ground {
        DIRT => config.dirt_terrain_percent,
        STONE => config.stone_terrain_percent,
        _ => config.grass_terrain_percent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::water::water_violations;

    fn small_config() -> ValleyConfig {
        ValleyConfig {
            valley_size_cm: Cm(120_000),
            thicket_count: 30,
            hazel_thicket_count: 30,
            stand_count: 12,
            outcrop_count: 4,
            relief_wavelength_cm: Cm(60_000),
            start_area_cm: Cm(60_000),
            small_kettle_count: 6,
            large_kettle_count: 1,
            drumlin_count: 12,
            hummock_count: 30,
            ..ValleyConfig::default()
        }
    }

    #[test]
    fn height_field_is_deterministic_and_varies_with_seed() {
        let cfg = small_config();
        let terrain = generate_terrain(&cfg).expect("small terrain");
        let again = generate_terrain(&cfg).expect("repeat terrain");
        assert_eq!(again.height, terrain.height);
        assert!(water_violations(&terrain.water).is_empty());

        let other = generate_terrain(&ValleyConfig { seed: 1, ..cfg }).expect("other seed");
        assert_ne!(other.height, terrain.height);
    }

    #[test]
    fn draws_independent_landform_streams_and_respects_bounds() {
        let cfg = small_config();
        let terrain = generate_terrain(&cfg).expect("small terrain");
        assert_eq!(terrain.moraines.len(), cfg.moraine_belt_count as usize);
        assert_eq!(terrain.drumlins.len(), cfg.drumlin_count as usize);
        assert_eq!(
            terrain.kettles.len(),
            (cfg.small_kettle_count + cfg.large_kettle_count) as usize
        );

        let fewer_moraines = generate_terrain(&ValleyConfig {
            moraine_belt_count: cfg.moraine_belt_count - 1,
            ..cfg.clone()
        })
        .expect("fewer moraines");
        assert_eq!(fewer_moraines.drumlins, terrain.drumlins);
        assert_eq!(fewer_moraines.kettles, terrain.kettles);

        for d in &terrain.drumlins {
            assert!((d.length * 1_000) / d.width >= cfg.drumlin_min_aspect_per_mille.0);
        }

        assert!(terrain.height[..=terrain.cells].iter().any(|&h| h != 0));
        assert!(*terrain.height.iter().min().expect("heights") < 0);
        let max_bound = cfg.relief_cm.0
            + cfg.moraine_max_height_cm.0
            + cfg.drumlin_max_height_cm.0
            + cfg.kame_max_height_cm.0
            + cfg.hummock_max_height_cm.0
            + cfg.micro_coarse_amplitude_cm.0
            + cfg.micro_fine_amplitude_cm.0;
        assert!(*terrain.height.iter().max().expect("heights") <= max_bound);
    }

    #[test]
    fn digs_kettles_deepest_at_centre_and_keeps_flat_land_flat() {
        let cfg = small_config();
        let terrain = generate_terrain(&cfg).expect("small terrain");
        for kettle in &terrain.kettles {
            let expected = cfg
                .kettle_max_depth_cm
                .0
                .min((kettle.radius * cfg.kettle_depth_per_mille.0) / 1_000);
            assert_eq!(kettle.depth, expected);
            assert!(kettle.lobes.len() >= 2);
        }

        let kettles_only = generate_terrain(&ValleyConfig {
            relief_cm: Cm(0),
            moraine_belt_count: 0,
            drumlin_count: 0,
            kame_count: 0,
            hummock_count: 0,
            tunnel_valley_count: 0,
            micro_coarse_amplitude_cm: Cm(0),
            micro_fine_amplitude_cm: Cm(0),
            ..cfg
        })
        .expect("kettles only");
        let kettle = kettles_only
            .kettles
            .iter()
            .find(|k| k.y > k.radius && k.x > k.radius)
            .expect("interior kettle");
        assert!(height_at(&kettles_only, kettle.x, kettle.y) < 0);
        assert_eq!(
            height_at(&kettles_only, kettle.x + kettle.radius + 500, kettle.y),
            0
        );

        let flat = generate_terrain(&ValleyConfig::flat_land()).expect("flat terrain");
        assert_eq!(*flat.height.iter().max().expect("heights"), 0);
        assert_eq!(*flat.height.iter().min().expect("heights"), 0);
    }

    #[test]
    fn interpolates_between_lattice_points_and_matches_bank_patches() {
        let cfg = small_config();
        let terrain = generate_terrain(&cfg).expect("small terrain");
        let cell = terrain.cell_cm.0;
        let points = terrain.cells + 1;
        for (i, j) in [(10usize, 20usize), (100, 150), (200, 30)] {
            let corners = [
                terrain.height[j * points + i],
                terrain.height[j * points + i + 1],
                terrain.height[(j + 1) * points + i],
                terrain.height[(j + 1) * points + i + 1],
            ];
            let px = (i as i32) * cell + 137;
            let py = (j as i32) * cell + 251;
            let h = height_at(&terrain, px, py);
            let cid = j * terrain.cells + i;
            if let Some(patch) = terrain
                .water
                .shore
                .as_ref()
                .and_then(|s| s.patches.get(&cid))
            {
                assert_eq!(
                    h,
                    triangle_height(&patch.ground, px, py).expect("patch height")
                );
                continue;
            }
            if terrain.water.body[cid] >= 0 {
                assert_eq!(h, terrain.water.bed[cid]);
                continue;
            }
            assert!(h >= *corners.iter().min().expect("min"));
            assert!(h <= *corners.iter().max().expect("max"));
            assert_eq!(
                height_at(&terrain, (i as i32) * cell, (j as i32) * cell),
                corners[0]
            );
        }
    }
}
