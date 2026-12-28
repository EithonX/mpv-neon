local mp = require "mp"
local R = require "renderer"
local T = require "neon_i18n"

local M = {}

local function format_time(sec)
    if type(sec) ~= "number" or sec ~= sec or sec < 0 or sec == math.huge then
        return "00:00"
    end
    local total = math.floor(sec)
    local h = math.floor(total / 3600)
    local m = math.floor((total % 3600) / 60)
    local s = total % 60
    if h > 0 then
        return string.format("%02d:%02d:%02d", h, m, s)
    end
    return string.format("%02d:%02d", m, s)
end

local function current_track_label(kind, prop)
    local cur = mp.get_property_number(prop, 0)
    for _,t in ipairs(mp.get_property_native("track-list") or {}) do
        if t.type==kind and t.id==cur then
            return R.language_name(t.lang) or string.format(T("Track %d"),t.id)
        end
    end
    return T("Off")
end

local function root_subtitle_label()
    local primary=mp.get_property_number("sid",0)>0 and mp.get_property_bool("sub-visibility",true)
        and current_track_label("sub","sid") or nil
    local secondary=mp.get_property_number("secondary-sid",0)>0 and mp.get_property_bool("secondary-sub-visibility",true)
        and current_track_label("sub","secondary-sid") or nil
    if primary and secondary then
        return primary==secondary and (primary.." · "..T("Dual")) or (primary.." + "..secondary)
    end
    return primary or secondary or T("Off")
end

local function open_preferences(page)
    mp.commandv("script-message", "neon-open-settings", page or "playback")
end

local function moments_data(state)
    if not state then return end
    local raw=mp.get_property_native("user-data/neon/moments")
    if type(raw)~="string" then return end
    local ok,data=pcall(require("mp.utils").parse_json,raw)
    if not ok or type(data)~="table" or data.generation~=state.generation then return end
    if data.status=="ready" then
        local editions=mp.get_property_native("edition-list")
        local count=type(editions)=="table" and #editions or nil
        local current=count==0 and 0 or mp.get_property_number("current-edition")
        local duration=mp.get_property_number("duration")
        if count~=data.editions or current~=data.edition or not duration
            or math.floor(duration*1000+0.5)~=data.duration_ms then
            return {status="unavailable",error="Media changed · Reload file"}
        end
        if type(data.items)~="table" or type(data.revision)~="string" then return end
    end
    return data
end

local function watched(...)
    local result={}
    for _,name in ipairs({...}) do result[name]=true end
    return result
end

local root_changes=watched("idle","playlist","playlist-pos","playlist-playing-pos","chapter-list","chapter",
    "track-list","aid","sid","secondary-sid","sub-visibility","secondary-sub-visibility","vid","current-tracks/video","speed","edition-list","current-edition","duration","path","user-data/neon/moments")
local function root_state_key(state)
    return state and (state.shader_mode or true) or false
end

local function picture_mode_label(state)
    local modes = {auto=T("Automatic"), purist="Purist", anime=T("Anime"), cinema=T("Cinema")}
    return state and modes[state.shader_mode] or T("Unavailable")
end

