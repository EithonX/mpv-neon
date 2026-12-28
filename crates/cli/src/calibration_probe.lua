local fast = phase_fps == 60
local current = { name = phase_tier, label = phase_tier, shaders = phase_shaders }
local began = 0
local began_pts = nil
local awaiting_restart = false
local playing = false
local advanced = false
local origin = 0
local samples = {}
local results = {}
local phase_progress = 0
local min_time = math.huge
local last_frame = nil
local last_observed_wall = nil
local baseline_drops = nil
local baseline_decoder = nil
local baseline_format = nil
local win_w = 0
local win_h = 0
local window_stable = 1
local tier_error = 0
local shader_log_error = false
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
    overlay.data = "{\\an5\\fs36\\bord2}Neon calibration: " .. label .. "\\N{\\fs24}Esc cancels."
    overlay:update()
end

-- A separate progress marker is informational only. The manager never parses
-- it as a measurement; a killed/partial phase cannot qualify a tier.
local function progress(stage)
    local f = io.open(out_path .. ".progress", "w")
    if f then
        f:write(stage .. "\n")
        f:close()
    end
end
progress("loading")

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
    awaiting_restart = true
    progress("renderer")
    show_overlay(current.label .. (fast and " · 60 fps" or " · 24 fps") .. " · preparing renderer")
    local linear = not (workload_mode=="downscale" and current.name=="high")
    if mp.get_property_native("linear-downscaling") ~= linear then tier_error = 1 end
    local loaded = mp.get_property_native("glsl-shaders", {})
    if type(loaded) ~= "table" or #loaded ~= #current.shaders then
        tier_error = 1
    else
        for i, path in ipairs(current.shaders) do
            if path ~= loaded[i] then tier_error = 1 end
        end
    end
    -- The chain was installed before file loading, not swapped on an active VO.
    -- Keep the sample paused while the renderer compiles the first frame.
    if shader_log_error then
        write_lines("unmeasured renderer reported a shader error during startup")
    elseif tier_error ~= 0 then
        write_lines("unmeasured benchmark shader or scaler configuration differs")
    end
end

local function chain_present(passes)
    local luma, chroma, aggregation, subpixel, ssim_final, ssim_mean = false, false, false, false, false, false
    local model = current.name == "high" and "C4F32" or "C4F16"
    for _, pass in ipairs(passes) do
        local desc = type(pass.desc) == "string" and pass.desc or ""
        luma = luma or desc:find("ArtCNN " .. model .. " (Depth-To-Space)", 1, true)
        chroma = chroma or desc:find("Chroma From Luma Prediction (Upscaling Chroma)", 1, true)
        aggregation = aggregation or desc:find("aggregation", 1, true)
        subpixel = subpixel or desc:find("sub-pixel convolution 1", 1, true)
        ssim_final = ssim_final or desc:find("SSimDownscaler final pass", 1, true)
        ssim_mean = ssim_mean or desc:find("SSimDownscaler mean & R", 1, true)
    end
    if #current.shaders == 0 then return true end
    if workload_mode=="standard" or workload_mode=="anime" then
        return chroma and luma
    elseif workload_mode=="cinema" and current.name=="high" then
        return chroma and aggregation and subpixel
    elseif workload_mode=="downscale" and current.name=="high" then
        return chroma and ssim_final and ssim_mean
    end
    return chroma
end

