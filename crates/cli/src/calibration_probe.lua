local fast = phase_fps == 60
local current = { name = phase_tier, label = phase_tier, shaders = phase_shaders }
local began = 0
local began_pts = nil
local awaiting_restart = false
local samples = {}
local results = {}
local phase_progress = 0
local min_time = math.huge
local last_frame = nil
local baseline_drops = nil
local baseline_decoder = nil
local baseline_format = nil
local win_w = 0
local win_h = 0
local window_stable = 1
local tier_error = 0
local max_passes = 0
local function image_size()
    local d = mp.get_property_native("osd-dimensions")
    if not d or not (d.w and d.ml and d.mr and d.h and d.mt and d.mb) then return 0, 0 end
    return d.w - d.ml - d.mr, d.h - d.mt - d.mb
end
local done = false
local started = false
local overlay = mp.create_osd_overlay("ass-events")

local function show_overlay(label)
    overlay.data = "{\\an5\\fs36\\bord2}Neon calibration: " .. label .. "\\N{\\fs24}GPU benchmark running. Esc cancels."
    overlay:update()
end

local function write_lines(extra)
    if done then return end
    done = true
    local f = io.open(out_path, "w")
    if f then
        for _, line in ipairs(results) do f:write(line .. "\n") end
        if extra then f:write(extra .. "\n") end
        f:close()
    end
    mp.commandv("quit")
end

local function median(values)
    if #values == 0 then return 0 end
    table.sort(values)
    local n = #values
    if n % 2 == 0 then return (values[n / 2] + values[n / 2 + 1]) / 2.0 end
    return values[math.ceil(n / 2)]
end

local function renderer_format()
    local pix = mp.get_property("video-out-params/hw-pixelformat")
    if not pix or pix == "" then pix = mp.get_property("video-out-params/pixelformat") end
    local gamma = mp.get_property("video-out-params/gamma")
    local primaries = mp.get_property("video-out-params/primaries")
    if renderer_formats[pix] and primaries == "bt.709"
        and (gamma == "bt.1886" or gamma == "bt.709") then
        return pix
    end
end

