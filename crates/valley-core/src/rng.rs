//! Exact bit-for-bit integer port of `archive/ts-browser-life19:src/sim/rng.ts`
//! and the named substream derivations from `src/valley/layout.ts`.

use crate::units::{Minute, PerMille};

/// Fallback state when a zero seed is normalized, matching TypeScript `normalizeSeed(0)`.
pub const DEFAULT_NONZERO_SEED: u32 = 0x6d2b_79f5;

const LAYOUT_STREAM_SALT: u32 = 0x5641_4c4c;
const START_STREAM_SALT: u32 = 0x5354_5254;
const BODY_STREAM_SALT: u32 = 0x424f_4459;
const TRAITS_STREAM_SALT: u32 = 0x5452_4149;
const AXE_STREAM_SALT: u32 = 0x4158_4553;
const TALENT_STREAM_SALT: u32 = 0x5441_4c45;
const INVENT_STREAM_SALT: u32 = 0x494e_5645;
const ATTEMPT_STREAM_SALT: u32 = 0x4154_544d;
const HARVEST_STREAM_SALT: u32 = 0x4841_5256;
const AGE_STREAM_SALT: u32 = 0x4147_4553;
const CONCEIVE_STREAM_SALT: u32 = 0x434f_4e43;
const BIRTH_STREAM_SALT: u32 = 0x4249_5254;
const FATE_STREAM_SALT: u32 = 0x4641_5445;

/// Normalizes a 32-bit seed so the linear xorshift32 state is never zero.
#[inline]
pub const fn normalize_seed(seed: u32) -> u32 {
    if seed == 0 {
        DEFAULT_NONZERO_SEED
    } else {
        seed
    }
}

/// Converts a signed integer seed via JS `ToUint32` semantics and normalizes zero.
#[inline]
pub const fn normalize_i64_seed(seed: i64) -> u32 {
    normalize_seed(seed as u32)
}

/// Murmur3 `fmix32`: a nonlinear 32-bit bijection so derived streams are not fixed XOR offsets.
#[inline]
pub const fn mix_seed(value: u32) -> u32 {
    let mut mixed = value;
    mixed ^= mixed >> 16;
    mixed = mixed.wrapping_mul(0x85eb_ca6b);
    mixed ^= mixed >> 13;
    mixed = mixed.wrapping_mul(0xc2b2_ae35);
    mixed ^= mixed >> 16;
    mixed
}

/// Advances the xorshift32 generator once, returning `(raw_u32, next_state)`.
/// Matches TypeScript `randomDraw(state)` where `value = next / 2^32`.
#[inline]
pub const fn next_raw(state: u32) -> (u32, u32) {
    let mut next = normalize_seed(state);
    next ^= next << 13;
    next ^= next >> 17;
    next ^= next << 5;
    (next, next)
}

/// Draws a uniformly distributed integer in `0..max_exclusive` using pure 64-bit integer scaling.
/// Matches `Math.floor((next / 0x1_0000_0000) * max_exclusive)` without floating-point arithmetic.
#[inline]
pub fn random_int(state: u32, max_exclusive: u32) -> (u32, u32) {
    assert!(
        max_exclusive > 0,
        "random_int requires a positive integer range"
    );
    let (raw, next_state) = next_raw(state);
    let value = ((u64::from(raw) * u64::from(max_exclusive)) >> 32) as u32;
    (value, next_state)
}

/// Evaluates an exact integer probability in thousandths (`PerMille`).
#[inline]
pub fn chance_per_mille(state: u32, probability: PerMille) -> (bool, u32) {
    let clamped = probability.clamp(PerMille::ZERO, PerMille::ONE).0 as u64;
    let (raw, next_state) = next_raw(state);
    let hit = (u64::from(raw) * 1_000) < (clamped << 32);
    (hit, next_state)
}

/// Evaluates an exact rational probability `numerator / denominator`.
#[inline]
pub fn chance_in(state: u32, numerator: u64, denominator: u64) -> (bool, u32) {
    assert!(denominator > 0, "chance_in requires a positive denominator");
    let (raw, next_state) = next_raw(state);
    let hit = (u128::from(raw) * u128::from(denominator)) < (u128::from(numerator) << 32);
    (hit, next_state)
}

/// Fisher-Yates shuffle matching TypeScript `seededShuffle` element-for-element.
pub fn seeded_shuffle<T>(values: &mut [T], state: u32) -> u32 {
    let mut next_state = state;
    for index in (1..values.len()).rev() {
        let max_excl = u32::try_from(index + 1).expect("slice length exceeds u32");
        let (selected, updated) = random_int(next_state, max_excl);
        next_state = updated;
        values.swap(index, selected as usize);
    }
    next_state
}

/// Named deterministic substreams from Life 19.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamKind {
    Layout,
    Start { forager_id: u32 },
    Body,
    Traits,
    Axe { minute: Minute, forager_id: u32 },
    Talent,
    Invent { minute: Minute, forager_id: u32 },
    Attempt { minute: Minute, forager_id: u32 },
    Harvest { year: u32 },
    Age,
    Conceive { day: u32 },
    Birth { mother_id: u32, day: u32 },
    Fate { day: u32 },
}

