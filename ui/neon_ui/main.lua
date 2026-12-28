local T = require "neon_i18n"
local mp = require "mp"
local utils = require "mp.utils"

local R = require "renderer"
local Pages = require "pages"
local Widgets = require "widgets"

local menu_ov = mp.create_osd_overlay("ass-events")
local widget_ov = mp.create_osd_overlay("ass-events")
menu_ov.z = 10

local overlay_frames={}
local function submit_overlay(overlay,w,h,data)
    local previous=overlay_frames[overlay]
    if previous and previous.w==w and previous.h==h and previous.data==data then return end
    overlay.res_x,overlay.res_y,overlay.data=w,h,data
    if overlay:update() then
        overlay_frames[overlay]={w=w,h=h,data=data}
    else
        overlay_frames[overlay]=nil
    end
end

local telemetry = nil
local function apply_restored_timing(slot,item,current)
    if current==item.delay then return true end
    local id=mp.get_property_number(slot,0)
    if id>0 then return Pages.adjust_delay(slot,id,item.delay) end
    return mp.set_property_number("file-local-options/"..item.prop,item.delay)
        and math.abs(mp.get_property_number(item.prop,math.huge)-item.delay)<.001
end

local restore_pending_sub_timing = function() end
local cancel_pending_sub_timing = function() end
local observe_stop_after = function() end
local observe_playback_option = function() end
local observe_track_timing = function() end
local skip_state = nil
local history_entries = {}
local search_state = nil

local panels = {}
local locked, unlock_timer = false, nil
local lock_bindings = {}
local menu_open, idle_root_open = false, false
local search_open = false
local hub_keys_bound = false
local search_query = ""
local search_slot, search_id = "sid", 0
local search_selected = 1
local search_hits = {}
local search_rect
local search_wait_timer
local search_context
local search_dispatch={}
function search_dispatch.cancel_edit()
    if search_dispatch.timer then
        search_dispatch.timer:kill()
        search_dispatch.timer=nil
    end
end
function search_dispatch.cancel_sent()
    local sent=search_dispatch.sent
    search_dispatch.sent=nil
    if sent then
        mp.commandv("script-message","neon-sub-search-cancel",
            string.format("%.0f",sent.generation),sent.slot,tostring(sent.id),tostring(sent.ticket))
    end
end
local hub_selected = 1
local hub_focus_key
local hub_hits = {}
local open_failure = {}
local skip_rect = nil
local skip_hide_timer, skip_visible_since = nil, nil
local skip_remaining = 0

local marquee_offset = 0
local marquee_timer = nil
local hover_timer = nil
local hover_pending = nil
local slider_drag = nil
local mouse_anchor_x, mouse_anchor_y = nil, nil
local typeahead_buffer = ""
local typeahead_until = 0
local ui_generation = 0
local esc_release_timer
local pointer_suppress_until = 0
local menu_entry_guard

local display_path, display_title
local function set_display_title(title)
    if title ~= display_title and mp.set_property("user-data/neon/display-title", title) then
        display_title = title
    end
end
local function clear_display_title()
    display_path = nil
    set_display_title("Neon")
end
local function sync_display_title()
    local path = mp.get_property("path", "")
    if not display_path or path ~= display_path or mp.get_property_bool("idle-active", false) then
        set_display_title("Neon")
        return
    end
    set_display_title(Pages.display_title(path, mp.get_property("media-title", "")))
end
clear_display_title()

local function osd_dims()
    local w, h = mp.get_osd_size()
    local real = w and h and w > 0 and h > 0
    return (w and w > 0) and w or 1280, (h and h > 0) and h or 720, real
end

local function modal_fits()
    return R.modal_fits(osd_dims())
end

local function owns_idle_surface(idle,w,h)
    return idle and not (telemetry and telemetry.idle_hub == false) and R.modal_fits(w,h)
end

local pause_indicator_hidden
local osc_hidden, osc_restore, osc_release_timer = false, nil, nil
local cursor_owner = {name="neon-cursor-owner"}

local function sync_cursor_owner(active,w,h)
    local owner=cursor_owner
    if active then
        if not owner.registered then
            -- An empty section claims only cursor visibility, not mouse
            -- bindings. mpv's ordinary forced-key sections permit autohide.
            mp.set_key_bindings({},owner.name)
            owner.registered=true
        end
        if not owner.enabled or owner.w~=w or owner.h~=h then
            mp.set_mouse_area(0,0,w,h,owner.name)
            owner.w,owner.h=w,h
        end
        if not owner.enabled then
            mp.enable_key_bindings(owner.name,"allow-vo-dragging")
            owner.enabled=true
        end
    elseif owner.enabled then
        mp.disable_key_bindings(owner.name)
        mp.set_mouse_area(0,0,0,0,owner.name)
        owner.enabled=false
    end
end

local function suppress_osc(mode)
    if mode ~= "auto" and mode ~= "always" and mode ~= "never" then return end
    if not osc_restore or mode ~= "never" then osc_restore = mode end
    if mode ~= "never" then
        mp.commandv("script-message", "osc-visibility", "never", "no-osd")
    end
end

mp.observe_property("user-data/osc/visibility", "native", function(_, mode)
    if osc_hidden then suppress_osc(mode) end
end)

local function sync_modal_overlays(w,h,real,idle_owned)
    local hidden = menu_open or search_open or locked or Pages.input_active()
    sync_cursor_owner(real and not locked and (hidden or idle_owned),w,h)
    if hidden ~= pause_indicator_hidden then
        if mp.set_property_bool("user-data/neon/pause-indicator-hidden", hidden) then
            pause_indicator_hidden = hidden
        end
    end
    if hidden or idle_owned then
        if osc_release_timer then
            osc_release_timer:kill()
            osc_release_timer = nil
        end
        if not osc_hidden then
            osc_hidden = true
            suppress_osc(mp.get_property_native("user-data/osc/visibility"))
        end
    elseif osc_hidden and not osc_release_timer then
        osc_release_timer = mp.add_timeout(0, function()
            osc_release_timer = nil
            osc_hidden = false
            local mode = osc_restore
            osc_restore = nil
            if mode and mode ~= "never" then
                mp.commandv("script-message", "osc-visibility", mode, "no-osd")
            end
        end)
    end
end

local function note_keyboard_input(guard_only)
    mouse_anchor_x, mouse_anchor_y = mp.get_mouse_pos()
    if menu_open and not guard_only then panels.keyboard_focus = true end
end

local function mouse_moved_since_keyboard()
    if mouse_anchor_x == nil then
        return true
    end
    local mx, my = mp.get_mouse_pos()
    if math.abs(mx - mouse_anchor_x) > 4 or math.abs(my - mouse_anchor_y) > 4 then
        mouse_anchor_x, mouse_anchor_y = nil, nil
        return true
    end
    return false
end

local pause_timer, pause_at_click = nil, nil
local pause_suppress_until = 0
local rclick_timer = nil
local rclick_suppress_until = 0

local function doubleclick_window()
    -- Match mpv's configured recognition window; otherwise a single-click
    -- action has already fired when mpv recognizes a valid double-click.
    local ms = mp.get_property_number("input-doubleclick-time", 300)
    return math.max(0, math.min(2, ms / 1000))
end

local function cancel_pause()
    if pause_timer then pause_timer:kill() end
    pause_timer, pause_at_click = nil, nil
end

local function cancel_pointer()
    cancel_pause()
    if rclick_timer then rclick_timer:kill(); rclick_timer=nil end
    slider_drag = nil
end

local function clear_esc_swallow()
    if esc_release_timer then esc_release_timer:kill(); esc_release_timer=nil end
    mp.remove_key_binding("neon-esc-swallow")
end

local function swallow_esc()
    clear_esc_swallow()
    mp.add_forced_key_binding("ESC", "neon-esc-swallow", function(ev)
        if not ev or ev.canceled or ev.event=="up" then clear_esc_swallow() end
    end, {complex=true})
    esc_release_timer = mp.add_timeout(2, clear_esc_swallow)
end

local activation_guard, activation_timer

local function clear_activation_guard()
    if activation_timer then activation_timer:kill(); activation_timer=nil end
    activation_guard=nil
    mp.remove_key_binding("neon-activation-swallow")
end

local function activation_timeout(guard, held, forwarding)
    guard.held=held
    if not held and not forwarding and Pages.input_active() then clear_activation_guard(); return end
    if activation_timer then activation_timer:kill() end
    activation_timer=mp.add_timeout(held and 2 or math.max(0,guard.until_time-mp.get_time()),function()
        if activation_guard==guard then clear_activation_guard() end
    end)
end

local function consume_activation(key, ev)
    if not key or not ev then return end
    clear_activation_guard()
    local guard={key=key,until_time=mp.get_time()+doubleclick_window()}
    activation_guard=guard
    mp.add_forced_key_binding(key,"neon-activation-swallow",function(event)
        if activation_guard~=guard then return end
        if event and (event.canceled or event.event=="up") then activation_timeout(guard,false)
        elseif event and (event.event=="down" or event.event=="press") and Pages.input_active()
            and mp.get_property_bool("user-data/mpv/console/open") then
            for _,binding in ipairs(mp.get_property_native("input-bindings") or {}) do
                local target=binding.key==key and binding.owner=="console" and binding.priority>=0
                    and type(binding.cmd)=="string"
                    and (binding.cmd:match("^nonscalable script%-binding (console/[%w_%-]+)$")
                        or binding.cmd:match("^script%-binding (console/[%w_%-]+)$"))
                if target then
                    guard.until_time=mp.get_time()+doubleclick_window()
                    activation_timeout(guard,event.event=="down",true)
                    mp.commandv("script-binding",target)
                    return
                end
            end
        elseif event and (event.event=="down" or event.event=="repeat") then activation_timeout(guard,true) end
    end,{complex=true,repeatable=true})
    activation_timeout(guard,ev.event=="down")
end

local function activate_key(key, ev)
    if not ev then return true end
    if ev.canceled or ev.event=="up" or ev.event=="repeat" then
        if activation_guard and activation_guard.key==key and (ev.canceled or ev.event=="up") then
            activation_timeout(activation_guard,false)
        end
        return false
    end
    return not activation_guard or activation_guard.key~=key
end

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
    return item._label_width ~= nil and item._label_width > 0
        and R.estimate_width(item.label, R.scaled(19, p.scale)) > item._label_width
end

local function remove_hub_keys()
    if not hub_keys_bound then
        return
    end
    hub_keys_bound = false
    for _, name in ipairs({
        "neon-hub-options", "neon-hub-up", "neon-hub-down", "neon-hub-enter", "neon-hub-kp-enter",
        "neon-hub-home", "neon-hub-end", "neon-hub-left", "neon-hub-right",
        "neon-hub-wheel-up", "neon-hub-wheel-down", "neon-hub-move", "neon-hub-space",
    }) do
        mp.remove_key_binding(name)
    end
end

local render_widgets, recent_menu
local enlarge_timer

local function enlarge_notice()
    if enlarge_timer then enlarge_timer:kill() end
    enlarge_timer=mp.add_timeout(1.6,function()
        enlarge_timer=nil
        render_widgets()
    end)
    render_widgets()
end

