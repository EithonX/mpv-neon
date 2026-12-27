"""Exercise real mpv discovery over an isolated HTTPS provider fixture."""
import json
import os
from pathlib import Path
import ssl
import subprocess
import tempfile
import threading

from e2e_smoke import BAD_OUTPUT_MARKERS, ROOT, locate_binaries
from https_fixture import ProviderProxy, certificate

HOSTS = ("api.gestdown.info", "v3-cinemeta.strem.io",
         "opensubtitles-v3.strem.io", "subs5.strem.io")
FIXTURES = ROOT / "crates/plugin/tests/fixtures/providers"
GEST_ID = "0000000000000000000001"
GEST_SUB = "sp_0000000000000000000006_ep_3"
STREMIO_FILE = "/en/download/subencoding-stremio-utf8/src-api/file/"
DRIVER = r"""
local mp=require "mp"
local utils=require "mp.utils"
package.path=os.getenv("NEON_TEST_UI").."/?.lua;"..package.path
local input=require "mp.input"
local pages=require "pages"
local step,start=1,mp.get_time()
local finished=false
local original,second,original_path,second_path,local_id,hindi,hindi_path,stale_identity,stale_submit
local last_finder
local function read(key)
    return utils.parse_json(mp.get_property_native("user-data/neon/"..key) or "{}") or {}
end
local function row(label)
    for _,item in ipairs(pages.build_page("sub_secondary",read("state")).items) do
        if item.label==label then return item end
    end
    error("Missing row: "..label)
end
local function choice(request,index)
    local key="online:"..request..":"..index
    for _,item in ipairs(pages.build_page("sub_secondary",read("state")).items) do
        if item.key==key then return item end
    end
    error("Missing choice: "..key)
end
local function find_track(id)
    for _,track in ipairs(mp.get_property_native("track-list") or {}) do
        if track.type=="sub" and track.id==id then return track end
    end
end
local function external_count()
    local count=0
    for _,track in ipairs(mp.get_property_native("track-list") or {}) do
        if track.type=="sub" and track.external then count=count+1 end
    end
    return count
end
local function exists(path)
    local f=io.open(path,"rb")
    if f then f:close(); return true end
    return false
end
local function search(provider,language)
    input.select=function(args)
        for i,label in ipairs(args.items) do
            if label:find(provider,1,true) then args.submit(i);return end
        end
        error("Missing provider "..provider)
    end
    input.get=function(args) args.submit("Example Series S02E03 | "..(language or "en")) end
    row("Find subtitles").action()
end
local function verify_source(id,source)
    local catalog=read("catalog")
    local info=catalog.tracks and catalog.tracks[tostring(id)]
    if not info or info.source~=source then return false end
    for _,item in ipairs(pages.build_page("sub_secondary",read("state")).items) do
        if type(item.key)=="string" and item.key:find("subtitle:",1,true)==1
            and item.value==source and item.pill_active then return true end
    end
    return false
end
local function remove(source)
    input.select=function(args)
        assert(args.prompt=="Remove from this file")
        for i,label in ipairs(args.items) do
            if label:find(source,1,true) then args.submit(i);return end
        end
        error("Missing external subtitle "..source)
    end
    row("Remove external subtitle").action()
end
local function advance()
    step=step+1;start=mp.get_time()
end
local function success()
    finished=true;print("ONLINE_JOURNEY_OK");mp.commandv("quit")
end
local function fail(err)
    if finished then return end
    finished=true
    print("ONLINE_JOURNEY_FAIL",step,err,mp.get_property_native("user-data/neon/finder",""))
    mp.commandv("quit","1")
end
mp.add_periodic_timer(.05,function()
    if finished then return end
    local ok,err=pcall(function()
        if mp.get_time()-start>12 then error("stage timed out") end
        local s=read("state")
        local c=read("catalog")
        if not s.generation or s.generation==0 or c.generation~=s.generation then return end
        local raw=mp.get_property_native("user-data/neon/finder","")
        if raw~=last_finder then
            last_finder=raw
            local data=read("finder")
            if data.ui_ticket then pages.finder_update(data) end
        end
        local result=read("finder")
        local outcome=result.outcome or {}
        if step==1 then
            mp.commandv("script-message","neon-select-sub","sid","1",tostring(s.generation))
            advance()
        elseif step==2 and s.track_continuity.primary=="manual" then
            search("Gestdown");advance()
        elseif step==3 and result.items and result.commits[1]==false then
            assert(#result.items==1)
            choice(result.request,1).action();advance()
        elseif step==4 and result.items and result.commits[1]==true then
            assert(#result.items==1)
            choice(result.request,1).action();advance()
        elseif step==5 and outcome.status=="track_ready" then
            original=outcome.track
            if mp.get_property_number("secondary-sid")~=original or not verify_source(original,"Gestdown") then return end
            assert(mp.get_property_number("sid")==1 and external_count()==1)
            original_path=find_track(original)["external-filename"]
            assert(exists(original_path))
            search("Stremio");advance()
        elseif step==6 and result.prompt=="Stremio · OpenSubtitles" and result.items and result.commits[1]==false then
            choice(result.request,1).action();advance()
        elseif step==7 and result.items and result.commits[1]==true and not result.outcome then
            assert(#result.items==3)
            choice(result.request,1).action();advance()
        elseif step==8 and outcome.status=="track_ready" then
            assert(outcome.track==original and external_count()==1)
            assert(mp.get_property_number("secondary-sid")==original and mp.get_property_number("sid")==1)
            assert(verify_source(original,"Gestdown"))
            choice(result.request,2).action();advance()
        elseif step==9 and outcome.status=="track_ready" and outcome.track~=original then
            second=outcome.track
            if mp.get_property_number("secondary-sid")~=second or not verify_source(second,"Stremio · OpenSubtitles") then return end
            assert(external_count()==2 and mp.get_property_number("sid")==1 and find_track(original))
            second_path=find_track(second)["external-filename"]
            assert(exists(original_path) and exists(second_path))
            choice(result.request,3).action();advance()
        elseif step==10 and outcome.status=="failed" then
            assert(outcome.error=="Rate limited · Try another source",outcome.error)
            assert(mp.get_property_number("sid")==1 and mp.get_property_number("secondary-sid")==second)
            assert(external_count()==2 and result.items and #result.items==3)
            search("Stremio","hi");advance()
        elseif step==11 and result.items and result.commits[1]==false then
            choice(result.request,1).action();advance()
        elseif step==12 and result.items and result.commits[1]==true and not result.outcome then
            assert(#result.items==1)
            choice(result.request,1).action();advance()
        elseif step==13 and outcome.status=="track_ready" then
            hindi=outcome.track
            assert(hindi~=original and hindi~=second,"Wrong-language duplicate reused an English track")
            if mp.get_property_number("secondary-sid")~=hindi or not verify_source(hindi,"Stremio · OpenSubtitles") then return end
            assert(find_track(hindi).lang=="hi" and external_count()==3)
            hindi_path=find_track(hindi)["external-filename"]
            assert(exists(hindi_path))
            remove("#"..hindi.." ");advance()
        elseif step==14 and not find_track(hindi) and not exists(hindi_path) then
            if mp.get_property("secondary-sid")~="no" then return end
            assert(mp.get_property_number("sid")==1 and external_count()==2)
            mp.commandv("script-message","neon-select-sub","secondary-sid",tostring(second),tostring(s.generation))
            advance()
        elseif step==15 and mp.get_property_number("secondary-sid")==second then
            remove("Gestdown");advance()
        elseif step==16 and not find_track(original) and not exists(original_path) then
            assert(mp.get_property_number("sid")==1 and mp.get_property_number("secondary-sid")==second)
            assert(external_count()==1 and exists(second_path))
            remove("Stremio");advance()
        elseif step==17 and not find_track(second) and not exists(second_path) then
            if mp.get_property("secondary-sid")~="no" then return end
            assert(mp.get_property_number("sid")==1 and external_count()==0)
            input.get=function(args) args.submit(os.getenv("NEON_LOCAL_CAPTION")) end
            row("Load subtitle file").action();advance()
        elseif step==18 and external_count()==1 then
            local_id=mp.get_property_number("secondary-sid")
            if not local_id then return end
            assert(exists(os.getenv("NEON_LOCAL_CAPTION")))
            stale_identity=utils.format_json(find_track(local_id))
            input.select=function(args)
                assert(#args.items==1 and args.items[1]:find("Local English",1,true))
                stale_submit=args.submit
            end
            row("Remove external subtitle").action()
            assert(stale_submit)
            assert(mp.commandv("sub-remove",tostring(local_id)))
            assert(mp.commandv("sub-add",os.getenv("NEON_REPLACEMENT_CAPTION"),"auto","Replacement","eng"))
            advance()
        elseif step==19 and find_track(local_id)
            and find_track(local_id).title=="Replacement" then
            stale_submit(1)
            mp.commandv("script-message","neon-remove-sub",tostring(local_id),tostring(s.generation),stale_identity)
            advance()
        elseif step==20 and mp.get_time()-start>.3 then
            assert(find_track(local_id) and find_track(local_id).title=="Replacement",
                "Stale removal discarded a different external subtitle")
            assert(exists(os.getenv("NEON_LOCAL_CAPTION")) and exists(os.getenv("NEON_REPLACEMENT_CAPTION")))
            mp.commandv("script-message","neon-select-sub","secondary-sid",tostring(local_id),tostring(s.generation))
            advance()
        elseif step==21 and mp.get_property_number("secondary-sid")==local_id then
            remove("Replacement");advance()
        elseif step==22 and not find_track(local_id) and mp.get_property("secondary-sid")=="no" then
            assert(mp.get_property_number("sid")==1 and exists(os.getenv("NEON_LOCAL_CAPTION"))
                and exists(os.getenv("NEON_REPLACEMENT_CAPTION")))
            success()
        end
    end)
    if not ok then fail(err) end
end)
"""