#[inline]
const fn minute_person_tag(minute: Minute, forager_id: u32) -> u32 {
    (minute.0 as u64)
        .wrapping_mul(1_024)
        .wrapping_add(forager_id as u64) as u32
}

/// Derives the initial seed for a named substream, bit-for-bit identical to `layout.ts`.
pub const fn derive_stream_seed(root_seed: u32, kind: StreamKind) -> u32 {
    let root = normalize_seed(root_seed);
    let mixed = match kind {
        StreamKind::Layout => mix_seed(root ^ LAYOUT_STREAM_SALT),
        StreamKind::Start { forager_id } => {
            mix_seed(root ^ START_STREAM_SALT ^ mix_seed(forager_id.wrapping_add(1)))
        }
        StreamKind::Body => mix_seed(root ^ BODY_STREAM_SALT),
        StreamKind::Traits => mix_seed(root ^ TRAITS_STREAM_SALT),
        StreamKind::Axe { minute, forager_id } => {
            mix_seed(root ^ AXE_STREAM_SALT ^ mix_seed(minute_person_tag(minute, forager_id)))
        }
        StreamKind::Talent => mix_seed(root ^ TALENT_STREAM_SALT),
        StreamKind::Invent { minute, forager_id } => {
            mix_seed(root ^ INVENT_STREAM_SALT ^ mix_seed(minute_person_tag(minute, forager_id)))
        }
        StreamKind::Attempt { minute, forager_id } => {
            mix_seed(root ^ ATTEMPT_STREAM_SALT ^ mix_seed(minute_person_tag(minute, forager_id)))
        }
        StreamKind::Harvest { year } => {
            mix_seed(root ^ HARVEST_STREAM_SALT ^ mix_seed(year.wrapping_add(1)))
        }
        StreamKind::Age => mix_seed(root ^ AGE_STREAM_SALT),
        StreamKind::Conceive { day } => {
            mix_seed(root ^ CONCEIVE_STREAM_SALT ^ mix_seed(day.wrapping_add(1)))
        }
        StreamKind::Birth { mother_id, day } => {
            let inner = mix_seed(mix_seed(day.wrapping_add(1)) ^ mother_id.wrapping_add(1));
            mix_seed(root ^ BIRTH_STREAM_SALT ^ inner)
        }
        StreamKind::Fate { day } => {
            mix_seed(root ^ FATE_STREAM_SALT ^ mix_seed(day.wrapping_add(1)))
        }
    };
    normalize_seed(mixed)
}

/// Ergonomic stateful handle over a deterministic 32-bit RNG stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RngStream {
    state: u32,
}

impl RngStream {
    #[inline]
    pub const fn new(seed: u32) -> Self {
        Self {
            state: normalize_seed(seed),
        }
    }

    #[inline]
    pub const fn for_substream(root_seed: u32, kind: StreamKind) -> Self {
        Self {
            state: derive_stream_seed(root_seed, kind),
        }
    }

    #[inline]
    pub const fn state(self) -> u32 {
        self.state
    }

    #[inline]
    pub fn next_raw(&mut self) -> u32 {
        let (raw, next) = next_raw(self.state);
        self.state = next;
        raw
    }

    #[inline]
    pub fn int(&mut self, max_exclusive: u32) -> u32 {
        let (value, next) = random_int(self.state, max_exclusive);
        self.state = next;
        value
    }

    #[inline]
    pub fn chance_per_mille(&mut self, probability: PerMille) -> bool {
        let (hit, next) = chance_per_mille(self.state, probability);
        self.state = next;
        hit
    }

    #[inline]
    pub fn chance_in(&mut self, numerator: u64, denominator: u64) -> bool {
        let (hit, next) = chance_in(self.state, numerator, denominator);
        self.state = next;
        hit
    }

