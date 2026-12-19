# Status: Native Rust Migration (Phase 1 + Stages A–H Complete)

## Phase 1 Summary

Econ-Engine (Life) has moved off TypeScript/browser onto a native Windows Rust workspace (`stable-x86_64-pc-windows-msvc`). The entire TypeScript engine, browser UI, and frozen MVP9 reference remain preserved at git tag `archive/ts-browser-life19`.

### Workspace Crates

- **`crates/valley-core`** — pure, deterministic, integer-only simulation foundation (`#![forbid(unsafe_code)]`):
  - `units.rs`: zero-cost `#[repr(transparent)]` integer newtypes (`Cm`, `Kcal`, `Ml`, `Kg`, `Minute`, `Seconds`, `PerMille`, `PointCm`).
  - `rng.rs`: exact bit-for-bit port of `archive/ts-browser-life19:src/sim/rng.ts` (`xorshift32`, `mix_seed`, `seeded_shuffle`) and all 13 named Life 19 substreams from `layout.ts`, verified against TypeScript output vectors.
  - `config.rs`: declarative `TIMING_SPECS` schema where every timing/rate setting declares `Anchor::Day` or `Anchor::Year` plus `(min, max, default)`, verified across `days_per_year = 8, 90, 365`.
  - `view.rs`: read-only `&LocalView` boundary enforcing Principle #2 (decision functions never accept `&ValleyState`).
  - `invariants.rs`: fast O(entities) structural & conservation accounting framework (`EnergyAccount`, `WaterAccount`, `StockAccount`, bounds, monotonic clock) without a duplicate behavioural replay engine.
- **`crates/valley-cli`** — native CLI (`run`, `bench`, `sweep` using `rayon` across CPU cores with order-independent ascending-seed output).
- **`crates/valley-video`** — headless `tiny-skia` RGBA renderer piping raw frames directly to `ffmpeg` (`libx264` / `yuv420p`) to write `.mp4` video (`valley-video smoke`).
- **`crates/valley-app`** — native 3D live desktop viewer (`eframe` / `egui` + `egui_plot` + `wgpu`, `#![forbid(unsafe_code)]`, zero browser/WebView/Electron), running `valley-core` on a dedicated background OS thread via `ValleyWorkspace` + `advance_valley_with_cache`.

### Deterministic Rules Enforced by Code

| Rule | Enforced By |
| --- | --- |
| No `unsafe` anywhere in workspace | `[workspace.lints.rust] unsafe_code = "forbid"` + `#![forbid(unsafe_code)]` |
| No floating-point arithmetic in `valley-core` | `#![deny(clippy::float_arithmetic)]` + token scan for `f32`/`f64` |
| No wall-clock time, OS RNG, or randomized hash iteration in `valley-core` | `crates/valley-core/clippy.toml` (`SystemTime`, `Instant`, `Duration`, `HashMap`, `HashSet`, `thread_rng`, `ThreadRng`, `OsRng`, `sleep`, `env::var`) |
| No macro labels (`chief`, `leader`, `village`, `border`) in `valley-core/src` | `crates/valley-core/tests/architecture_rules.rs` Rust token & word-split audit |
| No `std::fs`/`net`/`process`/`env` I/O in `valley-core/src` | `crates/valley-core/tests/architecture_rules.rs` |
| Agents read `&LocalView`, never `&ValleyState` | Private fields on `LocalView` + signature check in `architecture_rules.rs` |
| Every timing/rate declares `Anchor::Day` or `Anchor::Year` and scales `>= 1` day | `TIMING_SPECS` tests across `days_per_year = 8, 90, 365` |
| No direct commits on `main`; no AI attribution trailers | `.githooks/pre-commit` and `.githooks/commit-msg` (`core.hooksPath = .githooks`) |

---

## Session 2 Porting Plan (`archive/ts-browser-life19:src/valley/` -> `crates/valley-core`)

Port Life 19 bottom-up in strict dependency order, keeping `cargo fmt --check`, `cargo clippy`, `cargo test`, and all `architecture_rules` green after every batch. Do **not** port `replay.ts` — extend `invariants.rs` conservation accounts instead.

