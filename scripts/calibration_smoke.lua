local probe_file = assert(io.open("crates/cli/src/calibration_probe.lua", "r"))
local probe = probe_file:read("*a")
probe_file:close()

local function run(scenario, tier, fps)
    tier, fps = tier or "balanced", fps or 24
    local result = os.tmpname()
    local events, keys, timer = {}, {}, nil
    local now, pts, drops, speed = 0, 0, 0, fps/24
    local shaders = tier=="lite" and {} or scenario=="chroma" and {"cfl"} or {"cfl","art"}
    if scenario=="uncleared" then shaders={"unexpected"} end
    local linear, quit, paused = true, false, true
    local sampled = 0
    local offset = scenario=="cold" and 18 or 0
    local ready_at = scenario=="cold" and 18 or 0
    local env = setmetatable({}, { __index = _G })
    local cost = scenario=="slow" and 53 or scenario=="tight" and 40 or tier=="lite" and 4 or 12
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
                ["frame-drop-count"] = drops,
                ["decoder-frame-drop-count"] = scenario=="decoder-drops" and math.max(0, math.floor(pts*24)-40) or 0,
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
                return { w = scenario=="resize" and sampled>20 and 1800 or 1920, h = 1080, ml = 0, mr = 0, mt = 0, mb = 0 }
            elseif name == "linear-downscaling" then return linear
            elseif name == "glsl-shaders" then return shaders
            elseif name == "pause" then return paused
            elseif name == "vo-passes" then
                if now < ready_at or scenario=="missing-passes" then return nil end
                if not paused then sampled = sampled + 1 end
                if not paused and scenario=="nonfinite-pass" then
                    return {fresh={{last=math.huge, desc="base"}}}
                end
                if not paused and scenario=="intermittent-passes" and sampled%4==0 then return nil end
                if paused and scenario=="cold" then
                    return {fresh={{last=0,desc="base"},
                        {last=0,desc="ArtCNN C4F16 (Depth-To-Space)"},
                        {last=0,desc="Chroma From Luma Prediction (Upscaling Chroma)"}}}
                end
                if #shaders==0 then return {fresh={{last=cost*1000000,desc="base"}}} end
                if #shaders==1 then return {fresh={{last=(cost-1)*1000000,desc="base"},{last=1000000,desc="Chroma From Luma Prediction (Upscaling Chroma)"}}} end
                return {fresh={
                    {last=(cost-2)*1000000,desc="base"},
                    {last=1000000,desc=tier=="high" and "ArtCNN C4F32 (Depth-To-Space)" or "ArtCNN C4F16 (Depth-To-Space)"},
                    {last=1000000,desc="Chroma From Luma Prediction (Upscaling Chroma)"},
                }}
            end
            return default
        end,
        set_property_native = function(name, value)
            if name == "pause" then paused = value
            else error("unexpected renderer mutation: " .. name) end
        end,
        commandv = function(name, ...)
            assert(name ~= "seek", "isolated phase must never seek")
            if name == "quit" then quit = true
            else error(name) end
            return true
        end,
    }
    local header = string.format([[
local source_width,source_height=1280,720
local sample_duration=6
local renderer_formats=%s
local workload_mode=%q
local out_path=%q
local warmup,last_sample,min_samples,reject_samples,reject_ms=30,90,40,12,%.9f
local phase_tier=%q
local phase_fps=%d
local phase_shaders=%s
]], scenario=="ten" and "{yuv420p10=true,p010=true}" or "{yuv420p=true,nv12=true}",
        scenario=="chroma" and "chroma" or "standard", result, 1000/fps*1.15, tier, fps,
        tier=="lite" and "{}" or scenario=="chroma" and '{"cfl"}' or '{"cfl","art"}')
    assert(load(header .. probe, "calibration", "t", env))()
    events["file-loaded"]()
    timer()
    assert(sampled == 0, "sampled before playback-restart")
    events["playback-restart"]()
    if scenario=="duplicate" then events["playback-restart"]() end
    if scenario=="shader-error" then
        events["log-message"]({level="error",prefix="vo/gpu-next/libplacebo",text="Failed executing hook"})
    elseif scenario=="warning" then
        events["log-message"]({level="warn",prefix="vo/gpu-next/libplacebo",text="Spent 42851.0 ms translating HLSL to DXBC"})
        events["log-message"]({level="warn",prefix="vo/gpu-next/libplacebo",text="Shader compilation failed"})
    end
    if scenario=="cold" then
        now=12; timer()
        assert(paused and not quit and sampled==0, "cold shader startup consumed playback or sampling")
        now=18; timer()
    else
        timer()
    end
    if scenario=="missing-passes" then
        assert(paused and not quit, "unverified first frame started playback")
        events["end-file"]({reason="eof"})
    elseif scenario=="uncleared" or scenario=="shader-error" then
        assert(quit and paused, "invalid shader chain not rejected before playback")
    elseif scenario=="cancelled" then keys["neon-cal-abort"]()
    elseif scenario=="eof" then events["end-file"]({reason="eof"})
    elseif scenario=="stalled" then pts=0.1; now=0.1; timer(); now=9; timer()
    elseif scenario=="seek" then events["seek"]()
    elseif scenario=="restart" then pts=0.1; timer(); events["playback-restart"]()
    elseif scenario=="rewind" then pts=0.1; timer(); pts=0; timer()
    else
        assert(not paused, "verified renderer failed to start playback")
        for frame=scenario=="late-first-tick" and 32 or 0,143 do
            if quit then break end
            pts=math.floor(frame*1000/24+0.5)/1000
            now=offset+frame*(scenario=="slow" and 0.06 or 1/(24*speed))
            if scenario=="slow" then drops=math.max(0,frame-40) end
            if scenario=="forward-out-of-range" and frame==75 then pts=12
            elseif scenario=="infinite-pts" and frame==75 then pts=math.huge
            elseif scenario=="clock-rewind" and frame==75 then now=now-2
            elseif scenario=="speed-mismatch" and frame==45 then speed=speed*0.8
            elseif scenario=="drop-counter-reset" then
                drops=frame<40 and 5 or 0
            end
            if scenario=="sparse" then
                if frame%2==0 then timer() end
            elseif scenario=="too-sparse" then
                if frame%5==0 then timer() end
            elseif scenario=="duplicate-ticks" then
                timer(); timer(); timer()
            elseif scenario=="jitter-schedule" then
                -- Deterministic mixed skipped and repeated timer polls.
                if (frame*73+19)%11~=0 then timer() end
                if (frame*31+7)%5==0 then timer() end
            else
                timer()
            end
        end
        if not quit then events["end-file"]({reason="eof"}) end
    end
    local f=assert(io.open(result,"r")); local data=f:read("*a"); f:close(); os.remove(result); os.remove(result..".progress")
    os.remove(result..".diagnostic")
    assert(quit, "phase did not terminate")
    return data
