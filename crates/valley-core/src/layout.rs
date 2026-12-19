//! World layout builder: site placement, plant tables, spatial indices, founder scattered/grouped
//! starts, and founder birth minutes ported from `archive/ts-browser-life19:src/valley/layout.ts`.

use std::collections::BTreeSet;

use crate::config::ValleyConfig;
use crate::geometry::{distance_sq_xy, ring_offset};
use crate::mesh::{
    ChunkLinks, GROUND_AREA, GroundMesh, MeshSettings, build_chunk_links, build_mesh,
    circle_walkable, on_walkable_ground, walkable_triangle,
};
use crate::nature::{NatureDraws, PersonNature, body_factor, draw_nature, personality_factor};
use crate::places::{PlaceTable, SpatialIndex, build_places};
use crate::rng::{StreamKind, derive_stream_seed, random_int};
use crate::terrain::{DIRT, GRASS, STONE, Terrain, cell_of, generate_terrain};
use crate::units::{Cm, MINUTES_PER_DAY, Minute, PointCm};

/// Maximum consecutive failed draws before layout placement fails.
pub const PLACEMENT_DRAWS: usize = 10_000;

/// Bitmask of allowed ground surfaces for each site/plant category.
pub const BUSH_GROUNDS: u8 = (1 << GRASS) | (1 << DIRT);
pub const HAZEL_GROUNDS: u8 = (1 << GRASS) | (1 << DIRT);
pub const TREE_GROUNDS: u8 = (1 << GRASS) | (1 << DIRT);
pub const OUTCROP_GROUNDS: u8 = (1 << GRASS) | (1 << DIRT) | (1 << STONE);

/// Columnar list of point entities tied to parent site indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plants {
    pub count: usize,
    pub x: Vec<i32>,
    pub y: Vec<i32>,
    pub site: Vec<i32>,
}

/// Complete immutable geography, navigation mesh, places, plants, and starting hearths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValleyLayout {
    pub places: PlaceTable,
    pub mesh: GroundMesh,
    /// Ground class of each mesh triangle (with outcrops applied) at its centroid.
    pub nav_ground: Vec<u8>,
    pub chunk_links: ChunkLinks,
    pub place_index: SpatialIndex,
    pub camp: PointCm,
    pub terrain: Terrain,
    /// Cell ground classes with outcrop stone applied.
    pub ground: Vec<u8>,
    pub site_points: Plants,
    pub site_index: SpatialIndex,
    pub food_chunks: SpatialIndex,
    pub wood_chunks: SpatialIndex,
    pub tree_chunks: SpatialIndex,
    pub stone_chunks: SpatialIndex,
    pub thickets: Vec<PointCm>,
    pub hazel_thickets: Vec<PointCm>,
    pub stands: Vec<PointCm>,
    pub outcrops: Vec<PointCm>,
    pub bushes: Plants,
    pub hazels: Plants,
    pub food_plants: Plants,
    pub trees: Plants,
    pub stones: Plants,
    pub wood_plants: Plants,
    pub hearths: Vec<PointCm>,
    pub bush_index: SpatialIndex,
    pub hazel_index: SpatialIndex,
    pub food_index: SpatialIndex,
    pub tree_index: SpatialIndex,
    pub wood_index: SpatialIndex,
    pub stone_index: SpatialIndex,
}

/// Failure when terrain or layout entities cannot be placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutError(pub String);

impl core::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

struct Draws {
    state: u32,
}

impl Draws {
    fn new(state: u32) -> Self {
        Self { state }
    }

    #[inline]
    fn int(&mut self, max_exclusive: u32) -> i32 {
        let (val, next) = random_int(self.state, max_exclusive);
        self.state = next;
        val as i32
    }
}

/// Born talent z-scores for foraging, wood, and craft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Talents {
    pub forage: i32,
    pub wood: i32,
    pub craft: i32,
}

/// Drawn founder talents and known axe technique bitmask (`1` = flaked, `2` = tranchet, `4` = ground).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FounderTalent {
    pub talents: Talents,
    pub known: u8,
}

/// Draws every founder's talents and starting axe techniques from the `Talent` stream.
pub fn draw_talents(config: &ValleyConfig) -> Vec<FounderTalent> {
    let mut draws = NatureDraws::new(derive_stream_seed(config.seed, StreamKind::Talent));
    let count = config.founders.max(0) as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let talents = Talents {
            forage: draws.normal(),
            wood: draws.normal(),
            craft: draws.normal(),
        };
        let tranchet = draws.int(1_000) < config.founder_tranchet_per_mille.0;
        let ground = draws.int(1_000) < config.founder_ground_per_mille.0;
        let known = 1u8 | if tranchet { 2 } else { 0 } | if ground { 4 } else { 0 };
        out.push(FounderTalent { talents, known });
    }
    out
}