### Stage A — Math, Calendar, Clock & Configuration (Complete on `port-life19-stage-a`)
- [x] `geometry.ts` -> `geometry.rs`: integer `isqrt`, squared distance, `distance`/`distance_up`, `walk_seconds`, `step_towards`, square-spiral `ring_of`/`ring_offset`.
- [x] `calendar.ts` -> `calendar.rs`: `day_of`, `minute_of_day`, `is_daylight`, `arrival_day`, `year_of`, `day_of_year`, `season_of`, `window_days`, `days_to_window`, `last_window_start_minute`, `daily_share`, `years_to_days`, `milli_years_to_days`.
- [x] `clock.ts` -> `clock.rs`: deterministic `WakeQueue` min-heap with lazy cancellation and compaction, ordered by `(minute, phase, id, kind, walker_id, chunk, route_id, walk_start_minute)`.
- [x] `config.ts` -> expanded `config.rs`: full Life 19 terrain/landform, hydrology, places, body/personality correlations (`integer_cholesky`), skills, axe techniques, Siler `DEFAULT_DEATH_PER_MILLION_BY_AGE`, `ValleyConfig::flat_land()`, and full cross-field `ValleyConfig::validate()`.

### Stage B — World Generation (Terrain, Hydrology, Mesh & Places) (Complete on `port-life19-stage-b`)
- [x] `terrain.ts` -> `terrain.rs`: moraine/drumlin/kame/hummock/kettle/tunnel-valley lattice, integer smoothstep/linear value noise, ground types (`Grass`, `Dirt`, `Stone`), `height_at`, `slope_at`, `terrain_percent_of`.
- [x] `water.ts` + `banks.ts` + `fish.ts` -> `water.rs`, `banks.rs`, `fish.rs`: Priority-Flood drainage with deterministic integer `CellHeap`, lakes/reaches, exact integer continuous shoreline clipping and point/segment/circle water queries, `i128` fish capacity/logistic growth, and structural violation checks.
- [x] `mesh.ts` -> `mesh.rs`: pure-integer zero-dependency constrained Delaunay triangulation (`i128` `orient2d`/`incircle`, bounding-square bootstrap, Morton insertion order, Sloan edge flipping with Delaunay restoration), Douglas-Peucker shoreline simplification, quadtree relief refinement, chunk/bucket CSR indices, walkable regions, static `ChunkLinks`/nav helpers, and `mesh_violations`.
- [x] `places.ts` + `layout.ts` -> `places.rs`, `layout.rs`: thickets/stands/outcrops placement, seasonal crops and midnight regrowth (`PlaceStocks`/`regrow_places`), founder scattered/grouped starts, birth-minute draws, spatial queries, and `generate_layout` world layout builder (`create_valley` remains in Stage F `engine.rs`).

### Stage C — Bodies, Nature & Lazy Integration (Complete on `port-life19-stage-c`)
- [x] `growth.ts` + `nature.ts` -> `growth.rs`, `nature.rs`: age growth/metabolism/walk/work/range/mortality curves (`age_milli`, `age_years`, `at_age_pm`, `at_age_cm`, `range_at`, `age_factors`, `growing`, `day_need`, `death_hazard`), bounded integer normals (`NatureDraws`), integer Cholesky correlations reusing `config::integer_cholesky_matrix`, `derive_nature`, `draw_nature`, `person_config`, `nature_violations`, `nature_config_errors`, and `i128` `founder_metrics`, plus `draw_talents` and `draw_natures` wired into `layout.rs` (verified against `life13-founders.json` vectors).
- [x] `body.ts` + `tasks.ts` -> `body.rs`, `tasks.rs`: closed-form `energy_at`, `water_at`, `first_threshold_minute`, `water_thresholds`, `new_hydration`, `TaskKind`/`Warmth`/`ActionReason`/`TaskRecord`/`Load`, `sleep_cost_of`, `food_kg`, `load_of`, `load_kg`, `speed_for_load`, `task_rates`, `start_task`, and pure-integer `position_along` / `position_at`.

