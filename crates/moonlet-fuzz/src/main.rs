//! A fuzzer for moonlet, in safe Rust with no dependencies: no C code
//! and no `unsafe` entry points. It is guided by the engine's own coverage
//! (`coverage` feature).
//!
//! Targets:
//! - `parse`: the input as source, compiled only.
//! - `run`: the input as source, run with a memory and a step limit.
//! - `api`: the input as host API calls in any order, on two states.
//! - `json`: the input as a JSON text, decoded by moonlet-json and encoded
//!   again, and as steps that build a value to encode, with a memory and a
//!   step limit; a text written must decode.
//!
//! Inputs come from seed files, from mutating the corpus, and from a
//! grammar of Lua programs. An input that reaches coverage no earlier one
//! did joins the corpus. The only acceptable outcomes are a result or a Lua
//! error: a panic, a run past the watchdog, or memory past the limit is a
//! finding, written to the output folder (and the input being run is always
//! in `current`, in case the process itself dies).
//!
//! `gendiff <count>` writes generated deterministic programs instead, for
//! `scripts/gendiff.sh` to compare with lua5.4.
//!
//! Usage: moonlet-fuzz <parse|run|api|json|pause|gendiff> [--seconds N] [--seed N]
//! (or `replay FILES`, `replay-pause FILES`)
//!        [--seeds DIR]... [--out DIR] [--count N]

#![forbid(unsafe_code)]

mod api_target;
mod grammar;
mod json_target;
mod mutate;
mod rng;

use moonlet::{Lua, LuaOptions, StdLib, Value, Variadic};
use rng::Rng;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const MAX_INPUT: usize = 64 << 10;
/// The memory limit of `run`.
const LIMIT: usize = 32 << 20;
/// A run slower than this is reported; one that does not end in
/// `WATCHDOG` is a hang.
const SLOW: Duration = Duration::from_secs(3);
const WATCHDOG: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Parse,
    Run,
    Api,
    Json,
    /// A deterministic program run straight and as a pausable call cut
    /// into slices of a few steps: the output must be the same.
    Pause,
}

struct Outcome {
    panic: Option<String>,
    over_memory: Option<usize>,
    new_coverage: bool,
    elapsed: Duration,
}

static PANIC: Mutex<Option<String>> = Mutex::new(None);

