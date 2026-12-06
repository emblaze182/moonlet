-- utf8, compared with C Lua by ./run diff.
print(utf8.char(72, 233, 8364, 128512, 0x7FFFFFFF):byte(1, -1))
print(utf8.len("héllo €"), utf8.len("a\xffb"), utf8.len("héllo", 3), utf8.len("", 1))
print(utf8.codepoint("héllo", 1, -1))
for p, c in utf8.codes("aé€😀") do io.write(p, ":", c, " ") end print()
print(utf8.offset("aé€", 3), utf8.offset("aé€", -1), utf8.offset("aé€", 0, 3), utf8.offset("abc", 10))
print(#utf8.charpattern, ("x€y"):match(utf8.charpattern, 2))
print(pcall(utf8.codepoint, "\xff"), pcall(utf8.char, -1), pcall(utf8.offset, "aé", 1, 3))
print(utf8.len("\u{D800}", 1, -1, true), utf8.len("\u{D800}"))
print(pcall(function() for _ in utf8.codes("a\xffb") do end end))
-- Edge cases: invalid bytes, lax mode, positions out of range.
local strs = {"", "abc", "ñandú", "\xff", "a\x80b", "\xe4\xb8\xad\xe6\x96\x87", "\xf4\x8f\xbf\xbf", "\xf4\x90\x80\x80", "\xed\xa0\x80", "\xc0\x80", "\xfd\xbf\xbf\xbf\xbf\xbf"}
for _, s in ipairs(strs) do
  io.write(tostring(utf8.len(s)), ",", tostring(utf8.len(s, 1, -1, true)), " ")
  io.write(tostring(select("#", pcall(utf8.codepoint, s, 1, -1))), ":", tostring((pcall(utf8.codepoint, s, 1, -1, true))), " ")
  for _, n in ipairs{0, 1, 2, -1, -2, 10} do io.write(tostring(utf8.offset(s, n)), ".") end
  io.write(" | ")
end
print()
print(pcall(utf8.char, -1), pcall(utf8.char, 0x7FFFFFFF), pcall(utf8.char, 0x80000000), utf8.char(72, 0x10FFFF, 0x110000):byte(1, -1))
print(pcall(utf8.codepoint, "abc", 0), pcall(utf8.codepoint, "abc", 4), pcall(utf8.codepoint, "abc", 2, 5), utf8.codepoint("abc", -1))
print(pcall(utf8.offset, "abc", 1, 5), pcall(utf8.offset, "ñ", 1, 2), utf8.offset("abc", 0, 4), pcall(utf8.len, "abc", 5), utf8.len("abc", 4))
for p, c in utf8.codes("añb") do io.write(p, "=", c, " ") end print()
print(pcall(function() for p, c in utf8.codes("a\xffb") do end end), pcall(function() for p, c in utf8.codes("a\xffb", true) do end end))
print(utf8.charpattern, ("x"):rep(3, utf8.char(233)))