### Stage D — Spatial Knowledge, Pathfinding & Ways (Complete on `port-life19-stage-d`)
- [x] `perception.ts` + `bankSearch.ts` -> `perception.rs`, `bank_search.rs`: triangle knowledge bitset (`Knowledge` with `Arc` copy-on-write on `PersonMemory`), chunk completion flags, survey/resurvey rule (`survey_due`/`survey_violation`), `PeopleIndex`/`locate_people`/`reindex_people`, exact integer `chunks_of_route` and `schedule_arrivals`, copy-on-write `BankMemorySet` with incremental `known_bodies`, KD-tree `BankIndex`, branch-and-bound `nearest_banks` with `BankQueryCache`, and 32x32 `BodyGrid` distance/minute bounds.
- [x] `routes.ts` + `ways.ts` -> `routes.rs`, `ways.rs`: `NavMap` (`build_nav`/`nav_from_layout`, shore half-edge `access_banks`), pure-integer half-cm A* corridor search (`corridor_of`/`piece_chain` with admissible/consistent `CellHeap` scaling), exact rational segment distance comparisons (`mul_u128_wide`), Mononen `funnel` smoothing, clamped integer `cut_path`, slope-weighted timing/energy (`WalkEnergyRates`), `Route::to_body_route`/`Route::to_route_path`/`position_along`/`position_along_units` integration with `body.rs` and `tasks.rs`, incremental `Components`/`Pieces`/`KnowledgeCache` carry-forward, `nearest_frontier`, LRU `WayMemory` (`find_walk`/`remember_walk`/recheck rule), and `way_violations` checker.

### Stage E — Survival Economy, Tools, Shelter & Social Structure (Complete on `port-life19-stage-e`)
- [x] `food.ts` + `stores.ts` -> `food.rs`, `stores.rs`: FIFO `FoodLot` spoilage/consumption/mass accounting (reusing `tasks::food_kg` and `places::thicket_capacity`), per-source eaten counters, family seasonal nut store targets, and `put_into_store`/`take_from_store`/`spoil_store`/`store_days`/`last_midnight`.
- [x] `skills.ts` + `axes.ts` -> `skills.rs`, `axes.rs`: second-resolution experience with fading/gain remainders, power-law skill curve, transfer learning, openness-scaled invention on `StreamKind::Invent`, practice budgets, `skill_violations`/`skill_config_errors` (reusing `layout::Talents`), plus axe making/attempts/quality draws (`StreamKind::Attempt`/`StreamKind::Axe`), dismantling, first-learn, tree felling/crown wood/regrowth recording, wear, valuation, `plan_hut`, and bilateral axe promises/sales with `IdeaSource::FromAnAxe`.
- [x] `huts.ts` + `fire.ts` + `work.ts` -> `huts.rs`, `fire.rs`, `work.rs`: hut log laying, abandonment on hearth move, parental shelter inheritance, staggered midnight weathering, shared group campfires (`burn_fires`/`feed_fire`/`night_hours_left`/`feed_amount`), personal fire tending (`tend_fire`), and warmth/sleep costs (reusing `tasks::{Warmth, sleep_cost_of}` and `trade::{night_hours, wood_matters, wood_target}`).
- [x] `ties.ts` + `trade.ts` + `social.ts` -> `ties.rs`, `trade.rs`, `social.rs`: deterministic `BTreeMap` ties evicted by least familiarity (lowest ID on ties) with signed fading remainders, standing time together, goodwill/kin-weighted gifts and refusals, daily ask limits, mutual pairing, `tie_violations`, bilateral wood-for-food barter and quotes (`swap`/`pair_terms`/`trade_partners`), and hearth rings (`geometry::ring_offset`), group formation, joining, and dissolution returning fire wood to a sole survivor.