local function finish_tier(end_pts, observed_wall)
    if not baseline_format or renderer_format() ~= baseline_format then
        write_lines("format")
        return
    end
    local med = median(samples)
    local p95 = samples[math.ceil(#samples * 0.95)] or 0
    local drops = mp.get_property_number("frame-drop-count")
    local decoder = mp.get_property_number("decoder-frame-drop-count")
    if not drops or not decoder or not baseline_drops or not baseline_decoder
        or drops < baseline_drops or decoder < baseline_decoder then
        write_lines("invalid")
        return
    end
    local speed = fast and 2.5 or 1
    local actual_speed = mp.get_property_number("speed")
    local paced = actual_speed and math.abs(actual_speed-speed)<=0.001
        and began_pts and end_pts and end_pts > began_pts
        and observed_wall-began <= (end_pts-began_pts)/(speed*0.95)
    results[#results + 1] = string.format("%s %.6f %d %d %d %d %s %s %d %d %d %d %d %.6f %d %d %.6f",
        current.name, med, drops-baseline_drops, #samples, win_w, win_h,
        mp.get_property("current-vo", ""), mp.get_property("gpu-api", ""), window_stable,
        mp.get_property_number("dwidth", 0), mp.get_property_number("dheight", 0),
        max_passes, tier_error, p95, decoder-baseline_decoder, paced and 1 or 0, min_time)
    write_lines(nil)
end

local function start_phase()
    phase_progress = mp.get_time()
    awaiting_restart = true
    show_overlay(current.label .. (fast and " · 60 fps" or " · 24 fps"))
    local linear = not (workload_mode=="downscale" and current.name=="high")
    mp.set_property_native("linear-downscaling", linear)
    if mp.get_property_native("linear-downscaling") ~= linear then tier_error = 1 end
    if #current.shaders == 0 then
        local cleared = mp.commandv("change-list", "glsl-shaders", "clr", "")
        local loaded = mp.get_property_native("glsl-shaders")
        if not cleared or type(loaded) ~= "table" or #loaded ~= 0 then tier_error = 1 end
    else
        mp.set_property_native("glsl-shaders", current.shaders)
        local loaded = mp.get_property_native("glsl-shaders", {})
        if type(loaded) ~= "table" or #loaded ~= #current.shaders then
            tier_error = 1
        else
            for i, path in ipairs(current.shaders) do
                if path ~= loaded[i] then tier_error = 1 end
            end
        end
    end
end

mp.register_event("seek", function()
    if started and not done and not awaiting_restart then write_lines("discontinuity") end
end)
mp.register_event("playback-restart", function()
    if done or not started then return end
    if not awaiting_restart then
        if last_frame == nil then return end
        write_lines("discontinuity")
        return
    end
    awaiting_restart = false
end)
mp.register_event("end-file", function(event)
    if not done and event.reason == "eof" then
        write_lines("unmeasured sample ended before enough rendered observations")
    elseif not done and event.reason == "error" then
        write_lines("invalid")
    end
end)

mp.enable_messages("error")
mp.register_event("log-message", function(event)
    if event.level ~= "error" and event.level ~= "fatal" then return end
    local text = string.lower((event.prefix or "") .. " " .. (event.text or ""))
    if string.find(text, "shader", 1, true)
        or string.find(text, "glsl", 1, true)
        or string.find(text, "libplacebo", 1, true)
        or string.find(text, "hook", 1, true) then
        if #current.shaders > 0 then tier_error = 1 end
    end
end)

mp.add_periodic_timer(0.008, function()
    if done or not started then return end
    local observed_wall = mp.get_time()
    if observed_wall - phase_progress > 8 then
        write_lines("unmeasured playback stalled")
        return
    end
    if awaiting_restart then return end
    local pts = mp.get_property_number("time-pos")
    if not pts or pts < 0 or pts ~= pts then return end
    -- The generated sample is constant-rate 24 fps, with millisecond timestamps.
    local frame = math.floor(pts*24 + 0.5)
    if frame == last_frame then return end
    if last_frame and frame < last_frame then
        write_lines("discontinuity")
        return
    end
    if not last_frame and frame >= warmup then return end
    last_frame = frame
    phase_progress = observed_wall
    local end_frame = math.floor(sample_duration*24) - 12
    if frame >= end_frame and (not began_pts or #samples < min_samples) then
        write_lines("unmeasured insufficient rendered observations")
        return
    end
    if not began_pts and frame >= warmup - 1 then
        began = observed_wall
        began_pts = pts
        baseline_drops = mp.get_property_number("frame-drop-count")
        baseline_decoder = mp.get_property_number("decoder-frame-drop-count")
        if not baseline_drops or not baseline_decoder or baseline_drops < 0 or baseline_decoder < 0 then
            write_lines("invalid")
            return
        end
        win_w, win_h = image_size()
        local geometry_ok
        if workload_mode=="native" then
            geometry_ok=win_w*100>=source_width*96 and win_h*100>=source_height*96 and win_w*100<=source_width*105 and win_h*100<=source_height*105
        elseif workload_mode=="downscale" then
            geometry_ok=win_w*2>=source_width and win_h*2>=source_height and win_w*105<source_width*100 and win_h*105<source_height*100
        else
            geometry_ok=win_w*10>source_width*13 and win_h*10>source_height*13
        end
        baseline_format = renderer_format()
        if not baseline_format then
            write_lines("format")
            return
        end
        if not geometry_ok then
            write_lines(string.format("window %d %d %d", win_w, win_h, window_stable))
            return
        end
    end
    if not began_pts or pts <= began_pts then return end
    if frame >= last_sample and #samples >= min_samples then
        local w,h = image_size()
        if w ~= win_w or h ~= win_h then window_stable = 0 end
        finish_tier(pts, observed_wall)
        return
    end
    if frame >= warmup and #samples < last_sample - warmup then
        local w,h = image_size()
        if w ~= win_w or h ~= win_h then
            window_stable = 0
        end
        local vp = mp.get_property_native("vo-passes")
        if vp and vp.fresh and #vp.fresh > 0 then
            if max_passes == 0 or #vp.fresh < max_passes then max_passes = #vp.fresh end
            local total_ns = 0
            local luma, chroma, aggregation, subpixel, ssim_final, ssim_mean = false, false, false, false, false, false
            local model = current.name == "high" and "C4F32" or "C4F16"
            for _, pass in ipairs(vp.fresh) do
                if type(pass.last) ~= "number" or pass.last <= 0 then return end
                total_ns = total_ns + pass.last
                local desc = type(pass.desc) == "string" and pass.desc or ""
                luma = luma or desc:find("ArtCNN " .. model .. " (Depth-To-Space)", 1, true)
                chroma = chroma or desc:find("Chroma From Luma Prediction (Upscaling Chroma)", 1, true)
                aggregation = aggregation or desc:find("aggregation", 1, true)
                subpixel = subpixel or desc:find("sub-pixel convolution 1", 1, true)
                ssim_final = ssim_final or desc:find("SSimDownscaler final pass", 1, true)
                ssim_mean = ssim_mean or desc:find("SSimDownscaler mean & R", 1, true)
            end
            local chain_seen = chroma
            if workload_mode=="standard" or workload_mode=="anime" then
                chain_seen = chain_seen and luma
            elseif workload_mode=="cinema" and current.name=="high" then
                chain_seen = chain_seen and aggregation and subpixel
            elseif workload_mode=="downscale" and current.name=="high" then
                chain_seen = chain_seen and ssim_final and ssim_mean
            end
            if #current.shaders > 0 and not chain_seen then tier_error = 1 end
            if total_ns > 0 then
                local ms = total_ns / 1e6
                samples[#samples + 1] = ms
                min_time = math.min(min_time, ms)
                if #samples >= reject_samples and min_time >= reject_ms and tier_error == 0 then
                    finish_tier(pts, observed_wall)
                    return
                end
            end
        end
    end
end)

local function abort()
    if done then return end
    done = true
    local f = io.open(out_path, "w")
    if f then
        f:write("aborted\n")
        f:close()
    end
    mp.commandv("quit")
end
mp.add_forced_key_binding("ESC", "neon-cal-abort", abort)
mp.add_forced_key_binding("Ctrl+c", "neon-cal-interrupt", abort)
mp.add_forced_key_binding("CLOSE_WIN", "neon-cal-close", abort)
mp.add_forced_key_binding("q", "neon-cal-quit", abort)
mp.add_forced_key_binding("Q", "neon-cal-quit-watch-later", abort)

mp.register_event("file-loaded", function()
    if not started then
        started = true
        local source_w = mp.get_property_number("dwidth", 0)
        local source_h = mp.get_property_number("dheight", 0)
        if source_w ~= 0 and (source_w ~= source_width or source_h ~= source_height) then
            write_lines("invalid")
            return
        end
        local f = io.open(out_path, "w")
        if f then
            f:write("started\n")
            f:close()
        end
        start_phase()
    end
end)
