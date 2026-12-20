local mp = require "mp"
local R = require "renderer"

local M = {}

local function format_time(sec)
    if type(sec) ~= "number" or sec ~= sec or sec < 0 or sec == math.huge then
        return "00:00"
    end
    local total = math.floor(sec)
    local h = math.floor(total / 3600)
    local m = math.floor((total % 3600) / 60)
    local s = total % 60
    if h > 0 then
        return string.format("%02d:%02d:%02d", h, m, s)
    end
    return string.format("%02d:%02d", m, s)
end

local function current_track_label(kind, prop)
    local cur = mp.get_property_number(prop, 0)
    for _, t in ipairs(mp.get_property_native("track-list") or {}) do
        if t.type == kind and t.id == cur then
            local parts = {}
            if t.lang and t.lang ~= "" then parts[#parts + 1] = t.lang end
            if kind == "audio" and t.codec and t.codec ~= "" then
                parts[#parts + 1] = t.codec
            end
            if kind == "audio" and t["demux-channel-count"] then
                parts[#parts + 1] = tostring(t["demux-channel-count"]) .. "ch"
            end
            if #parts > 0 then return table.concat(parts, " · ") end
            return "Track " .. t.id
        end
    end
    return "Off"
end

local function build_root(state)
    local playlist = mp.get_property_native("playlist") or {}
    local chapters = mp.get_property_native("chapter-list") or {}
    local chapter = mp.get_property_number("chapter", -1)
    local chapter_value = nil
    if chapters[chapter + 1] then
        chapter_value = string.format("%d/%d", chapter + 1, #chapters)
    end
    return {
        title = nil,
        width = 370,
        items = {
            { label = "Playlist", value = tostring(#playlist), submenu = "playlist" },
            { label = "Chapters", value = chapter_value, submenu = "chapters" },
            { label = "Audio", value = current_track_label("audio", "aid"), submenu = "audio" },
            { label = "Subtitles", value = current_track_label("sub", "sid"), submenu = "subtitles" },
            { label = "Video", value = (state and state.shader_mode) or "auto", submenu = "video" },
            { label = "Playback", value = string.format("%.2fx", mp.get_property_number("speed", 1.0)), submenu = "playback" },
            { label = "Window", submenu = "window" },
            { label = "Tools", submenu = "tools" },
            { kind = "separator" },
            { label = "Lock controls", action = function() mp.commandv("script-message", "neon-lock-controls") end },
            { label = "Quit", action = function() mp.commandv("quit") end },
        },
    }
end

local has_input, input = pcall(require, "mp.input")

local function safe_label(value)
    if type(value) ~= "string" or #value > 1024 then return nil end
    local text = value:gsub("%c", " "):gsub("\226\128[\170-\174]", ""):gsub("\226\129[\166-\169]", "")
    text = text:match("^%s*(.-)%s*$")
    if text ~= "" then return text end
end

local function playlist_label(entry, i)
    local path = entry.filename or ""
    if not path:find("://", 1, true) then
        return safe_label(entry.title) or safe_label(path:match("([^/\\]+)$")) or ("Item " .. i)
    end
    local fallback = "Stream " .. i
    local tail = path:match("^[^?#]-://[^/?#]+(/[^?#]*)")
    local name = tail and tail:match("([^/]+)$")
    if not name or #name > 1024 then return fallback end
    name = safe_label((name:gsub("%%(%x%x)", function(hex) return string.char(tonumber(hex,16)) end)))
    if not name or name:find("[/\\?#=&:@%%]") or not name:lower():match("%.[a-z0-9]+$") then return fallback end
    local stem, ext = name:match("^(.+)%.([^.]*)$")
    if not stem or not ({mkv=true, mp4=true, m4v=true, webm=true, mov=true, avi=true, ts=true})[ext:lower()] then
        return fallback
    end
    for token in stem:gmatch("[%w_%-]+") do
        if #token >= 24 and (token:find("%d") or token:match("^%x+$")) then return fallback end
    end
    return name
end

local function add_find(items, current, prompt)
    if not has_input or #items < 12 then return 0 end
    local labels, actions = {}, {}
    for i, row in ipairs(items) do
        labels[i], actions[i] = i .. "   " .. row.label, row.action
    end
    table.insert(items, 1, {
        label = prompt,
        action = function()
            input.select({
                prompt = prompt, items = labels, default_item = math.max(1,current+1),
                submit = function(i) if actions[i] then actions[i]() end end,
            })
        end,
    })
    return 1
end

local function play_entry(id, idx, filename)
    local list = mp.get_property_native("playlist") or {}
    if id then
        for i, entry in ipairs(list) do
            if entry.id == id then return mp.commandv("playlist-play-index", i-1) end
        end
    elseif list[idx+1] and list[idx+1].filename == filename then
        return mp.commandv("playlist-play-index", idx)
    end
    mp.osd_message("Item no longer in playlist", 1400)
end

local function catalog(state)
    if not state or type(state.generation) ~= "number" then return end
    local raw = mp.get_property_native("user-data/neon/catalog")
    if type(raw) ~= "string" or raw == "" then return end
    local ok, data = pcall(require("mp.utils").parse_json, raw)
    if ok and type(data) == "table" and data.generation == state.generation
        and type(data.tracks) == "table" then return data end
end

local function discover(generation, kind, value, slot)
    mp.commandv("script-message", "neon-find", string.format("%.0f", generation), kind, value or "", slot or "")
end

local function build_playlist(state)
    local items = {}
    local pl = mp.get_property_native("playlist") or {}
    local pos = mp.get_property_number("playlist-pos", -1)
    for i, entry in ipairs(pl) do
        local idx, id, filename = i-1, entry.id, entry.filename
        items[#items + 1] = {
            label = playlist_label(entry, i),
            pill = (idx == pos) and "NOW" or nil,
            pill_active = (idx == pos),
            action = function() play_entry(id, idx, filename) end,
        }
    end
    local offset = add_find(items, pos, "Find in playlist")
    if #items > 0 then
        items[#items + 1] = { kind = "separator" }
    end
    local data = catalog(state)
    if #pl == 1 and has_input and data and data.episodes then
        items[#items + 1] = {
            label = "More episodes", value = "In folder",
            action = function() discover(data.generation, "episodes") end,
        }
    end
    local loop_pl = mp.get_property("loop-playlist", "no")
    items[#items + 1] = {
        label = "Previous Item",
        action = function() mp.commandv("playlist-prev", "weak") end,
    }
    items[#items + 1] = {
        label = "Next Item",
        action = function() mp.commandv("playlist-next", "weak") end,
    }
    items[#items + 1] = {
        label = "Loop Playlist",
        pill = (loop_pl ~= "no") and "ON" or nil,
        pill_active = (loop_pl ~= "no"),
        keep_open = true,
        action = function() mp.commandv("cycle-values", "loop-playlist", "inf", "no") end,
    }
    items[#items + 1] = {
        label = "Shuffle Playlist",
        action = function() mp.commandv("playlist-shuffle") end,
    }
    items[#items + 1] = {
        label = "Unshuffle Playlist",
        action = function() mp.commandv("playlist-unshuffle") end,
    }
    return { title = "Playlist", focus = pos >= 0 and pos+1+offset or nil, width = 400, items = items }
end

local function build_chapters()
    local items = {}
    local chaps = mp.get_property_native("chapter-list") or {}
    local cur = mp.get_property_number("chapter", -1)
    local entry = mp.get_property_number("playlist-pos", -1)
    local entry_id = mp.get_property_number("playlist/" .. entry .. "/id", -1)
    for i, ch in ipairs(chaps) do
        local idx = i - 1
        items[#items + 1] = {
            label = safe_label(ch.title) or ("Chapter " .. i),
            value = format_time(ch.time),
            pill = (idx == cur) and "NOW" or nil,
            pill_active = (idx == cur),
            action = function()
                local pos = mp.get_property_number("playlist-pos", -1)
                local now = (mp.get_property_native("chapter-list") or {})[idx+1]
                if mp.get_property_number("playlist/" .. pos .. "/id", -1) == entry_id
                    and now and now.time == ch.time and now.title == ch.title then
                    mp.set_property_number("chapter", idx)
                else
                    mp.osd_message("Chapters changed", 1400)
                end
            end,
        }
    end
    if #items == 0 then
        items[#items + 1] = { label = "No chapters", disabled = true }
    end
    local offset = add_find(items, cur, "Find chapter")
    local generation = (mp.get_property_native("user-data/neon/lookup") or "")
    if has_input and generation:match("^%d+$") then
        items[#items+1] = {
            label = "Set AniSkip episode",
            action = function()
                input.get({
                    prompt = "MyAnimeList ID and episode  (52991  3)",
                    submit = function(line)
                        local id, ep = line:match("^%s*(%d+)%s+(%d+)%s*$")
                        if generation ~= (mp.get_property_native("user-data/neon/lookup") or "") then
                            mp.osd_message("Video changed", 1400)
                        elseif not id or #id > 8 or tonumber(id) < 1 or tonumber(ep) < 1 or tonumber(ep) > 4999 then
                            mp.osd_message("Enter an ID and episode number", 1800)
                        else
                            mp.commandv("script-message","neon-lookup-episode",generation,id,ep)
                        end
                    end,
                })
            end,
        }
    end
    return { title = "Chapters", focus = cur >= 0 and cur+1+offset or nil, width = 390, items = items }
end

local function device_present(devices, name)
    if type(devices) ~= "table" then return false end
    for _, device in ipairs(devices) do
        if device.name == name then return true end
    end
    return false
end

local function request_device(name)
    if name == mp.get_property("audio-device","auto") then return end
    if name ~= "auto" and not device_present(mp.get_property_native("audio-device-list"),name) then
        mp.osd_message("Device unavailable",1500)
        return
    end
    if mp.get_property_number("aid") then mp.set_property_bool("pause",true) end
    local ok = mp.set_property("audio-device",name)
    if not ok then mp.osd_message("Could not switch output",1600) end
end

local selected_device
mp.observe_property("audio-device-list","native",function(_,devices)
    local name = mp.get_property("audio-device","auto")
    if name=="auto" or not devices then selected_device=nil return end
    if device_present(devices,name) then
        selected_device=name
    elseif name==selected_device then
        selected_device=nil
        if mp.get_property_number("aid") and not mp.get_property_bool("idle-active") then
            mp.set_property_bool("pause",true)
            mp.osd_message("Audio device disconnected",2000)
        end
    end
end)
mp.observe_property("audio-device","string",function(_,name)
    selected_device=nil
    if name and name~="auto" and device_present(mp.get_property_native("audio-device-list"),name) then
        selected_device=name
    end
end)

local function build_audio_devices()
    local items = {}
    local devices = mp.get_property_native("audio-device-list") or {}
    local cur = mp.get_property("audio-device", "auto")
    for _, dev in ipairs(devices) do
        local active = (dev.name == cur)
        items[#items + 1] = {
            label = (dev.description and dev.description ~= "") and dev.description or dev.name,
            pill = active and "SET" or nil,
            pill_active = active,
            action = function() request_device(dev.name) end,
        }
    end
    if not device_present(devices,"auto") then
        table.insert(items,1,{label="Auto",pill=cur=="auto" and "ON" or nil, pill_active=cur=="auto",
            action=function() request_device("auto") end})
    end
    return { title = "Output device", width = 390, items = items }
end

local function build_acoustics(state)
    local cur = (state and state.acoustics) or "reference"
    local modes = {
        { id = "reference", label = "Reference" },
        { id = "night", label = "Night Cinema" },
        { id = "headphones", label = "Headphone Crossfeed" },
    }
    local items = {}
    for _, m in ipairs(modes) do
        local active = (cur == m.id)
        items[#items + 1] = {
            label = m.label,
            pill = active and "ON" or nil,
            pill_active = active,
            keep_open = true,
            action = function() mp.commandv("script-message", "neon-set-acoustics", m.id) end,
        }
    end
    return { title = "Acoustics", width = 310, items = items }
end

local function build_audio(state)
    local items = {}
    local tracks = mp.get_property_native("track-list") or {}
    local aid = mp.get_property_number("aid", 0)
    for _, t in ipairs(tracks) do
        if t.type == "audio" then
            local parts = {}
            if t.title and t.title ~= "" then parts[#parts + 1] = t.title end
            if t.lang and t.lang ~= "" then parts[#parts + 1] = "[" .. t.lang .. "]" end
            local label = (#parts > 0) and table.concat(parts, " ") or ("Track " .. t.id)
            local active = (t.id == aid)
            local meta = {}
            if t.codec and t.codec ~= "" then meta[#meta + 1] = t.codec end
            if t["demux-channel-count"] then meta[#meta + 1] = tostring(t["demux-channel-count"]) .. "ch" end
            items[#items + 1] = {
                label = label,
                value = (#meta > 0) and table.concat(meta, " · ") or nil,
                checked = active,
                action = function() mp.set_property_number("aid", t.id) end,
            }
        end
    end
    items[#items + 1] = { kind = "separator" }
    items[#items + 1] = { label = "Output Device", submenu = "audio_devices" }
    items[#items + 1] = {
        label = "Acoustics",
        value = (state and state.acoustics) or "reference",
        submenu = "acoustics",
    }
    local muted = mp.get_property_bool("mute", false)
    items[#items + 1] = {
        label = "Mute",
        pill = muted and "ON" or nil,
        pill_active = muted,
        keep_open = true,
        action = function() mp.commandv("cycle", "mute") end,
    }
    local volume = mp.get_property_number("volume", 70)
    if volume ~= volume then volume = 0 end
    local volume_max = mp.get_property_number("volume-max", 200)
    if volume_max ~= volume_max or volume_max < 1 then volume_max = 200 end
    items[#items + 1] = {
        kind = "slider",
        label = "Volume",
        value = tostring(math.floor(volume + 0.5)) .. "%",
        slider_value = math.max(0, math.min(1, volume / volume_max)),
        slider_step = 5 / volume_max,
        keep_open = true,
        on_slider = function(frac)
            mp.set_property_number("volume", math.max(0, math.min(volume_max, math.floor(frac * volume_max + 0.5))))
        end,
    }
    items[#items + 1] = {
        label = "Audio Delay +0.1s",
        value = string.format("%.1fs", mp.get_property_number("audio-delay", 0)),
        keep_open = true,
        action = function() mp.commandv("add", "audio-delay", "0.1") end,
    }
    items[#items + 1] = {
        label = "Audio Delay -0.1s",
        keep_open = true,
        action = function() mp.commandv("add", "audio-delay", "-0.1") end,
    }
    items[#items+1]={label="Fine sync",submenu="audio_sync"}
    items[#items+1]={label="Signal",submenu="audio_signal"}
    return { title = "Audio", width = 440, items = items }
end

local function build_sub_tracks(is_secondary, state)
    local data = catalog(state)
    local duplicates = {}
    local focus = 1
    local items = {}
    local tracks = mp.get_property_native("track-list") or {}
    local prop = is_secondary and "secondary-sid" or "sid"
    local cur = mp.get_property_number(prop, 0)
    local function select_track(id)
        if state and type(state.generation) == "number" then
            mp.commandv("script-message", "neon-select-sub", prop, tostring(id), string.format("%.0f", state.generation))
        else
            mp.set_property(prop, id == 0 and "no" or tostring(id))
            mp.set_property_bool(is_secondary and "secondary-sub-visibility" or "sub-visibility", id ~= 0)
        end
    end
    local other = mp.get_property_number(is_secondary and "sid" or "secondary-sid", 0)
    items[#items + 1] = {
        label = "None",
        pill = (cur == 0) and "ON" or nil,
        pill_active = (cur == 0),
        action = function() select_track(0) end,
    }
    for _, t in ipairs(tracks) do
        if t.type == "sub" then
            local info = data and data.tracks[tostring(t.id)]
            local name = safe_label(t.title)
            if name and (name:find("://", 1, true) or name:find("[/\\]")) then name = nil end
            local lang = safe_label(t.lang)
            local label, detail
            if info then
                lang = lang or safe_label(info.lang)
                label = (lang and (lang:upper() .. " · ") or "") .. info.role
                if name and not name:find("OpenSubtitles", 1, true)
                    and name:lower() ~= info.role:lower() then
                    label = label .. " · " .. name
                end
                detail = (safe_label(t.codec) or ""):upper()
                if info.source ~= "Embedded" then detail = info.source end
            else
                label = name or (not lang and ("Subtitle " .. t.id)) or ""
                if lang then label = (name and label .. " " or "") .. "[" .. lang .. "]" end
            end
            local first = duplicates[label]
            if first then
                first.item.label = "#" .. first.id .. "  " .. label
                label = "#" .. t.id .. "  " .. label
            end
            local active = (t.id == cur)
            if active then focus = #items + 1 end
            local occupied = t.id == other
            items[#items + 1] = {
                label = label,
                disabled = occupied and not (state and state.generation),
                value = occupied and (cur > 0 and "Swap" or "Move") or detail,
                pill = active and "ON" or nil,
                pill_active = active,
                action = function() select_track(t.id) end,
            }
            if not first then duplicates[label] = { item = items[#items], id = t.id } end
        end
    end
    focus = focus + add_find(items, focus - 1, "Filter tracks")
    if data and has_input then
        items[#items + 1] = { kind = "separator" }
        items[#items + 1] = {
            label = "Load subtitle file",
            action = function()
                input.get({
                    prompt = "Subtitle file path",
                    submit = function(path) discover(data.generation, "local", path, prop) end,
                })
            end,
        }
        if data.online then
            items[#items + 1] = {
                label = "Find subtitles", value = "OpenSubtitles",
                action = function()
                    input.get({
                        prompt = "Title | language",
                        default_text = (safe_label(data.hint) or "") .. " | en",
                        submit = function(text) discover(data.generation, "search", text, prop) end,
                    })
                end,
            }
        end
    end
    if cur > 0 then
        items[#items + 1] = { kind = "separator" }
        local prefix = is_secondary and "secondary-sub-" or "sub-"
        local delay = mp.get_property_number(prefix .. "delay", 0)
        local visible = mp.get_property_bool(prefix .. "visibility", true)
        items[#items + 1] = {
            label = "Visible", pill = visible and "ON" or "OFF", pill_active = visible, keep_open = true,
            action = function() mp.commandv("cycle", prefix .. "visibility") end,
        }
        for _, step in ipairs({-100, -25, 0, 25, 100}) do
            items[#items + 1] = {
                label = step == 0 and "Reset timing" or string.format("Delay %+d ms", step),
                value = step == 0 and string.format("%+.0f ms", delay * 1000) or nil,
                keep_open = true,
                action = function()
                    if step == 0 then mp.set_property_number(prefix .. "delay", 0)
                    else mp.commandv("add", prefix .. "delay", tostring(step / 1000)) end
                end,
            }
        end
    end
    return {
        title = is_secondary and "SECONDARY SUBTITLE" or "PRIMARY SUBTITLE",
        width = 500, focus = focus,
        items = items,
    }
end

local function build_subtitles(state)
    local mode = (state and state.sub_mode) or "primary"
    local vis = mp.get_property_bool("sub-visibility", true)
    return {
        title = "Subtitles",
        width = 370,
        items = {
            {
                label = "Mode: Primary",
                pill = (mode == "primary") and "ON" or nil,
                pill_active = (mode == "primary"),
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-set-sub-mode", "primary") end,
            },
            {
                label = "Mode: Dual",
                value = (state and state.dual_available == false) and "Waiting" or nil,
                pill = (mode == "dual") and "ON" or nil,
                pill_active = (mode == "dual"),
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-set-sub-mode", "dual") end,
            },
            {
                label = "Mode: Off",
                pill = (mode == "off") and "ON" or nil,
                pill_active = (mode == "off"),
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-set-sub-mode", "off") end,
            },
            { kind = "separator" },
            { label = "Primary Track", submenu = "sub_primary" },
            { label = "Secondary Track", submenu = "sub_secondary" },
            {
                label = "Search Dialogue",
                value = "Ctrl+F",
                action = function() mp.commandv("script-message", "neon-sub-search-toggle") end,
            },
            { kind = "separator" },
            {
                label = "Visibility",
                pill = vis and "ON" or nil,
                pill_active = vis,
                keep_open = true,
                action = function() mp.commandv("cycle", "sub-visibility") end,
            },
            {
                label = "Sub Delay +0.1s",
                value = string.format("%.1fs", mp.get_property_number("sub-delay", 0)),
                keep_open = true,
                action = function() mp.commandv("add", "sub-delay", "0.1") end,
            },
            {
                label = "Sub Delay -0.1s",
                keep_open = true,
                action = function() mp.commandv("add", "sub-delay", "-0.1") end,
            },
            {
                label = "Sub Scale +0.1",
                value = string.format("%.1f", mp.get_property_number("sub-scale", 1.0)),
                keep_open = true,
                action = function() mp.commandv("add", "sub-scale", "0.1") end,
            },
            {
                label = "Sub Scale -0.1",
                keep_open = true,
                action = function() mp.commandv("add", "sub-scale", "-0.1") end,
            },
        },
    }
end

local function build_shader_modes(state)
    local cur = (state and state.shader_mode) or "auto"
    local modes = {
        { id = "auto", label = "Auto" },
        { id = "purist", label = "Purist (No Shaders)" },
        { id = "anime", label = "Anime" },
        { id = "cinema", label = "Cinema" },
    }
    local items = {}
    for _, m in ipairs(modes) do
        local active = (cur == m.id)
        items[#items + 1] = {
            label = m.label,
            pill = active and "ON" or nil,
            pill_active = active,
            keep_open = true,
            action = function() mp.commandv("script-message", "neon-set-shader-mode", m.id) end,
        }
    end
    return { title = "Shader mode", width = 310, items = items }
end

local function build_video(state)
    local deband = mp.get_property_bool("deband", false)
    local bpp_str = (state and type(state.effective_bpp) == "number" and state.effective_bpp == state.effective_bpp) and string.format("BPP %.3f", state.effective_bpp) or ""
    local smooth = (state and state.smooth_pans) or false
    return {
        title = "Video",
        width = 370,
        items = {
            {
                label = "Shader Mode",
                value = (state and state.shader_mode) or "auto",
                submenu = "shader_modes",
            },
            {
                label = "Deband",
                value = bpp_str,
                pill = deband and "ON" or nil,
                pill_active = deband,
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-deband-toggle") end,
            },
            {
                label = "Smooth Pans",
                pill = smooth and "ON" or nil,
                pill_active = smooth,
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-toggle-smooth-pans") end,
            },
            { kind = "separator" },
            {
                label = "Cycle Aspect Ratio",
                action = function() mp.commandv("cycle-values", "video-aspect-override", "16:9", "4:3", "2.35:1", "-1") end,
            },
            {
                label = "Rotate 90 deg",
                action = function() mp.commandv("cycle-values", "video-rotate", "90", "180", "270", "0") end,
            },
            {
                label = "Screenshot (with subs)",
                action = function() mp.commandv("screenshot", "subtitles") end,
            },
            {
                label = "Signal", submenu = "video_signal",
            },
            {
                label = "Screenshot (video only)",
                action = function() mp.commandv("screenshot", "video") end,
            },
        },
    }
end

local function build_speed()
    local cur = mp.get_property_number("speed", 1.0)
    local presets = { 0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0 }
    local items = {}
    for _, sp in ipairs(presets) do
        local active = math.abs(cur - sp) < 0.02
        items[#items + 1] = {
            label = string.format("%.2fx", sp),
            pill = active and "ON" or nil,
            pill_active = active,
            action = function() mp.set_property_number("speed", sp) end,
        }
    end
    return { title = "Speed", width = 240, items = items }
end

local function build_playback()
    local paused = mp.get_property_bool("pause", false)
    local loop_f = mp.get_property("loop-file", "no")
    return {
        title = "Playback",
        width = 320,
        items = {
            {
                label = paused and "Resume" or "Pause",
                action = function() mp.commandv("cycle", "pause") end,
            },
            {
                label = "Speed",
                value = string.format("%.2fx", mp.get_property_number("speed", 1.0)),
                submenu = "speed",
            },
            {
                label = "A-B Loop",
                action = function() mp.commandv("ab-loop") end,
            },
            {
                label = "Loop File",
                pill = (loop_f ~= "no") and "ON" or nil,
                pill_active = (loop_f ~= "no"),
                keep_open = true,
                action = function() mp.commandv("cycle-values", "loop-file", "inf", "no") end,
            },
            {
                label = "Reload Current",
                action = function()
                    local path = mp.get_property("path")
                    if path then mp.commandv("loadfile", path, "replace") end
                end,
            },
        },
    }
end

local function build_window()
    local fs = mp.get_property_bool("fullscreen", false)
    local ontop = mp.get_property_bool("ontop", false)
    local border = mp.get_property_bool("border", true)
    local tbar = mp.get_property_bool("title-bar", true)
    return {
        title = "Window",
        width = 300,
        items = {
            {
                label = "Fullscreen",
                pill = fs and "ON" or nil,
                pill_active = fs,
                keep_open = true,
                action = function() mp.commandv("cycle", "fullscreen") end,
            },
            {
                label = "Always On Top",
                pill = ontop and "ON" or nil,
                pill_active = ontop,
                keep_open = true,
                action = function() mp.commandv("cycle", "ontop") end,
            },
            {
                label = "Window Border",
                pill = border and "ON" or nil,
                pill_active = border,
                keep_open = true,
                action = function() mp.commandv("cycle", "border") end,
            },
            {
                label = "Title Bar",
                pill = tbar and "ON" or nil,
                pill_active = tbar,
                keep_open = true,
                action = function() mp.commandv("cycle", "title-bar") end,
            },
        },
    }
end

local function reading(key)
    local value = mp.get_property_number(key)
    if type(value) == "number" and value >= 0 and value < math.huge then return value end
end

function M.buffer_summary()
    local seconds = reading("demuxer-cache-duration")
    local speed = reading("speed")
    if not seconds or not speed or speed == 0 then return "–" end
    if mp.get_property_bool("paused-for-cache") then return "Buffering" end
    return string.format("%.1f s ahead", seconds / speed)
end

local function detail(label, value)
    return {label = label, value = value or "–", disabled = true}
end

local function signed_ms(key)
    local n = mp.get_property_number(key)
    if n and math.abs(n) < 100000 then return string.format("%+.0f ms", n * 1000) end
end

local function audio_signal()
    local function format_path(key)
        local hz = reading(key .. "/samplerate")
        local channels = reading(key .. "/channel-count")
        if not hz or hz == 0 then return nil end
        return string.format("%g kHz", hz/1000) .. (channels and channels > 0 and (" · " .. channels .. " ch") or "")
    end
    local filters = mp.get_property_native("af")
    local out = mp.get_property("audio-out-params/format")
    local encoded = out and out:lower():match("^spdif")
    return {title="Audio signal", width=420, items={
        detail("Input", format_path("audio-params")),
        detail("Output", format_path("audio-out-params")),
        detail("Format", encoded and "Passthrough" or out),
        detail("Driver", mp.get_property("current-ao")),
        detail("Filters", type(filters)=="table" and tostring(#filters)),
        detail("Speed", string.format("%g×", mp.get_property_number("speed",1))),
        detail("Audio delay", signed_ms("audio-delay")),
        detail("A/V sync", signed_ms("avsync")),
    }}
end

local function video_signal()
    local decoder=mp.get_property("hwdec-current")
    local fps=reading("container-fps")
    local speed=reading("speed")
    local passes=mp.get_property_native("vo-passes")
    local fresh=type(passes)=="table" and passes.fresh
    local cost
    if type(fresh)=="table" and #fresh>0 then
        local sum=0
        for _,pass in ipairs(fresh) do
            if type(pass.avg)~="number" or pass.avg<=0 then sum=0 break end
            sum=sum+pass.avg
        end
        if sum>0 then cost=string.format("%.2f ms",sum/1e6) end
    end
    local list=mp.get_property_native("glsl-shaders")
    local names={}
    if type(list)=="table" then
        for _,path in ipairs(list) do
            if type(path)=="string" then
                local stem=path:match("([^/\\]+)%.glsl$")
                names[#names+1]=stem and stem:match("^[%w_%.%-]+$") or "Custom"
            end
        end
    end
    return {title="Video signal",width=480,items={
        detail("Playback",mp.get_property_native("user-data/neon/pressure")),
        detail("Decoder",decoder=="no" and "Software" or decoder),
        detail("Pixel format",mp.get_property("video-params/hw-pixelformat") or mp.get_property("video-params/pixelformat")),
        detail("Transfer",mp.get_property("video-params/gamma")),
        detail("Primaries",mp.get_property("video-params/primaries")),
        detail("Output",mp.get_property("current-vo")),
        detail("Frame budget",fps and fps>0 and speed and speed>0 and string.format("%.2f ms",1000/(fps*speed))),
        detail("Render passes",cost),
        detail("Decoder drops",reading("decoder-frame-drop-count")),
        detail("Output drops",reading("frame-drop-count")),
        detail("Configured",type(list)=="table" and (#names>0 and table.concat(names," + ") or "None")),
    }}
end

local function audio_sync()
    local items={}
    for _,ms in ipairs({-100,-25,-10,0,10,25,100}) do
        local label=ms==0 and "Reset delay" or string.format("%+d ms",ms)
        items[#items+1]={label=label,value=ms==0 and signed_ms("audio-delay") or nil,keep_open=true,
            action=function()
                local delay=mp.get_property_number("audio-delay",0)
                mp.set_property_number("audio-delay",ms==0 and 0 or delay+ms/1000)
            end}
    end
    return {title="Fine sync",width=320,items=items}
end

local function buffer_page(state)
    local cache = state and type(state.cache) == "table" and state.cache or {}
    local rate = reading("cache-speed")
    local speed = reading("speed")
    local media = tonumber(cache.bitrate_mbps)
    local forward = reading("demuxer-max-bytes")
    local back = reading("demuxer-max-back-bytes")
    local buffered = reading("demuxer-cache-state/fw-bytes")
    local wait = reading("cache-pause-wait")
    local row = detail
    return {
        title = "Buffer", width = 370,
        items = {
            row("Playback", M.buffer_summary()),
            row("Receiving", rate and string.format("%.1f Mb/s", rate * 8 / 1000000)),
            row("Estimated demand", cache.active and speed and media and media > 0
                and string.format("%.1f Mb/s", media * speed)),
            { kind = "separator" },
            row("Forward limit", forward and string.format("%.0f MiB", forward / 1048576)),
            row("Rewind limit", back and string.format("%.0f MiB", back / 1048576)),
            row("Buffered data", buffered and string.format("%.1f MiB",buffered/1048576)),
            row("Rebuffer target", wait and string.format("%.1f s",wait)),
            row("At current rate", rate and rate>0 and media and media>0 and speed and speed>0 and string.format("%.2f× demand",rate*8/1000000/media/speed)),
        },
    }
end

local function build_tools(state)
    local hud = (state and state.hud_visible) or false
    local page = {
        title = "Tools",
        width = 390,
        items = {
            {
                label = "Open Clipboard",
                action = function()
                    local text = R.clean_clipboard_path(mp.get_property("clipboard/text"))
                    if text ~= "" then
                        mp.commandv("loadfile", text, "replace")
                    else
                        mp.osd_message("Clipboard is empty", 1.5)
                    end
                end,
            },
            {
                label = "Copy Path / URL",
                action = function()
                    local p = mp.get_property("path", "")
                    if p ~= "" then
                        mp.set_property("clipboard/text", p)
                        mp.osd_message("Copied path", 1.2)
                    end
                end,
            },
            {
                label = "Copy Title",
                action = function()
                    local t = mp.get_property("media-title", "")
                    if t ~= "" then
                        mp.set_property("clipboard/text", t)
                        mp.osd_message("Copied title", 1.2)
                    end
                end,
            },
            {
                label = "Copy Subtitle",
                action = function()
                    local s = mp.get_property("sub-text", "")
                    if s ~= "" then
                        mp.set_property("clipboard/text", s)
                        mp.osd_message("Copied subtitle", 1.2)
                    end
                end,
            },
            { kind = "separator" },
            {
                label = "Export Lossless A-B Clip",
                action = function() mp.commandv("script-message", "neon-export-ab-clip") end,
            },
            {
                label = "Render HUD",
                pill = hud and "ON" or nil,
                pill_active = hud,
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-hud-toggle") end,
            },
            {
                label = "Buffer",
                value = M.buffer_summary(),
                submenu = "buffer",
            },
            { kind = "separator" },
            {
                label = "Stats Overlay",
                action = function() mp.commandv("script-binding", "stats/display-stats-toggle") end,
            },
            {
                label = "File Info",
                action = function() mp.commandv("script-binding", "stats/display-page-5") end,
            },
            {
                label = "Keybinds",
                action = function() mp.commandv("script-binding", "stats/display-page-4") end,
            },
        },
    }
    if M.recovery then
        local held=M.recovery
        table.insert(page.items,1,{label="Cancel reconnect",action=held.cancel})
        table.insert(page.items,1,{label="Retry now",action=held.retry})
    end
    return page
end

function M.build_page(id, state)
    if id == "audio_sync" then return audio_sync() end
    if id == "audio_signal" then return audio_signal() end
    if id == "video_signal" then return video_signal() end
    if id == "buffer" then return buffer_page(state) end
    if id == "root" then return build_root(state) end
    if id == "playlist" then return build_playlist(state) end
    if id == "chapters" then return build_chapters() end
    if id == "audio" then return build_audio(state) end
    if id == "audio_devices" then return build_audio_devices() end
    if id == "acoustics" then return build_acoustics(state) end
    if id == "subtitles" then return build_subtitles(state) end
    if id == "sub_primary" then return build_sub_tracks(false, state) end
    if id == "sub_secondary" then return build_sub_tracks(true, state) end
    if id == "video" then return build_video(state) end
    if id == "shader_modes" then return build_shader_modes(state) end
    if id == "playback" then return build_playback() end
    if id == "speed" then return build_speed() end
    if id == "window" then return build_window() end
    if id == "tools" then return build_tools(state) end
    return build_root(state)
end

return M
