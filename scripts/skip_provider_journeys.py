"""Real mpv skip discovery against isolated AniList, AniSkip and SkipDB fixtures."""
import json
import os
from pathlib import Path
import shutil
import ssl
import subprocess
import tempfile
import threading

from e2e_smoke import BAD_OUTPUT_MARKERS, ROOT, locate_binaries
from https_fixture import ProviderProxy, certificate

HOSTS = ("graphql.anilist.co", "api.aniskip.com", "api.skipdb.tv")
TITLE = "JoJo's Bizarre Adventure Season 2"
DRIVER = r"""
local mp=require "mp"
local utils=require "mp.utils"
package.path=os.getenv("NEON_TEST_UI").."/?.lua;"..package.path
local input=require "mp.input"
local pages=require "pages"
local step,start=1,mp.get_time()
local old_generation,old_revision,old_request,origin
local finished=false
mp.set_property_number("user-data/neon/mal_id",11111)
mp.set_property_number("user-data/neon/episode",1)
local function read(key)
    return utils.parse_json(mp.get_property_native("user-data/neon/"..key) or "{}") or {}
end
local function row(page,label)
    for _,item in ipairs(pages.build_page(page,read("state")).items) do
        if item.label==label then return item end
    end
    error("Missing row "..page.." / "..label)
end
local function pos() return mp.get_property_number("time-pos",-1) end
local function at(target) return not mp.get_property_bool("seeking") and math.abs(pos()-target)<.25 end
local function advance() step=step+1;start=mp.get_time() end
local function fail(err)
    finished=true
    print("SKIP_PROVIDER_FAIL",step,err,mp.get_property_native("user-data/neon/state",""),
          mp.get_property_native("user-data/neon/segments",""))
    mp.commandv("quit","1")
end
mp.add_periodic_timer(.05,function()
    if finished then return end
    local ok,err=pcall(function()
        if mp.get_time()-start>10 then error("stage timed out at "..pos()) end
        local s=read("state")
        local catalog=read("segments")
        if not s.generation or s.generation==0 or catalog.generation~=s.generation then return end
        if step==1 and mp.get_time()-start>.9 then
            assert(s.aniskip_status=="Find title on AniList or enter MAL ID",
                "Persistent user-data started an unrequested lookup: "..tostring(s.aniskip_status))
            assert(#catalog.items==0)
            old_generation=s.generation
            input.get=function(args)
                assert(args.default_text=="JoJo's Bizarre Adventure Season 2",args.default_text)
                args.submit(args.default_text)
            end
            row("anilist","Search anime title").action();advance()
        elseif step==2 then
            local data=read("anilist")
            if not data.candidates or #data.candidates==0 then return end
            assert(#data.candidates==2)
            old_request=data.request
            local candidate=row("anilist","JoJo's Bizarre Adventure Season 2")
            assert(candidate.submenu)
            input.get=function(args)
                assert(args.default_text=="3",args.default_text)
                args.submit(args.default_text)
            end
            row(candidate.submenu,"Use this entry on AniSkip").action();advance()
        elseif step==3 and s.aniskip_status=="Skip times updated" then
            assert(#catalog.items==2 and catalog.items[1].source=="aniskip" and catalog.items[2].source=="aniskip")
            local opening=row("segments","Opening")
            assert(row(opening.submenu,"Source").value=="AniSkip")
            assert(not row(opening.submenu,"Skip to end").disabled)
            mp.commandv("seek","13","absolute+exact");advance()
        elseif step==4 and at(13) then
            mp.set_property_number("speed",3);mp.set_property_bool("pause",false);advance()
        elseif step==5 and pos()>16 then
            assert(pos()<24,"Community opening auto-skipped without consent")
            local active=read("skip")
            if not active.active then return end
            assert(active.label=="Skip Opening" and active.end_time==35)
            mp.set_property_bool("pause",true);origin=pos()
            row(row("segments","Opening").submenu,"Skip to end").action();advance()
        elseif step==6 and at(35) then
            mp.commandv("script-message","neon-skip-undo");advance()
        elseif step==7 and at(origin) then
            input.get=function(args) args.submit("tt0000001 2 3") end
            row("segments","Find on SkipDB").action();advance()
        elseif step==8 and s.skipdb_status=="SkipDB markers updated" then
            assert(#catalog.items==2 and catalog.items[1].source=="skipdb" and catalog.items[2].source=="skipdb")
            local page=row("segments","Opening").submenu
            assert(row(page,"Source").value=="SkipDB")
            assert(row(page,"Duration match").value=="Exact" and row(page,"Provider confidence").value=="92%")
            page=row("segments","Ending").submenu
            assert(row(page,"Skip to end").disabled and not row(page,"Go to start").disabled)
            old_revision=catalog.revision
            input.get=function(args) args.submit("tt0000002 2 3") end
            row("segments","Find on SkipDB").action();advance()
        elseif step==9 and s.skipdb_status=="SkipDB returned a different title or episode" then
            assert(catalog.revision==old_revision and #catalog.items==2 and catalog.items[1].source=="skipdb")
            mp.commandv("playlist-next","force");advance()
        elseif step==10 and s.generation>old_generation and not mp.get_property_bool("seeking")
            and mp.get_time()-start>.5 then
            assert(#catalog.items==0 and s.aniskip_status=="Find title on AniList or enter MAL ID",
                "Episode change did not clear previous provider evidence")
            assert(mp.get_property_native("user-data/neon/anilist-title-hint")=="","Special episode produced unsafe title hint")
            assert(mp.get_property_native("user-data/neon/aniskip-episode-hint")=="","Special episode produced unsafe episode hint")
            mp.commandv("script-message","neon-lookup-episode",tostring(old_generation),"22222","3")
            mp.commandv("script-message","neon-anilist-choose",tostring(old_generation),tostring(old_request),"2002","3")
            mp.commandv("script-message","neon-segment-jump",tostring(old_generation),tostring(old_revision),"0","end")
            advance()
        elseif step==11 and mp.get_time()-start>.6 then
            assert(pos()<1 and #catalog.items==0,"Stale episode actions changed new playback")
            finished=true;print("SKIP_PROVIDER_OK");mp.commandv("quit")
        end
    end)
    if not ok then fail(err) end
end)
"""