/// Draws every founder's correlated body, personality traits, and derived nature from
/// the independent `Body` and `Traits` streams. Missing ages default to `18_000` (18 years).
pub fn draw_natures(
    config: &ValleyConfig,
    ages_milli: &[i32],
) -> Result<Vec<PersonNature>, LayoutError> {
    let mut bodies = NatureDraws::new(derive_stream_seed(config.seed, StreamKind::Body));
    let mut traits = NatureDraws::new(derive_stream_seed(config.seed, StreamKind::Traits));
    let bf = body_factor(config).map_err(LayoutError)?;
    let tf = personality_factor(config).map_err(LayoutError)?;
    let count = config.founders.max(0) as usize;
    let mut out = Vec::with_capacity(count);
    for id in 0..count {
        let age = ages_milli.get(id).copied().unwrap_or(18_000);
        out.push(draw_nature(config, &mut bodies, &mut traits, &bf, &tf, age));
    }
    Ok(out)
}

/// Draws every founder's birth minute from the `Age` stream so at minute 0 they have exact drawn age.
pub fn draw_birth_minutes(config: &ValleyConfig) -> Vec<Minute> {
    let mut state = derive_stream_seed(config.seed, StreamKind::Age);
    let (first, last) = config.founder_age_years;
    let year_span = u32::try_from(last - first + 1).expect("founder_age_years min <= max");
    let dpy_u = u32::try_from(config.days_per_year).expect("positive days_per_year");
    let mut out = Vec::with_capacity(config.founders.max(0) as usize);
    for _ in 0..config.founders {
        let (years, s1) = random_int(state, year_span);
        let (day, s2) = random_int(s1, dpy_u);
        state = s2;
        let age_days = (i64::from(first) + i64::from(years)) * i64::from(config.days_per_year)
            + i64::from(day);
        out.push(Minute(-age_days * MINUTES_PER_DAY));
    }
    out
}

/// True when `p` stands in the mesh's largest walkable region.
#[inline]
pub fn on_main_land(mesh: &GroundMesh, p: PointCm) -> bool {
    walkable_triangle(mesh, p).is_some_and(|t| mesh.region[t] == mesh.main_region)
}

/// True when `p` stands on walkable ground and its terrain cell matches bitmask `grounds`.
#[inline]
pub fn on_ground(
    terrain: &Terrain,
    mesh: &GroundMesh,
    ground: &[u8],
    p: PointCm,
    grounds: u8,
) -> bool {
    on_walkable_ground(mesh, p) && ((grounds >> ground[cell_of(terrain, p.x.0, p.y.0)]) & 1) == 1
}

/// True when the disk of `radius` around `p` lies wholly on walkable ground matching `grounds`.
pub fn circle_on_ground(
    terrain: &Terrain,
    mesh: &GroundMesh,
    ground: &[u8],
    p: PointCm,
    radius: Cm,
    grounds: u8,
) -> bool {
    let r = radius.0;
    let size = (terrain.cells as i32) * terrain.cell_cm.0;
    if p.x.0 - r < 0 || p.y.0 - r < 0 || p.x.0 + r > size || p.y.0 + r > size {
        return false;
    }
    if !on_ground(terrain, mesh, ground, p, grounds) || !circle_walkable(mesh, p, radius) {
        return false;
    }
    let cell_cm = terrain.cell_cm.0;
    let cells = terrain.cells as i32;
    let i0 = 0.max((p.x.0 - r).div_euclid(cell_cm));
    let i1 = (cells - 1).min((p.x.0 + r).div_euclid(cell_cm));
    let j0 = 0.max((p.y.0 - r).div_euclid(cell_cm));
    let j1 = (cells - 1).min((p.y.0 + r).div_euclid(cell_cm));
    let r_sq = (i64::from(r) * i64::from(r)) as u64;
    for j in j0..=j1 {
        for i in i0..=i1 {
            let cx = p.x.0.clamp(i * cell_cm, (i + 1) * cell_cm);
            let cy = p.y.0.clamp(j * cell_cm, (j + 1) * cell_cm);
            if distance_sq_xy(cx, cy, p.x.0, p.y.0) <= r_sq
                && ((grounds >> ground[(j as usize) * terrain.cells + (i as usize)]) & 1) == 0
            {
                return false;
            }
        }
    }
    true
}

/// Concatenates two plant tables preserving IDs and site references.
pub fn join_plants(first: &Plants, second: &Plants) -> Plants {
    let count = first.count + second.count;
    let mut x = Vec::with_capacity(count);
    let mut y = Vec::with_capacity(count);
    let mut site = Vec::with_capacity(count);
    x.extend_from_slice(&first.x);
    x.extend_from_slice(&second.x);
    y.extend_from_slice(&first.y);
    y.extend_from_slice(&second.y);
    site.extend_from_slice(&first.site);
    site.extend_from_slice(&second.site);
    Plants { count, x, y, site }
}

#[inline]
pub fn wood_plants_of(trees: &Plants, bushes: &Plants) -> Plants {
    join_plants(trees, bushes)
}

#[inline]
pub fn food_plants_of(bushes: &Plants, hazels: &Plants) -> Plants {
    join_plants(bushes, hazels)
}

