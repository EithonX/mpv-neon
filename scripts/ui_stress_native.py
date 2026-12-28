"""Seeded actual mpv 0.42 UI stress. Uses a disposable synthetic media/profile."""
import argparse
from collections import deque
import hashlib
import json
import os
from pathlib import Path
import random
import shutil
import subprocess
import sys
import tempfile
import time

from e2e_smoke import locate_binaries
from osd_journeys import Player, copy_text_fonts, ROOT

PROBE = r'''
-- Test-only readback in the copied Lua script; no production debug endpoint.
mp.register_script_message("neon-ui-stress-probe",function(ticket)
    local w,h,real=osd_dims()
    local models={}
    local first=#panels>0 and (panels[#panels].visible_from or 1) or 1
    for i,p in ipairs(panels) do
        local rows={}
        local selected=p.items[p.selected]
        for j=p.scroll,math.min(#p.items,p.scroll+p.max_rows-1) do
            local r=p.items[j]
            rows[#rows+1]={index=j,key=r.key or r.submenu or r.queue_id,label=r.label or "",
                submenu=r.submenu,disabled=r.disabled==true,separator=r.kind=="separator",
                slider=r.kind=="slider",rect=R.panel_row_rect(p,j),queue_id=r.queue_id,track_x=r._track_x,track_w=r._track_w}
        end
        models[i]={id=p.id,x=p.x,y=p.y,w=p.w,h=p.h,scroll=p.scroll,max_rows=p.max_rows,
            selected=p.selected,selected_key=selected and (selected.key or selected.submenu or selected.queue_id),
            selected_disabled=selected and (selected.disabled==true or selected.kind=="separator"),
            parent_key=p.parent_key,back=R.back_rect(p),visible=i>=first,rows=rows,max_scroll=p.max_scroll}
    end
    local sh={}
    for i,r in pairs(search_hits) do sh[#sh+1]={index=i,x=r.x,y=r.y,w=r.w,h=r.h} end
    local hh={}
    for i,r in ipairs(hub_hits) do hh[i]={index=i,x=r.x,y=r.y,w=r.w,h=r.h,key=r.key} end
    local first_hit=search_state and type(search_state.results)=="table" and search_state.results[1]
    mp.set_property_native("user-data/neon-stress/probe",{ticket=ticket,w=w,h=h,real=real,
        menu=menu_open,search=search_open,locked=locked,input=Pages.input_active(),hub=hub_keys_bound,
        hidden=pause_indicator_hidden,cursor=cursor_owner.enabled==true,models=models,
        search_rect=search_rect,search_hits=sh,search_selected=search_selected,search_query=search_query,
        search_ticket=search_ticket,search_slot=search_slot,search_id=search_id,search_generation=search_context and search_context.generation,
        search_status=search_state and search_state.status,search_first=type(first_hit)=="table" and first_hit.snippet,
        hub_hits=hh,hub_selected=hub_selected,playlist_pos=mp.get_property_number("playlist-playing-pos",-1),
        path=mp.get_property("path",""),generation=telemetry and telemetry.generation,
        entry_guard=menu_entry_guard,mouse_x=select(1,mp.get_mouse_pos()),mouse_y=select(2,mp.get_mouse_pos()),
        widget_render_w=overlay_frames[widget_ov] and overlay_frames[widget_ov].w,
        widget_render_h=overlay_frames[widget_ov] and overlay_frames[widget_ov].h,
        menu_render_w=overlay_frames[menu_ov] and overlay_frames[menu_ov].w,
        menu_render_h=overlay_frames[menu_ov] and overlay_frames[menu_ov].h,
        now=mp.get_time()})
end)
'''

PAGES = ("root", "playlist", "chapters", "audio", "subtitles", "sub_primary", "sub_secondary",
         "video", "shader_modes", "playback", "speed", "window", "tools", "session", "buffer",
         "audio_signal", "video_signal", "dialogue_navigation", "audio_sync", "acoustics",
         "track_continuity", "ab_loop", "moments")
SAFE_ACTIONS = {"Mute", "Loop playlist", "Visible", "Visibility", "Deband", "Loop file", "Full dialogue",
                "Always on top", "Window border", "Title bar", "Mode: primary", "Mode: dual", "Mode: off"}