thread_local! {
    /// How the last `run_source` ended, for `replay`.
    static LAST_ENDING: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

struct Options {
    target: String,
    seconds: u64,
    seed: u64,
    seeds: Vec<PathBuf>,
    out: PathBuf,
    count: usize,
}

fn options() -> Options {
    let mut args = std::env::args().skip(1);
    let mut o = Options {
        target: args.next().unwrap_or_default(),
        seconds: 60,
        seed: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1),
        seeds: Vec::new(),
        out: PathBuf::from("/target/fuzz"),
        count: 100,
    };
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--seconds" => o.seconds = v.parse().unwrap_or(60),
            "--seed" => o.seed = v.parse().unwrap_or(1),
            "--seeds" => o.seeds.push(PathBuf::from(v)),
            "--out" => o.out = PathBuf::from(v),
            "--count" => o.count = v.parse().unwrap_or(100),
            _ => {
                eprintln!("unknown option {a}");
                std::process::exit(1);
            }
        }
    }
    o
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("replay") {
        return replay();
    }
    // The pause target's check again, for its findings: where running in
    // slices changed the output.
    if std::env::args().nth(1).as_deref() == Some("replay-pause") {
        for path in std::env::args().skip(2) {
            match std::fs::read(&path) {
                Ok(input) => match pause_differs(&input) {
                    None => println!("{path}: same output in slices"),
                    Some(diff) => println!("{path}: {diff}"),
                },
                Err(e) => println!("{path}: {e}"),
            }
        }
        return;
    }
    let o = options();
    let target = match o.target.as_str() {
        "parse" => Target::Parse,
        "run" => Target::Run,
        "api" => Target::Api,
        "json" => Target::Json,
        "pause" => Target::Pause,
        "gendiff" => return gendiff(&o),
        _ => {
            eprintln!(
                "usage: moonlet-fuzz <parse|run|api|json|pause|gendiff> [--seconds N] [--seed N] [--seeds DIR]... [--out DIR] [--count N]"
            );
            std::process::exit(1);
        }
    };
    let out = o.out.join(&o.target);
    let findings = out.join("findings");
    if let Err(e) = std::fs::create_dir_all(&findings) {
        eprintln!("cannot make {}: {e}", findings.display());
        std::process::exit(1);
    }
    std::panic::set_hook(Box::new(|info| {
        if let Ok(mut p) = PANIC.lock() {
            *p = Some(info.to_string());
        }
    }));
    let mut rng = Rng::new(o.seed);
    println!(
        "moonlet-fuzz {} seed {} for {} s",
        o.target, o.seed, o.seconds
    );

    // The corpus of earlier runs comes back too: fuzzing accumulates.
    let kept = out.join("corpus");
    let _ = std::fs::create_dir_all(&kept);
    let mut seed_dirs = o.seeds.clone();
    seed_dirs.push(kept.clone());
    // The pause target compares two runs: only its own deterministic
    // programs will do (seed files print random seeds, run long...).
    let mut corpus = if target == Target::Pause {
        Vec::new()
    } else {
        load_seeds(&seed_dirs, target)
    };
    println!(
        "{} seed inputs (with the corpus kept in {})",
        corpus.len(),
        kept.display()
    );

    // The worker runs the inputs; this thread watches the clock.
    let (to_worker, inputs) = mpsc::channel::<Vec<u8>>();
    let (to_main, outcomes) = mpsc::channel::<Outcome>();
    let current = out.join("current");
    let worker = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || {
            let mut seen = vec![0u8; 1 << 16];
            for input in inputs {
                let _ = std::fs::write(&current, &input);
                if to_main.send(run_one(target, &input, &mut seen)).is_err() {
                    break;
                }
            }
        });
    if worker.is_err() {
        eprintln!("cannot start the worker thread");
        std::process::exit(1);
    }

    let start = Instant::now();
    let deadline = start + Duration::from_secs(o.seconds);
    let mut last_report = start;
    let (mut execs, mut found) = (0u64, 0u32);
    let mut seen_panics: Vec<String> = Vec::new();
    // The seeds run first, then new inputs.
    let mut queue: Vec<Vec<u8>> = corpus.clone();
    corpus.clear();
    while Instant::now() < deadline {
        let input = queue
            .pop()
            .unwrap_or_else(|| next_input(&mut rng, &corpus, target));
        if to_worker.send(input.clone()).is_err() {
            break;
        }
        let outcome = match outcomes.recv_timeout(WATCHDOG) {
            Ok(o) => o,
            Err(_) => {
                save(&findings, "hang", &input);
                eprintln!(
                    "HANG: no result in {} s; the input is in {}",
                    WATCHDOG.as_secs(),
                    findings.display()
                );
                std::process::exit(2);
            }
        };
        execs += 1;
        if let Some(msg) = &outcome.panic {
            // One report per place in the source.
            let place = msg.lines().next().unwrap_or("").to_string();
            if !seen_panics.contains(&place) {
                seen_panics.push(place);
                found += 1;
                let name = save(&findings, "panic", &input);
                eprintln!("PANIC ({name}): {msg}");
            }
        }
        if let Some(used) = outcome.over_memory {
            found += 1;
            let name = save(&findings, "memory", &input);
            eprintln!("MEMORY ({name}): {used} bytes, limit {LIMIT}");
        }
        if outcome.elapsed > SLOW {
            found += 1;
            let name = save(&findings, "slow", &input);
            eprintln!("SLOW ({name}): {:.1} s", outcome.elapsed.as_secs_f64());
        }
        if outcome.new_coverage && outcome.panic.is_none() {
            save(&kept, "input", &input);
            corpus.push(input);
        }
        if last_report.elapsed() > Duration::from_secs(10) {
            last_report = Instant::now();
            println!(
                "{:>5} s: {execs} runs ({:.0}/s), corpus {}, findings {found}, rss {} MB",
                start.elapsed().as_secs(),
                execs as f64 / start.elapsed().as_secs_f64(),
                corpus.len(),
                rss_mb()
            );
        }
    }
    println!(
        "done: {execs} runs, corpus {}, findings {found}",
        corpus.len()
    );
    if found > 0 {
        std::process::exit(3);
    }
}

fn next_input(rng: &mut Rng, corpus: &[Vec<u8>], target: Target) -> Vec<u8> {
    if target == Target::Pause {
        // Fresh deterministic programs; mutations would make them fail at
        // once, and the slices are what varies.
        return grammar::Gen::new(rng).deterministic(30).into_bytes();
    }
    let fresh = corpus.is_empty() || rng.one_in(4);
    let mut input = if fresh {
        match target {
            Target::Api => (0..64 + rng.below(512)).map(|_| rng.next() as u8).collect(),
            Target::Json => json_target::generate(rng),
            _ => {
                let statements = 5 + rng.below(30);
                grammar::Gen::new(rng).chaos(statements).into_bytes()
            }
        }
    } else {
        rng.pick(corpus).clone()
    };
    if !fresh || rng.one_in(2) {
        mutate::mutate(rng, &mut input, corpus, MAX_INPUT);
    }
    input
}

