---
title: Web
description: Build web apps in TSX or Rust with Native Shell components rendered as HTML and CSS, develop in the browser, and publish to any static host or CDN.
order: 80
group: platforms
demo: counter
---

# Web

Build web apps with Native Shell using the same components, styles and application logic as on native platforms. NSH renders the interface as HTML elements and CSS: text, images, inputs, scrolling, visual styles and interactions use the browser's DOM and web APIs.

`nsh package --target web` publishes the app as a static site for any web server or CDN ([Publish an app](#publish-an-app)), and `nsh run --target web` runs it in the browser while you edit it ([Develop in the browser](#develop-in-the-browser)). Every live demo on this site uses this web backend.

Published TSX apps use the browser JavaScript engine. Packaging links each app its own runtime, holding only the `nsh/base` components and standard modules the app imports: an app built from the core components downloads about 1.2 MB of code with Brotli. Syntax highlighting data loads when code is first highlighted.

## What runs where

The page is built from HTML elements styled with CSS. NSH turns component updates into batches of DOM changes, while the browser displays the interface and handles scrolling, text selection and input. WebAssembly hosts the shared Rust engine for component state, layout and updates: with a Rust app's crate compiled in, or alongside the browser's JavaScript engine, which runs a TSX app's code as ES modules: published apps, the dev server's page, this site's demos and the playground alike.

On every native platform the engine has its own thread and hands one `MountBatch` per commit to the main thread. A browser page has one thread, so the web build drives the same engine step by step from the page's event loop (`nsh_engine::LocalEngine`):

```text
pointer / keyboard / scroll events ─┐
setTimeout (the engine's deadline) ─┼─▶ nsh.wasm: engine turn (Rust or JS, core, layout) ─▶ one JSON batch ─▶ nsh.js: DOM
requestAnimationFrame ──────────────┘                                                 ▲
                                                          native animation outputs ───┘
```

- **Layout is the core's.** Every view is an absolutely positioned element at the frame Taffy computed, so flexbox, grid, `aspectRatio` and percentages behave exactly as on devices. The browser's own layout is not involved.
- **Styles are turned into CSS in Rust.** Background, borders, radii, shadows (`boxShadow`, `textShadow`), gradients, filters, `backdropFilter`, transforms, `transformOrigin`, `outline`, `mixBlendMode`, transitions and the built-in keyframe animations become CSS properties. Tailwind classes, `active:`, `hover:` and `focus:` states and `dark:` all resolve natively, as they do on devices.
- **Text is laid out in Rust** with font measurements from the browser (`CanvasRenderingContext2D.measureText`) and drawn run by run at the positions the layout chose, so what was measured is what is drawn. Lines break after spaces, around CJK characters and at `\n`; `numberOfLines` truncates with an ellipsis.
- **Native animations run in Rust** on `requestAnimationFrame`: `Animated` timing, spring and decay, `interpolate`, animated values bound to `opacity`, `translate`, `rotate`, `scale`, the steps of `transform` and `backgroundColor`, drags bound with `pan`, scroll-linked values and canvas arguments. JS is not involved per frame, as on devices. `LayoutAnimation`, style transitions, the `animate-*` keyframes and screen transitions move as on the desktop backends, and `prefers-reduced-motion` turns them off (screens fade).
- **Input:** presses with `activeStyle` / `active:` feedback and long presses, the responder system (`onTouch*`, `PanResponder`), native drags and two-finger pinch and rotation, scroll views (the browser's scrolling), pull to refresh, zooming scroll views (pinch, ctrl+wheel and touchpad pinches, `zoomTo`), `<Input>` with controlled values, focus and submit, `Canvas`, `NavStack` and `NavPage` with the page's `header`, `Dialog`.
- **System UI is drawn in the page:** `AlertDialog` looks like the desktop backends' dialogs on desktop browsers and like iOS's on phones (with the `desktop` idiom, see below). Custom fonts are measured again once the browser has loaded them, and an app waits for the fonts it imports before its first frame shows.
- **Dialogs** are a layer over the whole app that shows the app's popup and backdrop, as on the desktop backends. Escape, the browser's back button and a press on the backdrop close them (`closeOnEscape`, `closeOnBackdropPress`), and `animation`, `onOpen`, `onClose`, `onCancel` and `onOpenChange` work as on devices. A page that [embeds the app](#embed-it-in-a-page) in part of its layout can show dialogs and alerts over the whole browser window instead (`dialogs: "viewport"`), as iOS and Android show them over the whole screen.

## Keyboard, mouse and touch

Published apps behave as desktop apps in desktop browsers and as phone apps in phone browsers:

- **Wheels and touchpads** scroll the innermost scroll view along their axis that can still move (a vertical wheel scrolls a horizontal list when nothing vertical can), and stay on it until the scroll ends; where the browser would scroll that same view it does, with its own smooth wheel and the touchpad's momentum, so a mouse feels as on any page; paging and snapping views move one page per scroll. Ctrl + wheel and touchpad pinches pinch views with native pinch values instead of zooming the page. Dragging with the mouse does not scroll, as on the desktop platforms: mouse drags go to pans, the responder system and text selection. Scroll views report `onScrollDragStart` / `onScrollDragEnd`, `onMomentumStart` / `End` and `onScrollEnd` as on the desktop platforms.
- **Keyboard**: Tab and Shift+Tab move between pressables and inputs (the app's `focus-visible:` styles show the keyboard focus); Return presses the focused pressable, Space presses it when released; arrows, Page Up / Page Down, Space, Home and End scroll the scroll view around the focus or under the mouse; Escape in a field of a dialog closes the dialog, in any other field leaves it; else Escape closes the dialog, then goes back. `keymap` shortcuts work in the browser, matched on the spot (`mod` is Command in Safari and Chrome on a Mac, Control elsewhere).
- **Going back**: Escape, Alt+Left (Cmd+[ or Cmd+Left on a Mac) and the mouse's back button close the newest dialog or pop the innermost shown stack (a stack in a tab that is not selected keeps its pages), as the Android back button does; `popOnBack` and `onBackPress` work as there. When the app is the whole page, every page pushed on a shown stack and every open dialog is a browser history entry, so the browser's back button goes back in the app. `nsh.json` `web.history` decides it for the packaged page and the dev server's: `false` keeps the browser's history to the page's own entries, `true` adds the app's in an iframe too.
- **Addresses**: when the app is the whole page, [`UrlScheme.setUrl(url)`](../modules/nsh.md#urlscheme) sets the address of the current history entry, resolved against the page's address (or the site's `web.base`), and `UrlScheme.url()` reads it. The browser's back button goes back in the app: the stack's pages go back and the address becomes the entry's. An address the user types (a `#fragment`) is an entry of the app's at the pages shown, and a back or forward to an entry of the same pages tells the app the entry's address with [`UrlScheme.on("change")`](../modules/nsh.md#urlschemeonchange). `setUrl(url, { history: "push" })` makes such an entry for an address of the app's own, a tab or a filter.
- **Touch**: only scroll views pan; the page itself never scrolls, zooms or pulls to refresh under the app, and taps have no delay. In an iframe, or in a player a page makes with `embedded: true` ([Embed it in a page](#embed-it-in-a-page)), swipes the app does not take scroll the embedding page. Drags on views with native pans, pinches and the responder system are the app's.
- **Accessibility**: `role`, `accessibilityLabel`, `accessibilityHint`, `accessibilityDescription`, `accessibilityState`, `accessibilityValue`, `accessibilityLiveRegion` and `accessibilityElementsHidden` become ARIA; `announce` speaks through a live region and `setAccessibilityFocus` moves the focus there (an input's into its field), or, while the user types in a field, reads the view out and leaves the focus in the field. Views under a dialog or alert are inert.
- **Selection and menus**: in desktop browsers text is selectable by default, as on a web page, except inside interactive elements (views with press or touch handlers: buttons, pressable rows, tabs) and text with `userSelect: "none"` or `select-none`; dragging the mouse over it selects it, Ctrl/Cmd+C copies it line by line and Ctrl/Cmd+A selects all of the text the selection is in. In phone and tablet browsers only text with `userSelect: "text"` is selectable, as in native apps. A right click opens the browser's context menu by default. A view can show its own menu with `onContextMenu`.


## Apps with Rust components

An app written in Rust ([Building with Rust](./rust.md)) publishes and runs in the browser from its directory:

```sh
nsh package --target web           # .nsh/out/<Name>/: the app's own nsh.wasm, with its crate
nsh run --target web               # the dev server's page; editing the Rust code builds it again
```

When `nsh.json` names the app's root component (`"root"`), the page is the app's Rust and NSH's page script, and
nothing else: `nsh.wasm` holds the engine, the components and the app's crate, the site has no
`app.js`, and the page mounts the root as soon as the runtime and the fonts are in. The whole Rust
gallery is 3.3 MB (1.06 MB gzipped, 0.75 MB with brotli), less than the runtime of TSX apps. Under its TSX entry
(`nsh package App.tsx --target web`), the same app runs as TSX apps do, on the browser's JavaScript engine, and imports the crate's
components and modules.

Either way the crate's assets (`assets!()`) are published with the app's, and its fonts load before the first frame.
During `nsh run --target web`, a change to the crate's Rust code builds the runtime again and the open page loads it by
itself; TSX edits stay hot updates. The development runtime builds incrementally, so a change to the crate is ready in
about a second; `nsh package` builds the published one optimized for size.

Rust code that runs on every platform, the web included, uses the engine's services: `fetch(url).await` makes
HTTP requests through the same network stack as JS's `fetch` (the browser's here, with its CORS rules); `timer`,
`set_timeout` and `set_interval` wait; and `nsh_core::time::Instant` and `nsh_core::time::unix_ms()` read the clock.
`background` and `blocking` run work on the native targets' threads.

The build needs the Rust target and a clang that compiles to WebAssembly, as the runtime's own build does:
`rustup target add wasm32-unknown-unknown`, plus `clang` and `llvm-ar` (on macOS, an LLVM toolchain such as
Homebrew's `llvm`, through `CC_wasm32_unknown_unknown` and `AR_wasm32_unknown_unknown`). On Windows, LLVM installed in
`C:\Program Files\LLVM\` is found without adding it to `PATH`.

### Browser APIs from Rust

A crate can call the browser's own APIs through [wasm-bindgen](https://wasm-bindgen.github.io/wasm-bindgen/) and
its `web-sys` and `js-sys` crates, behind `#[cfg(target_arch = "wasm32")]`: a WebSocket, `IndexedDB`, the
clipboard, any Web API, and JS of the crate's own (`#[wasm_bindgen(inline_js = …)]`, `module = "/js/…"`). When the
app's web runtime calls JS this way (including `JsValue` conversions), `nsh` runs the `wasm-bindgen` CLI on it and
ships its glue and the crate's JS next to the runtime, in development and in published sites alike. The CLI's version is the one of the `wasm-bindgen`
crate the runtime links, which `nsh` names: `cargo install wasm-bindgen-cli --version <version> --locked` installs it
(`NSH_WASM_BINDGEN` names a CLI elsewhere than on `PATH`). A runtime that links wasm-bindgen and calls no JS through
it (through a dependency's default features) builds as every other runtime does.

The crate names the APIs it uses as `web-sys` features, and pinning `wasm-bindgen` keeps its version, and so the
CLI's, the same from build to build:

```toml
[target.'cfg(target_arch = "wasm32")'.dependencies]
wasm-bindgen = "=0.2.129"
web-sys = { version = "0.3", features = ["WebSocket", "MessageEvent"] }
futures-channel = "0.3"
```

Pin it this way in the app's own crate. A crate published for other apps, such as an [nshm](./nshm.md), asks for
`0.2.129` without the `=`: an exact version there conflicts with any other version the app's lock already holds, and
Cargo then fails to select a version.

The browser's callbacks (a message arriving, a timer of the page's) wake the app's tasks, which run at once:

```rust
#[cfg(target_arch = "wasm32")]
async fn echo(url: &str, text: String) -> Result<String, String> {
    use wasm_bindgen::{JsCast, prelude::*};
    let ws = web_sys::WebSocket::new(url).map_err(|e| format!("{e:?}"))?;
    let (tx, rx) = futures_channel::oneshot::channel();
    let tx = std::cell::RefCell::new(Some(tx));
    let on_message = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
        if let (Some(tx), Some(data)) = (tx.borrow_mut().take(), e.data().as_string()) {
            let _ = tx.send(data);
        }
    });
    ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
    let open = ws.clone();
    let on_open = Closure::<dyn FnMut()>::new(move || {
        let _ = open.send_with_str(&text);
    });
    ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    on_open.forget();
    rx.await.map_err(|_| "closed".to_owned())
}
```

A crate's calls of browser APIs run with the page's own permissions, as a crate's native code runs with the app's
on the other platforms: the capabilities of `nsh.json` govern what goes through the engine (`fetch`, the app's JS),
and the browser's rules (CORS, the page's Content-Security-Policy) govern every request the page makes.

## Publish an app

```sh
# A Rust app, from its directory
nsh package --target web                   # .nsh/out/<Name>/: a static site
nsh package --target web --run             # and serve it on this machine (open the address it prints)

# A TSX app
nsh package App.tsx --target web
nsh package App.tsx --target web --run
```

`nsh package --target web` writes `.nsh/out/<Name>/` (`--out` for another directory), laid out like a frontend build: one
page and files named after their content.

| File | What it is |
|---|---|
| `index.html` | The app's page: its name as the title, the icons, the colors of its `appearance`, a loading indicator, and a message when the app cannot load or start |
| `manifest.webmanifest` | The name, id, icons and colors browsers install the app with |
| `nsh.<digest>.js` | The DOM runtime, minified (226 KB, 62 KB with brotli) |
| `nsh.<digest>.wasm` | The Rust engine, layout and components, plus a Rust app’s own crate. TSX runs in browser JavaScript; packaging links it with only the components and standard modules the app's first screen imports. |
| `nsh-<name>.<digest>.wasm` | Components, standard modules and shaders the app uses beyond its first screen: downloaded in the background after it shows |
| `<file>.br`, `<file>.gz` | Each file compressed ahead of time, for hosts that send precompressed files |
| `nsh-syntaxes.<digest>.bin` | The syntaxes code is highlighted with (bat's set: 0.92 MB, 0.8 MB with brotli), downloaded the first time a code block, an `Editor` or a `DiffView` shows code in a language |
| `nsh-bindgen.<digest>.js` | The wasm-bindgen glue of an app whose crates call [browser APIs from Rust](#browser-apis-from-rust), minified |
| `snippets.<digest>/<crate>-<hash>/…` | The JS of those crates that the glue imports (`inline_js`, `module = "/js/…"`), under the paths wasm-bindgen gives it |
| `app.<digest>.js` | The compiled TSX entry as an ES module, loaded by the browser. |
| `host.<digest>.js` | The page's host, `nsh.json` `web.host` ([the host's functions](#the-hosts-functions)) |
| `<name>.<digest>.js` | ES modules loaded on demand by `import()`. |
| `assets/<path>.<digest>.<ext>` | Every asset the app imports, loaded from its URL when it is used (fonts before the code that registers them runs, as text is measured with them: before the app starts, or with the chunk that imports them) |
| `icons/<size>.<digest>.png` | The icon of `nsh.json` at 32 (favicon), 180 (`apple-touch-icon`), 192 and 512 pixels |

`<digest>` is the start of the SHA-256 of the file's content: a file's name changes exactly when its content does, so a
new release changes only `index.html` and the files that really changed. By default everything uses relative URLs,
so the site works from any directory of any host (`https://example.com/apps/counter/`). The page resolves them once
as it starts, so the files still load after the app moves the address to another path.

To serve the files from a CDN while the page is served at the app's own address, give the CDN's URL with
`--asset-url`: the page names each of its files under it, and the page's `connect-src` allows its origin; the CDN
answers with `Access-Control-Allow-Origin`, as the page loads modules and fetches from it. `index.html` and
`manifest.webmanifest`, whose names carry no digest, stay at the page's address, which keeps resolving the app's own
relative URLs (the manifest is named relatively, as without the flag: at a deeper path `web.base`, above, resolves it
at the site's path). As the files' names are then whole URLs,
they load the same at every path the page opens at (`/debugger/logs/3`):

```sh
nsh package --target web --asset-url https://cdn.example.com/debugger/
```

An app that is opened at its own paths ([links into the app](#links-into-the-app)) names the path its site is served
under in `nsh.json`:

```json
{ "web": { "base": "/apps/counter/" } }
```

The page then names its files under `/apps/counter/`, the app's relative URLs resolve against it, and the page loads
at `https://example.com/apps/counter/sports/football` as at `https://example.com/apps/counter/`. `"base": "/"` is a site at the host's root. `nsh package --target web --run` serves
the site under that path. The path's segments are ASCII letters, digits, `-`, `.`, `_` and `~`, with other characters
percent-encoded as browsers send them (`/%E5%BA%94%E7%94%A8/` for `/应用/`).

### Supported browsers

Published apps need Safari 16.4 (iOS and iPadOS 16.4), Chrome and Edge 97, or Firefox 108 and later. The page loads
its modules through an import map and uses JavaScript built-ins of those releases (`Object.hasOwn`,
`Array.prototype.findLastIndex`, `OffscreenCanvas`); earlier browsers, such as iOS 15 Safari or the WebViews of
older Android releases, show a blank page. NSH does not ship polyfills for them, so modern browsers download nothing
extra.

### Runtime size

Packaging links each app its own `nsh.<digest>.wasm`, holding the engine and the `nsh/base` components, standard
modules and shaders the app's first screen imports. What the app's other screens import is downloaded in the
background once the first screen shows. An app whose crates call [browser APIs from Rust](#browser-apis-from-rust)
gets the whole runtime, its crates included, in its `nsh.<digest>.wasm`. Measured with `nsh package --target web`
(MB = 10^6 bytes):

| App | Uses | `nsh.<digest>.wasm` | gzip | Brotli |
|---|---|---|---|---|
| `examples/counter` | The core components | 4.45 MB | 1.53 MB | 1.13 MB |
| `examples/gallery` | Every component, `zlib` and shaders | 6.03 MB | 1.93 MB | 1.41 MB |

#### One runtime for several apps

Several apps on one site can share one runtime. Package each of them with `--shared-runtime` (web only; other targets ignore it):

```sh
nsh package --target web --shared-runtime --asset-url https://cdn.example.com/nsh/
```

`nsh.<digest>.wasm` then holds only the engine, and each `nsh/base` part, standard module and shader is a side
module of its own (`nsh-<part>.<digest>.wasm`). These files are the same for every app packaged with the same
version of NSH, wherever and in whatever order they are packaged, so each app can be built in its own CI job.
Serve them from one place (`--asset-url`) and the browser downloads them once for the whole site.

Without the flag each app gets its own runtime, trimmed to what it uses, which is smaller for a site with one app.
An app with Rust components of its own has its own runtime, and `--shared-runtime` fails for it.

An app's own Rust UI set is linked the same way, component by component
([Only the components the app imports](./rust.md#only-the-components-the-app-imports)): the components the first screen
imports are in `nsh.<digest>.wasm`, and those only other screens import come with them. The rest of the set is in
`nsh.<digest>.wasm` when the first screen imports the set; when only screens loaded later import it, it comes with
those screens.

### Deploy it

Upload the directory to any static host: an object store behind a CDN, Cloudflare Pages, Netlify, GitHub Pages,
nginx. Two rules make it load fast and update reliably:

| Files | `Cache-Control` |
|---|---|
| `index.html`, `manifest.webmanifest` | `no-cache` (revalidated on every load, so a release shows at once) |
| everything else | `public, max-age=31536000, immutable` |

Serve `.wasm` as `application/wasm` (browsers then compile it while it downloads), and send the precompressed
copies to browsers that accept them: nginx's `brotli_static on; gzip_static on;`, Caddy's `file_server {
precompressed br gzip }`, or a CDN that compresses with Brotli. With Brotli the runtime is about a quarter smaller
than with gzip. `nsh package --target web --run` serves the site this way on `http://127.0.0.1:4173/`.

#### Links into the app

An app whose own paths show in the address bar (`https://example.com/sports/football`) is a single-page app: a link to
one of those paths, or a reload there, loads `index.html`, and the app shows the page the path names. The host rewrites
such requests to `index.html`: a `GET` whose path has no file extension in its last segment and whose `Accept` header
asks for `text/html`. Files keep their own URLs and the app's own requests (`fetch` accepts `*/*`) get the host's
answer. `nsh package --target web --run` and the dev server (`nsh run --target web`) follow this rule; on a host:

| Host | The rewrite |
|---|---|
| nginx | `location / { try_files $uri /index.html; }` |
| Netlify | `/*  /index.html  200` in `_redirects` (files that exist are served as they are) |
| Cloudflare Pages | built in for a site without a top-level `404.html` |
| GitHub Pages | a copy of `index.html` as `404.html` |

At a path with several segments (`/sports/football`), the page loads its files from the site's own path when
`nsh.json` names it (`web.base`, above); the dev server's page loads them from `/`.

An app published for the web runs like a packaged native app: as a release, with the capabilities its `nsh.json` declares
([Sandbox and capabilities](./sandbox-and-capabilities.md)), a TSX app on the browser's JavaScript engine. When they restrict `network`, the page also carries a
Content-Security-Policy `connect-src` with the declared hosts (and the page's own origin, and the origin of `--asset-url`), so the browser itself
refuses requests and redirect hops to any other host. An error that keeps it from starting is shown on the page;
later errors go to the browser's console.

#### Under a strict content policy

The page has no inline code or styles: its scripts, its styles and the app's modules are files of the site, and the
runtime adds its own rules as style sheets it builds in place. The images the runtime makes itself (in-memory
images, an `svg()` in its text color, a clipboard image) are `blob:` and `data:` URLs, which `img-src` allows. A server
that sends a strict policy such as

```text
default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' blob: data:; base-uri 'none'
```

serves it as it is, and `nsh package` prints what it needs:

```text
✓ Packaged .nsh/out/Sports, 5.1 MB
  under a Content-Security-Policy it needs script-src 'self' 'wasm-unsafe-eval'; img-src 'self' blob: data:
```

With `web.base` the page names its files by absolute paths and gives the runtime the site's base itself, with no
`<base href>`, so under `base-uri 'none'` the app loads at every one of its paths. A TSX app that loads a native module whole (`import * as base from "nsh/base"` passed on as a value,
`import(name)`) has its modules linked as it starts, which needs `'unsafe-inline' blob:`; `nsh package` says so. A web
view's bridge (`window.nsh.postMessage`) is a file too; scripts in the web view's own `html` and its
`injectedJavaScript*` are inline, the app's to allow, and `injectJavaScript` needs `'unsafe-eval'`.

### Embed it with an iframe

There is no embedding API on the web: embed the published app with an `<iframe>`. Its size is the app's window:

```html
<iframe src="https://apps.example.com/counter/" title="Counter"
        style="width: 390px; height: 844px; border: 0"></iframe>
```

## Develop in the browser

```sh
nsh run --target web               # a Rust app, from its directory
nsh run App.tsx --target web       # a TSX app
```

starts the dev server and prints its page's address, `http://127.0.0.1:8790/`: open it in any browser. The page is a development host
like the others: it runs each build of the app, shows build errors and runtime errors over the app, and sends the app's
logs to the terminal. Its tab shows the app's `icon` from `nsh.json`. A change to a Rust app's crate builds its runtime again and the open page loads it by itself;
TSX edits are applied in place (hot updates). Phones on the same network open the
address `nsh run` prints under it (`on this network: http://192.168.…:8790/`). `nsh dev` serves the same page once the
web runtime is there (in the distribution, always).

### Your own API server

The page comes from the dev server, so a relative `fetch("/api/…")` reaches the dev server, which answers `404`. A
published app usually reaches its API at the site's own origin, with relative URLs and the cookies the browser sends
there (see [Networking](#networking)). To develop the same way, put a reverse proxy in front of the dev server that sends
the API's paths to your backend and everything else to the dev server, start the dev server on a fixed port, and open the
proxy's address instead of the dev server's. With [Caddy](https://caddyserver.com):

```sh
nsh run App.tsx --target web --port 8790
caddy run --config Caddyfile --adapter caddyfile
```

```
http://127.0.0.1:8080 {
	reverse_proxy /api/* 127.0.0.1:3000   # your backend
	reverse_proxy 127.0.0.1:8790          # the dev server
}
```

Any reverse proxy works if it keeps the request's `Host` header and passes WebSocket upgrades through to the dev server:
the dev server only answers requests for an IP address or `localhost`, and takes its live-update WebSocket only from
pages whose `Origin` matches the `Host`. Caddy does both by default. The cookies your backend sets, `HttpOnly` ones
included, then belong to the proxy's origin and go with the app's later requests to it.

`nsh test --target web` opens the dev server's page directly, so tests do not pass through such a proxy: answer the
app's API requests with `open`'s [`network` routes](./testing-and-trace.md#stubbing-the-network) instead. A relative URL
resolves against the dev server's page there, so a route matches it with `*`: `"GET */api/items"`.

## Build the website's player

```sh
cargo xtask web                       # nsh.wasm, nsh.js, the player and website/demos/*.tsx
cargo xtask web --out target/play     # somewhere else
```

The output directory holds:

| File | What it is |
|---|---|
| `gallery/nsh.<digest>.wasm` | The gallery's runtime, linked for it by `nsh package` with what its first screen uses (about 6.0 MB, 1.9 MB gzipped); the components of its other screens, `zlib` and shaders are side modules beside it |
| `gallery/nsh-syntaxes.<digest>.bin` | The syntaxes the runtime highlights code with, fetched the first time a demo shows code in a language |
| `nsh-playground.wasm` | The same plus NSH's TSX compiler, for the [playground](#the-playground) (about 8 MB, 2.4 MB gzipped) |
| `gallery/nsh.<digest>.js` | The DOM runtime (minified): loads the wasm, applies batches, turns input into events |
| `index.html` | A player page: runs `demos/<name>.js` for `#<name>` |
| `nsh.wasm`, `nsh.js`, `browser/` | The runtime the player loads: the engine, the DOM runtime and the browser host's modules |
| `demos/<name>.js` | Each demo compiled by `nsh build --release`: an ES module |
| `gallery/` | The gallery app published with `nsh package --target web`, shown on the [Gallery](/gallery) page |

Serve the directory with any static server (it needs the `application/wasm` MIME type for streaming compilation) and open `index.html#counter`.

## The playground

The [Playground](/playground) edits and runs an app in the browser: the page compiles the TSX with NSH's own JSX compiler (built into `nsh-playground.wasm`, without rolldown) and runs it on the browser's JavaScript engine on every pause in typing. Every demo on this site has an **Edit in Playground** link, and **Share** puts the code in the link itself, so nothing is stored on a server.

The link carries the source code. Values from the running preview stay in that preview. For example, a counter written to start at zero starts at zero for the reader, even if you clicked it before sharing.

Opening a share link shows its code ahead of any draft in that browser. The draft stays available from the plain Playground URL until you edit the shared code.

A playground app is one module: it imports NSH's modules (`nsh` and `nsh/*`) but no other files or packages. `console.log` output and errors appear below the phone.

The compiler is also a Rust function, `nsh_bundler::compile_module(name, source, ui_sets)`, available without the crate's `bundle` feature.

## Embed it in a page

A Rust app is embedded as its published site, in an [iframe](#embed-it-with-an-iframe). For TSX, `nsh.js` is an ES
module. `createPlayer` loads the runtime into a container; `runModule(url)` starts a bundle that `nsh build` writes
(`bundle.js`, an ES module) on the browser's JavaScript engine, in a realm of the app's own, replacing what ran. It
returns a promise that resolves once the module has loaded and rejects with the error that stopped it, which the
player also reports (`onError`):

```js
import { createPlayer } from "./nsh.js";

const player = await createPlayer(document.querySelector("#phone"), {
  wasm: "./nsh.wasm",
  assetBase: "./assets/",   // where `asset:/…` URIs (image imports) are served from
  // dark: true,            // force an appearance; otherwise it follows the system
  // idiom: "phone",        // force "phone", "pad" or "desktop"; otherwise the pointer and the size decide
  // history: false,        // pages and dialogs as browser history entries; by default only when the app is the page, not in an iframe
  // dialogs: "viewport",   // Dialog, Sheet and AlertDialog over the whole browser window; by default over the container
  // overlays: "viewport",  // popovers, menus, tooltips and other anchored overlays over the whole browser window; by default inside the container
  // embedded: true,        // swipes the app does not take scroll the page; by default only in an iframe
  // uiScale: 1.25,         // the page's interface zoom over the app (0.5 to 3); 1 by default
});
await player.runModule(new URL("./bundle.js", location.href).href);
```

`assets` (a map from `asset:/` paths to URLs) replaces `assetBase`, `readAsset(uri)` returns the bytes of an asset the engine needs at once (a font) or `null`, `data` maps the files the runtime fetches when it first needs them to their URLs (`syntaxes`: `nsh-syntaxes.<digest>.bin`; by default `nsh-<name>.bin` next to `nsh.js`), and `glue` is the URL of the wasm-bindgen glue of a runtime whose crates call [browser APIs from Rust](#browser-apis-from-rust) (`nsh-bindgen.<digest>.js`), which the player loads with the runtime; `player.runModule(url, { capabilities, appId })` runs the app under the capabilities it declares (its `capabilities.json`) and keeps its storage under its `nsh.json` id (without one, under the page's path). Relative URLs, in these options and the app's images alike, resolve against the page's URL as the player is made, or `baseURL`, the site's base, when given (`player.baseURL`), so they still load after the page moves the address to another directory. The page `nsh package --target web` writes uses all of them.

`runModule(url, { chunks })` also takes where the chunks of a [split bundle](#split-bundles) are, and `runModule(url, { params })` the app's `host.params`: a JSON object the page already has for the app, such as the data of its first screen. The page `nsh package --target web` writes passes the JSON of a `<script type="application/json" id="nsh-params">` element when the page has one, so a server that serves the page can hand the app its data with it and the app shows it without asking for it again. The parameters go together with the page's [host](#the-hosts-functions): the app's `host.call` still reaches `createPlayer`'s `host`.

`player.runSource(code, { name, sourceMap, capabilities, appId })` runs an ES module given as source text, with the same options. With `nsh-playground.wasm`, `player.compileAndRun(tsx, name, options)` compiles TSX first, runs it with `runSource`'s options and resolves to the compile error, or `null`; `player.compile(tsx)` returns `{ code }` or `{ error }`.

The container's size is the app's window (`windowSize()`); resizing the container resizes the app. `player.setDark(true)` switches the appearance at run time, which apps observe through `colorScheme()` and `dark:` classes, and `player.setUiScale(1.25)` the [interface zoom](./device-and-environment.md#interface-zoom).

The app's lifecycle is the page's. An app that listens to quit requests (`Application.on("quitRequest")`,
[Quitting](../modules/nsh-desktop.md#quitting)) is asked as the user leaves the page it is embedded in, and the browser
may ask the user whether to leave; its `quit` listeners run as the page goes. A page that keeps leaving to itself runs
the app under capabilities without `"application": true` (`runModule(url, { capabilities })`): the user then leaves
without the app being asked, and its `quit` listeners still run as the page goes.

Dialogs and alerts cover the container. With `dialogs: "viewport"` they cover the whole browser window, as a page's own modal dialogs do, while the app keeps the container as its window: a `Dialog` lays out at the window's size and safe area and slides in from its bottom edge, its backdrop covers the whole page, and the mouse wheel over it leaves the page in place. The dialog shows in the browser's top layer (Chrome 114, Safari 17, Firefox 125 and later), so it is above the rest of the page wherever the container is; in earlier browsers it covers the container.

Popovers, menus, tooltips, a `Select`'s or a `Combobox`'s list, an editor's suggestions and every other overlay placed against an anchor (`<Overlay anchor>`) show inside the container. A page that gives the app a small part of its layout, such as a post composer 250 pixels high whose topic picker is 360 pixels high, sets `overlays: "viewport"`: they then show over the whole browser window, where the container would cut them off. They are placed and flipped by the window's edges and safe area rather than the container's, stay next to their anchor as the page scrolls or moves the container, and a press anywhere on the page outside them closes them as a press in the app does. Presses, the keyboard focus and Escape on them work as before, and dialogs over the window stay above them, so a page that sets `overlays: "viewport"` sets `dialogs: "viewport"` too. They show in the browser's top layer (Chrome 114, Safari 17, Firefox 125 and later); in earlier browsers they stay inside the container. Overlays without an anchor, such as a `fixed` view or a sheet's backdrop, stay in the container.

When the app is the whole page, only its scroll views pan. The page under it never scrolls, zooms or pulls to refresh. A page that shows the app in one part of itself, such as a card in an article, sets `embedded: true`. A player in an iframe is embedded by default. In an embedded player, a swipe over a button or another view that does not scroll scrolls the page, and the page keeps its own overscroll. Presses and the app's own scroll views work as before. With `embedded: false`, a player in an iframe keeps every swipe to itself. `embedded` leaves `history` as it is, so a page that embeds the app in part of itself usually sets `history: false` too.


`Sheet` follows the same presentation setting as `Dialog` and `AlertDialog`. In a same-origin iframe,
viewport presentation automatically covers the outer page, while the app keeps its original layout size.
The iframe returns to its original position and size when the last popup closes; its engine and state stay alive.
The documentation demos enable this presentation.

For a cross-origin or sandboxed iframe, the embedding page registers the host before loading the player:

```js
import { hostPlayerFrame } from "./nsh.js";
const frame = document.querySelector("iframe");
const disconnect = hostPlayerFrame(frame);
frame.src = "https://apps.example.com/player.html"; // player uses dialogs: "viewport"
// When removing the embedding: disconnect();
```

The host accepts requests from this iframe's window, keeps the surrounding page inert and locks its scrolling
while a popup is visible, and restores both on close. Each cross-origin embedding boundary requires its host's
cooperation; without it, presentation remains within that document and the player reports a warning.

## The host's functions

On the web the page is the app's host: it answers [`host`](../modules/nsh.md#host)'s `host.call(name, args)`, takes its `host.post(name, args)` and sends the events `host.on` listens to. `createPlayer`'s `host` is an object whose `call(name, args)` returns the result, or a promise of it; a throw or a rejection rejects the app's call with the error's message. Its optional `post(name, args)` takes the app's posts; without one, a post goes to `call`. A post has no answer: its result, a throw or a rejection stays with the page. `player.hostEvent(event, payload)` sends an event with a JSON payload (a payload that is not JSON throws). With a `host`, `host.available()` is `true`.

```js
const player = await createPlayer(container, {
  wasm: "./nsh.wasm",
  host: {
    async call(name, args) {
      if (name === "user.info") return { name: "Ada" };
      throw new Error(`no host function ${name}`);
    },
    post(name, args) {
      if (name === "analytics") navigator.sendBeacon("/analytics", JSON.stringify(args));
    },
  },
});
player.hostEvent("theme", { dark: true });
```

A published app gets its host from `nsh.json`: `web.host` names a JS module in the app's directory, relative to `nsh.json`, that exports `createHost(player)`. `nsh package --target web` copies it into the site as `host.<digest>.js`, and the page runs `createHost` with the player before the app starts; what it returns (or resolves with) must have a `call` function, or the page shows that the app could not be loaded. The player `createHost` receives sends events from then on, and registers the page's [native components](./native-components.md#registering-on-the-web-javascript) (`player.registerComponent`):

```json
{
  "capabilities": {
    "host": ["user.*"]
  },
  "web": { "host": "./host.js", "connect": ["api.example.com"] }
}
```

```js
// host.js
const post = (url) => (args) =>
  fetch(url, { method: "POST", body: JSON.stringify(args) }).then((r) => r.json());

// The functions the app may call, by their exact names.
const functions = new Map([
  ["user.info", post("https://api.example.com/user/info")],
  ["user.settings", post("https://api.example.com/user/settings")],
]);

export async function createHost(player) {
  addEventListener("online", () => player.hostEvent("online", {}));
  return {
    call(name, args) {
      const f = functions.get(name);
      if (!f) throw new Error(`no host function ${name}`);
      return f(args);
    },
  };
}
```

The host looks each name up as it is in a table of its functions, as above, and keeps its URLs and paths its own: `capabilities.host` grants names by their beginning (`user.*`), so a name the host turned into a path could reach what the grant leaves out. The runtime passes on names of 1 to 128 characters from `A`–`Z`, `a`–`z`, `0`–`9`, `_`, `.`, `:` and `-`, without `..`, and rejects the call of any other name. A prefix grant ends with a separator (`bridge.*`): `bridge*` matches `bridgeAdmin` too.

Events sent before the app runs, such as from `createHost` itself, are delivered in order as soon as it starts, so the app's top-level `host.on` listeners receive them. An event sent before a listener registers is not replayed to it: an app reads the state it starts with through a call (`host.call("user.info")`) and follows its changes through events.

The host module runs in the app's page and shares its Content-Security-Policy: when the app's capabilities restrict `network`, the page's `connect-src` holds the page's origin, the origin of `--asset-url`, the hosts `capabilities.network` lists and the hosts `web.connect` lists. `web.connect` names the hosts the host module's own requests (`fetch`, `XMLHttpRequest`, `WebSocket`) reach, as patterns like those of `capabilities.network.hosts` (`api.example.com`, `*.example.com`, `"*"`), as `api.example.com` above; the app's own requests stay checked against its `capabilities`.

The module is copied as it is, so it imports other code by absolute URL. The app still needs its `host` [capability](./sandbox-and-capabilities.md) for each function it calls. `nsh run --target web` runs it on the development page, and `nsh test` runs the same module for every app its tests open, headless or in a browser (`--target web`), so the app and its host are tested together ([Testing](./testing-and-trace.md#the-pages-host)).

## The browser as a platform

`platform.os` is `"web"`. What kind of device the browser is on decides how the app behaves, as `platform.idiom`:

- `"desktop"`: a mouse (a fine pointer that hovers) and a container at least 600 points wide. `platform.desktop` is `true`, `platform.select` picks `desktop` and `desktop={{…}}` props apply.
- `"pad"`: a touch screen whose short side is at least 600 points; `"phone"` otherwise. These are mobile: `platform.select` picks `mobile`.

The idiom is decided when the app starts and stays the same while it runs, as on every platform; a narrow desktop window is still a desktop, laid out for its `windowSize()`. `web={{…}}` props, `platform.select({ web })` and `web:` classes apply in browsers only; `ios={{…}}`, `native` and `ios:` do not apply there.

The page reports the rest of the environment, and keeps it current:

| Value | From the browser |
|---|---|
| Locale (`Intl`'s default) | `navigator.languages[0]` |
| Time zone (`Date`'s local time, `Intl`'s default `timeZone`) | the browser's (`Intl.DateTimeFormat().resolvedOptions().timeZone`), daylight saving time included |
| The layout direction (`rtl:` / `ltr:`) | `<html dir>` when set, else the locale's script |
| `reduceMotion()` | `prefers-reduced-motion` |
| `fontScale()` | the root element's font size / 16 px (the browser's text size setting) |
| `pixelRatio()` | `devicePixelRatio` (it changes with zoom and screens) |
| `colorScheme()` | `prefers-color-scheme` |
| `accentColor()` | the `AccentColor` system color in light and dark, `null` where the browser has none |
| `safeArea()` | `env(safe-area-inset-*)` where it overlaps the container (`viewport-fit=cover` pages on phones) |
| `keyboardFrame()` | how much of the container the on-screen keyboard covers (`visualViewport`) |

`platform.version` is `"0.0"`, and `screenReaderEnabled()` stays `false` (browsers do not tell). The browser's bars around the page are the browser's; a page's [`statusBar`](../modules/nsh-base.md#status-bar) is for the phones.

## Networking

`fetch` (with streams, `AbortController` and `FormData`) and `<Image>` URLs go through the browser's own network stack, after NSH has checked the app's [capabilities](./sandbox-and-capabilities.md). Since the requests are the browser's, the browser's rules apply:

- **Relative URLs** in `fetch` (a string or a `URL`) and in the app's images, videos and sounds resolve against the page's URL as the app started, or against the site's `web.base` when it has one: a published app reaches its own API with `fetch("/api/items")`, and `<Image src="/photos/a.jpg" />` loads from its own server. A link's `href` and a web view's `url` resolve against the site's `web.base` too when it has one, and against the page's address otherwise. (Native platforms have no page, so they need absolute URLs.)
- **CORS.** A request to another origin than the page's only succeeds if that server allows the page's origin (`Access-Control-Allow-Origin`); otherwise `fetch` rejects with a network error. Only the response headers the server exposes are visible.
- **Cookies** (and HTTP authentication) are sent to the page's own origin only (`credentials: "same-origin"`), and headers browsers forbid (`Cookie`, `User-Agent`, `Host`, ...) are dropped.
- **Redirects** are followed by the browser. A redirected request that must not follow it fails: `redirect: "manual"` and `"error"`, and requests of an app whose capabilities restrict `network` (NSH checks every hop, and browsers do not reveal a redirect before following it).
- **Request bodies** that are a `ReadableStream` are collected first and sent in one piece; response bodies stream as they arrive.

## Split bundles

A web app does not need to download all of its code before the first screen shows. A Rust app splits along its
components ([Rust apps](#rust-apps)). `nsh package --target web` publishes TSX apps split, with each chunk as `<name>.<digest>.js` and the page mapping chunks to those files. To split a bundle yourself, `nsh build --split` puts the modules that `import()` loads into chunks of their own, next to `bundle.js`:

```sh
nsh build --release --split -o site/app
# bundle.js        the app up to its first screen
# Screen.js        import("./Screen") and what only it uses
# detail.js        what two chunks share, when they do (made by the bundler)
```

The first `import("./Screen")` downloads `Screen.js` and the chunks it imports, all at once, then evaluates them; later imports of it resolve at once. The page says where the chunks are: by default next to the bundle, or one URL per chunk, for files renamed with a content digest so a CDN can cache them forever:

```js
await player.runModule(entry, {
  chunks: { "Screen.js": "/app.3f2a9c.js", "detail.js": "/app.81bb07.js" },
});
```

A chunk that cannot be downloaded rejects the `import()` with a `TypeError` naming it; the next `import()` tries again. Chunk names are fixed file names from the bundle: the app cannot make the page download anything else.

The [gallery](/gallery) loads each demo this way: `lazy` (in `examples/gallery/ui.tsx`) makes a component that starts the import the first time it renders, shows a placeholder until it resolves, then renders what it loaded. Its first load is the index and the demo shown first; a font a demo imports comes with that demo's chunk. Native builds hold every module, so there the import resolves at once:

```tsx
const Stocks = lazy(() => import("./demos/Stocks").then((m) => m.Stocks));
```

### Rust apps

A Rust app (`nsh.json` `"root"`) loads a screen on demand by making its component by name: `ComponentElement::<C>::by_name(props)`
in place of `c()`. On the web the component's code, and the code only it uses, is a module of its own that is
downloaded the first time the component is made; until then it shows nothing, and it then appears with the props and
handlers it was given. What it shares with the first screen stays in `nsh.wasm`. On the other platforms `by_name`
makes the component as `c()` does.

A Rust web app can load even the basic `nsh/base` controls this way. For example, making `Button` by name
loads its code on first use. A text-only app leaves out the unused controls. Related controls such as
`Accordion` and `AccordionItem` load together.

This also works for components of the app's own UI set that
its `#[native_module]` function registers in a statement of their own ([Only the components the app imports](./rust.md#only-the-components-the-app-imports)).
A component the app also makes by type stays in `nsh.wasm`. A screen of the app's own is usually the larger part, as
it brings what it makes by type with it:

```rust
#[native_module("tasks/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
    registry.register::<TaskNotes>(); // a statement of its own
}

// On the task page: the notes, and the rich text editor they show, download
// the first time a task opens.
view().child(ComponentElement::<TaskNotes>::by_name(()).flex_1())
```

`nsh package --target web -v` lists the parts it loads on demand and those it keeps in `nsh.wasm`.

## Search engines

A site published with `nsh package --target web` is a site search engines index and link previews read: its views
carry the document's structure, each page of a stack has a URL of its own, and each page sets the document's title
and description. The app stays one app: the same code draws the same screens on the phones and the desktops.

### Headings, paragraphs and links

On the web each view is drawn as the HTML element its props say it is
([the page's markup](../elements/index.md#the-pages-markup)): a `role="header"` is a heading of its
`accessibilityLevel`, a [`Link`](../elements/link.md) with an `href` is a link, and `web={{ element }}` names the
rest. The element keeps the view's layout, styles and events, so the page looks and behaves as before, and its markup
reads as a document:

```tsx
<View web={{ element: "article" }}>
  <Text role="header" accessibilityLevel={1}>{note.title}</Text>
  <Text web={{ element: "time" }}>{note.date}</Text>
  <Each of={note.body}>{(paragraph) => <Text web={{ element: "p" }}>{paragraph()}</Text>}</Each>
  <Link href="/" openWith="app" onOpen={() => nav.pop()}>
    <Text>All notes</Text>
  </Link>
</View>
```

A press on a link is the app's `onOpen`, so the app navigates as it always does; a crawler follows the `href`, a
click with a modifier key or the middle button opens it in a new tab, and a right click shows the browser's menu for
links (open in a new tab, copy the link) unless the link listens with `onContextMenu` itself or is inside a
`ContextMenu`'s trigger, which shows its menu for everything in the trigger, as on the other platforms. A view or page
that listens with `onContextMenu` around a link leaves the link's menu to the browser.

### Titles and descriptions

[`nsh/web`](../modules/nsh-web.md)'s `Head` sets the page's `<head>` while it is mounted: the title, the description,
the canonical URL, the language, more `<meta>`s (Open Graph, Twitter cards, `robots`) and structured data. A head in
each page describes the page that shows; the one mounted last wins for what it sets:

```tsx
import { Head } from "nsh/web";

<NavPage title={note.title} header={<SiteHeader />}>
  <Head
    title={`${note.title} · Market Notes`}
    description={note.summary}
    canonical={`/notes/${note.slug}`}
    jsonLd={{ "@context": "https://schema.org", "@type": "Article", headline: note.title }}
  />
  …
</NavPage>
```

The page's title comes from a mounted `Head`; a Rust app's root window title (nsh.json `window.title`, or a root
`WindowAttributes` title) titles the tab when no head sets one. An empty title brings back the page's own `<title>`.
The web has one surface and no window of the app's own: `currentWindow()` is that surface, whose title is the page's, and TSX
titles the page with `<Head title>` (or nsh.json's `window.title`) rather than `currentWindow().set({ title })`. Each entry of the
browser's history keeps the title its page had, so set the title in the same turn as the page or address it belongs
to.

```rust
use nsh_core::{desktop::WindowAttributes, element::desktop::main_window};

fn show_title(title: &str) {
    let mut attributes = WindowAttributes::default();
    attributes.title = Some(format!("{title} · Market Notes"));
    main_window().set(attributes);
}
```

## Limits

The browser decides these, and the web backend follows it:

- **Web views of other sites**: `WebView` is an `<iframe>`. Inline HTML (`html`) gets everything: `onMessage`, `postMessage`, `injectJavaScript`, the injected scripts and load events (it runs with an origin of its own, apart from the page). A page of another site only gets `postMessage` and load events with the URL it was given: browsers hide its navigations, title, history and errors from the page around it, and `userAgent` cannot be set.
- **Videos with sound that start on their own**: `Video` is a `<video>` with every prop and event, but browsers only start a video with sound after a user gesture (muted videos play).
- **Native components**: the page registers them by name with `player.registerComponent` ([Registering on the web](./native-components.md#registering-on-the-web-javascript)); a name it does not register leaves its view empty, with a warning in the console.
- **Platform services**: reading the clipboard (`Clipboard.readText`, also `hasText`) needs a secure context (HTTPS) and may ask the user. Images do not report `onProgress`.
- **Text shaping details**: line breaking is a subset of UAX #14 (spaces, CJK, hyphens, and the line start and end rules of CJK punctuation: closing marks such as `。`, `，` and `」` stay off the start of a line, opening marks such as `（` and `「` off its end), with no hyphenation. Unicode bidirectional (UAX #9) levels are resolved for the paragraph, so an override or isolate keeps its direction across a wrap, and each laid-out line's runs follow that visual order; hit testing uses the same positions.

The player and the dev server run apps with development settings; published apps run as releases. Both run a TSX app's code on the browser's JavaScript engine, in a realm of the app's own.

## See also

- [Host the site](./packaging.md#host-the-site)
- [Packaging](./packaging.md): the other targets of `nsh package`.
- [Architecture](./architecture.md): the engine, the core and the mount batches the web build reuses.
- [Testing](./testing-and-trace.md): `nsh test` runs the same engine headless, with an approximate text engine.
