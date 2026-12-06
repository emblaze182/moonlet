//! How long can the collector stall the host? A script keeps a large heap
//! alive; the host then calls a small function that allocates, many times,
//! and times each call. The slowest call bounds the longest step of the
//! collector. One full collection of the same heap is timed for scale.
//!
//! Run with `cargo run --release --example gc_pause [live objects]`.

use moonlet::{Function, Lua};
use std::time::{Duration, Instant};

fn main() -> moonlet::Result<()> {
    let live: u64 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(1_000_000);
    let lua = Lua::new();
    lua.load("local n = ... live = {} for i = 1, n do live[i] = {i, tostring(i)} end")
        .call::<()>(live)?;
    let f: Function = lua
        .load("return function() local t = {} for i = 1, 20 do t[i] = {i} end return #t end")
        .eval()?;
    let calls = 300_000;
    let mut times: Vec<Duration> = Vec::with_capacity(calls);
    let mut all = Duration::ZERO;
    // Twice: the first pass also grows the arenas to their working size.
    for pass in 0..2 {
        times.clear();
        let started = Instant::now();
        for _ in 0..calls {
            let start = Instant::now();
            let n: i64 = f.call(())?;
            times.push(start.elapsed());
            assert_eq!(n, 20);
        }
        all = started.elapsed();
        let mut slow: Vec<(Duration, usize)> = times.iter().copied().zip(0..).collect();
        slow.sort();
        let top: Vec<String> = slow
            .iter()
            .rev()
            .take(4)
            .map(|(d, i)| format!("#{i} {d:.2?}"))
            .collect();
        println!("pass {pass}: slowest calls {}", top.join(", "));
    }
    times.sort();
    let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
    let start = Instant::now();
    lua.gc_collect()?;
    let full = start.elapsed();
    println!("live objects:        {}", live * 3);
    println!(
        "heap:                {:.1} MB",
        lua.used_memory() as f64 / 1e6
    );
    println!("calls:               {calls} in {all:.2?}");
    println!("median call:         {:.2?}", at(0.5));
    println!("99.9th percentile:   {:.2?}", at(0.999));
    println!("slowest call:        {:.2?}", at(1.0));
    println!("one full collection: {full:.2?}");
    Ok(())
}
