//! The embedding API: a server's use of it, and the limits a script must
//! never get past.

use moonlet::{Error, Function, Lua, LuaOptions, StdLib, Table, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// A state as a server embeds it: three libraries, both limits.
fn state() -> Lua {
    let lua = Lua::new_with(
        StdLib::STRING | StdLib::TABLE | StdLib::MATH,
        LuaOptions::new(),
    )
    .unwrap();
    lua.set_memory_limit(16 << 20).unwrap();
    lua.set_step_limit(Some(200_000));
    lua
}

/// A `log(text)` host function writing to a list.
fn with_log(lua: &Lua) -> Rc<RefCell<Vec<String>>> {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let sink = lines.clone();
    let log = lua
        .create_function(move |_, text: moonlet::String| {
            sink.borrow_mut().push(text.to_string_lossy());
            Ok(())
        })
        .unwrap();
    lua.globals().set("log", log).unwrap();
    lines
}

#[test]
fn raw_set_reserves_the_whole_run_before_moving_hash_entries() {
    let lua = Lua::new();
    let t = lua.create_table_with_capacity(0, 8).unwrap();
    for k in 2..=9 {
        t.raw_set(k, k).unwrap();
    }
    let value = lua.create_table().unwrap();
    // The store now retries. Remove setup garbage before fixing its room.
    lua.gc_collect().unwrap();
    let before = lua.used_memory();
    // Enough for the first four slots, but not the whole run.
    lua.set_memory_limit(before + 64).unwrap();
    assert!(matches!(t.raw_set(1, &value), Err(Error::MemoryError(_))));
    assert!(matches!(t.raw_get::<Value>(1).unwrap(), Value::Nil));
    assert_eq!(lua.used_memory(), before);
    lua.set_memory_limit(0).unwrap();
    t.raw_set(1, &value).unwrap();
    lua.gc_collect().unwrap();
    assert!(t.raw_get::<Table>(1).unwrap() == value);
    for k in 2..=9 {
        assert_eq!(t.raw_get::<i64>(k).unwrap(), k);
    }
}

#[test]
fn raw_set_never_fails_after_rehashing() {
    for room in (0..=128).step_by(8) {
        let lua = Lua::new();
        let t = lua.create_table_with_capacity(3, 0).unwrap();
        for k in 1..=3 {
            t.raw_set(k, k).unwrap();
        }
        let before = lua.used_memory();
        lua.set_memory_limit(before + room).unwrap();
        // Rehashing grows the array to four and counts 5 in the hash.
        match t.raw_set(5, 5) {
            Ok(()) => assert_eq!(t.raw_get::<i64>(5).unwrap(), 5),
            Err(Error::MemoryError(_)) => {
                assert!(matches!(t.raw_get::<Value>(5).unwrap(), Value::Nil));
                assert_eq!(lua.used_memory(), before, "room {room}");
            }
            Err(e) => panic!("{e}"),
        }
    }
}

#[test]
fn handlers_get_their_arguments_and_keep_state_between_calls() {
    let lua = state();
    let lines = with_log(&lua);
    lua.load(
        r#"
        local keys = {}
        function on_key(call, leg, key, held_ms)
          keys[call] = (keys[call] or "") .. key
          log("key " .. call .. " " .. tostring(leg) .. " " .. key .. " " .. held_ms .. " " .. keys[call])
        end
        "#,
    )
    .set_name("script.lua")
    .exec()
    .unwrap();
    let handler: Function = lua.globals().get("on_key").unwrap();
    for (key, held) in [(b"4", 100u32), (b"2", 20)] {
        let key = lua.create_string(key).unwrap();
        handler
            .call::<()>((Some(42i64), None::<i64>, key, held))
            .unwrap();
    }
    assert_eq!(
        *lines.borrow(),
        ["key 42 nil 4 100 4", "key 42 nil 2 20 42"]
    );
}

#[test]
fn host_functions_take_typed_arguments_and_byte_strings() {
    let lua = state();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    let word = lua
        .create_function(
            move |_, (to, call, leg, text): (String, Option<i64>, Option<i64>, moonlet::String)| {
                sink.borrow_mut()
                    .push((to, call, leg, text.as_bytes().to_vec()));
                Ok(())
            },
        )
        .unwrap();
    lua.globals().set("word", word).unwrap();
    lua.load(r#"word("tones", 7, nil, "\0\255bytes") word("x", nil, 2, 3.5)"#)
        .exec()
        .unwrap();
    assert_eq!(
        *seen.borrow(),
        [
            ("tones".to_string(), Some(7), None, b"\0\xffbytes".to_vec()),
            ("x".to_string(), None, Some(2), b"3.5".to_vec()),
        ]
    );
}

#[test]
fn a_host_function_returns_values_and_errors() {
    let lua = state();
    let div = lua
        .create_function(|_, (a, b): (i64, i64)| {
            if b == 0 {
                return Err(Error::runtime("division by zero"));
            }
            Ok((a / b, a % b))
        })
        .unwrap();
    lua.globals().set("div", div).unwrap();
    let (q, r): (i64, i64) = lua.load("return div(17, 5)").eval().unwrap();
    assert_eq!((q, r), (3, 2));
    let caught: String = lua
        .load("local ok, e = pcall(div, 1, 0) return e")
        .eval()
        .unwrap();
    assert!(caught.contains("division by zero"), "{caught}");
    let err = lua.load("div(1, 0)").exec().unwrap_err();
    assert!(err.to_string().contains("division by zero"), "{err}");
}

#[test]
fn a_host_function_can_call_back_into_lua() {
    let lua = state();
    let apply = lua
        .create_function(|_, (f, x): (Function, i64)| f.call::<i64>(x * 2))
        .unwrap();
    lua.globals().set("apply", apply).unwrap();
    let r: i64 = lua
        .load("return apply(function(v) return v + 1 end, 20)")
        .eval()
        .unwrap();
    assert_eq!(r, 41);
}

/// Each library function here calls a host function, goes on with what it
/// returned (or with nothing) and calls it again.
#[test]
fn library_functions_call_host_functions_again_and_again() {
    let lua = state();
    let set = |name: &str, f: Function| lua.globals().set(name, f).unwrap();
    let upper = |_: &Lua, s: String| Ok(s.to_uppercase());
    set("upper", lua.create_function(upper).unwrap());
    let nothing = |_: &Lua, _: Value| Ok(());
    set("nothing", lua.create_function(nothing).unwrap());
    let tens = |_: &Lua, (_, i): (Table, i64)| Ok((i <= 5).then_some(i * 10));
    set("tens", lua.create_function(tens).unwrap());
    let five = |_: &Lua, _: Table| Ok(5);
    set("five", lua.create_function(five).unwrap());
    let less = |_: &Lua, (a, b): (Table, Table)| Ok(a.get::<i64>(1)? < b.get::<i64>(1)?);
    set("less", lua.create_function(less).unwrap());
    for (code, expected) in [
        ("(('a b c'):gsub('%a', upper))", "A B C"),
        ("(('a b c'):gsub('%a', nothing))", "a b c"),
        ("table.concat({table.unpack(list)}, ',')", "10,20,30,40,50"),
        ("table.concat(list, '-')", "10-20-30-40-50"),
        ("math.max(three, seven, five_)[1]", "7"),
        ("math.min(seven, three, five_)[1]", "3"),
        ("sum(ipairs(list))", "150"),
        ("select('#', pcall(nothing))", "1"),
        (
            "select(2, pcall(upper, 'x')) .. select(2, pcall(upper, 'y'))",
            "XY",
        ),
    ] {
        let result: String = lua
            .load(format!(
                "local list = setmetatable({{}}, {{__index = tens, __len = five}})
                 local mt = {{__lt = less}}
                 local three, five_, seven = setmetatable({{3}}, mt),
                   setmetatable({{5}}, mt), setmetatable({{7}}, mt)
                 local function sum(f, t, i)
                   local s = 0
                   for _, v in f, t, i do s = s + v end
                   return s
                 end
                 return tostring({code})"
            ))
            .eval()
            .unwrap();
        assert_eq!(result, expected, "{code}");
    }
}

/// `print` waits for one `__tostring`, goes on and waits for the next.
#[test]
fn print_calls_each_tostring_in_turn() {
    let lua = state();
    let lines = with_log(&lua);
    lua.load(
        "local mt = {__tostring = function(t) log(t[1]) return '<' .. t[1] .. '>' end}
         print(setmetatable({'one'}, mt), 2, setmetatable({'three'}, mt))",
    )
    .exec()
    .unwrap();
    assert_eq!(*lines.borrow(), ["one", "three"]);
}

#[test]
fn a_syntax_error_names_the_chunk_and_line() {
    let lua = state();
    let err = lua
        .load("local x = 1\nfunction on_key(")
        .set_name("bad.lua")
        .exec()
        .unwrap_err();
    let Error::SyntaxError {
        message,
        incomplete_input,
    } = err
    else {
        panic!("{err:?}")
    };
    assert_eq!(
        message,
        "[string \"bad.lua\"]:2: <name> or '...' expected near <eof>"
    );
    assert!(incomplete_input);
    // C Lua's other chunk names.
    let err = lua.load("x =").set_name("=stdin").exec().unwrap_err();
    assert!(err.to_string().contains("stdin:1:"), "{err}");
}

#[test]
fn errors_stop_a_handler_and_the_next_call_works() {
    let lua = state();
    let lines = with_log(&lua);
    lua.load(
        r#"
        local calls = 0
        function handler()
          calls = calls + 1
          if calls == 1 then
            error("oops")
          elseif calls == 2 then
            while true do end
          elseif calls == 3 then
            local hog = {}
            while true do hog[#hog + 1] = string.rep("x", 1000000) end
          elseif calls == 4 then
            local function f() return 1 + f() end
            f()
          end
          log("fine " .. calls)
        end
        "#,
    )
    .set_name("handler.lua")
    .exec()
    .unwrap();
    let handler: Function = lua.globals().get("handler").unwrap();
    let e1 = handler.call::<()>(()).unwrap_err();
    assert!(e1.to_string().contains("handler.lua\"]:6: oops"), "{e1}");
    let e2 = handler.call::<()>(()).unwrap_err();
    assert!(matches!(e2, Error::StepLimit), "{e2:?}");
    assert!(e2.to_string().contains("too many steps"));
    let e3 = handler.call::<()>(()).unwrap_err();
    assert!(matches!(e3, Error::MemoryError(_)), "{e3:?}");
    assert!(e3.to_string().contains("memory"));
    let e4 = handler.call::<()>(()).unwrap_err();
    // Endless recursion: whichever limit comes first stops it.
    assert!(
        e4.to_string().contains("stack overflow")
            || matches!(e4, Error::MemoryError(_) | Error::StepLimit),
        "{e4:?}"
    );
    handler.call::<()>(()).unwrap();
    assert_eq!(*lines.borrow(), ["fine 5"]);
    // The garbage of the failed calls is collectable.
    lua.gc_collect().unwrap();
    assert!(lua.used_memory() < 4 << 20, "{}", lua.used_memory());
}

#[test]
fn host_pcall_catches_an_immediate_builtin_error() {
    let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
    let trace: Function = lua.load("return debug.traceback").eval().unwrap();
    let before = trace.call::<String>(()).unwrap();
    let pcall: Function = lua.globals().get("pcall").unwrap();
    let error: Function = lua.globals().get("error").unwrap();
    let result = pcall.call::<(bool, String)>((error, "broken")).unwrap();
    assert_eq!(result, (false, "broken".into()));
    assert_eq!(trace.call::<String>(()).unwrap(), before);
    let abs: Function = lua.load("return math.abs").eval().unwrap();
    assert_eq!(pcall.call::<(bool, i64)>((abs, -42)).unwrap(), (true, 42));
}

#[test]
fn host_resume_restores_the_main_thread_after_a_builtin_error() {
    let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
    let trace: Function = lua.load("return debug.traceback").eval().unwrap();
    let before = trace.call::<String>(()).unwrap();
    let co = lua
        .create_thread(lua.globals().get("error").unwrap())
        .unwrap();
    let err = co.resume::<()>("broken").unwrap_err();
    assert!(matches!(err, Error::RuntimeError(msg) if msg == "broken"));
    assert_eq!(co.status(), moonlet::ThreadStatus::Error);
    assert_eq!(trace.call::<String>(()).unwrap(), before);
    lua.load("assert(select(2, coroutine.running()))")
        .exec()
        .unwrap();
}

#[test]
fn host_close_unwinds_the_thread_it_switched_to() {
    let lua = Lua::new();
    let (close, co): (Function, moonlet::Thread) = lua
        .load(
            "return coroutine.close, coroutine.create(function()
                local v <close> = setmetatable({}, {__close = function() closed = true end})
                coroutine.yield()
             end)",
        )
        .eval()
        .unwrap();
    co.resume::<()>(()).unwrap();
    assert!(close.call::<bool>(co.clone()).unwrap());
    assert_eq!(co.status(), moonlet::ThreadStatus::Finished);
    lua.load("assert(closed and select(2, coroutine.running()))")
        .exec()
        .unwrap();
}

#[test]
fn each_builtin_called_by_pcall_costs_a_step() {
    let lua = Lua::new();
    let pcall: Function = lua.globals().get("pcall").unwrap();
    let mut args = vec![Value::Function(pcall.clone()); 16];
    args.push(lua.globals().get("type").unwrap());
    args.push(Value::Nil);
    lua.set_step_limit(Some(8));
    let result = pcall.call::<()>(moonlet::MultiValue::from_vec(args));
    assert!(matches!(result, Err(Error::StepLimit)), "{result:?}");
}

#[test]
fn recursive_builtins_stop_at_the_step_limit() {
    let lua = Lua::new();
    lua.set_step_limit(Some(10_000));
    for src in [
        "pcall(tostring, setmetatable({}, {__tostring = tostring}))",
        "setmetatable({}, {__call = pcall})()",
    ] {
        let err = lua.load(src).exec().unwrap_err();
        assert!(matches!(err, Error::StepLimit), "{src}: {err:?}");
    }
    assert_eq!(lua.load("return 42").eval::<i64>().unwrap(), 42);
}

#[test]
fn a_hook_can_call_recursive_builtins() {
    let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
    lua.load(
        "local x = setmetatable({}, {__tostring = tostring})
         local seen = false
         debug.sethook(function()
            local ok, err = pcall(tostring, x)
            assert(not ok and err == 'stack overflow')
            seen = true
         end, 'c')
         debug.sethook()
         assert(seen)",
    )
    .exec()
    .unwrap();
}

#[test]
fn a_native_hook_can_start_another_hooked_thread() {
    let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
    lua.load(
        "local seen
         local hook = coroutine.wrap(function(event)
            local ok, err = pcall(pairs, setmetatable({}, {__pairs = pairs}))
            assert(not ok and err == 'stack overflow')
            seen = event
         end)
         for i = 1, 198 do
            local f = coroutine.wrap(type)
            local _, co = debug.getupvalue(f, 1)
            debug.sethook(co, hook, 'c')
            hook = f
         end
         assert(hook(42) == 'number')
         assert(seen == 'call')",
    )
    .exec()
    .unwrap();
}

#[test]
fn pcall_cannot_catch_the_step_limit() {
    let lua = state();
    let err = lua
        .load("while true do pcall(function() while true do end end) end")
        .exec()
        .unwrap_err();
    assert!(matches!(err, Error::StepLimit), "{err:?}");
}

#[test]
fn collecting_after_deep_pcalls_keeps_the_live_count() {
    // At this depth each doubling falls on pcall's frame.
    let (before, after) = Lua::new()
        .load(
            "local function f(n) if n > 0 then pcall(f, n - 1) end end
             local function round() f(2048) end
             collectgarbage()
             local before = collectgarbage('count')
             round()
             collectgarbage()
             return before, collectgarbage('count')",
        )
        .eval::<(f64, f64)>()
        .unwrap();
    assert!(after >= before, "{before} KB -> {after} KB");
}

#[test]
fn repeated_pcalls_cannot_buy_memory_by_shrinking_the_stack() {
    let lua = Lua::new();
    lua.set_memory_limit(2 << 20).unwrap();
    let result = lua
        .load(
            "local function f(n) if n > 0 then pcall(f, n - 1) end end
             local function round() f(2048) end
             local keep = {}
             for i = 1, 32 do
                 round()
                 collectgarbage()
                 keep[i] = string.rep('x', 96 << 10)
             end
             return #keep * #keep[1]",
        )
        .eval::<i64>();
    assert!(matches!(result, Err(Error::MemoryError(_))), "{result:?}");
}

#[test]
fn pcall_catches_memory_errors_and_the_state_recovers() {
    let lua = state();
    let r: (bool, String) = lua
        .load("local t = {} return pcall(function() while true do t[#t+1] = string.rep('y', 100000) end end)")
        .eval()
        .unwrap();
    assert_eq!(r, (false, "not enough memory".to_string()));
    let n: i64 = lua
        .load("local t = {} for i = 1, 1000 do t[i] = i end return #t")
        .eval()
        .unwrap();
    assert_eq!(n, 1000);
}

#[test]
fn a_huge_rep_is_refused_before_it_is_built() {
    let lua = state();
    let err = lua
        .load("return string.rep('x', 1 << 40)")
        .exec()
        .unwrap_err();
    assert!(
        err.to_string().contains("too large") || matches!(err, Error::MemoryError(_)),
        "{err}"
    );
    let err = lua
        .load("return string.rep('x', 100000000)")
        .exec()
        .unwrap_err();
    assert!(matches!(err, Error::MemoryError(_)), "{err:?}");
}

#[test]
fn deeply_nested_source_is_refused_cleanly() {
    let lua = state();
    for src in [
        format!("return {}1{}", "(".repeat(100_000), ")".repeat(100_000)),
        format!("x = {}", "{".repeat(100_000)),
        "do ".repeat(100_000),
        format!("return {}1", "- ".repeat(100_000)),
        format!("return 'a'{}", " .. 'a'".repeat(100_000)),
    ] {
        let err = lua.load(src).exec().unwrap_err();
        assert!(err.to_string().contains("overflow"), "{err}");
    }
    // Long flat chains are fine.
    let n: i64 = lua
        .load(format!("return 0{}", " + 1".repeat(100_000)))
        .eval()
        .unwrap();
    assert_eq!(n, 100_000);
}

#[test]
fn deep_recursion_is_a_lua_error_without_a_memory_limit() {
    let lua = Lua::new();
    let err = lua
        .load("local function f(n) return 1 + f(n + 1) end return f(1)")
        .exec()
        .unwrap_err();
    assert!(err.to_string().contains("stack overflow"), "{err}");
    let ok: bool = lua
        .load("local function f() return f() end local ok = pcall(function() local function g() return 1 + g() end g() end) return not ok")
        .eval()
        .unwrap();
    assert!(ok);
}

#[test]
fn host_calls_nest_to_a_limit() {
    let lua = Lua::new();
    let again = lua
        .create_function(|lua, ()| {
            let f: Function = lua.globals().get("recurse")?;
            f.call::<()>(())
        })
        .unwrap();
    lua.globals().set("again", again).unwrap();
    lua.load("function recurse() again() end").exec().unwrap();
    let err = lua.load("recurse()").exec().unwrap_err();
    assert!(err.to_string().contains("C stack overflow"), "{err}");
    // And the state still works.
    let x: i64 = lua.load("return 1 + 1").eval().unwrap();
    assert_eq!(x, 2);
}

#[test]
fn a_table_with_2_to_the_31_as_a_key() {
    let lua = state();
    let v: i64 = lua
        .load("local t = {} t[1 << 31] = 5 t[2^31] = 6 return t[1 << 31] + #t")
        .eval()
        .unwrap();
    assert_eq!(v, 6);
}

#[test]
fn globals_can_be_read_written_and_removed() {
    let lua = state();
    let g = lua.globals();
    for name in ["load", "collectgarbage"] {
        g.set(name, Value::Nil).unwrap();
    }
    lua.load("on_word = function() end on_key = 5")
        .exec()
        .unwrap();
    assert!(g.get::<Option<Function>>("on_word").unwrap().is_some());
    assert!(g.get::<Option<Function>>("missing").unwrap().is_none());
    assert!(g.get::<Option<Function>>("on_key").is_err());
    let has: bool = lua
        .load("return load == nil and io == nil and os == nil and coroutine == nil")
        .eval()
        .unwrap();
    assert!(has);
}

#[test]
fn the_libraries_a_server_uses() {
    let lua = state();
    let s: String = lua
        .load(r#"return string.upper("ok") .. " " .. math.floor(2.5) .. " " .. table.concat({1, 2}, ",")"#)
        .eval()
        .unwrap();
    assert_eq!(s, "OK 2 1,2");
}

#[test]
fn memory_is_counted_for_what_the_host_creates_too() {
    let lua = state();
    let before = lua.used_memory();
    let s = lua.create_string(vec![b'z'; 1_000_000]).unwrap();
    assert!(lua.used_memory() >= before + 1_000_000);
    assert_eq!(s.as_bytes().len(), 1_000_000);
    lua.set_memory_limit(lua.used_memory() + 1000).unwrap();
    assert!(matches!(
        lua.create_string(vec![b'z'; 2000]),
        Err(Error::MemoryError(_))
    ));
}

#[test]
fn dropping_handles_frees_their_values() {
    let lua = Lua::new();
    lua.gc_collect().unwrap();
    let base = lua.used_memory();
    for _ in 0..100 {
        let t = lua.create_table().unwrap();
        t.set(1, lua.create_string(vec![b'q'; 10_000]).unwrap())
            .unwrap();
    }
    lua.gc_collect().unwrap();
    assert!(
        lua.used_memory() < base + 100_000,
        "{} vs {base}",
        lua.used_memory()
    );
}

#[test]
fn warnings_reach_the_host_while_they_are_on() {
    let lua = state();
    let got = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = got.clone();
    lua.set_warning_function(move |msg| sink.borrow_mut().push(msg.to_string()));
    lua.load(
        r#"
        warn("not seen: warnings start off")
        warn("@on")
        warn("two ", "pieces")
        setmetatable({}, {__gc = function() error("in a finalizer") end})
        collectgarbage()
        warn("@off")
        warn("not seen either")
        "#,
    )
    .exec()
    .unwrap();
    let got = got.borrow();
    assert_eq!(got[0], "two pieces");
    assert!(got[1].starts_with("error in __gc ("), "{got:?}");
    assert!(got[1].contains("in a finalizer"), "{got:?}");
    assert_eq!(got.len(), 2, "{got:?}");
}

#[test]
fn an_explicit_collector_step_pays_for_its_work() {
    // `collectgarbage("step")` does work that grows with `setstepmul` and
    // with the slots a sweep visits, free ones included. It pays for the
    // work, as the collector's own steps do (a step per 64 units), not for
    // the kilobytes it names.
    let lua = Lua::new();
    lua.load("collectgarbage('setstepmul', 1000) do local t = {} for i = 1, 100000 do t[i] = {i} end end n = 0")
        .exec()
        .unwrap();
    lua.set_step_limit(Some(100_000));
    let e = lua
        .load("while true do collectgarbage('step', 1) n = n + 1 end")
        .exec()
        .unwrap_err();
    assert!(matches!(e, Error::StepLimit), "{e:?}");
    // 1 KB at multiplier 1000 is 5,120 units: 80 steps a call.
    let n: i64 = lua.globals().get("n").unwrap();
    assert!(n < 2 * 100_000 / 80, "{n} calls");

    // A large request does at most a cycle, and pays for that alone.
    let lua = state();
    let ended: bool = lua
        .load("return collectgarbage('step', 1 << 30)")
        .eval()
        .unwrap();
    assert!(ended);
}

#[test]
fn walking_a_deep_stack_pays_for_the_frames() {
    // A traceback looks at every frame, and `error` with a level and the
    // debug functions with a level look at frames down to it: a step per
    // 16 frames, at a depth of 50,000 about 3,000 steps a walk.
    let walks = [
        "debug.traceback('x')",
        "debug.traceback(co, 'x')",
        "pcall(error, 'x', 1000000)",
        "debug.getinfo(40000, 'l')",
        "debug.getinfo(co, 40000, 'l')",
        "debug.getlocal(40000, 1)",
        "debug.getlocal(co, 40000, 1)",
        "debug.setlocal(40000, 1, 0)",
    ];
    for walk in walks {
        let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
        lua.load(
            "local function deep(d) if d == 0 then coroutine.yield() end return deep(d - 1) + 1 end
             co = coroutine.create(deep) coroutine.resume(co, 50000) n = 0",
        )
        .exec()
        .unwrap();
        lua.set_step_limit(Some(1_000_000));
        let e = lua
            .load(format!(
                "local function deep(d) if d == 0 then while true do {walk} n = n + 1 end end \
                 return deep(d - 1) + 1 end deep(50000)"
            ))
            .exec()
            .unwrap_err();
        assert!(matches!(e, Error::StepLimit), "{walk}: {e:?}");
        let n: i64 = lua.globals().get("n").unwrap();
        assert!(n < 1_000, "{walk}: {n} walks");
    }
}

#[test]
fn a_deferred_collection_runs_host_finalizers_before_returning() {
    let lua = Lua::new();
    let h = lua
        .create_function(|_, t: Table| t.raw_get::<Table>(1)?.raw_set(1, true))
        .unwrap();
    lua.globals().set("h", h).unwrap();
    for call in [
        "pcall(collectgarbage)",
        "xpcall(collectgarbage, print)",
        "coroutine.wrap(collectgarbage)()",
        "pcall(pcall, collectgarbage)",
        "string.gsub('collect', 'collect', collectgarbage)",
    ] {
        let f: Function = lua
            .load(format!(
                "return function()
                   local seen = {{false}}
                   setmetatable({{seen}}, {{__gc = h}})
                   local r = {call}
                   return seen[1], r
                 end"
            ))
            .eval()
            .unwrap();
        for slice in [None, Some(1)] {
            let (_, values) = run_to_end(&mut f.start(()).unwrap(), slice);
            assert!(
                matches!(values[0], Value::Boolean(true)),
                "{call} {slice:?}"
            );
        }
    }
}

#[test]
fn host_finalizers_get_their_objects_before_execution_resumes() {
    for body in [
        "collect()",
        "assert(coroutine.resume(coroutine.create(collect)))",
        "assert(outer(collect) == 42)",
    ] {
        let lua = Lua::new();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = seen.clone();
        let h = lua
            .create_function(move |_, t: Table| {
                log.borrow_mut().push(t.raw_get::<i64>(1)?);
                Ok(())
            })
            .unwrap();
        lua.globals().set("h", h).unwrap();
        let outer = lua
            .create_function(|_, collect: Function| collect.call::<i64>(()))
            .unwrap();
        lua.globals().set("outer", outer).unwrap();
        let f: Function = lua
            .load(format!(
                "local function collect()
                   collectgarbage('stop')
                   for i = 1, 5 do setmetatable({{i}}, {{__gc = h}}) end
                   collectgarbage()
                   h({{0}})
                   return 42
                 end
                 return function() {body} end"
            ))
            .eval()
            .unwrap();
        for slice in [None, Some(1)] {
            seen.borrow_mut().clear();
            run_to_end(&mut f.start(()).unwrap(), slice);
            assert_eq!(*seen.borrow(), [5, 4, 3, 2, 1, 0], "{body} {slice:?}");
        }
        lua.close().unwrap();
        assert_eq!(seen.borrow().len(), 6);
    }
}

#[test]
fn finalizers_stay_within_the_limits() {
    // A finalizer that never ends is stopped by the step limit, which no
    // finalizer can catch.
    let lua = state();
    lua.set_step_limit(Some(1_000_000));
    let e = lua
        .load("setmetatable({}, {__gc = function() while true do end end}) collectgarbage() local x = {}")
        .exec()
        .unwrap_err();
    assert!(matches!(e, Error::StepLimit), "{e:?}");

    // One that runs out of memory fails as any finalizer does: a warning,
    // and the script goes on.
    let lua = state();
    let got = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = got.clone();
    lua.set_warning_function(move |msg| sink.borrow_mut().push(msg.to_string()));
    lua.set_memory_limit(lua.used_memory() + (4 << 20)).unwrap();
    let done: bool = lua
        .load(
            r#"
            warn("@on")
            setmetatable({}, {__gc = function() local s = string.rep("x", 1 << 30) end})
            collectgarbage()
            local t = {}
            return true
            "#,
        )
        .eval()
        .unwrap();
    assert!(done);
    assert!(
        got.borrow().iter().any(|m| m.starts_with("error in __gc")),
        "{:?}",
        got.borrow()
    );
}

// ---- closing a state ----

/// A state whose warnings land in the returned list.
fn warned_state() -> (Lua, Rc<RefCell<Vec<String>>>) {
    let lua = state();
    let got = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = got.clone();
    lua.set_warning_function(move |msg| sink.borrow_mut().push(msg.to_string()));
    lua.set_warnings(true);
    (lua, got)
}

#[test]
fn close_runs_every_finalizer_once_the_last_registered_first() {
    let (lua, warnings) = warned_state();
    lua.load(
        r#"
        log = {}
        local function fin(name)
          return {__gc = function() log[#log + 1] = name end}
        end
        kept = setmetatable({}, fin("global"))
        local inner = setmetatable({}, fin("inner"))
        holder = {inner}
        setmetatable({}, fin("garbage"))
        setmetatable({}, {__gc = function() error("fails") end})
        late = setmetatable({}, fin("last"))
        -- Registered during the close: not run, as in C Lua.
        setmetatable({}, {__gc = function()
          setmetatable({}, fin("too late"))
          log[#log + 1] = "first"
        end})
        "#,
    )
    .exec()
    .unwrap();
    lua.close().unwrap();
    let log: moonlet::Table = lua.globals().get("log").unwrap();
    let names: Vec<String> = (1..=log.raw_len())
        .map(|i| log.get::<String>(i as i64).unwrap())
        .collect();
    assert_eq!(names, ["first", "last", "garbage", "inner", "global"]);
    let warnings = warnings.borrow();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("error in __gc (") && warnings[0].contains("fails"));
    // Twice is harmless: nothing is left to run.
    lua.close().unwrap();
    assert_eq!(log.raw_len(), 5);
}

#[test]
fn a_recursive_builtin_finalizer_warns_and_returns_to_the_host() {
    let (lua, warnings) = warned_state();
    lua.set_step_limit(None);
    lua.set_memory_limit(128 << 20).unwrap();
    lua.load("x = setmetatable({}, {__gc = tostring, __tostring = tostring})")
        .exec()
        .unwrap();
    lua.close().unwrap();
    assert_eq!(&*warnings.borrow(), &["error in __gc (stack overflow)"]);
}

#[test]
fn host_callbacks_can_use_the_state_until_close_returns() {
    let lua = Lua::new();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    let h = lua
        .create_function(move |lua, t: Table| {
            let n = t.get::<i64>(1)?;
            lua.load("setmetatable({99}, {__gc = h})").exec()?;
            log.borrow_mut().push(n);
            Ok(())
        })
        .unwrap();
    lua.globals().set("h", h).unwrap();
    lua.load(
        "a = setmetatable({}, {__gc = h, __index = {11}})
         b = setmetatable({22}, {__gc = function(t) h(t) end})",
    )
    .exec()
    .unwrap();
    lua.close().unwrap();
    lua.close().unwrap();
    assert_eq!(*seen.borrow(), [22, 11]);
    assert!(matches!(
        lua.load("return 1").exec(),
        Err(Error::StateUnavailable(_))
    ));
}

#[test]
fn a_closed_state_refuses_calls() {
    let lua = state();
    let f: Function = lua.load("return function() return 1 end").eval().unwrap();
    let mut call = f.start(()).unwrap();
    lua.close().unwrap();
    assert!(matches!(
        lua.load("return 1").exec(),
        Err(Error::StateUnavailable(_))
    ));
    assert!(matches!(f.call::<i64>(()), Err(Error::StateUnavailable(_))));
    assert!(matches!(
        call.resume((), None),
        Err(Error::StateUnavailable(_))
    ));
    // Values can still be read.
    lua.globals().set("x", 5).unwrap();
    assert_eq!(lua.globals().get::<i64>("x").unwrap(), 5);
}

#[test]
fn close_stays_within_the_step_limit_and_goes_on_when_called_again() {
    let (lua, _) = warned_state();
    lua.load(
        r#"
        done = 0
        a = setmetatable({}, {__gc = function() done = done + 1 end})
        b = setmetatable({}, {__gc = function() while true do end end})
        c = setmetatable({}, {__gc = function() done = done + 1 end})
        "#,
    )
    .exec()
    .unwrap();
    assert!(matches!(lua.close(), Err(Error::StepLimit)));
    assert_eq!(lua.globals().get::<i64>("done").unwrap(), 1);
    lua.close().unwrap();
    assert_eq!(lua.globals().get::<i64>("done").unwrap(), 2);
}

#[test]
fn finalizers_run_by_close_are_finalizers() {
    // `collectgarbage` does nothing in them, and they cannot yield.
    let lua = Lua::new();
    let got = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = got.clone();
    lua.set_warning_function(move |msg| sink.borrow_mut().push(msg.to_string()));
    lua.set_warnings(true);
    lua.load(
        r#"
        gc_result = "not run"
        x = setmetatable({}, {__gc = function() gc_result = collectgarbage() end})
        y = setmetatable({}, {__gc = function() coroutine.yield() end})
        "#,
    )
    .exec()
    .unwrap();
    lua.close().unwrap();
    assert!(lua.globals().get::<Value>("gc_result").unwrap().is_nil());
    let got = got.borrow();
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].contains("yield"), "{got:?}");
}

#[test]
fn close_is_refused_from_inside_a_call() {
    let lua = state();
    let close = lua
        .create_function(|lua, ()| Ok(lua.close().is_err()))
        .unwrap();
    lua.globals().set("close", close).unwrap();
    assert!(lua.load("return close()").eval::<bool>().unwrap());
    assert_eq!(lua.load("return 2").eval::<i64>().unwrap(), 2);
}

// ---- calls that pause and resume ----

fn lua_with_wait() -> Lua {
    let lua = Lua::new();
    lua.globals()
        .set("wait", lua.yield_function().unwrap())
        .unwrap();
    lua
}

fn run_to_end(call: &mut moonlet::Call, slice: Option<u64>) -> (u32, moonlet::MultiValue) {
    let mut pauses = 0;
    loop {
        match call.resume((), slice).unwrap() {
            moonlet::Poll::Done(v) => return (pauses, v),
            moonlet::Poll::Paused => pauses += 1,
            moonlet::Poll::Yielded(v) => panic!("yielded {v:?}"),
        }
    }
}

#[test]
fn a_call_waits_for_the_host_and_goes_on() {
    let lua = lua_with_wait();
    let handler: Function = lua
        .load(
            r#"
            return function(name)
              local log = {}
              for i = 1, 3 do
                local event = wait("ready " .. i)
                log[#log + 1] = name .. ":" .. event
              end
              return table.concat(log, ",")
            end
            "#,
        )
        .eval()
        .unwrap();
    let mut call = handler.start("h").unwrap();
    let mut asked = Vec::new();
    let mut reply: Option<std::string::String> = None;
    let done = loop {
        let values = match &reply {
            Some(r) => {
                moonlet::MultiValue::from_vec(vec![Value::String(lua.create_string(r).unwrap())])
            }
            None => moonlet::MultiValue::new(),
        };
        match call.resume(values, None).unwrap() {
            moonlet::Poll::Yielded(v) => {
                let Value::String(s) = &v[0] else { panic!() };
                asked.push(s.to_string_lossy());
                reply = Some(format!("e{}", asked.len()));
            }
            moonlet::Poll::Done(v) => break v,
            moonlet::Poll::Paused => panic!("no slice was given"),
        }
    };
    assert_eq!(asked, ["ready 1", "ready 2", "ready 3"]);
    let Value::String(s) = &done[0] else { panic!() };
    assert_eq!(s.to_string_lossy(), "h:e1,h:e2,h:e3");
    assert!(call.is_done());
    assert!(call.resume((), None).is_err());
}

#[test]
fn tail_calls_through_call_metamethods_pause_without_growing_the_stack() {
    let lua = Lua::new();
    let f: Function = lua
        .load(
            "local o = setmetatable({}, {__call = function(self, n)
                if n == 0 then return 42 end
                return self(n - 1)
             end})
             return function() return o(20000) end",
        )
        .eval()
        .unwrap();
    lua.set_memory_limit(lua.used_memory() + 100_000).unwrap();
    let (pauses, v) = run_to_end(&mut f.start(()).unwrap(), Some(1000));
    assert!(pauses >= 19);
    assert!(matches!(v[0], Value::Integer(42)));
}

#[test]
fn a_tail_call_crossing_a_slice_is_charged_once() {
    let lua = Lua::new();
    let f: Function = lua
        .load("local function g() return 42 end return function() return g() end")
        .eval()
        .unwrap();
    let mut call = f.start(()).unwrap();
    // Enter f, fetch g, tail call. There is no fourth step for entering g.
    lua.set_step_limit(Some(3));
    assert!(matches!(
        call.resume((), Some(1)).unwrap(),
        moonlet::Poll::Paused
    ));
    let (_, values) = run_to_end(&mut call, None);
    assert!(matches!(values[0], Value::Integer(42)));
}

#[test]
fn a_pause_before_vararg_prep_keeps_all_tail_call_arguments() {
    let lua = Lua::new();
    let f: Function = lua
        .load(
            "local function last(...) return select(8, ...) end
             return function() return last(1, 2, 3, 4, 5, 6, 7, 8) end",
        )
        .eval()
        .unwrap();
    let mut call = f.start(()).unwrap();
    loop {
        match call.resume((), Some(1)).unwrap() {
            moonlet::Poll::Paused => lua.gc_collect().unwrap(),
            moonlet::Poll::Done(v) => {
                assert!(matches!(v[0], Value::Integer(8)), "{v:?}");
                break;
            }
            moonlet::Poll::Yielded(_) => panic!("unexpected yield"),
        }
    }
}

#[test]
fn tail_calls_end_slices_with_and_without_a_step_limit() {
    for limit in [None, Some(1_000_000)] {
        let lua = Lua::new();
        lua.set_step_limit(limit);
        for capture in ["", "local function get() return n end"] {
            let f: Function = lua
                .load(format!(
                    "local function loop(n, acc)
                       if n == 0 then return acc end
                       {capture}
                       return loop(n - 1, acc + 1)
                     end
                     return loop"
                ))
                .eval()
                .unwrap();
            let mut call = f.start((20_000, 0)).unwrap();
            let (pauses, values) = run_to_end(&mut call, Some(1_000));
            assert!(pauses >= 19, "{limit:?} {capture}: {pauses} pauses");
            assert!(matches!(values[0], Value::Integer(20_000)));
        }
    }
}

#[test]
fn a_call_runs_a_slice_of_steps_at_a_time() {
    let lua = Lua::new();
    // A loop, and recursion with no loop: both pause.
    let f: Function = lua
        .load("return function(n) local s = 0 for i = 1, n do s = s + i end return s end")
        .eval()
        .unwrap();
    let mut call = f.start(1_000_000).unwrap();
    let (pauses, v) = run_to_end(&mut call, Some(10_000));
    assert!(pauses > 50, "{pauses}");
    assert!(
        matches!(v[0], Value::Integer(500_000_500_000)),
        "{:?}",
        v[0]
    );

    let fib: Function = lua
        .load("local function fib(n) if n < 2 then return n end return fib(n - 1) + fib(n - 2) end return fib")
        .eval()
        .unwrap();
    let mut call = fib.start(22).unwrap();
    let (pauses, v) = run_to_end(&mut call, Some(5_000));
    assert!(pauses > 10, "{pauses}");
    assert!(matches!(v[0], Value::Integer(17711)), "{:?}", v[0]);
}

#[test]
fn the_state_serves_other_calls_while_one_waits() {
    let lua = lua_with_wait();
    let f: Function = lua
        .load("return function(k) counter = (counter or 0) + 1 local v = wait() return k .. v .. counter end")
        .eval()
        .unwrap();
    let mut a = f.start("a").unwrap();
    let mut b = f.start("b").unwrap();
    assert!(matches!(
        a.resume((), None).unwrap(),
        moonlet::Poll::Yielded(_)
    ));
    assert!(matches!(
        b.resume((), None).unwrap(),
        moonlet::Poll::Yielded(_)
    ));
    // Plain calls meanwhile.
    let two: i64 = lua.load("return 1 + 1").eval().unwrap();
    assert_eq!(two, 2);
    let rb = b.resume("x", None).unwrap();
    let ra = a.resume("y", None).unwrap();
    let text = |p: moonlet::Poll| match p {
        moonlet::Poll::Done(v) => match &v[0] {
            Value::String(s) => s.to_string_lossy(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    assert_eq!(text(rb), "bx2");
    assert_eq!(text(ra), "ay2");
}

#[test]
fn a_call_keeps_to_the_limits_and_ends_on_errors() {
    let lua = lua_with_wait();
    lua.set_step_limit(Some(50_000));
    let spin: Function = lua
        .load("return function() while true do end end")
        .eval()
        .unwrap();
    let mut call = spin.start(()).unwrap();
    // Slices pause it; the step limit still ends each resume's run.
    assert!(matches!(
        call.resume((), Some(1000)).unwrap(),
        moonlet::Poll::Paused
    ));
    let e = call.resume((), None).unwrap_err();
    assert!(matches!(e, Error::StepLimit), "{e:?}");
    assert!(call.is_done());

    lua.set_step_limit(None);
    let closing: Function = lua
        .load(
            r#"
            return function()
              local x <close> = setmetatable({}, {__close = function(_, err) closed = err end})
              wait()
              error("boom", 0)
            end
            "#,
        )
        .eval()
        .unwrap();
    let mut call = closing.start(()).unwrap();
    assert!(matches!(
        call.resume((), None).unwrap(),
        moonlet::Poll::Yielded(_)
    ));
    let e = call.resume((), None).unwrap_err();
    assert!(e.to_string().contains("boom"), "{e}");
    let closed: std::string::String = lua.globals().get("closed").unwrap();
    assert_eq!(closed, "boom");

    lua.set_memory_limit(lua.used_memory() + (2 << 20)).unwrap();
    let hog: Function = lua
        .load("return function() local t = {} for i = 1, 1e8 do t[i] = i end end")
        .eval()
        .unwrap();
    let mut call = hog.start(()).unwrap();
    let e = loop {
        match call.resume((), Some(100_000)) {
            Ok(moonlet::Poll::Paused) => continue,
            Ok(other) => panic!("{other:?}"),
            Err(e) => break e,
        }
    };
    assert!(matches!(e, Error::MemoryError(_)), "{e:?}");
}

#[test]
fn only_the_host_resumes_a_paused_call() {
    let lua = lua_with_wait();
    let f: Function = lua
        .load(
            r#"
            return function()
              me = coroutine.running()
              for i = 1, 1e6 do end
              return "finished"
            end
            "#,
        )
        .eval()
        .unwrap();
    let mut call = f.start(()).unwrap();
    assert!(matches!(
        call.resume((), Some(1000)).unwrap(),
        moonlet::Poll::Paused
    ));
    let (ok, msg, status): (bool, std::string::String, std::string::String) = lua
        .load("local ok, msg = coroutine.resume(me) return ok, msg, coroutine.status(me)")
        .eval()
        .unwrap();
    assert!(!ok);
    assert!(msg.contains("non-suspended"), "{msg}");
    assert_eq!(status, "normal");
    let (_, v) = run_to_end(&mut call, None);
    let Value::String(s) = &v[0] else { panic!() };
    assert_eq!(s.to_string_lossy(), "finished");

    // A host function's callback cannot yield: the host function would
    // have to wait on the Rust stack.
    let host = lua
        .create_function(|lua, ()| lua.load("wait()").exec())
        .unwrap();
    lua.globals().set("host", host).unwrap();
    let g: Function = lua.load("return function() host() end").eval().unwrap();
    let mut call = g.start(()).unwrap();
    let e = call.resume((), None).unwrap_err();
    assert!(e.to_string().contains("yield"), "{e}");
}

#[test]
fn a_slice_ending_in_a_coroutine_pauses_back_in_the_call() {
    let lua = lua_with_wait();
    let f: Function = lua
        .load(
            r#"
            return function()
              local co = coroutine.wrap(function()
                local s = 0
                for i = 1, 200000 do s = s + i end
                coroutine.yield(s)
              end)
              local got = co()
              for i = 1, 100000 do end
              return got
            end
            "#,
        )
        .eval()
        .unwrap();
    let mut call = f.start(()).unwrap();
    let (pauses, v) = run_to_end(&mut call, Some(10_000));
    assert!(pauses > 0);
    assert!(matches!(v[0], Value::Integer(20_000_100_000)), "{:?}", v[0]);
}

// ---- coroutines driven by the host (mlua's Thread) ----

#[test]
fn a_thread_waits_for_events_as_the_first_users_calls_do() {
    use moonlet::{MultiValue, ThreadStatus};
    let lua = Lua::new_with(StdLib::STRING | StdLib::COROUTINE, LuaOptions::new()).unwrap();
    let said = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = said.clone();
    let say = lua
        .create_function(move |_, text: moonlet::String| {
            sink.borrow_mut().push(text.to_string_lossy());
            Ok(())
        })
        .unwrap();
    lua.globals().set("say", say).unwrap();
    lua.load(
        r#"
        function on_call(call)
          say("ringing " .. call.number)
          local answered = coroutine.yield("answer")
          if not answered then return end
          local ok, key = pcall(coroutine.yield, "word", "keys", 2)
          say("key " .. key)
          coroutine.yield("sleep", 250)
          return "done"
        end
        "#,
    )
    .set_name("calls.lua")
    .exec()
    .unwrap();
    let on_call: Function = lua.globals().get("on_call").unwrap();
    let call = lua.create_table().unwrap();
    call.set("number", 42).unwrap();
    let thread = lua.create_thread(on_call).unwrap();
    assert_eq!(thread.status(), ThreadStatus::Resumable);
    let (what, a, b, c): (Value, Value, Value, Value) = thread
        .resume(MultiValue::from_vec(vec![Value::Table(call)]))
        .unwrap();
    assert!(matches!(&what, Value::String(s) if s.to_string_lossy() == "answer"));
    assert!(a.is_nil() && b.is_nil() && c.is_nil());
    assert_eq!(thread.status(), ThreadStatus::Resumable);
    let (what, from, leg): (String, String, i64) = thread.resume(true).unwrap();
    assert_eq!((what.as_str(), from.as_str(), leg), ("word", "keys", 2));
    let (what, ms): (String, i64) = thread.resume("5").unwrap();
    assert_eq!((what.as_str(), ms), ("sleep", 250));
    let done: String = thread.resume(()).unwrap();
    assert_eq!(done, "done");
    assert_eq!(thread.status(), ThreadStatus::Finished);
    assert_eq!(*said.borrow(), ["ringing 42", "key 5"]);
    // A dead coroutine cannot go on.
    assert!(thread.resume::<()>(()).is_err());
}

#[test]
fn a_thread_that_fails_or_overruns_is_dead_and_the_state_goes_on() {
    use moonlet::ThreadStatus;
    let lua = Lua::new_with(
        StdLib::STRING | StdLib::TABLE | StdLib::COROUTINE,
        LuaOptions::new(),
    )
    .unwrap();
    lua.set_memory_limit(lua.used_memory() + (8 << 20)).unwrap();
    lua.set_step_limit(Some(100_000));
    lua.load(
        r#"
        function fails() coroutine.yield(1) error("broken") end
        function spins() while true do end end
        function grows() local t = {} while true do t[#t + 1] = string.rep("x", 100000) end end
        "#,
    )
    .exec()
    .unwrap();
    let fails = lua
        .create_thread(lua.globals().get("fails").unwrap())
        .unwrap();
    assert_eq!(fails.resume::<i64>(()).unwrap(), 1);
    match fails.resume::<()>(()) {
        Err(Error::RuntimeError(msg)) => assert!(msg.ends_with("broken"), "{msg}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(fails.status(), ThreadStatus::Error);
    // The step limit holds per resume, and pcall inside cannot catch it.
    let spins = lua
        .create_thread(lua.globals().get("spins").unwrap())
        .unwrap();
    assert!(matches!(spins.resume::<()>(()), Err(Error::StepLimit)));
    let grows = lua
        .create_thread(lua.globals().get("grows").unwrap())
        .unwrap();
    assert!(matches!(grows.resume::<()>(()), Err(Error::MemoryError(_))));
    assert!(matches!(
        grows.resume::<()>(()),
        Err(Error::RuntimeError(msg)) if msg.contains("dead coroutine")
    ));
    // And then a normal call works.
    assert_eq!(lua.load("return 1 + 1").eval::<i64>().unwrap(), 2);
}

#[test]
fn a_thread_from_a_script_and_back() {
    use moonlet::ThreadStatus;
    let lua = Lua::new();
    let co: moonlet::Thread = lua
        .load("return coroutine.create(function(a, b) local c = coroutine.yield(a + b) return c * 2 end)")
        .eval()
        .unwrap();
    assert_eq!(co.resume::<i64>((1, 2)).unwrap(), 3);
    lua.globals().set("co", co.clone()).unwrap();
    assert_eq!(
        lua.load("return coroutine.status(co)")
            .eval::<String>()
            .unwrap(),
        "suspended"
    );
    assert_eq!(co.resume::<i64>(21).unwrap(), 42);
    assert_eq!(co.status(), ThreadStatus::Finished);
    assert_eq!(
        lua.load("return coroutine.status(co)")
            .eval::<String>()
            .unwrap(),
        "dead"
    );
}

// ---- more of mlua's shape: tables from and to the host, values ----

#[test]
fn tables_iterate_and_grow_from_the_host() {
    let lua = Lua::new();
    let t = lua
        .create_table_from([("a", 1), ("b", 2), ("c", 3)])
        .unwrap();
    let mut seen: Vec<(String, i64)> = t.pairs::<String, i64>().map(|p| p.unwrap()).collect();
    seen.sort();
    assert_eq!(seen, [("a".into(), 1), ("b".into(), 2), ("c".into(), 3)]);
    // Clearing entries while iterating is allowed, as with `next`.
    for pair in t.pairs::<String, i64>() {
        let (k, _) = pair.unwrap();
        t.raw_set(k, Value::Nil).unwrap();
    }
    assert_eq!(t.pairs::<Value, Value>().count(), 0);
    let seq = lua.create_sequence_from(["x", "y", "z"]).unwrap();
    let values: Vec<String> = seq
        .sequence_values::<String>()
        .map(|v| v.unwrap())
        .collect();
    assert_eq!(values, ["x", "y", "z"]);
    assert_eq!(seq.len().unwrap(), 3);
    seq.push("w").unwrap();
    assert_eq!(seq.raw_get::<String>(4).unwrap(), "w");
    assert!(seq.contains_key(1).unwrap() && !seq.contains_key(9).unwrap());
    // With metamethods: __len, __index, __newindex.
    let proxy: moonlet::Table = lua
        .load(
            r#"
            local store = {}
            return setmetatable({}, {
              __len = function() return #store end,
              __index = function(_, k) return store[k] end,
              __newindex = function(_, k, v) store[k] = v end,
            })
            "#,
        )
        .eval()
        .unwrap();
    proxy.push(10).unwrap();
    proxy.push(20).unwrap();
    assert_eq!(proxy.len().unwrap(), 2);
    assert!(proxy.contains_key(2).unwrap());
    assert_eq!(proxy.raw_len(), 0);
    assert_eq!(proxy.pairs::<Value, Value>().count(), 0);
    let sized = lua.create_table_with_capacity(8, 4).unwrap();
    assert_eq!(sized.len().unwrap(), 0);
    assert!(sized.is_empty() && proxy.is_empty() && !seq.is_empty());
    sized.push(1).unwrap();
    assert_eq!(sized.len().unwrap(), 1);
}

#[test]
fn a_chunk_runs_in_its_own_environment() {
    let lua = Lua::new();
    let env = lua.create_table().unwrap();
    env.set("base", 40).unwrap();
    lua.load("function add(n) return base + n end total = add(2)")
        .set_environment(env.clone())
        .exec()
        .unwrap();
    assert_eq!(env.get::<i64>("total").unwrap(), 42);
    assert!(lua.globals().get::<Value>("add").unwrap().is_nil());
    // A global the environment lacks is nil there, not the state's.
    lua.globals().set("secret", "s").unwrap();
    let seen: Value = lua
        .load("return secret")
        .set_environment(env)
        .eval()
        .unwrap();
    assert!(seen.is_nil());
}

#[test]
fn values_say_what_they_are() {
    let lua = Lua::new();
    let vals: moonlet::MultiValue = lua
        .load("return 1, 2.5, 3.0, 'txt', '\\255', true, {}, print, coroutine.create(print)")
        .eval()
        .unwrap();
    let v = vals.into_vec();
    assert_eq!(v[0].as_integer(), Some(1));
    assert_eq!(v[0].as_number(), None);
    assert_eq!(v[1].as_number(), Some(2.5));
    assert_eq!(v[1].as_i64(), None);
    assert_eq!(v[2].as_i64(), Some(3));
    assert_eq!(v[0].as_f64(), Some(1.0));
    assert_eq!(v[3].as_str(), Some("txt"));
    assert_eq!(v[4].as_str(), None);
    assert_eq!(
        v[4].as_string().map(|s| s.as_bytes().to_vec()),
        Some(vec![255])
    );
    assert_eq!(v[5].as_boolean(), Some(true));
    assert!(v[6].as_table().is_some() && v[6].is_table());
    assert!(v[7].as_function().is_some() && v[7].is_function());
    assert!(v[8].as_thread().is_some() && v[8].is_thread());
    assert!(v[0].is_integer() && v[1].is_number() && v[3].is_string() && v[5].is_boolean());
}

// ---- host functions' errors, as scripts and hosts see them ----

#[test]
fn host_argument_errors_read_as_c_luas() {
    let lua = Lua::new();
    let g = lua.globals();
    g.set("str", lua.create_function(|_, s: String| Ok(s)).unwrap())
        .unwrap();
    g.set(
        "pair",
        lua.create_function(|_, (s, n): (String, i64)| Ok(format!("{s}{n}")))
            .unwrap(),
    )
    .unwrap();
    g.set(
        "many",
        lua.create_function(|_, v: moonlet::Variadic<u8>| Ok(v.len()))
            .unwrap(),
    )
    .unwrap();
    let obj = lua.create_table().unwrap();
    obj.set(
        "scale",
        lua.create_function(|_, (_t, k): (moonlet::Table, f64)| Ok(k))
            .unwrap(),
    )
    .unwrap();
    g.set("obj", obj).unwrap();
    let cases = [
        (
            "str({})",
            "=s:1: bad argument #1 to 'str' (string expected, got table)",
        ),
        (
            "str()",
            "=s:1: bad argument #1 to 'str' (string expected, got no value)",
        ),
        (
            "str(nil)",
            "=s:1: bad argument #1 to 'str' (string expected, got nil)",
        ),
        (
            "pair('a', 1.5)",
            "=s:1: bad argument #2 to 'pair' (number has no integer representation)",
        ),
        (
            "pair('a', '2.5')",
            "=s:1: bad argument #2 to 'pair' (number has no integer representation)",
        ),
        (
            "pair('a', 'x')",
            "=s:1: bad argument #2 to 'pair' (number expected, got string)",
        ),
        (
            "pair('a')",
            "=s:1: bad argument #2 to 'pair' (number expected, got no value)",
        ),
        (
            "many(1, 2, 300)",
            "=s:1: bad argument #3 to 'many' (value out of range)",
        ),
        (
            "local f = str; f(true)",
            "=s:1: bad argument #1 to 'f' (string expected, got boolean)",
        ),
        (
            "obj:scale({})",
            "=s:1: bad argument #1 to 'scale' (number expected, got table)",
        ),
        (
            "obj.scale(5, 1)",
            "=s:1: bad argument #1 to 'scale' (table expected, got number)",
        ),
        (
            "obj.scale(obj, true)",
            "=s:1: bad argument #2 to 'scale' (number expected, got boolean)",
        ),
        // Parentheses keep the name, as in C Lua. No name at the call:
        // where it is found in the loaded modules, here the global `str`;
        // and pcall calling it gives no position.
        (
            "(str)({})",
            "=s:1: bad argument #1 to 'str' (string expected, got table)",
        ),
        (
            "(str or nil)({})",
            "=s:1: bad argument #1 to 'str' (string expected, got table)",
        ),
        (
            "error(select(2, pcall(str, {})), 0)",
            "bad argument #1 to 'str' (string expected, got table)",
        ),
    ];
    let check: moonlet::Function = lua
        .load("return function(src) return select(2, pcall(load(src, '=s'))) end")
        .eval()
        .unwrap();
    for (src, want) in cases {
        let got: Value = check.call(src).unwrap();
        let got = got
            .as_string()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        let want = want.replacen("=s:", "s:", 1);
        assert_eq!(got, want, "{src}");
    }
    // Uncaught, the host gets the same message as a runtime error.
    match lua.load("str({})").set_name("=main").exec() {
        Err(Error::RuntimeError(m)) => {
            assert_eq!(
                m,
                "main:1: bad argument #1 to 'str' (string expected, got table)"
            )
        }
        other => panic!("{other:?}"),
    }
}

/// A function its caller did not name is named, as C Lua names it, by
/// where it is found in the loaded modules: `Lua::loaded`, the table
/// `package.loaded` is in C Lua. "module.field", or "field" for `_G`;
/// raw and one level deep; '?' when it is nowhere.
#[test]
fn functions_are_named_by_the_loaded_modules() {
    let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
    let loaded = lua.loaded().unwrap();
    let registry: Table = lua
        .load("return debug.getregistry()._LOADED")
        .eval()
        .unwrap();
    assert_eq!(loaded, registry);
    assert!(loaded.get::<Value>("string").unwrap().is_table());
    let f = lua.create_function(|_, s: String| Ok(s)).unwrap();
    let message = lua
        .load("local f = ... return select(2, pcall(f, {}))")
        .into_function()
        .unwrap();
    let name_of = |f: &Function| -> String {
        let m: String = message.call(f).unwrap();
        m.split('\'').nth(1).unwrap_or_default().to_string()
    };
    assert_eq!(name_of(&f), "?");
    let module = lua.create_table().unwrap();
    module.set("f", &f).unwrap();
    loaded.set("mod", &module).unwrap();
    assert_eq!(name_of(&f), "mod.f");
    loaded.set("mod", Value::Nil).unwrap();
    loaded.set("a.b", &module).unwrap();
    assert_eq!(name_of(&f), "a.b.f");
    loaded.set("a.b", Value::Nil).unwrap();
    lua.globals().set("g", &f).unwrap();
    assert_eq!(name_of(&f), "g");
    lua.globals().set("g", Value::Nil).unwrap();
    // Not raw, or deeper than a module's fields: not found.
    lua.load("local f = ... debug.getregistry()._LOADED.deep = {inner = {f = f}}")
        .call::<()>(&f)
        .unwrap();
    assert_eq!(name_of(&f), "?");
    // A library function moved is named where it is now.
    lua.load("string.rep2, string.rep = string.rep, nil")
        .exec()
        .unwrap();
    let m: String = lua
        .load("return select(2, pcall(string.rep2))")
        .eval()
        .unwrap();
    assert_eq!(
        m,
        "bad argument #1 to 'string.rep2' (string expected, got no value)"
    );
    // A `_LOADED` that is not a table is replaced by a new one.
    lua.load("debug.getregistry()._LOADED = 5").exec().unwrap();
    let fresh = lua.loaded().unwrap();
    assert_eq!(fresh.pairs::<Value, Value>().count(), 0);
    let again: Table = lua
        .load("return debug.getregistry()._LOADED")
        .eval()
        .unwrap();
    assert_eq!(fresh, again);
}

/// The search walks every loaded module, `_G` with every global a script
/// made among them: it is charged against the step limit.
#[test]
fn naming_a_function_is_charged() {
    let errors = |globals: usize| {
        let lua = Lua::new();
        lua.load("for i = 1, ... do _G['g' .. i] = i end")
            .call::<()>(globals)
            .unwrap();
        lua.set_step_limit(Some(200_000));
        // A function found nowhere: every module is walked to the end.
        lua.load("local f = string.rep string.rep = nil for _ = 1, 1000 do pcall(f) end")
            .exec()
    };
    errors(0).unwrap();
    assert!(matches!(errors(100_000), Err(Error::StepLimit)));
}

#[test]
fn host_errors_reach_scripts_as_their_message_and_hosts_unchanged() {
    #[derive(Debug)]
    struct Busy;
    impl std::fmt::Display for Busy {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("line busy")
        }
    }
    impl std::error::Error for Busy {}
    let lua = Lua::new();
    let g = lua.globals();
    g.set(
        "fail",
        lua.create_function(|_, ()| -> moonlet::Result<()> { Err(Error::runtime("boom")) })
            .unwrap(),
    )
    .unwrap();
    g.set(
        "busy",
        lua.create_function(|_, ()| -> moonlet::Result<()> { Err(Error::external(Busy)) })
            .unwrap(),
    )
    .unwrap();
    g.set(
        "nested",
        lua.create_function(|lua, ()| lua.load("error('inner')").set_name("=in").exec())
            .unwrap(),
    )
    .unwrap();
    // A result that does not convert is the conversion's error, not an
    // argument's.
    match lua.load("return {}").eval::<(String, i64)>() {
        Err(Error::FromLuaConversionError { from: "table", .. }) => {}
        other => panic!("{other:?}"),
    }
    let seen: Vec<String> = lua
        .load(
            r#"local r = {}
               for _, f in ipairs{fail, busy, nested} do r[#r + 1] = select(2, pcall(f)) end
               return table.unpack(r)"#,
        )
        .eval::<moonlet::Variadic<String>>()
        .unwrap()
        .0;
    assert_eq!(seen, ["boom", "line busy", "in:1: inner"]);
    match lua.load("busy()").exec() {
        Err(Error::External(e)) => assert!(e.downcast_ref::<Busy>().is_some()),
        other => panic!("{other:?}"),
    }
    match lua.load("fail()").exec() {
        Err(Error::RuntimeError(m)) => assert_eq!(m, "boom"),
        other => panic!("{other:?}"),
    }
}

// ---- the host's own calls into Lua code obey the limits ----

#[test]
fn metamethods_run_by_host_calls_obey_the_step_limit() {
    let lua = Lua::new();
    lua.set_step_limit(Some(100_000));
    let t: moonlet::Table = lua
        .load(
            "return setmetatable({}, {
               __index = function() while true do end end,
               __newindex = function() while true do end end,
               __len = function() while true do end end,
             })",
        )
        .eval()
        .unwrap();
    assert!(matches!(t.get::<Value>("x"), Err(Error::StepLimit)));
    assert!(matches!(t.set("x", 1), Err(Error::StepLimit)));
    assert!(matches!(t.len(), Err(Error::StepLimit)));
    assert!(matches!(t.contains_key("x"), Err(Error::StepLimit)));
    assert!(matches!(t.push(1), Err(Error::StepLimit)));
    // Raw access runs no Lua and works.
    t.raw_set("x", 1).unwrap();
    assert_eq!(t.raw_get::<i64>("x").unwrap(), 1);
    // The state is fine afterwards.
    assert_eq!(lua.load("return 1 + 1").eval::<i64>().unwrap(), 2);
}

#[test]
fn pairs_survives_removals_during_iteration() {
    let lua = Lua::new();
    let t: moonlet::Table = lua
        .load("local t = {} for i = 1, 100 do t['k' .. i] = i t[i] = i end return t")
        .eval()
        .unwrap();
    let mut seen = 0;
    for pair in t.pairs::<Value, i64>() {
        let (k, _) = pair.unwrap();
        // Removing the current key (and others) while iterating, as `next`
        // allows.
        t.raw_set(k, Value::Nil).unwrap();
        seen += 1;
    }
    assert_eq!(seen, 200);
    assert!(t.is_empty());
}

#[test]
fn catastrophic_pattern_backtracking_stops_at_the_step_limit() {
    let lua = Lua::new();
    lua.set_step_limit(Some(1_000_000));
    let start = std::time::Instant::now();
    // Exponential in C Lua: each 'a*' may take any share of the a's.
    let err = lua
        .load("return pcall(string.find, string.rep('a', 40), string.rep('a*', 30) .. 'b')")
        .exec()
        .unwrap_err();
    assert!(matches!(err, Error::StepLimit), "{err:?}");
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    // A bounded search runs to its end.
    lua.set_step_limit(Some(10_000_000));
    let found: Option<i64> = lua
        .load("return (string.find(string.rep('a', 10), string.rep('a*', 3) .. 'b'))")
        .eval()
        .unwrap();
    assert_eq!(found, None);
}

#[test]
fn pattern_matching_counts_against_the_step_limit_over_many_calls() {
    // 10,000 places to try in each call, none of them a match.
    for search in ["s:find(p)", "s:match(p)", "s:gmatch(p)()", "s:gsub(p, '')"] {
        let lua = Lua::new();
        lua.set_step_limit(Some(500_000));
        let err = lua
            .load(format!(
                "local s, p = string.rep('a', 10000), '[b]'
                 for i = 1, 100 do local _ = {search} end"
            ))
            .exec()
            .unwrap_err();
        assert!(matches!(err, Error::StepLimit), "{search}: {err:?}");
    }
}

#[test]
fn too_many_results_for_the_resumer_are_an_error_resume_returns() {
    // A coroutine's results that its resumer's stack cannot take: as C
    // Lua, `resume` returns false and a message, and a `wrap` function
    // raises it; the script goes on.
    let lua = Lua::new();
    let out: (bool, String, String, bool, String) = lua
        .load(
            r#"
            -- The resumer holds half a million values, and gets 600,000.
            -- (Not a tail call, which would drop the values first.)
            local function holding(f, ...) local a, b = f() return a, b end
            local co = coroutine.create(function() return table.unpack({}, 1, 600000) end)
            local r, msg = holding(function() return coroutine.resume(co) end, table.unpack({}, 1, 500000))
            local w = coroutine.wrap(function() return table.unpack({}, 1, 600000) end)
            local ok, e = holding(function() return pcall(w) end, table.unpack({}, 1, 500000))
            return r, msg, coroutine.status(co), ok, e
            "#,
        )
        .eval()
        .unwrap();
    assert_eq!(
        out,
        (
            false,
            "too many results to resume".into(),
            "dead".into(),
            false,
            "too many results to resume".into()
        )
    );
}

// ---- what a library outside the engine needs to be as safe as its own ----

/// `work(n)` charges `n` steps, as a host library charges its work;
/// `ignore(n)` charges them and drops the error.
fn with_work(lua: &Lua) {
    let work = lua
        .create_function(|lua, n: u64| lua.charge_steps(n))
        .unwrap();
    let ignore = lua
        .create_function(|lua, n: u64| {
            let _ = lua.charge_steps(n);
            Ok(())
        })
        .unwrap();
    lua.globals().set("work", work).unwrap();
    lua.globals().set("ignore", ignore).unwrap();
}

#[test]
fn a_host_function_charges_its_work_against_the_step_limit() {
    let lua = state();
    lua.set_step_limit(Some(10_000));
    with_work(&lua);
    let lines = with_log(&lua);
    lua.load("for i = 1, 9 do work(1000) end").exec().unwrap();
    let err = lua.load("work(20000)").exec().unwrap_err();
    assert!(matches!(err, Error::StepLimit), "{err:?}");
    // pcall cannot catch it.
    let err = lua
        .load("pcall(work, 20000) pcall(function() work(20000) end) log('caught')")
        .exec()
        .unwrap_err();
    assert!(matches!(err, Error::StepLimit), "{err:?}");
    // Ignored, the steps stay spent: the script stops as the host
    // function returns.
    let err = lua.load("ignore(20000) log('after')").exec().unwrap_err();
    assert!(matches!(err, Error::StepLimit), "{err:?}");
    assert!(lines.borrow().is_empty(), "{:?}", lines.borrow());
    // The next call has the whole limit again.
    lua.load("work(9000)").exec().unwrap();
}

#[test]
fn charging_steps_costs_nothing_without_a_limit_or_a_call() {
    let lua = state();
    lua.set_step_limit(None);
    with_work(&lua);
    lua.load("for i = 1, 3 do work(math.maxinteger) end")
        .exec()
        .unwrap();
    // Between calls nothing runs, so nothing is charged.
    lua.set_step_limit(Some(1000));
    lua.charge_steps(u64::MAX).unwrap();
    lua.load("local x = 0 for i = 1, 100 do x = x + i end")
        .exec()
        .unwrap();
}

#[test]
fn a_host_function_s_steps_end_a_slice_of_a_pausable_call() {
    for limit in [None, Some(1_000_000)] {
        let lua = Lua::new();
        lua.set_step_limit(limit);
        with_work(&lua);
        let f: Function = lua
            .load("return function() for i = 1, 3 do work(150) end return 'done' end")
            .eval()
            .unwrap();
        let mut call = f.start(()).unwrap();
        let mut pauses = 0;
        loop {
            match call.resume((), Some(100)).unwrap() {
                moonlet::Poll::Paused => pauses += 1,
                moonlet::Poll::Done(_) => break,
                moonlet::Poll::Yielded(_) => panic!("it does not yield"),
            }
            assert!(pauses < 10);
        }
        assert_eq!(pauses, 3, "{limit:?}");
    }
}

#[test]
fn limits_a_host_function_returns_act_as_the_engine_s_own() {
    let lua = state();
    let oom = lua
        .create_function(|_, ()| -> moonlet::Result<()> {
            Err(Error::MemoryError("the host ran out".into()))
        })
        .unwrap();
    let oos = lua
        .create_function(|_, ()| -> moonlet::Result<()> { Err(Error::StepLimit) })
        .unwrap();
    lua.globals().set("oom", oom).unwrap();
    lua.globals().set("oos", oos).unwrap();
    let r: (bool, String, bool, String) = lua
        .load("local a, b = pcall(oom) local c, d = pcall(string.rep, 'x', 1 << 25) return a, b, c, d")
        .eval()
        .unwrap();
    assert!(!r.2);
    assert_eq!((r.0, r.1), (r.2, r.3));
    let err = lua.load("pcall(oos)").exec().unwrap_err();
    assert!(matches!(err, Error::StepLimit), "{err:?}");
}

#[test]
fn a_buffer_counts_against_the_memory_limit() {
    let lua = state();
    lua.gc_collect().unwrap();
    let before = lua.used_memory();
    let seen = |lua: &Lua| {
        lua.load("return collectgarbage('count') * 1024")
            .eval::<f64>()
            .unwrap()
    };
    let seen_before = seen(&lua);
    let mut b = lua.create_buffer().unwrap();
    b.push(&[b'x'; 100_000]).unwrap();
    assert_eq!(b.len(), 100_000);
    assert!(lua.used_memory() >= before + 100_000);
    // A script sees it too.
    assert!(seen(&lua) >= seen_before + 100_000.0);
    drop(b);
    assert!(lua.used_memory() < before + 50_000);

    // Rather than pass the limit, a push fails and leaves the bytes as
    // they were.
    lua.set_memory_limit(lua.used_memory() + 50_000).unwrap();
    let mut b = lua.create_buffer().unwrap();
    b.push(b"abc").unwrap();
    let e = b.push(&[0; 100_000]).unwrap_err();
    assert!(matches!(e, Error::MemoryError(_)), "{e:?}");
    assert_eq!(b.as_bytes(), b"abc");
    b.push(&[b'y'; 10_000]).unwrap();
    let s = b.take_string().unwrap();
    assert_eq!(s.as_bytes().len(), 10_003);
    assert!(s.as_bytes().starts_with(b"abcy"));
    assert!(b.is_empty());
    b.push(b"again").unwrap();
    b.truncate(3);
    assert_eq!(b.take_string().unwrap(), "aga");
    b.push(b"x").unwrap();
    b.clear();
    assert_eq!(b.len(), 0);
}

#[test]
fn a_buffer_s_string_needs_room_of_its_own() {
    let lua = state();
    lua.gc_collect().unwrap();
    lua.set_memory_limit(lua.used_memory() + 150_000).unwrap();
    let mut b = lua.create_buffer().unwrap();
    b.push(&[b'y'; 100_000]).unwrap();
    let e = b.take_string().unwrap_err();
    assert!(matches!(e, Error::MemoryError(_)), "{e:?}");
    assert_eq!(b.len(), 100_000);
}

#[test]
fn a_buffer_charges_a_step_for_each_kb() {
    let lua = state();
    lua.set_step_limit(Some(1_000));
    let build = lua
        .create_function(|lua, kb: usize| {
            let mut b = lua.create_buffer()?;
            for _ in 0..kb {
                b.push(&[b'z'; 1024])?;
            }
            b.take_string()
        })
        .unwrap();
    let bytes = lua
        .create_function(|lua, n: usize| {
            let mut b = lua.create_buffer()?;
            for _ in 0..n {
                b.push(b"z")?;
            }
            Ok(b.len())
        })
        .unwrap();
    lua.globals().set("build", build).unwrap();
    lua.globals().set("bytes", bytes).unwrap();
    let n: i64 = lua
        .load("return #build(100) + bytes(100000)")
        .eval()
        .unwrap();
    assert_eq!(n, 202_400);
    let err = lua.load("build(5000)").exec().unwrap_err();
    assert!(matches!(err, Error::StepLimit), "{err:?}");
    let err = lua.load("bytes(5000000)").exec().unwrap_err();
    assert!(matches!(err, Error::StepLimit), "{err:?}");
}

#[test]
fn a_buffer_freed_with_the_function_that_held_it_gives_its_memory_back() {
    let lua = state();
    lua.gc_collect().unwrap();
    let before = lua.used_memory();
    {
        let mut b = lua.create_buffer().unwrap();
        b.push(&[1; 200_000]).unwrap();
        let held = RefCell::new(b);
        let f = lua
            .create_function(move |_, ()| Ok(held.borrow().len()))
            .unwrap();
        lua.globals().set("f", f).unwrap();
        let n: usize = lua.load("return f()").eval().unwrap();
        assert_eq!(n, 200_000);
        lua.globals().set("f", Value::Nil).unwrap();
    }
    assert!(lua.used_memory() >= before + 200_000);
    // The collector frees the function, and the buffer with it.
    lua.gc_collect().unwrap();
    lua.gc_collect().unwrap();
    assert!(
        lua.used_memory() < before + 100_000,
        "{} {}",
        before,
        lua.used_memory()
    );
}

#[test]
fn a_buffer_whose_state_is_gone_holds_nothing() {
    let lua = Lua::new();
    let mut b = lua.create_buffer().unwrap();
    b.push(b"abc").unwrap();
    drop(lua);
    assert!(matches!(b.push(b"d"), Err(Error::StateUnavailable(_))));
    assert!(b.as_bytes().is_empty());
    assert_eq!(b.len(), 0);
    assert!(matches!(b.take_string(), Err(Error::StateUnavailable(_))));
}

#[test]
fn metatables_are_read_and_set_raw() {
    let lua = Lua::new();
    let lines = with_log(&lua);
    let t = lua.create_table().unwrap();
    assert!(t.metatable().unwrap().is_none());
    let mt = lua.create_table().unwrap();
    mt.set("__index", lua.create_table_from([("x", 1)]).unwrap())
        .unwrap();
    t.set_metatable(Some(mt.clone())).unwrap();
    assert!(t.metatable().unwrap() == Some(mt.clone()));
    assert_eq!(t.get::<i64>("x").unwrap(), 1);
    t.set_metatable(None).unwrap();
    assert!(t.metatable().unwrap().is_none());

    // A protected metatable: the script sees its field, the host the
    // table, and the host may change it.
    let p: Table = lua
        .load("p = setmetatable({}, {__metatable = 'locked'}) return p")
        .eval()
        .unwrap();
    let field: String = p.metatable().unwrap().unwrap().get("__metatable").unwrap();
    assert_eq!(field, "locked");
    p.set_metatable(None).unwrap();
    assert!(
        lua.load("return getmetatable(p) == nil")
            .eval::<bool>()
            .unwrap()
    );

    // `__gc` counts as with `setmetatable`.
    let gc: Table = lua
        .load("return {__gc = function() log('collected') end}")
        .eval()
        .unwrap();
    lua.create_table().unwrap().set_metatable(Some(gc)).unwrap();
    lua.load("collectgarbage()").exec().unwrap();
    assert_eq!(*lines.borrow(), ["collected"]);

    let other = Lua::new();
    let foreign = other.create_table().unwrap();
    let e = t.set_metatable(Some(foreign)).unwrap_err();
    assert!(matches!(e, Error::StateUnavailable(_)), "{e:?}");
}

#[test]
fn handles_are_equal_when_they_hold_the_same_object() {
    use moonlet::Thread;
    let lua = Lua::new();
    assert!(lua.globals() == lua.globals());
    let a = lua.create_table().unwrap();
    let b = lua.create_table().unwrap();
    assert!(a != b);
    lua.globals().set("a", a.clone()).unwrap();
    let again: Table = lua.globals().get("a").unwrap();
    assert!(again == a);
    // `__eq` is not asked.
    let (x, y): (Table, Table) = lua
        .load("local mt = {__eq = function() return true end} return setmetatable({}, mt), setmetatable({}, mt)")
        .eval()
        .unwrap();
    assert!(x != y);
    let f: Function = lua.load("return print").eval().unwrap();
    let g: Function = lua.globals().get("print").unwrap();
    let h: Function = lua.globals().get("type").unwrap();
    assert!(f == g && f != h);
    let co: Thread = lua
        .load("co = coroutine.create(print) return co")
        .eval()
        .unwrap();
    let co2: Thread = lua.globals().get("co").unwrap();
    let co3: Thread = lua.load("return coroutine.create(print)").eval().unwrap();
    assert!(co == co2 && co != co3);
    let other = Lua::new();
    assert!(other.globals() != lua.globals());
    // With the state gone, only clones of one handle are equal.
    let kept = a.clone();
    drop(lua);
    assert!(kept == a && again != a);
}

#[test]
fn a_host_function_raises_errors_with_its_caller_s_position() {
    let lua = Lua::new();
    let fail = lua
        .create_function(|lua, ()| -> moonlet::Result<()> {
            Err(lua.error_with_position("bad thing"))
        })
        .unwrap();
    lua.globals().set("fail", fail).unwrap();
    let out: (String, String, String, String) = lua
        .load(
            "local _, a = pcall(function()\n\
             \x20 fail()\n\
             end)\n\
             local _, b = pcall(function()\n\
             \x20 error('bad thing')\n\
             end)\n\
             local _, c = pcall(fail)\n\
             local _, d = coroutine.resume(coroutine.create(function()\n\
             \n\
             \x20 fail() end))\n\
             return a, b, c, d",
        )
        .set_name("=t")
        .eval()
        .unwrap();
    assert_eq!(
        out,
        (
            "t:2: bad thing".into(),
            "t:5: bad thing".into(),
            "bad thing".into(),
            "t:10: bad thing".into()
        )
    );
    let e = lua.load("\nfail()").set_name("=u").exec().unwrap_err();
    assert!(
        matches!(&e, Error::RuntimeError(m) if m == "u:2: bad thing"),
        "{e:?}"
    );
    // With no Lua code calling, the message alone.
    let e = lua.error_with_position("alone");
    assert!(
        matches!(&e, Error::RuntimeError(m) if m == "alone"),
        "{e:?}"
    );
}

#[test]
fn numbers_are_written_as_string_format_writes_them() {
    use moonlet::number::format_g;
    let lua = Lua::new();
    let values = [
        0.0,
        -0.0,
        0.1,
        1.0 / 3.0,
        0.5,
        2.5,
        100.0,
        12345.678,
        1e-5,
        1e15,
        1e16,
        123456789012345678.0,
        5e-324,
        f64::MIN_POSITIVE,
        f64::MAX,
        -7.25e-300,
    ];
    for x in values {
        lua.globals().set("x", x).unwrap();
        for p in [0, 1, 6, 14, 17, 40] {
            let theirs: String = lua
                .load(format!("return string.format('%.{p}g', x)"))
                .eval()
                .unwrap();
            assert_eq!(format_g(x, p), theirs, "{x:e} {p}");
        }
    }
    assert_eq!(format_g(f64::INFINITY, 14), "inf");
    assert_eq!(format_g(f64::NEG_INFINITY, 14), "-inf");
    assert_eq!(format_g(f64::NAN, 14), "nan");
    assert_eq!(format_g(-f64::NAN, 14), "-nan");
    // Every digit there is, however many are asked for.
    assert_eq!(
        format_g(0.1, usize::MAX),
        "0.1000000000000000055511151231257827021181583404541015625"
    );
}

/// A state whose garbage (a 1 MB string, the collector stopped) fills it
/// to 64 KB below its memory limit, a global `source` that needs more than
/// that to compile (about 200 KB), and `script` compiled before the limit
/// was set.
fn full_of_garbage(script: &str) -> (Lua, Function) {
    let lua = Lua::new();
    lua.globals().set("source", "x = 1\n".repeat(400)).unwrap();
    let f = lua.load(script).into_function().unwrap();
    lua.load("collectgarbage('stop') garbage = string.rep('x', 1 << 20) garbage = nil")
        .exec()
        .unwrap();
    assert!(lua.used_memory() > 1 << 20);
    lua.set_memory_limit(lua.used_memory() + (64 << 10))
        .unwrap();
    (lua, f)
}

#[test]
fn a_coroutine_keeps_its_error_while_growing_the_traceback() {
    let lua = Lua::new();
    let tight = lua
        .create_function(|lua, ()| lua.set_memory_limit(lua.used_memory()))
        .unwrap();
    lua.globals().set("tight", tight).unwrap();
    let result = lua
        .load(
            "collectgarbage('stop')
             local co = coroutine.create(function()
                 string.rep('x', 10000)
                 tight()
                 error('mine')
             end)
             return coroutine.resume(co)",
        )
        .set_name("=co")
        .eval::<(bool, String)>()
        .unwrap();
    assert_eq!(result, (false, "co:5: mine".to_string()));
}

#[test]
fn memory_errors_bypass_message_handlers() {
    let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
    lua.set_memory_limit(1 << 20).unwrap();
    lua.load(
        "function oom() return string.rep('x', 1 << 30) end
         function fail() error('mine', 0) end
         function handle() ran = true return 'handled' end",
    )
    .exec()
    .unwrap();
    for call in [
        "xpcall(oom, handle)",
        "xpcall(oom, debug.traceback)",
        "xpcall(fail, oom)",
        "coroutine.wrap(function() return xpcall(oom, handle) end)()",
        "xpcall(coroutine.wrap(oom), handle)",
        "select(2, assert(xpcall(function() return xpcall(oom, handle) end, handle)))",
    ] {
        let result = lua
            .load(format!(
                "ran = false local ok, e = {call} return ok, e, ran"
            ))
            .eval::<(bool, String, bool)>()
            .unwrap_or_else(|err| panic!("{call}: {err}"));
        assert_eq!(result, (false, "not enough memory".into(), false), "{call}");
    }
}

#[test]
fn a_host_memory_error_bypasses_the_handler() {
    let lua = Lua::new();
    let oom = lua
        .create_function(|_, ()| -> moonlet::Result<()> { Err(Error::MemoryError("host".into())) })
        .unwrap();
    lua.globals().set("oom", oom).unwrap();
    let r = lua
        .load("return xpcall(oom, function() return 'handled' end)")
        .eval::<(bool, String)>()
        .unwrap();
    assert_eq!(r, (false, "not enough memory".into()));
}

#[test]
fn memory_errors_building_a_message_bypass_the_handler() {
    let lua = Lua::new();
    let fail = lua
        .create_function(|_, ()| -> moonlet::Result<()> {
            Err(Error::RuntimeError("x".repeat(1 << 20)))
        })
        .unwrap();
    lua.globals().set("fail", fail).unwrap();
    lua.set_memory_limit(1 << 20).unwrap();
    let result = lua
        .load("return xpcall(fail, function() return 'handled' end)")
        .eval::<(bool, String)>()
        .unwrap();
    assert_eq!(result, (false, "not enough memory".into()));
}

#[test]
fn xpcall_returns_the_memory_error_if_its_handler_cannot_start() {
    for depth in [0, 60] {
        let mut refused = 0;
        let mut handled = 0;
        for room in (0..=40_000).step_by(16) {
            let lua = Lua::new_with(StdLib::NONE, LuaOptions::new()).unwrap();
            let run: Function = lua
                .load(
                    "local ran = 0
                     local function f(n)
                         if n == 0 then error('boom', 0) end
                         f(n-1)
                     end
                     local function handler(e)
                         ran = ran + 1
                         return 'handled ' .. e
                     end
                     return function(n)
                         local ok, e = xpcall(f, handler, n)
                         return ok, e, ran
                     end",
                )
                .eval()
                .unwrap();
            lua.gc_collect().unwrap();
            lua.set_memory_limit(lua.used_memory() + room).unwrap();
            match run.call::<(bool, String, i64)>(depth) {
                // The outer call itself may have no room.
                Err(Error::MemoryError(_)) => {}
                Ok((false, e, 0)) if e == "not enough memory" => refused += 1,
                Ok((false, e, 1)) if e == "handled boom" => handled += 1,
                // The handler started and ran out of memory.
                Ok((false, e, 1)) if e == "not enough memory" => {}
                other => panic!("depth {depth}, room {room}: {other:?}"),
            }
        }
        assert!(refused > 0 && handled > 0, "depth {depth}");
    }
}

#[test]
fn deferred_calls_collect_before_failing() {
    let failures = [
        ("", "string.rep, 'x', 1 << 20"),
        ("", "coroutine.wrap(string.rep), 'x', 1 << 20"),
        (
            "local h = string.rep('x', 1 << 19) local parts = {h, h}",
            "table.concat, parts",
        ),
    ]
    .map(|(setup, call)| {
        let lua = Lua::new();
        lua.set_memory_limit(8 << 20).unwrap();
        lua.load(format!(
            "collectgarbage('stop')
             {setup}
             local failures = 0
             for i = 1, 200 do
                 local ok, s = pcall({call})
                 if not ok then failures = failures + 1
                 else assert(#s == 1 << 20) end
             end
             return failures"
        ))
        .eval::<i64>()
        .unwrap()
    });
    assert_eq!(failures, [0; 3]);
}

#[test]
fn resumed_libraries_collect_without_repeating_callbacks() {
    let results = [
        "string.gsub, 'x', 'x', piece",
        "coroutine.wrap(string.gsub), 'x', 'x', piece",
        "string.format, '%s', setmetatable({}, {__tostring = piece})",
        "table.concat, setmetatable({}, {__index = piece}), '', 1, 1",
    ]
    .map(|call| {
        let lua = Lua::new();
        lua.set_memory_limit(8 << 20).unwrap();
        lua.load(format!(
            "collectgarbage('stop')
             local text = string.rep('x', 1 << 20)
             local calls, failures = 0, 0
             local function piece() calls = calls + 1 return text end
             for i = 1, 200 do
                 local ok, s = pcall({call})
                 if not ok then failures = failures + 1
                 else assert(s == text) end
             end
             return calls, failures"
        ))
        .eval::<(i64, i64)>()
        .unwrap()
    });
    assert_eq!(results, [(200, 0); 4]);
}

#[test]
fn compiling_collects_garbage_before_it_runs_out_of_memory() {
    let (lua, _) = full_of_garbage("");
    let source: String = lua.globals().get("source").unwrap();
    lua.load(&source).exec().unwrap();
    assert_eq!(lua.globals().get::<i64>("x").unwrap(), 1);
}

#[test]
fn a_script_s_load_collects_garbage_before_it_runs_out_of_memory() {
    let (_lua, f) = full_of_garbage("local f = assert(load(source)) f() return x");
    assert_eq!(f.call::<i64>(()).unwrap(), 1);
}

#[test]
fn load_from_a_reader_calls_it_once_through_when_memory_runs_out() {
    // The reader gives the 2,400 bytes in pieces of 256, then "": read
    // twice, the second load would see an empty chunk.
    let (_lua, f) = full_of_garbage(
        "local at, calls = 1, 0
         local f = assert(load(function()
             calls = calls + 1
             local piece = source:sub(at, at + 255)
             at = at + 256
             return piece
         end))
         f()
         return calls, x",
    );
    let (calls, x): (i64, i64) = f.call(()).unwrap();
    assert_eq!(x, 1);
    assert_eq!(calls, 11);
}

#[test]
fn a_load_that_runs_out_of_memory_pays_for_its_collection() {
    // 32 MB held, so each collection costs 32,768 steps. The source never
    // fits: 30 failed loads fit in the limit if the collection is free, 12
    // when it is paid for.
    let lua = Lua::new();
    lua.globals().set("source", "x = 1\n".repeat(4000)).unwrap();
    lua.globals().set("n", 0).unwrap();
    let f = lua
        .load("while true do pcall(load, source) n = n + 1 end")
        .into_function()
        .unwrap();
    lua.load("held = string.rep('x', 32 << 20)").exec().unwrap();
    lua.set_memory_limit(lua.used_memory() + (16 << 10))
        .unwrap();
    lua.set_step_limit(Some(1_000_000));
    let e = f.call::<()>(()).unwrap_err();
    assert!(matches!(e, Error::StepLimit), "{e:?}");
    let n: i64 = lua.globals().get("n").unwrap();
    assert!(n > 0 && n < 20, "{n} loads");
}

/// A script whose `f(n)` must give `right` for every `n`, though memory
/// runs out on the way. It calls `tight()` where that is to begin: 100 KB
/// of garbage, the collector stopped, and the limit `room` bytes above
/// what the state holds then. So the next thing that takes more runs out,
/// and a collection makes the room for it: all of it, or with `tight(need)`
/// for `need` and `room` bytes. After `full()` there is no garbage, and no
/// room for more than 1000 bytes.
struct Tight {
    what: &'static str,
    right: &'static str,
    room: usize,
    ns: std::ops::Range<i64>,
    script: &'static str,
}

/// What every `Tight` script starts with. `down(n, g)` calls `g` from `n`
/// calls deep: so over a few `n` the place where the stack has to grow
/// moves through `g` and what it calls, a few slots at a time. `place(n,
/// g)` moves it one slot at a time, for a `g` with `...`.
const DOWN: &str = "local tight, full, loose, tostring = tight, full, loose, tostring
    local function down(n, g)
        if n == 0 then local r = g() return r end
        local r = down(n - 1, g)
        return r
    end
    local function place(n, g)
        return down(n // 3, function() return g(table.unpack({1, 2}, 1, n % 3)) end)
    end
    local function last(...) return select(-2, ...) end
    local closed = 0
    local C = setmetatable({}, {__close = function() closed = closed + 1 end})
";

impl Tight {
    /// The results that are not `right`, each with its `n`.
    fn wrong(&self) -> Vec<String> {
        let names = |p: &str, n: usize| (1..=n).map(|i| format!("{p}{i}")).collect::<Vec<_>>();
        // Registers that nothing uses; sixty arguments; and as many as the
        // compiler takes, so that a call after them has the last registers.
        let script = format!("{DOWN}{}", self.script)
            .replace("PAD", &format!("local {}", names("r", 30).join(",")))
            .replace("SIXTY", &format!("'{}'", names("q", 60).join("','")))
            .replace("MOST", &format!("local {}", names("m", 180).join(",")));
        let script = (1..80)
            .rev()
            .map(|n| script.replace("REST", &vec!["0"; n].join(",")))
            .find(|s| Lua::new().load(s).into_function().is_ok())
            .unwrap();
        let mut wrong = Vec::new();
        for n in self.ns.clone() {
            let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
            let room = self.room;
            let tight = lua.create_function(move |lua, need: Option<usize>| {
                if need.is_some() {
                    lua.gc_collect()?;
                }
                let before = lua.used_memory();
                for i in 0..100 {
                    lua.create_string("g".repeat(1000 + i))?;
                }
                // Making this one lets go of the last string.
                lua.create_table()?;
                let held = need.map_or(lua.used_memory(), |need| before + need);
                lua.set_memory_limit(held + room)
            });
            lua.globals().set("tight", tight.unwrap()).unwrap();
            let full = lua.create_function(|lua, ()| {
                lua.gc_collect()?;
                lua.set_memory_limit(lua.used_memory() + 1000)
            });
            lua.globals().set("full", full.unwrap()).unwrap();
            let loose = lua.create_function(|lua, ()| lua.set_memory_limit(0));
            lua.globals().set("loose", loose.unwrap()).unwrap();
            lua.set_step_limit(Some(2_000_000));
            lua.load("collectgarbage('stop')").exec().unwrap();
            let f: Function = lua.load(&script).eval().unwrap();
            let got = match f.call::<String>(n) {
                Ok(s) if s == self.right => continue,
                Ok(s) => s,
                Err(e) => format!("{e}"),
            };
            let got = got.lines().next().unwrap_or("").to_string();
            wrong.push(format!("{}, n {n}: {got}", self.what));
        }
        wrong
    }
}

const TIGHT: &[Tight] = &[
    Tight {
        what: "load keeps the reader and environment across a collection",
        right: "42 2",
        room: 3000,
        ns: 0..1,
        script: "local piece = 'return a' .. string.rep(' ', 8192)
            return function()
                local calls = 0
                local f = assert(load(function()
                    calls = calls + 1
                    if calls == 1 then
                        assert(debug.setlocal(2, 1, nil))
                        assert(debug.setlocal(2, 4, nil))
                        tight()
                        return piece
                    end
                end, 'reader', 't', {a = 42}))
                return f() .. ' ' .. calls
            end",
    },
    Tight {
        what: "gsub keeps the replacement across a collection",
        right: "16385 2",
        room: 3000,
        ns: 0..1,
        script: "local text = string.rep('z', 8192)
            return function()
                local calls = 0
                local s = string.gsub('x y', '%w', function()
                    calls = calls + 1
                    assert(debug.setlocal(2, 3, nil))
                    if calls == 1 then tight() end
                    return text
                end)
                return #s .. ' ' .. calls
            end",
    },
    Tight {
        what: "an error that closed a variable goes on",
        right: "false not enough memory 1",
        room: 3000,
        ns: 0..1,
        // (Made ten calls deep: no register here still holds it.)
        script: "local held = {}
            down(10, function() held[1] = string.rep('x', 400000) end)
            local function g()
                local a <close> = setmetatable({}, {__close = function()
                    closed = closed + 1
                    held[1] = nil
                end})
                tight()
                local s = string.rep('y', 150000)
                return 'ran on'
            end
            return function()
                local ok, e = pcall(g)
                loose()
                return tostring(ok) .. ' ' .. e .. ' ' .. closed
            end",
    },
    Tight {
        what: "a concatenation goes on after __concat",
        right: "20001aR",
        room: 3000,
        ns: 0..1,
        script: "local x = string.rep('a', 20000)
            local o = setmetatable({}, {__concat = function() tight() return 'R' end})
            return function() local r = x .. o .. 'y' return #r .. r:sub(-2) end",
    },
    Tight {
        what: "a concatenation calls __concat",
        right: "20003aRbc",
        room: 3000,
        ns: 60..100,
        script: "local x = string.rep('a', 20000)
            local o = setmetatable({}, {__concat = function(a, b)
                if a == x then return a .. b end
                return 'R' .. b
            end})
            local function g()
                PAD
                tight()
                local r = x .. o .. 'b' .. 'c'
                return #r .. r:sub(-4)
            end
            return function(n) return down(n, g) end",
    },
    Tight {
        what: "a return closes its variables",
        right: "v 1",
        room: 3000,
        ns: 60..100,
        script: "local function g() PAD local a <close> = C tight() return 'v' end
            return function(n) local r = down(n, g) return r .. ' ' .. closed end",
    },
    Tight {
        what: "a block closes its variables",
        right: "v 1",
        room: 3000,
        ns: 60..100,
        script: "local function g() PAD do local a <close> = C tight() end return 'v' end
            return function(n) local r = down(n, g) return r .. ' ' .. closed end",
    },
    Tight {
        what: "a library function as __close fails",
        right: "false not enough memory",
        room: 3000,
        ns: 0..1,
        script: "getmetatable('').__close = string.upper
            local s = string.rep('s', 200000)
            local function g() local a <close> = s tight() return 'went on' end
            return function()
                local ok, e = pcall(g)
                loose()
                return tostring(ok) .. ' ' .. e
            end",
    },
    Tight {
        what: "an error closes a variable",
        right: "false mine 1",
        room: 3000,
        ns: 60..100,
        script: "local function g() PAD local a <close> = C tight() error({'mine'}) end
            return function(n)
                local ok, e = pcall(down, n, g)
                return tostring(ok) .. ' ' .. e[1] .. ' ' .. closed
            end",
    },
    Tight {
        what: "a wrap function's result arrives on a stack given back",
        right: "right",
        room: 500,
        ns: 0..1,
        script: "return function()
                local co = coroutine.wrap(function()
                    collectgarbage()
                    local r = {'right'}
                    tight()
                    return r
                end)
                return co()[1]
            end",
    },
    Tight {
        what: "a coroutine goes on with a value, on a stack given back",
        right: "right",
        room: 3000,
        ns: 0..1,
        script: "return function()
                local co = coroutine.wrap(function()
                    local v = coroutine.yield()
                    return type(v) == 'table' and v[1] or 'other'
                end)
                co()
                collectgarbage()
                local r = {'right'}
                tight()
                return co(r)
            end",
    },
    Tight {
        what: "coroutine.close gives a close's error, on a stack given back",
        right: "false attempt to index a nil value (local 'x')",
        room: 500,
        ns: 0..1,
        script: "local failing = setmetatable({}, {__close = function()
                down(20, function()
                    collectgarbage()
                    tight()
                        local x
                    x.y = 1
                end)
            end})
            return function()
                local co = coroutine.create(function()
                    local a <close> = failing
                    coroutine.yield()
                end)
                coroutine.resume(co)
                local ok, e = coroutine.close(co)
                return tostring(ok) .. ' ' .. e:match('attempt.*')
            end",
    },
    Tight {
        what: "the same instruction runs out again and again",
        right: "8 rounds",
        room: 3000,
        ns: 0..1,
        script: "return function()
                local n = 0
                tight()
                for i = 1, 8 do
                    local s = string.rep('z', 40000)
                    n = i
                end
                return n .. ' rounds'
            end",
    },
    Tight {
        what: "match with two captures",
        right: "20000 20000",
        room: 30000,
        ns: 0..1,
        script: "local s = string.rep('a', 20000) .. ' ' .. string.rep('b', 20000)
            return function()
                tight()
                local a, b = s:match('^(a+) (b+)$')
                return #(a or '') .. ' ' .. #(b or '')
            end",
    },
    Tight {
        what: "find with a capture",
        right: "1 20000 20000",
        room: 3000,
        ns: 0..1,
        script: "local s = string.rep('a', 20000) .. ' '
            return function()
                tight()
                local i, j, a = s:find('^(a+)')
                return tostring(i) .. ' ' .. tostring(j) .. ' ' .. #(a or '')
            end",
    },
    Tight {
        what: "gmatch gives every match",
        right: "8 words",
        room: 3000,
        ns: 0..8,
        script: "local s = string.rep(string.rep('w', 3000) .. ' ', 8)
            return function(n)
                local words = 0
                if n == 0 then tight() end
                for w in s:gmatch('%w+') do
                    words = words + 1
                    if words == n then tight() end
                end
                return words .. ' words'
            end",
    },
    Tight {
        what: "a call through __call",
        right: "1 2 3",
        room: 3000,
        ns: 60..100,
        script: "local o = setmetatable({}, {__call = function(_, a, b, c)
                return tostring(a) .. ' ' .. tostring(b) .. ' ' .. tostring(c)
            end})
            local function g() tight() PAD local r = o(1, 2, 3) return r end
            return function(n) return down(n, g) end",
    },
    Tight {
        what: "a call through two __call",
        right: "1 2 3",
        room: 3000,
        ns: 60..100,
        script: "local p = setmetatable({}, {__call = function(_, _, a, b, c)
                return tostring(a) .. ' ' .. tostring(b) .. ' ' .. tostring(c)
            end})
            local o = setmetatable({}, {__call = p})
            local function g() tight() PAD local r = o(1, 2, 3) return r end
            return function(n) return down(n, g) end",
    },
    Tight {
        what: "a call through thirty __call above a function's last registers",
        right: "31 1",
        room: 3000,
        ns: 200..300,
        script: "local o = function(...) return select('#', ...), (select(-1, ...)) end
            for i = 1, 30 do o = setmetatable({}, {__call = o}) end
            local function g(...)
                MOST
                tight()
                local n, v = last(REST, o(1))
                return n .. ' ' .. v
            end
            return function(n) return place(n, g) end",
    },
    Tight {
        what: "a library function as __call",
        right: "40000",
        room: 3000,
        ns: 0..1,
        script: "getmetatable('').__call = string.rep
            return function() tight() return tostring(#('ab')(20000)) end",
    },
    Tight {
        what: "a vararg function's arguments",
        right: "q1 q60 60",
        room: 3000,
        ns: 60..100,
        script: "local function v(...)
                return (...) .. ' ' .. select(60, ...) .. ' ' .. select('#', ...)
            end
            local function g() tight() local r = v(SIXTY) return r end
            return function(n) return down(n, g) end",
    },
    Tight {
        what: "a vararg function with few registers",
        right: "q60",
        room: 3000,
        ns: 200..300,
        script: "local select = select
            local function v(...) return select(60, ...) end
            local function g(...) tight() local r = v(SIXTY) return r end
            return function(n) return place(n, g) end",
    },
    Tight {
        what: "a vararg function's arguments, five of them named",
        right: "q1 q60 55",
        room: 3000,
        ns: 60..100,
        script: "local function v(a, b, c, d, e, ...)
                return a .. ' ' .. select(55, ...) .. ' ' .. select('#', ...)
            end
            local function g() tight() local r = v(SIXTY) return r end
            return function(n) return down(n, g) end",
    },
    Tight {
        what: "a return hook",
        right: "3 values",
        room: 3000,
        ns: 60..100,
        script: "local function three(...) PAD return ... end
            local function g()
                tight()
                debug.sethook(function() end, 'r')
                local n = select('#', three(1, 2, 3))
                debug.sethook()
                return n .. ' values'
            end
            return function(n) return down(n, g) end",
    },
    Tight {
        what: "a call hook is called once",
        right: "1 40000",
        room: 3000,
        ns: 0..1,
        script: "local rep = string.rep
            return function()
                local calls = 0
                debug.sethook(function()
                    if debug.getinfo(2, 'f').func == rep then
                        calls = calls + 1
                        if calls == 1 then tight() end
                    end
                end, 'c')
                local s = rep('ab', 20000)
                debug.sethook()
                return calls .. ' ' .. #s
            end",
    },
    Tight {
        what: "a plain call",
        right: "7",
        room: 3000,
        ns: 60..100,
        script: "local function seven() return 7 end
            local function g() tight() PAD local r = seven() return r end
            return function(n) return '' .. down(n, g) end",
    },
    Tight {
        what: "collecting while pushing the handler frame",
        right: "false 6",
        room: 0,
        ns: 0..70,
        script: "local function bad(n)
                if n == 0 then
                    local e = {5}
                    tight()
                    error(e, 0)
                end
                bad(n - 1)
            end
            return function(n)
                local ok, e = xpcall(bad, function(v) return v[1] + 1 end, n)
                loose()
                return tostring(ok) .. ' ' .. tostring(e)
            end",
    },
    Tight {
        what: "an xpcall handler",
        right: "false h mine",
        room: 3000,
        ns: 60..100,
        script: "local function h(e) return 'h ' .. e[1] end
            local function bad() tight() PAD error({'mine'}) end
            local function g()
                local ok, e = xpcall(bad, h)
                return tostring(ok) .. ' ' .. tostring(e)
            end
            return function(n) return down(n, g) end",
    },
    Tight {
        what: "a coroutine's error arrives on a stack given back",
        right: "true false mine",
        room: 3000,
        ns: 60..100,
        script: "local function g()
                local co = coroutine.create(function()
                    collectgarbage()
                    tight()
                    error({'mine'})
                end)
                local ok, e = coroutine.resume(co)
                return tostring(ok) .. ' ' .. e[1]
            end
            return function(n)
                local ok, r = pcall(down, n, g)
                return tostring(ok) .. ' ' .. tostring(r)
            end",
    },
    Tight {
        what: "a pcall's results under a return hook",
        right: "true false mine",
        room: 3000,
        ns: 60..100,
        script: "local function g()
                debug.sethook(function() end, 'r')
                tight()
                PAD
                local ok, e = pcall(error, {'mine'})
                debug.sethook()
                return tostring(ok) .. ' ' .. e[1]
            end
            return function(n)
                local ok, r = pcall(down, n, g)
                debug.sethook()
                return tostring(ok) .. ' ' .. tostring(r)
            end",
    },
    Tight {
        what: "coroutine.close from a function's last registers",
        right: "false mine",
        room: 3000,
        ns: 200..300,
        script: "local co = coroutine.create(function() error({'mine'}) end)
            coroutine.resume(co)
            local close = coroutine.close
            local function g(...)
                MOST
                tight()
                local ok, e = last(REST, close(co))
                return tostring(ok) .. ' ' .. e[1]
            end
            return function(n) return place(n, g) end",
    },
    Tight {
        what: "an xpcall handler above a function's last registers",
        right: "false h mine",
        room: 3000,
        ns: 200..300,
        script: "local function h(e) return 'h ' .. e[1] end
            local function bad(...) MOST tight() last(REST, error({'mine'})) end
            local function g(...)
                local ok, e = xpcall(bad, h, ...)
                return tostring(ok) .. ' ' .. tostring(e)
            end
            return function(n) return place(n, g) end",
    },
    Tight {
        what: "an error closes a variable above a function's last registers",
        right: "false mine 1",
        room: 3000,
        ns: 200..300,
        script: "local function g(...)
                local a <close> = C
                MOST
                tight()
                last(REST, error({'mine'}))
            end
            return function(n)
                local ok, e = pcall(place, n, g)
                return tostring(ok) .. ' ' .. e[1] .. ' ' .. closed
            end",
    },
    Tight {
        what: "gmatch with 32 captures above a function's last registers",
        right: "true 97",
        room: 3000,
        ns: 200..300,
        script: "local s, p = ('w'):rep(32 * 8), '()' .. ('(w)'):rep(31) .. 'w'
            local select = select
            local function g(...)
                MOST
                local it = s:gmatch(p)
                it() it()
                tight()
                last(REST, it())
                return (it())
            end
            return function(n)
                local ok, i = pcall(place, n, g)
                return tostring(ok) .. ' ' .. i
            end",
    },
    Tight {
        what: "the same under a return hook",
        right: "true 97",
        room: 3000,
        ns: 200..300,
        script: "local s, p = ('w'):rep(32 * 8), '()' .. ('(w)'):rep(31) .. 'w'
            local select = select
            local function g(...)
                MOST
                local it = s:gmatch(p)
                it() it()
                debug.sethook(type, 'r')
                tight()
                last(REST, it())
                debug.sethook()
                return (it())
            end
            return function(n)
                local ok, i = pcall(place, n, g)
                return tostring(ok) .. ' ' .. i
            end",
    },
    Tight {
        what: "match with 32 captures, called by pcall",
        right: "true 32000",
        room: 30000,
        ns: 0..10,
        script: "local s, p = ('w'):rep(32000), ('(' .. ('w'):rep(1000) .. ')'):rep(32)
            return function(n)
                tight()
                local held = ('h'):rep(n * 1000)
                local t = {pcall(string.match, s, p)}
                loose()
                return tostring(t[1]) .. ' ' .. #table.concat(t, '', 2)
            end",
    },
    Tight {
        what: "a coroutine's error comes back whole into a resumer with no room to spare",
        right: "true false",
        room: 0,
        ns: 250..252,
        script: "local function g()
                return coroutine.resume(coroutine.create(function() full() error('mine', 0) end))
            end
            return function(n)
                local ok, e = pcall(down, n, g)
                loose()
                return tostring(ok) .. ' ' .. tostring(e)
            end",
    },
    Tight {
        what: "a closed coroutine's error comes back whole into a resumer with no room to spare",
        right: "false mine 1",
        room: 0,
        ns: 250..252,
        script: "local filling = setmetatable({}, {__close = function()
                closed = closed + 1
                full()
            end})
            local function g()
                return coroutine.wrap(function()
                    local a <close> = filling
                    error('mine', 0)
                end)()
            end
            return function(n)
                local ok, e = pcall(down, n, g)
                loose()
                return tostring(ok) .. ' ' .. (tostring(e):gsub('^.-:%d+: ', '')) .. ' ' .. closed
            end",
    },
    Tight {
        what: "a return hook finds no room for pcall's results",
        right: "as it should",
        room: 0,
        ns: 60..100,
        script: "local function g()
                debug.sethook(function() end, 'r')
                full()
                PAD
                local ok, e = pcall(error, 'mine', 0)
                debug.sethook()
                return tostring(ok) .. ' ' .. tostring(e)
            end
            return function(n)
                local ok, r = pcall(down, n, g)
                debug.sethook()
                loose()
                r = tostring(ok) .. ' ' .. tostring(r)
                return (r == 'true false mine' or r == 'false not enough memory')
                    and 'as it should' or r
            end",
    },
    Tight {
        what: "a finished instruction does not run again for a finalizer",
        right: "8193",
        room: 2000,
        ns: 200..300,
        script: "local insert = table.insert
            local t = {}
            for i = 1, 8192 do t[i] = i end
            local function g(...)
                MOST
                local o = setmetatable({}, {__gc = function() end})
                tight(131072)
                o = nil
                insert(t, 1)
                last(REST, 1, 1, 1)
            end
            return function(n)
                pcall(place, n, g)
                loose()
                return tostring(#t)
            end",
    },
    Tight {
        what: "a finalizer starts before its cycle's sweep",
        right: "1 ran",
        room: 3000,
        ns: 60..100,
        script: "local ran = 0
            local function g()
                setmetatable({}, {__gc = function() ran = ran + 1 end})
                tight()
                collectgarbage('incremental', 100, 1, 1)
                repeat until collectgarbage('step', 0)
                loose()
                collectgarbage()
                return ran .. ' ran'
            end
            return function(n) return down(n, g) end",
    },
    Tight {
        what: "concatenations run out again and again",
        right: "8 rounds",
        room: 3000,
        ns: 0..1,
        script: "local x = string.rep('x', 40000)
            return function()
                local n = 0
                tight()
                for i = 1, 8 do
                    local s = x .. i
                    n = i
                end
                return n .. ' rounds'
            end",
    },
    Tight {
        what: "a concatenation finds no room",
        right: "false not enough memory",
        room: 3000,
        ns: 0..1,
        script: "local x = string.rep('x', 200000)
            return function()
                tight()
                local ok, e = pcall(function() return x .. 'y' end)
                loose()
                return tostring(ok) .. ' ' .. tostring(e)
            end",
    },
    Tight {
        what: "a library function that ran again is not in a later traceback",
        right: "false clean",
        room: 3000,
        ns: 0..1,
        script: "local rep = string.rep
            local function g()
                tight()
                local s = rep('z', 40000)
                return s.x.y
            end
            return function()
                local ok, e = xpcall(g, debug.traceback)
                return tostring(ok) .. ' ' .. (e:find('rep') and e or 'clean')
            end",
    },
];

#[test]
fn memory_running_out_never_changes_a_result() {
    let wrong: Vec<String> = TIGHT.iter().flat_map(Tight::wrong).collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// A state with `due()`: the next library function runs a whole cycle of
/// the collector, stopped until then.
fn collection_when_due() -> Lua {
    let lua = Lua::new();
    lua.load("collectgarbage('stop')").exec().unwrap();
    let due = lua.create_function(|lua, ()| {
        lua.load("collectgarbage('restart')").exec()?;
        for _ in 0..8 {
            lua.create_string("g".repeat(1 << 20))?;
        }
        Ok(())
    });
    lua.globals().set("due", due.unwrap()).unwrap();
    lua.set_step_limit(Some(50_000_000));
    lua
}

/// Calls whose values run up to the top when the finalizers start that the
/// collection in them found. `take()` is a list of `N` new tables, held by
/// nothing else; `is` says whether it gets just those.
const OPEN: &[(&str, &str)] = &[
    ("a library function", "due() return is(unpack(take()))"),
    (
        "a constructor",
        "local t = {due() or 1, unpack(take())} return after(1, is, unpack(t))",
    ),
    (
        "a Lua function's return",
        "local function f() due() return 1, unpack(take()) end return after(1, is, f())",
    ),
    (
        "a tail call",
        "local function f() due() return unpack(take()) end return is(f())",
    ),
    (
        "a Lua function's tail call",
        "local function f() due() return is(unpack(take())) end return f()",
    ),
    (
        "a vararg function",
        "local function f(a, ...) return is(a, ...) end due() return f(unpack(take()))",
    ),
    ("select", "due() return is(select(2, 0, unpack(take())))"),
    (
        "select's results",
        "local function f(...) due() return select(2, 0, ...) end return is(f(unpack(take())))",
    ),
    (
        "pcall",
        "due() return after(true, is, pcall(unpack, take()))",
    ),
    (
        "pcall's arguments",
        "local function f(...) due() return pcall(is, ...) end return select(2, f(unpack(take())))",
    ),
    (
        "xpcall",
        "due() return after(true, is, xpcall(unpack, print, take()))",
    ),
    (
        "one result of pcall",
        "local function f(...) return select('#', ...) == 2 and 'right' or select('#', ...) end due() return f(pcall(rawlen, {}))",
    ),
    (
        "a coroutine's results",
        "local co = create(unpack) due() return after(true, is, resume(co, take()))",
    ),
    (
        "a yield's values",
        "local co = create(function(...) due() yield(...) end) return after(true, is, resume(co, unpack(take())))",
    ),
    (
        "a coroutine's arguments",
        "local co = create(is) local function f(...) due() return resume(co, ...) end return select(2, f(unpack(take())))",
    ),
    (
        "a yield's results",
        "local co = create(function() return is(yield()) end) resume(co) local function f(...) due() return resume(co, ...) end return select(2, f(unpack(take())))",
    ),
    (
        "a wrap function's results",
        "local f = wrap(unpack) due() return is(f(take()))",
    ),
];

#[test]
fn a_finalizer_leaves_the_values_that_wait_as_they_are() {
    let mut wrong = Vec::new();
    let runs = [2, 3, 5, 40, 300]
        .iter()
        .flat_map(|n| [(n, ""), (n, "error('it fails')")]);
    for (n, end) in runs {
        for (what, script) in OPEN {
            let script = format!(
                "local unpack, select, rawlen, due, N = table.unpack, select, rawlen, due, {n}
                 local pcall, xpcall, print = pcall, xpcall, print
                 local create, resume, wrap, yield = coroutine.create, coroutine.resume, coroutine.wrap, coroutine.yield
                 local ran, V = 0, {{}}
                 for i = 1, N do V[i] = {{i}} end
                 local function take() local v = V V = nil return v end
                 local function is(...)
                     if select('#', ...) ~= N then return select('#', ...) .. ' values' end
                     for i = 1, N do
                         local v = select(i, ...)
                         if type(v) ~= 'table' or v[1] ~= i then return 'value ' .. i .. ': ' .. tostring(v) end
                     end
                     return 'right'
                 end
                 local function after(want, f, got, ...)
                     if got ~= want then return 'first: ' .. tostring(got) end
                     return f(...)
                 end
                 -- Two that take stack and memory, and collect.
                 local mt = {{__gc = function()
                     local t = {{}}
                     for i = 1, 50 do t[i] = {{i}} end
                     ran = ran + #{{unpack(t)}}
                     collectgarbage()
                     {end}
                 end}}
                 setmetatable({{}}, mt)
                 setmetatable({{}}, mt)
                 local function case() {script} end
                 local r = case()
                 return (ran == 100 and '' or 'finalizers ran: ' .. ran .. ', ') .. tostring(r)"
            );
            let lua = collection_when_due();
            let got = lua
                .load(&script)
                .eval::<String>()
                .unwrap_or_else(|e| e.to_string());
            if got != "right" {
                wrong.push(format!(
                    "{what}, {n} {end}: {}",
                    got.lines().next().unwrap_or("")
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn a_finalizer_runs_though_only_plain_instructions_follow() {
    // As in C Lua: a script may wait in a loop for a finalizer to have
    // run, whatever took the values that waited when it was found.
    for call in ["f()", "g(f())", "g(pcall(f))", "local a = f()"] {
        let lua = collection_when_due();
        let r = lua
            .load(format!(
                "local unpack, pcall, done, t = table.unpack, pcall, false, {{1, 2, 3}}
                 local function f() due() return unpack(t) end
                 local function g(a) return a end
                 setmetatable({{}}, {{__gc = function() done = true end}})
                 {call}
                 while not done do end"
            ))
            .exec();
        assert!(r.is_ok(), "{call}: {r:?}");
    }
}

#[test]
fn a_call_from_the_host_that_found_no_memory_leaves_no_mark() {
    let lua = Lua::new();
    lua.load("collectgarbage('stop')").exec().unwrap();
    let t = lua.create_table().unwrap();
    let insert: Function = lua.load("return table.insert").eval().unwrap();
    let rep: Function = lua
        .load("return #string.rep('y', 90000)")
        .into_function()
        .unwrap();
    lua.set_memory_limit(lua.used_memory() + 1000).unwrap();
    while insert.call::<()>((&t, 1)).is_ok() {}
    lua.set_memory_limit(0).unwrap();
    lua.create_string("x".repeat(200_000)).unwrap();
    lua.create_table().unwrap();
    // (Room for the call's registers.)
    lua.set_memory_limit(lua.used_memory() + 10_000).unwrap();
    assert_eq!(rep.call::<i64>(()).unwrap(), 90_000);
}

#[test]
fn a_deep_recursion_that_closes_ends_when_memory_runs_out() {
    let lua = Lua::new();
    lua.set_memory_limit(1 << 20).unwrap();
    lua.set_step_limit(Some(1_000_000));
    let e = lua
        .load(
            "local C = setmetatable({}, {__close = function() end})
             local function f(n)
                 local a <close> = C
                 if n > 0 then f(n - 1) end
             end
             f(10000)",
        )
        .exec()
        .unwrap_err();
    assert!(matches!(e, Error::MemoryError(_)), "{e:?}");
}

#[test]
fn a_host_function_keeps_its_place_when_an_inner_one_returns_too_much() {
    let lua = Lua::new();
    let many = lua.create_function(|_, ()| Ok(moonlet::Variadic(vec![1; 2_000_000])));
    lua.globals().set("many", many.unwrap()).unwrap();
    let outer = lua.create_function(|lua, f: Function| {
        assert!(f.call::<()>(()).is_err());
        Ok(lua.error_with_position("here").to_string())
    });
    lua.globals().set("outer", outer.unwrap()).unwrap();
    let place: String = lua
        .load("local e = outer(function() local n = select('#', many()) end) return e")
        .set_name("=f")
        .eval()
        .unwrap();
    assert!(place.contains("f:1: here"), "{place}");
}

#[test]
fn host_stack_floor_stays_on_its_thread() {
    let lua = Lua::new();
    let host = lua
        .create_function(|_, f: Function| f.call::<i64>(()))
        .unwrap();
    lua.globals().set("host", host).unwrap();
    let seen = lua
        .load(
            "return host(function()
                 local seen = 0
                 coroutine.wrap(function()
                     setmetatable({}, {__gc = function() seen = 1 end})
                     collectgarbage()
                 end)()
                 return seen
             end)",
        )
        .eval::<i64>()
        .unwrap();
    assert_eq!(seen, 1);
}

/// What `f()`, the function `script` returns, gives at every limit from
/// what the state holds at `mark()` to 16 KB above it, 64 bytes apart,
/// with the collector stopped and running: each result, and how often.
/// `mark()` collects first, so no garbage is left to make room, and the
/// threads that wait give back the stack they do not use. `loose()` lifts
/// the limit. `down(n, g)` calls `g` from `n` calls deep, where a stack
/// that grows again takes more than a coroutine's frame gives back.
/// `NAMES` in the script stands for `a1, ..., a40`.
fn at_every_limit(script: &str) -> std::collections::BTreeMap<String, usize> {
    let names: Vec<String> = (1..=40).map(|i| format!("a{i}")).collect();
    let script = format!(
        "local function down(n, g) if n == 0 then return g() end return (down(n - 1, g)) end\n{}",
        script.replace("NAMES", &names.join(", "))
    );
    let mut seen = std::collections::BTreeMap::new();
    for stopped in [true, false] {
        for room in (0..16 << 10).step_by(64) {
            let got = std::panic::catch_unwind(|| {
                let lua = Lua::new();
                if stopped {
                    lua.load("collectgarbage('stop')").exec().unwrap();
                }
                let mark = lua.create_function(move |lua, ()| {
                    lua.gc_collect()?;
                    lua.set_memory_limit(lua.used_memory() + room)
                });
                lua.globals().set("mark", mark.unwrap()).unwrap();
                let loose = lua.create_function(|lua, ()| lua.set_memory_limit(0));
                lua.globals().set("loose", loose.unwrap()).unwrap();
                lua.set_step_limit(Some(2_000_000));
                let f: Function = lua.load(&script).eval().unwrap();
                match f.call::<String>(()) {
                    Ok(s) => s,
                    Err(e) => format!("error: {e}"),
                }
            });
            let got = got.unwrap_or_else(|_| "panic".to_string());
            *seen.entry(got).or_insert(0) += 1;
        }
    }
    seen
}

/// Memory runs out on the way back into a thread that waited while a
/// collection gave back its stack: each script's `f()` gives these
/// results, and only these.
const COMING_BACK: &[(&str, &str, &[&str])] = &[
    (
        "an error comes back through a wrap function into pcall",
        "local co = coroutine.wrap(function()
             mark()
             local t = {} for i = 1, 20 do t[i] = {} end
             return 'ran'
         end)
         return function()
             return (down(200, function()
                 local ok, e = pcall(co)
                 loose()
                 return tostring(ok) .. ' ' .. tostring(e)
             end))
         end",
        &["false not enough memory", "true ran"],
    ),
    (
        "an error comes back into a pcall that wants five results",
        "local co = coroutine.wrap(function()
             mark()
             local t = {} for i = 1, 20 do t[i] = {} end
             return 'ran'
         end)
         return function()
             return (down(200, function()
                 local a, b, c, d, e = pcall(co)
                 loose()
                 return tostring(a) .. ' ' .. tostring(b) .. ' ' .. tostring(e)
             end))
         end",
        &["false not enough memory nil", "true ran nil"],
    ),
    (
        "an error comes back into resume",
        "local co = coroutine.create(function()
             mark()
             local t = {} for i = 1, 20 do t[i] = {} end
             return 'ran'
         end)
         return function()
             return (down(200, function()
                 local ok, e = coroutine.resume(co)
                 loose()
                 return tostring(ok) .. ' ' .. tostring(e)
             end))
         end",
        &["false not enough memory", "true ran"],
    ),
    (
        "a coroutine resumed in its own pcall",
        "local co = coroutine.wrap(function()
             local NAMES = pcall(coroutine.yield)
             return a1
         end)
         co()
         return function()
             mark()
             local ok, e = pcall(co)
             loose()
             return tostring(ok) .. ' ' .. tostring(e)
         end",
        &["false not enough memory", "true true"],
    ),
];

#[test]
fn an_error_coming_back_into_a_thread_finds_its_room() {
    let wrong: Vec<String> = COMING_BACK
        .iter()
        .filter_map(|(what, script, right)| {
            let seen = at_every_limit(script);
            let got: Vec<&str> = seen.keys().map(String::as_str).collect();
            (got != *right).then(|| format!("{what}: {seen:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_coroutine_refused_its_room_waits_to_be_resumed_again() {
    let seen = at_every_limit(
        "local co = coroutine.create(function() local ok = pcall(coroutine.yield) return ok end)
         coroutine.resume(co)
         return function()
             mark()
             local ok, e = coroutine.resume(co)
             loose()
             if ok then return 'ran ' .. tostring(e) end
             local again, r = coroutine.resume(co)
             return 'refused: ' .. tostring(e) .. ', then ' .. tostring(again) .. ' ' .. tostring(r)
         end",
    );
    let got: Vec<&str> = seen.keys().map(String::as_str).collect();
    assert_eq!(
        got,
        ["ran true", "refused: not enough memory, then true true"],
        "{seen:?}"
    );
}

#[test]
fn impossible_capacities_are_memory_errors() {
    let lua = Lua::new();
    for n in [usize::MAX, 1 << (usize::BITS - 1), 1 << (usize::BITS - 4)] {
        for (a, h) in [(n, 0), (0, n)] {
            assert!(matches!(
                lua.create_table_with_capacity(a, h),
                Err(Error::MemoryError(_))
            ));
        }
    }
}

#[test]
fn host_roots_release_their_storage() {
    let lua = Lua::new();
    let tables: Vec<_> = (0..4096).map(|_| lua.create_table().unwrap()).collect();
    let held = lua.used_memory();
    drop(tables);
    assert!(lua.used_memory() + 4096 * 32 <= held);
}

#[test]
fn host_allocations_retry_after_collection() {
    for which in 0..3 {
        let lua = Lua::new();
        drop(lua.create_table_with_capacity(8192, 0).unwrap());
        lua.set_memory_limit(lua.used_memory()).unwrap();
        match which {
            0 => drop(lua.create_string([0; 4096]).unwrap()),
            1 => drop(lua.create_table_with_capacity(256, 0).unwrap()),
            _ => {
                let mut functions = Vec::new();
                for _ in 0..128 {
                    functions.push(lua.create_function(|_, ()| Ok(())).unwrap());
                }
            }
        }
    }
}

#[test]
fn a_free_table_slot_still_needs_room_for_a_handle() {
    let lua = Lua::new();
    let _live = lua.create_table().unwrap();
    drop(lua.create_table().unwrap());
    lua.gc_collect().unwrap();
    lua.gc_collect().unwrap();
    lua.set_memory_limit(lua.used_memory()).unwrap();
    assert!(matches!(lua.create_table(), Err(Error::MemoryError(_))));
}

#[test]
fn a_host_function_counts_its_capture() {
    let lua = Lua::new();
    lua.gc_collect().unwrap();
    let data = [0u8; 8192];
    lua.set_memory_limit(lua.used_memory() + 4096).unwrap();
    let result = lua.create_function(move |_, i: usize| Ok(data.get(i).copied()));
    assert!(matches!(result, Err(Error::MemoryError(_))));
}

#[test]
fn collecting_for_a_message_keeps_the_close_arguments() {
    let lua = Lua::new();
    let fail = lua
        .create_function(|lua, ()| -> moonlet::Result<()> {
            drop(lua.create_table_with_capacity(8192, 0)?);
            lua.set_memory_limit(lua.used_memory() + 2048)?;
            Err(Error::runtime("x".repeat(4096)))
        })
        .unwrap();
    lua.globals().set("fail", fail).unwrap();
    let closed: bool = lua
        .load(
            r#"
        local closed = false
        local mt = {__close = function(v, e) closed = v.ok and #e >= 4096 end}
        pcall(function()
            local v <close> = setmetatable({ok = true}, mt)
            fail()
        end)
        return closed
    "#,
        )
        .eval()
        .unwrap();
    assert!(closed);
}

#[test]
fn a_shared_string_counts_once_in_either_drop_order() {
    for host_first in [true, false] {
        let lua = Lua::new();
        let table = lua.create_table_with_capacity(1, 0).unwrap();
        lua.gc_collect().unwrap();
        let base = lua.used_memory();
        let s = lua.create_string(vec![1; 100_000]).unwrap();
        table.raw_set(1, s.clone()).unwrap();
        assert!(lua.used_memory() < base + 110_000);
        if host_first {
            drop(s);
            lua.gc_collect().unwrap();
            assert!(lua.used_memory() >= base + 100_000);
            table.raw_set(1, Value::Nil).unwrap();
        } else {
            table.raw_set(1, Value::Nil).unwrap();
            lua.gc_collect().unwrap();
            assert!(lua.used_memory() >= base + 100_000);
            drop(s);
        }
        lua.gc_collect().unwrap();
        assert!(lua.used_memory() < base + 10_000);
    }
}

#[test]
fn hash_capacity_must_fit_while_the_old_nodes_are_live() {
    let lua = Lua::new();
    let t = lua.create_table_with_capacity(0, 512).unwrap();
    for k in 1..=512 {
        t.raw_set(-k, k).unwrap();
    }
    lua.gc_collect().unwrap();
    lua.set_memory_limit(lua.used_memory() + 20_000).unwrap();
    assert!(matches!(t.raw_set(-513, 513), Err(Error::MemoryError(_))));
    lua.set_memory_limit(0).unwrap();
    t.raw_set(-513, 513).unwrap();
    assert_eq!(t.raw_get::<i64>(-1).unwrap(), 1);
}

#[test]
fn refused_registration_preserves_metatable() {
    let lua = Lua::new();
    let t = lua.create_table().unwrap();
    let old = lua.create_table().unwrap();
    let new = lua.create_table().unwrap();
    new.raw_set("__gc", true).unwrap();
    t.set_metatable(Some(old.clone())).unwrap();
    lua.gc_collect().unwrap();
    lua.set_memory_limit(lua.used_memory()).unwrap();
    assert!(matches!(
        t.set_metatable(Some(new)),
        Err(Error::MemoryError(_))
    ));
    lua.set_memory_limit(0).unwrap();
    assert_eq!(t.metatable().unwrap(), Some(old));
}

#[test]
fn thread_handle_retries_after_collection() {
    let lua = Lua::new();
    let f = lua.load("return 42").into_function().unwrap();
    drop(lua.create_table_with_capacity(8192, 0).unwrap());
    lua.set_memory_limit(lua.used_memory()).unwrap();
    lua.create_thread(f).unwrap();
}

#[test]
fn weak_room_belongs_to_tables() {
    let lua = Lua::new();
    lua.load("weak={__mode='v'} t={} setmetatable(t,weak)")
        .exec()
        .unwrap();
    lua.gc_collect().unwrap();
    let before = lua.used_memory();
    lua.load("for i=1,20000 do setmetatable(t,weak) setmetatable(t,nil) setmetatable(t,weak) end")
        .exec()
        .unwrap();
    lua.gc_collect().unwrap();
    assert!(lua.used_memory() < before + 8192);
}

#[test]
fn dropped_callbacks_release_their_handles_before_retry() {
    let lua = Lua::new();
    lua.gc_collect().unwrap();
    lua.set_memory_limit(lua.used_memory() + 8192).unwrap();
    for _ in 0..256 {
        let t = lua.create_table().unwrap();
        t.set(1, "x".repeat(1000)).unwrap();
        lua.create_function(move |_, ()| Ok(t.clone())).unwrap();
    }
}

#[test]
fn dropped_callbacks_release_their_buffers_before_retry() {
    let lua = Lua::new();
    lua.gc_collect().unwrap();
    lua.set_memory_limit(lua.used_memory() + 8192).unwrap();
    for _ in 0..256 {
        let mut b = lua.create_buffer().unwrap();
        b.push(&[0; 1000]).unwrap();
        lua.create_function(move |_, ()| Ok(b.len())).unwrap();
    }
}

#[test]
fn host_allocations_advance_collection_without_a_limit() {
    let lua = Lua::new();
    for _ in 0..10000 {
        lua.create_string([0; 1000]).unwrap();
    }
    assert!(lua.used_memory() < 2_000_000);
}

#[test]
fn host_writes_and_calls_retry_with_their_arguments() {
    for call in [true, false] {
        let lua = Lua::new();
        let t = lua.create_table().unwrap();
        let f = lua.load("return ...").into_function().unwrap();
        let s = lua.create_string("abc").unwrap();
        lua.gc_collect().unwrap();
        drop(lua.create_table_with_capacity(8192, 0).unwrap());
        lua.set_memory_limit(lua.used_memory()).unwrap();
        if call {
            let args = moonlet::MultiValue::from_vec(vec![Value::String(s); 1024]);
            assert_eq!(f.call::<String>(args).unwrap(), "abc");
        } else {
            t.set(1, s).unwrap();
            assert_eq!(t.get::<String>(1).unwrap(), "abc");
        }
    }
}

#[test]
fn keeping_host_tables_does_not_postpone_script_collection() {
    let lua = Lua::new();
    let f = lua.load("x = ('x'):rep(100000)").into_function().unwrap();
    let mut tables = Vec::new();
    for _ in 0..100 {
        f.call::<()>(()).unwrap();
        tables.push(lua.create_table().unwrap());
    }
    assert!(lua.used_memory() < 2_000_000);
}

#[test]
fn imported_lookup_keys_do_not_accumulate() {
    let source = Lua::new();
    let key = source.create_string(vec![0; 100_000]).unwrap();
    let lua = Lua::new();
    let table = lua.create_table().unwrap();
    for _ in 0..50 {
        assert!(table.get::<Value>(&key).unwrap().is_nil());
        assert!(table.raw_get::<Value>(&key).unwrap().is_nil());
    }
    assert!(lua.used_memory() < 2_000_000);
}

#[test]
fn dead_coroutines_do_not_extend_the_gc_pause() {
    let lua = Lua::new();
    let kb: f64 = lua
        .load(
            "
        local function f() end
        for i = 1, 20000 do coroutine.resume(coroutine.create(f)) end
        return collectgarbage('count')
    ",
        )
        .eval()
        .unwrap();
    assert!(kb < 512., "{kb} KB");
}

#[test]
fn pending_finalizers_do_not_extend_the_gc_pause() {
    let lua = Lua::new();
    let kb: f64 = lua
        .load(
            "
        local mt = {__gc = function() end}
        for i = 1, 30000 do setmetatable({('x'):rep(1000)}, mt) end
        return collectgarbage('count')
    ",
        )
        .eval()
        .unwrap();
    assert!(kb < 1200., "{kb} KB");
}

#[test]
fn marking_host_functions_stays_within_the_limit() {
    let lua = Lua::new();
    lua.gc_collect().unwrap();
    let limit = lua.used_memory() + (1 << 20);
    lua.set_memory_limit(limit).unwrap();
    let mut kept = Vec::new();
    for i in 0..20000 {
        match lua.create_function(move |_, ()| Ok(i)) {
            Ok(f) => kept.push(f),
            Err(Error::MemoryError(_)) => break,
            Err(e) => panic!("{e}"),
        }
    }
    assert!((1000..20000).contains(&kept.len()));
    assert!(
        lua.used_memory() <= limit,
        "{} excess bytes",
        lua.used_memory() - limit
    );
}

#[test]
fn existing_handles_obey_the_limit() {
    let lua = Lua::new();
    let globals = lua.globals();
    lua.load("t = {}").exec().unwrap();
    lua.gc_collect().unwrap();
    let limit = lua.used_memory() + 4096;
    lua.set_memory_limit(limit).unwrap();
    let kept: moonlet::Result<Vec<Table>> = (0..512).map(|_| globals.get("t")).collect();
    assert!(matches!(kept, Err(Error::MemoryError(_))));
}

#[test]
fn retained_arguments_raise_memory_errors_in_lua() {
    let lua = Lua::new();
    let kept = RefCell::new(Vec::new());
    let keep = lua
        .create_function(move |_, t: Table| {
            kept.borrow_mut().push(t);
            Ok(())
        })
        .unwrap();
    lua.globals().set("keep", keep).unwrap();
    let f: Function = lua
        .load("return function() local t = {} for i = 1, 2000 do keep(t) end end")
        .eval()
        .unwrap();
    lua.gc_collect().unwrap();
    lua.set_memory_limit(lua.used_memory() + 16384).unwrap();
    assert!(matches!(f.call::<()>(()), Err(Error::MemoryError(_))));
}

#[test]
fn globals_share_one_handle_and_do_not_keep_the_state_alive() {
    let lua = Lua::new();
    let before = lua.used_memory();
    lua.set_memory_limit(before).unwrap();
    let kept: Vec<_> = (0..1000).map(|_| lua.globals()).collect();
    assert_eq!(lua.used_memory(), before);
    lua.set_memory_limit(0).unwrap();
    kept[0].set("answer", 42).unwrap();
    lua.close().unwrap();
    assert_eq!(lua.globals().get::<i64>("answer").unwrap(), 42);
    drop(lua);
    assert!(matches!(
        kept[0].get::<i64>("answer"),
        Err(Error::StateUnavailable(_))
    ));
}

#[test]
fn sort_needs_room_for_its_items() {
    let lua = Lua::new();
    let sort: Function = lua
        .load("local t = {} for i=1,10000 do t[i]=10001-i end return function() table.sort(t) return t[1] end")
        .eval()
        .unwrap();
    lua.gc_collect().unwrap();
    lua.set_memory_limit(lua.used_memory() + 8192).unwrap();
    assert!(matches!(sort.call::<i64>(()), Err(Error::MemoryError(_))));
    lua.set_memory_limit(0).unwrap();
    assert_eq!(sort.call::<i64>(()).unwrap(), 1);
}

#[test]
fn concat_keeps_the_separator_counted_while_index_runs() {
    let lua = Lua::new();
    let held: f64 = lua
        .load(
            "local before, held
             local t = setmetatable({}, {__index=function()
               collectgarbage()
               held = held or (collectgarbage('count') - before)
               return 'x'
             end})
             collectgarbage()
             before = collectgarbage('count')
             table.concat(t, string.rep(',', 1 << 20), 1, 2)
             return held",
        )
        .eval()
        .unwrap();
    assert!(held >= 1024.0, "{held} KB");
}

#[test]
fn memory_errors_close_every_registered_variable_in_reverse_order() {
    let mut full = false;
    let mut partial = false;
    for room in (0..=192 * 1024).step_by(2048) {
        let lua = Lua::new();
        let f = lua
            .load(
                r#"
            opened, closed, wrong = 0, 0, false
            local mt = {__close = function(o)
                closed = closed + 1
                if o[1] ~= opened - closed then wrong = true end
                local t = {}
                for i = 1, 4 do t[i] = {i} end
            end}
            local function f(n)
                local x <close> = setmetatable({n}, mt)
                opened = opened + 1
                if n == 300 then error({}) end
                return (f(n + 1))
            end
            xpcall(f, function() return {} end, 0)
        "#,
            )
            .into_function()
            .unwrap();
        lua.gc_collect().unwrap();
        lua.set_memory_limit(lua.used_memory() + room).unwrap();
        let result = f.call::<()>(());
        lua.set_memory_limit(0).unwrap();
        assert!(matches!(result, Ok(()) | Err(Error::MemoryError(_))));
        let globals = lua.globals();
        let Ok(opened) = globals.get::<i64>("opened") else {
            continue;
        };
        if opened > 0 {
            assert_eq!(globals.get::<i64>("closed").unwrap(), opened, "{room}");
            assert!(!globals.get::<bool>("wrong").unwrap(), "{room}");
            partial |= opened < 301;
            full |= opened == 301;
        }
    }
    assert!(full && partial);
}

#[test]
fn host_conversions_can_reenter_and_collect() {
    struct Again;
    impl moonlet::FromLua for Again {
        fn from_lua(_: Value, lua: &Lua) -> moonlet::Result<Self> {
            lua.load("assert(id(42) == 42)").exec()?;
            lua.gc_collect()?;
            Ok(Again)
        }
    }
    impl moonlet::IntoLua for Again {
        fn into_lua(self, lua: &Lua) -> moonlet::Result<Value> {
            lua.load("assert(id(17) == 17)").exec()?;
            lua.gc_collect()?;
            Ok(Value::Integer(23))
        }
    }
    let lua = Lua::new();
    let id = lua.create_function(|_, x: i64| Ok(x)).unwrap();
    let pair = lua
        .create_function(|_, (_, t): (Again, Table)| Ok((t, Again)))
        .unwrap();
    let many = lua
        .create_function(|lua, ()| {
            let t = lua.create_table()?;
            Ok(moonlet::Variadic(vec![t; 4096]))
        })
        .unwrap();
    let echo = lua
        .create_function(|_, v: moonlet::Variadic<Table>| Ok(v))
        .unwrap();
    struct Fail;
    impl moonlet::IntoLua for Fail {
        fn into_lua(self, lua: &Lua) -> moonlet::Result<Value> {
            lua.gc_collect()?;
            Err(Error::runtime("no result"))
        }
    }
    let partial = lua
        .create_function(|lua, ()| Ok((7, lua.create_table()?, Fail)))
        .unwrap();
    let mixed = lua
        .create_function(|_, (x, y, z): (i64, i64, i64)| Ok((x, true, y, z)))
        .unwrap();
    let bad = lua
        .create_function(|lua, ()| {
            let _t = lua.create_table()?;
            Err::<(), _>(Error::runtime("failed"))
        })
        .unwrap();
    for (name, f) in [
        ("id", id),
        ("pair", pair),
        ("mixed", mixed),
        ("partial", partial),
        ("many", many),
        ("echo", echo),
        ("bad", bad),
    ] {
        lua.globals().set(name, f).unwrap();
    }
    lua.load(
        "local t, n = pair(nil, {42})
              assert(t[1] == 42 and n == 23)
              local a = table.pack(echo(many()))
              assert(a.n == 4096 and a[1] == a[4096])
              assert(not pcall(partial))
              local x, b, y, z = mixed(1, 2, 3)
              assert(x == 1 and b == true and y == 2 and z == 3)
              assert(not pcall(bad) and id(13) == 13)",
    )
    .exec()
    .unwrap();
}

#[test]
fn refused_host_results_leave_the_next_call_intact() {
    let lua = Lua::new();
    let many = lua
        .create_function(|lua, ()| {
            lua.set_memory_limit(lua.used_memory())?;
            Ok(moonlet::Variadic(vec![42; 4096]))
        })
        .unwrap();
    lua.globals().set("many", many).unwrap();
    let r = lua.load("return many()").exec();
    lua.set_memory_limit(0).unwrap();
    assert!(matches!(r, Err(Error::MemoryError(_))));
    assert_eq!(lua.load("return 123").eval::<i64>().unwrap(), 123);
}

#[test]
fn host_tuples_preserve_scalar_tags_and_result_counts() {
    let lua = Lua::new();
    let echo = lua
        .create_function(|_, values: (Value, Value, Value, Value)| Ok(values))
        .unwrap();
    lua.globals().set("echo", echo).unwrap();
    lua.load(
        "local i, f, b, n = echo(1, -0.0, false, nil)
         assert(math.type(i) == 'integer' and math.type(f) == 'float')
         assert(1/f == -math.huge and b == false and n == nil)
         local t = {}
         local a = table.pack(echo(nil, t, true, 3.5))
         assert(a.n == 4 and a[1] == nil and a[2] == t and a[3] and a[4] == 3.5)
         local v, w = echo(true, 0/0, nil, 7)
         assert(v and w ~= w)
         assert(select('#', echo(false, 1, 2.0, nil)) == 4)",
    )
    .exec()
    .unwrap();
}
