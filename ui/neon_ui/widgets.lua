local mp = require "mp"
local R = require "renderer"
local T = require "neon_i18n"

local M = {}

local function resolve_accent(state)
    if state and state.accent_color and state.accent_color ~= "" then
        return state.accent_color
    end
    return R.TOKENS.accent
end

local function hud_filters(state)
    local groups, compact = {}, {}
    if type(state.picture)=="table" then
        local names={observed={},configured={},unconfirmed={}}
        for _,role in ipairs({"luma","chroma","downscale"}) do
            local item=state.picture[role]
            if type(item)=="table" and item.status~="inactive" then
                local name=type(item.asset)=="string" and item.asset:match("^([%w_%-]+)%.glsl$")
                local group=names[item.status] or names.unconfirmed
                group[#group+1]=name and #name<=80 and name or T("Filters")
            end
        end
        local labels={observed=T("Timed pass"),configured=T("Configured"),unconfirmed=T("Unconfirmed")}
        for _,kind in ipairs({"observed","configured","unconfirmed"}) do
            if #names[kind]>0 then
                groups[#groups+1]=labels[kind].." "..table.concat(names[kind]," + ")
                compact[#compact+1]=labels[kind].." "..#names[kind]
            end
        end
    elseif type(state.shaders)=="table" then
        local names={}
        for _,name in ipairs(state.shaders) do
            local asset=type(name)=="string" and name:match("^([%w_%-]+)%.glsl$")
            if asset and #asset<=80 then names[#names+1]=asset end
        end
        if #names>0 then
            groups[1]=T("Requested filters").." "..table.concat(names," + ")
            compact[1]=T("Requested filters").." "..#names
        elseif #state.shaders==0 then
            groups[1]=T("Requested filters").." "..T("None")
            compact[1]=groups[1]
        end
    end
    local empty=type(state.picture)=="table" and T("No Neon filters") or T("Unconfirmed")
    return #groups>0 and table.concat(groups," · ") or empty,
        #compact>0 and table.concat(compact," · ") or empty
end

function M.render_hud(state, osd_w, osd_h)
    if not state or not (state.ab_bypass or state.hud_visible) or not R.modal_fits(osd_w,osd_h) then return "" end
    local media=type(state.picture)=="table" and state.picture.media
    if media and media~="moving" and media~="still" and media~="artwork" then return "" end
    local moving=not media or media=="moving"
    local scale=R.scale_for(osd_h)
    local font=R.scaled(13,scale)
    local x,y,pad=R.scaled(18,scale),R.scaled(18,scale),R.scaled(10,scale)
    local h=R.scaled(28,scale)
    local available=osd_w-2*x-2*pad
    if available<font or y+h>osd_h then return "" end
    local text
    if state.ab_bypass then
        text=T("Shaders bypassed")
    else
        local filter_text,compact=hud_filters(state)
        local bpp=type(state.effective_bpp)=="number" and state.effective_bpp>0
            and state.effective_bpp<math.huge and string.format("BPP %.2f",state.effective_bpp) or nil
        local drops=type(state.drops)=="number" and state.drops>=0 and state.drops<math.huge
            and tostring(math.floor(state.drops)) or "–"
        local power=state.power=="AC" and "AC" or state.power=="BAT" and T("Battery") or T("Power unknown")
        local decoder=type(state.hwdec)=="string" and state.hwdec or "–"
        local resolution=type(state.resolution)=="string" and state.resolution or "–"
        local leading=decoder.." · "..resolution
        local trailing=moving and T("Output drops").." "..drops.." · "..power or power
        local function compose(filters, include_bpp)
            return leading.." · "..filters..(include_bpp and bpp and " · "..bpp or "").." · "..trailing
        end
        text=compose(filter_text,moving)
        if R.estimate_width(text,font,R.FONT_MONO)>available then text=compose(filter_text,false) end
        if R.estimate_width(text,font,R.FONT_MONO)>available then text=compose(compact,false) end
    end
    text=R.fit_text(text,font,available,false,R.FONT_MONO)
    if text=="" then return "" end
    local accent=resolve_accent(state)
    local w=R.estimate_width(text,font,R.FONT_MONO)+2*pad
    return table.concat({
        R.draw_round_rect(x,y,w,h,4,R.TOKENS.panel,"22",state.ab_bypass and accent or R.TOKENS.border,1),
        R.draw_text(x+pad,y+R.scaled(7,scale),text,{
            font=R.FONT_MONO,size=font,color=state.ab_bypass and accent or R.TOKENS.text,
            bold=state.ab_bypass or false,
            clip={x+pad,y,x+w-pad,y+h},
        }),
    },"\n")
end

function M.render_skip_pill(skip, osd_w, osd_h, telemetry, shortcut)
    if not skip or not skip.active or not R.modal_fits(osd_w, osd_h) then
        return "", nil
    end
    local scale = R.scale_for(osd_h)
    local font_label,font_key=R.scaled(15,scale),R.scaled(11,scale)
    local margin,padding=R.scaled(40,scale),R.scaled(44,scale)
    local room=math.max(0,osd_w-margin-12)
    local chip_w=type(shortcut)=="string" and shortcut~="" and
        math.max(R.scaled(46,scale),R.estimate_width(shortcut,font_key,R.FONT_MONO)+R.scaled(18,scale)) or 0
    if chip_w+padding+R.scaled(60,scale)>room then chip_w=0 end
    local label = R.fit_text(T(tostring(skip.label or "Skip")),font_label,math.max(0,room-padding-chip_w))
    local w = R.estimate_width(label,font_label) + chip_w + padding
    local h = R.scaled(48, scale)
    local x = math.max(12, osd_w - w - margin)
    local y = math.max(12, osd_h - h - R.scaled(104, scale))

    local lines = {
        R.draw_round_rect(x, y + 4, w, h, 8, R.TOKENS.shadow, "66", R.TOKENS.shadow, 0),
        R.draw_round_rect(x, y, w, h, 8, R.TOKENS.panel, "10", R.TOKENS.border, 1),
        R.draw_text(x + R.scaled(18, scale), y + math.floor((h - font_label) / 2), label, {
            font = R.FONT_UI,
            size = font_label,
            color = R.TOKENS.text,
            bold = true,
        }),
    }
    if chip_w>0 then
        local chip_x=x+w-chip_w-R.scaled(14,scale)
        lines[#lines+1]=R.draw_round_rect(chip_x,y+R.scaled(11,scale),
            chip_w,h-R.scaled(22,scale),5,R.TOKENS.panel,"00",R.TOKENS.border,1)
        lines[#lines+1]=R.draw_text(chip_x+chip_w/2,y+math.floor((h-font_key)/2),shortcut,{
            font=R.FONT_MONO,size=font_key,color=R.TOKENS.muted,align=8,
        })
    end
    return table.concat(lines, "\n"), { x = x, y = y, w = w, h = h }
end

local function format_remaining(entry)
    if type(entry) ~= "table" or type(entry.duration) ~= "number"
        or type(entry.time_pos) ~= "number"
        or entry.duration ~= entry.duration or entry.time_pos ~= entry.time_pos
        or entry.duration <= 0 or entry.duration == math.huge
        or entry.time_pos < 0 or entry.time_pos == math.huge then
        return nil
    end
    local left = entry.duration - entry.time_pos
    if left <= 0 or entry.time_pos <= 0 then
        return nil
    end
    if left < 60 then
        return T("under 1m left")
    end
    local mins = math.floor(left / 60 + 0.5)
    if mins >= 60 then
        return string.format(T("%dh %02dm left"), math.floor(mins / 60), mins % 60)
    end
    return string.format(T("%dm left"), mins)
end

local function open_file_action()
    require("pages").open_file()
end

local function clipboard_action()
    require("pages").open_clipboard()
end

function M.render_idle_hub(entries, selected_idx, osd_w, osd_h, telemetry, focus_key, open_failure)
    if not R.modal_fits(osd_w,osd_h) or (telemetry and telemetry.idle_hub == false) then
        return "", {}
    end
    local scale = R.scale_for(osd_h)
    local show_history = not (telemetry and telemetry.hub_history == false)
    local all = {}
    if show_history and type(entries) == "table" then
        for _, entry in ipairs(entries) do
            if type(entry)=="table" and type(entry.path)=="string" and entry.path~="" then
                all[#all+1] = entry
            end
        end
    end

    local pad = R.scaled(osd_w < R.scaled(440,scale) and 18 or 30, scale)
    local row_h = R.scaled(68, scale)
    local title_h = R.scaled(68, scale)
    local actions_h = R.scaled(62, scale)
    local max_rows = math.max(0, math.floor((osd_h - R.scaled(96, scale) - title_h - actions_h) / row_h))
    local count = math.min(#all, math.min(6,max_rows))
    selected_idx=math.max(1,math.min(selected_idx or 1,count+2))
    if focus_key then
        local matching
        for i=1,count do if focus_key=="history:"..all[i].path then matching=i end end
        if focus_key=="action:clipboard" then matching=count+2 end
        selected_idx=matching or count+1
    end

    local w = math.min(R.scaled(700, scale), math.max(160, osd_w - R.scaled(32, scale)))
    local body_h = (count > 0) and (count * row_h) or R.scaled(48, scale)
    local h = title_h + body_h + actions_h + R.scaled(20, scale)
    local x = math.floor((osd_w - w) / 2)
    local y = math.max(R.scaled(24, scale), math.floor((osd_h - h) / 2))

    local lines = {
        R.draw_round_rect(0, 0, osd_w, osd_h, 0, R.TOKENS.backdrop, "00", R.TOKENS.backdrop, 0),
        R.draw_round_rect(x, y + 4, w, h, 10, R.TOKENS.shadow, "66", R.TOKENS.shadow, 0),
        R.draw_round_rect(x, y, w, h, 10, R.TOKENS.panel, "00", R.TOKENS.border, 1),
        R.draw_text(x + pad, y + R.scaled(24, scale), R.fit_text(count > 0 and T("Continue watching") or T("Open a file"),R.scaled(24,scale),w-pad*2), {
            font = R.FONT_UI,
            size = R.scaled(24, scale),
            color = R.TOKENS.text,
            bold = true,
        }),
    }
    if open_failure then
        local font = R.scaled(18, scale)
        lines[#lines+1] = R.draw_text(x+pad, y+R.scaled(49,scale),
            R.fit_text(open_failure,font,w-pad*2),
            {font=R.FONT_UI,size=font,color=R.TOKENS.accent})
    elseif count>0 then
        local font=R.scaled(14,scale)
        lines[#lines+1]=R.draw_text(x+pad,y+R.scaled(49,scale),
            R.fit_text(T("Drop a file anywhere."),font,w-pad*2),
            {font=R.FONT_UI,size=font,color=R.TOKENS.muted})
    end

    if M.update_available then
        local font = R.scaled(14, scale)
        local msg = T("Update available · neon update")
        local width = R.estimate_width(msg, font)
        if width < w - pad * 2 and y + h + R.scaled(40, scale) < osd_h then
            lines[#lines + 1] = R.draw_text(x + pad, y + h + R.scaled(10, scale), msg,
                {font = R.FONT_UI, size = font, color = R.TOKENS.muted})
        end
    end
    local hit_rows = {}
    if count == 0 then
        lines[#lines + 1] = R.draw_text(x + pad, y + title_h + R.scaled(6, scale),
            R.fit_text(T("Drop a file anywhere."),R.scaled(18,scale),w-pad*2), {
                font = R.FONT_UI,
                size = R.scaled(18, scale),
                color = R.TOKENS.muted,
            })
    end

    for i = 1, count do
        local e = all[i]
        local ry = y + title_h + ((i - 1) * row_h)
        local sel = (i == selected_idx)
        if sel then
            lines[#lines + 1] = R.draw_round_rect(x + R.scaled(14, scale), ry - R.scaled(4, scale),
                w - R.scaled(28, scale), row_h - R.scaled(4, scale), 7, R.TOKENS.surface, "00", R.TOKENS.surface, 0)
            local accent = resolve_accent(telemetry)
            lines[#lines + 1] = R.draw_round_rect(x + R.scaled(16, scale), ry + R.scaled(5, scale),
                R.scaled(3, scale), row_h - R.scaled(22, scale), 1, accent, "00", accent, 0)
        end
        local remaining = format_remaining(e)
        local accent = resolve_accent(telemetry)
        local reserve = remaining and (R.estimate_width(remaining, R.scaled(16, scale),R.FONT_MONO) + R.scaled(24, scale)) or 0
        local more = R.scaled(38,scale)
        if reserve + more > w - pad * 2 - R.scaled(75,scale) then remaining,reserve=nil,0 end
        local title_w = math.max(0, w - pad * 2 - reserve - more)
        lines[#lines + 1] = R.draw_text(x + w - pad, ry + R.scaled(5, scale), "…", {
            size=R.scaled(24,scale), color=sel and R.TOKENS.text or R.TOKENS.muted, align=9,
        })
        lines[#lines + 1] = R.draw_text(x + pad, ry + R.scaled(6, scale),
            R.fit_text(type(e.title)=="string" and e.title~="" and e.title or e.path:match("([^/\\]+)$") or e.path,
                R.scaled(20, scale), title_w), {
                font = R.FONT_UI,
                size = R.scaled(20, scale),
                color = R.TOKENS.text,
                bold = sel,
                clip = { x + pad, ry, x + pad + title_w, ry + row_h },
            })
        if remaining then
            lines[#lines + 1] = R.draw_text(x + w - pad - more, ry + R.scaled(9, scale), remaining, {
                font = R.FONT_MONO,
                size = R.scaled(16, scale),
                color = R.TOKENS.muted,
                align = 9,
            })
        end
        local bar_w = w - pad * 2 - more
        local raw_pct = (type(e) == "table" and type(e.progress) == "number") and e.progress or 0
        if raw_pct ~= raw_pct or raw_pct == math.huge or raw_pct == -math.huge then raw_pct = 0 end
        local pct = math.max(0, math.min(1, raw_pct))
        local bar_y = ry + R.scaled(40, scale)
        if pct > 0 then
            local ink = sel and accent or R.TOKENS.value
            lines[#lines + 1] = R.draw_round_rect(x + pad, bar_y, bar_w, 3, 1, R.TOKENS.border, "00", R.TOKENS.border, 0)
            lines[#lines + 1] = R.draw_round_rect(x + pad, bar_y, math.max(3,math.floor(bar_w * pct)), 3, 1,
                ink, "00", ink, 0)
        end
        hit_rows[#hit_rows + 1] = {
            x = x + R.scaled(14, scale), y = ry - R.scaled(4, scale),
            w = w - R.scaled(28, scale), h = row_h - R.scaled(4, scale),
            key = "history:"..e.path, entry = e, options_x = x + w - pad - more,
            action = function()
                if type(e) ~= "table" or type(e.path) ~= "string" or e.path == "" then return end
                if type(e.time_pos)=="number" and e.time_pos>5 and e.time_pos<math.huge
                    and type(e.duration)=="number" and e.duration>e.time_pos and e.duration<math.huge then
                    mp.commandv("script-message","neon-history-open",e.path,tostring(e.time_pos),tostring(e.duration),e.record_id or "")
                else
                    R.notice(T("Saved position unavailable"),1.6)
                end
            end,
        }
    end

    local actions_y = y + title_h + body_h + R.scaled(14, scale)
    lines[#lines + 1] = R.draw_round_rect(x + pad, actions_y, w - pad * 2, 1, 0,
        R.TOKENS.border, "40", R.TOKENS.border, 0)
    local button_y = actions_y + R.scaled(10, scale)
    local button_h = R.scaled(40, scale)
    local gap = R.scaled(12, scale)
    local button_w = math.floor((w - pad * 2 - gap) / 2)
    local button_pad = R.scaled(5, scale)
    local action_font = R.scaled(18, scale)
    local actions = {
        { key="action:open", label = T("Open file"), action = open_file_action },
        { key="action:clipboard", label = T("Open from clipboard"), action = clipboard_action },
    }
    if R.estimate_width(actions[2].label, action_font) > button_w - button_pad*2 then
        actions[2].label = T("Clipboard")
    end
    for i, act in ipairs(actions) do
        local sel = selected_idx == count + i
        local ax = x + pad + (i-1)*(button_w+gap)
        local font = action_font
        while font > R.scaled(14,scale) and R.estimate_width(act.label,font) > button_w-button_pad*2 do
            font = font-1
        end
        local label = R.fit_text(act.label,font,button_w-button_pad*2)
        local border = sel and resolve_accent(telemetry) or R.TOKENS.border
        lines[#lines + 1] = R.draw_round_rect(ax,button_y,button_w,button_h,6,
            sel and R.TOKENS.selection or R.TOKENS.surface,"00",border,1)
        lines[#lines + 1] = R.draw_text(ax+button_w/2,button_y+button_h/2,label,{
            font=R.FONT_UI,size=font,color=R.TOKENS.text,align=5,bold=sel,
            clip={ax+button_pad,button_y,ax+button_w-button_pad,button_y+button_h},
        })
        hit_rows[#hit_rows + 1] = {
            x=ax,y=button_y,w=button_w,h=button_h,key=act.key,action=act.action,
        }
    end

    return table.concat(lines, "\n"), hit_rows, selected_idx
end

function M.render_search_overlay(query, search_state, selected_idx, osd_w, osd_h, telemetry, slot)
    if not R.modal_fits(osd_w,osd_h) then return "",{},nil end
    local scale = R.scale_for(osd_h)
    local pad = R.scaled(16, scale)
    local w = math.min(R.scaled(740, scale), math.max(160, osd_w - pad * 2))
    local results = (search_state and type(search_state.results) == "table" and search_state.results) or {}
    local status=(search_state and search_state.status) or ""
    if status == "played" then status = query == "" and T("Search lines already played") or T("No match in played lines") end
    if status == "ready" then status = query == "" and "" or T("No matching lines") end
    if status == "loading" then status = T("Searching dialogue…") end
    if status == "No active subtitle track" then status = T("No active subtitle track") end
    if status == "Bitmap subtitles cannot be searched" then status = T("Bitmap subtitles cannot be searched") end
    if status == "Subtitle search timed out, try again" then status = T("Subtitle search timed out, try again") end
    if status == "Subtitle file changed · Search again" then status = T("Subtitle file changed · Search again") end
    local row_h = R.scaled(46, scale)
    local header_h = R.scaled(32, scale)
    local input_h = R.scaled(54, scale)
    local footer_h = R.scaled(30, scale)
    local chrome = pad * 2 + header_h + input_h + footer_h
    local max_rows = math.max(1, math.min(10, math.floor((osd_h - 32 - chrome) / row_h)))
    local rows = math.min(max_rows, #results)
    local body_y = header_h + input_h
    local h = chrome + math.max(status~="" and 1 or 0,rows)*row_h
    local x = math.floor((osd_w - w) / 2)
    local y = math.max(12, math.min(math.floor(osd_h * 0.16), osd_h - h - 12))

    local font = R.scaled(18, scale)
    local small = R.scaled(14, scale)
    local count_txt = #results > 0 and string.format(#results==1 and T("%d line") or T("%d lines"), #results) or ""
    local count_w = count_txt ~= "" and R.estimate_width(count_txt, small,R.FONT_MONO) + pad or 0
    local left, right = x + pad * 2, x + w - pad * 2
    local player_title = T("Search Dialogue")
    local query_hint = ""
    if slot and mp.get_property_number("secondary-sid", 0) > 0 then
        query_hint = (slot == "sid" and T("Primary Track") or T("Secondary Track")) .. " · Tab"
    end
    if search_state and search_state.status == "played" then
        player_title = T("Played dialogue")
    end
    query_hint = R.fit_text(query_hint,small,math.floor((right-left)*0.38))
    local hint_w = query_hint~="" and (R.estimate_width(query_hint,small)+pad) or 0
    local input_right = right - hint_w
    local display_q = query == "" and T("Type to search dialogue")
        or (R.fit_text(query, font, input_right - left - R.estimate_width("│", font), true) .. "│")
    local input_top = y + pad + header_h
    local text_y = input_top + R.scaled(10,scale)
    local footer_y = y + h - footer_h - pad
    local close_key, jump_key = T("Esc · Close"),T("Enter · Jump")
    local footer_space = right-left
    local close_w = math.min(R.estimate_width(close_key,small),math.floor((footer_space-pad)*.50))
    local jump_w = math.max(0,footer_space-close_w-pad)
    if #results==0 then close_w=footer_space end
    local jump_hint = R.fit_text(jump_key,small,jump_w)
    local close_hint = R.fit_text(close_key,small,close_w)
    local lines = {
        R.draw_round_rect(x, y + 4, w, h, 10, R.TOKENS.shadow, "66", R.TOKENS.shadow, 0),
        R.draw_round_rect(x, y, w, h, 10, R.TOKENS.panel, "00", R.TOKENS.border, 1),
        R.draw_text(left, y+pad, R.fit_text(player_title, font, right-left-count_w),
            {size=font,color=R.TOKENS.text,bold=true}),
        R.draw_round_rect(x + pad, input_top, w - 2*pad, R.scaled(42,scale),
            6, R.TOKENS.surface, "00", R.TOKENS.border, 1),
        R.draw_text(left, text_y, R.fit_text(display_q,font,input_right-left,query~=""), {
            font=R.FONT_UI,size=font,color=query=="" and R.TOKENS.muted or R.TOKENS.text,
            clip={left,input_top,input_right,input_top+input_h},
        }),
        R.draw_text(right, footer_y + R.scaled(8,scale), close_hint, {
            font=R.FONT_UI,size=small,color=R.TOKENS.muted,align=9,
            clip={right-close_w,footer_y,right,y+h},
        }),
    }
    if count_txt ~= "" then
        lines[#lines+1] = R.draw_text(right, y+pad+R.scaled(3,scale),count_txt,
            {font=R.FONT_MONO,size=small,color=R.TOKENS.muted,align=9})
        lines[#lines+1] = R.draw_text(left,footer_y+R.scaled(8,scale),jump_hint,
            {size=small,color=R.TOKENS.muted,clip={left,footer_y,left+jump_w,y+h}})
    end
    if query_hint ~= "" then
        lines[#lines+1] = R.draw_text(right,text_y+R.scaled(3,scale),query_hint,
            {size=small,color=R.TOKENS.muted,align=9})
    end

    local hit_rows = {}
    if #results == 0 then
        if status~="" then
            lines[#lines + 1] = R.draw_text(left, y + pad + body_y + R.scaled(8, scale),
                R.fit_text(status, R.scaled(15, scale), w - R.scaled(64, scale)), {
                font = R.FONT_UI,
                size = R.scaled(15, scale),
                color = R.TOKENS.muted,
            })
        end
    else
        local sel = math.max(1, math.min(selected_idx or 1, #results))
        local start_idx = math.max(1, math.min(sel - math.floor(rows / 2), #results - rows + 1))
        for i = start_idx, start_idx + rows - 1 do
            local r = type(results[i]) == "table" and results[i] or {}
            local ry = y + pad + body_y + ((i - start_idx) * row_h)
            local is_sel = (i == sel)
            if is_sel then
                lines[#lines + 1] = R.draw_round_rect(x + R.scaled(10, scale), ry - R.scaled(3, scale),
                    w - R.scaled(20, scale), row_h - R.scaled(4, scale), 7,
                    R.TOKENS.selection, "00", R.TOKENS.selection, 0)
                local accent = resolve_accent(telemetry)
                lines[#lines + 1] = R.draw_round_rect(x + R.scaled(12, scale), ry + R.scaled(5, scale),
                    R.scaled(3, scale), row_h - R.scaled(20, scale), 1, accent, "00", accent, 0)
            end
            local ts_x = left
            local snippet_x = ts_x + math.min(R.scaled(90,scale), math.floor((right-left)*0.32))
            lines[#lines + 1] = R.draw_text(ts_x, ry + R.scaled(8, scale),
                R.fit_text(type(r.timestamp_str)=="string" and r.timestamp_str or "–", R.scaled(13, scale),
                    snippet_x - ts_x - R.scaled(8, scale),false,R.FONT_MONO), {
                    font = R.FONT_MONO,
                    size = R.scaled(13, scale),
                    color = R.TOKENS.muted,
                    clip = { ts_x, ry, snippet_x - R.scaled(8, scale), ry + row_h },
                })
            local snippet_right = right
            local excerpt,first,last=R.fit_match(r.snippet,R.scaled(15,scale),snippet_right-snippet_x,
                r.match_start_byte,r.match_end_byte)
            lines[#lines + 1] = R.draw_text(snippet_x, ry + R.scaled(7, scale),excerpt, {
                font = R.FONT_UI,
                size = R.scaled(15, scale),
                color = first and R.TOKENS.value or R.TOKENS.text,
                match_start_byte=first,
                match_end_byte=last,
                clip = { snippet_x, ry, snippet_right, ry + row_h },
            })
            if type(r.start_sec)=="number" and r.start_sec==r.start_sec and r.start_sec>=0 and r.start_sec<math.huge then
                hit_rows[i] = {
                    x = x + R.scaled(10, scale), y = ry - R.scaled(3, scale),
                    w = w - R.scaled(20, scale), h = row_h - R.scaled(4, scale),
                    start_sec = r.start_sec,
                }
            end
        end
    end

    return table.concat(lines, "\n"), hit_rows, {x=x,y=y,w=w,h=h}
end

return M
