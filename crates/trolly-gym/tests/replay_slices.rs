//! End-to-end test of the split architecture:
//! Job 1 (ticker feeder + slice tagging) -> ClickHouse HTTP -> Job 2 (replay buffer + benchmarks).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use trolly_gym::feeder::{
    run_feed_once, seed_default_black_swan_slices, tag_slice, FeedConfig, FeedSource,
};
use trolly_gym::orchestrator::{load_replay_buffer_from_clickhouse, ReplayLoadConfig};
use trolly_gym::replay::parse_tag_weights;
use trolly_gym::sim::{run_tape_episode_with_targets, MicrostructureConfig};
use trolly_gym::ticks::{
    ClickHouseTicks, ReplaySlice, TickRow, DEFAULT_DATABASE, DEFAULT_TABLE, TAG_BENCHMARK,
    TAG_BLACK_SWAN,
};

#[derive(Default)]
struct MockClickHouseState {
    ticks: Vec<TickRow>,
    slices: Vec<ReplaySlice>,
}

fn spawn_mock_clickhouse() -> (String, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock clickhouse");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let state = Arc::new(Mutex::new(MockClickHouseState::default()));

    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let req = read_http_request(&mut stream);
                    let response_body = handle_mock_sql(&req, &state);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        response_body.len(),
                        response_body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    (format!("http://{addr}"), stop, handle)
}

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut content_len: Option<usize> = None;
    let mut header_end: Option<usize> = None;

    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if header_end.is_none() {
                    if let Some(pos) = find_subslice(&raw, b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&raw[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().ok();
                                }
                            }
                        }
                    }
                }
                if let Some(he) = header_end {
                    let expected = content_len.unwrap_or(0);
                    if raw.len() >= he + expected {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&raw).to_string()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn handle_mock_sql(req: &str, state: &Arc<Mutex<MockClickHouseState>>) -> String {
    let (head, body) = req.split_once("\r\n\r\n").unwrap_or((req, ""));
    let first_line = head.lines().next().unwrap_or("");
    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
    if path == "/ping" {
        return "Ok.\n".into();
    }
    let query = path
        .split_once("query=")
        .map(|(_, q)| percent_decode(q))
        .unwrap_or_default();

    let mut st = state.lock().unwrap();
    if query.starts_with("CREATE DATABASE") || query.starts_with("CREATE TABLE") {
        return String::new();
    }
    if query.starts_with("INSERT INTO trolly.ticks") {
        for line in body.lines().filter(|l| !l.trim().is_empty()) {
            let row: TickRow = serde_json::from_str(line).expect("valid tick row");
            st.ticks.push(row);
        }
        return String::new();
    }
    if query.starts_with("INSERT INTO trolly.replay_slices") {
        for line in body.lines().filter(|l| !l.trim().is_empty()) {
            let slice: ReplaySlice = serde_json::from_str(line).expect("valid slice row");
            st.slices.retain(|s| s.slice_id != slice.slice_id);
            st.slices.push(slice);
        }
        return String::new();
    }
    if query.starts_with("SELECT count() FROM trolly.ticks") {
        return format!("{}\n", st.ticks.len());
    }
    if query.starts_with("SELECT slice_id,") {
        let mut slices = st.slices.clone();
        if let Some(id) = extract_eq(&query, "slice_id = '") {
            slices.retain(|s| s.slice_id == id);
        }
        if let Some(sym) = extract_eq(&query, "symbol = '") {
            slices.retain(|s| s.symbol == sym);
        }
        let mut out = String::new();
        for s in slices {
            out.push_str(&serde_json::to_string(&s).unwrap());
            out.push('\n');
        }
        return out;
    }
    if query.starts_with("SELECT ts_ms,") {
        let mut rows = st.ticks.clone();
        if let Some(sym) = extract_eq(&query, "symbol = '") {
            rows.retain(|r| r.symbol == sym);
        }
        if let Some(sess) = extract_eq(&query, "session_id = '") {
            rows.retain(|r| r.session_id == sess);
        }
        if query.contains("ORDER BY ts_ms DESC") {
            rows.sort_by(|a, b| b.ts_ms.cmp(&a.ts_ms));
        } else {
            rows.sort_by_key(|r| r.ts_ms);
        }
        let mut out = String::new();
        for r in rows {
            out.push_str(&serde_json::to_string(&r).unwrap());
            out.push('\n');
        }
        return out;
    }
    String::new()
}

fn extract_eq<'a>(sql: &'a str, marker: &str) -> Option<&'a str> {
    let start = sql.find(marker)? + marker.len();
    let rest = &sql[start..];
    let end = rest.find('\'')?;
    Some(&rest[..end])
}