def routes():
    fixture = json.loads((FIXTURES / "public.json").read_text())
    fixture["gest_tracks"]["matchingSubtitles"][0]["subtitleId"] = GEST_SUB
    fixture["gest_tracks"]["matchingSubtitles"][0]["downloadUri"] = f"/subtitles/download/{GEST_SUB}"
    first = fixture["stremio_series"]["subtitles"][0]
    second = dict(first, id="102", url=f"https://subs5.strem.io{STREMIO_FILE}102",
                  subtitleFileName="Example.Series.S02E03.en.Dialogue.srt",
                  movieReleaseName="Example.Series.S02E03.ALT")
    third = dict(first, id="103", url=f"https://subs5.strem.io{STREMIO_FILE}103",
                 subtitleFileName="Example.Series.S02E03.en.srt",
                 movieReleaseName="Example.Series.S02E03.LIMIT")
    # Fixture order is deterministic, and exact duplicate URL is filtered by provider.
    hindi_file = STREMIO_FILE.replace("/en/", "/hi/") + "104"
    hindi = dict(first, id="104", lang="hin", url=f"https://subs5.strem.io{hindi_file}",
                 subtitleFileName="Example.Series.S02E03.hi.srt")
    stremio = {"subtitles": [first, first.copy(), second, third, hindi]}
    shared = (FIXTURES / "sample.srt").read_bytes()
    different = b"1\n00:00:00,000 --> 00:00:02,000\nSecond synthetic caption.\n"
    def body(value):
        return 200, json.dumps(value).encode()
    return {
        (HOSTS[0], "/shows/search/Example%20Series"): body(fixture["gest_titles"]),
        (HOSTS[0], f"/subtitles/get/{GEST_ID}/2/3/English"): body(fixture["gest_tracks"]),
        (HOSTS[0], f"/subtitles/download/{GEST_SUB}"): (200, shared),
        (HOSTS[1], "/catalog/series/top/search=Example%20Series.json"): body(fixture["cine_series"]),
        (HOSTS[2], "/subtitles/series/tt0000001:2:3.json"): body(stremio),
        (HOSTS[3], STREMIO_FILE + "101"): (200, shared),
        (HOSTS[3], STREMIO_FILE + "102"): (200, different),
        (HOSTS[3], STREMIO_FILE + "103"): (429, b"rate limited"),
        (HOSTS[3], hindi_file): (200, shared),
    }