### Stage F — Generations, Decisions & Engine Loop (Complete on `port-life19-stage-f`)
- [x] `kin.ts` + `nursing.ts` + `lifecycle.ts` -> `kin.rs`, `nursing.rs`, `lifecycle.rs`: relatedness/closeness, living parents/children at home, fire warmth sharing, carrier selection & carrying, nursing milk/water transfers, person creation, Siler mortality draws, conception, pregnancy, growth, and birth (adding `nature::draw_nature_shared` for single-stream newborn draws).
- [x] `forager.ts` + `wake.ts` + `world.ts` + `engine.ts` -> `forager.rs`, `wake.rs`, `world.rs`, `engine.rs`: complete pure `&ForagerView` priority rules (exact `i128` rational scoring, private fields, never accepting `&ValleyState`), wake-up settlement reusing Stage A–E adapters, loop-local `KnowledgeCache` reuse (`7.2x` release speedup on 30-day canonical run), hourly/midnight world ticks, `measure_task` (`summary.ts`), `create_valley`/`clone_valley`/`release_routes`/`step_valley`/`advance_valley`/`run_valley`/`run_valley_days`/`last_event_of`, and extended `invariants.rs` conservation/generation checks (`LogStockConservation`, `StoneStockConservation`, `GenerationConsistency`, `check_valley_invariants`, `check_interval_invariants`; `replay.ts` intentionally not ported).
- [x] Integration tests in `crates/valley-core/tests/generations.rs` and `crates/valley-core/tests/engine.rs` covering generations, interval partitioning, in-place stepping, route release, 8 vs. 365 `days_per_year` body parity, 30-day 8-founder survival with exact conservation, stores, campfires, group founding/dissolution, and bilateral swaps (plus `apply_tie_person` energy conservation fix caught by `check_valley_invariants`).

### Stage G — Parity Verification, CLI, Video & Release Benchmarks (Complete on `port-life19-stage-g`)
- [x] `valley_digest` + zero-copy hot-path fixes (`crates/valley-core/src/engine.rs`, `social.rs`, `wake.rs`): canonical FNV-1a 64-bit digests (`days`, `totals`, `combined`), `ValleyState.record_events` toggle (default `true`; disabled for unchecked CLI runs, benchmarks, sweeps, and video rendering), `SocialMember.knowledge: Arc<Knowledge>`, lazy `axe_actor` in `local_view_of`, and `axe_actor_lite` inside `exchange`'s 40-person loop (cut 40-founder 90-day `sim` from `203.17s` to `140.01s`, bit-for-bit identical digest `0x6a40b45ff66dc3e9`).
- [x] `crates/valley-core/tests/fingerprints.rs`: ported all 8 canonical configurations (`canonical`, `together`, `spread`, `talent`, `twelve`, `alike`, `flat`, `forty`) from `archive/ts-browser-life19:src/valley/fingerprintRuns.ts` across all 22 canonical seed runs plus `days_per_year = 8` and `365` (24 scenarios total). All 24 passed daily `check_interval_invariants` in `--release` with pinned Rust digests; fast core tests (`flat_*` + determinism replay) run by default in `cargo test --workspace`, and the full 24-scenario matrix runs via `cargo test --release -p valley-core --test fingerprints -- --include-ignored --test-threads=1`.
- [x] `crates/valley-cli/src/main.rs`: wired `run` (with `--world-km`/`--world-size-m`, `--scattered`, `--check-invariants`, `--json`, death breakdown, huts, stores, axes, wake-ups, digest), `bench` (separate `init` vs `sim`, `ms/day`, `days/s`, `years/s`, `wake-ups/s`), and `sweep` (`rayon`, deterministic ascending-seed output, throughput) to the real `valley-core::engine` with unit tests verifying short runs and single- vs multi-thread determinism.
- [x] `crates/valley-video`: added `renderer.rs`, `render` CLI subcommand, and `tests/render_valley_mp4.rs` (keeping `smoke` and `tests/smoke_mp4.rs` passing). Pre-renders 4 seasonal background pixmaps with NW relief hillshade and clipped `BankPatch` water triangles; draws live-scaled resource places, walking trails, campfires/hearths, huts, nut stores, age-scaled white-halo group members (with carried infants offset beside carriers), crisp 5×7 bitmap-font HUD, side legend/stats panels, and timeline bar straight to `ffmpeg` (`libx264`, `yuv420p`, `-movflags +faststart`).

#### Measured `--release` Performance (`i9-13900HX`, 32 logical cores, 31.7 GB total / 8.2 GB free RAM)

