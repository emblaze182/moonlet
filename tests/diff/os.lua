-- os.date and os.time, as C Lua's in the C locale and UTC (the container's zone).
local fmts = {"%a %A %b %B %c", "%d %D %e %F %g %G %h %H %I %j", "%m %M %n %p %r %R %S %t %T", "%u %U %V %w %W %x %X %y %Y", "%%", "%C %s", "!%c", "*t", "!*t"}
for _, t in ipairs{0, 86399, 951782400, 1700000000, -86400, 2^31, 4102444800} do
  for _, f in ipairs(fmts) do
    local ok, r = pcall(os.date, f, t)
    if type(r) == "table" then
      local keys = {} for k, v in pairs(r) do keys[#keys + 1] = k .. "=" .. tostring(v) end table.sort(keys) r = table.concat(keys, ",")
    end
    print(t, f, ok, r)
  end
end
print(pcall(os.date, "%Ez", 0), pcall(os.date, "%Q", 0), pcall(os.date, "%", 0), pcall(os.date, "%E", 0))
print(os.time{year = 2000, month = 1, day = 1, hour = 0}, os.time{year = 2000, month = 13, day = 1, hour = 0}, os.time{year = 2000, month = 1, day = 0})
print(pcall(os.time, {year = 2000}), pcall(os.time, {year = 2000, month = 1, day = 1, hour = 2^40}))
print(os.difftime(10, 5), pcall(os.difftime, 1), os.time{year = 1970, month = 1, day = 1, hour = 0, isdst = false})
local t = os.date("*t", 951782400) t.day = t.day + 400 print(os.time(t), t.yday, t.month)
print(pcall(os.time, {year = "2000", month = "2", day = 1.0}), pcall(os.time, {year = 2000, month = 1, day = "x"}))
print(pcall(os.time, {year = 2^31 + 1900, month = 1, day = 1}), pcall(os.time, {year = -2^31 + 1899, month = 1, day = 1}))
print(pcall(os.time, {year = 2000, month = 1, day = 1, min = -2^31}), pcall(os.time, {year = 2000, month = 1, day = 1, sec = 2^31}))
local u = {year = 2021, month = 14, day = -3, hour = 25, min = 61, sec = -1} print(os.time(u), u.year, u.month, u.day, u.hour, u.min, u.sec, u.yday, u.wday, u.isdst)
-- Dates whose year (less 1900) does not fit a C int cannot be represented,
-- in os.date and in what os.time normalizes. (Not compared: the year of the
-- last such second through %Y, which the C library's strftime overflows.)
local tmax = os.time{year = 2^31 - 1 + 1900, month = 12, day = 31, hour = 23, min = 59, sec = 59}
local tmin = os.time{year = -2^31 + 1900, month = 1, day = 1, hour = 0}
local d = os.date("!*t", tmax) print(tmax, d.year, d.month, d.day, d.sec, os.date("!%m-%d %H:%M:%S", tmax))
print(tmin, os.date("!%Y-%m-%d %H:%M:%S", tmin), os.date("*t", tmin).year)
for _, t in ipairs{tmax + 1, tmin - 1, 2^60, -2^60, math.maxinteger, math.mininteger} do
  print(pcall(os.date, "!%Y", t), pcall(os.date, "*t", t), pcall(os.date, "%Q", t))
end
print(pcall(os.time, {year = 2^31 - 1 + 1900, month = 12, day = 31, hour = 23, min = 59, sec = 60}))
print(pcall(os.time, {year = 2^31 - 1 + 1900, month = 13, day = 1}))
print(pcall(os.time, {year = -2^31 + 1900, month = 1, day = 0}))
print(pcall(os.time, {year = -2^31 + 1900, month = 1, day = 1, hour = 0, sec = -1}))
print(pcall(os.time, {year = 2000, month = 1, day = 2^31 - 1}), pcall(os.time, {year = 2000, month = 2^31 - 1, day = 1}))