local function sync_hub_keys(hub_visible)
    if not hub_visible or #hub_hits == 0 then
        remove_hub_keys()
        return
    end
    if hub_keys_bound then
        return
    end
    hub_keys_bound = true
    local function activate_hub(key,ev)
        if not activate_key(key,ev) then return end
        note_keyboard_input()
        local hit = hub_hits[hub_selected]
        if hit and hit.action then
            consume_activation(key,ev)
            hit.action()
        end
    end
    local function hub_step(delta)
        if #hub_hits > 0 then
            note_keyboard_input()
            hub_selected = ((hub_selected - 1 + delta) % #hub_hits) + 1
            render_widgets()
        end
    end
    mp.add_forced_key_binding("UP", "neon-hub-up", function() hub_step(-1) end, { repeatable = true })
    mp.add_forced_key_binding("DOWN", "neon-hub-down", function() hub_step(1) end, { repeatable = true })
    local function hub_horizontal(delta)
        local current=hub_hits[hub_selected]
        if not current or not current.group then return hub_step(delta) end
        local best,dist
        local cy=current.y+current.h/2
        for i,hit in ipairs(hub_hits) do
            if hit.group~=current.group and (hit.x-current.x)*delta>0 then
                local distance=math.abs(hit.y+hit.h/2-cy)
                if not dist or distance<dist then best,dist=i,distance end
            end
        end
        if best then
            note_keyboard_input()
            hub_selected=best
            render_widgets()
        end
    end
    mp.add_forced_key_binding("LEFT", "neon-hub-left", function() hub_horizontal(-1) end, { repeatable = true })
    mp.add_forced_key_binding("RIGHT", "neon-hub-right", function() hub_horizontal(1) end, { repeatable = true })
    mp.add_forced_key_binding("HOME", "neon-hub-home", function()
        note_keyboard_input()
        hub_selected = 1
        render_widgets()
    end)
    mp.add_forced_key_binding("END", "neon-hub-end", function()
        note_keyboard_input()
        hub_selected = math.max(1, #hub_hits)
        render_widgets()
    end)
    mp.add_forced_key_binding("WHEEL_UP", "neon-hub-wheel-up", function() hub_step(-1) end)
    mp.add_forced_key_binding("WHEEL_DOWN", "neon-hub-wheel-down", function() hub_step(1) end)
    mp.add_forced_key_binding("mouse_move", "neon-hub-move", function()
        if not mouse_moved_since_keyboard() then
            return
        end
        local mx, my = mp.get_mouse_pos()
        for i, hit in ipairs(hub_hits) do
            if R.point_in_rect(mx, my, hit) and hub_selected ~= i then
                hub_selected = i
                render_widgets()
                return
            end
        end
    end, { complex = true })
    mp.add_forced_key_binding("Shift+ENTER", "neon-hub-options", function()
        recent_menu(hub_hits[hub_selected], false)
    end)
    mp.add_forced_key_binding("SPACE", "neon-hub-space", function(ev) activate_hub("SPACE",ev) end,{complex=true})
    mp.add_forced_key_binding("ENTER", "neon-hub-enter", function(ev) activate_hub("ENTER",ev) end,{complex=true})
    mp.add_forced_key_binding("KP_ENTER", "neon-hub-kp-enter", function(ev) activate_hub("KP_ENTER",ev) end,{complex=true})
end

local function layout_panel(page_id, anchor_x, anchor_y)
    local page = Pages.build_page(page_id, telemetry)
    local osd_w, osd_h = osd_dims()
    local scale = R.scale_for(osd_h)
    local row_h = R.scaled(44, scale)
    local pad = R.scaled(10, scale)
    local header_h = page.title and R.scaled(40, scale) or 0
    local control_menu=(page_id=="root" and not page.title) or page_id=="audio" or page_id=="subtitles"
        or page_id=="video" or page_id=="playback" or page_id=="window" or page_id=="tools"
    local budget=math.max(row_h,math.min((control_menu and 14 or 11)*row_h,osd_h-24-pad*2-header_h))
    local capacity=math.max(1,math.floor(budget/row_h))
    local offsets,body_h,max_scroll,total_body=R.panel_geometry(page.items,row_h,R.scaled(12,scale),budget)
    local w = math.min(R.scaled(page.width or 310, scale), math.max(1, osd_w - 24))
    local h = pad*2+header_h+body_h
    local x = math.max(12, math.min(anchor_x, osd_w - w - 12))
    local y = math.max(12, math.min(anchor_y, osd_h - h - 12))
    local first_sel, active_sel = 0, nil
    local function selectable(item)
        return item and item.kind ~= "separator" and not item.disabled
    end
    if page.focus==0 then
        first_sel = 0
    elseif page.focus and selectable(page.items[page.focus]) then
        first_sel = page.focus
    else
        for i,item in ipairs(page.items) do
            if selectable(item) then
                if first_sel==0 then first_sel=i end
                if item.toggle==nil and (item.checked or item.pill_active) then
                    active_sel=i
                    break
                end
            end
        end
        first_sel=active_sel or first_sel
    end
    local panel = {
        id = page_id,
        title = page.title,
        items = page.items,
        changes = page.changes,
        state_key = page.state_key,
        previous_state_key = page.state_key and page.state_key(telemetry),
        x = x,
        y = y,
        w = w,
        h = h,
        row_h = row_h,
        pad = pad,
        scale = scale,
        header_h = header_h,
        body_h=body_h,
        row_offsets=offsets,
        total_body=total_body,
        max_scroll=max_scroll,
        max_rows=capacity,
        scroll=1,
        selected = first_sel,
        hovered = nil,
    }
    R.panel_scroll(panel,first_sel-math.floor(capacity/2))
    R.panel_reveal(panel,first_sel)
    return panel
end

local function reset_skip_budget()
    if skip_hide_timer then skip_hide_timer:kill() end
    skip_hide_timer, skip_visible_since = nil, nil
    skip_remaining = 0
end

local function skip_visibility(visible)
    if visible and not skip_visible_since and skip_remaining>0 then
        skip_visible_since=mp.get_time()
        skip_hide_timer=mp.add_timeout(skip_remaining,function()
            reset_skip_budget()
            render_widgets()
        end)
    elseif not visible and skip_visible_since then
        skip_remaining=math.max(0,skip_remaining-(mp.get_time()-skip_visible_since))
        if skip_hide_timer then skip_hide_timer:kill() end
        skip_hide_timer,skip_visible_since=nil,nil
    end
end

local home_cache
local function rendered_home(w,h,modal)
    local accent=current_accent()
    local show_history=not (telemetry and telemetry.hub_history==false)
    local cache=home_cache
    if not cache or cache.w~=w or cache.h~=h or cache.history~=history_entries
        or cache.selected~=hub_selected or cache.focus~=hub_focus_key or cache.accent~=accent
        or cache.show_history~=show_history or cache.failure~=open_failure.message
        or cache.update_available~=Widgets.update_available then
        local txt,hits,selected=Widgets.render_idle_hub(history_entries,hub_selected,w,h,
            telemetry,hub_focus_key,open_failure.message)
        cache={w=w,h=h,history=history_entries,selected=selected,focus=hits[selected] and hits[selected].key,
            accent=accent,show_history=show_history,failure=open_failure.message,
            update_available=Widgets.update_available,txt=txt,hits=hits}
        home_cache=cache
    end
    if modal and cache.txt~="" then
        -- Retain the home surface below the active dialog, including
        -- its opaque backdrop over ModernZ's own idle logo.
        cache.dimmed=cache.dimmed or cache.txt.."\n"..R.draw_round_rect(0,0,w,h,0,R.TOKENS.backdrop,"CC")
        return cache.dimmed,cache.hits,cache.selected
    end
    return cache.txt,cache.hits,cache.selected
end

render_widgets = function()
    local osd_w, osd_h, real = osd_dims()
    local idle=mp.get_property_bool("idle-active",false)
    local idle_owned=owns_idle_surface(idle,osd_w,osd_h)
    sync_modal_overlays(osd_w,osd_h,real,idle_owned)
    local parts = {}
    skip_rect = nil
    hub_focus_key = hub_hits[hub_selected] and hub_hits[hub_selected].key or hub_focus_key
    hub_hits = {}
    search_hits = {}
    search_rect = nil
    local hub_visible = false

    if not menu_open and not search_open and not locked and not Pages.input_active()
        and not idle then
        local hud = Widgets.render_hud(telemetry, osd_w, osd_h)
        if hud ~= "" then parts[#parts + 1] = hud end
    end

    local modal = menu_open or search_open or locked or Pages.input_active()
    if idle_owned then
        local txt, hits, selected = rendered_home(osd_w,osd_h,modal)
        if txt ~= "" then
            parts[#parts + 1] = txt
            hub_selected = selected
            hub_focus_key = hits[selected] and hits[selected].key
            if not modal then hub_hits,hub_visible=hits,true end
        end
    else
        home_cache=nil
    end

    if search_open then
        local txt, hits, rect = Widgets.render_search_overlay(search_query, search_state, search_selected,
            osd_w, osd_h, telemetry, search_slot, search_dispatch.first_row)
        parts[#parts + 1] = txt
        search_hits, search_rect = hits, rect
        search_dispatch.first_row = rect and rect.first_row or 1
    elseif not modal and not hub_visible then
        if idle and open_failure.message then
            local font = R.scaled(20, R.scale_for(osd_h))
            parts[#parts+1] = R.draw_text(osd_w/2, osd_h/2,
                R.fit_text(open_failure.message, font, math.max(0, osd_w-40)),
                {size=font,color=R.TOKENS.text,align=5})
        elseif not idle and skip_state and skip_state.active and skip_remaining>0 and not locked
            and telemetry and skip_state.generation==telemetry.generation then
            local shortcut=Pages.shortcut_hint("neon-skip-accept",mp.get_property_native("input-bindings"),"Tab")
            local txt, rect = Widgets.render_skip_pill(skip_state, osd_w, osd_h, telemetry,shortcut)
            if txt ~= "" then
                parts[#parts + 1] = txt
                skip_rect = rect
            end
        end
    end

    if enlarge_timer and not R.modal_fits(osd_w,osd_h) and not locked then
        local width=math.max(0,osd_w-8)
        if width>=24 and osd_h>=24 then
            local font=math.min(14,math.floor(osd_h/3))
            local text=R.fit_text(T("Enlarge window"),font,width-12)
            local box_w=math.min(width,R.estimate_width(text,font)+12)
            local box_h=font+10
            parts[#parts+1]=R.draw_round_rect((osd_w-box_w)/2,4,box_w,box_h,5,R.TOKENS.panel,"00")
            parts[#parts+1]=R.draw_text(osd_w/2,4+box_h/2,text,{size=font,align=5})
        end
    end
    sync_hub_keys(hub_visible)
    skip_visibility(skip_rect~=nil)

    submit_overlay(widget_ov,osd_w,osd_h,table.concat(parts,"\n"))
end

local function visible_start(last)
    local panel = panels[last or #panels]
    return panel and panel.visible_from or 1
end

local function position_child(parent_idx, item_idx, child)
    local parent = panels[parent_idx]
    local osd_w, osd_h = osd_dims()
    local row = math.max(parent.scroll, math.min(item_idx, parent.scroll + parent.max_rows - 1))
    local rect = R.panel_row_rect(parent, row)
    local row_y = rect and rect.y or parent.y + parent.pad + parent.header_h
    child.back = true
    child.x, child.y, child.visible_from, child.side, child.stacked =
        R.place_child(panels, parent_idx, visible_start(parent_idx), child, row_y, osd_w, osd_h)
end

local function render_menus()
    local osd_w, osd_h, real = osd_dims()
    sync_modal_overlays(osd_w,osd_h,real,owns_idle_surface(mp.get_property_bool("idle-active",false),osd_w,osd_h))
    if not menu_open or #panels == 0 then
        submit_overlay(menu_ov,osd_w,osd_h,"")
        return
    end
    local accent = current_accent()
    local parts = {}
    for i = visible_start(), #panels do
        parts[#parts + 1] = R.render_panel(panels[i], i == #panels and panels.keyboard_focus and accent or nil,
            i == #panels and marquee_offset or 0, panels[i+1])
    end
    submit_overlay(menu_ov,osd_w,osd_h,table.concat(parts,"\n"))
end

local transport_keys = {"MBTN_BACK","MBTN_FORWARD","PLAY","PAUSE","PLAYPAUSE","PLAYONLY","PAUSEONLY",
    "STOP","FORWARD","REWIND","NEXT","PREV","GO_BACK","GO_FORWARD"}
local modal_blocked_keys = {"MBTN_LEFT_DBL", "MBTN_RIGHT_DBL", "MBTN_MID",
    "WHEEL_LEFT","WHEEL_RIGHT","Ctrl+LEFT","Ctrl+RIGHT","Shift+LEFT","Shift+RIGHT",
    "Shift+UP","Shift+DOWN","Shift+Ctrl+LEFT","Shift+Ctrl+RIGHT",
    "Alt+LEFT","Alt+RIGHT","Shift+PGUP","Shift+PGDWN","Shift+HOME","Shift+END",
    "Ctrl+Alt+UP","Ctrl+Alt+DOWN","Ctrl+Alt+LEFT","Ctrl+Alt+RIGHT","Ctrl+Alt+BS",
    "Ctrl+z","Ctrl+i","Ctrl+l","Ctrl+Shift+c","Ctrl+Shift+r","Ctrl+r","Ctrl+v"}

local function guard_transport(prefix, enabled)
    for _,key in ipairs(transport_keys) do
        if enabled then mp.add_forced_key_binding(key,prefix..key,function() end)
        else mp.remove_key_binding(prefix..key) end
    end
end

local native_guards = {}
local modal_keys = {"UP","DOWN","LEFT","RIGHT","SPACE","ENTER","KP_ENTER","ESC","MBTN_LEFT",
    "MBTN_RIGHT","WHEEL_UP","WHEEL_DOWN","HOME","END","PGUP","PGDWN","TAB","BS","Ctrl+ENTER",
    "Shift+ENTER","Ctrl+MBTN_LEFT","Shift+MBTN_LEFT"}
local modal_switches = {
    ["script-message neon-menu-open-keyboard"]=true,
    ["script-message neon-sub-search-toggle"]=true,
    ["script-message neon-lock-controls"]=true,
}

local function clear_native_guards(prefix)
    for key in pairs(native_guards[prefix] or {}) do
        mp.remove_key_binding(prefix.."native-"..key)
    end
    native_guards[prefix]=nil
end

local function guard_native(prefix, input_mode)
    local bindings=mp.get_property_native("input-bindings") or {}
    local skip, defaults, desired = {SPACE=true,SHARP=true,IDEOGRAPHIC_SPACE=true}, {}, {}
    for _,key in ipairs(transport_keys) do skip[key:upper()]=true end
    if not input_mode then
        for _,key in ipairs(modal_blocked_keys) do skip[key:upper()]=true end
        for _,key in ipairs(modal_keys) do skip[key:upper()]=true end
    end
    local console_ready=false
    for _,binding in ipairs(bindings) do
        if type(binding.key)=="string" and type(binding.priority)=="number" and binding.priority>=0 then
            local key=binding.key
            if input_mode and binding.owner=="console" then
                skip[key:upper()]=true
                if key:upper()=="ESC" then console_ready=true end
            elseif binding.section=="default" then
                local old=defaults[key]
                if not old or binding.priority>old.priority
                    or (binding.priority==old.priority and old.is_weak and not binding.is_weak) then
                    defaults[key]=binding
                end
            end
        end
    end
    for key,binding in pairs(defaults) do
        local upper=key:upper()
        if not skip[upper] and not (input_mode and upper=="ESC")
            and upper~="CLOSE_WIN" and upper~="MOUSE_MOVE" and upper~="MOUSE_ENTER"
            and upper~="MOUSE_LEAVE" and upper~="ANY_UNICODE" and #R.utf8_chars(key)>1
            and binding.cmd~="script-message neon-lock-controls"
            and (input_mode or not modal_switches[binding.cmd]) then
            desired[key]=true
        end
    end
    -- Keep a callable Escape guard for the whole Neon-owned picker.
    -- mpv can dispatch a queued key after the console publishes its own
    -- bindings; removing this guard at handoff would drop that cancellation.
    if input_mode then desired.ESC=true end
    local current=native_guards[prefix] or {}
    for key in pairs(current) do
        if not desired[key] then mp.remove_key_binding(prefix.."native-"..key) end
    end
    for key in pairs(desired) do
        if not current[key] then
            if input_mode and key=="ESC" then
                mp.add_forced_key_binding(key,prefix.."native-"..key,function(ev)
                    if ev and (ev.canceled or ev.event=="up" or ev.event=="repeat") then return end
                    if not Pages.input_active() then return end
                    Pages.cancel_input()
                    if ev and ev.event=="down" then swallow_esc() end
                end,{complex=true})
            else
                mp.add_forced_key_binding(key,prefix.."native-"..key,function() end)
            end
        end
    end
    native_guards[prefix]=desired
    return console_ready
end

local function guard_modal(prefix, extras)
    guard_transport(prefix,true)
    guard_native(prefix,false)
    for _, key in ipairs(modal_blocked_keys) do
        mp.add_forced_key_binding(key, prefix..key, function() end)
    end
    for _, key in ipairs(extras) do
        mp.add_forced_key_binding(key, prefix..key, function() end)
    end
end
local function unguard_modal(prefix, extras)
    guard_transport(prefix,false)
    clear_native_guards(prefix)
    for _, key in ipairs(modal_blocked_keys) do mp.remove_key_binding(prefix..key) end
    for _, key in ipairs(extras) do mp.remove_key_binding(prefix..key) end
end

local input_guard_timer
local function stop_input_guard_timer()
    if input_guard_timer then input_guard_timer:kill(); input_guard_timer=nil end
end

Pages.on_input_change = function()
    stop_input_guard_timer()
    local active = Pages.input_active()
    if active and not modal_fits() then
        Pages.cancel_input()
        enlarge_notice()
        return
    end
    if active then
        cancel_pointer()
        if activation_guard and not activation_guard.held then clear_activation_guard() end
    end
    guard_transport("neon-input-guard-",active)
    if active then
        if not guard_native("neon-input-guard-",true) then
            local deadline=mp.get_time()+2
            input_guard_timer=mp.add_periodic_timer(.025,function()
                if not Pages.input_active() then stop_input_guard_timer(); return end
                if guard_native("neon-input-guard-",true) then stop_input_guard_timer()
                elseif mp.get_time()>=deadline then
                    stop_input_guard_timer()
                    Pages.cancel_input()
                    R.notice(T("Input").." · "..T("Unavailable"),1.5)
                end
            end)
        end
    else clear_native_guards("neon-input-guard-") end
    render_widgets()
end

mp.observe_property("user-data/mpv/console/open","bool",function(_,open)
    if open and Pages.input_active() and guard_native("neon-input-guard-",true) then stop_input_guard_timer() end
end)

local function remove_menu_keys()
    unguard_modal("neon-menu-guard-", {"TAB","BS","Ctrl+ENTER","Shift+ENTER","Ctrl+MBTN_LEFT","Shift+MBTN_LEFT"})
    local names = {
        "neon-menu-up", "neon-menu-down", "neon-menu-left", "neon-menu-right",
        "neon-menu-enter", "neon-menu-kp-enter", "neon-menu-esc", "neon-menu-click",
        "neon-menu-rclick", "neon-menu-wheel-up", "neon-menu-wheel-down", "neon-menu-move",
        "neon-menu-home", "neon-menu-end", "neon-menu-pgup", "neon-menu-pgdn", "neon-menu-typeahead", "neon-menu-space",
    }
    for _, n in ipairs(names) do
        mp.remove_key_binding(n)
    end
end

local function close_menu()
    if not menu_open then
        return
    end
    ui_generation = ui_generation + 1
    menu_open, idle_root_open = false, false
    panels = {}
    slider_drag = nil
    menu_entry_guard = nil
    if hover_timer then
        hover_timer:kill()
        hover_timer = nil
    end
    hover_pending = nil
    remove_menu_keys()
    if marquee_timer then
        marquee_timer:kill()
        marquee_timer = nil
    end
    render_menus()
    render_widgets()
end

local function remove_search_keys()
    unguard_modal("neon-search-guard-", {"LEFT","RIGHT","MBTN_RIGHT"})
    local names = {
        "neon-search-point", "neon-search-point-click", "neon-search-sync", "neon-search-align", "neon-search-slot", "neon-search-esc", "neon-search-enter", "neon-search-kp-enter", "neon-search-bs",
        "neon-search-up", "neon-search-down", "neon-search-click", "neon-search-space",
        "neon-search-wheel-up", "neon-search-wheel-down",
        "neon-search-home", "neon-search-end", "neon-search-pgup", "neon-search-pgdn", "neon-search-move",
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
    ui_generation = ui_generation + 1
    search_open = false
    search_context = nil
    search_dispatch.cancel_edit()
    search_dispatch.cancel_sent()
    if search_wait_timer then search_wait_timer:kill(); search_wait_timer = nil end
    remove_search_keys()
    mp.flush_keybindings()
    render_widgets()
end

local function cancel_hover_switch()
    if hover_timer then
        hover_timer:kill()
        hover_timer = nil
    end
    hover_pending = nil
end

local function clear_hover()
    local changed=false
    for _, panel in ipairs(panels) do
        if panel.hovered or panel.back_hovered then changed=true end
        panel.hovered, panel.back_hovered = nil, nil
    end
    return changed
end

local function ensure_scroll(panel)
    R.panel_reveal(panel,panel.selected)
end

local function selectable_row(panel, i)
    local item = panel.items[i]
    return item and item.kind ~= "separator" and not item.disabled
end

local function visible_selection(panel, from_end)
    local first = panel.scroll
    local last = math.min(#panel.items, first + panel.max_rows - 1)
    for i = from_end and last or first, from_end and first or last, from_end and -1 or 1 do
        if selectable_row(panel, i) then return i end
    end
    return 0
end

local function scroll_panel(panel, target, from_end)
    R.panel_scroll(panel,target)
    if panel.selected < panel.scroll or panel.selected >= panel.scroll + panel.max_rows then
        panel.selected = visible_selection(panel, from_end)
    end
    marquee_offset = 0
    render_menus()
end

local function step_selection(delta)
    cancel_hover_switch()
    clear_hover()
    note_keyboard_input()
    local p = panels[#panels]
    if not p or #p.items == 0 then
        return
    end
    if p.selected == 0 then
        local selected = visible_selection(p, delta < 0)
        if selected > 0 then
            p.selected = selected
            marquee_offset = 0
            render_menus()
        else
            scroll_panel(p, p.scroll + delta, delta < 0)
        end
        return
    end
    local n = #p.items
    local idx = p.selected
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

local function jump_selection(target, panel, from_mouse)
    cancel_hover_switch()
    clear_hover()
    if not from_mouse then
        note_keyboard_input()
    end
    local p = panel or panels[#panels]
    if not p or #p.items == 0 then
        return
    end
    local function selectable(i)
        return p.items[i] and p.items[i].kind ~= "separator" and not p.items[i].disabled
    end
    local idx = math.max(1, math.min(target, #p.items))
    local dir = (target >= p.selected) and 1 or -1
    while idx >= 1 and idx <= #p.items and not selectable(idx) do
        idx = idx + dir
    end
    if idx < 1 or idx > #p.items then
        idx = math.max(1, math.min(target, #p.items))
        while idx >= 1 and idx <= #p.items and not selectable(idx) do
            idx = idx - dir
        end
    end
    if selectable(idx) then
        p.selected = idx
        ensure_scroll(p)
        marquee_offset = 0
        render_menus()
    else
        scroll_panel(p, target, target >= p.scroll)
    end
end

local function page_selection(delta)
    local p = panels[#panels]
    if not p then return end
    if p.selected == 0 then
        cancel_hover_switch()
        clear_hover()
        note_keyboard_input()
        scroll_panel(p, p.scroll + delta * p.max_rows, delta < 0)
    else
        local target = math.max(1, math.min(#p.items, p.selected + delta * p.max_rows))
        local start = math.max(1, math.min(p.scroll + delta * p.max_rows,p.max_scroll))
        local has_action = false
        for i = start,R.panel_last(p,start) do
            if selectable_row(p,i) then has_action = true; break end
        end
        if has_action then
            jump_selection(target)
        else
            cancel_hover_switch()
            clear_hover()
            note_keyboard_input()
            scroll_panel(p, start, delta < 0)
        end
    end
end

local function typeahead(char)
    cancel_hover_switch()
    local focus_changed = clear_hover() or not panels.keyboard_focus
    note_keyboard_input()
    local now = mp.get_time()
    if now > typeahead_until then
        typeahead_buffer = ""
    end
    typeahead_until = now + 0.8
    if char == "q" or char == "Q" then close_menu(); return end
    local previous, letter = typeahead_buffer, R.typeahead_fold(char)
    if letter=="" then
        if focus_changed then render_menus() end
        return
    end
    typeahead_buffer = previous .. letter
    local p = panels[#panels]
    if not p then return end
    local function matches(idx)
        local item=p.items[idx]
        return item and item.kind~="separator" and not item.disabled and item.label
            and R.typeahead_fold(item.label):sub(1,#typeahead_buffer)==typeahead_buffer
    end
    local function next_match()
        local n=#p.items
        for step=1,n do
            local idx=((p.selected-1+step)%n)+1
            if matches(idx) then return idx end
        end
    end
    if previous~="" and matches(p.selected) then
        render_menus()
        return
    end
    local idx=next_match()
    if not idx and previous~="" then
        typeahead_buffer=letter
        idx=next_match()
    end
    if idx then
        p.selected=idx
        ensure_scroll(p)
        marquee_offset=0
        render_menus()
    else
        typeahead_buffer=""
        if focus_changed then render_menus() end
    end
end

local function open_child_submenu(parent_idx, item_idx, origin)
    local parent = panels[parent_idx]
    local item = parent and parent.items[item_idx]
    if not item or not (item.submenu or item.queue_id) then return end
    if item.queue_id then Pages.queue_item = item.queue_id end
    local child = layout_panel(item.submenu or "queue_item", parent.x, parent.y)
    position_child(parent_idx, item_idx, child)
    if item.snapshot then
        Pages.confirm_clear(item.snapshot)
        child = layout_panel(item.submenu, parent.x, parent.y)
        position_child(parent_idx, item_idx, child)
    end
    while #panels > parent_idx do
        table.remove(panels)
    end
    child.parent_key = item.key or item.submenu or item.queue_id
    panels[#panels + 1] = child
    panels.keyboard_focus = origin ~= "pointer" and origin ~= "hover"
    typeahead_buffer, typeahead_until = "", 0
    if child.stacked then
        if origin == "pointer" or origin == "hover" then
            local mx, my = mp.get_mouse_pos()
            menu_entry_guard = {x = mx, y = my, until_time = mp.get_time() + doubleclick_window()}
        end
        note_keyboard_input(not panels.keyboard_focus)
    elseif origin == "pointer" or origin == "hover" then
        local mx, my = mp.get_mouse_pos()
        parent.aim = {x=mx, y=my, until_time=mp.get_time()+.28}
    end
    marquee_offset = 0
    render_menus()
end

local function pop_panel(from_pointer, from_index)
    local index = from_index or #panels
    if index <= 1 or index > #panels then return end
    cancel_hover_switch()
    clear_hover()
    slider_drag=nil
    while #panels >= index do table.remove(panels) end
    panels.keyboard_focus = not from_pointer
    typeahead_buffer, typeahead_until = "", 0
    menu_entry_guard = nil
    if from_pointer then
        -- Whether the parent was visible or restored, the retired header no
        -- longer owns this point. Do not let its second click hit the parent
        -- or dismiss it as an outside click.
        local mx, my = mp.get_mouse_pos()
        menu_entry_guard = {x = mx, y = my, until_time = mp.get_time() + doubleclick_window()}
        note_keyboard_input(true)
    end
    marquee_offset = 0
    render_menus()
end

local function same_row(a,b)
    if not a or not b or b.disabled or b.kind=="separator" or a.kind~=b.kind then return false end
    if a.key or b.key then return a.key~=nil and a.key==b.key end
    return a.label==b.label and a.submenu==b.submenu and a.queue_id==b.queue_id
end

local function same_layout(a,b)
    if not (a and b and a.id==b.id and a.x==b.x and a.y==b.y and a.w==b.w
        and a.h==b.h and a.scroll==b.scroll and a.row_h==b.row_h
        and a.pad==b.pad and a.header_h==b.header_h and a.max_rows==b.max_rows
        and a.visible_from==b.visible_from and a.side==b.side) then return false end
    for i=a.scroll,math.min(#a.items,a.scroll+a.max_rows-1) do
        local left,right=R.panel_row_rect(a,i),R.panel_row_rect(b,i)
        if not right or left.y~=right.y or left.h~=right.h then return false end
    end
    return true
end

local function valid_hover(pending)
    local panel=pending and panels[pending.panel]
    return panel and pending.panel>=visible_start() and same_layout(pending.layout,panel)
        and panel.hovered==pending.row and same_row(pending.item,panel.items[pending.row])
end

local queue_pages = {playlist=true,queue_item=true,clear_upcoming=true}
local queue_changes = {playlist=true,["playlist-pos"]=true,["playlist-playing-pos"]=true,["loop-playlist"]=true,
    ["user-data/neon/catalog"]=true,generation=true,["queue-action"]=true}

local direct_changes={generation=true,action=true,slider=true,["queue-action"]=true}
local function should_rebuild(panel,reason)
    if reason==nil then return true end
    if reason=="volume" and panel.id=="audio" then
        for _,item in ipairs(panel.items) do
            if item.key=="audio:volume" then
                return not Pages.volume_row_current(item)
            end
        end
    end
    if reason=="sleep" then return panel.id=="sleep_timer" or panel.id=="playback" end
    if reason=="signal-tick" then return panel.id=="buffer" or panel.id=="audio_signal" or panel.id=="video_signal" end
    if queue_pages[panel.id] then return queue_changes[reason]==true end
    if direct_changes[reason] or not panel.changes then return true end
    if reason=="telemetry" and panel.state_key then
        return panel.state_key(telemetry)~=panel.previous_state_key
    end
    return panel.changes[reason]==true
end

local function rebuild_panels(reason)
    local changed=false
    local mx,my,before_panel,before_item,before_back,before_depth
    local function pointer_target()
        for depth=#panels,visible_start(),-1 do
            local panel=panels[depth]
            if R.point_in_rect(mx,my,panel) then
                local row=R.panel_row_at(panel,mx,my)
                return panel,row and panel.items[row],R.point_in_rect(mx,my,R.back_rect(panel)),depth
            end
        end
    end
    local function capture_pointer()
        if mx~=nil then return end
        mx,my=mp.get_mouse_pos()
        before_panel,before_item,before_back,before_depth=pointer_target()
    end
    for i = 1, #panels do
        local old = panels[i]
        local parent_row
        if i > 1 and old.parent_key then
            local parent = panels[i-1]
            local function matches(item)
                return item and not item.disabled and (item.key or item.submenu or item.queue_id)==old.parent_key
            end
            if matches(parent.items[parent.selected]) then
                parent_row=parent.selected
            elseif hover_pending and hover_pending.panel==i-1 and valid_hover(hover_pending) then
                for j,item in ipairs(parent.items) do
                    if matches(item) then parent_row=j; break end
                end
            end
            if not parent_row then
                capture_pointer()
                while #panels >= i do table.remove(panels) end
                slider_drag = nil
                changed=true
                break
            end
        end
        if not should_rebuild(old,reason) then
            if parent_row and changed then
                local fresh={}
                for k,v in pairs(old) do fresh[k]=v end
                position_child(i-1,parent_row,fresh)
                panels[i]=fresh
            end
        else
            capture_pointer()
            changed=true
            local fresh = layout_panel(old.id, old.x, old.y)
            fresh.parent_key = old.parent_key
            if parent_row then position_child(i-1, parent_row, fresh) end
            local old_item = old.items[old.selected]
            local sel = nil
            if old_item and old_item.key then
                for j,it in ipairs(fresh.items) do
                    if same_row(old_item,it) then sel=j; break end
                end
            elseif old_item and old_item.label then
                local occurrence = 0
                for j = 1, math.min(old.selected, #old.items) do
                    local it = old.items[j]
                    if it.queue_id == old_item.queue_id and it.label == old_item.label and it.submenu == old_item.submenu
                        and it.kind == old_item.kind then
                        occurrence = occurrence + 1
                    end
                end
                local seen = 0
                for j = 1, #fresh.items do
                    local it = fresh.items[j]
                    if it.queue_id == old_item.queue_id and it.label == old_item.label and it.submenu == old_item.submenu
                        and it.kind == old_item.kind and not it.disabled then
                        seen = seen + 1
                        if seen == occurrence then
                            sel = j
                            break
                        end
                    end
                end
            end
            fresh.selected = sel or 0
            R.panel_scroll(fresh,old.scroll)
            ensure_scroll(fresh)
            local hov = old.hovered
            if old.aim and fresh.selected==old.selected and same_layout(old,fresh) then
                fresh.aim=old.aim
            end
            if hov and same_layout(old,fresh) and same_row(old.items[hov],fresh.items[hov]) then
                fresh.hovered = hov
            end
            if old.back_hovered and same_layout(old,fresh) then
                fresh.back_hovered = true
            end
            if old_item and not sel then
                typeahead_buffer, typeahead_until = "", 0
                marquee_offset = 0
                note_keyboard_input(true)
                local mx,my = mp.get_mouse_pos()
                if R.point_in_rect(mx,my,old) or R.point_in_rect(mx,my,fresh) then
                    menu_entry_guard = {x=mx,y=my,until_time=mp.get_time()+doubleclick_window()}
                end
            end
            if slider_drag and slider_drag.panel==i
                and (not same_layout(old,fresh) or not same_row(slider_drag.item,fresh.items[slider_drag.row])) then
                slider_drag=nil
            end
            panels[i] = fresh
        end
    end
    if changed and mx~=nil then
        local after_panel,after_item,after_back,after_depth=pointer_target()
        local same_panel=before_panel and after_panel and before_depth==after_depth
            and before_panel.id==after_panel.id and before_panel.parent_key==after_panel.parent_key
        local same_target=same_panel and ((before_back and after_back) or
            (not before_back and not after_back and same_row(before_item,after_item)))
        local function actionable(item)
            return item and not item.disabled and item.kind~="separator"
        end
        if not same_target and (before_back or after_back or actionable(before_item) or actionable(after_item)) then
            -- Async model changes can move the selected identity elsewhere
            -- while a stationary pointer still points at its old rectangle.
            -- Never dispatch the replacement action from the old target.
            menu_entry_guard={x=mx,y=my,until_time=mp.get_time()+math.max(.15,doubleclick_window())}
            mouse_anchor_x,mouse_anchor_y=mx,my
        end
    end
    if hover_pending and not valid_hover(hover_pending) then cancel_hover_switch() end
    return changed
end

Pages.on_sleep_update = function()
    if not menu_open then return end
    for _,panel in ipairs(panels) do
        if panel.id=="playback" or panel.id=="sleep_timer" then
            rebuild_panels("sleep")
            render_menus()
            return
        end
    end
end

local function activate_selected(from_pointer,key,ev)
    panels.keyboard_focus = not from_pointer
    note_keyboard_input(from_pointer)
    clear_hover()
    local p = panels[#panels]
    if not p then
        return
    end
    local item = p.items[p.selected]
    if not item or item.disabled or item.kind == "separator" then
        return
    end
    if item.back then
        consume_activation(key,ev)
        if #panels > 1 then pop_panel(from_pointer) else close_menu() end
    elseif item.submenu then
        open_child_submenu(#panels, p.selected, from_pointer and "pointer" or nil)
    elseif item.action then
        local act = item.action
        if item.keep_open then
            act()
            rebuild_panels(queue_pages[p.id] and "queue-action" or "action")
            render_menus()
        else
            consume_activation(key,ev)
            close_menu()
            act()
        end
    end
end

local row_at = R.panel_row_at

local function apply_slider(item, mx, selected_now)
    if not item._track_x or not item._track_w or item._track_w <= 0 then
        return
    end
    local frac = (mx - item._track_x) / item._track_w
    frac = math.max(0, math.min(1, frac))
    local changed=item.on_slider and item.on_slider(frac)
    if changed~=false then
        rebuild_panels("slider")
        render_menus()
    elseif selected_now then
        render_menus()
    end
end

local function handle_menu_mouse_move()
    if not menu_open then
        return
    end
    if not slider_drag and not mouse_moved_since_keyboard() then
        return
    end
    local mx, my = mp.get_mouse_pos()
    if menu_entry_guard and (math.abs(mx-menu_entry_guard.x)>4 or math.abs(my-menu_entry_guard.y)>4) then
        menu_entry_guard=nil
    end
    if slider_drag then
        local panel = panels[slider_drag.panel]
        local item = panel and panel.items[slider_drag.row]
        if item and item.kind=="slider" and same_row(slider_drag.item,item) then
            apply_slider(item,mx,false)
        else
            slider_drag=nil
        end
        return
    end
    for pi = #panels, visible_start(), -1 do
        local p = panels[pi]
        if R.point_in_rect(mx, my, R.back_rect(p)) then
            cancel_hover_switch()
            if not p.back_hovered or panels.keyboard_focus then
                clear_hover()
                p.back_hovered = true
                panels.keyboard_focus = false
                marquee_offset = 0
                render_menus()
            end
            return
        end
        local row = row_at(p, mx, my)
        if row then
            local item = p.items[row]
            if item.kind == "separator" or item.disabled then
                cancel_hover_switch()
                if clear_hover() then render_menus() end
                return
            end
            local had_keyboard_focus = panels.keyboard_focus
            panels.keyboard_focus = false
            if had_keyboard_focus or p.hovered ~= row or (pi == #panels and p.selected ~= row) then
                clear_hover()
                p.hovered = row
                if pi == #panels then p.selected = row end
                marquee_offset = 0
                render_menus()
            end
            local child = panels[pi+1]
            local is_parent_row = child and child.parent_key == (item.key or item.submenu or item.queue_id)
            if is_parent_row then
                p.aim={x=mx,y=my,until_time=mp.get_time()+.28}
            end
            local wants_switch = not is_parent_row and (item.submenu or child)
            if wants_switch then
                if not (hover_pending and hover_pending.panel == pi and hover_pending.row == row) then
                    cancel_hover_switch()
                    hover_pending = { panel=pi,row=row,item=item,layout=p }
                    local delay = .12
                    if child and p.aim and R.points_toward_child(mx,my,p.aim,p,child) then
                        delay = math.max(delay,p.aim.until_time-mp.get_time())
                    end
                    hover_timer = mp.add_timeout(delay, function()
                        hover_timer = nil
                        local pending = hover_pending
                        hover_pending = nil
                        if not menu_open or not valid_hover(pending) then return end
                        local panel = panels[pending.panel]
                        local it = panel.items[pending.row]
                        panel.selected = pending.row
                        if it.submenu then
                            open_child_submenu(pending.panel, pending.row, "hover")
                        elseif pending.panel < #panels then
                            while #panels > pending.panel do
                                table.remove(panels)
                            end
                            render_menus()
                        end
                    end)
                end
            else
                cancel_hover_switch()
            end
            return
        end
        if pi < #panels and R.point_in_corridor(mx, my, p, panels[pi + 1]) then
            cancel_hover_switch()
            for _,panel in ipairs(panels) do
                if panel.back_hovered then
                    panel.back_hovered=nil
                    render_menus()
                    break
                end
            end
            return
        end
    end
    cancel_hover_switch()
    if clear_hover() then render_menus() end
end

local function handle_menu_click(ev)
    local mx, my = mp.get_mouse_pos()
    if ev and (ev.canceled or ev.event == "up" or ev.event == "repeat") then
        slider_drag = nil
        return
    end
    if menu_entry_guard then
        local g = menu_entry_guard
        if mp.get_time() < g.until_time and math.abs(mx-g.x) <= 4 and math.abs(my-g.y) <= 4 then
            return
        end
        menu_entry_guard = nil
    end
    cancel_hover_switch()
    for pi = #panels, visible_start(), -1 do
        local p = panels[pi]
        if pi > 1 and R.point_in_rect(mx, my, R.back_rect(p)) then
            pop_panel(true,pi)
            return
        end
        local row = row_at(p, mx, my)
        if row then
            local item = p.items[row]
            if item.kind == "separator" or item.disabled then
                return
            end
            panels.keyboard_focus = false
            p.selected = row
            p.hovered = row
            if item.kind == "slider" then
                -- A visible ancestor's slider replaces its old submenu
                -- immediately, rather than waiting for the hover switch.
                while #panels > pi do table.remove(panels) end
                slider_drag=nil
                local grace = R.scaled(12, p.scale)
                if item._track_x and mx >= item._track_x - grace then
                    slider_drag = ev and ev.event=="down" and {panel=pi,row=row,item=item} or nil
                    apply_slider(item,mx,true)
                else
                    render_menus()
                end
                return
            end
            if item.submenu or (item.queue_id and mx>=p.x+p.w-R.scaled(60,p.scale)) then
                open_child_submenu(pi, row, "pointer")
                return
            end
            while #panels > pi do
                table.remove(panels)
            end
            if (item.action and not item.keep_open) or item.back then
                pointer_suppress_until = mp.get_time() + doubleclick_window()
            end
            activate_selected(true)
            return
        end
        if R.point_in_rect(mx, my, p) then
            return
        end
    end
    pointer_suppress_until = mp.get_time() + doubleclick_window()
    close_menu()
end

local function open_menu(page_id, at_mouse)
    if locked then return end
    if not modal_fits() then enlarge_notice(); return end
    cancel_pointer()
    clear_esc_swallow()
    clear_activation_guard()
    Pages.cancel_input()
    Pages.cancel_find(true)
    close_search()
    close_menu()
    remove_hub_keys()
    local mx, my = mp.get_mouse_pos()
    local x = at_mouse and mx or 36
    local y = at_mouse and my or 48
    panels = { layout_panel(page_id or "root", x, y) }
    ui_generation = ui_generation + 1
    if at_mouse then
        mouse_anchor_x, mouse_anchor_y = nil, nil
    else
        note_keyboard_input()
    end
    menu_open = true
    panels.keyboard_focus = not at_mouse
    idle_root_open = (page_id or "root")=="root" and mp.get_property_bool("idle-active")
    marquee_offset = 0
    typeahead_buffer, typeahead_until = "", 0
    guard_modal("neon-menu-guard-", {"TAB","BS","Ctrl+ENTER","Shift+ENTER","Ctrl+MBTN_LEFT","Shift+MBTN_LEFT"})

    mp.add_forced_key_binding("UP", "neon-menu-up", function() step_selection(-1) end, { repeatable = true })
    mp.add_forced_key_binding("DOWN", "neon-menu-down", function() step_selection(1) end, { repeatable = true })
    mp.add_forced_key_binding("LEFT", "neon-menu-left", function(ev)
        if ev and (ev.event == "up" or ev.canceled) then
            return
        end
        local p = panels[#panels]
        local item = p and p.items[p.selected]
        if ev and ev.event == "repeat" and not (item and item.kind == "slider") then
            return
        end
        cancel_hover_switch()
        local hover_changed=clear_hover()
        local focus_changed = not panels.keyboard_focus
        note_keyboard_input()
        if item and item.kind == "slider" and item.on_slider then
            local changed=item.on_slider(math.max(0, (item.slider_value or 0) - (item.slider_step or 0.05)))
            if changed~=false then rebuild_panels("slider"); render_menus()
            elseif hover_changed or focus_changed then render_menus() end
        elseif #panels > 1 then
            pop_panel(false)
        elseif hover_changed or focus_changed then
            render_menus()
        end
    end, { complex = true, repeatable = true })
    mp.add_forced_key_binding("RIGHT", "neon-menu-right", function(ev)
        if ev and (ev.event == "up" or ev.canceled) then
            return
        end
        local p = panels[#panels]
        local item = p and p.items[p.selected]
        if ev and ev.event == "repeat" and not (item and item.kind == "slider") then
            return
        end
        cancel_hover_switch()
        local hover_changed=clear_hover()
        local focus_changed = not panels.keyboard_focus
        note_keyboard_input()
        if item and item.kind == "slider" and item.on_slider then
            local cur = item.slider_value or 0
            local step = item.slider_step or 0.05
            local changed=item.on_slider(cur <= 1 and math.min(1, cur + step) or math.min(2, cur + step))
            if changed~=false then rebuild_panels("slider"); render_menus()
            elseif hover_changed or focus_changed then render_menus() end
        elseif item and (item.submenu or item.queue_id) then
            open_child_submenu(#panels, p.selected)
        elseif hover_changed or focus_changed then
            render_menus()
        end
    end, { complex = true, repeatable = true })
    local function menu_key(key,ev)
        if activate_key(key,ev) then activate_selected(false,key,ev) end
    end
    mp.add_forced_key_binding("SPACE", "neon-menu-space", function(ev) menu_key("SPACE",ev) end,{complex=true})
    mp.add_forced_key_binding("ENTER", "neon-menu-enter", function(ev) menu_key("ENTER",ev) end,{complex=true})
    mp.add_forced_key_binding("KP_ENTER", "neon-menu-kp-enter", function(ev) menu_key("KP_ENTER",ev) end,{complex=true})
    mp.add_forced_key_binding("ESC", "neon-menu-esc", function(ev)
        if ev and (ev.canceled or ev.event == "up" or ev.event == "repeat") then
            return
        end
        cancel_hover_switch()
        clear_hover()
        note_keyboard_input()
        if #panels > 1 then
            pop_panel(false)
        else
            close_menu()
            if ev and ev.event == "down" then swallow_esc() end
        end
    end, { complex = true })
    mp.add_forced_key_binding("MBTN_LEFT", "neon-menu-click", handle_menu_click, { complex = true })
    mp.add_forced_key_binding("MBTN_RIGHT", "neon-menu-rclick", function()
        local mx,my=mp.get_mouse_pos()
        if menu_entry_guard then
            local g=menu_entry_guard
            if mp.get_time()<g.until_time and math.abs(mx-g.x)<=4 and math.abs(my-g.y)<=4 then return end
            menu_entry_guard=nil
        end
        local p=panels[#panels]
        local row=p and row_at(p,mx,my)
        if row and p.items[row] and p.items[row].queue_id then
            p.selected=row
            open_child_submenu(#panels,row,"pointer")
        else
            rclick_suppress_until=mp.get_time()+doubleclick_window()
            close_menu()
        end
    end)
    local function wheel_scroll(delta)
        cancel_hover_switch()
        clear_hover()
        local mx, my = mp.get_mouse_pos()
        for pi = #panels, visible_start(), -1 do
            local p = panels[pi]
            if R.point_in_rect(mx, my, p) then
                panels.keyboard_focus=false
                slider_drag=nil
                if pi<#panels then
                    while #panels>pi do table.remove(panels) end
                    menu_entry_guard=nil
                    typeahead_buffer,typeahead_until="",0
                    marquee_offset=0
                end
                scroll_panel(p, p.scroll + delta, delta < 0)
                return
            end
        end
        step_selection(delta > 0 and 1 or -1)
    end
    mp.add_forced_key_binding("WHEEL_UP", "neon-menu-wheel-up", function() wheel_scroll(-3) end)
    mp.add_forced_key_binding("WHEEL_DOWN", "neon-menu-wheel-down", function() wheel_scroll(3) end)
    mp.add_forced_key_binding("HOME", "neon-menu-home", function() jump_selection(1) end)
    mp.add_forced_key_binding("END", "neon-menu-end", function()
        local p = panels[#panels]
        if p then jump_selection(#p.items) end
    end)
    mp.add_forced_key_binding("PGUP", "neon-menu-pgup", function() page_selection(-1) end)
    mp.add_forced_key_binding("PGDWN", "neon-menu-pgdn", function() page_selection(1) end)
    mp.add_forced_key_binding("ANY_UNICODE", "neon-menu-typeahead", function(ev)
        if not ev.canceled and ev.event ~= "up" and ev.key_text and ev.key_text ~= "" then
            typeahead(ev.key_text)
        end
    end, { complex = true })
    mp.add_forced_key_binding("mouse_move", "neon-menu-move", handle_menu_mouse_move, { complex = true })

    local refresh_at = mp.get_time() + 1
    marquee_timer = mp.add_periodic_timer(0.25, function()
        if menu_open and mp.get_time() >= refresh_at then
            refresh_at = mp.get_time() + 1
            local changed,structure_changed = false,false
            for _, panel in ipairs(panels) do
                if panel.id == "buffer" or panel.id == "audio_signal" or panel.id == "video_signal" then
                    local fresh = Pages.build_page(panel.id, telemetry)
                    if #fresh.items~=#panel.items then structure_changed=true
                    else
                        for i, item in ipairs(panel.items) do
                            local next_item=fresh.items[i]
                            if item.label~=next_item.label or item.kind~=next_item.kind or item.disabled~=next_item.disabled then
                                structure_changed=true
                            elseif item.value~=next_item.value then
                                item.value=next_item.value
                                changed=true
                            end
                        end
                    end
                elseif panel.id == "tools" then
                    for _, item in ipairs(panel.items) do
                        if item.submenu == "buffer" then
                            local value=Pages.buffer_summary()
                            if item.value~=value then item.value=value;changed=true end
                        end
                    end
                end
            end
            if structure_changed then rebuild_panels("signal-tick") end
            if changed or structure_changed then render_menus() end
        end
        if menu_open and selected_needs_marquee() then
            marquee_offset = marquee_offset + 1
            render_menus()
        end
    end)

    -- Publish modal input ownership before exposing the menu/hidden flag.
    -- mpv batches Lua bindings by default; a fast Escape otherwise reaches
    -- the previous native binding (including quit while idle).
    mp.flush_keybindings()
    render_menus()
    render_widgets()
end

local search_ticket = 0
local search_identity
local function subtitle_identity(slot)
    local id = mp.get_property_number(slot, 0)
    if id <= 0 then return nil end
    for _, track in ipairs(mp.get_property_native("track-list") or {}) do
        if track.type == "sub" and track.id == id then
            return table.concat({tostring(id), tostring(track["external-filename"] or ""),
                tostring(track["ff-index"] or ""), tostring(track.codec or "")}, "\0")
        end
    end
end

local function search_media()
    local position=mp.get_property_number("playlist-playing-pos",-1)
    if position<0 then position=mp.get_property_number("playlist-pos",-1) end
    local entry_id=position>=0 and mp.get_property_native("playlist/"..position.."/id") or nil
    return mp.get_property("path",""),entry_id
end

local function search_same_media(context)
    local path,entry_id=search_media()
    return context and context.path==path and context.entry_id==entry_id
end

local function search_live_state()
    local live=parse_json_prop(mp.get_property_native("user-data/neon/state"))
    if live and live.schema==2 then
        if type(live.generation)~="number" or live.generation<=0 or live.generation%1~=0 then
            return nil,true
        end
        local catalog=parse_json_prop(mp.get_property_native("user-data/neon/catalog"))
        if not catalog or catalog.generation~=live.generation then return nil,true end
        return live,true
    end
    if telemetry and telemetry.schema==2 then return nil,true end
    return telemetry,false
end

local function search_generation_current(context,live)
    if not live or live.generation~=context.generation then return false end
    return context.seek_epoch==nil or type(live.seek_epoch)=="number" and live.seek_epoch>=context.seek_epoch
end

local function search_timeout(ticket,seconds)
    if search_wait_timer then search_wait_timer:kill() end
    search_wait_timer=mp.add_timeout(seconds,function()
        search_wait_timer=nil
        if search_open and search_ticket==ticket and search_state.status=="loading" then
            if search_context then search_context.pending=false end
            search_state={status=T("Subtitle search did not respond"),results={}}
            render_widgets()
        end
    end)
end

local function send_search(context,live)
    if not search_open or not search_same_media(context) then return end
    context.pending=false
    context.generation=live and live.generation
    context.seek_epoch=live and live.seek_epoch
    search_id=mp.get_property_number(search_slot,0)
    search_identity=subtitle_identity(search_slot)
    search_timeout(search_ticket,live and not live.config_error and 65 or 3)
    if type(context.generation)=="number" then
        if context.versioned then
            search_dispatch.sent={generation=context.generation,slot=search_slot,
                id=search_id>0 and search_id or -1,ticket=search_ticket}
        end
        mp.commandv("script-message","neon-sub-search",search_query,search_slot,
            string.format("%.0f",context.generation),tostring(search_id>0 and search_id or -1),
            tostring(search_ticket))
    else
        mp.commandv("script-message","neon-sub-search",search_query,search_slot)
    end
end

local function resume_pending_search()
    if not search_open or not search_context or not search_context.pending or search_dispatch.timer then return end
    if not search_same_media(search_context) then close_search(); return end
    local live,versioned=search_live_state()
    if not versioned or not live then return end
    if search_context.preferred then search_slot=Pages.preferred_search_slot(live) end
    send_search(search_context,live)
    render_widgets()
end

local function request_search(preferred,replace_source)
    search_dispatch.cancel_edit()
    if replace_source then search_dispatch.cancel_sent() end
    local path,entry_id=search_media()
    local live,versioned=search_live_state()
    local prefer=preferred==true or (preferred==nil and search_context and search_context.pending and search_context.preferred)
    if prefer and live then search_slot=Pages.preferred_search_slot(live) end
    search_ticket=search_ticket+1
    search_state={status="loading",results={}}
    search_hits={}
    search_dispatch.first_row=1
    search_context={path=path,entry_id=entry_id,versioned=versioned,
        pending=versioned and not live,preferred=prefer==true}
    search_id=mp.get_property_number(search_slot,0)
    search_identity=subtitle_identity(search_slot)
    if search_context.pending then
        search_timeout(search_ticket,telemetry and not telemetry.config_error and 65 or 3)
    else
        send_search(search_context,live)
    end
end

function search_dispatch.edit()
    -- The text and empty results render immediately. Only source verification
    -- and the native query are deferred while edits arrive in a burst.
    -- Legacy replies lack a reliable generation/ticket; keep their original
    -- dispatch behavior, including while waiting for the first live catalog.
    if not search_context or search_context.pending or not search_context.versioned then
        request_search()
        return
    end
    search_dispatch.cancel_edit()
    if search_wait_timer then search_wait_timer:kill(); search_wait_timer=nil end
    search_ticket=search_ticket+1
    search_state={status="loading",results={}}
    search_hits={}
    search_dispatch.first_row=1
    local context,ticket=search_context,search_ticket
    search_dispatch.timer=mp.add_timeout(.09,function()
        search_dispatch.timer=nil
        if not search_open or search_ticket~=ticket or search_context~=context then return end
        if not search_same_media(context) then close_search(); return end
        local live,versioned=search_live_state()
        if versioned and live and live.generation~=context.generation then close_search(); return end
        local replaced=mp.get_property_number(search_slot,0)~=search_id
            or subtitle_identity(search_slot)~=search_identity
        request_search(nil,replaced)
        render_widgets()
    end)
end

local function search_source_current()
    if not search_context or search_dispatch.timer then return false end
    if not search_same_media(search_context) then return false end
    if search_context.versioned then
        local live=parse_json_prop(mp.get_property_native("user-data/neon/state"))
        if not search_generation_current(search_context,live) then return false end
    end
    return search_identity and subtitle_identity(search_slot)==search_identity
end

local function cue_time(hit)
    return hit.start_sec * mp.get_property_number("sub-speed",1)
end

local function seek_result(hit)
    if mp.get_property_number(search_slot, 0) ~= search_id or not search_source_current()
        or mp.get_property_number("sub-fps",0) ~= 0 or not mp.get_property_bool("seekable") then
        R.notice(T("Subtitle jump unavailable"), 1.4)
        return false
    end
    local delay = mp.get_property_number(search_slot == "sid" and "sub-delay" or "secondary-sub-delay", 0)
    local target = cue_time(hit) + delay
    if target~=target or target==math.huge or target==-math.huge
        or not mp.commandv("seek", tostring(math.max(0, target)), "absolute+exact") then
        R.notice(T("Subtitle jump unavailable"), 1.4)
        return false
    end
    return true
end

local function open_search()
    if locked then return end
    if not modal_fits() then enlarge_notice(); return end
    cancel_pointer()
    clear_esc_swallow()
    clear_activation_guard()
    Pages.cancel_input()
    Pages.cancel_find()
    close_menu()
    remove_hub_keys()
    search_state = nil
    ui_generation = ui_generation + 1
    note_keyboard_input()
    search_open = true
    guard_modal("neon-search-guard-", {"LEFT","RIGHT","MBTN_RIGHT"})
    search_query = ""
    search_selected = 1
    search_dispatch.first_row = 1
    local live=search_live_state()
    search_slot=Pages.preferred_search_slot(live or telemetry)
    mp.add_forced_key_binding("TAB", "neon-search-slot", function()
        local other = search_slot == "sid" and "secondary-sid" or "sid"
        if mp.get_property_number(other, 0) <= 0 then return end
        search_slot, search_state, search_hits, search_selected = other, nil, {}, 1
        request_search(false,true)
        render_widgets()
    end)

    local function push_char(ch)
        if #search_query + #ch > 512 then
            return
        end
        search_query = search_query .. ch
        search_selected = 1
        search_dispatch.edit()
        render_widgets()
    end

    local function result_count()
        return (search_state and search_state.results and #search_state.results) or 0
    end
    local function accept_search(key,ev)
        if not activate_key(key,ev) then return end
        note_keyboard_input()
        local hit = search_hits[search_selected]
        if hit and seek_result(hit) then
            consume_activation(key,ev)
            close_search()
        end
    end

    mp.add_forced_key_binding("ESC", "neon-search-esc", function(ev)
        if ev and (ev.canceled or ev.event=="up" or ev.event=="repeat") then return end
        close_search()
        if ev and ev.event=="down" then swallow_esc() end
    end, {complex=true})
    mp.add_forced_key_binding("BS", "neon-search-bs", function()
        if #search_query > 0 then
            local chars = R.utf8_chars(search_query)
            table.remove(chars)
            search_query = table.concat(chars)
            search_selected = 1
            search_dispatch.edit()
            render_widgets()
        end
    end, { repeatable = true })
    mp.add_forced_key_binding("SPACE", "neon-search-space", function() push_char(" ") end)
    mp.add_forced_key_binding("UP", "neon-search-up", function()
        note_keyboard_input()
        local n = result_count()
        if n > 0 then
            search_selected = ((search_selected - 2) % n) + 1
            render_widgets()
        end
    end, { repeatable = true })
    mp.add_forced_key_binding("DOWN", "neon-search-down", function()
        note_keyboard_input()
        local n = result_count()
        if n > 0 then
            search_selected = (search_selected % n) + 1
            render_widgets()
        end
    end, { repeatable = true })
    local function scroll_search(delta)
        local rect=search_rect
        if not rect or rect.rows==0 then return end
        note_keyboard_input()
        local first=math.max(1,math.min(rect.max_first,rect.first_row+delta*math.min(3,rect.rows)))
        if first==rect.first_row then return end
        search_dispatch.first_row=first
        search_selected=math.max(first,math.min(search_selected,first+rect.rows-1))
        render_widgets()
    end
    mp.add_forced_key_binding("WHEEL_UP", "neon-search-wheel-up", function() scroll_search(-1) end)
    mp.add_forced_key_binding("WHEEL_DOWN", "neon-search-wheel-down", function() scroll_search(1) end)
    local function search_jump(target)
        note_keyboard_input()
        local n = result_count()
        if n > 0 then
            search_selected = math.max(1, math.min(target, n))
            render_widgets()
        end
    end
    mp.add_forced_key_binding("HOME", "neon-search-home", function() search_jump(1) end)
    mp.add_forced_key_binding("END", "neon-search-end", function() search_jump(result_count()) end)
    mp.add_forced_key_binding("PGUP", "neon-search-pgup", function()
        search_jump(search_selected - math.max(1,search_rect and search_rect.rows or 1))
    end)
    mp.add_forced_key_binding("PGDWN", "neon-search-pgdn", function()
        search_jump(search_selected + math.max(1,search_rect and search_rect.rows or 1))
    end)
    mp.add_forced_key_binding("mouse_move", "neon-search-move", function()
        if not mouse_moved_since_keyboard() then
            return
        end
        local mx, my = mp.get_mouse_pos()
        for i, hit in pairs(search_hits) do
            if R.point_in_rect(mx, my, hit) and search_selected ~= i then
                search_selected = i
                render_widgets()
                return
            end
        end
    end, { complex = true })
    local function mark(hit)
        if not hit or not search_state or not mp.get_property_bool("pause")
            or not search_source_current() then
            R.notice(T("Sync point unavailable"),1.4)
            return
        end
        local pos=mp.get_property_number("time-pos")
        local local_text=search_state.status=="ready"
        local slot,id=search_slot,search_id
        close_search()
        if not Pages.mark_line(slot,id,hit.start_sec,pos,local_text) then
            R.notice(T("Sync point unavailable"),1.4)
        end
    end
    mp.add_forced_key_binding("Ctrl+ENTER","neon-search-point",function() mark(search_hits[search_selected]) end)
    mp.add_forced_key_binding("Ctrl+MBTN_LEFT","neon-search-point-click",function()
        local mx,my=mp.get_mouse_pos()
        for _,hit in pairs(search_hits) do
            if R.point_in_rect(mx,my,hit) then return mark(hit) end
        end
    end)
    local function align(hit)
        local pos = mp.get_property_number("time-pos")
        if not hit or not pos or not mp.get_property_bool("pause") or mp.get_property_bool("seeking")
            or mp.get_property_number("sub-fps",0)~=0 or not search_source_current() then
            R.notice(T("Sync point unavailable"),1.4)
            return
        end
        local offset = pos - cue_time(hit)
        if math.abs(offset) > 30 then
            R.notice(T("Choose a line within 30 seconds"), 1.6)
        elseif Pages.adjust_delay(search_slot, search_id, offset) then
            close_search()
            R.notice(string.format("%+.0f ms", offset * 1000), 1.2)
        end
    end
    mp.add_forced_key_binding("Shift+ENTER", "neon-search-sync", function() align(search_hits[search_selected]) end)
    mp.add_forced_key_binding("Shift+MBTN_LEFT", "neon-search-align", function()
        local mx, my = mp.get_mouse_pos()
        for _, hit in pairs(search_hits) do
            if R.point_in_rect(mx, my, hit) then return align(hit) end
        end
    end)
    mp.add_forced_key_binding("ENTER", "neon-search-enter", function(ev) accept_search("ENTER",ev) end,{complex=true})
    mp.add_forced_key_binding("KP_ENTER", "neon-search-kp-enter", function(ev) accept_search("KP_ENTER",ev) end,{complex=true})
    mp.add_forced_key_binding("MBTN_LEFT", "neon-search-click", function()
        local mx, my = mp.get_mouse_pos()
        for _, hit in pairs(search_hits) do
            if R.point_in_rect(mx, my, hit) then
                if seek_result(hit) then
                    pointer_suppress_until = mp.get_time() + doubleclick_window()
                    close_search()
                end
                return
            end
        end
        if R.point_in_rect(mx, my, search_rect) then return end
        pointer_suppress_until = mp.get_time() + doubleclick_window()
        close_search()
    end)

    mp.add_forced_key_binding("ANY_UNICODE", "neon-search-unicode", function(ev)
        if not ev.canceled and ev.event ~= "up" and ev.key_text and ev.key_text ~= "" then
            local b = ev.key_text:byte(1)
            if b and b >= 32 and b ~= 127 then
                push_char(ev.key_text)
            end
        end
    end, { complex = true, repeatable = true })

    mp.flush_keybindings()
    request_search(true)
    render_widgets()
end

recent_menu = function(hit, pointer)
    if not hit or type(hit.entry) ~= "table" then return false end
    Pages.recent = hit
    open_menu("recent", pointer)
    return true
end

local function context_menu()
    if locked then return end
    local mx,my = mp.get_mouse_pos()
    for _,hit in ipairs(hub_hits) do
        if R.point_in_rect(mx,my,hit) and recent_menu(hit,true) then return end
    end
    open_menu("root", true)
end

mp.register_script_message("neon-menu-open-here", function()
    if menu_open then
        close_menu()
    else
        context_menu()
    end
end)

mp.register_script_message("neon-menu-open-keyboard", function()
    if locked or Pages.input_active() then return end
    if menu_open then close_menu()
    else open_menu("root", false) end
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
    if locked or Pages.input_active() then return end
    if mp.get_time() < rclick_suppress_until then
        return
    end
    if rclick_timer then
        rclick_timer:kill()
        rclick_timer = nil
    end
    rclick_suppress_until = mp.get_time() + doubleclick_window()
    close_menu()
    mp.commandv("cycle", "fullscreen")
end)

mp.register_script_message("neon-potplayer-rclick", function()
    if locked or Pages.input_active() then return end
    local now = mp.get_time()
    if now < rclick_suppress_until then
        return
    end
    if rclick_timer then
        rclick_timer:kill()
        rclick_timer = nil
        rclick_suppress_until = now + doubleclick_window()
        close_menu()
        mp.commandv("cycle", "fullscreen")
        return
    end
    local generation = ui_generation
    rclick_timer = mp.add_timeout(doubleclick_window(), function()
        rclick_timer = nil
        if generation ~= ui_generation then
            return
        end
        if menu_open then
            close_menu()
        else
            context_menu()
        end
    end)
end)

mp.register_script_message("neon-skip-confirmed",function(generation,position)
    local state=parse_json_prop(mp.get_property_native("user-data/neon/state"))
    local target=tonumber(position)
    local current=mp.get_property_number("time-pos")
    if type(state)~="table" or state.generation~=tonumber(generation)
        or not display_path or display_path~=mp.get_property("path","") or mp.get_property_bool("idle-active")
        or mp.get_property_bool("seeking") or not target or not current or math.abs(current-target)>.75 then return end
    local shortcut
    if not locked and not menu_open and not search_open and not Pages.input_active() then
        shortcut=Pages.shortcut_hint("neon-skip-undo",mp.get_property_native("input-bindings"),"Ctrl+z")
    end
    R.notice(shortcut and string.format(T("Skipped · %s to undo"),shortcut) or T("Skipped"),1.7)
end)
mp.set_property_bool("user-data/neon/skip-notice-ui-ready",false)

mp.register_script_message("neon-primary-click", function(mode)
    if locked or menu_open or search_open or Pages.input_active() or mp.get_time()<pointer_suppress_until then
        return
    end
    local mx, my = mp.get_mouse_pos()
    if skip_rect and R.point_in_rect(mx, my, skip_rect) then
        pointer_suppress_until = mp.get_time() + doubleclick_window()
        if skip_state and skip_state.active and telemetry and skip_state.generation==telemetry.generation then
            mp.commandv("script-message", "neon-skip-accept", tostring(skip_state.generation),
                tostring(skip_state.revision),skip_state.token)
        end
        return
    end
    for _, hit in ipairs(hub_hits) do
        if R.point_in_rect(mx, my, hit) then
            if hit.options_x and mx >= hit.options_x and recent_menu(hit,true) then return end
            pointer_suppress_until = mp.get_time() + doubleclick_window()
            hit.action()
            return
        end
    end
    if #hub_hits > 0 then return end
    if mode == "instant" then
        mp.commandv("cycle", "pause")
        return
    end
    if mp.get_time() < pause_suppress_until or pause_timer then
        return
    end
    local generation = ui_generation
    pause_at_click = mp.get_property_bool("pause")
    pause_timer = mp.add_timeout(doubleclick_window(), function()
        local unchanged = mp.get_property_bool("pause") == pause_at_click
        pause_timer, pause_at_click = nil, nil
        if unchanged and generation == ui_generation and not locked and not menu_open and not search_open
            and not Pages.input_active() then
            mp.commandv("cycle", "pause")
        end
    end)
end)

mp.register_script_message("neon-adjust-timing",function(kind,amount)
    if locked or menu_open or search_open or Pages.input_active() then return end
    local n=tonumber(amount)
    local ok
    if kind=="reset" then
        local a=Pages.adjust_audio_delay(0,true)
        local s=Pages.adjust_primary_delay(0,true)
        if a and s then R.notice(string.format("%s: %+.3f  ·  %s: %+.3f",T("Audio"),
            mp.get_property_number("audio-delay",0),T("Primary track"),mp.get_property_number("sub-delay",0)),1.5); return end
    elseif n and math.abs(n)<=1 then
        if kind=="audio" then
            ok=Pages.adjust_audio_delay(n,false)
            if ok then R.notice(string.format("%s: %+.3f s",T("Audio"),mp.get_property_number("audio-delay",0)),1.5); return end
        elseif kind=="subtitle" then
            ok=Pages.adjust_primary_delay(n,false)
            if ok then R.notice(string.format("%s: %+.3f s",T("Primary track"),mp.get_property_number("sub-delay",0)),1.5); return end
        end
    end
    R.notice(T("Timing not applied"),1.8)
end)

mp.register_script_message("neon-primary-double", function()
    if locked or Pages.input_active() or mp.get_time()<pointer_suppress_until then return end
    cancel_pause()
    pause_suppress_until = mp.get_time() + doubleclick_window()
    if not menu_open and not search_open then
        mp.commandv("cycle", "fullscreen")
    end
end)

local comparing = false
local function end_compare()
    if not comparing then return end
    comparing = false
    mp.commandv("script-message", "neon-ab-bypass", "off")
end

mp.add_key_binding(nil, "neon-ab-compare-hold", function(ev)
    if ev.canceled or ev.event == "up" then
        end_compare()
    elseif ev.event == "down" and not (locked or search_open or menu_open or comparing or Pages.input_active()) then
        comparing = true
        mp.commandv("script-message", "neon-ab-bypass", "on")
    end
end, { complex = true })

local function is_stale_telemetry(prev, next_t)
    if type(prev) ~= "table" or type(next_t) ~= "table" then
        return false
    end
    local pg, ng = tonumber(prev.generation), tonumber(next_t.generation)
    if pg and ng then
        if ng < pg then
            return true
        end
        if ng == pg then
            local pr, nr = tonumber(prev.revision), tonumber(next_t.revision)
            if pr and nr and nr <= pr then
                return true
            end
        end
    end
    return false
end

mp.observe_property("user-data/neon/state", "native", function(_, val)
    local next_t = parse_json_prop(val)
    if val ~= nil and val ~= "" and type(next_t) ~= "table" then
        return
    end
    if next_t and next_t.schema ~= nil then
        if next_t.schema ~= 1 and next_t.schema ~= 2 then return end
        if next_t.schema == 2 then
            for _,key in ipairs({"generation","revision"}) do
                local n = next_t[key]
                if type(n)~="number" or n<0 or n%1~=0 then return end
            end
            for _,key in ipairs({"subtitles","picture","capabilities","cache","shaders"}) do
                if next_t[key]~=nil and type(next_t[key])~="table" then return end
            end
        end
    end
    if is_stale_telemetry(telemetry, next_t) then
        return
    end
    local generation_changed=(telemetry and telemetry.generation)~=(next_t and next_t.generation)
    local accent_before=current_accent()
    telemetry = next_t
    if search_open and search_context then
        if not search_same_media(search_context) or (search_context.generation and next_t
            and type(next_t.generation)=="number" and next_t.generation>search_context.generation) then
            close_search()
        else
            resume_pending_search()
        end
    end
    restore_pending_sub_timing()
    if menu_open then
        if rebuild_panels(generation_changed and "generation" or "telemetry") or accent_before~=current_accent() then
            render_menus()
        end
    end
    render_widgets()
end)

mp.observe_property("user-data/neon/finder", "native", function(_, raw)
    local data = parse_json_prop(raw)
    if type(data) ~= "table" or not telemetry or data.generation ~= telemetry.generation
        or type(data.request) ~= "number" then return end
    if Pages.finder_update(data) then
        if menu_open then rebuild_panels("finder"); render_menus() end
        return
    end
    if locked or menu_open or search_open or type(data.items) ~= "table" or #data.items == 0 then return end
    if not Pages.input_active() then Pages.finder_result(data) end
end)

mp.observe_property("user-data/neon/skip", "native", function(_, val)
    local next_skip=parse_json_prop(val)
    if type(next_skip)~="table" then next_skip=nil end
    if next_skip and (type(next_skip.generation)~="number" or type(next_skip.revision)~="number"
        or (next_skip.active and type(next_skip.token)~="string")) then next_skip=nil end
    if next_skip and telemetry and type(telemetry.generation)=="number"
        and next_skip.generation<telemetry.generation then return end
    local same_segment=skip_state and skip_state.active and next_skip and next_skip.active
        and skip_state.generation==next_skip.generation and skip_state.token==next_skip.token
    if not same_segment then
        reset_skip_budget()
        if next_skip and next_skip.active then skip_remaining=6 end
    end
    skip_state=next_skip
    render_widgets()
end)

mp.observe_property("user-data/neon/history", "native", function(_, val)
    if menu_open and panels[1] and panels[1].id == "recent" then close_menu() end
    Pages.recent = nil
    history_entries = parse_json_prop(val) or {}
    render_widgets()
end)

mp.observe_property("user-data/neon/search_results", "native", function(_, val)
    local next_state = parse_json_prop(val)
    if not search_open or search_dispatch.timer or not next_state or next_state.query ~= search_query
        or type(next_state.status) ~= "string" or type(next_state.results) ~= "table" then
        return
    end
    if (next_state.slot or "sid") ~= search_slot then return end
    if next_state.request ~= nil and next_state.request ~= search_ticket then return end
    if next_state.track_id ~= nil and next_state.track_id ~= (search_id > 0 and search_id or -1) then return end
    if not search_context or search_context.pending or not search_same_media(search_context) then return end
    if next_state.generation~=nil and next_state.generation~=search_context.generation then return end
    if search_context.versioned then
        local live=parse_json_prop(mp.get_property_native("user-data/neon/state"))
        if next_state.generation~=search_context.generation or next_state.request~=search_ticket
            or next_state.track_id~=(search_id>0 and search_id or -1)
            or not search_generation_current(search_context,live)
            or subtitle_identity(search_slot)~=search_identity then return end
    end
    if next_state.status ~= "loading" and search_wait_timer then
        search_wait_timer:kill()
        search_wait_timer = nil
    end
    search_state = next_state
    local count = (next_state.results and #next_state.results) or 0
    search_selected = math.max(1, math.min(search_selected, math.max(1, count)))
    render_widgets()
end)

for _, prop in ipairs({
    "volume", "volume-max", "mute", "speed", "aid", "sid", "secondary-sid",
    "pause", "secondary-sub-delay", "chapter", "playlist-pos", "playlist-playing-pos", "loop-file", "loop-playlist",
    "sub-visibility", "secondary-sub-visibility", "audio-delay", "sub-delay", "sub-speed",
    "sub-scale", "deband", "fullscreen", "ontop", "border", "title-bar",
    "audio-device", "audio-params/format", "audio-out-params/format", "video-aspect-override", "video-rotate",
    "track-list", "chapter-list", "playlist", "edition-list", "current-edition", "vid", "current-tracks/video", "duration",
    "path", "seekable", "eof-reached", "ab-loop-a", "ab-loop-b", "ab-loop-count", "remaining-ab-loops", "remaining-file-loops", "keep-open", "keep-open-pause", "media-title",
    "af", "interpolation", "video-sync", "tscale",
    "user-data/neon/resume", "user-data/neon/catalog", "user-data/neon/segments", "user-data/neon/moments",
    "user-data/neon/lookup", "user-data/neon/skipdb-lookup", "user-data/neon/anilist", "user-data/neon/anilist-title-hint",
}) do
    mp.observe_property(prop, "native", function()
        if prop=="user-data/neon/catalog" then resume_pending_search() end
        if prop=="path" or prop=="media-title" then sync_display_title() end
        if prop=="pause" and pause_timer and mp.get_property_bool("pause")~=pause_at_click then
            cancel_pause()
        end
        observe_stop_after(prop)
        observe_playback_option(prop)
        if prop=="aid" or prop=="sid" or prop=="secondary-sid" or prop=="track-list" then Pages.track_changed() end
        observe_track_timing(prop)
        if search_open and ((prop == search_slot and mp.get_property_number(prop, 0) ~= search_id)
            or (prop=="track-list" and subtitle_identity(search_slot) ~= search_identity)) then
            search_state, search_hits, search_selected = nil, {}, 1
            request_search(nil,true)
            render_widgets()
        end
        if menu_open and rebuild_panels(prop) then
            render_menus()
        end
    end)
end

Widgets.update_available = os.getenv("NEON_UPDATE_AVAILABLE") == "1" and os.getenv("NEON_PRIVATE") ~= "1"

mp.observe_property("osd-dimensions", "native", function()
    if not modal_fits() then
        if menu_open or search_open or Pages.input_active() then
            cancel_pointer()
            Pages.cancel_input()
            Pages.cancel_find()
            close_search()
            close_menu()
            enlarge_notice()
        end
        render_widgets()
        return
    end
    if enlarge_timer then enlarge_timer:kill(); enlarge_timer=nil end
    if menu_open then
        rebuild_panels()
        render_menus()
    end
    render_widgets()
end)

local function reset_file_ui(ending)
    local keep_idle_root=ending and idle_root_open and menu_open and #panels==1
        and panels[1].id=="root" and mp.get_property_bool("idle-active")
    mp.set_property_bool("user-data/neon/skip-notice-ui-ready",false)
    hub_selected,hub_focus_key,hub_hits=1,nil,{}
    cancel_pending_sub_timing()
    Pages.cancel_input()
    Pages.cancel_find()
    clear_esc_swallow()
    cancel_pointer()
    Pages.reset_queue()
    Pages.reset_output()
    end_compare()
    reset_skip_budget()
    pause_suppress_until, rclick_suppress_until = 0, 0
    Pages.reset_timing()
    skip_state, skip_rect, search_state = nil, nil, nil
    search_query, search_hits, search_selected = "", {}, 1
    close_search()
    if keep_idle_root then
        cancel_hover_switch()
        clear_hover()
        rebuild_panels()
        render_menus()
    else
        close_menu()
    end
    render_widgets()
end


local guarded = {"MBTN_LEFT","MBTN_LEFT_DBL","MBTN_RIGHT","MBTN_RIGHT_DBL","MBTN_MID",
    "WHEEL_UP","WHEEL_DOWN","WHEEL_LEFT","WHEEL_RIGHT","SPACE","LEFT","RIGHT","UP","DOWN",
    "PGUP","PGDWN","ENTER","MENU","Shift+F10","TAB","q","Q","f","m","s","a","v","j","J","[","]","BS","x","c","z","b","l","h","L","Ctrl+f","Ctrl+l","Ctrl+i",
    "Ctrl+LEFT","Ctrl+RIGHT","Alt+LEFT","Alt+RIGHT","Shift+LEFT","Shift+RIGHT","Ctrl+z"}

local function cancel_unlock()
    if unlock_timer then unlock_timer:kill() end
    unlock_timer = nil
end

local function release_lock()
    if not locked then return end
    locked = false
    render_widgets()
    cancel_unlock()
    for _, name in ipairs(lock_bindings) do mp.remove_key_binding(name) end
    lock_bindings = {}
    mp.remove_key_binding("neon-release-lock")
    R.notice("Unlocked", 0.85)
end

mp.observe_property("idle-active", "bool", function(_, idle)
    if idle then
        clear_display_title()
        release_lock()
    else
        sync_display_title()
    end
    if menu_open then rebuild_panels("idle"); render_menus() end
    render_widgets()
    if idle and not osc_hidden and not owns_idle_surface(true,osd_dims()) then
        -- ModernZ's idle branch can wipe the transport OSD without
        -- releasing its previous forced mouse section. Reapply the same
        -- visibility mode through its supported command, which resets
        -- controller input ownership without changing user preferences.
        local mode=mp.get_property_native("user-data/osc/visibility")
        if mode=="auto" or mode=="always" then
            for _,binding in ipairs(mp.get_property_native("input-bindings",{}) or {}) do
                if binding.section=="input" and type(binding.cmd)=="string"
                    and binding.cmd:match("^script%-binding modernz/") and (binding.priority or -1)>=0 then
                    mp.commandv("script-message-to","modernz","osc-visibility",mode,"no-osd")
                    break
                end
            end
        end
    end
end)

mp.register_script_message("neon-lock-controls", function()
    if locked then return release_lock() end
    if mp.get_property_bool("idle-active") then return end
    locked = true
    Pages.cancel_input()
    Pages.cancel_find()
    clear_esc_swallow()
    close_search()
    close_menu()
    end_compare()
    ui_generation = ui_generation + 1
    cancel_pointer()
    render_widgets()
    local function hint() R.notice("Locked   ·   Hold Esc", 1.4) end
    local bindings = mp.get_property_native("input-bindings") or {}
    local effective = {}
    for _, binding in ipairs(bindings) do
        if type(binding.key) == "string" and type(binding.priority) == "number" and binding.priority >= 0 then
            local previous = effective[binding.key]
            if not previous or binding.priority > previous.priority
                or (binding.priority == previous.priority and previous.is_weak and not binding.is_weak) then
                effective[binding.key] = binding
            end
        end
    end
    local seen = {}
    local function guard(key)
        if type(key) ~= "string" or key == "" or seen[key] then return end
        local upper = key:upper()
        if upper == "ESC" or upper == "CLOSE_WIN"
            or upper == "MOUSE_MOVE" or upper == "MOUSE_ENTER" or upper == "MOUSE_LEAVE" then return end
        seen[key] = true
        local name = "neon-guard-" .. (#lock_bindings + 1)
        local binding = effective[key]
        local action = binding and binding.cmd == "script-message neon-lock-controls" and release_lock or hint
        if pcall(mp.add_forced_key_binding, key, name, action) then
            lock_bindings[#lock_bindings + 1] = name
        end
    end
    for _, key in ipairs(guarded) do guard(key) end
    for _, binding in ipairs(bindings) do
        guard(binding.key)
    end
    mp.add_forced_key_binding("ESC", "neon-release-lock", function(e)
        if e.canceled or e.event == "up" then cancel_unlock()
        elseif e.event == "down" then
            cancel_unlock()
            unlock_timer = mp.add_timeout(0.75, function()
                release_lock()
                swallow_esc()
            end)
        end
    end, {complex=true})
    hint()
end)
mp.observe_property("focused", "bool", function(_, focused)
    if not focused then cancel_unlock() end
    if focused == false then
        cancel_pointer()
        cancel_hover_switch()
        end_compare()
    end
end)

local stream
local monitor, resume_monitoring
local delays = {2, 6, 15}
local function entry()
    local count = mp.get_property_number("playlist-count", 0)
    local index = count == 1 and 0 or mp.get_property_number("playlist-pos", -1)
    if index < 0 and stream and stream.ended and stream.held_index then
        index = stream.held_index
    end
    if index >= 0 and index < count then
        return mp.get_property_native("playlist/" .. index .. "/id"), index
    end
end

local function hold_queue(s, hold)
    if s.holding and mp.get_property("keep-open") ~= "always" then
        s.holding, s.override = false, true
    end
    if s.holding and not hold then
        mp.set_property("file-local-options/keep-open", "yes")
        s.holding = false
    elseif hold and not s.holding and not s.override and mp.get_property("keep-open") == "yes"
        and mp.get_property("loop-file", "no") == "no" then
        s.holding = mp.set_property("file-local-options/keep-open", "always")
    end
end

local function stop_status(s)
    s.listening = false
end

function open_failure.stop()
    open_failure.listening = false
    open_failure.opening = false
end

function open_failure.clear()
    open_failure.stop()
    if open_failure.timer then open_failure.timer:kill(); open_failure.timer=nil end
    if open_failure.late_timer then open_failure.late_timer:kill(); open_failure.late_timer=nil end
    open_failure.reason, open_failure.message = nil, nil
end

function open_failure.update()
    open_failure.message = T("Could not open file")
    if open_failure.reason then
        open_failure.message = open_failure.message .. " · " .. open_failure.reason
    end
    render_widgets()
end

function open_failure.show()
    open_failure.update()
    open_failure.listening = true
    open_failure.late_timer = mp.add_timeout(.5,function()
        open_failure.late_timer=nil
        open_failure.listening=false
    end)
    open_failure.expire(4.5)
end

function open_failure.expire(seconds)
    if open_failure.timer then open_failure.timer:kill() end
    open_failure.timer = mp.add_timeout(seconds,function()
        open_failure.timer,open_failure.message,open_failure.reason=nil,nil,nil
        render_widgets()
    end)
end

R.on_notice=function(text,seconds)
    if menu_open or search_open or locked or Pages.input_active() or open_failure.opening
        or not owns_idle_surface(mp.get_property_bool("idle-active"),osd_dims()) then return false end
    open_failure.clear()
    open_failure.message=text
    open_failure.expire(seconds)
    render_widgets()
    return true
end

mp.register_event("log-message", function(e)
    local s = stream
    if not open_failure.listening and (not s or not s.listening) then return end
    local text = e.text or ""
    local code
    if e.prefix == "ffmpeg" then
        code = tonumber(text:match("^https?: HTTP error (%d%d%d)%s"))
    elseif e.prefix == "curl" then
        code = tonumber(text:match("^HTTP error (%d%d%d)%s?"))
    else
        return
    end
    local reason
    if code == 401 or code == 403 then reason = T("Access denied")
    elseif code == 404 or code == 410 then reason = T("File unavailable")
    elseif code == 429 then reason = T("Rate limited") end
    if reason then
        if open_failure.listening then
            open_failure.reason = reason
            if open_failure.message then open_failure.update() end
        elseif s and s.listening then
            s.failure = {message=reason,hint=code==429 and T("Try again later") or T("Open a fresh link")}
        end
    end
end)
if mp.enable_messages then mp.enable_messages("warn") end

mp.observe_property("user-data/neon/disk", "native", function(_,raw)
    if not stream or not raw or raw == "" then return end
    local disk = parse_json_prop(raw)
    if type(disk) ~= "table" or not disk.failed then return end
    local messages = {denied=T("Access denied"), gone=T("File unavailable"),
        limited=T("Rate limited"), identity=T("File unavailable")}
    if messages[disk.reason] then
        stream.failure = {message=messages[disk.reason],hint=disk.reason=="limited" and T("Try again later") or T("Open a fresh link")}
    end
end)

local function set_recovery(value)
    if Pages.recovery==value then return end
    Pages.recovery=value
    if menu_open then
        local top=panels[#panels]
        local selected=top and top.items[top.selected]
        -- A disappearing retry/cancel action must not arm a different action
        -- under the user's current cursor or Enter key.
        if not value and top and top.id=="tools" and selected and selected.recovery_action then
            close_menu()
        else
            rebuild_panels("recovery")
            render_menus()
        end
    end
end

local function clear_stream()
    if not stream then return end
    local s = stream
    stop_status(s)
    if s.holding and entry() == s.id then hold_queue(s, false) end
    stream = nil
    set_recovery(nil)
    mp.set_property_bool("user-data/neon/retrying", false)
    mp.set_property("user-data/neon/retry-position","")
    if s.timer then s.timer:kill() end
    if s.watch then s.watch:kill() end
    if s.idle and mp.get_property("idle") == "yes" then mp.set_property("idle", s.idle) end
end

local function capture_recovery_intent(s)
    local paused=mp.get_property_bool("pause")
    if paused~=nil and paused~=s.wait_pause then
        s.paused,s.wait_pause=paused,paused
    end
    local speed=mp.get_property_number("speed")
    if speed and speed==speed and speed>0 and speed<math.huge then s.speed=speed end
end

local function interrupted(s,manual)
    if s.timer or s.loading or not s.pos or s.pos + 12 >= s.duration then return end
    if s.watch then s.watch:kill() s.watch = nil end
    if not s.recovering then
        s.recovering=true
        s.wait_pause=mp.get_property_bool("pause")
    end
    s.pending_attempt=false
    set_recovery({
        retry=function()
            if stream==s then mp.commandv("script-message","neon-retry") end
        end,
        cancel=function()
            if stream~=s or s.loading then return end
            clear_stream()
            R.notice("Reconnect cancelled",1.4)
        end,
    })
    if s.failure and not manual then
        s.attempt = #delays + 1
        R.notice(s.failure.message .. " · " .. s.failure.hint, 4.5)
        return
    end
    s.failure = nil
    s.attempt = s.attempt + 1
    local delay = manual and 0 or delays[s.attempt]
    if not delay then
        R.notice(T("Stream interrupted   ·   Ctrl+Shift+R to retry"), 4.5)
        return
    end
    s.pending_attempt=true
    R.notice(manual and "Reconnecting" or "Reconnecting  " .. s.attempt .. "/" .. #delays, 1.6)
    local wait_started
    local function sample_link()
        mp.set_property("user-data/neon/link","unknown")
        mp.commandv("script-message", "neon-check-link")
    end
    if not manual and s.had_route then sample_link() end
    local function reconnect()
        s.timer = nil
        if stream ~= s then return end
        local id, index = entry()
        if id ~= s.id then return clear_stream() end
        if not s.ended and (not mp.get_property_bool("eof-reached")
            or (not manual and mp.get_property_bool("seeking"))) then
            return resume_monitoring(s)
        end
        if s.failure and not manual then return interrupted(s) end
        if not manual and s.had_route then
            local link = mp.get_property_native("user-data/neon/link") or "unknown"
            if link == "down" then
                if not wait_started then
                    wait_started = mp.get_time()
                    R.notice(T("Waiting for network"), 1.8)
                elseif mp.get_time() - wait_started >= 600 then
                    s.attempt = #delays + 1
                    s.pending_attempt=false
                    R.notice(T("Stream interrupted   ·   Ctrl+Shift+R to retry"), 4.5)
                    return
                end
                sample_link()
                s.timer = mp.add_timeout(3, reconnect)
                return
            end
        end
        capture_recovery_intent(s)
        s.pending_attempt=false
        s.recovering,s.wait_pause=false,nil
        s.loading = true
        set_recovery(nil)
        s.listening = {}
        mp.set_property_bool("user-data/neon/retrying", true)
        if type(s.pos)=="number" then mp.set_property_number("user-data/neon/retry-position",s.pos)
        else mp.set_property("user-data/neon/retry-position","") end
        mp.set_property_bool("pause",true)
        if not mp.commandv("playlist-play-index", tostring(index)) then
            s.loading=false
            mp.set_property_bool("user-data/neon/retrying",false)
            mp.set_property("user-data/neon/retry-position","")
            stop_status(s)
            if entry()==s.id then interrupted(s) else clear_stream() end
        end
    end
    s.timer = mp.add_timeout(delay, reconnect)
end

local function track_signature(track)
    if not track then return nil end
    local title, lang, codec = track.title or "", track.lang or "", track.codec or ""
    if #title>1024 or #lang>64 or #codec>64 then return nil end
    local path=track.external and track["external-filename"] or nil
    if track.external and (type(path)~="string" or path=="" or #path>16384 or path:find("://",1,true)) then return nil end
    if path and not path:match("^[/\\]") and not path:match("^%a:[/\\]") then
        local cwd=mp.get_property("working-directory")
        if not cwd or not utils.join_path then return nil end
        path=utils.join_path(cwd,path)
    end
    return {id=track.id, title=title, lang=lang, codec=codec, path=path}
end

local function capture_audio(s)
    local tracks=mp.get_property_native("track-list")
    if type(tracks)~="table" or #tracks==0 then return end
    local aid=mp.get_property("aid")
    if aid=="no" then
        s.aid,s.audio=aid,nil
    elseif tonumber(aid) then
        s.aid,s.audio=aid,nil
        for _,t in ipairs(tracks) do
            if t.type=="audio" and t.id==tonumber(aid) and not t.external then
                s.audio=track_signature(t)
                break
            end
        end
    else
        s.aid,s.audio=nil,nil
    end
    s.audio_delay=mp.get_property_number("audio-delay")
    s.sub_timing={}
    s.sub_speed=mp.get_property_number("sub-speed")
    for _,slot in ipairs({"sid","secondary-sid"}) do
        local raw=mp.get_property(slot)
        local sid=tonumber(raw)
        local prop=slot=="sid" and "sub-delay" or "secondary-sub-delay"
        if raw=="no" then
            s.sub_timing[slot]={off=true,prop=prop,delay=mp.get_property_number(prop)}
        elseif sid and sid>0 then
            for _,track in ipairs(tracks) do
                if track.type=="sub" and track.id==sid then
                    local key=track_signature(track)
                    if key then
                        s.sub_timing[slot]={key=key,prop=prop,delay=mp.get_property_number(prop)}
                    end
                    break
                end
            end
        end
    end
end

observe_track_timing=function(prop)
    local s=stream
    if not s or s.loading or s.ended or s.unloading or entry()~=s.id or mp.get_property("path")~=s.path
        or not mp.get_property_number("time-pos") or mp.get_property_bool("idle-active") then return end
    if prop=="aid" or prop=="sid" or prop=="secondary-sid" or prop=="track-list" or prop=="audio-delay"
        or prop=="sub-delay" or prop=="secondary-sub-delay" or prop=="sub-speed" then
        capture_audio(s)
        s.generation=telemetry and telemetry.generation
    end
end

local function restore_audio(s)
    if s.size<=0 then return end
    if s.aid=="no" then
        if mp.get_property("aid")~="no" and (not mp.set_property("file-local-options/aid","no")
            or mp.get_property("aid")~="no") then R.notice(T("Audio selection not applied"),1.8) end
    elseif s.audio then
        for _,t in ipairs(mp.get_property_native("track-list") or {}) do
            if t.type=="audio" and t.id==s.audio.id then
                local key=track_signature(t)
                if key and key.lang==s.audio.lang and key.title==s.audio.title and key.codec==s.audio.codec then
                    if mp.get_property_number("aid")~=key.id and (not mp.set_property_number("file-local-options/aid",key.id)
                        or mp.get_property_number("aid")~=key.id) then
                        R.notice(T("Audio selection not applied"),1.8); return
                    end
                    if s.audio_delay and not Pages.adjust_audio_delay(s.audio_delay,true) then R.notice(T("Timing not applied"),1.8) end
                    return
                end
            end
        end
        R.notice(T("Audio selection not applied"),1.8)
    end
end

local pending_timing
local timing_timer

cancel_pending_sub_timing = function()
    pending_timing = nil
    if timing_timer then timing_timer:kill(); timing_timer=nil end
end

restore_pending_sub_timing = function()
    local pending=pending_timing
    if not pending then return end
    local saved=pending.saved
    if entry()~=saved.id or mp.get_property("path")~=saved.path
        or mp.get_property_number("file-size",0)~=saved.size
        or math.abs(mp.get_property_number("duration",0)-saved.duration)>=1 then
        cancel_pending_sub_timing(); return
    end
    if saved.generation and (not telemetry or not telemetry.generation or telemetry.generation<=saved.generation) then return end
    if saved.aid and saved.aid~=mp.get_property("aid") then return end
    for slot,item in pairs(pending.items) do
        local current=mp.get_property_number(item.prop)
        local matched=false
        if current~=item.before then
            pending.block_speed=true
            pending.items[slot]=nil
        elseif item.off then
            matched=mp.get_property_number(slot,0)==0
        elseif item.key then
            local id=mp.get_property_number(slot)
            for _,track in ipairs(mp.get_property_native("track-list") or {}) do
                if track.type=="sub" and track.id==id then
                    local key=track_signature(track)
                    if key and key.codec==item.key.codec then
                        if item.key.path then
                            local verified=telemetry and telemetry.verified_sub_timing
                            local index=slot=="sid" and 1 or 2
                            matched=key.path==item.key.path and type(verified)=="table" and verified[index]==id
                        else
                            matched=not key.path and key.id==item.key.id and key.lang==item.key.lang and key.title==item.key.title
                        end
                    end
                    break
                end
            end
        end
        if matched then
            if not apply_restored_timing(slot,item,current) then
                pending.block_speed=true
                R.notice(T("Timing not applied"),1.8)
            end
            pending.items[slot]=nil
        end
    end
    if not next(pending.items) then
        if not pending.block_speed and type(saved.sub_speed)=="number"
            and mp.get_property_number("sub-speed")==pending.before_speed and saved.sub_speed~=pending.before_speed
            and not Pages.restore_sub_speed(saved.sub_speed) then
            R.notice(T("Timing not applied"),1.8)
        end
        cancel_pending_sub_timing()
    end
end

local function queue_sub_timing(saved)
    cancel_pending_sub_timing()
    if saved.size<=0 or not saved.path or not saved.sub_timing then return end
    local items={}
    for slot,item in pairs(saved.sub_timing) do
        if type(item.delay)=="number" and item.delay==item.delay and math.abs(item.delay)<=3600 then
            items[slot]={key=item.key,off=item.off,prop=item.prop,delay=item.delay,before=mp.get_property_number(item.prop)}
        end
    end
    if not next(items) then return end
    pending_timing={saved=saved,items=items,before_speed=mp.get_property_number("sub-speed"),
        block_speed=not items.sid or not items["secondary-sid"]}
    timing_timer=mp.add_timeout(2,function()
        local pending=pending_timing
        if pending then
            local missing=type(saved.sub_speed)=="number" and saved.sub_speed~=pending.before_speed
            for _,item in pairs(pending.items) do missing=missing or item.delay~=item.before end
            if missing then R.notice(T("Timing not applied"),1.8) end
        end
        cancel_pending_sub_timing()
    end)
    restore_pending_sub_timing()
end

local playback_options={"ab-loop-a","ab-loop-b","ab-loop-count","loop-file","keep-open","keep-open-pause"}

local function effective_repeat(key)
    local configured=mp.get_property(key)
    if configured=="inf" or configured=="no" or configured=="0" then return configured end
    local count=tonumber(configured)
    local remaining=mp.get_property_number(key=="ab-loop-count" and "remaining-ab-loops" or "remaining-file-loops")
    if not count or count<1 or count%1~=0 or not remaining or remaining<0 or remaining>count or remaining%1~=0 then return end
    return key=="loop-file" and remaining==0 and "no" or tostring(remaining)
end

local function capture_playback(s)
    local request=Pages.stop_after
    if request and request.id~=s.id then request=nil end
    local stopped=request~=nil
    local values={}
    for _,key in ipairs(playback_options) do
        local value=mp.get_property(key)
        if request and request.applied[key] then
            if value==request.applied[key] then value=request.original[key]
            else stopped=false end
        elseif key=="ab-loop-count" or key=="loop-file" then
            value=effective_repeat(key)
        elseif key=="keep-open" and stream==s and s.holding and value=="always" then
            value="yes"
        end
        if not value or value=="" then
            s.playback=nil
            s.stop=stopped
            return
        end
        values[key]=value
    end
    s.playback=values
    s.stop=stopped
end

observe_playback_option=function(prop)
    local s=stream
    if not s or s.loading or s.ended or s.unloading or s.timer or entry()~=s.id then return end
    if prop=="ab-loop-a" or prop=="ab-loop-b" or prop=="ab-loop-count" or prop=="remaining-ab-loops"
        or prop=="loop-file" or prop=="remaining-file-loops" or prop=="keep-open" or prop=="keep-open-pause" then
        capture_playback(s)
    end
end

local function restore_playback(s)
    local values=s.playback
    if not values then
        R.notice(T("Playback options not fully restored"),1.8)
        return false
    end
    local current={}
    for _,key in ipairs(playback_options) do
        local value=mp.get_property(key)
        if not value or value=="" then
            R.notice(T("Playback options not fully restored"),1.8)
            return false
        end
        current[key]=value
    end
    local changed={}
    for _,key in ipairs(playback_options) do
        if current[key]~=values[key] then
            local written=mp.set_property("file-local-options/"..key,values[key])
            if mp.get_property(key)==values[key] then changed[#changed+1]=key end
            if not written or mp.get_property(key)~=values[key] then
                for j=#changed,1,-1 do
                    local k=changed[j]
                    if mp.get_property(k)==values[k] then mp.set_property("file-local-options/"..k,current[k]) end
                end
                R.notice(T("Playback options not fully restored"),1.8)
                return false
            end
        end
    end
    return true
end

local reload
Pages.on_sleep_expire=function()
    if reload then reload.paused=true end
    if stream then stream.paused=true end
end

local function stop_after(enable)
    local id = entry()
    local current = Pages.stop_after
    if stream and stream.id==id then stream.stop=false end
    local restored=true
    if current then
        Pages.stop_after = nil
        if current.id == id then
            for k, v in pairs(current.original) do
                if current.applied[k] and mp.get_property(k) == current.applied[k] then
                    if not mp.set_property("file-local-options/" .. k, v) or mp.get_property(k)~=v then
                        restored=false
                    end
                end
            end
        end
    end
    if not restored then
        R.notice(T("Playback options not fully restored"),1.8)
        return false
    end
    if not enable then
        if stream and stream.id==id and not stream.loading and not stream.ended then capture_playback(stream) end
        return true
    end
    if not id or mp.get_property_bool("eof-reached") then return false end
    if stream then hold_queue(stream, false) end
    local request = {id=id, original={}, applied={}, committing=true}
    local changes={{"keep-open","always"},{"keep-open-pause","yes"},{"loop-file","no"},{"ab-loop-count","0"}}
    for _, change in ipairs(changes) do
        local k=change[1]
        local actual
        if k=="ab-loop-count" or k=="loop-file" then actual=effective_repeat(k)
        else actual=mp.get_property(k) end
        if actual==nil or actual=="" then
            R.notice(T("Stop after unavailable"),1.8)
            return false
        end
        request.original[k]=actual
    end
    Pages.stop_after=request
    for _,change in ipairs(changes) do
        local k,v=change[1],change[2]
        local written=mp.set_property("file-local-options/"..k,v)
        if mp.get_property(k)==v then request.applied[k]=v end
        if not written or not request.applied[k] then
            if stop_after(false) then R.notice(T("Stop after unavailable"),1.8) end
            return false
        end
    end
    request.committing=false
    if stream and stream.id==id then
        stream.stop=true
        if not stream.loading and not stream.ended then capture_playback(stream) end
    end
    return true
end

observe_stop_after = function(option)
    local request=Pages.stop_after
    if not request or request.committing or request.id~=entry() then return end
    if request.applied[option] and mp.get_property(option)~=request.applied[option] then
        if stop_after(false) then R.notice(T("Stop after cancelled · Playback options changed"),1.8) end
    end
end

mp.register_script_message("neon-stop-after", function()
    if locked then return end
    stop_after(not Pages.stop_after)
    if menu_open then rebuild_panels("stop-after"); render_menus() end
end)

mp.observe_property("eof-reached", "bool", function(_, eof)
    if eof==false and Pages.held and Pages.held.id == entry() then
        Pages.stop_after, Pages.held = Pages.held, nil
        for option, value in pairs(Pages.stop_after.applied) do
            if mp.get_property(option)~=value then
                if stop_after(false) then R.notice(T("Stop after cancelled · Playback options changed"),1.8) end
                break
            end
        end
        if menu_open then rebuild_panels("stop-after");render_menus() end
    end
    local request = Pages.stop_after
    if not request or not eof or request.id ~= entry() then return end
    local pos = mp.get_property_number("time-pos", 0)
    if stream and pos + 12 < stream.duration then return end
    mp.set_property_bool("pause", true)
    Pages.stop_after = nil
    Pages.held = request
end)

mp.register_script_message("neon-reload-current", function()
    if locked then return end
    local id, index = entry()
    if not id or reload or (stream and (stream.loading or stream.timer)) then return end
    local s = {id=id, pos=mp.get_property_number("time-pos"), path=mp.get_property("path"),
        size=mp.get_property_number("file-size",0), duration=mp.get_property_number("duration"),
        speed=mp.get_property_number("speed",1), paused=mp.get_property_bool("pause"),
        edition=mp.get_property_number("edition"), stop=Pages.stop_after ~= nil}
    if not s.path or not s.pos or not s.duration or s.pos >= s.duration
        or not mp.get_property_bool("seekable") then
        R.notice(T("Resume unavailable"), 1.5)
        return
    end
    s.generation=telemetry and telemetry.generation
    capture_audio(s)
    capture_playback(s)
    mp.set_property_bool("pause",true)
    if not mp.get_property_bool("pause") then R.notice(T("Resume unavailable"),1.5);return end
    reload = s
    if not mp.set_property("user-data/neon/reload-entry",tostring(id))
        or not mp.set_property_number("user-data/neon/reload-position",s.pos) then
        reload=nil
        mp.set_property("user-data/neon/reload-entry","")
        mp.set_property("user-data/neon/reload-position","")
        mp.set_property_bool("pause",s.paused)
        R.notice(T("Resume unavailable"),1.5)
        return
    end
    if not mp.commandv("playlist-play-index", tostring(index), "yes") then
        reload = nil
        mp.set_property("user-data/neon/reload-entry","")
        mp.set_property("user-data/neon/reload-position","")
        mp.set_property_bool("pause",s.paused)
        R.notice(T("Resume unavailable"), 1.5)
    end
end)

local function finish_reload(id, duration, size)
    local s = reload
    reload = nil
    if not s or not s.started or s.id ~= id then return end
    if s.path ~= mp.get_property("path") or s.edition ~= mp.get_property_number("edition")
        or math.abs(duration-s.duration) >= 1 or (s.size > 0 and s.size ~= size)
        or not mp.get_property_bool("seekable") then
        mp.set_property_bool("pause", true)
        R.notice(T("Resume unavailable"), 2)
        return
    end
    restore_audio(s)
    queue_sub_timing(s)
    mp.set_property_number("speed", s.speed)
    restore_playback(s)
    if s.stop then stop_after(true) end
    if mp.commandv("seek", tostring(s.pos), "absolute+exact") then
        mp.set_property_bool("pause", s.paused)
    else
        mp.set_property_bool("pause", true)
        R.notice(T("Resume unavailable"), 2)
    end
end

local function checkpoint(s)
    if s.loading or s.recovering or s.ended or s.unloading or mp.get_property_bool("seeking") then return end
    local pos = mp.get_property_number("time-pos")
    if not pos or pos~=pos or pos<0 or pos>s.duration then return end
    if s.resume and pos<s.resume-3 and not s.restarted then return end
    if s.resume and pos>s.resume+20 then s.attempt,s.resume=0,nil end
    if not s.had_route then s.had_route = mp.get_property_native("user-data/neon/link") == "up" end
    s.pos=pos
    s.paused=mp.get_property_bool("pause")
    s.speed=mp.get_property_number("speed",1)
    s.generation=telemetry and telemetry.generation
    capture_audio(s)
    capture_playback(s)
end

local function protect_queue(s)
    if Pages.stop_after or Pages.held then return end
    local id, index = entry()
    if id ~= s.id then return end
    local queued = index + 1 < mp.get_property_number("playlist-count", 0)
    hold_queue(s, queued and (s.pos or 0) + 12 < s.duration)
end

monitor=function(s)
    protect_queue(s)
    s.watch=mp.add_periodic_timer(0.5,function()
        if entry()~=s.id then return clear_stream() end
        if mp.get_property_bool("seeking") then return end
        if mp.get_property_bool("eof-reached") then
            if Pages.held then return end
            if s.holding and mp.get_property_number("time-pos", 0) + 0.5 >= s.duration then
                local _, index = entry()
                hold_queue(s, false)
                if index and index + 1 < mp.get_property_number("playlist-count", 0) then
                    mp.set_property_bool("pause", s.paused or false)
                    mp.commandv("playlist-next", "weak")
                end
                return
            end
            return interrupted(s)
        end
        checkpoint(s)
        protect_queue(s)
    end)
end

resume_monitoring=function(s)
    if stream~=s or not s.recovering or s.loading or s.ended or entry()~=s.id then return end
    if s.timer then s.timer:kill();s.timer=nil end
    if s.pending_attempt then s.attempt=math.max(0,s.attempt-1) end
    s.pending_attempt=false
    s.recovering,s.wait_pause=false,nil
    s.resume,s.restarted=nil,false
    set_recovery(nil)
    checkpoint(s)
    if s.attempt>0 then s.resume,s.restarted=s.pos,true end
    monitor(s)
end

mp.observe_property("eof-reached","bool",function(_,eof)
    if eof==false and stream and mp.get_property_bool("eof-reached")==false then
        resume_monitoring(stream)
    end
end)

mp.observe_property("pause","bool",function(_,paused)
    local s=stream
    if not s or s.loading or paused==nil then return end
    if s.recovering then
        capture_recovery_intent(s)
    elseif not s.ended and not mp.get_property_bool("eof-reached") then
        s.paused=paused
    end
end)

mp.register_script_message("neon-retry",function()
    if locked then return end
    local s=stream
    if not s or s.loading or entry()~=s.id then return end
    if s.timer or s.attempt>#delays then
        if s.timer then s.timer:kill() s.timer=nil end
        s.attempt=#delays-1
        interrupted(s,true)
    end
end)

mp.register_event("end-file", function(e)
    clear_display_title()
    local failed_open = open_failure.opening and e and e.reason == "error"
    open_failure.stop()
    reset_file_ui(true)
    if reload and reload.started then
        reload = nil
        mp.set_property("user-data/neon/reload-entry","")
        mp.set_property("user-data/neon/reload-position","")
    end
    Pages.stop_after, Pages.held = nil, nil
    local s = stream
    if s and e and s.loading and not s.started and e.reason == "stop" then return end
    if s and e and (e.reason == "error" or e.reason == "eof")
        and s.pos and s.pos + 12 < s.duration and entry() == s.id then
        if s.listening then
            local listener = s.listening
            mp.add_timeout(0.5, function()
                if stream == s and s.listening == listener then stop_status(s) end
            end)
        end
        s.loading, s.ended = false, true
        interrupted(s)
    else
        clear_stream()
        if failed_open then open_failure.show() end
    end
end)
if mp.add_hook then
    mp.add_hook("on_preloaded",50,function()
        if mp.get_property_native("user-data/neon/low-memory-decode")~="yes"
            or mp.get_property_number("vd-lavc-threads")~=0
            or mp.get_property_bool("option-info/vd-lavc-threads/set-from-commandline")
            or mp.get_property_bool("option-info/vd-lavc-threads/set-locally") then return end
        local candidate
        for _,t in ipairs(mp.get_property_native("track-list",{})) do
            if t.type=="video" and not t.albumart and not t.image then
                if candidate then return end
                candidate=t
            end
        end
        local t=candidate
        if not t or t.codec~="hevc" then return end
        local w,h=t["demux-w"] or 0,t["demux-h"] or 0
        if w<3840 or w>4096 or h<1600 or h>2304 then return end
        local rate=(t["demux-fps"] or 0)*mp.get_property_number("speed",1)
        if rate>=20 and rate<=30.1 then
            mp.set_property_number("file-local-options/vd-lavc-threads",5)
        end
    end)
    mp.add_hook("on_unload", 50, function()
        if stream then stream.unloading=true end
        Pages.release_owned_timing()
    end)
    mp.add_hook("on_after_end_file", 50, function()
        local s = stream
        if not s or not s.ended or s.loading or mp.get_property_number("playlist-count", 0) < 2 then return end
        local id, index = entry()
        if id ~= s.id then return end
        s.held_index = index
        mp.commandv("stop", "keep-playlist")
    end)
end
mp.register_event("start-file", function(e)
    clear_display_title()
    open_failure.clear()
    reset_file_ui()
    if reload then
        if e and e.playlist_entry_id == reload.id then reload.started = true
        else
            reload = nil
            mp.set_property("user-data/neon/reload-entry","")
            mp.set_property("user-data/neon/reload-position","")
        end
    end
    if stream and stream.loading and e and e.playlist_entry_id == stream.id then
        stream.started = true
        stream.held_index = nil
    else
        clear_stream()
        open_failure.opening = true
        open_failure.listening = true
    end
end)
mp.register_event("file-loaded", function()
    display_path = mp.get_property("path", "")
    mp.set_property_bool("user-data/neon/skip-notice-ui-ready",true)
    sync_display_title()
    open_failure.clear()
    if search_open then
        local live=search_live_state()
        if search_context and search_context.versioned and search_same_media(search_context)
            and (search_context.pending or search_generation_current(search_context,live)) then
            resume_pending_search()
        else
            close_search()
        end
    end
    close_menu()
    local id = entry()
    local duration = mp.get_property_number("duration", 0)
    local size = mp.get_property_number("file-size", 0)
    finish_reload(id, duration, size)
    local path = mp.get_property("path", ""):lower():match("^[^?#]*")
    if not id or duration <= 12 or duration == math.huge or not mp.get_property_bool("seekable")
        or not path:match("^https?://") or not (path:match("%.mkv$") or path:match("%.mp4$"))
        or mp.get_property("end", "none") ~= "none" then return clear_stream() end
    if stream and stream.loading and stream.id == id then
        local identity = mp.get_property_native("user-data/neon/disk-identity") or ""
        if identity == "changed" or identity == "unverified"
            or math.abs(stream.duration - duration) >= 1 or (stream.size > 0 and size ~= stream.size) then
            clear_stream()
            mp.set_property_bool("pause", true)
            R.notice(identity=="unverified" and T("Resume unavailable") or "Stream changed   ·   Resume cancelled", 2.8)
            return
        end
        local s = stream
        stop_status(s)
        s.failure = nil
        s.holding = false
        s.loading, s.started, s.ended, s.unloading = false, false, false, false
        s.resume, s.restarted = s.pos, false
        restore_audio(s)
        queue_sub_timing(s)
        restore_playback(s)
        if s.stop then stop_after(true) end
        mp.set_property_number("speed", s.speed)
        if mp.commandv("seek", tostring(s.pos), "absolute+exact") then
            mp.set_property_bool("pause", s.paused)
        else
            mp.set_property_bool("pause", true)
            R.notice(T("Resume unavailable"),2)
        end
    else
        clear_stream()
        stream = {id=id, path=mp.get_property("path"), duration=duration, size=size, attempt=0}
        local idle = mp.get_property("idle", "no")
        if idle ~= "yes" then
            stream.idle = idle
            mp.set_property("idle", "yes")
        end
    end
    monitor(stream)
end)
mp.register_event("playback-restart", function()
    if stream and stream.resume and not stream.loading then
        local pos = mp.get_property_number("time-pos")
        if pos and math.abs(pos - stream.resume) < 3 then stream.restarted = true end
    end
    if stream and stream.watch and not mp.get_property_bool("eof-reached") then checkpoint(stream) end
end)
mp.register_event("shutdown", function()
    sync_cursor_owner(false)
    mp.set_property_bool("user-data/neon/skip-notice-ui-ready",false)
    clear_stream()
end)
