local mp = require "mp"
local source = assert(mp.find_config_file("scripts/.pause-indicator-upstream.inc"))
local create = mp.create_osd_overlay
local overlays = {}
local file_active, paused_in_file = false, false
local suppressed, discard_flash, hover_hidden = true, false, false

local function pointer_over_osc()
    local margins = mp.get_property_native("user-data/osc/margins")
    local mouse = mp.get_property_native("mouse-pos")
    local _, height = mp.get_osd_size()
    return type(margins) == "table" and type(margins.b) == "number" and margins.b > 0
        and margins.b <= 1 and type(mouse) == "table" and mouse.hover == true
        and type(mouse.y) == "number" and type(height) == "number" and height > 0
        and mouse.y >= height * (1 - margins.b)
end

local function allowed()
    local video = mp.get_property_native("current-tracks/video")
    return file_active and not mp.get_property_bool("idle-active", true)
        and not mp.get_property_bool("user-data/neon/pause-indicator-hidden", false)
        and video ~= nil and not video.image and not video.albumart
end

local function reset()
    for _, item in ipairs(overlays) do
        item.wanted = false
        item.real:remove()
    end
end

local function sync()
    local hidden, hovered = not allowed(), pointer_over_osc()
    local hover_changed = hovered ~= hover_hidden
    hover_hidden = hovered
    if hidden == suppressed then
        local indicator = hover_changed and overlays[1]
        if indicator then
            if hidden or hovered then indicator.real:remove()
            elseif indicator.wanted and mp.get_property_bool("pause", false) then indicator.real:update() end
        end
        return
    end
    suppressed = hidden
    if not hidden and not mp.get_property_bool("pause", false) then
        discard_flash = true
    end
    for _, item in ipairs(overlays) do
        if hidden then
            item.real:remove()
            if item.transient then item.wanted = false end
        elseif item.wanted and (not item.indicator or (not hovered and mp.get_property_bool("pause", false))) then
            item.real:update()
        end
    end
end

mp.register_event("file-loaded", function()
    reset()
    file_active = true
    paused_in_file = mp.get_property_bool("pause", false)
    discard_flash = false
    sync()
end)
mp.register_event("end-file", function()
    file_active, paused_in_file, discard_flash = false, false, false
    reset()
    sync()
end)
mp.observe_property("pause", "bool", function(_, paused)
    if not file_active then return end
    if paused then
        paused_in_file, discard_flash = true, false
    elseif suppressed or not allowed() then
        discard_flash = true
    end
end)
mp.observe_property("user-data/neon/pause-indicator-hidden", "bool", sync)
mp.observe_property("idle-active", "bool", sync)
mp.observe_property("current-tracks/video", "native", sync)
mp.observe_property("user-data/osc/margins", "native", sync)
mp.observe_property("mouse-pos", "native", sync)
mp.observe_property("osd-dimensions", "native", sync)

-- The pinned upstream creates indicator, transient play flash, and mute overlays in that order.
mp.create_osd_overlay = function(format)
    local real = create(format)
    real.z = -1
    local item = {
        real = real, wanted = false,
        indicator = #overlays == 0,
        transient = #overlays == 1
    }
    overlays[#overlays + 1] = item
    local proxy = {}
    function proxy:update()
        local visible = allowed() and (not item.indicator or not pointer_over_osc()) and (not item.transient
            or (paused_in_file and not discard_flash and not suppressed))
        item.wanted = not item.transient or visible
        if visible then return real:update() end
        real:remove()
        return true
    end
    function proxy:remove()
        item.wanted = false
        return real:remove()
    end
    return setmetatable(proxy, {__index = real, __newindex = real})
end

local ok, err = pcall(dofile, source)
mp.create_osd_overlay = create
if not ok then error(err) end
