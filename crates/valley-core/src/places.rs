//! Resource places, seasonal berry/hazel crops, harvest draws, and daily regrowth ported from
//! `archive/ts-browser-life19:src/valley/places.ts`.

use std::collections::BTreeMap;

use crate::calendar::{daily_share, day_of_year, window_day_index, year_of, years_to_days};
use crate::config::ValleyConfig;
use crate::rng::{StreamKind, derive_stream_seed, random_int};
use crate::units::{Kcal, MINUTES_PER_DAY, Minute, PerMille, PointCm};
use crate::view::PlaceKind;

/// Year-to-year crop outcome class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CropClass {
    Poor,
    Normal,
    Good,
}

/// Calendar year's drawn crop classes (berries then hazel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Harvest {
    pub year: i64,
    pub berries: CropClass,
    pub hazel: CropClass,
}

/// Spatial bucket index over points (shared by places and plants).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpatialIndex {
    pub cell_cm: i32,
    pub cells: usize,
    pub buckets: Vec<Vec<usize>>,
}

/// Flat columnar table of immutable resource places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceTable {
    pub count: usize,
    pub kind: Vec<PlaceKind>,
    pub x: Vec<i32>,
    pub y: Vec<i32>,
    pub chunk: Vec<i32>,
    pub radius_cm: Vec<i32>,
}

/// Mutable resource stocks and pending tree regrowth timestamps for midnight regrowth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceStocks {
    pub food_stock: Vec<i32>,
    pub wood_stock: Vec<i32>,
    pub log_stock: Vec<i32>,
    pub log_regrowth: BTreeMap<usize, Vec<Minute>>,
}

impl PlaceStocks {
    /// Initializes place stocks for minute 0 using the arrival year's berry crop.
    pub fn initial_for_valley(config: &ValleyConfig, places: &PlaceTable) -> Self {
        let harvest = harvest_of(config, year_of(config, Minute::ZERO));
        let berry_factor = crop_factor(config, PlaceKind::BerryThicket, harvest.berries);
        let berry_crop = crop_of(config, PlaceKind::BerryThicket, berry_factor);
        let berry_days = window_day_index(config, config.berry_season, Minute::ZERO).days;
        let arrival_berries = berry_crop.0.div_euclid(berry_days as i32);

        let mut food_stock = vec![0i32; places.count];
        let mut wood_stock = vec![0i32; places.count];
        let mut log_stock = vec![0i32; places.count];
        for id in 0..places.count {
            match places.kind[id] {
                PlaceKind::BerryThicket => {
                    food_stock[id] = arrival_berries;
                    wood_stock[id] = config.berry_thicket_wood_kg.0;
                }
                PlaceKind::HazelThicket => {
                    food_stock[id] = 0;
                }
                PlaceKind::WoodStand => {
                    wood_stock[id] = config.stand_wood_kg.0;
                    log_stock[id] = config.stand_logs;
                }
                PlaceKind::StoneOutcrop => {}
            }
        }
        Self {
            food_stock,
            wood_stock,
            log_stock,
            log_regrowth: BTreeMap::new(),
        }
    }
}

/// What one place lost, grew, and turned away above capacity at midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlaceGrowth {
    pub kcal: i32,
    pub lost: i32,
    pub overflow: i32,
    pub wood: i32,
    pub logs: i32,
}

/// Totals across all places for one midnight regrowth pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RegrowSummary {
    pub kcal: i64,
    pub wood: i64,
    pub logs: i64,
    pub lost: [i64; 2],
    pub crop: [i64; 2],
    pub overflow: [i64; 2],
}

/// Builds the columnar [`PlaceTable`] from site lists in canonical order:
/// berry thickets, hazel thickets, stands, outcrops.
pub fn build_places(config: &ValleyConfig, sites: [&[PointCm]; 4]) -> PlaceTable {
    let kinds = [
        PlaceKind::BerryThicket,
        PlaceKind::HazelThicket,
        PlaceKind::WoodStand,
        PlaceKind::StoneOutcrop,
    ];
    let radii = [
        config.thicket_radius_cm.0,
        config.hazel_thicket_radius_cm.0,
        config.stand_radius_cm.0,
        config.outcrop_radius_cm.0,
    ];
    let count: usize = sites.iter().map(|s| s.len()).sum();
    let chunks = (config.valley_size_cm.0 / config.chunk_cm.0) as usize + 1;
    let mut kind_vec = Vec::with_capacity(count);
    let mut x_vec = Vec::with_capacity(count);
    let mut y_vec = Vec::with_capacity(count);
    let mut chunk_vec = Vec::with_capacity(count);
    let mut radius_vec = Vec::with_capacity(count);

    for (idx, points) in sites.into_iter().enumerate() {
        for &pt in points {
            kind_vec.push(kinds[idx]);
            x_vec.push(pt.x.0);
            y_vec.push(pt.y.0);
            let ch = (pt.y.0 / config.chunk_cm.0) as usize * chunks
                + (pt.x.0 / config.chunk_cm.0) as usize;
            chunk_vec.push(ch as i32);
            radius_vec.push(radii[idx]);
        }
    }

    PlaceTable {
        count,
        kind: kind_vec,
        x: x_vec,
        y: y_vec,
        chunk: chunk_vec,
        radius_cm: radius_vec,
    }
}

