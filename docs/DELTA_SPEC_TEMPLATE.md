# Step <N>: <Name>

- **Mechanism & Why:** What human or physical mechanism this adds, and what emergent behaviour is impossible without it.
- **Agent Boundary (`LocalView`):** New fields exposed on `LocalView` and why an agent could plausibly know them; confirm zero global/future leaks.
- **Config & Anchoring:** New parameters with `(min, max, default)`, explicit `Anchor::Day` or `Anchor::Year`, and `docs/CALIBRATION.md` source.
- **Clock & Streams:** Wake-up trigger or cadence, plus any new named `rng.rs` substream salt.
- **Conservation & Invariants:** Stocks/flows that must balance in `invariants.rs`.
- **Pattern Checks:** Real-world pattern or counterfactual checked against (not aesthetic targets).
- **Explicitly Left Out:** What is deferred.
