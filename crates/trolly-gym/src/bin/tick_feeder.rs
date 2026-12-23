//! Ticker feeder and ClickHouse slice-tagging CLI (Job 1 of the split cron).
//!
//! Runs independently of libtorch/GPU so a frequent systemd timer can continuously
//! populate `trolly.ticks` and manage tagged replay slices in `trolly.replay_slices`
//! (e.g. `black-swan`, `flash-crash`, `benchmark`) while GPU training reads from
//! the ClickHouse replay buffer on its own schedule.
//!
//! ```bash
//! cargo run -p trolly-gym --bin tick_feeder -- probe
//! cargo run -p trolly-gym --bin tick_feeder -- feed --source binance-spot --symbols BTCUSDT --duration-secs 60
//! cargo run -p trolly-gym --bin tick_feeder -- seed-black-swan --symbol SYNTHUSDT
//! cargo run -p trolly-gym --bin tick_feeder -- tag --slice-id crash-2026-12-12 --symbol BTCUSDT --start-ts-ms 1700000000000 --end-ts-ms 1700003600000 --tags black-swan,benchmark --weight 4.0 --benchmark
//! cargo run -p trolly-gym --bin tick_feeder -- slices --tags black-swan
//! ```

use std::collections::BTreeMap;

use trolly_gym::feeder::{
    run_feed_once, seed_default_black_swan_slices, tag_live_held_out_benchmarks, tag_slice,
    FeedConfig, FeedSource,
};
use trolly_gym::replay::{DEFAULT_LIVE_BENCH_CALM, DEFAULT_LIVE_BENCH_VOLATILE};
use trolly_gym::ticks::{
    ensure_local_clickhouse, parse_tag_list, require_clickhouse_reachable, ReplaySlice,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_help();
        std::process::exit(0);
    };

    let result = match cmd {
        "-h" | "--help" | "help" => {
            print_help();
            Ok(())
        }
        "probe" => cmd_probe(),
        "feed" => cmd_feed(&args[1..]),
        "seed-black-swan" | "seed" => cmd_seed(&args[1..]),
        "tag" => cmd_tag(&args[1..]),
        "tag-live-benchmarks" | "tag-live-benches" => cmd_tag_live_benchmarks(&args[1..]),
        "slices" | "list-slices" => cmd_slices(&args[1..]),
        other => {
            eprintln!("unknown subcommand: {other}");
            print_help();
            std::process::exit(2);
        }
    };

    if let Err(err) = result {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn print_help() {
    eprintln!(
        "tick_feeder <subcommand> [options]\n\
         \n\
         Subcommands:\n\
         \n\
         probe\n\
           Check ClickHouse connectivity, ensure schema, and print tick + slice counts.\n\
         \n\
         feed [--source binance-spot-ws|binance-spot|binance-usdm|sim|black-swan]\n\
              [--symbols BTCUSDT,ETHUSDT,...] [--duration-secs 60] [--interval-ms 1000]\n\
              [--steps 128] [--tags t1,t2] [--weight 1.0] [--benchmark]\n\
              [--notes text] [--no-auto-black-swan] [--auto-live-benchmarks]\n\
              [--binance-base-url url]\n\
           Ingest ticks into trolly.ticks and register tagged/anomaly slices.\n\
         \n\
         seed-black-swan [--symbol SYNTHUSDT]\n\
           Idempotently seed baseline black-swan training + held-out benchmark slices.\n\
         \n\
         tag --slice-id <id> --symbol <SYM> [--session-id <sid>]\n\
             [--start-ts-ms <ms>] [--end-ts-ms <ms>] [--tags black-swan,benchmark]\n\
             [--weight 3.0] [--benchmark] [--notes text] [--allow-empty]\n\
           Tag an existing ClickHouse tick window or session in trolly.replay_slices.\n\
         \n\
         tag-live-benchmarks [--max-calm 1] [--max-volatile 1]\n\
           Promote representative live Binance windows to held-out\n\
           benchmark,live,calm / benchmark,live,volatile slices (idempotent).\n\
         \n\
         slices [--symbol <SYM>] [--tags t1,t2] [--benchmark-only]\n\
           List tagged slices currently registered in trolly.replay_slices.\n\
         \n\
         Env: TROLLY_CLICKHOUSE_URL TROLLY_FEED_SOURCE TROLLY_FEED_SYMBOLS\n\
              TROLLY_FEED_DURATION_SECS TROLLY_FEED_INTERVAL_MS TROLLY_FEED_SIM_STEPS\n\
              TROLLY_FEED_TAGS TROLLY_FEED_AUTO_TAG_BLACK_SWAN\n\
              TROLLY_BLACK_SWAN_RETURN_BPS TROLLY_BLACK_SWAN_SPREAD_BPS\n\
              TROLLY_BINANCE_REST_URL TROLLY_BINANCE_WS_URL\n\
              TROLLY_AUTO_LIVE_BENCHMARKS TROLLY_LIVE_BENCH_CALM TROLLY_LIVE_BENCH_VOLATILE"
    );
}

fn cmd_probe() -> Result<(), String> {
    let ch = require_clickhouse_reachable()?;
    ch.ensure_schema()?;
    let total_ticks = ch.count_ticks(None)?;
    let by_symbol = ch.count_ticks_by_symbol().unwrap_or_default();
    let slices = ch.list_slices(None, &[], false)?;
    let mut by_tag: BTreeMap<String, usize> = BTreeMap::new();
    let mut benchmarks = 0usize;
    for s in &slices {
        if s.is_benchmark_slice() {
            benchmarks += 1;
        }
        for t in &s.tags {
            *by_tag.entry(t.clone()).or_insert(0) += 1;
        }
    }
    println!("clickhouse: {} ok", ch.url);
    println!(
        "ticks: total={total_ticks} symbols={} by_symbol={:?}",
        by_symbol.len(),
        by_symbol
    );
    println!(
        "slices: total={} benchmarks={} tags={:?}",
        slices.len(),
        benchmarks,
        by_tag
    );
    Ok(())
}

fn cmd_feed(args: &[String]) -> Result<(), String> {
    let mut cfg = FeedConfig::from_env();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--source" => {
                let raw = next_arg(args, &mut i, "--source")?;
                cfg.source = FeedSource::parse(&raw)
                    .ok_or_else(|| format!("unknown --source '{raw}' (expected binance-spot-ws|binance-spot|binance-usdm|sim|black-swan)"))?;
            }
            "--symbols" | "--symbol" => {
                let raw = next_arg(args, &mut i, "--symbols")?;
                cfg.symbols = raw
                    .split(',')
                    .map(|s| s.trim().to_ascii_uppercase())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "--duration-secs" => {
                cfg.duration_secs = next_arg(args, &mut i, "--duration-secs")?
                    .parse()
                    .map_err(|e| format!("invalid --duration-secs: {e}"))?;
            }
            "--interval-ms" => {
                cfg.interval_ms = next_arg(args, &mut i, "--interval-ms")?
                    .parse()
                    .map_err(|e| format!("invalid --interval-ms: {e}"))?;
            }
            "--steps" => {
                cfg.sim_steps = next_arg(args, &mut i, "--steps")?
                    .parse()
                    .map_err(|e| format!("invalid --steps: {e}"))?;
            }
            "--tags" => {
                cfg.tags = parse_tag_list(&next_arg(args, &mut i, "--tags")?);
            }
            "--weight" => {
                cfg.weight = next_arg(args, &mut i, "--weight")?
                    .parse()
                    .map_err(|e| format!("invalid --weight: {e}"))?;
            }
            "--benchmark" => cfg.is_benchmark = true,
            "--no-auto-black-swan" => cfg.auto_tag_black_swan = false,
            "--auto-live-benchmarks" => cfg.auto_live_benchmarks = true,
            "--binance-base-url" => {
                cfg.binance_base_url = Some(next_arg(args, &mut i, "--binance-base-url")?);
            }
            "--notes" => {
                cfg.notes = next_arg(args, &mut i, "--notes")?;
            }
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            other => return Err(format!("unknown feed option: {other}")),
        }
        i += 1;
    }

    let ch = ensure_local_clickhouse()?;
    let report = run_feed_once(&ch, &cfg)?;
    println!(
        "feed: source={} ticks_inserted={} symbols={} per_symbol={:?} slices_registered={:?} auto_black_swan={:?} live_benches={:?} poll_errors={}",
        report.source,
        report.ticks_inserted,
        report.per_symbol_counts.len(),
        report.per_symbol_counts,
        report.slices_registered,
        report.auto_tagged_black_swan,
        report.live_benchmarks_promoted,
        report.poll_errors
    );
    Ok(())
}

