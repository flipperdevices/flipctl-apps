-- The file list, drawn on mpv's own OSD.
--
-- mpv will not open a chooser, but it will hold an idle window, draw ASS into it and
-- hand us the keys, which is the whole of a list: a cursor that moves without
-- playing anything, and a key that commits. Nothing starts until you pick it.
--
-- One process throughout. The alternative was a separate program that lists files
-- and then hands over to a player, and every handover is a window closing and
-- another opening, which on this panel has already cost us an afternoon of blank
-- frames.
--
-- The ASS canvas is set to the panel's own 256x144, so a size in a style tag is a
-- size in pixels and the layout can be reasoned about directly.

local mp = require 'mp'

local W, H = 256, 144
local ROW = 15
local TOP = 16
local ROWS = math.floor((H - TOP - 4) / ROW)

local files, labels = {}, {}
local sel, first = 1, 1
local listing = true

local function basename(path)
    return path:match("([^/]+)$") or path
end

-- ASS takes { and } as its own, and a filename is somebody else's string.
local function escape(s)
    -- A word joiner after a literal backslash keeps \N and \n on one row.
    return s:gsub("\\", "\\\226\129\160"):gsub("{", "\\{"):gsub("}", "\\}")
end

-- At size 13 Unifont fits 36 narrow cells after the cursor, with a little
-- room to spare. Allow a full-width glyph for non-ASCII. mpv can use Lua 5.2,
-- so step over UTF-8 continuation bytes without relying on the utf8 library.
local ROW_CELLS = 36

local function width(text)
    local cells = 0
    for c in text:gmatch("[^\128-\191]") do
        cells = cells + (c:byte() < 128 and 1 or 2)
    end
    return cells
end

-- Keep a prefix or suffix without cutting through a UTF-8 character.
local function take(text, room, from_end)
    local used = 0
    local keep = from_end and width(text) - room or room
    for pos, c in text:gmatch("()([^\128-\191])") do
        if from_end and used >= keep then return text:sub(pos) end
        used = used + (c:byte() < 128 and 1 or 2)
        if not from_end and used > keep then return text:sub(1, pos - 1) end
    end
    return from_end and "" or text
end

local function fit_label(label, room, prefer_tail)
    if width(label) <= room then return label end
    local dir, name = label:match("^(.*)/([^/]+)$")
    dir, name = dir or "", name or label
    local folder = ""
    if dir ~= "" then
        -- Leave the name intact when possible. Keep at least a short hint
        -- even when the filename itself is too long.
        local budget = math.max(8, room - width(name) - 1)
        if width(dir) > budget then
            local tail = take(dir, budget - 2, true)
            local words = tail:match("^.-%s+(.+)$")
            dir = ".." .. (words and width(words) >= 6 and words or tail)
        end
        folder = dir .. "/"
        room = room - width(folder)
    end
    if width(name) > room then
        -- If the middle cut hid an episode number, show the end instead.
        if prefer_tail then return folder .. ".." .. take(name, room - 2, true) end
        -- The last few characters usually hold the take number and extension.
        local tail = take(name, 8, true)
        local head = take(name, room - 2 - width(tail))
        name = head .. ".." .. tail
    end
    return folder .. name
end

local function label_counts(rows)
    local counts = {}
    for _, label in ipairs(rows) do
        counts[label] = (counts[label] or 0) + 1
    end
    return counts
end

