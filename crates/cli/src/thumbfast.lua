local mp = require "mp"
local utils = require "mp.utils"
local source = assert(mp.find_config_file("scripts/.thumbfast-upstream.inc"))
local enabled = os.getenv("NEON_ONLINE_PREVIEWS") == "1" and os.getenv("NEON_PRIVATE") ~= "1"
    and os.getenv("NEON_OFFLINE") ~= "1" and os.getenv("NEON_METERED") ~= "1"

local secrets = {
    GITHUB_TOKEN=true, GH_TOKEN=true, GH_ENTERPRISE_TOKEN=true, GITHUB_ENTERPRISE_TOKEN=true,
    NEON_HISTORY_RESUME=true, NEON_OPENSUBTITLES_KEY=true, NEON_OPENSUBTITLES_TOKEN=true, NEON_SUBDL_KEY=true
}
local function secret(entry)
    local key = entry:match("^([^=]+)=")
    return key and secrets[key:upper()]
end
local function scrub(request)
    if type(request)~="table" or request.name~="subprocess" then return request end
    local env=request.env or utils.get_env_list()
    if type(env)=="string" then env={env} end
    local filtered={}
    for _,entry in ipairs(env) do
        if not secret(entry) then filtered[#filtered+1]=entry end
    end
    request.env=filtered
    return request
end
local run, run_async=mp.command_native,mp.command_native_async
mp.command_native=function(request,...) return run(scrub(request),...) end
mp.command_native_async=function(request,...) return run_async(scrub(request),...) end

local observe = mp.observe_property
mp.observe_property = function(key, kind, fn)
    if key ~= "demuxer-via-network" then return observe(key,kind,fn) end
    local function update()
        local url = mp.get_property("path",""):lower():match("^https?://") ~= nil
        fn(key, url or mp.get_property_bool(key,false))
    end
    observe(key,kind,update)
    observe("path","string",update)
end
local register, upstream = mp.register_script_message, {}
mp.register_script_message = function(name, fn)
    if name == "thumb" or name == "clear" then upstream[name] = fn
    else register(name, fn) end
end
dofile(source)
mp.observe_property = observe
mp.register_script_message = register
if not upstream.thumb or not upstream.clear then return end

local is_windows = package.config:sub(1,1) == "\\"
local width, height, overlay = 256, 144, 61
local serial, active, remote, failed = 0, false, false, false
local job, pending, image, path, cooldown
local frames, failures = {}, 0
local function remove_file(name)
    if name then os.remove(name) end
end
local function temp_path()
    local ok, name = pcall(os.tmpname)
    if not ok or not name then return nil end
    if is_windows and name:sub(1,1) == "\\" then
        local dir = os.getenv("TEMP") or os.getenv("TMP")
        if not dir then return nil end
        name = dir .. name
    end
    return name
end
local function clear()
    serial = serial + 1
    if pending then pending:kill() pending = nil end
    if job then
        job.timeout:kill()
        mp.abort_async_command(job.id)
        remove_file(job.manifest)
        job = nil
    end
    if image then
        mp.commandv("overlay-remove", overlay)
        os.remove(image)
        image = nil
    end
end

local function opaque_route(url)
    local dirs=url:match("^https?://[^/]+/(.*)/[^/]*$")
    if dirs then
        for part in dirs:gmatch("[^/]+") do if #part>=96 then return true end end
    end
    return false
end

local function eligible()
    local pressure = mp.get_property_native("user-data/neon/pressure")
    local paused = pressure == "Waiting" and mp.get_property_bool("pause")
    if cooldown or not enabled or failed or not remote or path ~= mp.get_property("path") or not mp.get_property_bool("seekable")
        or mp.get_property_bool("seeking") or mp.get_property_bool("paused-for-cache")
        or mp.get_property_bool("user-data/neon/retrying") or mp.get_property_number("duration",0) <= 0
        or (pressure ~= "Stable" and not paused)
        or mp.get_property_number("demuxer-cache-duration",0) < 8 * mp.get_property_number("speed",1)
        or not mp.get_property("stream-open-filename",""):match("^neonbuf://")
        or opaque_route(path) or not path:match("^https?://[%w%.:%-_%[%]/~%%]+$") then return false end
    local disk = utils.parse_json(mp.get_property_native("user-data/neon/disk",""))
    return type(disk) == "table" and disk.metered == false and not disk.slow and not disk.failed and not disk.retrying and not disk.prefetch_failure
        and not disk.ram_only and disk.ahead and disk.ahead >= 1048576
end

local function announce(enabled)
    mp.commandv("script-message-to","modernz","thumbfast-info",
        utils.format_json({width=width,height=height,available=true,disabled=not enabled}))
end
local function refresh()
    if not remote then return end
    local ok = not not eligible()
    if ok ~= active then
        active = ok
        if not ok then clear() end
        announce(ok)
    end
end
register("thumbfast-info",function(raw)
    if not remote then return end
    local info = utils.parse_json(raw)
    if info and info.disabled ~= not active then announce(active) end
end)

local function paint(data, x, y)
    local name = temp_path()
    if not name then return false end
    local f = io.open(name,"wb")
    if not f then os.remove(name) return false end
    local written = f:write(data)
    if not f:close() or not written then os.remove(name) return false end
    image = name
    local shown = mp.commandv("overlay-add",overlay,x,y,name,0,"bgra",width,height,width*4)
    if shown then os.remove(name) end
    return shown
end

local function backoff()
    failures = failures + 1
    if failures >= 3 then
        failed = true
    else
        cooldown = mp.add_timeout(failures == 1 and 5 or 30, function()
            cooldown = nil
            refresh()
        end)
    end
    refresh()
end

local function reset()
    clear()
    if cooldown then cooldown:kill() cooldown = nil end
    frames, failures, active, failed = {}, 0, false, false
end

local function capture(token, sec, x, y, bucket)
    pending = nil
    if token ~= serial or not eligible() then return end
    local body = string.format("ffconcat version 1.0\nfile '%s'\noption format_whitelist mov,mp4,m4a,3gp,3g2,mj2,matroska,webm\ninpoint %.3f\n",path,sec)
    local manifest
    local input = "pipe:0"
    local whitelist = "pipe,http,https,tcp,tls"
    if is_windows then
        manifest = temp_path()
        if not manifest then backoff() return end
        local f = io.open(manifest,"wb")
        if not f then remove_file(manifest) backoff() return end
        local written = f:write(body)
        if not f:close() or not written then remove_file(manifest) backoff() return end
        input = manifest
        whitelist = "file,http,https,tcp,tls"
    end
    local filter = "scale=256:144:force_original_aspect_ratio=decrease,pad=256:144:(ow-iw)/2:(oh-ih)/2"
    local args = {os.getenv("NEON_PREVIEW_FFMPEG") or "ffmpeg","-nostdin","-loglevel","error",
        "-protocol_whitelist",whitelist,"-threads","1","-filter_threads","1",
        "-f","concat","-safe","0","-i",input,"-an","-sn","-dn","-vf",filter,
        "-frames:v","1","-threads","1","-pix_fmt","bgra","-f","rawvideo","pipe:1"}
    local size = width*height*4
    local request = {name="subprocess",args=args,playback_only=true,capture_stdout=true,
        capture_stderr=true,capture_size=size+4096}
    if not manifest then request.stdin_data = body end
    local work = {manifest=manifest}
    job = work
    work.id = mp.command_native_async(request,function(ok,result)
        remove_file(work.manifest)
        if job ~= work or serial ~= token then return end
        work.timeout:kill()
        job = nil
        if not eligible() then return end
        if not ok or not result or result.status ~= 0 or #(result.stdout or "") ~= size then
            backoff()
            return
        end
        if not paint(result.stdout,x,y) then failed=true refresh() return end
        failures = 0
        frames[#frames+1] = {bucket=bucket, data=result.stdout}
        if #frames > 6 then table.remove(frames,1) end
    end)
    if not work.id then
        remove_file(work.manifest)
        job = nil
        backoff()
        return
    end
    work.timeout = mp.add_timeout(3,function()
        if job == work then backoff() end
    end)
end

local last
register("thumb", function(seconds,x,y,...)
    if not remote then return upstream.thumb(seconds,x,y,...) end
    local sec = tonumber(seconds)
    x,y=tonumber(x),tonumber(y)
    if not active or not sec or not x or not y or sec < 0 or sec >= mp.get_property_number("duration",0) then return end
    if sec ~= sec or x ~= x or y ~= y or math.abs(x)>65536 or math.abs(y)>65536 then return end
    local bucket = math.floor(sec*4)
    local key = bucket..":"..x..":"..y
    if key == last and (pending or job or image) then return end
    clear()
    last = key
    if not eligible() then refresh() return end
    for i, frame in ipairs(frames) do
        if frame.bucket == bucket then
            table.remove(frames, i)
            frames[#frames+1] = frame
            if not paint(frame.data, x, y) then failed=true refresh() end
            return
        end
    end
    local token = serial
    pending = mp.add_timeout(0.15,function() capture(token,sec,x,y,bucket) end)
end)
register("clear",function(...)
    if remote then clear() else upstream.clear(...) end
end)
mp.register_event("file-loaded",function()
    reset()
    path = mp.get_property("path","")
    remote = path:match("^https?://") ~= nil
    if remote then announce(false) refresh() end
end)
mp.register_event("shutdown",reset)
mp.register_event("end-file",function() reset() remote=false end)
for _,key in ipairs({"user-data/neon/disk","user-data/neon/pressure","paused-for-cache","seeking","speed","pause","demuxer-cache-duration"}) do
    mp.observe_property(key,"native",refresh)
end
