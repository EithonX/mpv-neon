"""Bounded, deterministic manager adversity on disposable installs (Unix).

Usage: python3 scripts/lifecycle_stress.py target/debug/neon --seed 20261228 --rounds 2
Optional --assets-dir supplies locally verified Lite assets for actual offline
install/uninstall/reinstall; without it, the repeat lifecycle is seeded.
Linux with cc additionally exercises deterministic test-only process barriers.
No real installation, release download, desktop registration or GPU benchmark.
"""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import random
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
TIMEOUT = 30
SLOW_TIMEOUT = 150
BARRIER_SOURCE = r"""
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
static void barrier(const char *path, const char *kind) {
    const char *wanted=getenv("NEON_STRESS_BARRIER");
    const char *ready=getenv("NEON_STRESS_READY");
    const char *resume=getenv("NEON_STRESS_RESUME");
    static int fired=0;
    if (fired || !wanted || strcmp(wanted,kind) || !ready || !resume) return;
    if (!strcmp(kind,"stage") && !strstr(path,".neon-stage-")) return;
    if (!strcmp(kind,"journal") && !strstr(path,"/.neon-tx.json")) return;
    fired=1;
    int fd=open(ready,O_CREAT|O_WRONLY|O_EXCL,0600);
    if (fd<0) _exit(90);
    close(fd);
    for (int i=0;i<1000;i++) {
        if (access(resume,F_OK)==0) return;
        usleep(10000);
    }
    _exit(91);
}
int mkdir(const char *path, mode_t mode) {
    int (*real_mkdir)(const char *,mode_t)=dlsym(RTLD_NEXT,"mkdir");
    int result=real_mkdir(path,mode);
    if (result==0) barrier(path,"stage");
    return result;
}
int rename(const char *old,const char *path) {
    int (*real_rename)(const char *,const char *)=dlsym(RTLD_NEXT,"rename");
    int result=real_rename(old,path);
    if (result==0) barrier(path,"journal");
    return result;
}
"""


