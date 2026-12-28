-- Actual mpv lifecycle stress driver. All plans/media are synthetic; Python records events and enforces a process deadline.
local mp=require "mp"
local utils=require "mp.utils"
local path=os.getenv("NEON_STRESS_PLAN")
local f=assert(io.open(path,"rb"))
local plan=assert(utils.parse_json(f:read("*a"))); f:close()
local iteration,action,done=0,"init",false
local generation,loads,ends,seen_generation,seen_revision=0,0,0,0,0
local function state()
    return utils.parse_json(mp.get_property_native("user-data/neon/state","") or "")
end
local function catalog()
    return utils.parse_json(mp.get_property_native("user-data/neon/catalog","") or "")
end
local function emit(kind,data)
    data=data or {};data.kind=kind;data.iteration=iteration;data.action=action;data.time=mp.get_time()
    print("NEON_STRESS="..utils.format_json(data))
end
local function snapshot()
    local s=state() or {}
    return {path=mp.get_property("path",""),generation=s.generation,revision=s.revision,
        pos=mp.get_property_number("time-pos",-1),playlist=mp.get_property_number("playlist-playing-pos",-1),
        pause=mp.get_property_bool("pause"),idle=mp.get_property_bool("idle-active"),
        speed=mp.get_property_number("speed"),aid=mp.get_property_number("aid"),sid=mp.get_property_number("sid"),
        seeking=mp.get_property_bool("seeking"),hidden=mp.get_property_native("user-data/neon/pause-indicator-hidden"),
        osc=mp.get_property_native("user-data/osc/visibility"), fullscreen=mp.get_property_bool("fullscreen"),
        margins=mp.get_property_native("user-data/osc/margins"),mouse=mp.get_property_native("mouse-pos"),
        focused=mp.get_property_bool("focused"),osd_scaled=mp.get_property_bool("osd-scale-by-window"),
        osd=mp.get_property_native("osd-dimensions"),loads=loads,ends=ends}
end
local function fail(err)
    if done then return end
    done=true;emit("failure",{message=tostring(err),snapshot=snapshot()});mp.commandv("quit",1)
end
local function check(cond,msg) if not cond then error(msg,2) end end
mp.register_event("file-loaded",function() loads=loads+1 end)
mp.register_event("end-file",function() ends=ends+1 end)
local function wait(label,pred,deadline)
    local start=mp.get_time();action=label
    while not pred() do
        check(mp.get_time()-start<(deadline or 5),"deadline: "..label)
        coroutine.yield()
    end
    emit("check",{latency_ms=(mp.get_time()-start)*1000})
end
local function delay(sec)
    local start=mp.get_time()
    while mp.get_time()-start<sec do coroutine.yield() end
end
local function command(...)
    check(mp.commandv(...),"command rejected: "..tostring(select(1,...)))
end
local function msg(...) command("script-message",...) end
local function prop_bool(k,v)
    check(mp.set_property_bool(k,v),"set bool: "..k)
end
local function prop_number(k,v)
    check(mp.set_property_number(k,v),"set number: "..k)
end
local function live(path,previous)
    local s,c=state(),catalog()
    return mp.get_property("path")==path and not mp.get_property_bool("idle-active") and
        mp.get_property_bool("vo-configured") and mp.get_property_number("time-pos")~=nil and
        s and s.schema==2 and s.generation>previous and c and c.generation==s.generation
end
local function monotonic()
    local s=assert(state(),"missing state")
    check(s.generation>=seen_generation,"generation regressed")
    if s.generation==seen_generation then check(s.revision>=seen_revision,"revision regressed") end
    seen_generation,seen_revision=s.generation,s.revision
    return s
end
local function await_loaded(file,previous)
    wait("load",function() return live(file,previous) end,7)
    generation=monotonic().generation
end
local function binding(name)
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if (b.priority or -1)>=0 and type(b.cmd)=="string" and b.cmd:find(name,1,true) then return true end
    end
    return false