#[test]
fn split_feeder_and_tagged_replay_buffer_end_to_end() {
    let (url, stop, handle) = spawn_mock_clickhouse();
    let ch = ClickHouseTicks {
        url,
        database: DEFAULT_DATABASE.into(),
        table: DEFAULT_TABLE.into(),
    };

    // Job 1a: seed baseline black-swan training + evolve + frozen holdout benches (idempotent).
    let seed1 = seed_default_black_swan_slices(&ch, "SYNTHUSDT").expect("seed 1");
    assert_eq!(seed1.slices_created.len(), 11);
    assert!(seed1.ticks_inserted > 800);
    let seed2 = seed_default_black_swan_slices(&ch, "SYNTHUSDT").expect("seed 2");
    assert!(seed2.slices_created.is_empty());
    assert_eq!(seed2.slices_existing.len(), 11);

    let holdout_ids = [
        "bench-normal-baseline-holdout-SYNTHUSDT",
        "bench-black-swan-flash-crash-holdout-SYNTHUSDT",
        "bench-black-swan-liquidity-freeze-holdout-SYNTHUSDT",
        "bench-black-swan-melt-up-squeeze-holdout-SYNTHUSDT",
    ];
    let evolve_ids = [
        "bench-normal-baseline-SYNTHUSDT",
        "bench-black-swan-flash-crash-SYNTHUSDT",
        "bench-black-swan-liquidity-freeze-SYNTHUSDT",
        "bench-black-swan-melt-up-squeeze-SYNTHUSDT",
    ];
    for id in holdout_ids {
        assert!(
            seed1.slices_created.iter().any(|s| s == id),
            "missing frozen holdout slice {id}"
        );
        assert!(
            !evolve_ids.contains(&id),
            "holdout id {id} must be string-disjoint from evolve ids"
        );
    }

    // Job 1b: feed regular sim ticks (representing the recurring ticker feeder).
    let feed_cfg = FeedConfig {
        source: FeedSource::Sim,
        symbols: vec!["SYNTHUSDT".into()],
        sim_steps: 64,
        auto_tag_black_swan: false,
        ..Default::default()
    };
    let feed_report = run_feed_once(&ch, &feed_cfg).expect("feed sim");
    assert!(feed_report.ticks_inserted >= 64);

    // Tag a custom slice explicitly (e.g. operator tagging an event as black-swan + benchmark).
    let existing_ticks = ch.query_recent_ticks(Some("SYNTHUSDT"), 32).unwrap();
    let custom_sess = existing_ticks[0].session_id.clone();
    let custom_slice = ReplaySlice::new("custom-operator-bench", "SYNTHUSDT")
        .with_session(custom_sess)
        .with_tags([TAG_BENCHMARK, "operator-tagged"])
        .with_benchmark(true)
        .with_notes("pinned regression benchmark");
    let matched = tag_slice(&ch, &custom_slice, false).expect("tag custom slice");
    assert!(matched >= 2);

    // Job 2: load read-only replay buffer from ClickHouse.
    let mut load_cfg = ReplayLoadConfig::default();
    load_cfg.symbol = Some("SYNTHUSDT".into());
    load_cfg.policy.tag_weights = parse_tag_weights("black-swan:4.0");
    let prep = load_replay_buffer_from_clickhouse(&ch, &load_cfg).expect("load replay buffer");

    assert!(prep.clickhouse_ok);
    assert_eq!(prep.summary.benchmark_slices, 9); // 4 evolve + 4 holdout + 1 custom operator benchmark
    assert!(prep.summary.train_slices >= 3); // 3 black-swan train slices (+ any unclaimed recent)
    assert!(prep
        .summary
        .benchmark_ids
        .contains(&"custom-operator-bench".to_string()));
    assert!(
        prep.summary
            .tag_counts
            .get(TAG_BLACK_SWAN)
            .copied()
            .unwrap_or(0)
            >= 6
    );

    // Ensure held-out benchmarks are NEVER sampled during training rollouts.
    let mut rng = 12345u64;
    let mut sampled_black_swan = 0usize;
    for _ in 0..100 {
        let (slice, window) = prep.buffer.sample_train_window(65, &mut rng).unwrap();
        assert!(
            !slice.is_benchmark && !slice.has_tag(TAG_BENCHMARK),
            "held-out benchmark '{}' leaked into training sample",
            slice.slice_id
        );
        assert!(window.len() >= 2);
        if slice.has_tag(TAG_BLACK_SWAN) {
            sampled_black_swan += 1;
        }
    }
    assert!(
        sampled_black_swan > 50,
        "black-swan slices must be sampled prominently"
    );

    // Evaluate every benchmark slice deterministically with a simple policy vs Hold.
    let sim_cfg = MicrostructureConfig::default();
    for bench in prep.buffer.benchmark_slices() {
        let mut t1 = bench.tape.clone();
        t1.reset();
        let long_stats = run_tape_episode_with_targets(&sim_cfg, t1, |_, _| 0.5);
        let mut t2 = bench.tape.clone();
        t2.reset();
        let hold_stats = run_tape_episode_with_targets(&sim_cfg, t2, |_, _| 0.0);
        assert!(long_stats.total_reward.is_finite());
        assert!(hold_stats.total_reward.abs() < 1e-5);
        if bench.slice_id.contains("flash-crash") {
            assert!(
                long_stats.max_drawdown > 0.5,
                "flash-crash benchmark should penalize naive long exposure: {:?}",
                long_stats
            );
        }
    }

    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}