fn plants_of(sites: &[PointCm]) -> Plants {
    let count = sites.len();
    let mut x = Vec::with_capacity(count);
    let mut y = Vec::with_capacity(count);
    let mut site = Vec::with_capacity(count);
    for (idx, &pt) in sites.iter().enumerate() {
        x.push(pt.x.0);
        y.push(pt.y.0);
        site.push(idx as i32);
    }
    Plants { count, x, y, site }
}

/// Builds a spatial bucket index over `xs[from..to], ys[from..to]`.
pub fn build_index_slice(
    xs: &[i32],
    ys: &[i32],
    cell_cm: Cm,
    valley_size_cm: Cm,
    from: usize,
    to: usize,
) -> SpatialIndex {
    let cells = (valley_size_cm.0 / cell_cm.0) as usize + 1;
    let mut buckets = vec![Vec::new(); cells * cells];
    for id in from..to {
        let col = (xs[id] / cell_cm.0) as usize;
        let row = (ys[id] / cell_cm.0) as usize;
        buckets[row * cells + col].push(id);
    }
    SpatialIndex {
        cell_cm: cell_cm.0,
        cells,
        buckets,
    }
}

/// Builds a spatial bucket index over all plants in `plants`.
pub fn build_plant_index(plants: &Plants, cell_cm: Cm, valley_size_cm: Cm) -> SpatialIndex {
    build_index_slice(
        &plants.x,
        &plants.y,
        cell_cm,
        valley_size_cm,
        0,
        plants.count,
    )
}

/// Draws scattered founder start points on the main land using independent per-founder streams.
pub fn draw_starts(
    config: &ValleyConfig,
    terrain: &Terrain,
    mesh: &GroundMesh,
    ground: &[u8],
) -> Result<Vec<PointCm>, LayoutError> {
    let mut draws = Draws::new(derive_stream_seed(
        config.seed,
        StreamKind::Start { forager_id: 0 },
    ));
    let origin = (config.valley_size_cm.0 - config.start_area_cm.0).div_euclid(2);
    let span = u32::try_from(config.start_area_cm.0 + 1).expect("positive start_area_cm");
    let min_spacing_sq =
        (i64::from(config.start_spacing_cm.0) * i64::from(config.start_spacing_cm.0)) as u64;
    let target = config.founders.max(0) as usize;
    let mut starts: Vec<PointCm> = Vec::with_capacity(target);
    let mut failed = 0usize;

    while starts.len() < target {
        let x = origin + draws.int(span);
        let y = origin + draws.int(span);
        let pt = PointCm::new(Cm(x), Cm(y));
        let habitable = circle_on_ground(terrain, mesh, ground, pt, Cm(40), BUSH_GROUNDS);
        let connected = on_main_land(mesh, pt);
        let spaced = starts
            .iter()
            .all(|&other| distance_sq_xy(x, y, other.x.0, other.y.0) >= min_spacing_sq);
        if habitable && connected && spaced {
            starts.push(pt);
            draws = Draws::new(derive_stream_seed(
                config.seed,
                StreamKind::Start {
                    forager_id: starts.len() as u32,
                },
            ));
            failed = 0;
        } else {
            failed += 1;
            if failed >= PLACEMENT_DRAWS {
                return Err(LayoutError(
                    "The foragers' starts cannot all be placed".to_string(),
                ));
            }
        }
    }
    Ok(starts)
}

#[inline]
fn ceil_isqrt_i32(n: i32) -> i32 {
    if n <= 0 {
        return 0;
    }
    let nu = n as u64;
    let r = nu.isqrt();
    if r * r == nu {
        r as i32
    } else {
        (r + 1) as i32
    }
}

