# The moonlet-json manual

moonlet-json gives moonlet's scripts JSON with the interface of lua-cjson (the maintained line, 2.1.0.20), so that a script written for lua-cjson runs by changing the name it loads: `require "json"` for `require "cjson"`, `require "json.safe"` for `require "cjson.safe"`.

1. [Getting started](01-getting-started.md): adding the crate, and giving the modules to scripts.
2. [For script authors](02-scripts.md): what `json` and `json.safe` do, and where they differ from lua-cjson.
3. [Limits](03-limits.md): steps, memory and depth.
4. [Settings](04-settings.md): what each setting does, and when a change takes effect.

Every Rust example in these chapters runs as a test with the crate's own tests.