mp.register_event("seek", function()
    if started and not done and not awaiting_restart then write_lines("discontinuity") end
end)
mp.register_event("playback-restart", function()
    if done or not started then return end
    if not awaiting_restart then
        if not advanced then return end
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

-- Keep only bounded compiler milestones; ordinary warnings never reject a tier.
-- Warning level deliberately avoids debug logging overhead during measurement.
local diagnostic_count = 0
local function diagnostic(line)
    if diagnostic_count >= 16 then return end
    diagnostic_count = diagnostic_count + 1
    local f = io.open(out_path .. ".diagnostic", "a")
    if f then
        f:write(line .. "\n")
        f:close()
    end
end

mp.enable_messages("warn")
mp.register_event("log-message", function(event)
    local text = string.lower(event.text or "")
    local prefix = string.lower(event.prefix or "")
    if not prefix:find("gpu", 1, true) and not prefix:find("libplacebo", 1, true) then return end
    if #current.shaders == 0 then return end
    local ms = text:match("spent%s+(%d+%.?%d*)%s*ms%s+translating hlsl to dxbc")
    if ms and #ms < 16 then
        diagnostic("HLSL to DXBC compilation: " .. ms .. " ms (renderer log)")
    end
    if event.level ~= "error" and event.level ~= "fatal" then return end
    local fatal = text:find("failed executing hook", 1, true)
        or text:find("shader compilation failed", 1, true)
        or text:find("failed to compile shader", 1, true)
        or text:find("error compiling shader", 1, true)
        or text:find("d3dcompile", 1, true)
        or text:find("#extension directive", 1, true)
        or text:find("shader compile error", 1, true)
    if fatal then
        diagnostic("Renderer reported a shader compilation or execution failure")
        shader_log_error = true
        tier_error = 1
    end
end)

mp.add_periodic_timer(0.008, function()
    if done or not started then return end
    local observed_wall = mp.get_time()
    if type(observed_wall) ~= "number" or observed_wall ~= observed_wall or math.abs(observed_wall) == math.huge
        or (last_observed_wall and observed_wall < last_observed_wall) then
        write_lines("discontinuity")
        return
    end
    last_observed_wall = observed_wall
    if not advanced and shader_log_error then
        write_lines("unmeasured renderer reported a shader error during startup")
        return
    end
    if awaiting_restart then return end
    local pts = mp.get_property_number("time-pos")
    if not pts then return end
    if pts < 0 or pts ~= pts or pts > sample_duration + 1/24 then
        if playing then write_lines("discontinuity") end
        return
    end
    -- The generated sample is constant-rate 24 fps, with millisecond timestamps.
    local frame = math.floor(pts*24 + 0.5)
    if not playing then
        local vp = mp.get_property_native("vo-passes")
        -- Timers can be zero for the first render. Names, not timings, are
        -- enough to observe that the requested chain has rendered a frame.
        if not vp or not vp.fresh or #vp.fresh == 0 or not chain_present(vp.fresh) then return end
        if mp.get_property_native("pause") ~= true or frame >= warmup then
            write_lines("unmeasured renderer was not ready on the paused opening frame")
            return
        end
        origin = frame
        last_frame = frame
        playing = true
        phase_progress = observed_wall
        progress("starting-playback")
        mp.set_property_native("pause", false)
        if mp.get_property_native("pause") ~= false then
            write_lines("unmeasured could not start playback of the prepared sample")
        end
        return
    end
    -- Startup has its own manager-controlled deadline. Only apply the
    -- playback stall clock after advancing beyond the paused opening frame.
    if advanced and observed_wall - phase_progress > 8 then
        write_lines("unmeasured playback stalled after renderer startup")
        return
    end
    if frame == last_frame then return end
    if last_frame and frame < last_frame then
        write_lines("discontinuity")
        return
    end
    if not advanced then
        advanced = true
        progress("warming")
        show_overlay(current.label .. (fast and " · 60 fps" or " · 24 fps") .. " · measuring")
    end
    last_frame = frame
    phase_progress = observed_wall
    local end_frame = math.floor(sample_duration*24) - 12
    if frame >= end_frame and (not began_pts or #samples < min_samples) then
        write_lines("unmeasured insufficient rendered observations")
        return
    end
    if not began_pts and frame-origin >= warmup - 1 then
        began = observed_wall
        began_pts = pts
        progress("sampling")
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
    if frame-origin >= last_sample and #samples >= min_samples then
        local w,h = image_size()
        if w ~= win_w or h ~= win_h then window_stable = 0 end
        finish_tier(pts, observed_wall)
        return
    end
    if frame-origin >= warmup and #samples < last_sample - warmup then
        local w,h = image_size()
        if w ~= win_w or h ~= win_h then
            window_stable = 0
        end
        local vp = mp.get_property_native("vo-passes")
        if vp and vp.fresh and #vp.fresh > 0 then
            if max_passes == 0 or #vp.fresh < max_passes then max_passes = #vp.fresh end
            local total_ns = 0
            for _, pass in ipairs(vp.fresh) do
                if type(pass.last) ~= "number" or pass.last <= 0 or pass.last ~= pass.last
                    or pass.last == math.huge then return end
                total_ns = total_ns + pass.last
            end
            if not chain_present(vp.fresh) then tier_error = 1 end
            if total_ns > 0 and total_ns < math.huge then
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
