package.path = "ui/neon_ui/?.lua;" .. package.path
for _, name in ipairs({ "main", "pages", "renderer", "widgets" }) do
    assert(loadfile("ui/neon_ui/" .. name .. ".lua"))
end
package.loaded["mp.assdraw"] = {
    ass_new = function()
        local obj = { text = "" }
        function obj:new_event() end
        function obj:an() end
        function obj:pos() end
        function obj:draw_start() end
        function obj:round_rect_cw() end
        function obj:move_to() end
        function obj:line_to() end
        function obj:draw_stop() end
        function obj:append(s) self.text = self.text .. s end
        return obj
    end,
}

local handlers, keys, events, props = {}, {}, {}, {
    ["osd-width"] = 1280,
    ["osd-height"] = 720,
    ["volume"] = 85,
    ["speed"] = 1.0,
    ["clipboard/text"] = '"/tmp/test movie.mkv"',
    ["track-list"] = {
        { id = 1, type = "audio", lang = "ja", title = "Japanese", selected = true },
        { id = 2, type = "sub", lang = "en", title = "Full Dialogue", selected = true },
    },
    ["chapter-list"] = {
        { title = "OP", time = 0 },
        { title = "Part A", time = 90 },
    },
    ["playlist"] = {
        { filename = "/tmp/ep1.mkv", title = "Episode 1", current = true },
    },
    ["audio-device-list"] = {
        { name = "auto", description = "Autoselect" },
    },
}
local function noop() end
local last = {}
local timer
local active_periodic_timers = 0
local osd_width, osd_height = 1280, 720
local observers = {}
local overlays = {}
local mouse_x, mouse_y = 20, 25
local mock_json = nil
package.loaded["mp"] = {
    create_osd_overlay = function()
        local ov = { update = noop, remove = noop, data = "" }
        overlays[#overlays + 1] = ov
        return ov
    end,
    register_script_message = function(n, f) handlers[n] = f end,
    register_event = function(n, f) events[n] = f end,
    add_key_binding = noop,
    observe_property = function(n, _, f) observers[n] = f end,
    add_forced_key_binding = function(k, n, f) keys[n] = f end,
    remove_key_binding = function(n) keys[n] = nil end,
    flush_keybindings = function() end,
    set_key_bindings = noop, set_mouse_area = noop,
    enable_key_bindings = noop, disable_key_bindings = noop,
    get_osd_size = function() return osd_width, osd_height end,
    get_property_bool = function(k) return props[k] == true end,
    get_property_number = function(k, def) return props[k] or def or 0 end,
    get_property_native = function(k) return props[k] end,
    get_property = function(k, def) return props[k] or def or "" end,
    set_property = function(k, v) props[k] = v end,
    set_property_bool = function(k, v) props[k] = v; return true end,
    osd_message = noop,
    get_time = function() return 5 end,
    get_mouse_pos = function() return mouse_x, mouse_y end,
    add_timeout = function(_, f)
        timer = f
        return { kill = function() timer = nil end }
    end,
    add_periodic_timer = function()
        active_periodic_timers = active_periodic_timers + 1
        local live = true
        return { kill = function()
            if live then
                live = false
                active_periodic_timers = active_periodic_timers - 1
            end
        end }
    end,
    commandv = function(...) last = { ... } end,
    command_native = noop,
}
package.loaded["mp.utils"] = {
    parse_json = function() return mock_json end,
}

local R = require "renderer"
local p = { x = 200, y = 20, w = 100, h = 100 }
local left = { x = 96, y = 45, w = 100, h = 150 }
local right = { x = 304, y = 45, w = 100, h = 150 }
assert(R.point_in_corridor(198, 70, p, left))
assert(not R.point_in_corridor(120, 70, p, left))
assert(R.point_in_corridor(302, 70, p, right))
assert(not R.point_in_corridor(250, 70, p, right))
assert(R.clean_clipboard_path('  "/tmp/a.mkv"  ') == "/tmp/a.mkv")

local Pages = require "pages"
local Widgets = require "widgets"
local sample_state = {
    tier = "balanced",
    shader_mode = "auto",
    content_kind = "anime",
    shaders = { "ArtCNN_C4F16.glsl" },
    deband = true,
    effective_bpp = 0.08,
    drops = 0,
    power = "AC",
    acoustics = "reference",
    smooth_pans = true,
    sub_mode = "primary",
    dual_available = true,
    idle_hub = true,
    accent_color = "#FF8232",
    hud_visible = true,
    ab_bypass = false,
    hwdec = "d3d11va",
    resolution = "720p->1080p",
    cache = { active = true, forward_mib = 128, bitrate_mbps = 4.5 },
}

for _, page_id in ipairs({
    "root", "playlist", "chapters", "audio", "audio_devices", "acoustics",
    "subtitles", "sub_primary", "sub_secondary", "video", "shader_modes",
    "playback", "speed", "window", "tools", "audio_signal", "video_signal", "audio_sync", "buffer",
}) do
    local page = Pages.build_page(page_id, sample_state)
    assert(page and page.items and #page.items > 0, "empty page: " .. page_id)
    local panel_ass = R.render_panel({
        x = 20,
        y = 20,
        w = page.width or 260,
        h = 300,
        title = page.title,
        items = page.items,
        selected = 1,
        max_rows = 8,
        scroll = 1,
    }, "#FF8232", 0)
    assert(panel_ass ~= "")
end

assert(Widgets.render_hud(sample_state, 1280, 720) ~= "")
local skip_ass, skip_rect = Widgets.render_skip_pill({ active = true, label = "Skip OP" }, 1280, 720, sample_state)
assert(skip_ass ~= "" and skip_rect.w > 0)
local hub_ass, hub_hits = Widgets.render_idle_hub(
    { { path = "/tmp/a.mkv", title = "A", progress = 0.5, time_pos = 600, duration = 3600 } },
    1, 1280, 720, sample_state)
assert(hub_ass ~= "" and #hub_hits == 3, "hub hits: entry + open + clipboard")
assert(hub_ass:find("50m left", 1, true), "hub missing remaining time")
assert(hub_ass:find("Continue watching", 1, true))

local no_hist_state = {}
for k, v in pairs(sample_state) do no_hist_state[k] = v end
no_hist_state.hub_history = false
local nh_ass, nh_hits = Widgets.render_idle_hub(
    { { path = "/tmp/a.mkv", title = "SecretTitle", progress = 0.5 } }, 1, 1280, 720, no_hist_state)
assert(#nh_hits == 2 and not nh_ass:find("SecretTitle", 1, true), "hub_history=false leaked history")
assert(nh_ass:find("Open media", 1, true) and (nh_ass:find("Open file or URL", 1, true) or nh_ass:find("File or URL", 1, true)))

local empty_ass, empty_hits = Widgets.render_idle_hub({}, 1, 640, 360, sample_state)
assert(empty_ass ~= "" and #empty_hits == 2)
local many = {}
for i = 1, 40 do many[i] = { path = "/tmp/" .. i .. ".mkv", title = "Entry " .. i, progress = 0.1 } end
local many_ass, many_hits = Widgets.render_idle_hub(many, 1, 1280, 720, sample_state)
assert(#many_hits <= 8, "hub history not capped")
assert(not many_ass:find("Entry 40", 1, true))

assert(R.scale_for(360) == 0.75 and R.scale_for(720) == 0.75 and R.scale_for(1080) == 1 and R.scale_for(2160) == 1.6)

local results = {}
for i = 1, 25 do results[i] = { timestamp_str = "0" .. i .. ":00", snippet = "line " .. i, start_sec = i } end
local deep_ass, deep_hits = Widgets.render_search_overlay("line", { status = "ready", results = results }, 20, 1920, 1080, sample_state)
assert(deep_ass:find("25 lines", 1, true), "search missing result count")
assert(deep_hits[20] and deep_hits[20].start_sec == 20, "search result 20 unreachable")
assert(not deep_hits[1], "search window did not scroll")
local search_ass, _ = Widgets.render_search_overlay("hello", {
    status = "ready",
    results = { { timestamp_str = "00:12", snippet = "hello world", start_sec = 12 } },
}, 1, 1280, 720, sample_state)
assert(search_ass ~= "")

require "main"

local orig_build = Pages.build_page
Pages.build_page = function()
    return {
        title = "TEST",
        width = 240,
        items = {
            { kind = "separator" },
            { label = "Disabled", disabled = true },
            { label = "First Active", action = function() last = { "picked" } end },
        },
    }
end
handlers["neon-menu-open-here"]()
keys["neon-menu-enter"]()
assert(last[1] == "picked")

local rebuilt = false
Pages.build_page = function()
    if not rebuilt then
        return {
            title = "REBUILD",
            width = 240,
            items = {
                { label = "Keep Open", keep_open = true, action = function() rebuilt = true end },
                { label = "Fallback", action = function() last = { "fallback" } end },
            },
        }
    end
    return {
        title = "REBUILD",
        width = 240,
        items = {
            { kind = "separator" },
            { label = "Disabled", disabled = true },
            { label = "Fallback", action = function() last = { "fallback" } end },
        },
    }
end
handlers["neon-menu-open-here"]()
keys["neon-menu-enter"]()
assert(rebuilt)
keys["neon-menu-enter"]()
assert(last[1] ~= "fallback", "replaced row must not receive repeated Enter")
keys["neon-menu-down"]()
keys["neon-menu-enter"]()
assert(last[1] == "fallback", "explicit navigation must rearm the replacement")
Pages.build_page = orig_build

handlers["neon-sub-search-toggle"]()
keys["neon-search-unicode"]({ event = "press", key_text = "বাংলা界" })
keys["neon-search-unicode"]({ event = "press", key_text = "\n" })
keys["neon-search-bs"]()
assert(last[3] == "বাংলা")
events["file-loaded"]()
assert(not keys["neon-search-bs"] and not keys["neon-search-unicode"])
handlers["neon-primary-click"]()
assert(timer)
handlers["neon-primary-double"]()
assert(not timer and last[2] == "fullscreen")
events["end-file"]()
handlers["neon-primary-click"]()
events["start-file"]()
assert(not timer)

-- Clicking separator or disabled rows must not close the menu or run actions.
local orig_build_2 = Pages.build_page
local disabled_ran = false
Pages.build_page = function()
    return {
        title = "CLICKTEST",
        width = 240,
        items = {
            { kind = "separator" },
            { label = "Disabled", disabled = true, action = function() disabled_ran = true end },
            { label = "Active", action = function() last = { "active" } end },
        },
    }
end
local click_render, clicked_panel = R.render_panel, nil
R.render_panel=function(panel,...)
    clicked_panel=panel
    return click_render(panel,...)
end
mouse_x, mouse_y = 20, 25
handlers["neon-menu-open-here"]()
local function click_row(index)
    local rect=R.panel_row_rect(clicked_panel,index)
    assert(rect and rect.h>0,"test row not rendered")
    mouse_x,mouse_y=rect.x+rect.w/2,rect.y+rect.h/2
    keys["neon-menu-click"]()
end
click_row(1)
assert(keys["neon-menu-click"] ~= nil, "clicking separator closed menu")
assert(not disabled_ran, "separator click ran disabled action")
click_row(2)
assert(keys["neon-menu-click"] ~= nil, "clicking disabled row closed menu")
assert(not disabled_ran, "clicking disabled row ran its action")
click_row(3)
assert(last[1]=="active" and not keys["neon-menu-click"],"clicking active row after short separator did not activate it")
R.render_panel=click_render
Pages.build_page = orig_build_2

-- open_search preserves loading status across keystrokes.
handlers["neon-sub-search-toggle"]()
mock_json = { query = "", status = "loading", results = {} }
observers["user-data/neon/search_results"]("user-data/neon/search_results", "{}")
mock_json = nil
keys["neon-search-unicode"]({ event = "press", key_text = "a" })
assert(overlays[2].data:find("Searching dialogue", 1, true), "loading status lost after keystroke")
keys["neon-search-bs"]()
assert(overlays[2].data:find("Searching dialogue", 1, true), "loading status lost after backspace")
keys["neon-search-esc"]()

-- Long search queries truncate with leading ellipsis.
local long_q = string.rep("x", 120)
local long_ass, _ = Widgets.render_search_overlay(long_q, { status = "ready", results = {} }, 1, 1280, 720, sample_state)
assert(long_ass:find("…", 1, true) and long_ass:find("│", 1, true) and not long_ass:find(long_q, 1, true), "long search query was not truncated with ellipsis")

-- Inspect actual panel layouts without replacing Pages.
local old_render_panel = R.render_panel
local rendered_panel
R.render_panel = function(panel, ...)
    rendered_panel = panel
    return old_render_panel(panel, ...)
end
local old_chapters = props["chapter-list"]
props["chapter-list"] = {}
handlers["neon-menu-open-standalone"]("chapters")
assert(rendered_panel.items[1].disabled)
assert(rendered_panel.selected == 0, "empty chapter panel selected a disabled row")
keys["neon-menu-down"]()
assert(rendered_panel.selected == 0, "navigation selected a disabled row")
keys["neon-menu-esc"]()
props["chapter-list"] = old_chapters
handlers["neon-menu-open-standalone"]("audio")
handlers["neon-menu-open-standalone"]("subtitles")
keys["neon-menu-esc"]()
assert(active_periodic_timers == 0, "changing menu pages leaked a periodic timer")
osd_width, osd_height = 320, 240
handlers["neon-menu-open-standalone"]("audio")
assert(rendered_panel.x + rendered_panel.w <= osd_width, "menu exceeds viewport width")
assert(rendered_panel.y + rendered_panel.h <= osd_height, "menu exceeds viewport height")
keys["neon-menu-esc"]()
osd_width, osd_height = 1280, 720
R.render_panel = old_render_panel

local orig_build_3 = Pages.build_page
Pages.build_page = function(id)
    if id == "child" then
        return { title = "Child", width = 240, items = { { label = "Leaf", action = function() last = { "leaf" } end } } }
    end
    return {
        title = "Parent",
        width = 240,
        items = {
            { label = "Open child", submenu = "child" },
            { kind = "slider", label = "Volume", value = "50%", slider_value = (props["volume"] or 50) / 100,
              on_slider = function(frac) props["volume"] = math.floor(frac * 100 + 0.5) end },
        },
    }
end
props["volume"] = 50
mouse_x, mouse_y = 100, 100
handlers["neon-menu-open-here"]()
mouse_x, mouse_y = 140, 160
keys["neon-menu-click"]({ event = "down" })
assert(keys["neon-menu-click"] ~= nil, "submenu click closed menu")
keys["neon-menu-left"]()
keys["neon-menu-down"]()
keys["neon-menu-right"]()
assert(props["volume"] == 55, "slider right key did not raise volume: " .. tostring(props["volume"]))
keys["neon-menu-left"]()
assert(props["volume"] == 50, "slider left key did not lower volume")
keys["neon-menu-esc"]()
Pages.build_page = orig_build_3
local orig_build_4 = Pages.build_page
local many_items = {}
for i = 1, 30 do many_items[i] = { label = "Item " .. i, action = function() last = { "item" .. i } end } end
many_items[15] = { label = "Zebra", action = function() last = { "zebra" } end }
Pages.build_page = function() return { title = "Many", width = 260, items = many_items } end
local old_render_2 = R.render_panel
local seen_panel
R.render_panel = function(panel, ...) seen_panel = panel return old_render_2(panel, ...) end
mouse_x, mouse_y = 140, 160
handlers["neon-menu-open-here"]()
keys["neon-menu-end"]()
assert(seen_panel.selected == 30, "End did not jump to last row")
keys["neon-menu-home"]()
assert(seen_panel.selected == 1, "Home did not jump to first row")
keys["neon-menu-pgdn"]()
assert(seen_panel.selected > 5, "PageDown did not page")
keys["neon-menu-typeahead"]({ event = "press", key_text = "z" })
assert(seen_panel.selected == 15, "type-ahead did not find Zebra")
keys["neon-menu-move"]({ event = "press" })
assert(seen_panel.selected == 15, "resting mouse stole keyboard selection")
mouse_x, mouse_y = 200, 220
keys["neon-menu-move"]({ event = "press" })
assert(seen_panel.selected ~= 15, "moved mouse did not take selection")
keys["neon-menu-home"]()
mouse_x, mouse_y = 200, 300
keys["neon-menu-wheel-down"]()
assert(seen_panel.scroll > 1, "wheel did not scroll list")
keys["neon-menu-esc"]()
R.render_panel = old_render_2
Pages.build_page = orig_build_4
-- N01: schema 2 state reader preserves old fields, ignores stale generation/revision and malformed JSON
mock_json = {
    schema = 2,
    generation = 5,
    revision = 3,
    sub_mode = "dual",
    dual_available = false,
    tier = "balanced",
    accent_color = "#FF8232",
    hud_visible = true,
    subtitles = {
        requested = "dual",
        decided = "signs_only",
        applied = "signs_only",
        reason = "no_compatible_caption",
        status = "applied",
    },
}
observers["user-data/neon/state"]("user-data/neon/state", "{}")
-- Stale generation (4 < 5) must be ignored
mock_json = { schema = 2, generation = 4, revision = 99, sub_mode = "off", accent_color = "#000000" }
observers["user-data/neon/state"]("user-data/neon/state", "{}")
-- Stale revision within same generation (2 < 3) must be ignored
mock_json = { schema = 2, generation = 5, revision = 2, sub_mode = "off", accent_color = "#000000" }
observers["user-data/neon/state"]("user-data/neon/state", "{}")
-- Malformed non-table JSON payload must not wipe last good state
mock_json = nil
observers["user-data/neon/state"]("user-data/neon/state", "{not-json")
local captured
local saved_build=Pages.build_page
Pages.build_page=function(id,state)
    captured=state
    return saved_build(id,state)
end
local function inspect(mode)
    captured=nil
    handlers["neon-menu-open-here"]()
    assert(captured and captured.sub_mode==mode,"wrong state reached the menu")
    keys["neon-menu-esc"]()
end
inspect("dual")
for _,bad in ipairs({
    {schema=2,generation=5,revision=3,sub_mode="off"},
    {schema=99,generation=6,revision=4,sub_mode="off"},
    {schema=2,generation=6,revision="bad",sub_mode="off"},
    {schema=2,generation=6,revision=1,picture="bad",sub_mode="off"},
}) do
    mock_json=bad
    observers["user-data/neon/state"]("user-data/neon/state","{}")
    inspect("dual")
end
mock_json={schema=2,generation=6,revision=1,sub_mode="primary"}
observers["user-data/neon/state"]("user-data/neon/state","{}")
inspect("primary")
Pages.build_page=saved_build

print("ui_smoke ok")
