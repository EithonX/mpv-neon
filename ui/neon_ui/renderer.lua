local assdraw = require "mp.assdraw"

local M = {}

M.TOKENS = {
    panel = "#121214",
    surface = "#1A1A1E",
    hover = "#1F1F24",
    selection = "#24242A",
    backdrop = "#0B0B0D",
    border = "#2C2C34",
    text = "#F3F3F5",
    muted = "#A3A3AD",
    accent = "#FF8232",
    shadow = "#08080A",
}

-- Design sizes target a 1080p OSD.
function M.scale_for(osd_h)
    local scale = (osd_h or 1080) / 1080
    if scale < 0.75 then return 0.75 end
    if scale > 1.6 then return 1.6 end
    return scale
end

function M.scaled(value, scale)
    return math.max(1, math.floor(value * (scale or 1) + 0.5))
end

M.FONT_UI = "Inter"
M.FONT_MONO = "JetBrains Mono"

local width_cache = {}
local width_cache_count = 0
local WIDTH_CACHE_LIMIT = 4096

function M.clean_clipboard_path(text)
    if not text then
        return ""
    end
    local trimmed = text:match("^%s*(.-)%s*$") or ""
    trimmed = trimmed:match('^"(.*)"$') or trimmed:match("^'(.*)'$") or trimmed
    if trimmed:sub(1, 7) == "file://" then
        local path = trimmed:sub(8)
        if path:sub(1, 10) == "localhost/" then path = path:sub(10) end
        path = path:gsub("%%(%x%x)", function(h) return string.char(tonumber(h, 16)) end)
        return path
    end
    return trimmed
end

function M.hex_to_bgr(hex)
    local h = tostring(hex or "#FFFFFF"):gsub("^#", "")
    if #h ~= 6 or h:match("[^%x]") then
        return "3282FF"
    end
    local r = h:sub(1, 2)
    local g = h:sub(3, 4)
    local b = h:sub(5, 6)
    return (b .. g .. r):upper()
end

function M.ass_escape(str)
    local s = tostring(str or "")
    s = s:gsub("\\", "\\\\")
    s = s:gsub("{", "\\{")
    s = s:gsub("}", "\\}")
    s = s:gsub("\r", "")
    s = s:gsub("\n", " ")
    return s
end

