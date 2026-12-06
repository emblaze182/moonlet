-- Pattern matching: find, match, gmatch and gsub over a log-like text.
local lines = {}
for i = 1, 2000 do
  lines[i] = string.format("2026-11-30 12:%02d:%02d INFO user%d logged in from 10.0.%d.%d port %d",
    i % 60, (i * 7) % 60, i, i % 256, (i * 3) % 256, 1000 + i)
end
local text = table.concat(lines, "\n")
local found, users, ports, replaced = 0, 0, 0, 0
for _ = 1, 20 do
  for ip in text:gmatch("%d+%.%d+%.%d+%.%d+") do found = found + #ip end
  for user in text:gmatch("user(%d+)") do users = users + tonumber(user) end
  local s = 1
  while true do
    local a, b, port = text:find("port (%d+)", s)
    if not a then break end
    ports = ports + tonumber(port)
    s = b + 1
  end
  local _, n = text:gsub("(%d+):(%d+):(%d+)", "%3:%2:%1")
  replaced = replaced + n
  for line in text:gmatch("[^\n]+") do
    local date, level = line:match("^(%S+) %S+ (%u+)")
    if level ~= "INFO" then error(date) end
  end
end
print(found, users, ports, replaced)
