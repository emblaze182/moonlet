//! Pausing must not change what a program does: every differential test
//! script runs as a pausable call twice, once straight through (no slice)
//! and once resumed in tiny slices of steps, and both print the same.
//! (Both are pausable calls because one runs in a coroutine, where
//! `coroutine.isyieldable()` is true and a yield goes to the host.)

use moonlet::{Lua, LuaOptions, MultiValue, Poll, StdLib};
use std::cell::RefCell;
use std::rc::Rc;

fn state(out: &Rc<RefCell<String>>) -> Lua {
    let lua = Lua::new_with(
        StdLib::ALL_SAFE | StdLib::DEBUG | StdLib::OS,
        LuaOptions::new(),
    )
    .unwrap();
    let sink = out.clone();
    let print = lua
        .create_function(move |lua, args: MultiValue| {
            let tostring: moonlet::Function = lua.globals().get("tostring")?;
            let mut line = Vec::new();
            for (i, v) in args.iter().enumerate() {
                if i > 0 {
                    line.push("\t".to_string());
                }
                let s: moonlet::String = tostring.call(v.clone())?;
                line.push(s.to_string_lossy());
            }
            sink.borrow_mut().push_str(&line.concat());
            sink.borrow_mut().push('\n');
            Ok(())
        })
        .unwrap();
    lua.globals().set("print", print).unwrap();
    // `io.write`, which the diff scripts use as the command-line runner
    // has it: without it a script would stop at its first use, and what
    // follows would never run in slices.
    let sink = out.clone();
    let write = lua
        .create_function(move |lua, args: MultiValue| {
            let tostring: moonlet::Function = lua.globals().get("tostring")?;
            for v in args.iter() {
                let s: moonlet::String = tostring.call(v.clone())?;
                sink.borrow_mut().push_str(&s.to_string_lossy());
            }
            Ok(())
        })
        .unwrap();
    let io = lua.create_table().unwrap();
    io.set("write", write).unwrap();
    lua.globals().set("io", io).unwrap();
    lua
}

/// Addresses differ from run to run: "table: 0x..." becomes "table: ?".
fn without_addresses(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("0x") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 2..];
        let n = tail.bytes().take_while(u8::is_ascii_hexdigit).count();
        out.push_str(if n >= 8 { "?" } else { &rest[i..i + 2 + n] });
        rest = &tail[n..];
    }
    out.push_str(rest);
    out
}

#[test]
fn pausing_changes_nothing() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/diff");
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "lua"))
        .collect();
    files.sort();
    assert!(files.len() > 10);
    // Straight-line code with no loop or Lua call may end within a slice;
    // most scripts pause many times.
    let mut total_pauses = 0u64;
    // Scripts whose straight run ends in an error nothing catches: such a
    // script stops there, and what follows never runs in slices.
    let mut stopped = Vec::new();
    let mut seed: u64 = 0x2545_f491;
    let mut slice = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        1 + seed % 40
    };
    for path in files {
        let source = std::fs::read(&path).unwrap();
        let name = format!("@{}", path.file_name().unwrap().to_string_lossy());
        // As a pausable call: straight through (no slice), then a few
        // steps at a time.
        let mut run = |sliced: bool, pauses: &mut u64| {
            let out = Rc::new(RefCell::new(String::new()));
            let lua = state(&out);
            let f = lua
                .load(&source)
                .set_name(name.clone())
                .into_function()
                .unwrap();
            let mut call = f.start(()).unwrap();
            loop {
                let steps = sliced.then(&mut slice);
                match call.resume((), steps) {
                    Ok(Poll::Paused) => *pauses += 1,
                    Ok(Poll::Done(_)) => break,
                    Err(e) => {
                        out.borrow_mut().push_str(&format!("[error: {e}]\n"));
                        break;
                    }
                    Ok(Poll::Yielded(v)) => {
                        out.borrow_mut().push_str(&format!("[yielded {v:?}]\n"));
                        break;
                    }
                }
            }
            out.take()
        };
        let mut pauses = 0u64;
        let straight = RefCell::new(run(false, &mut pauses));
        let last = straight.borrow().lines().last().unwrap_or("").to_string();
        if last.starts_with("[error: ") {
            stopped.push(format!("{}: {last}", path.display()));
        }
        let sliced = RefCell::new(run(true, &mut pauses));
        // A traceback ends with the host's call below the main chunk,
        // which a coroutine does not have.
        let plain = |t: &str| {
            without_addresses(t)
                .lines()
                .filter(|l| *l != "\t[C]: in ?")
                .collect::<Vec<_>>()
                .join("\n")
        };
        let (a, b) = (plain(&straight.borrow()), plain(&sliced.borrow()));
        total_pauses += pauses;
        if a != b {
            let line = a
                .lines()
                .zip(b.lines())
                .position(|(x, y)| x != y)
                .unwrap_or(0);
            panic!(
                "{} differs after {pauses} pauses, at output line {}:\n straight: {:?}\n sliced:   {:?}",
                path.display(),
                line + 1,
                a.lines().nth(line),
                b.lines().nth(line)
            );
        }
    }
    assert!(total_pauses > 1000, "{total_pauses}");
    assert!(stopped.is_empty(), "scripts that stop early: {stopped:#?}");
}