-- Iterates UTF-8 codepoints without splitting multi-byte characters.
function M.utf8_chars(str)
    local chars = {}
    local s = tostring(str or "")
    local i = 1
    local len = #s
    while i <= len do
        local b = s:byte(i)
        local step = 1
        if b >= 0xF0 then
            step = 4
        elseif b >= 0xE0 then
            step = 3
        elseif b >= 0xC0 then
            step = 2
        end
        chars[#chars + 1] = s:sub(i, math.min(i + step - 1, len))
        i = i + step
    end
    return chars
end

function M.utf8_truncate(str, max_chars)
    local chars = M.utf8_chars(str)
    if #chars <= max_chars then
        return str
    end
    if max_chars <= 3 then
        return table.concat(chars, "", 1, math.max(1, max_chars))
    end
    return table.concat(chars, "", 1, max_chars - 1) .. "..."
end

function M.marquee_slice(str, max_chars, offset)
    local chars = M.utf8_chars(str)
    if #chars <= max_chars then
        return str
    end
    local gap = { " ", " ", " ", " ", " ", " " }
    local ring = {}
    for i = 1, #chars do
        ring[#ring + 1] = chars[i]
    end
    for i = 1, #gap do
        ring[#ring + 1] = gap[i]
    end
    local n = #ring
    local start_idx = (math.floor(offset or 0) % n) + 1
    local out = {}
    for k = 0, max_chars - 1 do
        out[#out + 1] = ring[((start_idx + k - 1) % n) + 1]
    end
    return table.concat(out)
end

function M.estimate_width(str, font_size)
    local key = tostring(font_size) .. ":" .. tostring(str)
    local cached = width_cache[key]
    if cached then
        return cached
    end
    if width_cache_count >= WIDTH_CACHE_LIMIT then
        width_cache = {}
        width_cache_count = 0
    end
    local chars = M.utf8_chars(str)
    local units = 0
    for i = 1, #chars do
        local c = chars[i]
        if #c > 1 then
            units = units + 0.95
        elseif c:match("[%l%d%s%.,:;!|']") then
            units = units + 0.52
        else
            units = units + 0.62
        end
    end
    local w = math.ceil(units * (font_size or 16))
    width_cache[key] = w
    width_cache_count = width_cache_count + 1
    return w
end

function M.draw_round_rect(x, y, w, h, r, fill_hex, alpha_hex, border_hex, border_px)
    local a = assdraw.ass_new()
    a:new_event()
    a:an(7)
    a:pos(0, 0)
    local b_px = border_px or 0
    local b_col = M.hex_to_bgr(border_hex or M.TOKENS.border)
    local f_col = M.hex_to_bgr(fill_hex or M.TOKENS.panel)
    local alpha = alpha_hex or "00"
    a:append(string.format(
        "{\\bord%.1f\\shad0\\1c&H%s&\\1a&H%s&\\3c&H%s&\\3a&H00&}",
        b_px, f_col, alpha, b_col
    ))
    a:draw_start()
    a:round_rect_cw(x, y, x + w, y + h, r or 6)
    a:draw_stop()
    return a.text
end

function M.draw_text(x, y, text, opts)
    opts = opts or {}
    local font = opts.font or M.FONT_UI
    local size = opts.size or 16
    local color = M.hex_to_bgr(opts.color or M.TOKENS.text)
    local align = opts.align or 7
    local bold = opts.bold and 1 or 0
    local alpha = opts.alpha or "00"
    return string.format(
        "{\\an%d\\pos(%.1f,%.1f)\\fn%s\\fs%d\\b%d\\bord0\\shad0\\1c&H%s&\\1a&H%s&}%s",
        align, x, y, font, size, bold, color, alpha, M.ass_escape(text)
    )
end

function M.point_in_corridor(px, py, parent_rect, child_rect)
    if not parent_rect or not child_rect then
        return false
    end
    local left, right = parent_rect, child_rect
    if child_rect.x < parent_rect.x then
        left, right = child_rect, parent_rect
    end
    local min_x = left.x + left.w
    local max_x = right.x
    if min_x > max_x then
        return false
    end
    local slack = 28
    local min_y = math.min(parent_rect.y, child_rect.y) - slack
    local max_y = math.max(parent_rect.y + parent_rect.h, child_rect.y + child_rect.h) + slack
    return px >= min_x and px <= max_x and py >= min_y and py <= max_y
end

function M.point_in_rect(px, py, rect)
    if not rect then
        return false
    end
    return px >= rect.x and px <= (rect.x + rect.w) and py >= rect.y and py <= (rect.y + rect.h)
end

-- Drawn, not a glyph: fallback fonts render the checkmark inconsistently.
function M.draw_check(x, y, size, color_hex)
    local a = assdraw.ass_new()
    a:new_event()
    a:an(7)
    a:pos(0, 0)
    a:append(string.format("{\\bord0\\shad0\\1c&H%s&\\1a&H00&}", M.hex_to_bgr(color_hex or M.TOKENS.text)))
    a:draw_start()
    local w = size
    a:move_to(x, y + w * 0.55)
    a:line_to(x + w * 0.38, y + w * 0.9)
    a:line_to(x + w, y + w * 0.1)
    a:line_to(x + w * 0.82, y)
    a:line_to(x + w * 0.38, y + w * 0.62)
    a:line_to(x + w * 0.12, y + w * 0.4)
    a:draw_stop()
    return a.text
end

function M.render_panel(panel, accent_hex, marquee_offset)
    local lines = {}
    local scale = panel.scale or 1
    local x, y, w, h = panel.x, panel.y, panel.w, panel.h
    local row_h = panel.row_h or M.scaled(44, scale)
    local pad = panel.pad or M.scaled(10, scale)
    local header_h = panel.header_h or (panel.title and M.scaled(40, scale) or 0)
    local font_item = M.scaled(17, scale)
    local font_value = M.scaled(13, scale)
    local font_title = M.scaled(15, scale)

    lines[#lines + 1] = M.draw_round_rect(x, y + 4, w, h, 8, M.TOKENS.shadow, "66", M.TOKENS.shadow, 0)
    lines[#lines + 1] = M.draw_round_rect(x, y, w, h, 8, M.TOKENS.panel, "10", M.TOKENS.border, 1)

    local items = panel.items or {}
    if panel.title then
        lines[#lines + 1] = M.draw_text(x + pad + M.scaled(8, scale), y + pad + M.scaled(2, scale), panel.title, {
            font = M.FONT_UI,
            size = font_title,
            color = M.TOKENS.muted,
            bold = true,
        })
        if #items > (panel.max_rows or 10) then
            lines[#lines + 1] = M.draw_text(x + w - pad - M.scaled(8, scale), y + pad + M.scaled(4, scale),
                string.format("%d/%d", panel.selected or 1, #items), {
                    font = M.FONT_MONO,
                    size = font_value,
                    color = M.TOKENS.muted,
                    align = 9,
                })
        end
    end

    local start_idx = panel.scroll or 1
    local max_rows = panel.max_rows or 10
    local visible_end = math.min(#items, start_idx + max_rows - 1)

    for i = start_idx, visible_end do
        local item = items[i]
        local row_idx = i - start_idx
        local ry = y + pad + header_h + (row_idx * row_h)
        local rx = x + pad
        local rw = w - (pad * 2)
        local rh = row_h - M.scaled(2, scale)
        local is_selected = (i == panel.selected)
        local is_hovered = (i == panel.hovered)

        if item.kind == "separator" then
            lines[#lines + 1] = M.draw_round_rect(rx + M.scaled(8, scale), ry + math.floor(rh / 2),
                rw - M.scaled(16, scale), 1, 0, M.TOKENS.border, "40", M.TOKENS.border, 0)
        else
            if is_selected or is_hovered then
                local fill = is_selected and M.TOKENS.selection or M.TOKENS.hover
                lines[#lines + 1] = M.draw_round_rect(rx, ry, rw, rh, 6, fill, "00", fill, 0)
            end

            local checked = item.checked or item.pill_active
            local label_x = rx + M.scaled(16, scale)
            if checked then
                lines[#lines + 1] = M.draw_check(label_x, ry + math.floor((rh - font_item) / 2),
                    font_item, M.TOKENS.text)
                label_x = label_x + M.scaled(24, scale)
            end

            local right_w = M.scaled(14, scale)
            if item.submenu then right_w = right_w + M.scaled(20, scale) end
            if item.value and item.value ~= "" and item.kind ~= "slider" then
                right_w = right_w + M.estimate_width(item.value, font_value) + M.scaled(12, scale)
            end
            if item.kind == "slider" then
                right_w = right_w + M.scaled(170, scale)
            end
            local avail = math.max(M.scaled(40, scale), rw - (label_x - rx) - right_w)
            local max_chars = math.max(6, math.floor(avail / (font_item * 0.55)))
            local label = item.label or ""
            if is_selected and #M.utf8_chars(label) > max_chars then
                label = M.marquee_slice(label, max_chars, marquee_offset)
            else
                label = M.utf8_truncate(label, max_chars)
            end
            lines[#lines + 1] = M.draw_text(label_x, ry + math.floor((rh - font_item) / 2), label, {
                font = M.FONT_UI,
                size = font_item,
                color = item.disabled and M.TOKENS.muted or M.TOKENS.text,
                bold = is_selected,
            })

            local right_x = rx + rw - M.scaled(16, scale)
            if item.submenu then
                lines[#lines + 1] = M.draw_text(right_x, ry + math.floor((rh - font_item) / 2), "›", {
                    font = M.FONT_UI, size = font_item, color = M.TOKENS.muted, align = 9,
                })
                right_x = right_x - M.scaled(20, scale)
            end

            if item.kind == "slider" then
                local track_w = M.scaled(120, scale)
                local track_x = right_x - M.scaled(50, scale) - track_w
                local track_y = ry + math.floor(rh / 2)
                local frac = math.max(0, math.min(1, item.slider_value or 0))
                item._track_x, item._track_w = track_x, track_w
                lines[#lines + 1] = M.draw_round_rect(track_x, track_y - 2, track_w, 4, 2,
                    M.TOKENS.border, "00", M.TOKENS.border, 0)
                if frac > 0 then
                    lines[#lines + 1] = M.draw_round_rect(track_x, track_y - 2, math.floor(track_w * frac), 4, 2,
                        M.TOKENS.text, "00", M.TOKENS.text, 0)
                end
                local knob_x = track_x + math.floor(track_w * frac)
                local knob_r = M.scaled(6, scale)
                lines[#lines + 1] = M.draw_round_rect(knob_x - knob_r, track_y - knob_r, knob_r * 2, knob_r * 2,
                    knob_r, M.TOKENS.text, "00", M.TOKENS.text, 0)
                if item.value then
                    lines[#lines + 1] = M.draw_text(right_x, ry + math.floor((rh - font_value) / 2), item.value, {
                        font = M.FONT_MONO, size = font_value, color = M.TOKENS.muted, align = 9,
                    })
                end
            elseif item.value and item.value ~= "" then
                lines[#lines + 1] = M.draw_text(right_x, ry + math.floor((rh - font_value) / 2), item.value, {
                    font = M.FONT_MONO, size = font_value, color = M.TOKENS.muted, align = 9,
                })
            end
        end
    end

    return table.concat(lines, "\n")
end

return M
