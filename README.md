# Canvas Instant

A Tauri 2 client for [Tec Canvas](https://experiencia21.tec.mx). The bundled account screen opens Canvas directly at its HTTPS origin. No reverse proxy or rewritten LMS URLs. Windows uses WebView2 and Android uses System WebView. This is a personal client in platform testing, unaffiliated with Tec or Instructure.

## Build

Use Rust 1.94 or newer and the committed Cargo.lock. The lockfile pairs Tauri 2.13.1 with Wry 0.58.2, webview2-com 0.39.1, windows 0.62.2 and JNI 0.21.1. Run from the repository root.

```sh
cargo install tauri-cli --version 2.13.1 --locked
cargo test --workspace --locked
cargo check --workspace --locked
```

**Windows x64** requires the MSVC Rust toolchain, Microsoft C++ Build Tools with Desktop development with C++, Windows SDK and the Edge WebView2 runtime. Run in a Developer PowerShell.

```powershell
rustup default stable-x86_64-pc-windows-msvc
cargo tauri dev
cargo tauri build --debug
cargo tauri build
```

The NSIS installer goes under `target/release/bundle/nsis`. Linux can test the shared engine. Its host binary only prints the supported platforms.

**Android** requires Node 20+, JDK 17, Android Studio SDK platforms 36 and 37.0, Build Tools 36 and 37, Platform Tools and the NDK. Set JAVA_HOME, ANDROID_HOME and NDK_HOME. Use an API 26+ device with an up-to-date WebView. Example for a Linux SDK installation and ARM64 phone:

```sh
export ANDROID_HOME="$HOME/Android/Sdk"
export NDK_HOME="$ANDROID_HOME/ndk/27.2.12479018"
export PATH="$ANDROID_HOME/platform-tools:$PATH"
rustup target add aarch64-linux-android
cargo tauri android init --ci --skip-targets-install
node scripts/android.mjs
cargo tauri android dev
cargo tauri android build --debug --target aarch64 --apk
cargo tauri android build --target aarch64 --apk
```

Run `node scripts/android.mjs` after initialization and after editing the Kotlin plugin. It installs the client, release keep rules and backup exclusion into the generated project. APKs appear in `src-tauri/gen/android/app/build/outputs/apk/`. Configure your private signing key for release distribution. Keep signing material outside this repository.

For a separate debug install, use `node scripts/android.mjs --preview` instead of the default script invocation before building. **Canvas Instant Preview** has a separate application ID, data directory and session. The standard script restores the normal debug identity. Android reserves space for system bars, camera cutouts and the keyboard around the WebView.

## Use

- Choose **Continue to Canvas**, then complete Tec/Microsoft SSO in the WebView. On later starts the app checks for an existing Canvas session. **Start a new Tec SSO session** clears the previous WebView session and archive.
- For your own account on a private device, select **Add my API token**, verify it, then select the saved profile. **Manage accounts** in the pill lets you switch or remove profiles. Removal deletes the stored token locally. Revoke it separately on Canvas if necessary.
- The local screen verifies the profile, then native code requests a short-lived [Canvas session URL](https://developerdocs.instructure.com/services/canvas/oauth2/file.oauth_endpoints#get-login-session-token). Only a Tec HTTPS URL is accepted. If Tec declines the exchange, use SSO. An API access token does not provide an OAuth refresh token. Use institution-approved OAuth for distribution to other users. See [Canvas OAuth guidance](https://developerdocs.instructure.com/services/canvas/oauth2/file.oauth).
- Saved keys use Windows Credential Manager or Android Keystore-backed AES-GCM. They are never sent to the injected Canvas script. Account names and archived course content are in a **plaintext SQLite database** in app-local storage. Use a protected device. Anyone with access to the running app can use saved accounts. Clearing cache retains saved profiles and settings.
- Open a course online first. Revisit it and expand the lower-right pill for the last SQLite hit, counters, tier sizes and UI version. **Tap Banner** is the default. Smart reload batches updates for 700 ms, enforces a 20 s per-path cooldown and defers during editing, dialogs and quizzes. Selecting a file, dropping a file, or transferring a Blob or FormData suspends smart reload until navigation. Uploads bypass the archive and background refresh. Verify the submission in Canvas before retrying a timed-out upload. Save work before a manual reload.
- **Check UI version** compares scripts and stylesheets for the current archived page. **Update UI version** invalidates the old UI on confirmation and reloads to populate the new version online. This is manual activation. No periodic background update is required.
- Tapping a plain **Tablero** or **Calendario** link shows a thin progress bar on release. On the destination, open the pill after content appears. **Tap → navigation**, **Tap → first byte** and **Tap → first content** are cumulative times from release. A large first-byte time suggests a wait for the document. A large gap between first byte and first content points to rendering or resource loading. The readings require browser timing support and session storage.
- The pill displays the most recent SQLite hit across the session. Open it after loading Calendar or expanding a mobile course menu to see separate timing measurements. **Calendar list** measures from navigation start until the first list entry is observed. **Course menu links** measures from menu expansion until a link appears. These use Canvas DOM markers and are omitted when unavailable. First content and the page load event can precede later asynchronous work. **Frame loads** counts load events observed for direct child frames with a URL and dimensions of at least 50 × 50 CSS pixels. **Last frame at** measures time since the parent navigation, including delays before a frame starts. A load event alone cannot establish success, interactivity or the cause of a delay. An accessible same-origin Calendar frame can additionally report **Embedded calendar list**. External frame content is never read.

## Diagnose a slow navigation

Open the floating pill, tap **Record Next Navigation**, then open **Calendario** or **Tablero**. Wait for the content to fill in. Open the pill again and choose **DevTools → Copy Recording** to copy just that navigation. The next eligible top-level Canvas document is selected. A same-document menu toggle or an iframe load does not start a new recording. Smart reload is paused while armed, on the recorded document and while DevTools is open.

- **Network** lists the last 100 observed resources on the current page by category, status and duration. A dash means the WebView withheld the status. Resource Timing can include cache hits and may omit requests.
- **Console** shows warning, error and rejection categories with elapsed times. Message text, arguments and stack traces are excluded.
- **Cache** shows native lookups, bypass reasons and sync failures. Counts include background reads and can differ from the pill's SQLite counters. The cookie counts for primary pages and REST are subsets of all browser cookie handoffs.
- **Performance** shows navigation, paint, frame and menu milestones, the five slowest resources and recent page summaries. Tap timings require a supported same-origin link and browser session storage.
- Android **Document** identifies a SQLite hit, a fresh network response from Rust, or a fallback to WebView. **Archive scope** shows whether the request used a verified account or an isolated session. Open a course, Calendar and Dashboard, then close the app completely and reopen it. Check **Saved pages** and the document source on a second visit. A script hit alone says nothing about the HTML.

**Copy Diagnostics** copies a JSON report containing up to 100 navigation summaries in app memory plus current-page network and error categories. Review before sharing. Reports contain no raw URLs, IDs from Canvas, cookie values, credentials, form data or request bodies. Collection of page summaries pauses on quiz, submission, external tool and sign-in routes. **Clear Diagnostics** clears the app's diagnostic history separately from the archive. Resetting the account session also resets history. The system clipboard is independent. If clipboard access fails, select the fallback report manually.

## Opening a lesson from Modules on Android

The first time you use a module link, Canvas checks the item and can record a required view. When it redirects to a reading in the same course with the matching numeric `module_item_id`, Android starts that page as a separate GET so the normal SQLite archive can handle it. The direct Bienvenida button may open the bare page, which has a different navigation context.

While a course, Modules list or reading is open, Android requests the first 100 visible modules with item and lock details from Canvas. It never opens the module links ahead of a tap. For two minutes, a user tap on a matching link can open the exact archived reading directly, including its module context. The permission snapshot is limited to the verified account, session, course and archive generation. Lesson HTML stays in the persistent archive. A change in access during that interval may take until the next check to be reflected.

Missing or expired metadata, a new lesson, incomplete requirements, locks, quizzes, files, assignments and external tools leave navigation with Canvas. The live route also covers any modules or items omitted by the API.

Android starts a local lookup on pointer down. The WebView only follows a verified page on a matching trusted click that Canvas has left uncancelled. A scroll or cancelled press opens nothing. If the result is late, the original link stays in place and the native WebView handler can still resolve it. When a live visit may have satisfied a requirement, the app checks the module list again before using the shortcut.

To test, open a reading from Modules, tap Next, then Previous and Next again. In **DevTools → Performance**, **Module route → Verified reading** indicates a direct route. In copied logs look for `sample.moduleLookup` equal to `Prepared` or `document.modulePrepared` equal to true. **Module lookup** records the decision at tap time. For example, `Pending` means the lookup had not finished, `Requirement` means Canvas still required an action, and `NotArchived` means the exact reading was missing from SQLite. **Live module check** measures a normal Canvas redirect. Compare **Tap → first content** on successive visits.

**Cache → Last refresh issue** reports the most recent background error observed during a page, using only a tier, reason and optional HTTP status. Background work can finish on a later page. A 401, session deletion or recognized login redirect prompts a sign-in check. Other errors leave the saved copy in place without asking you to log in.

### Timing a module tap

Course and module pages hint that the browser can prepare its connection to the Canvas origin. No module URL is prefetched. When a live check is needed, WebView sends the module item request once. The redirected reading page still requires a live session cookie. Pressing highlights the link. Scrolling or cancelling a touch does not open the lesson.

In DevTools → Performance, **Tap → feedback frame** is the first animation frame callback after release with the progress indicator active. **Release → click** includes input dispatch. **Live module check** measures the interval from handing the item to Android until the matching redirect returns. It is part of the tap-to-navigation time, so do not add it again. **Tap → first content** and **Tap → load event** include time before the final navigation. An unavailable measurement is omitted. Diagnostics retain only categories and durations.

If a native GraphQL refresh returns HTTP 403, subsequent calls for the same scoped operation and variables use Canvas’s original WebView request directly until the archive generation changes or the app restarts. The failed request is never replayed. The saved copy stays intact, and the live call can take longer. **Live GraphQL after 403** counts these handoffs.

## Archive behavior

- Dashboard, Calendar, Courses and eligible course HTML have no time limit or asset eviction budget. Visiting a page stores it locally. Reopening a page reads SQLite immediately and refreshes the body and security headers together in the background for next time. This uses a single WebView. A page must still render and may require additional data.
- **Storage and privacy**. The app intentionally keeps an unencrypted local copy of eligible HTML, including possible private Calendar feed links and grades. The private archive can retain pages, selected course and calendar API reads, and read-only GraphQL marked `no-store`. Browser response headers are preserved. Login, SSO, quiz, submission, upload, signed URL, bearer and mutation requests stay live. The archive can grow as you visit more pages. Clear the cache on a shared device.
- Assets and APIs use separate configurable LRU budgets of 250 MiB and 100 MiB. A 16 MiB memory buffer accelerates HTML and large asset reads after checking the SQLite hash. Cache clearing, account switches, logout and manual UI replacement invalidate relevant pages. Removing the app also removes app-private data on Android.
- Native HTML can identify a Canvas account from its head bootstrap. Only hashes of that identity and recent session cookies are mapped. Validated session refreshes can retain access across restarts. A new or unrecognized cookie gets an isolated scope until Canvas verifies the user. A missing cookie bypasses private lookups. Redirects, errors and rejected responses fall back to WebView. Old data can be stale, so confirm grades and deadlines in live Canvas.
- Android hands each fresh Set-Cookie line to CookieManager separately. Neither background updates nor archive hits apply cookie headers. Windows uses WebView2's cookie handling and passively archives native misses. Calendar iframes require same-origin request metadata and referrer.

- The Canvas capability grants only archive operations, typed in-memory diagnostics, event subscription and opening the local account screen. The local capability holds the account commands. No shell or filesystem permissions are granted.

## Verify

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo run --release -p canvas-cache-core --example latency
python -m pip install playwright
python -m playwright install chromium
python tests/webview.py
python tests/diagnostics.py
```

For a standalone APK, keep the default Cargo feature `custom-protocol` enabled. This serves the sign-in page from the app even in a debug build. The mobile development proxy needs a running dev server. Before sharing an ARM64 APK, run `python tests/standalone_apk.py path/to/app.apk` to check for the accidental inclusion of that proxy.

The Chromium test uses local mocks. Set CHROMIUM to an existing executable if preferred. After building the ARM64 debug flavor, `bash scripts/verify-android.sh` compares the compiled Kotlin JNI descriptor with the exported native symbol.

The latency example reads 120 synthetic HTML views after a database reopen and a simulated session cookie refresh. It also records SQLite open, first lookup after reopening, and 1,000 warm lookups per synthetic asset size. It does not flush the OS page cache. On a real device, populate a route, fully exit, reopen it with the same session and check whether the pill reports an archive hit below 5 ms. For end-to-end navigation, record navigation start through first visible content separately with Edge or Chrome WebView developer tools. The pill excludes process launch, cookie access, IPC, WebView response construction, parsing, network and painting. Sub-5 ms app launch or rendering is not guaranteed.

Before release, test live SSO/MFA, session expiry, account switching, LTI, uploads, CSP, cookies, quizzes and course changes on both targets. No production credential or signing key is included.

## Automated builds

A push to main or a manual run on main tests Rust and browser behavior while building a Windows x64 installer and Android ARM64 APK. The publish job creates a separate prerelease for each successful run with checksums and a ZIP copy of the APK. Only this job has repository write access.

For stable Android updates, configure repository Actions secrets `ANDROID_KEYSTORE_BASE64` (a base64-encoded single-key keystore) and `ANDROID_KEYSTORE_PASSWORD` (the same password for the store and key). Keep the key backed up privately. Never add credentials to git. With neither secret configured, the workflow signs an explicitly labeled test APK with a fresh temporary key. Each temporary-key build installs as Canvas Instant Test with a separate number, session and archive. These builds cannot update each other. A partially configured signing setup fails closed.

For a parallel local debug install named Canvas Instant Archive use `node scripts/android.mjs --archive` after Android initialization. Its app data and signing identity are independent of the earlier preview.