end
local function modal(open)
    if open then
        msg("neon-menu-open-standalone","root")
        wait("menu-open",function()
            return binding("neon-menu-esc") and mp.get_property_bool("user-data/neon/pause-indicator-hidden")
                and (not plan.assets or mp.get_property_native("user-data/osc/visibility")=="never")
        end,3)
    else
        command("keypress","ESC")
        wait("menu-close",function()
            return not binding("neon-menu-esc") and not mp.get_property_bool("user-data/neon/pause-indicator-hidden")
                and (not plan.assets or mp.get_property_native("user-data/osc/visibility")=="auto")
        end,3)
    end
end
local function worker_starts()
    local file=io.open(plan.worker_log,"rb")
    if not file then return 0 end
    local n=0
    for _ in file:lines() do n=n+1 end
    file:close()
    return n
end
local function thumbnail_matches(file_number)
    for _,name in ipairs(utils.readdir(plan.profile,"files") or {}) do
        if name:match("^thumb%-image.*%.bgra$") then
            local f=io.open(plan.profile.."/"..name,"rb")
            if f then
                local raw=f:read(4)
                f:close()
                if raw and #raw==4 then
                    local b,g,r=raw:byte(1,3)
                    if g<70 and ((file_number==1 and r>140 and b<90) or (file_number==2 and b>140 and r<90)) then
                        return true
                    end
                end
            end
        end
    end
    return false