DIMS = ((640, 360), (1280, 720), (240, 180), (320, 240), (360, 640), (800, 600), (160, 90))
KEYS = ("UP", "DOWN", "LEFT", "RIGHT", "HOME", "END", "PGUP", "PGDWN", "WHEEL_UP", "WHEEL_DOWN")
UNICODE = ("a", "x", "w", "Ñ", "Ó", "界", "z", "g")


def contained(box, outer):
    return (box["x"] >= outer["x"] and box["y"] >= outer["y"] and box["w"] > 0 and box["h"] > 0
            and box["x"] + box["w"] <= outer["x"] + outer["w"]
            and box["y"] + box["h"] <= outer["y"] + outer["h"])


def rss_kib():
    try:
        return int(next(line.split()[1] for line in Path("/proc/self/status").read_text().splitlines()
                        if line.startswith("VmRSS:")))
    except (OSError, StopIteration, ValueError):
        return None


def pinned_asset(asset_id, env):
    value = os.environ.get(env)
    if not value:
        raise RuntimeError(f"{env} must point to the manifest-pinned fixture")
    path = Path(value)
    entry = next(a for a in json.loads((ROOT / "manifest.json").read_text())["assets"] if a["id"] == asset_id)
    if hashlib.sha256(path.read_bytes()).hexdigest() != entry["sha256"]:
        raise RuntimeError(f"incorrect pinned asset: {env}")
    return path


def make_fixture(cfg):
    a, b = cfg / "dialogue.srt", cfg / "signs.srt"
    a.write_text("".join(f"{i+1}\n00:00:{i:02d},000 --> 00:00:{i+1:02d},000\nSynthetic line {i+1} station dialogue\n\n"
                         for i in range(10)), encoding="utf8")
    b.write_text("1\n00:00:00,000 --> 00:00:04,000\nSynthetic sign\n", encoding="utf8")
    meta = cfg / "chapters.ffmeta"
    meta.write_text(";FFMETADATA1\n"+"".join(
        f"[CHAPTER]\nTIMEBASE=1/1000\nSTART={i*3000}\nEND={(i+1)*3000}\ntitle={title}\n"
        for i,title in enumerate(("Inicio","Árabe","óptica","ñandú"))), encoding="utf8")
    media = [cfg / f"Episode {i}.mkv" for i in range(4)]
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=c=black:s=320x180:r=24:d=12",
                    "-f", "lavfi", "-i", "anullsrc=d=12", "-i", a, "-i", b, "-i", meta,
                    "-map", "0:v", "-map", "1:a", "-map", "1:a", "-map", "2:s", "-map", "3:s",
                    "-map_chapters", "4", "-c:v", "mpeg4", "-threads", "1", "-c:a", "aac", "-c:s", "srt",
                    "-metadata:s:a:0", "language=jpn", "-metadata:s:a:0", "title=Original",
                    "-metadata:s:a:1", "language=eng", "-metadata:s:a:1", "title=Dub",
                    "-metadata:s:s:0", "language=eng", "-metadata:s:s:0", "title=English Full Dialogue",
                    "-metadata:s:s:1", "language=eng", "-metadata:s:s:1", "title=English Signs", media[0]],
                   check=True, timeout=30)
    for path in media[1:]:
        shutil.copyfile(media[0], path)
    return media