/// Generates terrain, constrained mesh, resource places, outcrops, plants, and starting hearths.
pub fn generate_layout(config: &ValleyConfig) -> Result<ValleyLayout, LayoutError> {
    let mut draws = Draws::new(derive_stream_seed(config.seed, StreamKind::Layout));
    let terrain = generate_terrain(config).map_err(|e| LayoutError(e.0))?;
    let mesh = build_mesh(&terrain, &MeshSettings::from_config(config));
    let base = &terrain.ground;
    let size = config.valley_size_cm.0;
    let mut camp = PointCm::new(Cm(size / 2), Cm(size / 2));

    if !config.scattered {
        let half_cell = terrain.cell_cm.0 / 2;
        let cell_pt = |id: usize| {
            PointCm::new(
                Cm(((id % terrain.cells) as i32) * terrain.cell_cm.0 + half_cell),
                Cm(((id / terrain.cells) as i32) * terrain.cell_cm.0 + half_cell),
            )
        };
        let mut candidates: Vec<(u64, usize)> = (0..(terrain.cells * terrain.cells))
            .map(|id| {
                let p = cell_pt(id);
                (distance_sq_xy(p.x.0, p.y.0, camp.x.0, camp.y.0), id)
            })
            .collect();
        candidates.sort_unstable();
        let camp_radius = Cm(config.hut_ring_cm.0 * ceil_isqrt_i32(config.founders) + 200);
        let valid = candidates.into_iter().find_map(|(_, id)| {
            let p = cell_pt(id);
            if on_main_land(&mesh, p)
                && circle_on_ground(&terrain, &mesh, base, p, camp_radius, BUSH_GROUNDS)
            {
                Some(p)
            } else {
                None
            }
        });
        camp = valid.ok_or_else(|| {
            LayoutError("No dry camp with room for the initial hearth slots".to_string())
        })?;
    }

    let kinds = [
        config.thicket_count.max(0) as usize,
        config.hazel_thicket_count.max(0) as usize,
        config.stand_count.max(0) as usize,
        config.outcrop_count.max(0) as usize,
    ];
    let kind_grounds = [BUSH_GROUNDS, HAZEL_GROUNDS, TREE_GROUNDS, OUTCROP_GROUNDS];
    let kind_radii = [
        config.thicket_radius_cm,
        config.hazel_thicket_radius_cm,
        config.stand_radius_cm,
        config.outcrop_radius_cm,
    ];
    let total: usize = kinds.iter().sum();
    let span = u32::try_from(size - 2 * config.site_margin_cm.0 + 1).expect("positive site span");
    let camp_clear_sq =
        (i64::from(config.camp_clearing_cm.0) * i64::from(config.camp_clearing_cm.0)) as u64;
    let spacing = config.site_spacing_cm.0;
    let spacing_sq = (i64::from(spacing) * i64::from(spacing)) as u64;
    let grid_cells = (size / spacing) as usize + 1;
    let mut grid: Vec<Vec<PointCm>> = vec![Vec::new(); grid_cells * grid_cells];
    let mut centres: Vec<PointCm> = Vec::with_capacity(total);
    let mut failed = 0usize;

    while centres.len() < total {
        let x = config.site_margin_cm.0 + draws.int(span);
        let y = config.site_margin_cm.0 + draws.int(span);
        let pt = PointCm::new(Cm(x), Cm(y));
        let mut idx = centres.len();
        let mut kind = 0usize;
        while kind < 3 && idx >= kinds[kind] {
            idx -= kinds[kind];
            kind += 1;
        }
        let clear_camp = distance_sq_xy(x, y, camp.x.0, camp.y.0) >= camp_clear_sq;
        let gx = x / spacing;
        let gy = y / spacing;
        let gc = grid_cells as i32;
        let mut clear_others = clear_camp;
        if clear_others {
            'check: for row in (gy - 1).max(0)..=(gy + 1).min(gc - 1) {
                for col in (gx - 1).max(0)..=(gx + 1).min(gc - 1) {
                    for &other in &grid[(row as usize) * grid_cells + (col as usize)] {
                        if distance_sq_xy(x, y, other.x.0, other.y.0) < spacing_sq {
                            clear_others = false;
                            break 'check;
                        }
                    }
                }
            }
        }
        if clear_others
            && circle_on_ground(
                &terrain,
                &mesh,
                base,
                pt,
                kind_radii[kind],
                kind_grounds[kind],
            )
        {
            centres.push(pt);
            grid[(gy as usize) * grid_cells + (gx as usize)].push(pt);
            failed = 0;
        } else {
            failed += 1;
            if failed >= PLACEMENT_DRAWS {
                return Err(LayoutError(
                    "The thickets, hazel thickets, stands and outcrops cannot all be placed"
                        .to_string(),
                ));
            }
        }
    }

    let s0 = kinds[0];
    let s1 = s0 + kinds[1];
    let s2 = s1 + kinds[2];
    let thickets = centres[..s0].to_vec();
    let hazel_thickets = centres[s0..s1].to_vec();
    let stands = centres[s1..s2].to_vec();
    let outcrops = centres[s2..].to_vec();

    let mut ground = base.clone();
    let half = terrain.cell_cm.0 / 2;
    let cell_cm = terrain.cell_cm.0;
    let cells = terrain.cells as i32;
    let outcrop_r = config.outcrop_radius_cm.0;
    let outcrop_r_sq = (i64::from(outcrop_r) * i64::from(outcrop_r)) as u64;
    for &centre in &outcrops {
        let i0 = 0.max((centre.x.0 - outcrop_r).div_euclid(cell_cm));
        let i1 = (cells - 1).min((centre.x.0 + outcrop_r).div_euclid(cell_cm));
        let j0 = 0.max((centre.y.0 - outcrop_r).div_euclid(cell_cm));
        let j1 = (cells - 1).min((centre.y.0 + outcrop_r).div_euclid(cell_cm));
        for j in j0..=j1 {
            for i in i0..=i1 {
                if distance_sq_xy(
                    i * cell_cm + half,
                    j * cell_cm + half,
                    centre.x.0,
                    centre.y.0,
                ) <= outcrop_r_sq
                {
                    ground[(j as usize) * terrain.cells + (i as usize)] = STONE;
                }
            }
        }
    }
    let mut stone_cells = BTreeSet::new();
    for &stone in &outcrops {
        let cid = cell_of(&terrain, stone.x.0, stone.y.0);
        ground[cid] = STONE;
        stone_cells.insert(cid);
    }

    // Grouped-start camp clearing runs after site placement so it never moves any natural site.
    if !config.scattered {
        for j in 0..terrain.cells {
            for i in 0..terrain.cells {
                let index = j * terrain.cells + i;
                if ground[index] == STONE
                    && !stone_cells.contains(&index)
                    && distance_sq_xy(
                        (i as i32) * cell_cm + half,
                        (j as i32) * cell_cm + half,
                        camp.x.0,
                        camp.y.0,
                    ) <= camp_clear_sq
                {
                    ground[index] = DIRT;
                }
            }
        }
    }

    let bushes = plants_of(&thickets);
    let hazels = plants_of(&hazel_thickets);
    let food_plants = food_plants_of(&bushes, &hazels);
    let trees = plants_of(&stands);
    let stones = plants_of(&outcrops);
    let wood_plants = wood_plants_of(&trees, &bushes);

    let mut nav_ground = vec![0u8; mesh.triangles];
    for t in 0..mesh.triangles {
        let col = (terrain.cells - 1).min((mesh.cx[t] / cell_cm) as usize);
        let row = (terrain.cells - 1).min((mesh.cy[t] / cell_cm) as usize);
        nav_ground[t] = ground[row * terrain.cells + col];
    }
    let chunk_links = build_chunk_links(&mesh);

    let hearths = if config.scattered {
        draw_starts(config, &terrain, &mesh, &ground)?
    } else {
        (0..config.founders.max(0) as usize)
            .map(|slot| {
                let offset = ring_offset(config.hut_ring_cm, slot);
                PointCm::new(camp.x + offset.x, camp.y + offset.y)
            })
            .collect()
    };

    let site_points = plants_of(&centres);
    let places = build_places(config, [&thickets, &hazel_thickets, &stands, &outcrops]);
    let place_index = build_index_slice(
        &places.x,
        &places.y,
        config.chunk_cm,
        config.valley_size_cm,
        0,
        places.count,
    );
    let size_cm = config.valley_size_cm;
    let site_index = build_plant_index(&site_points, config.perception_radius_cm, size_cm);
    let food_chunks = build_plant_index(&food_plants, config.chunk_cm, size_cm);
    let wood_chunks = build_plant_index(&wood_plants, config.chunk_cm, size_cm);
    let tree_chunks = build_plant_index(&trees, config.chunk_cm, size_cm);
    let stone_chunks = build_plant_index(&stones, config.chunk_cm, size_cm);
    let bush_index = build_index_slice(
        &food_plants.x,
        &food_plants.y,
        config.perception_radius_cm,
        size_cm,
        0,
        bushes.count,
    );
    let hazel_index = build_index_slice(
        &food_plants.x,
        &food_plants.y,
        config.perception_radius_cm,
        size_cm,
        bushes.count,
        food_plants.count,
    );
    let food_index = build_plant_index(&food_plants, config.perception_radius_cm, size_cm);
    let tree_index = build_plant_index(&trees, config.perception_radius_cm, size_cm);
    let wood_index = build_plant_index(&wood_plants, config.perception_radius_cm, size_cm);
    let stone_index = build_plant_index(&stones, config.perception_radius_cm, size_cm);

    Ok(ValleyLayout {
        places,
        mesh,
        nav_ground,
        chunk_links,
        place_index,
        camp,
        terrain,
        ground,
        site_points,
        site_index,
        food_chunks,
        wood_chunks,
        tree_chunks,
        stone_chunks,
        thickets,
        hazel_thickets,
        stands,
        outcrops,
        bushes,
        hazels,
        food_plants,
        trees,
        stones,
        wood_plants,
        hearths,
        bush_index,
        hazel_index,
        food_index,
        tree_index,
        wood_index,
        stone_index,
    })
}

