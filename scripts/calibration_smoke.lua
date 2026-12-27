local probe_file = assert(io.open("crates/cli/src/calibration_probe.lua", "r"))
local probe = probe_file:read("*a")
probe_file:close()

local function run(scenario)
    local result = os.tmpname()
    local events, keys, timer = {}, {}, nil
    local now, pts, drops, speed = 0, 0, 0, 1
    local shaders, linear, pending_seek, quit = {}, true, false, false
    local seeks, sampled = 0, 0
    local env = setmetatable({}, { __index = _G })
    env.mp = {
        create_osd_overlay = function() return { update = function() end } end,
        register_event = function(name, callback) events[name] = callback end,
        add_periodic_timer = function(_, callback) timer = callback end,
        add_forced_key_binding = function(_, name, callback) keys[name] = callback end,
        enable_messages = function() end,
        get_time = function() return now end,
        get_property_number = function(name, default)
            return ({
                ["time-pos"] = pts,
                ["estimated-frame-number"] = math.floor(pts*24 + 0.5),
                ["frame-drop-count"] = drops,
                ["decoder-frame-drop-count"] = 0,
                ["speed"] = speed,
                ["dwidth"] = 1280,
                ["dheight"] = 720,
            })[name] or default
        end,
        get_property = function(name, default)
            local pix=(scenario=="wrong-format" or (scenario=="format-change" and sampled>20)) and "p010"
                or scenario=="ten" and "yuv420p10" or "yuv420p"
            return ({["current-vo"] = "gpu-next", ["gpu-api"] = "vulkan",
                ["video-out-params/hw-pixelformat"] = "",
                ["video-out-params/pixelformat"] = pix,
                ["video-out-params/gamma"] = scenario=="wrong-color" and "pq" or "bt.1886",
                ["video-out-params/primaries"] = "bt.709"})[name] or default
        end,
        get_property_native = function(name, default)
            if name == "osd-dimensions" then
                return { w = 1920, h = 1080, ml = 0, mr = 0, mt = 0, mb = 0 }
            elseif name == "linear-downscaling" then
                return linear
            elseif name == "glsl-shaders" then
                return shaders
            elseif name == "vo-passes" then
                sampled = sampled + 1
                if #shaders == 1 then
                    return { fresh = {
                        { last = 10000000, desc = "base" },
                        { last = 1000000, desc = "Chroma From Luma Prediction (Upscaling Chroma)" },
                    } }
                elseif #shaders > 0 then
                    return { fresh = {
                        { last = 10000000, desc = "base" },
                        { last = 42000000, desc = "ArtCNN C4F16 (Depth-To-Space)" },
                        { last = 1000000, desc = "Chroma From Luma Prediction (Upscaling Chroma)" },
                    } }
                end
                return { fresh = { { last = 10000000, desc = "base" } } }
            end
            return default
        end,
        set_property_number = function(name, value)
            assert(name == "speed")
            speed = value
        end,
        set_property_native = function(name, value)
            if name == "glsl-shaders" then shaders = value
            elseif name == "linear-downscaling" then linear = value
            else error(name) end
        end,
        commandv = function(name, ...)
            if name == "seek" then
                local target, mode = ...
                assert(target == "0" and mode == "absolute+exact")
                assert(not pending_seek, "duplicate seek")
                pending_seek = true
                seeks = seeks + 1
            elseif name == "change-list" then
                if scenario ~= "uncleared" then shaders = {} end
            elseif name == "quit" then quit = true
            else error(name) end
            return true
        end,
    }
    local header = string.format([[
local source_width, source_height = 1280,720
local sample_duration = 6
local renderer_formats = %s
local workload_mode = %q
local out_path = %q
local warmup, last_sample, probe_max = 30,90,22
local heuristic_high = false
local balanced_shaders = %s
local high_shaders = nil
]], scenario=="ten" and "{yuv420p10=true,p010=true}" or "{yuv420p=true,nv12=true}",
        scenario=="chroma" and "chroma" or "standard", result,
        scenario=="chroma" and '{"cfl"}' or '{"cfl","art"}')
    assert(load(header .. probe, "calibration", "t", env))()
    events["file-loaded"]()
    timer()
    assert(sampled == 0, "sampled before first playback-restart")
    events["playback-restart"]()
    if scenario == "cancelled" then
        keys["neon-cal-abort"]()
    elseif scenario == "rewind" then
        pts = 0.1
        timer()
        pts = 0
        timer()
    elseif scenario == "eof" then
        events["end-file"]({reason="eof"})
    elseif scenario == "unexpected-seek" then
        events["seek"]()
    elseif scenario == "wrong-format" or scenario == "wrong-color" then
        for frame = 0,30 do pts=frame/24; now=pts; timer() end
    elseif scenario == "format-change" then
        for frame = 0,91 do pts=frame/24; now=pts; timer() end
    else
        for phase = 1,4 do
            if phase > 1 then
                assert(pending_seek, "tier did not seek to the start")
                events["seek"]()
                local before = sampled
                -- Old timeline may remain visible while seek and decoder settle.
                for _ = 1,30 do now = now + 0.02; pts = pts + 0.01; timer() end
                assert(sampled == before, "sampled before playback-restart")
                pending_seek = false
                pts = 0
                drops = 0
                events["playback-restart"]()
            end
            local start = now
            local slow = #shaders > 1
            local before = sampled
            for frame = 0,143 do
                if quit or pending_seek then break end
                pts = math.floor(frame*1000/24+0.5)/1000
                now = start + frame * (slow and 0.054 or 1/(24*speed))
                drops = slow and math.max(0, math.min(15, frame-40)) or 0
                -- A healthy 60fps source still advances while Lua misses some polls.
                if phase ~= 4 or frame%10 ~= 5 then timer() end
            end
            assert(sampled-before == 60, "incorrect sample count for phase " .. phase)
        end
        assert(seeks == 3 and quit, "all four isolated phases must complete")
    end
    local output = assert(io.open(result, "r"))
    local text = output:read("*a")
    output:close()
    os.remove(result)
    assert(quit, "calibration did not terminate")
    return text
end

local healthy = run("normal")
local rows = {}
for line in healthy:gmatch("[^\n]+") do
    if line ~= "fast" then
        local fields = {}
        for field in line:gmatch("%S+") do fields[#fields+1] = field end
        rows[#rows+1] = fields
    end
end
assert(#rows == 4)
assert(rows[1][1] == "balanced" and tonumber(rows[1][2]) >= 50 and rows[1][3] == "15" and rows[1][16] == "0")
assert(rows[2][1] == "lite" and rows[2][3] == "0" and rows[2][16] == "1")
assert(rows[4][1] == "lite" and rows[4][3] == "0" and rows[4][16] == "1", "missed Lua polls are not slow media pacing")
assert(run("cancelled") == "aborted\n")
assert(run("wrong-format") == "format\n")
assert(run("wrong-color") == "format\n")
assert(run("format-change") == "format\n")
assert(run("chroma"):find("balanced 11.000000 0 60",1,true), "chroma-only probe needs no luma pass")
assert(run("ten"):find("balanced 53.000000",1,true), "10-bit workload uses matching renderer format")
for _, scenario in ipairs({"rewind", "eof", "unexpected-seek"}) do
    assert(run(scenario):find("discontinuity", 1, true), scenario)
end
local uncleared = run("uncleared")
assert(uncleared:find("lite [%d%.]+ %d+ %d+ %d+ %d+ gpu%-next vulkan %d+ %d+ %d+ %d+ 1 "), "uncleared Lite shader chain must be invalid")
print("Calibration phase/pacing smoke passed")
