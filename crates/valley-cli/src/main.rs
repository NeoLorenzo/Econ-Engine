use clap::{Parser, Subcommand};
use rayon::prelude::*;
use std::time::Instant;
use valley_core::config::ValleyConfig;
use valley_core::invariants::{
    AccountingSnapshot, EnergyAccount, PersonBounds, PlaceBounds, StockAccount, WaterAccount,
    check_world_invariants,
};
use valley_core::rng::{StreamKind, derive_stream_seed, mix_seed, normalize_seed, random_int};
use valley_core::units::{Cm, Kcal, Kg, Minute, Ml, PointCm};
use valley_core::view::{AgentIntent, LocalView, PersonId, SelfSnapshot, decide_next_action};

#[derive(Parser)]
#[command(name = "valley-cli", about = "Native CLI for Econ-Engine (Life)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validate configuration, derive Life 19 substreams, and run the foundation kernel.
    Run {
        #[arg(long, default_value_t = 20_260_813)]
        seed: u32,
        #[arg(long, default_value_t = 90)]
        days_per_year: i32,
        #[arg(long, default_value_t = 40)]
        founders: i32,
        #[arg(long, default_value_t = 365)]
        days: u32,
    },
    /// Benchmark deterministic core primitives (RNG, LocalView decisions, invariant checks).
    Bench {
        #[arg(long, default_value_t = 20_260_813)]
        seed: u32,
        #[arg(long, default_value_t = 2_000_000)]
        iterations: usize,
    },
    /// Run a deterministic multi-seed parameter sweep in parallel across CPU cores via rayon.
    Sweep {
        #[arg(long, default_value_t = 20_260_813)]
        base_seed: u32,
        #[arg(long, default_value_t = 32)]
        seeds: usize,
        #[arg(long, default_value_t = 90)]
        days_per_year: i32,
        #[arg(long, default_value_t = 50_000)]
        draws: usize,
        #[arg(long)]
        threads: Option<usize>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SweepSample {
    index: usize,
    seed: u32,
    digest: u64,
    berry_days: i32,
    nut_days: i32,
}

fn fnv1a_step(hash: u64, value: u32) -> u64 {
    let mut h = hash ^ u64::from(value);
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
    h
}

fn derive_sweep_seeds(base_seed: u32, count: usize) -> Vec<u32> {
    let mut seeds = Vec::with_capacity(count);
    let mut current = normalize_seed(base_seed);
    for idx in 0..count {
        if idx == 0 {
            seeds.push(current);
        } else {
            current = normalize_seed(mix_seed(current));
            seeds.push(current);
        }
    }
    seeds
}

fn run_seed_kernel(seed: u32, days_per_year: i32, draws: usize) -> Result<(u64, i32, i32), String> {
    let cfg = ValleyConfig {
        seed,
        days_per_year,
        ..ValleyConfig::default()
    };
    cfg.validate().map_err(|e| e.join("; "))?;

    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut layout = derive_stream_seed(seed, StreamKind::Layout);
    let mut age = derive_stream_seed(seed, StreamKind::Age);
    let mut talent = derive_stream_seed(seed, StreamKind::Talent);

    for _ in 0..draws {
        let (v1, l_next) = random_int(layout, 10_000);
        let (v2, a_next) = random_int(age, cfg.days_per_year as u32);
        let (v3, t_next) = random_int(talent, 1_000);
        layout = l_next;
        age = a_next;
        talent = t_next;
        hash = fnv1a_step(hash, v1 ^ (v2 << 10) ^ (v3 << 20));
    }

    let berry_days = cfg.berry_season.len_days(cfg.days_per_year);
    let nut_days = cfg.nut_season.len_days(cfg.days_per_year);
    Ok((hash, berry_days, nut_days))
}

fn execute_sweep(
    base_seed: u32,
    seed_count: usize,
    days_per_year: i32,
    draws: usize,
) -> Result<Vec<SweepSample>, String> {
    let seeds = derive_sweep_seeds(base_seed, seed_count);
    let mut samples: Vec<SweepSample> = seeds
        .into_par_iter()
        .enumerate()
        .map(|(index, seed)| {
            let (digest, berry_days, nut_days) = run_seed_kernel(seed, days_per_year, draws)?;
            Ok(SweepSample {
                index,
                seed,
                digest,
                berry_days,
                nut_days,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    samples.sort_by_key(|s| (s.index, s.seed));
    Ok(samples)
}

fn run_command(seed: u32, days_per_year: i32, founders: i32, days: u32) -> Result<(), String> {
    let started = Instant::now();
    let cfg = ValleyConfig {
        seed,
        days_per_year,
        founders,
        ..ValleyConfig::default()
    };
    cfg.validate().map_err(|e| e.join("; "))?;

    let people = [PersonBounds {
        id: 0,
        alive: true,
        position: PointCm::new(Cm(200_000), Cm(200_000)),
        energy: cfg.initial_reserve_kcal,
        reserve_max: cfg.reserve_max_kcal,
        water_deficit: Ml::ZERO,
        fatal_water: Ml(cfg.reference_body_kg.0 * cfg.fatal_water_loss_body_per_mille.0),
        carried_wood: Kg::ZERO,
    }];
    let places = [PlaceBounds {
        id: 0,
        position: PointCm::new(Cm(180_000), Cm(190_000)),
        stock: cfg.berry_thicket_kcal_per_year.0,
        capacity: cfg.berry_thicket_kcal_per_year.0 * 2,
    }];
    let snap = AccountingSnapshot {
        prev_minute: Minute::ZERO,
        now_minute: Minute::from_days(i64::from(days)),
        valley_size: cfg.valley_size_cm,
        energy: EnergyAccount {
            start_total_kcal: i64::from(cfg.initial_reserve_kcal.0),
            end_total_kcal: i64::from(cfg.initial_reserve_kcal.0),
            ..EnergyAccount::default()
        },
        water: WaterAccount::default(),
        food_stock: StockAccount {
            label: "food",
            start_total: i64::from(cfg.berry_thicket_kcal_per_year.0),
            end_total: i64::from(cfg.berry_thicket_kcal_per_year.0),
            ..StockAccount::default()
        },
        wood_stock: StockAccount {
            label: "wood",
            ..StockAccount::default()
        },
        people: &people,
        places: &places,
    };
    check_world_invariants(&snap)
        .map_err(|errs| format!("invariant error: {}", errs[0].message))?;

    let (digest, berry_days, nut_days) =
        run_seed_kernel(seed, days_per_year, (days as usize).saturating_mul(64))?;
    let elapsed = started.elapsed();

    println!(
        "valley-cli run (Phase 1 foundation): seed={seed} dpy={days_per_year} founders={founders} \
         days={days} berry_days={berry_days} nut_days={nut_days} digest=0x{digest:016x} elapsed={:.2?}",
        elapsed
    );
    Ok(())
}

fn bench_command(seed: u32, iterations: usize) {
    let started = Instant::now();
    let mut rng_state = derive_stream_seed(seed, StreamKind::Layout);
    let mut acc = 0u64;

    let me = SelfSnapshot {
        id: PersonId(0),
        now: Minute(600),
        position: PointCm::new(Cm(200_000), Cm(200_000)),
        hearth: PointCm::new(Cm(200_000), Cm(200_000)),
        energy: Kcal(66_000),
        hungry: false,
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
    let view = LocalView::new(me, true, &[], &[], &[]);

    for _ in 0..iterations {
        let (v, next) = random_int(rng_state, 1_000);
        rng_state = next;
        let intent_tag = match decide_next_action(&view) {
            AgentIntent::Sleep => 0u64,
            AgentIntent::Rest => 1,
            AgentIntent::Drink { bank } => u64::from(bank.0),
            AgentIntent::EatCarried => 2,
            AgentIntent::EatStore => 3,
            AgentIntent::Forage { place } => u64::from(place.0),
            AgentIntent::GatherWood { place } => u64::from(place.0),
            AgentIntent::ReturnHome => 4,
            AgentIntent::Explore => 5,
        };
        acc = acc.wrapping_add(u64::from(v)).wrapping_add(intent_tag);
    }

    let elapsed = started.elapsed();
    let secs = elapsed.as_secs_f64();
    let ops_per_sec = if secs > 0.0 {
        (iterations as f64) / secs
    } else {
        0.0
    };
    println!(
        "valley-cli bench: iterations={iterations} elapsed={:.2?} rate={ops_per_sec:.0} ops/s checksum={acc}",
        elapsed
    );
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Run {
            seed,
            days_per_year,
            founders,
            days,
        } => run_command(seed, days_per_year, founders, days),
        Command::Bench { seed, iterations } => {
            bench_command(seed, iterations);
            Ok(())
        }
        Command::Sweep {
            base_seed,
            seeds,
            days_per_year,
            draws,
            threads,
        } => {
            if let Some(n) = threads {
                let _ = rayon::ThreadPoolBuilder::new()
                    .num_threads(n)
                    .build_global();
            }
            let started = Instant::now();
            match execute_sweep(base_seed, seeds, days_per_year, draws) {
                Ok(samples) => {
                    let elapsed = started.elapsed();
                    println!(
                        "valley-cli sweep: seeds={} threads={} dpy={} draws={} elapsed={:.2?}",
                        samples.len(),
                        rayon::current_num_threads(),
                        days_per_year,
                        draws,
                        elapsed
                    );
                    for s in samples.iter().take(5) {
                        println!(
                            "  [{}] seed={} digest=0x{:016x} berry_days={} nut_days={}",
                            s.index, s.seed, s.digest, s.berry_days, s.nut_days
                        );
                    }
                    if samples.len() > 5 {
                        println!("  ... ({} total seeds)", samples.len());
                    }
                    Ok(())
                }
                Err(err) => Err(err),
            }
        }
    };

    if let Err(err) = result {
        eprintln!("Error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_output_is_identical_across_thread_counts() {
        let pool_one = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .expect("single-thread pool");
        let pool_four = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .expect("four-thread pool");

        let seq = pool_one
            .install(|| execute_sweep(20_260_813, 12, 90, 2_000))
            .expect("sequential sweep");
        let par = pool_four
            .install(|| execute_sweep(20_260_813, 12, 90, 2_000))
            .expect("parallel sweep");

        assert_eq!(seq, par);
    }
}