    #[inline]
    pub fn shuffle<T>(&mut self, values: &mut [T]) {
        self.state = seeded_shuffle(values, self.state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn normalize_seed_matches_typescript_vectors() {
        assert_eq!(normalize_seed(0), 1_831_565_813);
        assert_eq!(normalize_i64_seed(-1), 4_294_967_295);
        assert_eq!(normalize_seed(1), 1);
        assert_eq!(normalize_seed(20_260_813), 20_260_813);
        assert_eq!(normalize_seed(u32::MAX), u32::MAX);
    }

    #[test]
    fn mix_seed_matches_typescript_vectors() {
        let inputs = [0u32, 1, 42, 20_260_813, 0x9e37_79b9, 0x85eb_ca6b, u32::MAX];
        let expected = [
            0u32,
            1_364_076_727,
            142_593_372,
            3_028_720_173,
            2_462_723_854,
            3_413_276_431,
            2_180_083_513,
        ];
        for (input, exp) in inputs.into_iter().zip(expected) {
            assert_eq!(mix_seed(input), exp, "mix_seed({input})");
        }
    }

    #[test]
    fn next_raw_sequence_matches_typescript_random_draw() {
        let expected_20260813 = [
            475_426_891u32,
            2_578_470_372,
            4_070_510_626,
            66_082_191,
            561_485_007,
            2_922_232_376,
            876_373_805,
            2_750_083_937,
        ];
        let mut s = 20_260_813u32;
        for exp in expected_20260813 {
            let (raw, next) = next_raw(s);
            assert_eq!(raw, exp);
            assert_eq!(next, exp);
            s = next;
        }

        let expected_zero = [
            1_085_196_063u32,
            2_447_379_481,
            2_618_286_376,
            1_701_901_981,
        ];
        let mut s0 = 0u32;
        for exp in expected_zero {
            let (raw, next) = next_raw(s0);
            assert_eq!(raw, exp);
            s0 = next;
        }
    }

    #[test]
    fn random_int_matches_typescript_vectors() {
        let cases = [
            (1u32, 0u32, 475_426_891u32),
            (10, 6, 2_578_470_372),
            (1_000, 947, 4_070_510_626),
            (1_000_000, 15_385, 66_082_191),
            (90_000_000, 11_765_782, 561_485_007),
        ];
        let mut state = 20_260_813u32;
        for (max_excl, exp_val, exp_state) in cases {
            let (val, next) = random_int(state, max_excl);
            assert_eq!(val, exp_val);
            assert_eq!(next, exp_state);
            state = next;
        }
    }

    #[test]
    fn chance_per_mille_matches_typescript_probability_check() {
        let cases = [
            (0, false, 11_355_432u32),
            (250, false, 2_836_018_348),
            (500, true, 476_557_059),
            (750, false, 3_648_046_016),
            (1_000, true, 3_759_983_556),
        ];
        let mut state = 42u32;
        for (pm, exp_val, exp_state) in cases {
            let (val, next) = chance_per_mille(state, PerMille(pm));
            assert_eq!(val, exp_val);
            assert_eq!(next, exp_state);
            state = next;
        }
    }

    #[test]
    fn seeded_shuffle_matches_typescript_vector() {
        let mut values = [1u32, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let final_state = seeded_shuffle(&mut values, 42);
        assert_eq!(values, [8, 3, 5, 4, 2, 7, 9, 10, 6, 1]);
        assert_eq!(final_state, 3_120_216_979);
    }

    #[test]
    fn named_substreams_match_life19_layout_vectors() {
        let seed = 20_260_813u32;
        let cases = [
            (StreamKind::Layout, 3_604_611_399u32),
            (StreamKind::Start { forager_id: 0 }, 1_701_707_242),
            (StreamKind::Start { forager_id: 7 }, 3_820_962_211),
            (StreamKind::Talent, 3_135_042_301),
            (
                StreamKind::Invent {
                    minute: Minute(60),
                    forager_id: 3,
                },
                2_639_745_488,
            ),
            (
                StreamKind::Attempt {
                    minute: Minute(120),
                    forager_id: 5,
                },
                2_968_741_884,
            ),
            (StreamKind::Harvest { year: 2 }, 1_622_844_707),
            (StreamKind::Age, 2_048_474_915),
            (StreamKind::Conceive { day: 10 }, 2_542_808_964),
            (StreamKind::Fate { day: 10 }, 584_617_662),
            (
                StreamKind::Birth {
                    mother_id: 4,
                    day: 10,
                },
                1_442_181_945,
            ),
            (
                StreamKind::Axe {
                    minute: Minute(300),
                    forager_id: 2,
                },
                3_420_467_029,
            ),
            (StreamKind::Body, 2_812_626_123),
            (StreamKind::Traits, 1_704_307_494),
        ];
        let mut seen = BTreeSet::new();
        for (kind, expected) in cases {
            let derived = derive_stream_seed(seed, kind);
            assert_eq!(derived, expected, "substream {kind:?}");
            assert!(
                seen.insert(derived),
                "duplicate substream seed for {kind:?}"
            );
        }
    }

    #[test]
    fn substreams_stay_pairwise_distinct_across_many_seeds() {
        for index in 1..=500u32 {
            let seed = index.wrapping_mul(0x2545_f491);
            let kinds = [
                StreamKind::Layout,
                StreamKind::Start { forager_id: 0 },
                StreamKind::Body,
                StreamKind::Traits,
                StreamKind::Talent,
                StreamKind::Age,
                StreamKind::Harvest { year: 0 },
                StreamKind::Conceive { day: 0 },
                StreamKind::Fate { day: 0 },
                StreamKind::Birth {
                    mother_id: 0,
                    day: 0,
                },
                StreamKind::Axe {
                    minute: Minute(0),
                    forager_id: 0,
                },
                StreamKind::Invent {
                    minute: Minute(0),
                    forager_id: 0,
                },
                StreamKind::Attempt {
                    minute: Minute(0),
                    forager_id: 0,
                },
            ];
            let unique: BTreeSet<u32> = kinds
                .into_iter()
                .map(|k| derive_stream_seed(seed, k))
                .collect();
            assert_eq!(unique.len(), kinds.len(), "collision at seed {seed}");
        }
    }
}
