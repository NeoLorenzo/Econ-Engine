# Simulation Principles

The goal of Econ-Engine (Life) is civilization emerging from strangers dropped on a generated landscape. Prioritise causal clarity, interpretability, emergence, and internal consistency over superficial realism.

## 1. Emergence From Individuals

Nothing above the individual is scripted. No leader, chief, village, property rule, or border exists as a privileged construct in `valley-core`. If hierarchy, settlements, or territory appear, they emerge from people with bodies, needs, memories, and relationships. Macro labels belong exclusively to observers (`valley-cli`, `valley-video`), never the simulation engine.

## 2. Local Knowledge & Bounded Decisions

Agents may act only on what they plausibly know: their own body/memory state, what enters their perception, and what another agent communicates. Decision functions accept `&LocalView`, never `&ValleyState`, and never read future events or global aggregates. Imperfect, locally rational behaviour is expected; inexplicable behaviour is a bug.

## 3. Complexity Must Be Earned; Detail Stops Where Decisions Stop

Add a mechanism only when you can name the emergent behaviour impossible without it. Model things to the resolution at which someone decides about them (a thicket, not a bush; a herd, not a deer). Order-of-magnitude numbers grounded in real sources beat fragile formulas.

## 4. No Hidden Stabilizers

Never inject price floors, bailouts, forced redistribution, emergency food, or trend corrections merely to keep graphs steady or populations alive. Starvation, instability, and failure states are causal evidence, not bugs to hide.

## 5. Do Not Calibrate by Aesthetics

A pleasant graph is not proof of a sound model. Ground parameters in measured or explicitly estimated magnitudes documented in [docs/CALIBRATION.md](CALIBRATION.md), never in visual tuning. Validate against real patterns of human life (group sizes, leadership turnover, inequality, fertility, mortality), not instruments.

## 6. Conservation, Causality & Reproducibility

Every unit of energy, water, food, wood, stone, and tools has an identifiable source and destination verified by fast structural and conservation invariants. Time runs on a single integer `Minute` clock with discrete wake-ups; time compression uses only `days_per_year` with explicit `Anchor::Day` or `Anchor::Year` scaling. Every random draw flows from a named, deterministic substream (`rng.rs`). Counterfactual runs differ only in the tested intervention on identical seeds.