def responses(duration):
    def body(value):
        return 200, json.dumps(value).encode()
    def anilist(method, headers, payload):
        request = json.loads(payload)
        assert method == "POST" and request["variables"] == {"title": TITLE}
        assert "authorization" not in headers
        return body({"data": {"Page": {"pageInfo": {"hasNextPage": False}, "media": [
            {"id": 2001, "idMal": 22221, "title": {"english": "JoJo's Bizarre Adventure"},
             "format": "TV", "seasonYear": 2012, "episodes": 26},
            {"id": 2002, "idMal": 22222, "title": {"english": TITLE},
             "format": "TV", "seasonYear": 2014, "episodes": 24}
        ]}}})
    def marker(start, end, confidence):
        return {"start_ms": start, "end_ms": end, "confidence": confidence,
                "match": "exact", "adjusted": False, "offset_ms": 0}
    skipdb = {"imdb_id": "tt0000001", "season": 2, "episode": 3,
              "segments": {"intro": marker(8000, 18000, .92), "outro": marker(70000, 90000, .98),
                           "recap": None, "preview": None}}
    ani = {"found": True, "results": [
        {"interval": {"startTime": 15, "endTime": 35}, "skipType": "op", "episodeLength": 90},
        {"interval": {"startTime": 65, "endTime": 80}, "skipType": "ed", "episodeLength": 90}
    ]}
    return {
        (HOSTS[0], "/"): anilist,
        (HOSTS[1], "/v2/skip-times/22222/3?types[]=op&types[]=ed&types[]=recap&episodeLength=90"): body(ani),
        (HOSTS[2], f"/api/segments?imdb_id=tt0000001&duration={duration:.3f}&adjust=none&season=2&episode=3"): body(skipdb),
        (HOSTS[2], f"/api/segments?imdb_id=tt0000002&duration={duration:.3f}&adjust=none&season=2&episode=3"): body(skipdb),
    }


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-skip-provider-") as directory:
        root = Path(directory)
        ca, cert, key = certificate(root, HOSTS)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        (root / "neon.toml").write_text("schema_version=2\n[hardware]\ntier='lite'\n"
                                       "[video]\nshader_mode='anime'\n[skip]\nenabled=true\naniskip=true\nauto_skip=true\n")
        clip = root / "[SubsPlease] JoJo's Bizarre Adventure (Season 2) - 03 [1080p].mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=s=160x90:r=24:d=90",
                        "-f", "lavfi", "-i", "anullsrc=d=90", "-map", "0:v", "-map", "1:a",
                        "-c:v", "mpeg4", "-c:a", "aac", "-metadata:s:a:0", "language=jpn", clip],
                       check=True, timeout=20)
        duration = float(subprocess.check_output(["ffprobe", "-v", "error", "-show_entries",
                                                  "format=duration", "-of", "default=nw=1:nk=1", clip], text=True))
        special = root / "[SubsPlease] JoJo's Bizarre Adventure (OVA) - 03 [1080p].mkv"
        shutil.copyfile(clip, special)
        driver = root / "driver.lua"
        driver.write_text(DRIVER)
        with ProviderProxy(tls, responses(duration)) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            proxy = f"http://127.0.0.1:{server.server_address[1]}"
            env = dict(os.environ, HTTPS_PROXY=proxy, https_proxy=proxy, HTTP_PROXY=proxy, http_proxy=proxy,
                       ALL_PROXY=proxy, all_proxy=proxy, NO_PROXY="", no_proxy="",
                       NEON_METADATA_CA_BUNDLE=str(ca), NEON_PRIVATE="0", NEON_OFFLINE="0",
                       NEON_ONLINE_SUBS="0", NEON_OPENSUBTITLES_KEY="", NEON_OPENSUBTITLES_TOKEN="",
                       NEON_SUBDL_KEY="", NEON_TEST_UI=str(ROOT / "ui/neon_ui"), NEON_LANGUAGE="en")
            try:
                result = subprocess.run(["mpv", f"--config-dir={root}", f"--script={plugin}",
                                         f"--script={driver}", "--pause", "--vo=null", "--ao=null",
                                         "--hwdec=no", "--ytdl=no", "--sub-auto=no", "--term-status-msg=", clip, special],
                                        env=env, text=True, capture_output=True, timeout=100)
            finally:
                server.shutdown()
                thread.join(timeout=5)
        out = result.stdout + result.stderr
        if result.returncode or "SKIP_PROVIDER_OK" not in out or any(m in out for m in BAD_OUTPUT_MARKERS):
            raise SystemExit(f"{out[-10000:]}\nFixture requests: {server.seen}\nUnexpected: {server.unexpected}")
        assert not server.unexpected, server.unexpected
        assert set(server.seen) == set(server.responses) and len(server.seen) == len(server.responses), server.seen
        print("Explicit anime identity, provider attribution, manual community skips and episode isolation passed")


if __name__ == "__main__":
    main()
