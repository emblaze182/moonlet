-- Checks the links of the built site, the API docs' included: every link
-- into the site must reach a page and, with a #, a place in it; every link
-- to a file of the repository on GitHub must name one that is there. A
-- picture, style or script from another site fails too. Links to other
-- sites are counted, not followed (the build has no network).
-- Run by site/build.sh: lua5.4 links.lua <site> <repository> <site's URL> <repository's URL>

local site, work, home, repo = table.unpack(arg)
local broken, inside, files, outside = 0, 0, 0, {}

local function read(path)
  local f = io.open(path, "rb")
  local text = f and f:read("a") -- nil for a folder
  if f then f:close() end
  return text
end
local function exists(path)
  local f = io.open(path, "rb")
  if f then f:close() end
  return f ~= nil
end

local entities = {amp = "&", lt = "<", gt = ">", quot = '"', ["#39"] = "'", ["#x27"] = "'"}
local function plain(s) return (s:gsub("&(#?%w+);", entities)) end
local function decoded(s)
  return (s:gsub("%%(%x%x)", function(h) return string.char(tonumber(h, 16)) end))
end

-- A page's ids, and its links as {tag, attribute, value}; nil if no page.
local pages = {}
local function page(path)
  if pages[path] ~= nil then return pages[path] or nil end
  local text = read(site .. "/" .. path)
  pages[path] = false
  if not text then return nil end
  local p = {ids = {}, links = {}}
  text = text:gsub("<!%-%-.-%-%->", ""):gsub("(<script[^>]*>).-</script>", "%1")
  for tag, attributes in text:gmatch("<(%a[%w-]*)([^>]*)>") do
    local function attribute(name, value)
      if name == "id" then p.ids[plain(value)] = true end
      if (name == "href" or name == "src") and tag ~= "base" then p.links[#p.links + 1] = {tag, name, plain(value)} end
    end
    local rest = attributes:gsub('([%w-]+)="([^"]*)"', function(n, v) attribute(n, v) return "" end)
    for n, v in rest:gmatch("([%w-]+)=([^%s\"]+)") do attribute(n, v) end
  end
  pages[path] = p
  return p
end

-- The path `target`, read from the page `from`, with . and .. worked out.
local function resolve(from, target)
  local parts = {}
  for part in ((from:match("^(.*/)") or "") .. target):gmatch("[^/]+") do
    if part == ".." then
      if #parts == 0 then return nil end
      parts[#parts] = nil
    elseif part ~= "." then
      parts[#parts + 1] = part
    end
  end
  local path = table.concat(parts, "/")
  if target:sub(-1) == "/" or path == "" then path = (path == "" and "" or path .. "/") .. "index.html" end
  return path
end

-- What is wrong with a link, or nil.
local function wrong(from, tag, name, url)
  if url:find("^javascript:") or url:find("^data:") then return nil end
  local path = url
  if url == home or url:sub(1, #home + 1) == home .. "/" then
    from, path = "", url:sub(#home + 2)
    if path == "" then path = "index.html" end
  elseif url:find("^%a[%w+.-]*:") or url:find("^//") then
    if tag ~= "a" then return "loaded from another site" end
    local file = url:match("^" .. repo:gsub("%p", "%%%0") .. "/%a+/main/([^#]+)") -- blob or tree
    if not file then outside[url] = true return nil end
    files = files + 1
    return not exists(work .. "/" .. file) and "no such file in the repository" or nil
  end
  inside = inside + 1
  local file, place = path:match("^([^#?]*)[^#]*#?(.*)$")
  local to = file == "" and from or resolve(from, decoded(file))
  if not to then return "leads out of the site" end
  if not to:find("%.html$") then return not exists(site .. "/" .. to) and "no such file" or nil end
  local p = page(to)
  if not p then return "no such page" end
  -- A source page is linked by lines, #12 or #12-20, and has an id for each.
  if to:find("^api/src/") then place = place:match("^%d+") or place end
  if place ~= "" and not p.ids[place] and not p.ids[decoded(place)] then return "no such place in the page" end
end

local list = assert(io.popen("cd '" .. site .. "' && find . -name '*.html' | sort"))
local count = 0
for path in list:lines() do
  path = path:sub(3)
  count = count + 1
  for _, link in ipairs(page(path).links) do
    local why = wrong(path, table.unpack(link))
    if why then
      broken = broken + 1
      print(path .. ": " .. link[3] .. ": " .. why)
    end
  end
end
list:close()

local others, hosts = 0, {}
for url in pairs(outside) do
  others = others + 1
  if not url:find("^https://doc%.rust%-lang%.org/") then hosts[#hosts + 1] = url end
end
table.sort(hosts)
print(count .. " pages; " .. inside .. " links within the site, " .. files .. " to files of the repository, "
  .. broken .. " broken")
print(others .. " other addresses, not followed; outside Rust's own docs:")
for _, url in ipairs(hosts) do print("  " .. url) end
os.exit(broken == 0 and count > 0)