end
local co=coroutine.create(function()
    wait("startup",function() return mp.get_property_bool("idle-active") end,5)
    for index,op in ipairs(plan.operations) do
        iteration=index;action="begin"
        emit("iteration",{operation=op})
        prop_bool("pause",true)
        local previous=generation
        local workers_before=worker_starts()
        if op.transition=="burst" then
            command("loadfile",plan.files[3-op.file],"replace")
            command("loadfile",plan.files[op.file],"replace")
        elseif op.transition=="queue" then
            command("loadfile",plan.files[3-op.file],"replace")
            command("loadfile",plan.files[op.file],"append")
            await_loaded(plan.files[3-op.file],previous)
            previous=generation
            command("playlist-next","force")
        else
            command("loadfile",plan.files[op.file],"replace")
        end
        await_loaded(plan.files[op.file],previous)
        prop_bool("pause",true)
        wait("paused",function() return mp.get_property_bool("pause") end,2)
        -- Rapid successive commands; only the final seek position is authoritative.
        for _,target in ipairs(op.seeks) do command("seek",target,"absolute+exact") end
        local target=op.seeks[#op.seeks]
        wait("seek-burst",function()
            return not mp.get_property_bool("seeking") and math.abs(mp.get_property_number("time-pos",-100)-target)<.24
        end,5)
        monotonic()
        prop_number("aid",op.aid)
        wait("audio-track",function() return mp.get_property_number("aid")==op.aid end,3)
        msg("neon-select-sub","sid",tostring(op.sid),tostring(generation))
        wait("subtitle-track",function() return mp.get_property_number("sid")==op.sid end,3)
        if previous>0 then
            msg("neon-select-sub","sid",tostring(3-op.sid),tostring(previous))
            delay(.09)
            check(mp.get_property_number("sid")==op.sid,"stale generation changed current subtitle track")
            emit("check",{label="stale-generation"})
        end
        msg("neon-speed-set",tostring(op.speed))
        wait("speed",function() return math.abs(mp.get_property_number("speed",-1)-op.speed)<.01 end,3)
        local base=mp.get_property_number("time-pos")
        prop_bool("pause",false)
        wait("resume-progress",function()
            return not mp.get_property_bool("pause") and mp.get_property_number("time-pos",0)>base+.035
        end,4)
        prop_bool("pause",true)
        wait("pause",function() return mp.get_property_bool("pause") end,2)
        if op.modal then modal(true);modal(false) end
        if op.fullscreen and plan.vo=="x11" then
            prop_bool("fullscreen",true)
            wait("fullscreen-on",function() return mp.get_property_bool("fullscreen") end,3)
            prop_bool("fullscreen",false)
            wait("fullscreen-off",function() return not mp.get_property_bool("fullscreen") end,3)
            -- mpv's fullscreen option changes before asynchronous X11 geometry settles.
            -- Require a stable real OSD size before requesting a subsequent physical resize.
            local last_w,last_h,stable_at=nil,nil,mp.get_time()
            wait("fullscreen-geometry",function()
                local d=mp.get_property_native("osd-dimensions") or {}
                if not d.w or not d.h or d.w<=0 or d.h<=0 then return false end
                if d.w~=last_w or d.h~=last_h then
                    last_w,last_h,stable_at=d.w,d.h,mp.get_time()
                end
                return mp.get_time()-stable_at>=.15
            end,3)
            action="resize"
            emit("resize",{width=op.width,height=op.height,before_w=last_w,before_h=last_h})
            local stable_resize=nil
            wait("resize",function()
                local d=mp.get_property_native("osd-dimensions") or {}
                local matched=type(d.w)=="number" and math.abs(d.w-op.width)<=2
                    and type(d.h)=="number" and math.abs(d.h-op.height)<=2
                if not matched then stable_resize=nil; return false end
                stable_resize=stable_resize or mp.get_time()
                return mp.get_time()-stable_resize>=.15
            end,4)
        end
        if op.preview and plan.assets and plan.vo=="x11" then
            local d=mp.get_property_native("osd-dimensions") or {}
            check(d.w and d.h and d.w>0 and d.h>0,"window has no OSD geometry")
            wait("OSC-ready",function()
                return mp.get_property_native("user-data/osc/visibility")=="auto"
                    and not mp.get_property_bool("user-data/neon/pause-indicator-hidden")
            end,3)
            -- Enter the bottom controls from a distinct real pointer location,
            -- not a repeated coordinate left over from a prior fullscreen change.
            command("mouse",math.floor(d.w/2),math.floor(d.h/2))
            delay(.08)
            command("mouse",math.floor(d.w/2),d.h-10)
            wait("OSC-hover",function()
                local margins=mp.get_property_native("user-data/osc/margins")
                return type(margins)=="table" and margins.b>0
            end,3)
            local seek_y=d.h-(mp.get_property_bool("osd-scale-by-window",true) and d.h/12 or 60)
            command("mouse",math.floor(d.w/2),math.floor(seek_y))
            wait("local-thumbnail",function()
                return worker_starts()>workers_before and thumbnail_matches(op.file)
            end,5)
            command("mouse",math.floor(d.w/2),math.floor(d.h/2))
        end
        if op.reload then
            local old=generation
            local pos=mp.get_property_number("time-pos")
            msg("neon-reload-current")
            await_loaded(plan.files[op.file],old)
            wait("reload-restored",function()
                return mp.get_property_bool("pause") and not mp.get_property_bool("seeking")
                    and math.abs(mp.get_property_number("time-pos",-100)-pos)<.25
            end,5)
        end
        if op.stop then
            command("stop")
            wait("stop-idle",function()
                return mp.get_property_bool("idle-active") and not binding("neon-menu-esc")
                    and not binding("neon-search-esc") and
                    not mp.get_property_bool("user-data/neon/pause-indicator-hidden")
            end,4)
        end
        action="complete";emit("complete",{snapshot=snapshot()})
    end
    if not mp.get_property_bool("idle-active") then command("stop");wait("final-idle",function()return mp.get_property_bool("idle-active") end,5) end
    if plan.assets and plan.vo=="x11" then
        wait("idle-OSC-hidden",function()
            local margins=mp.get_property_native("user-data/osc/margins")
            return mp.get_property_native("user-data/osc/visibility")=="never" and type(margins)=="table" and margins.b==0
        end,3)
    end
    action="final-idle";emit("idle-start",{snapshot=snapshot()})
    delay(plan.idle_seconds or 0)
    check(mp.get_property_bool("idle-active") and not binding("neon-menu-esc")
        and not binding("neon-search-esc") and not mp.get_property_bool("user-data/neon/pause-indicator-hidden"),
        "player left idle or retained modal binding without input")
    emit("idle-end",{snapshot=snapshot()})
    action="done";emit("success",{loads=loads,ends=ends});done=true;mp.commandv("quit",0)
end)
mp.add_periodic_timer(.02,function()
    if done then return end
    local ok,err=coroutine.resume(co)
    if not ok then fail(err) end
end)
