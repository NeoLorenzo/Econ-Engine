use clap::{ArgAction, Parser, Subcommand};
use rayon::prelude::*;
use std::time::{Duration, Instant};
use valley_core::config::ValleyConfig;
use valley_core::engine::{
    DeathCause, ValleyDigest, ValleyState, ValleyWorkspace, advance_valley_with_cache,
    clone_valley, create_valley, valley_digest,
};
use valley_core::growth::{age_milli, age_years};
use valley_core::invariants::{check_interval_invariants, check_valley_invariants};
use valley_core::rng::{mix_seed, normalize_seed};
use valley_core::stores::store_kcal;
use valley_core::units::{Cm, MINUTES_PER_DAY, Minute};

#[derive(Parser)]
#[command(name = "valley-cli", about = "Native CLI for Econ-Engine (Life 19)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a real Life 19 simulation day-by-day and print a summary.
    Run {
        #[arg(long, default_value_t = 20_260_813)]
        seed: u32,
        #[arg(long, default_value_t = 90)]
        days_per_year: i32,
        /// World edge length in kilometres (ignored when --world-size-m is set).
        #[arg(long, default_value_t = 4)]
        world_km: u32,
        /// World edge length in metres (overrides --world-km).
        #[arg(long)]
        world_size_m: Option<u32>,
        #[arg(long, default_value_t = 40)]
        founders: i32,
        #[arg(
            long,
            default_value_t = true,
            num_args = 0..=1,
            default_missing_value = "true",
            action = ArgAction::Set
        )]
        scattered: bool,
        #[arg(long, default_value_t = 90)]
        days: u32,
        /// Run full conservation and interval invariant checks after each day.
        #[arg(
            long,
            default_value_t = false,
            num_args = 0..=1,
            default_missing_value = "true",
            action = ArgAction::Set
        )]
        check_invariants: bool,
        /// Emit summary as a JSON object.
        #[arg(long)]
        json: bool,
    },
    /// Benchmark canonical Life 19 init and simulation throughput separately.
    Bench {
        #[arg(long, default_value_t = 20_260_813)]
        seed: u32,
        #[arg(long, default_value_t = 90)]
        days_per_year: i32,
        #[arg(long, default_value_t = 4)]
        world_km: u32,
        #[arg(long)]
        world_size_m: Option<u32>,
        #[arg(long, default_value_t = 40)]
        founders: i32,
        #[arg(
            long,
            default_value_t = true,
            num_args = 0..=1,
            default_missing_value = "true",
            action = ArgAction::Set
        )]
        scattered: bool,
        #[arg(long, default_value_t = 90)]
        days: u32,
    },
    /// Run multiple Life 19 simulations in parallel across CPU cores via rayon.
    Sweep {
        #[arg(long, default_value_t = 20_260_813)]
        base_seed: u32,
        #[arg(long, default_value_t = 8)]
        seeds: usize,
        #[arg(long, default_value_t = 30)]
        days: u32,
        #[arg(long, default_value_t = 90)]
        days_per_year: i32,
        #[arg(long, default_value_t = 40)]
        founders: i32,
        #[arg(
            long,
            default_value_t = true,
            num_args = 0..=1,
            default_missing_value = "true",
            action = ArgAction::Set
        )]
        scattered: bool,
        #[arg(long, default_value_t = 4)]
        world_km: u32,
        #[arg(long)]
        world_size_m: Option<u32>,
        #[arg(long)]
        threads: Option<usize>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SimParams {
    seed: u32,
    days_per_year: i32,
    world_size_m: u32,
    founders: i32,
    scattered: bool,
    days: u32,
    check_invariants: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct DeathBreakdown {
    total: usize,
    starvation: usize,
    dehydration: usize,
    both: usize,
    illness: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RunSummary {
    seed: u32,
    days_per_year: i32,
    world_size_m: u32,
    founders: i32,
    scattered: bool,
    days: u32,
    init_elapsed: Duration,
    sim_elapsed: Duration,
    total_elapsed: Duration,
    alive: usize,
    under_15: usize,
    births: i64,
    deaths: DeathBreakdown,
    groups: usize,
    huts_whole: usize,
    huts_active: usize,
    stored_kcal: i64,
    axes_made: usize,
    wake_ups: i64,
    digest: ValleyDigest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SweepSample {
    seed: u32,
    alive: usize,
    births: i64,
    deaths: usize,
    stored_kcal: i64,
    groups: usize,
    digest: ValleyDigest,
    sim_elapsed: Duration,
}

fn resolve_world_size_m(world_km: u32, world_size_m: Option<u32>) -> Result<u32, String> {
    let size_m = match world_size_m {
        Some(m) => m,
        None => world_km
            .checked_mul(1_000)
            .ok_or_else(|| "world_km overflows metres".to_string())?,
    };
    if size_m == 0 {
        return Err("world size must be positive".to_string());
    }
    Ok(size_m)
}

fn build_config(params: SimParams) -> Result<ValleyConfig, String> {
    let valley_cm_i32 = i32::try_from(params.world_size_m.saturating_mul(100)).map_err(|_| {
        format!(
            "world size {} m overflows centimetre coordinate space",
            params.world_size_m
        )
    })?;
    let mut cfg = ValleyConfig {
        seed: params.seed,
        days_per_year: params.days_per_year,
        founders: params.founders,
        scattered: params.scattered,
        valley_size_cm: Cm(valley_cm_i32),
        ..ValleyConfig::default()
    };
    if cfg.start_area_cm > cfg.valley_size_cm {
        cfg.start_area_cm = cfg.valley_size_cm;
    }
    cfg.validate().map_err(|e| e.join("; "))?;
    Ok(cfg)
}

fn summarize_state(
    params: SimParams,
    state: &ValleyState,
    init_elapsed: Duration,
    sim_elapsed: Duration,
    total_elapsed: Duration,
) -> RunSummary {
    let mut alive = 0usize;
    let mut under_15 = 0usize;
    let mut stored_kcal = 0i64;
    let mut deaths = DeathBreakdown::default();

    for p in &state.foragers {
        if p.alive {
            alive += 1;
            let years = age_years(age_milli(&state.config, p.birth_minute, state.minute));
            if years < 15 {
                under_15 += 1;
            }
            stored_kcal += store_kcal(&p.store);
        } else {
            deaths.total += 1;
            if p.death_causes
                .contains(&DeathCause::StarvationAndDehydration)
            {
                deaths.both += 1;
            } else if p.death_causes.contains(&DeathCause::Illness) {
                deaths.illness += 1;
            } else if p.death_causes.contains(&DeathCause::Starvation) {
                deaths.starvation += 1;
            } else if p.death_causes.contains(&DeathCause::Dehydration) {
                deaths.dehydration += 1;
            }
        }
    }

    let births = state.days.iter().map(|d| d.births).sum::<i64>() + state.today.births;
    let groups = state
        .groups
        .iter()
        .filter(|g| g.dissolved_minute.is_none())
        .count();
    let huts_active = state
        .huts
        .iter()
        .filter(|h| h.abandoned_minute.is_none())
        .count();
    let huts_whole = state
        .huts
        .iter()
        .filter(|h| h.abandoned_minute.is_none() && h.logs >= state.config.hut_logs)
        .count();
    let digest = valley_digest(state);

    RunSummary {
        seed: params.seed,
        days_per_year: params.days_per_year,
        world_size_m: params.world_size_m,
        founders: params.founders,
        scattered: params.scattered,
        days: params.days,
        init_elapsed,
        sim_elapsed,
        total_elapsed,
        alive,
        under_15,
        births,
        deaths,
        groups,
        huts_whole,
        huts_active,
        stored_kcal,
        axes_made: state.totals.axes_made,
        wake_ups: state.totals.wake_ups,
        digest,
    }
}

fn execute_simulation(params: SimParams) -> Result<RunSummary, String> {
    let cfg = build_config(params)?;
    execute_simulation_with_config(params, cfg)
}

fn execute_simulation_with_config(
    params: SimParams,
    cfg: ValleyConfig,
) -> Result<RunSummary, String> {
    let total_start = Instant::now();
    cfg.validate().map_err(|e| e.join("; "))?;

    let init_start = Instant::now();
    let mut state = create_valley(cfg).map_err(|e| format!("create_valley failed: {e}"))?;
    state.record_events = params.check_invariants;
    let init_elapsed = init_start.elapsed();

    if params.check_invariants {
        check_valley_invariants(&state)
            .map_err(|errs| format!("initial invariant error: {}", errs[0].message))?;
    }

    let sim_start = Instant::now();
    let mut workspace = ValleyWorkspace::for_valley(&state);
    if params.check_invariants {
        for day in 1..=u64::from(params.days) {
            let target = Minute((day as i64) * MINUTES_PER_DAY);
            let before = clone_valley(&state);
            advance_valley_with_cache(&mut state, target, &mut workspace);
            check_interval_invariants(&before, &state)
                .map_err(|errs| format!("day {day} invariant error: {}", errs[0].message))?;
        }
    } else if params.days > 0 {
        advance_valley_with_cache(
            &mut state,
            Minute(i64::from(params.days) * MINUTES_PER_DAY),
            &mut workspace,
        );
    }
    let sim_elapsed = sim_start.elapsed();
    let total_elapsed = total_start.elapsed();

    Ok(summarize_state(
        params,
        &state,
        init_elapsed,
        sim_elapsed,
        total_elapsed,
    ))
}

fn rate_metrics(summary: &RunSummary) -> (f64, f64, f64, f64) {
    let sim_secs = summary.sim_elapsed.as_secs_f64();
    let days_f = f64::from(summary.days);
    let ms_per_day = if summary.days > 0 {
        (sim_secs * 1_000.0) / days_f
    } else {
        0.0
    };
    let days_per_sec = if sim_secs > 0.0 {
        days_f / sim_secs
    } else {
        0.0
    };
    let years_per_sec = if summary.days_per_year > 0 {
        days_per_sec / f64::from(summary.days_per_year)
    } else {
        0.0
    };
    let wake_ups_per_sec = if sim_secs > 0.0 {
        (summary.wake_ups as f64) / sim_secs
    } else {
        0.0
    };
    (ms_per_day, days_per_sec, years_per_sec, wake_ups_per_sec)
}

fn format_run_json(summary: &RunSummary) -> String {
    let (ms_per_day, days_per_sec, years_per_sec, wake_ups_per_sec) = rate_metrics(summary);
    format!(
        concat!(
            "{{",
            "\"seed\":{},\"days_per_year\":{},\"world_size_m\":{},\"founders\":{},",
            "\"scattered\":{},\"days\":{},",
            "\"init_ms\":{:.3},\"sim_ms\":{:.3},\"wall_ms\":{:.3},",
            "\"ms_per_day\":{:.3},\"days_per_sec\":{:.3},\"years_per_sec\":{:.4},",
            "\"wake_ups\":{},\"wake_ups_per_sec\":{:.1},",
            "\"alive\":{},\"under_15\":{},\"births\":{},",
            "\"deaths\":{{\"total\":{},\"starvation\":{},\"dehydration\":{},\"both\":{},\"illness\":{}}},",
            "\"groups\":{},\"huts_whole\":{},\"huts_active\":{},",
            "\"stored_kcal\":{},\"axes_made\":{},",
            "\"digest\":{{\"days\":\"0x{:016x}\",\"totals\":\"0x{:016x}\",\"combined\":\"0x{:016x}\"}}",
            "}}"
        ),
        summary.seed,
        summary.days_per_year,
        summary.world_size_m,
        summary.founders,
        summary.scattered,
        summary.days,
        summary.init_elapsed.as_secs_f64() * 1_000.0,
        summary.sim_elapsed.as_secs_f64() * 1_000.0,
        summary.total_elapsed.as_secs_f64() * 1_000.0,
        ms_per_day,
        days_per_sec,
        years_per_sec,
        summary.wake_ups,
        wake_ups_per_sec,
        summary.alive,
        summary.under_15,
        summary.births,
        summary.deaths.total,
        summary.deaths.starvation,
        summary.deaths.dehydration,
        summary.deaths.both,
        summary.deaths.illness,
        summary.groups,
        summary.huts_whole,
        summary.huts_active,
        summary.stored_kcal,
        summary.axes_made,
        summary.digest.days,
        summary.digest.totals,
        summary.digest.combined,
    )
}

fn print_run_human(summary: &RunSummary) {
    let (ms_per_day, _days_per_sec, years_per_sec, _wake_ups_per_sec) = rate_metrics(summary);
    println!(
        "valley-cli run: seed={} dpy={} world={}m founders={} scattered={} days={}",
        summary.seed,
        summary.days_per_year,
        summary.world_size_m,
        summary.founders,
        summary.scattered,
        summary.days,
    );
    println!(
        "  timing:   wall={:.2?} (init={:.2?}, sim={:.2?}) | {ms_per_day:.2} ms/day | {years_per_sec:.3} years/s",
        summary.total_elapsed, summary.init_elapsed, summary.sim_elapsed,
    );
    println!(
        "  people:   alive={} (under_15={}) | births={} | deaths={} (starvation={}, dehydration={}, both={}, illness={})",
        summary.alive,
        summary.under_15,
        summary.births,
        summary.deaths.total,
        summary.deaths.starvation,
        summary.deaths.dehydration,
        summary.deaths.both,
        summary.deaths.illness,
    );
    println!(
        "  society:  groups={} | huts_whole={} (active={}) | stored_kcal={} | axes_made={}",
        summary.groups,
        summary.huts_whole,
        summary.huts_active,
        summary.stored_kcal,
        summary.axes_made,
    );
    println!(
        "  engine:   wake_ups={} | digest=0x{:016x} (days=0x{:016x}, totals=0x{:016x})",
        summary.wake_ups, summary.digest.combined, summary.digest.days, summary.digest.totals,
    );
}

fn print_bench(summary: &RunSummary) {
    let (ms_per_day, days_per_sec, years_per_sec, wake_ups_per_sec) = rate_metrics(summary);
    println!(
        "valley-cli bench: seed={} dpy={} world={}m founders={} scattered={} days={}",
        summary.seed,
        summary.days_per_year,
        summary.world_size_m,
        summary.founders,
        summary.scattered,
        summary.days,
    );
    println!(
        "  init:     {:.2?} (terrain/hydrology/CDT mesh/places/founders)",
        summary.init_elapsed
    );
    println!(
        "  sim:      {:.2?} ({ms_per_day:.2} ms/day | {days_per_sec:.2} days/s | {years_per_sec:.3} years/s)",
        summary.sim_elapsed
    );
    println!(
        "  wakes:    {} ({wake_ups_per_sec:.0} wake-ups/s)",
        summary.wake_ups
    );
    println!(
        "  outcome:  alive={} | births={} | deaths={} | groups={} | stored_kcal={} | digest=0x{:016x}",
        summary.alive,
        summary.births,
        summary.deaths.total,
        summary.groups,
        summary.stored_kcal,
        summary.digest.combined,
    );
}

fn derive_sweep_seeds(base_seed: u32, count: usize) -> Vec<u32> {
    let mut seeds = Vec::with_capacity(count);
    let mut current = normalize_seed(base_seed);
    for idx in 0..count {
        if idx > 0 {
            current = normalize_seed(mix_seed(current));
        }
        seeds.push(current);
    }
    seeds
}

fn execute_sweep(
    base_seed: u32,
    seed_count: usize,
    base_params: SimParams,
) -> Result<Vec<SweepSample>, String> {
    execute_sweep_with_template(base_seed, seed_count, base_params, |seed| {
        build_config(SimParams {
            seed,
            ..base_params
        })
    })
}

fn execute_sweep_with_template<F>(
    base_seed: u32,
    seed_count: usize,
    base_params: SimParams,
    make_config: F,
) -> Result<Vec<SweepSample>, String>
where
    F: Fn(u32) -> Result<ValleyConfig, String> + Sync,
{
    let seeds = derive_sweep_seeds(base_seed, seed_count);
    let mut samples: Vec<SweepSample> = seeds
        .into_par_iter()
        .map(|seed| {
            let params = SimParams {
                seed,
                ..base_params
            };
            let cfg = make_config(seed)?;
            let summary = execute_simulation_with_config(params, cfg)?;
            Ok(SweepSample {
                seed,
                alive: summary.alive,
                births: summary.births,
                deaths: summary.deaths.total,
                stored_kcal: summary.stored_kcal,
                groups: summary.groups,
                digest: summary.digest,
                sim_elapsed: summary.sim_elapsed,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    samples.sort_by_key(|s| s.seed);
    Ok(samples)
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Run {
            seed,
            days_per_year,
            world_km,
            world_size_m,
            founders,
            scattered,
            days,
            check_invariants,
            json,
        } => resolve_world_size_m(world_km, world_size_m).and_then(|size_m| {
            let summary = execute_simulation(SimParams {
                seed,
                days_per_year,
                world_size_m: size_m,
                founders,
                scattered,
                days,
                check_invariants,
            })?;
            if json {
                println!("{}", format_run_json(&summary));
            } else {
                print_run_human(&summary);
            }
            Ok(())
        }),
        Command::Bench {
            seed,
            days_per_year,
            world_km,
            world_size_m,
            founders,
            scattered,
            days,
        } => resolve_world_size_m(world_km, world_size_m).and_then(|size_m| {
            let summary = execute_simulation(SimParams {
                seed,
                days_per_year,
                world_size_m: size_m,
                founders,
                scattered,
                days,
                check_invariants: false,
            })?;
            print_bench(&summary);
            Ok(())
        }),
        Command::Sweep {
            base_seed,
            seeds,
            days,
            days_per_year,
            founders,
            scattered,
            world_km,
            world_size_m,
            threads,
        } => resolve_world_size_m(world_km, world_size_m).and_then(|size_m| {
            if let Some(n) = threads {
                let _ = rayon::ThreadPoolBuilder::new()
                    .num_threads(n)
                    .build_global();
            }
            let base_params = SimParams {
                seed: base_seed,
                days_per_year,
                world_size_m: size_m,
                founders,
                scattered,
                days,
                check_invariants: false,
            };
            let wall_start = Instant::now();
            let samples = execute_sweep(base_seed, seeds, base_params)?;
            let wall_elapsed = wall_start.elapsed();
            let total_sim_days = (samples.len() as f64) * f64::from(days);
            let wall_secs = wall_elapsed.as_secs_f64();
            let days_per_sec = if wall_secs > 0.0 {
                total_sim_days / wall_secs
            } else {
                0.0
            };
            let years_per_sec = if days_per_year > 0 {
                days_per_sec / f64::from(days_per_year)
            } else {
                0.0
            };
            let sum_sim_ms: f64 = samples
                .iter()
                .map(|s| s.sim_elapsed.as_secs_f64() * 1_000.0)
                .sum();
            println!(
                "valley-cli sweep: seeds={} threads={} dpy={} world={}m founders={} days={} wall={:.2?} | throughput={days_per_sec:.2} sim-days/s ({years_per_sec:.3} sim-years/s) | total_sim={sum_sim_ms:.0}ms",
                samples.len(),
                rayon::current_num_threads(),
                days_per_year,
                size_m,
                founders,
                days,
                wall_elapsed,
            );
            for s in &samples {
                println!(
                    "  seed={:<10} alive={:<3} births={:<3} deaths={:<3} stores={:<7} groups={:<2} digest=0x{:016x}",
                    s.seed,
                    s.alive,
                    s.births,
                    s.deaths,
                    s.stored_kcal,
                    s.groups,
                    s.digest.combined,
                );
            }
            Ok(())
        }),
    };

    if let Err(err) = result {
        eprintln!("Error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn short_params(seed: u32) -> SimParams {
        SimParams {
            seed,
            days_per_year: 90,
            world_size_m: 800,
            founders: 8,
            scattered: true,
            days: 2,
            check_invariants: true,
        }
    }

    fn flat_config(seed: u32, days_per_year: i32) -> ValleyConfig {
        ValleyConfig {
            seed,
            days_per_year,
            ..ValleyConfig::flat_land()
        }
    }

    #[test]
    fn run_and_json_summary_work_on_short_simulation() {
        let params = short_params(20_260_813);
        let default_cfg = build_config(SimParams {
            world_size_m: 4_000,
            founders: 40,
            ..params
        })
        .expect("default 4km config validates");
        assert_eq!(default_cfg.valley_size_cm, Cm(400_000));

        let summary =
            execute_simulation_with_config(params, flat_config(params.seed, params.days_per_year))
                .expect("short run succeeds");
        assert_eq!(summary.days, 2);
        assert!(summary.alive > 0);
        assert!(summary.wake_ups > 0);

        let json = format_run_json(&summary);
        assert!(json.starts_with('{') && json.ends_with('}'));
        assert!(json.contains("\"seed\":20260813"));
        assert!(json.contains("\"alive\":"));
        assert!(json.contains("\"digest\":{\"days\":\"0x"));
        assert_eq!(resolve_world_size_m(4, None), Ok(4_000));
        assert_eq!(resolve_world_size_m(4, Some(800)), Ok(800));
        assert!(resolve_world_size_m(0, None).is_err());
    }

    #[test]
    fn bench_runs_without_invariant_checks_and_matches_digest() {
        let params = short_params(20_260_813);
        let checked =
            execute_simulation_with_config(params, flat_config(params.seed, params.days_per_year))
                .expect("checked run");
        let unchecked = execute_simulation_with_config(
            SimParams {
                check_invariants: false,
                ..params
            },
            flat_config(params.seed, params.days_per_year),
        )
        .expect("unchecked bench run");
        assert_eq!(checked.digest, unchecked.digest);
        let (ms_per_day, days_per_sec, _years_per_sec, wake_ups_per_sec) = rate_metrics(&unchecked);
        assert!(ms_per_day >= 0.0);
        assert!(days_per_sec >= 0.0);
        assert!(wake_ups_per_sec >= 0.0);
    }

    #[test]
    fn sweep_output_is_ascending_and_identical_across_thread_counts() {
        let pool_one = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .expect("single-thread pool");
        let pool_four = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .expect("four-thread pool");

        let base = SimParams {
            check_invariants: false,
            ..short_params(20_260_813)
        };
        let seq = pool_one
            .install(|| {
                execute_sweep_with_template(20_260_813, 4, base, |seed| {
                    Ok(flat_config(seed, base.days_per_year))
                })
            })
            .expect("sequential sweep");
        let par = pool_four
            .install(|| {
                execute_sweep_with_template(20_260_813, 4, base, |seed| {
                    Ok(flat_config(seed, base.days_per_year))
                })
            })
            .expect("parallel sweep");

        assert_eq!(seq.len(), 4);
        assert!(seq.windows(2).all(|w| w[0].seed <= w[1].seed));
        for (a, b) in seq.iter().zip(par.iter()) {
            assert_eq!(a.seed, b.seed);
            assert_eq!(a.alive, b.alive);
            assert_eq!(a.births, b.births);
            assert_eq!(a.deaths, b.deaths);
            assert_eq!(a.stored_kcal, b.stored_kcal);
            assert_eq!(a.groups, b.groups);
            assert_eq!(a.digest, b.digest);
        }
    }
}