fn run_one(target: Target, input: &[u8], seen: &mut [u8]) -> Outcome {
    let _ = moonlet::take_coverage();
    if let Ok(mut p) = PANIC.lock() {
        *p = None;
    }
    let start = Instant::now();
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| match target {
        Target::Parse => {
            let lua = Lua::new_with(StdLib::NONE, LuaOptions::new()).unwrap_or_default();
            let _ = lua.load(input).set_name("=fuzz").into_function();
            None
        }
        Target::Run => run_source(input),
        Target::Api => {
            api_target::run(input);
            None
        }
        Target::Json => json_target::run(input, LIMIT),
        Target::Pause => {
            if let Some(diff) = pause_differs(input) {
                panic!("pausing changed the output: {diff}");
            }
            None
        }
    }));
    let elapsed = start.elapsed();
    let coverage = moonlet::take_coverage();
    let (panic, over_memory) = match result {
        Ok(over) => (None, over),
        Err(_) => {
            let msg = PANIC.lock().ok().and_then(|mut p| p.take());
            (Some(msg.unwrap_or_else(|| "a panic".into())), None)
        }
    };
    Outcome {
        panic,
        over_memory,
        new_coverage: merge(&coverage, seen),
        elapsed,
    }
}

/// Runs source with the limits; `Some(bytes)` if the state held more than
/// the limit allows.
fn run_source(input: &[u8]) -> Option<usize> {
    let lua = Lua::new_with(
        StdLib::ALL_SAFE | StdLib::DEBUG | StdLib::OS,
        LuaOptions::new(),
    )
    .ok()?;
    lua.set_memory_limit(LIMIT).ok()?;
    lua.set_step_limit(Some(2_000_000));
    lua.set_warning_function(|_| {});
    if let Ok(print) = lua.create_function(|_, _: Variadic<Value>| Ok(())) {
        let _ = lua.globals().set("print", print);
    }
    let result = lua.load(input).set_name("=fuzz").exec();
    let ending = match result {
        Ok(()) => "ended".to_string(),
        Err(moonlet::Error::StepLimit) => "step limit".to_string(),
        Err(moonlet::Error::MemoryError(_)) => "memory limit".to_string(),
        Err(e) => format!("error: {}", e.to_string().lines().next().unwrap_or("")),
    };
    LAST_ENDING.with(|e| e.replace(ending));
    let used = lua.used_memory();
    if used > LIMIT {
        return Some(used);
    }
    let _ = lua.gc_collect();
    (lua.used_memory() > LIMIT).then(|| lua.used_memory())
}

/// Runs `input` as a pausable call straight through, then in slices of 1
/// to 30 steps (chosen from the input, so a finding replays), each with
/// its output kept; the first difference, if any.
fn pause_differs(input: &[u8]) -> Option<String> {
    let run = |sliced: bool| -> String {
        let out = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let Ok(lua) = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::new()) else {
            return String::new();
        };
        let _ = lua.set_memory_limit(LIMIT);
        lua.set_step_limit(Some(2_000_000));
        let sink = out.clone();
        if let Ok(print) = lua.create_function(move |lua, args: moonlet::MultiValue| {
            let tostring: moonlet::Function = lua.globals().get("tostring")?;
            let mut line = Vec::new();
            for v in args.iter() {
                let s: moonlet::String = tostring.call(v.clone())?;
                line.push(s.to_string_lossy());
            }
            sink.borrow_mut().push_str(&line.join("\t"));
            sink.borrow_mut().push('\n');
            Ok(())
        }) {
            let _ = lua.globals().set("print", print);
        }
        let Ok(f) = lua.load(input).set_name("=gen").into_function() else {
            return "does not compile".into();
        };
        // Both runs are pausable calls, the straight one with no slice, so
        // the only difference is the slicing: a pausable call runs in a
        // coroutine, where `coroutine.isyieldable()` is true and a yield
        // goes to the host, unlike a plain call.
        let Ok(mut call) = f.start(()) else {
            return String::new();
        };
        let mut seed = input
            .iter()
            .fold(7u64, |h, &b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
        // The step limit holds per resume, so in slices the total is the
        // host's to bound: the same total as the straight run gets.
        let mut total = 0u64;
        loop {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let slice = sliced.then_some(1 + (seed >> 33) % 30);
            total += slice.unwrap_or(0);
            if total > 2_000_000 {
                out.borrow_mut().push_str("[error too many steps]\n");
                break;
            }
            match call.resume((), slice) {
                Ok(moonlet::Poll::Paused) => {}
                Ok(moonlet::Poll::Done(_)) => break,
                Ok(moonlet::Poll::Yielded(_)) => {
                    out.borrow_mut().push_str("[yielded]\n");
                    break;
                }
                Err(e) => {
                    out.borrow_mut().push_str(&format!("[error {e}]\n"));
                    break;
                }
            }
        }
        out.take()
    };
    let (a, b) = (run(false), run(true));
    output_difference(&a, &b)
}