/// Returns the placement failure message, or `None` when a valid layout builds cleanly.
pub fn layout_error(config: &ValleyConfig) -> Option<String> {
    generate_layout(config).err().map(|e| e.0)
}

/// Visits every plant within `radius` of `(x, y)` cell by cell.
pub fn for_each_plant_within(
    index: &SpatialIndex,
    plants: &Plants,
    x: i32,
    y: i32,
    radius: i32,
    mut visit: impl FnMut(usize),
) {
    let cell_cm = i64::from(index.cell_cm);
    let cells = index.cells as i64;
    let r = i64::from(radius);
    let x0 = 0.max((i64::from(x) - r).div_euclid(cell_cm));
    let x1 = (cells - 1).min((i64::from(x) + r).div_euclid(cell_cm));
    let y0 = 0.max((i64::from(y) - r).div_euclid(cell_cm));
    let y1 = (cells - 1).min((i64::from(y) + r).div_euclid(cell_cm));
    let r_sq = (r * r) as u64;
    for cy in y0..=y1 {
        for cx in x0..=x1 {
            for &id in &index.buckets[(cy as usize) * index.cells + (cx as usize)] {
                if distance_sq_xy(plants.x[id], plants.y[id], x, y) <= r_sq {
                    visit(id);
                }
            }
        }
    }
}