/// Returns the configured crop multiplier per mille for a thicket kind and year class.
#[inline]
pub const fn crop_factor(config: &ValleyConfig, kind: PlaceKind, class: CropClass) -> PerMille {
    let factors = match kind {
        PlaceKind::BerryThicket => config.berry_year_factors,
        _ => config.hazel_year_factors,
    };
    match class {
        CropClass::Poor => factors.poor,
        CropClass::Normal => factors.normal,
        CropClass::Good => factors.good,
    }
}

/// A thicket's crop in a year of factor `factor` per mille (day-anchored to 365 days/year).
#[inline]
pub fn crop_of(config: &ValleyConfig, kind: PlaceKind, factor: PerMille) -> Kcal {
    let per_year = match kind {
        PlaceKind::BerryThicket => i128::from(config.berry_thicket_kcal_per_year.0),
        PlaceKind::HazelThicket => i128::from(config.hazel_thicket_kcal_per_year.0),
        _ => return Kcal::ZERO,
    };
    let num = per_year * i128::from(config.days_per_year) * i128::from(factor.0);
    Kcal(num.div_euclid(365 * 1_000) as i32)
}

/// Maximum kcal a thicket holds: its good-year crop, at least 1 kcal.
#[inline]
pub fn thicket_capacity(config: &ValleyConfig, kind: PlaceKind) -> Kcal {
    let good = match kind {
        PlaceKind::BerryThicket => config.berry_year_factors.good,
        PlaceKind::HazelThicket => config.hazel_year_factors.good,
        _ => return Kcal::ZERO,
    };
    Kcal(crop_of(config, kind, good).0.max(1))
}

/// Maximum stock unit count for any place kind.
#[inline]
pub fn capacity_of(config: &ValleyConfig, kind: PlaceKind) -> i32 {
    match kind {
        PlaceKind::BerryThicket | PlaceKind::HazelThicket => thicket_capacity(config, kind).0,
        PlaceKind::WoodStand => config.stand_wood_kg.0,
        PlaceKind::StoneOutcrop => config.outcrop_stones,
    }
}

/// Maps a draw in `0..1_000` to poor, normal, or good.
#[inline]
pub const fn crop_class_of(config: &ValleyConfig, draw: u32) -> CropClass {
    let d = draw as i32;
    if d < config.poor_year_per_mille.0 {
        CropClass::Poor
    } else if d >= 1_000 - config.good_year_per_mille.0 {
        CropClass::Good
    } else {
        CropClass::Normal
    }
}

/// Calendar year's crop classes (berries then hazel) from its deterministic `Harvest` stream.
pub fn harvest_of(config: &ValleyConfig, year: i64) -> Harvest {
    let seed = derive_stream_seed(config.seed, StreamKind::Harvest { year: year as u32 });
    let (berries_draw, next) = random_int(seed, 1_000);
    let (hazel_draw, _) = random_int(next, 1_000);
    Harvest {
        year,
        berries: crop_class_of(config, berries_draw),
        hazel: crop_class_of(config, hazel_draw),
    }
}

/// Place IDs within `radius_cm` of `(x, y)` in ascending ID order.
/// Visits every place within `radius_cm` of `(x, y)` in bucket order without allocating or sorting.
pub fn for_each_place_within(
    places: &PlaceTable,
    index: &SpatialIndex,
    x: i32,
    y: i32,
    radius_cm: i32,
    mut f: impl FnMut(usize),
) {
    let cell_cm = i64::from(index.cell_cm);
    let cells = index.cells as i64;
    let r = i64::from(radius_cm);
    let r_sq = r * r;
    let row0 = 0.max((i64::from(y) - r).div_euclid(cell_cm));
    let row1 = (cells - 1).min((i64::from(y) + r).div_euclid(cell_cm));
    let col0 = 0.max((i64::from(x) - r).div_euclid(cell_cm));
    let col1 = (cells - 1).min((i64::from(x) + r).div_euclid(cell_cm));

    for row in row0..=row1 {
        for col in col0..=col1 {
            let bucket = (row as usize) * index.cells + (col as usize);
            for &id in &index.buckets[bucket] {
                let dx = i64::from(places.x[id]) - i64::from(x);
                let dy = i64::from(places.y[id]) - i64::from(y);
                if dx * dx + dy * dy <= r_sq {
                    f(id);
                }
            }
        }
    }
}