class Stress:
    def __init__(self, p, seed, trace):
        self.p = p
        self.seed = seed
        self.rng = random.Random(seed)
        self.trace = trace
        self.recent = deque(maxlen=64)
        self.index = 0
        self.ticket = 0
        self.checks = 0
        self.geometry = 0
        self.stale = 0
        self.modal = dict(menu=0, search=0, input=0, locked=0, hub=0)
        self.mutations = 0
        self.max_keys = 0
        self.rss = []

    def log(self, message):
        line = f"{self.seed} {self.index} {message}"
        self.recent.append(line)
        if self.trace:
            self.trace.write(line + "\n")

    def require(self, condition, reason):
        self.checks += 1
        if not condition:
            raise AssertionError(reason)

    def probe(self, check=True):
        self.ticket += 1
        ticket = str(self.ticket)
        self.p.command("script-message", "neon-ui-stress-probe", ticket)
        deadline = time.monotonic()+3
        while time.monotonic() < deadline:
            self.p.pixels_rgb0()
            raw = self.p.prop("user-data/neon-stress/probe")
            data = json.loads(raw) if raw else {}
            if data.get("ticket") == ticket:
                # A native resize notification is asynchronous. Test the
                # submitted actual overlay (not pre-resize geometry against
                # a newly queried viewport). Require convergence within the
                # same bounded probe deadline, never skip clipped geometry.
                dims=(data.get("w"),data.get("h"))
                widget_ready=not (data.get("hub") or data.get("search")) or dims==(data.get("widget_render_w"),data.get("widget_render_h"))
                menu_ready=not data.get("menu") or dims==(data.get("menu_render_w"),data.get("menu_render_h"))
                if not widget_ready or not menu_ready:
                    self.ticket+=1;ticket=str(self.ticket)
                    self.p.command("script-message","neon-ui-stress-probe",ticket)
                    time.sleep(.005)
                    continue
                if check:
                    self.invariants(data)
                return data
            time.sleep(.002)
        raise RuntimeError("native Lua probe stalled or script failed to load: "+str(data))

    def until(self, predicate, reason, timeout=5):
        deadline = time.monotonic()+timeout
        while time.monotonic() < deadline:
            state = self.probe(False)
            if predicate(state):
                self.invariants(state)
                return state
            time.sleep(.01)
        raise AssertionError(reason)

    def invariants(self, state):
        modes=sum(bool(state.get(k)) for k in ("menu","search","input","locked"))
        self.require(modes<=1, f"modal overlap: {state}")
        for key in self.modal:
            self.modal[key]+=bool(state.get(key))
        self.require(bool(state.get("hidden"))==(modes>0), "pause/modal ownership mismatch")
        self.require(not state.get("hub") or modes==0, "hub still owns modal keys")
        self.require(not state.get("locked") or not state.get("cursor"), "cursor lease retained under lock")
        viewport={"x":0,"y":0,"w":state["w"],"h":state["h"]}
        models=state.get("models") or []
        self.require(bool(models)==bool(state.get("menu")), "menu model/ownership mismatch")
        visible=[]
        for i,p in enumerate(models):
            self.require(p["selected"]==0 or not p.get("selected_disabled"), "disabled selection")
            self.require(p["scroll"]>=1 and p["scroll"]<=p["max_scroll"], "invalid scroll")
            self.require(p["selected"]==0 or p["scroll"]<=p["selected"]<p["scroll"]+p["max_rows"],
                         "selected item out of view")
            if i>0:
                self.require(p.get("parent_key")==models[i-1].get("selected_key"), "detached submenu")
            if not p["visible"]:
                continue
            self.require(contained(p,viewport), "menu clipped at viewport")
            prior=p["y"]
            for row in p.get("rows") or []:
                r=row["rect"]
                self.require(contained(r,p) and r["y"]>=prior,"row clipped/overlaps")
                prior=r["y"]+r["h"]
                self.geometry+=1
            for other in visible:
                self.require(p["x"]>=other["x"]+other["w"] or p["x"]+p["w"]<=other["x"]
                             or p["y"]>=other["y"]+other["h"] or p["y"]+p["h"]<=other["y"],"cascade overlap")
            visible.append(p)
        rect=state.get("search_rect")
        if state.get("search") and rect:
            self.require(contained(rect,viewport),"search surface clipped")
            for hit in state.get("search_hits") or []:
                self.require(contained(hit,rect),"search hit outside panel")
        if state.get("hub"):
            hits=state.get("hub_hits") or []
            self.require(1<=state.get("hub_selected",0)<=len(hits),"hub selected outside hits")
            for hit in hits:
                self.require(contained(hit,viewport),"hub hit clipped")
        # Native mpv binding ownership after explicit model probe; one
        # independent count/ticket per generated operation, not a fixture mock.
        bindings=json.loads(self.p.prop("input-bindings") or "[]")
        active=[b for b in bindings if b.get("priority",-1)>=0 and
                str(b.get("cmd","")).find("neon_ui/")>=0]
        self.max_keys=max(self.max_keys,len(active))
        # Lock deliberately protects every configured mpv key (including
        # bindings supplied by third-party scripts), not just Neon defaults.
        # Bound growth relative to the actual configured distinct keys.
        unique_keys={b.get("key") for b in bindings if b.get("priority",-1)>=0}
        self.require(len(active)<=len(unique_keys)+100,"native binding accumulation: "+str(len(active)))
        self.require(len({(b.get("section"),b.get("key"),b.get("cmd")) for b in active})==len(active),
                     "duplicate native binding survived registration")

    def click(self,rect,key="MBTN_LEFT"):
        x=int(rect["x"]+rect["w"]/2);y=int(rect["y"]+rect["h"]/2)
        self.p.command("mouse",x,y)
        self.p.command("keypress",key)

    def rowpoint(self, state):
        rows=[r for p in state.get("models") or [] if p["visible"] for r in p.get("rows") or []]
        if rows:
            r=self.rng.choice(rows)
            return r["rect"],r
        hits=state.get("search_hits") if state.get("search") else state.get("hub_hits") if state.get("hub") else []
        if hits:
            return self.rng.choice(hits),None
        return {"x":self.rng.randrange(max(1,state["w"])),"y":self.rng.randrange(max(1,state["h"])),"w":1,"h":1},None

    @staticmethod
    def safe_row(row):
        if not row or row.get("disabled") or row.get("separator"):
            return True
        label=row.get("label") or ""
        return row.get("submenu") in PAGES or row.get("slider") or row.get("queue_id") is not None or label in SAFE_ACTIONS or label.endswith("x") and label[:-1].replace(".","").isdigit()

    def stale_target_regression(self, media):
        # Actual playlist list and visible pointer, not simulated action row.
        self.index=0
        self.log("stale-target preflight")
        self.p.command("loadfile",media[0])
        self.until(lambda s:s["path"]==str(media[0]) and self.p.prop("duration") is not None
                   and self.p.prop("vo-configured")=="yes" and self.p.prop("idle-active")=="no"
                   and s.get("generation") and self.p.prop("chapter-list/count")=="4","fixture load")
        self.p.settle(.3)
        self.p.command("loadfile",media[1],"append");self.p.command("loadfile",media[2],"append")
        self.until(lambda _:self.p.prop("playlist-count")=="3","playlist append did not settle")
        self.p.command("script-message","neon-menu-open-standalone","playlist")
        state=self.until(lambda s:s["menu"] and len(s["models"][-1]["rows"])>=3,"playlist menu unavailable")
        rows=[r for r in state["models"][-1]["rows"] if r.get("queue_id") is not None]
        self.require(len(rows)>=3,"playlist rows missing")
        first,second=rows[0],rows[1]
        # Hover second row from a distinct previous pointer position.
        self.p.command("mouse",int(second["rect"]["x"]+30),int(second["rect"]["y"]+2))
        hovered=self.until(lambda s:s["menu"] and s["models"][-1].get("selected_key")==second["key"],"hover did not select second item")

        path=self.p.prop("path")
        self.p.command("loadfile",media[3],"append")
        self.p.command("playlist-move",3,1)
        changed=self.until(lambda s:s["menu"] and any(r.get("key")==second["key"] and r["index"]==second["index"]+1
                          for r in s["models"][-1]["rows"]),"actual playlist reorder did not shift selected row")
        self.require(changed["models"][-1]["selected_key"]==second["key"],"selected stable identity lost")
        def mouse_target(snapshot):
            return next((row for row in snapshot["models"][-1]["rows"]
                        if contained({"x":snapshot["mouse_x"],"y":snapshot["mouse_y"],"w":1,"h":1},row["rect"])),None)
        old_target,new_target=mouse_target(hovered),mouse_target(changed)
        self.require(old_target and old_target["key"]==second["key"] and new_target and new_target["key"]!=second["key"],
                     "preflight did not replace actual pointer target")
        self.log("pointer target changed "+old_target["key"]+" -> "+new_target["key"])
        self.log("reorder readback guard="+str(changed.get("entry_guard"))+" now="+str(changed.get("now"))
                 +" mouse="+str((changed.get("mouse_x"),changed.get("mouse_y"))))
        # Preserve actual pixels for evidence without inserting a subprocess
        # and an arbitrary delay between the adversarial reorder and click.
        before_pixels=self.p.pixels_rgb0()
        self.p.command("keypress","MBTN_LEFT")
        state=self.probe()
        self.log("after click guard="+str(state.get("entry_guard"))+" now="+str(state.get("now"))
                 +" path="+str(state.get("path"))+" menu="+str(state.get("menu")))
        out=ROOT/"target/neon-ui";out.mkdir(parents=True,exist_ok=True)
        subprocess.run(["ffmpeg","-v","error","-y","-f","rawvideo","-pixel_format","rgb0","-video_size",
                        f"{self.p.width}x{self.p.height}","-i","-","-frames:v","1","-threads","1",
                        out/"stress-stale-pointer-before-click.png"],input=before_pixels,check=True,timeout=10)
        self.require(self.p.prop("path")==path and state["menu"],
                     "stationary pointer activated an unrelated playlist item after reorder")
        self.p.snapshot("stress-stale-pointer-retained")
        intended=next(r for r in state["models"][-1]["rows"] if r.get("key")==second["key"])
        self.p.command("mouse",int(intended["rect"]["x"]+30),int(intended["rect"]["y"]+intended["rect"]["h"]/2))
        self.p.command("keypress","MBTN_LEFT")
        self.until(lambda s:not s["menu"] and self.p.prop("path")==str(media[1]),"intentional pointer did not play surviving item")
        self.log("stale-target regression passed")

    def ancestor_slider_regression(self):
        self.log("ancestor slider preflight")
        self.p.resize(1280,720)
        self.p.pixels_rgb0()
        self.p.command("script-message","neon-menu-open-standalone","audio")
        state=self.until(lambda s:s["menu"] and s["w"]==1280 and s["models"][-1]["id"]=="audio",
                         "audio slider fixture unavailable")
        for mode in ("label","track"):
            root=state["models"][0]
            output=next(r for r in root["rows"] if r.get("submenu")=="audio_devices")
            self.click(output["rect"])
            child=self.until(lambda s:s["menu"] and len(s["models"])==2 and s["models"][-1]["id"]=="audio_devices",
                             "audio output submenu unavailable")
            self.require(child["models"][0]["visible"],"slider ancestor is not visible in the wide fixture")
            # Let the first click leave mpv's double-click window while
            # keeping the pointer on the submenu row.
            self.p.settle(.35)
            slider=next(r for r in child["models"][0]["rows"] if r.get("key")=="audio:volume")
            self.require(slider.get("track_x") is not None and slider.get("track_w",0)>0,"actual volume track missing")
            volume=float(self.p.prop("volume"))
            x=slider["rect"]["x"]+25 if mode=="label" else slider["track_x"]+slider["track_w"]*.20
            y=slider["rect"]["y"]+slider["rect"]["h"]/2
            # The immediate click occurs before hover-switch delay. The
            # clicked ancestor has to own the slider, not the old submenu.
            self.p.command("mouse",int(x),int(y))
            self.p.command("keypress","MBTN_LEFT")
            state=self.until(lambda s:s["menu"] and s["models"][0]["selected_key"]=="audio:volume",
                             "ancestor slider click was not dispatched")
            self.log("ancestor "+mode+" pos="+str((x,y))+" actual="+str((state.get("mouse_x"),state.get("mouse_y")))+" guard="+str(state.get("entry_guard"))+" panels="+str([(q["id"],q["selected_key"]) for q in state["models"]]))
            self.require(state["menu"] and len(state["models"])==1 and state["models"][0]["selected_key"]=="audio:volume",
                         "ancestor slider failed to retire audio device submenu")
            if mode=="label":self.require(float(self.p.prop("volume"))==volume,"slider label changed volume")
            else:self.require(abs(float(self.p.prop("volume"))-float(self.p.prop("volume-max"))*.20)<=2,"slider track did not update volume")
            self.log("ancestor slider "+mode+" passed")
            self.p.settle(.35)
        self.p.command("set","volume",85)
        self.p.command("script-message","neon-menu-open-keyboard")
        self.until(lambda s:not s["menu"],"ancestor slider preflight menu leaked")
        self.p.resize(640,360);self.p.pixels_rgb0()
        self.until(lambda s:s["w"]==640 and s["h"]==360,"native fixture size did not restore")

    def operation(self,state,media):
        r=self.rng.randrange(25)
        self.log("op="+str(r)+" state="+str({k:state.get(k) for k in ("menu","search","input","locked","hub","path")}))
        if r in (0,1):
            page=self.rng.choice(PAGES);self.log("menu "+page)
            self.p.command("script-message","neon-menu-open-standalone",page)
        elif r==2:
            self.log("right click");self.p.command("mouse",self.rng.randrange(state["w"]),self.rng.randrange(state["h"]))
            self.p.command("keypress","MBTN_RIGHT")
        elif r in (3,4):
            rect,row=self.rowpoint(state)
            if r==3 or self.safe_row(row):
                self.log(("mouse move" if r==3 else "click")+" "+str(rect))
                self.p.command("mouse",int(rect["x"]+rect["w"]/2),int(rect["y"]+rect["h"]/2))
                if r==4:self.p.command("keypress","MBTN_LEFT")
        elif r in (5,6,7):
            key=self.rng.choice(KEYS);self.log("key "+key)
            # Only send navigation keys to a modal; avoid changing default
            # playback speed/position from unrelated unmodal key actions.
            if state["menu"] or state["search"] or state["hub"] or state["locked"]:
                self.p.command("keypress",key)
        elif r==8:
            self.log("activate")
            if state["menu"]:
                rows=state["models"][-1]["rows"]
                row=next((x for x in rows if x["index"]==state["models"][-1]["selected"]),None)
                if row and self.safe_row(row):self.p.command("keypress","ENTER")
            elif state["search"] or state["locked"]:self.p.command("keypress","ENTER")
        elif r==9:
            self.log("escape")
            if state["menu"] or state["search"] or state["input"]:self.p.command("keypress","ESC")
            elif state["locked"]:
                self.p.command("keydown","ESC");time.sleep(.8 if self.rng.randrange(3)==0 else .05);self.p.command("keyup","ESC")
        elif r==10:
            self.log("search toggle");self.p.command("script-message","neon-sub-search-toggle")
        elif r==11:
            char=self.rng.choice(UNICODE);self.log("unicode "+char)
            if state["menu"] or state["search"]:self.p.command("keypress",char)
        elif r==12:
            d=self.rng.choice(DIMS);self.log(f"resize {d}")
            self.p.resize(*d);self.p.pixels_rgb0()
        elif r==13:
            self.log("track switch");self.p.command("set","sid",self.rng.choice(("1","2","no")));self.mutations+=1
        elif r==14:
            self.log("audio track switch");self.p.command("set","aid",self.rng.choice(("1","2","no")));self.mutations+=1
        elif r==15:
            self.log("playlist append and reorder")
            count=int(self.p.prop("playlist-count") or 0)
            if count>=1:
                if count<8:self.p.command("loadfile",self.rng.choice(media),"append")
                elif count>=2:self.p.command("playlist-move",count-1,0)
                self.mutations+=1
        elif r==16:
            path=self.rng.choice(media);self.log("replace "+path.name);self.p.command("loadfile",path);self.mutations+=1
        elif r==17:
            self.log("stop");self.p.command("stop");self.mutations+=1
        elif r==18:
            self.log("lock toggle");self.p.command("script-message","neon-lock-controls")
        elif r==19:
            self.log("volume");self.p.command("set","volume",self.rng.randrange(131))
        elif r==20:
            self.log("history replacement")
            self.p.command("set","user-data/neon/history",json.dumps([
                {"title":"Synthetic recent","path":str(self.rng.choice(media)),"duration":12,"time_pos":6,"progress":.5,"record_id":"stress"}]))
            self.mutations+=1
        elif r==21:
            self.log("stale reply")
            if state["search"] and state.get("search_generation") and state.get("search_ticket"):
                self.p.command("set","user-data/neon/search_results",json.dumps({
                    "query":state["search_query"],"slot":state["search_slot"],"track_id":state["search_id"],
                    "generation":state["search_generation"],"request":state["search_ticket"]-1,"status":"ready",
                    "results":[{"snippet":"STALE_STRESS_SENTINEL","start_sec":1,"timestamp_str":"00:01"}]}))
                next_state=self.probe()
                self.require(next_state.get("search_first")!="STALE_STRESS_SENTINEL","stale search reply rendered")
                self.stale+=1
        elif r==22:
            self.log("backspace")
            if state["search"]:self.p.command("keypress","BS")
        elif r==23:
            self.log("search tab")
            if state["search"]:self.p.command("keypress","TAB")
        else:
            self.log("timer burst");time.sleep(.025)

    def run(self, media, steps):
        start=time.monotonic()
        self.stale_target_regression(media)
        self.ancestor_slider_regression()
        state=self.probe()
        for self.index in range(1,steps+1):
            self.operation(state,media)
            state=self.probe()
            if self.index%50==0:
                rss=rss_kib()
                if rss is not None:self.rss.append(rss)
        self.log("quiesce")
        # Actual quit/Settings actions were excluded from generated events. A
        # deliberate stop returns to idle and releases all competing modals.
        # If already idle, stop intentionally retains the explicit idle menu.
        state=self.probe()
        if state["locked"]:self.p.command("script-message","neon-lock-controls")
        elif state["menu"]:self.p.command("script-message","neon-menu-open-keyboard")
        elif state["search"]:self.p.command("script-message","neon-sub-search-toggle")
        elif state["input"]:self.p.command("keypress","ESC")
        self.p.command("stop")
        state=self.until(lambda s:not any(s[k] for k in ("menu","search","locked","input")) and self.p.prop("idle-active")=="yes",
                         "modal ownership survives stop")
        self.require(not state["menu"] and not state["search"],"terminal menu/search leak")
        self.p.settle(.1)
        active=json.loads(self.p.prop("input-bindings") or "[]")
        self.require(not any(b.get("priority",-1)>=0 and any(tag in str(b.get("cmd","")) for tag in
                         ("neon_ui/neon-menu-","neon_ui/neon-search-","neon_ui/neon-guard-","neon_ui/neon-release-lock"))
                         for b in active),"native modal bindings leaked after release")
        if len(self.rss)>=4:
            warm=min(self.rss[2:4]);peak=max(self.rss[2:])
            self.require(peak-warm<256*1024,"native RSS grew beyond warmed software-render envelope")
        print(json.dumps({"result":"UI_STRESS_NATIVE_OK","seed":self.seed,"steps":steps,"checks":self.checks,
                          "geometry":self.geometry,"modal_steps":self.modal,"stale_replies":self.stale,
                          "mutations":self.mutations,"max_native_keys":self.max_keys,
                          "rss_sample_kib":self.rss,"seconds":round(time.monotonic()-start,3)}),flush=True)


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--seed",type=int,default=20261228)
    parser.add_argument("--steps",type=int,default=1000)
    parser.add_argument("--trace",type=Path)
    args=parser.parse_args()
    if not 1<=args.seed<2147483647 or not 1<=args.steps<=20000:
        parser.error("seed 1..2147483646, steps 1..20000")
    cli,plugin=locate_binaries()
    modernz=pinned_asset("modernz_lua","NEON_MODERNZ_LUA")
    icons=pinned_asset("modernz_icons","NEON_MODERNZ_ICONS")
    if not os.environ.get("NEON_TEXT_FONT_DIR"):
        raise RuntimeError("NEON_TEXT_FONT_DIR must be set to pinned visual assets")
    os.environ.update(NEON_PRIVATE="1",NEON_OFFLINE="1",NEON_LANGUAGE="en")
    with tempfile.TemporaryDirectory(prefix="neon-ui-stress-native-") as directory:
        cfg=Path(directory)
        copy_text_fonts(cfg)
        shutil.copyfile(icons,cfg/"fonts/modernz-icons.ttf")
        shutil.copyfile(modernz,cfg/"modernz.lua")
        settings="schema_version=2\n[hardware]\ntier='lite'\n"
        (cfg/"neon.toml").write_text(settings);(cfg/"target-settings.toml").write_text(settings)
        subprocess.run([cli,"compile-bundle",cfg],check=True,capture_output=True,timeout=15)
        ui=cfg/"neon_ui";shutil.copytree(ROOT/"ui/neon_ui",ui)
        main=ui/"main.lua";main.write_text(main.read_text(encoding="utf8")+"\n"+PROBE,encoding="utf8")
        media=make_fixture(cfg)
        p=Player(cfg,read_config=True)
        trace=args.trace.open("w",encoding="utf8") if args.trace else None
        stress=Stress(p,args.seed,trace)
        try:
            for k,v in (("vo","libmpv"),("hwdec","no"),("ao","null"),("pause","yes"),("force-window","yes")):
                p.command("set",k,v)
            p.command("load-script",cfg/"modernz.lua")
            p.command("load-script",ui)
            p.command("load-script",plugin)
            stress.run(media,args.steps)
        except BaseException:
            print(f"UI_STRESS_NATIVE_FAIL seed={args.seed} step={stress.index}",file=sys.stderr)
            for line in stress.recent:print(line,file=sys.stderr)
            try:p.snapshot("ui-stress-native-failure")
            except Exception:pass
            raise
        finally:
            if trace:trace.close()
            p.close()


if __name__=="__main__":
    main()
