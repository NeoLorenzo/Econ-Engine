//! Compact immutable world geometry and live simulation snapshots shared between
//! the background simulation thread and the egui/wgpu rendering thread.

use std::collections::BTreeMap;

use valley_core::calendar::{day_of, in_window, minute_of_day, season_of, year_of};
use valley_core::config::ValleyConfig;
use valley_core::engine::{DaySummary, DeathCause, ValleyState};
use valley_core::food::{carried_by_food, carried_kcal};
use valley_core::growth::{age_milli, age_years};
use valley_core::mesh::{GROUND_AREA, LAKE_AREA, RIVER_AREA, mesh_height};
use valley_core::nature::Sex;
use valley_core::places::{CropClass, capacity_of};
use valley_core::stores::{store_days, store_kcal};
use valley_core::tasks::{ActionReason, RoutePath, TaskKind, load_kg, load_of, position_at_map};
use valley_core::terrain::{DIRT, STONE};
use valley_core::units::PointCm;
use valley_core::view::PlaceKind;

use crate::camera::Camera;
use crate::metrics::{buffer_days, gini_coefficient, group_concentration, min_median_max};
use crate::season::{SkyParams, visual_hash01};

/// Minimap texture resolution (baked once per run).
pub const MINIMAP_SIZE: usize = 256;

