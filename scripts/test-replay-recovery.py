#!/usr/bin/env python3
"""Sandbox runtime regression: startup recovery must not overwrite existing
replay without a matching DB score. Usage: test-replay-recovery.py <binary>"""
import hashlib, os, signal, socket, sqlite3, subprocess, sys, tempfile, time, urllib.request
if not __debug__:
    sys.exit(
        "Refusing optimized Python: this test harness relies on assertions "
        "(run without -O/-OO/PYTHONOPTIMIZE)"
    )
from pathlib import Path

def free_port():
    s=socket.socket(); s.bind(("127.0.0.1",0)); p=s.getsockname()[1]; s.close(); return p

def boot(binary, root, data):
    port=free_port()
    env={"PATH":os.environ.get("PATH","/usr/bin:/bin"),"HOME":str(root),
         "OSU_HOST":"127.0.0.1","OSU_PORT":str(port),"OSU_DATA_DIR":str(data),
         "OSU_DOMAIN":"localhost"}
    proc=subprocess.Popen([str(Path(binary).resolve())],cwd=root,env=env,
                          stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
    deadline=time.time()+30
    while time.time()<deadline:
        if proc.poll() is not None: break
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/health",timeout=2) as r:
                if r.status==200: break
        except Exception: time.sleep(0.2)
    return proc

def stop(proc):
    assert proc.poll() is None, "process died before shutdown"
    proc.send_signal(signal.SIGTERM)
    out,_=proc.communicate(timeout=20)
    assert proc.returncode==0, out.decode(errors="replace")[-2000:]

def shared(binary):
    with tempfile.TemporaryDirectory(prefix="replay-shared-") as td:
        root=Path(td); data=root/"data"; data.mkdir()
        stop(boot(binary,root,data))  # migrate
        db=sqlite3.connect(data/"osu_aio.db")
        cols=[r[1] for r in db.execute("PRAGMA table_info(scores)")]
        print("score cols",cols)
        db.execute("INSERT INTO users(id,username,safe_name,password_hash,email) VALUES(2,'p2','p2','x','p2@example.invalid')")
        expected={}
        for i in range(40):
            payload=f"PAYLOAD-{i}".encode(); h=hashlib.sha256(payload).hexdigest()
            for rx in (0,128):
                cur=db.execute("INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,replay_hash) VALUES(2,'abc',0,1000,10,10,0,0,0,0,0,0,?,'S',100,0,2,?)",(rx,h))
                expected[cur.lastrowid]=h
            staging=data/"replays"/".staging"; staging.mkdir(parents=True,exist_ok=True)
            (staging/f"{h}.staged").write_bytes(payload)
        ids=list(expected)
        for sid in ids:
            (data/"replays"/".staging"/f"{sid}.pending").write_text(f"{expected[sid]}.staged")
        db.commit(); db.close()
        for restart in range(3):
            stop(boot(binary,root,data))
            files=list((data/"replays").glob("*.osr"))
            ok=sum(1 for sid,h in expected.items()
                   if (data/"replays"/f"{sid}.osr").exists()
                   and hashlib.sha256((data/"replays"/f"{sid}.osr").read_bytes()).hexdigest()==h)
            pend=len(list((data/"replays"/".staging").glob("*.pending")))
            staged=len(list((data/"replays"/".staging").glob("*.staged")))
            print(f"restart{restart+1} files={len(files)} hash_ok={ok} pending={pend} staged={staged}")
            assert ok==80 and pend==0 and staged==0, "shared recovery incomplete"
    print("OK shared 80/80")

def main():
    binary=sys.argv[1]
    if "--case" in sys.argv and sys.argv[sys.argv.index("--case")+1]=="shared":
        repeat=int(sys.argv[sys.argv.index("--repeat")+1]) if "--repeat" in sys.argv else 1
        for _ in range(repeat): shared(binary)
        return
    with tempfile.TemporaryDirectory(prefix="replay-recovery-") as td:
        root=Path(td); data=root/"data"; staging=data/"replays"/".staging"
        staging.mkdir(parents=True)
        dest=data/"replays"/"999.osr"; dest.write_bytes(b"ORIGINAL")
        staged=staging/"abc.tmp"; staged.write_bytes(b"STAGED-NEW")
        (staging/"999.pending").write_text(str(staged))
        before=hashlib.sha256(dest.read_bytes()).hexdigest()
        port=free_port()
        env={k:v for k,v in os.environ.items() if not k.startswith("OSU_")}
        env.update(OSU_HOST="127.0.0.1",OSU_PORT=str(port),OSU_DATA_DIR=str(data),
                   OSU_DOMAIN="localhost")
        proc=subprocess.Popen([str(Path(binary).resolve())],cwd=root,env=env,
                              stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
        try:
            time.sleep(3)
            proc.send_signal(signal.SIGTERM)
            out,_=proc.communicate(timeout=20)
        except Exception:
            proc.kill(); raise
        after=hashlib.sha256(dest.read_bytes()).hexdigest() if dest.exists() else "missing"
        print(f"exit={proc.returncode} preserved={before==after} journal_remains={(staging/'999.pending').exists()}")
        assert proc.returncode==0, out.decode(errors="replace")[-2000:]
        assert before==after, "existing replay overwritten without DB score"
    print("OK replay recovery")

if __name__=="__main__":
    main()