| Run | Config | Init | Sim / Wall | Rate | Outcome / Notes |
| --- | --- | --- | --- | --- | --- |
| `valley-cli bench --days 90` (before Stage G zero-copy edits) | 40 founders, 4 km, dpy=90, 90d | `3.28s` | `203.17s` | `2257.47 ms/day` (`0.44 days/s`, `1325 wakes/s`) | `alive=37 births=2 deaths=5 groups=11 stored=147365 digest=0x6a40b45ff66dc3e9` |
| `valley-cli bench --days 90` (after Stage G zero-copy edits) | 40 founders, 4 km, dpy=90, 90d | `4.16s` | `140.01s` | `1555.64 ms/day` (`0.64 days/s`, `1923 wakes/s`) | `1.45×` faster, bit-for-bit identical digest `0x6a40b45ff66dc3e9` |
| `valley-cli sweep --seeds 8 --days 1 --threads 4` | 8 × 40 founders, 4 km, 1d | — | `20.97s` wall (`41.05s` sum sim) | `0.38 sim-days/s` (`0.004 sim-years/s`) | All 8 derived seeds completed cleanly |
| `valley-cli sweep --seeds 8 --days 30 --threads 2` | 8 × 40 founders, 4 km, 30d | — | `1216.72s` wall (`2078.84s` sum sim) | `0.20 sim-days/s` (`1.71×` scaling on 2 threads) | Peak RSS `3.48 GB`; `seed=20260813` matched `fingerprints.rs` (`stores=2210015`, `groups=12`) |
| `valley-video render --days 30 --minutes-per-frame 120 --width 960 --height 540 --fps 30` | 40 founders, 4 km, 360 frames | — | `~147s` wall | `2,392,577 bytes` (`12.0s` video) | `ffprobe`: `h264`, `yuv420p`, `960x540`, `30/1`, `360` frames; HUD & map visually checked |

> **Honest Baseline vs TS (`~500 ms/day`):** The unoptimized Stage F/G Rust build is currently **~3.1× slower** than the old TS `~500 ms/day` baseline (`1555.64 ms/day` vs `~500 ms/day`) and uses **~1.1–1.5 GB RAM per 40-founder valley**. Profiling showed the main culprit is architectural rather than arithmetic: `KnowledgeCache` in `routes.rs` is allocated per person (`40×` per valley), holding two `SearchBuffers` (6 × 173k-triangle arrays each ≈ `500 MB` total), plus per-person `BTreeMap` caches (`height_cache`, `ground_cache`, `views_seen`, `frontier_cache`), `~1.28M` `BankMemorySet` `BTreeMap` nodes across 40 people, and `route` buffers retained while any single long walk blocks `release_routes`. Recommended follow-up PR (`Stage H` performance pass, gated by `fingerprints.rs` digests): share `SearchBuffers` across all people, deduplicate/share read-only terrain height caches, expose `advance_valley_with_cache` for `valley-video` frame loops, compact `BankMemorySet` and per-wake `tie_people()` cloning, and benchmark memory + multi-core scaling again.

#### Merge Readiness
- Local tag `archive/ts-browser-life19` is present and intact.
- Existing draft PR #99 (`native-rust-foundation`) predates Stages A–H and should be updated or replaced when merging `perf-stage-h-hotloop` into `main` (left for owner decision).

---

### Stage H — Native Rust Hot-Loop Speed-Up & Memory Compaction (`perf-stage-h-hotloop`)

Branched from `port-life19-stage-g` (`4f8d066`) with **zero simulation behaviour change** (all 24 canonical fingerprints + determinism replay and 90-day digest `0x6a40b45ff66dc3e9` match Stage G bit-for-bit).

