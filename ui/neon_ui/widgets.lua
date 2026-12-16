local mp = require "mp"
local R = require "renderer"

local M = {}

local function resolve_accent(state)
    if state and state.accent_color and state.accent_color ~= "" then
        return state.accent_color
    end
    return R.TOKENS.accent
end

local function clean_clipboard_path(text)
    if not text then
        return ""
    end
    local trimmed = text:match("^%s*(.-)%s*$") or ""
    local unquoted = trimmed:match('^"(.*)"$')
    return unquoted or trimmed
end

function M.render_hud(state, osd_w, osd_h)
    local _ = osd_w
    local _2 = osd_h
    if not state then
        return ""
    end
    local lines = {}
    local accent = resolve_accent(state)
    if state.ab_bypass then
        local badge = "ORIGINAL (SHADERS BYPASSED)"
        local bw = R.estimate_width(badge, 13) + 22
        lines[#lines + 1] = R.draw_round_rect(18, 18, bw, 28, 4, R.TOKENS.panel, "22", accent, 1)
        lines[#lines + 1] = R.draw_text(29, 24, badge, {
            font = R.FONT_MONO,
            size = 13,
            color = accent,
            bold = true,
        })
    elseif state.hud_visible then
        local shader_txt = "none"
        if state.shaders and #state.shaders > 0 then
            shader_txt = table.concat(state.shaders, "+")
        end
        local bpp_txt = state.effective_bpp and string.format("BPP %.2f", state.effective_bpp) or "BPP n/a"
        local text = string.format(
            "%s | %s | %s | %s | %d drops | %s",
            state.hwdec or "sw",
            state.resolution or "0x0",
            shader_txt,
            bpp_txt,
            state.drops or 0,
            state.power or "AC"
        )
        local w = R.estimate_width(text, 12) + 20
        lines[#lines + 1] = R.draw_round_rect(18, 18, w, 26, 4, R.TOKENS.panel, "22", R.TOKENS.border, 1)
        lines[#lines + 1] = R.draw_text(28, 24, text, {
            font = R.FONT_MONO,
            size = 12,
            color = R.TOKENS.text,
        })
    end
    return table.concat(lines, "\n")
end

function M.render_skip_pill(skip, osd_w, osd_h, telemetry)
    if not skip or not skip.active then
        return "", nil
    end
    local accent = resolve_accent(telemetry)
    local label = string.format("%s  [Tab]", skip.label or "Skip")
    local w = R.estimate_width(label, 14) + 28
    local h = 34
    local x = math.max(18, osd_w - w - 24)
    local y = math.max(18, osd_h - h - 78)

    local lines = {
        R.draw_round_rect(x + 2, y + 3, w, h, 6, R.TOKENS.shadow, "66", R.TOKENS.shadow, 0),
        R.draw_round_rect(x, y, w, h, 6, R.TOKENS.panel, "18", accent, 1),
        R.draw_text(x + 14, y + 9, label, {
            font = R.FONT_UI,
            size = 14,
            color = R.TOKENS.text,
            bold = true,
        }),
    }
    return table.concat(lines, "\n"), { x = x, y = y, w = w, h = h }
end