fn cmd_seed(args: &[String]) -> Result<(), String> {
    let mut symbol = String::from("SYNTHUSDT");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--symbol" => {
                symbol = next_arg(args, &mut i, "--symbol")?;
            }
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            other => return Err(format!("unknown seed-black-swan option: {other}")),
        }
        i += 1;
    }
    let ch = ensure_local_clickhouse()?;
    let report = seed_default_black_swan_slices(&ch, &symbol)?;
    println!(
        "seed: symbol={} ticks_inserted={} created={:?} existing={:?}",
        symbol.trim().to_ascii_uppercase(),
        report.ticks_inserted,
        report.slices_created,
        report.slices_existing
    );
    Ok(())
}

fn cmd_tag(args: &[String]) -> Result<(), String> {
    let mut slice_id = String::new();
    let mut symbol = String::new();
    let mut session_id = String::new();
    let mut start_ts_ms: i64 = 0;
    let mut end_ts_ms: i64 = 0;
    let mut tags: Vec<String> = Vec::new();
    let mut weight: f64 = 1.0;
    let mut is_benchmark = false;
    let mut notes = String::new();
    let mut allow_empty = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--slice-id" => slice_id = next_arg(args, &mut i, "--slice-id")?,
            "--symbol" => symbol = next_arg(args, &mut i, "--symbol")?,
            "--session-id" => session_id = next_arg(args, &mut i, "--session-id")?,
            "--start-ts-ms" => {
                start_ts_ms = next_arg(args, &mut i, "--start-ts-ms")?
                    .parse()
                    .map_err(|e| format!("invalid --start-ts-ms: {e}"))?;
            }
            "--end-ts-ms" => {
                end_ts_ms = next_arg(args, &mut i, "--end-ts-ms")?
                    .parse()
                    .map_err(|e| format!("invalid --end-ts-ms: {e}"))?;
            }
            "--tags" => tags = parse_tag_list(&next_arg(args, &mut i, "--tags")?),
            "--weight" => {
                weight = next_arg(args, &mut i, "--weight")?
                    .parse()
                    .map_err(|e| format!("invalid --weight: {e}"))?;
            }
            "--benchmark" => is_benchmark = true,
            "--notes" => notes = next_arg(args, &mut i, "--notes")?,
            "--allow-empty" => allow_empty = true,
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            other => return Err(format!("unknown tag option: {other}")),
        }
        i += 1;
    }

    let slice = ReplaySlice::new(slice_id, symbol)
        .with_session(session_id)
        .with_window(start_ts_ms, end_ts_ms)
        .with_tags(tags)
        .with_weight(weight)
        .with_benchmark(is_benchmark)
        .with_notes(notes);

    let ch = ensure_local_clickhouse()?;
    let matched = tag_slice(&ch, &slice, allow_empty)?;
    println!(
        "tagged: slice_id={} symbol={} tags={:?} weight={:.2} benchmark={} matched_ticks={}",
        slice.slice_id,
        slice.symbol,
        slice.tags,
        slice.weight,
        slice.is_benchmark_slice(),
        matched
    );
    Ok(())
}