#### Key Architectural & Hot-Loop Changes (Waves 1–10)
- **Hoisted shared workspace (`ValleyWorkspace`, `ValleyRunner`, `advance_valley_with_cache`):** moved `SearchBuffers` (SoA layout, `in_edge: Vec<u8>`, dropped `px2`/`py2`), `height_cache`, `ground_cache`, `full_chunk_corridors` (capped at `8,192`), `body_stamp`, `carry_stamp`, `seen_chunk_stamp`, `route_entries`, `portals`, `portal_min_s`, `funnel_pts`, `funnel_path`, `cut_pieces`, `added_triangles`, and `food_ties` out of per-person `KnowledgeCache` onto one reusable engine workspace. Updated `valley-cli`, `valley-video`, and `tests/fingerprints.rs` to reuse it across steps and frames.
- **Terrain & memory compaction:** `create_valley` drops `shore` and `layout.terrain` and moves `layout.mesh`, `nav_ground`, and `chunk_links` into `NavMap`; `valley-video` calls `create_valley_with_shore(..., true)` and releases render geometry after building its background pixmaps. Replaced `BankMemorySet` `BTreeMap` node graphs with copy-on-write flat `Bitset` + `body_slot_bits` (424 B/person), sorted `Vec<BodyBox>`, and dense `BodyGrid::slot_cells`. Replaced `routes` / `body_routes` / `route_paths` `Vec`s with `BTreeMap<usize, ...>` + `next_route_id` and immediate `release_route_if_unused` (eliminated the unbounded `24.0 MB` 90-day route leak; `routes_vec=0.0 MB`, `routes=0` at day 90).
- **Perception, pathfinding & scheduling hot loops:** O(1) `WakeQueue::cancel_person` via per-person generation counters; `Knowledge` chunk row completion mask (`done_row_mask`, `done_chunk_count`, `all_chunks_done`, reset in `forget_triangle`); `Components::frontier_bits` + stamped `carry_components_scratch`; dense `Pieces::chunks` + deduplicated `chunk_edges`; precomputed `NavMap` half-edge LUTs (`edge_mx2`, `edge_my2`, `opp_edge`, `tri_mid_step`, `min_s_by_halfedge`, `gap_floor_lut`, `gap_ceil_lut`); monomorphized `corridor_of_half_inner::<FILTERED>`; `i64` fast paths in exact segment/triangle math; cached `known_food_cells` with exact row-major `food_ties` replay + `checked_food_list`; `AxeActorRef` / `plan_hut_ref` zero-clone `local_view_of`; compact `tie_people` with `can_count` / `can_pair` filtering; `met_position` flat `Vec`; and `for_each_place_within`.
- **Test fixture sync:** updated two `tests/engine.rs` fixtures that mutated `PersonMemory::known_places` / `place_checked_minute` directly to also bump `known_food_rev` and populate `checked_food_list`.

#### Before / After `--release` Benchmarks (`i9-13900HX`, 32 logical cores, 31.7 GB RAM)

| Run | Stage G Baseline (`4f8d066`) | Stage H (`perf-stage-h-hotloop`) | Change / vs Target |
| --- | --- | --- | --- |
| `bench --days 30` (40f, 4 km, seed `20260813`) | `init=3.66s`, `sim=63.11s` (`2,103.73 ms/day`), `1,734.0 MB` peak | `init=3.45s`, `sim=5.83s` (`194.23 ms/day`, `5.15 days/s`, `17,259 wakes/s`), digest `0x2b6912ec4aee3920` | **`10.8×` faster** sim |
| `bench --days 90` (40f, 4 km, seed `20260813`) | `init=4.16s`, `sim=140.01s` (`1,555.64 ms/day`, `0.64 days/s`, `1,923 wakes/s`), `~1.1–1.5 GB` RSS | `init=3.21s`, `sim=16.00s` (`177.81 ms/day`, `5.62 days/s`, `0.062 years/s`, `16,827 wakes/s`), digest `0x6a40b45ff66dc3e9` | **`8.75×` faster** sim (**`12.7×`** vs pre-opt Stage G `2,257.47 ms/day`); **`< 50 ms/day` target not yet met** (`3.56×` gap) |
| Steady-state RSS (`bench --days 90` curve) | `~1.1–1.5 GB` | `96.0 MB` right after `init`+workspace -> **`147.2 MB`** at day 90 (transient `init` peak **`468.8 MB`** at `t=1.8–2.0s` while `shore`/terrain coexist before drop) | **`< 150 MB` steady-state sim RSS met** (`> 8×` lower); `init` peak remains `468.8 MB` |
| `sweep --seeds 8 --days 30` | `1,216.72s` wall (`--threads 2`, `0.20 sim-days/s`, `3.48 GB` peak) | `26.32s` wall (`threads=32`, `total_sim=95.93s`, `9.12 sim-days/s`, `0.101 sim-years/s`, **`3,712.5 MB`** peak during parallel `init`) | **`46.2×` faster** wall time (`45.6×` higher throughput) |
| 24-scenario `fingerprints` (`--release --include-ignored --test-threads=1`) | 24/24 pinned + determinism | **25/25 passed** in `93.64s` (daily `check_interval_invariants` enabled) | Bit-for-bit identical |

