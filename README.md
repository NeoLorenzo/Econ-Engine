# Econ-Engine (Life)

A deterministic, integer-only agent-based simulation engine in native Rust. Strangers dropped on a generated landscape forage, drink, remember routes, form relationships, craft tools, store food for lean seasons, raise children, and let social structure emerge from individual decisions.

## Workspace

- `crates/valley-core` — pure, deterministic, integer-only simulation core.
- `crates/valley-cli` — native CLI (`run`, `bench`, `sweep` with `rayon` across CPU cores).
- `crates/valley-video` — headless `tiny-skia` RGBA renderer piping frames directly to `ffmpeg` for `.mp4` video.

## Build & Verify

```bash
git config core.hooksPath .githooks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p valley-video -- smoke --output target/smoke.mp4
```

## Documentation

- [AGENTS.md](AGENTS.md) — workflow, deterministic checks, and archive reference.
- [docs/PRINCIPLES.md](docs/PRINCIPLES.md) — irreducible simulation design philosophy.
- [docs/ROADMAP.md](docs/ROADMAP.md) — roadmap from Life 12 through Step 26.
- [docs/CALIBRATION.md](docs/CALIBRATION.md) — real-world reference numbers and sources.
- [STATUS.md](STATUS.md) — current migration state and Session 2 Life 19 porting plan.

The previous TypeScript engine, browser UI, and frozen MVP9 are preserved on git tag `archive/ts-browser-life19`.
