-- Written by ./run gendiff on 2026-12-04, while closes and line hooks were fixed; kept as a test.
local log
= {} local
function obj(name,
fail)
return
setmetatable({}, {__close
=
function(_,
e)
log[#log
+ 1]
=
name if fail
then
error(name .. '!', 0)
end end}) end for i
=
1,
2 do do
log[#log + 1] = tostring((select
(2,
pcall
(function()
local c1 <close> =
obj
('c1',
false) local c2
<close>
=
obj
('c2',
false) local c3 <close>
=
obj('c3',
false) 
end)))) local co =
coroutine
.wrap
(function
()
log
[#log
+
1] = 'x' local c4 <close>
=
obj
('c4', false)  coroutine.yield() local c5 <close> =
obj
('c5',
false)
log
[#log + 1]
= 'x' 
end) co
() co
()
do
break  end
local
c6 <close> =
obj('c6',
true) 
end local c7
<close> = obj
('c7', true) log
[#log +
1] =
'x'  end
local c8
<close>
=
obj
('c8',
false)

return #log