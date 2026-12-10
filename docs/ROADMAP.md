# Roadmap: civilization from strangers

This is a direction document, not a specification. It records the roadmap the owner set on 2026-10-23 for the Life core, and replaces the roadmap of 2026-10-19 from step 12 on. Each step still gets its own short delta specification (using [docs/DELTA_SPEC_TEMPLATE.md](DELTA_SPEC_TEMPLATE.md)), which the owner approves before it is built; a specification may change, split or merge the steps below, and this document is updated when it does. On 2026-10-29 the owner inserted skills and techniques as step 17, moving conflict and every later step down by one. On 2026-11-02 the owner took conflict out of the numbered steps until scarcity appears in the valley, moving every later step up by one (see [Deferred: conflict](#deferred-conflict)), and moved seasons and stores ahead of generations and the chief. The [simulation principles](PRINCIPLES.md) remain authoritative for how every step is built, alongside the deterministic checks in `valley-core`.

## Goal

The Life core's goal is civilization emerging from strangers dropped on a generated landscape, watchable at any speed. Nothing above the individual is scripted: no leader, village, property, group or border exists in the code. Each appears, if it does, because people with bodies, needs, memories and relationships made it. The project has the scope of a god game, with real mechanisms underneath.

The previous roadmap's goal was a realistic life, built world first, with civilization watched for. The owner replaced it because the world was being made realistic for its own sake: slope formulas, per-second water accounting and individual bushes, none of which explains anything a person does, while the systems that make history, generations, relationships, surplus and power, had no step before step 22. Realism is kept, but only where it explains a mechanism.

## Realism rules

1. **A mechanism must explain something that happens.** Before adding anything, name the behaviour that is impossible without it. Evaporation explains nothing a person does; thirst explains where they walk. Heat balance explains nothing until clothing exists; cold nights that cost energy explain why people want huts and fire.
2. **Numbers need the right order of magnitude, not precision.** A walk of two kilometres takes about half an hour; it does not need a hiking function and a load equation. The [calibration document](CALIBRATION.md) records magnitudes and their sources, not formulas.
3. **Detail stops where decisions stop.** Model a thing to the resolution at which someone decides about it. Nobody decides anything about one hazel bush; they decide about a thicket. Nobody decides anything about a deer's hunger; they decide about a herd they saw yesterday. People are the only things modelled as individuals with full state.
4. **One declared compression, never many fudges.** When time is compressed, it is through the days-per-year setting and the anchoring rule below, written once. Nothing is shortened on its own.
5. **Realism serves emergence, not the other way round.** A realistic detail that makes the simulation harder to understand or slower without changing what emerges goes. An unrealistic simplification that makes something emerge which would not in life goes too, because the result would be a lie.
6. **Checked against patterns, not instruments.** Validation compares the simulation with known shapes of human life: group sizes, how often leaders change, how unequal camps get, population growth rates, how often settlements fail. Not litres of water a day.

## Time

- **One clock.** Time is counted in minutes from the start of the run. Every event, record and position has a minute. There is no second time system and no second rule set: slow playback and fast runs are the same simulation, differing only in how many minutes advance per rendered video frame.
- **Nothing runs every minute.** The engine keeps a queue of wake-ups ordered by minute, then phase, then person id. A person is woken only when their task ends, a body threshold arrives (computed once when the task starts, since needs fall at a known rate during a known task), something enters their perception (a mover entering a chunk wakes the people watching it), or someone addresses them. Between wake-ups a person has a task, a route and a start minute, from which their position and body at any minute follow. Nobody is stepped.
- **Each system declares its cadence.** Plant and fish stocks and relationship decay update daily; weather, when it exists, hourly or daily; bodies lazily. Conservation is checked at every event that moves a quantity; the full structural and conservation invariant set runs on schedule.
- **Days per year is a run setting**, from 8 to 365. Every duration is classified once as **day-anchored**, fixed in hours and minutes (sleep, meals, thirst, walking, a day's work, firewood for a night, meat spoiling), or **year-anchored**, a fraction of the year (seasons, pregnancy, childhood, ageing, plant and tree growth, herd breeding, skill mastery), never below one day. Anything measured per year is divided by the setting. Each specification lists what turns strange at short years so that it is a known choice.
- **Native Rust & headless video.** `crates/valley-core` is the pure, deterministic, integer-only simulation engine (`#![forbid(unsafe_code)]`); `crates/valley-cli` drives native multi-core runs and `rayon` parameter sweeps; `crates/valley-video` renders headless RGBA frames directly into `ffmpeg` to produce `.mp4` videos. There is no browser or TypeScript runtime.
- **The observer only interpolates between real states.** For any rendered video frame or CLI telemetry slice, `valley-video` reads positions at the displayed minute and interpolates walks along recorded routes; at fast video compression it switches cleanly to map-level stock, group and hut summaries. The states are task records, not per-minute snapshots.

## Setting

The landscape, species and climate stay those of Mesolithic northern Europe, as generated since Life 10: young glacial relief, lakes in hollows, rivers that run downhill, berries, hazel, birch and pine, fish, and later red deer, boar and aurochs. The setting gives the physical numbers their magnitudes; it is not the goal, and the engine models no period. The world grows from a few kilometres across towards tens as the population needs it.

## The steps

Life 11 is the starting point. Steps 0 to 19 were built in the archived TypeScript era (`archive/ts-browser-life19`) and are being ported cleanly into `crates/valley-core` before Step 20 begins. The order was social first, but on 2026-11-02 the owner found that nothing in the valley was scarce: there was nothing to fight over, organise or lead. Scarcity now comes first. Seasons and stores make food run short in the lean months and in failed years; generations add mouths. The chief is the first milestone after them because it proves the social machinery, since influence concentrating in someone without a line of code saying "leader" means bodies, personality, relationships and skill are working together; violence joins them when conflict returns. Property comes later, because hierarchy is what will seize stores and fields. Milestones are in bold.

| Step | Adds | Checked against |
| --- | --- | --- |
| **12. Re-foundation** | The minute clock with wake-ups, places and routes over the existing terrain and water, thickets and stands instead of individual plants, days-per-year as a setting, the observer drawing from task records. About forty strangers instead of eight, keeping what Life 11's people can do: forage, fish, drink, gather wood, make axes, build huts, share a fire, exchange. | A year of forty people in about a second. The founders survive and settle at roughly the rate Life 11's eight do. |
| 13. Ground mesh | A walking mesh over the whole valley: triangles that follow every shore and slope, so people can walk any dry land, however narrow, and water is meshed for swimming and boats later. The terrain is drawn from the same low-poly triangles. | Walking routes against straight-line distance; the mesh's heights and shores against the terrain's within a metre. |
| 14. Bodies and personality | Height, weight and strength, drawn with their real correlations; strength matters for carrying and later for fights. Five traits, each with one job: extraversion starts interactions, agreeableness yields in disputes and shares more, conscientiousness finishes work and plans ahead, neuroticism sets the fear threshold, openness tries unfamiliar places and later unfamiliar recipes. A trait with no mechanism is cut. | Adult size and strength distributions; the known correlations between the five traits. |
| 15. Habitual routes | Each person remembers the ways they walk between places, takes them again, joins one when standing on it, and plans afresh only for somewhere new, coarsely by region first, then in detail; a known way is reconsidered at most once a day when new ground has been seen. The still landscape is looked over again only after moving. | How people choose routes: familiar rather than shortest. The step also restores speed lost to planning every walk from scratch. |
| 16. Relationships | Per pair, held in each person's memory: familiarity from time together, credit from help and food given, grievance from harm. Talking, sharing and helping from being in the same place. Slow decay. | The layered sizes of human social circles, about 5, 15 and 50; reciprocity patterns among foragers. |
| 17. Skills and techniques | Experience that builds up over a working life and fades slowly, replacing the 30-day practice window; talent as how fast someone learns; a general craft skill and specific axe techniques (flaked, tranchet, ground) as the nodes of a tree, each attempt at an axe able to fail, ideas of new techniques thought of while working (more often by the open) or seen in an axe bought, and practice in free time (longer by the conscientious). Added by the owner on 2026-10-29. | The power law of practice; forager returns rising into the 30s; hundreds of hours to learn knapping; novices' failed attempts; openness and creative achievement; conscientiousness and time spent practising; modest specialisation among mobile foragers. |
| 18. Seasons and stores | Food the land grows at realistic yields, grown by the day rather than by the year, so a short year no longer multiplies it. Fruiting seasons, losses to animals, and good and bad years. Nuts that keep, gathered into stores at home by those who plan ahead. The first scarcity, and the first possibility of surplus. Moved ahead of the chief and generations by the owner on 2026-11-02. | Wild berry and hazel yields; seasonal weight loss among foragers; Mesolithic hazelnut storage; how often famine years come. |
| 19. Generations | Pairing from relationships, pregnancy, children who must be fed and carried, growth, ageing, death. Kinship as a relationship type. | Forager fertility, birth spacing, child survival, near-zero growth. |
| **20. Influence: the chief** | Each person's estimate of others' prestige, from skill seen and generosity received. Group decisions, where to camp and who gets the shared catch, weighted by it; following, so a camp moves as one. The observer measures concentration of say and labels a chief; the engine never does. Dominance, from fights seen won, joins prestige when conflict is built. | Forager leadership: informal, prestige-led, leaders change. |
| 21. Herds and hunting | Herds as units with size, range and yield, not individual animals. Group hunts where strength and cooperation count. Meat to share. | Hunting returns; who gets meat from a large kill. |
| 22. Planting | Seeds in the ground, fields, yield per day of labour. Nobody is told to farm; it happens where it beats foraging. | Early farming yields against foraging; how quickly people settle once they farm. |
| 23. Property | Claims on stores, fields and places, held in memory and respected or violated; inheritance through kinship. Inequality. | Inequality in early villages; how often early villages fail. |
| 24. Making and teaching | Recipes as data beyond axes; deliberate teaching, and children learning from those around them; learning by watching or being taught, and skills by attempts and practice (begun at step 17) widened to every recipe. | How forager children learn; how techniques spread and are lost. |
| 25. Several groups | A larger map and more founders; group identity from dense ties; between groups, exchange, marriage and raiding. | Band and village sizes; groups splitting and merging. |
| **26. Borders** | Territory a group claims and defends, palisades, war. | Settlement size distributions; how often early settlements fought. |

The previous roadmap's individual animals, predators as agents, heat balance, illness, fire-lighting and clothing are no longer steps. Each returns only if a later step needs it to explain something: clothing may return with cold winters after seasons, and injuries come with conflict.

## Deferred: conflict

Conflict was step 18: disputes over a thicket, a bank, a hut or an axe; fights decided by strength, health and who is nearby; injuries, yielding, fear and grudges; checked against violence in forager societies, where disputes are frequent and deaths rare. The owner took it out of the numbered steps on 2026-11-02 because the valley has no scarcity to fight over: in Life 17's canonical year all forty people are alive at day 365, and people seldom carry food beyond what they eat. Built now, fights would almost never happen.

It returns as a step when scarcity appears in the valley, most likely once seasons bring lean months and stores give people something to dispute (step 18), or once pairing gives rivals (step 19). When it does, dominance from fights seen won joins prestige in influence, a dominance route to leadership exists and is resisted, and agreeableness's yielding and neuroticism's flight get their dispute jobs.

## What we watch for

Economic and political behaviour is recorded when it appears, not built towards:

- Sharing meat from a large kill, and who receives it.
- Trade, such as the swaps of wood and sales of axes Life 9 already allows, and whether new goods are traded.
- Specialisation: whether some members hunt, make tools or gather more than others.
- Claims on good places: a hazel thicket, a fishing spot, a camp.
- Storage for winter, and who controls a store.
- A village: people who stop moving because fields and stores hold them.
- A chief who takes part of the surplus.

Life 9's questions for later, on whether axe making concentrates with practice or talent and on its counterfactual switches, are kept here for the stable version.

## Run settings

A small set of values configured at the start of a run (via `valley-cli` flags or `ValleyConfig`). The rest of the configuration stays in `crates/valley-core/src/config.rs` with explicit `Anchor::Day` / `Anchor::Year` declarations and validated bounds.

- Seed.
- Days per year, 8 to 365.
- World size, in kilometres across.
- Founders: how many strangers are dropped, and whether they land scattered or together.

Validation rejects anything outside range. Every setting is part of the run's fingerprint, so two runs with the same settings and seed match bit for bit.

The observer (`valley-video` and `valley-cli` reporters) owns the macro labels. Group, chief, village and border are measurements the observer makes from state and renders into `.mp4` videos or reports; none is a word in `valley-core` (enforced by `tests/architecture_rules.rs`).

## Open decisions

- **The default year.** Step 12 sets 90 days. The trade is between history that runs quickly and seasons long enough to feel like seasons; 60 to 120 is the range to choose within.
- **How plants are represented at scale.** Step 12 replaces individual plants with one stock per thicket or stand. When woodland matters, the recommendation stands: keep stands individual where people use them and count them per cell elsewhere.
- **Generations and run length.** Runs now span generations by design. Whether the engine ever aggregates households for populations in the tens of thousands is left until a run reaches them.
- **Video presentation.** How terrain contours, trails, stores, huts, and emergent social labels are styled in `valley-video`'s `ffmpeg` `.mp4` pipeline.
