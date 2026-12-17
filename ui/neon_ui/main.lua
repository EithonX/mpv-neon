local mp = require "mp"
local utils = require "mp.utils"

local R = require "renderer"
local Pages = require "pages"
local Widgets = require "widgets"

local menu_ov = mp.create_osd_overlay("ass-events")
local widget_ov = mp.create_osd_overlay("ass-events")

local telemetry = nil
local skip_state = nil
local history_entries = {}
local search_state = nil

local panels = {}
local menu_open = false
local search_open = false
local hub_keys_bound = false
local search_query = ""
local search_selected = 1
local search_hits = {}
local hub_selected = 1
local hub_hits = {}
local skip_rect = nil
local skip_hide_timer = nil

local marquee_offset = 0
local marquee_timer = nil

local pause_timer = nil
local pause_suppress_until = 0
local rclick_timer = nil
local rclick_suppress_until = 0

local function parse_json_prop(val)
    if not val or val == "" then
        return nil
    end
    local ok, parsed = pcall(utils.parse_json, val)
    if ok and type(parsed) == "table" then
        return parsed
    end
    return nil
end

local function osd_dims()
    local w, h = mp.get_osd_size()
    return (w and w > 0) and w or 1280, (h and h > 0) and h or 720
end

local function idle_hub_enabled()
    if telemetry and telemetry.idle_hub == false then
        return false
    end
    return true
end

local function current_accent()
    if telemetry and telemetry.accent_color and telemetry.accent_color ~= "" then
        return telemetry.accent_color
    end
    return R.TOKENS.accent
end