fn cmd_tag_live_benchmarks(args: &[String]) -> Result<(), String> {
    let mut max_calm = DEFAULT_LIVE_BENCH_CALM;
    let mut max_volatile = DEFAULT_LIVE_BENCH_VOLATILE;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--max-calm" => {
                max_calm = next_arg(args, &mut i, "--max-calm")?
                    .parse()
                    .map_err(|e| format!("invalid --max-calm: {e}"))?;
            }
            "--max-volatile" => {
                max_volatile = next_arg(args, &mut i, "--max-volatile")?
                    .parse()
                    .map_err(|e| format!("invalid --max-volatile: {e}"))?;
            }
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            other => return Err(format!("unknown tag-live-benchmarks option: {other}")),
        }
        i += 1;
    }
    let ch = ensure_local_clickhouse()?;
    let promoted = tag_live_held_out_benchmarks(&ch, max_calm, max_volatile)?;
    if promoted.is_empty() {
        println!("tag-live-benchmarks: no new live held-out benches (max_calm={max_calm} max_volatile={max_volatile})");
    } else {
        println!(
            "tag-live-benchmarks: promoted {} slice(s) max_calm={max_calm} max_volatile={max_volatile}: {:?}",
            promoted.len(),
            promoted
        );
    }
    Ok(())
}

fn cmd_slices(args: &[String]) -> Result<(), String> {
    let mut symbol: Option<String> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut benchmark_only = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--symbol" => symbol = Some(next_arg(args, &mut i, "--symbol")?),
            "--tags" => tags = parse_tag_list(&next_arg(args, &mut i, "--tags")?),
            "--benchmark-only" => benchmark_only = true,
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            other => return Err(format!("unknown slices option: {other}")),
        }
        i += 1;
    }

    let ch = require_clickhouse_reachable()?;
    ch.ensure_schema()?;
    let slices = ch.list_slices(symbol.as_deref(), &tags, benchmark_only)?;
    if slices.is_empty() {
        println!("no tagged slices matched");
        return Ok(());
    }
    println!(
        "slice_id\tsymbol\tbenchmark\tweight\ttags\tsession_id\tstart_ts_ms\tend_ts_ms\tnotes"
    );
    for s in slices {
        println!(
            "{}\t{}\t{}\t{:.2}\t{}\t{}\t{}\t{}\t{}",
            s.slice_id,
            s.symbol,
            s.is_benchmark_slice(),
            s.weight,
            s.tags.join(","),
            s.session_id,
            s.start_ts_ms,
            s.end_ts_ms,
            s.notes
        );
    }
    Ok(())
}

fn next_arg(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("{flag} requires a value"))
}
