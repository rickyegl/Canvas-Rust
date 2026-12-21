"""Touch UI and privacy regression tests with synthetic Canvas data and memory-only IPC."""
import json
import os
from pathlib import Path
from playwright.sync_api import sync_playwright

BASE = "https://experiencia21.tec.mx"
ASSETS = Path(__file__).resolve().parents[1] / "src-tauri" / "assets"
SECRET = "DO_NOT_COPY_SECRET_981734"
history = []
armed = False
pinned = None


def diagnostics(action):
    global armed, pinned
    assert SECRET not in json.dumps(action)
    op = action["op"]
    if op == "begin":
        seq = len(history) + 1
        history.append(dict(id=seq, page=action["page"], sample={}, activity={},
                            document=dict(archive=True, source="SQLite", scope="Account") if action["page"]=="Calendar" else None))
        if armed:
            pinned = seq
        recording = armed
        armed = False
        return dict(id=seq, recording=recording)
    if op == "update":
        if history and history[-1]["id"] == action["id"]:
            history[-1]["sample"] = action["sample"]
    elif op in ("arm", "cancel"):
        armed = op == "arm"
        return armed
    elif op == "read":
        return dict(platform="android", version="test", armed=armed, pinned=pinned,
                    total=dict(hits=7, misses=1, cookieResponse=2, offline=3), history=history)
    elif op == "clear":
        history.clear()
        armed = False
        pinned = None
    else:
        raise AssertionError(op)


with sync_playwright() as p:
    browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM"), headless=True)
    page = browser.new_page(viewport={"width":360,"height":740}, has_touch=True)
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.expose_function("mockDiagnostics",diagnostics)
    def handle(route):
        if "/api/v1/" in route.request.url:
            route.fulfill(status=503,json={"error":SECRET})
        else:
            route.fulfill(content_type="text/html",body=f"""<html><body style="margin:0;background:#eef3f7">
              <header style="background:#00559e;color:white;font:17px sans-serif;text-align:center;padding:20px">
              Canvas</header><a href="/calendar">Calendario</a><input type="password" value="{SECRET}"></body></html>""")
    page.route("**/*", handle)
    page.add_init_script("""
      const attach=Element.prototype.attachShadow;
      Element.prototype.attachShadow=function(args){return window.shadow=attach.call(this,args)};
      window.__TAURI_INTERNALS__={transformCallback:fn=>fn,invoke:async (cmd,args)=>{
         if(cmd==='diagnostics')return mockDiagnostics(args.action);
         if(cmd==='get_cache_stats')return {hits:7,misses:1,smart:true,uiBytes:8000,apiBytes:30,lastHitUs:250};
         if(cmd==='plugin:event|listen')window[args.event]=args.handler;
      }};
      window.copies=[];
      Object.defineProperty(navigator,'clipboard',{value:{writeText:async text=>copies.push(text)}});
    """)
    page.add_init_script(script="(()=>{\n"+(ASSETS/"diagnostics.js").read_text()+
                         "\n"+(ASSETS/"injected.js").read_text()+"\n})();")
    def tap(key):
        pos = page.evaluate("""key=>{
           const el=shadow.getElementById(key);
           el.scrollIntoView({block:'nearest'});
           const rect=el.getBoundingClientRect();
           if (!rect.width || !rect.height) throw Error('hidden '+key);
           return [rect.x+rect.width/2,rect.y+rect.height/2];
        }""",key)
        page.touchscreen.tap(*pos)

    def wait_text(key,text):
        page.wait_for_function("([id,t])=>shadow.getElementById(id).textContent.includes(t)",
                               arg=[key,text],timeout=3500)

    page.goto(BASE+"/courses/8378328?token="+SECRET)
    wait_text("pill","SQLite")
    tap("pill")
    assert page.evaluate("copies.length") == 0
    tap("copy-diagnostics")
    wait_text("diag-note","Diagnostics copied")
    assert SECRET not in page.evaluate("copies[0]")
    tap("quick-record")
    wait_text("pill","Recording next")
    assert armed
    page.get_by_text("Calendario").tap()
    wait_text("pill","Navigation recorded")
    assert not armed and pinned == 2
    page.evaluate("""async secret=>{
      console.error(secret);
      console.warn("Bearer "+secret);
      const e=new ErrorEvent('error',{error:new TypeError(secret),message:secret});
      window.dispatchEvent(e);
      const url='/api/v1/calendar_events?access_token='+secret;
      await fetch(url,{headers:{Authorization:secret}});
      document.cookie='session='+secret;
      window['swr:data-updated']({payload:{url,courseId:'42'}});
    }""",SECRET)
    tap("pill")
    tap("devtools")
    wait_text("tools-body","Tap → first content")
    wait_text("tools-body","SQLite")
    wait_text("tools-body","Account")
    if os.getenv("DIAG_SCREEN"):
        page.screenshot(path=os.environ["DIAG_SCREEN"])
    tap("tab-network")
    wait_text("tools-body","Events")
    tap("tab-console")
    wait_text("tools-body","TypeError")
    tap("tab-cache")
    wait_text("tools-body","Live cookie responses")
    assert SECRET not in page.evaluate("shadow.textContent")
    tap("tools-pinned")
    wait_text("tools-note","Recording copied")
    tap("tools-copy")
    wait_text("tools-note","Diagnostics copied")
    a,b = page.evaluate("copies")
    assert all(s not in a+b for s in [SECRET,"8378328","https://","Bearer","access_token"])
    assert json.loads(a)["recording"]["page"]=="Calendar" and "history" not in json.loads(a)
    assert json.loads(a)["recording"]["tapToFirstContent"] is not None
    recording = json.loads(a)["recording"]
    assert recording["document"] == {"archive":True, "source":"SQLite", "scope":"Account"}
    assert recording["sample"]["transferBytes"] is not None
    assert recording["tapToLoad"]==recording["sample"]["tap"]+recording["sample"]["loaded"]
    assert "tapFeedback" in recording["sample"] and "releaseToClick" in recording["sample"]
    assert {"requestStart","responseEnd","prefetched"} <= recording["sample"].keys()
    data=json.loads(b)
    assert len(data["history"])==2 and data["history"][-1]["sample"]["warnings"]==1
    assert data["history"][-1]["sample"]["slow"][0]["kind"]=="Events"
    page.evaluate("navigator.clipboard.writeText=async()=>{throw Error()};document.execCommand=()=>false")
    tap("tools-copy")
    wait_text("tools-note","manually")
    assert SECRET not in page.evaluate("shadow.querySelector('textarea').value")
    page.once("dialog",lambda d:d.accept())
    tap("tools-clear")
    wait_text("tools-note","cleared")
    assert not history and not pinned
    tap("tools-close")
    page.goto(BASE+"/courses/4/quizzes/5")
    wait_text("pill","SQLite")
    tap("pill")
    assert page.evaluate("shadow.getElementById('quick-record').disabled")
    assert not history and not errors, errors
    browser.close()
    print("PASS touch, tab switching, capture, error privacy, clipboard fallback, clear and quiz isolation")