/// Visits indexed plants ring-by-ring outwards from the cell holding `(x, y)`.
pub fn for_each_ring_outwards(
    index: &SpatialIndex,
    x: i32,
    y: i32,
    mut go_on: impl FnMut(i64) -> bool,
    mut visit: impl FnMut(usize),
) {
    let cell_cm = i64::from(index.cell_cm);
    let cells = index.cells as i64;
    let cx = i64::from(x).div_euclid(cell_cm).clamp(0, cells - 1);
    let cy = i64::from(y).div_euclid(cell_cm).clamp(0, cells - 1);
    let rings = cx.max(cy).max(cells - 1 - cx).max(cells - 1 - cy);
    for ring in 0..=rings {
        let floor = 0.max((ring - 1) * cell_cm);
        if !go_on(floor) {
            break;
        }
        for row in (cy - ring)..=(cy + ring) {
            if row < 0 || row >= cells {
                continue;
            }
            let edge = row == cy - ring || row == cy + ring;
            let step = if edge { 1 } else { 2 * ring };
            let mut col = cx - ring;
            while col <= cx + ring {
                if col >= 0 && col < cells {
                    for &id in &index.buckets[(row as usize) * index.cells + (col as usize)] {
                        visit(id);
                    }
                }
                if ring == 0 {
                    break;
                }
                col += step;
            }
        }
    }
}

/// Nearest plant within `range` passing `accept`, breaking ties by lowest ID.
pub fn nearest_plant(
    index: &SpatialIndex,
    plants: &Plants,
    x: i32,
    y: i32,
    mut accept: impl FnMut(usize) -> bool,
    range: Option<i64>,
) -> Option<usize> {
    let best = core::cell::Cell::new(None::<usize>);
    let best_sq = core::cell::Cell::new(u64::MAX);
    let max_sq = range.map_or(u64::MAX, |r| {
        (r.max(0) as u64).saturating_mul(r.max(0) as u64)
    });
    for_each_ring_outwards(
        index,
        x,
        y,
        |floor| {
            let f_u = floor as u64;
            range.is_none_or(|r| floor <= r) && f_u.saturating_mul(f_u) <= best_sq.get()
        },
        |id| {
            let sq = distance_sq_xy(plants.x[id], plants.y[id], x, y);
            let cur_sq = best_sq.get();
            let better = sq < cur_sq || (sq == cur_sq && best.get().is_none_or(|b| id < b));
            if better && sq <= max_sq && accept(id) {
                best.set(Some(id));
                best_sq.set(sq);
            }
        },
    );
    best.get()
}