#[test]
fn prefix_reports_first_missing_line() {
    assert!(
        output_difference("one\ntwo\n", "one\n")
            .unwrap()
            .starts_with("output line 2:")
    );
}

fn output_difference(a: &str, b: &str) -> Option<String> {
    if a == b {
        return None;
    }
    let line = a.lines().zip(b.lines()).take_while(|(x, y)| x == y).count();
    Some(format!(
        "output line {}: {:?} straight, {:?} paused",
        line + 1,
        a.lines().nth(line),
        b.lines().nth(line)
    ))
}

/// Buckets of hit counts: an edge hit a new number of times, by
/// order of magnitude, counts as new.
fn bucket(n: u8) -> u8 {
    match n {
        0 => 0,
        1 => 1,
        2 => 2,
        3 => 4,
        4..=7 => 8,
        8..=15 => 16,
        16..=31 => 32,
        32..=127 => 64,
        _ => 128,
    }
}

fn merge(coverage: &[u8], seen: &mut [u8]) -> bool {
    let mut new = false;
    for (c, s) in coverage.iter().zip(seen.iter_mut()) {
        let b = bucket(*c);
        if b & !*s != 0 {
            *s |= b;
            new = true;
        }
    }
    new
}

fn load_seeds(dirs: &[PathBuf], target: Target) -> Vec<Vec<u8>> {
    let mut seeds = Vec::new();
    for dir in dirs {
        // Lua seeds are no use to the API and JSON targets; their own
        // corpus is.
        if matches!(target, Target::Api | Target::Json) && !dir.ends_with("corpus") {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            eprintln!("no seeds in {}", dir.display());
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            if p.extension().is_some_and(|e| e == "lua")
                && let Ok(mut bytes) = std::fs::read(&p)
            {
                bytes.truncate(MAX_INPUT);
                seeds.push(bytes);
            }
        }
    }
    seeds
}

fn save(dir: &Path, kind: &str, input: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in input {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    let name = format!("{kind}-{h:016x}.lua");
    let _ = std::fs::write(dir.join(&name), input);
    name
}

/// The most memory the process has held (`VmHWM`), in MB: what a run
/// cost beyond what the engine counts shows here.
fn peak_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            let line = s.lines().find(|l| l.starts_with("VmHWM:"))?;
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .map_or(0, |kb| kb / 1024)
}

fn rss_mb() -> u64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| {
            s.split_whitespace()
                .nth(1)
                .and_then(|p| p.parse::<u64>().ok())
        })
        .map_or(0, |pages| (pages * 4096) >> 20)
}

/// `replay <file>...`: runs each file as the `run` target does, and says
/// how long it took. Fails if one panics or is slower than `SLOW`: the
/// inputs in `tests/fuzz` are what the fuzzer once found.
fn replay() {
    let mut bad = 0;
    for path in std::env::args().skip(2) {
        let Ok(input) = std::fs::read(&path) else {
            eprintln!("cannot read {path}");
            continue;
        };
        let start = Instant::now();
        let over = std::panic::catch_unwind(AssertUnwindSafe(|| run_source(&input)));
        let what = match over {
            Ok(None) => "ok".to_string(),
            Ok(Some(used)) => format!("over the memory limit: {used} bytes"),
            Err(_) => "PANIC".to_string(),
        };
        let ending = LAST_ENDING.with(|e| e.take());
        let elapsed = start.elapsed();
        if what != "ok" || elapsed > SLOW {
            bad += 1;
        }
        println!(
            "{path}: {what}, {:.3} s, {ending}, peak {} MB",
            elapsed.as_secs_f64(),
            peak_mb()
        );
    }
    if bad > 0 {
        std::process::exit(1);
    }
}

/// Writes `count` deterministic programs, `gen-<seed>-<i>.lua`.
fn gendiff(o: &Options) {
    let dir = o.out.join("gendiff");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("cannot make {}: {e}", dir.display());
        std::process::exit(1);
    }
    let mut rng = Rng::new(o.seed);
    for i in 0..o.count {
        let program = grammar::Gen::new(&mut rng).deterministic(40);
        let path = dir.join(format!("gen-{}-{i}.lua", o.seed));
        if let Err(e) = std::fs::write(&path, program) {
            eprintln!("cannot write {}: {e}", path.display());
            std::process::exit(1);
        }
    }
    println!("{} programs in {}", o.count, dir.display());
}
