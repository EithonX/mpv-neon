local assdraw = require "mp.assdraw"

local M = {}

M.TOKENS = {
    panel = "#121214",
    surface = "#1A1A1E",
    hover = "#24242A",
    selection = "#2B211A",
    border = "#2C2C34",
    text = "#F3F3F5",
    muted = "#A3A3AD",
    accent = "#FF8232",
    shadow = "#08080A",
}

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
    return trimmed:match('^"(.*)"$') or trimmed
end

function M.hex_to_bgr(hex)
    local h = tostring(hex or "#FFFFFF"):gsub("^#", "")
    if #h ~= 6 then
        return "FFFFFF"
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
    local min_y = math.min(parent_rect.y, child_rect.y)
    local max_y = math.max(parent_rect.y + parent_rect.h, child_rect.y + child_rect.h)
    return px >= min_x and px <= max_x and py >= min_y and py <= max_y
end

function M.point_in_rect(px, py, rect)
    if not rect then
        return false
    end
    return px >= rect.x and px <= (rect.x + rect.w) and py >= rect.y and py <= (rect.y + rect.h)
end

function M.render_panel(panel, accent_hex, marquee_offset)
    local lines = {}
    local accent = accent_hex or M.TOKENS.accent
    local x, y, w, h = panel.x, panel.y, panel.w, panel.h
    local row_h = panel.row_h or 30
    local pad = panel.pad or 8
    local header_h = panel.title and 30 or 0

    lines[#lines + 1] = M.draw_round_rect(x + 2, y + 4, w, h, 6, M.TOKENS.shadow, "66", M.TOKENS.shadow, 0)
    lines[#lines + 1] = M.draw_round_rect(x, y, w, h, 6, M.TOKENS.panel, "22", M.TOKENS.border, 1)

    if panel.title then
        lines[#lines + 1] = M.draw_text(x + pad + 4, y + pad, panel.title, {
            font = M.FONT_UI,
            size = 13,
            color = M.TOKENS.muted,
            bold = true,
        })
        local items = panel.items or {}
        if #items > (panel.max_rows or 10) then
            lines[#lines + 1] = M.draw_text(x + w - pad - 4, y + pad, string.format("%d/%d", panel.selected or 1, #items), {
                font = M.FONT_MONO,
                size = 11,
                color = M.TOKENS.muted,
                align = 9,
            })
        end
    end

    local start_idx = panel.scroll or 1
    local max_rows = panel.max_rows or 10
    local items = panel.items or {}
    local visible_end = math.min(#items, start_idx + max_rows - 1)
    local max_chars = math.max(12, math.floor((w - 110) / 8.5))

    for i = start_idx, visible_end do
        local item = items[i]
        local row_idx = i - start_idx
        local ry = y + pad + header_h + (row_idx * row_h)
        local rx = x + pad
        local rw = w - (pad * 2)
        local rh = row_h - 3

        local is_selected = (i == panel.selected)
        local is_hovered = (i == panel.hovered)

        if item.kind == "separator" then
            lines[#lines + 1] = M.draw_round_rect(rx + 4, ry + math.floor(rh / 2), rw - 8, 1, 0, M.TOKENS.border, "40", M.TOKENS.border, 0)
        else
            local fill = M.TOKENS.surface
            if is_selected then
                fill = M.TOKENS.selection
            elseif is_hovered then
                fill = M.TOKENS.hover
            end
            lines[#lines + 1] = M.draw_round_rect(rx, ry, rw, rh, 4, fill, "10", fill, 0)

            if is_selected then
                lines[#lines + 1] = M.draw_round_rect(rx, ry + 3, 3, rh - 6, 1, accent, "00", accent, 0)
            end

            local label = item.label or ""
            if is_selected and #M.utf8_chars(label) > max_chars then
                label = M.marquee_slice(label, max_chars, marquee_offset)
            else
                label = M.utf8_truncate(label, max_chars)
            end

            local label_col = item.disabled and M.TOKENS.muted or M.TOKENS.text
            lines[#lines + 1] = M.draw_text(rx + 12, ry + 5, label, {
                font = M.FONT_UI,
                size = 15,
                color = label_col,
                bold = is_selected,
            })

            local right_x = rx + rw - 10
            if item.submenu then
                lines[#lines + 1] = M.draw_text(right_x, ry + 5, ">", {
                    font = M.FONT_MONO,
                    size = 14,
                    color = is_selected and accent or M.TOKENS.muted,
                    align = 9,
                })
                right_x = right_x - 16
            end

            if item.pill and item.pill ~= "" then
                local pill_w = M.estimate_width(item.pill, 11) + 12
                local px = right_x - pill_w
                local pill_fill = item.pill_active and accent or M.TOKENS.border
                local pill_text = item.pill_active and M.TOKENS.panel or M.TOKENS.text
                lines[#lines + 1] = M.draw_round_rect(px, ry + 5, pill_w, rh - 10, 3, pill_fill, "00", pill_fill, 0)
                lines[#lines + 1] = M.draw_text(px + (pill_w / 2), ry + 6, item.pill, {
                    font = M.FONT_MONO,
                    size = 11,
                    color = pill_text,
                    align = 8,
                    bold = true,
                })
            elseif item.value and item.value ~= "" then
                lines[#lines + 1] = M.draw_text(right_x, ry + 6, M.utf8_truncate(item.value, 22), {
                    font = M.FONT_MONO,
                    size = 13,
                    color = M.TOKENS.muted,
                    align = 9,
                })
            end
        end
    end

    return table.concat(lines, "\n")
end

return M