def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-online-journey-") as directory:
        root = Path(directory)
        ca, cert, key = certificate(root, HOSTS)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        (root / "neon.toml").write_text("schema_version=2\n[hardware]\ntier='lite'\n")
        captions = root / "Local English.srt"
        captions.write_text("1\n00:00:00,000 --> 00:00:02,000\nLocal caption\n")
        replacement = root / "Replacement.srt"
        replacement.write_text("1\n00:00:00,000 --> 00:00:02,000\nReplacement caption\n")
        clip = root / "Example Series S02E03.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=size=160x90:duration=6",
                        "-f", "lavfi", "-i", "anullsrc=d=6", "-i", captions, "-map", "0:v", "-map", "1:a",
                        "-map", "2:s", "-c:v", "mpeg4", "-c:a", "aac", "-c:s", "srt",
                        "-metadata:s:a:0", "language=eng", "-metadata:s:s:0", "language=eng",
                        "-metadata:s:s:0", "title=Signs & Songs", clip], check=True, timeout=15)
        driver = root / "driver.lua"
        driver.write_text(DRIVER)
        with ProviderProxy(tls, routes()) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            proxy = f"http://127.0.0.1:{server.server_address[1]}"
            env = dict(os.environ, HTTPS_PROXY=proxy, https_proxy=proxy, HTTP_PROXY=proxy, http_proxy=proxy,
                       ALL_PROXY=proxy, all_proxy=proxy, NO_PROXY="", no_proxy="",
                       NEON_SUBTITLE_CA_BUNDLE=str(ca), NEON_PRIVATE="0", NEON_OFFLINE="0",
                       NEON_ONLINE_SUBS="1", NEON_GESTDOWN="1", NEON_STREMIO_SUBS="1",
                       NEON_OPENSUBTITLES_KEY="", NEON_OPENSUBTITLES_TOKEN="", NEON_SUBDL_KEY="",
                       NEON_TEST_UI=str(ROOT / "ui/neon_ui"), NEON_LOCAL_CAPTION=str(captions),
                       NEON_REPLACEMENT_CAPTION=str(replacement))
            try:
                result = subprocess.run(["mpv", f"--config-dir={root}", f"--script={plugin}",
                                         f"--script={driver}", "--pause", "--vo=null", "--ao=null",
                                         "--ytdl=no", "--sub-auto=no", "--term-status-msg=", clip],
                                        env=env, text=True, capture_output=True, timeout=100)
            finally:
                server.shutdown()
                thread.join(timeout=5)
        out = result.stdout + result.stderr
        if result.returncode or "ONLINE_JOURNEY_OK" not in out or any(m in out for m in BAD_OUTPUT_MARKERS):
            raise SystemExit(f"{out[-10000:]}\nFixture requests: {server.seen}\nUnexpected: {server.unexpected}")
        assert not server.unexpected, server.unexpected
        assert set(server.seen) == set(server.responses), server.seen
        print("Online provider discovery, duplicate content, failed fetch and external track removal passed")


if __name__ == "__main__":
    main()