end

local function fields(s)
    local t={}
    for value in s:gmatch("%S+") do t[#t+1]=value end
    assert(#t==17,s)
    return t
end
for _,fps in ipairs({24,60}) do
    for _,tier in ipairs({"lite","balanced","high"}) do
        local healthy=fields(run("normal",tier,fps))
        assert(healthy[1]==tier and healthy[4]=="60" and healthy[13]=="0" and healthy[16]=="1")
        local sparse=fields(run("sparse",tier,fps))
        assert(tonumber(sparse[4])>=40 and tonumber(sparse[4])<=60 and sparse[16]=="1")
    end
    local slow=fields(run("slow","balanced",fps))
    assert(slow[4]=="12" and slow[2]=="53.000000" and slow[17]=="53.000000" and slow[16]=="0")
    for _,tier in ipairs({"lite","balanced","high"}) do
        assert(run("duplicate-ticks",tier,fps)==run("normal",tier,fps),
            "duplicate timer polls inflated frame evidence")
        local jitter=fields(run("jitter-schedule",tier,fps))
        assert(tonumber(jitter[4])>=40 and tonumber(jitter[4])<=60 and jitter[16]=="1",
            "jittered frame observations were not bounded")
        local intermittent=fields(run("intermittent-passes",tier,fps))
        assert(tonumber(intermittent[4])>=40 and tonumber(intermittent[4])<=60)
    end
    assert(run("forward-out-of-range","balanced",fps)=="discontinuity\n",
        "out-of-range PTS after sufficient samples falsely qualified")
    assert(run("infinite-pts","balanced",fps)=="discontinuity\n",
        "infinite PTS after sufficient samples falsely qualified")
    assert(run("clock-rewind","balanced",fps)=="discontinuity\n",
        "regressing elapsed clock falsely qualified")
    assert(run("nonfinite-pass","lite",fps):find("unmeasured",1,true),
        "nonfinite pass timings produced a measurable row")
    assert(run("drop-counter-reset","balanced",fps)=="invalid\n")
    assert(tonumber(fields(run("decoder-drops","balanced",fps))[15])>0)
    assert(fields(run("speed-mismatch","balanced",fps))[16]=="0")
end
local tight=fields(run("tight","balanced",24))
assert(tight[4]=="60" and tight[2]=="40.000000", "tight 24fps must receive full measurement")
assert(run("duplicate")==run("normal"))
assert(run("cancelled")=="aborted\n")
assert(run("wrong-format")=="format\n")
assert(run("wrong-color")=="format\n")
assert(run("format-change")=="format\n")
assert(run("chroma"):find("balanced 12.000000 0 60",1,true))
assert(run("ten"):find("balanced 12.000000",1,true))
for _,scenario in ipairs({"rewind","seek","restart"}) do assert(run(scenario)=="discontinuity\n",scenario) end
for _,scenario in ipairs({"eof","stalled","too-sparse","missing-passes"}) do assert(run(scenario):find("unmeasured",1,true),scenario) end
assert(run("uncleared","lite",24):find("configuration differs",1,true))
assert(run("shader-error"):find("renderer reported a shader error during startup",1,true))
assert(fields(run("warning"))[4]=="60", "ordinary diagnostics must not reject valid rendered samples")
assert(fields(run("cold","balanced",24))[4]=="60", "18s cold shader startup lost render observations")
assert(tonumber(fields(run("late-first-tick","balanced",24))[4])>=40, "late initial advancing tick deadlocked")
assert(fields(run("resize"))[9]=="0")
print("Isolated calibration phase, evidence and pacing smoke passed")
