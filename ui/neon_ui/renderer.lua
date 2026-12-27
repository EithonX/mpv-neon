local assdraw = require "mp.assdraw"
local mp = require "mp"
local T = require "neon_i18n"

local M = {}

-- mpv Lua accepts seconds, unlike the input command and C plugin.
-- Invalid durations fail back to a short notice rather than a stuck overlay.
function M.notice(text, seconds)
    if type(text) ~= "string" or text == "" then return end
    if type(seconds) ~= "number" or seconds ~= seconds or seconds < 0.5 or seconds > 6 then
        seconds = 1.5
    end
    mp.osd_message(text, seconds)
end

M.TOKENS = {
    panel = "#121214",
    surface = "#1A1A1E",
    hover = "#1F1F24",
    selection = "#24242A",
    backdrop = "#0B0B0D",
    border = "#2C2C34",
    text = "#F3F3F5",
    muted = "#A3A3AD",
    value = "#C9C9D1",
    accent = "#FF8232",
    shadow = "#08080A",
}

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

local function plain_http_url(url)
    local authority=url:match("^[%a]+://([^/?#]+)")
    if not authority or authority:find("[%s%%@\\]") then return false end
    local host,suffix
    if authority:sub(1,1)=="[" then
        host,suffix=authority:match("^%[([%x:.]+)%](.*)$")
        if not host or not host:find(":",1,true) then return false end
    else
        host,suffix=authority:match("^([%w%.%-%_\128-\255]+)(.*)$")
        if not host then return false end
    end
    if suffix=="" then return true end
    local port=suffix:match("^:(%d+)$")
    return port~=nil and (tonumber(port) or math.huge)<=65535
end