-- Grow matching labels by one folder at a time. Keep the playlist itself
-- intact: only the text on the panel needs to change.
local function distinguish_labels()
    local dirs = {}
    local root = (os.getenv("VIDEO_ROOT") or ""):gsub("/+$", "")
    for i, path in ipairs(files) do
        dirs[i] = (path:match("^(.*)/") or ""):gsub("/+$", "")
    end

    repeat
        local counts = label_counts(labels)
        local changed = false
        for i, label in ipairs(labels) do
            if counts[label] > 1 and dirs[i] then
                local dir = dirs[i]
                local parent = dir == root and "." or basename(dir)
                dirs[i] = dir ~= root and dir:match("^(.*)/") or nil
                labels[i] = parent:gsub("[\r\n]+", " ") .. "/" .. label
                changed = true
            end
        end
    until not changed

    -- Compare the alternate endings within each group of matching rows.
    -- A copy and its original may end up with the same ending, even though
    -- the longer endings separate episodes within each group.
    local full, short, first, split = labels, {}, {}, {}
    for i, label in ipairs(full) do
        short[i] = fit_label(label, ROW_CELLS)
    end
    local initial = label_counts(short)
    labels = {}
    for i, label in ipairs(short) do
        labels[i] = label
        if initial[label] > 1 then
            local ending = fit_label(full[i], ROW_CELLS, true)
            first[label] = first[label] or ending
            if ending ~= first[label] then split[label] = true end
            labels[i] = ending
        end
    end

    -- Number remaining collisions. Check again because a real name can
    -- itself start with a row number.
    local numbered = {}
    repeat
        local counts = label_counts(labels)
        local changed = false
        for i, label in ipairs(labels) do
            if counts[label] > 1 and not numbered[i] then
                local prefix = i .. ": "
                labels[i] = prefix .. fit_label(full[i], ROW_CELLS - #prefix, split[short[i]])
                numbered[i] = true
                changed = true
            end
        end
    until not changed
end

local function load_list(path)
    local fd = io.open(path, "r")
    if not fd then
        return
    end
    for line in fd:lines() do
        if line ~= "" then
            files[#files + 1] = line
            labels[#labels + 1] = basename(line)
        end
    end
    fd:close()
end

local function draw()
    if not listing then
        mp.set_osd_ass(W, H, "")
        return
    end
    if #files == 0 then
        mp.set_osd_ass(W, H, string.format(
            "{\\an7\\pos(0,0)\\bord0\\shad0\\1c&HFFFFFF&\\p1}m 0 0 l %d 0 l %d %d l 0 %d{\\p0}\n"
            .. "{\\an7\\pos(4,4)\\fs13\\bord0\\shad0\\1c&H000000&}"
            .. "No videos found.\\NPut some in your home folder.", W, W, H, H))
        return
    end

    -- The window follows the cursor rather than paging, so a held key scrolls
    -- smoothly instead of jumping a screen at a time.
    if sel < first then
        first = sel
    elseif sel >= first + ROWS then
        first = sel - ROWS + 1
    end

    -- The list paints its own ground. mpv's idle window is black, and this panel's
    -- own screens are dark on light, so a list drawn straight onto it would be black
    -- on black. Playback is left alone: a video fills the window itself.
    local out = {
        string.format(
            "{\\an7\\pos(0,0)\\bord0\\shad0\\1c&HFFFFFF&\\p1}m 0 0 l %d 0 l %d %d l 0 %d{\\p0}",
            W, W, H, H),
        string.format("{\\an7\\pos(4,2)\\fs11\\bord0\\shad0\\1c&H000000&}%d / %d", sel, #files),
    }
    for i = first, math.min(first + ROWS - 1, #files) do
        local y = TOP + (i - first) * ROW
        local name = escape(labels[i])
        if i == sel then
            -- Both a bar and an arrow. The bar reads better at this size, but it is
            -- one ASS drawing command away from being invisible, and a list whose
            -- cursor cannot be seen is a list that cannot be used, so the arrow is
            -- there as the thing that cannot fail to draw.
            out[#out + 1] = string.format(
                "{\\an7\\pos(0,%d)\\bord0\\shad0\\1c&H000000&\\p1}m 0 0 l %d 0 l %d %d l 0 %d{\\p0}",
                y - 1, W, W, ROW, ROW)
            out[#out + 1] = string.format(
                "{\\an7\\pos(2,%d)\\q2\\fs13\\bord0\\shad0\\1c&HFFFFFF&}> %s", y, name)
        else
            out[#out + 1] = string.format(
                "{\\an7\\pos(2,%d)\\q2\\fs13\\bord0\\shad0\\1c&H000000&}  %s", y, name)
        end
    end
    mp.set_osd_ass(W, H, table.concat(out, "\n"))
end

local function show_list()
    listing = true
    mp.set_property_bool("pause", true)
    draw()
end

local function hide_list()
    listing = false
    draw()
end

local function play()
    if #files == 0 then
        return
    end
    hide_list()
    -- loadfile is a request, not a load: the file arrives later, and unpausing here
    -- races the arrival. file-loaded below is the moment there is something to
    -- unpause.
    mp.commandv("loadfile", files[sel], "replace")
end

local function move(by)
    if #files == 0 then
        return
    end
    sel = math.max(1, math.min(#files, sel + by))
    draw()
end

-- One set of bindings, branching on the mode, because a key that means two things is
-- easier to hold in the head than a key that exists half the time.
mp.add_forced_key_binding("UP", "up", function()
    if listing then move(-1) else mp.commandv("add", "volume", 5) end
end, { repeatable = true })

mp.add_forced_key_binding("DOWN", "down", function()
    if listing then move(1) else mp.commandv("add", "volume", -5) end
end, { repeatable = true })

mp.add_forced_key_binding("LEFT", "left", function()
    if listing then move(-ROWS) else mp.commandv("seek", -5) end
end, { repeatable = true })

mp.add_forced_key_binding("RIGHT", "right", function()
    if listing then move(ROWS) else mp.commandv("seek", 5) end
end, { repeatable = true })

mp.add_forced_key_binding("ENTER", "enter", function()
    if listing then play() else mp.commandv("cycle", "pause") end
end)

-- The one key that crosses between the two modes, in both directions.
mp.add_forced_key_binding("x", "list", function()
    if listing then
        if mp.get_property("path") then hide_list() end
    else
        show_list()
    end
end)

mp.add_forced_key_binding("b", "info", function()
    if listing then
        return
    end
    mp.osd_message(string.format("%s\n%s / %s   vol %s",
        mp.get_property("filename") or "",
        mp.get_property_osd("time-pos") or "0",
        mp.get_property_osd("duration") or "0",
        mp.get_property_osd("volume") or "0"), 3)
end)

mp.add_forced_key_binding("z", "leave", function()
    if listing then mp.commandv("quit") else show_list() end
end)

-- Playback proper starts here rather than beside the loadfile that asked for it.
mp.register_event("file-loaded", function()
    if not listing then
        mp.set_property_bool("pause", false)
    end
end)

-- A file that ends or fails puts the list back rather than leaving a dead window.
--
-- Only those two reasons. Replacing one file with another also ends a file, with
-- reason "stop", and treating that as the end of playback made every play after the
-- first load the file and then immediately pause it and return to the list.
mp.register_event("end-file", function(event)
    if event.reason == "eof" or event.reason == "error" then
        show_list()
    end
end)

load_list(mp.get_opt("browser-list") or "")
distinguish_labels()
show_list()
