-- Objects reachable only from the stack are traced in the collector's
-- atomic step, in one go. With setpause 0 a cycle runs every 256 KB
-- allocated, so each re-traces them: that work must count against the
-- step limit (it did not, before 2026-12-01).
local big = {} for i = 1, 60000 do big[i] = {i} end
local weak = setmetatable({}, {__mode = "k"}) for i = 1, 20000 do weak[big[i]] = i end
collectgarbage("setpause", 0)
collectgarbage("setstepmul", 1000)
for i = 1, 1e9 do local t = {i} end
