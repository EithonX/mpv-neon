local calls, observers, events, timers, jobs, painted = {}, {}, {}, {}, {}, {}
local props = {path="https://cdn.example/movie.mkv", seekable=true, duration=200, speed=1,
    ["user-data/neon/pressure"]="Stable", ["stream-open-filename"]="neonbuf://ticket",
    ["demuxer-cache-duration"]=18, ["user-data/neon/disk"]={metered=false,ahead=2097152}}
local inherited_env = {"PATH=/fixture/bin", "GITHUB_TOKEN=fixture", "gh_token=fixture",
    "GH_ENTERPRISE_TOKEN=fixture", "GITHUB_ENTERPRISE_TOKEN=fixture", "NEON_HISTORY_RESUME=fixture",
    "NEON_OPENSUBTITLES_KEY=fixture", "NEON_OPENSUBTITLES_TOKEN=fixture", "NEON_SUBDL_KEY=fixture",
    "SAFE_VALUE=a=b", "GITHUB_TOKEN_HINT=not-a-secret"}
local function assert_clean_env(env)
    assert(type(env)=="table" and #env==3)
    assert(env[1]=="PATH=/fixture/bin" and env[2]=="SAFE_VALUE=a=b"
        and env[3]=="GITHUB_TOKEN_HINT=not-a-secret")
end
local function read(k,d) if props[k]~=nil then return props[k] end return d end
local mp = {
    find_config_file=function() return "fixture" end,
    register_event=function(k,f) events[k]=f end,
    register_script_message=function(k,f) calls[k]=f end,
    observe_property=function(k,_,f) observers[k]=f end,
    get_property=read,get_property_bool=read,get_property_native=read,get_property_number=read,
    add_timeout=function(_,fn)
        local t={run=fn,kill=function(self) self.dead=true end}
        timers[#timers+1]=t
        return t
    end,
    command_native=function(request)
        if request.name=="subprocess" then
            assert_clean_env(request.env)
        end
        return request
    end,
    command_native_async=function(request,cb)
        assert_clean_env(request.env)
        assert(not table.concat(request.args," "):find("cdn.example",1,true))
        local manifest
        if request.stdin_data then
            assert(request.stdin_data:find(props.path,1,true))
        else
            for i=1,#request.args-1 do
                if request.args[i]=="-i" then manifest=request.args[i+1] end
            end
            assert(manifest and manifest~="pipe:0")
            local f=assert(io.open(manifest,"rb"))
            local content=f:read("*a")
            f:close()
            assert(content:find(props.path,1,true))
        end
        jobs[#jobs+1]={cb=cb,manifest=manifest}
        return #jobs
    end,
    abort_async_command=function(id) jobs[id].cancelled=true end,
    commandv=function(name,_,x,_,file)
        if name=="overlay-add" then
            local f=assert(io.open(file,"rb"))
            assert(#f:read("*a")==256*144*4)
            f:close()
            painted[#painted+1]=x
        end
        return true
    end
}
package.loaded.mp=mp
package.loaded["mp.utils"]={
    parse_json=function(v) return v end,format_json=function(v) return v end,
    get_env_list=function() return inherited_env end
}
local original_env,original_dofile=os.getenv,dofile
os.getenv=function(k)
    if k=="NEON_ONLINE_PREVIEWS" then return "1" end
    if k=="TEMP" or k=="TMP" then return original_env(k) end
end
local delegated=false
dofile=function(file)
    assert(file=="fixture")
    mp.register_script_message("thumb",function() delegated=true end)
    mp.register_script_message("clear",function() end)
end
original_dofile("crates/cli/src/thumbfast.lua")
dofile,os.getenv=original_dofile,original_env
events["file-loaded"]()
local function hover(x)
    calls.thumb(x,x,10)
    timers[#timers].run()
end
hover(1)
hover(2)
assert(jobs[1].cancelled)
local frame={status=0,stdout=string.rep("x",256*144*4)}
jobs[2].cb(true,frame)
jobs[1].cb(true,frame)
if jobs[1].manifest then assert(not io.open(jobs[1].manifest,"rb")) end
if jobs[2].manifest then assert(not io.open(jobs[2].manifest,"rb")) end
assert(#painted==1 and painted[1]==2)
hover(3)
props["paused-for-cache"]=true
observers["paused-for-cache"]()
assert(jobs[3].cancelled)
jobs[3].cb(true,frame)
assert(#painted==1)
props["paused-for-cache"]=false
observers["paused-for-cache"]()
calls.thumb(2,20,10)
assert(#jobs==3 and painted[2]==20)
calls.clear()
props.pause=true
props["user-data/neon/pressure"]="Waiting"
observers.pause()
hover(4)
jobs[4].cb(true,{status=1})
calls.thumb(5,5,5)
assert(#jobs==4)
timers[#timers].run()
hover(5)
jobs[5].cb(true,frame)
assert(painted[3]==5)
events["end-file"]()
events["file-loaded"]()
hover(5)
assert(#jobs==6)
props["demuxer-cache-duration"]=1
observers["demuxer-cache-duration"]()
assert(jobs[6].cancelled)
props["demuxer-cache-duration"]=18
for _,url in ipairs({"https://cdn.example/p/"..string.rep("x",128).."/a.mp4","https://cdn.example/a.mp4?sig=a","https://u:p@cdn.example/a.mkv"}) do
    events["end-file"]()
    props.path=url
    events["file-loaded"]()
    calls.thumb(31,10,10)
    assert(#jobs==6 and not delegated)
end
events["end-file"]()
props.path="local.mkv"
events["file-loaded"]()
calls.thumb(1,1,1)
assert(delegated)
local explicit = mp.command_native({name="subprocess",args={"fixture"},env=inherited_env})
assert_clean_env(explicit.env)
assert(#inherited_env==11 and inherited_env[2]=="GITHUB_TOKEN=fixture")
local unrelated = {name="get_property", args={"path"}}
assert(mp.command_native(unrelated)==unrelated and unrelated.env==nil)
print("Preview isolation passed")