/// One static terrain or water triangle vertex in centered world metres.
#[derive(Debug, Clone, Copy)]
pub struct RawTri {
    pub p0: [f32; 3],
    pub p1: [f32; 3],
    pub p2: [f32; 3],
    pub color: [f32; 3],
    /// `0.0` = grass (tinted by season), `1.0` = dirt/stone/outside, `2.0` = water.
    pub kind: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct PlaceStatic {
    pub kind: PlaceKind,
    pub world_pos: [f32; 3],
    pub radius_m: f32,
    /// Deterministic birch vs pine choice for wood stands (`true` = birch).
    pub is_birch: bool,
    pub yaw_rad: f32,
}

/// Static world data sent once when a run starts or restarts.
pub struct StaticWorld {
    pub run_id: u64,
    pub valley_size_m: f32,
    pub mean_height_m: f32,
    pub hut_logs_max: i32,
    pub sky: SkyParams,
    pub triangles: Vec<RawTri>,
    pub places: Vec<PlaceStatic>,
    pub minimap_rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct RouteMotion {
    pub origin_minute: f64,
    /// Polyline waypoints `(world_x, world_y, world_z, elapsed_minutes_from_origin)`.
    pub points: Vec<([f32; 3], f64)>,
}

impl RouteMotion {
    pub fn sample(&self, display_minute: f64) -> Option<[f32; 3]> {
        let first = self.points.first()?;
        let elapsed = (display_minute - self.origin_minute).max(0.0);
        if elapsed <= first.1 || self.points.len() == 1 {
            return Some(first.0);
        }
        for w in self.points.windows(2) {
            let (p0, t0) = w[0];
            let (p1, t1) = w[1];
            if elapsed <= t1 {
                let span = (t1 - t0).max(1e-6);
                let frac = ((elapsed - t0) / span).clamp(0.0, 1.0) as f32;
                return Some([
                    p0[0] + (p1[0] - p0[0]) * frac,
                    p0[1] + (p1[1] - p0[1]) * frac,
                    p0[2] + (p1[2] - p0[2]) * frac,
                ]);
            }
        }
        self.points.last().map(|(p, _)| *p)
    }
}

#[derive(Debug, Clone)]
pub struct PersonSnap {
    pub id: usize,
    pub world_pos: [f32; 3],
    pub hearth_pos: [f32; 3],
    pub group_id: Option<usize>,
    pub height_cm: i32,
    pub weight_kg: i32,
    pub carried_by: Option<usize>,
    pub walking: bool,
    pub route: Option<RouteMotion>,
    pub store_kcal: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct GroupSnap {
    pub id: usize,
    pub flag_pos: [f32; 3],
    pub fire_lit: bool,
    pub fire_wood_kg: i32,
    pub living_members: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct HutSnap {
    pub world_pos: [f32; 3],
    pub logs: i32,
    pub abandoned: bool,
}

#[derive(Debug, Clone)]
pub struct TieSummary {
    pub other_id: usize,
    pub other_alive: bool,
    pub other_pos: [f32; 3],
    pub familiarity: i64,
    pub credit: i64,
    pub grievance: i64,
}

#[derive(Debug, Clone)]
pub struct FollowedDetail {
    pub id: usize,
    pub alive: bool,
    pub sex: Sex,
    pub age_milli: i32,
    pub group_id: Option<usize>,
    pub death_causes: Vec<DeathCause>,
    pub task: Option<TaskKind>,
    pub reason: Option<ActionReason>,
    pub route_desc: String,
    pub energy_kcal: i32,
    pub reserve_max_kcal: i32,
    pub water_deficit_ml: i32,
    pub thirst_urgent_ml: i32,
    pub thirst_fatal_ml: i32,
    pub load_kg: i32,
    pub load_cap_kg: i32,
    pub carried_food_kcal: i64,
    pub carried_wood_kg: i32,
    pub store_kcal: i64,
    pub store_days: i64,
    pub height_cm: i32,
    pub weight_kg: i32,
    pub grip_kg: i32,
    pub traits: [i32; 5], // O, C, E, A, N in thousandths (-3000..=3000)
    pub partner_id: Option<usize>,
    pub mother_id: Option<usize>,
    pub father_id: Option<usize>,
    pub living_children: usize,
    pub pregnant: bool,
    pub nursing: bool,
    pub carried_by: Option<usize>,
    pub forage_skill: i32,
    pub wood_skill: i32,
    pub craft_skill: i32,
    pub forage_talent: i32,
    pub wood_talent: i32,
    pub craft_talent: i32,
    pub axe_known_mask: u32,
    pub axe_ideas_mask: u32,
    pub axe_proficiency: [i32; 3],
    pub has_axe: bool,
    pub axe_logs_left: i32,
    pub has_spare_axe: bool,
    pub total_ties: usize,
    pub close_ties: usize,
    pub top_ties: Vec<TieSummary>,
    pub active_route_line: Vec<[f32; 3]>,
    pub remembered_ways: Vec<Vec<[f32; 3]>>,
}

#[derive(Debug, Clone, Copy)]
pub struct TieEdge {
    pub a: usize,
    pub b: usize,
    pub familiarity: i64,
    pub grievance: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct SkillPoint {
    pub id: usize,
    pub group_id: Option<usize>,
    pub forage: f32,
    pub wood: f32,
    pub craft: f32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MacroDay {
    pub day: f64,
    // Macroeconomy
    pub store_gini: f64,
    pub swapped_wood: f64,
    pub axe_sales: f64,
    pub buffer_days: f64,
    pub top_group_share: f64,
    pub group_hhi: f64,
    // Food & Survival
    pub eaten_berries: f64,
    pub eaten_nuts: f64,
    pub eaten_store: f64,
    pub eaten_fish: f64,
    pub food_on_land: f64,
    pub food_in_stores: f64,
    pub food_in_bodies: f64,
    pub energy_min: f64,
    pub energy_median: f64,
    pub energy_max: f64,
    // Demographics & Settlements
    pub alive: f64,
    pub under_15: f64,
    pub adults: f64,
    pub cum_births: f64,
    pub cum_deaths: f64,
    pub groups: f64,
    pub huts_whole: f64,
}

/// Live simulation frame snapshot sent from the sim thread to the UI/GPU thread.
pub struct LiveSnapshot {
    pub minute: i64,
    pub day: i64,
    pub minute_of_day: i64,
    pub year: i64,
    pub season: u8,
    pub berry_crop: CropClass,
    pub hazel_crop: CropClass,
    pub berries_in_season: bool,
    pub hazel_in_season: bool,
    pub living: usize,
    pub under_15: usize,
    pub births_total: usize,
    pub deaths_total: usize,
    pub active_groups: usize,
    pub whole_huts: usize,
    pub total_huts: usize,
    pub actual_days_per_sec: f64,
    pub persons: Vec<PersonSnap>,
    pub groups: Vec<GroupSnap>,
    pub huts: Vec<HutSnap>,
    /// Place food/wood/log/stone fill fractions aligned with `StaticWorld::places`.
    pub place_fill: Vec<f32>,
    /// Active route polylines across all walking persons (capped for fast high-speed trails).
    pub active_trails: Vec<Vec<[f32; 3]>>,
    pub followed: Option<FollowedDetail>,
    pub tie_edges: Vec<TieEdge>,
    pub skill_points: Vec<SkillPoint>,
    pub history: Vec<MacroDay>,
    pub latest_gini: f64,
    pub latest_buffer_days: f64,
    pub latest_hhi: f64,
    pub latest_top_share: f64,
    pub total_swaps: i64,
    pub total_axe_sales: i64,
    pub total_stored_kcal: i64,
}

pub fn extract_static_world(run_id: u64, state: &ValleyState) -> StaticWorld {
    let mesh = &state.nav.mesh;
    let size_cm = state.config.valley_size_cm.0.max(1);
    let half_cm = size_cm as f32 * 0.5;
    let valley_size_m = size_cm as f32 * 0.01;

    let mut h_sum = 0.0_f64;
    let mut h_count = 0_usize;
    let mut triangles = Vec::with_capacity(mesh.triangles);
    let tri_ground = &state.nav.ground;

    for t in 0..mesh.triangles {
        let i0 = mesh.tv[3 * t] as usize;
        let i1 = mesh.tv[3 * t + 1] as usize;
        let i2 = mesh.tv[3 * t + 2] as usize;

        let area = mesh.area[t];
        let is_water = area == LAKE_AREA || area == RIVER_AREA;

        let p0 = Camera::cm_to_world(mesh.vx[i0], mesh.vh[i0], mesh.vy[i0], half_cm);
        let p1 = Camera::cm_to_world(mesh.vx[i1], mesh.vh[i1], mesh.vy[i1], half_cm);
        let p2 = Camera::cm_to_world(mesh.vx[i2], mesh.vh[i2], mesh.vy[i2], half_cm);

        if !is_water {
            h_sum += (p0.y + p1.y + p2.y) as f64;
            h_count += 3;
        }

        let (color, kind) = if is_water {
            let avg_depth_m =
                ((mesh.vdepth[i0] + mesh.vdepth[i1] + mesh.vdepth[i2]) as f32 / 3.0) * 0.01;
            let dt = (avg_depth_m / 4.2).clamp(0.0, 1.0);
            let col = [
                lerp(
                    crate::season::WATER_SHALLOW[0],
                    crate::season::WATER_DEEP[0],
                    dt,
                ),
                lerp(
                    crate::season::WATER_SHALLOW[1],
                    crate::season::WATER_DEEP[1],
                    dt,
                ),
                lerp(
                    crate::season::WATER_SHALLOW[2],
                    crate::season::WATER_DEEP[2],
                    dt,
                ),
            ];
            (col, 2.0)
        } else {
            let g = tri_ground.get(t).copied().unwrap_or(mesh.ground[t]);
            let jitter = (visual_hash01(t as u32) - 0.5) * 0.06;
            match g {
                DIRT => (tint_jitter(crate::season::DIRT_BASE, jitter), 1.0),
                STONE => (tint_jitter(crate::season::STONE_BASE, jitter), 1.0),
                _ => (tint_jitter(crate::season::GRASS_BASE, jitter), 0.0),
            }
        };

        triangles.push(RawTri {
            p0: p0.to_array(),
            p1: p1.to_array(),
            p2: p2.to_array(),
            color,
            kind,
        });
    }

    let mean_height_m = if h_count > 0 {
        (h_sum / h_count as f64) as f32
    } else {
        0.0
    };

    // Add outer landscape skirt apron so horizon looks grounded from low camera pitches.
    let half_m = valley_size_m * 0.5;
    let outer_m = valley_size_m * 3.5;
    let skirt_y = mean_height_m - 2.0;
    let skirt_col = crate::season::OUTSIDE_BASE;
    let skirt_quads = [
        (
            [-outer_m, skirt_y, -outer_m],
            [outer_m, skirt_y, -outer_m],
            [outer_m, skirt_y, -half_m],
            [-outer_m, skirt_y, -half_m],
        ),
        (
            [-outer_m, skirt_y, half_m],
            [outer_m, skirt_y, half_m],
            [outer_m, skirt_y, outer_m],
            [-outer_m, skirt_y, outer_m],
        ),
        (
            [-outer_m, skirt_y, -half_m],
            [-half_m, skirt_y, -half_m],
            [-half_m, skirt_y, half_m],
            [-outer_m, skirt_y, half_m],
        ),
        (
            [half_m, skirt_y, -half_m],
            [outer_m, skirt_y, -half_m],
            [outer_m, skirt_y, half_m],
            [half_m, skirt_y, half_m],
        ),
    ];
    for (a, b, c, d) in skirt_quads {
        triangles.push(RawTri {
            p0: a,
            p1: c,
            p2: b,
            color: skirt_col,
            kind: 1.0,
        });
        triangles.push(RawTri {
            p0: a,
            p1: d,
            p2: c,
            color: skirt_col,
            kind: 1.0,
        });
    }

    let pt = &state.layout.places;
    let mut places = Vec::with_capacity(pt.count);
    for id in 0..pt.count {
        let kind = pt.kind[id];
        let h_cm = state.place_heights.get(id).copied().unwrap_or(0);
        let wp = Camera::cm_to_world(pt.x[id], h_cm, pt.y[id], half_cm);
        let is_birch = visual_hash01((id as u32).wrapping_mul(37_199) ^ state.config.seed) > 0.48;
        let yaw_rad =
            visual_hash01((id as u32).wrapping_mul(9_281) ^ 0x51a7) * std::f32::consts::TAU;
        places.push(PlaceStatic {
            kind,
            world_pos: wp.to_array(),
            radius_m: (pt.radius_cm[id] as f32 * 0.01).max(1.5),
            is_birch,
            yaw_rad,
        });
    }

    let minimap_rgba = bake_minimap(state, size_cm);

    StaticWorld {
        run_id,
        valley_size_m,
        mean_height_m,
        hut_logs_max: state.config.hut_logs.max(1),
        sky: SkyParams::from_config(&state.config),
        triangles,
        places,
        minimap_rgba,
    }
}

fn bake_minimap(state: &ValleyState, size_cm: i32) -> Vec<u8> {
    let mesh = &state.nav.mesh;
    let mut pixels = vec![0u8; MINIMAP_SIZE * MINIMAP_SIZE * 4];
    let mut min_h = i32::MAX;
    let mut max_h = i32::MIN;
    for &h in &mesh.vh {
        min_h = min_h.min(h);
        max_h = max_h.max(h);
    }
    let h_span = (max_h - min_h).max(100) as f32;
    let inv_size = size_cm as f32 / MINIMAP_SIZE as f32;

    for py in 0..MINIMAP_SIZE {
        let wy = ((py as f32 + 0.5) * inv_size) as i32;
        for px in 0..MINIMAP_SIZE {
            let wx = ((px as f32 + 0.5) * inv_size) as i32;
            let idx = (py * MINIMAP_SIZE + px) * 4;
            let tri = valley_core::mesh::triangle_at(mesh, wx, wy);
            let Some(t) = tri else {
                pixels[idx..idx + 4].copy_from_slice(&[56, 74, 52, 255]);
                continue;
            };
            let area = mesh.area[t];
            let h = mesh_height(mesh, wx, wy);
            let shade = 0.78 + 0.34 * ((h - min_h) as f32 / h_span).clamp(0.0, 1.0);
            let base = if area == LAKE_AREA || area == RIVER_AREA {
                [58.0, 114.0, 146.0]
            } else {
                let g = state.nav.ground.get(t).copied().unwrap_or(mesh.ground[t]);
                match g {
                    DIRT => [138.0 * shade, 110.0 * shade, 78.0 * shade],
                    STONE => [146.0 * shade, 142.0 * shade, 134.0 * shade],
                    _ => [102.0 * shade, 138.0 * shade, 84.0 * shade],
                }
            };
            debug_assert!(area == GROUND_AREA || area == LAKE_AREA || area == RIVER_AREA);
            pixels[idx] = base[0].clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = base[1].clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = base[2].clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = 255;
        }
    }
    pixels
}

fn route_motion_from_path(
    state: &ValleyState,
    half_cm: f32,
    route_path: &RoutePath,
    origin_minute: i64,
    max_points: usize,
) -> RouteMotion {
    let total_segs = route_path.segments.len();
    let step = (total_segs / max_points.max(1)).max(1);
    let mut points = Vec::with_capacity((total_segs / step) + 2);
    let mut accum_tu = 0i64;
    if let Some(first) = route_path.segments.first() {
        let h = mesh_height(&state.nav.mesh, first.start.x.0, first.start.y.0);
        points.push((
            Camera::cm_to_world(first.start.x.0, h, first.start.y.0, half_cm).to_array(),
            0.0,
        ));
    }
    for (idx, seg) in route_path.segments.iter().enumerate() {
        accum_tu += seg.time_units;
        if idx % step == step - 1 || idx + 1 == total_segs {
            let h = mesh_height(&state.nav.mesh, seg.end.x.0, seg.end.y.0);
            let mins = accum_tu as f64 / valley_core::body::TIME_UNITS_PER_MINUTE as f64;
            points.push((
                Camera::cm_to_world(seg.end.x.0, h, seg.end.y.0, half_cm).to_array(),
                mins,
            ));
        }
    }
    RouteMotion {
        origin_minute: origin_minute as f64,
        points,
    }
}

fn way_polyline(
    state: &ValleyState,
    half_cm: f32,
    corridor: &[usize],
    a: PointCm,
    b: PointCm,
) -> Vec<[f32; 3]> {
    let mesh = &state.nav.mesh;
    let mut pts = Vec::with_capacity(corridor.len().min(32) + 2);
    let ah = mesh_height(mesh, a.x.0, a.y.0);
    pts.push(Camera::cm_to_world(a.x.0, ah + 85, a.y.0, half_cm).to_array());
    if !corridor.is_empty() {
        let step = (corridor.len() / 28).max(1);
        for &t in corridor.iter().step_by(step) {
            if t < mesh.triangles {
                let cx = mesh.cx[t];
                let cy = mesh.cy[t];
                let h = mesh_height(mesh, cx, cy);
                pts.push(Camera::cm_to_world(cx, h + 85, cy, half_cm).to_array());
            }
        }
    }
    let bh = mesh_height(mesh, b.x.0, b.y.0);
    pts.push(Camera::cm_to_world(b.x.0, bh + 85, b.y.0, half_cm).to_array());
    pts
}

fn build_macro_history(state: &ValleyState) -> Vec<MacroDay> {
    let mut out = Vec::with_capacity(state.days.len() + 1);
    let mut cum_births = 0.0;
    let mut cum_deaths = 0.0;
    for d in &state.days {
        cum_births += d.births as f64;
        cum_deaths += d.deaths as f64;
        out.push(macro_day_from_summary(d, cum_births, cum_deaths));
    }
    // Append a live partial point for the current day when at least one person is alive.
    let living_stores: Vec<f64> = state
        .foragers
        .iter()
        .filter(|p| p.alive)
        .map(|p| store_kcal(&p.store) as f64)
        .collect();
    let living_energy: Vec<f64> = state
        .foragers
        .iter()
        .filter(|p| p.alive)
        .map(|p| p.energy_kcal.0 as f64)
        .collect();
    let (e_min, e_med, e_max) = min_median_max(&living_energy);
    let mut group_sizes = Vec::new();
    let mut grouped = 0usize;
    for g in &state.groups {
        if g.dissolved_minute.is_some() {
            continue;
        }
        let n = g
            .members
            .iter()
            .filter(|&&id| state.foragers.get(id).is_some_and(|p| p.alive))
            .count();
        if n > 0 {
            group_sizes.push(n);
            grouped += n;
        }
    }
    let living = living_stores.len();
    let loners = living.saturating_sub(grouped);
    let conc = group_concentration(&group_sizes, loners);
    let stored_sum: f64 = living_stores.iter().sum();
    let daily_burn = (living as f64 * 2_200.0).max(state.today.spent_kcal as f64);
    let u15 = state
        .foragers
        .iter()
        .filter(|p| {
            p.alive && age_years(age_milli(&state.config, p.birth_minute, state.minute)) < 15
        })
        .count() as f64;
    let food_on_land: i64 = state
        .food_stock
        .iter()
        .map(|&v| i64::from(v.max(0)))
        .sum::<i64>()
        + state.fish_kcal.max(0);
    let food_in_bodies: f64 = state
        .foragers
        .iter()
        .filter(|p| p.alive)
        .map(|p| (p.energy_kcal.0 as f64).max(0.0) + carried_kcal(&p.carried) as f64)
        .sum();
    let whole_huts = state
        .huts
        .iter()
        .filter(|h| h.abandoned_minute.is_none() && h.logs >= state.config.hut_logs)
        .count() as f64;

    out.push(MacroDay {
        day: state.minute.0 as f64 / valley_core::units::MINUTES_PER_DAY as f64,
        store_gini: gini_coefficient(&living_stores),
        swapped_wood: state.today.swapped_wood as f64,
        axe_sales: state.today.axes_sold as f64,
        buffer_days: buffer_days(stored_sum, daily_burn),
        top_group_share: conc.top_group_share,
        group_hhi: conc.hhi,
        eaten_berries: state.today.eaten.eaten_berries_kcal as f64,
        eaten_nuts: state.today.eaten.eaten_nuts_kcal as f64,
        eaten_store: state.today.eaten.eaten_store_kcal as f64,
        eaten_fish: state.today.eaten.eaten_fish_kcal as f64,
        food_on_land: food_on_land as f64,
        food_in_stores: stored_sum,
        food_in_bodies,
        energy_min: e_min,
        energy_median: e_med,
        energy_max: e_max,
        alive: living as f64,
        under_15: u15,
        adults: (living as f64 - u15).max(0.0),
        cum_births: cum_births + state.today.births as f64,
        cum_deaths: cum_deaths + state.today.deaths as f64,
        groups: group_sizes.len() as f64,
        huts_whole: whole_huts,
    });
    out
}

fn macro_day_from_summary(d: &DaySummary, cum_births: f64, cum_deaths: f64) -> MacroDay {
    let store_vals: Vec<f64> = d
        .store_kcal_by_id
        .iter()
        .enumerate()
        .filter(|(i, _)| d.end_energy_kcal.get(*i).is_some_and(|&e| e > 0))
        .map(|(_, &s)| s.max(0) as f64)
        .collect();
    let energy_vals: Vec<f64> = d
        .end_energy_kcal
        .iter()
        .copied()
        .filter(|&e| e > 0)
        .map(|e| e as f64)
        .collect();
    let (e_min, e_med, e_max) = min_median_max(&energy_vals);
    let u15 = (d.living_by_age[0] + d.living_by_age[1]) as f64;
    let alive = d.alive as f64;
    // Approximate concentration from groups_standing + loners when full per-group history isn't stored.
    let units = (d.groups_standing + d.loners).max(1) as f64;
    let approx_hhi = (1.0 / units).clamp(0.0, 1.0);
    let approx_top = if d.groups_standing > 0 && alive > 0.0 {
        ((alive - d.loners as f64) / (d.groups_standing as f64) / alive).clamp(0.0, 1.0)
    } else {
        approx_hhi
    };
    MacroDay {
        day: (d.day + 1) as f64,
        store_gini: gini_coefficient(&store_vals),
        swapped_wood: d.swapped_wood as f64,
        axe_sales: d.axes_sold as f64,
        buffer_days: buffer_days(d.stored_kcal as f64, d.spent_kcal.max(1) as f64),
        top_group_share: approx_top,
        group_hhi: approx_hhi,
        eaten_berries: d.eaten.eaten_berries_kcal as f64,
        eaten_nuts: d.eaten.eaten_nuts_kcal as f64,
        eaten_store: d.eaten.eaten_store_kcal as f64,
        eaten_fish: d.eaten.eaten_fish_kcal as f64,
        food_on_land: (d.bush_stock_kcal + d.hazel_stock_kcal + d.fish_kcal).max(0) as f64,
        food_in_stores: d.stored_kcal.max(0) as f64,
        food_in_bodies: (energy_vals.iter().sum::<f64>() + d.carried_kcal.max(0) as f64).max(0.0),
        energy_min: e_min,
        energy_median: e_med,
        energy_max: e_max,
        alive,
        under_15: u15,
        adults: (alive - u15).max(0.0),
        cum_births,
        cum_deaths,
        groups: d.groups_standing as f64,
        huts_whole: d.huts_whole as f64,
    }
}

pub fn extract_live_snapshot(
    state: &ValleyState,
    half_cm: f32,
    followed_id: Option<usize>,
    actual_days_per_sec: f64,
) -> LiveSnapshot {
    let mesh = &state.nav.mesh;
    let minute = state.minute;

    let mut persons = Vec::with_capacity(state.foragers.len());
    let mut living = 0usize;
    let mut under_15 = 0usize;
    let mut deaths_total = 0usize;
    let mut total_stored_kcal = 0i64;
    let mut active_trails = Vec::new();
    let mut skill_points = Vec::with_capacity(state.foragers.len());
    let mut tie_edges: Vec<TieEdge> = Vec::new();
    let mut seen_edges: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut group_member_counts: BTreeMap<usize, usize> = BTreeMap::new();
    let mut loners = 0usize;

    for p in &state.foragers {
        if !p.alive {
            deaths_total += 1;
            continue;
        }
        living += 1;
        let am = age_milli(&state.config, p.birth_minute, minute);
        let ay = age_years(am);
        if ay < 15 {
            under_15 += 1;
        }
        if let Some(gid) = p.group_id {
            *group_member_counts.entry(gid).or_insert(0) += 1;
        } else {
            loners += 1;
        }
        let sk = store_kcal(&p.store);
        total_stored_kcal += sk;

        let pos = position_at_map(&state.route_paths, p.position, p.task.as_ref(), minute);
        let h_cm = mesh_height(mesh, pos.x.0, pos.y.0);
        let world_pos = Camera::cm_to_world(pos.x.0, h_cm, pos.y.0, half_cm).to_array();
        let hh_cm = mesh_height(mesh, p.hearth.x.0, p.hearth.y.0);
        let hearth_pos = Camera::cm_to_world(p.hearth.x.0, hh_cm, p.hearth.y.0, half_cm).to_array();

        let (carried_by, walking, route) = match &p.task {
            Some(t) => {
                let walking = t.kind == TaskKind::Walk;
                let motion = if matches!(t.kind, TaskKind::Walk | TaskKind::Carried)
                    && let Some(rid) = t.route_id
                    && let Some(rp) = state.route_paths.get(&rid)
                {
                    let origin = t.walk_start_minute.unwrap_or(t.start_minute).0;
                    let rm = route_motion_from_path(state, half_cm, rp, origin, 28);
                    if walking && active_trails.len() < 48 {
                        let line: Vec<[f32; 3]> = rm
                            .points
                            .iter()
                            .map(|(pt, _)| [pt[0], pt[1] + 0.9, pt[2]])
                            .collect();
                        if line.len() >= 2 {
                            active_trails.push(line);
                        }
                    }
                    Some(rm)
                } else {
                    None
                };
                (t.carrier_id, walking, motion)
            }
            None => (None, false, None),
        };

        persons.push(PersonSnap {
            id: p.id,
            world_pos,
            hearth_pos,
            group_id: p.group_id,
            height_cm: p.nature.height_cm.0,
            weight_kg: p.nature.weight_kg.0,
            carried_by,
            walking,
            route,
            store_kcal: sk,
        });

        skill_points.push(SkillPoint {
            id: p.id,
            group_id: p.group_id,
            forage: p.skills.forage_skill.max(0) as f32,
            wood: p.skills.wood_skill.max(0) as f32,
            craft: p.skills.craft_skill.max(0) as f32,
        });

        for (&other_id, tie) in &p.ties {
            if tie.familiarity <= 0 && tie.grievance <= 0 {
                continue;
            }
            let Some(other) = state.foragers.get(other_id) else {
                continue;
            };
            if !other.alive {
                continue;
            }
            let key = (p.id.min(other_id), p.id.max(other_id));
            if let Some(&idx) = seen_edges.get(&key) {
                tie_edges[idx].familiarity = tie_edges[idx].familiarity.max(tie.familiarity);
                tie_edges[idx].grievance = tie_edges[idx].grievance.max(tie.grievance);
            } else {
                seen_edges.insert(key, tie_edges.len());
                tie_edges.push(TieEdge {
                    a: key.0,
                    b: key.1,
                    familiarity: tie.familiarity,
                    grievance: tie.grievance,
                });
            }
        }
    }

    let mut groups = Vec::new();
    let mut group_sizes = Vec::new();
    for g in &state.groups {
        if g.dissolved_minute.is_some() {
            continue;
        }
        let living_members = group_member_counts.get(&g.id).copied().unwrap_or(0);
        if living_members > 0 {
            group_sizes.push(living_members);
        }
        let h_cm = mesh_height(mesh, g.flag.x.0, g.flag.y.0);
        groups.push(GroupSnap {
            id: g.id,
            flag_pos: Camera::cm_to_world(g.flag.x.0, h_cm, g.flag.y.0, half_cm).to_array(),
            fire_lit: g.fire_lit,
            fire_wood_kg: g.fire_wood.0,
            living_members,
        });
    }

    let mut huts = Vec::with_capacity(state.huts.len());
    let mut whole_huts = 0usize;
    for h in &state.huts {
        let abandoned = h.abandoned_minute.is_some();
        if !abandoned && h.logs >= state.config.hut_logs {
            whole_huts += 1;
        }
        let y_cm = mesh_height(mesh, h.position.x.0, h.position.y.0);
        huts.push(HutSnap {
            world_pos: Camera::cm_to_world(h.position.x.0, y_cm, h.position.y.0, half_cm)
                .to_array(),
            logs: h.logs,
            abandoned,
        });
    }

    let pt = &state.layout.places;
    let mut place_fill = Vec::with_capacity(pt.count);
    for id in 0..pt.count {
        let fill = match pt.kind[id] {
            PlaceKind::BerryThicket | PlaceKind::HazelThicket => {
                let cap = capacity_of(&state.config, pt.kind[id]).max(1) as f32;
                (state.food_stock[id] as f32 / cap).clamp(0.0, 1.0)
            }
            PlaceKind::WoodStand => {
                let w_cap = state.config.stand_wood_kg.0.max(1) as f32;
                let l_cap = state.config.stand_logs.max(1) as f32;
                let wf = state.wood_stock[id] as f32 / w_cap;
                let lf = state.log_stock[id] as f32 / l_cap;
                (0.45 * wf + 0.55 * lf).clamp(0.0, 1.0)
            }
            PlaceKind::StoneOutcrop => {
                let cap = state.config.outcrop_stones.max(1) as f32;
                (state.stone_stock[id] as f32 / cap).clamp(0.0, 1.0)
            }
        };
        place_fill.push(fill);
    }

    let followed = followed_id
        .and_then(|id| state.foragers.get(id))
        .map(|p| extract_followed_detail(state, half_cm, p));

    let history = build_macro_history(state);
    let last_m = history.last().copied().unwrap_or_default();
    let conc = group_concentration(&group_sizes, loners);
    let births_total = state
        .foragers
        .len()
        .saturating_sub(state.config.founders.max(0) as usize);

    LiveSnapshot {
        minute: minute.0,
        day: day_of(minute),
        minute_of_day: minute_of_day(minute),
        year: year_of(&state.config, minute),
        season: season_of(&state.config, minute),
        berry_crop: state.harvest.berries,
        hazel_crop: state.harvest.hazel,
        berries_in_season: in_window(&state.config, state.config.berry_season, minute),
        hazel_in_season: in_window(&state.config, state.config.nut_season, minute),
        living,
        under_15,
        births_total,
        deaths_total,
        active_groups: groups.len(),
        whole_huts,
        total_huts: huts.iter().filter(|h| !h.abandoned).count(),
        actual_days_per_sec,
        persons,
        groups,
        huts,
        place_fill,
        active_trails,
        followed,
        tie_edges,
        skill_points,
        history,
        latest_gini: last_m.store_gini,
        latest_buffer_days: last_m.buffer_days,
        latest_hhi: conc.hhi,
        latest_top_share: conc.top_group_share,
        total_swaps: state.totals.swapped_kcal,
        total_axe_sales: state.totals.axe_sales,
        total_stored_kcal,
    }
}

fn extract_followed_detail(
    state: &ValleyState,
    half_cm: f32,
    p: &valley_core::engine::Forager,
) -> FollowedDetail {
    let mesh = &state.nav.mesh;
    let am = age_milli(&state.config, p.birth_minute, state.minute);
    let food = carried_by_food(&p.carried);
    let carried_total = food.berries + food.nuts + food.fish;
    let actor = p.task_actor();
    let ld = load_of(&actor);
    let cur_load_kg = load_kg(&state.config, &ld).0;
    let sk = store_kcal(&p.store);
    let s_days = store_days(&state.config, p.nature.weight_kg, &p.store);
    let living_children = state
        .foragers
        .iter()
        .filter(|c| c.alive && (c.mother_id == Some(p.id) || c.father_id == Some(p.id)))
        .count();

    let (task, reason, route_desc, carried_by, nursing, active_route_line) = match &p.task {
        Some(t) => {
            let mut rdesc = "None".to_string();
            let mut line = Vec::new();
            if let Some(rid) = t.route_id
                && let Some(rp) = state.route_paths.get(&rid)
            {
                rdesc = format!("{} segs", rp.segments.len());
                if let Some(first) = rp.segments.first() {
                    let h = mesh_height(mesh, first.start.x.0, first.start.y.0);
                    line.push(
                        Camera::cm_to_world(first.start.x.0, h + 130, first.start.y.0, half_cm)
                            .to_array(),
                    );
                }
                for seg in &rp.segments {
                    let h = mesh_height(mesh, seg.end.x.0, seg.end.y.0);
                    line.push(
                        Camera::cm_to_world(seg.end.x.0, h + 130, seg.end.y.0, half_cm).to_array(),
                    );
                }
            }
            (
                Some(t.kind),
                Some(t.reason),
                rdesc,
                t.carrier_id,
                !t.carried_ids.is_empty(),
                line,
            )
        }
        None => (
            None,
            None,
            "Stationary".to_string(),
            None,
            false,
            Vec::new(),
        ),
    };

    let close_threshold = state.config.pair_familiarity_minutes.0.max(120);
    let mut ties_vec: Vec<TieSummary> = p
        .ties
        .iter()
        .filter_map(|(&other_id, tie)| {
            let other = state.foragers.get(other_id)?;
            let other_pt = position_at_map(
                &state.route_paths,
                other.position,
                other.task.as_ref(),
                state.minute,
            );
            let oh = mesh_height(mesh, other_pt.x.0, other_pt.y.0);
            Some(TieSummary {
                other_id,
                other_alive: other.alive,
                other_pos: Camera::cm_to_world(other_pt.x.0, oh + 140, other_pt.y.0, half_cm)
                    .to_array(),
                familiarity: tie.familiarity,
                credit: tie.credit,
                grievance: tie.grievance,
            })
        })
        .collect();
    let total_ties = ties_vec.len();
    let close_ties = ties_vec
        .iter()
        .filter(|t| t.other_alive && t.familiarity >= close_threshold)
        .count();
    ties_vec.sort_by(|a, b| {
        b.other_alive
            .cmp(&a.other_alive)
            .then_with(|| b.familiarity.cmp(&a.familiarity))
            .then_with(|| a.other_id.cmp(&b.other_id))
    });
    ties_vec.truncate(5);

    let remembered_ways = p
        .ways
        .ways
        .iter()
        .take(14)
        .map(|w| way_polyline(state, half_cm, &w.corridor, w.a, w.b))
        .collect();

    let mut prof = [0i32; 3];
    for (dst, &val) in prof.iter_mut().zip(p.skills.proficiency.iter()) {
        *dst = val;
    }

    FollowedDetail {
        id: p.id,
        alive: p.alive,
        sex: p.nature.sex,
        age_milli: am,
        group_id: p.group_id,
        death_causes: p.death_causes.clone(),
        task,
        reason,
        route_desc,
        energy_kcal: p.energy_kcal.0,
        reserve_max_kcal: p.nature.reserve_max_kcal.0.max(1),
        water_deficit_ml: p.water_deficit_ml.0,
        thirst_urgent_ml: p.nature.thirst_thresholds.urgent.0,
        thirst_fatal_ml: p.nature.thirst_thresholds.fatal.0.max(1),
        load_kg: cur_load_kg,
        load_cap_kg: p.nature.load_capacity_kg.0.max(1),
        carried_food_kcal: carried_total,
        carried_wood_kg: p.wood.0,
        store_kcal: sk,
        store_days: s_days,
        height_cm: p.nature.height_cm.0,
        weight_kg: p.nature.weight_kg.0,
        grip_kg: p.nature.grip_kg.0,
        traits: p.nature.traits.as_array(),
        partner_id: p.partner_id,
        mother_id: p.mother_id,
        father_id: p.father_id,
        living_children,
        pregnant: p.pregnancy.is_some(),
        nursing,
        carried_by,
        forage_skill: p.skills.forage_skill,
        wood_skill: p.skills.wood_skill,
        craft_skill: p.skills.craft_skill,
        forage_talent: p.talents.forage,
        wood_talent: p.talents.wood,
        craft_talent: p.talents.craft,
        axe_known_mask: p.known,
        axe_ideas_mask: p.ideas,
        axe_proficiency: prof,
        has_axe: p.axe.is_some(),
        axe_logs_left: p.axe.map_or(0, |a| a.logs_left),
        has_spare_axe: p.spare_axe.is_some(),
        total_ties,
        close_ties,
        top_ties: ties_vec,
        active_route_line,
        remembered_ways,
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn tint_jitter(base: [f32; 3], delta: f32) -> [f32; 3] {
    [
        (base[0] + delta).clamp(0.0, 1.0),
        (base[1] + delta * 0.9).clamp(0.0, 1.0),
        (base[2] + delta * 0.7).clamp(0.0, 1.0),
    ]
}

pub fn age_label(sex: Sex, age_milli: i32) -> &'static str {
    let years = age_years(age_milli);
    match (sex, years < 15) {
        (Sex::Female, true) => "Girl",
        (Sex::Male, true) => "Boy",
        (Sex::Female, false) => "Woman",
        (Sex::Male, false) => "Man",
    }
}

pub fn task_label(task: Option<TaskKind>) -> &'static str {
    match task {
        Some(TaskKind::Sleep) => "Sleeping",
        Some(TaskKind::Rest) => "Resting",
        Some(TaskKind::Walk) => "Walking",
        Some(TaskKind::Pick) => "Picking berries",
        Some(TaskKind::Nuts) => "Gathering nuts",
        Some(TaskKind::Fish) => "Fishing",
        Some(TaskKind::Drink) => "Drinking",
        Some(TaskKind::Gather) => "Gathering wood",
        Some(TaskKind::Cut) => "Cutting logs",
        Some(TaskKind::Make) => "Making axe",
        Some(TaskKind::Store) => "Storing nuts",
        Some(TaskKind::EatStore) => "Eating from store",
        Some(TaskKind::Carried) => "Being carried",
        None => "Idle",
    }
}

pub fn reason_label(reason: Option<ActionReason>) -> &'static str {
    match reason {
        Some(ActionReason::Drinking) => "Drinking",
        Some(ActionReason::SeekingWater) => "Seeking water",
        Some(ActionReason::NoKnownRoute) => "No known route",
        Some(ActionReason::GoingHome) => "Going home",
        Some(ActionReason::Night) => "Night",
        Some(ActionReason::FillingALoad) => "Filling a load",
        Some(ActionReason::Satiated) => "Satiated",
        Some(ActionReason::WaitingToSwap) => "Waiting to swap",
        Some(ActionReason::TooLateToSetOut) => "Too late to set out",
        Some(ActionReason::WaitingForRegrowth) => "Waiting for regrowth",
        Some(ActionReason::Foraging) => "Foraging",
        Some(ActionReason::GatheringNuts) => "Gathering nuts",
        Some(ActionReason::Fishing) => "Fishing",
        Some(ActionReason::Gathering) => "Gathering firewood",
        Some(ActionReason::SeekingFood) => "Seeking food",
        Some(ActionReason::SeekingWood) => "Seeking wood",
        Some(ActionReason::SeekingCompany) => "Seeking company",
        Some(ActionReason::WaitingForCompany) => "Waiting for company",
        Some(ActionReason::Exploring) => "Exploring",
        Some(ActionReason::Searching) => "Searching",
        Some(ActionReason::OutForAWalk) => "Out for a walk",
        Some(ActionReason::GoingHomeToRest) => "Going home to rest",
        Some(ActionReason::TakingALoadHome) => "Taking load home",
        Some(ActionReason::TakingALogHome) => "Taking log home",
        Some(ActionReason::MakingAnAxe) => "Making an axe",
        Some(ActionReason::GoingHomeToMakeAnAxe) => "Heading home to craft",
        Some(ActionReason::CuttingALog) => "Cutting a log",
        Some(ActionReason::SeekingATree) => "Seeking a tree",
        Some(ActionReason::WaitingForAnAxeBeingMade) => "Waiting for axe",
        Some(ActionReason::GoingHomeToWaitForAnAxe) => "Going home to wait",
        Some(ActionReason::PickingFoodToBuyAnAxe) => "Picking food for axe",
        Some(ActionReason::TakingFoodHomeToBuyAnAxe) => "Taking food for axe",
        Some(ActionReason::WaitingToBuyAnAxe) => "Waiting to buy axe",
        Some(ActionReason::FetchingAStone) => "Fetching stone",
        Some(ActionReason::PickingUpAStone) => "Picking up stone",
        Some(ActionReason::Practising) => "Practising",
        Some(ActionReason::GoingHomeToPractise) => "Going home to practise",
        Some(ActionReason::FetchingAStoneToPractise) => "Fetching stone to practise",
        Some(ActionReason::GatheringNutsForTheStore) => "Storing nuts",
        Some(ActionReason::TakingNutsHomeToStore) => "Carrying nuts home",
        Some(ActionReason::EatingFromTheStore) => "Eating stored nuts",
        Some(ActionReason::GoingHomeToEatFromTheStore) => "Heading home to eat",
        Some(ActionReason::GatheringFoodForTheFamily) => "Foraging for family",
        Some(ActionReason::WaitingToBeCarried) => "Waiting to be carried",
        Some(ActionReason::Carried) => "Being carried",
        None => "—",
    }
}

pub fn death_cause_label(cause: DeathCause) -> &'static str {
    match cause {
        DeathCause::Starvation => "Starvation",
        DeathCause::Dehydration => "Dehydration",
        DeathCause::StarvationAndDehydration => "Starvation & Dehydration",
        DeathCause::Illness => "Illness",
    }
}

/// Unused-config guard helper ensuring `ValleyConfig` stays referenced cleanly.
#[allow(dead_code)]
pub fn _config_check(_c: &ValleyConfig) {}