function M.render_idle_hub(entries, selected_idx, osd_w, osd_h, telemetry)
    if telemetry and telemetry.idle_hub == false then
        return "", {}
    end
    local accent = resolve_accent(telemetry)
    local w = math.min(540, math.max(360, math.floor(osd_w * 0.55)))
    local row_h = 42
    local count = entries and #entries or 0
    local h = 58 + (count * row_h) + 46
    local x = math.floor((osd_w - w) / 2)
    local y = math.floor((osd_h - h) / 2)

    local lines = {
        R.draw_round_rect(x + 2, y + 4, w, h, 6, R.TOKENS.shadow, "66", R.TOKENS.shadow, 0),
        R.draw_round_rect(x, y, w, h, 6, R.TOKENS.panel, "22", R.TOKENS.border, 1),
        R.draw_text(x + 16, y + 14, count > 0 and "CONTINUE WATCHING" or "NO RECENT FILES", {
            font = R.FONT_UI,
            size = 13,
            color = R.TOKENS.muted,
            bold = true,
        }),
    }

    local hit_rows = {}
    for i = 1, count do
        local e = entries[i]
        local rx = x + 12
        local ry = y + 44 + ((i - 1) * row_h)
        local rw = w - 24
        local rh = row_h - 6
        local sel = (i == selected_idx)
        local fill = sel and R.TOKENS.selection or R.TOKENS.surface
        lines[#lines + 1] = R.draw_round_rect(rx, ry, rw, rh, 4, fill, "10", fill, 0)
        if sel then
            lines[#lines + 1] = R.draw_round_rect(rx, ry + 3, 3, rh - 6, 1, accent, "00", accent, 0)
        end
        lines[#lines + 1] = R.draw_text(rx + 12, ry + 6, R.utf8_truncate(e.title or e.path, 52), {
            font = R.FONT_UI,
            size = 14,
            color = R.TOKENS.text,
            bold = sel,
        })
        local bar_w = rw - 24
        local pct = math.max(0, math.min(1, e.progress or 0))
        lines[#lines + 1] = R.draw_round_rect(rx + 12, ry + rh - 6, bar_w, 3, 1, R.TOKENS.border, "00", R.TOKENS.border, 0)
        if pct > 0.01 then
            lines[#lines + 1] = R.draw_round_rect(rx + 12, ry + rh - 6, math.floor(bar_w * pct), 3, 1, accent, "00", accent, 0)
        end
        hit_rows[i] = {
            x = rx,
            y = ry,
            w = rw,
            h = rh,
            action = function()
                if e.time_pos and e.time_pos > 5 then
                    mp.command_native({
                        name = "loadfile",
                        url = e.path,
                        flags = "replace",
                        options = { start = tostring(e.time_pos) },
                    })
                else
                    mp.commandv("loadfile", e.path, "replace")
                end
            end,
        }
    end

    local btn_y = y + 48 + (count * row_h)
    local btn_rect = { x = x + 12, y = btn_y, w = w - 24, h = 32 }
    local btn_sel = (selected_idx == count + 1)
    lines[#lines + 1] = R.draw_round_rect(
        btn_rect.x, btn_rect.y, btn_rect.w, btn_rect.h, 4,
        btn_sel and R.TOKENS.selection or R.TOKENS.surface,
        "10", R.TOKENS.border, 1
    )
    lines[#lines + 1] = R.draw_text(btn_rect.x + (btn_rect.w / 2), btn_rect.y + 8, "Play from Clipboard", {
        font = R.FONT_UI,
        size = 14,
        color = R.TOKENS.text,
        align = 8,
        bold = btn_sel,
    })
    hit_rows[count + 1] = {
        x = btn_rect.x,
        y = btn_rect.y,
        w = btn_rect.w,
        h = btn_rect.h,
        action = function()
            local clip = clean_clipboard_path(mp.get_property("clipboard/text"))
            if clip ~= "" then
                mp.commandv("loadfile", clip, "replace")
            else
                mp.osd_message("Clipboard is empty", 1.5)
            end
        end,
    }

    return table.concat(lines, "\n"), hit_rows
end

function M.render_search_overlay(query, search_state, selected_idx, osd_w, osd_h, telemetry)
    local accent = resolve_accent(telemetry)
    local w = math.min(580, math.max(380, math.floor(osd_w * 0.6)))
    local results = (search_state and search_state.results) or {}
    local rows = math.min(10, #results)
    local row_h = 32
    local h = 76 + (math.max(1, rows) * row_h)
    local x = math.floor((osd_w - w) / 2)
    local y = math.max(40, math.floor(osd_h * 0.16))

    local lines = {
        R.draw_round_rect(x + 2, y + 4, w, h, 6, R.TOKENS.shadow, "66", R.TOKENS.shadow, 0),
        R.draw_round_rect(x, y, w, h, 6, R.TOKENS.panel, "18", R.TOKENS.border, 1),
        R.draw_round_rect(x + 12, y + 12, w - 24, 34, 4, R.TOKENS.surface, "00", accent, 1),
        R.draw_text(x + 22, y + 20, "Search: " .. (query or "") .. "_", {
            font = R.FONT_UI,
            size = 15,
            color = R.TOKENS.text,
        }),
    }

    local hit_rows = {}
    if #results == 0 then
        local status = (search_state and search_state.status) or "Type to search dialogue"
        if status == "ready" then status = "No matching lines" end
        lines[#lines + 1] = R.draw_text(x + 20, y + 60, status, {
            font = R.FONT_UI,
            size = 14,
            color = R.TOKENS.muted,
        })
    else
        for i = 1, rows do
            local r = results[i]
            local rx = x + 12
            local ry = y + 56 + ((i - 1) * row_h)
            local rw = w - 24
            local rh = row_h - 4
            local sel = (i == selected_idx)
            lines[#lines + 1] = R.draw_round_rect(
                rx, ry, rw, rh, 4,
                sel and R.TOKENS.selection or R.TOKENS.surface,
                "10", R.TOKENS.surface, 0
            )
            if sel then
                lines[#lines + 1] = R.draw_round_rect(rx, ry + 3, 3, rh - 6, 1, accent, "00", accent, 0)
            end
            lines[#lines + 1] = R.draw_text(rx + 12, ry + 6, r.timestamp_str or "00:00", {
                font = R.FONT_MONO,
                size = 13,
                color = accent,
            })
            lines[#lines + 1] = R.draw_text(rx + 78, ry + 6, R.utf8_truncate(r.snippet or "", 54), {
                font = R.FONT_UI,
                size = 14,
                color = R.TOKENS.text,
            })
            hit_rows[i] = {
                x = rx,
                y = ry,
                w = rw,
                h = rh,
                start_sec = r.start_sec or 0,
            }
        end
    end

    return table.concat(lines, "\n"), hit_rows
end

return M
