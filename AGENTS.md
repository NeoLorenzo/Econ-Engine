# Agent Workflow

## Workspace

- `crates/valley-core` — pure, deterministic, integer-only simulation engine (`#![forbid(unsafe_code)]`, zero floats, zero wall-clock or OS randomness).
- `crates/valley-cli` — native CLI (`run`, `bench`, `sweep` with `rayon` across CPU cores).
- `crates/valley-video` — headless `tiny-skia` RGBA renderer piping frames to `ffmpeg` for `.mp4` output.
- `docs/PRINCIPLES.md` — irreducible simulation philosophy.
- `docs/ROADMAP.md` & `docs/CALIBRATION.md` — step roadmap and sourced real-world magnitudes.
- `STATUS.md` — current migration state and Session 2 porting plan.

## Porting Reference (`archive/ts-browser-life19`)

The complete Life 19 TypeScript engine, browser UI, specs, and frozen MVP9 are permanently archived on git tag `archive/ts-browser-life19`. Read reference files directly from git without checking out old branches:

```bash
git show archive/ts-browser-life19:src/valley/config.ts
git show archive/ts-browser-life19:docs/LIFE19_SPEC.md
```

## Deterministic Checks (No Prose Substitute)

Many rules are enforced in code rather than prose: `units.rs` integer newtypes, `rng.rs` named substreams, `config.rs` `Anchor::Day`/`Anchor::Year` bounds, `view.rs` `&LocalView` read-only agent boundary, `invariants.rs` structural/conservation checks, `crates/valley-core/clippy.toml` (`SystemTime`, `Instant`, `HashMap`, `HashSet`, `thread_rng` banned), and `tests/architecture_rules.rs` (banning `chief`, `leader`, `village`, `border` identifiers and floats in `valley-core/src`).

Run all checks before finishing any change:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Working Through Step 20+

The owner directs the simulation and does not write code. Explain design trade-offs plainly with a recommendation and ask only for genuine design decisions.

1. **Delta spec first.** Write a short spec using [docs/DELTA_SPEC_TEMPLATE.md](docs/DELTA_SPEC_TEMPLATE.md) and get owner approval before coding.
2. **Implement deterministically.** Keep `valley-core` pure, integer-only, `&LocalView`-bounded, and covered by invariants and unit tests.
3. **Verify & report.** Run `cargo fmt --check`, `cargo clippy`, and `cargo test`, plus `valley-video` smoke render when visual output changes.

## Git Rules (Enforced by `.githooks/`)

Enable local hooks once per clone: `git config core.hooksPath .githooks`.

- Never commit directly to `main` (enforced by `.githooks/pre-commit`).
- Never add `Co-Authored-By:` or `Generated with` attribution lines (enforced by `.githooks/commit-msg`).
- Open PRs as drafts (`gh pr create --draft`) until local checks pass, then mark ready (`gh pr ready`).
