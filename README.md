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
- On Android, **Document** shows **Prepared in memory**, **Archive** or **WebView** for plain Dashboard and Calendar loads. In a copied report, `document.warm` equal to `Served` confirms a one-use Rust hit. **Rust preparation** can also show why the page was unavailable, such as Pending, No-store, Expired or Session changed. **WebView prefetch** tracks the separate AndroidX feature and may show Unsupported even on a Rust hit. Ready means WebView reported success. Only **Browser delivery → Prefetch** confirms that Navigation Timing explicitly reported prefetch use. Missing delivery data and zero transfer size are inconclusive. Compare tap to first byte and first content over several round trips, allowing a few seconds between taps.

**Copy Diagnostics** copies a JSON report containing up to 100 navigation summaries in app memory plus current-page network and error categories. Review before sharing. Reports contain no raw URLs, IDs from Canvas, cookie values, credentials, form data or request bodies. Collection of page summaries pauses on quiz, submission, external tool and sign-in routes. **Clear Diagnostics** clears the app's diagnostic history separately from the archive. Resetting the account session also resets history. The system clipboard is independent. If clipboard access fails, select the fallback report manually.

## Archive behavior

- Tier 1 covers selected HTML pages and typed assets (250 MiB). Tier 2 covers allowed REST reads and parsed GraphQL queries (100 MiB). The limits are configurable through `Limits`. SQLite WAL separates readers from the writer. Access times are batched. Large immutable assets reuse up to 16 MiB of buffers after checking the SQLite hash.
- Private entries require a recognized session cookie and are partitioned by its hash. Missing or rotated cookies can cause live misses. Windows reads the request cookie or defers to CookieManager for the exact URL. Android delegates to Wry first, then looks up eligible reads on its IO worker. Responses requiring browser cookie processing fall back to WebView. API credentials never go to CDNs.
- Quizzes, submissions, SSO routes, writes, ranges, authenticated bearer requests, signed URLs and no-store responses bypass archival. Revalidation does not follow redirects. Invalid JSON, API errors, login responses and HTTP errors leave the last good entry intact. The display may be stale. Use live Canvas to verify deadlines and grades. Offline access is limited to eligible previously archived content with a usable session.
- On Android, once Dashboard, Calendar, the courses index or a course home becomes visible, the app can prepare the other primary destinations with session-scoped GETs. The app requests HTML only for the exact root and calendar URLs using AndroidX WebKit profile prefetch. It cancels outstanding attempts during account reset or departure to another origin. A provider that lacks support or declines the request falls back to a Rust GET while the source page is current. Rust can prepare one signed-in HTML response per exact destination for up to 60 seconds, in memory only. The response must have a numeric Canvas user marker and pass the HTML validation checks. Session deletion, no-store and redirects go live. The independent request has no cookie jar and discards Set-Cookie. Consumption requires the same session hash and cache generation. WebView alone processes live cookie changes. A foreground Dashboard or Calendar miss goes straight to WebView even if a background read is in progress. This can result in overlapping read-only GETs. The app never repeats the tap or schedules a write.
- The plain Calendar shell can include a private feed URL. Outside one-use preparation, the Calendar archive keeps the shell in a session-scoped memory slot for up to five minutes. Selections can be stale within that interval. Android only accepts embedded Calendar HTML when WebView supplies same-origin fetch metadata and a Canvas referrer. Missing metadata falls back to WebView. Calendar feeds and edit routes stay live. On Android a plain course home GET can warm the read-only tabs endpoint using its own scoped cookies. Concurrent misses share one in-flight request per session and key. After a failed or browser-only GET the same key goes directly to WebView for 90 seconds. When a calendar events response sets cookies, other uncached event ranges in the same session and cache generation also go directly to WebView for that interval. While WebView handles the first live cookie change, Rust can validate and archive the event JSON it already received for the next visit. Each range keeps its own data key. Up to four validated asset writes may commit in the background.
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

The latency example records SQLite open, first lookup after reopening, and 1,000 warm lookups per synthetic asset size. It does not flush the OS page cache. On a real device, populate a route, fully exit, reopen it with the same session and check whether the pill reports an archive hit below 5 ms. For end-to-end navigation, record navigation start through first visible content separately with Edge or Chrome WebView developer tools. The pill excludes process launch, cookie access, IPC, WebView response construction, parsing, network and painting. Sub-5 ms app launch or rendering is not guaranteed.

Before release, test live SSO/MFA, session expiry, account switching, LTI, uploads, CSP, cookies, quizzes and course changes on both targets. No production credential or signing key is included.
