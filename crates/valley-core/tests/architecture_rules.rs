//! Deterministic architecture & simulation-principle checks enforced by `cargo test`.
//!
//! 1. Macro labels (`chief`, `leader`, `village`, `border`) must never appear as Rust
//!    identifiers in `crates/valley-core/src`.
//! 2. `crates/valley-core/src` must stay pure and integer-only (no `f32`/`f64`, `unsafe`,
//!    wall-clock/OS randomness, `HashMap`/`HashSet`, or filesystem/network/env I/O).
//! 3. Decision functions (`decide*`) must accept `&LocalView`, never `&ValleyState`.
//! 4. Determinism & substream purity harnesses across seeds and `days_per_year`.

use std::fs;
use std::path::{Path, PathBuf};
use valley_core::config::{TIMING_SPECS, ValleyConfig};
use valley_core::rng::{StreamKind, derive_stream_seed, random_int, seeded_shuffle};
use valley_core::units::{Cm, Kcal, Kg, Minute, Ml, PointCm};
use valley_core::view::{
    AgentIntent, BankId, LocalView, ObservedBank, ObservedPlace, PersonId, PlaceId, PlaceKind,
    SelfSnapshot, decide_next_action,
};

const FORBIDDEN_MACRO_WORDS: &[&str] = &["chief", "leader", "village", "border"];
const FORBIDDEN_CORE_IDENTS: &[&str] = &[
    "f32",
    "f64",
    "unsafe",
    "SystemTime",
    "Instant",
    "HashMap",
    "HashSet",
    "thread_rng",
    "ThreadRng",
    "OsRng",
];
const FORBIDDEN_STD_IO_SUBMODULES: &[&str] = &["fs", "net", "process", "env"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct IdentToken {
    ident: String,
    line: usize,
}

fn collect_rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let entries = fs::read_dir(dir).expect("failed to read valley-core/src directory");
    for entry in entries {
        let path = entry.expect("failed to read directory entry").path();
        if path.is_dir() {
            files.extend(collect_rs_files(&path));
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            files.push(path);
        }
    }
    files.sort();
    files
}

/// Tokenizes Rust source into identifier tokens and `::` path separators,
/// skipping comments, string literals, raw strings, and character literals.
fn scan_identifiers(source: &str) -> (Vec<IdentToken>, Vec<(String, usize)>) {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut idents = Vec::new();
    let mut path_pairs = Vec::new();
    let mut prev_ident: Option<String> = None;
    let mut saw_double_colon = false;

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }

        // Line comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Nested block comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Raw string literal: r"...", r#"..."#, br"...", br#"..."#
        let raw_prefix = if b == b'r' {
            Some(1usize)
        } else if b == b'b' && i + 1 < len && bytes[i + 1] == b'r' {
            Some(2usize)
        } else {
            None
        };
        if let Some(prefix_len) = raw_prefix {
            let mut j = i + prefix_len;
            let mut hashes = 0usize;
            while j < len && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                i = j + 1;
                while i < len {
                    if bytes[i] == b'\n' {
                        line += 1;
                        i += 1;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        let mut k = 0usize;
                        while k < hashes && i + 1 + k < len && bytes[i + 1 + k] == b'#' {
                            k += 1;
                        }
                        if k == hashes {
                            i += 1 + hashes;
                            break;
                        }
                    }
                    i += 1;
                }
                prev_ident = None;
                saw_double_colon = false;
                continue;
            }
        }

        // Normal or byte string literal
        let str_start = if b == b'"' {
            Some(i + 1)
        } else if b == b'b' && i + 1 < len && bytes[i + 1] == b'"' {
            Some(i + 2)
        } else {
            None
        };
        if let Some(mut j) = str_start {
            while j < len {
                if bytes[j] == b'\n' {
                    line += 1;
                    j += 1;
                } else if bytes[j] == b'\\' {
                    j += 2;
                } else if bytes[j] == b'"' {
                    j += 1;
                    break;
                } else {
                    j += 1;
                }
            }
            i = j;
            prev_ident = None;
            saw_double_colon = false;
            continue;
        }

        // Character literal vs lifetime
        if b == b'\'' && i + 1 < len {
            if bytes[i + 1] == b'\\' {
                let mut j = i + 2;
                while j < len && bytes[j] != b'\'' && bytes[j] != b'\n' {
                    j += 1;
                }
                if j < len && bytes[j] == b'\'' {
                    i = j + 1;
                    prev_ident = None;
                    saw_double_colon = false;
                    continue;
                }
            } else if i + 2 < len && bytes[i + 2] == b'\'' {
                i += 3;
                prev_ident = None;
                saw_double_colon = false;
                continue;
            }
            // Otherwise a lifetime `'a` — step past the leading quote and scan identifier normally.
            i += 1;
            continue;
        }

        if b == b':' && i + 1 < len && bytes[i + 1] == b':' {
            saw_double_colon = true;
            i += 2;
            continue;
        }

        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = std::str::from_utf8(&bytes[start..i])
                .expect("ASCII identifier must be valid UTF-8")
                .to_string();
            if saw_double_colon && let Some(prev) = &prev_ident {
                path_pairs.push((format!("{prev}::{ident}"), line));
            }
            prev_ident = Some(ident.clone());
            saw_double_colon = false;
            idents.push(IdentToken { ident, line });
            continue;
        }

        if !b.is_ascii_whitespace() {
            prev_ident = None;
            saw_double_colon = false;
        }
        i += 1;
    }

    (idents, path_pairs)
}

