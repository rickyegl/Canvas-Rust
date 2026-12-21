"""Offline Chromium exercise of the real document-start patch with mocked IPC and Canvas."""
import json
import os
import time
from pathlib import Path
from playwright.sync_api import sync_playwright

BASE = "https://experiencia21.tec.mx"
ASSETS = Path(__file__).resolve().parents[1] / "src-tauri" / "assets"
with sync_playwright() as p:
    b = p.chromium.launch(executable_path=os.environ.get("CHROMIUM"), headless=True)
    page = b.new_page(viewport={"width": 360, "height": 780}, has_touch=True)
    errors = []
    uploads = []
    graphql_requests = []
    slow_nav = []
    delay = False
    page.on("pageerror", lambda err: errors.append(str(err)))
    def handle(route):
        url = route.request.url
        if url.startswith("https://tauri.localhost/"):
            file = url.split("/")[-1].split("#")[0] or "index.html"
            assert file in ("index.html", "accounts.css", "accounts.js")
            route.fulfill(path=ASSETS / file)
        elif url.endswith("/api/graphql"):
            graphql_requests.append(route.request.method)
            route.fulfill(json={"data": {"from": "network"}})
        elif url.startswith(BASE + "/api/v1/courses/4/files/99/upload?"):
            outcome = url.split("?")[1]
            uploads.append((route.request.method, outcome, route.request.headers["content-type"]))
            if outcome == "drop":
                route.abort("failed")
            else:
                route.fulfill(status=int(outcome), json={})
        else:
            if delay and route.request.is_navigation_request():
                slow_nav.append((route.request.method,url))
                time.sleep(1)
            route.fulfill(content_type="text/html", body="""<html><body>
              <a href="/calendar"><span>Calendario</span></a><a href="/">Tablero</a>
              <input id="answer"><input type="file" id="upload">
              <div id="calendar-list-holder"></div>
              <nav id="mobileContextNavContainer" aria-expanded="false"></nav>
              </body></html>""")
    page.route("**/*",handle)
    page.add_init_script("""
    const attach=Element.prototype.attachShadow;
    Element.prototype.attachShadow=function(args){return window.testShadow=attach.call(this,args)};
    window.calls=[]; window.events={};
    window.__TAURI_INTERNALS__={
      transformCallback:fn=>fn,
      invoke:async (cmd,args)=>{
        calls.push(cmd);
        if(cmd==='resolve_reading'){
          if(!window.preparedReading)throw 'Requirement';
          return window.preparedReading;
        }
        if(cmd==='list_accounts')return {'3':'Test Student'};
        if(cmd==='get_cache_stats')return {hits:3,misses:2,smart:true,uiBytes:8000,apiBytes:30,lastHitUs:280};
        if(cmd==='plugin:event|listen')events[args.event]=args.handler;
        if(cmd==='graphql_swr_lookup')return window.denied?null:window.miss?{ticket:1}:{text:'{"data":{"from":"archive"}}',headers:{'content-type':'application/json'}};
      }
    };
    """)
    page.add_init_script(script="(()=>{\n" + (ASSETS / "diagnostics.js").read_text()
                         + "\n" + (ASSETS / "injected.js").read_text() + "\n})();")
    page.goto("https://tauri.localhost/")
    page.locator("#continue").wait_for()
    page.wait_for_function("calls.includes('resume_session') && calls.includes('list_accounts')")
    assert page.locator("h1").inner_text() == "Open your courses"
    page.click("#continue")
    assert page.evaluate("calls.includes('start_sso')")
    page.goto("https://tauri.localhost/#manage")
    page.locator("#list button").first.wait_for()
    assert "Test Student" in page.locator("#list").inner_text()
    assert page.evaluate("!window.__canvasInstant")
    page.locator("summary").click()
    page.fill("#token","mock-only-test")
    page.locator("form button").click()
    assert page.input_value("#token") == ""
    assert page.evaluate("calls.includes('add_account')")
    page.goto(BASE+"/")
    delay = True
    for label,path in [("Calendario","/calendar"),("Tablero","/")]:
        page.evaluate("""() => {
          sessionStorage.removeItem("feedback");
          window.addEventListener("pointerup", e => {
            const start=e.timeStamp;
            requestAnimationFrame(() => {
              const bar=testShadow.getElementById("navProgress");
              if(bar.getBoundingClientRect().width>0)
                sessionStorage.setItem("feedback",String(performance.now()-start));
            });
          },{once:true});
        }""")
        with page.expect_navigation(timeout=6000):
            page.get_by_text(label, exact=True).tap()
        assert page.url == BASE+path
        page.wait_for_function("performance.getEntriesByName('first-contentful-paint').length>0",timeout=3000)
        page.evaluate("testShadow.getElementById('pill').click()")
        text = page.evaluate("testShadow.querySelector('output').textContent")
        assert "Tap → first byte" in text and "Tap → first content" in text, text
        feedback = float(page.evaluate("sessionStorage.getItem('feedback')"))
        assert 0 <= feedback < 500, feedback
        assert page.evaluate("testShadow.getElementById('navProgress').hidden")
        print(label, "feedback frame",round(feedback,1),"ms", [s for s in text.splitlines() if "Tap" in s])
    delay = False
    assert slow_nav == [("GET",BASE+"/calendar"), ("GET",BASE+"/")], slow_nav
    # A module gate leads to a same-course page. Keep the real link,
    # carry tap timing over the redirect and never store the item or URL.
    module_requests=[]
    # Route handlers only see the first URL of an HTTP redirect. Use
    # Chromium interception here to mock both requests without a real LMS.
    import base64
    cdp=page.context.new_cdp_session(page)
    gate=BASE+"/courses/4/modules/items/1892"
    lesson=BASE+"/courses/4/pages/lesson?module_item_id=1892"
    def module_redirect(event):
        req=event["request"]
        module_requests.append((req["method"], req["url"]))
        if req["url"] == gate:
            time.sleep(0.195)
            cdp.send("Fetch.fulfillRequest",dict(requestId=event["requestId"],responseCode=302,
                responseHeaders=[dict(name="Location",value=lesson)]))
        else:
            cdp.send("Fetch.fulfillRequest",dict(requestId=event["requestId"],responseCode=200,
                responseHeaders=[dict(name="content-type",value="text/html")],
                body=base64.b64encode(b"<html><body>Reading</body></html>").decode()))
    page.goto(BASE+"/courses/4/modules")
    page.unroute("**/*", handle)
    cdp.on("Fetch.requestPaused",module_redirect)
    cdp.send("Fetch.enable",dict(patterns=[dict(urlPattern="*",resourceType="Document")]))
    page.evaluate("""document.body.insertAdjacentHTML('afterbegin','<a href="/courses/4/modules/items/1892">Read lesson</a>')""")
    link=page.get_by_text("Read lesson")
    assert page.locator("link[rel=preconnect]").get_attribute("href")==BASE
    assert link.evaluate("a=>getComputedStyle(a).touchAction")=="manipulation"
    point=link.bounding_box()
    cdp.send("Input.dispatchTouchEvent",dict(type="touchStart",touchPoints=[
        dict(x=point["x"]+4,y=point["y"]+4)]))
    assert link.evaluate("a=>a.hasAttribute('data-ci-opening')")
    cdp.send("Input.dispatchTouchEvent",dict(type="touchCancel",touchPoints=[]))
    assert not link.evaluate("a=>a.hasAttribute('data-ci-opening')")
    assert not module_requests
    with page.expect_navigation():
        link.tap()
    assert page.url.endswith("/pages/lesson?module_item_id=1892") and module_requests==[("GET",gate),("GET",lesson)],module_requests
    cdp.detach()
    page.route("**/*",handle)
    page.wait_for_function("!!events['swr:status']")
    page.evaluate("testShadow.getElementById('pill').click()")
    page.wait_for_function("testShadow.querySelector('output').textContent.includes('Tap → navigation')")
    from re import search
    text=page.evaluate("testShadow.querySelector('output').textContent")
    frame=search(r"Tap → feedback frame\s+·\s+(\d+)", text)
    assert frame and int(frame.group(1)) < 195 and "Release → click" in text, text
    print("Module feedback frame",frame.group(1),"ms during 195 ms delayed redirect")
    for event, expected in [("refresh-failed","Saved copy"),("archive-error","save update"),
                            ("session_stale","sign-in"),("synced","Synced")]:
        label=page.evaluate("""status=>{
            events['swr:status']({payload:{status}});
            return testShadow.getElementById('pill').textContent
        }""", event)
        assert expected in label and ("sign-in" in label)==(event=="session_stale"),label
    def check_module_lookup(label):
        page.evaluate_handle("testShadow.getElementById('devtools')").as_element().tap()
        page.wait_for_function("s=>testShadow.getElementById('tools-body').textContent.includes(s)",arg=label,timeout=2000)
        page.evaluate_handle("testShadow.getElementById('tools-back')").as_element().tap()
    check_module_lookup("Requirement")
    # A prepared tap must take one direct GET, even on WebViews that
    # omit the native gesture flag. Let Canvas cancel a click first.
    page.evaluate("testShadow.getElementById('pill').click()")
    page.unroute("**/*", handle)
    cdp=page.context.new_cdp_session(page)
    cdp.on("Fetch.requestPaused",module_redirect)
    cdp.send("Fetch.enable",dict(patterns=[dict(urlPattern="*",resourceType="Document")]))
    next_page=BASE+"/courses/4/pages/next?module_item_id=1893"
    page.evaluate("""target => {
      window.preparedReading = target;
      document.body.insertAdjacentHTML('afterbegin',
        '<a href="/courses/4/modules/items/1893">Next lesson</a>');
    }""",next_page)
    link=page.get_by_text("Next lesson")
    link.evaluate("a=>a.addEventListener('click',e=>e.preventDefault(),{once:true})")
    link.tap()
    page.wait_for_timeout(60)
    assert page.evaluate("calls.includes('resolve_reading')")
    assert link.get_attribute("href")=="/courses/4/modules/items/1893"
    assert len(module_requests)==2
    module_requests.clear()
    with page.expect_navigation():
        link.tap()
    assert module_requests==[("GET",next_page)],module_requests
    page.evaluate("testShadow.getElementById('pill').click()")
    check_module_lookup("Verified reading")
    print("Prepared module tap sent only the page GET. Cancelled tap sent nothing.")
    cdp.detach()
    page.route("**/*",handle)
    page.goto(BASE+"/calendar")
    page.evaluate("""document.getElementById("calendar-list-holder").innerHTML='<ul><li>Test</li></ul>'""")
    page.evaluate("testShadow.getElementById('pill').click()")
    page.wait_for_function("testShadow.querySelector('output').textContent.includes('Calendar list')")
    # A calendar inside Canvas and an unrelated cross-origin embed. Only the
    # parent receives UI. The timing display must not reveal the frame URLs.
    page.goto(BASE+"/courses/4/pages/calendar")
    page.evaluate("""() => Promise.all(['/calendar','https://example.org/private'].map(src =>
      new Promise(resolve => {
        const frame=document.createElement('iframe');
        frame.onload=()=>resolve(true);
        frame.src=src;
        document.body.append(frame);
      })
    ))""")
    assert len(page.frames) == 3
    for child in page.frames[1:]:
        assert child.evaluate("!window.__canvasInstant")
    page.frame(url=BASE+"/calendar").evaluate(
        """document.getElementById('calendar-list-holder').innerHTML='<ul><li>Course</li></ul>'""")
    page.evaluate("testShadow.getElementById('pill').click()")
    page.wait_for_function("testShadow.querySelector('output').textContent.includes('Embedded calendar list')", timeout=3000)
    timing = page.evaluate("testShadow.querySelector('output').textContent")
    assert "2/2" in timing and "Last frame at" in timing and "example.org" not in timing, timing
    page.goto(BASE+"/courses/4")
    page.wait_for_function("!!events['swr:data-updated']")
    assert page.evaluate("testShadow.getElementById('pill').textContent.includes('0.28')")
    page.evaluate("document.querySelector('nav').setAttribute('aria-expanded','true')")
    page.evaluate("""document.querySelector('nav').innerHTML='<a href="/courses/4">Home</a>'""")
    page.evaluate("testShadow.getElementById('pill').click()")
    page.wait_for_function("testShadow.querySelector('output').textContent.includes('Course menu links')")
    assert page.evaluate("testShadow.querySelector('output').textContent.includes('Page load event')")
    assert page.evaluate("testShadow.querySelector('section').getBoundingClientRect().left>=0")
    page.evaluate("testShadow.getElementById('close').click()")
    before = page.evaluate("calls.slice()")
    for outcome in ("201", "503", "drop"):
        result = page.evaluate("""async outcome => {
            const data = new FormData();
            data.append("file", new File(["test"], "answer.txt"));
            try {
                return (await fetch("/api/v1/courses/4/files/99/upload?" + outcome,
                                    {method:"POST", body:data})).status;
            } catch (error) {
                if (error instanceof TypeError) return "drop";
                throw error;
            }
        }""", outcome)
        assert str(result) == outcome
    assert page.evaluate("calls.slice()") == before
    assert all(mime.startswith("multipart/form-data;") for _, _, mime in uploads)
    expected = [("POST", x) for x in ("201", "503", "drop")]
    assert page.evaluate("""() => new Promise(resolve => {
        const xhr = new XMLHttpRequest();
        xhr.open("PUT", "/api/v1/courses/4/files/99/upload?201");
        xhr.onloadend = () => resolve(xhr.status);
        xhr.send(new Blob(["test"], {type:"application/octet-stream"}));
    })""") == 201
    expected.append(("PUT", "201"))
    assert [(method, outcome) for method, outcome, _ in uploads] == expected
    change="events['swr:data-updated']({payload:{courseId:'4'}})"
    page.evaluate("window.flag=true;"+change)
    page.wait_for_timeout(900)
    assert page.evaluate("window.flag")
    page.goto(BASE+"/courses/4")
    page.wait_for_function("!!events['swr:data-updated']")
    def query(q):
        return page.evaluate("""async query=>(await (await fetch('/api/graphql',
         {method:'POST',body:JSON.stringify({query})})).json()).data.from""",q)
    assert query("query A { me { name } }") == "archive"
    assert query("mutation M { x }") == "network"
    assert query("subscription S { x }") == "network"
    assert page.evaluate("calls.filter(c=>c==='graphql_swr_lookup').length") == 1
    page.evaluate("window.denied=true")
    before=len(graphql_requests)
    assert query("query A { me { name } }") == "network"
    assert graphql_requests[before:]==["POST"]
    assert not page.evaluate("calls.includes('graphql_cache_store')")
    page.evaluate("window.denied=false;window.miss=true")
    assert query("{ me { id } }") == "network"
    page.wait_for_function("calls.includes('graphql_cache_store')")
    page.focus("#answer")
    page.evaluate(change)
    page.wait_for_timeout(900)
    assert page.evaluate("window.miss")
    page.evaluate("document.activeElement.blur()")
    with page.expect_navigation(timeout=5000):
        page.evaluate(change+";"+change)
    page.evaluate("window.flag=true;"+change)
    page.wait_for_timeout(900)
    assert page.evaluate("window.flag")
    # Use a fresh path so a previous cooldown cannot hide an accidental reload.
    page.goto(BASE+"/courses/4/assignments/22")
    page.set_input_files("#upload", {"name":"answer.txt","mimeType":"text/plain","buffer":b"test"})
    page.evaluate("document.activeElement.blur();window.flag=true;"+change)
    page.wait_for_timeout(900)
    assert page.evaluate("window.flag && document.querySelector('#upload').files.length === 1")
    page.goto(BASE+"/courses/4/quizzes/2")
    page.evaluate("window.flag=true;"+change)
    page.wait_for_timeout(900)
    assert page.evaluate("window.flag")
    dialogs = []
    def dismiss_refresh(dialog):
        dialogs.append(dialog.message)
        dialog.dismiss()
    page.on("dialog", dismiss_refresh)
    page.evaluate("testShadow.getElementById('pill').click()")
    assert dialogs and "Unsaved work" in dialogs[0]
    assert page.evaluate("window.flag")
    # Background update events and the earlier smart reload must not replay any upload.
    assert [(method, outcome) for method, outcome, _ in uploads] == expected
    assert not errors,errors
    b.close()
    print("PASS accounts, origin isolation, upload passthrough, GraphQL hit/miss/write bypass, typing, cooldown, quiz")
