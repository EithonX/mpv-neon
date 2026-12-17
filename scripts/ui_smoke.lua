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
    get_osd_size = function() return osd_width, osd_height end,
    get_property_bool = function() return false end,
    get_property_number = function(k, def) return props[k] or def or 0 end,
    get_property_native = function(k) return props[k] end,
    get_property = function(k, def) return props[k] or def or "" end,
    set_property = function(k, v) props[k] = v end,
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
    cache = { active = true, use_disk = false, forward_mib = 128, bitrate_mbps = 4.5 },
}

for _, page_id in ipairs({
    "root", "playlist", "chapters", "audio", "audio_devices", "acoustics",
    "subtitles", "sub_primary", "sub_secondary", "video", "shader_modes",
    "playback", "speed", "window", "tools",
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
local hub_ass, hub_hits = Widgets.render_idle_hub({ { path = "/tmp/a.mkv", title = "A", progress = 0.5 } }, 1, 1280, 720, sample_state)
assert(hub_ass ~= "" and #hub_hits == 2)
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
assert(last[1] == "fallback")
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
mouse_x, mouse_y = 20, 25
handlers["neon-menu-open-here"]()
-- Panel starts at x=20, y=25, pad=8, header_h=30, row_h=30.
mouse_x, mouse_y = 40, 75
keys["neon-menu-click"]()
assert(keys["neon-menu-click"] ~= nil, "clicking separator closed menu")
assert(not disabled_ran, "separator click ran disabled action")
mouse_x, mouse_y = 40, 105
keys["neon-menu-click"]()
assert(keys["neon-menu-click"] ~= nil, "clicking disabled row closed menu")
assert(not disabled_ran, "clicking disabled row ran its action")
keys["neon-menu-esc"]()
Pages.build_page = orig_build_2

-- open_search preserves loading status across keystrokes.
handlers["neon-sub-search-toggle"]()
mock_json = { query = "", status = "loading", results = {} }
observers["user-data/neon/search_results"]("user-data/neon/search_results", "{}")
mock_json = nil
keys["neon-search-unicode"]({ event = "press", key_text = "a" })
assert(overlays[2].data:find("loading", 1, true), "loading status lost after keystroke")
keys["neon-search-bs"]()
assert(overlays[2].data:find("loading", 1, true), "loading status lost after backspace")
keys["neon-search-esc"]()

-- Long search queries truncate with leading ellipsis.
local long_q = string.rep("x", 120)
local long_ass, _ = Widgets.render_search_overlay(long_q, { status = "ready", results = {} }, 1, 1280, 720, sample_state)
assert(long_ass:find("Search: ..." .. string.rep("x", 43) .. "_", 1, true), "long search query was not truncated with ellipsis")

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
