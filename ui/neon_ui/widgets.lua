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

function M.render_hud(state, osd_w, osd_h)
    local scale = R.scale_for(osd_h)
    local font = R.scaled(13, scale)
    if not state then
        return ""
    end
    local lines = {}
    local accent = resolve_accent(state)
    if state.ab_bypass then
        local badge = "Shaders bypassed"
        local bw = R.estimate_width(badge, font) + R.scaled(22, scale)
        lines[#lines + 1] = R.draw_round_rect(R.scaled(18, scale), R.scaled(18, scale), bw, R.scaled(30, scale), 4, R.TOKENS.panel, "22", accent, 1)
        lines[#lines + 1] = R.draw_text(R.scaled(29, scale), R.scaled(25, scale), badge, {
            font = R.FONT_MONO,
            size = font,
            color = accent,
            bold = true,
        })
    elseif state.hud_visible then
        local shader_txt = "none"
        if type(state.shaders) == "table" and #state.shaders > 0 then
            local names = {}
            for _, name in ipairs(state.shaders) do
                if type(name) == "string" or type(name) == "number" then
                    names[#names + 1] = tostring(name)
                end
            end
            if #names > 0 then shader_txt = table.concat(names, "+") end
        end
        if type(state.picture) == "table" then
            local names = {}
            for _, role in ipairs({"luma", "chroma"}) do
                local item = state.picture[role]
                if type(item) == "table" and item.status == "configured" and type(item.asset) == "string" then
                    names[#names + 1] = item.asset:gsub("%.glsl$", "")
                end
            end
            shader_txt = #names > 0 and ("Configured " .. table.concat(names, " + ")) or "No confirmed filters"
        end
        local bpp = type(state.effective_bpp) == "number" and state.effective_bpp == state.effective_bpp
            and state.effective_bpp or nil
        local bpp_txt = bpp and string.format("BPP %.2f", bpp) or "BPP n/a"
        local drops = type(state.drops) == "number" and state.drops == state.drops
            and math.floor(state.drops) or 0
        local text = string.format(
            "%s | %s | %s | %s | %d drops | %s",
            tostring(state.hwdec or "sw"),
            tostring(state.resolution or "0x0"),
            shader_txt,
            bpp_txt,
            drops,
            tostring(state.power or "AC")
        )
        local max_text_w = math.max(80, osd_w - 56)
        while R.estimate_width(text, font) > max_text_w and #text > 8 do
            text = R.utf8_truncate(text, #R.utf8_chars(text) - 8)
        end
        local w = R.estimate_width(text, font) + R.scaled(20, scale)
        lines[#lines + 1] = R.draw_round_rect(R.scaled(18, scale), R.scaled(18, scale), w, R.scaled(28, scale), 4, R.TOKENS.panel, "22", R.TOKENS.border, 1)
        lines[#lines + 1] = R.draw_text(R.scaled(28, scale), R.scaled(25, scale), text, {
            font = R.FONT_MONO,
            size = font,
            color = R.TOKENS.text,
        })
    end
    return table.concat(lines, "\n")
end

function M.render_skip_pill(skip, osd_w, osd_h, telemetry)
    if not skip or not skip.active then
        return "", nil
    end
    local scale = R.scale_for(osd_h)
    local label = T(tostring(skip.label or "Skip"))
    local max_label_w = math.max(60, osd_w - R.scaled(150, scale))
    while R.estimate_width(label, R.scaled(15, scale)) > max_label_w and #label > 4 do
        label = R.utf8_truncate(label, #R.utf8_chars(label) - 4)
    end
    local chip_w = R.scaled(46, scale)
    local w = R.estimate_width(label, R.scaled(15, scale)) + chip_w + R.scaled(44, scale)
    local h = R.scaled(48, scale)
    local x = math.max(12, osd_w - w - R.scaled(40, scale))
    local y = math.max(12, osd_h - h - R.scaled(104, scale))

    local lines = {
        R.draw_round_rect(x, y + 4, w, h, 8, R.TOKENS.shadow, "66", R.TOKENS.shadow, 0),
        R.draw_round_rect(x, y, w, h, 8, R.TOKENS.panel, "10", R.TOKENS.border, 1),
        R.draw_text(x + R.scaled(18, scale), y + math.floor((h - R.scaled(15, scale)) / 2), label, {
            font = R.FONT_UI,
            size = R.scaled(15, scale),
            color = R.TOKENS.text,
            bold = true,
        }),
        R.draw_round_rect(x + w - chip_w - R.scaled(14, scale), y + R.scaled(11, scale),
            chip_w, h - R.scaled(22, scale), 5, R.TOKENS.panel, "00", R.TOKENS.border, 1),
        R.draw_text(x + w - chip_w / 2 - R.scaled(14, scale), y + math.floor((h - R.scaled(11, scale)) / 2), "Tab", {
            font = R.FONT_MONO,
            size = R.scaled(11, scale),
            color = R.TOKENS.muted,
            align = 8,
        }),
    }
    return table.concat(lines, "\n"), { x = x, y = y, w = w, h = h }
end

local function format_remaining(entry)
    if type(entry) ~= "table" or type(entry.duration) ~= "number"
        or type(entry.time_pos) ~= "number"
        or entry.duration ~= entry.duration or entry.time_pos ~= entry.time_pos then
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
    mp.commandv("script-binding", "console/enable")
    mp.commandv("script-message-to", "console", "type", "loadfile \"\"")
end

local function clipboard_action()
    local clip = R.clean_clipboard_path(mp.get_property("clipboard/text"))
    if clip ~= "" then
        mp.commandv("loadfile", clip, "replace")
    else
        mp.osd_message(T("Clipboard is empty"), 1500)
    end
end

function M.render_idle_hub(entries, selected_idx, osd_w, osd_h, telemetry)
    if telemetry and telemetry.idle_hub == false then
        return "", {}
    end
    local scale = R.scale_for(osd_h)
    local show_history = not (telemetry and telemetry.hub_history == false)
    local all = (show_history and type(entries) == "table" and entries) or {}

    local pad = R.scaled(30, scale)
    local row_h = R.scaled(68, scale)
    local title_h = R.scaled(68, scale)
    local actions_h = R.scaled(62, scale)
    local max_rows = math.max(0, math.floor((osd_h - R.scaled(96, scale) - title_h - actions_h) / row_h))
    local count = math.min(#all, math.max(1, math.min(6, max_rows)))
    if #all == 0 then count = 0 end

    local w = math.min(R.scaled(700, scale), math.max(160, osd_w - R.scaled(32, scale)))
    local body_h = (count > 0) and (count * row_h) or R.scaled(48, scale)
    local h = title_h + body_h + actions_h + R.scaled(20, scale)
    local x = math.floor((osd_w - w) / 2)
    local y = math.max(R.scaled(24, scale), math.floor((osd_h - h) / 2))

    local lines = {
        R.draw_round_rect(0, 0, osd_w, osd_h, 0, R.TOKENS.backdrop, "00", R.TOKENS.backdrop, 0),
        R.draw_round_rect(x, y + 4, w, h, 10, R.TOKENS.shadow, "66", R.TOKENS.shadow, 0),
        R.draw_round_rect(x, y, w, h, 10, R.TOKENS.panel, "00", R.TOKENS.border, 1),
        R.draw_text(x + pad, y + R.scaled(24, scale), count > 0 and T("Continue watching") or T("Open a file"), {
            font = R.FONT_UI,
            size = R.scaled(24, scale),
            color = R.TOKENS.text,
            bold = true,
        }),
    }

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
            T("Drop a file anywhere."), {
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
        local reserve = remaining and (R.estimate_width(remaining, R.scaled(16, scale)) + R.scaled(24, scale)) or 0
        local more = R.scaled(38,scale)
        if reserve + more > w - pad * 2 - R.scaled(75,scale) then remaining,reserve=nil,0 end
        local title_w = math.max(0, w - pad * 2 - reserve - more)
        lines[#lines + 1] = R.draw_text(x + w - pad, ry + R.scaled(5, scale), "…", {
            size=R.scaled(24,scale), color=sel and R.TOKENS.text or R.TOKENS.muted, align=9,
        })
        lines[#lines + 1] = R.draw_text(x + pad, ry + R.scaled(6, scale),
            R.fit_text((type(e) == "table" and (e.title or e.path)) or "", R.scaled(20, scale), title_w), {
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
        if raw_pct ~= raw_pct then raw_pct = 0 end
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
            entry = e, options_x = x + w - pad - more,
            action = function()
                if type(e) ~= "table" or type(e.path) ~= "string" or e.path == "" then return end
                if type(e.time_pos) == "number" and e.time_pos == e.time_pos and e.time_pos > 5 then
                    mp.command_native({
                        name = "loadfile",
                        url = e.path,
                        flags = "replace",
                        options = { start = string.format("%.2f", e.time_pos) },
                    })
                else
                    mp.commandv("loadfile", e.path, "replace")
                end
            end,
        }
    end

    local actions_y = y + title_h + body_h + R.scaled(14, scale)
    lines[#lines + 1] = R.draw_round_rect(x + pad, actions_y, w - pad * 2, 1, 0,
        R.TOKENS.border, "40", R.TOKENS.border, 0)
    local text_y = actions_y + R.scaled(18, scale)
    local actions = {
        { label = T("Open file"), action = open_file_action },
        { label = T("Play from clipboard"), action = clipboard_action },
    }
    local action_font = R.scaled(18, scale)
    local gap = R.scaled(18, scale)
    local button_pad = R.scaled(20, scale)
    local total_action_w = R.estimate_width(actions[1].label, action_font)
        + R.estimate_width(actions[2].label, action_font) + button_pad * 2 + gap
    if total_action_w > w - pad * 2 then
        actions[2].label = T("Play clipboard")
    end
    local ax = x + pad
    for i, act in ipairs(actions) do
        local sel = (selected_idx == count + i)
        local space = math.max(0, x + w - pad - ax)
        local limit = i==1 and math.max(0, math.floor(space*0.46)-button_pad) or space
        local label = R.fit_text(act.label, action_font, limit)
        local aw = math.min(space + button_pad, R.estimate_width(label, action_font) + button_pad)
        if sel then
            lines[#lines + 1] = R.draw_round_rect(ax - R.scaled(10, scale), text_y - R.scaled(6, scale),
                aw, R.scaled(34, scale), 6, R.TOKENS.surface, "00", R.TOKENS.surface, 0)
        end
        lines[#lines + 1] = R.draw_text(ax, text_y, label, {
            font = R.FONT_UI,
            size = R.scaled(18, scale),
            color = sel and R.TOKENS.text or R.TOKENS.muted,
            bold = sel,
        })
        hit_rows[#hit_rows + 1] = {
            x = ax - R.scaled(10, scale), y = text_y - R.scaled(6, scale),
            w = aw, h = R.scaled(34, scale), action = act.action,
        }
        ax = ax + aw + gap
    end
    if count > 0 and ax + R.estimate_width(T("Drop a file anywhere"), R.scaled(14, scale)) <= x + w - pad then
        lines[#lines + 1] = R.draw_text(x + w - pad, text_y + R.scaled(2, scale), T("Drop a file anywhere"), {
            font = R.FONT_UI,
            size = R.scaled(14, scale),
            color = R.TOKENS.muted,
            align = 9,
        })
    end

    return table.concat(lines, "\n"), hit_rows
end

function M.render_search_overlay(query, search_state, selected_idx, osd_w, osd_h, telemetry, slot)
    local scale = R.scale_for(osd_h)
    local w = math.min(R.scaled(740, scale), math.max(160, osd_w - R.scaled(32, scale)))
    local results = (search_state and type(search_state.results) == "table" and search_state.results) or {}
    local row_h = R.scaled(46, scale)
    local max_rows = math.max(1, math.min(10, math.floor((osd_h * 0.62) / row_h)))
    local rows = math.min(max_rows, #results)
    local input_h = R.scaled(56, scale)
    local h = input_h + R.scaled(28, scale) + (math.max(1, rows) * row_h) + R.scaled(14, scale)
    local x = math.floor((osd_w - w) / 2)
    local y = math.max(R.scaled(32, scale), math.floor(osd_h * 0.16))
    if y + h > osd_h - 16 then y = math.max(16, osd_h - h - 16) end

    local input_font = R.scaled(16, scale)
    local count_font = R.scaled(12, scale)
    local count_txt = #results > 0 and (tostring(#results) .. (#results == 1 and " line" or " lines")) or ""
    local count_w = count_txt ~= "" and R.estimate_width(count_txt, count_font) + R.scaled(18, scale) or 0
    local input_x = x + R.scaled(32, scale)
    local input_right = x + w - R.scaled(32, scale) - count_w
    local label = "Search: "
    if slot and mp.get_property_number("secondary-sid", 0) > 0 then
        label = slot == "sid" and "Primary · Tab   " or "Secondary · Tab   "
    end
    if search_state and search_state.status == "played" then
        label = label == "Search: " and "Played   " or "Played · " .. label
    end
    local display_q = R.fit_text(query, input_font,
        input_right - input_x - R.estimate_width(label .. "_", input_font), true)

    local lines = {
        R.draw_round_rect(x, y + 4, w, h, 10, R.TOKENS.shadow, "66", R.TOKENS.shadow, 0),
        R.draw_round_rect(x, y, w, h, 10, R.TOKENS.panel, "10", R.TOKENS.border, 1),
        R.draw_round_rect(x + R.scaled(16, scale), y + R.scaled(14, scale), w - R.scaled(32, scale),
            R.scaled(44, scale), 8, R.TOKENS.surface, "00", R.TOKENS.border, 1),
        R.draw_text(input_x, y + R.scaled(25, scale), label .. display_q .. "_", {
            font = R.FONT_UI,
            size = input_font,
            color = R.TOKENS.text,
            clip = { input_x, y, input_right, y + input_h },
        }),
    }
    if #results > 0 then
        lines[#lines + 1] = R.draw_text(x + w - R.scaled(32, scale), y + R.scaled(28, scale), count_txt, {
            font = R.FONT_MONO,
            size = R.scaled(12, scale),
            color = R.TOKENS.muted,
            align = 9,
        })
    end

    local hit_rows = {}
    if #results == 0 then
        local status = (search_state and search_state.status) or T("Type to search dialogue")
        if status == "played" then status = query == "" and T("Search lines already played") or T("No match in played lines") end
        if status == "ready" then status = T("No matching lines") end
        lines[#lines + 1] = R.draw_text(x + R.scaled(32, scale), y + input_h + R.scaled(24, scale),
            R.fit_text(status, R.scaled(15, scale), w - R.scaled(64, scale)), {
            font = R.FONT_UI,
            size = R.scaled(15, scale),
            color = R.TOKENS.muted,
        })
    else
        local sel = math.max(1, math.min(selected_idx or 1, #results))
        local start_idx = math.max(1, math.min(sel - math.floor(rows / 2), #results - rows + 1))
        for i = start_idx, start_idx + rows - 1 do
            local r = type(results[i]) == "table" and results[i] or {}
            local ry = y + input_h + R.scaled(20, scale) + ((i - start_idx) * row_h)
            local is_sel = (i == sel)
            if is_sel then
                lines[#lines + 1] = R.draw_round_rect(x + R.scaled(10, scale), ry - R.scaled(3, scale),
                    w - R.scaled(20, scale), row_h - R.scaled(4, scale), 7,
                    R.TOKENS.selection, "00", R.TOKENS.selection, 0)
                local accent = resolve_accent(telemetry)
                lines[#lines + 1] = R.draw_round_rect(x + R.scaled(12, scale), ry + R.scaled(5, scale),
                    R.scaled(3, scale), row_h - R.scaled(20, scale), 1, accent, "00", accent, 0)
            end
            local snippet_x = x + R.scaled(118, scale)
            local ts_x = x + R.scaled(28, scale)
            lines[#lines + 1] = R.draw_text(ts_x, ry + R.scaled(8, scale),
                R.fit_text(r.timestamp_str or "00:00", R.scaled(13, scale),
                    snippet_x - ts_x - R.scaled(8, scale)), {
                    font = R.FONT_MONO,
                    size = R.scaled(13, scale),
                    color = R.TOKENS.muted,
                    clip = { ts_x, ry, snippet_x - R.scaled(8, scale), ry + row_h },
                })
            local snippet_right = x + w - R.scaled(32, scale)
            lines[#lines + 1] = R.draw_text(snippet_x, ry + R.scaled(7, scale),
                R.fit_text(r.snippet, R.scaled(15, scale), snippet_right - snippet_x), {
                    font = R.FONT_UI,
                    size = R.scaled(15, scale),
                    color = R.TOKENS.text,
                    clip = { snippet_x, ry, snippet_right, ry + row_h },
                })
            hit_rows[i] = {
                x = x + R.scaled(10, scale), y = ry - R.scaled(3, scale),
                w = w - R.scaled(20, scale), h = row_h - R.scaled(4, scale),
                start_sec = type(r.start_sec) == "number" and r.start_sec == r.start_sec and r.start_sec or 0,
            }
        end
    end

    return table.concat(lines, "\n"), hit_rows
end

return M