fn split_ident_words(ident: &str) -> Vec<String> {
    let mut words = Vec::new();
    for segment in ident.split('_') {
        if segment.is_empty() {
            continue;
        }
        let mut current = String::new();
        for ch in segment.chars() {
            if ch.is_ascii_uppercase() && !current.is_empty() {
                let last_is_lower = current
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_lowercase());
                if last_is_lower {
                    words.push(current.to_ascii_lowercase());
                    current.clear();
                }
            }
            current.push(ch);
        }
        if !current.is_empty() {
            words.push(current.to_ascii_lowercase());
        }
    }
    words
}

fn find_source_violations(label: &str, source: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let (idents, path_pairs) = scan_identifiers(source);

    for tok in &idents {
        for word in split_ident_words(&tok.ident) {
            if FORBIDDEN_MACRO_WORDS.contains(&word.as_str()) {
                violations.push(format!(
                    "{label}:{}: forbidden macro label `{}` in identifier `{}`",
                    tok.line, word, tok.ident
                ));
            }
        }
        if FORBIDDEN_CORE_IDENTS.contains(&tok.ident.as_str()) {
            violations.push(format!(
                "{label}:{}: forbidden impure/float token `{}`",
                tok.line, tok.ident
            ));
        }
    }

    for (pair, line) in path_pairs {
        for sub in FORBIDDEN_STD_IO_SUBMODULES {
            if pair == format!("std::{sub}") {
                violations.push(format!(
                    "{label}:{line}: forbidden I/O or environment module `{pair}`"
                ));
            }
        }
    }

    // Check Rule #1 boundary on `fn decide*` signatures: reject `ValleyState` in signature tokens.
    let mut idx = 0usize;
    while idx + 1 < idents.len() {
        if idents[idx].ident == "fn" && idents[idx + 1].ident.starts_with("decide") {
            let fn_line = idents[idx].line;
            let fn_name = &idents[idx + 1].ident;
            for lookahead in idents.iter().skip(idx + 2).take(24) {
                if lookahead.ident == "fn" {
                    break;
                }
                if lookahead.ident == "ValleyState" {
                    violations.push(format!(
                        "{label}:{fn_line}: decision function `{fn_name}` must take `&LocalView`, not `ValleyState`"
                    ));
                    break;
                }
            }
        }
        idx += 1;
    }

    violations
}

#[test]
fn valley_core_src_has_no_forbidden_macro_labels_or_impure_constructs() {
    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = collect_rs_files(&src_dir);
    assert!(
        !files.is_empty(),
        "expected source files under valley-core/src"
    );

    let mut all_violations = Vec::new();
    for path in files {
        let content = fs::read_to_string(&path).expect("failed to read valley-core source file");
        let label = path.display().to_string();
        all_violations.extend(find_source_violations(&label, &content));
    }

    assert!(
        all_violations.is_empty(),
        "architecture rule violations:\n{}",
        all_violations.join("\n")
    );
}