/// The collector trims the stack of a thread that is not running to what
/// its frames hold. A call paused just after a callback returned nothing
/// to a library function goes on with the room that function had: each
/// of these pauses there, in slices of one step with a full collection
/// before every resume, after a deep call left a long stack to trim.
#[test]
fn a_paused_call_goes_on_though_the_collector_trimmed_its_stack() {
    let grow = "local function grow(n) if n > 0 then local a, b, c, d, e, f, g = 1, 2, 3, 4, 5, 6, 7 return grow(n - 1) end end grow(60)\n";
    let cases = [
        "local t = {3, 1, 2} table.sort(t, function(a, b) return a < b end) return t[1], t[3]",
        "return (string.gsub('abc', '%w', function() end))",
        "local parts, i = {'return ', '42'}, 0 return load(function() i = i + 1 if parts[i] then return parts[i] end end)()",
        "local n = 0 for _ in ipairs(setmetatable({}, {__index = function() end})) do n = n + 1 end return n",
        "return select('#', table.unpack(setmetatable({}, {__index = function() end}), 1, 2))",
        "return select('#', pairs(setmetatable({}, {__pairs = function() end})))",
        "return '10' + setmetatable({}, {__add = function() end})",
        "local mt = {__lt = function() end} return math.max(setmetatable({}, mt), setmetatable({}, mt)) ~= nil",
        "return pcall(string.format, '%s', setmetatable({}, {__tostring = function() end}))",
        "return pcall(table.concat, setmetatable({}, {__index = function() end, __len = function() return 1 end}))",
        "return table.remove(setmetatable({}, {__index = function() end, __len = function() return 2 end}))",
        "local t = setmetatable({}, {__index = function() end, __newindex = function() end, __len = function() return 3 end}) table.insert(t, 1, 'x') return 1",
        "local a = setmetatable({}, {__index = function() end}) local b = setmetatable({}, {__newindex = function() end}) table.move(a, 1, 3, 2, b) return 1",
        "return (string.gsub('abcdeabcde', '(a)(b)(c)(d)(e)', function() end))",
        "return (string.gsub('abcdeabcde', '(a)(b)(c)(d)(e)', setmetatable({}, {__index = function() end})))",
    ];
    for case in cases {
        let lua = Lua::new();
        let f = lua.load(format!("{grow}{case}")).into_function().unwrap();
        let straight: MultiValue = f.call(()).unwrap();
        let mut call = f.start(()).unwrap();
        let sliced = loop {
            lua.gc_collect().unwrap();
            match call.resume((), Some(1)).unwrap() {
                Poll::Paused => {}
                Poll::Done(v) => break v,
                Poll::Yielded(_) => panic!("{case}: yielded"),
            }
        };
        assert_eq!(format!("{straight:?}"), format!("{sliced:?}"), "{case}");
    }
}
