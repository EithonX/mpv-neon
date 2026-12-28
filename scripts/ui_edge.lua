package.path = "ui/neon_ui/?.lua;" .. package.path
package.loaded["mp.assdraw"] = { ass_new = function()
    local o = { text = "" }
    function o:new_event() end function o:an() end function o:pos() end
    function o:draw_start() end function o:round_rect_cw() end
    function o:move_to() end function o:line_to() end function o:draw_stop() end
    function o:append(s) self.text = self.text .. s end
    return o
end }

local cases, failures = 0, {}
local function check(name, cond, detail)
    cases = cases + 1
    if not cond then failures[#failures + 1] = name .. (detail and (" :: " .. tostring(detail)) or "") end
end

local handlers, keys, events, observers, overlays, key_opts = {}, {}, {}, {}, {}, {}
local props = {
    volume = 85, speed = 1.0, ["clipboard/text"] = "",
    ["track-list"] = {}, ["chapter-list"] = {}, playlist = {},
    ["audio-device-list"] = { { name = "auto", description = "Autoselect" } },
}
local osd_w, osd_h, mouse_x, mouse_y = 1920, 1080, 960, 540
local now, idle, mock_json = 100, false, nil
local timers, commands, periodic = {}, {}, 0
local flushed_search_keys=false
local cursor_section={enables=0,clears=0,areas=0}
package.loaded["mp"] = {
    create_osd_overlay = function()
        local ov = { data = "", updates=0, update = function(self) self.updates=self.updates+1; return {} end, remove = function() end }
        overlays[#overlays + 1] = ov return ov
    end,
    register_script_message = function(n, f) handlers[n] = f end,
    enable_messages = function() end,
    register_event = function(n, f) events[n] = f end,
    add_key_binding = function(_, n, f) keys[n] = f end,
    observe_property = function(n, _, f) observers[n] = f end,
    add_forced_key_binding = function(k, n, f, o) keys[n] = f key_opts[n] = o end,
    remove_key_binding = function(n) keys[n] = nil end,
    flush_keybindings = function() flushed_search_keys=keys["neon-search-slot"]~=nil and keys["neon-search-esc"]~=nil end,
    set_key_bindings = function(items,name)
        assert(name=="neon-cursor-owner" and #items==0)
        cursor_section.registered=true
    end,
    set_mouse_area = function(x,y,w,h,name)
        assert(x==0 and y==0 and name=="neon-cursor-owner")
        cursor_section.w,cursor_section.h=w,h
        cursor_section.areas=cursor_section.areas+1
    end,
    enable_key_bindings = function(name,flags)
        assert(name=="neon-cursor-owner" and flags=="allow-vo-dragging")
        cursor_section.enabled=true
        cursor_section.enables=cursor_section.enables+1
    end,
    disable_key_bindings = function(name)
        assert(name=="neon-cursor-owner")
        cursor_section.enabled=false
        cursor_section.clears=cursor_section.clears+1
    end,
    get_osd_size = function() return osd_w, osd_h end,
    get_property_bool = function(k) if k == "idle-active" then return idle end return props[k] or false end,
    get_property_number = function(k, d) return props[k] or (k=="playlist-count" and #props.playlist) or d or 0 end,
    get_property_native = function(k) return props[k] end,
    get_property = function(k, d) return props[k] or d or "" end,
    set_property = function(k, v) props[k] = v return true end,
    set_property_bool = function(k, v) props[k] = v return true end,
    set_property_number = function(k, v)
        local local_key=k:match("^file%-local%-options/(.+)$")
        props[local_key or k]=v
        return true
    end,
    osd_message = function(m, duration) commands[#commands + 1] = { "osd", m, duration } end,
    get_time = function() return now end,
    get_mouse_pos = function() return mouse_x, mouse_y end,
    add_timeout = function(delay, f)
        local t = { at = now + delay, f = f, dead = false }
        timers[#timers + 1] = t
        return { kill = function() t.dead = true end }
    end,
    add_periodic_timer = function()
        periodic = periodic + 1 local live = true
        return { kill = function() if live then live = false periodic = periodic - 1 end end }
    end,
    commandv = function(...) commands[#commands + 1] = { ... } return true end,
    command_native = function(c) commands[#commands + 1] = { "native", c } end,
}
package.loaded["mp.utils"] = {
    file_info=function() return nil end,
    parse_json=function() return mock_json end,
    format_json=function(value)
        local parts={}
        local function quote(text)
            return '"'..text:gsub('[%c\\"]',function(c)
                if c=='"' or c=='\\' then return '\\'..c end
                return string.format('\\u%04x',c:byte())
            end)..'"'
        end
        for k,v in pairs(value) do
            local ty=type(v)
            assert(ty=="string" or ty=="number" or ty=="boolean")
            parts[#parts+1]=quote(k)..":"..(ty=="string" and quote(v) or tostring(v))
        end
        return "{"..table.concat(parts,",").."}"
    end,
}
local function advance(dt)
    now = now + dt
    local due, live = {}, {}
    for _, t in ipairs(timers) do
        if not t.dead and t.at <= now then t.dead = true due[#due + 1] = t
        elseif not t.dead then live[#live + 1] = t end
    end
    timers = live
    for _, t in ipairs(due) do t.f() end
end

local R = require "renderer"
local picker
package.loaded["mp.input"] = {get=function(t) picker=t end,select=function(t) picker=t end,
    terminate=function() end}
local Pages = require "pages"
do
    local rows = Pages.build_page("session", {
        picture={luma={status="observed",asset="ArtCNN_C4F16.glsl"},chroma=false},
        subtitles={requested="dual",applied="primary"}, property_failures=2,
        overridden_properties={"https://example.org/private"},worker_drops=0,
    }).items
    local function by_label(label)
        for _, row in ipairs(rows) do
            if row.label == label then return row end
        end
    end
    assert(rows[1].value == "Dual → Primary" and rows[1].submenu=="subtitles")
    assert(by_label("Video signal").submenu=="video_signal" and by_label("Audio signal").submenu=="audio_signal")
    assert(by_label("Luma").value=="ArtCNN C4F16 · Timed pass" and by_label("Chroma").value=="–")
    assert(by_label("Overrides").value=="1" and by_label("Write failures").value=="2"
        and by_label("Worker drops").value=="0")
    assert(Pages.build_page("session",nil).items[1].disabled)
    rows = Pages.build_page("session", {
        subtitles={requested="dual", applied="primary", status="custom_visibility", reason="custom_visibility"},
        user_config_overrides={"scale","secondary-sub-visibility","https://private.invalid"},
        user_config_uncertain=true,
    }).items
    assert(by_label("Status").value=="Custom visibility")
    assert(by_label("Custom settings").value=="Ownership uncertain" and by_label("scale")
        and by_label("secondary-sub-visibility") and not by_label("https://private.invalid"))
    assert(#rows==19)
    for line in io.lines("crates/core/tests/fixtures/url-title-cases.tsv") do
        local url,expected=line:match("^([^\t]+)\t(.+)$")
        assert(url and expected)
        check("shared safe URL label",Pages.display_title(url,"unsafe title")==(
            expected=="-" and "Stream" or expected),url)
    end
    assert(Pages.display_title("https://example.invalid/0123456789abcdef0123456789abcdef.mkv","unsafe title")=="Stream")
    assert(Pages.display_title("https://example.invalid/a%2Fb.mkv","unsafe title")=="Stream")
    assert(Pages.display_title("/tmp/film.mkv","Local title")=="Local title")
    assert(Pages.display_title("/tmp/film.mkv","film.mkv?token=SYNTHETIC")=="film.mkv")
    assert(Pages.display_title("","stale title")=="Neon")
end
local Widgets = require "widgets"
local state = { idle_hub = true, hub_history = true, accent_color = "#FF8232",
    hud_visible = true, shaders = { "A" }, acoustics = "reference", shader_mode = "auto" }

do
    local saved_props={}
    for k,v in pairs(props) do saved_props[k]=v end
    local nav_state={generation=71,subtitles={}}
    mock_json=nav_state
    props["user-data/neon/state"]="{}"
    props["playlist-playing-pos"],props["playlist/0/id"],props.path=0,17,"movie.mkv"
    props.seekable,props.duration,props["time-pos"],props.pause=true,40,7.6,true
    props.sid,props["secondary-sid"]=1,2
    props["track-list"]={{type="sub",id=1,codec="subrip",["ff-index"]=2},
        {type="sub",id=2,codec="ass",["ff-index"]=3}}
    props["sub-fps"],props["sub-speed"],props["sub-delay"],props["secondary-sub-delay"]=0,1.1,.5,-.25
    props["play-direction"],props["rebase-start-time"]="forward",true
    props["sub-lines"]={{start=2,["end"]=3,text="First"},{start=4,["end"]=4.5,text=" "},
        {start=5,["end"]=4,text="Invalid"},{start=6,["end"]=8,text="Second"},{start=11,["end"]=12,text="Third"}}
    props["secondary-sub-lines"]={{start=4,["end"]=5,text="Uno"},{start=9,["end"]=10,text="Dos"}}

    local function row(page,key)
        for _,item in ipairs(page.items) do
            if item.key==key or item.label==key then return item end
        end
    end
    local function dialogue(slot,operation)
        return row(Pages.build_page("dialogue_navigation",nav_state),"dialogue:"..slot..":"..operation)
    end
    local function jumped(label, target)
        local last=commands[#commands]
        check(label,last[1]=="seek" and tonumber(last[2]) and math.abs(tonumber(last[2])-target)<.000001
            and last[3]=="absolute+exact",table.concat(last," "))
    end
    local function warned(label, text)
        local last=commands[#commands]
        check(label,last[1]=="osd" and last[2]==text,last[2])
    end

    local submenu=row(Pages.build_page("subtitles",nav_state),"Dialogue navigation")
    check("dialogue navigation in subtitle menu",submenu and submenu.submenu=="dialogue_navigation" and not submenu.disabled)
    local previous=dialogue("sid","previous")
    check("selected text primary enables navigation",previous and not previous.disabled)
    if previous then
        previous.action(); jumped("previous excludes current and ignores blank invalid cues",2.71)
        dialogue("sid","replay").action(); jumped("replay uses primary cue start with timing",7.11)
        dialogue("sid","next").action(); jumped("next uses primary cue start",12.61)
        check("dialogue seek does not alter pause",props.pause)
        props["time-pos"],props.pause=10,false
        dialogue("secondary-sid","previous").action(); jumped("secondary previous uses secondary delay",4.16)
        dialogue("secondary-sid","replay").action(); jumped("secondary replay uses independent timeline",9.66)
        dialogue("secondary-sid","next").action(); warned("secondary cannot invent next cue","No next text line in memory")
        check("dialogue seek does not force pause",not props.pause)
        props["time-pos"]=4
        dialogue("sid","replay").action(); warned("no replay in gap","No current text line")
        dialogue("sid","previous").action(); jumped("previous in gap seeks preceding cue",2.71)
        local stale=dialogue("sid","next")
        props["track-list"][1]["external-filename"]="replacement.srt"
        stale.action(); warned("reused track id invalidates stale action","Subtitle track changed")
        props["track-list"][1]["external-filename"]=nil
        stale=dialogue("sid","next")
        mock_json={generation=72}
        stale.action(); warned("old media generation cannot seek newly loaded file","Playback changed")
        mock_json=nav_state
        props["track-list"][1].codec="hdmv_pgs_subtitle"
        local bitmap=dialogue("sid","next")
        check("bitmap navigation disabled",bitmap.disabled)
        bitmap.action(); warned("bitmap line navigation fails closed","Text subtitle required")
        props["track-list"][1].codec="subrip"
        props["sub-fps"]=25
        dialogue("sid","next").action(); warned("unverified frame mapping unavailable","Subtitle timing unsupported")
        props["sub-fps"]=0
        local original_native=package.loaded["mp"].get_property_native
        package.loaded["mp"].get_property_native=function(k)
            if k=="sub-lines" then props["sub-delay"]=.8 end
            return original_native(k)
        end
        dialogue("sid","next").action(); warned("mid-query timing change cancels jump","Subtitle timing changed")
        package.loaded["mp"].get_property_native=original_native
        props["sub-delay"]=.5
        props.seeking=true
        dialogue("sid","next").action(); warned("inflight seek does not compound","Wait for seeking to finish")
        props.seeking=nil
        props.seekable=false
        local unavailable=dialogue("sid","next")
        check("nonseekable navigation disabled",unavailable.disabled)
        unavailable.action(); warned("nonseekable media has no fixed fallback","Playback is not seekable")
        props.seekable=true
        local lines=props["sub-lines"]
        props["sub-lines"]=nil
        dialogue("sid","next").action(); warned("unavailable cache does not fake a jump","Text lines unavailable")
        props["sub-lines"]={}
        dialogue("sid","next").action(); warned("empty cache reports no next line","No next text line in memory")
        props["sub-lines"]=lines
        props["sub-speed"],props["sub-delay"],props.duration=1,0,6000
        props["time-pos"]=9
        props["sub-lines"]={{start=8,["end"]=8.3,text="Expired"},{start=2,["end"]=10,text="Active"},
            {start=1,["end"]=1.5,text="Earlier"}}
        dialogue("sid","previous").action()
        jumped("unsorted overlapping lines preserve predecessor of active cue",1.01)
        local huge={}
        for i=1,50000 do huge[i]={start=i*.1,["end"]=i*.1+.08,text="Large dialogue"} end
        props["sub-lines"],props["time-pos"]=huge,2500.05
        local target=dialogue("sid","previous")
        local original_match,calls=string.match,0
        string.match=function(text,pattern,...)
            if pattern=="%S" and text=="Large dialogue" then calls=calls+1 end
            return original_match(text,pattern,...)
        end
        local started=os.clock()
        target.action()
        string.match=original_match
        jumped("50k previous line remains precise",2499.91)
        print(string.format("50k previous dialogue: %.1fms, %d text validations",(os.clock()-started)*1000,calls))
        check("previous dialogue validates each cue at most once",calls<=#huge,calls)
        props["sub-lines"]=lines
    end

    props["time-pos"],props.duration=7.6,5000
    local stale_time=row(Pages.build_page("playback",nav_state),"Go to time…")
    local stale_reload=row(Pages.build_page("playback",nav_state),"Reload current")
    props["time-pos"]=nil
    stale_time.action()
    warned("preload rejects stale time action","Playback changed")
    check("preload cannot open stale time prompt",not Pages.input_active())
    stale_reload.action()
    warned("preload rejects stale reload action","Playback changed")
    for _,label in ipairs({"Go to time…","A-B loop","Loop file","Reload current"}) do
        local control=row(Pages.build_page("playback",nav_state),label)
        check("preloaded file defers playback control "..label,control and control.disabled)
    end
    check("preloaded file defers dialogue navigation",dialogue("sid","next").disabled)
    check("preloaded file defers A-B start",row(Pages.build_page("ab_loop",nav_state),"Set start here").disabled)
    props["time-pos"],props.duration=7.6,5000
    local time=row(Pages.build_page("playback",nav_state),"Go to time…")
    check("playback has exact time entry",time and not time.disabled)
    if time then
        time.action()
        check("precise prompt default",picker.default_text=="00:00:07.600" and Pages.input_active())
        local valid={{"0",0},{"12.125",12.125},{"1:02.050",62.05},{"1:01:01.250",3661.25},{"120:00",7200}}
        -- Last form is valid but outside the current file, so extend only this test.
        for _,pair in ipairs(valid) do
            props.duration=8000
            picker.submit(pair[1]); jumped("absolute input "..pair[1],pair[2])
            check("valid input closes prompt",not Pages.input_active())
            time.action()
        end
        props.duration=40
        for _,bad in ipairs({"-1","1:70","1:1","1:60:00","1:02:60","1e2","12.1234","nan","40","41"}) do
            local count=#commands
            picker.submit(bad)
            local reason=(bad=="40" or bad=="41") and "Time is outside this video" or "Enter a time like 1:23:45.250"
            check("invalid time does not seek "..bad,#commands==count)
            check("invalid input keeps editable draft and explains error",Pages.input_active() and picker.default_text==bad
                and picker.prompt==reason)
        end
        local stale_input=picker
        mock_json={generation=72}
        stale_input.submit("12")
        warned("stale exact time prompt cannot seek new file","Playback changed")
        check("stale prompt closes",not Pages.input_active())
        mock_json=nav_state
        time.action()
        local canceled=picker
        Pages.cancel_input()
        local count=#commands
        canceled.submit("5")
        check("canceled time prompt is inert",#commands==count)
    end
    for k in pairs(props) do props[k]=nil end
    for k,v in pairs(saved_props) do props[k]=v end
    mock_json,picker=nil,nil
end

do
    local saved_props={}
    for k,v in pairs(props) do saved_props[k]=v end
    local old_now,old_periodic=now,periodic
    local nav={generation=81,subtitles={}}
    mock_json=nav
    props["user-data/neon/state"]="{}"
    props["playlist-playing-pos"],props["playlist/0/id"],props.path=0,18,"loop.mkv"
    props.seekable,props.duration,props["time-pos"],props.pause=true,40,5.125,true
    props["ab-loop-a"],props["ab-loop-b"],props["ab-loop-count"],props["remaining-ab-loops"]="no","no","inf",-1
    local original_set=package.loaded["mp"].set_property
    package.loaded["mp"].set_property=function(key,value)
        local k=key:match("^file%-local%-options/(ab%-loop%-.+)$")
        if k then
            props[k]=k=="ab-loop-count" and value or tonumber(value) or value
            if k=="ab-loop-count" then props["remaining-ab-loops"]=value=="inf" and -1 or tonumber(value) end
            return true
        end
        return original_set(key,value)
    end
    local function row(page,key)
        for _,item in ipairs(Pages.build_page(page,nav).items) do
            if item.label==key or item.key==key then return item end
        end
    end
    check("loop in playback menu",row("playback","A-B loop").submenu=="ab_loop")
    check("end disabled before start",row("ab_loop","Set end here").disabled)
    row("ab_loop","Set start here").action()
    check("A point applied and exact",props["ab-loop-a"]==5.125 and props["ab-loop-b"]=="no")
    props["time-pos"]=4
    row("ab_loop","Set end here").action()
    check("reversed point rejected",props["ab-loop-b"]=="no")
    props["time-pos"]=10
    row("ab_loop","Set end here").action()
    check("B point applied",props["ab-loop-b"]==10)
    check("loop status describes actual range",row("playback","A-B loop").value=="00:05 – 00:10")
    row("loop_count","3").action()
    check("loop count changes file-local",props["ab-loop-count"]=="3")
    row("ab_loop","Edit end").action()
    picker.submit("2")
    check("invalid time keeps edit open",Pages.input_active() and picker.prompt=="Set start before end")
    picker.submit("12.375")
    check("valid end precise",props["ab-loop-b"]==12.375 and not Pages.input_active())
    local stale=row("ab_loop","Clear loop")
    props["ab-loop-b"]=13
    stale.action()
    check("stale clear cannot erase new range",props["ab-loop-a"]==5.125 and props["ab-loop-b"]==13)
    row("ab_loop","Clear loop").action()
    check("clear verifies both markers",props["ab-loop-a"]=="no" and props["ab-loop-b"]=="no")
    check("loop controls preserve paused state",props.pause==true)
    package.loaded["mp"].set_property=original_set
    props.pause=false
    row("sleep_timer","Custom time…").action()
    picker.submit("0")
    check("invalid sleep time retains editable prompt",Pages.input_active() and picker.prompt=="Enter 1–720 minutes")
    picker.submit("1")
    check("one-minute timer armed",row("playback","Sleep timer").value=="01:00")
    advance(59)
    check("timer has not paused early",not props.pause and row("playback","Sleep timer").value=="00:01")
    advance(1)
    check("timer pauses once and clears",props.pause and row("playback","Sleep timer").value=="Off")
    local expired=0
    Pages.on_sleep_expire=function() expired=expired+1 end
    props.pause=false
    idle=true
    row("sleep_timer","Custom time…").action(); picker.submit("1")
    advance(60)
    check("idle timer expiry reaches pending recovery owner without forcing unrelated playback",expired==1 and not props.pause
        and row("playback","Sleep timer").value=="Off")
    Pages.on_sleep_expire=nil
    idle=false
    props.pause=false
    row("sleep_timer","15 min").action()
    local cancel=row("sleep_timer","Cancel timer")
    cancel.action()
    advance(901)
    check("cancelled timer cannot pause later",not props.pause and row("playback","Sleep timer").value=="Off")
    row("sleep_timer","Custom time…").action(); picker.submit("1")
    local previous=row("sleep_timer","Cancel timer")
    row("sleep_timer","30 min").action()
    previous.action()
    check("stale cancel cannot cancel replacement",row("playback","Sleep timer").value=="30:00")
    advance(61)
    check("replaced shorter timer is inert",not props.pause)
    row("sleep_timer","Cancel timer").action()
    check("sleep timers release periodic ownership",periodic==old_periodic)
    now=old_now
    for k in pairs(props) do props[k]=nil end
    for k,v in pairs(saved_props) do props[k]=v end
    mock_json,picker=nil,nil
end

do
    props.playlist = {
        {id=71,filename="https://user:pw@cdn.domain/Folder/Title+One%20E01.mkv?sig=secret",title="https://user:pw@cdn.domain/secret"},
        {id=72,filename="https://cdn.domain/Show%2Fsecret.mkv"},
        {id=73,filename="https://cdn.domain/abcd1234567890abcd1234567890.mp4"},
        {id=74,filename="C:\\Movies\\My Film.mkv"},
    }
    for i=5,30 do props.playlist[i]={id=i,filename=i..".mkv"} end
    props["playlist-pos"],props["playlist-playing-pos"]=20,20
    local page=Pages.build_page("playlist",state)
    check("queue opens on playing item",page.focus==22 and page.items[22].pill=="NOW")
    check("url label keeps plus",page.items[2].label=="Title+One E01.mkv",page.items[2].label)
    check("unsafe queue labels hidden",page.items[3].label=="Stream 2" and page.items[4].label=="Stream 3")
    check("windows basename",page.items[5].label=="My Film.mkv")
    page.items[1].action()
    check("filter follows current",picker.default_item==21 and #picker.items==30)
    props.playlist[1],props.playlist[2]=props.playlist[2],props.playlist[1]
    picker.submit(1)
    check("queue follows id",commands[#commands][1]=="playlist-play-index" and commands[#commands][2]==1)
    table.remove(props.playlist,2)
    page.items[1].action()
    picker.submit(1)
    check("removed item cancels",commands[#commands][1]=="osd")
    props.playlist={
        {id=81,filename="/media/The Lanterns Beyond the Northern Horizon of the Forgotten City Episode 001.mkv"},
        {id=82,filename="/media/The Lanterns Beyond the Northern Horizon of the Forgotten City Episode 002.mkv"},
        {id=83,filename="/media/The Lanterns Beyond the Northern Horizon of the Forgotten City S01E03.1080p.BluRay.Remux.FLAC2.0.H.264-Example.mkv"},
    }
    props["playlist-pos"],props["playlist-playing-pos"]=0,0
    local bengali=("অন্তর্নিহিত পৃথিবীর দীর্ঘতম দৃশ্যের গল্প "):rep(3).."Episode 042.mkv"
    for _,width in ipairs({0,8,16,42,80,140,200,280}) do
        for _,offset in ipairs({0,8,16,64}) do
            local fitted=R.fit_queue_title(bengali,16,width,offset)
            check("queue title is width-bounded "..width.."/"..offset,R.estimate_width(fitted,16)<=width,fitted)
        end
    end
    check("short filenames stay exact",R.fit_queue_title("Episode 1.mkv",16,300,64)=="Episode 1.mkv")
    check("generic tail remains distinguishing",
        R.fit_queue_title(("Long common title "):rep(10).."Version A.mkv",16,150,0)
        ~=R.fit_queue_title(("Long common title "):rep(10).."Version B.mkv",16,150,0))
    local long_queue=Pages.build_page("playlist",state)
    for _,offset in ipairs({0,8,16}) do
        local ass=R.render_panel({x=12,y=12,w=296,h=220,items=long_queue.items,title=long_queue.title,
            selected=1,max_rows=5,scroll=1,scale=.75,row_h=33,pad=8,header_h=30},"#FF8232",offset)
        check("compact playlist keeps visible episode one at "..offset,ass:find("Episode 001.mkv",1,true)~=nil)
        check("compact playlist keeps visible episode two at "..offset,ass:find("Episode 002.mkv",1,true)~=nil)
        check("compact playlist keeps embedded episode at "..offset,ass:find("S01E03",1,true)~=nil)
    end
    props.playlist={} props["playlist-pos"],props["playlist-playing-pos"]=nil,nil
    props["user-data/neon/lookup"]="88"
    props["user-data/neon/segments"]="{}"
    state.generation=88
    mock_json={generation=88,revision=1,total=0,chapters="empty",items={}}
    local rows=Pages.build_page("segments",state).items
    rows[#rows].action()
    picker.submit("52991 3")
    check("episode override",commands[#commands][2]=="neon-lookup-episode" and commands[#commands][3]=="88" and commands[#commands][5]=="3")
    props["user-data/neon/aniskip-episode-hint"]="88:5"
    rows[#rows].action()
    check("detected episode disclosed",picker.prompt=="MAL ID [episode] · detected 5")
    picker.submit("52991")
    check("explicit MAL ID accepts disclosed episode",commands[#commands][2]=="neon-lookup-episode" and commands[#commands][5]=="5")
    rows[#rows].action()
    picker.submit("52991 7")
    check("episode override beats detected hint",commands[#commands][5]=="7")
    props["user-data/neon/aniskip-episode-hint"]="87:5"
    rows[#rows].action()
    picker.submit("52991")
    check("stale episode hint cannot select",commands[#commands][1]=="osd")
    props["user-data/neon/aniskip-episode-hint"]=nil
    rows[#rows].action()
    picker.submit("52991 0")
    check("invalid episode",commands[#commands][1]=="osd")
    rows[#rows].action()
    props["user-data/neon/lookup"]=nil
    picker.submit("52991 3")
    check("stale correction",commands[#commands][2]=="Skip segments changed")
    props["user-data/neon/skipdb-lookup"]="88"
    rows=Pages.build_page("segments",state).items
    rows[#rows].action()
    picker.submit("tt0903747 1 2")
    check("SkipDB lookup uses explicit episode identity",commands[#commands][2]=="neon-lookup-skipdb"
        and commands[#commands][3]=="88" and commands[#commands][4]=="tt0903747" and commands[#commands][6]=="2")
    rows[#rows].action()
    picker.submit("tt0816692")
    check("SkipDB supports movies",commands[#commands][2]=="neon-lookup-skipdb" and #commands[#commands]==4)
    rows[#rows].action()
    picker.submit("https://example.invalid/")
    check("SkipDB rejects non-ID",commands[#commands][1]=="osd")
    rows[#rows].action()
    props["user-data/neon/skipdb-lookup"]=nil
    picker.submit("tt0816692")
    check("SkipDB expires changed media",commands[#commands][2]=="Skip segments changed")
    props["user-data/neon/lookup"]="88"
    props["user-data/neon/anilist-title-hint"]="Fixture Season 2"
    props["user-data/neon/aniskip-episode-hint"]="88:5"
    props["user-data/neon/anilist"]=nil
    local ani=Pages.build_page("anilist",state)
    local before=#commands
    ani.items[1].action()
    check("title consent prompt no network before submit",#commands==before and picker.default_text=="Fixture Season 2")
    picker.submit("Edited title")
    check("title search sends confirmed text only",commands[#commands][2]=="neon-anilist-search"
        and commands[#commands][3]=="88" and commands[#commands][4]=="Edited title" and #commands[#commands]==4)
    props["user-data/neon/anilist"]="{}"
    mock_json={generation=88,request=12,status="Choose the matching season or entry",more=true,candidates={
        {id=101,mal_id=501,title="Fixture Story",year=2023,format="TV",episodes=12},
        {id=102,mal_id=502,title="Fixture Story",romaji="Fixture Story 2nd Season",year=2025,format="TV",episodes=24},
        {id=103,title="Fixture Story OVA"},
    }}
    ani=Pages.build_page("anilist",state)
    check("ambiguous AniList rows require entry selection",ani.items[4].submenu=="anilist-entry:88:12:101"
        and ani.items[5].submenu=="anilist-entry:88:12:102")
    local entry=Pages.build_page(ani.items[5].submenu,state)
    check("season entry shows alternate title",entry.items[2].label=="Fixture Story 2nd Season")
    entry.items[#entry.items].action()
    check("episode consent prefilled from local hint",picker.default_text=="5",tostring(picker.default_text))
    picker.submit("17")
    check("candidate selection sends scoped identity and episode",commands[#commands][2]=="neon-anilist-choose"
        and commands[#commands][3]=="88" and commands[#commands][4]=="12"
        and commands[#commands][5]=="102" and commands[#commands][6]=="17")
    entry=Pages.build_page(ani.items[6].submenu,state)
    check("missing MAL mapping cannot be selected",entry.items[#entry.items].disabled)
    entry=Pages.build_page(ani.items[4].submenu,state)
    entry.items[#entry.items].action()
    picker.submit("17")
    check("episode outside selected season refused",commands[#commands][1]=="osd")
    entry.items[#entry.items].action()
    mock_json={generation=88,request=13,candidates={}}
    picker.submit("3")
    check("stale AniList result refused",commands[#commands][2]=="AniList results changed")
    props["user-data/neon/lookup"],props["user-data/neon/anilist"],props["user-data/neon/anilist-title-hint"],props["user-data/neon/aniskip-episode-hint"]=nil,nil,nil,nil
    props["user-data/neon/segments"],state.generation,mock_json=nil,nil,nil
    props["chapter-list"]={{time=0,title="Intro"},{time=40,title="Story"}}
    rows=Pages.build_page("chapters",state).items
    props["chapter-list"][2]={time=80,title="Other"}
    rows[2].action()
    check("stale chapter ignored",commands[#commands][2]=="Chapters changed")
    props["chapter-list"]={}
end

do
    local function row(page,label)
        for _,item in ipairs(Pages.build_page(page,state).items) do
            if item.label==label then return item end
        end
        error("Missing "..label)
    end
    do
        local tracks, aid = props["track-list"], props.aid
        props["track-list"]={{id=7,type="audio",lang="en",title="Dub"}}
        local old_live,old_catalog,old_path,old_pos,old_id,old_json=props["user-data/neon/state"],props["user-data/neon/catalog"],props.path,props["playlist-playing-pos"],props["playlist/0/id"],mock_json
        local old_time=props["time-pos"]
        state.generation=46
        state.track_continuity={scope="series",audio="unavailable",primary="ambiguous",secondary="carried"}
        local mp=require "mp"
        local old_number=mp.get_property_number
        mp.get_property_number=function(k,d)
            if k=="aid" then return d,"property unavailable" end
            return old_number(k,d)
        end
        check("loading audio menu survives native missing aid multi-return",pcall(Pages.build_page,"audio",state))
        check("loading audio sync disables without native aid",row("audio_sync","Reset delay").disabled)
        mp.get_property_number=old_number
        props["user-data/neon/state"],props["user-data/neon/catalog"],mock_json="{}",nil,{generation=46,tracks={}}
        props.path,props["playlist-playing-pos"],props["playlist/0/id"]="a.mkv",0,1
        check("continuity disabled before current catalog",row("audio","Track continuity").disabled and row("subtitles","Track continuity").disabled)
        check("continuity page has no premature actions",row("track_continuity","Unavailable").disabled)
        props["user-data/neon/catalog"]="{}"
        mock_json={generation=45,tracks={}}
        check("continuity disabled on stale generation",row("audio","Track continuity").disabled)
        mock_json={generation=46,tracks={}}
        props["time-pos"]=0
        idle=true
        check("continuity disabled in idle",row("audio","Track continuity").disabled)
        idle=false
        check("audio continuity scope",row("audio","Track continuity").value=="Same series")
        check("subtitle continuity shared",row("subtitles","Track continuity").submenu=="track_continuity")
        check("unavailable remembered audio shown",row("track_continuity","Audio").value=="Unavailable · defaults")
        check("ambiguous remembered subtitle shown",row("track_continuity","Primary track").value=="Ambiguous · defaults")
        check("carried secondary shown",row("track_continuity","Secondary track").value=="Remembered")
        row("track_continuity","Keep choices for playlist").action()
        check("playlist scope generation",commands[#commands][2]=="neon-track-scope"
            and commands[#commands][3]=="playlist" and commands[#commands][4]=="46")
        state.track_continuity.scope="playlist"
        row("track_continuity","Keep choices for playlist").action()
        check("disable playlist scope",commands[#commands][3]=="series")
        local defaults=row("track_continuity","Use defaults")
        defaults.action()
        check("clear choices generation",commands[#commands][2]=="neon-track-defaults" and commands[#commands][3]=="46")
        props["playlist/0/id"]=2
        defaults.action()
        check("stale continuity action refused",commands[#commands][1]=="osd" and commands[#commands][2]=="Playback changed")
        props["playlist/0/id"]=1
        props["user-data/neon/catalog"]=nil
        defaults.action()
        check("continuity catalog loss refuses stale action",commands[#commands][1]=="osd" and commands[#commands][2]=="Playback changed")
        props["user-data/neon/catalog"]="{}"
        row("audio","English · Dub").action()
        check("audio selection guarded",commands[#commands][2]=="neon-select-audio"
            and commands[#commands][3]=="7" and commands[#commands][4]=="46")
        props.aid="no"
        check("actual Off checked",row("audio","None").checked)
        props.aid=nil
        check("unknown audio not Off",not row("audio","None").checked)
        row("audio","None").action()
        check("audio Off guarded",commands[#commands][2]=="neon-select-audio" and commands[#commands][3]=="0")
        props["track-list"],props.aid=tracks,aid
        props["user-data/neon/state"],props["user-data/neon/catalog"],props.path,props["playlist-playing-pos"],props["playlist/0/id"],mock_json=old_live,old_catalog,old_path,old_pos,old_id,old_json
        props["time-pos"]=old_time
        state.generation,state.track_continuity=nil,nil
    end
    local old_audio_tracks,old_aid=props["track-list"],props.aid
    props["track-list"]={{id=1,type="audio",codec="aac"},{id=2,type="audio",codec="aac"}}
    props.aid=1
    props["audio-delay"],props["avsync"]=0,-0.043
    local actions=Pages.build_page("audio_sync",state).items
    actions[2].action()
    check("fine negative sync",math.abs(props["audio-delay"]+0.025)<1e-6)
    actions[7].action()
    check("fine positive sync",math.abs(props["audio-delay"]-0.075)<1e-6)
    actions[4].action()
    check("fine reset",props["audio-delay"]==0)
    props["audio-delay"]=.12
    assert(Pages.adjust_audio_delay(.1,false))
    props.aid=2
    Pages.track_changed()
    check("audio track change restores original delay",math.abs(props["audio-delay"]-.12)<.0001)
    assert(Pages.adjust_audio_delay(.1,false))
    props["audio-delay"]=.4
    props.aid=1
    Pages.track_changed()
    check("audio track change respects external timing override",props["audio-delay"]==.4)
    assert(Pages.adjust_audio_delay(.1,false))
    Pages.release_owned_timing()
    check("unload releases owned audio delay",math.abs(props["audio-delay"]-.4)<.0001)
    assert(Pages.adjust_audio_delay(.1,false))
    props["audio-delay"]=.8
    Pages.release_owned_timing()
    check("unload preserves explicit audio delay override",props["audio-delay"]==.8)
    props["audio-delay"]=0
    props["track-list"],props.aid=old_audio_tracks,old_aid
    Pages.reset_timing()
    check("signed avsync",row("audio_signal","A/V sync").value=="-43 ms")
    props["audio-out-params/format"]="spdif-ac3"
    check("encoded format",row("audio_signal","Format").value=="Passthrough")
    props["audio-out-params/format"]=nil
    props["container-fps"],props.speed=25,2
    props["vo-passes"]={fresh={{avg=1000000},{avg=2500000}}}
    check("actual frame budget",row("video_signal","Frame budget").value=="20.00 ms")
    check("sum render passes",row("video_signal","Render passes").value=="3.50 ms")
    props["vo-passes"].fresh[2].avg=nil
    check("partial render timing unknown",row("video_signal","Render passes").value=="–")
    do
        local signal_props={
            ["estimated-vf-fps"]=50, ["video-params/w"]=3840, ["video-params/h"]=2160,
            ["video-params/hw-pixelformat"]="", ["video-params/pixelformat"]="yuv420p10",
            ["video-params/gamma"]="pq", ["video-params/primaries"]="bt.2020",
            ["video-out-params/w"]=1920, ["video-out-params/h"]=1080,
            ["video-out-params/hw-pixelformat"]="p010",
            ["video-target-params/gamma"]="srgb", ["video-target-params/primaries"]="bt.709",
            ["osd-dimensions"]={w=1920,h=1080,ml=88,mr=88,mt=49,mb=50},
            ["gpu-api"]="d3d11", ["current-vo"]="gpu-next",
            ["tone-mapping"]="spline", ["scale"]="spline36",
            ["cscale"]="spline36", ["dscale"]="hermite",
        }
        local previous={}
        for k,v in pairs(signal_props) do previous[k]=props[k]; props[k]=v end
        check("frame budget uses post-filter cadence",row("video_signal","Frame budget").value=="10.00 ms")
        check("source and renderer pixel formats distinct",row("video_signal","Pixel format").value=="yuv420p10"
            and row("video_signal","Render input").value=="1920×1080 · p010")
        check("source and rendered image sizes distinct",row("video_signal","Source size").value=="3840×2160"
            and row("video_signal","Rendered image").value=="1744×981")
        check("source and target colors distinct",row("video_signal","Transfer").value=="pq"
            and row("video_signal","Output transfer").value=="srgb"
            and row("video_signal","Output primaries").value=="bt.709")
        check("renderer and API read back",row("video_signal","Output").value=="gpu-next · d3d11")
        props["video-target-params/gamma"]=nil
        props["video-target-params/primaries"]=nil
        props["video-out-params/w"]=nil
        props["video-out-params/h"]=nil
        props["video-out-params/hw-pixelformat"]=nil
        check("missing target does not reuse source",row("video_signal","Output transfer").value=="–"
            and row("video_signal","Output primaries").value=="–"
            and row("video_signal","Render input").value=="–")
        props["vo-passes"]={fresh={{avg=math.huge}}}
        check("nonfinite render pass unknown",row("video_signal","Render passes").value=="–")
        for k in pairs(signal_props) do props[k]=previous[k] end
    end
    props["container-fps"],props.speed,props["vo-passes"]=nil,1,nil
    local devices=props["audio-device-list"]
    props["audio-device-list"]={{name="usb/a",description="Headphones"}}
    props.aid,props.pause,props["audio-device"]=1,false,"auto"
    local choose=row("audio_devices","Headphones").action
    choose()
    check("route switch pauses",props.pause and props["audio-device"]=="usb/a")
    props.pause=false
    observers["audio-device-list"]("",props["audio-device-list"])
    props["audio-device-list"]=devices
    observers["audio-device-list"]("",devices)
    check("lost selected device pauses",props.pause)
    props.pause=false
    observers["audio-device-list"]("",devices)
    check("lost device fires once",not props.pause)
    props["audio-device"]="auto"
    choose()
    check("removed device cannot be selected",props["audio-device"]=="auto" and not props.pause)
    props["current-ao"],props["audio-out-params/format"],props["audio-out-params/samplerate"]="wasapi","float",48000
    local function request()
        row("audio_devices","Request exclusive output").action()
        return picker.submit
    end
    request()(1)
    check("shared by default",not props["audio-exclusive"] and not props.pause)
    local stale=request()
    Pages.reset_output()
    stale(2)
    check("old request ignored",not props["audio-exclusive"])
    request()(2)
    check("exclusive pauses without gain change",props.pause and props["audio-exclusive"] and props.volume==85)
    props["current-ao"]="null"
    advance(2)
    check("busy output rollback",not props["audio-exclusive"] and props.pause)
    props["current-ao"]="wasapi"
    request()(2)
    advance(2)
    check("accepted request stays paused",props["audio-exclusive"] and props.pause)
    row("audio_devices","Return to shared output").action()
    check("manual release",not props["audio-exclusive"])
    props["current-ao"],props["audio-out-params/format"],props["audio-out-params/samplerate"]=nil,nil,nil
    props.aid,props.pause,props["audio-device"]=nil,nil,nil
end

local rendered = {}
local orig_render = R.render_panel
R.render_panel = function(panel, ...) rendered[#rendered + 1] = panel return orig_render(panel, ...) end
require "main"
local function panels() return rendered end
local function top() return rendered[#rendered] end
local function act(fn) local old=rendered rendered={} local r=fn() if #rendered==0 then rendered=old end return r end
local function set_osd(w, h) osd_w, osd_h = w, h end
local function close_all()
    if keys["neon-menu-esc"] then for _ = 1, 6 do if keys["neon-menu-esc"] then keys["neon-menu-esc"]() end end end
    if keys["neon-search-esc"] then keys["neon-search-esc"]() end
    advance(1)
end
local function on_screen(p)
    return p.x >= 0 and p.y >= 0 and p.x + p.w <= osd_w and p.y + p.h <= osd_h
end
local function valid_selection(p)
    if p.selected == 0 then return true end
    local it = p.items[p.selected]
    return it and it.kind ~= "separator" and not it.disabled
end

local sizes = { {1920,1080},{1280,720},{3840,2160},{3440,1440},{800,1200},{640,360},{640,480},{320,240},{480,240},{2560,1080} }
local spots = { {0,0},{1,0},{0,1},{.5,0},{0,.5},{.5,.5},{1,.5},{.5,1},{1,1},{.98,.95},{.02,.95} }
for _, s in ipairs(sizes) do
    set_osd(s[1], s[2])
    for _, sp in ipairs(spots) do
        mouse_x, mouse_y = math.floor(s[1]*sp[1]), math.floor(s[2]*sp[2])
        act(function() handlers["neon-menu-open-here"]() end)
        local p = top()
        check(("open %dx%d @%.2f,%.2f on-screen"):format(s[1],s[2],sp[1],sp[2]), p and on_screen(p),
            p and (p.x..","..p.y.." "..p.w.."x"..p.h))
        check("selection valid", p and p.selected>0 and valid_selection(p))
        act(function() keys["neon-menu-down"]() keys["neon-menu-down"]() keys["neon-menu-right"]() end)
        for _, pp in ipairs(panels()) do
            check("cascade on-screen", on_screen(pp), pp.id.." "..pp.x..","..pp.y.." "..pp.w.."x"..pp.h.." osd "..osd_w.."x"..osd_h)
        end
        close_all()
    end
end
set_osd(1920,1080) mouse_x,mouse_y=1800,900
act(function() handlers["neon-menu-open-here"]() keys["neon-menu-down"]() keys["neon-menu-down"]() keys["neon-menu-right"]() end)
for _, s in ipairs({ {640,360},{320,240},{3840,2160},{800,1200},{1920,1080} }) do
    set_osd(s[1],s[2])
    act(function() observers["osd-dimensions"]("osd-dimensions", nil) end)
    for _, pp in ipairs(panels()) do check("resize on-screen "..s[1].."x"..s[2], on_screen(pp), pp.id) end
end
close_all()

local orig_build = Pages.build_page
local ran = {}
local function stub()
    Pages.build_page = function(id)
        if id == "child" then return { title="Child", width=260, items={
            { label="Leaf", action=function() ran.leaf=(ran.leaf or 0)+1 end },
            { label="Grand", submenu="grand" } } } end
        if id == "grand" then return { title="Grand", width=240, items={
            { label="Deep", action=function() ran.deep=true end } } } end
        local items = { { kind="separator" }, { label="Disabled", disabled=true, action=function() ran.disabled=true end },
            { label="Alpha", submenu="child" }, { label="Beta", action=function() ran.beta=(ran.beta or 0)+1 end },
            { kind="slider", label="Volume", value=tostring(props.volume).."%", slider_value=props.volume/100,
              on_slider=function(f) props.volume=math.floor(f*100+0.5) end },
            { label="Zebra", action=function() ran.zebra=true end } }
        return { title="Stub", width=300, items=items }
    end
end
stub() set_osd(1920,1080)
local function open_stub(x,y) mouse_x,mouse_y=x or 200,y or 200 act(function() handlers["neon-menu-open-here"]() end) return top() end
local function row_xy(p,row)
    local rect=R.panel_row_rect and R.panel_row_rect(p,row)
    return p.x+40,rect and (rect.y+rect.h/2) or (p.y+p.pad+p.header_h+(row-p.scroll)*p.row_h+p.row_h/2)
end

do
    local previous,active_accent=R.render_panel,nil
    R.render_panel=function(panel,accent,...)
        active_accent=accent
        return previous(panel,accent,...)
    end
    local first=open_stub()
    check("pointer-open menu retains neutral focus",active_accent==nil)
    act(function() keys["neon-menu-down"]() end)
    check("keyboard navigation indicates configured focus",active_accent~=nil)
    mouse_x,mouse_y=row_xy(top(),4)
    mouse_x=mouse_x+25
    act(function() keys["neon-menu-move"]() end)
    check("real pointer movement returns to neutral focus",active_accent==nil)
    close_all()
    R.render_panel=previous
end

local p = open_stub()
check("first selectable is Alpha", p.selected==3, p.selected)
act(function() keys["neon-menu-right"]() end) check("Right opens child", top().id=="child")
act(function() keys["neon-menu-down"]() keys["neon-menu-right"]() end) check("Right opens grand", top().id=="grand")
act(function() keys["neon-menu-esc"]() end) check("Esc pops one level", keys["neon-menu-esc"]~=nil and top().id=="child", top() and top().id)
act(function() keys["neon-menu-left"]() end) check("Left pops", top().id=="root" or top().title=="Stub")
act(function() keys["neon-menu-left"]() end) check("Left at root keeps menu open", keys["neon-menu-esc"]~=nil and #panels()==1)
close_all()
do
    open_stub()
    act(function() keys["neon-menu-right"]() end)
    act(function() keys["neon-menu-down"]() end)
    act(function() keys["neon-menu-right"]() end)
    check("ancestor back test has three visible panels",#panels()==3 and top().id=="grand")
    local mid=panels()[2]
    local back=R.back_rect(mid)
    mouse_x,mouse_y=back.x+back.w/2,back.y+back.h/2
    act(function() keys["neon-menu-move"]({event="press"}) end)
    check("visible ancestor back affordance has pointer feedback",panels()[2].back_hovered==true)
    act(function() keys["neon-menu-click"]({event="down"}) keys["neon-menu-click"]({event="up"}) end)
    check("visible ancestor back returns to its own parent",keys["neon-menu-esc"]~=nil and #panels()==1
        and top().id=="root" and top().selected==3)
    close_all()
    open_stub()
    act(function() keys["neon-menu-right"]() end)
    back=R.back_rect(top())
    mouse_x,mouse_y=back.x+back.w/2,back.y+back.h/2
    act(function() keys["neon-menu-click"]({event="down"}) keys["neon-menu-click"]({event="up"}) end)
    check("ordinary pointer back returns to root",keys["neon-menu-esc"]~=nil and top().id=="root")
    if keys["neon-menu-click"] then
        act(function() keys["neon-menu-click"]({event="down"}) if keys["neon-menu-click"] then keys["neon-menu-click"]({event="up"}) end end)
    end
    check("same-point second click on retired back target never dismisses parent",keys["neon-menu-esc"]~=nil and top().id=="root")
    close_all()
end
do
    Pages.build_page=function(id)
        if id=="child" then return {title="Child",width=220,items={{label=string.rep("Long leaf ",30),action=function() end}}} end
        return {title="Root",width=220,items={{label=string.rep("Long ancestor ",30),submenu="child"}}}
    end
    local previous,offsets=R.render_panel,{}
    local mp=package.loaded.mp
    local old_periodic,tick=mp.add_periodic_timer,nil
    mp.add_periodic_timer=function(interval,fn)
        if interval==.25 then tick=fn end
        return old_periodic(interval,fn)
    end
    R.render_panel=function(panel,accent,offset,...)
        offsets[panel.id]=offset or 0
        return previous(panel,accent,offset,...)
    end
    open_stub()
    act(function() keys["neon-menu-right"]() end)
    advance(.3);tick()
    check("only active leaf scrolls its overflowing selected label",offsets.child>0 and offsets.root==0)
    close_all()
    R.render_panel=previous
    mp.add_periodic_timer=old_periodic
    stub()
end

do
    Pages.build_page=function(id)
        if id=="clear_history" then return orig_build(id,{}) end
        return {title="History",width=300,items={{label="Clear",submenu="clear_history"}}}
    end
    open_stub()
    act(function() keys["neon-menu-right"]() end)
    check("confirmation starts on safe Cancel",top().items[top().selected].label=="Cancel")
    act(function() keys["neon-menu-enter"]({event="press"}) end)
    check("Cancel returns to immediate parent without closing menu",keys["neon-menu-esc"] and #panels()==1 and top().title=="History")
    act(function() keys["neon-menu-enter"]({event="press"}) end)
    check("second Enter on Cancel cannot re-open confirmation",#panels()==1 and top().title=="History")
    advance(.4)
    act(function() keys["neon-menu-enter"]({event="press"}) end)
    check("deliberate Enter after guard can open confirmation",top().id=="clear_history")
    close_all()
    stub()
end
p = open_stub()
act(function() keys["neon-menu-down"]() end)
act(function() keys["neon-menu-right"]() end) check("Right on action no-op", keys["neon-menu-esc"]~=nil and not ran.beta)
act(function() keys["neon-menu-down"]() end)
props.volume=50
close_all() p=open_stub()
act(function() keys["neon-menu-down"]() keys["neon-menu-down"]() end)
act(function() keys["neon-menu-enter"]() end) check("Enter on slider no close", keys["neon-menu-esc"]~=nil)
act(function() keys["neon-menu-right"]() end) check("slider Right +5", props.volume==55, props.volume)
for _=1,30 do keys["neon-menu-right"]() end check("slider keyboard clamp 100", props.volume==100, props.volume)
for _=1,40 do keys["neon-menu-left"]() end check("slider keyboard clamp 0", props.volume==0, props.volume)
close_all()
props.volume=150 p=open_stub()
act(function() keys["neon-menu-down"]() keys["neon-menu-down"]() end)
act(function() keys["neon-menu-left"]() end)
check("slider Left from 150 -> 145", props.volume==145, props.volume)
close_all() props.volume=85
p=open_stub() act(function() keys["neon-menu-up"]() end)
check("Up wraps to last selectable", top().selected==6, top().selected)
act(function() keys["neon-menu-down"]() end) check("Down wraps to first selectable", top().selected==3, top().selected)
act(function() keys["neon-menu-end"]() end) check("End last", top().selected==6)
act(function() keys["neon-menu-pgdn"]() end) check("PgDn at end clamps", top().selected==6, top().selected)
act(function() keys["neon-menu-home"]() end) check("Home first selectable", top().selected==3, top().selected)
act(function() keys["neon-menu-pgup"]() end) check("PgUp at start clamps", top().selected==3, top().selected)
now=now+2
act(function() keys["neon-menu-typeahead"]({event="press",key_text="w"}) end)
check("typeahead no match keeps selection", top().selected==3, top().selected)
now=now+2
act(function() keys["neon-menu-typeahead"]({event="press",key_text="z"}) end)
check("typeahead z -> Zebra", top().selected==6, top().selected)
now=now+2
act(function() keys["neon-menu-typeahead"]({event="press",key_text="b"}) keys["neon-menu-typeahead"]({event="press",key_text="e"}) end)
check("typeahead be -> Beta", top().selected==4, top().selected)
close_all()
do
    Pages.build_page=function()
        return {title="Typeahead",width=300,focus=0,items={{label="Keyboard and mouse",action=function() end},
            {label="Keybinds",action=function() end},{label="Local",action=function() end}}}
    end
    open_stub()
    local function type_char(c) keys["neon-menu-typeahead"]({event="press",key_text=c}) end
    type_char("k")
    check("first prefix selects first match",top().selected==1)
    type_char("e");type_char("y");type_char("b")
    check("extended prefix retains matching focused item",top().selected==1)
    now=now+2;type_char("k")
    check("new single letter cycles to next match",top().selected==2)
    type_char("k")
    check("repeated letter cycles rather than trapping unmatched prefix",top().selected==1)
    now=now+2;type_char("w");type_char("l")
    check("unmatched character never poisons next valid prefix",top().selected==3)
    close_all()
    Pages.build_page=function()
        return {title="Localized typeahead",width=300,focus=0,items={{
            label="óptica",action=function() end},{label="Árabe",action=function() end},
            {label="ñandú",action=function() end},{label="Navegar",action=function() end}}}
    end
    open_stub()
    type_char("a")
    check("Spanish typeahead accepts unaccented vowel for an accented translated label",top().selected==2)
    now=now+2;type_char("Ó")
    check("Spanish typeahead accepts uppercase accented vowel",top().selected==1)
    now=now+2;type_char("Ñ")
    check("Spanish typeahead folds uppercase ñ without conflating distinct n",top().selected==3)
    now=now+2;type_char("n")
    check("Spanish n still selects n rather than ñ",top().selected==4)
    check("menu typeahead handles precomposed and decomposed Spanish letters without changing other scripts",
        R.typeahead_fold("A\204\129rabe")=="arabe" and R.typeahead_fold("N\204\131")=="ñ"
        and R.typeahead_fold("বাংলা हिंदी")=="বাংলা हिंदी")
    close_all()
    stub()
end
do
    local previous,active_accent=R.render_panel,nil
    R.render_panel=function(panel,accent,...)
        active_accent=accent
        return previous(panel,accent,...)
    end
    open_stub()
    mouse_x,mouse_y=row_xy(top(),4)
    act(function() keys["neon-menu-move"]({event="press"}) end)
    check("pointer hover is active before no-match key",top().hovered==4 and active_accent==nil)
    act(function() keys["neon-menu-typeahead"]({event="press",key_text="w"}) end)
    check("unmatched typeahead still visibly transfers pointer focus to keyboard",
        top().hovered==nil and active_accent~=nil and top().selected==4)
    close_all()
    R.render_panel=previous
end
p=open_stub(200,200)
keys["neon-menu-down"]()
local before_keyboard_beta=ran.beta or 0
keys["neon-menu-enter"]({event="press"})
check("terminal keyboard action executes once",not keys["neon-menu-esc"] and ran.beta==before_keyboard_beta+1)
check("consumed Enter has temporary playback guard",keys["neon-activation-swallow"]~=nil)
p=open_stub(200,200)
check("explicit new menu releases prior terminal activation guard",keys["neon-activation-swallow"]==nil)
keys["neon-menu-down"]()
keys["neon-menu-enter"]({event="press"})
check("new modal accepts deliberate rapid Enter",not keys["neon-menu-esc"] and ran.beta==before_keyboard_beta+2)
advance(.4)
check("activation guard promptly releases",keys["neon-activation-swallow"]==nil)
do
    close_all()
    Pages.build_page=function()
        return {title="Input handoff",width=300,items={{label="Picker",action=function()
            Pages.open_input("get",{prompt="Probe",submit=function() end})
        end}}}
    end
    open_stub()
    keys["neon-menu-enter"]({event="press"})
    check("completed press transfers Enter ownership to native input",Pages.input_active() and not keys["neon-activation-swallow"])
    Pages.cancel_input()
    open_stub()
    keys["neon-menu-enter"]({event="down"})
    check("held initiating Enter still guarded in new input",Pages.input_active() and keys["neon-activation-swallow"])
    keys["neon-activation-swallow"]({event="repeat"})
    check("held repeat cannot submit new picker",Pages.input_active() and keys["neon-activation-swallow"])
    keys["neon-activation-swallow"]({event="up"})
    check("release immediately frees new input for deliberate Enter",Pages.input_active() and not keys["neon-activation-swallow"])
    Pages.cancel_input()
    close_all()
    stub()
end

p=open_stub(200,200)
local ax,ay=row_xy(p,3) mouse_x,mouse_y=ax,ay
act(function() keys["neon-menu-move"]({event="press"}) end)
advance(0.11) check("hover intent not yet at 110ms", #panels()<=1)
advance(0.03) check("hover intent fires by 140ms", top().id=="child", top().id)
local cp=top() mouse_x,mouse_y=row_xy(cp,1)
act(function() keys["neon-menu-move"]({event="press"}) end)
check("diagonal into child keeps cascade", top().id=="child")
local rp=panels()[1] mouse_x,mouse_y=row_xy(rp,4)
act(function() keys["neon-menu-move"]({event="press"}) end)
mouse_x,mouse_y=row_xy(rp,1)
act(function() keys["neon-menu-move"]({event="press"}) end)
advance(0.5)
check("hover separator cancels pending close", top().id=="child", top().id)
mouse_x,mouse_y=1500,900
act(function() keys["neon-menu-move"]({event="press"}) end)
advance(0.5) check("hover outside keeps menu open", keys["neon-menu-esc"]~=nil)
close_all()
for _, pt in ipairs({{10,500},{1900,500},{960,10},{960,1070}}) do
    p=open_stub(800,400) mouse_x,mouse_y=pt[1],pt[2]
    act(function() keys["neon-menu-click"]({event="down"}) end)
    check("click outside closes", keys["neon-menu-esc"]==nil)
end
p=open_stub(200,200) mouse_x,mouse_y=row_xy(p,3)
act(function() keys["neon-menu-click"]({event="down"}) end)
check("click submenu opens", top().id=="child")
act(function() keys["neon-menu-click"]({event="down"}) end)
check("double-click submenu does not run leaf", not ran.leaf, ran.leaf)
close_all()
p=open_stub(200,200)
mouse_x,mouse_y=row_xy(p,4)
local before_beta=ran.beta or 0
props["input-doubleclick-time"]=300
keys["neon-menu-click"]({event="down"})
check("pointer action dismissed menu exactly once",not keys["neon-menu-esc"] and ran.beta==before_beta+1)
local before_pointer_commands=#commands
handlers["neon-primary-double"]()
handlers["neon-primary-click"]()
advance(.4)
check("second press on consumed menu action cannot leak into fullscreen or pause",#commands==before_pointer_commands)
props["input-doubleclick-time"]=nil
close_all()
for i=1,20 do handlers["neon-menu-open-here"]() end
check("rapid toggle x20 ends closed", keys["neon-menu-esc"]==nil)
check("no periodic timer leak", periodic==0, periodic)
Pages.build_page=function(id)
    if id=="child" then local it={} for i=1,30 do it[i]={label="C"..i,action=function() end} end return {title="Child",width=260,items=it} end
    local it={{label="Alpha",submenu="child"}} for i=2,30 do it[i]={label="Item "..i,action=function() end} end
    return {title="Many",width=300,items=it}
end
p=open_stub(200,100)
mouse_x,mouse_y=row_xy(p,5)
for _=1,20 do act(function() keys["neon-menu-wheel-down"]() end) end
check("wheel down clamps scroll", top().scroll<=20 and valid_selection(top()), top().scroll)
for _=1,20 do act(function() keys["neon-menu-wheel-up"]() end) end
check("wheel up clamps scroll 1", top().scroll==1, top().scroll)
mouse_x,mouse_y=row_xy(top(),1)
act(function() keys["neon-menu-click"]({event="down"}) end)
local child=top() mouse_x,mouse_y=row_xy(child,5)
act(function() keys["neon-menu-wheel-down"]() end)
check("wheel over submenu scrolls submenu", top().id=="child" and top().scroll>1, top().scroll)
close_all()
do
    Pages.build_page=function()
        local rows={}
        for i=1,30 do rows[i]={label="Diagnostic "..i, value=tostring(i), disabled=true} end
        return {title="Diagnostics",width=420,items=rows}
    end
    p=open_stub(200,100)
    check("read-only diagnostics open without armed action",p.selected==0)
    mouse_x,mouse_y=row_xy(p,5)
    keys["neon-menu-wheel-down"]()
    check("read-only mouse wheel renders newly visible rows",
        top().scroll==4 and overlays[1].data:find("Diagnostic 14",1,true)~=nil)
    keys["neon-menu-end"]()
    check("read-only End reaches last row",
        top().scroll==20 and overlays[1].data:find("Diagnostic 30",1,true)~=nil)
    keys["neon-menu-home"]()
    check("read-only Home returns to first row",
        top().scroll==1 and overlays[1].data:find("Diagnostic 1",1,true)~=nil)
    keys["neon-menu-pgdn"]()
    keys["neon-menu-pgdn"]()
    check("read-only repeated PageDown reaches last page",
        top().scroll==20 and overlays[1].data:find("Diagnostic 30",1,true)~=nil)
    keys["neon-menu-up"]()
    check("read-only Up scrolls one row",top().scroll==19)
    keys["neon-menu-home"]()
    keys["neon-menu-down"]()
    check("read-only Down scrolls one row",top().scroll==2)
    check("read-only scrolling never arms an action",top().selected==0)
    close_all()
    Pages.build_page=function()
        local rows={{label="First",action=function() ran.first=true end}}
        for i=2,29 do rows[i]={label="Diagnostic "..i,disabled=true} end
        rows[30]={label="Last",action=function() ran.last=true end}
        return {title="Mixed",width=420,items=rows}
    end
    p=open_stub(200,100)
    mouse_x,mouse_y=row_xy(p,5)
    keys["neon-menu-wheel-down"]()
    check("wheel does not skip a viewport containing only read-only rows",
        top().scroll==4 and top().selected==0 and overlays[1].data:find("Diagnostic 14",1,true)~=nil)
    keys["neon-menu-enter"]()
    check("Enter from read-only viewport cannot activate offscreen row",not ran.last and not ran.first)
    if keys["neon-menu-down"] then keys["neon-menu-down"]() end
    check("Down from unfocused scrolled viewport does not teleport to first action",top() and top().scroll==5 and top().selected==0)
end
close_all() stub()
props.volume=50 p=open_stub(200,200)
act(function() keys["neon-menu-down"]() keys["neon-menu-down"]() end)
local sp=top() local sx,sy=row_xy(sp,5)
mouse_x,mouse_y=sp.x+sp.w-20,sy
act(function() keys["neon-menu-click"]({event="down"}) end)
check("slider click near end high", props.volume>=90, props.volume)
mouse_x,mouse_y=5000,sy act(function() keys["neon-menu-move"]({event="press"}) end)
check("slider drag beyond right clamps 100", props.volume==100, props.volume)
mouse_x,mouse_y=-500,sy act(function() keys["neon-menu-move"]({event="press"}) end)
check("slider drag beyond left clamps 0", props.volume==0, props.volume)
mouse_x,mouse_y=1500,900 act(function() keys["neon-menu-click"]({event="up"}) end)
mouse_x,mouse_y=sp.x+sp.w-20,sy act(function() keys["neon-menu-move"]({event="press"}) end)
check("drag release outside ends drag", props.volume==0, props.volume)
close_all()
Pages.build_page=function() local it={} for i=1,10 do it[i]={label="Item "..i,action=function() end} end return {title="T",width=300,items=it} end
p=open_stub(200,200) mouse_x,mouse_y=row_xy(p,2)
act(function() keys["neon-menu-end"]() end)
local sel=top().selected
mouse_x=mouse_x+1 act(function() keys["neon-menu-move"]({event="press"}) end)
check("mouse 1px resting ignored", top().selected==sel, top().selected)
mouse_x=mouse_x+3 act(function() keys["neon-menu-move"]({event="press"}) end)
check("mouse 4px total resting ignored", top().selected==sel, top().selected)
mouse_x=mouse_x+1 act(function() keys["neon-menu-move"]({event="press"}) end)
check("mouse 5px takes hover", top().selected==2, top().selected)
close_all() Pages.build_page=orig_build

local function set_tracks(n_audio,n_sub,long)
    props["track-list"]={}
    for i=1,n_audio do props["track-list"][#props["track-list"]+1]={id=i,type="audio",lang="en",codec="aac",channels=2,
        title=long and string.rep("LongAudioTitle ",20) or ("Audio "..i), selected=i==1} end
    for i=1,n_sub do props["track-list"][#props["track-list"]+1]={id=100+i,type="sub",lang="ja",
        title=long and ("字幕タイトル"..string.rep("あ",80)) or ("Sub "..i), selected=i==1} end
end
for _, n in ipairs({0,1,20}) do
    set_tracks(n,n,false)
    for _, id in ipairs({"audio","subtitles","sub_primary","sub_secondary","root"}) do
        local page=Pages.build_page(id,state)
        check("page "..id.." tracks "..n, page and #page.items>0)
        local ass=R.render_panel({x=0,y=0,w=page.width or 300,h=500,title=page.title,items=page.items,selected=1,max_rows=11,scroll=1,scale=1,row_h=38,pad=8,header_h=34},"#FF8232",0)
        check("render "..id.." "..n, ass~="")
    end
end
set_tracks(3,3,true)
props["chapter-list"]={} for i=1,100 do props["chapter-list"][i]={title=string.rep("Chapter ",30)..i,time=i*60} end
props.playlist={} for i=1,100 do props.playlist[i]={filename="/tmp/"..string.rep("x",200)..i..".mkv",title=string.char(0xF0,0x9F,0x8E,0xAC).." Episode "..i.." مرحبا e\204\129",current=i==50} end
for _, id in ipairs({"playlist","chapters","audio","sub_primary"}) do
    local page=Pages.build_page(id,state)
    check("extreme page "..id, #page.items>=3, #page.items)
end
props.aid=1 props.sid=101 props["sub-visibility"]=true
local root_long=Pages.build_page("root",state)
local root_rows={}
for _,row in ipairs(root_long.items) do
    if row.submenu then root_rows[row.submenu]=row end
end
check("root audio summary is a human language without codec badges", root_rows.audio.value=="English", root_rows.audio.value)
check("root subtitle summary is a human language", root_rows.subtitles.value=="Japanese", root_rows.subtitles.value)
local old_sec,old_vis=props["secondary-sid"],props["secondary-sub-visibility"]
local sub_summary
for _,t in ipairs(props["track-list"]) do
    if t.type=="sub" and t.id~=props.sid then
        props["secondary-sid"],props["secondary-sub-visibility"]=t.id,true
        sub_summary=t.lang
        break
    end
end
if sub_summary then
    local alt=Pages.build_page("root",state).items[5].value
    check("dual summary represents both visible roles",alt:find(" + ",1,true)~=nil or alt:find("Dual",1,true)~=nil)
    props["sub-visibility"]=false
    local second_only=Pages.build_page("root",state).items[5].value
    check("hidden primary cannot claim display",second_only==R.language_name(sub_summary))
    props["secondary-sub-visibility"]=false
    check("hidden subtitle tracks report Off",Pages.build_page("root",state).items[5].value=="Off")
end
props["secondary-sid"],props["secondary-sub-visibility"],props["sub-visibility"]=old_sec,old_vis,true
close_all()
handlers["neon-menu-open-standalone"]("root")
props["secondary-sub-visibility"],props["sub-visibility"]=false,false
observers["sub-visibility"]("sub-visibility",false)
check("open root updates when visibility changes",top().items[5].value=="Off")
props["sub-visibility"]=true
observers["sub-visibility"]("sub-visibility",true)
check("open root restores visible language",top().items[5].value=="Japanese")
close_all()
props["secondary-sub-visibility"]=old_vis
props.chapter=4
check("root chapter value count", Pages.build_page("root",state).items[2].value=="5/100")
props.chapter=-1
props["chapter-list"]={} props.playlist={}
check("chapters 0 disabled row", Pages.build_page("chapters",state).items[1].disabled==true)
check("playlist 0 builds", #Pages.build_page("playlist",state).items>0)
props.speed=16 check("speed extreme builds", #Pages.build_page("playback",state).items>0) props.speed=0.1
check("speed low builds", #Pages.build_page("speed",state).items>0) props.speed=1
do
    props["audio-out-params/format"]="spdif-ac3"
    local page=Pages.build_page("speed",state)
    check("Speed menu identifies observed bitstream",page.title:find("Passthrough",1,true)~=nil and page.width>=320)
    for _,item in ipairs(page.items) do
        check("Bitstream permits only neutral speed preset",item.disabled==(item.label~="1.00x"))
    end
    page.items[4].action()
    check("Neutral speed uses guarded plugin control",commands[#commands][2]=="neon-speed-set" and tonumber(commands[#commands][3])==1)
    props["audio-out-params/format"]="floatp"
    page=Pages.build_page("speed",state)
    check("PCM speed presets enabled",not page.items[1].disabled)
    page.items[1].action()
    check("Preset uses same guarded plugin control",commands[#commands][2]=="neon-speed-set" and tonumber(commands[#commands][3])==.25)
    props["audio-out-params/format"]=nil
end

for _, s in ipairs({"字幕あいうえお","مرحبا بالعالم",string.char(0xF0,0x9F,0x8E,0xAC,0xF0,0x9F,0x8D,0xBF,0xF0,0x9F,0x8E,0xA5),"e\204\129o\204\136","a{b}\\c\nd"}) do
    check("truncate utf8 "..s:sub(1,6), #R.utf8_chars(R.utf8_truncate(s,4))<=6)
    check("escape ass", not R.ass_escape(s):find("\n",1,true))
end
local joiner="\226\129\160"
check("Windows paths with ASS control letters stay literal",
    R.ass_escape([[C:\New\home\name.mkv]])==("C:\\"..joiner.."New\\"..joiner.."home\\"..joiner.."name.mkv"))
check("ASS override-like text cannot become styling",
    R.ass_escape([[Title {\fs90} next]])==("Title \\{\\"..joiner.."fs90} next"))
check("control bytes cannot add lines or tabs to OSD events",
    R.ass_escape("A\r\nB\tC\0D")=="A  B C D")
check("invalid accent falls back not white", R.hex_to_bgr("garbage")~= "FFFFFF", R.hex_to_bgr("garbage"))
check("valid accent converts", R.hex_to_bgr("#FF8232")=="3282FF")

local function hub(entries,sel,w,h,st) return Widgets.render_idle_hub(entries,sel or 1,w or 1920,h or 1080,st or state) end
for _, n in ipairs({0,1,6,7,40}) do
    local e={} for i=1,n do e[i]={path="/tmp/"..i,title="T"..i,progress=.5,time_pos=60,duration=3600} end
    local ass,hits=hub(e) check("hub history "..n, #hits==math.min(n,6)+2, #hits)
    check("hub backdrop "..n, ass:find("\\1c&H"..R.hex_to_bgr(R.TOKENS.backdrop).."&\\1a&H00&",1,true)~=nil)
end
do
    local recent={{path="/tmp/one",title="Episode one",time_pos=40,duration=200,progress=.2},
        {path="/tmp/two",title=string.rep("Long title ",20),time_pos=80,duration=200,progress=.4}}
    local _,wide=hub(recent,1,1280,720)
    check("wide idle places actions beside recents",#wide==4
        and wide[3].group=="action" and wide[1].group=="history"
        and wide[3].x+wide[3].w<wide[1].x and wide[4].y>wide[3].y)
    local _,narrow=hub(recent,1,420,400)
    check("compact idle recomposes actions above recents",#narrow==4
        and not narrow[3].group and narrow[3].y+narrow[3].h<narrow[1].y
        and narrow[3].x+narrow[3].w<narrow[4].x)
    for _,size in ipairs({{240,180},{320,240},{420,400},{640,360},{1280,720},{2560,1440}}) do
        local _,hits=hub(recent,1,size[1],size[2])
        local disjoint=true
        for i=1,#hits do for j=i+1,#hits do
            local a,b=hits[i],hits[j]
            if a.x<b.x+b.w and b.x<a.x+a.w and a.y<b.y+b.h and b.y<a.y+a.h then disjoint=false end
        end end
        check("home controls have disjoint hit geometry "..size[1],disjoint)
    end
end
local corrupt={ {progress=2},{title="x",progress=-1,time_pos=9999,duration=10},
    {path="/tmp/a",title=nil,progress=0/0,time_pos="bad",duration=0},
    {path="/tmp/b",title=string.rep("長",200),progress=.5,time_pos=10,duration=0} }
local ok,ass,hits=pcall(hub,corrupt)
check("hub corrupt entries no error", ok, ass)
if ok then check("hub corrupt hits bounded", #hits<=6, #hits) end
for _, s in ipairs(sizes) do
    local a,hh=hub(corrupt,1,s[1],s[2])
    for _,hit in ipairs(hh) do check("hub hit on-screen "..s[1].."x"..s[2],
        hit.x>=-1 and hit.y>=-1 and hit.x+hit.w<=s[1]+1 and hit.y+hit.h<=s[2]+1,
        hit.x..","..hit.y.." "..hit.w.."x"..hit.h) end
end
local st2={idle_hub=true,hub_history=false}
local a2,h2=hub({{path="/tmp/x",title="Secret",progress=.5}},1,1920,1080,st2)
check("hub_history off hides + 2 actions", #h2==2 and not a2:find("Secret",1,true))
local a3,h3=hub({},1,1920,1080,{idle_hub=false})
check("idle_hub off empty", a3=="" and #h3==0)
for input,expect in pairs({[""]="",["   "]="",['"/tmp/a b.mkv"']="/tmp/a b.mkv",
    ["file:///tmp/a%20b.mkv"]="/tmp/a b.mkv",["https://x.test/a b.mkv"]="https://x.test/a b.mkv",
    ["'/tmp/single.mkv'"]="/tmp/single.mkv"}) do
    check("clipboard "..input, R.clean_clipboard_path(input)==expect, R.clean_clipboard_path(input))
end

local function search(n,sel,q)
    local r={} for i=1,n do r[i]={timestamp_str="01:00",snippet="line "..i,start_sec=i} end
    return Widgets.render_search_overlay(q or "x",{status="ready",results=r},sel or 1,1920,1080,state)
end
for _, n in ipairs({0,1,10,11,100}) do
    local a,hh=search(n,math.max(1,n))
    check("search "..n.." last reachable", n==0 or hh[n]~=nil)
end
for _, stt in ipairs({"loading","error","ready"}) do
    local a=Widgets.render_search_overlay("x",{status=stt,results={}},1,640,360,state)
    check("search state "..stt, a~="")
end
props.seekable=true
props.sid,props["secondary-sid"]=101,0
handlers["neon-sub-search-toggle"]()
for i=1,600 do keys["neon-search-unicode"]({event="press",key_text="あ"}) end
check("search query capped", commands[#commands][3] and #commands[#commands][3]<=520, commands[#commands][3] and #commands[#commands][3])
for i=1,700 do keys["neon-search-bs"]() end
check("backspace to empty safe", keys["neon-search-bs"]~=nil)
mock_json={query="stale",status="ready",results={{timestamp_str="00:01",snippet="stale",start_sec=1}}}
observers["user-data/neon/search_results"]("x","{}")
check("stale results ignored", not overlays[2].data:find("stale",1,true))
mock_json={query="",status="ready",results={}}
for i=1,30 do mock_json.results[i]={timestamp_str="00:"..i,snippet="hit "..i,start_sec=i} end
observers["user-data/neon/search_results"]("x","{}") mock_json=nil
keys["neon-search-end"]() keys["neon-search-down"]()
keys["neon-search-wheel-down"]() keys["neon-search-pgdn"]()
keys["neon-search-enter"]()
check("search enter seeks last", commands[#commands][1]=="seek", commands[#commands][1])
handlers["neon-menu-open-here"]()
handlers["neon-sub-search-toggle"]()
check("search opens over menu, menu closed", keys["neon-search-esc"]~=nil and keys["neon-menu-esc"]==nil)
handlers["neon-menu-open-here"]()
check("menu opens over search, search closed", keys["neon-menu-esc"]~=nil and keys["neon-search-esc"]==nil)
close_all()

for _, s in ipairs(sizes) do
    local a,rect=Widgets.render_skip_pill({active=true,label=string.rep("Skip Very Long Opening ",6)},s[1],s[2],state)
    check("skip on-screen "..s[1].."x"..s[2], rect.x>=0 and rect.x+rect.w<=s[1] and rect.y>=0 and rect.y+rect.h<=s[2],
        rect.x..","..rect.y.." "..rect.w.."x"..rect.h)
end
local hud_state={hud_visible=true,shaders={},hwdec="nvdec",resolution="3840x2160",drops=0,power="AC"}
for i=1,30 do hud_state.shaders[i]="VeryLongShaderName_"..i..".glsl" end
local hud=Widgets.render_hud(hud_state,640,360)
check("hud long shaders bounded", #hud<4000 and hud:find("…",1,true)~=nil or #hud<2000, #hud)
local evidence_hud=Widgets.render_hud({
    hud_visible=true,hwdec="nvdec",resolution="1920x1080",drops=0,power="AC",
    picture={luma={status="observed",asset="ArtCNN_C4F16.glsl"},
        chroma={status="configured",asset="CfL_Prediction_Lite.glsl"},
        downscale={status="observed",asset="SSimDownscaler.glsl"}}
},1920,1080)
check("HUD shows observed luma and downscale evidence",evidence_hud:find("ArtCNN",1,true) and evidence_hud:find("SSimDownscaler",1,true))
check("HUD distinguishes configured from timed pass",evidence_hud:find("Configured",1,true) and evidence_hud:find("Timed pass",1,true))
check("hud ab badge", Widgets.render_hud({ab_bypass=true},640,360)~="")

set_tracks(2,2,false) props["chapter-list"]={{title="OP",time=0}} props.playlist={{filename="/tmp/a.mkv",current=true}}
mouse_x,mouse_y=400,300 handlers["neon-menu-open-here"]()
events["file-loaded"]() check("file-loaded closes menu", keys["neon-menu-esc"]==nil)
handlers["neon-sub-search-toggle"]() events["start-file"]()
check("start-file closes search", keys["neon-search-esc"]==nil)
events["end-file"]({reason="stop"})
idle=true observers["idle-active"]("idle-active",true)
check("hub keys bound idle", keys["neon-hub-enter"]~=nil)
do
    local saved_clip,saved_pause=props["clipboard/text"],props.pause
    props["clipboard/text"],props.pause="",false
    keys["neon-hub-end"]()
    keys["neon-hub-enter"]()
    check("empty clipboard leaves home keyboard navigation active",keys["neon-hub-enter"]~=nil)
    check("empty clipboard feedback visible on the home surface",overlays[2].data:find("Clipboard is empty",1,true)~=nil)
    observers["osd-dimensions"]("osd-dimensions",nil)
    advance(1.6)
    check("home feedback expires without playback",not overlays[2].data:find("Clipboard is empty",1,true))
    mouse_x,mouse_y=1,1
    commands={}
    handlers["neon-primary-click"]("instant")
    check("blank home click cannot toggle next playback pause",#commands==0)
    props["clipboard/text"],props.pause=saved_clip,saved_pause
    keys["neon-hub-home"]()
end
do
    local home=overlays[2].data
    props["user-data/osc/visibility"]="auto"
    observers["user-data/osc/visibility"]("user-data/osc/visibility","auto")
    local function osc_command(mode)
        for i=#commands,1,-1 do
            local c=commands[i]
            if c[1]=="script-message" and c[2]=="osc-visibility" then return c[3]==mode end
        end
        return false
    end
    check("Neon-owned idle suppresses the competing controller",osc_command("never"))
    check("idle home owns cursor visibility without consuming input",cursor_section.enabled
        and cursor_section.w==osd_w and cursor_section.h==osd_h)
    local cache_calls,old_home=0,Widgets.render_idle_hub
    Widgets.render_idle_hub=function(...) cache_calls=cache_calls+1;return old_home(...) end
    for _=1,10 do observers["osd-dimensions"]("osd-dimensions",nil) end
    Widgets.render_idle_hub=old_home
    check("unchanged idle home geometry reuses rendered surface",cache_calls==0)
    local enables,areas=cursor_section.enables,cursor_section.areas
    handlers["neon-menu-open-here"]()
    check("idle to menu transfers cursor ownership without toggling the section",
        cursor_section.enables==enables and cursor_section.areas==areas)
    check("idle menu keeps the home rendered underneath",overlays[2].data:sub(1,#home)==home
        and not keys["neon-hub-enter"] and overlays[1].z>0)
    close_all()
    check("idle menu close restores home input without restoring competing OSC",keys["neon-hub-enter"] and osc_command("never"))
    idle=false
    observers["idle-active"]("idle-active",false)
    advance(.01)
    check("leaving idle restores the prior controller visibility",osc_command("auto"))
    check("loaded playback has no Neon cursor lease",not cursor_section.enabled
        and cursor_section.w==0 and cursor_section.h==0)
    local old_w,old_h=osd_w,osd_h
    handlers["neon-menu-open-here"]()
    check("loaded menu owns cursor without changing cursor-autohide option",cursor_section.enabled
        and props["cursor-autohide"]==nil)
    set_osd(700,400)
    observers["osd-dimensions"]("osd-dimensions",nil)
    check("cursor ownership follows live viewport",cursor_section.w==700 and cursor_section.h==400)
    close_all()
    check("menu close releases blank cursor section",not cursor_section.enabled)
    set_osd(old_w,old_h)
    props["user-data/osc/visibility"]=nil
    idle=true
    observers["idle-active"]("idle-active",true)
end
keys["neon-hub-end"]() keys["neon-hub-down"]() keys["neon-hub-up"]() keys["neon-hub-home"]()
mouse_x,mouse_y=10,10 keys["neon-hub-wheel-down"]()
local hist_a={path="/tmp/a.mkv",title="A",time_pos=18,duration=40}
local hist_b={path="/tmp/b.mkv",title="B",time_pos=18,duration=40}
local hist_c={path="/tmp/c.mkv",title="C",time_pos=18,duration=40}
mock_json={hist_a,hist_b,hist_c}
observers["user-data/neon/history"]("history","[]")
do
    local old_w,old_h=osd_w,osd_h
    set_osd(1280,720)
    observers["osd-dimensions"]("osd-dimensions",nil)
    keys["neon-hub-home"]()
    keys["neon-hub-left"]()
    keys["neon-hub-enter"]()
    check("wide idle Left crosses from history to Open file",Pages.input_active())
    Pages.cancel_input()
    set_osd(old_w,old_h)
    observers["osd-dimensions"]("osd-dimensions",nil)
end
keys["neon-hub-home"]() keys["neon-hub-down"]()
mock_json={hist_c,hist_a,hist_b}
local hub_calls,old_hub=0,Widgets.render_idle_hub
Widgets.render_idle_hub=function(...) hub_calls=hub_calls+1;return old_hub(...) end
observers["user-data/neon/history"]("history","[]")
Widgets.render_idle_hub=old_hub
check("history reorder renders the selected hub once",hub_calls==1,hub_calls)
commands={}
keys["neon-hub-enter"]()
check("history reorder retains selected media identity",commands[#commands] and commands[#commands][3]==hist_b.path,commands[#commands] and commands[#commands][3])
mock_json={hist_a,hist_b,hist_c}
observers["user-data/neon/history"]("history","[]")
keys["neon-hub-home"]() keys["neon-hub-down"]()
mock_json={hist_a,hist_c}
observers["user-data/neon/history"]("history","[]")
commands={}
keys["neon-hub-enter"]()
check("history removal focuses Open file instead of a different title",Pages.input_active() and not commands[#commands])
Pages.cancel_input()
mock_json={}
observers["user-data/neon/history"]("history","[]")
mock_json=nil
do
    events["start-file"]({playlist_entry_id=17})
    events["log-message"]({prefix="ffmpeg",text="https: HTTP error 403 Forbidden token=synthetic-secret"})
    events["end-file"]({reason="error"})
    local displayed=overlays[2].data
    check("initial denial is visible without URL or raw log",
        displayed:find("Could not open file",1,true) and displayed:find("Access denied",1,true)
        and not displayed:find("synthetic-secret",1,true))
    local _,normal_hits=Widgets.render_idle_hub({},1,640,360,state)
    local _,error_hits=Widgets.render_idle_hub({},1,640,360,state,nil,"Could not open file")
    check("failure message never relocates idle actions",normal_hits[1].y==error_hits[1].y and normal_hits[2].y==error_hits[2].y)
    advance(4.6)
    check("initial failure expires",not overlays[2].data:find("Could not open file",1,true))
    events["start-file"]({playlist_entry_id=18})
    events["end-file"]({reason="error"})
    check("initial failure without HTTP details is visible",overlays[2].data:find("Could not open file",1,true)~=nil)
    events["start-file"]({playlist_entry_id=19})
    check("new entry clears initial failure immediately",not overlays[2].data:find("Could not open file",1,true))
end
events["end-file"]() idle=false observers["idle-active"]("idle-active",false)
stub() mouse_x,mouse_y=200,200 handlers["neon-menu-open-here"]()
keys["neon-menu-down"]()
mock_json={idle_hub=true,accent_color="#7AA2F7"}
Pages.build_page=function() return {title="Stub",width=300,items={
    {label="Inserted",action=function() end},{label="Alpha",submenu="child"},
    {label="Beta",action=function() ran.beta2=true end}}} end
rendered={} observers["user-data/neon/state"]("x","{}") mock_json=nil
check("rebuild keeps Beta selected", top().items[top().selected].label=="Beta", top().items[top().selected].label)
close_all()
do
    local replaced,other=false,0
    Pages.build_page=function()
        return {title="Changing menu",width=300,items={
            replaced and {key="new",label="Unrelated action",action=function() other=other+1 end}
                or {key="old",label="Replace this row",keep_open=true,action=function() replaced=true end},
            {key="stay",label="Stay",keep_open=true,action=function() end},
        }}
    end
    local p=open_stub(200,200)
    mouse_x,mouse_y=row_xy(p,1)
    keys["neon-menu-click"]({event="down"})
    check("disappearing clicked row clears focus",replaced and top().selected==0)
    keys["neon-menu-click"]({event="up"})
    keys["neon-menu-click"]({event="down"})
    check("same-point double click cannot activate replacement",other==0)
    keys["neon-menu-down"]()
    check("explicit navigation restores a focus",top().selected==1)
    keys["neon-menu-enter"]()
    check("new action can be deliberately selected",other==1)
    close_all()
end
Pages.build_page=orig_build
mock_json={idle_hub=true,accent_color="not-a-color"}
handlers["neon-menu-open-here"]() observers["user-data/neon/state"]("x","{}") mock_json=nil
check("invalid accent menu renders", keys["neon-menu-esc"]~=nil)
close_all()

local narrow_q = string.rep("W", 46)
local search_ass = Widgets.render_search_overlay(narrow_q, {
    status="ready", results={{timestamp_str="01:23:45",snippet=string.rep("界",60),start_sec=1}}
}, 1, 320, 240, state)
check("narrow search query leaves room for result count", not search_ass:find(narrow_q, 1, true))
local long_value = string.rep("W", 80)
local panel = {x=12,y=12,w=296,h=100,items={{label="Audio",value=long_value,submenu="audio"}},
    selected=1,max_rows=1,scroll=1,scale=.75}
local panel_ass = R.render_panel(panel, "#FF8232", 0)
check("long menu value bounded", not panel_ass:find(long_value, 1, true))
check("selection uses configured accent", panel_ass:find("3282FF",1,true)~=nil)
do
    local probe={x=12,y=12,w=296,h=92,title="Playback",items={{label="Speed",value="1.00x",submenu="speed"}},
        selected=1,max_rows=1,scroll=1,scale=.75,row_h=33,pad=8,header_h=30}
    local text,rects,chevrons={},{},{}
    local old_text,old_rect,old_chevron=R.draw_text,R.draw_round_rect,R.draw_chevron
    R.draw_text=function(x,y,label,opts)
        text[label]={x=x,y=y,align=opts.align,clip=opts.clip}
        return old_text(x,y,label,opts)
    end
    R.draw_round_rect=function(x,y,w,h,r,fill,alpha,border,border_px)
        rects[#rects+1]={x=x,y=y,w=w,h=h,fill=fill,border=border,stroke=border_px}
        return old_rect(x,y,w,h,r,fill,alpha,border,border_px)
    end
    R.draw_chevron=function(x,y,size,left,color)
        chevrons[#chevrons+1]={x=x,y=y,left=left}
        return old_chevron(x,y,size,left,color)
    end
    local child={side="left",parent_key="speed"}
    local active=R.render_panel(probe,"#7AA2F7",0,child)
    check("Projection title and row share leading alignment",text.Playback.x==text.Speed.x)
    check("Projection row text/value/chevron share optical center",text.Speed.align==4 and text["1.00x"].align==6
        and text.Speed.y==text["1.00x"].y and text.Speed.y==chevrons[1].y)
    check("Projection cascade direction follows actual left child",chevrons[1].left==true)
    local active_row=rects[3]
    local hit=R.panel_row_rect(probe,1)
    check("Projection selection uses charcoal and inset custom accent edge",active_row.fill==R.TOKENS.selection
        and active_row.border=="#7AA2F7" and active_row.stroke==1
        and active_row.x>=hit.x and active_row.x+active_row.w<=hit.x+hit.w)
    rects={}
    R.render_panel(probe,nil,0,child)
    check("Projection ancestor path remains neutrally outlined",rects[3].border=="#444648"
        and rects[3].fill==R.TOKENS.selection)
    check("Projection keyboard focus stays visible with a dark accent",
        R.menu_focus_stroke("#252627")==R.TOKENS.muted
        and R.menu_focus_stroke("#7AA2F7")=="#7AA2F7")
    local emphasized=old_text(12,12,"line hit",{color=R.TOKENS.value,match_start_byte=5,match_end_byte=8,match_color="#7AA2F7"})
    check("Projection matched text has optional custom accent without changing surrounding color",
        emphasized:find("\\1c&HF7A27A&}hit",1,true)~=nil and emphasized:find(R.hex_to_bgr(R.TOKENS.value),1,true)~=nil)

    R.draw_text,R.draw_round_rect,R.draw_chevron=old_text,old_rect,old_chevron
end
props["volume-max"] = 200
props.volume = 150
local volume
for _, item in ipairs(Pages.build_page("audio",state).items) do
    if item.kind == "slider" then volume = item end
end
check("volume slider represents configured range", volume and volume.slider_value==.75)
volume.on_slider(1)
check("mouse reaches configured volume maximum", props.volume==200)
props["volume-max"] = nil
props.volume = 85

local fixture_file=io.open("scripts/telemetry_fixture.json","r")
check("telemetry fixture readable", fixture_file~=nil)
local fixture_text=fixture_file and fixture_file:read("*a") or ""
if fixture_file then fixture_file:close() end
for _, k in ipairs({"tier","shader_mode","content_kind","shaders","deband","effective_bpp","drops","power","acoustics","acoustics_configured","acoustics_status","audio_path","smooth_pans","smooth_pans_configured","smooth_pans_error","smooth_pans_suspended","smooth_pans_passthrough","sub_mode","dual_available","idle_hub","hub_history","accent_color","hud_visible","ab_bypass","hwdec","resolution","cache","active","forward_mib","back_mib","cache_secs","bitrate_mbps","config_error","history_error","property_failures","last_property_failure","worker_drops","overridden_properties","user_config_overrides","user_config_uncertain"}) do
    check("telemetry fixture has "..k, fixture_text:find('"'..k..'"%s*:')~=nil)
end
mock_json={tier="high",shader_mode="auto",content_kind="anime",shaders={"Anime4K_Upscale.glsl"},deband=true,effective_bpp=0.12,drops=3,power="AC",acoustics="reference",smooth_pans=false,sub_mode="dual",dual_available=true,idle_hub=true,hub_history=true,accent_color="#FF8232",hud_visible=true,ab_bypass=false,hwdec="nvdec",resolution="1920x1080",cache={active=true,forward_mib=320,back_mib=106,cache_secs=90,bitrate_mbps=25.5},property_failures=0,worker_drops=0,overridden_properties={}}
handlers["neon-menu-open-here"]() observers["user-data/neon/state"]("x","{}") mock_json=nil
check("telemetry fixture state renders menu", keys["neon-menu-esc"]~=nil)
close_all()

local before_fuzz = {}
for k,v in pairs(props) do before_fuzz[k]=v end
math.randomseed(20261217)
set_tracks(5,5,false)
props["chapter-list"]={} for i=1,20 do props["chapter-list"][i]={title="Ch "..i,time=i*30} end
props.playlist={} for i=1,20 do props.playlist[i]={filename="/tmp/"..i..".mkv",current=i==1} end
local fuzz_ops=0
for iter=1,30000 do
    local r=math.random(1,18)
    local ok,err=pcall(function()
        if r==1 then mouse_x,mouse_y=math.random(0,osd_w),math.random(0,osd_h) handlers["neon-menu-open-here"]()
        elseif r==2 and keys["neon-menu-down"] then keys["neon-menu-down"]()
        elseif r==3 and keys["neon-menu-up"] then keys["neon-menu-up"]()
        elseif r==4 and keys["neon-menu-right"] then keys["neon-menu-right"]()
        elseif r==5 and keys["neon-menu-left"] then keys["neon-menu-left"]()
        elseif r==6 and keys["neon-menu-move"] then mouse_x,mouse_y=math.random(0,osd_w),math.random(0,osd_h) keys["neon-menu-move"]({event="press"})
        elseif r==7 and keys["neon-menu-click"] then mouse_x,mouse_y=math.random(0,osd_w),math.random(0,osd_h) keys["neon-menu-click"]({event="down"})
        elseif r==8 and keys["neon-menu-wheel-down"] then keys["neon-menu-wheel-down"]()
        elseif r==9 and keys["neon-menu-wheel-up"] then keys["neon-menu-wheel-up"]()
        elseif r==10 then handlers["neon-sub-search-toggle"]()
        elseif r==11 and keys["neon-search-unicode"] then keys["neon-search-unicode"]({event="press",key_text="x"})
        elseif r==12 then set_osd(sizes[math.random(#sizes)][1],sizes[math.random(#sizes)][2]) observers["osd-dimensions"]("x",nil)
        elseif r==13 then advance(math.random()*0.3)
        elseif r==14 and keys["neon-menu-esc"] then keys["neon-menu-esc"]()
        elseif r==15 and keys["neon-menu-typeahead"] then keys["neon-menu-typeahead"]({event="press",key_text=string.char(math.random(97,122))})
        elseif r==16 and keys["neon-menu-end"] then keys["neon-menu-end"]()
        elseif r==17 and keys["neon-search-down"] then keys["neon-search-down"]()
        elseif r==18 then advance(math.random()*0.05) end
    end)
    fuzz_ops=fuzz_ops+1
    if not ok then check("fuzz iter "..iter, false, err) break end
    if keys["neon-menu-esc"] and keys["neon-search-esc"] then
        check("fuzz menu/search exclusive iter "..iter,false) break
    end
    if periodic > 1 then check("fuzz periodic bound iter "..iter,false,periodic) break end
    if keys["neon-menu-esc"] and rendered[#rendered] then
        local p=rendered[#rendered]
        if not valid_selection(p) then check("fuzz selection valid iter "..iter,false,p.selected) break end
        if not on_screen(p) then check("fuzz panel on-screen iter "..iter,false,p.x..","..p.y.." "..p.w.."x"..p.h.." osd "..osd_w.."x"..osd_h) break end
        if p.scroll < 1 or p.scroll > (p.max_scroll or math.max(1,#p.items-p.max_rows+1)) then
            check("fuzz scroll range iter "..iter,false,p.scroll) break
        end
    end
    if iter % 500 == 0 then rendered = {} end
end
check("fuzz ops ran", fuzz_ops==30000, fuzz_ops)
close_all() advance(2)
check("timers cleaned after fuzz", periodic==0, periodic)
props = before_fuzz
Pages.reset_timing()
Pages.reset_output()
props["sub-delay"], props["secondary-sub-delay"], props["sub-speed"] = 0, 0, 1


set_osd(1920,1080)
mouse_x,mouse_y=960,260
set_tracks(2,2,false)
props.seekable=true
props.sid,props["secondary-sid"]=101,0
handlers["neon-sub-search-toggle"]()
mock_json={query="",status="ready",results={{start_sec=10,text="one"},{start_sec=20,text="two"},{start_sec=30,text="three"}}}
observers["user-data/neon/search_results"]("x","{}")
keys["neon-search-down"]()
mouse_x,mouse_y=962,261
keys["neon-search-move"]({event="press"})
commands={}
keys["neon-search-enter"]()
check("search down suppresses mouse jitter", commands[1] and commands[1][2]=="20", commands[1] and commands[1][2])
close_all()

handlers["neon-sub-search-toggle"]()
mock_json={query="",status="ready",results={{start_sec=10,text="one"},{start_sec=20,text="two"},{start_sec=30,text="three"}}}
observers["user-data/neon/search_results"]("x","{}")
keys["neon-search-end"]()
mock_json={query="",status="ready",results={{start_sec=40,text="only"}}}
observers["user-data/neon/search_results"]("x","{}")
commands={}
keys["neon-search-enter"]()
check("search clamps selection when results shrink", commands[1] and commands[1][2]=="40", commands[1] and commands[1][2])
mock_json=nil
close_all()
do
    local old_w,old_h=osd_w,osd_h
    set_osd(640,360)
    local results={}
    for i=1,30 do results[i]={timestamp_str="00:"..i,snippet="Stable line "..i,start_sec=i} end
    local result={query="",status="ready",results=results}
    local _,initial,initial_rect=Widgets.render_search_overlay("",result,1,640,360,state)
    local _,_,empty_rect=Widgets.render_search_overlay("",{status="ready",results={}},1,640,360,state)
    check("search input anchor unchanged by results",initial_rect.y==empty_rect.y,initial_rect.y.."/"..empty_rect.y)
    local last=1
    for i in pairs(initial) do last=math.max(last,i) end
    handlers["neon-sub-search-toggle"]()
    mock_json=result
    observers["user-data/neon/search_results"]("x","{}")
    mock_json=nil
    mouse_x,mouse_y=initial[last].x+20,initial[last].y+8
    keys["neon-search-move"]({event="press"})
    commands={}
    keys["neon-search-click"]()
    check("hovering last visible search hit does not move click target",
        commands[1] and commands[1][1]=="seek" and commands[1][2]==tostring(last),
        commands[1] and commands[1][2])
    close_all()
    handlers["neon-sub-search-toggle"]()
    mock_json=result
    observers["user-data/neon/search_results"]("x","{}")
    mock_json=nil
    keys["neon-search-pgdn"]()
    commands={}
    keys["neon-search-enter"]()
    check("search Page Down advances exactly one visible page",
        commands[1] and commands[1][2]==tostring(last+1),commands[1] and commands[1][2])
    close_all()
    set_osd(old_w,old_h)
end

set_tracks(2,2,false)
mouse_x,mouse_y=200,200
act(function() handlers["neon-menu-open-here"]() end)
local root_p = top()
mouse_x,mouse_y=root_p.x+40, root_p.y+root_p.pad+root_p.header_h+10
act(function() keys["neon-menu-move"]({event="press"}) end)
act(function() keys["neon-menu-down"]() end)
advance(0.20)
check("keyboard step cancels pending hover submenu", #panels()==1, #panels())
close_all()

stub()
local hover_parent=open_stub(200,200)
mouse_x,mouse_y=row_xy(hover_parent,3)
act(function() keys["neon-menu-move"]({event="press"}) end)
advance(.06)
mock_json={idle_hub=true,accent_color="#FF8232"}
act(function() observers["user-data/neon/state"]("x","{}") end)
mock_json=nil
act(function() advance(.08) end)
check("telemetry refresh retains verified pending hover",#panels()==2 and top().id=="child",#panels())
close_all()
local long_parent, wheel_activated = {}, nil
for i=1,20 do
    local row=i
    long_parent[i]={label="Row "..i, submenu=(i==1) and "child" or nil, action=function() wheel_activated=row end}
end
Pages.build_page=function(id)
    if id=="child" then
        return {title="Child",width=260,items={{label="C1",action=function() wheel_activated="child1" end},
            {label="C2",action=function() wheel_activated="child2" end},{label="C3",action=function() wheel_activated="child3" end}}}
    end
    return {title="Long",width=300,items=long_parent}
end
mouse_x,mouse_y=200,200
act(function() handlers["neon-menu-open-here"]() keys["neon-menu-right"]() end)
local ps = panels()
local parent_p = ps[1]
act(function() keys["neon-menu-down"]() end)
mouse_x,mouse_y=parent_p.x+20, parent_p.y+parent_p.pad+parent_p.header_h+10
act(function() keys["neon-menu-wheel-down"]() end)
local ps2 = panels()
check("parent wheel transfers focus and closes old submenu", #ps2==1, #ps2)
check("parent wheel updates parent selection into view", ps2[1] and ps2[1].selected>=ps2[1].scroll, ps2[1] and (ps2[1].selected.."/"..ps2[1].scroll))
local expected=ps2[1].selected
keys["neon-menu-enter"]()
check("Enter after parent wheel activates the highlighted parent row",wheel_activated==expected,wheel_activated)
close_all()
Pages.build_page=orig_build

set_osd(1920,1080)
check("utf8 truncated sequence consumes one byte", #R.utf8_chars("\240abc")==4, #R.utf8_chars("\240abc"))
check("utf8 surrogate bytes split singly", #R.utf8_chars("\237\160\128x")==4, #R.utf8_chars("\237\160\128x"))
check("utf8 valid emoji one char", #R.utf8_chars("\240\159\142\172")==1)
check("width estimate covers wide m", R.estimate_width(string.rep("m",10),17)>=145,
    R.estimate_width(string.rep("m",10),17))
local fitted_m=R.fit_text(string.rep("m",20),17,100)
check("fit m stays in width", R.estimate_width(fitted_m,17)<=100, fitted_m)
local fitted_rtl=R.fit_text(string.rep("العربية ",10),17,100)
check("rtl ellipsis on truncation side", fitted_rtl:sub(1,3)=="…", fitted_rtl)
check("marquee_fit exists", R.marquee_fit~=nil)
if R.marquee_fit then
    local jp=string.rep("字幕タイトル",6)
    local m0=R.marquee_fit(jp,17,100,0)
    local m3=R.marquee_fit(jp,17,100,3)
    check("marquee cjk fits width", R.estimate_width(m0,17)<=100, m0)
    check("marquee cjk scrolls", m0~=m3, m0.." / "..m3)
    check("marquee no ellipsis", not m0:find("…",1,true), m0)
end
local many_items={} for i=1,20 do many_items[i]={label="Row "..i,action=function() end} end
local long_title=string.rep("VeryLongPanelTitle",6)
local title_ass=R.render_panel({x=12,y=12,w=296,h=220,title=long_title,items=many_items,
    selected=1,max_rows=5,scroll=1,scale=.75,row_h=33,pad=8,header_h=30},"#FF8232",0)
check("panel title fitted", not title_ass:find(long_title,1,true))
check("panel fill opaque over cascade", title_ass:find("\\1c&H"..R.hex_to_bgr(R.TOKENS.panel).."&\\1a&H00&",1,true)~=nil)
check("scroll thumb shown on overflow", title_ass:find("\\1c&H"..R.hex_to_bgr(R.TOKENS.disabled).."&\\1a&H40&",1,true)~=nil)
local search_long_ts=Widgets.render_search_overlay("x",{status="ready",results={
    {timestamp_str=string.rep("9",40),snippet="hit",start_sec=1}}},1,640,360,state)
check("search timestamp fitted", not search_long_ts:find(string.rep("9",40),1,true))
check("hud hostile telemetry no error", pcall(Widgets.render_hud,
    {hud_visible=true,shaders="x",drops="x",effective_bpp="x",hwdec=42},640,360))
check("search malformed results no error", pcall(Widgets.render_search_overlay,
    "x",{status="ready",results={42,"x",{}}},1,640,360,state))
check("hub malformed entries no error", pcall(Widgets.render_idle_hub,42,1,640,360,state))
local _,bad_hits=Widgets.render_search_overlay("x",{status="ready",results={
    {timestamp_str="00:01",snippet="x",start_sec={}}}},1,640,360,state)
check("search malformed start_sec is not clickable", bad_hits[1]==nil)
check("tools hostile cache no error", pcall(Pages.build_page,"tools",
    {cache={active=true,forward_mib="x",bitrate_mbps="y"}}))
props["chapter-list"]={{title="Nan",time=0/0}}
check("chapter nan time no error", pcall(Pages.build_page,"chapters",state))
props["chapter-list"]={}

stub() props.volume=50
p=open_stub(200,200)
mouse_x,mouse_y=row_xy(p,4)
act(function() keys["neon-menu-move"]({event="press"}) end)
act(function() keys["neon-menu-down"]() end)
check("keyboard clears competing hover", top().hovered==nil or top().hovered==top().selected,
    tostring(top().hovered).."/"..top().selected)
close_all()
p=open_stub(200,200)
act(function() keys["neon-menu-down"]() keys["neon-menu-down"]() end)
local slider_panel=top()
local _,slider_y=row_xy(slider_panel,5) mouse_x,mouse_y=slider_panel.x+30,slider_y
act(function() keys["neon-menu-click"]({event="down"}) end)
check("slider label click does not set volume", props.volume==50, props.volume)
act(function() keys["neon-menu-click"]({event="up"}) end)
close_all()
-- A visible parent remains interactive while a child is open. Moving to a
-- slider then immediately clicking its label must retire the old child,
-- even before the hover-switch timeout and without changing the value.
stub(); props.volume=50
p=open_stub(200,200)
mouse_x,mouse_y=row_xy(p,3)
act(function() keys["neon-menu-click"]({event="down"}); keys["neon-menu-click"]({event="up"}) end)
check("slider ancestor fixture opens child",#panels()==2 and top().id=="child")
mouse_x,mouse_y=row_xy(p,5)
act(function() keys["neon-menu-move"]({event="press"}) end)
act(function() keys["neon-menu-click"]({event="down"}); keys["neon-menu-click"]({event="up"}) end)
check("ancestor slider label click retires old child",#panels()==1 and top().selected==5 and props.volume==50)
close_all()
-- Actual track drag must likewise replace the child before the slider update.
stub(); p=open_stub(200,200)
mouse_x,mouse_y=row_xy(p,3)
act(function() keys["neon-menu-click"]({event="down"}); keys["neon-menu-click"]({event="up"}) end)
local ancestor_slider=p.items[5]
local _,ancestor_y=row_xy(p,5)
mouse_x,mouse_y=ancestor_slider._track_x+ancestor_slider._track_w*.8,ancestor_y
act(function() keys["neon-menu-move"]({event="press"}) end)
act(function() keys["neon-menu-click"]({event="down"}) end)
check("ancestor slider drag retires child",#panels()==1 and top().selected==5 and props.volume>=79, tostring(#panels()).."/"..tostring(top().selected).."/"..tostring(props.volume))
act(function() keys["neon-menu-click"]({event="up"}) end)
close_all()
-- A one-shot press has no matching release; subsequent mouse motion must not drag.
stub() p=open_stub(200,200)
local slider=top().items[5]
local _,sy=row_xy(top(),5)
mouse_x,mouse_y=slider._track_x+slider._track_w*0.4,sy
act(function() keys["neon-menu-click"]({event="press"}) end)
local once=props.volume
mouse_x=slider._track_x+slider._track_w*0.9
act(function() keys["neon-menu-move"]({event="press"}) end)
check("one-shot slider press does not leave drag captured",props.volume==once,props.volume)
close_all() props.volume=50
local drag_shift=false
local unrelated=0
Pages.build_page=function()
    local volume={kind="slider",key="volume",label="Volume",slider_value=props.volume/100,
        on_slider=function(f) props.volume=math.floor(f*100+.5) end}
    local other={kind="slider",key="other",label="Unrelated",slider_value=0,
        on_slider=function(f) unrelated=f end}
    return {title="Sliders",width=300,items=drag_shift and {other,volume} or {volume,other}}
end
p=open_stub(200,200)
local original_slider=top().items[1]
local _,original_y=row_xy(top(),1)
mouse_x,mouse_y=original_slider._track_x+original_slider._track_w*.4,original_y
act(function() keys["neon-menu-click"]({event="down"}) end)
local before_shift=props.volume
drag_shift=true
mock_json={idle_hub=true,accent_color="#FF8232"}
act(function() observers["user-data/neon/state"]("x","{}") end)
mock_json=nil
mouse_x=original_slider._track_x+original_slider._track_w*.9
act(function() keys["neon-menu-move"]({event="press"}) end)
check("slider drag cannot retarget a different row after rebuild",unrelated==0 and props.volume==before_shift,unrelated)
close_all() stub() props.volume=50
check("menu right repeatable binding", key_opts["neon-menu-right"] and key_opts["neon-menu-right"].repeatable==true)
check("menu left repeatable binding", key_opts["neon-menu-left"] and key_opts["neon-menu-left"].repeatable==true)
p=open_stub(200,200)
act(function() keys["neon-menu-right"]({event="repeat"}) end)
check("repeat right does not open submenu", #panels()==1, #panels())
act(function() keys["neon-menu-down"]() keys["neon-menu-down"]() end)
act(function() keys["neon-menu-right"]({event="repeat"}) end)
check("repeat right steps slider", props.volume==55, props.volume)
close_all() props.volume=85
local function tap_key(name) keys[name]({event="down"}) keys[name]({event="up"}) end
local function slider_at(vol)
    close_all() props.volume=vol p=open_stub(200,200)
    act(function() keys["neon-menu-down"]() keys["neon-menu-down"]() end)
end
slider_at(75)
act(function() tap_key("neon-menu-right") end)
check("slider Right tap 75 -> 80", props.volume==80, props.volume)
slider_at(75)
act(function() tap_key("neon-menu-left") end)
check("slider Left tap 75 -> 70", props.volume==70, props.volume)
slider_at(75)
act(function() keys["neon-menu-right"]({event="down"}) keys["neon-menu-right"]({event="repeat"}) keys["neon-menu-right"]({event="repeat"}) keys["neon-menu-right"]({event="up"}) end)
check("slider Right hold down+2repeat+up 75 -> 90", props.volume==90, props.volume)
slider_at(75)
act(function() keys["neon-menu-left"]({event="down"}) keys["neon-menu-left"]({event="repeat"}) keys["neon-menu-left"]({event="up"}) end)
check("slider Left hold down+repeat+up 75 -> 65", props.volume==65, props.volume)
slider_at(75)
act(function() keys["neon-menu-right"]({event="press"}) end)
check("slider Right press 75 -> 80", props.volume==80, props.volume)
slider_at(75)
act(function() keys["neon-menu-right"]({event="up"}) end)
check("slider Right up alone no step", props.volume==75, props.volume)
slider_at(75)
act(function() keys["neon-menu-left"]({event="up"}) end)
check("slider Left up alone no step", props.volume==75, props.volume)
slider_at(75)
act(function() keys["neon-menu-right"]({event="down",canceled=true}) end)
check("slider canceled Right no step", props.volume==75, props.volume)
slider_at(75)
act(function() keys["neon-menu-left"]({event="up",canceled=true}) end)
check("slider canceled Left no step", props.volume==75, props.volume)
close_all()
Pages.build_page=function(id)
    if id=="child" then return {title="Child",width=260,items={{label="Grand",submenu="grand"}}} end
    if id=="grand" then return {title="Grand",width=240,items={{label="Deep",action=function() end}}} end
    return {title="Stub",width=300,items={{label="Alpha",submenu="child"}}}
end
p=open_stub(200,200)
act(function() tap_key("neon-menu-right") end)
check("Right tap opens one submenu level", #panels()==2 and top().id=="child", top() and top().id)
close_all() p=open_stub(200,200)
act(function() keys["neon-menu-right"]({event="down"}) end)
act(function() keys["neon-menu-right"]({event="down"}) end)
check("Right down twice opens grand", #panels()==3 and top().id=="grand", #panels())
act(function() tap_key("neon-menu-left") end)
check("Left tap pops one submenu level", #panels()==2 and top().id=="child", top() and top().id)
close_all() p=open_stub(200,200)
act(function() keys["neon-menu-right"]({event="down"}) end)
act(function() keys["neon-menu-left"]({event="repeat"}) end)
check("Left repeat does not pop submenu", #panels()==2, #panels())
close_all() stub()
p=open_stub(200,200) now=now+2
act(function() keys["neon-menu-typeahead"]({event="down",canceled=true,key_text="z"}) end)
check("typeahead canceled no jump", top().selected==3, top().selected)
close_all() p=open_stub(200,200) now=now+2
act(function() keys["neon-menu-typeahead"]({event="up",key_text="z"}) end)
check("typeahead up no jump", top().selected==3, top().selected)
close_all()
for _,name in ipairs({"neon-menu-up","neon-menu-down","neon-hub-up","neon-hub-down","neon-hub-left","neon-hub-right","neon-search-up","neon-search-down","neon-search-bs"}) do
    check(name.." repeatable non-complex", key_opts[name] and key_opts[name].repeatable==true and not key_opts[name].complex)
end
check("menu left complex binding", key_opts["neon-menu-left"] and key_opts["neon-menu-left"].complex==true)
check("menu right complex binding", key_opts["neon-menu-right"] and key_opts["neon-menu-right"].complex==true)
check("search unicode complex binding", key_opts["neon-search-unicode"] and key_opts["neon-search-unicode"].complex==true)
handlers["neon-sub-search-toggle"]()
commands={}
keys["neon-search-unicode"]({event="down",key_text="x"})
keys["neon-search-unicode"]({event="up",key_text="x"})
check("search unicode tap types once", commands[#commands][3]=="x", commands[#commands][3])
keys["neon-search-unicode"]({event="repeat",key_text="x"})
check("search unicode repeat types again", commands[#commands][3]=="xx", commands[#commands][3])
keys["neon-search-unicode"]({event="down",canceled=true,key_text="y"})
check("search unicode canceled no type", commands[#commands][3]=="xx", commands[#commands][3])
close_all() props.volume=85
p=open_stub(200,200)
act(function() keys["neon-menu-down"]() end)
check("menu space binding exists", keys["neon-menu-space"]~=nil)
if keys["neon-menu-space"] then act(function() keys["neon-menu-space"]() end) end
check("menu space activates", (ran.beta or 0)>=1, ran.beta)
close_all()
p=open_stub(200,200)
mouse_x,mouse_y=row_xy(p,3)
act(function() keys["neon-menu-move"]({event="press"}) end)
act(function() keys["neon-menu-wheel-down"]() end)
act(function() advance(0.3) end)
check("wheel cancels hover intent", #panels()==1, #panels())
close_all()
p=open_stub(200,200)
mouse_x,mouse_y=row_xy(p,3) mouse_x=mouse_x+30
act(function() keys["neon-menu-move"]({event="press"}) end)
act(function() advance(0.2) end)
check("hover opens child for corridor case", #panels()==2, #panels())
local parent_p2,child_p2=panels()[1],panels()[2]
mouse_x,mouse_y=row_xy(parent_p2,4)
act(function() keys["neon-menu-move"]({event="press"}) end)
local _,beta_y=row_xy(parent_p2,4)
mouse_x,mouse_y=parent_p2.x+parent_p2.w+2,beta_y
act(function() keys["neon-menu-move"]({event="press"}) end)
act(function() advance(0.3) end)
check("corridor cancels pending close", #panels()==2 and top().id=="child", #panels())
local before_hover_beta=ran.beta or 0
mock_json={idle_hub=true,accent_color="#FF8232"}
act(function() observers["user-data/neon/state"]("x","{}") end)
mock_json=nil
check("aborted parent hover never arms sibling during benign rebuild",#panels()==2 and top().id=="child")
act(function() keys["neon-menu-enter"]() end)
check("Enter after aborted hover cannot trigger brushed sibling",ran.beta==before_hover_beta)
close_all()
Pages.build_page=function() return {title="Dup",width=300,items={
    {label="Dup",action=function() end},{label="Dup",action=function() end},
    {label="Other",action=function() end}}} end
mouse_x,mouse_y=200,200
act(function() handlers["neon-menu-open-here"]() keys["neon-menu-down"]() end)
mock_json={idle_hub=true,accent_color="#FF8232"}
act(function() observers["user-data/neon/state"]("x","{}") end) mock_json=nil
check("rebuild keeps duplicate occurrence", top().selected==2, top().selected)
close_all()
Pages.build_page=function() local it={} for i=1,10 do it[i]={label="Item "..i,action=function() end} end
    return {title="T",width=300,items=it} end
mouse_x,mouse_y=200,200
act(function() handlers["neon-menu-open-standalone"]("root") end)
local rest_panel=top()
close_all()
mouse_x,mouse_y=row_xy(rest_panel,2)
act(function() handlers["neon-menu-open-standalone"]("root") end)
mouse_x=mouse_x+2
act(function() keys["neon-menu-move"]({event="press"}) end)
check("standalone open resting cursor ignored", top().selected==1, top().selected)
mouse_x=mouse_x+10
act(function() keys["neon-menu-move"]({event="press"}) end)
check("standalone open real move hovers", top().selected==2, top().selected)
close_all() Pages.build_page=orig_build
mouse_x,mouse_y=700,270
set_tracks(2,2,false)
props.seekable=true
props.sid,props["secondary-sid"]=101,0
handlers["neon-sub-search-toggle"]()
mock_json={query="",status="ready",results={{start_sec=10,snippet="one"},{start_sec=20,snippet="two"}}}
observers["user-data/neon/search_results"]("x","{}") mock_json=nil
mouse_x=mouse_x+2
keys["neon-search-move"]({event="press"})
commands={}
keys["neon-search-enter"]()
check("search open resting cursor ignored", commands[1] and commands[1][2]=="10",
    commands[1] and commands[1][2])
close_all()
set_tracks(300,300,false)
props["chapter-list"]={} for i=1,300 do props["chapter-list"][i]={title="Chapter "..i,time=i*30} end
props.playlist={} for i=1,300 do props.playlist[i]={filename="/tmp/"..i..".mkv",title="Dup",current=i==1} end
for _,id in ipairs({"audio","sub_primary","chapters","playlist"}) do
    local page=Pages.build_page(id,state)
    check("hundreds page "..id, #page.items>=300, #page.items)
end
mouse_x,mouse_y=200,200
act(function() handlers["neon-menu-open-standalone"]("chapters") keys["neon-menu-end"]() end)
check("hundreds end reachable", top().items[top().selected].label=="Chapter 300", top().selected)
check("hundreds panel on-screen", on_screen(top()))
close_all()
set_tracks(1,1,false) props["chapter-list"]={} props.playlist={}
props.volume=80 props["volume-max"]=200
mouse_x,mouse_y=200,200
act(function() handlers["neon-menu-open-standalone"]("audio") end)
check("volume-max observer exists", observers["volume-max"]~=nil)
props["volume-max"]=100
if observers["volume-max"] then act(function() observers["volume-max"]("volume-max",100) end) end
local slider_item
for _,it in ipairs(top().items) do if it.kind=="slider" then slider_item=it end end
check("volume-max change while open rebuilds", slider_item and slider_item.slider_value==0.8,
    slider_item and slider_item.slider_value)
props.volume=30
if observers["volume"] then act(function() observers["volume"]("volume",30) end) end
slider_item=nil
for _,it in ipairs(top().items) do if it.kind=="slider" then slider_item=it end end
check("external volume while open rebuilds", slider_item and slider_item.value=="30%",
    slider_item and slider_item.value)
do
    local mp=require("mp")
    local original_set,original_page=mp.set_property_number,Pages.build_page
    local writes,builds=0,0
    mp.set_property_number=function(key,value)
        if key=="volume" then writes=writes+1 end
        return original_set(key,value)
    end
    Pages.build_page=function(id,ctx)
        if id=="audio" then builds=builds+1 end
        return original_page(id,ctx)
    end
    act(function() keys["neon-menu-typeahead"]({event="press",key_text="v"}) end)
    act(function() keys["neon-menu-right"]({event="down"}) end)
    check("keyboard change immediately updates volume slider",props.volume==35 and top().items[top().selected].value=="35%")
    local b=builds
    act(function() observers["volume"]("volume",35) end)
    check("matching volume event does not rebuild the already current audio page",builds==b)
    props.volume=37.25
    act(function() observers["volume"]("volume",37.25) end)
    check("independent external volume event still refreshes actual fraction",builds==b+1
        and top().items[top().selected].slider_value==.3725)
    props.volume=100
    act(function() observers["volume"]("volume",100) end)
    local before_writes,before_builds=writes,builds
    act(function() keys["neon-menu-right"]({event="repeat"}) end)
    check("saturated slider repeat writes and rebuilds nothing",writes==before_writes and builds==before_builds)
    mp.set_property_number,Pages.build_page=original_set,original_page
end
close_all() props["volume-max"]=nil props.volume=85
handlers["neon-potplayer-rclick"]()
act(function() handlers["neon-menu-open-standalone"]("root") end)
advance(0.3)
check("stale rclick timer does not close menu", keys["neon-menu-esc"]~=nil)
close_all()
commands={}
mouse_x,mouse_y=1500,900
handlers["neon-primary-click"]()
act(function() handlers["neon-menu-open-standalone"]("root") end)
close_all()
advance(0.3)
local paused=false
for _,c in ipairs(commands) do if c[1]=="cycle" and c[2]=="pause" then paused=true end end
check("stale pause timer after menu cycle", not paused)
idle=true observers["idle-active"]("idle-active",true)
check("hub space binding exists", keys["neon-hub-space"]~=nil)
idle=false observers["idle-active"]("idle-active",false)
do
    act(function() handlers["neon-menu-open-keyboard"]() end)
    idle=true
    act(function() events["end-file"]({reason="stop"}) end)
    check("end-file closes root opened during playback",not keys["neon-menu-esc"])
    observers["idle-active"]("idle-active",true)
    act(function() handlers["neon-menu-open-keyboard"]() end)
    check("idle root opens after end-file",keys["neon-menu-esc"]~=nil)
    close_all()

    idle=false observers["idle-active"]("idle-active",false)
    idle=true
    act(function() handlers["neon-menu-open-keyboard"]() end)
    check("native idle root opened before delayed event",keys["neon-menu-esc"]~=nil and top().items[1].label=="Open file")
    act(function() events["end-file"]({reason="stop"}) end)
    check("late end-file preserves and rebuilds fresh idle root",keys["neon-menu-esc"]~=nil and top().items[1].label=="Open file")
    act(function() observers["idle-active"]("idle-active",true) end)
    check("idle property observer retains root ownership",keys["neon-menu-guard-PLAY"]~=nil)
    commands={}
    if keys["neon-menu-click"] then
        mouse_x,mouse_y=osd_w-1,osd_h-1
        keys["neon-menu-click"]({event="down"})
    end
    check("retained idle root consumes outside click without playback",not keys["neon-menu-esc"] and #commands==0)
    check("idle hub restored after retained root dismissal",keys["neon-hub-enter"]~=nil)

    act(function() handlers["neon-menu-open-keyboard"]() end)
    check("retained root can reopen normally",keys["neon-menu-esc"]~=nil)
    act(function() events["end-file"]({reason="stop"}) end)
    check("idle observer before late end-file also preserves fresh root",keys["neon-menu-esc"]~=nil)
    idle=false
    events["start-file"]({})
    check("new file still closes idle root",not keys["neon-menu-esc"])
    observers["idle-active"]("idle-active",false)

    idle=true observers["idle-active"]("idle-active",true)
    act(function() handlers["neon-menu-open-standalone"]("window") end)
    events["end-file"]({reason="stop"})
    check("late end-file does not preserve unrelated idle submenu",not keys["neon-menu-esc"])
    act(function()
        handlers["neon-menu-open-keyboard"]()
        for _=1,3 do keys["neon-menu-down"]() end
        keys["neon-menu-enter"]()
    end)
    check("idle root can enter window submenu",top().title=="Window")
    events["end-file"]({reason="stop"})
    check("late end-file does not preserve nested idle submenu",not keys["neon-menu-esc"])
end
idle=false observers["idle-active"]("idle-active",false)
advance(1)

do
    idle=false
    props.speed, props["demuxer-cache-duration"], props["cache-speed"] = 2, 20, 1250000
    local info = Pages.build_page("buffer",{cache={active=true,bitrate_mbps=25}})
    check("wall time ahead",info.items[1].value=="10.0 s ahead")
    check("read rate",info.items[2].value=="10.0 Mb/s")
    check("speed adjusted demand",info.items[3].value=="50.0 Mb/s")
    props.speed=0
    check("unknown speed", Pages.buffer_summary()=="–")
    props["paused-for-cache"]=true
    props["demuxer-cache-duration"]=nil
    check("actual buffering is shown before estimate available",Pages.buffer_summary()=="Buffering")
    props["paused-for-cache"]=false
    props.sid, props["secondary-sid"], props["secondary-sub-delay"] = 1, 2, 0.5
    props.seekable=true
    props["track-list"]={{id=1,type="sub",codec="ass"},{id=2,type="sub",codec="subrip"}}
    local search_catalog={generation=77,tracks={["1"]={role="Dialogue"},["2"]={role="Signs / songs"}}}
    props["user-data/neon/catalog"]="{}"
    mock_json={generation=77}
    observers["user-data/neon/state"]("x","{}")
    mock_json=search_catalog
    handlers["neon-sub-search-toggle"]()
    check("dialogue search prefers primary dialogue over secondary signs",commands[#commands][4]=="sid")
    handlers["neon-sub-search-toggle"]()
    search_catalog.tracks["1"].role,search_catalog.tracks["2"].role="Signs / songs","Dub captions"
    handlers["neon-sub-search-toggle"]()
    check("search opens on captions",commands[#commands][4]=="secondary-sid")
    keys["neon-search-slot"]()
    check("search swaps to signs",commands[#commands][4]=="sid")
    keys["neon-search-slot"]()
    mock_json={slot="sid",query="",status="ready",results={{start_sec=12,snippet="old"}}}
    observers["user-data/neon/search_results"]("x","{}")
    mock_json={slot="secondary-sid",query="",status="played",results={{start_sec=5,snippet="current"}}}
    observers["user-data/neon/search_results"]("x","{}")
    keys["neon-search-enter"]()
    check("secondary delay included",commands[#commands][1]=="seek" and tonumber(commands[#commands][2])==5.5)
    check("slot binding removed",keys["neon-search-slot"]==nil)
    local old_pause, old_pos, old_seeking = props.pause, props["time-pos"], props.seeking
    props.pause, props["time-pos"], props.seeking = true, 90, false
    props["sub-speed"]=2
    mock_json=search_catalog
    handlers["neon-sub-search-toggle"]()
    mock_json={slot="secondary-sid",query="",status="played",results={{start_sec=5,snippet="current"}}}
    observers["user-data/neon/search_results"]("x","{}")
    keys["neon-search-sync"]()
    check("reject distant anchor", props["secondary-sub-delay"]==0.5)
    props["time-pos"]=10.75
    keys["neon-search-sync"]()
    check("align secondary uses shared subtitle timestamp factor", props["secondary-sub-delay"]==0.75 and not keys["neon-search-sync"])
    props["sub-speed"]=1
    local undo
    for _,item in ipairs(Pages.build_page("sub_secondary",{}).items) do
        if item.label=="Undo timing" then undo=item end
    end
    if undo then undo.action() end
    check("undo restores previous delay", undo and props["secondary-sub-delay"]==0.5)
    props["user-data/neon/catalog"]=nil
    mock_json=nil
    observers["user-data/neon/state"]("x",nil)
    table.insert(props["track-list"],{id=3,type="sub",codec="subrip"})
    check("first owned subtitle adjustment",Pages.adjust_delay("secondary-sid",2,.7))
    check("second owned subtitle adjustment",Pages.adjust_delay("secondary-sid",2,.9))
    props["secondary-sid"]=3; observers["secondary-sid"]()
    check("switch restores track original timing",math.abs(props["secondary-sub-delay"]-.5)<1e-6)
    props["secondary-sid"]=2; observers["secondary-sid"]()
    check("adjustment before external override",Pages.adjust_delay("secondary-sid",2,.7))
    props["secondary-sub-delay"]=.8
    props["secondary-sid"]=3; observers["secondary-sid"]()
    check("switch preserves independent timing override",props["secondary-sub-delay"]==.8)
    props["secondary-sub-delay"],props["secondary-sid"]=.5,2
    table.remove(props["track-list"],3)
    props["sub-delay"],props["sub-speed"],props["secondary-sid"]=0.25,1,0
    local function marks(middle,last,slot)
        picker=nil
        slot=slot or "sid"
        for _,pair in ipairs({{100,1},{300,middle},{500,last}}) do
            check("mark accepted",Pages.mark_line(slot,props[slot],pair[1],pair[1]+pair[2],true))
        end
    end
    marks(6,3)
    check("inconsistent anchors preserve delay",not picker and props["sub-delay"]==0.25)
    marks(2,3)
    check("preview before applying",picker and props["sub-speed"]==1 and props["sub-delay"]==0.25)
    picker.submit(1)
    check("decline drift",props["sub-speed"]==1 and props["sub-delay"]==0.25)
    marks(2,3)
    picker.submit(2)
    check("apply drift",math.abs(props["sub-speed"]-1.005)<1e-6 and props["sub-delay"]==0.5)
    props["secondary-sid"]=2
    observers["secondary-sid"]()
    check("adding CC releases shared speed",props["sub-speed"]==1 and props["sub-delay"]==0.25)
    marks(2,3,"secondary-sid")
    check("no global drift on dual",not picker and props["sub-speed"]==1)
    marks(1,1,"secondary-sid")
    picker.submit(2)
    check("apply offset to CC only",props["secondary-sub-delay"]==1 and props["sub-delay"]==0.25)
    for _,item in ipairs(Pages.build_page("sub_secondary",{}).items) do
        if item.label=="Undo sync" then item.action() end
    end
    check("undo CC offset",props["secondary-sub-delay"]==0.5)
    check("own delay before unload",Pages.adjust_delay("sid",1,.9))
    check("own speed before unload",Pages.restore_sub_speed(1.025))
    Pages.release_owned_timing()
    check("unload restores original subtitle timing",props["sub-delay"]==.25 and props["sub-speed"]==1)
    check("own delay before override",Pages.adjust_delay("sid",1,.9))
    check("own speed before override",Pages.restore_sub_speed(1.025))
    props["sub-delay"],props["sub-speed"]=.6,1.02
    Pages.release_owned_timing()
    check("unload preserves explicit subtitle timing",props["sub-delay"]==.6 and props["sub-speed"]==1.02)
    props["sub-delay"],props["sub-speed"]=.25,1
    marks(1,1)
    Pages.reset_timing()
    picker.submit(2)
    check("stale sync rejected",props["sub-delay"]==0.25)
    props["sub-delay"],props["sub-speed"]=nil,nil
    props.pause, props["time-pos"], props.seeking=old_pause,old_pos,old_seeking
    mock_json=nil
    keys["neon-ab-compare-hold"]({event="down"})
    observers.focused("focused",false)
    check("comparison ends on focus loss",commands[#commands][2]=="neon-ab-bypass" and commands[#commands][3]=="off")
    handlers["neon-lock-controls"]()
    check("guard blocks clicks", keys["neon-guard-1"] ~= nil)
    check("lock notice duration", commands[#commands][1]=="osd" and commands[#commands][3]==1.4)
    keys["neon-release-lock"]({event="down"})
    advance(0.3)
    keys["neon-release-lock"]({event="up"})
    advance(1)
    check("short escape keeps guard",keys["neon-release-lock"]~=nil)
    keys["neon-release-lock"]({event="down"})
    advance(0.3)
    observers.focused("focused",false)
    advance(1)
    check("blur cancels release",keys["neon-release-lock"]~=nil)
    observers.focused("focused",true)
    for _,i in ipairs({1,2,6,7}) do
        check("guard captures pointer "..i,keys["neon-guard-"..i]~=nil)
    end
    keys["neon-release-lock"]({event="down"})
    advance(1)
    check("hold escape releases guard", keys["neon-release-lock"]==nil)
    check("release notice duration", commands[#commands][1]=="osd" and commands[#commands][3]==0.85)
    handlers["neon-lock-controls"]()
    events["end-file"]({reason="eof"})
    check("playlist transition does not release lock",keys["neon-release-lock"]~=nil)
    events["start-file"]({playlist_entry_id=901})
    check("next entry remains locked",keys["neon-release-lock"]~=nil)
    idle=true
    observers["idle-active"]("idle-active",true)
    check("true idle releases lock",keys["neon-release-lock"]==nil)
    idle=false
    observers["idle-active"]("idle-active",false)
    local mp=package.loaded.mp
    local tick
    mp.add_periodic_timer=function(_, cb) tick=cb return {kill=function() tick=nil end} end
    mp.get_property_bool=function(k) return props[k]==true end
    props["playlist-count"],props["playlist/0/id"]=1,14
    props.path,props.duration,props.seekable="https://example.invalid/video.MKV?sig=secret",7200,true
    props.speed,props["time-pos"],props.idle=1.25,230,"no"
    local function start()
        events["start-file"]({playlist_entry_id=14})
        events["file-loaded"]()
        tick()
    end
    local function count(name)
        local n=0
        for _,c in ipairs(commands) do if c[1]==name then n=n+1 end end
        return n
    end
    do
        start()
        events["end-file"]({reason="error"})
        advance(2.1)
        events["start-file"]({playlist_entry_id=14})
        events["end-file"]({reason="error"})
        events["log-message"]({prefix="ffmpeg",text="http: HTTP error 403 Forbidden"})
        advance(6.1)
        check("late HTTP denial cancels pending retry",count("playlist-play-index")==1)
        local guidance=false
        for _,command in ipairs(commands) do
            if command[1]=="osd" and command[2]=="Access denied · Open a fresh link" then guidance=true end
        end
        check("denied reconnect suggests a fresh link instead of an expired retry",guidance)
        events["end-file"]({reason="stop"})
        commands={}
    end
    start()
    events["end-file"]({reason="error"})
    local held = Pages.build_page("tools",state)
    check("recovery menu",held.items[1].label=="Retry now" and held.items[2].label=="Cancel reconnect")
    held.items[2].action()
    advance(4)
    check("cancel reconnect",count("playlist-play-index")==0 and props.idle=="no" and not Pages.recovery)
    start()
    events["end-file"]({reason="error"})
    handlers["neon-retry"]()
    advance(0.1)
    check("immediate retry",count("playlist-play-index")==1 and not Pages.recovery)
    start()
    events["end-file"]({reason="stop"})
    local before=count("playlist-play-index")
    start()
    events["end-file"]({reason="error"})
    advance(2.1)
    check("retry by index",count("playlist-play-index")==before+1)
    start()
    check("exact checkpoint",commands[#commands][1]=="seek" and commands[#commands][2]=="230")
    for _,dt in ipairs({7,16,40}) do
        events["end-file"]({reason="error"})
        advance(dt)
        events["start-file"]({playlist_entry_id=14})
    end
    check("retry bounded",count("playlist-play-index")==before+3)
    start()
    events["end-file"]({reason="error"})
    props["playlist/0/id"]=15
    advance(4)
    check("replacement cancels retry",count("playlist-play-index")==before+3 and props.idle=="no")
    props["playlist/0/id"],props["user-data/neon/link"]=14,"up"
    start()
    events["end-file"]({reason="error"})
    for _=1,41 do
        props["user-data/neon/link"]="down"
        advance(3)
    end
    check("offline does not spend attempts",count("playlist-play-index")==before+3)
    props["user-data/neon/link"]="up"
    advance(3)
    advance(5)
    check("single wake after two minutes",count("playlist-play-index")==before+4)
    before=before+1
    start()
    events["end-file"]({reason="stop"})
    props["user-data/neon/link"]=nil
    props["playlist/0/id"],props["time-pos"]=14,7199
    start()
    events["end-file"]({reason="eof"})
    advance(4)
    check("natural eof",count("playlist-play-index")==before+3 and props.idle=="no")
    props["time-pos"],props["file-size"]=104,120000
    start()
    events["end-file"]({reason="error"})
    advance(3)
    local seeks=count("seek")
    props["file-size"]=124000
    events["start-file"]({playlist_entry_id=14})
    events["file-loaded"]()
    check("different size never seeks",count("seek")==seeks and props.pause==true and props.idle=="no")
end
do
    picker=nil
    local gen=9100
    mock_json={generation=gen,revision=1}
    observers["user-data/neon/state"]("x","{}")
    mock_json={generation=gen-1,request=19,items={"Stale"}}
    observers["user-data/neon/finder"]("x","{}")
    check("ignore old discovery",picker==nil)
    mock_json={generation=gen,request=20,items={"Unsolicited"}}
    observers["user-data/neon/finder"]("x","{}")
    check("ignore unsolicited finder",picker==nil)
    props["user-data/neon/catalog"]="{}"
    local function catalog()
        mock_json={generation=gen,tracks={},online=true,stremio=true,hint="Show"}
    end
    local function row(label,slot)
        catalog()
        for _,item in ipairs(Pages.build_page(slot or "sub_secondary",{generation=gen}).items) do
            if item.label==label then return item end
        end
    end
    row("Find subtitles").action()
    picker.submit("Show | en")
    local cmd=commands[#commands-1]
    local ticket=cmd[7]
    check("search opens same track sheet",cmd[4]=="stremio" and commands[#commands][2]=="neon-menu-open-standalone"
        and commands[#commands][3]=="sub_secondary")
    check("loading displayed inline",row("Finding titles")~=nil)
    picker=nil
    local function finish(request,items,commits,slot)
        mock_json={generation=gen,request=request,items=items,ui_ticket=ticket,commits=commits,slot=slot or "secondary-sid",prompt="Stremio"}
        observers["user-data/neon/finder"]("x","{}")
    end
    finish(20,{"Wrong slot"},{true},"sid")
    check("wrong slot result ignored",row("Wrong slot")==nil)
    finish(20,{"Show · 2020"},{false})
    check("title offered inline without popup",row("Show · 2020")~=nil and picker==nil and row("Choose title")~=nil)
    check("no result in opposite slot",row("Show · 2020","sub_primary")==nil)
    Pages.cancel_find(true)
    check("ordinary navigation keeps lookup",row("Show · 2020")~=nil)
    local choice=row("Show · 2020")
    choice.action()
    local command=commands[#commands]
    check("choice bound to request",command[2]=="neon-find" and command[3]=="9100"
        and command[4]=="pick" and command[5]=="20" and command[6]=="1" and command[7]==ticket)
    check("loading between stages",row("Finding subtitles")~=nil)
    local n=#commands; choice.action()
    check("second click cannot repeat",#commands==n)
    finish(20,{"Stale title"},{false})
    check("previous stage ignored",row("Stale title")==nil)
    finish(21,{"English · SDH"},{true})
    check("candidate offered inline",row("English · SDH")~=nil and row("Online results")~=nil)
    row("English · SDH").action()
    check("download pending inline",row("Downloading subtitle")~=nil)
    mock_json={generation=gen,request=22,ui_ticket=ticket,slot="secondary-sid",outcome={status="failed",error="No matching subtitles"},
        items={"English · SDH"},commits={true},prompt="Stremio"}
    observers["user-data/neon/finder"]("x","{}")
    check("failure remains visible without popup",row("No matching subtitles")~=nil and picker==nil)
    check("download failure preserves candidate",row("English · SDH")~=nil)
    check("retry retains original query",row("Find subtitles")~=nil)
    row("Find subtitles").action()
    check("retry query editable",picker.default_text=="Show | en")
    picker.closed()
    gen=9101
    mock_json={generation=gen,revision=1}
    observers["user-data/neon/state"]("x","{}")
    check("old file results unavailable",row("No matching subtitles")==nil)
    Pages.cancel_find()
    mock_json={generation=gen,tracks={},online=true,stremio=true,gest=true,hint="Series S02E04"}
    local page=Pages.build_page("sub_secondary",{generation=gen})
    local find
    for _,item in ipairs(page.items) do if item.label=="Find subtitles" then find=item end end
    check("online search offered",find~=nil)
    if find then
        find.action()
        check("two sources without credentials",#picker.items==2)
        picker.submit(2)
        check("editable query",picker.default_text=="Series S02E04 | en")
        picker.submit("Series S02E03 | fr")
        local c=commands[#commands-1]
        check("corrected query and slot",c[4]=="gest" and c[5]=="Series S02E03 | fr" and c[6]=="secondary-sid")
        local new_ticket=c[7]
        mock_json={generation=gen,request=23,ui_ticket=new_ticket,slot="secondary-sid",
            items={"FR · SDH · Series.S02E03.1080p.WEB-DL-GRP"},commits={true},
            display={{release="Series.S02E03.1080p.WEB-DL-GRP",role="SDH",fps=23.976,episode="unverified",title_unverified=true}}}
        observers["user-data/neon/finder"]("x","{}")
        local release=row("1080p.WEB-DL-GRP")
        check("release rows show distinguishing suffix, role and rate",release and release.value=="Title unverified · Episode unverified · SDH · 23.976 fps")
        if release then release.action() end
        mock_json={generation=gen,request=24,ui_ticket=new_ticket,slot="secondary-sid",outcome={status="track_ready",track=7}}
        observers["user-data/neon/finder"]("x","{}")
        check("loaded track outcome stays in slot",row("Added to subtitle tracks")~=nil)
    end
    Pages.cancel_find()
    close_all()
    row("Find subtitles").action()
    picker.submit("Show | en")
    ticket=commands[#commands-1][7]
    finish(25,{"An actual online title"},{false})
    catalog()
    handlers["neon-menu-open-standalone"]("sub_secondary")
    for _=1,#top().items do
        local item=top().items[top().selected]
        if item and item.label=="An actual online title" then break end
        keys["neon-menu-down"]()
    end
    check("focus reaches the actual result",top().items[top().selected].label=="An actual online title")
    keys["neon-menu-enter"]()
    check("choice activates lookup",commands[#commands][4]=="pick")
    check("disappearing result leaves no armed action",top().selected==0)
    local n=#commands
    keys["neon-menu-enter"]()
    check("second Enter cannot cancel subtitle lookup or select another track",#commands==n)
    close_all()
    Pages.cancel_find()
    mock_json=nil
end
do
    local labels=Pages.shortcuts({
        {script_message="neon-hud-toggle",default_label="HUD",default_binding="Ctrl+i"},
        {script_message="neon-retry",default_label="Retry",default_binding="r"}
    },{
        {key="Ctrl+i",priority=0,cmd="script-message neon-hud-toggle"},
        {key="Ctrl+i",priority=20,cmd="run secret-url",owner="player"},
        {key="f",priority=12,cmd="script-message neon-hud-toggle"},
        {key="r",priority=-1,cmd="script-message neon-retry"}
    })
    check("effective key replaces shadowed key",#labels==2 and labels[1]=="HUD    F   ·   Ctrl+I overridden by player")
    check("inactive bindings excluded",labels[2]=="Retry    Unassigned")
    local actual=Pages.shortcuts({
        {script_message="neon-hud-toggle",default_label="HUD",default_binding="Ctrl+i"},
        {script_message="neon-retry",default_label="Retry",default_binding="Ctrl+Shift+r"},
        {script_message="neon-skip-accept",default_label="Skip",default_binding="Tab"},
        {script_message="neon-primary-double",default_label="Fullscreen",default_binding="MBTN_RIGHT_DBL"},
        {script_message="neon-ab-compare-hold",default_label="Compare",default_binding="\\"},
    },{
        {key="F9",priority=13,section="default",cmd="no-osd script-message neon-hud-toggle"},
        {key="F9",priority=25,owner="neon_ui",cmd="nonscalable script-binding neon_ui/neon-menu-guard-native-F9"},
        {key="Ctrl+i",priority=13,section="default",cmd="cycle mute"},
        {key="Ctrl+i",priority=24,owner="console",cmd="script-binding console/_console_1"},
        {key="Ctrl+R",priority=13,section="default",cmd="ignore"},
        {key="TAB",priority=13,section="default",cmd="script-message neon-skip-accept"},
        {key="TAB",priority=25,owner="neon_ui",cmd="script-binding neon_ui/neon-menu-guard-TAB"},
        {key="MBTN_RIGHT_DBL",priority=13,section="default",cmd="script-message neon-potplayer-rclick-dbl"},
        {key="\\",priority=13,section="default",cmd="script-binding neon_ui/neon-ab-compare-hold"},
        {key="F8",priority=13,section="default",cmd="script-binding other/neon-ab-compare-hold"},
        {key="F7",priority=13,section="default",cmd="script-message neon-hud-toggle.invalid"},
    })
    check("shortcut help excludes transient modal and console guards",actual[1]=="HUD    F9   ·   Ctrl+I overridden by input.conf")
    check("canonical shifted default detects a real override",actual[2]=="Retry    Unassigned   ·   Ctrl+Shift+R overridden by input.conf")
    check("canonical Tab remains assigned under modal",actual[3]=="Skip    Tab")
    check("PotPlayer right double gets its actual label",actual[4]=="Fullscreen    Double right-click")
    check("script-qualified comparison excludes unrelated owner",actual[5]=="Compare    \\")
    local skip_bindings={
        {key="TAB",priority=13,section="default",cmd="ignore"},
        {key="Ctrl+z",priority=13,section="default",cmd="ignore"},
        {key="F7",priority=13,section="default",cmd="script-message neon-skip-accept"},
        {key="F8",priority=13,section="default",cmd="no-osd script-message neon-skip-undo"},
        {key="F7",priority=20,owner="neon_ui",cmd="script-binding neon_ui/neon-menu-guard-native-F7"},
    }
    check("actual skip hint remaps without modal interference",Pages.shortcut_hint("neon-skip-accept",skip_bindings,"Tab")=="F7")
    check("actual undo hint honors prefixed custom binding",Pages.shortcut_hint("neon-skip-undo",skip_bindings,"Ctrl+z")=="F8")
    check("no undo hint when custom key is shadowed",not Pages.shortcut_hint("neon-skip-undo",{
        skip_bindings[2],skip_bindings[4],{key="F8",priority=30,owner="user",cmd="cycle pause"}
    },"Ctrl+z"))
    check("default skip wins over another assigned key",Pages.shortcut_hint("neon-skip-accept",{
        {key="TAB",priority=13,cmd="script-message neon-skip-accept"},skip_bindings[3]
    },"Tab")=="Tab")
    local prev_bindings=props["input-bindings"]
    props["input-bindings"]={
        {key="Ctrl+f",priority=13,section="default",cmd="ignore"},
        {key="F6",priority=13,section="default",cmd="script-message neon-sub-search-toggle"},
        {key="F6",priority=25,owner="neon_ui",cmd="script-binding neon_ui/neon-menu-guard-native-F6"},
    }
    local function search_hint()
        for _,row in ipairs(Pages.build_page("subtitles",state).items) do
            if row.label=="Search dialogue" then return row.value end
        end
    end
    check("subtitle search menu advertises effective custom shortcut",search_hint()=="F6")
    props["input-bindings"]={{key="Ctrl+f",priority=13,section="default",cmd="ignore"}}
    check("subtitle search menu never invents an unassigned key",search_hint()==nil)
    props["input-bindings"]=prev_bindings
    local skip_sample={active=true,label="Skip Opening"}
    local custom_ass,custom_rect=Widgets.render_skip_pill(skip_sample,640,360,{},"F7")
    local neutral_ass,neutral_rect=Widgets.render_skip_pill(skip_sample,640,360,{})
    check("pill shows actual key instead of hardcoded Tab",custom_ass:find("F7",1,true)~=nil and not custom_ass:find("Tab",1,true))
    check("unassigned pill remains clickable without invented hint",neutral_rect.w<custom_rect.w and neutral_ass:find("Skip Opening",1,true)
        and not neutral_ass:find("Tab",1,true))
    local long_ass,long_rect=Widgets.render_skip_pill(skip_sample,320,240,{},string.rep("Ctrl+Shift+F12",20))
    check("oversized shortcut omitted instead of truncated into false key",long_rect.x+long_rect.w<=320 and not long_ass:find("Ctrl+Shift",1,true))


    props["playlist-pos"],props["playlist-playing-pos"],props["playlist/2/id"]=2,2,72
    props["demuxer-via-network"],props["partially-seekable"],props.duration=true,true,0
    local ranges={{start=5,["end"]=20},{start=22,["end"]=32}}
    props["demuxer-cache-state"]={["seekable-ranges"]=ranges}
    local action=Pages.build_page("playback",{}).items[2]
    check("live jump available", action.label=="Go live")
    ranges[2]={start=43,["end"]=50}
    action.action()
    check("live jump follows latest range",commands[#commands][2]=="49")
    props["playlist/2/id"]=73
    action.action()
    check("live jump cannot affect next entry",commands[#commands][1]=="osd")
    check("unavailable live edge notice duration",commands[#commands][3]==1.5)
    props.duration,props["partially-seekable"]=400,false
    check("no live jump for VOD",Pages.build_page("playback",{}).items[2].label~="Go live")
    props["current-tracks/video"]={albumart=true}
    local has_video=false
    for _,row in ipairs(Pages.build_page("root",{}).items) do
        if row.submenu=="video" then has_video=true end
    end
    check("album art hides picture tools",not has_video)
    props["current-tracks/video"]=nil
    local _,hit=hub({{path="/a b.mkv",title="A",time_pos=11,duration=60}})
    Pages.recent=hit[1]
    local recent=Pages.build_page("recent",{})
    recent.items[1].action()
    check("recent resume requests exact stored snapshot",commands[#commands][2]=="neon-history-open"
        and commands[#commands][3]=="/a b.mkv" and commands[#commands][4]=="11" and commands[#commands][5]=="60")
    recent.items[2].action()
    check("recent explicit restart",commands[#commands][2]=="neon-history-restart"
        and commands[#commands][3]=="/a b.mkv")
    recent.items[4].action()
    check("remove uses identity and position",commands[#commands][3]=="/a b.mkv" and commands[#commands][4]=="11")
    check("clear defaults to cancel",Pages.build_page("clear_history",{}).items[1].label=="Cancel")
end
do
    props["demuxer-max-bytes"]=160*1048576
    props["demuxer-cache-duration"],props.speed=11,1
    props["user-data/neon/disk-mode"]="bypass"
    props["demuxer-via-network"]=true
    props["user-data/neon/disk"]=nil
    local rows={}
    for _,r in ipairs(Pages.build_page("buffer",{cache={active=true,bitrate_mbps=40}}).items) do
        if r.label then rows[r.label]=r.value end
    end
    check("J17 separates capacity from observed",rows["Estimated capacity"]=="33.6 s" and rows.Playback=="11.0 s ahead")
    check("buffer bypass visible",rows["Disk buffer"]=="Bypassed")
    props["user-data/neon/disk"]="{}"
    mock_json={ahead=1048576,limit=32,prefetch_failure="limited",failed=false}
    rows={}
    for _,r in ipairs(Pages.build_page("buffer",{}).items) do
        if r.label then rows[r.label]=r.value end
    end
    check("buffer speculative failure is not reported as active or interrupted",rows["Disk buffer"]=="Read-ahead paused · Rate limited" and rows["Ahead on disk"]=="1.0 / 32 MiB")
    mock_json.prefetch_failure,mock_json.prefetch_reduced=nil,true
    rows={}
    for _,r in ipairs(Pages.build_page("buffer",{}).items) do
        if r.label then rows[r.label]=r.value end
    end
    check("buffer healthy demand resumes reduced read-ahead",rows["Disk buffer"]=="Reduced")
    props.cache="no"
    mock_json={ahead=0,limit=32,ram_only=true,failed=false}
    rows={}
    for _,r in ipairs(Pages.build_page("buffer",{}).items) do
        if r.label then rows[r.label]=r.value end
    end
    check("explicit cache off does not claim active disk storage",rows["Disk buffer"]=="Off" and rows["Ahead on disk"]==nil)
    props.cache=nil

    mock_json.failed,mock_json.reason=true,"denied"
    rows={}
    for _,r in ipairs(Pages.build_page("buffer",{}).items) do
        if r.label then rows[r.label]=r.value end
    end
    check("buffer demanded failure displays terminal reason", rows["Disk buffer"]=="Interrupted · Access denied")
    mock_json,props["user-data/neon/disk"]=nil,nil
end
do
    close_all()
    act(function() handlers["neon-menu-open-standalone"]("root") end)
    check("R11 menu open before Esc", keys["neon-menu-esc"] ~= nil)
    act(function() keys["neon-menu-esc"]({event="down"}) end)
    check("R11 menu closed on Esc down with swallow active", keys["neon-menu-esc"] == nil and keys["neon-esc-swallow"] ~= nil)
    keys["neon-esc-swallow"]({event="repeat"})
    check("R11 repeat keeps swallow active", keys["neon-esc-swallow"] ~= nil)
    keys["neon-esc-swallow"]({event="up"})
    check("R11 up releases swallow", keys["neon-esc-swallow"] == nil)
end
do
    local mp=package.loaded.mp
    local saved_periodic=mp.add_periodic_timer
    local watch_tick
    mp.add_periodic_timer=function(_,cb) watch_tick=cb return {kill=function() watch_tick=nil end} end
    local function count_retries(from)
        local n=0
        for i=from+1,#commands do if commands[i][1]=="playlist-play-index" or commands[i][1]=="loadfile" then n=n+1 end end
        return n
    end
    for _,code in ipairs({403,410}) do
        props["playlist-count"],props["playlist/0/id"],props["playlist-pos"]=1,91,0
        props.path,props.duration,props.seekable="https://example.invalid/curl.mkv",3600,true
        props.speed,props["time-pos"],props.idle=1,120,"no"
        props["eof-reached"],props.seeking,props["end"]=false,false,"none"
        local before=#commands
        events["start-file"]({playlist_entry_id=91})
        events["file-loaded"]()
        watch_tick()
        events["end-file"]({reason="error"})
        advance(2.1)
        events["start-file"]({playlist_entry_id=91})
        events["end-file"]({reason="error"})
        events["log-message"]({prefix="curl",text="HTTP error "..code.."\n"})
        advance(6.1)
        check("X17 curl HTTP "..code.." stops retry", Pages.recovery ~= nil and count_retries(before)==1)
        events["start-file"]({playlist_entry_id=91})
        events["end-file"]({reason="stop"})
    end
    mp.add_periodic_timer=saved_periodic
end
do
    local hud = Widgets.render_hud({
        hud_visible = true,
        hwdec = "d3d11va",
        resolution = "2160p->1080p",
        effective_bpp = 0.21,
        drops = 0,
        power = "AC",
        source_hdr = true,
        picture = { luma = { status = "inactive" }, chroma = { status = "inactive" } },
    }, 1920, 1080)
    check("P13 HUD never claims HDR output", not hud:upper():find("HDR", 1, true))
    props["user-data/osc/visibility"] = nil
    close_all()
    act(function() handlers["neon-menu-open-standalone"]("root") end)
    check("R17 native menu opens without ModernZ", keys["neon-menu-esc"] ~= nil)
    check("Pause indicator hidden while menu open", props["user-data/neon/pause-indicator-hidden"] == true)
    act(function() keys["neon-menu-esc"]({ event = "down" }) end)
    keys["neon-esc-swallow"]({ event = "up" })
    check("R17 native menu closes on Esc", keys["neon-menu-esc"] == nil)
    check("Pause indicator restored at menu close", props["user-data/neon/pause-indicator-hidden"] == false)
    handlers["neon-sub-search-toggle"]()
    check("Pause indicator hidden during dialogue search", props["user-data/neon/pause-indicator-hidden"] == true)
    handlers["neon-sub-search-toggle"]()
    check("Pause indicator restored after dialogue search", props["user-data/neon/pause-indicator-hidden"] == false)
    Pages.open_input("get", {prompt="Probe", submit=function() end})
    check("Pause indicator hidden during native input", props["user-data/neon/pause-indicator-hidden"] == true)
    Pages.cancel_input()
    check("Pause indicator restored after input", props["user-data/neon/pause-indicator-hidden"] == false)
    handlers["neon-lock-controls"]()
    check("Pause indicator hidden while controls locked", props["user-data/neon/pause-indicator-hidden"] == true)
    handlers["neon-lock-controls"]()
    check("Pause indicator restored on unlock", props["user-data/neon/pause-indicator-hidden"] == false)
    props["input-bindings"]={
        {key="ESC",cmd="quit",section="default",priority=13},
        {key="F9",cmd="cycle pause",section="default",priority=13},
        {key="Ctrl+k",cmd="playlist-next",section="default",priority=13},
        {key="Ctrl+f",cmd="script-message neon-sub-search-toggle",section="default",priority=13},
        {key="Ctrl+Shift+l",cmd="script-message neon-lock-controls",section="default",priority=13},
        {key="SPACE",cmd="cycle pause",section="default",priority=13},
        {key="CLOSE_WIN",cmd="quit",section="default",priority=13},
        {key="x",cmd="add speed -0.1",section="default",priority=13},
    }
    handlers["neon-menu-open-keyboard"]()
    check("custom nontext keys guarded in menu",keys["neon-menu-guard-native-F9"] and keys["neon-menu-guard-native-Ctrl+k"])
    check("menu text and mode switches preserved",not keys["neon-menu-guard-native-x"]
        and not keys["neon-menu-guard-native-Ctrl+f"] and not keys["neon-menu-guard-native-CLOSE_WIN"]
        and not keys["neon-menu-guard-native-Ctrl+Shift+l"])
    handlers["neon-sub-search-toggle"]()
    check("menu custom guards removed before search",not keys["neon-menu-guard-native-F9"] and keys["neon-search-guard-native-F9"])
    handlers["neon-sub-search-toggle"]()
    check("search custom guards removed",not keys["neon-search-guard-native-F9"])
    local canceled_inputs=0
    Pages.open_input("get", {prompt="Native",submit=function() end,cancel=function() canceled_inputs=canceled_inputs+1 end})
    check("pending native input guards default Escape",keys["neon-input-guard-native-ESC"]~=nil)
    keys["neon-input-guard-native-ESC"]({event="down"})
    check("Escape during native console handoff cancels the picker",not Pages.input_active() and canceled_inputs==1)
    check("pending input Escape protects held key release",keys["neon-esc-swallow"]~=nil)
    if keys["neon-esc-swallow"] then keys["neon-esc-swallow"]({event="up"}) end
    Pages.cancel_input()
    local input_mp=package.loaded.mp
    local old_input_periodic,input_tick=input_mp.add_periodic_timer,nil
    input_mp.add_periodic_timer=function(interval,callback)
        if interval==.025 then
            input_tick=callback
            return {kill=function() input_tick=nil end}
        end
        return old_input_periodic(interval,callback)
    end
    Pages.open_input("get", {prompt="Native",submit=function() end})
    props["input-bindings"][#props["input-bindings"]+1]={key="Ctrl+k",owner="console",section="input_forced_console",priority=23}
    observers["user-data/mpv/console/open"]("user-data/mpv/console/open",true)
    check("partial console key readiness retains transition Escape",keys["neon-input-guard-native-ESC"]~=nil and input_tick~=nil)
    props["input-bindings"][#props["input-bindings"]+1]={key="ESC",owner="console",section="input_forced_console",priority=23}
    if input_tick then input_tick() end
    check("Escape readiness ends input handoff polling",input_tick==nil)
    input_mp.add_periodic_timer=old_input_periodic
    check("native input guards custom playback key",keys["neon-input-guard-native-F9"])
    check("native console editing and text remain available",not keys["neon-input-guard-native-Ctrl+k"]
        and not keys["neon-input-guard-native-SPACE"] and not keys["neon-input-guard-native-x"])
    check("native ready picker retains callable queued Escape",keys["neon-input-guard-native-ESC"]~=nil)
    keys["neon-input-guard-native-ESC"]({event="press"})
    check("native picker never drops queued Escape after handoff",not Pages.input_active())
    check("native input custom guards removed",not keys["neon-input-guard-native-F9"] and not keys["neon-input-guard-native-ESC"])
    props["input-bindings"]=nil
    local multi_entries = {
        { title = "葬送のフリーレン · 第01話 · 冒険の終わり", time_pos = 120, duration = 1440, progress = 0.08 },
        { title = "বাংলার চলচ্চিত্র ও দীর্ঘ শিরোনাম · পর্ব ০২", time_pos = 400, duration = 1440, progress = 0.28 },
        { title = "فيلم عربي طويل جداً للاختبار على شاشة صغيرة", time_pos = 0, duration = 5400, progress = 0 },
    }
    local hub640 = Widgets.render_idle_hub(multi_entries, 1, 640, 360, {})
    check("X53 640x360 hub renders RTL/CJK/Bengali", type(hub640) == "string" and #hub640 > 100)
    local panel640 = require("renderer").render_panel({
        title = "قائمة التشغيل · 再生 · প্লেলিস্ট",
        items = {
            { label = multi_entries[1].title, value = "02:00" },
            { label = multi_entries[2].title, value = "06:40" },
            { label = multi_entries[3].title, value = "90:00" },
        },
        selected = 2,
        w = 360,
        h = 220,
        x = 20,
        y = 20,
        scale = 0.8,
        scroll = 1,
        max_rows = 5,
    })
    check("X53 640x360 panel renders RTL/CJK/Bengali", type(panel640) == "string" and #panel640 > 100)
    local mp = package.loaded.mp
    local saved_periodic = mp.add_periodic_timer
    local watch_tick
    mp.add_periodic_timer = function(_, cb) watch_tick = cb return { kill = function() watch_tick = nil end } end
    props["playlist-count"], props["playlist/0/id"], props["playlist-pos"] = 1, 95, 0
    props.path, props.duration, props.seekable = "https://example.invalid/long.mkv", 1500, true
    props.speed, props["time-pos"], props.idle, props.pause = 1, 1440, "no", true
    props["eof-reached"], props.seeking, props["end"] = false, false, "none"
    events["start-file"]({ playlist_entry_id = 95 })
    events["file-loaded"]()
    watch_tick()
    local before96 = #commands
    events["end-file"]({ reason = "error" })
    check("X19 unknown failure keeps recovery affordance", Pages.recovery ~= nil)
    advance(3)
    local retried96 = false
    for i = before96 + 1, #commands do
        if commands[i][1] == "playlist-play-index" or commands[i][1] == "loadfile" then retried96 = true end
    end
    check("X21 96% error on 1500s stream retries instead of completing", retried96)
    check("X15 user pause preserved across reconnect", props.pause == true)
    events["start-file"]({ playlist_entry_id = 95 })
    events["end-file"]({ reason = "stop" })
    props["playlist-count"], props["playlist/0/id"], props["playlist-pos"] = 1, 96, 0
    props.path, props.duration, props.seekable = "https://example.invalid/live.m3u8", math.huge, false
    props.speed, props["time-pos"], props.idle = 1, 45, "no"
    local before_live = #commands
    events["start-file"]({ playlist_entry_id = 96 })
    events["file-loaded"]()
    events["end-file"]({ reason = "error" })
    advance(5)
    local live_retried = false
    for i = before_live + 1, #commands do
        if commands[i][1] == "seek" or commands[i][1] == "playlist-play-index" then live_retried = true end
    end
    check("X22 live stream never issues stale VOD seek or retry", Pages.recovery == nil and not live_retried)
    mp.add_periodic_timer = saved_periodic
end
do
    local subs_unavail = Pages.build_page("subtitles", { sub_mode = "primary", dual_available = false })
    check("Mode: Dual shows Unavailable instead of Waiting when ineligible", subs_unavail.items[2].value == "Unavailable")
    local subs_avail = Pages.build_page("subtitles", { sub_mode = "dual", dual_available = true })
    check("Mode: Dual clears Unavailable when eligible", subs_avail.items[2].value == nil)
    local single = Pages.build_page("subtitles", { sub_mode="dual", dual_available=false, subtitles={applied="primary",automation_enabled=true}})
    check("Dual keeps one available track rather than saying unavailable", single.items[2].value=="One track available")
    local disabled = Pages.build_page("subtitles", { sub_mode="primary", subtitles={automation_enabled=false}})
    check("Disabled automation exposes manual controls", disabled.items[1].disabled and disabled.items[2].disabled and disabled.items[3].disabled)
    check("Full dialogue toggle exists", subs_avail.items[4].label=="Full dialogue")
    local saved_tl = props["track-list"]
    local saved_cat = props["user-data/neon/catalog"]
    local saved_sid, saved_sec = props.sid, props["secondary-sid"]
    props.sid, props["secondary-sid"] = 0, 0
    props["track-list"] = {
        { id = 1, type = "sub", lang = "eng", title = "English SDH", codec = "hdmv_pgs_subtitle" },
        { id = 2, type = "sub", lang = "eng", title = "Commentary", codec = "subrip" },
    }
    props["user-data/neon/catalog"] = "{}"
    mock_json = {
        generation = 9201,
        tracks = {
            ["1"] = { lang = "en", role = "SDH", source = "Embedded" },
            ["2"] = { lang = "en", role = "Commentary", source = "Embedded" },
        },
        online = false,
    }
    local sub_page = Pages.build_page("sub_primary", { generation = 9201 })
    mock_json = nil
    props["track-list"] = saved_tl
    props["user-data/neon/catalog"] = saved_cat
    props.sid, props["secondary-sid"] = saved_sid, saved_sec
    check("sub_primary shortens PGS codec label", sub_page.items[2].value == "PGS")
    check("sub_primary shortens SRT codec label", sub_page.items[3].value == "SRT")
end
do
    close_all()
    idle=false
    props["input-doubleclick-time"]=300
    commands={}
    handlers["neon-primary-click"]()
    advance(0.24)
    check("single click waits for real double click threshold",#commands==0)
    handlers["neon-primary-double"]()
    advance(.4)
    check("valid double click only toggles fullscreen",#commands==1 and commands[1][1]=="cycle" and commands[1][2]=="fullscreen")
    commands={}
    handlers["neon-primary-click"]()
    advance(.4)
    check("single click still pauses",#commands==1 and commands[1][1]=="cycle" and commands[1][2]=="pause")
    local prior_pause=props.pause
    props.pause=true
    commands={}
    handlers["neon-primary-click"]()
    props.pause=false
    observers.pause("pause",false)
    advance(.4)
    check("intervening pause change cancels delayed click",#commands==0)
    props.pause=prior_pause
    handlers["neon-primary-click"]()
    observers.focused("focused",false)
    local n=#commands
    advance(.4)
    check("focus loss cancels deferred click",#commands==n)
    handlers["neon-menu-open-here"]()
    for _,key in ipairs({"MBTN_BACK","MBTN_FORWARD","PLAY","PAUSE","PLAYPAUSE","PLAYONLY","PAUSEONLY","STOP","FORWARD","REWIND","NEXT","PREV"}) do
        check("menu blocks transport "..key,keys["neon-menu-guard-"..key]~=nil)
    end
    keys["neon-menu-typeahead"]({event="down",key_text="q"})
    check("q dismisses menu instead of quitting",not keys["neon-menu-esc"])
    handlers["neon-sub-search-toggle"]()
    check("search guards ordinary playback navigation",keys["neon-search-guard-LEFT"]~=nil)
    for _,key in ipairs({"MBTN_BACK","MBTN_FORWARD","PLAY","PAUSE","PLAYPAUSE","PLAYONLY","PAUSEONLY","STOP","FORWARD","REWIND","NEXT","PREV"}) do
        check("search blocks transport "..key,keys["neon-search-guard-"..key]~=nil)
        check("menu removed guard "..key,keys["neon-menu-guard-"..key]==nil)
    end
    keys["neon-search-esc"]({event="down"})
    check("search escape protected until release",keys["neon-esc-swallow"]~=nil)
    keys["neon-esc-swallow"]({event="up"})
    check("search escape removes swallow",not keys["neon-esc-swallow"])
    Pages.open_file()
    local pending=picker
    check("idle open uses a path input",pending and pending.prompt=="Open file or URL")
    check("native picker blocks media transport",keys["neon-input-guard-PLAY"] and keys["neon-input-guard-MBTN_FORWARD"])
    pending.submit('"/tmp/Film With Spaces.mkv"')
    check("path is loaded as one argument",commands[#commands][1]=="loadfile" and commands[#commands][2]=="/tmp/Film With Spaces.mkv")
    check("native picker releases transport keys",not keys["neon-input-guard-PLAY"] and not keys["neon-input-guard-MBTN_FORWARD"])
    Pages.open_file()
    pending=picker
    handlers["neon-lock-controls"]()
    n=#commands
    pending.submit("/tmp/wrong.mkv")
    check("lock invalidates pending native input",#commands==n)
    handlers["neon-lock-controls"]()
    Pages.open_file()
    pending=picker
    events["start-file"]({playlist_entry_id=901})
    n=#commands
    pending.submit("/tmp/wrong.mkv")
    check("new media invalidates native input",#commands==n)
    props["input-doubleclick-time"]=nil
end

do
    check("Windows file URI path",R.clean_clipboard_path("file:///C:/Movies/A%20B.mkv",true)=="C:/Movies/A B.mkv")
    check("Windows remote file URI is not silently opened as UNC",R.clean_clipboard_path("file://server/share/a.mkv",true)=="")
    check("Windows four-slash file URI cannot disguise UNC",R.clean_clipboard_path("file:////server/share/a.mkv",true)=="")
    check("Windows encoded UNC path rejected",R.clean_clipboard_path("file://localhost/%5Cserver/share/a.mkv",true)=="")
    check("localhost file URI decodes exactly once",
        R.clean_clipboard_path("FILE://LOCALHOST/tmp/%E0%A6%AC%E0%A6%BE%E0%A6%82%E0%A6%B2%E0%A6%BE%20%23%2525.mkv",false)=="/tmp/বাংলা #%25.mkv")
    check("single slash file URI decodes exact local path",R.clean_clipboard_path("file:/tmp/a%20%23%25.mkv",false)=="/tmp/a #%.mkv")
    check("relative file URI refused",R.clean_clipboard_path("file:relative.mkv",false)=="")
    check("explicit raw file colon name remains local",R.clean_clipboard_path("./file:relative.mkv",false,true)=="./file:relative.mkv")
    check("Windows localhost drive URI normalizes absolute path",
        R.clean_clipboard_path("file://LOCALHOST/C:%5CMovies/a.mkv",true)=="C:\\Movies/a.mkv")
    for _,uri in ipairs({
        "file:///tmp/a%ZZ.mkv","file:///tmp/a%2","file:///tmp/a%.mkv",
        "file:///tmp/a%FF.mkv","file:///tmp/a%00.mkv","file:///tmp/a%0A.mkv",
        "file:///tmp/a%C2%85.mkv","file:///tmp/a%E0%80%80.mkv",
        "file:///tmp/a%ED%A0%80.mkv","file:///tmp/a%F4%90%80%80.mkv",
        "file:///tmp/a#fragment","file:///tmp/a?query",
    }) do
        local path,reason=R.clean_clipboard_path(uri,false)
        check("malformed file URI refused: "..uri,path=="" and reason=="invalid_file")
    end
    check("Windows root-relative URI refused",R.clean_clipboard_path("file:///relative/drive.mkv",true)=="")
    check("Windows drive-relative URI refused",R.clean_clipboard_path("file:///C:drive.mkv",true)=="")
    do
        local util=require "mp.utils"
        local original=util.file_info
        local probes={}
        util.file_info=function(path)
            probes[#probes+1]=path
            if path=="trailing.mkv " or path=="/tmp/ film.mkv " then return {is_file=true} end
            return nil
        end
        check("typed exact trailing-space file wins over sibling",R.clean_clipboard_path("trailing.mkv ",false,true)=="trailing.mkv ")
        check("clipboard exact local path preserved",R.clean_clipboard_path("/tmp/ film.mkv ",false)=="/tmp/ film.mkv ")
        check("nonexistent raw whitespace still trims",R.clean_clipboard_path(" ordinary.mkv ",false,true)=="ordinary.mkv")
        local before=#probes
        check("quoted literal file unchanged",R.clean_clipboard_path('"trailing.mkv "',false,true)=="trailing.mkv ")
        check("remote URL never probed for whitespace",R.clean_clipboard_path(" https://example.invalid/film ",false)=="https://example.invalid/film")
        check("UNC not probed for whitespace",R.clean_clipboard_path("  \\\\server\\share\\a.mkv ",true)=="")
        check("explicit UNC not probed and retained",R.clean_clipboard_path("  \\\\server\\share\\a.mkv ",true,true)=="\\\\server\\share\\a.mkv")
        check("quoted and remote inputs did not touch file metadata",#probes==before)
        util.file_info=original
    end
    check("Windows encoded local drive remains valid",R.clean_clipboard_path("file:///C%3A/Movies/A%20B.mkv",true)=="C:/Movies/A B.mkv")
    check("explicit entered UNC remains available",R.clean_clipboard_path([[\\server\share\a.mkv]],true,true)==[[\\server\share\a.mkv]])
    check("unreviewed clipboard UNC cannot initiate SMB",R.clean_clipboard_path([[\\server\share\a.mkv]],true,false)=="")
    check("ordinary clipboard HTTP stream remains available",R.clean_clipboard_path("https://example.invalid/film.mkv",true,false)=="https://example.invalid/film.mkv")
    check("POSIX rejects nonlocal URI",R.clean_clipboard_path("file://server/share/a.mkv",false)=="")
    check("reject multiple clipboard paths",R.clean_clipboard_path("/tmp/a\n/tmp/b")=="")
    check("reject encoded NUL",R.clean_clipboard_path("file:///tmp/a%00b")=="")
    idle=true; props["idle-active"]=true
    local root=Pages.build_page("root",state)
    check("idle offers actual open action",root.items[1].label=="Open file" and root.items[1].action~=nil)
    for _,row in ipairs(root.items) do
        check("idle omits irrelevant playback controls",row.submenu~="subtitles" and row.submenu~="video")
    end
    idle=false; props["idle-active"]=false
    local items=Pages.build_page("acoustics",{acoustics="night",acoustics_configured="night",acoustics_status="configured"}).items
    check("configured audio filter is selected but not initialized",items[2].pill=="SET" and items[2].value=="Configured")
    items=Pages.build_page("acoustics",{acoustics="night",acoustics_applied="headphones",acoustics_configured="headphones",acoustics_status="failed"}).items
    check("failed new profile preserves previously initialized profile evidence",items[2].value=="Not applied" and items[3].value=="Filter initialized")
    items=Pages.build_page("acoustics",{acoustics="night",acoustics_applied="reference",acoustics_configured="reference",acoustics_status="suspended",audio_path="passthrough_requested"}).items
    check("passthrough request does not show filter as initialized",items[2].value=="Passthrough requested" and items[1].value=="No Neon filter")
    local summary
    for _,row in ipairs(Pages.build_page("audio",{acoustics="night",acoustics_applied="reference",
        acoustics_status="suspended",audio_path="passthrough"}).items) do
        if row.submenu=="acoustics" then summary=row.value end
    end
    check("parent audio summary identifies suspended profile",summary=="Night Cinema · Passthrough")
    items=Pages.build_page("acoustics",{acoustics="night",acoustics_applied="headphones"}).items
    check("legacy option readback is not initialization evidence",items[3].value=="Configured" and items[2].value=="Not applied")
    props.af=nil
end
do
    R.notice("bounded",1.4)
    check("valid seconds preserved",commands[#commands][3]==1.4)
    for _,invalid in ipairs({0,1400,math.huge,0/0,-1,"1.5"}) do
        R.notice("bounded",invalid)
        check("invalid notice duration falls back",commands[#commands][3]==1.5)
    end
end
do
    close_all()
    stub()
    set_osd(320,240)
    p=open_stub(50,50)
    act(function() keys["neon-menu-right"]() end)
    check("compact submenu displays only the live page", #panels()==1 and top().id=="child")
    local child=top()
    local back_x,back_y=child.x+child.pad+10,child.y+child.pad+10
    mouse_x,mouse_y=back_x,back_y
    act(function() keys["neon-menu-click"]({event="down"}) end)
    check("compact breadcrumb back returns to parent", top().id=="root" and top().selected==3)
    close_all()
    p=open_stub(50,50)
    mouse_x,mouse_y=row_xy(p,3)
    act(function() keys["neon-menu-move"]({event="press"}) end)
    act(function() advance(.2) end)
    check("compact hover displays the active child instead of silently refusing", #panels()==1 and top().id=="child")
    local leaves=ran.leaf or 0
    act(function() keys["neon-menu-click"]({event="down"}) end)
    act(function() keys["neon-menu-click"]({event="up"}) end)
    act(function() keys["neon-menu-click"]({event="down"}) end)
    check("same-point click after compact hover cannot activate a new page", (ran.leaf or 0)==leaves and keys["neon-menu-esc"]~=nil)
    mouse_x,mouse_y=row_xy(top(),1)
    act(function() keys["neon-menu-move"]({event="press"}) end)
    if top().id=="child" and keys["neon-menu-click"] then
        advance(1)
        act(function() keys["neon-menu-click"]({event="down"}) end)
    end
    check("deliberate click on compact child still activates", (ran.leaf or 0)==leaves+1)
    close_all()
    p=open_stub(50,50)
    mouse_x,mouse_y=row_xy(p,3)
    act(function() keys["neon-menu-click"]({event="down"}) end)
    check("compact explicit click also opens child", top().id=="child")
    act(function() keys["neon-menu-left"]({event="press"}) end)
    check("compact explicit back keeps original parent selection",top().id=="root" and top().selected==3)
    close_all()
    set_osd(1920,1080)
    p=open_stub(1800,900)
    act(function() keys["neon-menu-right"]() end)
    check("wide submenu keeps two visible nonoverlapping panels", #panels()==2 and
        (panels()[1].x+panels()[1].w<=panels()[2].x or panels()[2].x+panels()[2].w<=panels()[1].x))
    set_osd(320,240)
    act(function() observers["osd-dimensions"]("osd-dimensions",nil) end)
    check("resizing cascade retains active page", #panels()==1 and top().id=="child" and on_screen(top()), #panels().." "..top().id.." "..top().x..","..top().y.." "..top().w.."x"..top().h)
    set_osd(1920,1080)
    act(function() observers["osd-dimensions"]("osd-dimensions",nil) end)
    check("expanding restores nonoverlapping cascade", #panels()==2 and top().id=="child" and on_screen(top()))
    close_all()
    -- Both directional cascades must keep the pointer-facing parent visible.
    -- If a third panel has no free side, retire only the older pane it covers.
    for _,side in ipairs({"right","left"}) do
        local right=side=="right"
        set_osd(560,720)
        p=open_stub(right and 555 or 5,690)
        mouse_x,mouse_y=row_xy(p,3)
        act(function() keys["neon-menu-move"]({event="press"}) end)
        act(function() advance(.14) end)
        local first_child=top()
        check("corner hover opens inward "..side,#panels()==2 and first_child.id=="child"
            and (right and first_child.x<p.x or not right and first_child.x>p.x) and on_screen(first_child))
        mouse_x,mouse_y=row_xy(first_child,2)
        act(function() keys["neon-menu-move"]({event="press"}) end)
        act(function() advance(.14) end)
        local grand=top()
        check("third hover flips to available side "..side,#panels()==2 and panels()[1].id=="child"
            and grand.id=="grand" and (right and grand.x>first_child.x or not right and grand.x<first_child.x)
            and on_screen(grand) and (grand.x>=first_child.x+first_child.w or grand.x+grand.w<=first_child.x))
        act(function() keys["neon-menu-left"]({event="press"}) end)
        check("back restores retired prefix "..side,#panels()==2 and panels()[1].id=="root" and top().id=="child")
        act(function() keys["neon-menu-esc"]({event="press"}) end)
        check("escape restores exact parent row "..side,#panels()==1 and top().id=="root" and top().selected==3)
        close_all()
    end

    for _,side in ipairs({"right","left"}) do
        local right=side=="right"
        set_osd(1280,720)
        p=open_stub(right and 100 or 1270,200)
        local rx,ry=row_xy(p,3)
        mouse_x,mouse_y=right and p.x+40 or p.x+p.w-40,ry
        local anchor={x=mouse_x,y=mouse_y}
        act(function() keys["neon-menu-move"]({event="press"}) end)
        act(function() advance(.14) end)
        local c=top()
        mouse_x=right and p.x+p.w-18 or p.x+18
        local _,beta_y=row_xy(p,4)
        mouse_y=beta_y
        check("pointer corridor is directional "..side,R.points_toward_child(mouse_x,mouse_y,anchor,p,c))
        act(function() keys["neon-menu-move"]({event="press"}) end)
        act(function() advance(.13) end)
        check("diagonal transit does not prematurely close child "..side,top().id=="child")
        mouse_x=right and p.x+p.w+1 or p.x-1
        act(function() keys["neon-menu-move"]({event="press"}) end)
        mouse_x,mouse_y=row_xy(c,1)
        act(function() keys["neon-menu-move"]({event="press"}) end)
        act(function() advance(.4) end)
        check("entering child cancels pending sibling switch "..side,top().id=="child")
        close_all()
    end
    close_all()
    set_osd(1920,1080)
    Pages.build_page=orig_build
    set_tracks(1,1,false)
    props.sid=101
    props["secondary-sid"]=nil
    handlers["neon-sub-search-toggle"]()
    mouse_x,mouse_y=960,220
    keys["neon-search-click"]()
    check("clicking search input does not dismiss search", keys["neon-search-esc"]~=nil)
    close_all()
    handlers["neon-sub-search-toggle"]()
    mock_json={query="",status="ready",results=true}
    check("malformed search response ignored",pcall(observers["user-data/neon/search_results"],"x","{}"))
    mock_json=nil
    advance(66)
    check("unanswered search resolves to unavailable",overlays[2].data:find("did not respond",1,true)~=nil)
    close_all()
    props["user-data/neon/segments"]="{}"
    props.seekable,props.duration=true,100
    mock_json={generation=91,revision=3,total=2,chapters="available",items={
        {label="Skip Opening",start_secs=1,end_secs=30,source="chapter",skip_allowed=true},
        {label="Skip Ending",start_secs=80,end_secs=100,source="skipdb",confidence=.9,skip_allowed=false},
    }}
    local segment_state={generation=91,aniskip_status="AniSkip unavailable",skipdb_status="SkipDB markers updated"}
    local chapters=Pages.build_page("chapters",segment_state).items
    check("chapter navigation exposes typed segments",chapters[1].submenu=="segments" and chapters[1].value=="2")
    local prior_chapters=props["chapter-list"]
    props["chapter-list"]={}
    for i=1,13 do props["chapter-list"][i]={title="Chapter "..i,time=i*5} end
    local chapter_rows=Pages.build_page("chapters",segment_state).items
    check("segments coexist with deferred chapter filter",chapter_rows[1].submenu=="segments" and chapter_rows[2].label=="Find chapter")
    chapter_rows[2].action()
    check("deferred chapter filter preserves all chapter rows",#picker.items==13
        and picker.items[1]=="1   Chapter 1" and picker.items[13]=="13   Chapter 13")
    picker.submit(13)
    check("deferred last chapter still selects actual index",props.chapter==12)
    props["chapter-list"],props.chapter=prior_chapters,-1
    local page=Pages.build_page("segments",segment_state).items
    local detail=Pages.build_page(page[2].submenu,segment_state).items
    check("SkipDB source and confidence visible",detail[1].value=="SkipDB" and detail[4].value=="Exact" and detail[5].value=="90%")
    check("terminal end never offered as skip",detail[#detail].disabled)
    detail[#detail-1].action()
    check("segment navigation sends exact catalog revision",commands[#commands][2]=="neon-segment-jump" and commands[#commands][3]=="91"
        and commands[#commands][4]=="3" and commands[#commands][5]=="1" and commands[#commands][6]=="start")
    mock_json.revision=4
    check("stale segment detail cannot seek",Pages.build_page(page[2].submenu,segment_state).items[1].disabled)
    local status_found=false
    for _,row in ipairs(page) do if row.label=="AniSkip unavailable" and row.disabled then status_found=true end end
    check("online lookup failure visible in segments",status_found)
    props["user-data/neon/segments"],mock_json,props.seekable,props.duration=nil,nil,nil,nil
    props.speed=1.5
    act(function() handlers["neon-menu-open-standalone"]("speed") end)
    check("speed opens on current choice",top().items[top().selected].label=="1.50x")
    act(function() keys["neon-menu-esc"]() end)
    local toggle={x=12,y=12,w=280,h=85,items={{label="Mute",toggle=false}},selected=1,max_rows=1,scroll=1,scale=.75}
    local off=R.render_panel(toggle,"#FF8232")
    toggle.items[1].toggle=true
    local on=R.render_panel(toggle,"#FF8232")
    check("switch labels communicate both states",off:find("Off",1,true) and on:find("On",1,true))
    props.speed=1
    local _,valid_history=Widgets.render_idle_hub({false,{title="Missing path"},{title="Good",path="/tmp/a"}},1,640,360,state)
    check("only valid recent records can be activated",#valid_history==3 and valid_history[1].entry.path=="/tmp/a")
    local saved_deband=props.deband
    for _,actual in ipairs({false,true}) do
        props.deband=actual
        local row=Pages.build_page("video",{effective_bpp=.01}).items[2]
        check("Deband reflects actual filter state, not source bitrate",row.label=="Deband" and row.toggle==actual and row.value==nil)
    end
    props.deband=saved_deband
    local signal=Pages.build_page("video_signal",{picture={workload={limit="lite",source="unmatched"}}}).items
    check("workload provenance distinguishes conservative Lite from measurement",signal[2].value=="Lite" and signal[3].value=="Signal not measured")
    signal=Pages.build_page("video_signal",{picture={workload={limit="balanced",source="calibrated"}}}).items
    check("stored measurement labelled",signal[2].value=="Balanced" and signal[3].value=="Stored measurement")
    signal=Pages.build_page("video_signal",{picture={workload={limit="high",source="measured_subset"}}}).items
    check("measurement subset labelled",signal[3].value=="Measured filters only")
    signal=Pages.build_page("video_signal",{picture={workload={source="no_shader_work"}}}).items
    check("no shader work is not labelled as a measurement",signal[3].value=="No optional shader work")
    signal=Pages.build_page("video_signal",{picture={workload={source="custom_filters"}}}).items
    check("explicit custom shaders are not labelled as measured or no work",signal[3].value=="Custom settings")
    local assets={picture={shader_issues={{asset="CfL_Prediction.glsl",status="missing"},{asset="FSRCNNX_x2_8-0-4-1.glsl",status="modified"}}}}
    for _,page_id in ipairs({"video_signal","session"}) do
        local rows=Pages.build_page(page_id,assets).items
        local missing,modified=false,false
        for _,row in ipairs(rows) do
            if row.label=="Missing shader" and row.value=="CfL_Prediction.glsl" then missing=true end
            if row.label=="Modified shader" and row.value=="FSRCNNX_x2_8-0-4-1.glsl" then modified=true end
        end
        check("Managed shader asset diagnostics distinguish missing and changed bytes",missing and modified)
    end
    local session=Pages.build_page("session",{preferences_error="Preferences not saved; retrying"}).items
    check("persistence error visible in Session",session[#session].label=="Preferences not saved; retrying")
    local loading=Widgets.render_search_overlay("test",{status="loading",results={}},1,960,540,state)
    check("search displays understandable loading state",loading:find("Searching dialogue",1,true)~=nil)
end
do
    close_all()
    idle=false
    props.speed=1.35
    handlers["neon-menu-open-standalone"]("speed")
    check("custom speed does not arm a different speed",top().selected==0)
    check("custom speed is displayed",top().title:find("1.35x",1,true)~=nil)
    keys["neon-menu-enter"]()
    check("unfocused Enter keeps custom speed",props.speed==1.35)
    close_all()
    for _,id in ipairs({"tools","sleep_timer"}) do
        handlers["neon-menu-open-standalone"](id)
        check(id.." starts unarmed",top().selected==0)
        local count=#commands
        keys["neon-menu-enter"]()
        check(id.." initial Enter is inert",#commands==count)
        close_all()
    end
    props.speed=1
end

do
    close_all()
    idle=false
    local function visible() return overlays[2].data:find("Skip Intro",1,true)~=nil end
    mock_json=nil
    observers["user-data/neon/state"]("state",nil)
    local skip_telemetry={generation=9000,revision=1}
    mock_json=skip_telemetry
    observers["user-data/neon/state"]("state","{}")
    local first={generation=9000,revision=1,active=true,label="Skip Intro",end_time=100,token="opening:0:100"}
    mock_json=first
    observers["user-data/neon/skip"]("skip","{}")
    check("skip visible at activation",visible())
    local _,rect=Widgets.render_skip_pill(first,osd_w,osd_h,skip_telemetry)
    mouse_x,mouse_y=rect.x+rect.w/2,rect.y+rect.h/2
    advance(.5)
    handlers["neon-primary-click"]()
    local clicked=commands[#commands]
    check("pointer skip binds rendered generation revision and token",clicked[1]=="script-message"
        and clicked[2]=="neon-skip-accept" and clicked[3]=="9000" and clicked[4]=="1" and clicked[5]==first.token)
    advance(1.5)
    handlers["neon-menu-open-standalone"]("root")
    check("menu covers skip pill",not visible())
    advance(8)
    keys["neon-menu-esc"]()
    check("skip returns after long menu cover",visible())
    advance(1)
    handlers["neon-sub-search-toggle"]()
    advance(8)
    keys["neon-search-esc"]()
    check("skip returns after search cover",visible())
    advance(3.1)
    check("skip expires after six visible seconds",not visible())
    handlers["neon-menu-open-standalone"]("root")
    keys["neon-menu-esc"]()
    check("spent skip budget does not reappear",not visible())
    mock_json={generation=9000,revision=1,active=false,label="",end_time=0}
    observers["user-data/neon/skip"]("skip","{}")
    handlers["neon-menu-open-standalone"]("root")
    mock_json={generation=9000,revision=2,active=true,label="Skip Intro",end_time=200,token="next:0:200"}
    observers["user-data/neon/skip"]("skip","{}")
    advance(8)
    keys["neon-menu-esc"]()
    check("segment starting under menu gets its display budget",visible())
    mock_json={generation=8999,revision=1,active=true,label="Stale Opening",end_time=80,token="stale:0:80"}
    observers["user-data/neon/skip"]("skip","{}")
    check("older media skip event cannot displace current pill",visible())
    mock_json={generation=9001,revision=1,active=true,label="Skip Intro",end_time=75,token="future:0:75"}
    observers["user-data/neon/skip"]("skip","{}")
    check("future media skip waits for matching telemetry",not visible())
    mock_json={generation=9001,revision=1}
    observers["user-data/neon/state"]("state","{}")
    check("matching telemetry reveals its pending pill",visible())
    mock_json={generation=9001,revision=1,active=false,label="",end_time=0}
    observers["user-data/neon/skip"]("skip","{}")
    check("segment end hides pill immediately",not visible())
    mock_json=nil
    observers["user-data/neon/state"]("state",nil)
end

do
    close_all()
    idle=false
    local old_path,old_pos,old_bindings=props.path,props["time-pos"],props["input-bindings"]
    props.path="/tmp/skip-notice.mkv"
    props["time-pos"]=100
    props["user-data/neon/state"]="{}"
    mock_json={generation=9300,revision=1}
    events["file-loaded"]()
    props["input-bindings"]={
        {key="Ctrl+z",priority=13,cmd="ignore"},
        {key="F8",priority=13,cmd="script-message neon-skip-undo"},
    }
    handlers["neon-skip-confirmed"]("9300","100")
    check("verified current skip displays actual undo key",commands[#commands][1]=="osd"
        and commands[#commands][2]=="Skipped · F8 to undo" and commands[#commands][3]==1.7)
    local count=#commands
    handlers["neon-skip-confirmed"]("9299","100")
    handlers["neon-skip-confirmed"]("9300","80")
    check("stale generation or landing cannot display skip notice",#commands==count)
    props["input-bindings"]={{key="Ctrl+z",priority=13,cmd="ignore"}}
    handlers["neon-skip-confirmed"]("9300","100")
    check("no assigned undo key displays neutral confirmation",commands[#commands][2]=="Skipped")
    events["start-file"]({})
    count=#commands
    handlers["neon-skip-confirmed"]("9300","100")
    check("pending file transition deactivates skip notice UI",#commands==count and not props["user-data/neon/skip-notice-ui-ready"])
    props.path,props["time-pos"],props["input-bindings"]=old_path,old_pos,old_bindings
    props["user-data/neon/state"]=nil
    mock_json=nil
end

do
    close_all()
    local old_list,old_pos,old_playing,old_count=props.playlist,props["playlist-pos"],props["playlist-playing-pos"],props["playlist-count"]
    local old_speed=props.speed
    props.playlist={}
    props["playlist-pos"],props["playlist-playing-pos"],props["playlist-count"]=4999,4999,10000
    for i=1,10000 do
        props.playlist[i]={id=i,filename="/media/"..string.rep("Episode ",12)..i..".mkv"}
    end
    local builds,reads=0,0
    local old_build,old_get=Pages.build_page,package.loaded.mp.get_property_native
    Pages.build_page=function(id,s)
        if id=="playlist" then builds=builds+1 end
        return old_build(id,s)
    end
    package.loaded.mp.get_property_native=function(k)
        if k=="playlist" then reads=reads+1 end
        return old_get(k)
    end
    mock_json={generation=9200,revision=1}
    observers["user-data/neon/state"]("state","{}")
    local started=os.clock()
    handlers["neon-menu-open-standalone"]("playlist")
    local initial=os.clock()-started
    check("large playlist opens at current media",top().items[top().selected].key=="playlist:5000")
    started=os.clock()
    for i=1,5 do
        props.volume=i+50
        observers.volume("volume",props.volume)
        mock_json={generation=9200,hud_visible=false,revision=i+1}
        observers["user-data/neon/state"]("state","{}")
    end
    local unrelated=os.clock()-started
    print(string.format("playlist 10k: open %.1fms, ten unrelated updates %.1fms, playlist builds %d reads %d",
        initial*1000,unrelated*1000,builds,reads))
    check("irrelevant updates do not rebuild or read 10k playlist",builds==1 and reads==1,builds.."/"..reads)
    check("playlist focus survives unrelated updates",top().items[top().selected].key=="playlist:5000")
    table.insert(props.playlist,1,{id=10001,filename="/media/New.mkv"})
    props["playlist-count"],props["playlist-pos"]=10001,5000
    observers.playlist("playlist",props.playlist)
    check("actual playlist mutation rebuilds",builds==2,builds)
    check("playlist mutation preserves stable selected identity",top().items[top().selected].key=="playlist:5000")
    props["loop-playlist"]="inf"
    observers["loop-playlist"]("loop-playlist","inf")
    local loop
    for _,row in ipairs(top().items) do if row.label=="Loop playlist" then loop=row end end
    check("actual loop change refreshes controls",loop and loop.toggle)
    local before=top()
    local selected=before.items[before.selected].key
    mouse_x,mouse_y=row_xy(before,before.selected)
    act(function() keys["neon-menu-move"]({event="press"}) end)
    local at=top().selected
    local raw_at
    for i,entry in ipairs(props.playlist) do
        if "playlist:"..entry.id==selected then raw_at=i;break end
    end
    table.insert(props.playlist,raw_at,{id=10002,filename="/media/Inserted.mkv"})
    props["playlist-count"],props["playlist-pos"]=10002,props["playlist-pos"]+1
    act(function() observers.playlist("playlist",props.playlist) end)
    check("playlist rebuild moves selected identity without pointer movement",top().selected==at+1
        and top().items[top().selected].key==selected,
        tostring(at).."->"..tostring(top().selected).." key="..tostring(top().items[top().selected] and top().items[top().selected].key).." expected="..selected)
    local first=#commands
    act(function() keys["neon-menu-click"]({event="down"}) end)
    local dispatched=false
    for i=first+1,#commands do if commands[i][1]=="playlist-play-index" then dispatched=true end end
    check("stationary pointer on replaced row never plays a different item",not dispatched and keys["neon-menu-esc"]~=nil)
    if keys["neon-menu-click"] then
        mouse_x,mouse_y=row_xy(top(),top().selected)
        act(function() keys["neon-menu-move"]({event="press"}) end)
        act(function() keys["neon-menu-click"]({event="down"}) end)
        check("deliberate pointer reposition selects intended surviving item",commands[#commands][1]=="playlist-play-index")
    end
    close_all()
    Pages.build_page,package.loaded.mp.get_property_native=old_build,old_get
    props.playlist,props["playlist-pos"],props["playlist-playing-pos"],props["playlist-count"]=old_list,old_pos,old_playing,old_count
    props["loop-playlist"],props.speed,props.volume=nil,old_speed,85
    mock_json=nil
end

do
    close_all()
    local saved={}
    for key,value in pairs(props) do saved[key]=value end
    local old_build=Pages.build_page
    local counts={}
    Pages.build_page=function(id,st)
        counts[id]=(counts[id] or 0)+1
        return old_build(id,st)
    end
    idle=false
    props["chapter-list"]={}
    for i=1,1000 do props["chapter-list"][i]={title="Chapter "..i,time=i*5} end
    props.chapter=499
    props["playlist-playing-pos"],props["playlist/0/id"]=0,17
    mock_json={generation=9400,revision=1,hud_visible=false}
    observers["user-data/neon/state"]("state","{}")
    act(function() handlers["neon-menu-open-standalone"]("root") end)
    act(function() keys["neon-menu-down"](); keys["neon-menu-right"]() end)
    check("large chapters cascade opened",top().id=="chapters" and top().items[top().selected].label=="Chapter 500")
    counts={}
    local menu_updates=overlays[1].updates
    local started=os.clock()
    for i=1,10 do
        props.volume=50+i
        observers.volume("volume",props.volume)
        props["sub-delay"]=i*.01
        observers["sub-delay"]("sub-delay",props["sub-delay"])
    end
    print(string.format("chapter cascade: 20 irrelevant updates %.1fms, root=%d chapters=%d submissions=%d",
        (os.clock()-started)*1000,counts.root or 0,counts.chapters or 0,overlays[1].updates-menu_updates))
    check("unrelated volume/timing changes do not rebuild root or chapters",not counts.root and not counts.chapters)
    check("unrelated chapter changes do not submit unchanged ASS",overlays[1].updates==menu_updates)
    props.chapter=500
    act(function() observers.chapter("chapter",500) end)
    check("chapter change still refreshes current marker",counts.root==1 and counts.chapters==1
        and top().items[502].pill=="NOW")
    close_all()
    local widget_updates=overlays[2].updates
    for i=2,11 do
        mock_json={generation=9400,revision=i,hud_visible=false}
        observers["user-data/neon/state"]("state","{}")
    end
    check("HUD-off identical widget output does not submit",overlays[2].updates-widget_updates<=1)
    Pages.build_page=old_build
    mock_json=nil
    for key in pairs(props) do props[key]=nil end
    for key,value in pairs(saved) do props[key]=value end
end

do
    local old_chars=R.utf8_chars
    local calls=0
    R.utf8_chars=function(value) calls=calls+1; return old_chars(value) end
    local _,rect=Widgets.render_skip_pill({active=true,label=string.rep("長",500)},320,240,{})
    R.utf8_chars=old_chars
    check("long skip pill bounded UTF8 passes",calls<=5,calls)
    check("long skip pill remains on screen",rect and rect.x+rect.w<=320)
end

do
    close_all()
    local mp=package.loaded.mp
    local prior_periodic,prior_disk,prior_mode,prior_network=mp.add_periodic_timer,props["user-data/neon/disk"],
        props["user-data/neon/disk-mode"],props["demuxer-via-network"]
    local tick
    mp.add_periodic_timer=function(_,callback) tick=callback;return {kill=function() tick=nil end} end
    props["user-data/neon/disk"],props["user-data/neon/disk-mode"],props["demuxer-via-network"]=nil,nil,true
    act(function() handlers["neon-menu-open-standalone"]("buffer") end)
    local initial_renders=#rendered
    local initial_updates=overlays[1].updates
    for i=1,10 do now=now+1.1;tick() end
    check("unchanged periodic signal refresh does not rerender or submit",
        #rendered==initial_renders and overlays[1].updates==initial_updates)
    props["user-data/neon/disk-mode"]="fallback"
    now=now+1.1;act(tick)
    local found=false
    for _,row in ipairs(top().items) do if row.label=="Disk buffer" and row.value=="RAM only" then found=true end end
    check("periodic signal refresh preserves new row label and value",found)
    close_all()
    mp.add_periodic_timer=prior_periodic
    props["user-data/neon/disk"],props["user-data/neon/disk-mode"],props["demuxer-via-network"]=prior_disk,prior_mode,prior_network
end

do
    local old_tracks,old_sid,old_aid=props["track-list"],props.sid,props.aid
    local selection_state={generation=9300,track_continuity={scope="series"}}
    props["track-list"]={}
    props.sid=1
    for i=1,13 do
        props["track-list"][i]={id=i,type="sub",lang="jpn",title="Track "..i,codec="subrip",
            external=true,["external-filename"]="/tmp/sub"..i..".srt",["ff-index"]=0}
    end
    local page=Pages.build_page("sub_primary",selection_state)
    check("large subtitle inventory has filter",page.items[1].label=="Filter tracks")
    page.items[1].action()
    check("filter picker displays captured subtitle",picker.items[3]:find("Track 2",1,true)~=nil)
    props["track-list"][2]={id=2,type="sub",lang="rus",title="Replacement",codec="subrip",
        external=true,["external-filename"]="/tmp/other.srt",["ff-index"]=0}
    picker.submit(3)
    check("stale filter rejects reused numeric id",commands[#commands][1]=="osd" and commands[#commands][2]=="Subtitle track changed")
    page=Pages.build_page("sub_primary",selection_state)
    page.items[1].action()
    picker.submit(3)
    check("current filter still selects exact track",commands[#commands][2]=="neon-select-sub" and commands[#commands][4]=="2"
        and commands[#commands][6]:find("/tmp/other.srt",1,true)~=nil)
    props["track-list"]={{id=7,type="audio",lang="eng",title="Original",codec="aac"}}
    props.aid=7
    page=Pages.build_page("audio",selection_state)
    local original=page.items[1]
    props["track-list"][1]={id=7,type="audio",lang="rus",title="Replacement",codec="aac"}
    original.action()
    check("stale audio action rejects reused id",commands[#commands][1]=="osd")
    props["track-list"],props.sid,props.aid=old_tracks,old_sid,old_aid
end

do
    local old_command,old_set=package.loaded.mp.commandv,package.loaded.mp.set_property
    local old_clipboard,old_loop,old_path=props["clipboard/text"],props["loop-playlist"],props.path
    props["clipboard/text"],props["loop-playlist"],props.path="/tmp/film.mkv","no","/tmp/source.mkv"
    package.loaded.mp.commandv=function(cmd,...)
        if cmd=="loadfile" then return false end
        return old_command(cmd,...)
    end
    Pages.open_clipboard()
    check("rejected clipboard load surfaces failure",commands[#commands][1]=="osd" and commands[#commands][2]=="Could not open file")
    package.loaded.mp.commandv=old_command
    local old_platform=package.config
    package.config="\\"
    for _,value in ipairs({"file://remote.example/share/a.mkv",[[\\remote.example\share\a.mkv]],"smb://remote.example/share/a.mkv"}) do
        props["clipboard/text"]=value
        local before=#commands
        Pages.open_clipboard()
        check("network clipboard refuses before loadfile",#commands==before+1 and commands[#commands][1]=="osd"
            and commands[#commands][2]=="Enter a network path explicitly")
    end
    Pages.open_file()
    picker.submit([[\\remote.example\share\a.mkv]])
    check("explicit typed UNC is a single literal load argument",commands[#commands][1]=="loadfile"
        and commands[#commands][2]==[[\\remote.example\share\a.mkv]])
    package.config=old_platform
    local rejected={
        "-", "edl://%23%23%23", "lavf://https://example.invalid/film",
        "av://dshow:video=Camera", "fd://0", "memory://abc", "ytdl://example.invalid",
        "smb://remote.example/share/a.mkv", "HTTPS://user:secret@example.invalid/a",
        "https://user@example.invalid", "https://user%40example.invalid/a",
        "https://example.invalid\\@other.invalid/a", "https:///a", "https://",
        "http:example.invalid", "http://host bad/a", "https://example.invalid:bad/a",
        "http://[::1]80/a", "https://example.invalid:65536/a", "https://example.invalid:/a",
        "123://example.invalid/a", "_unknown://example.invalid/a",
    }
    for _,value in ipairs(rejected) do
        props["clipboard/text"]=value
        local before=#commands
        Pages.open_clipboard()
        check("unsafe clipboard refuses before loadfile: "..value,#commands==before+1
            and commands[#commands][1]=="osd"
            and (commands[#commands][2]=="Enter the path or URL explicitly"
                 or commands[#commands][2]=="Enter a network path explicitly"))
        Pages.open_file()
        picker.submit(value)
        check("explicit input retains exact load argument: "..value,commands[#commands][1]=="loadfile"
            and commands[#commands][2]==value)
    end
    for _,value in ipairs({"file:///tmp/a%ZZ.mkv","file:///tmp/a#fragment","file:///tmp/a%FF.mkv","file:relative.mkv"}) do
        props["clipboard/text"]=value
        local before=#commands
        Pages.open_clipboard()
        check("invalid file URI clipboard rejects before loadfile",#commands==before+1 and commands[#commands][1]=="osd" and commands[#commands][2]=="Could not open file")
        Pages.open_file()
        picker.submit(value)
        check("invalid explicit file URI reports failure",commands[#commands][1]=="osd" and commands[#commands][2]=="Could not open file")
    end
    for value,expected in pairs({
        ["https://example.invalid/a b.mkv"]="https://example.invalid/a b.mkv",
        ["https://example.invalid:8443?token=a@b"]="https://example.invalid:8443?token=a@b",
        ["http://[::1]:8080/a"]="http://[::1]:8080/a",
        ["file:///tmp/a%20b.mkv"]="/tmp/a b.mkv",
        ["/tmp/title:part.mkv"]="/tmp/title:part.mkv",
        ["./title:part.mkv"]="./title:part.mkv",
    }) do
        props["clipboard/text"]=value
        Pages.open_clipboard()
        check("ordinary clipboard retains exact load argument: "..value,commands[#commands][1]=="loadfile"
            and commands[#commands][2]==expected)
    end
    package.config="\\"
    props["clipboard/text"]=[[C:\Movies\a.mkv]]
    Pages.open_clipboard()
    check("Windows drive path remains available",commands[#commands][1]=="loadfile"
        and commands[#commands][2]==[[C:\Movies\a.mkv]])
    package.config=old_platform
    props["clipboard/text"]="/tmp/film.mkv"
    package.loaded.mp.set_property=function(key,value)
        if key=="clipboard/text" or key=="loop-playlist" then return false end
        return old_set(key,value)
    end
    local function row(id,label)
        for _,item in ipairs(Pages.build_page(id,state).items) do if item.label==label then return item end end
    end
    row("tools","Copy path / URL").action()
    check("rejected clipboard write does not claim success",props["clipboard/text"]=="/tmp/film.mkv"
        and commands[#commands][1]=="osd" and commands[#commands][2]=="Could not copy")
    row("playlist","Loop playlist").action()
    check("rejected loop update preserves off state and explains failure",props["loop-playlist"]=="no"
        and commands[#commands][1]=="osd" and commands[#commands][2]=="Loop setting not applied")
    package.loaded.mp.set_property=old_set
    local old_title=props["media-title"]
    local signed="https://example.invalid/Film%20One.mkv?token=SYNTHETIC_TEST_ONLY"
    props.path,props["media-title"]=signed,"Film%20One.mkv?token=SYNTHETIC_TEST_ONLY"
    row("tools","Copy title").action()
    check("copy title does not copy signed query",props["clipboard/text"]=="Film One.mkv")
    row("tools","Copy path / URL").action()
    check("explicit copy path preserves source",props["clipboard/text"]==signed)
    props.path,props["media-title"]="https://example.invalid/ABCDEFGHIJKLMNOPQRSTUVWX.mkv","ABCDEFGHIJKLMNOPQRSTUVWX.mkv"
    row("tools","Copy title").action()
    check("copy title does not copy opaque route",props["clipboard/text"]=="Stream")
    props.path,props["media-title"]="/tmp/film.mkv","My local title"
    row("tools","Copy title").action()
    check("copy title preserves useful local title",props["clipboard/text"]=="My local title")
    props["media-title"]=old_title
    props["clipboard/text"],props["loop-playlist"],props.path=old_clipboard,old_loop,old_path
end

do
    close_all()
    set_osd(1920,1080)
    idle=false
    props.vid="1"
    Pages.stop_after=nil
    handlers["neon-menu-open-standalone"]("root")
    check("roomy root renders lock and quit without needless scrolling",
        overlays[1].data:find("Lock controls",1,true) and overlays[1].data:find("Quit",1,true))
    close_all()
    handlers["neon-menu-open-standalone"]("playback")
    check("ordinary playback label fits without avoidable ellipsis",
        overlays[1].data:find("Stop after this video",1,true)~=nil)
    close_all()
    local old_build=Pages.build_page
    local clicked=false
    Pages.build_page=function(id)
        if id=="child" then return {title="Child",items={{label="Child action",action=function() end}}} end
        return {title="Rows",width=300,items={
            {label="First",action=function() end},{kind="separator"},
            {label="Target",submenu="child"},{kind="separator"},
            {label="Do",action=function() clicked=true end},
        }}
    end
    p=open_stub(100,100)
    local separator=R.panel_row_rect and R.panel_row_rect(p,2)
    local third=R.panel_row_rect and R.panel_row_rect(p,3)
    check("separator occupies a quiet short gap, not a full action row",
        separator and separator.h<p.row_h/2 and third.y==separator.y+separator.h)
    mouse_x,mouse_y=row_xy(p,3)
    keys["neon-menu-click"]({event="press"})
    check("click after short separator opens exact child",top().id=="child")
    keys["neon-menu-left"]({event="press"})
    p=top()
    mouse_x,mouse_y=row_xy(p,5)
    keys["neon-menu-click"]({event="press"})
    check("second separator preserves exact click target",clicked)
    close_all()
    Pages.build_page=old_build
    mock_json={generation=999999,revision=1,hud_visible=true,hwdec="audit-decoder",resolution="1920x1080",drops=0,power="AC"}
    observers["user-data/neon/state"]("state","{}")
    local function hud() return overlays[2].data:find("audit-decoder",1,true)~=nil end
    check("explicit HUD visible during playback",hud())
    handlers["neon-menu-open-standalone"]("root")
    check("menu takes visual ownership from explicit HUD",not hud())
    keys["neon-menu-esc"]()
    check("closing menu restores explicit HUD request",hud())
    handlers["neon-sub-search-toggle"]()
    check("dialogue search takes visual ownership from explicit HUD",not hud())
    keys["neon-search-esc"]()
    check("closing search restores HUD request",hud())
    Pages.open_file()
    check("native picker takes visual ownership from HUD",not hud())
    Pages.cancel_input()
    check("cancelling picker restores HUD",hud())
    mock_json=nil
    local _,_,empty_rect=Widgets.render_search_overlay("",{status="ready",results={}},1,640,360,state)
    local status_ass,_,loading_rect=Widgets.render_search_overlay("hello",{status="loading",results={}},1,640,360,state)
    check("empty search removes blank status row",empty_rect.h<loading_rect.h)
    check("loading search retains meaningful status",status_ass:find("Searching dialogue",1,true)~=nil)
end

do
    local prefix=string.rep("Earlier unrelated context. ",8)
    local snippet=prefix.."Café 世界 visible dialogue"
    for _,size in ipairs({{640,360},{320,240},{1920,1080}}) do
        local ass,hit=Widgets.render_search_overlay("café 世界",{
            status="ready",results={{timestamp_str="00:07",start_sec=7,snippet=snippet,
                match_start_byte=#prefix,match_end_byte=#prefix+#"Café 世界"}}
        },1,size[1],size[2],state)
        check("visible search excerpt retains query at "..size[1],ass:find("Café 世界",1,true)~=nil)
        check("match-centered result keeps original seek target",hit[1] and hit[1].start_sec==7)
    end
    local played,played_hits=Widgets.render_search_overlay("café 世界",{
        status="played",results={{timestamp_str="00:07",start_sec=7,snippet=snippet,
            match_start_byte=#prefix,match_end_byte=#prefix+#"Café 世界"}}
    },1,320,240,state)
    check("played dialogue preserves matching excerpt and seek target",played:find("Café 世界",1,true) and played_hits[1].start_sec==7)
    local malformed=Widgets.render_search_overlay("x",{
        status="ready",results={{timestamp_str="00:01",start_sec=1,snippet="A normal cue",
            match_start_byte=999,match_end_byte=-1}}
    },1,640,360,state)
    check("invalid excerpt metadata does not corrupt result",malformed:find("A normal cue",1,true)~=nil)
end

do
    local prefix=string.rep("Earlier context. ",20)
    local match="Café 世界"
    local snippet=prefix..match..[[ {s90} tail]]
    local fit,first,last=R.fit_match(snippet,15,140,#prefix,#prefix+#match)
    check("excerpt emphasis retains exact UTF-8 match",first and fit:sub(first+1,last)==match)
    local control=[[a{s90}b]]
    local safe=R.draw_text(0,0,control,{match_start_byte=1,match_end_byte=#control-1,color=R.TOKENS.value})
    check("emphasis uses escaped literal ASS text",not safe:find([[{s90}]],1,true)
        and safe:find(R.ass_escape([[{s90}]]),1,true)~=nil)
    local _,bad_start=R.fit_match("Café",15,200,2,999)
    check("invalid match span never emits emphasis",bad_start==nil)
end

do
    local saved_tracks,saved_sid,saved_catalog=props["track-list"],props.sid,props["user-data/neon/catalog"]
    props["track-list"]={
        {id=31,type="sub",lang="eng",codec="subrip",title="English Full Dialogue"},
        {id=32,type="sub",lang="ENG",codec="subrip",title="English Full Dialogue (Uncut)"}
    }
    props.sid=31 props["user-data/neon/catalog"]="{}"
    mock_json={generation=999997,tracks={
        ["31"]={lang="en",role="Dialogue",source="Embedded"},
        ["32"]={lang="en",role="Dialogue",source="Embedded"}
    }}
    local page=Pages.build_page("sub_primary",{generation=999997})
    check("generic language and role title is not repeated",page.items[2].label=="English · Dialogue")
    check("distinct release title remains visible",page.items[3].label:find("Uncut",1,true)~=nil)
    props["track-list"],props.sid,props["user-data/neon/catalog"]=saved_tracks,saved_sid,saved_catalog
    mock_json=nil
end

do
    close_all()
    idle=false
    set_osd(160,90)
    local function size_notice()
        return overlays[2].data:find("Enlarge window",1,true)~=nil
    end
    handlers["neon-menu-open-standalone"]("audio")
    check("tiny window refuses clipped context menu without arming keys",not keys["neon-menu-esc"] and size_notice())
    close_all()
    handlers["neon-sub-search-toggle"]()
    check("tiny window refuses clipped search without arming keys",not keys["neon-search-esc"] and size_notice())
    close_all()
    Pages.open_file()
    check("tiny input cancels rather than trapping transport",not Pages.input_active() and not keys["neon-input-guard-PLAY"] and size_notice())
    Pages.cancel_input()
    advance(1.7)
    check("tiny notice expires and leaves no sticky overlay",not size_notice())
    local tiny_hub,tiny_hits=Widgets.render_idle_hub({},1,160,90,state)
    check("tiny idle has no inaccessible hub actions",tiny_hub=="" and #tiny_hits==0)
    local _,compact_hits=Widgets.render_idle_hub({{path="/tmp/a",title="Recent",time_pos=5,duration=20}},1,240,180,state)
    check("compact idle keeps open actions instead of clipped recent row",#compact_hits==2)
    local compact_ass,button_hits=Widgets.render_idle_hub({},1,240,180,state)
    check("compact idle actions have equal framed hit regions",
        button_hits[1].w==button_hits[2].w and button_hits[1].h==button_hits[2].h
        and button_hits[1].x+button_hits[1].w<button_hits[2].x)
    check("compact idle retains complete action labels",compact_ass:find("File or URL",1,true)~=nil
        and compact_ass:find("Clipboard",1,true)~=nil)
    local tiny_skip,tiny_skip_rect=Widgets.render_skip_pill({active=true,label="Skip Opening"},160,90,state)
    check("tiny skip has no clipped click target",tiny_skip=="" and tiny_skip_rect==nil)
    check("tiny HUD does not fill miniature player",Widgets.render_hud({hud_visible=true},160,90)=="")
    local compact_search=Widgets.render_search_overlay("",{status="idle",results={}},1,240,180,state)
    check("compact query placeholder starts with actionable wording",compact_search:find("Type to",1,true)~=nil)
    set_osd(320,240)
    handlers["neon-menu-open-standalone"]("audio")
    check("compact supported viewport opens context menu",keys["neon-menu-esc"]~=nil)
    set_osd(160,90)
    observers["osd-dimensions"]("osd-dimensions",nil)
    check("resize below modal floor releases menu and transport keys",not keys["neon-menu-esc"] and not keys["neon-menu-guard-PLAY"] and size_notice())
    close_all()
    set_osd(320,240)
    handlers["neon-sub-search-toggle"]()
    check("enlarging restores search entry",keys["neon-search-esc"]~=nil)
    set_osd(160,90)
    observers["osd-dimensions"]("osd-dimensions",nil)
    check("resize below floor releases search bindings",not keys["neon-search-esc"] and not keys["neon-search-guard-PLAY"])
    close_all()
    set_osd(320,240)
    Pages.open_file()
    check("enlarged window can open native input",Pages.input_active())
    set_osd(160,90)
    observers["osd-dimensions"]("osd-dimensions",nil)
    check("resize below floor cancels active input",not Pages.input_active() and not keys["neon-input-guard-PLAY"])
    Pages.cancel_input()
    set_osd(1920,1080)
    observers["osd-dimensions"]("osd-dimensions",nil)
end

do
    close_all()
    idle=false
    local saved={}
    for _,key in ipairs({"path","playlist-playing-pos","playlist/0/id","sid","secondary-sid","track-list","user-data/neon/state","user-data/neon/catalog"}) do
        saved[key]=props[key]
    end
    local utils=package.loaded["mp.utils"]
    local previous_parse,previous_command=utils.parse_json,package.loaded.mp.commandv
    local old={schema=2,generation=1000100,revision=1,seek_epoch=0}
    local live={schema=2,generation=1000101,revision=2,seek_epoch=7}
    local catalog={generation=1000101,tracks={["1"]={role="Dialogue"},["2"]={role="Signs / songs"}}}
    local reply
    utils.parse_json=function(raw)
        if raw=="search-old" then return old end
        if raw=="search-live" then return live end
        if raw=="search-catalog" then return catalog end
        if raw=="search-reply" then return reply end
        return previous_parse(raw)
    end
    props["user-data/neon/state"],props["user-data/neon/catalog"]="search-live","search-catalog"
    props.path,props["playlist-playing-pos"],props["playlist/0/id"]="/tmp/dual-race.mkv",0,88
    props.sid,props["secondary-sid"]=1,2
    props["track-list"]={{id=1,type="sub",codec="subrip",["ff-index"]=2},{id=2,type="sub",codec="subrip",["ff-index"]=3}}
    observers["user-data/neon/state"]("state","search-old")
    local sent,cancelled={},{}
    package.loaded.mp.commandv=function(...)
        local args={...}
        local ok=previous_command(...)
        if args[1]=="script-message" and args[2]=="neon-sub-search" then
            sent[#sent+1]=args
            check("search owns flushed TAB and escape before publishing request",flushed_search_keys and keys["neon-search-slot"] and keys["neon-search-esc"]~=nil)
            reply={query=args[3],slot=args[4],generation=tonumber(args[5]),track_id=tonumber(args[6]),
                request=tonumber(args[7]),status="ready",results={{start_sec=5,snippet="fresh-"..args[4]}}}
            observers["user-data/neon/search_results"]("search_results","search-reply")
        elseif args[1]=="script-message" and args[2]=="neon-sub-search-cancel" then
            cancelled[#cancelled+1]=args
        end
        return ok
    end
    handlers["neon-sub-search-toggle"]()
    check("search uses fresh native generation while observer lags",#sent==1 and sent[1][4]=="sid" and sent[1][5]=="1000101")
    check("valid result accepted before state observer catches up",overlays[2].data:find("fresh-sid",1,true)~=nil)
    events["file-loaded"]()
    check("late same-file event preserves search and TAB ownership",keys["neon-search-slot"] and keys["neon-search-esc"]~=nil)
    keys["neon-search-slot"]()
    check("TAB issues exact secondary request",#sent==2 and sent[2][4]=="secondary-sid" and sent[2][5]=="1000101")
    reply={query="",slot="secondary-sid",generation=1000101,track_id=2,request=tonumber(sent[1][7]),
        status="ready",results={{start_sec=1,snippet="stale-ticket"}}}
    observers["user-data/neon/search_results"]("search_results","search-reply")
    check("previous ticket cannot replace newer same-slot result",not overlays[2].data:find("stale-ticket",1,true))
    live.seek_epoch=8
    reply={query="",slot="secondary-sid",generation=1000101,track_id=2,request=tonumber(sent[2][7]),
        status="ready",results={{start_sec=6,snippet="same-file-seek"}}}
    observers["user-data/neon/search_results"]("search_results","search-reply")
    check("same-file forward seek keeps timeless cue results",overlays[2].data:find("same-file-seek",1,true)~=nil)
    live={schema=2,generation=1000102,revision=1,seek_epoch=0}
    catalog.generation=1000102
    props.path,props["playlist/0/id"]="/tmp/replaced-race.mkv",89
    observers["user-data/neon/state"]("state","search-live")
    check("new file generation releases search ownership",not keys["neon-search-slot"] and not keys["neon-search-esc"])
    observers["user-data/neon/search_results"]("search_results","search-reply")
    check("old file result cannot reopen closed search",not keys["neon-search-slot"])

    live={schema=2,generation=1000103,revision=1,seek_epoch=0}
    props.path,props["playlist/0/id"]="/tmp/pending-race.mkv",90
    -- Native state may publish before its same-generation track catalog is ready.
    handlers["neon-sub-search-toggle"]()
    check("modal owns keys while waiting for first verified catalog",#sent==2 and keys["neon-search-slot"]~=nil)
    keys["neon-search-unicode"]({event="press",key_text="x"})
    check("query edits before readiness do not send an unverified request",#sent==2)
    events["file-loaded"]()
    check("same pending file remains modal across late callback",keys["neon-search-slot"]~=nil)
    catalog.generation=1000103
    observers["user-data/neon/catalog"]("catalog","search-catalog")
    check("catalog readiness issues latest query once",#sent==3 and sent[3][3]=="x" and sent[3][5]=="1000103",tostring(#sent).." "..(sent[3] and table.concat(sent[3],"|") or "nil"))
    observers["user-data/neon/catalog"]("catalog","search-catalog")
    observers["user-data/neon/state"]("state","search-live")
    check("duplicate readiness signals never retry the same request",#sent==3)
    -- Fast edits clear stale hits and render the new query immediately, but
    -- dispatch native source checks only after the trailing delay.
    local ready_ticket=sent[3][7]
    keys["neon-search-unicode"]({event="press",key_text="qu"})
    keys["neon-search-unicode"]({event="press",key_text="artz"})
    keys["neon-search-bs"]()
    check("fast edit burst has not dispatched native query",#sent==3)
    check("typed text immediately visible",overlays[2].data:find("xquart",1,true)~=nil)
    check("previous search hit removed immediately",not overlays[2].data:find("fresh-sid",1,true))
    reply={query="xquart",slot=sent[3][4],generation=1000103,track_id=tonumber(sent[3][6]),
        request=tonumber(ready_ticket),status="ready",results={{start_sec=5,snippet="stale-edit"}}}
    observers["user-data/neon/search_results"]("search_results","search-reply")
    check("queued edit cannot accept old response even if query matches",not overlays[2].data:find("stale-edit",1,true))
    keys["neon-search-enter"]()
    check("Enter before new results does not close or use stale hit",keys["neon-search-slot"]~=nil)
    advance(.07)
    check("dispatch delay not elapsed",#sent==3)
    advance(.03)
    check("single trailing dispatch carries latest pasted/backspaced query",#sent==4 and sent[4][3]=="xquart")
    check("fresh ticket result accepted",overlays[2].data:find("fresh-"..sent[4][4],1,true)~=nil)
    local last=sent[4]
    keys["neon-search-unicode"]({event="press",key_text="z"})
    local before_cancel=#cancelled
    keys["neon-search-esc"]()
    advance(.2)
    check("closing cancels queued edit",#sent==4 and not keys["neon-search-slot"])
    local c=cancelled[#cancelled] or {}
    check("close cancels only last dispatched exact request",#cancelled==before_cancel+1
        and c[3]==last[5] and c[4]==last[4] and c[5]==last[6] and c[6]==last[7])
    handlers["neon-sub-search-toggle"]()
    check("reopen sends fresh ticket immediately",#sent==5 and sent[5][7]~=last[7])
    keys["neon-search-unicode"]({event="press",key_text="z"})
    keys["neon-search-slot"]()
    check("track slot change cancels queued edit and dispatches immediately",#sent==6 and sent[6][3]=="z")
    advance(.2)
    check("old slot timer cannot dispatch after switching",#sent==6)
    keys["neon-search-unicode"]({event="press",key_text="z"})
    events["start-file"]()
    advance(.2)
    check("file replacement kills pending typed dispatch",#sent==6)
    events["start-file"]()
    check("actual start-file releases and flushes pending search bindings",not keys["neon-search-slot"] and not flushed_search_keys)
    package.loaded.mp.commandv,utils.parse_json=previous_command,previous_parse
    for _,key in ipairs({"path","playlist-playing-pos","playlist/0/id","sid","secondary-sid","track-list","user-data/neon/state","user-data/neon/catalog"}) do
        props[key]=saved[key]
    end
    mock_json=nil
    observers["user-data/neon/state"]("state",nil)
end

print(("ui_edge: %d cases, %d failures"):format(cases,#failures))
for _, f in ipairs(failures) do print("FAIL: "..f) end
os.exit(#failures==0 and 0 or 1)