#[test]
fn architecture_scanner_catches_macro_labels_floats_and_boundary_leaks() {
    let bad = r#"
        struct CampLeader { chief_id: u32 }
        fn check_village(border_km: f64) {
            let _ = std::fs::read("x");
        }
        fn decide_step(state: &ValleyState) {}
    "#;
    let found = find_source_violations("synthetic.rs", bad);
    assert!(found.iter().any(|v| v.contains("`leader`")));
    assert!(found.iter().any(|v| v.contains("`chief`")));
    assert!(found.iter().any(|v| v.contains("`village`")));
    assert!(found.iter().any(|v| v.contains("`border`")));
    assert!(found.iter().any(|v| v.contains("`f64`")));
    assert!(found.iter().any(|v| v.contains("`std::fs`")));
    assert!(found.iter().any(|v| v.contains("`ValleyState`")));

    // Comments, strings, and unrelated words like `wake_order` must NOT false-positive.
    let good = r#"
        // chief leader village border f64 std::fs
        const NOTE: &str = "chief leader village border";
        fn wake_order_check(view: &LocalView<'_>) -> i32 { 1 }
    "#;
    assert_eq!(
        find_source_violations("clean.rs", good),
        Vec::<String>::new()
    );
}

#[test]
fn determinism_and_substream_purity_harness() {
    let run_trace = |seed: u32| -> (Vec<u32>, Vec<u32>) {
        let mut layout_state = derive_stream_seed(seed, StreamKind::Layout);
        let mut draws = Vec::with_capacity(32);
        for _ in 0..32 {
            let (val, next) = random_int(layout_state, 10_000);
            draws.push(val);
            layout_state = next;
        }
        let mut ids: Vec<u32> = (0..16).collect();
        let start_state = derive_stream_seed(seed, StreamKind::Start { forager_id: 3 });
        let _ = seeded_shuffle(&mut ids, start_state);
        (draws, ids)
    };

    let (d1, s1) = run_trace(20_260_813);
    let (d2, s2) = run_trace(20_260_813);
    assert_eq!(d1, d2);
    assert_eq!(s1, s2);

    let (d_other, s_other) = run_trace(20_260_814);
    assert_ne!(d1, d_other);
    assert_ne!(s1, s_other);
}

#[test]
fn config_and_local_view_purity_harness() {
    let cfg = ValleyConfig::default();
    assert_eq!(cfg.validate(), Ok(()));
    for dpy in [8, 90, 365] {
        for spec in TIMING_SPECS {
            if let Some(days) = spec.scaled_days(spec.default, dpy) {
                assert!(days >= 1);
            }
        }
    }

    let me = SelfSnapshot {
        id: PersonId(0),
        now: Minute(720),
        position: PointCm::new(Cm(1_000), Cm(1_000)),
        hearth: PointCm::new(Cm(1_000), Cm(1_000)),
        energy: Kcal(63_000),
        hungry: true,
        water_deficit: Ml(0),
        thirsty: false,
        urgent_thirst: false,
        carried_food: Kcal(0),
        carried_wood: Kg(0),
        load_capacity: Kg(25),
        stored_nuts: Kcal(0),
        store_target: Kcal(40_000),
        has_axe: false,
        range_limit: None,
    };
    let places = [ObservedPlace {
        id: PlaceId(2),
        kind: PlaceKind::HazelThicket,
        position: PointCm::new(Cm(2_000), Cm(1_000)),
        last_seen_stock: 500,
        last_seen_minute: Minute(700),
    }];
    let banks = [ObservedBank {
        id: BankId(0),
        position: PointCm::new(Cm(5_000), Cm(1_000)),
    }];
    let view = LocalView::new(me, true, &places, &[], &banks);
    assert_eq!(
        decide_next_action(&view),
        AgentIntent::Forage { place: PlaceId(2) }
    );
}
