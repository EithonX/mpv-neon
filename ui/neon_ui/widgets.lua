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

-- An arbitrary user accent may be too dark to serve as text. Keep the
-- configured hue for decoration/focus, but never hide important matched text.
local function relative_luminance(hex)
    if type(hex)~="string" or not hex:match("^#%x%x%x%x%x%x$") then return nil end
    local function linear(v)
        v=tonumber(v,16)/255
        return v<=0.04045 and v/12.92 or ((v+0.055)/1.055)^2.4
    end
    return 0.2126*linear(hex:sub(2,3))+0.7152*linear(hex:sub(4,5))+0.0722*linear(hex:sub(6,7))
end

local function readable_accent(state)
    local accent=resolve_accent(state)
    local a=relative_luminance(accent)
    if a then
        for _,surface in ipairs({R.TOKENS.panel,R.TOKENS.selection}) do
            local b=relative_luminance(surface)
            if not b or (math.max(a,b)+0.05)/(math.min(a,b)+0.05)<4.5 then
                return R.TOKENS.text
            end
        end
        return accent
    end
    return R.TOKENS.text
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
        R.draw_text(x+pad,y+h/2,text,{
            align=4,
            font=R.FONT_MONO,size=font,color=state.ab_bypass and readable_accent(state) or R.TOKENS.text,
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
        R.draw_text(x + R.scaled(18, scale), y+h/2, label, {
            align=4,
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
        lines[#lines+1]=R.draw_text(chip_x+chip_w/2,y+h/2,shortcut,{
            font=R.FONT_MONO,size=font_key,color=R.TOKENS.muted,align=5,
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
    local function S(n) return R.scaled(n,scale) end
    local all = {}
    if not (telemetry and telemetry.hub_history == false) and type(entries)=="table" then
        for _,entry in ipairs(entries) do
            if type(entry)=="table" and type(entry.path)=="string" and entry.path~="" then
                all[#all+1]=entry
            end
        end
    end

    -- Keep a fixed notice lane above the home surface. A failed open must not
    -- move a click target underneath the pointer, even in a small window.
    local top,bottom,margin=S(48),S(20),S(22)
    local room=math.max(0,osd_h-top-bottom)
    local row_h,heading_h,button_h,button_gap=S(65),S(39),S(42),S(9)
    local title_h,hint_h=S(45),S(30)
    local split=#all>0 and osd_w>=S(920) and room>=S(210)
    local open_h=title_h+hint_h+button_h*(split and 2 or 1)+(split and button_gap or 0)
    local history_gap=S(20)
    local max_rows=split and math.floor((room-heading_h)/row_h)
        or math.floor((room-open_h-history_gap-heading_h)/row_h)
    local count=math.min(#all,6,math.max(0,max_rows))
    if count==0 then split=false;open_h=title_h+hint_h+button_h end
    selected_idx=math.max(1,math.min(selected_idx or 1,count+2))
    if focus_key then
        local matching
        for i=1,count do if focus_key=="history:"..all[i].path then matching=i end end
        if focus_key=="action:clipboard" then matching=count+2 end
        selected_idx=matching or count+1
    end

    local w=math.min(S(split and 1040 or 660),osd_w-margin*2)
    local hist_h=count>0 and (heading_h+count*row_h) or 0
    local h=split and math.max(open_h,hist_h) or open_h+(count>0 and history_gap+hist_h or 0)
    local x=math.floor((osd_w-w)/2)
    local y=top+math.max(0,math.floor((room-h)/2))
    local open_w=split and math.floor(w*.32) or count>0 and w or math.min(w,S(440))
    local open_x=split and x or math.floor((osd_w-open_w)/2)
    local open_y=split and y+math.floor((h-open_h)/2) or y
    local list_x=split and (x+open_w+S(56)) or x
    local list_w=split and (x+w-list_x) or w
    local list_y=split and y+math.floor((h-hist_h)/2) or y+open_h+history_gap

    local accent=resolve_accent(telemetry)
    local lines={
        R.draw_round_rect(0,0,osd_w,osd_h,0,R.TOKENS.backdrop,"00",R.TOKENS.backdrop,0),
    }
    local center=count==0
    local open_align,heading_x=center and 8 or 7,center and open_x+open_w/2 or open_x
    local title_font=S(osd_w<S(440) and 29 or 39)
    lines[#lines+1]=R.draw_text(heading_x,open_y,
        R.fit_text(T("Open media"),title_font,open_w),{
        size=title_font,color=R.TOKENS.text,bold=true,align=open_align,
        clip={open_x,open_y,open_x+open_w,open_y+title_h},
    })
    local hint_font=S(21)
    lines[#lines+1]=R.draw_text(heading_x,open_y+title_h,
        R.fit_text(T("Drop a file anywhere."),hint_font,open_w),{
        size=hint_font,color=R.TOKENS.muted,align=open_align,
    })
    if open_failure then
        local font=S(19)
        local notice_pad=S(10)
        local notice_w=math.min(osd_w-2*margin,S(580),
            math.max(S(160),R.estimate_width(open_failure,font)+2*notice_pad))
        local notice_x=math.floor((osd_w-notice_w)/2)
        local notice_y=S(8)
        local notice_h=S(34)
        lines[#lines+1]=R.draw_round_rect(notice_x,notice_y,notice_w,notice_h,5,
            R.TOKENS.panel,"00",accent,1)
        local available=notice_w-2*notice_pad
        local first,reason=open_failure:match("^(.-) · (.*)$")
        local function notice_line(text,cy,size)
            lines[#lines+1]=R.draw_text(notice_x+notice_w/2,cy,R.fit_text(text,size,available),{
                size=size,color=R.TOKENS.text,align=5,
                clip={notice_x+notice_pad,notice_y,notice_x+notice_w-notice_pad,notice_y+notice_h},
            })
        end
        if first and R.estimate_width(open_failure,font)>available then
            notice_line(first,notice_y+S(9),S(16))
            notice_line(reason,notice_y+S(24),S(15))
        else
            notice_line(open_failure,notice_y+notice_h/2,font)
        end
    end
    if split then
        local divider_x=open_x+open_w+S(28)
        lines[#lines+1]=R.draw_round_rect(divider_x,y,1,h,0,R.TOKENS.border,"40",R.TOKENS.border,0)
    elseif count>0 then
        lines[#lines+1]=R.draw_round_rect(x,list_y-S(10),list_w,1,0,R.TOKENS.border,"40",R.TOKENS.border,0)
    end
    if count>0 then
        lines[#lines+1]=R.draw_text(list_x,list_y,
            R.fit_text(T("Continue watching"),S(26),list_w),{
            size=S(26),color=R.TOKENS.text,bold=true,
        })
    end
    if M.update_available then
        local font=S(14)
        local msg=T("Update available · neon update")
        if R.estimate_width(msg,font)<w and y+h+S(22)<osd_h then
            lines[#lines+1]=R.draw_text(x+w/2,y+h+S(9),msg,{size=font,color=R.TOKENS.muted,align=8})
        end
    end

    local hit_rows={}
    for i=1,count do
        local e=all[i]
        local ry=list_y+heading_h+(i-1)*row_h
        local sel=i==selected_idx
        local inset=S(10)
        local inner_x,inner_right=list_x+inset,list_x+list_w-inset
        local more=S(30)
        local rail_w=S(30)
        local title_x=inner_x+rail_w+S(8)
        local remaining=format_remaining(e)
        local title_font,time_font=S(22),S(17)
        local reserve=remaining and (R.estimate_width(remaining,time_font,R.FONT_MONO)+S(15)) or 0
        if reserve+more>inner_right-title_x-S(70) then remaining,reserve=nil,0 end
        local title_end=inner_right-more-reserve
        if sel then
            lines[#lines+1]=R.draw_round_rect(list_x,ry,list_w,row_h-S(4),5,
                R.TOKENS.selection,"00",accent,1)
        elseif i>1 then
            lines[#lines+1]=R.draw_round_rect(list_x,ry-1,list_w,1,0,R.TOKENS.border,"88",R.TOKENS.border,0)
        end
        local cy=ry+math.floor((row_h-S(4))/2)
        lines[#lines+1]=R.draw_round_rect(inner_x,cy-rail_w/2,rail_w,rail_w,rail_w/2,
            R.TOKENS.surface,"00",R.TOKENS.surface,0)
        lines[#lines+1]=R.draw_text(inner_x+rail_w/2,cy,"▶",{
            size=S(15),color=R.TOKENS.text,align=5,
        })
        lines[#lines+1]=R.draw_text(inner_right,cy,"…",{size=S(22),color=R.TOKENS.muted,align=6})
        local raw_title=type(e.title)=="string" and e.title~="" and e.title or e.path:match("([^/\\]+)$") or e.path
        local text_y=ry+S(16)
        lines[#lines+1]=R.draw_text(title_x,text_y,
            R.fit_text(raw_title,title_font,math.max(0,title_end-title_x)),{
            size=title_font,color=R.TOKENS.text,align=4,
            clip={title_x,ry,title_end,ry+row_h},
        })
        if remaining then
            lines[#lines+1]=R.draw_text(inner_right-more,text_y,remaining,{
                font=R.FONT_MONO,size=time_font,color=R.TOKENS.muted,align=6,
            })
        end
        local bar_w=math.max(0,inner_right-more-title_x)
        local raw_pct=type(e.progress)=="number" and e.progress or 0
        if raw_pct~=raw_pct or raw_pct==math.huge or raw_pct==-math.huge then raw_pct=0 end
        local pct=math.max(0,math.min(1,raw_pct))
        if pct>0 and bar_w>0 then
            local bar_y=ry+S(37)
            lines[#lines+1]=R.draw_round_rect(title_x,bar_y,bar_w,S(3),1,R.TOKENS.border,"00")
            lines[#lines+1]=R.draw_round_rect(title_x,bar_y,math.min(bar_w,math.max(1,math.floor(bar_w*pct))),S(3),1,accent,"00")
        end
        hit_rows[#hit_rows+1]={
            x=list_x,y=ry,w=list_w,h=row_h-S(4),key="history:"..e.path,
            entry=e,options_x=inner_right-more,group=split and "history" or nil,
            action=function()
                if type(e.time_pos)=="number" and e.time_pos>5 and e.time_pos<math.huge
                    and type(e.duration)=="number" and e.duration>e.time_pos and e.duration<math.huge then
                    mp.commandv("script-message","neon-history-open",e.path,tostring(e.time_pos),tostring(e.duration),e.record_id or "")
                else
                    R.notice(T("Saved position unavailable"),1.6)
                end
            end,
        }
    end

    local button_w=split and open_w or math.floor((open_w-button_gap)/2)
    local button_y=open_y+title_h+hint_h
    local button_pad=S(6)
    local actions={
        {key="action:open",label=T("Open file or URL"),action=open_file_action},
        {key="action:clipboard",label=T("Open from clipboard"),action=clipboard_action},
    }
    local label_w=button_w-button_pad*2
    if R.estimate_width(actions[1].label,S(24))>label_w then actions[1].label=T("File or URL") end
    if R.estimate_width(actions[2].label,S(24))>label_w then actions[2].label=T("Clipboard") end
    local font=S(24)
    while font>S(14) and (R.estimate_width(actions[1].label,font)>label_w
            or R.estimate_width(actions[2].label,font)>label_w) do font=font-1 end
    for i,act in ipairs(actions) do
        local sel=selected_idx==count+i
        local ax=split and open_x or open_x+(i-1)*(button_w+button_gap)
        local ay=split and button_y+(i-1)*(button_h+button_gap) or button_y
        local label=R.fit_text(act.label,font,label_w)
        local fill=i==1 and R.TOKENS.text or R.TOKENS.surface
        local ink=i==1 and R.TOKENS.backdrop or R.TOKENS.text
        lines[#lines+1]=R.draw_round_rect(ax,ay,button_w,button_h,5,fill,"00",sel and accent or R.TOKENS.border,1)
        lines[#lines+1]=R.draw_text(ax+button_w/2,ay+button_h/2,label,{
            size=font,color=ink,align=5,bold=true,
            clip={ax+button_pad,ay,ax+button_w-button_pad,ay+button_h},
        })
        hit_rows[#hit_rows+1]={x=ax,y=ay,w=button_w,h=button_h,key=act.key,action=act.action,
            group=split and "action" or nil}
    end
    return table.concat(lines,"\n"),hit_rows,selected_idx
end

function M.render_search_overlay(query, search_state, selected_idx, osd_w, osd_h, telemetry, slot, first_row)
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
    local compact=osd_w<R.scaled(480,scale)
    local row_h=R.scaled(compact and 46 or 52,scale)
    local header_h=R.scaled(compact and 32 or 36,scale)
    local input_h = R.scaled(54, scale)
    local footer_h = R.scaled(30, scale)
    local chrome = pad * 2 + header_h + input_h + footer_h
    local max_rows = math.max(1, math.min(10, math.floor((osd_h - 32 - chrome) / row_h)))
    local rows = math.min(max_rows, #results)
    local body_y = header_h + input_h
    local h = chrome + math.max(status~="" and 1 or 0,rows)*row_h
    local x = math.floor((osd_w - w) / 2)
    local y = math.max(12, math.min(math.floor(osd_h * 0.16), math.floor((osd_h - chrome - max_rows*row_h)/2)))
    local sel=math.max(1,math.min(selected_idx or 1,#results))
    local max_first=math.max(1,#results-rows+1)
    local start_idx=math.max(1,math.min(first_row or 1,max_first))
    if sel<start_idx then start_idx=sel
    elseif rows>0 and sel>=start_idx+rows then start_idx=sel-rows+1 end

    local font=R.scaled(compact and 18 or 27,scale)
    local small=R.scaled(compact and 14 or 20,scale)
    local count_txt = #results > 0 and string.format(#results==1 and T("%d line") or T("%d lines"), #results) or ""
    local count_w = count_txt ~= "" and R.estimate_width(count_txt, small,R.FONT_MONO) + pad or 0
    local left, right = x + pad * 2, x + w - pad * 2
    local player_title = T("Search dialogue")
    local query_hint = ""
    if slot and mp.get_property_number("secondary-sid", 0) > 0 then
        query_hint = (slot == "sid" and T("Primary track") or T("Secondary track")) .. " · Tab"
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
    local input_box_h=R.scaled(42,scale)
    local text_y=input_top+input_box_h/2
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
        R.draw_text(left,y+pad+header_h/2,R.fit_text(player_title,font,right-left-count_w),
            {size=font,color=R.TOKENS.text,bold=true,align=4}),
        R.draw_round_rect(x+pad,input_top,w-2*pad,input_box_h,
            5,R.TOKENS.surface,"00",resolve_accent(telemetry),1),
        R.draw_text(left, text_y, R.fit_text(display_q,font,input_right-left,query~=""), {
            font=R.FONT_UI,size=font,color=query=="" and R.TOKENS.muted or R.TOKENS.text,align=4,
            clip={left,input_top,input_right,input_top+input_h},
        }),
        R.draw_round_rect(left,footer_y,right-left,1,0,R.TOKENS.border,"40",R.TOKENS.border,0),
        R.draw_text(right,footer_y+footer_h/2,close_hint,{
            font=R.FONT_UI,size=small,color=R.TOKENS.muted,align=6,
            clip={right-close_w,footer_y,right,y+h},
        }),
    }
    if count_txt ~= "" then
        lines[#lines+1] = R.draw_text(right,y+pad+header_h/2,count_txt,
            {font=R.FONT_MONO,size=small,color=R.TOKENS.muted,align=6})
        lines[#lines+1] = R.draw_text(left,footer_y+footer_h/2,jump_hint,
            {size=small,color=R.TOKENS.muted,align=4,clip={left,footer_y,left+jump_w,y+h}})
    end
    if query_hint ~= "" then
        lines[#lines+1] = R.draw_text(right,text_y,query_hint,
            {size=small,color=R.TOKENS.muted,align=6})
    end

    local hit_rows = {}
    if #results == 0 then
        if status~="" then
            lines[#lines + 1] = R.draw_text(left, y + pad + body_y + R.scaled(8, scale),
                R.fit_text(status,R.scaled(compact and 15 or 23,scale),w-R.scaled(64,scale)), {
                font = R.FONT_UI,
                size=R.scaled(compact and 15 or 23,scale),
                color = R.TOKENS.muted,
            })
        end
    else
        if max_first>1 then
            local rail_y=y+pad+body_y
            local rail_h=rows*row_h-R.scaled(4,scale)
            local thumb_h=math.min(rail_h,math.max(R.scaled(12,scale),math.floor(rail_h*rows/#results)))
            local thumb_y=rail_y+math.floor((rail_h-thumb_h)*(start_idx-1)/(max_first-1))
            lines[#lines+1]=R.draw_round_rect(x+w-R.scaled(6,scale),thumb_y,
                R.scaled(2,scale),thumb_h,1,R.TOKENS.disabled,"40")
        end
        for i = start_idx, start_idx + rows - 1 do
            local r = type(results[i]) == "table" and results[i] or {}
            local ry = y + pad + body_y + ((i - start_idx) * row_h)
            local is_sel = (i == sel)
            if is_sel then
                lines[#lines + 1] = R.draw_round_rect(x + R.scaled(10, scale), ry - R.scaled(3, scale),
                    w - R.scaled(20, scale), row_h - R.scaled(4, scale), 5,
                    R.TOKENS.selection, "00", R.TOKENS.selection, 0)
            end
            local cy=ry-R.scaled(3,scale)+(row_h-R.scaled(4,scale))/2
            local ts_x = left
            local snippet_x = ts_x + math.min(R.scaled(90,scale), math.floor((right-left)*0.32))
            lines[#lines + 1] = R.draw_text(ts_x,cy,
                R.fit_text(type(r.timestamp_str)=="string" and r.timestamp_str or "–", R.scaled(compact and 13 or 19,scale),
                    snippet_x - ts_x - R.scaled(8, scale),false,R.FONT_MONO), {
                    font = R.FONT_MONO,
                    align=4,size=R.scaled(compact and 13 or 19,scale),
                    color = R.TOKENS.muted,
                    clip = { ts_x, ry, snippet_x - R.scaled(8, scale), ry + row_h },
                })
            local snippet_right = right
            local excerpt,first,last=R.fit_match(r.snippet,R.scaled(compact and 15 or 23,scale),snippet_right-snippet_x,
                r.match_start_byte,r.match_end_byte)
            lines[#lines + 1] = R.draw_text(snippet_x,cy,excerpt,{
                align=4,
                font = R.FONT_UI,
                size=R.scaled(compact and 15 or 23,scale),
                color = first and R.TOKENS.value or R.TOKENS.text,
                match_start_byte=first,
                match_end_byte=last,
                match_color=readable_accent(telemetry),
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

    return table.concat(lines, "\n"), hit_rows, {x=x,y=y,w=w,h=h,
        rows=rows,first_row=start_idx,max_first=max_first}
end

return M
