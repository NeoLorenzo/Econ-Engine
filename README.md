# Econ-Engine (Life 19)

A deterministic, integer-only agent-based simulation engine in native Rust. Strangers dropped on a generated young-moraine landscape forage, drink, remember routes, form relationships, craft tools, store food for lean seasons, build shelters, raise children, and let social structure emerge from individual decisions.

## Workspace

- `crates/valley-core` — pure, deterministic, integer-only simulation core (`#![forbid(unsafe_code)]`, zero floats, zero wall-clock or OS randomness, `&LocalView` agent boundary).
- `crates/valley-cli` — native CLI (`run`, `bench`, `sweep` with `rayon` across CPU cores).
- `crates/valley-video` — headless `tiny-skia` RGBA renderer piping frames directly to `ffmpeg` (`libx264` / `yuv420p`) for `.mp4` output.
- `crates/valley-app` — native Windows 3D live desktop viewer (`eframe` / `egui` + `egui_plot` + `wgpu`, zero browser / WebView / Electron).

## Running Locally

Requires Rust (`stable`) and `ffmpeg` on `PATH` for `.mp4` rendering. Always use `--release` for benchmarks, sweeps, and full-length video renders.

### Live 3D Desktop Viewer (`valley-app`)

Launches directly into the canonical Life 19 run (`seed 20260813`, 40 founders, 4 km, 90 d/yr) on your GPU via `wgpu` with 4× MSAA, `Depth32Float`, 52° N seasonal sun & foliage, instanced places/huts/campfires/nut stores/people, smooth sub-day route interpolation, person inspector, interactive minimap, and 4-tab `egui_plot` macroeconomy/survival/demographics/social analytics:

```bash
cargo run --release -p valley-app
```

Optional CLI flags: `--seed`, `--days-per-year`, `--world-km`, `--founders`, `--scattered`, `--width`, `--height`, and headless capture verification (`--screenshot out.png --sim-days 30 --hour 12 --open-panel macro|person`).

Controls: `Space` play/pause · `.` step +1 min · `LMB drag` / `WASD` / Arrows pan · `RMB drag` / `Q`/`E` orbit · scroll zoom · click person to inspect/follow · `F` lock camera · `R` reset camera.

### Single simulation (`valley-cli run`)

```bash
cargo run --release -p valley-cli -- run --seed 20260813 --days 90 --days-per-year 90 --founders 40
# Optional flags: --world-km 4 | --world-size-m 4000, --scattered false, --check-invariants, --json
```

### Benchmark (`valley-cli bench`)

Measures world initialization (terrain, hydrology, CDT mesh, places, founders) separately from simulation time:

```bash
cargo run --release -p valley-cli -- bench --days 90
```

### Parallel multi-seed sweep (`valley-cli sweep`)

Runs multiple Life 19 seeds concurrently via `rayon` with deterministic ascending-seed output:

```bash
cargo run --release -p valley-cli -- sweep --base-seed 20260813 --seeds 8 --days 30 --days-per-year 90 --founders 40
# Optional: --threads 8
```

### Render a simulation to MP4 (`valley-video render`)

Streams top-down frames (relief-shaded terrain, clipped rivers and lakes, seasonal tinting, live-scaled resource places, campfires, huts, nut stores, active routes, adults/children/carried infants, and HUD overlay) straight into `ffmpeg`:

```bash
cargo run --release -p valley-video -- render --seed 20260813 --days 90 --days-per-year 90 --founders 40 --width 1280 --height 720 --fps 30 --minutes-per-frame 60 --output valley.mp4
```

For a quick synthetic pipeline check without running a full valley:

```bash
cargo run -p valley-video -- smoke --output target/smoke.mp4
```

## Build & Verify

```bash
git config core.hooksPath .githooks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Run the full canonical 24-scenario fingerprint suite in release mode (including all 3 seeds per configuration, the 40-founder valley, and `days_per_year = 8 / 365`):

```bash
cargo test --release -p valley-core --test fingerprints -- --include-ignored --test-threads=1
```

## Documentation

- [AGENTS.md](AGENTS.md) — workflow, deterministic checks, and archive reference.
- [docs/PRINCIPLES.md](docs/PRINCIPLES.md) — irreducible simulation design philosophy.
- [docs/ROADMAP.md](docs/ROADMAP.md) — roadmap from Life 12 through Step 26.
- [docs/CALIBRATION.md](docs/CALIBRATION.md) — real-world reference numbers and sources.
- [STATUS.md](STATUS.md) — Life 19 native Rust port status and benchmark results.

## Archived Browser Version

The complete previous TypeScript/browser engine, UI, specs, and frozen MVP9 are permanently preserved at git tag `archive/ts-browser-life19` (inspect with `git show archive/ts-browser-life19:<path>`).