def digest_file(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def snapshot(root):
    """Bounded inventory: hash small files; large binaries use metadata."""
    result = {}
    for path in root.rglob("*"):
        info = path.lstat()
        mode = info.st_mode
        payload = os.readlink(path) if stat.S_ISLNK(mode) else (
            digest_file(path) if stat.S_ISREG(mode) and info.st_size <= 1024*1024 else None
        )
        result[path.relative_to(root).as_posix()] = (mode, info.st_size, info.st_ino, info.st_mtime_ns, payload)
    return result


def label(name):
    print(f"PASS {name}", flush=True)


def link_or_copy(source, destination):
    try:
        os.link(source, destination)
    except OSError:
        shutil.copy2(source, destination)


class Runner:
    def __init__(self, manager, base, seed):
        self.manager = manager
        self.plugin = manager.with_name("libneon.dylib" if sys.platform == "darwin" else "libneon.so")
        assert self.plugin.is_file(), "Build manager and plugin together"
        self.base = base
        self.rng = random.Random(seed)
        self.manager_hash = digest_file(manager)
        home = base / "home"
        home.mkdir()
        self.env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home/"config"),
                        XDG_CACHE_HOME=str(home/"cache"), XDG_DATA_HOME=str(home/"data"),
                        NEON_NONINTERACTIVE="1", NEON_OFFLINE="1", NO_COLOR="1",
                        NEON_BACKGROUND_PROBE="1", HTTPS_PROXY="http://127.0.0.1:1",
                        https_proxy="http://127.0.0.1:1", ALL_PROXY="http://127.0.0.1:1",
                        all_proxy="http://127.0.0.1:1", NO_PROXY="", no_proxy="")
        for key in ("NEON_DIR", "NEON_BUNDLE_SHA256", "NEON_BUNDLE_TAG", "NEON_BOOTSTRAP_HANDOFF",
                    "NEON_BOOTSTRAP_PATH_MANAGER", "LD_PRELOAD", "DYLD_INSERT_LIBRARIES"):
            self.env.pop(key, None)

    def args(self, root, *cmd):
        return [self.manager, "--dir", root, *cmd]

    def run(self, root, *cmd, ok=True, timeout=TIMEOUT, expect=None):
        args=self.args(root,*cmd)
        with subprocess.Popen(args, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              text=True, start_new_session=True) as child:
            try:
                stdout,stderr=child.communicate(timeout=timeout)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                stdout,stderr=child.communicate()
                raise AssertionError(f"{cmd} exceeded {timeout}s\n{stdout}\n{stderr}")
            result=subprocess.CompletedProcess(args,child.returncode,stdout,stderr)
        if ((result.returncode==0) != ok) or (expect and expect not in result.stdout+result.stderr):
            raise AssertionError(f"{cmd} exit={result.returncode}\n{result.stdout}\n{result.stderr}")
        return result

    def matches(self, root, expected=True):
        report = self.run(root,"status","--json",ok=False)
        data = json.loads(report.stdout)
        assert data.get("configuration_matches") is expected, data
        assert not (root/".neon-tx.json").exists(), "Pending transaction after completed operation"

    def seed(self, root):
        root.mkdir()
        scripts = root/"scripts"
        scripts.mkdir()
        # Only link an immutable build artifact. No scenario overwrites it in place.
        link_or_copy(self.plugin, scripts/self.plugin.name)
        shutil.copytree(ROOT/"ui/neon_ui",scripts/"neon_ui")
        (root/"neon.toml").write_text('schema_version=2\n[hardware]\ntier="lite"\n[audio]\ndefault_volume=70\n')
        (root/"mpv.conf").write_text("vo=null\n")
        (root/"input.conf").write_text("q quit\n")
        rels=[x.relative_to(root).as_posix() for x in scripts.rglob("*") if x.is_file()]
        versions={"neon":["fixture",self.manager_hash]}
        versions.update({rel:["fixture",digest_file(root/rel)] for rel in rels})
        (root/"installed-versions.json").write_text(json.dumps({"files":versions}))
        (root/".neon-ownership.json").write_text(json.dumps({"schema_version":1,
            "config_files":sorted(rels+["mpv.conf","input.conf","installed-versions.json"]),
            "runtime_files":[]}))
        (root/"personal.mkv").write_bytes(b"unrelated media sentinel")
        (scripts/"custom.lua").write_bytes(b"-- unrelated script sentinel\n")
        (root/"user.conf").write_text("# personal override\n")
        (root/"user-input.conf").write_text("F9 show-text personal\n")
        self.run(root,"apply")
        self.matches(root)

    def sentinel(self, root):
        assert (root/"personal.mkv").read_bytes()==b"unrelated media sentinel"
        assert (root/"scripts/custom.lua").read_bytes()==b"-- unrelated script sentinel\n"

    def lock_cases(self, root):
        lock=root/".neon-manager"
        with lock.open("rb") as held:
            fcntl.flock(held, fcntl.LOCK_EX|fcntl.LOCK_NB)
            before=snapshot(root)
            for cmd in (("apply",),("config","set","audio.default_volume","96"),
                        ("update","--offline"),("uninstall","--yes")):
                self.run(root,*cmd,ok=False,expect="Another Neon command")
                assert snapshot(root)==before, cmd
            self.run(root,"uninstall","--dry-run")
            self.matches(root)
            assert snapshot(root)==before
        fd=os.open(root,os.O_RDONLY)
        try:
            fcntl.flock(fd,fcntl.LOCK_SH|fcntl.LOCK_NB)
            before=snapshot(root)
            for cmd in (("update","--offline"),("uninstall","--yes"),("rollback","--yes")):
                # rollback may reject absent snapshots before reaching its player guard.
                self.run(root,*cmd,ok=False)
                assert snapshot(root)==before, cmd
            self.run(root,"config","set","audio.default_volume","74")
            self.matches(root)
        finally:
            os.close(fd)
        label("manager lock contention, player lock, read-only preview, allowed preference edit")

    def concurrent_preferences(self,root):
        values=self.rng.sample(range(25,95),5)
        children=[subprocess.Popen(self.args(root,"config","set","audio.default_volume",str(v)),
                                   env=self.env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,
                                   start_new_session=True)
                  for v in values]
        successes=[]
        try:
            for v,p in zip(values,children):
                stdout,stderr=p.communicate(timeout=TIMEOUT)
                if p.returncode==0: successes.append(v)
                else: assert "Another Neon command" in stderr, (v,p.returncode,stdout,stderr)
        finally:
            for p in children:
                if p.poll() is None:
                    os.killpg(p.pid,signal.SIGKILL);p.wait()
        assert successes, "Every concurrent editor failed"
        config=self.run(root,"config","show").stdout
        assert any(f"default_volume = {v}" in config for v in successes), config
        self.matches(root)
        label(f"5 concurrent config editors; {len(successes)} successful serialized transactions")

    def damage(self,root):
        for name, fragments, commands in (
            ("neon.toml",[b"[audio\n",b"\xff\xfe",b"schema_version=999\n"],
                [("apply",),("config","set","audio.default_volume","83"),("update","--offline"),("status","--json")]),
            ("installed-versions.json",[b"{truncated",json.dumps({"files":{"../outside":["fixture","a"*64]}}).encode()],
                [("update","--offline"),("repair","--yes"),("status","--json")]),
            (".neon-ownership.json",[b"{broken",b'{"schema_version":999}'],
                [("apply",),("update","--offline"),("uninstall","--yes")]),
        ):
            path=root/name
            original=path.read_bytes()
            for damaged in fragments:
                path.write_bytes(damaged)
                before=snapshot(root)
                for cmd in commands:
                    self.run(root,*cmd,ok=False)
                    assert snapshot(root)==before,(name,cmd)
                path.write_bytes(original)
            label(f"{name}: {len(fragments)} malformed/unsupported cases fail closed")
        before=snapshot(root)
        self.run(root,"repair","--yes",ok=False,expect="release tag is unknown")
        assert snapshot(root)==before
        label("exact-release repair refused unknown release identity before remote access")
        outside=self.base/"outside-sentinel"
        outside.write_bytes(b"not an override")
        bindings=root/"user-input.conf"
        saved=bindings.read_bytes()
        bindings.unlink()
        bindings.symlink_to(outside)
        before=snapshot(root)
        self.run(root,"apply",ok=False)
        assert snapshot(root)==before and outside.read_bytes()==b"not an override"
        bindings.unlink(); bindings.write_bytes(saved)
        receipt=root/".neon-ownership.json"
        receipt.unlink()
        before=snapshot(root)
        self.run(root,"apply",ok=False)
        self.run(root,"recover","ownership",ok=False)
        assert snapshot(root)==before
        self.run(root,"recover","ownership","--yes")
        self.run(root,"apply")
        self.matches(root)
        self.sentinel(root)
        label("linked settings refused, explicitly reviewed ownership reconstructs only verified paths")

    def partial_journal(self,root):
        journal=root/".neon-tx.json"
        target=root/"mpv.conf"
        old=target.read_bytes()
        # Simulate interruption after original file was moved, before/after new file install.
        for installed in (False, True):
            scratch=root/".neon-swap-123-456-0"
            scratch.mkdir()
            target.rename(scratch/"old")
            new=b"# interrupted generated output\n"
            (target if installed else scratch/"new").write_bytes(new)
            journal.write_text(json.dumps({"id":"123-456","phase":"applying","entries":[{
                "dst":str(target),"backup":str(scratch/"old"),"had_existing":True,
                "installed_new":True,"installed_digest":digest(new)}],"scratch_dirs":[str(scratch)]}))
            before=snapshot(root)
            self.run(root,"status","--json",ok=False)
            self.run(root,"uninstall","--dry-run",ok=False)
            assert snapshot(root)==before
            self.run(root,"apply")
            assert target.read_bytes()==old and not journal.exists() and not scratch.exists()
            self.matches(root)
        journal.write_bytes(b"{interrupted write")
        before=snapshot(root)
        self.run(root,"apply",ok=False)
        self.run(root,"recover","journal",ok=False)
        assert snapshot(root)==before
        self.run(root,"recover","journal","--yes")
        archive=root/f".neon-tx.quarantined-{digest(b'{interrupted write')}.json"
        assert archive.read_bytes()==b"{interrupted write" and not journal.exists()
        self.run(root,"apply")
        self.matches(root)
        label("2 partial journal phases recovered; corrupt journal quarantined without data loss")

    def snapshot_roundtrip(self,root):
        self.run(root,"update","--offline",timeout=SLOW_TIMEOUT)
        snapshots=sorted((root/"snapshots").glob("snap-*"))
        assert snapshots and (snapshots[-1]/"complete").is_file()
        self.run(root,"config","set","audio.default_volume","89")
        prefs=(root/"neon.toml").read_bytes()
        inventory=snapshots[-1]/"complete"
        saved=inventory.read_bytes()
        inventory.write_bytes(b"{damaged snapshot inventory")
        before=snapshot(root)
        self.run(root,"rollback",snapshots[-1].name,"--yes",ok=False,timeout=SLOW_TIMEOUT)
        assert snapshot(root)==before, "Rejected damaged snapshot changed installation"
        inventory.write_bytes(saved)
        self.run(root,"rollback",snapshots[-1].name,"--yes",timeout=SLOW_TIMEOUT)
        assert (root/"neon.toml").read_bytes()==prefs
        self.matches(root)
        self.sentinel(root)
        label("offline update snapshot, rejected damaged inventory, verified rollback preserves current preferences")

    def barrier_cases(self,root):
        cc=shutil.which("cc")
        if sys.platform!="linux" or not cc:
            print("SKIP deterministic stage/journal fault barrier (Linux and C compiler required)", flush=True)
            return
        src=self.base/"barrier.c";so=self.base/"barrier.so"
        src.write_text(BARRIER_SOURCE)
        subprocess.run([cc,"-shared","-fPIC",src,"-o",so,"-ldl"],check=True,timeout=TIMEOUT)
        for kind, edit, kill in (
            ("stage","neon.toml",False),("stage","user-input.conf",False),
            ("journal","user-input.conf",False),("journal",None,True),
        ):
            ready=self.base/"ready";resume=self.base/"resume"
            ready.unlink(missing_ok=True);resume.unlink(missing_ok=True)
            env=dict(self.env,LD_PRELOAD=str(so),NEON_STRESS_BARRIER=kind,
                     NEON_STRESS_READY=str(ready),NEON_STRESS_RESUME=str(resume))
            before={name:(root/name).read_bytes() for name in ("mpv.conf","input.conf")}
            p=subprocess.Popen(self.args(root,"apply"),env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,
                               text=True,start_new_session=True)
            try:
                end=time.monotonic()+10
                while not ready.exists() and p.poll() is None and time.monotonic()<end:
                    time.sleep(.005)
                assert ready.exists(), f"Failed to reach {kind} barrier (child={p.poll()})"
                if kill:
                    p.kill();p.communicate(timeout=TIMEOUT)
                    assert p.returncode==-signal.SIGKILL and (root/".neon-tx.json").exists()
                else:
                    path=root/edit
                    new=path.read_bytes()+b"\n# external editor race\n"
                    # For TOML, change a rendered value, not merely formatting.
                    if edit=="neon.toml":
                        new=new.replace(b"default_volume = 74",b"default_volume = 75")
                        if b"default_volume = 75" not in new:
                            new=b'schema_version=2\n[hardware]\ntier="lite"\n[audio]\ndefault_volume=75\n'
                    else:
                        new+=b"F10 show-text externally-edited\n"
                    path.write_bytes(new)
                    resume.touch()
                    stdout,stderr=p.communicate(timeout=TIMEOUT)
                    assert p.returncode!=0 and "changed during apply" in stderr, (kind,edit,stdout,stderr)
                    assert path.read_bytes()==new
                    assert before=={name:(root/name).read_bytes() for name in before}
                    assert not (root/".neon-tx.json").exists()
                self.run(root,"apply")
                self.matches(root)
            finally:
                if p.poll() is None:
                    os.killpg(p.pid,signal.SIGKILL);p.wait()
                ready.unlink(missing_ok=True);resume.unlink(missing_ok=True)
        label("actual deterministic external-edit races (TOML + bindings, stage + journal) and killed process recovery")

    def offline_install_roundtrip(self, assets):
        root=self.base/"actual-offline"
        root.mkdir()
        bundle=self.base/"bundle"
        bundle.mkdir()
        link_or_copy(self.manager,bundle/self.manager.name)
        link_or_copy(self.plugin,bundle/self.plugin.name)
        shutil.copytree(ROOT/"ui",bundle/"ui")
        manifest=json.loads((ROOT/"manifest.json").read_text())
        def seed_assets():
            for asset in manifest["assets"]:
                if "lite" not in asset["tiers"]: continue
                src=assets/asset["dest"];dst=root/asset["dest"]
                assert src.is_file(), f"Missing pinned asset {src}"
                if not asset.get("archive_member"):
                    assert digest_file(src)==asset["sha256"], f"Wrong pinned hash for {src}"
                dst.parent.mkdir(parents=True,exist_ok=True)
                shutil.copy2(src,dst)
        args=["install","--offline","--tier","lite","--skip-calibrate","--bundle-dir",bundle]
        if not shutil.which("mpv"):
            args.append("--skip-binaries")
            print("NOTE actual install runtime verification skipped (mpv unavailable)",flush=True)
        seed_assets()
        self.run(root,*args,timeout=SLOW_TIMEOUT)
        self.run(root,"config","set","audio.default_volume","63")
        prefs=(root/"neon.toml").read_bytes()
        self.run(root,"uninstall","--yes",timeout=SLOW_TIMEOUT)
        assert (root/"neon.toml").read_bytes()==prefs
        seed_assets()
        self.run(root,*args,timeout=SLOW_TIMEOUT)
        assert b"63" in (root/"neon.toml").read_bytes()
        self.run(root,"uninstall","--purge-user","--yes",timeout=SLOW_TIMEOUT)
        assert not (root/"neon.toml").exists()
        label("actual pinned offline install, keep-preferences uninstall, reinstall and explicit purge")


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manager",type=Path)
    parser.add_argument("--seed",type=int,default=20261228)
    parser.add_argument("--rounds",type=int,default=2,choices=range(1,9))
    parser.add_argument("--assets-dir",type=Path)
    args=parser.parse_args()
    if sys.platform not in ("linux","darwin"):
        parser.error("Unix lock/fixture stress requires Linux or macOS")
    manager=args.manager.resolve()
    assert manager.is_file(),manager
    print(f"Lifecycle stress seed={args.seed} rounds={args.rounds}",flush=True)
    with tempfile.TemporaryDirectory(prefix="neon-lifecycle-stress-") as tmp:
        base=Path(tmp).resolve()
        runner=Runner(manager,base,args.seed)
        for index in range(args.rounds):
            root=base/f"round-{index}"
            runner.seed(root)
            runner.lock_cases(root)
            runner.concurrent_preferences(root)
            runner.damage(root)
            runner.partial_journal(root)
            if index==0:
                runner.barrier_cases(root)
                runner.snapshot_roundtrip(root)
            before=snapshot(root)
            runner.run(root,"uninstall",ok=False)
            runner.run(root,"uninstall","--purge-user","--dry-run")
            assert snapshot(root)==before
            unverified=root/"snapshots"/"snap-123-456"
            unverified.mkdir(parents=True)
            (unverified/"complete").write_bytes(b"{unverified")
            (unverified/"notes.txt").write_bytes(b"unrelated snapshot data")
            purge=index%2==1
            runner.run(root,"uninstall",*(["--purge-user"] if purge else []),"--yes",timeout=SLOW_TIMEOUT)
            assert (root/"neon.toml").exists()!=purge
            runner.sentinel(root)
            assert (unverified/"notes.txt").read_bytes()==b"unrelated snapshot data"
            assert not (root/"installed-versions.json").exists()
            shutil.rmtree(root)
            label(f"round {index+1}: reviewed preview, {'purge' if purge else 'keep preferences'} uninstall")
        if args.assets_dir:
            runner.offline_install_roundtrip(args.assets_dir.resolve())
        else:
            print("SKIP actual fresh offline install/reinstall (no --assets-dir; seeded rounds exercised)",flush=True)
    print("Lifecycle adversity passed",flush=True)


if __name__=="__main__":
    main()
