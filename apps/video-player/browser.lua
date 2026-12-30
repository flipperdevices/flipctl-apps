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
-- The info screen, over playback rather than over the list.
local info = false

local function basename(path)
    return path:match("([^/]+)$") or path
end

-- ASS takes { and } as its own, and a filename is somebody else's string.
local function escape(s)
    return s:gsub("\\", "\\\\"):gsub("{", "\\{"):gsub("}", "\\}")
end

local function load_list(path)
    local fd = io.open(path, "rb")
    if not fd then
        return
    end
    local data = fd:read("*a")
    fd:close()
    if not data then
        return
    end
    -- NUL-terminated paths as AppRun writes them; the last record may have no
    -- trailing NUL. Labels replace line breaks, paths are kept as they are.
    local pos = 1
    while pos <= #data do
        local stop = data:find("\0", pos, true)
        local item
        if stop then
            item = data:sub(pos, stop - 1)
            pos = stop + 1
        else
            item = data:sub(pos)
            pos = #data + 1
        end
        if item ~= "" then
            files[#files + 1] = item
            labels[#labels + 1] = (basename(item):gsub("[\r\n]+", " "))
        end
    end
end

-- Printable ASCII only, as everywhere on the panel: anything else becomes ?, and a
-- line longer than the panel is wide at the list's size ends in ..
local INFO_CHARS = 38

local function plain(s)
    s = tostring(s or ""):gsub("[\192-\255][\128-\191]*", "?"):gsub("[^\32-\126]", "?")
    if #s > INFO_CHARS then
        s = s:sub(1, INFO_CHARS - 2) .. ".."
    end
    return s
end

local function clock(seconds)
    if not seconds then
        return "-"
    end
    seconds = math.floor(seconds)
    return string.format("%02d:%02d:%02d", math.floor(seconds / 3600), math.floor(seconds / 60) % 60, seconds % 60)
end

-- What the file is and where playback is, drawn the way the list is: its own
-- ground, the list's Unifont at the list's size, one fact to a line.
--
-- mpv's own OSD message was the first answer and the wrong one: it is sized for a
-- desktop window and comes out a few blurred pixels high here, over the picture.
local function info_ass()
    local lines = { mp.get_property("filename") or "-" }
    local position = clock(mp.get_property_number("time-pos"))
        .. " / " .. clock(mp.get_property_number("duration"))
    if mp.get_property_bool("pause") then
        position = position .. "  Paused"
    end
    lines[#lines + 1] = position

    local video = mp.get_property("current-tracks/video/codec")
    if video then
        local w = mp.get_property_number("video-params/w") or mp.get_property_number("current-tracks/video/demux-w")
        local h = mp.get_property_number("video-params/h") or mp.get_property_number("current-tracks/video/demux-h")
        if w and h then
            video = string.format("%s %dx%d", video, w, h)
        end
        local fps = mp.get_property_number("container-fps")
        if fps and fps > 0 then
            video = string.format("%s %g fps", video, math.floor(fps * 100 + 0.5) / 100)
        end
    end
    lines[#lines + 1] = "Video: " .. (video or "-")

    local audio = mp.get_property("current-tracks/audio/codec")
    if audio then
        local rate = mp.get_property_number("audio-params/samplerate")
            or mp.get_property_number("current-tracks/audio/demux-samplerate")
        local channels = mp.get_property_number("audio-params/channel-count")
            or mp.get_property_number("current-tracks/audio/demux-channel-count")
        if rate then
            audio = string.format("%s %d Hz", audio, rate)
        end
        if channels then
            audio = string.format("%s %d ch", audio, channels)
        end
    end
    lines[#lines + 1] = "Audio: " .. (audio or "-")
    lines[#lines + 1] = string.format("Volume: %d%%", math.floor((mp.get_property_number("volume") or 0) + 0.5))

    local out = {
        string.format(
            "{\\an7\\pos(0,0)\\bord0\\shad0\\1c&HFFFFFF&\\p1}m 0 0 l %d 0 l %d %d l 0 %d{\\p0}",
            W, W, H, H),
    }
    for i, line in ipairs(lines) do
        out[#out + 1] = string.format("{\\an7\\pos(2,%d)\\fs13\\bord0\\shad0\\1c&H000000&}%s",
            4 + (i - 1) * ROW, escape(plain(line)))
    end
    return table.concat(out, "\n")
end

local function draw()
    if not listing then
        mp.set_osd_ass(W, H, info and info_ass() or "")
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
                "{\\an7\\pos(2,%d)\\fs13\\bord0\\shad0\\1c&HFFFFFF&}> %s", y, name)
        else
            out[#out + 1] = string.format(
                "{\\an7\\pos(2,%d)\\fs13\\bord0\\shad0\\1c&H000000&}  %s", y, name)
        end
    end
    mp.set_osd_ass(W, H, table.concat(out, "\n"))
end

local function show_list()
    listing = true
    info = false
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

-- Redrawn every second while it is up, so the position keeps moving, and at once
-- when a key changes what it shows.
local function refresh()
    if info and not listing then
        draw()
    end
end
mp.add_periodic_timer(1, refresh)
mp.observe_property("pause", "bool", refresh)
mp.observe_property("volume", "number", refresh)

mp.add_forced_key_binding("b", "info", function()
    if listing then
        return
    end
    info = not info
    draw()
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
show_list()
