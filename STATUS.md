# Status: Native Rust Migration (Phase 1 + Stages A–F Complete)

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

### Stage G — Parity Verification & Native Video Observer
19. Port `fingerprintRuns.ts` scenarios into integration tests comparing RNG/trajectory behavior and conservation invariants across all canonical seeds & `days_per_year` settings.
20. Wire `valley-cli` `run` / `sweep` to `valley-core::engine`, and wire `valley-video` to render real `ValleyState` snapshots (terrain, water, huts, trails, walkers, seasonal map overlay) directly to `.mp4` via `ffmpeg`.
