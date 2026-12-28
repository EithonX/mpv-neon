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
    if not M.on_notice or not M.on_notice(text,seconds) then mp.osd_message(text, seconds) end
end

M.TOKENS = {
    panel = "#151617",
    surface = "#252627",
    hover = "#303132",
    selection = "#2B2D2E",
    backdrop = "#0C0D0E",
    border = "#313335",
    text = "#F1F1EF",
    muted = "#A6AAAD",
    disabled = "#858A8E",
    value = "#C9CDCF",
    accent = "#FF8232",
    shadow = "#08090A",
}

function M.modal_fits(osd_w,osd_h)
    return osd_w>=240 and osd_h>=180
end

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

local function valid_uri_path(path)
    local i=1
    while i<=#path do
        local lead=path:byte(i)
        local n,code,minimum
        if lead<128 then n,code,minimum=1,lead,0
        elseif lead>=194 and lead<=223 then n,code,minimum=2,lead-192,128
        elseif lead>=224 and lead<=239 then n,code,minimum=3,lead-224,2048
        elseif lead>=240 and lead<=244 then n,code,minimum=4,lead-240,65536
        else return false end
        for j=1,n-1 do
            local b=path:byte(i+j)
            if not b or b<128 or b>191 then return false end
            code=code*64+b-128
        end
        if code<minimum or code>0x10ffff or (code>=0xd800 and code<=0xdfff)
            or code<32 or (code>=127 and code<=159) then return false end
        i=i+n
    end
    return true
end

