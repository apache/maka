# Sandbox and capabilities

Each surface is one QuickJS VM. A bundle holds only the app's code (NSH's runtime is native), so nothing in JS is
trusted: every limit and check is enforced in Rust, never in JS.

- **Who sets the limits.** Only apps embedded in another app have limits, and the embedding app decides them
  (`nsh_core::js::HostLimits` over `Limits::default`: 256 MB heap, 4 MB stack, 10 s to load, 2 s per call, 200 000
  nodes); `nsh.json` has no say. An app on its own (every platform's hosts and runners, a web package, `nsh run`
  without `--limits`) is its developer's code, as a native app's is, and runs with `Limits::standalone()`: no heap
  limit (0), no time budget (`Duration::MAX`: no deadline), no quota (`usize::MAX`), only the interpreter stack's
  4 MB, which turns deep recursion into a `RangeError` instead of a crash of the process (it is also the most an
  embedder may set: the engine thread's stack is 8 MB). `nsh run` / `nsh dev --limits [memory=..,stack=..,load=..,call=..,nodes=..]`
  run the app as an embedding app setting those would (alone: the embedding defaults): the dev server sends the spec in
  its bundle message (`limits`) and the dev hosts start the app with `Limits::development(spec)`. On the web the page
  decides (`run(code, { limits })`, `nsh_bundle_limits`); the website's playground runs its visitors' code with the
  embedding defaults, since the engine runs on the page's main thread.
- **Limits** (`nsh_js::Limits`, `EngineConfig::limits`, per VM): the QuickJS heap and stack, a
  time budget per call from Rust into JS (`sandbox.rs`: loading the bundle 10 s, any other call 2 s — one event with the
  rendering it causes, one list bind, one timer, one frame's callbacks, the microtask drain; nested calls share the
  outermost budget), and quotas for what the heap limit does not cover: changes at once (the op queue,
  `max_op_values`: ops are Rust memory), ops per canvas drawing, nodes in the core (`Core::set_max_nodes`; each may hold a native view) and dense
  node ids (an id far past the ids in use would grow the id table: `ApplyError::IdOutOfRange`). Folded text runs count toward the node quota while they have no node of their own. Views nest
  `nsh_core::MAX_TREE_DEPTH` (1024) levels deep in every app, standalone ones too (`ApplyError::TooDeep`, checked in
  `Core::insert` against the depth above the parent and the height kept on the child): layout, mounting and the tree's
  walks recurse once per level on the native stack, which no other limit bounds; sized for the engine thread's
  8 MiB stack in a debug build. Arrays the runtime
  reads natively, where the time budget cannot interrupt (children, nested arrays counted together; `<Each>`; menus,
  submenus counted together; a tray's title; `Animated.sequence` / `parallel` / `stagger`; `split`'s keys; a navigation
  stack's routes; a native component's `props` and `events`; a pan's `touches`; a canvas call's arguments, counted
  together; what the decoders of `protocol.rs` read of one value, counted together: a style and its shadows and
  transforms, a host prop's lists, an animation's ranges and easing, a composite's runs, a native component's JSON),
  hold at most `dom::MAX_ARRAY_ITEMS` (2^20) items, each loop running over the length it checked: a sparse array is as
  long as it says, and one nested in itself multiplies its length, so more is refused (a `RangeError`; a menu's or the
  tray's error; a canvas argument is ignored with a warning; an animation's `start` rejects) rather than read index by
  index. Lengths are never read with rquickjs's `Array::len` (`protocol::take_len`): it asserts an integer, and the
  length of an array of 2^31 items or more is a float, so the panic, in a call from QuickJS that cannot unwind, aborts
  the process. A navigation stack does not grow past the bound either (`push` throws), so it can always be navigated.
  Two arrays read together are looked up, never compared pairwise (`setRoutes`'s old and new routes, `split`'s keys
  and the props' names, the keys a style's objects merge). Children, submenus and styles nested more than
  `dom::MAX_DEPTH` (64) levels deep are refused, and a scrollbar theme's JSON reads `null` past that depth or 2^20
  entries: they are read by native recursion, which the interpreter's stack limit does not cover. A composite keeps
  the values it animates once each, however many places of its tree hold them. A list's rows (`<List each>`) are not
  bounded: a long list is what it is for.
- An overrun call is cut off by the interrupt handler with an exception no `catch` swallows, reported with the budget it
  exceeded; the VM goes on. Running out of memory or going over a quota **stops the VM** (`Host::fatal`), also when the
  app catches the error: the heap's allocator (`HeapAllocator`) enforces the limit and records reaching it, since QuickJS
  reports running out in several ways (an `InternalError`, a `null` exception). It is reported once
  (`MountSink::report` with `AppErrorKind::Stopped`, the embedder's error callback), no JS runs after that and the
  views stay as they were.
- **Hardening** (`Policy::harden`, on unless the bundle came from a dev server): `eval` is deleted, the `Function`,
  `AsyncFunction` and generator constructors throw, and the shared prototypes (`Object`, `Array`, `Function`, `String`,
  `Number`, `Promise`, `Map`, typed arrays, ...) are frozen so one module cannot change them for the others.
  `Error.prototype` stays writable (subclasses set `this.name`). Their commonly overridden members (`constructor`,
  `toString`, `valueOf`, `toJSON`, ...) become accessors whose setter defines the property on the object assigned to:
  without that, `Sub.prototype.constructor = Sub` or `obj.toString = …` throws (the "override mistake"), which breaks
  libraries such as axios. Hot updates are evaluated from Rust and need none of it.
- **Capabilities** (`nsh_core::access`): an app declares what it may reach in `nsh.json` `"capabilities"` — `network`
  (`hosts`: `*`, `*.example.com` or a host; `http`: a host narrowed by methods, schemes, a port, paths and path prefixes),
  `webview` (`hosts` a web view may show and navigate to, a page's own `blob:` URLs following the origin they embed;
  `input`: its ref's `sendInput`, trusted input that carries
  user activation, so never granted without a declaration, `Capabilities::all` leaves it off; `runtimeOrigin`: a web
  view's `allowOrigin` adds one exact origin to its hosts (`WebOrigin`), off unless declared, as `input`; with it, a URL
  the hosts refuse waits for the commit, so `allowOrigin` and `src` apply in either order), `statusBar`, `process` (`execute`: exact executable names, absolute paths or `asset:/` names; a program the installed app ships
  needs none, `TrustedPaths::installed_assets`, which `updates::launch` sets unless a host narrowed the app before it, and the terminal host for a package; `exit`: host exit requests; `env`: additional
  visible environment names), `fs` (`read` / `write`: trusted path roots), `clipboard` (`nsh`'s `Clipboard`: reading and
  writing the system clipboard; the copy menu of selectable text is the user's own act and needs none), `picker`
  (`nsh`'s `Picker`: showing the system's picker, whose picked files reach the app; denied, a pick rejects. Also
  `nsh-extra`'s `Photos`, checked in each call of its JS face but `access` (`photos/mod.rs` `granted`): its photos
  reach the app as picked ones do, and the user's permission is the whole app's), `share` (`nsh-extra`'s `Share`:
  showing the system's share sheet; checked in its JS face's `show` and in its Rust `share` against the engine's
  access; denied, `Share.show` rejects; each shared file also needs `fs.read`), `speech`
  (`nsh-extra`'s `Speech`: the microphone and the system's speech recognizer, whose transcript reaches the app; checked
  in its JS face's `start` (`speech/mod.rs` `granted`) and in its Rust `recognize` against the engine's access; denied,
  `Speech.start` throws and a Rust session ends with `not-allowed`), `audio` (`nsh`'s `Sound` and `AudioPlayer`: making sound; denied, `Sound.load` rejects and
  `new AudioPlayer` throws; a remote source also needs `network`), `notifications` (`nsh`'s `Notifications`: showing
  system notifications and the badge; denied, each function rejects or throws. Also `nsh-extra`'s `Push`, checked in
  each call of its JS face but `available` (`push/mod.rs` `granted`): its token, its hub of deliveries, the
  presentation settings and the delivered notifications are the process's, so a VM without the grant must not reach
  them, and the system's permission is the whole app's, with none asked for registering or background deliveries), `mediaSession` (`nsh`'s `MediaSession`: publishing Now Playing metadata and playback state and receiving `play` / `pause` / `stop` transport actions; denied, setting `metadata` or `playbackState` or calling `setActionHandler` throws `ERR_ACCESS_DENIED`, while reads still return `null` / `"none"`, and the core also checks `Access::allows_media_session` and `Environment::media_session` before emitting `Command::MediaSession`), `host`
  (`nsh`'s `host`: the embedding app's functions `host.call` may call, names or prefixes ending in `*`, `true` for all;
  names and grants are 1 to 128 of `[A-Za-z0-9_.:-]` without `..` (`access::valid_host_name`), and the core refuses
  the call of any other name before it reads the grants, since hosts may put names in paths or URLs;
  never granted without it, also in apps without a declaration (`Capabilities::all` leaves it empty), and the bundler
  warns of an app importing `host` from `nsh` without it (`bundle.rs` `ungranted_host`); the host's events need none, the
  host sends them), `openUrl`
  (`openUrl` of `nsh`: `true`, or `{ "schemes": [...] }` for the schemes listed), `application` (what acts on the application as a whole:
  the application menu, the tray, global shortcuts, quitting, restarting and launching at login,
  `nsh/desktop`'s, and the app's page in the system's settings, `nsh/mobile`'s `AppSettings` (the embedding app's page
  for an embedded view); refused commands are dropped in the core with a warning, `setLaunchAtLogin` and
  `AppSettings.open` reject with `ERR_ACCESS_DENIED`; context menus show in the app's own view and windows the app opens are `windows`', so they need
  none), `homeDir` (`os.homedir()`, which fails with
  `ERR_ACCESS_DENIED` without it). `nsh`'s `Storage`
  is no capability: an app's storage holds only its own data, and the host decides where it is kept. Everything not listed is denied. `nsh.json`, bundles' `capabilities.json`, packages and embedders' grants are all
  read with `from_json_lenient` (the bundler warns of what it dropped, `nsh_engine::parse_capabilities` logs it), as a newer NSH may have written them: an unknown capability is not granted, an unknown key inside one drops that
  capability or `http` grant (it may be a restriction), so unknown keys never widen access; an app without the key
  retains unrestricted network, webview, status bar, clipboard, picker, share, speech, audio, URL opening, window and home directory access. Process execution (but for the installed app's own programs), filesystem access,
  trusted web view input and the host's functions always require explicit declarations, including standalone apps. The embedding app
  may grant less (`NshAppView.grantCapabilities` / `NshView.setGrantedCapabilities`, the same JSON): a request must be
  allowed by both (`Access`). The declaration travels with the bundle (`capabilities.json` next to it, written by
  `nsh build` / `nsh package`; the dev protocol's `Bundle` message, so development enforces the same capabilities; a change
  reloads instead of patching) into `Policy::declared`. A Rust root (`nsh.json` `"root"`) carries it compiled in
  (`Root::capabilities`, set by `rust_app.rs`'s generated `app_root()`), so every host checks a Rust app as a TSX one;
  without it the root reaches what an app without a declaration does.
- Enforced in Rust: `fetch` in the engine (`access.rs`; refused requests never reach the network, and redirects are
  followed by the engine with `follow_redirects` off for the platform, so every hop is checked — hops are issued on the
  engine thread when a hop's head arrives; a streamed request body is not sent again, so a 307 / 308 then fails; a hop to another origin, `nsh_core::access::is_same_origin`, drops `Authorization`, `Cookie` and `Proxy-Authorization` from it and every later hop, as Fetch drops `Authorization`; the engine follows the redirects of an app without capabilities too, so that every platform has the same rules, except on the web, where the browser follows them); remote images, placeholders, canvas images, `Image.getSize` / `prefetch`, video sources, web view
  sources and inline HTML's base URLs, trusted web view input (`Command::SendInput`), the status bar, the clipboard, the picker, the application menu and window opening (`Command::Desktop` but `PopupMenu`, `OpenWindow` and
  the app's own windows' commands), sounds and players (`AudioAction::Open`) and host calls in the core (`Core::check_prop`, the commit's commands and actions;
  each refusal is logged once, target `js`, saying which key to add); top-level web view navigations on the platforms
  (`WKNavigationDelegate decidePolicyForNavigationAction` / `WebViewClient.shouldOverrideUrlLoading` → `Native.allowsWebview`).
  A web view download takes the grant a page at its URL would: the core checks the offer's URL, the response's after
  the platform followed its redirects (`Core::download_event`; Windows' offer URL is not checked to be that, see
  `elements.md`), and a refused download is never staged or offered; its transfer is cancelled and an `onDownload`
  listener hears `failed` with `ERR_ACCESS_DENIED`. The page's own content (`data:`, `blob:`) reaches no host and is
  not checked. On iOS and macOS the
  `WKDownloadDelegate` also cancels a redirect the grant does not allow before it is requested
  (`download:willPerformHTTPRedirection:newRequest:decisionHandler:` in `nsh-platform-apple` `web_download.rs`).
  Android offers the URL the WebView's `DownloadListener` reports (after the WebView's redirects), and the request NSH
  makes for it (`WebDownloads.java`) follows a redirect only to a URL `Native.allowsWebview` grants; another fails
  `ERR_ACCESS_DENIED` before it is requested.
- What a refusal does: every call JS makes fails with `JsError::access_denied` (`ERR_ACCESS_DENIED`, `permission` the
  capability's key, `resource` what was asked for, `""` when the capability has none), which its promise rejects with.
  The modules check in the call, on the `System` the call gets, so the error is typed and nothing is queued:
  `Clipboard`'s functions (`runtime/clipboard.rs`), `Picker.pickImages`, `Picker.pickFiles`, `FileDialog`'s methods (`runtime/desktop_files.rs`), `Sound.load` / `new AudioPlayer` (`runtime/audio.rs`), `openUrl` (`runtime/device.rs`,
  `open_url::not_granted`) and `Image.getSize` / `prefetch` (`runtime/image.rs`, `resource` the URL). `host.call` is
  refused by the core (the commit's `Command::HostCall`) and by the SDK channel (`nsh-js` `host_channel.rs`) with
  `nsh_core::host_channel::not_granted`. A refused `fetch` rejects as every failed fetch, with a `TypeError`, which
  carries `code`, `permission` `"network"` and `resource` the request's or the redirect's URL (`access::Refused`,
  `Host::fetch_refused`). A refused source (image, placeholder, video, web view `src` or `html`) shows nothing (a refused `baseUrl` is dropped and
  the HTML loads without it) and
  reports `onError` with `code` `ERR_ACCESS_DENIED`, as the platforms report a refused navigation. What has no caller
  to answer (the status bar, a canvas image) only logs. Rust components' calls keep their Rust types: the core's
  checks answer them as the system would with nothing there (an empty clipboard, no picked files, `open_url` `false`)
  and an `Err` with the message for `fetch`.
  `asset:` URIs are always allowed. Host checks take the host after the last `@` (`https://ok.com@evil.io` is evil.io).
  A URL that parsers read differently (`access::read_url`: a backslash before the query, which WHATWG's parser, the
  web views', ends the host at and Foundation's `NSURL` keeps in the user info; an ASCII control character; a host
  with percent-encoding or a WHATWG forbidden host code point) names no one host, port or path: only a grant of every
  host with no port or path covers it (`*`, or no `capabilities`), and `parse_url` gives `None` for it.
- **System APIs**: `process` (desktops only) and `fs/promises` (every native OS and the browser's OPFS: the only
  process and file APIs) check the intersection of the declaration and the optional host grant in Rust. Process commands match exactly: a grant for `codex` grants that
  command, while `/usr/bin/codex` requires its own entry. The runtime launches the executable directly with an
  argument array, in the app data directory or a `cwd` within an `fs.write` root, with a cleared environment
  refilled from the host's `PATH`, `HOME`, `USERPROFILE`, `SystemRoot`, `TEMP`, `TMP`, `TMPDIR`, `LANG`, `LC_*`, `APPDATA`, `LOCALAPPDATA`, `PATHEXT`, `ComSpec`, `ProgramFiles`
  and the names `process.env` grants (`nsh_core::runtime::process`). A child leads its own process group; its exit is noticed
  without reaping it (`waitid(WNOWAIT)` on Linux, a kqueue `NOTE_EXIT` on Apple platforms), so the group is only
  signalled while the leader's pid is still taken. VM teardown sends every child SIGKILL before joining any
  supervisor. On Windows a child starts suspended, runs once it is in a job object of its own
  (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), and ending it terminates the job, so everything it started ends with it;
  pipe threads still blocked at teardown have their I/O cancelled (`CancelSynchronousIo`). Filesystem checks
  work on the path's text (`.` and `..` resolved as written) against each granted root in both its written and its
  canonical form (the nearest existing ancestor canonicalized once per VM, `Roots` in `sys.locals`), so the call
  does no disk work on the engine thread; a path reaching a root through an outside symlink is refused. The
  operation then runs off the engine thread in the granted root, opened (on Unix component by component with
  `O_NOFOLLOW` from `/`, ancestors for search only) as a cap-std `Dir`, so no symlink leads it outside; a write
  creates a root that does not exist yet, a read finds nothing in it. Operations on links (`lstat`, `readlink`,
  `exists`, `unlink`, `rename`, `rmdir`) act on the last component itself. Files are opened non-blocking and must be regular files. One VM has at most 1024 operations and
  64 MiB of file data in flight (`nsh_core::runtime::fs`, counted in the VM's `Quotas`). `${dataDir}`, `${pluginDir}`,
  `${homeDir}` and `${cacheDir}` are resolved from trusted host configuration; `${cacheDir}` is the
  directory `nsh_core::cache_dir()` reports, and is unconfigured (so grants nothing) where the app keeps no disk cache:
  the web, or disk caching off. On Windows the root `/` stands for every local drive (`access::fs_roots`, expanded
  where roots are walked, not in the signed manifest). Relative roots are anchored at the host plugin
  directory; an unconfigured anchor grants nothing. Read and write grants are separate. Environment visibility
  uses the default metadata-name list in `default-env` (language, time zone, terminal and desktop kind only: no
  identity, paths or proxies, which can carry credentials), plus explicit `process.env` names (matched exactly, ignoring case only on Windows)
  allowed by both policies. `process.exit` requests a host handler and never exits the embedding process itself.
  The engine forwards a granted request as the platform app-close command, closing its surface or standalone window.
- **Embedding limits**: `NshAppView.limits` (`NshLimits`) / `NshView.setLimits` (heap MB, stack KB, load / call
  budgets, node quota; unset / 0 keeps a default; both through `HostLimits`, as `--limits` is), from the next load;
  on macOS, Windows, Linux and GPUI `AppOptions::limits` / `AppView::set_limits` (a whole `Limits`), likewise from
  the next load. nsh's own Android activities run apps on their own (`NshView.useStandaloneLimits`, package-private).

Implementation: `crates/nsh-js/src/sandbox.rs` (limits, budgets, hardening), `crates/nsh-core/src/access.rs`
(capabilities), `crates/nsh-engine/src/access.rs` (`fetch` and redirects).

Standard networking: global `fetch` keeps engine checks and redirect handling. A `network.http` rule (`HttpGrant`,
one form) names a `host` pattern; every other key narrows it and is optional: `methods` (any), `schemes` / `scheme`
(any of `http`, `https`, `ws`, `wss`), `port` (any; a URL without one has its scheme's default), `paths` (exact,
without the query) and `pathPrefixes` / `pathPrefix` / `path_prefixes` (whole segments: `/v1` covers `/v1/x`, not
`/v10`; a prefix ending in `/` covers what follows). Without paths or prefixes a rule covers every path, so
`{host, methods}` means what it always did. Paths match the path WHATWG's parser (the `url` crate) sends, and what
loads is what was checked: `Access::http_url` (the engine's requests) and `Access::media_url` (every media source; the
core writes the result back over it) return the checked URL's serialization. For media, `//` and relative paths take
the bundle's base URL (the page's on the web) and are refused without one; `asset:` paths stay inside the app's files
(`access::is_inside_assets`, shared with `fetch`); a local file (`file:`, or with no base an absolute path) is read
under `capabilities.fs.read` (`MediaFiles`: held to the roots by its text, then resolved on every check, since the
platforms' loaders open what they get); a source that platforms read differently is granted only by `*` (#979). The
spellings of a key are merged and may appear together (gpui-shell's
`scheme` and `path_prefixes` read as they are); rules serialize in one form (`schemes`, `pathPrefixes`). What cannot
match is a parse error rather than a silent grant of nothing: a scheme outside the four, port 0, a path without a
leading `/`, with `*`, `?` or `#`, or with a `.` or `..` segment, a method that is not a token. A rule's paths are kept
as requests send them (`path_as_sent`: WHATWG's serialization, `/my photos` → `/my%20photos`). WebSockets (the
global and the `websocket` module) go through `Access::allows_websocket`: a handshake is an HTTP GET, so `ws` / `wss`
are checked as GETs over `http` / `https` (or under their own scheme, for rules listing `ws` / `wss`), on the parsed
URL the handshake then connects
to, before DNS; redirects are rejected; both APIs share one cap of 32 per VM (the `Quotas` kind `runtime::WEBSOCKETS`). A
`websocket` connection's unread messages are bounded by back pressure: it stops reading from the network while 8
messages or 8 MiB wait (`runtime/websocket.rs`), so the native memory one keeps stays under 16 MiB. Raw TCP
`net.connect({ host, port })` requires an exact `network.sockets` entry (`"host:port"`, no patterns, port 1 to 65535): a socket
bypasses every HTTP rule, so neither `hosts` nor `http` grants imply one, and `Capabilities::all()` (apps without a
declaration) has none. Sockets are capped at 32 per VM (the call's `System` quotas) and 4 MiB of pending writes each;
`close()` ends pending reads and writes. `zlib` decompression output is capped at 64 MiB or the heap limit if
smaller (`standard/zlib.rs` wraps LLRT's module and clamps `maxOutputLength`), and `Buffer.alloc`,
`allocUnsafe`, `allocUnsafeSlow` and `crypto.randomBytes` refuse a size past the heap limit (1 GiB without one) with a
`RangeError` (`standard/bounds.rs`; Rust's allocator would abort the process); `allocUnsafe` memory is zeroed. LLRT's
buffers are native memory the heap limit does not count, so these bound one call, not a VM's total. `fs/promises`, `process` and `net` check the call's `System` (the VM's `Access`, data directory,
`TrustedPaths`) in Rust before any work starts, and count their limits in its quotas. A call they refuse fails with
`JsError::access_denied` (`ERR_ACCESS_DENIED`, `permission` the capability's key, `resource` the path, command or
`"host:port"`), as `websocket`'s does (`resource` the URL): promise functions reject with it, `spawn` and `exit` throw it;
a used-up quota is `ERR_NSH_QUOTA_EXCEEDED`. The global `WebSocket` reports a URL not granted as a browser reports a
refused connection: `error`, then `close` (1006), after the constructor returns. The standard catalog is
eleven bare specifiers and nothing else: `node:` prefixes and other Node modules (`fs`, `child_process`,
`events`, ...) do not import, so no module reaches files, processes or sockets around these checks. See
`website/modules/standard-modules.md` for the public surface.

Opening URLs (`openUrl` of `nsh`, `TextView`'s `links="open"`; `nsh_core::open_url`) is checked in Rust
twice before anything leaves the app: the URL (`check_url`: absolute, at most 16 KiB, no whitespace or control
characters, never `javascript:`, `vbscript:`, `data:`, `blob:`, `file:`, `about:` or `asset:`, which run code or
reach the app's own data rather than another app, and no scheme of one letter, which is a Windows path (`C:/…`)
that `ShellExecuteW` would run as the program or script it names; a web address needs a host) and the `openUrl` capability
(`Capabilities::open_url`: `true`, every scheme, or `{ "schemes": [...] }`; `Access::allows_open_url`), in the
module's call (its promise rejects: a `TypeError` for the URL, `ERR_ACCESS_DENIED` for the capability) and again in
the core for Rust callers (`false`, logged once). The embedding app's URL
handler sees only URLs that passed both (`embedding.md` "The host channel").

The system's file dialogs and file manager for local paths (`nsh_core::file_dialog`: `FileDialog`,
`open_path`, `reveal_path`, `move_to_trash`) are no gate for Rust callers: they are native code that reaches the
filesystem anyway, and no capability gates them. The dialogs give only what the user chose; the core refuses relative
paths before the platform sees them. Their JS face, `nsh/desktop`'s `openPath`, `revealPath`, `moveToTrash` and
`FileDialog` (`runtime/desktop_files.rs`), checks a capability in its module call, as `openUrl` does: `fs.read`
for opening and revealing, `fs.write` for the trash (it removes), `picker` for `FileDialog` (whose confirmed open paths
grant run-scoped read access and whose confirmed save path grants run-scoped write and read access to that exact file,
still bounded by any host grant).

`nsh`'s native SDK transport (`embedding.md` "The host channel") checks `capabilities.host` for calls and
posts before invoking embedding code, using the same name rules and grants as the platform transport. Its bounds are checked in Rust (`nsh_core::host_channel`, `nsh-js` `host_channel.rs`): event names of 1 to 256 bytes,
data as `protocol::to_json` bounds it (64 levels, 2^20 entries), 1024 calls waiting for answers per VM (one more
rejects with `ERR_NSH_QUOTA_EXCEEDED`) and 256 events kept for listeners not there yet (the oldest dropped), in the VM and in the channel while no
app runs.