local function selected_needs_marquee()
    local p = panels[#panels]
    if not p then
        return false
    end
    local item = p.items[p.selected]
    if not item or not item.label then
        return false
    end
    local max_chars = math.max(12, math.floor((p.w - 110) / 8.5))
    return #R.utf8_chars(item.label) > max_chars
end

local function remove_hub_keys()
    if not hub_keys_bound then
        return
    end
    hub_keys_bound = false
    for _, name in ipairs({ "neon-hub-up", "neon-hub-down", "neon-hub-enter", "neon-hub-kp-enter" }) do
        mp.remove_key_binding(name)
    end
end

local render_widgets

local function sync_hub_keys(hub_visible)
    if not hub_visible or #hub_hits == 0 then
        remove_hub_keys()
        return
    end
    if hub_keys_bound then
        return
    end
    hub_keys_bound = true
    local function activate_hub()
        local hit = hub_hits[hub_selected]
        if hit and hit.action then
            remove_hub_keys()
            hit.action()
        end
    end
    mp.add_forced_key_binding("UP", "neon-hub-up", function()
        if #hub_hits > 0 then
            hub_selected = ((hub_selected - 2) % #hub_hits) + 1
            render_widgets()
        end
    end, { repeatable = true })
    mp.add_forced_key_binding("DOWN", "neon-hub-down", function()
        if #hub_hits > 0 then
            hub_selected = (hub_selected % #hub_hits) + 1
            render_widgets()
        end
    end, { repeatable = true })
    mp.add_forced_key_binding("ENTER", "neon-hub-enter", activate_hub)
    mp.add_forced_key_binding("KP_ENTER", "neon-hub-kp-enter", activate_hub)
end

local function layout_panel(page_id, anchor_x, anchor_y)
    local page = Pages.build_page(page_id, telemetry)
    local osd_w, osd_h = osd_dims()
    local row_h = 30
    local pad = 8
    local header_h = page.title and 30 or 0
    local max_rows = math.max(1, math.min(11, #page.items, math.floor((osd_h - 24 - pad * 2 - header_h) / row_h)))
    local w = math.min(page.width or 260, math.max(1, osd_w - 24))
    local h = (pad * 2) + header_h + (max_rows * row_h)
    local x = math.max(12, math.min(anchor_x, osd_w - w - 12))
    local y = math.max(12, math.min(anchor_y, osd_h - h - 12))
    local first_sel = 0
    for i = 1, #page.items do
        if page.items[i].kind ~= "separator" and not page.items[i].disabled then
            first_sel = i
            break
        end
    end
    return {
        id = page_id,
        title = page.title,
        items = page.items,
        x = x,
        y = y,
        w = w,
        h = h,
        row_h = row_h,
        pad = pad,
        header_h = header_h,
        max_rows = max_rows,
        scroll = 1,
        selected = first_sel,
        hovered = nil,
    }
end

render_widgets = function()
    local osd_w, osd_h = osd_dims()
    local parts = {}
    skip_rect = nil
    hub_hits = {}
    search_hits = {}
    local hub_visible = false

    local hud = Widgets.render_hud(telemetry, osd_w, osd_h)
    if hud ~= "" then
        parts[#parts + 1] = hud
    end

    if search_open then
        local txt, hits = Widgets.render_search_overlay(search_query, search_state, search_selected, osd_w, osd_h, telemetry)
        parts[#parts + 1] = txt
        search_hits = hits
    elseif not menu_open then
        local idle = mp.get_property_bool("idle-active", false)
        if idle and idle_hub_enabled() then
            if hub_selected > (#history_entries + 1) then
                hub_selected = 1
            end
            local txt, hits = Widgets.render_idle_hub(history_entries, hub_selected, osd_w, osd_h, telemetry)
            if txt ~= "" then
                parts[#parts + 1] = txt
                hub_hits = hits
                hub_visible = true
            end
        elseif skip_state and skip_state.active then
            local txt, rect = Widgets.render_skip_pill(skip_state, osd_w, osd_h, telemetry)
            if txt ~= "" then
                parts[#parts + 1] = txt
                skip_rect = rect
            end
        end
    end

    sync_hub_keys(hub_visible)

    widget_ov.res_x = osd_w
    widget_ov.res_y = osd_h
    widget_ov.data = table.concat(parts, "\n")
    widget_ov:update()
end

local function render_menus()
    local osd_w, osd_h = osd_dims()
    menu_ov.res_x = osd_w
    menu_ov.res_y = osd_h
    if not menu_open or #panels == 0 then
        menu_ov.data = ""
        menu_ov:update()
        return
    end
    local accent = current_accent()
    local parts = {}
    for i = 1, #panels do
        parts[#parts + 1] = R.render_panel(panels[i], accent, marquee_offset)
    end
    menu_ov.data = table.concat(parts, "\n")
    menu_ov:update()
end

local function remove_menu_keys()
    local names = {
        "neon-menu-up", "neon-menu-down", "neon-menu-left", "neon-menu-right",
        "neon-menu-enter", "neon-menu-kp-enter", "neon-menu-esc", "neon-menu-click",
        "neon-menu-rclick", "neon-menu-wheel-up", "neon-menu-wheel-down", "neon-menu-move",
    }
    for _, n in ipairs(names) do
        mp.remove_key_binding(n)
    end
end

local function close_menu()
    if not menu_open then
        return
    end
    menu_open = false
    panels = {}
    remove_menu_keys()
    if marquee_timer then
        marquee_timer:kill()
        marquee_timer = nil
    end
    render_menus()
    render_widgets()
end

local function remove_search_keys()
    local names = {
        "neon-search-esc", "neon-search-enter", "neon-search-kp-enter", "neon-search-bs",
        "neon-search-up", "neon-search-down", "neon-search-click", "neon-search-space",
    }
    for _, n in ipairs(names) do
        mp.remove_key_binding(n)
    end
    mp.remove_key_binding("neon-search-unicode")
end

local function close_search()
    if not search_open then
        return
    end
    search_open = false
    remove_search_keys()
    render_widgets()
end

local function ensure_scroll(panel)
    if panel.selected == 0 then return end
    if panel.selected < panel.scroll then
        panel.scroll = panel.selected
    elseif panel.selected >= panel.scroll + panel.max_rows then
        panel.scroll = panel.selected - panel.max_rows + 1
    end
end

local function step_selection(delta)
    local p = panels[#panels]
    if not p or #p.items == 0 then
        return
    end
    local n = #p.items
    local idx = p.selected == 0 and (delta > 0 and 0 or 1) or p.selected
    for _ = 1, n do
        idx = ((idx - 1 + delta) % n) + 1
        if p.items[idx].kind ~= "separator" and not p.items[idx].disabled then
            p.selected = idx
            ensure_scroll(p)
            break
        end
    end
    marquee_offset = 0
    render_menus()
end

local function open_child_submenu(parent_idx, item_idx)
    local parent = panels[parent_idx]
    local item = parent and parent.items[item_idx]
    if not item or not item.submenu then
        return
    end
    while #panels > parent_idx do
        table.remove(panels)
    end
    local osd_w = osd_dims()
    local child_x = parent.x + parent.w + 4
    local row_y = parent.y + parent.pad + parent.header_h + ((item_idx - parent.scroll) * parent.row_h)
    local child = layout_panel(item.submenu, child_x, row_y)
    if child_x + child.w > osd_w - 12 then
        child.x = math.max(12, parent.x - child.w - 4)
    end
    panels[#panels + 1] = child
    marquee_offset = 0
    render_menus()
end

local function rebuild_panels()
    for i = 1, #panels do
        local old = panels[i]
        local fresh = layout_panel(old.id, old.x, old.y)
        local sel = math.max(1, math.min(old.selected, #fresh.items))
        if not fresh.items[sel] or fresh.items[sel].kind == "separator" or fresh.items[sel].disabled then
            sel = 0
            for j = 1, #fresh.items do
                if fresh.items[j].kind ~= "separator" and not fresh.items[j].disabled then
                    sel = j
                    break
                end
            end
        end
        fresh.selected = sel
        fresh.scroll = math.max(1, math.min(old.scroll, math.max(1, #fresh.items - fresh.max_rows + 1)))
        fresh.hovered = old.hovered and math.min(old.hovered, #fresh.items) or nil
        ensure_scroll(fresh)
        panels[i] = fresh
    end
end

local function activate_selected()
    local p = panels[#panels]
    if not p then
        return
    end
    local item = p.items[p.selected]
    if not item or item.disabled or item.kind == "separator" then
        return
    end
    if item.submenu then
        open_child_submenu(#panels, p.selected)
    elseif item.action then
        local act = item.action
        if item.keep_open then
            act()
            rebuild_panels()
            render_menus()
        else
            close_menu()
            act()
        end
    end
end

local function handle_menu_mouse_move()
    if not menu_open then
        return
    end
    local mx, my = mp.get_mouse_pos()
    for pi = #panels, 1, -1 do
        local p = panels[pi]
        if R.point_in_rect(mx, my, p) then
            local rel_y = my - (p.y + p.pad + p.header_h)
            if rel_y < 0 or rel_y >= p.row_h * p.max_rows then
                return
            end
            local row = math.floor(rel_y / p.row_h) + p.scroll
            if row >= 1 and row <= #p.items and p.items[row].kind ~= "separator" and not p.items[row].disabled then
                if p.hovered ~= row then
                    p.hovered = row
                    p.selected = row
                    marquee_offset = 0
                    if p.items[row].submenu then
                        open_child_submenu(pi, row)
                    elseif pi < #panels then
                        while #panels > pi do
                            table.remove(panels)
                        end
                    end
                    render_menus()
                end
            end
            return
        end
        if pi < #panels and R.point_in_corridor(mx, my, p, panels[pi + 1]) then
            return
        end
    end
end

local function handle_menu_click()
    local mx, my = mp.get_mouse_pos()
    for pi = #panels, 1, -1 do
        local p = panels[pi]
        if R.point_in_rect(mx, my, p) then
            local rel_y = my - (p.y + p.pad + p.header_h)
            if rel_y < 0 or rel_y >= p.row_h * p.max_rows then
                return
            end
            local row = math.floor(rel_y / p.row_h) + p.scroll
            if row >= 1 and row <= #p.items and p.items[row].kind ~= "separator" and not p.items[row].disabled then
                p.selected = row
                while #panels > pi do
                    table.remove(panels)
                end
                activate_selected()
            end
            return
        end
    end
    close_menu()
end

local function open_menu(page_id, at_mouse)
    close_search()
    close_menu()
    remove_hub_keys()
    local mx, my = mp.get_mouse_pos()
    local x = at_mouse and mx or 36
    local y = at_mouse and my or 48
    panels = { layout_panel(page_id or "root", x, y) }
    menu_open = true
    marquee_offset = 0

    mp.add_forced_key_binding("UP", "neon-menu-up", function() step_selection(-1) end, { repeatable = true })
    mp.add_forced_key_binding("DOWN", "neon-menu-down", function() step_selection(1) end, { repeatable = true })
    mp.add_forced_key_binding("LEFT", "neon-menu-left", function()
        if #panels > 1 then
            table.remove(panels)
            marquee_offset = 0
            render_menus()
        else
            close_menu()
        end
    end)
    mp.add_forced_key_binding("RIGHT", "neon-menu-right", function()
        local p = panels[#panels]
        if p and p.items[p.selected] and p.items[p.selected].submenu then
            open_child_submenu(#panels, p.selected)
        end
    end)
    mp.add_forced_key_binding("ENTER", "neon-menu-enter", activate_selected)
    mp.add_forced_key_binding("KP_ENTER", "neon-menu-kp-enter", activate_selected)
    mp.add_forced_key_binding("ESC", "neon-menu-esc", close_menu)
    mp.add_forced_key_binding("MBTN_LEFT", "neon-menu-click", handle_menu_click)
    mp.add_forced_key_binding("MBTN_RIGHT", "neon-menu-rclick", close_menu)
    mp.add_forced_key_binding("WHEEL_UP", "neon-menu-wheel-up", function() step_selection(-1) end)
    mp.add_forced_key_binding("WHEEL_DOWN", "neon-menu-wheel-down", function() step_selection(1) end)
    mp.add_forced_key_binding("mouse_move", "neon-menu-move", handle_menu_mouse_move, { complex = true })

    marquee_timer = mp.add_periodic_timer(0.25, function()
        if menu_open and selected_needs_marquee() then
            marquee_offset = marquee_offset + 1
            render_menus()
        end
    end)

    render_menus()
    render_widgets()
end

local function open_search()
    close_menu()
    remove_hub_keys()
    search_state = nil
    search_open = true
    search_query = ""
    search_selected = 1
    mp.commandv("script-message", "neon-sub-search", "")

    local function push_char(ch)
        if #search_query + #ch > 512 then
            return
        end
        if search_state and search_state.status == "loading" then
            search_state = { status = "loading", results = {} }
        else
            search_state = nil
        end
        search_query = search_query .. ch
        search_selected = 1
        mp.commandv("script-message", "neon-sub-search", search_query)
        render_widgets()
    end

    local function accept_search()
        local hit = search_hits[search_selected]
        if hit then
            mp.commandv("seek", tostring(hit.start_sec), "absolute")
            close_search()
        end
    end

    mp.add_forced_key_binding("ESC", "neon-search-esc", close_search)
    mp.add_forced_key_binding("BS", "neon-search-bs", function()
        if #search_query > 0 then
            local chars = R.utf8_chars(search_query)
            table.remove(chars)
            search_query = table.concat(chars)
            if search_state and search_state.status == "loading" then
                search_state = { status = "loading", results = {} }
            else
                search_state = nil
            end
            search_selected = 1
            mp.commandv("script-message", "neon-sub-search", search_query)
            render_widgets()
        end
    end, { repeatable = true })
    mp.add_forced_key_binding("SPACE", "neon-search-space", function() push_char(" ") end)
    mp.add_forced_key_binding("UP", "neon-search-up", function()
        if #search_hits > 0 then
            search_selected = ((search_selected - 2) % #search_hits) + 1
            render_widgets()
        end
    end, { repeatable = true })
    mp.add_forced_key_binding("DOWN", "neon-search-down", function()
        if #search_hits > 0 then
            search_selected = (search_selected % #search_hits) + 1
            render_widgets()
        end
    end, { repeatable = true })
    mp.add_forced_key_binding("ENTER", "neon-search-enter", accept_search)
    mp.add_forced_key_binding("KP_ENTER", "neon-search-kp-enter", accept_search)
    mp.add_forced_key_binding("MBTN_LEFT", "neon-search-click", function()
        local mx, my = mp.get_mouse_pos()
        for _, hit in ipairs(search_hits) do
            if R.point_in_rect(mx, my, hit) then
                mp.commandv("seek", tostring(hit.start_sec), "absolute")
                close_search()
                return
            end
        end
        close_search()
    end)

    mp.add_forced_key_binding("ANY_UNICODE", "neon-search-unicode", function(ev)
        if ev.event ~= "up" and ev.key_text and ev.key_text ~= "" then
            local b = ev.key_text:byte(1)
            if b and b >= 32 and b ~= 127 then
                push_char(ev.key_text)
            end
        end
    end, { complex = true, repeatable = true })

    render_widgets()
end

mp.register_script_message("neon-menu-open-here", function()
    if menu_open then
        close_menu()
    else
        open_menu("root", true)
    end
end)

mp.register_script_message("neon-menu-open-standalone", function(page_id)
    if menu_open and panels[1] and panels[1].id == page_id then
        close_menu()
    else
        open_menu(page_id or "root", false)
    end
end)

mp.register_script_message("neon-sub-search-toggle", function()
    if search_open then
        close_search()
    else
        open_search()
    end
end)

mp.register_script_message("neon-potplayer-rclick-dbl", function()
    if mp.get_time() < rclick_suppress_until then
        return
    end
    if rclick_timer then
        rclick_timer:kill()
        rclick_timer = nil
    end
    rclick_suppress_until = mp.get_time() + 0.30
    close_menu()
    mp.commandv("cycle", "fullscreen")
end)

mp.register_script_message("neon-potplayer-rclick", function()
    local now = mp.get_time()
    if now < rclick_suppress_until then
        return
    end
    if rclick_timer then
        rclick_timer:kill()
        rclick_timer = nil
        rclick_suppress_until = now + 0.30
        close_menu()
        mp.commandv("cycle", "fullscreen")
        return
    end
    rclick_timer = mp.add_timeout(0.18, function()
        rclick_timer = nil
        if menu_open then
            close_menu()
        else
            open_menu("root", true)
        end
    end)
end)

-- Primary left-click handler bound via input.conf (neon-primary-click).
mp.register_script_message("neon-primary-click", function(mode)
    if menu_open or search_open then
        return
    end
    local mx, my = mp.get_mouse_pos()
    if skip_rect and R.point_in_rect(mx, my, skip_rect) then
        mp.commandv("script-message", "neon-skip-accept")
        return
    end
    for _, hit in ipairs(hub_hits) do
        if R.point_in_rect(mx, my, hit) then
            remove_hub_keys()
            hit.action()
            return
        end
    end
    if mode == "instant" then
        mp.commandv("cycle", "pause")
        return
    end
    if mp.get_time() < pause_suppress_until or pause_timer then
        return
    end
    pause_timer = mp.add_timeout(0.18, function()
        pause_timer = nil
        if not menu_open and not search_open then
            mp.commandv("cycle", "pause")
        end
    end)
end)

mp.register_script_message("neon-primary-double", function()
    if pause_timer then
        pause_timer:kill()
        pause_timer = nil
    end
    pause_suppress_until = mp.get_time() + 0.30
    if not menu_open and not search_open then
        mp.commandv("cycle", "fullscreen")
    end
end)

-- Complex keybind for hold-to-compare A/B bypass.
mp.add_key_binding(nil, "neon-ab-compare-hold", function(ev)
    if ev.event == "down" then
        mp.commandv("script-message", "neon-ab-bypass", "on")
    elseif ev.event == "up" then
        mp.commandv("script-message", "neon-ab-bypass", "off")
    end
end, { complex = true })

-- Observe Rust plugin telemetry via user-data/neon/*.
mp.observe_property("user-data/neon/state", "native", function(_, val)
    telemetry = parse_json_prop(val)
    if menu_open then
        rebuild_panels()
        render_menus()
    end
    render_widgets()
end)

mp.observe_property("user-data/neon/skip", "native", function(_, val)
    skip_state = parse_json_prop(val)
    if skip_hide_timer then
        skip_hide_timer:kill()
        skip_hide_timer = nil
    end
    if skip_state and skip_state.active then
        skip_hide_timer = mp.add_timeout(6.0, function()
            if skip_state then
                skip_state.active = false
            end
            render_widgets()
        end)
    end
    render_widgets()
end)

mp.observe_property("user-data/neon/history", "native", function(_, val)
    history_entries = parse_json_prop(val) or {}
    render_widgets()
end)

mp.observe_property("user-data/neon/search_results", "native", function(_, val)
    local next_state = parse_json_prop(val)
    if not search_open or not next_state or next_state.query ~= search_query then
        return
    end
    search_state = next_state
    render_widgets()
end)

mp.observe_property("idle-active", "bool", function()
    render_widgets()
end)

mp.observe_property("osd-dimensions", "native", function()
    if menu_open then
        rebuild_panels()
        render_menus()
    end
    render_widgets()
end)

local function reset_file_ui()
    if rclick_timer then rclick_timer:kill() end
    if pause_timer then pause_timer:kill() end
    if skip_hide_timer then skip_hide_timer:kill() end
    rclick_timer, pause_timer, skip_hide_timer = nil, nil, nil
    pause_suppress_until, rclick_suppress_until = 0, 0
    skip_state, skip_rect, search_state = nil, nil, nil
    search_query, search_hits, search_selected = "", {}, 1
    close_search()
    close_menu()
    render_widgets()
end

mp.register_event("end-file", reset_file_ui)
mp.register_event("start-file", reset_file_ui)
mp.register_event("file-loaded", function()
    close_search()
    close_menu()
end)
