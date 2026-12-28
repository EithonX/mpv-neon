-- Deterministic state-machine stress for the shipped Lua UI. This is a model
-- of mpv's event delivery/commands (not a native decoder or native worker).
package.path = "ui/neon_ui/?.lua;" .. package.path

local seeds, steps, trace_path = {}, 10000, nil
local i=1
while i<=#arg do
    local option=arg[i]
    if option=="--seed" then seeds[#seeds+1]=assert(tonumber(arg[i+1]),"invalid seed")
    elseif option=="--steps" then steps=assert(tonumber(arg[i+1]),"invalid step count")
    elseif option=="--trace" then trace_path=assert(arg[i+1],"missing trace path")
    else error("usage: lua scripts/ui_stress.lua [--seed N]... [--steps N] [--trace FILE]") end
    i=i+2
end
assert(steps>=1 and steps<=1000000 and steps%1==0,"steps must be 1..1000000")
if #seeds==0 then seeds={1,42,20261228,2147483646} end
for _,s in ipairs(seeds) do assert(s>=1 and s<2147483647 and s%1==0,"seed must be 1..2147483646") end
local trace=trace_path and assert(io.open(trace_path,"w")) or nil

local function run(seed)
    for _,name in ipairs({"main","renderer","pages","widgets","neon_i18n","mp","mp.utils","mp.input","mp.assdraw"}) do
        package.loaded[name]=nil
    end
    local rng=seed
    local function random(n)
        rng=(rng*48271)%2147483647
        return 1+(rng%n)
    end
    local function pick(t) return t[random(#t)] end
    local function yes(n) return random(n)==1 end
    local now,w,h,mx,my=100,1280,720,640,360
    local keys,options,handlers,events,observers,overlays={},{},{},{},{},{}
    local pending_changes,queued_changes,queued_messages={},{},{}
    local timers,timer_id={},0
    local active_picker,stale_picker
    local cursor={enabled=false,w=0,h=0}
    local counters={commands=0,updates=0,duplicate_updates=0,callbacks=0,rendered=0,actions=0,
        max_timers=0,max_keys=0,max_updates_per_step=0,max_callbacks_per_step=0,
        stale_replies=0,disabled_clicks=0,stale_picker=0,transitions=0,menus=0,searches=0,
        locks=0,typed=0,track_changes=0,history_changes=0,geometry_checks=0}
    local recent,step_no={},0
    local intents,last_search,per_step_updates,per_step_callbacks={},nil,0,0
    local props={
        ["idle-active"]=false,["pause"]=true,["focused"]=true,["seekable"]=true,
        ["time-pos"]=35,["duration"]=180,["file-size"]=40000,["speed"]=1,
        ["volume"]=85,["volume-max"]=130,["input-doubleclick-time"]=300,
        ["sid"]=3,["secondary-sid"]=4,["aid"]=1,["vid"]=9,["sub-delay"]=0,["secondary-sub-delay"]=0,
        ["sub-speed"]=1,["audio-delay"]=0,["sub-scale"]=1,["sub-visibility"]=true,
        ["secondary-sub-visibility"]=true,["loop-file"]="no",["loop-playlist"]="no",
        ["ab-loop-a"]="no",["ab-loop-b"]="no",["ab-loop-count"]="inf",["keep-open"]="no",
        ["keep-open-pause"]=true,["clipboard/text"]="",["audio-device"]="auto",
        ["audio-device-list"]={{name="auto",description="Autoselect"}},
        ["path"]="/synthetic/episode-1.mkv",["media-title"]="Synthetic episode 1",
        ["playlist-pos"]=0,["playlist-playing-pos"]=0,["chapter"]=0,
        ["playlist"]={{id=1,filename="/synthetic/episode-1.mkv"},
            {id=2,filename="/synthetic/episode-2.mkv"}},
        ["track-list"]={{id=9,type="video",codec="h264"},
            {id=1,type="audio",lang="jpn",title="Original",codec="aac"},
            {id=2,type="audio",lang="eng",title="Dub",codec="aac"},
            {id=3,type="sub",lang="eng",title="Dialogue",codec="subrip",["ff-index"]=3},
            {id=4,type="sub",lang="eng",title="Signs",codec="subrip",["ff-index"]=4}},
        ["current-tracks/video"]={id=9,type="video",codec="h264"},
        ["chapter-list"]={{title="Inicio",time=0},{title="Árabe",time=20},{title="ñandú",time=60}},
        ["input-bindings"]={{key="Ctrl+f",priority=13,section="default",cmd="script-message neon-sub-search-toggle"},
            {key="Ctrl+i",priority=13,section="default",cmd="script-message neon-hud-toggle"},
            {key="Shift+F10",priority=13,section="default",cmd="script-message neon-menu-open-keyboard"}},
        ["user-data/osc/visibility"]="auto",
    }
    local function record(text)
        recent[#recent+1]=string.format("%d %s",step_no,text)
        if #recent>64 then table.remove(recent,1) end
        if trace then trace:write(seed," ",step_no," ",text,"\n") end
    end
    local function fail(reason)
        io.stderr:write("UI_STRESS_FAIL seed=",seed," step=",step_no," rng=",rng," reason=",tostring(reason),"\n")
        for _,op in ipairs(recent) do io.stderr:write(op,"\n") end
        io.stderr:write("Replay: lua scripts/ui_stress.lua --seed ",seed," --steps ",math.max(1,step_no),"\n")
        error(reason,0)
    end
    local function want(cond,why) if not cond then fail(why) end end
    local function value(k)
        local pos,field=k:match("^playlist/(%d+)/(.+)$")
        if pos then local row=props.playlist[tonumber(pos)+1]; return row and row[field] end
        if k=="playlist-count" then return #props.playlist end
        if k=="chapter-list/count" then return #props["chapter-list"] end
        return props[k]
    end
    local function set(k,v)
        k=k:match("^file%-local%-options/(.+)$") or k
        if props[k]~=v then
            props[k]=v
            if observers[k] and not pending_changes[k] then
                pending_changes[k]=true;queued_changes[#queued_changes+1]=k
            end
        end
        return true
    end
    local function timer(delay,callback,interval)
        timer_id=timer_id+1
        local t={id=timer_id,at=now+math.max(delay,0),callback=callback,interval=interval}
        timers[t.id]=t
        function t:kill() timers[self.id]=nil end
        return t
    end
    local function drain()
        local iterations=0
        while #queued_changes>0 or #queued_messages>0 do
            iterations=iterations+1
            want(iterations<=512,"unbounded observer/message feedback")
            if #queued_changes>0 then
                local k=table.remove(queued_changes,1)
                pending_changes[k]=nil
                if observers[k] then observers[k](k,value(k)) end
            else
                local m=table.remove(queued_messages,1)
                if handlers[m[1]] then handlers[m[1]]((table.unpack or unpack)(m,2)) end
            end
            per_step_callbacks=per_step_callbacks+1
        end
        counters.callbacks=counters.callbacks+iterations
    end
    local function advance(seconds)
        local target=now+seconds
        local n=0
        while true do
            local next_t
            for _,t in pairs(timers) do
                if t.at<=target and (not next_t or t.at<next_t.at or (t.at==next_t.at and t.id<next_t.id)) then next_t=t end
            end
            if not next_t then break end
            n=n+1;want(n<=512,"unbounded timer callbacks during advance")
            now=next_t.at
            if next_t.interval then next_t.at=now+next_t.interval else timers[next_t.id]=nil end
            next_t.callback()
            per_step_callbacks=per_step_callbacks+1;counters.callbacks=counters.callbacks+1
            drain()
        end
        now=target
    end
    local function command(...)
        local a={...}
        counters.commands=counters.commands+1
        if a[1]=="script-message" then
            if a[2]=="osc-visibility" then set("user-data/osc/visibility",a[3])
            elseif handlers[a[2]] then
                local m={};for j=2,#a do m[#m+1]=a[j] end
                queued_messages[#queued_messages+1]=m
            elseif a[2]=="neon-sub-search" then last_search=a end
            if a[2]~="osc-visibility" and a[2]~="neon-sub-search" and a[2]~="neon-sub-search-cancel" then
                intents[#intents+1]=a
            end
        elseif a[1]=="seek" then
            intents[#intents+1]=a
            local t=tonumber(a[2]);if t then set("time-pos",t) end
        elseif a[1]=="playlist-play-index" then
            local idx=tonumber(a[2]);want(idx and idx>=0 and idx<#props.playlist,"dispatched out-of-range playlist index")
            intents[#intents+1]=a
        elseif a[1]=="set" then set(a[2],a[3])
        elseif a[1]=="cycle" then
            intents[#intents+1]=a;set(a[2],not props[a[2]])
        elseif a[1]~="show-text" then intents[#intents+1]=a end
        return true
    end
    package.loaded["mp.assdraw"]={ass_new=function()
        local o={text=""}
        local function append(self,...)
            local a={...};for j=1,#a do a[j]=tostring(a[j]) end
            self.text=self.text.."|"..table.concat(a,",")
        end
        o.append=append;o.new_event=append;o.an=append;o.pos=append
        o.draw_start=append;o.draw_stop=append;o.round_rect_cw=append;o.move_to=append;o.line_to=append
        return o
    end}
    package.loaded["mp"]={
        create_osd_overlay=function()
            local ov={data="",updates=0}
            function ov:update()
                local current=tostring(self.res_x).."/"..tostring(self.res_y).."|"..self.data
                if self.last==current then counters.duplicate_updates=counters.duplicate_updates+1 end
                self.last=current
                self.updates=self.updates+1;counters.updates=counters.updates+1;per_step_updates=per_step_updates+1
                return true
            end
            function ov:remove() self.data="" end
            overlays[#overlays+1]=ov;return ov
        end,
        register_script_message=function(name,fn) handlers[name]=fn end,
        register_event=function(name,fn) events[name]=fn end,
        observe_property=function(name,_,fn) observers[name]=fn end,
        enable_messages=function() end,
        add_key_binding=function(_,name,fn,opt) keys[name],options[name]=fn,opt end,
        add_forced_key_binding=function(_,name,fn,opt) keys[name],options[name]=fn,opt end,
        remove_key_binding=function(name) keys[name],options[name]=nil,nil end,
        flush_keybindings=function() end,
        set_key_bindings=function() end,
        enable_key_bindings=function(name) want(name=="neon-cursor-owner","unexpected cursor binding");cursor.enabled=true end,
        disable_key_bindings=function(name) want(name=="neon-cursor-owner","unexpected cursor binding");cursor.enabled=false end,
        set_mouse_area=function(_,_,x,y,name) want(name=="neon-cursor-owner","unexpected cursor area");cursor.w,cursor.h=x,y end,
        get_osd_size=function() return w,h end,
        get_mouse_pos=function() return mx,my end,
        get_time=function() return now end,
        get_property_native=function(k,d) local v=value(k);if v==nil then return d end return v end,
        get_property_number=function(k,d) local v=tonumber(value(k));if v==nil then return d end return v end,
        get_property_bool=function(k,d)
            local v=value(k);if v==true or v=="yes" or v=="true" then return true end
            if v==false or v=="no" or v=="false" then return false end
            return d
        end,
        get_property=function(k,d)
            local v=value(k)
            if v==nil then return d end
            if type(v)=="boolean" then return v and "yes" or "no" end
            if type(v)=="number" then return tostring(v) end
            return v
        end,
        set_property=set,set_property_number=set,set_property_bool=set,
        add_timeout=function(delay,callback) return timer(delay,callback) end,
        add_periodic_timer=function(interval,callback) return timer(interval,callback,interval) end,
        osd_message=function() end,
        commandv=command,
        command_native=function(a) if a and a[1]=="escape-ass" then return a[2] end return {} end,
    }
    package.loaded["mp.utils"]={
        file_info=function() return nil end,
        parse_json=function(v) return type(v)=="table" and v or nil end,
        format_json=function(v)
            -- The native identity worker is not emulated; keep a stable string
            -- payload for the Lua dispatcher and validate its generation/ID.
            return type(v)=="table" and "{}" or nil
        end,
        join_path=function(a,b) return a.."/"..b end,
    }
    local function picker_open(opts)
        if active_picker then stale_picker=active_picker end
        active_picker=opts
        set("user-data/mpv/console/open",true)
    end
    package.loaded["mp.input"]={get=picker_open,select=picker_open,terminate=function()
        if active_picker then stale_picker=active_picker end
        active_picker=nil;set("user-data/mpv/console/open",false)
    end}
    local R,Pages=require "renderer",require "pages"
    local original=R.render_panel
    R.render_panel=function(...)
        counters.rendered=counters.rendered+1
        return original(...)
    end
    require "main"

    -- Test-only introspection reads the actual model rather than inferring
    -- panel state from rendered strings or counting stale render callbacks.
    local function getter(name)
        local visited={}
        local function scan(f)
            if type(f)~="function" or visited[f] then return end
            visited[f]=true
            local n=1
            while true do
                local k,v=debug.getupvalue(f,n)
                if not k then break end
                if k==name then return function() local _,x=debug.getupvalue(f,n);return x end end
                if type(v)=="function" then local result=scan(v);if result then return result end end
                n=n+1
            end
        end
        for _,key in ipairs({"neon-menu-open-standalone","neon-sub-search-toggle","neon-lock-controls"}) do
            local result=scan(handlers[key]);if result then return result end
        end
        for _,key in ipairs({"user-data/neon/state","user-data/neon/history"}) do
            local result=scan(observers[key]);if result then return result end
        end
        fail("model getter unavailable: "..name)
    end
    local stack,menu_open,search_open,locked=getter("panels"),getter("menu_open"),getter("search_open"),getter("locked")
    local search_query,search_state,search_ticket=getter("search_query"),getter("search_state"),getter("search_ticket")
    local search_rect,search_hits,search_selected=getter("search_rect"),getter("search_hits"),getter("search_selected")
    local hub_hits,hub_selected=getter("hub_hits"),getter("hub_selected")
    local telemetry=getter("telemetry")

    local generation,revision=1,0
    local function publish_state(stale)
        if not stale then revision=revision+1 end
        local state={schema=2,generation=generation,revision=revision,seek_epoch=0,
            tier="lite",hud_visible=false,idle_hub=true,hub_history=true,accent_color="#FF8232",
            picture={media="moving",requested="auto",applied="no_shaders_configured"},
            capabilities={seekable=true,dual_subtitles=true},subtitles={requested="dual",applied="dual",
                automation_enabled=true,always_dialogue=true},cache={active=false},shaders={}}
        if stale then
            state.revision=math.max(0,revision-1);state.hud_visible=true
        end
        set("user-data/neon/state",state)
        if not stale then set("user-data/neon/catalog",{generation=generation,tracks=props["track-list"]}) end
    end
    local function key(name,event,text)
        local f=keys[name]
        if not f then return false end
        local opt=options[name]
        if opt and opt.complex then f({event=event or "press",key_text=text,canceled=event=="canceled"})
        else f() end
        return true
    end
    local function call(name,...)
        if handlers[name] then handlers[name](...) end
    end
    local function point(rect)
        if rect then mx=math.floor(rect.x+rect.w/2);my=math.floor(rect.y+rect.h/2)
        else mx=random(math.max(1,w));my=random(math.max(1,h)) end
    end
    local function visible_panels()
        local p=stack();local a={}
        for j=(p[#p] and p[#p].visible_from or 1),#p do a[#a+1]=p[j] end
        return a
    end
    local function random_row(disabled_only)
        local a={}
        for _,p in ipairs(visible_panels()) do
            for j=p.scroll,math.min(#p.items,p.scroll+p.max_rows-1) do
                local r=p.items[j]
                if not disabled_only or r.disabled or r.kind=="separator" then
                    a[#a+1]={p=p,index=j,rect=R.panel_row_rect(p,j),item=r}
                end
            end
        end
        if #a>0 then return pick(a) end
    end
    local function pointer_target()
        local mode=random(5)
        if mode==1 then
            local p=visible_panels();local back=#p>0 and R.back_rect(pick(p))
            if back then point(back);return "back" end
        elseif mode==2 then
            local p=search_hits();for _,hit in pairs(p or {}) do point(hit);return "search" end
        elseif mode==3 then
            local p=hub_hits();if #p>0 then point(pick(p));return "hub" end
        end
        local row=random_row()
        if row and mode~=4 then
            point(row.rect);return row.p.id..":"..row.index
        end
        point(nil);return "outside"
    end
    local pages={"root","playlist","chapters","audio","subtitles","sub_primary","sub_secondary","video",
        "shader_modes","playback","speed","window","tools","session","buffer","video_signal","audio_signal",
        "track_continuity","audio_sync","acoustics","dialogue_navigation","ab_loop","moments"}
    local dims={{240,180},{241,181},{320,240},{360,640},{480,180},{640,360},{1280,720},{1920,1080},
        {3840,2160},{3440,1440},{160,90},{239,179},{1,1},{0,0},{800,1200}}
    local chars={"a","s","q","Ñ","Ó","界","বাংলা","हिंदी"," ","z","w"}
    local function open_random()
        local page=pick(pages);record("open "..page);call("neon-menu-open-standalone",page)
    end
    local function mutate_tracks()
        local a=props["track-list"]
        local fresh={}
        for _,r in ipairs(a) do
            local n={};for k,v in pairs(r) do n[k]=v end
            if n.type=="sub" and yes(3) then n["ff-index"]=(n["ff-index"] or 0)+1 end
            if n.type=="sub" and yes(3) then n.title="Dialogue "..random(9) end
            fresh[#fresh+1]=n
        end
        if yes(4) then
            local id=10+random(30);fresh[#fresh+1]={id=id,type="sub",lang="eng",title="Extra "..id,codec="subrip"}
        end
        set("track-list",fresh)
        if yes(2) then set("sid",yes(4) and "no" or (yes(2) and 3 or 4)) end
        if yes(2) then set("secondary-sid",yes(3) and "no" or 4) end
        if yes(2) then set("aid",yes(2) and 1 or 2) end
        counters.track_changes=counters.track_changes+1
    end
    local next_id=10
    local function mutate_playlist()
        local a=props.playlist;local fresh={}
        for j,r in ipairs(a) do fresh[j]=r end
        local pos=props["playlist-playing-pos"]
        if #fresh<2 or (#fresh<40 and yes(2)) then
            next_id=next_id+1;table.insert(fresh,random(#fresh+1),{id=next_id,filename="/synthetic/episode-"..next_id..".mkv"})
        elseif #fresh>1 then
            local j=random(#fresh);if j~=pos+1 then table.remove(fresh,j) end
        end
        local live_id=a[pos+1] and a[pos+1].id
        for j,r in ipairs(fresh) do if r.id==live_id then pos=j-1;break end end
        pos=math.max(0,math.min(#fresh-1,pos))
        set("playlist",fresh);set("playlist-pos",pos);set("playlist-playing-pos",pos)
    end
    local function transition(to_idle)
        local oldid=value("playlist/"..props["playlist-playing-pos"].."/id")
        if events["end-file"] then events["end-file"]({reason="stop",playlist_entry_id=oldid}) end
        if to_idle then
            set("idle-active",true);set("path","");set("time-pos",nil);set("duration",nil)
        else
            local pos=random(#props.playlist)-1
            set("playlist-playing-pos",pos);set("playlist-pos",pos);set("path",props.playlist[pos+1].filename)
            set("idle-active",false);set("time-pos",0);set("duration",180)
            generation=generation+1;revision=0
            if events["start-file"] then events["start-file"]({playlist_entry_id=props.playlist[pos+1].id}) end
            publish_state(false)
            if events["file-loaded"] then events["file-loaded"]() end
        end
        counters.transitions=counters.transitions+1
    end
    local function publish_history()
        local history={}
        for j=1,random(8)-1 do
            history[j]={title="Synthetic episode "..j,path="/synthetic/history-"..j..".mkv",
                time_pos=10+j,duration=180,progress=(10+j)/180,record_id=tostring(j)}
        end
        set("user-data/neon/history",history);counters.history_changes=counters.history_changes+1
    end
    local function reply(stale)
        if not last_search or not search_open() then return end
        local r=last_search
        local ticket=tonumber(r[7])
        if ticket==nil then return end
        local result={query=r[3],slot=r[4],generation=tonumber(r[5]),track_id=tonumber(r[6]),
            request=ticket,status="ready",results={}}
        for j=1,random(30) do result.results[j]={start_sec=j*2,snippet="Synthetic dialogue "..j,timestamp_str="00:"..j} end
        if stale then
            result.request=ticket-1
            local before=search_state()
            record("stale search ticket "..result.request)
            set("user-data/neon/search_results",result);drain()
            want(search_state()==before,"stale search reply replaced active state")
            counters.stale_replies=counters.stale_replies+1
        else
            record("live search ticket "..result.request)
            set("user-data/neon/search_results",result)
        end
    end
    local function invariant()
        local m,s,l,input=menu_open(),search_open(),locked(),Pages.input_active()
        local modes=(m and 1 or 0)+(s and 1 or 0)+(l and 1 or 0)+(input and 1 or 0)
        want(modes<=1,"modal ownership overlap")
        want((keys["neon-menu-esc"]~=nil)==m,"menu binding ownership disagrees with model")
        want((keys["neon-search-esc"]~=nil)==s,"search binding ownership disagrees with model")
        want((keys["neon-release-lock"]~=nil)==l,"lock binding ownership disagrees with model")
        local hub=keys["neon-hub-enter"]~=nil
        want(not hub or (props["idle-active"] and modes==0),"hub captured input outside idle")
        want(props["user-data/neon/pause-indicator-hidden"]==(modes>0),"pause indicator ownership disagrees with modal")
        local real=w>0 and h>0
        local ow=w>0 and w or 1280;local oh=h>0 and h or 720
        want(not cursor.enabled or real and cursor.w==ow and cursor.h==oh,"cursor area retained stale dimensions")
        want(not cursor.enabled or not l,"locked cursor lease still enabled")
        local a=stack()
        if m then
            want(#a>0,"open menu has no panels")
            local first=a[#a].visible_from or 1
            want(first>=1 and first<=#a,"invalid visible prefix")
            for j,p in ipairs(a) do
                local chosen=p.items[p.selected]
                want(p.selected==0 or chosen and not chosen.disabled and chosen.kind~="separator",
                    "invalid selected row on "..p.id)
                want(p.scroll>=1 and p.scroll<=(p.max_scroll or #p.items),"scroll out of bounds on "..p.id)
                want(p.selected==0 or (p.selected>=p.scroll and p.selected<p.scroll+p.max_rows),
                    "selection outside viewport on "..p.id)
                if j>1 then
                    local parent=a[j-1];local row=parent.items[parent.selected]
                    want(row and p.parent_key==(row.key or row.submenu or row.queue_id),
                        "child detached from selected parent on "..p.id)
                end
                if j>=first then
                    want(p.x>=0 and p.y>=0 and p.x+p.w<=ow and p.y+p.h<=oh,"panel outside viewport on "..p.id)
                    local prior=p.y
                    for r=p.scroll,math.min(#p.items,p.scroll+p.max_rows-1) do
                        local box=R.panel_row_rect(p,r)
                        want(box and box.x>=p.x and box.y>=prior and box.w>0 and box.h>0
                            and box.x+box.w<=p.x+p.w and box.y+box.h<=p.y+p.h,"row clipped/overlap on "..p.id)
                        prior=box.y+box.h;counters.geometry_checks=counters.geometry_checks+1
                    end
                    for k=first,j-1 do
                        local other=a[k]
                        want(p.x>=other.x+other.w or p.x+p.w<=other.x or p.y>=other.y+other.h
                            or p.y+p.h<=other.y,"visible cascade overlaps on "..p.id)
                    end
                end
            end
        else want(#a==0,"closed menu retains logical panels") end
        if s then
            local rect=search_rect()
            if rect then
                want(rect.x>=0 and rect.y>=0 and rect.x+rect.w<=ow and rect.y+rect.h<=oh,"search clipped")
                for _,hit in pairs(search_hits()) do
                    want(hit.x>=rect.x and hit.y>=rect.y and hit.x+hit.w<=rect.x+rect.w and hit.y+hit.h<=rect.y+rect.h,"search hit outside card")
                end
                local state=search_state()
                local n=state and type(state.results)=="table" and #state.results or 0
                want(n==0 or search_selected()>=1 and search_selected()<=n,"search selected outside results")
            end
        end
        if hub then
            local hits=hub_hits()
            want(hub_selected()>=1 and hub_selected()<=#hits,"hub focus outside hits")
            for _,hit in ipairs(hits) do
                want(hit.x>=0 and hit.y>=0 and hit.x+hit.w<=ow and hit.y+hit.h<=oh,"hub hit clipped")
            end
        end
        local nkeys,ntimers=0,0
        for _ in pairs(keys) do nkeys=nkeys+1 end
        for _ in pairs(timers) do ntimers=ntimers+1 end
        counters.max_keys=math.max(counters.max_keys,nkeys)
        counters.max_timers=math.max(counters.max_timers,ntimers)
        want(nkeys<=170,"unbounded key binding accumulation")
        want(ntimers<=12,"unbounded timer accumulation")
        want(per_step_updates<=64,"unbounded overlay submission burst")
        counters.max_updates_per_step=math.max(counters.max_updates_per_step,per_step_updates)
        counters.max_callbacks_per_step=math.max(counters.max_callbacks_per_step,per_step_callbacks)
        want(counters.duplicate_updates==0,"unchanged overlay resubmitted")
        counters.actions=counters.actions+#intents
    end
    local function operation()
        local r=random(32)
        if r==1 or r==2 then
            point(nil);record("right click "..mx..","..my);call("neon-menu-open-here")
        elseif r==3 or r==4 then open_random()
        elseif r==5 or r==6 then
            record("move "..pointer_target().." "..mx..","..my)
            if menu_open() then key("neon-menu-move") elseif search_open() then key("neon-search-move") else key("neon-hub-move") end
        elseif r==7 or r==8 then
            record("click "..pointer_target().." "..mx..","..my)
            if menu_open() then key("neon-menu-click","down");if yes(4) then key("neon-menu-click","down") end;key("neon-menu-click","up")
            elseif search_open() then key("neon-search-click") else call("neon-primary-click") end
        elseif r==9 then
            local row=random_row(true)
            if row then
                point(row.rect);record("disabled click "..row.p.id..":"..row.index)
                key("neon-menu-click","down");key("neon-menu-click","up");drain()
                want(#intents==0,"disabled or separator click dispatched action")
                counters.disabled_clicks=counters.disabled_clicks+1
            else record("disabled click skipped") end
        elseif r==10 or r==11 then
            local direction=pick({"up","down","left","right","home","end","pgup","pgdn","enter"})
            local prefix=menu_open() and "neon-menu-" or search_open() and "neon-search-" or "neon-hub-"
            record("key "..prefix..direction)
            key(prefix..direction,"down")
            if yes(3) then key(prefix..direction,"repeat") end
            key(prefix..direction,"up")
        elseif r==12 then
            local direction=yes(2) and "up" or "down";record("wheel "..direction.." "..pointer_target())
            key(menu_open() and "neon-menu-wheel-"..direction or "neon-search-wheel-"..direction)
        elseif r==13 then
            record("escape")
            if locked() then
                key("neon-release-lock","down");if yes(2) then advance(.8) end;key("neon-release-lock","up")
            elseif menu_open() then key("neon-menu-esc","down");key("neon-menu-esc","up")
            elseif search_open() then key("neon-search-esc","down");key("neon-search-esc","up")
            elseif Pages.input_active() then Pages.cancel_input() end
        elseif r==14 then
            local c=pick(chars);record("unicode "..c)
            key(menu_open() and "neon-menu-typeahead" or "neon-search-unicode","press",c)
            counters.typed=counters.typed+1
        elseif r==15 then record("search toggle");call("neon-sub-search-toggle");counters.searches=counters.searches+1
        elseif r==16 then record("search slot/backspace");key(yes(2) and "neon-search-slot" or "neon-search-bs")
        elseif r==17 then local d=pick(dims);w,h=d[1],d[2];record("resize "..w.."x"..h);observers["osd-dimensions"]("osd-dimensions")
        elseif r==18 then local dt=random(40)/100;record("advance "..dt);advance(dt)
        elseif r==19 then record("track changes");mutate_tracks()
        elseif r==20 then record("playlist change");mutate_playlist()
        elseif r==21 then record("history change");publish_history()
        elseif r==22 then
            local prior=telemetry()
            record("stale telemetry");publish_state(true);drain()
            if prior and prior.generation==generation and prior.revision>=revision-1 then want(telemetry()==prior,"stale telemetry replaced authoritative model") end
        elseif r==23 then record("fresh telemetry");publish_state(false)
        elseif r==24 then reply(yes(2))
        elseif r==25 then record("file transition");transition(yes(2))
        elseif r==26 then record("lock toggle");call("neon-lock-controls");counters.locks=counters.locks+1
        elseif r==27 then record("focus change");set("focused",yes(2))
        elseif r==28 then
            local p=active_picker
            if p then
                record("close input");active_picker=nil;set("user-data/mpv/console/open",false);if p.closed then p.closed() end
                stale_picker=p
            else
                record("open input via root menu")
                if not locked() then
                    if menu_open() then for _=1,8 do if menu_open() then key("neon-menu-esc","press") end end end
                    if search_open() then key("neon-search-esc","press") end
                    Pages.open_input("get",{prompt="Synthetic",submit=function() command("loadfile","/synthetic/input.mkv") end})
                end
            end
        elseif r==29 then
            record("stale picker submit")
            if stale_picker and stale_picker.submit then
                local before=#intents;stale_picker.submit("stale")
                want(#intents==before,"cancelled picker submitted stale action")
                counters.stale_picker=counters.stale_picker+1;stale_picker=nil
            end
        elseif r==30 then record("volume/speed");set("volume",random(130));set("speed",pick({.5,1,1.25,2}))
        elseif r==31 then record("late finder reply");set("user-data/neon/finder",{generation=generation-1,request=1,items={"stale"}})
        else
            record("unchanged resize")
            observers["osd-dimensions"]("osd-dimensions")
        end
    end
    -- Keep direct picker opens inside normal exclusive modal handoff.
    -- A fresh session begins with authoritative native generation/catalog.
    publish_state(false);publish_history();drain()
    collectgarbage("collect")
    local heap_start=collectgarbage("count")
    local heap_peak=heap_start
    for step=1,steps do
        step_no=step;per_step_updates,per_step_callbacks=0,0;intents={}
        operation();drain()
        invariant()
        if step%1000==0 then
            collectgarbage("collect")
            heap_peak=math.max(heap_peak,collectgarbage("count"))
        end
    end
    -- Quiesce all transient surfaces and callbacks, then prove the ownership
    -- lease and popup/lock/search keys do not survive the session.
    step_no=steps+1;intents={};per_step_updates,per_step_callbacks=0,0
    if locked() then call("neon-lock-controls") end
    Pages.cancel_input();Pages.cancel_find()
    for _=1,10 do if menu_open() then key("neon-menu-esc","press") end end
    if search_open() then key("neon-search-esc","press") end
    transition(true);publish_history();drain()
    -- A randomly armed session sleep timer is intentionally persistent
    -- across file/idle transitions. Cancel it through the same public menu
    -- action before asserting *all* timers have been released; do not
    -- exempt its callbacks or treat a scheduled pause as a transient leak.
    local sleep=Pages.build_page("sleep_timer",telemetry())
    local cancel=sleep.items[#sleep.items]
    local cancel_label=require("neon_i18n")("Cancel timer")
    if cancel and cancel.label==cancel_label then
        record("cleanup cancel sleep timer")
        want(type(cancel.action)=="function","armed sleep timer has no cancel action")
        cancel.action();drain()
        sleep=Pages.build_page("sleep_timer",telemetry())
        want(sleep.items[#sleep.items].label~=cancel_label,"explicit sleep timer cancellation failed")
    end
    advance(70);drain()
    invariant()
    want(not menu_open() and not search_open() and not locked() and not Pages.input_active(),"terminal modal not released")
    for keyname in pairs(keys) do
        want(not keyname:match("^neon%-menu%-") and not keyname:match("^neon%-search%-") and not keyname:match("^neon%-input%-guard%-"),"modal binding leaked after settle: "..keyname)
    end
    local pending=0
    for _,timer in pairs(timers) do
        pending=pending+1
        local source=debug.getinfo(timer.callback,"S")
        io.stderr:write("UI_STRESS_TIMER_PENDING ",source.short_src,":",source.linedefined,
            " remaining=",timer.at-now," interval=",tostring(timer.interval),"\n")
    end
    want(pending==0,"transient timers leaked after settle: "..pending)
    collectgarbage("collect")
    local heap_end=collectgarbage("count")
    want(heap_peak-heap_start<32768 and heap_end-heap_start<16384,"mock live heap grew beyond bounded caches")
    print(string.format("UI_STRESS_OK seed=%d steps=%d commands=%d overlay_updates=%d updates_per_step=%d renders=%d callbacks=%d callback_burst=%d max_timers=%d max_keys=%d geometry=%d stale_replies=%d disabled_clicks=%d stale_picker=%d transitions=%d track_changes=%d history_changes=%d heap_start_kib=%.0f heap_end_kib=%.0f heap_peak_kib=%.0f",
        seed,steps,counters.commands,counters.updates,counters.max_updates_per_step,counters.rendered,counters.callbacks,counters.max_callbacks_per_step,
        counters.max_timers,counters.max_keys,counters.geometry_checks,counters.stale_replies,counters.disabled_clicks,counters.stale_picker,
        counters.transitions,counters.track_changes,counters.history_changes,heap_start,heap_end,heap_peak))
end

for _,seed in ipairs(seeds) do
    local ok,err=xpcall(function() run(seed) end,debug.traceback)
    if not ok then
        io.stderr:write("UI_STRESS_EXCEPTION seed=",seed," ",tostring(err),"\n")
        if trace then trace:close() end
        os.exit(1)
    end
end
if trace then trace:close() end