/// Ensures nav mesh ground slice has no water triangles classified as wrong ground region.
#[inline]
pub fn is_ground_triangle(mesh: &GroundMesh, t: usize) -> bool {
    mesh.area[t] == GROUND_AREA
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::distance;
    use crate::mesh::{MeshSettings, mesh_violations};
    use crate::water::water_violations;
    use std::collections::BTreeSet;

    #[test]
    fn layout_is_deterministic_and_places_sites_with_spacing_and_clearings() {
        let cfg = ValleyConfig::flat_land();
        let layout = generate_layout(&cfg).expect("flat layout");
        let again = generate_layout(&cfg).expect("repeat layout");
        assert_eq!(again.bushes.x, layout.bushes.x);
        assert_eq!(again.trees.y, layout.trees.y);

        let other = generate_layout(&ValleyConfig {
            seed: 1,
            ..cfg.clone()
        })
        .expect("seed 1");
        assert_ne!(other.bushes.x, layout.bushes.x);

        let mut centres = layout.thickets.clone();
        centres.extend_from_slice(&layout.stands);
        assert_eq!(
            centres.len(),
            (cfg.thicket_count + cfg.stand_count) as usize
        );
        let clear_sq =
            (i64::from(cfg.camp_clearing_cm.0) * i64::from(cfg.camp_clearing_cm.0)) as u64;
        let spacing_sq =
            (i64::from(cfg.site_spacing_cm.0) * i64::from(cfg.site_spacing_cm.0)) as u64;
        for (i, &c) in centres.iter().enumerate() {
            assert!(distance_sq_xy(c.x.0, c.y.0, layout.camp.x.0, layout.camp.y.0) >= clear_sq);
            for coord in [c.x.0, c.y.0] {
                assert!(coord >= cfg.site_margin_cm.0);
                assert!(coord <= cfg.valley_size_cm.0 - cfg.site_margin_cm.0);
            }
            for &other_c in &centres[(i + 1)..] {
                assert!(distance_sq_xy(c.x.0, c.y.0, other_c.x.0, other_c.y.0) >= spacing_sq);
            }
        }

        assert_eq!(
            layout.places.count,
            (cfg.thicket_count + cfg.hazel_thicket_count + cfg.stand_count + cfg.outcrop_count)
                as usize
        );
        let mut all_centres = layout.thickets.clone();
        all_centres.extend_from_slice(&layout.hazel_thickets);
        all_centres.extend_from_slice(&layout.stands);
        all_centres.extend_from_slice(&layout.outcrops);
        for (id, &c) in all_centres.iter().enumerate() {
            assert_eq!(layout.places.x[id], c.x.0);
            assert_eq!(layout.places.y[id], c.y.0);
        }
    }

    #[test]
    fn grouped_and_scattered_starts_preserve_plants_and_ring_geometry() {
        let cfg = ValleyConfig::flat_land();
        let scattered = generate_layout(&cfg).expect("scattered layout");
        let grouped = generate_layout(&ValleyConfig {
            scattered: false,
            ..cfg.clone()
        })
        .expect("grouped layout");

        assert_eq!(grouped.bushes.x, scattered.bushes.x);
        assert_eq!(grouped.trees.y, scattered.trees.y);
        assert_eq!(
            grouped.hearths[0],
            PointCm::new(grouped.camp.x - Cm(494), grouped.camp.y - Cm(494))
        );
        assert_eq!(
            grouped.hearths[3],
            PointCm::new(grouped.camp.x + Cm(700), grouped.camp.y)
        );
        for &h in &grouped.hearths {
            assert!((distance(h, grouped.camp).0 - 700).abs() <= 2);
        }

        let start_spacing_sq =
            (i64::from(cfg.start_spacing_cm.0) * i64::from(cfg.start_spacing_cm.0)) as u64;
        for (i, &s) in scattered.hearths.iter().enumerate() {
            assert!(s.x.0 >= 0 && s.y.0 <= cfg.valley_size_cm.0);
            for &prev in &scattered.hearths[..i] {
                assert!(distance_sq_xy(s.x.0, s.y.0, prev.x.0, prev.y.0) >= start_spacing_sq);
            }
        }

        let eight = draw_starts(
            &ValleyConfig {
                founders: 8,
                ..cfg.clone()
            },
            &scattered.terrain,
            &scattered.mesh,
            &scattered.ground,
        )
        .expect("8 starts");
        let nine = draw_starts(
            &ValleyConfig { founders: 9, ..cfg },
            &scattered.terrain,
            &scattered.mesh,
            &scattered.ground,
        )
        .expect("9 starts");
        assert_eq!(nine.len(), 9);
        assert_eq!(&nine[..8], &eight[..]);
    }

    #[test]
    fn spatial_queries_and_wood_plants_match_brute_force() {
        let cfg = ValleyConfig::flat_land();
        let layout = generate_layout(&cfg).expect("flat layout");
        assert_eq!(
            layout.wood_plants.count,
            layout.trees.count + layout.bushes.count
        );
        assert_eq!(layout.wood_plants.x[3], layout.trees.x[3]);
        assert_eq!(
            layout.wood_plants.y[layout.trees.count + 5],
            layout.bushes.y[5]
        );
        assert_eq!(
            layout.wood_plants.site[layout.trees.count + 5],
            layout.bushes.site[5]
        );

        let bx = layout.bushes.x[10] + 500;
        let by = layout.bushes.y[10] - 700;
        let mut found = Vec::new();
        for_each_plant_within(
            &layout.bush_index,
            &layout.food_plants,
            bx,
            by,
            cfg.perception_radius_cm.0,
            |id| found.push(id),
        );
        found.sort_unstable();
        let r_sq =
            (i64::from(cfg.perception_radius_cm.0) * i64::from(cfg.perception_radius_cm.0)) as u64;
        let expected: Vec<usize> = (0..layout.bushes.count)
            .filter(|&id| {
                distance_sq_xy(layout.food_plants.x[id], layout.food_plants.y[id], bx, by) <= r_sq
            })
            .collect();
        assert_eq!(found, expected);

        for (x, y) in [
            (0, 0),
            (30_000, 30_000),
            (layout.bushes.x[5], layout.bushes.y[5]),
            (59_000, 12_345),
        ] {
            let accept = |id: usize| !id.is_multiple_of(7);
            let brute = (0..layout.bushes.count)
                .filter(|&id| accept(id))
                .min_by_key(|&id| {
                    (
                        distance_sq_xy(layout.food_plants.x[id], layout.food_plants.y[id], x, y),
                        id,
                    )
                });
            assert_eq!(
                nearest_plant(&layout.bush_index, &layout.food_plants, x, y, accept, None),
                brute
            );
        }
        assert_eq!(
            nearest_plant(
                &layout.bush_index,
                &layout.food_plants,
                0,
                0,
                |_| false,
                None
            ),
            None
        );
    }

    #[test]
    fn small_moraine_layout_places_outcrops_stone_and_valid_plant_ground() {
        let cfg = ValleyConfig {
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
        };
        let layout = generate_layout(&cfg).expect("small moraine layout");
        assert!(water_violations(&layout.terrain.water).is_empty());
        assert_eq!(
            mesh_violations(
                &layout.mesh,
                &layout.terrain,
                &MeshSettings::from_config(&cfg)
            ),
            Vec::<String>::new()
        );
        for &outcrop in &layout.outcrops {
            assert_eq!(
                layout.ground[cell_of(&layout.terrain, outcrop.x.0, outcrop.y.0)],
                STONE
            );
        }
        let kinds: BTreeSet<u8> = layout.ground.iter().copied().collect();
        assert_eq!(kinds, BTreeSet::from([GRASS, DIRT, STONE]));
        for (plants, grounds) in [
            (&layout.bushes, BUSH_GROUNDS),
            (&layout.hazels, HAZEL_GROUNDS),
            (&layout.trees, TREE_GROUNDS),
        ] {
            for id in 0..plants.count {
                let p = PointCm::new(Cm(plants.x[id]), Cm(plants.y[id]));
                assert!(on_ground(
                    &layout.terrain,
                    &layout.mesh,
                    &layout.ground,
                    p,
                    grounds
                ));
            }
        }
        for &hearth in &layout.hearths {
            assert_ne!(
                layout.ground[cell_of(&layout.terrain, hearth.x.0, hearth.y.0)],
                STONE
            );
        }
    }

    #[test]
    fn canonical_default_valley_generates_clean_terrain_water_and_mesh() {
        let cfg = ValleyConfig::default();
        assert_eq!(cfg.validate(), Ok(()));
        let terrain = generate_terrain(&cfg).expect("canonical terrain");
        assert!(water_violations(&terrain.water).is_empty());
        let settings = MeshSettings::from_config(&cfg);
        let mesh = build_mesh(&terrain, &settings);
        assert_eq!(mesh.constraint_failures, 0);
        assert_eq!(
            mesh_violations(&mesh, &terrain, &settings),
            Vec::<String>::new()
        );
        assert_eq!(terrain.drumlins.len(), cfg.drumlin_count as usize);
        assert_eq!(terrain.moraines.len(), cfg.moraine_belt_count as usize);
        assert!(mesh.main_region >= 0);
    }

    #[test]
    fn birth_minutes_are_negative_and_deterministic() {
        let cfg = ValleyConfig::flat_land();
        let b1 = draw_birth_minutes(&cfg);
        let b2 = draw_birth_minutes(&cfg);
        assert_eq!(b1, b2);
        assert_eq!(b1.len(), cfg.founders as usize);
        assert!(b1.iter().all(|m| m.0 < 0));
    }

    #[test]
    fn draw_natures_and_talents_are_repeatable_prefix_stable_and_match_life13_vectors() {
        let cfg = ValleyConfig::default();
        let n1 = draw_natures(&cfg, &[]).expect("natures");
        let n2 = draw_natures(&cfg, &[]).expect("natures repeat");
        assert_eq!(n1, n2);
        let n8 = draw_natures(
            &ValleyConfig {
                founders: 8,
                ..cfg.clone()
            },
            &[],
        )
        .expect("8 natures");
        assert_eq!(n8, n1[..8]);

        let t3 = draw_talents(&ValleyConfig {
            founders: 3,
            ..cfg.clone()
        });
        assert_eq!(t3, draw_talents(&cfg)[..3]);

        // Exact vectors from `archive/ts-browser-life19:src/valley/life13-founders.json`.
        type TalentVector = (usize, i32, i32, i32, u8);
        let expected_seeds: &[(u32, &[TalentVector])] = &[
            (
                20_260_813,
                &[
                    (0, -824, -29, 240, 1),
                    (1, 437, 752, -762, 1),
                    (2, 621, -147, 1_113, 1),
                    (6, 1_553, 123, 1_098, 3),
                    (17, -2_072, -917, -292, 7),
                    (39, -212, 1_093, -1_054, 5),
                ],
            ),
            (
                1,
                &[
                    (0, 59, -277, 1_948, 3),
                    (1, -808, -89, -807, 3),
                    (2, 1_693, 628, -19, 1),
                    (6, 712, 1_425, 158, 5),
                    (17, -814, 2_254, 1_031, 1),
                    (39, 873, -902, 362, 3),
                ],
            ),
            (
                2,
                &[
                    (0, 377, 1_016, -798, 1),
                    (1, -854, 1_259, 202, 1),
                    (2, 331, -392, -846, 1),
                    (6, -178, -1_558, -600, 1),
                    (17, -367, 504, -127, 1),
                    (39, 1_663, -201, 1_897, 1),
                ],
            ),
        ];
        for &(seed, checks) in expected_seeds {
            let talents = draw_talents(&ValleyConfig {
                seed,
                ..cfg.clone()
            });
            for &(idx, forage, wood, craft, known) in checks {
                assert_eq!(
                    talents[idx],
                    FounderTalent {
                        talents: Talents {
                            forage,
                            wood,
                            craft,
                        },
                        known,
                    },
                    "seed={seed} idx={idx}"
                );
            }
        }
    }
}