function M.clean_clipboard_path(text, windows, explicit_entry)
    if type(text) ~= "string" then return "" end
    if windows == nil then windows = package.config:sub(1,1) == "\\" end
    local trimmed = text:match("^%s*(.-)%s*$") or ""
    trimmed = trimmed:match('^"(.*)"$') or trimmed:match("^'(.*)'$") or trimmed
    if trimmed:find("%c") then return "" end
    local function unc(path)
        return path:match("^[\\/][\\/]") ~= nil
    end
    if trimmed:sub(1,5):lower()=="file:" then
        if trimmed:sub(1,7):lower()~="file://" then return "", "remote" end
        local host,path = trimmed:sub(8):match("^([^/]*)(/.*)$")
        if not path then return "" end
        if host~="" and host:lower()~="localhost" then return "", "remote" end
        path=path:gsub("%%(%x%x)",function(hex) return string.char(tonumber(hex,16)) end)
        if unc(path) then return "", "remote" end
        if windows and path:match("^/[a-zA-Z]:/") then path=path:sub(2) end
        return path:find("%c") and "" or path
    end
    if explicit_entry then return trimmed end
    if (windows and unc(trimmed)) or trimmed:sub(1,6):lower()=="smb://" then return "", "remote" end
    if trimmed=="-" then return "", "explicit" end
    local scheme=trimmed:match("^([%w+%.%-%_]+)://") or trimmed:match("^([%a][%w+%.%-]*):")
    if scheme and not (windows and #scheme==1 and trimmed:sub(2,4)~="://") then
        scheme=scheme:lower()
        if (scheme~="http" and scheme~="https") or not plain_http_url(trimmed) then
            return "", "explicit"
        end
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
    local s = tostring(str or ""):gsub("[%z\1-\31\127]", " ")
    -- libass treats \N, \n and \h as controls even after a literal backslash.
    -- Match mpv's escape-ass command without a native call for every OSD row.
    return (s:gsub("\\", "\\\226\129\160"):gsub("{", "\\{"))
end

local function extender(code)
    return code >= 0x300 and code <= 0x36f or code >= 0x900 and code <= 0x903
        or code >= 0x93a and code <= 0x94f or code >= 0x951 and code <= 0x957
        or code >= 0x981 and code <= 0x983 or code == 0x9bc or code >= 0x9be and code <= 0x9cd
        or code == 0x9d7 or code == 0x200d or code == 0x200c or code == 0xfe0f
        or code >= 0x1f3fb and code <= 0x1f3ff
end

function M.utf8_chars(str)
    local chars = {}
    local s = tostring(str or "")
    local i = 1
    local len = #s
    local join = false
    while i <= len do
        local b = s:byte(i)
        local step, code = 1,b
        if b >= 0xC2 and b <= 0xDF then
            step = 2
        elseif b >= 0xE0 and b <= 0xEF then
            step = 3
        elseif b >= 0xF0 and b <= 0xF4 then
            step = 4
        end
        if step > 1 then
            local valid = i + step - 1 <= len
            code = b % (2 ^ (8 - step))
            for j = i + 1, i + step - 1 do
                local cb = s:byte(j)
                if not cb or cb < 0x80 or cb > 0xBF then
                    valid = false
                    break
                end
                code = code * 64 + (cb - 0x80)
            end
            local floor = ({ [2] = 0x80, [3] = 0x800, [4] = 0x10000 })[step]
            if not valid or code < floor or code > 0x10FFFF
                or (code >= 0xD800 and code <= 0xDFFF) then
                step = 1
            end
        end
        local part = s:sub(i, i + step - 1)
        if #chars > 0 and (join or extender(code)) and #chars[#chars]<64 then
            chars[#chars] = chars[#chars] .. part
        else
            chars[#chars + 1] = part
        end
        join = code == 0x94d or code == 0x9cd or code == 0x200d
        i = i + step
    end
    return chars
end

function M.utf8_truncate(str, max_chars)
    local chars = M.utf8_chars(str)
    if #chars <= max_chars then
        return str
    end
    if max_chars <= 0 then return "" end
    if max_chars == 1 then return "…" end
    return table.concat(chars, "", 1, max_chars - 1) .. "…"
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

local function char_units(c)
    if #c > 1 or c:match("[MW@%%]") then return 1 end
    if c == "m" then return 0.9 end
    if c:match("[w&QO]") then return 0.8 end
    if c:match("[ilI%.,:;!|']") then return 0.35 end
    if c:match("[%u]") then return 0.76 end
    if c:match("[%d]") then return 0.63 end
    return 0.6
end

local function starts_rtl(str)
    for _, c in ipairs(M.utf8_chars(str)) do
        local b = c:byte(1)
        if b >= 0xD6 and b <= 0xDB then return true end
        if c:match("[%a]") then return false end
    end
    return false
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
        units = units + char_units(chars[i])
    end
    local w = math.ceil(units * (font_size or 16))
    width_cache[key] = w
    width_cache_count = width_cache_count + 1
    return w
end

function M.fit_text(str, font_size, width, from_end)
    str = tostring(str or "")
    if width <= 0 then return "" end
    if M.estimate_width(str, font_size) <= width then return str end
    local remaining = width - font_size
    if remaining < 0 then return "" end
    local chars = M.utf8_chars(str)
    local count = 0
    for i = 1, #chars do
        local c = chars[from_end and (#chars - i + 1) or i]
        remaining = remaining - char_units(c) * font_size
        if remaining < 0 then break end
        count = i
    end
    if from_end then
        return "…" .. table.concat(chars, "", #chars - count + 1)
    end
    if starts_rtl(str) then
        return "…" .. table.concat(chars, "", 1, count)
    end
    return table.concat(chars, "", 1, count) .. "…"
end

function M.marquee_fit(str, font_size, width, offset)
    local chars = M.utf8_chars(str)
    local ring = {}
    for i = 1, #chars do ring[#ring + 1] = chars[i] end
    for _ = 1, 6 do ring[#ring + 1] = " " end
    local n = #ring
    local start_idx = (math.floor(offset or 0) % n) + 1
    local out, used = {}, 0
    for k = 0, n - 1 do
        local c = ring[((start_idx + k - 1) % n) + 1]
        local w = char_units(c) * font_size
        if used + w > width then break end
        used = used + w
        out[#out + 1] = c
    end
    return table.concat(out)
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
    local clip = opts.clip and string.format("\\clip(%d,%d,%d,%d)",
        opts.clip[1], opts.clip[2], opts.clip[3], opts.clip[4]) or ""
    return string.format(
        "{\\an%d\\pos(%.1f,%.1f)\\fn%s\\fs%d\\b%d\\bord0\\shad0\\1c&H%s&\\1a&H%s&%s}%s",
        align, x, y, font, size, bold, color, alpha, clip, M.ass_escape(text)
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

function M.back_rect(panel)
    if not panel.back or not panel.title then return nil end
    local pad = panel.pad or M.scaled(10, panel.scale)
    local height = panel.header_h or M.scaled(40, panel.scale)
    return {x=panel.x + pad, y=panel.y + pad, w=M.scaled(32, panel.scale), h=height}
end

function M.render_panel(panel, accent_hex, marquee_offset)
    local lines = {}
    local scale = panel.scale or 1
    local x, y, w, h = panel.x, panel.y, panel.w, panel.h
    local row_h = panel.row_h or M.scaled(44, scale)
    local pad = panel.pad or M.scaled(10, scale)
    local header_h = panel.header_h or (panel.title and M.scaled(40, scale) or 0)
    local font_item = M.scaled(19, scale)
    local font_value = M.scaled(17, scale)
    local font_title = M.scaled(17, scale)

    lines[#lines + 1] = M.draw_round_rect(x, y + 4, w, h, 8, M.TOKENS.shadow, "66", M.TOKENS.shadow, 0)
    lines[#lines + 1] = M.draw_round_rect(x, y, w, h, 8, M.TOKENS.panel, "00", M.TOKENS.border, 1)

    local items = panel.items or {}
    if panel.title then
        local count_txt = nil
        if #items > (panel.max_rows or 10) then
            if panel.selected == 0 then
                local first = panel.scroll or 1
                count_txt = string.format("%d–%d/%d", first, math.min(#items, first + (panel.max_rows or 10) - 1), #items)
            else
                count_txt = string.format("%d/%d", panel.selected or 1, #items)
            end
        end
        local count_w = count_txt and (M.estimate_width(count_txt, font_value) + M.scaled(12, scale)) or 0
        local title_x = x + pad + M.scaled(8, scale)
        local back = M.back_rect(panel)
        if back then
            lines[#lines + 1] = M.draw_text(back.x + M.scaled(14,scale), back.y + M.scaled(1,scale), "‹", {
                size=M.scaled(26,scale), color=M.TOKENS.text, align=8,
            })
            title_x = back.x + back.w + M.scaled(3,scale)
        end
        local title_w = math.max(0, x + w - pad - M.scaled(8, scale) - count_w - title_x)
        lines[#lines + 1] = M.draw_text(title_x, y + pad + M.scaled(2, scale),
            M.fit_text(panel.title, font_title, title_w), {
            font = M.FONT_UI,
            size = font_title,
            color = M.TOKENS.muted,
            bold = true,
            clip = { title_x, y, title_x + title_w, y + pad + header_h },
        })
        if count_txt then
            lines[#lines + 1] = M.draw_text(x + w - pad - M.scaled(8, scale), y + pad + M.scaled(4, scale),
                count_txt, {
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
                if is_selected and accent_hex then
                    lines[#lines + 1] = M.draw_round_rect(rx + 2, ry + M.scaled(9, scale),
                        M.scaled(3, scale), rh - M.scaled(18, scale), 1, accent_hex, "00", accent_hex, 0)
                end
            end

            local checked = item.checked or item.pill_active
            local label_x = rx + M.scaled(16, scale)
            local marker_size = M.scaled(12, scale)
            if item.queue_id then
                if checked then
                    lines[#lines + 1] = M.draw_check(label_x, ry + math.floor((rh-marker_size)/2),
                        marker_size, M.TOKENS.text)
                end
                label_x = label_x + M.scaled(20, scale)
            end

            local right_x = rx + rw - M.scaled(16, scale)
            local arrow_w = item.submenu and M.scaled(20, scale) or 0
            local marker_x = right_x - arrow_w
            local marker_w = 0
            if item.toggle ~= nil and not item.disabled then
                local status = item.toggle and T("On") or T("Off")
                marker_w = math.max(M.estimate_width(T("On"), font_value), M.estimate_width(T("Off"), font_value))
                    + M.scaled(10, scale)
                lines[#lines + 1] = M.draw_text(marker_x, ry + math.floor((rh-font_value)/2), status, {
                    size=font_value, color=item.toggle and M.TOKENS.text or M.TOKENS.muted, align=9,
                })
            elseif item.toggle == nil and not item.queue_id and (item.checked ~= nil or item.pill_active ~= nil) then
                marker_w = marker_size + M.scaled(10,scale)
                if checked then
                    lines[#lines + 1] = M.draw_check(marker_x-marker_size, ry + math.floor((rh-marker_size)/2),
                        marker_size, M.TOKENS.text)
                end
            end
            local value_x = marker_x - marker_w
            local value = M.fit_text(item.value, font_value, math.max(0, math.floor(rw * 0.46) - marker_w))
            local value_w = value ~= "" and M.estimate_width(value, font_value) + M.scaled(10, scale) or 0
            local track_w = item.kind == "slider" and math.min(M.scaled(120, scale), math.floor(rw * 0.38)) or 0
            local track_x = value_x - value_w - track_w
            local label_end = track_x - M.scaled(8, scale)
            local avail = math.max(0, label_end - label_x)
            item._label_width = avail
            local label = item.label or ""
            if is_selected and M.estimate_width(label, font_item) > avail then
                label = M.marquee_fit(label, font_item, avail, marquee_offset)
            else
                label = M.fit_text(label, font_item, avail, item.label_tail)
            end
            if avail > 0 then
                lines[#lines + 1] = M.draw_text(label_x, ry + math.floor((rh - font_item) / 2), label, {
                    font = M.FONT_UI,
                    size = font_item,
                    color = item.disabled and M.TOKENS.muted or M.TOKENS.text,
                    bold = is_selected,
                    clip = { label_x, ry, label_end, ry + rh },
                })
            end

            if item.submenu then
                lines[#lines + 1] = M.draw_text(right_x, ry + math.floor((rh - font_item) / 2), "›", {
                    font = M.FONT_UI, size = font_item, color = M.TOKENS.muted, align = 9,
                })
            end

            if item.kind == "slider" then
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
                if value ~= "" then
                    lines[#lines + 1] = M.draw_text(value_x, ry + math.floor((rh - font_value) / 2), value, {
                        font = M.FONT_UI, size = font_value, color = M.TOKENS.value, align = 9,
                        clip = { value_x - value_w, ry, value_x, ry + rh },
                    })
                end
            elseif value ~= "" then
                lines[#lines + 1] = M.draw_text(value_x, ry + math.floor((rh - font_value) / 2), value, {
                    font = M.FONT_UI, size = font_value, color = M.TOKENS.value, align = 9,
                    clip = { value_x - value_w, ry, value_x, ry + rh },
                })
            end
        end
    end

    if #items > max_rows then
        local track_y = y + pad + header_h
        local track_h = max_rows * row_h
        local thumb_h = math.max(M.scaled(18, scale), math.floor(track_h * max_rows / #items))
        local span = math.max(1, #items - max_rows)
        local thumb_y = track_y + math.floor((track_h - thumb_h) * math.min(1, math.max(0, (start_idx - 1) / span)))
        lines[#lines + 1] = M.draw_round_rect(x + w - M.scaled(5, scale), thumb_y,
            M.scaled(3, scale), thumb_h, 1, M.TOKENS.muted, "80", M.TOKENS.muted, 0)
    end

    return table.concat(lines, "\n")
end

return M