function M.clean_clipboard_path(text, windows, explicit_entry)
    if type(text) ~= "string" then return "" end
    if windows == nil then windows = package.config:sub(1,1) == "\\" end
    local trimmed = text:match("^%s*(.-)%s*$") or ""
    local quoted = trimmed:match('^"(.*)"$') or trimmed:match("^'(.*)'$")
    local function unc(path)
        return path:match("^[\\/][\\/]") ~= nil
    end
    local function safe_local(path)
        if path=="" or path=="-" or path:find("%c") or unc(path) or path:find("://",1,true) then return false end
        local scheme=path:match("^([%a][%w+%.%-]*):")
        return not scheme or (windows and #scheme==1 and path:match("^[%a]:[\\/]")~=nil)
    end
    if quoted then
        trimmed=quoted
    elseif trimmed~=text and safe_local(text) and safe_local(trimmed) then
        local info=require("mp.utils").file_info(text)
        if info and info.is_file then return text end
    end
    if trimmed:find("%c") then return "" end
    if trimmed:sub(1,5):lower()=="file:" then
        local rest=trimmed:sub(6)
        local path
        if rest:sub(1,2)=="//" then
            local host
            host,path=rest:sub(3):match("^([^/]*)(/.*)$")
            if not path then return "", "invalid_file" end
            if host~="" and host:lower()~="localhost" then return "", "remote" end
        elseif rest:sub(1,1)=="/" then
            path=rest
        else
            return "", "invalid_file"
        end
        if path:find("[?#]") then return "", "invalid_file" end
        local at=1
        while true do
            local pos=path:find("%",at,true)
            if not pos then break end
            if not path:sub(pos+1,pos+2):match("^%x%x$") then return "", "invalid_file" end
            at=pos+3
        end
        path=path:gsub("%%(%x%x)",function(hex) return string.char(tonumber(hex,16)) end)
        if unc(path) then return "", "remote" end
        if not valid_uri_path(path) then return "", "invalid_file" end
        if windows then
            if not path:match("^/[a-zA-Z]:[\\/]") then return "", "invalid_file" end
            path=path:sub(2)
        end
        return path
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

function M.language_name(raw,untranslated)
    if type(raw)~="string" or #raw>40 then return nil end
    local tag=raw:match("^%s*(.-)%s*$"):lower():gsub("_","-")
    local base,tail=tag:match("^([a-z][a-z][a-z]?)(.*)$")
    if not base or T.unspecified[base] then return nil end
    if tail~="" and (tail:sub(1,1)~="-" or tail:sub(-1)=="-" or tail:find("--",1,true)) then return nil end
    local qualifiers={}
    for qualifier in tail:gmatch("([^%-]+)") do
        if not qualifier:match("^[a-z0-9]+$") or #qualifier<2 or #qualifier>8 then return nil end
        if #qualifier==4 and qualifier:match("^[a-z]+$") then
            qualifier=qualifier:sub(1,1):upper()..qualifier:sub(2)
        else
            qualifier=qualifier:upper()
        end
        qualifiers[#qualifiers+1]=qualifier
    end
    base=T.aliases[base] or base
    local name=T.language_names[base] and (untranslated and T.language_names[base] or T(T.language_names[base])) or base:upper()
    return #qualifiers>0 and (name.." ("..table.concat(qualifiers,", ")..")") or name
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

-- A configured accent may itself be nearly black. Preserve it where it
-- contrasts with the actual focused row; otherwise use a visible neutral edge.
function M.menu_focus_stroke(accent)
    if not accent then return "#444648" end
    local function luminance(hex)
        local bgr=M.hex_to_bgr(hex)
        local function linear(i)
            local c=tonumber(bgr:sub(i,i+1),16)/255
            return c<=.04045 and c/12.92 or ((c+.055)/1.055)^2.4
        end
        return .2126*linear(5)+.7152*linear(3)+.0722*linear(1)
    end
    local a,b=luminance(accent),luminance(M.TOKENS.selection)
    if (math.max(a,b)+.05)/(math.min(a,b)+.05)>=3 then return accent end
    return M.TOKENS.muted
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

-- Menu typeahead is literal for non-Latin scripts but supports Spanish
-- accented vowels and ñ in either case, including decomposed keyboard input.
-- Keep ñ distinct from n; this is not a general Unicode collation algorithm.
local typeahead_latin = {
    ["Á"]="a",["á"]="a",["É"]="e",["é"]="e",["Í"]="i",["í"]="i",
    ["Ó"]="o",["ó"]="o",["Ú"]="u",["ú"]="u",["Ü"]="u",["ü"]="u",
    ["Ñ"]="ñ",["\204\129"]="",["\204\136"]="",
}

function M.typeahead_fold(text)
    local lower=tostring(text or ""):gsub("[A-Z]",function(c) return string.char(c:byte()+32) end)
    if not lower:find("[\128-\255]") then return lower end
    return (lower:gsub("n\204\131","ñ"):gsub("[\194-\244][\128-\191]*",typeahead_latin))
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

local function char_units(c, font)
    if font==M.FONT_MONO and #c==1 then return 0.62 end
    if c==" " then return 0.32 end
    if c=="·" then return 0.47 end
    if c:match("^[frt]$") then return 0.43 end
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

function M.estimate_width(str, font_size, font)
    local key = tostring(font_size) .. ":" .. tostring(font==M.FONT_MONO) .. ":" .. tostring(str)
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
        units = units + char_units(chars[i],font)
    end
    local w = math.ceil(units * (font_size or 16))
    width_cache[key] = w
    width_cache_count = width_cache_count + 1
    return w
end

function M.fit_text(str, font_size, width, from_end, font)
    str = tostring(str or "")
    if width <= 0 then return "" end
    if M.estimate_width(str, font_size,font) <= width then return str end
    local remaining = width - font_size
    if remaining < 0 then return "" end
    local chars = M.utf8_chars(str)
    local count = 0
    for i = 1, #chars do
        local c = chars[from_end and (#chars - i + 1) or i]
        remaining = remaining - char_units(c,font) * font_size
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

function M.fit_match(str,font_size,width,start_byte,end_byte)
    str=tostring(str or "")
    if type(start_byte)~="number" or type(end_byte)~="number" or start_byte%1~=0 or end_byte%1~=0
        or start_byte<0 or end_byte<=start_byte or end_byte>#str then
        return M.fit_text(str,font_size,width)
    end
    if M.estimate_width(str,font_size)<=width then return str,start_byte,end_byte end
    local chars=M.utf8_chars(str)
    local first,last,offset=nil,nil,0
    local used=0
    for i,c in ipairs(chars) do
        local next_offset=offset+#c
        if offset<end_byte and next_offset>start_byte then
            first=first or i
            last=i
            used=used+char_units(c)*font_size
        end
        if next_offset>=end_byte then break end
        offset=next_offset
    end
    if not first then return M.fit_text(str,font_size,width) end
    local ellipsis=M.estimate_width("…",font_size)
    if first>1 then used=used+ellipsis end
    if last<#chars then used=used+ellipsis end
    if used>width then
        local leading=first>1 and "…" or ""
        local remaining=width-(first>1 and ellipsis or 0)
        if remaining<=0 then return M.fit_text(str,font_size,width) end
        return leading..M.fit_text(table.concat(chars,"",first),font_size,remaining)
    end
    local left,right=first,last
    local function expand_left(limit)
        while left>1 do
            local added=char_units(chars[left-1])*font_size-(left==2 and ellipsis or 0)
            if used+added>limit then break end
            left=left-1
            used=used+added
        end
    end
    expand_left(used+(width-used)*0.35)
    while right<#chars do
        local added=char_units(chars[right+1])*font_size-(right==#chars-1 and ellipsis or 0)
        if used+added>width then break end
        right=right+1
        used=used+added
    end
    expand_left(width)
    local prefix=left>1 and "…" or ""
    local before=table.concat(chars,"",left,first-1)
    local match=table.concat(chars,"",first,last)
    return prefix..before..match..table.concat(chars,"",last+1,right)..(right<#chars and "…" or ""),
        #prefix+#before,#prefix+#before+#match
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

function M.fit_queue_title(str, font_size, width, offset)
    str = tostring(str or "")
    if width <= font_size then return M.fit_text(str, font_size, width, true) end
    if M.estimate_width(str, font_size) <= width then return str end
    local budget = width - font_size
    local lower = str:lower()
    local first, last = lower:match("%f[%a]()s%d+e%d+()%f[^%w]")
    if not first then first, last = lower:match("%f[%a]()episode[%s._%-]*%d+()%f[^%w]") end
    if not first then first, last = lower:match("%f[%a]()e%d+()%f[^%w]") end

    local prefix, tail
    if first and first > 1 then
        local rest = str:sub(first)
        if M.estimate_width(rest, font_size) <= budget * .72 then
            prefix, tail = str:sub(1, first - 1), rest
        else
            local episode = str:sub(first, last - 1) .. (last <= #str and "…" or "")
            if M.estimate_width(episode, font_size) <= budget * .72 then
                prefix, tail = str:sub(1, first - 1), episode
            end
        end
    end
    if not tail then
        local chars = M.utf8_chars(str)
        local n, used = #chars, 0
        while n > 1 do
            local advance = char_units(chars[n]) * font_size
            if used + advance > budget * .54 then break end
            used, n = used + advance, n - 1
        end
        if n == #chars then return M.fit_text(str, font_size, width, true) end
        prefix, tail = table.concat(chars, "", 1, n), table.concat(chars, "", n + 1)
    end

    prefix, tail = prefix:gsub("%s+$", ""), tail:gsub("^%s+", "")
    local suffix = "…" .. tail
    local head_width = width - M.estimate_width(suffix, font_size)
    local head = M.marquee_fit(prefix, font_size, head_width, math.max(0, (offset or 0) - 4)):gsub("%s+$", "")
    return head .. suffix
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
    local payload=M.ass_escape(text)
    local first,last=opts.match_start_byte,opts.match_end_byte
    local function boundary(index)
        local byte=text:byte(index+1)
        return not byte or byte<128 or byte>=192
    end
    if type(text)=="string" and type(first)=="number" and type(last)=="number"
        and first%1==0 and last%1==0 and first>=0 and last>first and last<=#text
        and boundary(first) and boundary(last) then
        payload=M.ass_escape(text:sub(1,first)).."{\\1c&H"..M.hex_to_bgr(opts.match_color or M.TOKENS.text).."&}"
            ..M.ass_escape(text:sub(first+1,last)).."{\\1c&H"..color.."&}"..M.ass_escape(text:sub(last+1))
    end
    return string.format(
        "{\\an%d\\pos(%.1f,%.1f)\\fn%s\\fs%d\\b%d\\bord0\\shad0\\1c&H%s&\\1a&H%s&%s}%s",
        align, x, y, font, size, bold, color, alpha, clip, payload
    )
end

-- Choose a nonoverlapping child beside its immediate parent whenever possible.
-- If the cascade has run out of space, retire the obscured older prefix instead
-- of leaving a hover target that cannot open. The logical breadcrumb survives.
function M.place_child(panels, parent_idx, first_visible, child, row_y, osd_w, osd_h)
    local parent = panels[parent_idx]
    local gap = M.scaled(4, parent.scale)
    local margin = 12
    local y = math.max(margin, math.min(row_y, osd_h - child.h - margin))
    local right = parent.x + parent.w + gap
    local left = parent.x - child.w - gap
    local placements = { {x=right, side="right"}, {x=left, side="left"} }
    local best
    for _, candidate in ipairs(placements) do
        local x = candidate.x
        if x >= margin and x + child.w <= osd_w - margin then
            local first = first_visible
            for i = first_visible, parent_idx - 1 do
                local other = panels[i]
                if x < other.x + other.w + gap and x + child.w + gap > other.x
                    and y < other.y + other.h + gap and y + child.h + gap > other.y then
                    first = i + 1
                end
            end
            candidate.first = first
            if not best or first < best.first
                or (first == best.first and candidate.side == parent.side and best.side ~= parent.side) then
                best = candidate
            end
        end
    end
    if best then
        return best.x, y, best.first, best.side, false
    end
    -- A genuinely compact viewport can only fit one panel. The transition
    -- keeps its parent in the breadcrumb history and never drops the action.
    return math.max(margin, math.min(parent.x, osd_w - child.w - margin)),
        math.max(margin, math.min(parent.y, osd_h - child.h - margin)),
        parent_idx + 1, nil, true
end

function M.point_in_corridor(px, py, parent_rect, child_rect)
    if not parent_rect or not child_rect or child_rect.stacked then return false end
    local left, right = parent_rect, child_rect
    if child_rect.x < parent_rect.x then left, right = child_rect, parent_rect end
    local min_x, max_x = left.x + left.w, right.x
    if min_x > max_x then return false end
    local slack = M.scaled(24, parent_rect.scale)
    local min_y = math.min(parent_rect.y, child_rect.y) - slack
    local max_y = math.max(parent_rect.y + parent_rect.h, child_rect.y + child_rect.h) + slack
    return px >= min_x and px <= max_x and py >= min_y and py <= max_y
end

-- A short grace period protects diagonal approach to a vertically shifted
-- child. This tests the triangle from the last stable parent-row pointer to
-- the child's facing edge, and works identically for a leftward cascade.
function M.points_toward_child(px, py, anchor, parent, child)
    if not anchor or not child or child.stacked then return false end
    local edge = child.x > parent.x and child.x or child.x + child.w
    local span = edge - anchor.x
    if math.abs(span) < 1 then return false end
    local fraction = (px - anchor.x) / span
    if fraction <= 0 or fraction > 1 then return false end
    local slack = M.scaled(16, parent.scale)
    local top = anchor.y + fraction * (child.y - slack - anchor.y)
    local bottom = anchor.y + fraction * (child.y + child.h + slack - anchor.y)
    return py >= top and py <= bottom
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

function M.draw_chevron(cx,cy,size,left,color)
    local a=assdraw.ass_new()
    a:new_event()
    a:an(7)
    a:pos(0,0)
    a:append(string.format("{\\bord0\\shad0\\1c&H%s&\\1a&H00&}",M.hex_to_bgr(color or M.TOKENS.muted)))
    a:draw_start()
    local dir=left and -1 or 1
    local half=size*.4
    local t=math.max(1,size*.13)
    a:move_to(cx-dir*half/2,cy-half)
    a:line_to(cx+dir*half/2,cy)
    a:line_to(cx-dir*half/2,cy+half)
    a:line_to(cx-dir*(half/2+t),cy+half-t)
    a:line_to(cx+dir*(half/2-t),cy)
    a:line_to(cx-dir*(half/2+t),cy-half+t)
    a:draw_stop()
    return a.text
end

function M.panel_geometry(items, row_h, separator_h, available)
    local offsets={0}
    local total=0
    for i,item in ipairs(items) do
        total=total+(item.kind=="separator" and separator_h or row_h)
        offsets[i+1]=total
    end
    local body_h=math.min(math.max(row_h,total),available)
    local last_start=math.max(1,#items)
    while last_start>1 and total-offsets[last_start-1]<=body_h do
        last_start=last_start-1
    end
    return offsets,body_h,last_start,total
end

function M.panel_last(panel,start)
    local offsets=panel.row_offsets
    if not offsets then return math.min(#panel.items,start+(panel.max_rows or 1)-1) end
    local last=start-1
    for i=start,#panel.items do
        if offsets[i+1]-offsets[start]>panel.body_h then break end
        last=i
    end
    return last
end

function M.panel_scroll(panel,start)
    panel.scroll=math.max(1,math.min(panel.max_scroll or math.max(1,#panel.items-panel.max_rows+1),start))
    if panel.row_offsets then panel.max_rows=math.max(1,M.panel_last(panel,panel.scroll)-panel.scroll+1) end
end

function M.panel_reveal(panel,index)
    if index<=0 then return end
    if index<panel.scroll then
        M.panel_scroll(panel,index)
    elseif index>=panel.scroll+panel.max_rows then
        local start=index
        if panel.row_offsets then
            while start>1 and panel.row_offsets[index+1]-panel.row_offsets[start-1]<=panel.body_h do
                start=start-1
            end
        else
            start=index-panel.max_rows+1
        end
        M.panel_scroll(panel,start)
    end
end

function M.panel_row_rect(panel,index)
    local start=panel.scroll or 1
    if index<start or index>=start+(panel.max_rows or 10) or not panel.items[index] then return nil end
    local row_h=panel.row_h or M.scaled(44,panel.scale)
    local pad=panel.pad or M.scaled(10,panel.scale)
    local header_h=panel.header_h or (panel.title and M.scaled(40,panel.scale) or 0)
    local offsets=panel.row_offsets
    local offset=offsets and offsets[index]-offsets[start] or (index-start)*row_h
    local height=offsets and offsets[index+1]-offsets[index] or row_h
    return {x=panel.x+pad,y=panel.y+pad+header_h+offset,w=panel.w-pad*2,h=height}
end

function M.panel_row_at(panel,mx,my)
    if not M.point_in_rect(mx,my,panel) then return nil end
    for i=panel.scroll,math.min(#panel.items,panel.scroll+panel.max_rows-1) do
        local rect=M.panel_row_rect(panel,i)
        if mx>=rect.x and mx<rect.x+rect.w and my>=rect.y and my<rect.y+rect.h then return i end
    end
end

function M.back_rect(panel)
    if not panel.back or not panel.title then return nil end
    local pad = panel.pad or M.scaled(10, panel.scale)
    local height = panel.header_h or M.scaled(40, panel.scale)
    return {x=panel.x + pad, y=panel.y + pad, w=M.scaled(32, panel.scale), h=height}
end

function M.render_panel(panel, accent_hex, marquee_offset, child)
    local lines = {}
    local scale = panel.scale or 1
    local x, y, w, h = panel.x, panel.y, panel.w, panel.h
    local row_h = panel.row_h or M.scaled(44, scale)
    local pad = panel.pad or M.scaled(10, scale)
    local header_h = panel.header_h or (panel.title and M.scaled(40, scale) or 0)
    local font_item = M.scaled(19, scale)
    local font_value = M.scaled(17, scale)
    local font_title = M.scaled(17, scale)
    local font_count = M.scaled(15, scale)
    local radius = M.scaled(6,scale)
    local inset = M.scaled(14,scale)

    lines[#lines + 1] = M.draw_round_rect(x, y + M.scaled(3,scale), w, h, radius, M.TOKENS.shadow, "66", M.TOKENS.shadow, 0)
    lines[#lines + 1] = M.draw_round_rect(x, y, w, h, radius, M.TOKENS.panel, "00", M.TOKENS.border, 1)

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
        local count_w = count_txt and (M.estimate_width(count_txt, font_count,M.FONT_MONO) + M.scaled(12, scale)) or 0
        local title_x = x + pad + inset
        local center_y = y + pad + header_h/2
        local back = M.back_rect(panel)
        if back then
            if panel.back_hovered then
                local gap=M.scaled(3,scale)
                lines[#lines+1]=M.draw_round_rect(back.x+gap,back.y+gap,back.w-gap*2,
                    back.h-gap*2,M.scaled(5,scale),M.TOKENS.hover,"00",M.TOKENS.hover,0)
            end
            lines[#lines + 1] = M.draw_chevron(back.x+back.w/2,center_y,M.scaled(12,scale),true,M.TOKENS.text)
            title_x = back.x + back.w
        end
        local title_w = math.max(0, x + w - pad - inset - count_w - title_x)
        lines[#lines + 1] = M.draw_text(title_x, center_y,
            M.fit_text(panel.title, font_title, title_w), {
            font = M.FONT_UI, size = font_title, color = M.TOKENS.muted,
            bold = true, align = 4,
            clip = { title_x, y+pad, title_x + title_w, y + pad + header_h },
        })
        if count_txt then
            lines[#lines + 1] = M.draw_text(x + w - pad - inset, center_y,
                count_txt, {
                    font = M.FONT_MONO, size = font_count,
                    color = M.TOKENS.muted, align = 6,
                })
        end
    end

    local start_idx = panel.scroll or 1
    local max_rows = panel.max_rows or 10
    local visible_end = math.min(#items, start_idx + max_rows - 1)

    for i = start_idx, visible_end do
        local item = items[i]
        local rect=M.panel_row_rect(panel,i)
        local ry,rx,rw=rect.y,rect.x,rect.w
        local rh=rect.h-M.scaled(2,scale)
        local center_y=ry+rh/2
        local is_selected = (i == panel.selected)
        local is_hovered = (i == panel.hovered)

        if item.kind == "separator" then
            lines[#lines + 1] = M.draw_round_rect(rx + inset, math.floor(center_y),
                rw - inset*2, 1, 0, M.TOKENS.border, "00", M.TOKENS.border, 0)
        else
            if is_selected or is_hovered then
                local fill = is_selected and M.TOKENS.selection or M.TOKENS.hover
                -- Focus and selection are not an accent-filled surface. A
                -- hairline distinguishes active input focus from its parent path.
                local stroke = is_selected and M.menu_focus_stroke(accent_hex) or fill
                lines[#lines + 1] = M.draw_round_rect(rx+1, ry+1, rw-2, rh-2, M.scaled(5,scale),
                    fill, "00", stroke, is_selected and 1 or 0)
            end

            local checked = item.checked or item.pill_active
            local label_x = rx + inset
            local marker_size = M.scaled(12, scale)
            if item.queue_id then
                if checked then
                    lines[#lines + 1] = M.draw_check(label_x, ry + math.floor((rh-marker_size)/2),
                        marker_size, M.TOKENS.text)
                end
                label_x = label_x + M.scaled(20, scale)
            end

            local right_x = rx + rw - inset
            local arrow_w = item.submenu and M.scaled(20, scale) or 0
            local marker_x = right_x - arrow_w
            local marker_w = 0
            if item.toggle ~= nil and not item.disabled then
                local status = item.toggle and T("On") or T("Off")
                marker_w = math.max(M.estimate_width(T("On"), font_value), M.estimate_width(T("Off"), font_value))
                    + M.scaled(10, scale)
                lines[#lines + 1] = M.draw_text(marker_x, center_y, status, {
                    size=font_value, color=item.toggle and M.TOKENS.text or M.TOKENS.muted, align=6,
                })
            elseif item.toggle == nil and not item.queue_id and (item.checked ~= nil or item.pill_active ~= nil) then
                marker_w = marker_size + M.scaled(10,scale)
                if checked then
                    lines[#lines + 1] = M.draw_check(marker_x-marker_size, ry + math.floor((rh-marker_size)/2),
                        marker_size, M.TOKENS.text)
                end
            end
            local value_x = marker_x - marker_w
            local label = item.label or ""
            local label_gap = M.scaled(8,scale)
            local value_gap = M.scaled(10,scale)
            local text_space = math.max(0,value_x-label_x-label_gap)
            local track_w = item.kind == "slider" and math.min(M.scaled(120,scale),math.floor(text_space*.38)) or 0
            local wanted_label = math.min(M.estimate_width(label,font_item),math.floor((text_space-track_w)*.68))
            local value_budget = math.max(0,math.min(math.floor(rw*.46)-marker_w,
                text_space-track_w-wanted_label-value_gap))
            local value = M.fit_text(item.value, font_value, value_budget)
            local value_w = value ~= "" and M.estimate_width(value, font_value) + value_gap or 0
            local track_x = value_x - value_w - track_w
            local label_end = track_x - label_gap
            local avail = math.max(0, label_end - label_x)
            item._label_width = avail
            local unavailable = item.disabled and (item.action or item.submenu or item.on_slider or item.queue_id)
            if item.queue_title then
                label = M.fit_queue_title(label, font_item, avail, is_selected and marquee_offset or 0)
            elseif is_selected and (marquee_offset or 0)>0 and M.estimate_width(label, font_item) > avail then
                label = M.marquee_fit(label, font_item, avail, marquee_offset)
            else
                label = M.fit_text(label, font_item, avail, item.label_tail)
            end
            if avail > 0 then
                lines[#lines + 1] = M.draw_text(label_x, center_y, label, {
                    font = M.FONT_UI,
                    size = font_item,
                    color = unavailable and M.TOKENS.disabled or item.disabled and M.TOKENS.muted or M.TOKENS.text,
                    align = 4,
                    clip = { label_x, ry, label_end, ry + rh },
                })
            end

            if item.submenu then
                local opens_left=child and child.side=="left" and child.parent_key==(item.key or item.submenu)
                lines[#lines + 1] = M.draw_chevron(right_x-M.scaled(5,scale),center_y,
                    M.scaled(12,scale),opens_left,unavailable and M.TOKENS.disabled or M.TOKENS.muted)
            end

            if item.kind == "slider" then
                local track_y = math.floor(center_y)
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
                    lines[#lines + 1] = M.draw_text(value_x, center_y, value, {
                        font = M.FONT_UI, size = font_value, color = unavailable and M.TOKENS.muted or M.TOKENS.value, align = 6,
                        clip = { value_x - value_w, ry, value_x, ry + rh },
                    })
                end
            elseif value ~= "" then
                lines[#lines + 1] = M.draw_text(value_x, center_y, value, {
                    font = M.FONT_UI, size = font_value, color = unavailable and M.TOKENS.muted or M.TOKENS.value, align = 6,
                    clip = { value_x - value_w, ry, value_x, ry + rh },
                })
            end
        end
    end

    if #items > max_rows then
        local track_y = y + pad + header_h
        local track_h = panel.body_h or max_rows * row_h
        local total=panel.total_body or #items*row_h
        local thumb_h = math.min(track_h,math.max(M.scaled(18, scale), math.floor(track_h*track_h/total)))
        local offset=panel.row_offsets and panel.row_offsets[start_idx] or (start_idx-1)*row_h
        local span=math.max(1,total-track_h)
        local thumb_y = track_y + math.floor((track_h - thumb_h) * math.min(1, math.max(0, offset/span)))
        lines[#lines + 1] = M.draw_round_rect(x + w - M.scaled(5, scale), thumb_y,
            M.scaled(2, scale), thumb_h, 1, M.TOKENS.disabled, "40", M.TOKENS.disabled, 0)
    end

    return table.concat(lines, "\n")
end

return M