local function build_root(state)
    if mp.get_property_bool("idle-active") then
        local items = {
            {label=T("Open file"),action=function() M.open_file() end},
            {label=T("Open from clipboard"),action=function() M.open_clipboard() end},
            {label=T("Playlist"),submenu="playlist"},
            {label=T("Window"),submenu="window"},
            {label=T("Tools"),submenu="tools"},
            {label=T("Settings"),disabled=not state,action=function() open_preferences() end},
            {kind="separator"},
            {label=T("Quit"),action=function() mp.commandv("quit") end},
        }
        return {width=320,items=items,changes=root_changes,state_key=root_state_key}
    end
    local playlist_count = mp.get_property_number("playlist-count",0)
    local chapters = mp.get_property_native("chapter-list") or {}
    local chapter = mp.get_property_number("chapter", -1)
    local chapter_value = nil
    if chapters[chapter + 1] then
        chapter_value = string.format("%d/%d", chapter + 1, #chapters)
    end
    local saved = moments_data(state)
    local page = {
        title = nil,
        width = 370,
        changes = root_changes,
        state_key = root_state_key,
        items = {
            { label = T("Playlist"), value = tostring(playlist_count), submenu = "playlist" },
            { label = T("Chapters"), value = chapter_value, submenu = "chapters" },
            { label = T("Saved moments"), value = saved and saved.status=="ready" and tostring(#saved.items) or nil,
                submenu = "moments" },
            { label = T("Audio"), value = current_track_label("audio", "aid"), submenu = "audio" },
            { label = T("Subtitles"), value = root_subtitle_label(), submenu = "subtitles" },
            { label = T("Video"), value = picture_mode_label(state), submenu = "video" },
            { label = T("Playback"), value = string.format("%.2fx", mp.get_property_number("speed", 1.0)), submenu = "playback" },
            { label = T("Window"), submenu = "window" },
            { label = T("Tools"), submenu = "tools" },
            { label = T("Settings"), disabled = not state, action = function() open_preferences() end },
            { kind = "separator" },
            { label = T("Lock controls"), disabled = mp.get_property_bool("idle-active"), action = function() mp.commandv("script-message", "neon-lock-controls") end },
            { label = T("Quit"), action = function() mp.commandv("quit") end },
        },
    }
    local video = mp.get_property_native("current-tracks/video")
    local audio_only = mp.get_property("vid")=="no" and mp.get_property_number("aid",0)>0
    if (audio_only or (video and video.albumart)) and #(mp.get_property_native("edition-list") or {})<2 then
        for i,item in ipairs(page.items) do
            if item.submenu=="video" then table.remove(page.items,i); break end
        end
    end
    return page
end

local has_input, input = pcall(require, "mp.input")
local active_input
local finder_sequence, pending_finder, online_view = 0, nil, nil

function M.input_active()
    return active_input ~= nil
end

local function input_changed()
    if M.on_input_change then M.on_input_change() end
end

function M.cancel_input()
    if not active_input then return end
    local current = active_input
    active_input = nil
    if input.terminate then input.terminate() end
    if current.cancel then current.cancel() end
    input_changed()
end

function M.open_input(kind, options)
    if not has_input then return false end
    M.cancel_input()
    local ticket = {cancel=options.cancel}
    active_input = ticket
    local submit, closed = options.submit, options.closed
    options.cancel = nil
    options.submit = function(...)
        if active_input ~= ticket then return end
        active_input = nil
        if submit then submit(...) end
        input_changed()
    end
    options.closed = function(...)
        if active_input ~= ticket then return end
        active_input = nil
        if ticket.cancel then ticket.cancel() end
        if closed then closed(...) end
        input_changed()
    end
    input[kind](options)
    input_changed()
    return true
end

function M.cancel_find(keep_online)
    local pending = pending_finder
    if keep_online and online_view then return end
    pending_finder, online_view = nil, nil
    if pending then
        mp.commandv("script-message", "neon-find-cancel", pending.ticket)
    end
end

function M.finder_update(data)
    local pending = pending_finder
    if not pending or not pending.online or data.ui_ticket ~= pending.ticket
        or data.generation ~= pending.generation or data.slot ~= pending.slot
        or type(data.request) ~= "number" or data.request < 0 or data.request % 1 ~= 0 then return false end
    if online_view and ((online_view.request and data.request < online_view.request)
        or (online_view.awaiting and data.request <= online_view.awaiting
            and not (type(data.outcome)=="table" and data.outcome.invalidated==true))) then return false end
    local view = {generation=pending.generation,slot=pending.slot,request=data.request,
        ticket=pending.ticket,provider=data.prompt,query=pending.query,
        focus_on_query=online_view and online_view.focus_on_query}
    if type(data.outcome) == "table" then view.outcome = data.outcome end
    if type(data.items) == "table" and #data.items > 0 and #data.items <= 40
        and type(data.commits) == "table" and #data.commits == #data.items then
        view.choices = {}
        for i,label in ipairs(data.items) do
            if type(label) ~= "string" or #label > 1024 or type(data.commits[i]) ~= "boolean" then return false end
            local info = type(data.display)=="table" and data.display[i] or nil
            view.choices[i] = {label=label,download=data.commits[i],
                release=type(info)=="table" and info.release or nil,
                role=type(info)=="table" and info.role or nil,
                fps=type(info)=="table" and info.fps or nil,
                episode=type(info)=="table" and info.episode or nil,
                title_unverified=type(info)=="table" and info.title_unverified==true}
        end
    elseif view.outcome then
        pending_finder = nil
    elseif data.phase == "titles" or data.phase == "tracks" or data.phase == "download" then
        view.phase = data.phase
    else return false end
    online_view = view
    return true
end

function M.finder_result(data)
    if not pending_finder or pending_finder.online or data.ui_ticket ~= pending_finder.ticket
        or data.generation ~= pending_finder.generation then return false end
    local pending = pending_finder
    return M.open_input("select", {
        prompt = data.episodes and T("More episodes") or data.prompt or "OpenSubtitles",
        items = data.items,
        cancel = M.cancel_find,
        submit = function(index)
            if pending_finder ~= pending then return end
            -- A final selection has been committed. Opening another menu
            -- must not cancel the subtitle download or queue append.
            if type(data.commits)=="table" and data.commits[index] then pending_finder=nil end
            mp.commandv("script-message", "neon-find", string.format("%.0f", data.generation),
                "pick", string.format("%.0f", data.request), tostring(index), pending.ticket)
        end,
    })
end

function M.open_clipboard()
    local path,reason=R.clean_clipboard_path(mp.get_property("clipboard/text"))
    if reason=="remote" then
        R.notice(T("Enter a network path explicitly"),1.8)
    elseif reason=="explicit" then
        R.notice(T("Enter the path or URL explicitly"),1.8)
    elseif reason=="invalid_file" then
        R.notice(T("Could not open file"),1.6)
    elseif path=="" then
        R.notice(T("Clipboard is empty"),1.5)
    elseif not mp.commandv("loadfile",path,"replace") then
        R.notice(T("Could not open file"),1.6)
    end
end

function M.open_file()
    if not M.open_input("get", {
        prompt=T("Open file or URL"),
        submit=function(value)
            local path,reason=R.clean_clipboard_path(value,nil,true)
            if reason=="remote" then
                R.notice(T("Enter a network path explicitly"),1.8)
            elseif path=="" and type(value)=="string" and value~="" then
                R.notice(T("Could not open file"),1.6)
            elseif path ~= "" and not mp.commandv("loadfile",path,"replace") then
                R.notice(T("Could not open file"),1.6)
            end
        end,
    }) then R.notice(T("Open from clipboard"),1.5) end
end

local function moment_command(data, action, ...)
    mp.commandv("script-message","neon-moment",string.format("%.0f",data.generation),
        action,data.revision or "",...)
end

local function moment_name(item)
    return item.label~="" and item.label or T("Moment")
end

local function moment_time(ms)
    return format_time(ms/1000)..string.format(".%d",math.floor(ms%1000/100))
end

local function moments_reason(data)
    if data and data.status=="private" then return T("Private session") end
    local reasons={
        ["Local files only"]=T("Local files only"),
        ["Seekable local files only"]=T("Seekable local files only"),
        ["Cannot verify media file"]=T("Cannot verify media file"),
        ["Media changed · Reload file"]=T("Media changed · Reload file"),
        ["Media unavailable"]=T("Media unavailable"),
        ["Duration unavailable"]=T("Duration unavailable"),
        ["Edition unavailable"]=T("Edition unavailable"),
        ["Cannot read saved moments"]=T("Cannot read saved moments"),
        ["Invalid saved moments"]=T("Invalid saved moments"),
        ["Saved moments folder unavailable"]=T("Saved moments folder unavailable"),
    }
    return data and reasons[data.error] or T("Saved moments unavailable")
end

local function moments_page(state)
    local page={title=T("Saved moments"),width=340,items={}}
    local data=moments_data(state)
    if not data or data.status~="ready" then
        page.items[1]={label=moments_reason(data),disabled=true}
        if data and data.can_refresh then
            page.items[#page.items+1]={label=T("Refresh"),action=function() moment_command(data,"refresh") end}
        end
        if data and (data.error=="Invalid saved moments" or data.error=="Cannot read saved moments") then
            page.items[#page.items+1]={label="neon moments repair",disabled=true}
        end
        return page
    end
    page.items[1]={label=T("Save current moment"),value=moment_time(math.floor(mp.get_property_number("time-pos",0)*1000)),
        action=function() moment_command(data,"add") end}
    if #data.items==0 then
        page.items[2]={label=T("No saved moments"),disabled=true}
    else
        page.items[2]={kind="separator"}
        for _,item in ipairs(data.items) do
            page.items[#page.items+1]={
                label=moment_name(item),value=moment_time(item.time_ms),
                submenu="moment:"..item.id,
            }
        end
    end
    return page
end

local function moment_page(state, id, confirm)
    local data=moments_data(state)
    if data and data.status=="ready" then
        for _,item in ipairs(data.items) do
            if item.id==id then
                local title=moment_name(item).." · "..moment_time(item.time_ms)
                if confirm then
                    return {title=title,width=320,items={
                        {label=T("Cancel"),back=true},
                        {label=T("Delete moment"),action=function()
                            moment_command(data,"delete-confirmed",id)
                        end}
                    }}
                end
                return {title=title,width=320,items={
                    {label=T("Jump to moment"),disabled=item.time_ms>=data.duration_ms,action=function() moment_command(data,"jump",id) end},
                    {label=T("Rename moment"),disabled=not has_input,action=function()
                        M.open_input("get",{
                            prompt=T("Rename moment"),default_text=moment_name(item),
                            submit=function(value) moment_command(data,"rename",id,value) end
                        })
                    end},
                    {kind="separator"},
                    {label=T("Delete moment"),submenu="moment-delete:"..id},
                }}
            end
        end
    end
    return {title=T("Saved moments"),width=320,items={
        {label=T("Saved moment unavailable"),disabled=true}
    }}
end

local function safe_label(value)
    if type(value) ~= "string" or #value > 1024 then return nil end
    local text = value:gsub("%c", " "):gsub("\226\128[\170-\174]", ""):gsub("\226\129[\166-\169]", "")
    text = text:match("^%s*(.-)%s*$")
    if text ~= "" then return text end
end

local function remote_filename(path)
    local tail = path:match("^[^?#]-://[^/?#]+(/[^?#]*)")
    local name = tail and tail:match("([^/]+)$")
    if not name or #name > 1024 then return nil end
    name = safe_label((name:gsub("%%(%x%x)", function(hex) return string.char(tonumber(hex,16)) end)))
    if not name or name:find("[/\\?#=&:%%]") or not name:lower():match("%.[a-z0-9]+$") then return nil end
    local stem, ext = name:match("^(.+)%.([^.]*)$")
    if not stem or not ({mkv=true, mp4=true, m4v=true, webm=true, mov=true, avi=true, ts=true})[ext:lower()] then
        return nil
    end
    for token in stem:gmatch("[A-Za-z0-9_%-]+") do
        if #token >= 24 then return nil end
    end
    return name
end

local function playlist_label(entry, i)
    local path = entry.filename or ""
    if not path:find("://", 1, true) then
        return safe_label(entry.title) or safe_label(path:match("([^/\\]+)$")) or ("Item " .. i)
    end
    return remote_filename(path) or ("Stream " .. i)
end

function M.display_title(path, title)
    if type(path) ~= "string" or path == "" then return "Neon" end
    if path:find("://", 1, true) then
        return remote_filename(path) or T("Stream")
    end
    local label = safe_label(title)
    if label and not label:find("://", 1, true) and not label:find("[?&][%w_%-]+=") then
        return label
    end
    return safe_label(path:match("([^/\\]+)$")) or "Neon"
end

local function add_find(items, current, prompt)
    local count=#items
    if not has_input or count < 12 then return 0 end
    local available,rows=false,{}
    for i,row in ipairs(items) do
        rows[i]=row
        if not available and not row.disabled and row.action then available=true end
    end
    if not available then return 0 end
    table.insert(items,1,{
        label=prompt,
        action=function()
            local labels,actions={},{}
            local default_item=1
            for i=1,count do
                local row=rows[i]
                if row.action and not row.disabled then
                    labels[#labels+1], actions[#actions+1]=i.."   "..row.label,row.action
                    if i<=current+1 then default_item=#labels end
                end
            end
            M.open_input("select",{
                prompt=prompt,items=labels,default_item=default_item,
                submit=function(i) if actions[i] then actions[i]() end end,
            })
        end,
    })
    return 1
end

local function play_entry(id, idx, filename)
    local list = mp.get_property_native("playlist") or {}
    if id then
        for i, entry in ipairs(list) do
            if entry.id == id then return mp.commandv("playlist-play-index", i-1) end
        end
    elseif list[idx+1] and list[idx+1].filename == filename then
        return mp.commandv("playlist-play-index", idx)
    end
    R.notice("Item no longer in playlist", 1.4)
end

local function catalog(state)
    if not state or type(state.generation) ~= "number" then return end
    local raw = mp.get_property_native("user-data/neon/catalog")
    if type(raw) ~= "string" or raw == "" then return end
    local ok, data = pcall(require("mp.utils").parse_json, raw)
    if ok and type(data) == "table" and data.generation == state.generation
        and type(data.tracks) == "table" then return data end
end

local function discover(generation, kind, value, slot)
    M.cancel_find()
    finder_sequence = finder_sequence + 1
    local online = kind ~= "local" and kind ~= "episodes"
    pending_finder = {ticket=tostring(finder_sequence), generation=generation, online=online,
        query=value, slot=slot}
    if online then
        online_view = {generation=generation,slot=slot,ticket=pending_finder.ticket,phase="titles",query=value,focus_on_query=true}
    end
    mp.commandv("script-message", "neon-find", string.format("%.0f", generation), kind, value or "", slot or "", pending_finder.ticket)
    if kind=="local" then pending_finder=nil end
    if online then
        mp.commandv("script-message","neon-menu-open-standalone",slot=="sid" and "sub_primary" or "sub_secondary")
    end
end

local undo, pending_clear

local function playing_position()
    return mp.get_property_number("playlist-playing-pos",-1)
end

local function queue_anchor()
    local playing,cursor=playing_position(),mp.get_property_number("playlist-pos",-1)
    if playing>=0 and playing==cursor then return playing end
    if playing<0 and mp.get_property_bool("idle-active") then return cursor end
    return -1
end

local function signature(list)
    local ids={}
    for i,e in ipairs(list) do
        if not e.id then return end
        ids[i]=tostring(e.id)
    end
    local current=list[queue_anchor()+1]
    if current then return current.id..":"..table.concat(ids,",") end
end

local function move(from,to)
    return mp.commandv("playlist-move",from-1,to>from and to or to-1)
end

local function changed()
    R.notice(T("Playlist changed"),1.4)
end

function M.reset_queue()
    undo,pending_clear,M.queue_item=nil,nil,nil
end

local function remember(change)
    change.after=signature(mp.get_property_native("playlist") or {})
    undo=change
end

local function restore_available(path)
    if type(path)~="string" or path=="" then return false end
    if path:find("://",1,true) or path=="-" then return true end
    local info=require("mp.utils").file_info(path)
    return type(info)=="table" and (info.is_file or info.is_dir)
end

function M.undo_queue()
    local list=mp.get_property_native("playlist") or {}
    local op=undo
    if not op or not op.after or op.after~=signature(list) then
        undo=nil
        return changed()
    end
    if op.from then
        if move(op.to,op.from) then undo=nil
        else R.notice(T("Could not restore playlist edit"),1.4) end
        return
    end
    for _,path in ipairs(op.paths) do
        if not restore_available(path) then
            return R.notice(T("Removed file unavailable"),1.6)
        end
    end
    undo=nil
    for i,path in ipairs(op.paths) do
        local n=#list+i
        local at=op.index+i-1
        if not mp.commandv("loadfile",path,"append") then
            if i==1 and signature(mp.get_property_native("playlist") or {})==op.after then
                undo=op
                return R.notice(T("Could not restore playlist edit"),1.4)
            end
            return R.notice(T("Playlist restore incomplete"),1.6)
        end
        local count=mp.get_property_number("playlist-count",-1)
        local id=mp.get_property_native("playlist/"..(n-1).."/id")
        if count~=n or not id or (n~=at and not move(n,at))
            or mp.get_property_native("playlist/"..(at-1).."/id")~=id then
            return R.notice(T("Playlist restore incomplete"),1.6)
        end
    end
end

local function edit(id,action,expected)
    local list=mp.get_property_native("playlist") or {}
    local pos=queue_anchor()+1
    if not expected or expected~=signature(list) then return changed() end
    local at
    for i,e in ipairs(list) do if e.id==id then at=i break end end
    if not at or at==pos or pos<=0 or queue_anchor()+1~=pos
        or mp.get_property_native("playlist/"..(at-1).."/id")~=id then return changed() end
    if action=="remove" then
        if not list[at].filename or not mp.commandv("playlist-remove",at-1) then return changed() end
        remember({index=at,paths={list[at].filename}})
    else
        local to=action=="last" and #list or (at<pos and pos or pos+1)
        if at==to then return end
        if not move(at,to) then return changed() end
        remember({from=at,to=to})
    end
end

local function clear_upcoming(expected)
    local list=mp.get_property_native("playlist") or {}
    if not expected or signature(list)~=expected then return changed() end
    local pos=queue_anchor()+1
    local paths={}
    for i=#list,pos+1,-1 do
        if pos<=0 or queue_anchor()+1~=pos or not list[i].filename
            or mp.get_property_native("playlist/"..(i-1).."/id")~=list[i].id
            or not mp.commandv("playlist-remove",i-1) then
            if #paths>0 then R.notice(T("Only some upcoming items removed"),1.6)
            else changed() end
            break
        end
        table.insert(paths,1,list[i].filename)
    end
    if #paths>0 then remember({index=#list-#paths+1,paths=paths}) end
end

local function item_page()
    local id=M.queue_item
    local list=mp.get_property_native("playlist") or {}
    local expected=signature(list)
    local pos=queue_anchor()+1
    local playing=playing_position()+1
    local items={}
    local title=T("Playlist")
    for i,e in ipairs(list) do
        if e.id==id then
            title=playlist_label(e,i)
            if i~=playing then
                items[#items+1]={label=T("Play now"),action=function() play_entry(id) end}
            end
            if not expected then
                items[#items+1]={label=T("Playlist changed"),disabled=true}
            elseif i~=pos then
                if i~=pos+1 then
                    items[#items+1]={label=T("Play next"),action=function() edit(id,"next",expected) end}
                end
                if i<#list then
                    items[#items+1]={label=T("Move to end"),action=function() edit(id,"last",expected) end}
                end
                items[#items+1]={label=T("Remove from playlist"),action=function() edit(id,"remove",expected) end}
            elseif pos<#list and #list-pos<=200 then
                items[#items+1]={label=T("Clear upcoming"),submenu="clear_upcoming",snapshot=expected}
            end
            break
        end
    end
    if undo and expected and expected==undo.after then items[#items+1]={label=T("Undo playlist edit"),action=M.undo_queue} end
    if #items==0 then items[1]={label=T("Playlist changed"),disabled=true} end
    return {title=title,items=items,width=330}
end

function M.confirm_clear(snapshot)
    pending_clear=snapshot
end

local function clear_page()
    local expected=pending_clear
    return {title=T("Clear upcoming"),width=300,items={
        {label=T("Cancel"),back=true},
        {label=T("Remove upcoming items"),action=function() clear_upcoming(expected) end}
    }}
end

local playlist_row = {__index=function(row,key)
    local value
    if key=="label" then
        value=playlist_label(row,row.index)
    elseif key=="action" then
        local id,idx,filename=row.id,row.index-1,row.filename
        value=function() play_entry(id,idx,filename) end
    end
    if value~=nil then rawset(row,key,value) end
    return value
end}

local function build_playlist(state)
    local items = {}
    local pl = mp.get_property_native("playlist") or {}
    local pos = playing_position()
    for i, entry in ipairs(pl) do
        local idx, id, filename = i-1, entry.id, entry.filename
        items[#items + 1] = setmetatable({
            id=id,index=i,filename=filename,title=entry.title,
            key = id and ("playlist:"..id) or ("playlist-index:"..i..":"..(filename or "")),
            queue_id = #pl>1 and id or nil,
            queue_title = #pl>1,
            value = #pl>1 and id and "…" or nil,
            pill = (idx == pos) and "NOW" or nil,
            pill_active = (idx == pos),
        },playlist_row)
    end
    local offset = add_find(items, pos, T("Find in playlist"))
    if #items > 0 then
        items[#items + 1] = { kind = "separator" }
    end
    if undo then
        if undo.after and signature(pl)==undo.after then
            items[#items+1]={label=T("Undo playlist edit"),action=M.undo_queue}
        else undo=nil end
    end
    local data = catalog(state)
    if #pl > 0 and pos == #pl-1 and queue_anchor()==pos and has_input and data and data.episodes then
        items[#items + 1] = {
            label = T("More episodes"), value = T("In folder"),
            action = function() discover(data.generation, "episodes") end,
        }
    end
    local loop_pl = mp.get_property("loop-playlist", "no")
    items[#items + 1] = {
        label = T("Previous Item"),
        disabled = #pl < 2 or (pos <= 0 and loop_pl == "no"),
        action = function() mp.commandv("playlist-prev", "weak") end,
    }
    items[#items + 1] = {
        label = T("Next Item"),
        disabled = #pl < 2 or (pos >= #pl-1 and loop_pl == "no"),
        action = function() mp.commandv("playlist-next", "weak") end,
    }
    items[#items + 1] = {
        label = T("Loop Playlist"), toggle = (loop_pl ~= "no"),
        pill = (loop_pl ~= "no") and "ON" or nil,
        pill_active = (loop_pl ~= "no"),
        keep_open = true,
        action = function()
            local desired=mp.get_property("loop-playlist")=="no" and "inf" or "no"
            if not mp.set_property("loop-playlist",desired) or mp.get_property("loop-playlist")~=desired then
                R.notice(T("Loop setting not applied"),1.8)
            end
        end,
    }
    items[#items + 1] = {
        label = T("Shuffle Playlist"),
        disabled = #pl < 2,
        action = function() mp.commandv("playlist-shuffle") end,
    }
    items[#items + 1] = {
        label = T("Unshuffle Playlist"),
        disabled = #pl < 2,
        action = function() mp.commandv("playlist-unshuffle") end,
    }
    return { title = T("Playlist"), focus = pos >= 0 and pos+1+offset or nil, width = 400, items = items }
end

local aniskip_labels = {
    ["Checking AniSkip"] = T("Checking AniSkip"),
    ["Skip times updated"] = T("Skip times updated"),
    ["No usable skip times"] = T("No usable skip times"),
    ["Media changed; AniSkip lookup discarded"] = T("Media changed; AniSkip lookup discarded"),
    ["AniSkip lookup busy"] = T("AniSkip lookup busy"),
    ["AniSkip lookup timed out"] = T("AniSkip lookup timed out"),
    ["Find title on AniList or enter MAL ID"] = T("Find title on AniList or enter MAL ID"),
    ["AniSkip unavailable"] = T("AniSkip unavailable"),
    ["AniSkip rate limited; try again"] = T("AniSkip rate limited; try again"),
    ["AniSkip returned invalid data"] = T("AniSkip returned invalid data"),
    ["Chapter data unavailable"] = T("Chapter data unavailable"),
    ["AniSkip lookup superseded"] = T("AniSkip lookup superseded"),
    ["AniSkip markers changed with chapter data"] = T("AniSkip markers changed with chapter data"),
    ["Invalid metadata CA bundle"] = T("Invalid metadata CA bundle"),
}

local function aniskip_row(state)
    local status = type(state)=="table" and aniskip_labels[state.aniskip_status]
    return status and {label=status, disabled=true, key="aniskip_status"} or nil
end

local skipdb_labels = {
    ["Checking SkipDB"]=T("Checking SkipDB"),
    ["SkipDB markers updated"]=T("SkipDB markers updated"),
    ["SkipDB markers updated; some omitted"]=T("SkipDB markers updated; some omitted"),
    ["SkipDB has no safe exact matches"]=T("SkipDB has no safe exact matches"),
    ["SkipDB confirms no skip segments"]=T("SkipDB confirms no skip segments"),
    ["No usable SkipDB markers"]=T("No usable SkipDB markers"),
    ["SkipDB unavailable"]=T("SkipDB unavailable"),
    ["SkipDB secure connection failed"]=T("SkipDB secure connection failed"),
    ["SkipDB access denied"]=T("SkipDB access denied"),
    ["SkipDB rate limited; try again"]=T("SkipDB rate limited; try again"),
    ["SkipDB returned invalid data"]=T("SkipDB returned invalid data"),
    ["SkipDB returned a different title or episode"]=T("SkipDB returned a different title or episode"),
    ["SkipDB lookup busy"]=T("SkipDB lookup busy"),
    ["SkipDB lookup timed out"]=T("SkipDB lookup timed out"),
    ["SkipDB lookup superseded"]=T("SkipDB lookup superseded"),
    ["SkipDB markers changed with chapter data"]=T("SkipDB markers changed with chapter data"),
    ["Media changed; SkipDB lookup discarded"]=T("Media changed; SkipDB lookup discarded"),
    ["Chapter data unavailable"]=T("Chapter data unavailable"),
    ["Invalid metadata CA bundle"]=T("Invalid metadata CA bundle"),
}

local function skipdb_row(state)
    local status = type(state)=="table" and skipdb_labels[state.skipdb_status]
    return status and {label=status,disabled=true,key="skipdb_status"} or nil
end

local segment_labels = {
    ["Skip Opening"]=T("Opening"),
    ["Skip Ending"]=T("Ending"),
    ["Skip Recap"]=T("Recap"),
    ["Skip Preview"]=T("Preview"),
}

local function segment_catalog(state)
    if type(state)~="table" or type(state.generation)~="number" then return end
    local raw = mp.get_property_native("user-data/neon/segments")
    if type(raw)~="string" or raw=="" then return end
    local ok, data = pcall(require("mp.utils").parse_json, raw)
    if not ok or type(data)~="table" or data.generation~=state.generation
        or type(data.revision)~="number" or data.revision<0 or data.revision%1~=0
        or type(data.items)~="table" or #data.items>128
        or type(data.total)~="number" or data.total<#data.items or data.total%1~=0
        or (data.chapters~="available" and data.chapters~="empty" and data.chapters~="unavailable") then return end
    for _,item in ipairs(data.items) do
        if type(item)~="table" or not segment_labels[item.label]
            or (item.source~="chapter" and item.source~="aniskip" and item.source~="skipdb")
            or type(item.skip_allowed)~="boolean"
            or (item.source=="skipdb" and (type(item.confidence)~="number"
                or not (item.confidence>=0 and item.confidence<=1)))
            or type(item.start_secs)~="number" or not (item.start_secs>=0)
            or type(item.end_secs)~="number" or not (item.end_secs>item.start_secs and item.end_secs<math.huge) then return end
    end
    return data
end

local function segment_id(data, index)
    return string.format("segment:%.0f:%.0f:%d",data.generation,data.revision,index)
end

local anilist_status = {
    ["Searching AniList"]=T("Searching AniList"),
    ["Choose the matching season or entry"]=T("Choose the matching season or entry"),
    ["No AniList titles found"]=T("No AniList titles found"),
    ["AniList rate limited; try again later"]=T("AniList rate limited; try again later"),
    ["AniList retry time unavailable"]=T("AniList retry time unavailable"),
    ["AniList access denied"]=T("AniList access denied"),
    ["AniList request failed"]=T("AniList request failed"),
    ["AniList unavailable"]=T("AniList unavailable"),
    ["AniList returned invalid data"]=T("AniList returned invalid data"),
    ["AniList search busy"]=T("AniList search busy"),
    ["AniList search timed out"]=T("AniList search timed out"),
    ["Invalid metadata CA bundle"]=T("Invalid metadata CA bundle"),
    ["Worker task failed · Try again"]=T("Worker task failed · Try again"),
}

local function anilist_catalog(generation)
    local raw=mp.get_property_native("user-data/neon/anilist")
    local ok,data=pcall(require("mp.utils").parse_json,type(raw)=="string" and raw or "")
    if not ok then return nil end
    if type(data)~="table" or data.generation~=tonumber(generation)
        or type(data.request)~="number" or type(data.candidates)~="table" then return nil end
    return data
end

local function build_anilist()
    local page={title="AniList",width=480,items={}}
    local generation=mp.get_property_native("user-data/neon/lookup")
    if not has_input or type(generation)~="string" or not generation:match("^%d+$") then
        page.items[1]={label=T("AniSkip unavailable"),disabled=true}
        return page
    end
    local data=anilist_catalog(generation)
    page.items[1]={label=T("Search anime title"),value="AniList",disabled=data and data.status=="Searching AniList",action=function()
        local hint=mp.get_property_native("user-data/neon/anilist-title-hint")
        M.open_input("get",{
            prompt=T("Title sent to AniList · edit then confirm"),
            default_text=type(hint)=="string" and hint or "",
            submit=function(title)
                if generation~=mp.get_property_native("user-data/neon/lookup") then
                    R.notice(T("Skip segments changed"),1.4)
                elseif not title:match("%S") or #title>960 then
                    R.notice(T("Enter an anime title"),1.4)
                else
                    mp.commandv("script-message","neon-anilist-search",generation,title)
                end
            end,
        })
    end}
    if not data then
        page.items[#page.items+1]={label=T("Select a season, then confirm its episode for AniSkip"),disabled=true}
        return page
    end
    if data.status then
        page.items[#page.items+1]={label=anilist_status[data.status] or T("AniList request failed"),disabled=true}
    end
    if #data.candidates>0 then page.items[#page.items+1]={kind="separator"} end
    for _,item in ipairs(data.candidates) do
        if type(item.title)=="string" and type(item.id)=="number" then
            local detail={}
            if type(item.year)=="number" then detail[#detail+1]=tostring(item.year) end
            if type(item.format)=="string" then detail[#detail+1]=item.format end
            if type(item.mal_id)~="number" then detail[#detail+1]=T("No verified MAL ID") end
            local key=string.format("anilist-entry:%.0f:%.0f:%.0f",data.generation,data.request,item.id)
            page.items[#page.items+1]={
                label=item.title, value=table.concat(detail," · "), submenu=key,key=key,
            }
        end
    end
    if data.more then page.items[#page.items+1]={label=T("More matches exist · refine the title"),disabled=true} end
    return page
end

local function build_anilist_entry(id,state)
    local generation,request,entry_id=id:match("^anilist%-entry:(%d+):(%d+):(%d+)$")
    local data=anilist_catalog(generation)
    local entry
    if data and tonumber(request)==data.request
        and generation==mp.get_property_native("user-data/neon/lookup") then
        for _,candidate in ipairs(data.candidates) do
            if candidate.id==tonumber(entry_id) then entry=candidate break end
        end
    end
    if not entry then
        return {title="AniList",width=390,items={{label=T("AniList results changed"),disabled=true}}}
    end
    local items={{label=entry.title,disabled=true}}
    if type(entry.romaji)=="string" then items[#items+1]={label=entry.romaji,disabled=true} end
    if type(entry.native)=="string" then items[#items+1]={label=entry.native,disabled=true} end
    local detail={}
    if type(entry.year)=="number" then detail[#detail+1]=tostring(entry.year) end
    if type(entry.format)=="string" then detail[#detail+1]=entry.format end
    if #detail>0 then items[#items+1]={label=table.concat(detail," · "),disabled=true} end
    items[#items+1]={label=type(entry.episodes)=="number" and string.format(T("%d episodes"),entry.episodes)
        or T("Episode count unknown"),disabled=true}
    items[#items+1]={label=type(entry.mal_id)=="number" and "MAL "..tostring(entry.mal_id)
        or T("No verified MAL ID"),disabled=true}
    local status=aniskip_row(state)
    if status then items[#items+1]=status end
    items[#items+1]={kind="separator"}
    items[#items+1]={label=T("Use this entry on AniSkip"),disabled=type(entry.mal_id)~="number",action=function()
        local current=anilist_catalog(generation)
        if not current or current.request~=data.request then
            R.notice(T("AniList results changed"),1.4)
            return
        end
        local raw_hint=mp.get_property_native("user-data/neon/aniskip-episode-hint")
        local hint_generation,episode=tostring(raw_hint or ""):match("^(%d+):(%d+)$")
        local hint=hint_generation==generation and tonumber(episode) or nil
        if hint and (hint<1 or hint>4999 or (entry.episodes and hint>entry.episodes)) then hint=nil end
        M.open_input("get",{
            prompt=string.format(T("AniSkip · episode of %s"),entry.title),
            default_text=hint and tostring(hint) or "",
            submit=function(line)
                local selected=line:match("^%s*(%d+)%s*$")
                local n=selected and tonumber(selected)
                local latest=anilist_catalog(generation)
                if generation~=mp.get_property_native("user-data/neon/lookup") or not latest or latest.request~=data.request then
                    R.notice(T("AniList results changed"),1.4)
                elseif not n or n<1 or n>4999 or (entry.episodes and n>entry.episodes) then
                    R.notice(T("Episode not in selected AniList entry"),1.8)
                else
                    mp.commandv("script-message","neon-anilist-choose",generation,tostring(data.request),tostring(entry.id),selected)
                end
            end,
        })
    end}
    return {title="AniList",width=480,items=items}
end

local function add_segment_lookups(items,state)
    local status = aniskip_row(state)
    if status then items[#items+1]=status end
    status = skipdb_row(state)
    if status then items[#items+1]=status end
    local ani = mp.get_property_native("user-data/neon/lookup")
    if has_input and type(ani)=="string" and ani:match("^%d+$") then
        items[#items+1]={label=T("Find title on AniList"),submenu="anilist",value=T("Title search")}
        items[#items+1] = {
            label=T("Find on AniSkip"),action=function()
                local raw_hint=mp.get_property_native("user-data/neon/aniskip-episode-hint")
                local generation, episode=tostring(raw_hint or ""):match("^(%d+):(%d+)$")
                local hint=generation==ani and tonumber(episode) or nil
                if hint and (hint<1 or hint>4999) then hint=nil end
                M.open_input("get",{
                    prompt=hint and string.format(T("MAL ID [episode] · detected %d"),hint) or T("MyAnimeList ID and episode  (52991  3)"),
                    submit=function(line)
                        local id, ep=line:match("^%s*(%d+)%s+(%d+)%s*$")
                        if not id and hint then
                            id=line:match("^%s*(%d+)%s*$")
                            if id then ep=tostring(hint) end
                        end
                        if ani~=mp.get_property_native("user-data/neon/lookup") then
                            R.notice(T("Skip segments changed"),1.4)
                        elseif not id or #id>8 or tonumber(id)<1 or tonumber(ep)<1 or tonumber(ep)>4999 then
                            R.notice(T("Enter an ID and episode number"),1.8)
                        else
                            mp.commandv("script-message","neon-lookup-episode",ani,id,ep)
                        end
                    end,
                })
            end,
        }
    end
    local imdb=mp.get_property_native("user-data/neon/skipdb-lookup")
    if has_input and type(imdb)=="string" and imdb:match("^%d+$") then
        items[#items+1]={
            label=T("Find on SkipDB"),value=T("ID + duration"),action=function()
                M.open_input("get",{
                    prompt=T("IMDb ID [season episode] · SkipDB"),
                    submit=function(line)
                        local id,season,episode=line:match("^%s*(tt%d+)%s+(%d+)%s+(%d+)%s*$")
                        if not id then id=line:match("^%s*(tt%d+)%s*$") end
                        if imdb~=mp.get_property_native("user-data/neon/skipdb-lookup") then
                            R.notice(T("Skip segments changed"),1.4)
                        elseif not id or #id<9 or #id>14
                            or (season and (tonumber(season)>999 or tonumber(episode)<1 or tonumber(episode)>9999)) then
                            R.notice(T("Use an IMDb ID, optionally followed by season and episode"),2)
                        elseif season then
                            mp.commandv("script-message","neon-lookup-skipdb",imdb,id,season,episode)
                        else
                            mp.commandv("script-message","neon-lookup-skipdb",imdb,id)
                        end
                    end,
                })
            end,
        }
    end
end

local function build_segments(state)
    local data = segment_catalog(state)
    local page = {title=T("Skip segments"), width=390, items={}}
    if not data then
        page.items[1] = {label=T("Skip segments unavailable"),disabled=true}
        return page
    end
    local pos = mp.get_property_number("time-pos", -1)
    for i,item in ipairs(data.items) do
        local id=segment_id(data,i-1)
        page.items[#page.items+1]={
            label=segment_labels[item.label],
            value=format_time(item.start_secs).." – "..format_time(item.end_secs),
            submenu=id, key=id, pill_active=pos>=item.start_secs and pos<item.end_secs,
        }
    end
    if #page.items==0 then
        page.items[1]={label=data.chapters=="unavailable" and T("Chapter data unavailable")
            or T("No skip segments"),disabled=true}
    elseif data.total>#data.items then
        page.items[#page.items+1]={label=string.format(T("Showing %d of %d segments"),#data.items,data.total),disabled=true}
    end
    if #page.items>0 then page.items[#page.items+1]={kind="separator"} end
    add_segment_lookups(page.items,state)
    if page.items[#page.items].kind=="separator" then table.remove(page.items) end
    return page
end

local function build_segment_detail(id,state)
    local data = segment_catalog(state)
    local generation, revision, index = id:match("^segment:(%d+):(%d+):(%d+)$")
    index=tonumber(index)
    local item = data and index and tonumber(generation)==data.generation and tonumber(revision)==data.revision
        and data.items[index+1]
    if not item then
        return {title=T("Skip segments"),width=320,items={{label=T("Skip segments changed"),disabled=true}}}
    end
    local seekable=mp.get_property_bool("seekable")
    local duration=mp.get_property_number("duration",0)
    local function jump(edge)
        mp.commandv("script-message","neon-segment-jump",generation,revision,tostring(index),edge)
    end
    local source = item.source=="chapter" and T("Chapter data")
        or (item.source=="skipdb" and "SkipDB" or "AniSkip")
    local items={
        {label=T("Source"),value=source,disabled=true},
        {label=T("Start"),value=format_time(item.start_secs),disabled=true},
        {label=T("End"),value=format_time(item.end_secs),disabled=true},
    }
    if item.source=="skipdb" then
        items[#items+1]={label=T("Duration match"),value=T("Exact"),disabled=true}
        items[#items+1]={label=T("Provider confidence"),value=string.format("%.0f%%",item.confidence*100),disabled=true}
    end
    if not item.skip_allowed then
        items[#items+1]={label=T("Ends near end of media"),disabled=true}
    end
    items[#items+1]={kind="separator"}
    items[#items+1]={label=T("Go to start"),disabled=not seekable,action=function() jump("start") end}
    items[#items+1]={label=T("Skip to end"),disabled=not seekable or not item.skip_allowed
        or item.end_secs>=duration,action=function() jump("end") end}
    return {title=segment_labels[item.label],width=380,items=items}
end

local chapter_changes=watched("chapter-list","chapter","playlist","playlist-playing-pos","path","user-data/neon/segments")
local function chapter_state_key(state)
    return state and state.generation or false
end

local chapter_row={__index=function(row,key)
    local value
    if key=="label" then value=safe_label(row.title) or ("Chapter "..row.index)
    elseif key=="value" then value=format_time(row.time)
    elseif key=="action" then
        local idx,time,title,entry_id=row.index-1,row.time,row.title,row.entry_id
        value=function()
            local pos=playing_position()
            local now=(mp.get_property_native("chapter-list") or {})[idx+1]
            if mp.get_property_number("playlist/"..pos.."/id",-1)==entry_id
                and now and now.time==time and now.title==title then
                mp.set_property_number("chapter",idx)
            else
                R.notice(T("Chapters changed"),1.4)
            end
        end
    end
    if value~=nil then rawset(row,key,value) end
    return value
end}

local function build_chapters(state)
    local items = {}
    local chaps = mp.get_property_native("chapter-list") or {}
    local cur = mp.get_property_number("chapter", -1)
    local entry = playing_position()
    local entry_id = mp.get_property_number("playlist/" .. entry .. "/id", -1)
    for i,ch in ipairs(chaps) do
        local active=i-1==cur
        items[i]=setmetatable({
            index=i,time=ch.time,title=ch.title,entry_id=entry_id,
            key="chapter:"..i..":"..tostring(ch.time),
            pill=active and "NOW" or nil,pill_active=active,
        },chapter_row)
    end
    if #items == 0 then
        items[#items + 1] = { label = T("No chapters"), disabled = true }
    end
    local offset = add_find(items, cur, T("Find chapter"))
    local segments=segment_catalog(state)
    if segments then
        table.insert(items,1,{label=T("Skip segments"),value=tostring(segments.total),submenu="segments"})
        offset=offset+1
    end
    return { title = T("Chapters"), focus = cur >= 0 and cur+1+offset or nil, width = 390, items = items,
        changes=chapter_changes,state_key=chapter_state_key }
end

local function device_present(devices, name)
    if type(devices) ~= "table" then return false end
    for _, device in ipairs(devices) do
        if device.name == name then return true end
    end
    return false
end

local exclusive, output_epoch = nil, 0
local drivers = {wasapi=true, coreaudio=true, pipewire=true, audiounit=true}

local function pcm_route()
    local driver = mp.get_property("current-ao")
    local fmt = mp.get_property("audio-out-params/format", "")
    if drivers[driver] and fmt ~= "" and not fmt:lower():match("^spdif")
        and mp.get_property_number("audio-out-params/samplerate",0) > 0
        and mp.get_property_number("aid",0) > 0 then return driver end
end

function M.reset_output()
    output_epoch = output_epoch + 1
    if not exclusive then return end
    exclusive = nil
    if mp.get_property_bool("audio-exclusive") then mp.set_property_bool("audio-exclusive",false) end
end

local function output_mode(items, device)
    if exclusive then
        items[#items+1] = {label=T("Return to shared output"), action=function()
            mp.set_property_bool("pause",true)
            M.reset_output()
        end}
        return
    end
    local driver = pcm_route()
    if not driver or not has_input or mp.get_property_bool("audio-exclusive")
        or mp.get_property_bool("option-info/audio-exclusive/set-from-commandline")
        or mp.get_property_bool("option-info/audio-exclusive/set-locally") then return end
    local epoch, aid = output_epoch, mp.get_property_number("aid")
    local function same_route()
        return device == mp.get_property("audio-device","auto") and epoch == output_epoch
    end
    items[#items+1] = {label=T("Request exclusive output"), action=function()
        M.open_input("select", {
            prompt=T("Exclusive output may silence other apps"),
            items={T("Keep shared output"),T("Request exclusive output")},
            submit=function(index)
                if index ~= 2 or not same_route() or exclusive or pcm_route() ~= driver
                    or aid ~= mp.get_property_number("aid") or mp.get_property_bool("audio-exclusive") then return end
                mp.set_property_bool("pause",true)
                if not mp.get_property_bool("pause") then return end
                exclusive = epoch
                mp.set_property_bool("audio-exclusive",true)
                mp.add_timeout(1.5,function()
                    if exclusive ~= epoch then return end
                    if same_route() and pcm_route() == driver and mp.get_property_bool("audio-exclusive") then return end
                    local restore = same_route() and mp.get_property("aid") == "no"
                    M.reset_output()
                    if restore then mp.set_property_number("aid",aid) end
                    R.notice(T("Exclusive output unavailable"),1.8)
                end)
            end,
        })
    end}
end

local function request_device(name)
    if name == mp.get_property("audio-device","auto") then return end
    if name ~= "auto" and not device_present(mp.get_property_native("audio-device-list"),name) then
        R.notice("Device unavailable",1.5)
        return
    end
    if mp.get_property_number("aid") then mp.set_property_bool("pause",true) end
    M.reset_output()
    local ok = mp.set_property("audio-device",name)
    if not ok then R.notice("Could not switch output",1.6) end
end

local selected_device
mp.observe_property("audio-device-list","native",function(_,devices)
    local name = mp.get_property("audio-device","auto")
    if name=="auto" or not devices then selected_device=nil return end
    if device_present(devices,name) then
        selected_device=name
    elseif name==selected_device then
        selected_device=nil
        M.reset_output()
        if mp.get_property_number("aid") and not mp.get_property_bool("idle-active") then
            mp.set_property_bool("pause",true)
            R.notice("Audio device disconnected",2)
        end
    end
end)
mp.observe_property("audio-device","string",function(_,name)
    selected_device=nil
    if name and name~="auto" and device_present(mp.get_property_native("audio-device-list"),name) then
        selected_device=name
    end
end)

local function build_audio_devices()
    local items = {}
    local devices = mp.get_property_native("audio-device-list") or {}
    local cur = mp.get_property("audio-device", "auto")
    for _, dev in ipairs(devices) do
        local active = (dev.name == cur)
        items[#items + 1] = {
            label = (dev.description and dev.description ~= "") and dev.description or dev.name,
            key = "device:"..dev.name,
            pill = active and "SET" or nil,
            pill_active = active,
            action = function() request_device(dev.name) end,
        }
    end
    if not device_present(devices,"auto") then
        table.insert(items,1,{label=T("Auto"),pill=cur=="auto" and "ON" or nil, pill_active=cur=="auto",
            action=function() request_device("auto") end})
    end
    output_mode(items,cur)
    return { title = T("Output device"), width = 390, items = items }
end

local function acoustic_label(mode)
    return ({reference=T("Reference"),night=T("Night Cinema"),headphones=T("Headphone Crossfeed")})[mode]
end

local function acoustic_detail(state,mode)
    if not state then return nil end
    local status=state.acoustics_status
    if state.acoustics==mode then
        if status=="custom" then return T("Custom settings") end
        if status=="suspended" then
            return state.audio_path=="passthrough_requested" and T("Passthrough requested") or T("Passthrough")
        end
        if status=="restore_incomplete" then return T("Restore incomplete") end
        if status=="failed" then return T("Not applied") end
        if status=="waiting" then return T("Waiting") end
        if status=="unavailable" then return T("Unavailable") end
    end
    if state.acoustics_applied==mode and status~=nil then
        return mode=="reference" and T("No Neon filter") or T("Filter initialized")
    end
    if state.acoustics_configured==mode or (status==nil and state.acoustics_applied==mode) then
        return mode=="reference" and T("No Neon filter") or T("Configured")
    end
    if state.acoustics==mode then return T("Not applied") end
end

local function acoustic_summary(state)
    if not state then return T("Unavailable") end
    local name=acoustic_label(state.acoustics) or T("Unavailable")
    local detail=acoustic_detail(state,state.acoustics)
    if detail and detail~=T("No Neon filter") and detail~=T("Filter initialized") then
        return name.." · "..detail
    end
    return name
end

local function build_acoustics(state)
    local items={}
    for _,mode in ipairs({"reference","night","headphones"}) do
        local selected=state and state.acoustics==mode
        items[#items+1]={
            label=acoustic_label(mode),key="acoustics:"..mode,
            pill=selected and "SET" or nil,pill_active=selected,
            value=acoustic_detail(state,mode),disabled=not state,keep_open=true,
            action=function() mp.commandv("script-message","neon-set-acoustics",mode) end,
        }
    end
    return {title=T("Acoustics"),width=390,items=items}
end

local function continuity_data(state)
    if type(state)=="table" and type(state.generation)=="number" and type(state.track_continuity)=="table"
        and not state.config_error then return state.track_continuity end
end

local seek_context, same_media

local function continuity_ready(state)
    if mp.get_property_bool("idle-active") or not catalog(state) then return end
    local identity=seek_context(state)
    if not identity then return end
    return continuity_data(state),identity
end

local function continuity_row(state)
    local data=continuity_ready(state)
    return {label=T("Track continuity"),submenu="track_continuity",disabled=not data,
        value=data and (data.scope=="playlist" and T("Playlist") or T("Same series")) or T("Unavailable")}
end

local function build_track_continuity(state)
    local data,identity=continuity_ready(state)
    if not data then return {title=T("Track continuity"),width=360,items={{label=T("Unavailable"),disabled=true}}} end
    local statuses={
        automatic=T("Automatic"),manual=T("Manual"),carried=T("Remembered"),
        unavailable=T("Unavailable · defaults"),ambiguous=T("Ambiguous · defaults"),
        explicit=T("mpv override"),failed=T("Not applied"),
    }
    local generation=string.format("%.0f",state.generation)
    local function current()
        if not mp.get_property_bool("idle-active") and same_media(identity) and catalog(state) then return true end
        R.notice(T("Playback changed"),1.6)
        return false
    end
    local playlist=data.scope=="playlist"
    return {title=T("Track continuity"),width=410,items={
        {label=T("Audio"),value=statuses[data.audio] or T("Unavailable"),disabled=true},
        {label=T("Primary Track"),value=statuses[data.primary] or T("Unavailable"),disabled=true},
        {label=T("Secondary Track"),value=statuses[data.secondary] or T("Unavailable"),disabled=true},
        {kind="separator"},
        {label=T("Keep choices for playlist"),value=playlist and T("Playlist") or T("Same series"),
            toggle=playlist,pill=playlist and "ON" or "OFF",pill_active=playlist,keep_open=true,
            action=function() if current() then mp.commandv("script-message","neon-track-scope",playlist and "series" or "playlist",generation) end end},
        {label=T("Use defaults"),action=function() if current() then mp.commandv("script-message","neon-track-defaults",generation) end end},
    }}
end

local function local_timing_value(key,value)
    if type(value)~="number" or value~=value or math.abs(value)>3600
        or mp.get_property_bool("idle-active") then return false end
    local ok=mp.set_property_number("file-local-options/"..key,value)
    local actual=mp.get_property_number(key)
    return ok and type(actual)=="number" and math.abs(actual-value)<.001
end

local function timing_context()
    local path=mp.get_property("path","")
    local pos=mp.get_property_number("playlist-playing-pos",-1)
    local id=pos>=0 and mp.get_property_native("playlist/"..pos.."/id") or nil
    return tostring(id or "").."\0"..path.."\0"..tostring(mp.get_property_number("current-edition") or "")
end

local function timing_track(slot)
    local id=mp.get_property_number(slot,0)
    if type(id)~="number" or id<=0 then return end
    for _,track in ipairs(mp.get_property_native("track-list") or {}) do
        if track.type==(slot=="aid" and "audio" or "sub") and track.id==id then
            return table.concat({tostring(id),tostring(track["external-filename"] or ""),
                tostring(track["ff-index"] or ""),tostring(track.codec or "")},"\0")
        end
    end
end

local selection_fields={"type","id","lang","title","codec","external","external-filename",
    "ff-index","src-id","forced","hearing-impaired","visual-impaired","commentary","default","original",
    "demux-channel-count","demux-samplerate"}

local function track_choice(track)
    local identity,parts={},{}
    for _,field in ipairs(selection_fields) do
        local value=track[field]
        identity[field]=value
        local text=tostring(value)
        parts[#parts+1]=type(value)..":"..#text..":"..text
    end
    return identity,table.concat(parts,";")
end

local function current_choice(identity)
    for _,track in ipairs(mp.get_property_native("track-list") or {}) do
        if track.type==identity.type and track.id==identity.id then
            for _,field in ipairs(selection_fields) do
                if track[field]~=identity[field] then return false end
            end
            return true
        end
    end
    return false
end

local function choose_track(identity,context,select)
    if timing_context()~=context or not current_choice(identity) then
        R.notice(identity.type=="sub" and T("Subtitle track changed") or T("Playback changed"),1.6)
        return
    end
    local raw=require("mp.utils").format_json(identity)
    if type(raw)~="string" or raw=="" then
        R.notice(T("Playback changed"),1.6)
        return
    end
    select(identity.id,raw)
end

local audio_timing

local function reconcile_audio_timing()
    local change=audio_timing
    if not change then return end
    local context=timing_context()
    if change.context~=context or timing_track("aid")~=change.track then
        audio_timing=nil
        if change.context==context and mp.get_property_number("audio-delay")==change.applied
            and not local_timing_value("audio-delay",change.origin) then
            R.notice(T("Timing not applied"),1.8)
        end
    end
end

function M.adjust_audio_delay(delta,absolute)
    reconcile_audio_timing()
    local before=mp.get_property_number("audio-delay")
    if type(before)~="number" or type(delta)~="number" then return false end
    local target=absolute and delta or before+delta
    local context,track=timing_context(),timing_track("aid")
    if not track then return absolute and local_timing_value("audio-delay",target) or false end
    if math.abs(target-before)<.0001 then return true end
    if not local_timing_value("audio-delay",target) then return false end
    local change=audio_timing
    local origin=change and change.context==context and change.track==track
        and change.applied==before and change.origin or before
    audio_timing={context=context,track=track,origin=origin,applied=mp.get_property_number("audio-delay",before)}
    return true
end

local function volume_slider_state()
    local volume=mp.get_property_number("volume",70)
    if volume~=volume or volume==math.huge or volume==-math.huge then volume=0 end
    local maximum=mp.get_property_number("volume-max",200)
    if maximum~=maximum or maximum<1 or maximum==math.huge then maximum=200 end
    return volume,maximum,math.max(0,math.min(1,volume/maximum)),
        tostring(math.floor(volume+.5)).."%"
end

-- Audio's volume observer only needs a fresh model when this row changes.
-- Other pages (including Session) still own their independent volume updates.
function M.volume_row_current(item)
    local _,maximum,fraction,label=volume_slider_state()
    return item and item.key=="audio:volume" and item.slider_value==fraction
        and item.slider_step==5/maximum and item.value==label
end

local function build_audio(state)
    local items = {}
    local tracks = mp.get_property_native("track-list") or {}
    local aid = tonumber((mp.get_property_number("aid", 0))) or 0
    local context=timing_context()
    local function select_audio(id,identity)
        if continuity_data(state) then
            if identity then
                mp.commandv("script-message","neon-select-audio",tostring(id),string.format("%.0f",state.generation),identity)
            else
                mp.commandv("script-message","neon-select-audio",tostring(id),string.format("%.0f",state.generation))
            end
        else
            mp.set_property("aid",id==0 and "no" or tostring(id))
        end
    end
    for _, t in ipairs(tracks) do
        if t.type == "audio" then
            local lang=R.language_name(t.lang)
            local title=safe_label(t.title)
            if title and title:find("://",1,true) then title=nil end
            local label=lang or title or string.format(T("Track %d"),t.id)
            if lang and title and title:lower()~=lang:lower() then
                label=title:lower():find(lang:lower(),1,true) and title or (lang.." · "..title)
            end
            local active = (t.id == aid)
            local meta = {}
            if t.codec and t.codec ~= "" then meta[#meta + 1] = t.codec end
            if t["demux-channel-count"] then meta[#meta + 1] = tostring(t["demux-channel-count"]) .. "ch" end
            local identity,key=track_choice(t)
            items[#items + 1] = {
                label = label,
                key = "audio:"..key,
                value = (#meta > 0) and table.concat(meta, " · ") or nil,
                checked = active,
                action = function() choose_track(identity,context,select_audio) end,
            }
        end
    end
    if #items>0 then
        items[#items+1]={label=T("None"),key="audio:off",checked=mp.get_property("aid")=="no",
            action=function() select_audio(0) end}
    else
        items[#items+1]={label=T("No audio tracks"),disabled=true}
    end
    items[#items + 1] = { kind = "separator" }
    items[#items + 1] = continuity_row(state)
    items[#items + 1] = { label = T("Output Device"), submenu = "audio_devices" }
    items[#items + 1] = {
        label = T("Acoustics"),
        value = acoustic_summary(state),
        submenu = "acoustics",
    }
    local muted = mp.get_property_bool("mute", false)
    items[#items + 1] = {
        label = T("Mute"), toggle = (muted),
        pill = muted and "ON" or nil,
        pill_active = muted,
        keep_open = true,
        action = function() mp.commandv("cycle", "mute") end,
    }
    local _, volume_max, fraction, volume_label = volume_slider_state()
    items[#items + 1] = {
        kind = "slider",
        key = "audio:volume",
        label = T("Volume"),
        value = volume_label,
        slider_value = fraction,
        slider_step = 5 / volume_max,
        keep_open = true,
        on_slider = function(frac)
            local current,maximum=volume_slider_state()
            local target=math.max(0,math.min(maximum,math.floor(frac*maximum+.5)))
            if current==target then return false end
            return mp.set_property_number("volume",target)
        end,
    }
    items[#items + 1] = {
        label = T("Audio Delay +0.1s"),
        disabled=aid<=0,
        value = string.format("%.1fs", mp.get_property_number("audio-delay", 0)),
        keep_open = true,
        action = function()
            if not M.adjust_audio_delay(.1,false) then R.notice(T("Timing not applied"),1.8) end
        end,
    }
    items[#items + 1] = {
        label = T("Audio Delay -0.1s"),
        disabled=aid<=0,
        keep_open = true,
        action = function()
            if not M.adjust_audio_delay(-.1,false) then R.notice(T("Timing not applied"),1.8) end
        end,
    }
    items[#items+1]={label=T("Fine sync"),submenu="audio_sync",disabled=aid<=0}
    items[#items+1]={label=T("Signal"),submenu="audio_signal"}
    return { title = T("Audio"), width = 440, items = items }
end

local timing = {}

local anchors, correction, owned_speed = {}, nil, false
local restored_speed

local function delay_key(slot)
    return slot == "sid" and "sub-delay" or "secondary-sub-delay"
end

local function undo_correction(restore_origin)
    local c = correction
    correction = nil
    if not c or c.context~=timing_context() then return end
    if c.ratio and mp.get_property_number("sub-speed",1) == c.ratio then
        owned_speed=local_timing_value("sub-speed",1)
    elseif c.ratio then owned_speed=false end
    if mp.get_property_number(c.key,0) == c.offset then
        local target=restore_origin and c.previous and c.previous.origin or c.original
        if local_timing_value(c.key,target) and not restore_origin and c.previous then
            timing[c.slot]=c.previous
        elseif mp.get_property_number(c.key,0)~=target then
            R.notice(T("Timing not applied"),1.8)
        end
    elseif not restore_origin then
        R.notice(T("Subtitle timing changed"),1.8)
    end
end

function M.track_changed()
    reconcile_audio_timing()
    local context=timing_context()
    if restored_speed and (restored_speed.context~=context
        or restored_speed.primary~=timing_track("sid") or restored_speed.secondary~=timing_track("secondary-sid")) then
        if restored_speed.context==context and mp.get_property_number("sub-speed")==restored_speed.applied
            and not local_timing_value("sub-speed",restored_speed.before) then R.notice(T("Timing not applied"),1.8) end
        restored_speed=nil
    end
    for slot, change in pairs(timing) do
        if change.context~=context or timing_track(slot)~=change.track then
            timing[slot] = nil
            local key=delay_key(slot)
            if change.context==context and mp.get_property_number(key,0)==change.applied
                and not local_timing_value(key,change.origin) then R.notice(T("Timing not applied"),1.8) end
        end
    end
    for slot, set in pairs(anchors) do
        if set.context~=context or timing_track(slot)~=set.track then anchors[slot]=nil end
    end
    local c=correction
    if c then
        local changed=c.context~=context or timing_track(c.slot)~=c.track
        if changed or (c.ratio and mp.get_property_number("secondary-sid",0)>0) then undo_correction(changed) end
    end
end

local function speed_allowed(slot, local_text)
    return slot=="sid" and local_text and mp.get_property_number("secondary-sid",0)==0
        and not mp.get_property_bool("option-info/sub-speed/set-from-commandline")
        and (owned_speed or not mp.get_property_bool("option-info/sub-speed/set-locally"))
end

function M.mark_line(slot,id,cue,pos,local_text)
    if not has_input or id<=0 or mp.get_property_number(slot,0)~=id or not mp.get_property_bool("pause")
        or mp.get_property_bool("seeking") or not cue or not pos or not (cue>=0 and pos>=0 and math.abs(pos-cue)<=120)
        or mp.get_property_number("sub-speed",1)~=1 or mp.get_property_number("sub-fps",0)~=0
        or correction then return false end
    local key=delay_key(slot)
    local before=mp.get_property_number(key,0)
    local context,track=timing_context(),timing_track(slot)
    if not track then return false end
    local set=anchors[slot]
    if not set or set.track~=track or set.context~=context or set.before~=before or #set==3 then
        set={id=id,before=before,local_text=local_text,context=context,track=track}
        anchors[slot]=set
    end
    if #set>0 and cue-set[#set].cue<60 then
        R.notice(T("Choose a later line"),1.5)
        return true
    end
    set[#set+1]={cue=cue,delta=pos-cue}
    if #set<3 then
        R.notice(string.format(T("Sync point %d/3"),#set),1.2)
        return true
    end
    local a,b,c=set[1],set[2],set[3]
    local slope=(c.delta-a.delta)/(c.cue-a.cue)
    local offset=a.delta-slope*a.cue
    local spread=math.max(a.delta,b.delta,c.delta)-math.min(a.delta,b.delta,c.delta)
    local drift=spread>0.20
    if not drift then
        offset=(a.delta+b.delta+c.delta)/3
    elseif not (set.local_text and speed_allowed(slot,local_text)) or math.abs(slope)>0.05
        or math.abs(c.delta-a.delta)<0.35 or math.abs(offset+slope*b.cue-b.delta)>0.12 then
        anchors[slot]=nil
        R.notice(T("Inconsistent timing · unchanged"),1.8)
        return true
    end
    local ratio=1+slope
    local action=drift and string.format(T("Adjust drift · %.5f×"),ratio)
        or string.format(T("Apply offset · %+.0f ms"),offset*1000)
    M.open_input("select", {
        prompt=string.format("%+.0f  /  %+.0f  /  %+.0f ms",a.delta*1000,b.delta*1000,c.delta*1000),
        items={T("Keep current timing"),action},
        submit=function(index)
            if anchors[slot]~=set then return end
            anchors[slot]=nil
            if index~=2 or correction or not mp.get_property_bool("pause")
                or timing_context()~=context or timing_track(slot)~=track or mp.get_property_number(key,0)~=before
                or mp.get_property_number("sub-speed",1)~=1 or mp.get_property_number("sub-fps",0)~=0
                or (drift and not speed_allowed(slot,local_text)) then return end
            if drift then
                if not local_timing_value("sub-speed",ratio) then
                    if mp.get_property_number("sub-speed",1)~=1 then local_timing_value("sub-speed",1) end
                    R.notice(T("Timing not applied"),1.8); return
                end
                owned_speed=true
                ratio=mp.get_property_number("sub-speed",1)
            end
            local previous=timing[slot]
            correction={id=id,slot=slot,key=key,original=before,offset=offset,ratio=drift and ratio,
                context=context,track=track,previous=previous}
            timing[slot]=nil
            if not local_timing_value(key,offset) then
                correction.offset=mp.get_property_number(key,0)
                undo_correction()
                R.notice(T("Timing not applied"),1.8)
            end
        end
    })
    return true
end

function M.release_owned_timing()
    local context=timing_context()
    undo_correction(true)
    for slot,change in pairs(timing) do
        local key=delay_key(slot)
        if change.context==context and timing_track(slot)==change.track
            and mp.get_property_number(key)==change.applied
            and not local_timing_value(key,change.origin) then R.notice(T("Timing not applied"),1.8) end
    end
    if restored_speed and restored_speed.context==context
        and restored_speed.primary==timing_track("sid") and restored_speed.secondary==timing_track("secondary-sid")
        and mp.get_property_number("sub-speed")==restored_speed.applied
        and not local_timing_value("sub-speed",restored_speed.before) then R.notice(T("Timing not applied"),1.8) end
    if audio_timing and audio_timing.context==context and audio_timing.track==timing_track("aid")
        and mp.get_property_number("audio-delay")==audio_timing.applied
        and not local_timing_value("audio-delay",audio_timing.origin) then R.notice(T("Timing not applied"),1.8) end
    timing,restored_speed,audio_timing={},nil,nil
end

function M.reset_timing()
    anchors,correction,timing,owned_speed={},nil,{},false
    restored_speed,audio_timing=nil,nil
end

function M.restore_sub_speed(value)
    local before=mp.get_property_number("sub-speed")
    if type(before)~="number" or not local_timing_value("sub-speed",value) then return false end
    restored_speed={context=timing_context(),primary=timing_track("sid"),secondary=timing_track("secondary-sid"),
        before=before,applied=mp.get_property_number("sub-speed")}
    return true
end

function M.adjust_delay(slot, id, seconds)
    if id <= 0 or mp.get_property_number(slot, 0) ~= id or type(seconds)~="number"
        or seconds ~= seconds or math.abs(seconds) > 3600 then return false end
    local context,track=timing_context(),timing_track(slot)
    if not track then return false end
    local key=delay_key(slot)
    local before=mp.get_property_number(key,0)
    if math.abs(before-seconds)<.0001 then return true end
    if not local_timing_value(key,seconds) then return false end
    local applied=mp.get_property_number(key,before)
    local c=correction
    if c and c.slot==slot and c.context==context and c.track==track then
        c.offset=applied
        return true
    end
    local change=timing[slot]
    local origin=change and change.context==context and change.track==track
        and change.applied==before and change.origin or before
    timing[slot]={id=id,track=track,context=context,before=before,applied=applied,origin=origin}
    return true
end

function M.adjust_primary_delay(delta,absolute)
    local id=mp.get_property_number("sid",0)
    local before=mp.get_property_number("sub-delay")
    if id>0 and type(before)=="number" then return M.adjust_delay("sid",id,absolute and delta or before+delta) end
    return absolute and local_timing_value("sub-delay",delta) or false
end

local function display_release(release, query)
    if not release or type(query)~="string" then return release end
    local season,episode=query:upper():match("S(%d+)E(%d+)%s*|")
    if not season then return release end
    local upper=release:upper()
    local _,last,s,e=upper:find("S(%d+)E(%d+)")
    if last and tonumber(s)==tonumber(season) and tonumber(e)==tonumber(episode) then
        local tail=release:sub(last+1):gsub("^[%s%._%-]+","")
        if #tail>=3 then return tail end
    end
    return release
end

local function online_rows(items,state,prop)
    local view = online_view
    if not view or not state or view.generation ~= state.generation or view.slot ~= prop then return end
    if view.outcome then
        local outcome = view.outcome
        items[#items+1]={key="online:outcome",label=outcome.status=="track_ready" and T("Added to subtitle tracks")
            or safe_label(outcome.error) or T("Subtitle lookup failed"),disabled=true}
    end
    if view.phase then
        local message = view.phase=="download" and T("Downloading subtitle")
            or view.phase=="tracks" and T("Finding subtitles") or T("Finding titles")
        items[#items+1]={key="online:status",label=message,value=safe_label(view.provider),disabled=true}
        items[#items+1]={key="online:cancel",label=T("Cancel lookup"),keep_open=true,action=function()
            if online_view==view then M.cancel_find() end
        end}
    elseif view.choices then
        items[#items+1]={key="online:status",label=view.choices[1].download and T("Online results") or T("Choose title"),
            value=safe_label(view.provider),disabled=true}
        for i,choice in ipairs(view.choices) do
            local release = safe_label(choice.release)
            local label = display_release(release,view.query) or safe_label(choice.label)
            local role = safe_label(choice.role)
            if role=="Type unknown" then role=nil end
            local rate=type(choice.fps)=="number" and choice.fps>=10 and choice.fps<=120
                and string.format("%.3f fps",choice.fps) or nil
            local detail=role and T(role) or nil
            if choice.episode=="unverified" then
                detail=T("Episode unverified")..(detail and " · "..detail or "")
            elseif choice.episode=="metadata_match" then
                detail=T("Episode metadata match")..(detail and " · "..detail or "")
            end
            if choice.title_unverified==true then detail=T("Title unverified")..(detail and " · "..detail or "") end
            if rate then detail=detail and detail.." · "..rate or rate end
            if label then
                items[#items+1]={key="online:"..view.request..":"..i,label=label,
                    label_tail=release~=nil, value=detail,
                    keep_open=true,action=function()
                        if online_view~=view or not pending_finder or pending_finder.ticket~=view.ticket then return end
                        online_view = {generation=view.generation,slot=prop,ticket=view.ticket,query=view.query,
                            provider=view.provider,phase=choice.download and "download" or "tracks",awaiting=view.request}
                        mp.commandv("script-message","neon-find",string.format("%.0f",view.generation),
                            "pick",string.format("%.0f",view.request),tostring(i),view.ticket)
                    end}
            end
        end
        items[#items+1]={key="online:cancel",label=T("Clear results"),keep_open=true,action=function()
            if online_view==view then M.cancel_find() end
        end}
    end
end

local function redundant_subtitle_title(name,lang,raw_lang,role)
    if not name then return true end
    if name:lower()==role:lower() or (lang and name:lower()==lang:lower()) then return true end
    if not name:match("^[%w%s%p]+$") then return false end
    local allowed={subtitle=true,subtitles=true,sub=true,subs=true}
    local function add(value)
        for word in (value or ""):lower():gmatch("%w+") do allowed[word]=true end
    end
    add(lang)
    add(raw_lang)
    add(R.language_name(raw_lang,true))
    add(role)
    if role=="Dialogue" or role=="Dialogue + signs" then allowed.full=true end
    if role=="Signs / songs" or role=="Dialogue + signs" then allowed["and"]=true end
    local seen=false
    for word in name:lower():gmatch("%w+") do
        if not allowed[word] then return false end
        seen=true
    end
    return seen
end

local function build_sub_tracks(is_secondary, state)
    local data = catalog(state)
    local duplicates = {}
    local focus = 1
    local items, removals = {}, {}
    local tracks = mp.get_property_native("track-list") or {}
    local prop = is_secondary and "secondary-sid" or "sid"
    local cur = mp.get_property_number(prop, 0)
    local context=timing_context()
    local function select_track(id,identity)
        if state and type(state.generation) == "number" then
            if identity then
                mp.commandv("script-message", "neon-select-sub", prop, tostring(id), string.format("%.0f", state.generation),identity)
            else
                mp.commandv("script-message", "neon-select-sub", prop, tostring(id), string.format("%.0f", state.generation))
            end
        else
            mp.set_property(prop, id == 0 and "no" or tostring(id))
            mp.set_property_bool(is_secondary and "secondary-sub-visibility" or "sub-visibility", id ~= 0)
        end
    end
    local other = mp.get_property_number(is_secondary and "sid" or "secondary-sid", 0)
    items[#items + 1] = {
        label = T("None"),
        pill = (cur == 0) and "ON" or nil,
        pill_active = (cur == 0),
        action = function() select_track(0) end,
    }
    for _, t in ipairs(tracks) do
        if t.type == "sub" then
            local info = data and data.tracks[tostring(t.id)]
            local name = safe_label(t.title)
            if name and (name:find("://", 1, true) or name:find("[/\\]")) then name = nil end
            local lang = R.language_name(t.lang)
            local label, detail
            if info then
                lang = lang or R.language_name(info.lang)
                label = (lang and (lang .. " · ") or "") .. T(info.role)
                if name and type(info.source)=="string" and info.source~="Embedded" and info.source~="External" then
                    local prefix=info.source.." · "
                    if name:sub(1,#prefix)==prefix then
                        name=name:sub(#prefix+1)
                        for _,role in ipairs({"Dub captions · CC/SDH","Dialogue + signs","Signs / songs",
                            "CC / SDH","Dub captions","Type unknown","Commentary","Dialogue","Forced","Songs","SDH"}) do
                            local role_prefix=role.." · "
                            if name:sub(1,#role_prefix)==role_prefix then name=name:sub(#role_prefix+1); break end
                            if name==role then name=nil; break end
                        end
                    end
                end
                if name and name~="" and not redundant_subtitle_title(name,lang,t.lang or info.lang,info.role) then
                    label = label .. " · " .. name
                end
                local raw_codec = (safe_label(t.codec) or ""):lower()
                local short_codecs = {
                    hdmv_pgs_subtitle = "PGS",
                    dvd_subtitle = "VOB",
                    subrip = "SRT",
                    webvtt = "VTT",
                }
                detail = short_codecs[raw_codec] or raw_codec:upper()
                if info.source ~= "Embedded" then detail = T(info.source) end
            else
                label = lang or name or string.format(T("Subtitle %d"),t.id)
                if lang and name and name:lower()~=lang:lower() then
                    label = name:lower():find(lang:lower(),1,true) and name or (lang.." · "..name)
                end
            end
            local first = duplicates[label]
            if first then
                first.item.label = "#" .. first.id .. "  " .. label
                label = "#" .. t.id .. "  " .. label
            end
            local active = (t.id == cur)
            if active then focus = #items + 1 end
            local occupied = t.id == other
            local identity,key=track_choice(t)
            if t.external then
                local source=info and safe_label(info.source) or "External"
                local filename=type(t["external-filename"])=="string"
                    and safe_label(t["external-filename"]:match("[^/\\]+$"))
                local removal_label=label
                if not name and source=="External" and filename then
                    removal_label=removal_label.." · "..filename
                end
                removals[#removals+1]={identity=identity,
                    label="#"..t.id.."  "..removal_label.." · "..T(source)}
            end
            items[#items + 1] = {
                label = label,
                key = "subtitle:"..key,
                disabled = occupied and not (state and state.generation),
                value = occupied and (cur > 0 and T("Swap") or T("Move")) or detail,
                pill = active and "ON" or nil,
                pill_active = active,
                action = function() choose_track(identity,context,select_track) end,
            }
            if not first then duplicates[label] = { item = items[#items], id = t.id } end
        end
    end
    focus = focus + add_find(items, focus - 1, T("Filter tracks"))
    if data and has_input then
        items[#items + 1] = { kind = "separator" }
        items[#items + 1] = {
            label = T("Load subtitle file"),
            action = function()
                M.open_input("get", {
                    prompt = T("Subtitle file path"),
                    submit = function(path) discover(data.generation, "local", path, prop) end,
                })
            end,
        }
        if #removals>0 then
            items[#items+1]={label=T("Remove external subtitle"),key="subtitle:remove",
                action=function()
                    local labels={}
                    for i,entry in ipairs(removals) do labels[i]=entry.label end
                    M.open_input("select",{prompt=T("Remove from this file"),items=labels,submit=function(index)
                        local entry=removals[index]
                        if not entry then return end
                        choose_track(entry.identity,context,function(id,identity)
                            mp.commandv("script-message","neon-remove-sub",tostring(id),
                                string.format("%.0f",data.generation),identity)
                        end)
                    end})
                end}
        end
        if data.online then
            local sources, ids = {}, {}
            local function source(enabled, id, label)
                if not enabled then return end
                sources[#sources + 1], ids[#ids + 1] = label, id
            end
            source(data.stremio, "stremio", "Stremio · Cinemeta + OpenSubtitles")
            source(data.gest, "gest", "Gestdown · TV")
            source(data.keyed, "search", "OpenSubtitles · API")
            source(data.subdl, "subdl", "SubDL · API")
            local function edit(index)
                local id = ids[index]
                if not id then return end
                M.open_input("get", {
                    prompt = sources[index] .. "   " .. T("Title | language"),
                    default_text = (online_view and online_view.generation==data.generation
                        and online_view.slot==prop and safe_label(online_view.query))
                        or ((safe_label(data.hint) or "") .. " | " .. (data.language or "en")),
                    submit = function(text) discover(data.generation, id, text, prop) end,
                })
            end
            if online_view and online_view.generation==data.generation and online_view.slot==prop
                and online_view.focus_on_query then
                focus = #items + 1
                online_view.focus_on_query = false
            end
            items[#items + 1] = {
                disabled = #sources == 0,
                key = "online:find", label = T("Find subtitles"), value =
                    ((online_view and online_view.slot==prop and online_view.generation==data.generation
                        and type(online_view.query)=="string" and online_view.query:match("|%s*(%a%a)%s*$"))
                        or data.language or "en"):upper(),
                action = function()
                    if #sources == 1 then edit(1) else
                        M.open_input("select", {prompt = T("Find subtitles"), items = sources, submit = edit})
                    end
                end,
            }
        end
    end
    online_rows(items,state,prop)
    if cur > 0 then
        items[#items + 1] = { kind = "separator" }
        local prefix = is_secondary and "secondary-sub-" or "sub-"
        local delay = mp.get_property_number(prefix .. "delay", 0)
        local visible = mp.get_property_bool(prefix .. "visibility", true)
        items[#items + 1] = {
            label = T("Visible"), toggle = (visible), pill = visible and "ON" or "OFF", pill_active = visible, keep_open = true,
            action = function() mp.commandv("cycle", prefix .. "visibility") end,
        }
        if anchors[prop] then
            items[#items+1]={label=T("Clear sync points"),value=tostring(#anchors[prop]).."/3",
                action=function() anchors[prop]=nil end}
        end
        if correction and correction.slot==prop and correction.id==cur then
            local current=correction
            items[#items+1]={label=T("Undo sync"),action=function()
                if correction==current then undo_correction() end
            end}
        end
        local change = timing[prop]
        if change and change.id == cur and change.before~=nil and change.applied == delay then
            items[#items + 1] = {
                label = T("Undo timing"), value = string.format("%+.0f ms", change.before * 1000),
                keep_open = true,
                action = function()
                    if timing[prop] == change and mp.get_property_number(prefix .. "delay", 0) == change.applied
                        and M.adjust_delay(prop, cur, change.before) then
                            local updated=timing[prop]
                            if updated and updated.applied==updated.origin then timing[prop]=nil
                            elseif updated then updated.before=nil end
                        end
                end,
            }
        end
        for _, step in ipairs({-100, -25, 0, 25, 100}) do
            items[#items + 1] = {
                label = step == 0 and T("Reset timing") or string.format(T("Delay %+d ms"), step),
                value = step == 0 and string.format("%+.0f ms", delay * 1000) or nil,
                keep_open = true,
                action = function()
                    local current = mp.get_property_number(prefix .. "delay", 0)
                    M.adjust_delay(prop, cur, step == 0 and 0 or current + step / 1000)
                end,
            }
        end
    end
    return {
        title = is_secondary and T("SECONDARY SUBTITLE") or T("PRIMARY SUBTITLE"),
        width = online_view and online_view.slot==prop and online_view.choices and 620 or 500, focus = focus,
        items = items,
    }
end

local function finite(n)
    return type(n)=="number" and n==n and n~=math.huge and n~=-math.huge
end

local function playing_identity()
    local pos=mp.get_property_number("playlist-playing-pos",-1)
    local path=mp.get_property("path")
    local raw=mp.get_property_native("user-data/neon/state")
    if mp.get_property_bool("idle-active") or not finite(mp.get_property_native("time-pos"))
        or pos<0 or type(path)~="string" or path=="" or type(raw)~="string" then return end
    local id=mp.get_property_native("playlist/"..pos.."/id")
    local ok,live=pcall(require("mp.utils").parse_json, raw)
    if not id or not ok or type(live)~="table" or not finite(live.generation) or live.generation<=0
        or live.config_error then return end
    return {id=id,path=path,edition=mp.get_property_number("current-edition"),generation=live.generation}
end

same_media = function(expected)
    local current=playing_identity()
    return expected and current and expected.id==current.id and expected.path==current.path
        and expected.edition==current.edition and expected.generation==current.generation
end

seek_context = function(state)
    local identity=playing_identity()
    if not identity or not state or state.generation~=identity.generation then return end
    return identity
end

local function seek_duration()
    local duration=mp.get_property_number("duration")
    if mp.get_property_bool("seekable") and not mp.get_property_bool("idle-active")
        and finite(duration) and duration>0 then return duration end
end

local text_codecs={ass=true,ssa=true,subrip=true,srt=true,webvtt=true,mov_text=true,text=true}

local function selected_subtitle(slot)
    local id=mp.get_property_number(slot,0)
    if id<=0 then return end
    for _,t in ipairs(mp.get_property_native("track-list") or {}) do
        if t.type=="sub" and t.id==id then
            return {id=id,codec=t.codec,filename=t["external-filename"],index=t["ff-index"]}
        end
    end
end

local dialogue_roles={Dialogue=true,["Dialogue + signs"]=true,["Dub captions"]=true,
    ["Dub captions · CC/SDH"]=true,["CC / SDH"]=true,SDH=true}
local restricted_roles={["Signs / songs"]=true,Forced=true,Songs=true,Commentary=true}
local bitmap_codecs={hdmv_pgs_subtitle=true,dvd_subtitle=true,dvb_subtitle=true,xsub=true}

function M.preferred_search_slot(state)
    local data=catalog(state)
    local function rank(slot)
        local id=mp.get_property_number(slot,0)
        if id<=0 then return -1 end
        local track=selected_subtitle(slot)
        if not track then return 0 end
        if bitmap_codecs[track.codec] then return 0 end
        local info=data and data.tracks[tostring(id)]
        local role=type(info)=="table" and info.role
        if dialogue_roles[role] then return 3 end
        if restricted_roles[role] then return 1 end
        return 2
    end
    return rank("secondary-sid")>rank("sid") and "secondary-sid" or "sid"
end

local function same_subtitle(expected, current)
    return expected and current and expected.id==current.id and expected.codec==current.codec
        and expected.filename==current.filename and expected.index==current.index
end

local function dialogue_target(lines, pos, duration, speed, delay, operation)
    local active,active_seek,next_line,next_seek,previous,previous_seek
    local starts,seeks
    if operation=="previous" then starts,seeks={},{} end
    local function bounds(line)
        if type(line)~="table" or type(line.text)~="string"
            or not finite(line.start)
            or (line["end"]~=nil and (not finite(line["end"]) or line["end"]<=line.start)) then return end
        local at=line.start*speed+delay
        if not finite(at) or at<0 or at>=duration then return end
        local finish=line["end"] and math.min(duration,line["end"]*speed+delay) or duration
        if finish<=at or not line.text:match("%S") then return end
        -- Like mpv's sub-seek, cross the timestamp boundary so the cue is visible on the landed frame.
        return at,at+math.min(.01,(finish-at)/2),line["end"] and finish
    end
    for _,line in ipairs(lines) do
        local at,seek_at,finish=bounds(line)
        if at then
            if at<=pos+0.001 and finish and pos<finish and (not active or at>active) then
                active,active_seek=at,seek_at
            end
            if at>pos+0.001 and (not next_line or at<next_line) then next_line,next_seek=at,seek_at end
            if starts and at<pos+0.001 then
                starts[#starts+1],seeks[#seeks+1]=at,seek_at
            end
        end
    end
    if operation=="replay" then return active_seek end
    if operation=="next" then return next_seek end
    local boundary=active or pos
    -- The native cue list may be unsorted, and overlapping cues can move the
    -- predecessor boundary backwards. Reuse validated timestamps, not text.
    for i,at in ipairs(starts or {}) do
        if at<boundary-0.001 and (not previous or at>previous) then
            previous,previous_seek=at,seeks[i]
        end
    end
    return previous_seek
end

local function jump_dialogue(context, track, slot, operation)
    local function notice(text) R.notice(text,1.6) end
    if not same_media(context) then return notice(T("Playback changed")) end
    if not same_subtitle(track,selected_subtitle(slot)) then return notice(T("Subtitle track changed")) end
    local duration=seek_duration()
    if not duration then return notice(T("Playback is not seekable")) end
    if mp.get_property_bool("seeking") then return notice(T("Wait for seeking to finish")) end
    if not text_codecs[track.codec] then return notice(T("Text subtitle required")) end
    local speed=mp.get_property_number("sub-speed")
    local delay=mp.get_property_number(delay_key(slot))
    if not finite(speed) or speed<=0 or not finite(delay)
        or mp.get_property_number("sub-fps")~=0 or mp.get_property("play-direction")~="forward"
        or mp.get_property_bool("rebase-start-time")~=true then
        return notice(T("Subtitle timing unsupported"))
    end
    local lines=mp.get_property_native(slot=="sid" and "sub-lines" or "secondary-sub-lines")
    if type(lines)~="table" or #lines>50000 then return notice(T("Text lines unavailable")) end
    local pos=mp.get_property_number("time-pos")
    if not finite(pos) or pos<0 then return notice(T("Subtitle jump unavailable")) end
    local target=dialogue_target(lines,pos,duration,speed,delay,operation)
    if not target then
        if operation=="replay" then return notice(T("No current text line")) end
        if operation=="previous" then return notice(T("No previous text line in memory")) end
        return notice(T("No next text line in memory"))
    end
    if not same_media(context) then return notice(T("Playback changed")) end
    if not same_subtitle(track,selected_subtitle(slot)) then return notice(T("Subtitle track changed")) end
    if mp.get_property_number("sub-speed")~=speed or mp.get_property_number(delay_key(slot))~=delay
        or mp.get_property_number("sub-fps")~=0 or mp.get_property("play-direction")~="forward"
        or mp.get_property_bool("rebase-start-time")~=true then
        return notice(T("Subtitle timing changed"))
    end
    if mp.get_property_bool("seeking") then return notice(T("Wait for seeking to finish")) end
    local current_duration=seek_duration()
    if not current_duration or target>=current_duration then return notice(T("Subtitle jump unavailable")) end
    if not mp.commandv("seek",string.format("%.6f",target),"absolute+exact") then
        notice(T("Subtitle jump unavailable"))
    end
end

local function build_dialogue_navigation(state)
    local items={}
    local context=seek_context(state)
    local duration=seek_duration()
    for i,slot in ipairs({"sid","secondary-sid"}) do
        if i==2 then items[#items+1]={kind="separator"} end
        local track=selected_subtitle(slot)
        local reason=not context and T("Unavailable") or not duration and T("Playback is not seekable")
            or not track and T("No active subtitle track") or not text_codecs[track.codec] and T("Text subtitle required")
        items[#items+1]={label=i==1 and T("Primary Track") or T("Secondary Track"),
            value=reason or current_track_label("sub",slot),disabled=true}
        for _,option in ipairs({
            {id="previous",label=T("Previous line")}, {id="replay",label=T("Replay current line")},
            {id="next",label=T("Next line")},
        }) do
            local operation=option.id
            items[#items+1]={label=option.label,key="dialogue:"..slot..":"..operation,disabled=not not reason,
                action=function() jump_dialogue(context,track,slot,operation) end}
        end
    end
    return {title=T("Dialogue navigation"),width=400,items=items}
end

local function build_subtitles(state)
    local mode = state and state.sub_mode
    local vis = mp.get_property_bool("sub-visibility", true)
    local sub = state and state.subtitles or {}
    local disabled = not state or sub.automation_enabled == false
    local delegated = sub.reason == "mpv_language_selection"
    local dual_note = (state and state.dual_available == false) and T("Unavailable") or nil
    if dual_note and sub.applied == "primary" then dual_note = T("One track available") end
    if disabled then dual_note = T("Automatic subtitles disabled") end
    if delegated then dual_note = T("mpv language selection") end
    if sub.status == "custom_visibility" then dual_note = T("Custom visibility") end
    return {
        title = T("Subtitles"),
        width = 370,
        items = {
            {
                label = T("Mode: Primary"),
                disabled = disabled,
                pill = (mode == "primary") and "ON" or nil,
                pill_active = (mode == "primary"),
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-set-sub-mode", "primary") end,
            },
            {
                label = T("Mode: Dual"),
                value = dual_note,
                disabled = disabled or delegated,
                pill = (mode == "dual") and "ON" or nil,
                pill_active = (mode == "dual"),
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-set-sub-mode", "dual") end,
            },
            {
                label = T("Mode: Off"),
                disabled = disabled,
                pill = (mode == "off") and "ON" or nil,
                pill_active = (mode == "off"),
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-set-sub-mode", "off") end,
            },
            {
                label = T("Full dialogue"), toggle = (sub.always_dialogue == true),
                pill = sub.always_dialogue and "ON" or nil,
                pill_active = sub.always_dialogue == true,
                disabled = disabled or delegated,
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-toggle-full-dialogue") end,
            },
            { kind = "separator" },
            { label = T("Primary Track"), submenu = "sub_primary" },
            { label = T("Secondary Track"), submenu = "sub_secondary" },
            {
                label = T("Search Dialogue"),
                value = M.shortcut_hint("neon-sub-search-toggle",mp.get_property_native("input-bindings"),"Ctrl+f"),
                action = function() mp.commandv("script-message", "neon-sub-search-toggle") end,
            },
            {label=T("Dialogue navigation"),submenu="dialogue_navigation",
                disabled=not seek_duration() or not seek_context(state)},
            continuity_row(state),
            { kind = "separator" },
            {
                label = T("Visibility"), toggle = (vis),
                pill = vis and "ON" or nil,
                pill_active = vis,
                keep_open = true,
                action = function() mp.commandv("cycle", "sub-visibility") end,
            },
            {
                label = T("Sub Delay +0.1s"),
                value = string.format("%.1fs", mp.get_property_number("sub-delay", 0)),
                keep_open = true,
                action = function()
                    if not M.adjust_primary_delay(.1,false) then R.notice(T("Timing not applied"),1.8) end
                end,
            },
            {
                label = T("Sub Delay -0.1s"),
                keep_open = true,
                action = function()
                    if not M.adjust_primary_delay(-.1,false) then R.notice(T("Timing not applied"),1.8) end
                end,
            },
            {
                label = T("Sub Scale +0.1"),
                value = string.format("%.1f", mp.get_property_number("sub-scale", 1.0)),
                keep_open = true,
                action = function() mp.commandv("add", "sub-scale", "0.1") end,
            },
            {
                label = T("Sub Scale -0.1"),
                keep_open = true,
                action = function() mp.commandv("add", "sub-scale", "-0.1") end,
            },
        },
    }
end

local function build_shader_modes(state)
    local cur = (state and state.shader_mode) or "auto"
    local modes = {
        { id = "auto", label = T("Auto") },
        { id = "purist", label = T("Purist (No Shaders)") },
        { id = "anime", label = T("Anime") },
        { id = "cinema", label = T("Cinema") },
    }
    local items = {}
    for _, m in ipairs(modes) do
        local active = (cur == m.id)
        items[#items + 1] = {
            label = m.label,
            pill = active and "ON" or nil,
            pill_active = active,
            keep_open = true,
            action = function() mp.commandv("script-message", "neon-set-shader-mode", m.id) end,
        }
    end
    return { title = T("Shader mode"), width = 310, items = items }
end

local function active_entry()
    local i=playing_position()
    if i>=0 then return mp.get_property_native("playlist/"..i.."/id") end
end

local function editions_page()
    local current = mp.get_property_number("current-edition",-1)
    local id = active_entry()
    local items = {}
    for i,e in ipairs(mp.get_property_native("edition-list") or {}) do
        local index = i-1
        items[i] = {
            label=safe_label(e.title) or string.format(T("Edition %d"),i),
            pill=index==current and "NOW" or nil, pill_active=index==current,
            action=function()
                local list=mp.get_property_native("edition-list") or {}
                if not id or active_entry()~=id or not list[i] or list[i].title~=e.title then return end
                if index~=mp.get_property_number("current-edition",-1) then
                    mp.set_property_number("edition",index)
                end
            end,
        }
    end
    return {title=T("Editions"),width=360,focus=current+1,items=items}
end

local function live_target()
    if not mp.get_property_bool("demuxer-via-network")
        or mp.get_property_number("duration",0)>0
        or not mp.get_property_bool("partially-seekable") then return end
    local state=mp.get_property_native("demuxer-cache-state") or {}
    local latest
    for _,r in ipairs(state["seekable-ranges"] or {}) do
        local a,b=r.start,r["end"]
        if type(a)=="number" and type(b)=="number" and a>=0 and b<math.huge and b-a>=2 then
            latest=math.max(latest or 0,b-1)
        end
    end
    return latest
end

local function picture_media(state)
    local picture=state and state.picture
    return type(picture)=="table" and picture.media or nil
end

local function has_picture(state)
    local media=picture_media(state)
    return media==nil or media=="moving" or media=="still" or media=="artwork"
end

local function has_motion(state)
    local media=picture_media(state)
    return media==nil or media=="moving"
end

local function build_video(state)
    local deband = mp.get_property_bool("deband")
    local smooth = (state and state.smooth_pans) or false
    local smooth_applied = mp.get_property_bool("interpolation")==true
        and mp.get_property("video-sync")=="display-resample" and mp.get_property("tscale")=="oversample"
    local smooth_error = state and state.smooth_pans_error
    local moving,visual=has_motion(state),has_picture(state)
    local smooth_note
    if smooth_error=="Smooth pans restoration incomplete" then smooth_note=T("Restore incomplete")
    elseif smooth_error=="Smooth pans controlled by custom settings" then smooth_note=T("Custom settings")
    elseif smooth_error then smooth_note=T("Not applied")
    elseif smooth and state.smooth_pans_passthrough then
        smooth_note=state.audio_path=="passthrough_requested" and T("Passthrough requested") or T("Passthrough")
    elseif smooth and smooth_applied~=true then
        smooth_note=state.smooth_pans_suspended and T("Suspended") or T("Not applied")
    elseif not smooth and smooth_applied==true then smooth_note=T("Custom settings")
    end
    local page = {
        title = T("Video"),
        width = 370,
        items = {
            {
                label = T("Shader Mode"),
                disabled = not state or not moving,
                value = moving and picture_mode_label(state) or T("Unavailable"),
                submenu = "shader_modes",
            },
            {
                label = T("Deband"), toggle = (deband==true),
                disabled = not state or not visual or deband==nil,
                value = deband==nil and T("Unavailable") or nil,
                pill = deband and "ON" or nil,
                pill_active = deband,
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-deband-toggle") end,
            },
            {
                label = T("Smooth Pans"), toggle = (smooth),
                value = moving and smooth_note or not moving and T("Unavailable") or nil,
                disabled = not state or not moving,
                pill = moving and smooth and "ON" or nil,
                pill_active = moving and smooth,
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-toggle-smooth-pans") end,
            },
            { kind = "separator" },
            {
                label = T("Cycle Aspect Ratio"), disabled=not visual,
                value = mp.get_property_number("video-aspect-override",-1)>0 and
                    string.format("%.2f",mp.get_property_number("video-aspect-override")) or T("Auto"),
                keep_open = true,
                action = function() mp.commandv("cycle-values", "video-aspect-override", "16:9", "4:3", "2.35:1", "-1") end,
            },
            {
                label = T("Rotate 90 deg"), disabled=not visual,
                value = tostring(mp.get_property_number("video-rotate",0)).."°",
                keep_open = true,
                action = function() mp.commandv("cycle-values", "video-rotate", "90", "180", "270", "0") end,
            },
            {
                label = T("Screenshot (with subs)"), disabled=not visual,
                action = function() mp.commandv("screenshot", "subtitles") end,
            },
            {
                label = T("Signal"), submenu = "video_signal", disabled=not visual,
            },
            {
                label = T("Screenshot (video only)"), disabled=not visual,
                action = function() mp.commandv("screenshot", "video") end,
            },
        },
    }
    if #(mp.get_property_native("edition-list") or {})>1 then
        table.insert(page.items,1,{label=T("Editions"),submenu="editions"})
    end
    return page
end

local function build_speed()
    local cur = mp.get_property_number("speed", 1.0)
    local presets = { 0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0 }
    local bitstream = mp.get_property("audio-params/format",""):lower():match("^spdif")
        or mp.get_property("audio-out-params/format",""):lower():match("^spdif")
    local items,matched = {},false
    for _, sp in ipairs(presets) do
        local active = math.abs(cur - sp) < 0.001
        matched=matched or active
        items[#items + 1] = {
            label = string.format("%.2fx", sp),
            pill = active and "ON" or nil,
            pill_active = active,
            disabled = bitstream ~= nil and sp ~= 1.0,
            action = function() mp.commandv("script-message", "neon-speed-set", tostring(sp)) end,
        }
    end
    local title=matched and T("Speed") or (T("Speed").." · "..string.format("%.2fx",cur))
    if bitstream then title=title.." · "..T("Passthrough") end
    return {title=title,
        focus=not matched and 0 or nil,width=bitstream and 320 or 240,items=items}
end

local function recent_actions()
    local hit = M.recent
    local e = hit and hit.entry
    local items = {}
    if e and type(e.path)=="string" and e.path~="" then
        if type(e.time_pos)=="number" and e.time_pos>5 then
            items[#items+1] = {label=T("Resume"), value=format_time(e.time_pos), action=hit.action}
        end
        items[#items+1] = {label=T("Play from start"), action=function()
            mp.commandv("script-message","neon-history-restart",e.path,tostring(e.time_pos),tostring(e.duration),e.record_id or "")
        end}
        items[#items+1] = {kind="separator"}
        items[#items+1] = {label=T("Remove from recent"), action=function()
            mp.commandv("script-message","neon-history-forget",e.path,tostring(e.time_pos),tostring(e.duration),e.record_id or "")
        end}
        items[#items+1] = {label=T("Clear Neon history"), submenu="clear_history"}
    end
    return {title=e and e.title or T("Continue watching"),width=340,items=items}
end

local function parse_time(input)
    if type(input)~="string" or #input>32 then return end
    input=input:match("^%s*(.-)%s*$")
    local function decimal(text, clock)
        local whole,fraction=text:match("^(%d+)%.(%d+)$")
        if not whole then whole=text:match("^(%d+)$") end
        if not whole or (fraction and #fraction>3) or (clock and #whole~=2) then return end
        local value=tonumber(text)
        if finite(value) and value>=0 and (not clock or value<60) then return value end
    end
    local h,m,s=input:match("^(%d+):(%d%d):(.+)$")
    if h then
        s=decimal(s,true)
        if tonumber(m)>=60 or not s then return end
        local total=tonumber(h)*3600+tonumber(m)*60+s
        if finite(total) then return total end
        return
    end
    m,s=input:match("^(%d+):(.+)$")
    if m then
        s=decimal(s,true)
        if not s then return end
        local total=tonumber(m)*60+s
        if finite(total) then return total end
        return
    end
    return decimal(input,false)
end

local function precise_time(seconds)
    if not finite(seconds) or seconds<0 or seconds>=1e9 then return "" end
    local ms=math.floor(seconds*1000+0.5)
    return string.format("%02d:%02d:%02d.%03d",math.floor(ms/3600000),
        math.floor(ms/60000)%60,math.floor(ms/1000)%60,ms%1000)
end

local function open_time_entry(context, draft, prompt)
    if not same_media(context) then R.notice(T("Playback changed"),1.6); return end
    if not seek_duration() then R.notice(T("Playback is not seekable"),1.6); return end
    M.open_input("get",{
        id="neon-time-entry",
        prompt=prompt or T("Go to time (hh:mm:ss or seconds)"),
        default_text=draft or precise_time(mp.get_property_number("time-pos")),
        submit=function(text)
            if not same_media(context) then R.notice(T("Playback changed"),1.6); return end
            local duration=seek_duration()
            if not duration then R.notice(T("Playback is not seekable"),1.6); return end
            local target=parse_time(text)
            if not target or target>=duration then
                local error=target and T("Time is outside this video") or T("Enter a time like 1:23:45.250")
                open_time_entry(context,type(text)=="string" and text:sub(1,32):gsub("%c"," ") or "",error)
                return
            end
            if not mp.commandv("seek",string.format("%.6f",target),"absolute+exact") then
                R.notice(T("Time jump unavailable"),1.8)
            end
        end,
    })
end

local function loop_points()
    local a,b=mp.get_property_number("ab-loop-a"),mp.get_property_number("ab-loop-b")
    return finite(a) and a>=0 and a or nil, finite(b) and b>=0 and b or nil
end

local function same_loop(context,a,b)
    local now_a,now_b=loop_points()
    return same_media(context) and now_a==a and now_b==b
end

local function loop_summary()
    local a,b=loop_points()
    if not a and not b then return T("Off") end
    if not a or not b then return (a and "A · "..format_time(a) or "B · "..format_time(b)) end
    if a>=b or (seek_duration() and b>=seek_duration()) then return T("Check loop points") end
    if mp.get_property("ab-loop-count")=="0" then return T("Disabled") end
    if mp.get_property_number("remaining-ab-loops")==0 then return T("No repeats left") end
    return format_time(a).." – "..format_time(b)
end

local function valid_loop_target(context,a,b,key,target)
    if M.stop_after or not same_loop(context,a,b) then return T("Loop points changed") end
    local duration=seek_duration()
    if not duration then return T("Playback is not seekable") end
    if not finite(target) or target<0 or target>=duration then return T("Time is outside this video") end
    if (key=="ab-loop-a" and b and target>=b) or (key=="ab-loop-b" and (not a or target<=a)) then
        return T("Set start before end")
    end
end

local function write_loop_point(context,a,b,key,target)
    local error=valid_loop_target(context,a,b,key,target)
    if error then R.notice(error,1.6); return false end
    if not mp.set_property("file-local-options/"..key,string.format("%.6f",target))
        or math.abs((mp.get_property_number(key,-1))-target)>.001 then
        R.notice(T("Loop point not applied"),1.8); return false
    end
    return true
end

local function edit_loop(context,a,b,key,draft,prompt)
    if not same_loop(context,a,b) then R.notice(T("Loop points changed"),1.6); return end
    M.open_input("get",{
        id="neon-loop-time",
        prompt=prompt or (key=="ab-loop-a" and T("Loop start time") or T("Loop end time")),
        default_text=draft or precise_time((key=="ab-loop-a" and a) or (key=="ab-loop-b" and b) or mp.get_property_number("time-pos")),
        submit=function(text)
            local target=parse_time(text)
            if not same_loop(context,a,b) then R.notice(T("Loop points changed"),1.6); return end
            local error=target and valid_loop_target(context,a,b,key,target) or (not target and T("Enter a time like 1:23:45.250"))
            if error then
                edit_loop(context,a,b,key,type(text)=="string" and text:sub(1,32):gsub("%c"," ") or "",error)
            else write_loop_point(context,a,b,key,target) end
        end,
    })
end

local function build_loop(state)
    local a,b=loop_points()
    local context=seek_context(state)
    local duration=seek_duration()
    local ready=context and duration and not M.stop_after
    local valid=ready and a and b and a<b and b<duration
    local remaining=valid and mp.get_property_number("remaining-ab-loops") or nil
    local loop_count=mp.get_property("ab-loop-count")
    local items={
        {label=T("Start"),value=a and precise_time(a) or "–",disabled=true},
        {label=T("End"),value=b and precise_time(b) or "–",disabled=true},
        {kind="separator"},
        {key="loop:a",label=T("Set start here"),disabled=not ready,keep_open=true,
            action=function() write_loop_point(context,a,b,"ab-loop-a",mp.get_property_number("time-pos")) end},
        {key="loop:b",label=T("Set end here"),disabled=not ready or not a,keep_open=true,
            action=function() write_loop_point(context,a,b,"ab-loop-b",mp.get_property_number("time-pos")) end},
        {label=T("Edit start"),disabled=not ready or not has_input,
            action=function() edit_loop(context,a,b,"ab-loop-a") end},
        {label=T("Edit end"),disabled=not ready or not a or not has_input,
            action=function() edit_loop(context,a,b,"ab-loop-b") end},
        {kind="separator"},
        {label=T("Loop repetitions"),value=loop_count=="inf" and T("Unlimited") or loop_count=="0" and T("Disabled") or loop_count,
            submenu="loop_count",disabled=not valid or not loop_count or loop_count==""},
        {label=T("Returns left"),value=(remaining==-1 and T("Unlimited") or (finite(remaining) and remaining>=0 and tostring(remaining) or "–")),
            disabled=true},
        {label=T("Go to start"),disabled=not ready or not a or a>=duration,
            action=function()
                if same_loop(context,a,b) and seek_duration() and mp.commandv("seek",string.format("%.6f",a),"absolute+exact") then return end
                R.notice(T("Loop points changed"),1.6)
            end},
        {label=T("Clear loop"),disabled=not context or (not a and not b),keep_open=true,
            action=function()
                if not same_loop(context,a,b) then R.notice(T("Loop points changed"),1.6); return end
                mp.set_property("file-local-options/ab-loop-a","no")
                mp.set_property("file-local-options/ab-loop-b","no")
                if mp.get_property("ab-loop-a")~="no" or mp.get_property("ab-loop-b")~="no" then
                    R.notice(T("Loop not fully cleared"),1.8)
                end
            end},
        {kind="separator"},
        {label=T("Export A-B clip"),value=state and state.clip_exporting and T("Exporting clip") or T("Keyframe cut"),
            disabled=not valid or not state or state.clip_exporting or not context.path
                or context.path:find("://",1,true)~=nil,action=function()
                if same_loop(context,a,b) then
                    mp.commandv("script-message","neon-export-ab-clip",string.format("%.0f",state.generation))
                else R.notice(T("Loop points changed"),1.6) end
            end}
    }
    return {title=T("A-B Loop"),width=420,items=items}
end

local function build_loop_count(state)
    local context=seek_context(state)
    local a,b=loop_points()
    local current=mp.get_property("ab-loop-count")
    local items={}
    local duration=seek_duration()
    for _,value in ipairs({"inf","1","3","5","10","0"}) do
        local selected=current==value
        items[#items+1]={label=value=="inf" and T("Unlimited") or value=="0" and T("Disabled") or value,
            pill_active=selected,disabled=M.stop_after~=nil or not context or not duration or not a or not b or a>=b or b>=duration,
            keep_open=true,action=function()
                if M.stop_after or not same_loop(context,a,b) or mp.get_property("ab-loop-count")~=current then
                    R.notice(T("Loop points changed"),1.6); return
                end
                if not mp.set_property("file-local-options/ab-loop-count",value) or mp.get_property("ab-loop-count")~=value then
                    R.notice(T("Loop count not applied"),1.8)
                end
            end}
    end
    return {title=T("Loop repetitions"),width=260,items=items}
end

local sleep_timer
local function clear_sleep()
    local timer=sleep_timer
    sleep_timer=nil
    if timer then
        if timer.timeout then timer.timeout:kill() end
        if timer.tick then timer.tick:kill() end
    end
end

local function sleep_summary()
    if not sleep_timer then return T("Off") end
    return format_time(math.max(0,math.ceil(sleep_timer.deadline-mp.get_time())))
end

local function set_sleep(minutes)
    if not finite(minutes) or minutes%1~=0 or minutes<1 or minutes>720 then return false end
    clear_sleep()
    local timer={deadline=mp.get_time()+minutes*60}
    sleep_timer=timer
    timer.timeout=mp.add_timeout(minutes*60,function()
        if sleep_timer~=timer then return end
        clear_sleep()
        if M.on_sleep_expire then M.on_sleep_expire() end
        if not mp.get_property_bool("idle-active") then
            mp.set_property_bool("pause",true)
            if mp.get_property_bool("pause") then R.notice(T("Sleep timer · Paused"),1.8)
            else R.notice(T("Sleep timer could not pause playback"),1.8) end
        end
        if M.on_sleep_update then M.on_sleep_update() end
    end)
    timer.tick=mp.add_periodic_timer(1,function()
        if sleep_timer==timer and M.on_sleep_update then M.on_sleep_update() end
    end)
    return true
end

local function edit_sleep(draft, prompt, expected)
    M.open_input("get",{
        id="neon-sleep-timer",
        prompt=prompt or T("Pause in minutes (1–720)"),
        default_text=draft or "30",
        submit=function(text)
            if sleep_timer~=expected then R.notice(T("Sleep timer changed"),1.6); return end
            local n=type(text)=="string" and text:match("^%s*(%d+)%s*$") and tonumber(text)
            if not n or not set_sleep(n) then
                edit_sleep(type(text)=="string" and text:sub(1,16):gsub("%c"," ") or "",T("Enter 1–720 minutes"),expected)
            else R.notice(T("Sleep timer set"),1.4) end
        end,
    })
end

local function build_sleep()
    local timer=sleep_timer
    local items={
        {label=T("Pause in"),value=sleep_summary(),disabled=true},
        {kind="separator"},
    }
    for _,minutes in ipairs({15,30,60,90,120}) do
        items[#items+1]={label=string.format(T("%d min"),minutes),keep_open=true,action=function()
            if sleep_timer~=timer then R.notice(T("Sleep timer changed"),1.6); return end
            if set_sleep(minutes) then R.notice(T("Sleep timer set"),1.4) end
        end}
    end
    items[#items+1]={label=T("Custom time…"),disabled=not has_input,action=function() edit_sleep(nil,nil,timer) end}
    if timer then
        items[#items+1]={kind="separator"}
        items[#items+1]={label=T("Cancel timer"),keep_open=true,action=function()
            if sleep_timer==timer then clear_sleep(); R.notice(T("Sleep timer cancelled"),1.4) end
        end}
    end
    return {title=T("Sleep timer"),focus=0,width=320,items=items}
end

local function build_playback(state)
    local paused = mp.get_property_bool("pause", false)
    local loop_f = mp.get_property("loop-file", "no")
    local context=seek_context(state)
    local position=mp.get_property_number("time-pos")
    local page = {
        title = T("Playback"),
        width = 320,
        items = {
            {
                label = paused and T("Resume") or T("Pause"),
                action = function() mp.commandv("cycle", "pause") end,
            },
            {label=T("Go to time…"),value=finite(position) and format_time(position) or nil,
                disabled=not has_input or not context or not seek_duration(),
                action=function() open_time_entry(context) end},
            {
                label = T("Speed"),
                value = string.format("%.2fx", mp.get_property_number("speed", 1.0)),
                submenu = "speed",
            },
            {
                label = T("A-B Loop"), value=M.stop_after and T("Stop after this video") or loop_summary(), submenu="ab_loop",
                disabled=not context or not seek_duration() or M.stop_after~=nil,
            },
            {
                label = T("Loop File"), toggle = (loop_f ~= "no"),
                disabled=not context or M.stop_after~=nil,
                value=M.stop_after and T("Stop after this video") or nil,
                pill = (loop_f ~= "no") and "ON" or nil,
                pill_active = loop_f ~= "no",
                keep_open = true,
                action = function()
                    if M.stop_after or not same_media(context) then R.notice(T("Playback changed"),1.5); return end
                    local desired=mp.get_property("loop-file")=="no" and "inf" or "no"
                    if not mp.set_property("file-local-options/loop-file",desired) or mp.get_property("loop-file")~=desired then
                        R.notice(T("Loop setting not applied"),1.8)
                    end
                end,
            },
            {
                label = T("Reload Current"),
                disabled = not context or not seek_duration(),
                action = function()
                    if not same_media(context) then R.notice(T("Playback changed"),1.6); return end
                    if not seek_duration() then R.notice(T("Playback is not seekable"),1.6); return end
                    mp.commandv("script-message", "neon-reload-current")
                end,
            },
            {
                label = T("Sleep timer"),value=sleep_summary(),submenu="sleep_timer",
            },
            {
                label = T("Stop after this video"), toggle = (M.stop_after ~= nil),
                pill = M.stop_after and "ON" or nil,
                pill_active = M.stop_after ~= nil,
                disabled = mp.get_property_bool("idle-active") or mp.get_property_bool("eof-reached"),
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-stop-after") end,
            },
        },
    }
    local saved=tonumber(mp.get_property_native("user-data/neon/resume") or "")
    local saved_id=mp.get_property_native("user-data/neon/resume-id") or ""
    local id=active_entry()
    if id and live_target() then
        table.insert(page.items,2,{label=T("Go live"),action=function()
            local target=live_target()
            if id~=active_entry() or not target or not mp.commandv("seek",tostring(target),"absolute+exact") then
                R.notice(T("Live edge unavailable"),1.5)
            end
        end})
    end
    if saved and saved>5 and id and state and type(state.generation)=="number" and mp.get_property_bool("seekable") then
        table.insert(page.items,2,{label=T("Saved position"),value=format_time(saved),action=function()
            if id==active_entry() then
                mp.commandv("script-message","neon-history-seek",string.format("%.0f",state.generation),tostring(saved),saved_id)
            else R.notice(T("Saved position unavailable"),1.6) end
        end})
    end
    return page
end

local function build_window()
    local fs = mp.get_property_bool("fullscreen", false)
    local ontop = mp.get_property_bool("ontop", false)
    local border = mp.get_property_bool("border", true)
    local tbar = mp.get_property_bool("title-bar", true)
    return {
        title = T("Window"),
        width = 300,
        items = {
            {
                label = T("Fullscreen"), toggle = (fs),
                pill = fs and "ON" or nil,
                pill_active = fs,
                keep_open = true,
                action = function() mp.commandv("cycle", "fullscreen") end,
            },
            {
                label = T("Always On Top"), toggle = (ontop),
                pill = ontop and "ON" or nil,
                pill_active = ontop,
                keep_open = true,
                action = function() mp.commandv("cycle", "ontop") end,
            },
            {
                label = T("Window Border"), toggle = (border),
                pill = border and "ON" or nil,
                pill_active = border,
                keep_open = true,
                action = function() mp.commandv("cycle", "border") end,
            },
            {
                label = T("Title Bar"), toggle = (tbar),
                pill = tbar and "ON" or nil,
                pill_active = tbar,
                keep_open = true,
                action = function() mp.commandv("cycle", "title-bar") end,
            },
        },
    }
end

local function reading(key)
    local value = mp.get_property_number(key)
    if type(value) == "number" and value >= 0 and value < math.huge then return value end
end

function M.buffer_summary()
    if mp.get_property_bool("paused-for-cache") then return T("Buffering") end
    local seconds = reading("demuxer-cache-duration")
    local speed = reading("speed")
    if not seconds or not speed or speed == 0 then return "–" end
    return string.format(T("%.1f s ahead"), seconds / speed)
end

local function detail(label, value)
    return {label = label, value = value or "–", disabled = true}
end

local function signed_ms(key)
    local n = mp.get_property_number(key)
    if n and math.abs(n) < 100000 then return string.format("%+.0f ms", n * 1000) end
end

local function audio_signal()
    local function format_path(key)
        local hz = reading(key .. "/samplerate")
        local channels = reading(key .. "/channel-count")
        if not hz or hz == 0 then return nil end
        return string.format("%g kHz", hz/1000) .. (channels and channels > 0 and (" · " .. channels .. " ch") or "")
    end
    local filters = mp.get_property_native("af")
    local out = mp.get_property("audio-out-params/format")
    local encoded = out and out:lower():match("^spdif")
    return {title=T("Audio signal"), width=420, items={
        detail(T("Input"), format_path("audio-params")),
        detail(T("Output"), format_path("audio-out-params")),
        detail(T("Format"), encoded and T("Passthrough") or out),
        detail(T("Driver"), mp.get_property("current-ao")),
        detail(T("Mode"), mp.get_property_bool("audio-exclusive") and T("Exclusive requested") or T("Default")),
        detail(T("Volume"), mp.get_property_bool("mute") and T("Muted") or string.format("%g%%",mp.get_property_number("volume",100))),
        detail(T("Sync"), mp.get_property("video-sync")),
        detail(T("Configured filters"), type(filters)=="table" and tostring(#filters)),
        detail(T("Speed"), string.format("%g×", mp.get_property_number("speed",1))),
        detail(T("Audio delay"), signed_ms("audio-delay")),
        detail(T("A/V sync"), signed_ms("avsync")),
    }}
end

local workload_sources = {
    calibrated=T("Stored measurement"),
    measured_subset=T("Measured filters only"),
    no_shader_work=T("No optional shader work"),
    custom_filters=T("Custom settings"),
    unmatched=T("Signal not measured"),
    estimated=T("Hardware estimate"),
    manual=T("Manual profile"),
    battery_guard=T("Battery guard"),
    power_transition=T("Power transition"),
}
local workload_limits = {purist="Purist",lite="Lite",balanced="Balanced",high="High"}

local function append_shader_issues(items,picture)
    if type(picture)~="table" or type(picture.shader_issues)~="table" then return end
    for _,issue in ipairs(picture.shader_issues) do
        if type(issue)=="table" and type(issue.asset)=="string"
            and #issue.asset<=64 and issue.asset:match("^[%w_.%-]+$") then
            local label=issue.status=="missing" and T("Missing shader")
                or issue.status=="modified" and T("Modified shader") or T("Shader unavailable")
            items[#items+1]=detail(label,issue.asset)
        end
    end
end

local function video_signal(state)
    local source_known=picture_media(state)==nil or ((reading("video-params/w") or 0)>0 and (reading("video-params/h") or 0)>0)
    if not has_picture(state) or not source_known then
        return {title=T("Video signal"),width=320,items={detail(T("Status"),T("Unavailable"))}}
    end
    local moving=has_motion(state)
    local picture = state and state.picture
    local workload = type(picture)=="table" and picture.workload
    if type(workload)~="table" then workload={} end
    local function text_prop(key)
        local value=mp.get_property(key)
        return type(value)=="string" and value:match("%S") and value or nil
    end
    local function dimensions(w,h)
        if type(w)=="number" and type(h)=="number" and w>0 and h>0 and w<=32768 and h<=32768 then
            return string.format("%.0f×%.0f",w,h)
        end
    end
    local function video_size(prefix)
        return dimensions(reading(prefix.."/w"),reading(prefix.."/h"))
    end
    local function pixel_format(prefix)
        return text_prop(prefix.."/hw-pixelformat") or text_prop(prefix.."/pixelformat")
    end
    local function join(a,b)
        return a and b and (a.." · "..b) or a or b
    end
    local function rendered_image()
        local d=mp.get_property_native("osd-dimensions")
        if type(d)~="table" then return nil end
        for _,k in ipairs({"w","h","ml","mr","mt","mb"}) do
            if type(d[k])~="number" or math.abs(d[k])>32768 or d[k]~=d[k] then return nil end
        end
        return dimensions(d.w-d.ml-d.mr,d.h-d.mt-d.mb)
    end
    local decoder=text_prop("hwdec-current")
    local fps=math.max(reading("container-fps") or 0,reading("estimated-vf-fps") or 0)
    local speed=reading("speed")
    local refresh=reading("display-fps")
    local passes=mp.get_property_native("vo-passes")
    local fresh=type(passes)=="table" and passes.fresh
    local cost
    if type(fresh)=="table" and #fresh>0 then
        local sum=0
        for _,pass in ipairs(fresh) do
            if type(pass.avg)~="number" or not (pass.avg>0 and pass.avg<math.huge) then sum=0 break end
            sum=sum+pass.avg
        end
        if sum>0 and sum<math.huge then cost=string.format("%.2f ms",sum/1e6) end
    end
    local list=mp.get_property_native("glsl-shaders")
    local names={}
    if type(list)=="table" then
        for _,path in ipairs(list) do
            if type(path)=="string" then
                local stem=path:match("([^/\\]+)%.glsl$")
                names[#names+1]=stem and stem:match("^[%w_%.%-]+$") or "Custom"
            end
        end
    end
    local page={title=T("Video signal"),width=480,items={
        detail(T("Playback"),mp.get_property_native("user-data/neon/pressure")),
        detail(T("Workload limit"),workload_limits[workload.limit]),
        detail(T("Workload basis"),workload_sources[workload.source]),
        detail(T("Decoder"),decoder=="no" and T("Software") or decoder),
        detail(T("Source size"),video_size("video-params")),
        detail(T("Pixel format"),pixel_format("video-params")),
        detail(T("Render input"),join(video_size("video-out-params"),pixel_format("video-out-params"))),
        detail(T("Rendered image"),rendered_image()),
        detail(T("Transfer"),text_prop("video-params/gamma")),
        detail(T("Primaries"),text_prop("video-params/primaries")),
        detail(T("Output transfer"),text_prop("video-target-params/gamma")),
        detail(T("Output primaries"),text_prop("video-target-params/primaries")),
        detail(T("Tone mapping setting"),text_prop("tone-mapping")),
        detail(T("Output"),join(text_prop("current-vo"),text_prop("gpu-api"))),
        detail(T("Refresh rate"),refresh and refresh>0 and string.format("%.2f Hz",refresh)),
        detail(T("Frame budget"),fps>0 and speed and speed>0 and string.format("%.2f ms",1000/(fps*speed))),
        detail(T("Render passes"),cost),
        detail(T("Decoder drops"),reading("decoder-frame-drop-count")),
        detail(T("Software threads"),decoder=="no" and (reading("vd-lavc-threads")==0 and T("Auto") or reading("vd-lavc-threads")) or nil),
        detail(T("Output drops"),reading("frame-drop-count")),
        detail(T("Configured"),type(list)=="table" and (#names>0 and table.concat(names," + ") or T("None"))),
        detail(T("Luma scaler setting"),text_prop("scale")),
        detail(T("Chroma scaler setting"),text_prop("cscale")),
        detail(T("Downscaler setting"),text_prop("dscale")),
    }}
    if not moving then
        local motion_metrics={
            [T("Playback")]=true,[T("Workload limit")]=true,[T("Workload basis")]=true,
            [T("Frame budget")]=true,[T("Render passes")]=true,
            [T("Decoder drops")]=true,[T("Output drops")]=true,
        }
        for i=#page.items,1,-1 do
            if motion_metrics[page.items[i].label] then table.remove(page.items,i) end
        end
    else
        append_shader_issues(page.items,picture)
    end
    return page
end

local function audio_sync()
    local items={}
    for _,ms in ipairs({-100,-25,-10,0,10,25,100}) do
        local label=ms==0 and T("Reset delay") or string.format("%+d ms",ms)
        items[#items+1]={label=label,value=ms==0 and signed_ms("audio-delay") or nil,keep_open=true,
            disabled=(tonumber((mp.get_property_number("aid",0))) or 0)<=0,
            action=function()
                if not M.adjust_audio_delay(ms/1000,ms==0) then R.notice(T("Timing not applied"),1.8) end
            end}
    end
    return {title=T("Fine sync"),width=320,items=items}
end

local function buffer_page(state)
    local cache = state and type(state.cache) == "table" and state.cache or {}
    local rate = reading("cache-speed")
    local raw = mp.get_property_native("user-data/neon/disk")
    local disk
    if type(raw)=="string" and raw~="" then
        local ok, info = pcall(require("mp.utils").parse_json,raw)
        if ok and type(info)=="table" and tonumber(info.ahead) and tonumber(info.limit) then
            disk, rate = info, tonumber(info.rate)
        end
    end
    local speed = reading("speed")
    local media = tonumber(cache.bitrate_mbps)
    local forward = reading("demuxer-max-bytes")
    local back = reading("demuxer-max-back-bytes")
    local buffered = reading("demuxer-cache-state/fw-bytes")
    local wait = reading("cache-pause-wait")
    local row = detail
    local page = {
        title = T("Buffer"), width = 370,
        items = {
            row(T("Playback"), M.buffer_summary()),
            row(T("Receiving"), rate and string.format("%.1f Mb/s", rate * 8 / 1000000)),
            row(T("Estimated demand"), cache.active and speed and media and media > 0
                and string.format("%.1f Mb/s", media * speed)),
            { kind = "separator" },
            row(T("Forward limit"), forward and string.format("%.0f MiB", forward / 1048576)),
            row(T("Rewind limit"), back and string.format("%.0f MiB", back / 1048576)),
            row(T("Buffered data"), buffered and string.format("%.1f MiB",buffered/1048576)),
            row(T("Rebuffer target"), wait and string.format("%.1f s",wait)),
            row(T("At current rate"), rate and rate>0 and media and media>0 and speed and speed>0 and string.format("%.2f× demand",rate*8/1000000/media/speed)),
        },
    }
    if cache.active and forward and media and media>0 and speed and speed>0 then
        table.insert(page.items,6,row(T("Estimated capacity"),string.format("%.1f s",forward*8/1000000/media/speed)))
    end
    local mode=mp.get_property_native("user-data/neon/disk-mode")
    if not disk and (mode=="bypass" or mode=="fallback") and mp.get_property_bool("demuxer-via-network") then
        table.insert(page.items,4,row(T("Disk buffer"),mode=="bypass" and T("Bypassed") or T("RAM only")))
    end
    if disk then
        local off=disk.ram_only and mp.get_property("cache")=="no"
        local status=disk.failed and T("Interrupted") or disk.retrying and T("Waiting")
            or disk.prefetch_failure and T("Read-ahead paused") or off and T("Off")
            or disk.ram_only and T("RAM only") or disk.metered and T("Metered")
            or (disk.slow or disk.prefetch_reduced) and T("Reduced") or T("Active")
        local reasons={denied=T("Access denied"),gone=T("File unavailable"),limited=T("Rate limited"),identity=T("File unavailable"),transport=T("Interrupted")}
        local detail=reasons[disk.failed and disk.reason or disk.prefetch_failure]
        if detail and detail~=status then status=status.." · "..detail end
        table.insert(page.items,4,row(T("Disk buffer"),status))
        if not disk.ram_only then table.insert(page.items,5,row(T("Ahead on disk"),string.format("%.1f / %d MiB",disk.ahead/1048576,disk.limit))) end
    end
    return page
end

local session_labels = {
    off=T("Off"), primary=T("Primary"), dual=T("Dual"), secondary_only=T("Only secondary"),
    auto=T("Automatic"), anime="Anime", cinema="Cinema", purist="Purist", purist_configured="Purist",
    applied=T("Applied"), matched=T("Matched"), manual=T("Manual"), no_eligible_track=T("No match"),
    automation_disabled=T("Automatic subtitles disabled"), mpv_language_selection=T("mpv language selection"),
    single_track=T("One track available"), partial_failure=T("Partially applied"), mismatch=T("Different selection"),
    custom_visibility=T("Custom visibility"),
    observed=T("Timed pass"), passes_observed=T("Timed pass"), configured=T("Configured"), no_shaders_configured=T("No Neon filters"),
    inactive=T("Inactive"), missing=T("Unavailable"), bypassed=T("Base picture"),
    unverified=T("Unconfirmed"), bypass_unconfirmed=T("Unconfirmed"), unknown=T("Unavailable"),
    AC="AC", BAT=T("Battery"), UNK=T("Power unknown"), Waiting=T("Waiting"), Stable=T("Stable"), ["Buffer low"]=T("Buffer low"),
    Decoding=T("Decoding"), Rendering=T("Rendering"), Timing=T("Timing"), Settling=T("Settling"),
    high="High", balanced="Balanced", lite="Lite",
}

local preference_errors = {
    ["Preferences folder unavailable"] = T("Preferences folder unavailable"),
    ["Cannot read saved preferences"] = T("Cannot read saved preferences"),
    ["Malformed preferences preserved; defaults used"] = T("Malformed preferences preserved; defaults used"),
    ["Invalid saved preferences ignored"] = T("Invalid saved preferences ignored"),
    ["Preferences not saved; retrying"] = T("Preferences not saved; retrying"),
}

local function session_page(state)
    local function object(v) return type(v) == "table" and v or {} end
    local function code(v) return session_labels[v] or "–" end
    local function count(n) return type(n) == "number" and tostring(n) or nil end
    local function filter(item)
        item = object(item)
        local name = type(item.asset) == "string" and item.asset:match("^([%w_%-]+)%.glsl$")
        if name and #name <= 28 then
            return name:gsub("_", " ") .. " · " .. code(item.status)
        end
        return code(item.status)
    end
    local function selection(requested, applied)
        if requested == applied then return code(applied) end
        return code(requested) .. " → " .. code(applied)
    end
    state = object(state)
    if type(state.config_error) == "string" then
        return {title=T("Session"), width=510, items={
            detail(T("Settings"), T("Unavailable")),
            detail(T("Status"), state.config_error),
        }}
    end
    local sub, picture = object(state.subtitles), object(state.picture)
    local items = {
        {label=T("Subtitles"), value=selection(sub.requested, sub.applied), submenu="subtitles",
            disabled=type(state.subtitles)~="table"},
        detail(T("Status"), code(sub.reason or sub.status)),
    }
    if has_picture(state) then items[#items+1]={label=T("Video signal"), submenu="video_signal"} end
    items[#items+1]={label=T("Audio signal"), submenu="audio_signal"}
    if has_motion(state) then
        items[#items+1]=detail(T("Video"), selection(picture.requested, picture.decided))
        items[#items+1]=detail(T("Luma"), filter(picture.luma))
        items[#items+1]=detail(T("Chroma"), filter(picture.chroma))
        items[#items+1]=detail(T("Downscaling"), filter(picture.downscale))
        items[#items+1]=detail(T("Renderer"), code(picture.applied))
        items[#items+1]=detail(T("Playback"), code(picture.pressure))
        append_shader_issues(items,picture)
    end
    items[#items+1]=detail(T("Power"), picture.pending_ac and T("Pending pause") or code(picture.power))
    items[#items+1]={kind="separator"}
    items[#items+1]=detail(T("Overrides"), type(state.overridden_properties) == "table" and tostring(#state.overridden_properties))
    items[#items+1]=detail(T("Write failures"), count(state.property_failures))
    items[#items+1]=detail(T("Worker drops"), count(state.worker_drops))
    local custom = object(state.user_config_overrides)
    if state.user_config_uncertain == true or #custom > 0 then
        items[#items+1] = {kind="separator"}
        items[#items+1] = detail(T("Custom settings"), state.user_config_uncertain == true
            and T("Ownership uncertain") or tostring(#custom))
        for _,key in ipairs(custom) do
            if type(key) == "string" and #key <= 32 and key:match("^[a-z][a-z%-]*$") then
                items[#items+1] = {label=key, disabled=true}
            end
        end
    end
    if type(state.history_error) == "string" then
        items[#items+1] = detail(T("History"), state.history_error)
        if state.history_error=="History contains invalid data" or state.history_error=="Cannot read history" then
            items[#items+1]={label="neon history repair",disabled=true}
        end
    end
    if type(state.preferences_error) == "string" then
        items[#items+1] = {label=preference_errors[state.preferences_error] or T("Preferences unavailable"), disabled=true}
    end
    local status = aniskip_row(state)
    if status then items[#items+1] = status end
    status=skipdb_row(state)
    if status then items[#items+1]=status end
    return {title=T("Session"), width=510, items=items}
end

local binding_prefixes = {
    ["no-osd"]=true,["osd-auto"]=true,["osd-bar"]=true,["osd-msg"]=true,["osd-msg-bar"]=true,
    raw=true,["expand-properties"]=true,repeatable=true,nonrepeatable=true,
    nonscalable=true,scalable=true,async=true,sync=true,
}
local function binding_message(cmd)
    if type(cmd) ~= "string" then return end
    local command,rest=cmd:match("^%s*(%S+)%s*(.*)$")
    while binding_prefixes[command] do command,rest=rest:match("^(%S+)%s*(.*)$") end
    if command~="script-message" and command~="script-binding" then return end
    local name=rest:match('^"([^"]+)"%s') or rest:match('^"([^"]+)"$') or rest:match("^(%S+)")
    if not name or not name:match("^[%w_%-/]+$") then return end
    if command=="script-binding" and name then
        name=name:match("^neon_ui/(.+)$") or (not name:find("/",1,true) and name or nil)
    end
    if name == "neon-potplayer-rclick" or name == "neon-menu-open-keyboard" then return "neon-menu-open-here" end
    if name == "neon-potplayer-rclick-dbl" then return "neon-primary-double" end
    return name
end

local function playback_binding(binding)
    if binding.owner=="console" then return false end
    if binding.owner~="neon_ui" then return true end
    local name=type(binding.cmd)=="string" and binding.cmd:match("script%-binding%s+neon_ui/([%w_%-]+)")
    if not name then return true end
    return not (name:match("^neon%-menu%-") or name:match("^neon%-search%-")
        or name:match("^neon%-input%-guard%-") or name:match("^neon%-guard%-")
        or name:match("^neon%-hub%-") or name=="neon-release-lock"
        or name=="neon-esc-swallow" or name=="neon-activation-swallow")
end

local function canonical_default(key)
    if not key then return end
    if key:lower()=="tab" then return "TAB" end
    return (key:gsub("^(.*)Shift%+([a-zA-Z])$",function(mods,letter) return mods..letter:upper() end))
end

local mouse_labels={
    MBTN_LEFT=T("Left click"),MBTN_RIGHT=T("Right click"),
    MBTN_LEFT_DBL=T("Double left-click"),MBTN_RIGHT_DBL=T("Double right-click"),
}
local function display_binding(key)
    if mouse_labels[key] then return mouse_labels[key] end
    if key=="TAB" then return "Tab" end
    if key=="MENU" then return "Menu" end
    local mods,letter=key:match("^(.*%+)([A-Za-z])$")
    if mods then
        return mods..(letter:match("%u") and not mods:find("Shift+",1,true) and "Shift+" or "")..letter:upper()
    end
    if key:match("^[A-Za-z]$") then
        return (key:match("%u") and "Shift+" or "")..key:upper()
    end
    return key
end

local function effective_bindings(bindings)
    local winners, by_message = {}, {}
    for _,b in ipairs(bindings or {}) do
        local key = b.key
        if type(key) == "string" and type(b.priority) == "number" and b.priority >= 0 and playback_binding(b) then
            local other = winners[key]
            if not other or b.priority > other.priority
                or (b.priority == other.priority and other.is_weak and not b.is_weak) then
                winners[key] = b
            end
        end
    end
    for key,b in pairs(winners) do
        local message = binding_message(b.cmd)
        if message then
            by_message[message] = by_message[message] or {}
            table.insert(by_message[message],key)
        end
    end
    return winners,by_message
end

function M.shortcut_hint(message,bindings,preferred)
    local _,by_message=effective_bindings(bindings)
    local keys=by_message[message] or {}
    local default=canonical_default(preferred)
    local candidates={}
    for _,key in ipairs(keys) do
        local label=display_binding(key)
        if safe_label(label)==label and #R.utf8_chars(label)<=32 then
            if key==default then return label end
            candidates[#candidates+1]=label
        end
    end
    table.sort(candidates,function(a,b) return #a==#b and a<b or #a<#b end)
    return candidates[1]
end

function M.shortcuts(actions, bindings)
    local winners,by_message=effective_bindings(bindings)
    local labels = {}
    for _,a in ipairs(actions) do
        local keys = by_message[a.script_message] or {}
        table.sort(keys)
        if a.default_binding or #keys>0 then
            local display={}
            for _,key in ipairs(keys) do display[#display+1]=display_binding(key) end
            local value = #display > 0 and table.concat(display,", ") or T("Unassigned")
            local default=canonical_default(a.default_binding)
            local other = winners[default]
            if other and binding_message(other.cmd) ~= a.script_message then
                local source = safe_label(other.owner)
                    or (other.section=="default" and (other.is_weak and "mpv" or "input.conf")
                        or safe_label(other.section)) or "mpv"
                value = value.."   ·   "..display_binding(default).." "..T("overridden by").." "..source
            end
            labels[#labels+1] = T(a.default_label).."    "..value
        end
    end
    return labels
end

local function show_shortcuts()
    local raw = mp.get_property_native("user-data/neon/actions")
    local actions = type(raw)=="string" and require("mp.utils").parse_json(raw)
    local bindings = mp.get_property_native("input-bindings")
    if not has_input or type(actions)~="table" or type(bindings)~="table" then
        R.notice(T("Shortcuts unavailable"),1.5)
        return
    end
    local labels = M.shortcuts(actions,bindings)
    M.open_input("select", {prompt=T("Keyboard and mouse"),items=labels,submit=function(i)
        if labels[i] then R.notice(labels[i],2.5) end
    end})
end

local function copy_text(value, notice)
    if value=="" or not mp.set_property("clipboard/text",value) then
        R.notice(T("Could not copy"),1.5)
    else
        R.notice(notice,1.2)
    end
end

local function build_tools(state)
    local hud = (state and state.hud_visible) or false
    local page = {
        title = T("Tools"),
        focus = 0,
        width = 390,
        items = {
            {
                label = T("Open from clipboard"),
                action = M.open_clipboard,
            },
            {
                label = T("Copy path / URL"),
                disabled = mp.get_property("path","")=="",
                action = function()
                    copy_text(mp.get_property("path", ""), T("Copied path"))
                end,
            },
            {
                label = T("Copy title"),
                disabled = mp.get_property("path","")=="",
                action = function()
                    local path = mp.get_property("path","")
                    local title = path~="" and M.display_title(path, mp.get_property("media-title","")) or ""
                    copy_text(title, T("Copied title"))
                end,
            },
            {
                label = T("Copy subtitle"),
                disabled = mp.get_property("sub-text","")=="" and mp.get_property("secondary-sub-text","")=="",
                action = function()
                    local text=mp.get_property("sub-text", "")
                    if text=="" then text=mp.get_property("secondary-sub-text","") end
                    copy_text(text, T("Copied subtitle"))
                end,
            },
            { kind = "separator" },
            {
                label = T("Export A-B clip"),
                value = (state and state.clip_exporting) and T("Exporting clip") or T("Keyframe cut"),
                disabled = not state or state.clip_exporting or not mp.get_property_bool("seekable")
                    or mp.get_property("path","")=="" or mp.get_property("path",""):find("://",1,true)~=nil
                    or not (mp.get_property_number("ab-loop-a",-1)>=0
                        and mp.get_property_number("ab-loop-b",-1)>mp.get_property_number("ab-loop-a",-1)),
                action = function() mp.commandv("script-message", "neon-export-ab-clip", string.format("%.0f", state.generation)) end,
            },
            {
                label = T("Render HUD"), toggle = (hud),
                disabled = not state or not has_picture(state),
                value = not has_picture(state) and T("Unavailable") or nil,
                pill = has_picture(state) and hud and "ON" or nil,
                pill_active = has_picture(state) and hud,
                keep_open = true,
                action = function() mp.commandv("script-message", "neon-hud-toggle") end,
            },
            {
                label = T("Buffer"),
                value = M.buffer_summary(),
                submenu = "buffer",
            },
            { kind = "separator" },
            {label = T("Keyboard and mouse"), action = show_shortcuts},
            {label = T("About Neon"), disabled = not state, action = function() open_preferences("about") end},
            {label = T("Session"), submenu = "session"},
            {kind = "separator"},
            {
                label = T("Playback stats"),
                action = function() mp.commandv("script-binding", "stats/display-stats-toggle") end,
            },
            {
                label = T("File information"),
                action = function() mp.commandv("script-binding", "stats/display-page-5") end,
            },
            {
                label = T("mpv binding inspector"),
                action = function() mp.commandv("script-binding", "stats/display-page-4") end,
            },
        },
    }
    if M.recovery then
        local held=M.recovery
        table.insert(page.items,1,{label=T("Cancel reconnect"),recovery_action=true,action=held.cancel})
        table.insert(page.items,1,{label=T("Retry now"),recovery_action=true,action=held.retry})
    end
    return page
end

function M.build_page(id, state)
    if id=="queue_item" then return item_page() end
    if id=="clear_upcoming" then return clear_page() end
    if id=="recent" then return recent_actions() end
    if id=="moments" then return moments_page(state) end
    if id:match("^moment:[0-9a-f]+$") then return moment_page(state,id:sub(8),false) end
    if id:match("^moment%-delete:[0-9a-f]+$") then return moment_page(state,id:sub(15),true) end
    if id=="clear_history" then
        return {title=T("Clear Neon history"),width=320,items={
            {label=T("Cancel"),back=true},
            {label=T("Clear all positions"),action=function()
                mp.commandv("script-message","neon-history-forget","clear-confirmed")
            end}
        }}
    end
    if id == "audio_sync" then return audio_sync() end
    if id == "audio_signal" then return audio_signal() end
    if id == "editions" then return editions_page() end
    if id == "video_signal" then return video_signal(state) end
    if id == "buffer" then return buffer_page(state) end
    if id == "root" then return build_root(state) end
    if id == "playlist" then return build_playlist(state) end
    if id == "chapters" then return build_chapters(state) end
    if id == "segments" then return build_segments(state) end
    if id == "anilist" then return build_anilist() end
    if id:match("^anilist%-entry:") then return build_anilist_entry(id,state) end
    if id:match("^segment:") then return build_segment_detail(id,state) end
    if id == "audio" then return build_audio(state) end
    if id == "track_continuity" then return build_track_continuity(state) end
    if id == "audio_devices" then return build_audio_devices() end
    if id == "acoustics" then return build_acoustics(state) end
    if id == "subtitles" then return build_subtitles(state) end
    if id == "dialogue_navigation" then return build_dialogue_navigation(state) end
    if id == "sub_primary" then return build_sub_tracks(false, state) end
    if id == "sub_secondary" then return build_sub_tracks(true, state) end
    if id == "video" then return build_video(state) end
    if id == "shader_modes" then return build_shader_modes(state) end
    if id == "playback" then return build_playback(state) end
    if id == "ab_loop" then return build_loop(state) end
    if id == "loop_count" then return build_loop_count(state) end
    if id == "sleep_timer" then return build_sleep() end
    if id == "speed" then return build_speed() end
    if id == "window" then return build_window() end
    if id == "session" then return session_page(state) end
    if id == "tools" then return build_tools(state) end
    return build_root(state)
end

return M
