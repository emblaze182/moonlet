//! What a host pays to take strings from a script (`Table::get` into a
//! `String`) and to hand them back (`Table::raw_set` of a `String`), for
//! strings of several lengths. No harness: counted under cachegrind, run
//! as `host_strings [read|write] [length] [times]`; without arguments,
//! every case. `times` 0 gives the setup alone, to subtract. The checksum
//! it prints keeps the work from being optimized away.

use moonlet::{Lua, String, Table};

const LENGTHS: [usize; 4] = [5, 30, 1_000, 100_000];
const TIMES: usize = 100_000;

fn main() -> moonlet::Result<()> {
    let args: Vec<std::string::String> = std::env::args().skip(1).collect();
    let modes: Vec<&str> = match args.first().map(std::string::String::as_str) {
        Some(m @ ("read" | "write")) => vec![m],
        _ => vec!["read", "write"],
    };
    let numbers: Vec<usize> = args.iter().filter_map(|a| a.parse().ok()).collect();
    let lengths = numbers.first().map_or(LENGTHS.to_vec(), |&n| vec![n]);
    let times = numbers.get(1).copied().unwrap_or(TIMES);
    let lua = Lua::new();
    let mut sum = 0u64;
    for mode in modes {
        for &n in &lengths {
            let t: Table = lua
                .load(format!("return {{ string.rep('x', {n}) }}"))
                .eval()?;
            let s: String = t.get(1)?;
            for i in 0..times {
                let got = if mode == "read" {
                    t.get::<String>(1)?
                } else {
                    t.raw_set(2, &s)?;
                    s.clone()
                };
                let bytes = got.as_bytes();
                sum = sum.wrapping_add(bytes.len() as u64 + u64::from(bytes[i % bytes.len()]));
            }
        }
    }
    println!("{sum}");
    Ok(())
}