pub fn places_within(
    places: &PlaceTable,
    index: &SpatialIndex,
    x: i32,
    y: i32,
    radius_cm: i32,
) -> Vec<usize> {
    let mut ids = Vec::new();
    for_each_place_within(places, index, x, y, radius_cm, |id| ids.push(id));
    ids.sort_unstable();
    ids
}

/// Lowest-ID place whose disk contains `(x, y)`, if any.
pub fn place_at(places: &PlaceTable, index: &SpatialIndex, x: i32, y: i32) -> Option<usize> {
    let widest = places.radius_cm.iter().copied().max().unwrap_or(0);
    for id in places_within(places, index, x, y, widest) {
        let dx = i64::from(places.x[id]) - i64::from(x);
        let dy = i64::from(places.y[id]) - i64::from(y);
        let r = i64::from(places.radius_cm[id]);
        if dx * dx + dy * dy <= r * r {
            return Some(id);
        }
    }
    None
}

/// Withdraws up to `wanted` (floored at 0) from `stock[id]`, never going negative.
#[inline]
pub fn take_from(stock: &mut [i32], id: usize, wanted: i32) -> i32 {
    let taken = wanted.max(0).min(stock[id]);
    stock[id] -= taken;
    taken
}

/// Midnight land regrowth: thickets first lose their share to rot/animals, then gain today's crop
/// slice inside their window (capped at capacity); stands regrow deadfall and felled-tree logs.
pub fn regrow_places(
    config: &ValleyConfig,
    places: &PlaceTable,
    stocks: &mut PlaceStocks,
    minute: Minute,
    mut on_place: Option<&mut dyn FnMut(usize, PlaceGrowth)>,
) -> RegrowSummary {
    let day = day_of_year(config, minute);
    let dpy = i64::from(config.days_per_year);
    let harvest = harvest_of(config, year_of(config, minute));

    let season_info = |kind: PlaceKind| -> (i32, i32, i32) {
        let window_cfg = if kind == PlaceKind::BerryThicket {
            config.berry_season
        } else {
            config.nut_season
        };
        let class = if kind == PlaceKind::BerryThicket {
            harvest.berries
        } else {
            harvest.hazel
        };
        let w = window_day_index(config, window_cfg, minute);
        let crop = i128::from(crop_of(config, kind, crop_factor(config, kind, class)).0);
        let gain = match w.index {
            None => 0i32,
            Some(idx) => {
                let d = i128::from(w.days);
                let ii = i128::from(idx);
                ((crop * (ii + 1)).div_euclid(d) - (crop * ii).div_euclid(d)) as i32
            }
        };
        let cap = thicket_capacity(config, kind).0;
        let loss = if kind == PlaceKind::BerryThicket {
            config.berry_loss_per_mille_per_day.0
        } else {
            config.nut_loss_per_mille_per_day.0
        };
        (gain, cap, loss)
    };
    let seasons = [
        season_info(PlaceKind::BerryThicket),
        season_info(PlaceKind::HazelThicket),
    ];

    let mut summary = RegrowSummary::default();
    let add_capped = |slot: &mut i32, amount: i32, capacity: i32| -> i32 {
        let gain = amount.min(capacity - *slot).max(0);
        *slot += gain;
        gain
    };
    let log_delay = years_to_days(config.days_per_year, i64::from(config.tree_regrowth_years))
        * MINUTES_PER_DAY;

    for id in 0..places.count {
        let kind = places.kind[id];
        let mut growth = PlaceGrowth::default();
        match kind {
            PlaceKind::BerryThicket | PlaceKind::HazelThicket => {
                let idx = usize::from(kind == PlaceKind::HazelThicket);
                let (gain, cap, loss_pm) = seasons[idx];
                growth.lost = ((i64::from(stocks.food_stock[id]) * i64::from(loss_pm))
                    .div_euclid(1_000)) as i32;
                stocks.food_stock[id] -= growth.lost;
                growth.kcal = add_capped(&mut stocks.food_stock[id], gain, cap);
                growth.overflow = gain - growth.kcal;
                summary.lost[idx] += i64::from(growth.lost);
                summary.crop[idx] += i64::from(growth.kcal);
                summary.overflow[idx] += i64::from(growth.overflow);
                summary.kcal += i64::from(growth.kcal);
                if kind == PlaceKind::BerryThicket {
                    let wood_gain = daily_share(
                        i64::from(config.berry_thicket_wood_regrowth_kg_per_year.0),
                        day,
                        dpy,
                    ) as i32;
                    growth.wood = add_capped(
                        &mut stocks.wood_stock[id],
                        wood_gain,
                        config.berry_thicket_wood_kg.0,
                    );
                }
            }
            PlaceKind::WoodStand => {
                let deadfall =
                    daily_share(i64::from(config.stand_deadfall_kg_per_year.0), day, dpy) as i32;
                growth.wood =
                    add_capped(&mut stocks.wood_stock[id], deadfall, config.stand_wood_kg.0);
                if let Some(pending) = stocks.log_regrowth.remove(&id) {
                    let mut ready_count = 0i32;
                    let mut remaining = Vec::new();
                    for felled in pending {
                        if minute.0 - felled.0 >= log_delay {
                            ready_count += 1;
                        } else {
                            remaining.push(felled);
                        }
                    }
                    growth.logs = add_capped(
                        &mut stocks.log_stock[id],
                        ready_count * config.logs_per_tree,
                        config.stand_logs,
                    );
                    if !remaining.is_empty() {
                        stocks.log_regrowth.insert(id, remaining);
                    }
                }
            }
            PlaceKind::StoneOutcrop => {}
        }
        summary.wood += i64::from(growth.wood);
        summary.logs += i64::from(growth.logs);
        if (growth.kcal != 0
            || growth.lost != 0
            || growth.overflow != 0
            || growth.wood != 0
            || growth.logs != 0)
            && let Some(cb) = on_place.as_mut()
        {
            cb(id, growth);
        }
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::run_day_of;
    use crate::layout::generate_layout;
    use std::collections::BTreeSet;

    #[test]
    fn initializes_one_stock_per_site_with_arrival_day_berries() {
        let cfg = ValleyConfig::flat_land();
        let layout = generate_layout(&cfg).expect("flat layout");
        let stocks = PlaceStocks::initial_for_valley(&cfg, &layout.places);
        assert_eq!(layout.places.count, 80);

        let harvest = harvest_of(&cfg, year_of(&cfg, Minute::ZERO));
        let crop = crop_of(
            &cfg,
            PlaceKind::BerryThicket,
            crop_factor(&cfg, PlaceKind::BerryThicket, harvest.berries),
        );
        let days = window_day_index(&cfg, cfg.berry_season, Minute::ZERO).days as i32;
        assert_eq!(stocks.food_stock[0], crop.0 / days);
        assert_eq!(stocks.food_stock[32], 0);
        assert_eq!(
            thicket_capacity(&cfg, PlaceKind::BerryThicket),
            crop_of(&cfg, PlaceKind::BerryThicket, cfg.berry_year_factors.good)
        );
        assert_eq!(stocks.log_stock[64], 36);
    }

    #[test]
    fn delivers_annual_crop_over_window_across_year_lengths() {
        for dpy in [8, 90, 365] {
            let cfg = ValleyConfig {
                days_per_year: dpy,
                berry_loss_per_mille_per_day: PerMille::ZERO,
                nut_loss_per_mille_per_day: PerMille::ZERO,
                ..ValleyConfig::flat_land()
            };
            let layout = generate_layout(&cfg).expect("flat layout");
            let mut stocks = PlaceStocks::initial_for_valley(&cfg, &layout.places);
            stocks.food_stock.fill(0);
            let mut grown = [0i64; 2];
            let first = run_day_of(&cfg, 1, 0);
            for day in first..(first + i64::from(dpy)) {
                let before = stocks.food_stock.clone();
                let minute = Minute::from_days(day);
                let g = regrow_places(&cfg, &layout.places, &mut stocks, minute, None);
                grown[0] += g.crop[0];
                grown[1] += g.crop[1];
                if window_day_index(&cfg, cfg.berry_season, minute)
                    .index
                    .is_none()
                {
                    assert_eq!(stocks.food_stock[0], before[0]);
                }
                if window_day_index(&cfg, cfg.nut_season, minute)
                    .index
                    .is_none()
                {
                    assert_eq!(stocks.food_stock[32], before[32]);
                }
            }
            let year = harvest_of(&cfg, 1);
            assert_eq!(
                grown[0],
                32 * i64::from(
                    crop_of(
                        &cfg,
                        PlaceKind::BerryThicket,
                        crop_factor(&cfg, PlaceKind::BerryThicket, year.berries)
                    )
                    .0
                )
            );
            assert_eq!(
                grown[1],
                32 * i64::from(
                    crop_of(
                        &cfg,
                        PlaceKind::HazelThicket,
                        crop_factor(&cfg, PlaceKind::HazelThicket, year.hazel)
                    )
                    .0
                )
            );
        }
    }

    #[test]
    fn anchors_crops_to_days_and_draws_harvest_classes_deterministically() {
        let short = ValleyConfig {
            days_per_year: 90,
            ..ValleyConfig::default()
        };
        let long = ValleyConfig {
            days_per_year: 365,
            ..ValleyConfig::default()
        };
        let short_crop = crop_of(&short, PlaceKind::HazelThicket, PerMille::ONE).0;
        let long_crop = crop_of(&long, PlaceKind::HazelThicket, PerMille::ONE).0;
        assert!((short_crop - (long_crop * 90) / 365).abs() <= 1);

        let c = ValleyConfig::default();
        assert_eq!(
            crop_class_of(&c, (c.poor_year_per_mille.0 - 1) as u32),
            CropClass::Poor
        );
        assert_eq!(
            crop_class_of(&c, c.poor_year_per_mille.0 as u32),
            CropClass::Normal
        );
        assert_eq!(
            crop_class_of(&c, (999 - c.good_year_per_mille.0) as u32),
            CropClass::Normal
        );
        assert_eq!(
            crop_class_of(&c, (1_000 - c.good_year_per_mille.0) as u32),
            CropClass::Good
        );

        let years: Vec<Harvest> = (0..12).map(|y| harvest_of(&c, y)).collect();
        assert_eq!(
            years,
            (0..12).map(|y| harvest_of(&c, y)).collect::<Vec<_>>()
        );
        let unique_hazel: BTreeSet<u8> = years.iter().map(|h| h.hazel as u8).collect();
        assert!(unique_hazel.len() > 1);
    }

    #[test]
    fn decays_thicket_stock_handles_take_from_and_regrows_logs_after_twenty_years() {
        let cfg = ValleyConfig::flat_land();
        let layout = generate_layout(&cfg).expect("flat layout");
        let mut stocks = PlaceStocks::initial_for_valley(&cfg, &layout.places);
        let start = thicket_capacity(&cfg, PlaceKind::HazelThicket).0;
        stocks.food_stock[32] = start;
        for day in 23..=36 {
            regrow_places(
                &cfg,
                &layout.places,
                &mut stocks,
                Minute::from_days(day),
                None,
            );
        }
        // Half remaining within 1% after 14 days at 48‰/day.
        let ratio_pm = (i64::from(stocks.food_stock[32]) * 1_000) / i64::from(start);
        assert!((ratio_pm - 500).abs() < 10, "ratio_pm={ratio_pm}");

        let ids = places_within(
            &layout.places,
            &layout.place_index,
            layout.camp.x.0,
            layout.camp.y.0,
            20_000,
        );
        assert!(!ids.is_empty());
        assert!(ids.windows(2).all(|w| w[0] < w[1]));

        let mut s = [3_120i32];
        assert_eq!(take_from(&mut s, 0, 1_200), 1_200);
        assert_eq!(take_from(&mut s, 0, 3_000), 1_920);
        assert_eq!(take_from(&mut s, 0, 1), 0);

        let short_cfg = ValleyConfig {
            days_per_year: 8,
            ..ValleyConfig::flat_land()
        };
        let short_layout = generate_layout(&short_cfg).expect("short layout");
        let mut short_stocks = PlaceStocks::initial_for_valley(&short_cfg, &short_layout.places);
        short_stocks.log_stock[64] = 30;
        short_stocks
            .log_regrowth
            .insert(64, vec![Minute(0), Minute::from_days(1)]);
        regrow_places(
            &short_cfg,
            &short_layout.places,
            &mut short_stocks,
            Minute::from_days(159),
            None,
        );
        assert_eq!(short_stocks.log_stock[64], 30);
        regrow_places(
            &short_cfg,
            &short_layout.places,
            &mut short_stocks,
            Minute::from_days(160),
            None,
        );
        assert_eq!(short_stocks.log_stock[64], 33);
        regrow_places(
            &short_cfg,
            &short_layout.places,
            &mut short_stocks,
            Minute::from_days(161),
            None,
        );
        assert_eq!(short_stocks.log_stock[64], 36);

        // Crown wood above deadfall capacity is preserved.
        stocks.wood_stock[64] = 310;
        regrow_places(
            &cfg,
            &layout.places,
            &mut stocks,
            Minute::from_days(1),
            None,
        );
        assert_eq!(stocks.wood_stock[64], 310);
    }
}