#### Remaining Profile & Follow-Up (Stage I)
Pre-cleanup 90-day profile (`sim=17.89s` with `prof.rs` overhead; `16.00s` without) is broadly flat — no single bottleneck remains:
- `FG_FISH` (`2.98s`, 55.4k calls), `FUNNEL_CUT` (`2.20s`, 141.9k calls: `SEG_LOOP` `0.95s`, `FUNNEL_ONLY` `0.64s`, `CUT_PATH_ONLY` `0.58s`), `OBSERVE_AT` (`1.82s`), `FG_GRID` (`1.78s`), `CORRIDOR_OF` (`0.91s`), `NEAREST_BANKS` (`0.88s`), `PIECE_CHAIN` (`0.75s`), `WATER_GOAL` (`0.53s`), `FG_FLOOR` (`0.50s`), `ARRIVAL` (`0.46s`), `LOCATE_PEOPLE` (`0.43s`), `FG_REACH` (`0.41s`), `LOCAL_VIEW_OF` (`0.39s`).
- Memory breakdown (end of day 90): `ws_comp=26.4 MB`, `ws_pieces=21.7 MB`, `nav_mesh=11.3 MB`, `nav_banks=9.0 MB`, `ws_search=5.9 MB`, `layout_idx=4.5 MB`, `ways=2.8 MB`, `routes_vec=0.0 MB` (remaining `~65 MB` is allocator/runtime pages and small caches).
- Reaching `< 50 ms/day` (`< 4.5s` for 90 days) requires higher-level caching/algorithmic changes across `FG_FISH`, `FUNNEL_CUT` (e.g., caching cut segment geometry on `Way`), `FG_GRID`, `PLAN_CORRIDOR`, and `OBSERVE_AT`; lowering the `sweep` peak from `3.71 GB` requires trimming or dropping transient `shore`/terrain buffers earlier inside `create_valley` or capping concurrent `init` phases.

---

### Native 3D Live Desktop Viewer (`valley-app-3d`)

Added `crates/valley-app` (`valley-app.exe`), branched from `perf-stage-h-hotloop` (`530ccb5`) with **zero modifications to `crates/valley-core`**:

- **Background sim thread (`sim_thread.rs`):** owns `ValleyState` + `ValleyWorkspace` (`advance_valley_with_cache`, `record_events = true`), communicating with the GPU UI thread via `SimCommand` / `SimMessage` channels, with area-scaled `runSettings.ts` landform/place counts for `world_km != 4` and smooth fractional route interpolation at sub-day speeds (`< 1 day/s`) vs clean map markers at fast speeds (`>= 1 day/s`).
- **Custom `wgpu` 3D renderer (`renderer.rs`, `geometry.rs`, `valley.wgsl`, `season.rs`, `camera.rs`):** offscreen 4× MSAA + `Depth32Float` viewport pass rendered through `egui_wgpu::CallbackTrait`; exact constrained Delaunay `GroundMesh` triangles with flat-shaded normals, glossy animated lake/river water, 52° N solar path (`sun_at`) + seasonal sky/grass/deciduous foliage (`BILBERRY`, `HAZEL`, `BIRCH`) + evergreen pines, dynamic GPU-instanced resource places, glowing flickering campfires with local point lights, nut store heaps scaled by kcal^(1/3), log-by-log huts, height/weight/group-colored low-poly figures with carried babies, 3D route/remembered-way/top-5-tie line overlays, orbit/pan/zoom/follow camera, screen-space picking, and interactive minimap.
- **Observer UI (`ui.rs`, `metrics.rs`):** warm sandstone daylight theme matching `valley-video`, two-row playback/telemetry bar (`New Run` modal, Space/`.`/`R`/`F`/WASD/QE shortcuts, 8 speed presets up to `Max`), collapsible Person Inspector (needs/stores bars, body/Big Five, family, skills/axe techniques, clickable social ties), and 4-tab `egui_plot` Analytics panel (Macroeconomy: store Gini, barter swaps & axe sales, buffer days, camp HHI/top share; Food & Survival; People & Demographics; interactive Skill Triangle & Relationship Circle Graph).
- **Verified on NVIDIA GeForce RTX 4070 Laptop GPU:** `--screenshot` captures verified visually at `160–166 FPS` (`4.3–4.6 sim-days/s`), including day-31 Autumn wide valley + Macroeconomy plots and zoomed-in active camp close-up with Person Inspector.
