---
title: Testing
description: Test apps headless, in Rust with cargo test and nsh_testing or in TypeScript with nsh test - open the app, press, type, scroll and wait like a user, stub the network and storage - and read the native view operations and timings --trace prints; testID for UI tests.
order: 30
group: tools
---

# Testing

NSH runs apps **headless**: the real engine (the same reactive graph, renderer, components, layout and list
virtualization as on a device, and QuickJS for TSX), with display frames at 60 Hz, but no simulator, no device and no
window. It runs anywhere Cargo or the CLI runs, including Linux CI machines, and does two jobs:

- it runs tests: each opens the app, takes the steps a user would (press, type, scroll), and checks what is on screen.
  A Rust app's tests are Rust, run by `cargo test` with the `nsh-testing` crate; tests written in TypeScript run with
  `nsh test`, for TSX apps and Rust apps alike;
- with `--trace`, it prints every operation the runtime sends to the native views, with timings: what the first
  frame, a tap or a frame of scrolling costs.

## Writing tests

The same test, in Rust and in TypeScript: it opens the app with an empty todo list in its storage, types, presses and
checks what the screen shows.

```tsx tabs
// App.test.tsx
import { expect, open, test } from "nsh/test";

test("adds a todo", async () => {
  const app = await open("./App.tsx", { storage: { todos: "[]" } });
  await app.type("id:new-todo", "Buy milk");
  await app.press("text:Add");
  await app.waitFor("text:Buy milk");
  expect(app.texts()).toContain("1 item left");
});
```

```rust tabs
// tests/app/main.rs
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{Headless, MemoryStorage};

#[test]
fn adds_a_todo() {
    let mut config = EngineConfig::new(Root::of::<my_app::App>());
    config.storage = Some(MemoryStorage::new([("todos".to_owned(), "[]".to_owned())]));
    let mut app = Headless::start(config).unwrap();
    app.type_text("id:new-todo", "Buy milk").unwrap();
    app.press("text:Add").unwrap();
    app.wait_for("text:Buy milk").unwrap();
    assert!(app.screen().texts().contains(&"1 item left"));
}
```

## Tests in Rust with cargo test

A Rust app's tests are integration tests of its crate, with `nsh-engine` and `nsh-testing` (its default features,
without QuickJS) as dev-dependencies:

```toml
[dev-dependencies]
nsh-engine = "0.1"
nsh-testing = "0.1"
```

```sh
cargo test                    # every test of the crate
cargo test adds_a_todo        # the tests whose name contains "adds_a_todo"
```

`EngineConfig::new(root)` is a phone-sized engine (390×844 points) with nothing else set; its fields set what `open`'s
options set below: `storage` (`MemoryStorage::new(entries)`), `network` (`StubNetwork`, below), `viewport`,
`environment` (the appearance, the locale, reduced motion), `clock` (`Clock::manual(time)`, below).
`nsh_testing::Headless::start(config)` starts the app and keeps a model of the views it shows. Its steps are those of
`nsh test` below, with the same selectors, in Rust: `press`, `long_press`, `clear`, `type_text`, `submit`,
`scroll(selector, px(3000.0))`, `back`, `wait`, `wait_for`, `wait_for_gone`, `wait_until`, `run_for`, `fast_forward`,
`set_system_time`, `set_viewport`, `set_clipboard` and `on_dialog`; `app.shows(text)` and `app.screen()` (`texts()`,
`count(selector)`, `enabled(selector)`, `dialogs()`, `clipboard()`, `commands()`) read what is on screen. A step
returns an error with the texts on screen when it cannot be taken. `app.clear_commands()` starts the record of
`commands()` afresh, so a long test keeps only the commands of the steps it checks.

`nsh_testing::tsx(entry, sets)` (feature `bundle`) opens an app's TSX entry the same way, built against NSH's and the
crate's UI sets ([Building with Rust](./rust.md#testing)). `examples/gallery-rs` tests its Rust root this way, one
module per demo; `examples/rust-exports` tests its TSX entry from Rust.

`nsh test` runs these tests too: given the directory of an app with Rust crates (`nsh.json` `"rust"`), it runs
`cargo test` for each crate in it before the test files, and shows and counts the Rust tests with the TypeScript ones
(`✓ Src/lib.rs › tests::adds`), in its summary and its `--junit` report. So `nsh test` is the one command for a Rust app,
a TSX app with a crate and a TSX app alike, and `nsh check` likewise runs `cargo check --all-targets` on the crates
before it type checks the TypeScript.

## Tests with nsh test

A test file is a `*.test.tsx` or `*.test.ts` file next to your code. It imports `nsh/test`, as `App.test.tsx` above
does:

```sh
nsh test                      # every test file of the app in the current directory, except in what Git ignores
nsh test App.test.tsx         # one file
nsh test --filter "adds"      # the tests whose name contains "adds"
```

```text
✓ App.test.tsx › adds a todo (84ms)
✗ App.test.tsx › keeps todos after a restart (312ms)
    expected ["Todos","0 items left"] to contain "1 item left"
    at <anonymous> (App.test.tsx:21:22)
    on screen: "Todos", "0 items left"
error 2 tests: 1 passed, 1 failed (0.9s)
```

A failing test shows what was thrown, where in the test file, and the texts on screen of the app it opened. The texts
are cut to a few KB (`… (<n> more characters)` marks what is left), so a long document cannot flood the output; `-v`
shows all of them. Any failure makes `nsh test` exit with a non-zero code. `nsh init` creates an `App.test.tsx` with
the app, and `nsh check` type checks test files with the rest (`.nsh/types` declares `nsh/test`).

Each test file runs on an engine of its own, and its tests run one after the other, in order. `open` starts the app on
another engine, a fresh one each time, so tests never share state; the apps a test opened are closed when it ends. A
test fails when it throws, when the promise it returns rejects, and after its timeout: 30 seconds, or the milliseconds
`test`'s third argument gives (`test("syncs", body, 60_000)`); the time `open` waits for a platform's host to start
([On a real platform](#on-a-real-platform)) does not count. An app with Rust crates of its own
(`nsh.json` `"rust"`) runs its tests in a headless runner NSH builds with them, the same way; in a Rust app
(`nsh.json` `"root"`, [Building with Rust](./rust.md)), `open(".")` starts its root component. Pass `--release` to run
`cargo test --release` on its crates, build its headless runner and development hosts optimized (`--release`), and
minify and strip debug info from the app bundles under test.

### Test coverage

Run `nsh test --coverage` to write `.nsh/coverage/lcov.info` in the app directory. The report counts
only lines and functions in eligible modules that the tests or the apps they open actually load.
Coverage works only in headless tests. See [coverage options and exclusions](./cli.md#coverage).

### Grouping tests and setting them up

`describe`, the hooks and the variants of `test` work as Jest's:

```tsx
import { beforeEach, describe, expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

describe("the cart", () => {
  let app: App;
  beforeEach(async () => {
    app = await open("./App.tsx", { storage: { cart: "[]" } });
    await app.press("Cart");
  });

  test("starts empty", () => {
    expect(app.texts()).toContain("No items");
  });

  test.todo("applies a coupon");
});
```

| Function | Description |
|---|---|
| `describe(name, body)` | Groups the tests and blocks `body` declares (at once, as the file loads): their names start with `name` (`the cart › starts empty`), and the hooks it declares run around them only. Blocks nest. |
| `beforeEach(fn, timeout?)`, `afterEach(fn, timeout?)` | Run `fn` before / after each test of the block they are declared in (the file, a `describe`): `beforeEach` of the outer blocks first, `afterEach` of the inner ones first. A `beforeEach` that fails fails the test; `afterEach` runs either way. |
| `beforeAll(fn, timeout?)`, `afterAll(fn, timeout?)` | Run `fn` once before the first and after the last test of their block, when one of its tests runs. A `beforeAll` that fails fails the block's tests; an `afterAll` that fails is reported as a failed `<block> › afterAll`. An app a `beforeAll` opens stays open for the block's tests, and is closed after its `afterAll`. |
| `test.skip(name, body, timeout?)`, `describe.skip(name, body)` | Declares a test, or a block whose tests, do not run: they are reported as skipped. |
| `test.only(name, body, timeout?)`, `describe.only(name, body)` | While a test file has one, only those tests and blocks run; the file's others are reported as skipped. |
| `test.todo(name)` | A test still to write, reported as one. |

A hook may be `async`; its `timeout` is 30 seconds unless given. Tests and hooks are declared as the file loads: a
test declared inside a test or a hook throws.

### Opening the app

`open(entry, options?)` builds the app at `entry` (relative to the test file; each entry is built once per run),
starts it on a 390×844 viewport and resolves once it rendered and is quiet. With `--target`, the app runs with the
options as the test gives them: one the target's platform cannot honor makes `open` reject with
`ERR_NSH_TEST_UNSUPPORTED`, naming it (see [On a real platform](#on-a-real-platform)).

| Option | Default | Description |
|---|---|---|
| `storage` | empty | What `Storage` holds at the start: `{ todos: "[]" }`. |
| `network` | none | What the app's requests get, by route: see [Stubbing the network](#stubbing-the-network). `"live"`: the real network, for its requests, sockets and WebSockets. |
| `width`, `height` | 390, 844 | The viewport in points: headless, the desktops' window, the web's page. On iOS and Android the app fills the device's screen. |
| `safeArea` | 0 | The safe area insets in points: `{ top: 47, bottom: 34 }`. |
| `reservedRegions` | none | The regions the device reserves (`reservedRegions()`), a fold to lay out around: `[{ kind: "division", bounds: { origin: { x: 460, y: 0 }, size: { width: 31, height: 669 } } }]`. Headless only: with `--target` the device reports its own, and giving it rejects with `ERR_NSH_TEST_UNSUPPORTED`. |
| `keyboardHeight` | 0 | The software keyboard's height over the viewport in points, as a phone shows it while an input has the focus (`keyboardFrame().height`, `env(keyboard-inset-height)`, `pb-[env(keyboard-inset-height)]`, the overlays that stay clear of it). Headless only: with `--target` the keyboard is the device's own, and giving it a height rejects with `ERR_NSH_TEST_UNSUPPORTED`. With a positive height, `type`, `clear` and `submit` preserve the current `inputModality()`. `keyboard.press` always uses the hardware keyboard. |
| `clipboard` | empty | The text on the clipboard at the start. |
| `colorScheme` | `"light"` | The system's appearance: `"light"` or `"dark"` (`colorScheme()`, `dark:` classes). |
| `locale` | `"en-US"` | The device's locale, a BCP 47 tag (`locale()`, `Intl`'s default). |
| `localeSettings` | the locale's, in UTC | The user's locale settings (`localeSettings()`), the ones it names over the locale's: `languages` (BCP 47 tags, most preferred first; `[locale]`), `timeZone` (an IANA name; `"UTC"`), `hourCycle` (`"h12"`, `"h23"`, `"h11"` or `"h24"`), `firstDayOfWeek` (1 for Monday to 7 for Sunday), `measurementSystem` (`"metric"`, `"us"` or `"uk"`) and `temperatureUnit` (`"celsius"` or `"fahrenheit"`), the last four the locale's region's. A time zone names the zone: local times, `Date`'s and `Intl`'s, stay the machine's, and so does the zone `Intl` names. |
| `reducedMotion` | `false` | The user asked for less motion (`reduceMotion()`). |
| `fontScale` | `1` | The user's text size relative to the default (`fontScale()`). With `--target` it holds at 1 unless the test gives one, so the system's text size setting (Windows' Text size, for one) does not change the test's layout or screenshots. |
| `uiScale` | `1` | An embedding app's [interface zoom](./device-and-environment.md#interface-zoom) (0.5 to 3): the app is drawn that many times as large and lays out in a window that many times smaller, headless and with `--target` alike. |
| `platform` | `"ios"` | The platform the app runs as headless: `"ios"`, `"android"`, or a desktop's, `"macos"`, `"windows"`, `"linux"`, or `"web"` in the desktop idiom (`platform.os`, `ios={{…}}` / `android={{…}}` / `desktop={{…}}` props, keyboard shortcuts, a page's `header` at its top as wide as the window on the desktops and the web, the header bar the system's on iOS and Android, its leading item at its start, its trailing item at its end and the title view between them, or without one the page's `title` as text, a header on iOS). With `--target`, the app runs as the target's platform: a desktop's `platform` on any desktop and the web, always as a desktop (in the browser in the desktop idiom at any width, `platform.os` staying `"web"`), `"ios"` and `"android"` on their own. |
| `clock` | the system's | A manual clock, whose time moves only as the test moves it: `{}`, or `{ time }` to start at a `Date` (or milliseconds since the Unix epoch). See [Controlling time](#controlling-time). |
| `host` | none | The embedding app's part, which the test plays: `{ params, handlers }`. See [Playing the host app](#playing-the-host-app). |
| `modules` | none | Stand-ins for exports of the native modules the app imports, by specifier: see [Faking native modules](#faking-native-modules). Headless runs only. |
| `urlScheme` | none | The link that launched the app: `UrlScheme.on("open")` gets it when the app claims its scheme (`nsh.json` `schemes`), as from the system ([UrlScheme](../modules/nsh.md#urlscheme)). Headless runs only. |

### Playing the host app

An app embedded in a native app talks to it through [`host`](../modules/nsh.md#host). In a test, the test plays
the host app: `host.params` gives the launch parameters the app reads at start, and `host.handlers` answers the app's
`host.call` and hears its `host.post`, by name. A handler is a value, which answers every call, or a function of the
call's data that returns the answer (or a promise of it). What the function throws rejects the call, as a host app's
error does. A call of a name `handlers` does not list fails, as it does in a host app that handles none.

```tsx
const app = await open("./App.tsx", {
  host: {
    params: { conversation: "c-42" },
    handlers: {
      "user.profile": async ({ id }) => ({ id, name: "Ada" }),
      "feature.flags": { search: true },
      analytics: null,
    },
  },
});
await app.press("Profile");
expect(app.host.calls()).toEqual([{ name: "user.profile", data: { id: 7 } }]);
expect(app.host.posts()).toEqual([{ name: "analytics", data: { screen: "profile" } }]);
// The app's `host.on("conversation.open", …)` hears it.
await app.host.send("conversation.open", { id: "c-43" });
expect(app.shows("Conversation c-43")).toBe(true);
```

`app.host.send(name, data)` sends an event, then waits until the app is quiet. `app.host.calls()` and
`app.host.posts()` list what the handlers got, in order: `name` and `data`.

### Faking native modules

`modules` puts stand-ins in the place of exports of the native modules the app imports: its own crate's (a
`#[native_module]` UI set), `nsh/base`'s or the runtime's. Keys are the module's specifier, then an export (`"save"`)
or a member of one (`"Keychain.get"`). The app's imports get the stand-ins; the module's other exports stay as they
are, and Rust code calling the module directly runs the module.

A stand-in is a value or a function, and what the app's code gets back follows the kind of stand-in, whatever the
real export returns:

| Stand-in | What the app gets |
|---|---|
| A value | The value at once: an export that is a function becomes a synchronous function returning it, any other export becomes the value. |
| A function | A promise from every call, synchronous exports included: the function gets the call's arguments, the promise resolves to what it returns (or to what its promise resolves to), and what it throws rejects the promise. |

A function the app calls synchronously keeps its synchronous shape when its stand-in is a value; give a function
stand-in to the functions the app awaits.

```tsx
const saved: unknown[][] = [];
const app = await open("./App.tsx", {
  modules: {
    "my-app/native": {
      "Keychain.get": async (key) => (key === "token" ? "t-1" : null),
      "Keychain.set": async (...args) => void saved.push(args),
      "Keychain.available": true,
    },
  },
});
await app.press("Sign out");
expect(saved).toEqual([["token", null]]);
```

Arguments and answers cross as JSON values. Faking runs headless only: with `--target`, `modules` rejects
with `ERR_NSH_TEST_UNSUPPORTED`. With `--target` the test file itself runs in `nsh`, not in the host, so it
can import the app's native modules but cannot call them: their exports are placeholders that throw when used.
Reach the module through the app `open` starts.

Keys name an export or one of its own members, such as a class's static methods: instances keep their class's
methods, and a value stand-in for a `#[class]` export replaces the class as a whole. A key that names no export or
member is skipped with a warning in the log.

The URLs the app opens ([`openUrl`](../modules/nsh.md#openurl), a `TextView`'s links with `links="open"`) are
recorded and reported to the app as opened, and nothing opens on this machine. `app.openedUrls()` lists them:

```tsx
await app.press("Contact us");
expect(app.openedUrls()).toEqual(["mailto:help@example.com"]);
```

`app.failOpenUrls(url)` makes the URLs that match it fail to open, as on a device with no app for them, so a test
checks what the app shows when a link does not open:

```tsx
await app.failOpenUrls("https://example.com/*");
await app.press("Read the guide");
expect(app.shows("Could not open the link")).toBe(true);
```

### Stubbing the network

`network` lists routes by `"<METHOD> <URL>"` (a bare URL is a `GET`; `*` matches any text). A request no route
matches fails, so tests never reach the network unasked. A route is a response, or a function of the request that
returns one (or a promise of one); in Rust, `StubNetwork::new(routes)` takes the same routes, each a `StubResponse` or
a `StubRoute::Handler`:

```tsx tabs
const app = await open("./App.tsx", {
  network: {
    "GET https://api.example.com/todos": { body: [{ id: 1, title: "Walk" }] },
    "POST https://api.example.com/todos": (request) => ({ status: 201, body: JSON.parse(request.body!) }),
    "GET https://api.example.com/todos/*": { status: 404 },
    "GET https://api.example.com/sync": { error: "offline" },
    "GET https://api.example.com/slow": { body: "done", delay: 2000 },
    "GET https://api.example.com/events": { body: "data: 1\n\n", parts: [{ body: "data: 2\n\n", delay: 5000 }], open: true },
  },
});
await app.press("Add");
expect(app.requests().map((r) => r.method)).toEqual(["GET", "POST"]);
```

```rust tabs
use std::sync::Arc;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{Headless, StubNetwork, StubResponse};

#[test]
fn adds_a_todo_on_the_server() {
    let mut todos = StubResponse::default();
    todos.status = 200;
    todos.headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    todos.body = br#"[{ "id": 1, "title": "Walk" }]"#.to_vec();
    let mut created = StubResponse::default();
    created.status = 201;
    let mut offline = StubResponse::default();
    offline.error = Some("offline".to_owned());
    let network = Arc::new(StubNetwork::new([
        ("GET https://api.example.com/todos".to_owned(), todos),
        ("POST https://api.example.com/todos".to_owned(), created),
        ("GET https://api.example.com/sync".to_owned(), offline),
    ]));
    let mut config = EngineConfig::new(Root::of::<my_app::App>());
    config.network = Some(network.clone());
    let mut app = Headless::start(config).unwrap();
    app.press("Add").unwrap();
    let methods: Vec<String> = network.requests().iter().map(|r| r.method.clone()).collect();
    assert_eq!(methods, ["GET", "POST"]);
}
```

| Response member | Default | Description |
|---|---|---|
| `status` | 200 | The status code. |
| `headers` | none | Header names and values. |
| `body` | empty | A string, or a value sent as JSON (with `content-type: application/json` unless `headers` name one). |
| `error` | none | The request fails with this message instead, as when the device is offline. |
| `delay` | 0 | How long the response takes, in milliseconds; a step does not wait for it, `waitFor` does. On a manual clock, it comes once the clock passes it. |
| `parts` | none | Later parts of the body, each `{ body, delay }`: a string sent `delay` milliseconds after the part before it (`body` first), on the app's clock as `delay` is. The app reads each part as a chunk of the response's body stream, so a test can split a line or a message across two parts. A response with `error` sends none. |
| `open` | `false` | The body does not end after its last part: the response stays open until the app aborts the request, or the test ends and the app closes. A step does not wait for it. |

A route's function gets the request (`method`, `url`, `headers`, `body` as text) and runs in the test file, so it can
count requests or answer from what the test set up. A step waits up to 2 s for a function's answer. A test may hold
one longer (a promise it resolves later) to see what the app shows meanwhile: the steps after it go on, and the answer
reaches the app in the step that runs once it is given. Keep the promise's `resolve` in the test, also when it never
answers: `() => new Promise(() => {})` is collected as garbage, which fails the step. A function that throws fails the
request and the step it throws in. `app.requests()` lists the requests the app made, in order, the same way.
A route that answers with a redirect (a 3xx status and a `Location` header) is followed as from a server: the next
request needs a route too, and is listed.

Connections stay in the test too: the app's sockets (`net`) and WebSockets (the global `WebSocket` and the `websocket`
module) open none unless `network` is `"live"`. After the capability checks the app's own runs pass, `net.connect`
and the `websocket` module's `connect` reject with `code` `ERR_NSH_TEST_NETWORK`, and a global `WebSocket` fires `error`, then
`close` (1006, not clean), as for a connection the network refused. With `"live"`, they connect to the real network
along with the app's requests. In Rust, `EngineConfig::refuse_connections` does the same for a `Headless` app: a
function of what the app connects to (a WebSocket's URL, a socket's `host:port`) that returns the error its call
fails with.

### Controlling time

On the system's clock, an app's timers and native animations take as long as on a device, and so do the tests that
wait for them. With a manual clock (`EngineConfig::clock` in Rust, `open`'s `clock` in TypeScript), the app runs on a
clock whose time moves only as the test moves it, and at once, as with Jest's fake timers or Playwright's
`page.clock`. `app.clock` is that clock, and `null` when the app runs on the system's:

```tsx tabs
const app = await open("./App.tsx", { clock: { time: new Date("2026-01-01T09:00:00Z") } });
await app.type("label:Note", "Milk");
await app.clock!.runFor(10_000);           // the autosave, ten seconds later
expect(app.texts()).toContain("Saved at 09:00:10");
```

```rust tabs
use std::time::{Duration, SystemTime};
use nsh_engine::{Clock, EngineConfig, Root};
use nsh_testing::Headless;

#[test]
fn autosaves() {
    let mut config = EngineConfig::new(Root::of::<my_app::App>());
    // 2026-01-01T09:00:00Z
    config.clock = Clock::manual(SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_258_000));
    let mut app = Headless::start(config).unwrap();
    app.type_text("label:Note", "Milk").unwrap();
    app.run_for(Duration::from_secs(10)).unwrap(); // the autosave, ten seconds later
    assert!(app.shows("Saved at 09:00:10"));
}
```

A `StubNetwork` whose responses have a `delay` follows a manual clock with `.with_clock(clock.clone())`. The steps below
are `nsh test`'s; `Headless` has each of them (`run_for`, `fast_forward`, `set_system_time`, `pause_clock`,
`resume_clock`).

| Step | Description |
|---|---|
| `await app.clock.runFor(ms)` | Moves the clock by `ms` milliseconds, one display frame at a time. Timers, `requestAnimationFrame`, native animations and delayed responses run as they come due, in order, each at its time. A route function's answer to a request made on the way is waited for, so it runs at the time it was asked. Resolves once the app is quiet. |
| `await app.clock.fastForward(ms)` | Moves the clock by `ms` milliseconds at once, as a device waking from sleep does: the timers due meanwhile run once each. |
| `app.clock.setSystemTime(time)` | Sets the wall time (`Date.now()`, `new Date()`) to a `Date` or milliseconds, moving no timer. |
| `app.clock.pause()` | From now on only `runFor`, `fastForward` and gestures (by the time they take: a long press's hold, a drag's frames) move the clock. Other steps run what is due now and leave the clock where it is: a frame the app asks for waits for the next move, and native animations hold their values. `wait`, `waitFor` and `waitUntil` wait in real time only and reject at their timeout. Headless, and on Windows, Linux and macOS with `--target windows`, `--target linux` or `--target macos`: the platform's animations are timed by the held clock there, so a screenshot after a `runFor` shows that moment (image fades and animated images keep real time on Linux and macOS). The other real platforms reject it with `ERR_NSH_TEST_UNSUPPORTED`. |
| `app.clock.resume()` | Steps and waits move the clock again while the app animates, as before `pause()`. The animations a platform held to the clock (Windows, Linux, macOS) go on from where they stood. |

In a test, `performance.now()` reads the same clock as the app while an app the test opened runs on one (the newest
such app): the milliseconds it moved since the app started, unrounded, the value the app's own `performance.now()`
gives, as `tokio::time::Instant::now()` reads a paused runtime's time. Read it as the tests run, not at the test file's
top level: the test's `performance.now()` is put in place after the top level runs, so a file that keeps `performance`
or `performance.now` there (`const now = performance.now`) still reads the system's clock. `Date` and
`performance.timeOrigin` in the test stay the system's. So after `pause()`,
`await app.clock.runFor(500 - performance.now())` reaches 500 ms after the app opened. Headless only for now: with
`--target`, `performance.now()` throws `ERR_NSH_TEST_UNSUPPORTED` while such an app is open. In
Rust, keep a clone of the `Clock` given to `EngineConfig::clock` (`config.clock = clock.clone()`): take
`let opened = clock.now();` before `Headless::start`, and `clock.now() - opened` is how far it moved.

`Date`, `performance.now()` and `Intl`'s default date follow the clock. Steps finish what is running without waiting
for it: while the app asks for frames or a native animation runs, frames come one after another, each a frame's time
(1/60 s) later on the clock. A 300 ms transition takes a few milliseconds, and a timer due during it runs. An
animation that loops forever (a spinner) runs along with the clock: it turns as the test moves the clock. `app.wait(ms)`
and a long press move the clock by their time. A timer that comes due later runs only when the test moves the clock
there. `waitFor` and `waitUntil` move the clock while they wait, a display frame at a time, looking after each frame,
so what a timer shows comes as they wait for it, in a moment: `waitFor("Saved", { timeout: 15_000 })` moves the clock
by up to fifteen seconds. Their timeout counts on both clocks: a wait moves the app's clock by it at most, and rejects
once as much real time passed too, so what comes from outside the app (a route's function, the network) has as long
as on the system's clock. The gallery's tests run this way (`examples/gallery/tests`): its twelve tests that wait for animations
take 6 s instead of 28 s.

### Steps

Steps name views with **selectors**, written as Playwright's:

| Selector | Matches |
|---|---|
| `id:<testID>` | The view with that `testID`. |
| `label:<label>` | The view with that `accessibilityLabel`. |
| `text:<text>` | A text that reads it (spaces around it aside), a span of a text that takes presses (a nested `<Text onPress>`, a `TextView`'s link), or an input holding it or, while empty, with that placeholder. An input with transparent text (a component's invisible keyboard input, such as a `RichEditor`'s) does not match by what it holds. |
| `role:<role>`, `role:<role>[<name>]` | A view with that `role` (`role:button`), and that name: its label, else the texts in it (`role:button[Save]`). |
| `view:<id>` | The view with that id in `--trace` output. |
| anything else | A `testID`, else a label, else a text, as written. |

A part that starts with a lowercase word and a colon names a prefix (`id`, `label`, `role`, `text`, `view`), so
`tapped: solo` is a step error that lists them. A text, label or test id that starts this way takes its prefix, which
reads the rest as written: `text:tapped: solo`, `label:note: draft`, `id:row:2`. Selectors keep their meaning as new
prefixes arrive.

`label:`, `text:` and a role's name also take a regex: `text:/^Buy/i`, written in the syntax of Rust's `regex` crate
(JavaScript's classes, groups, anchors and quantifiers, matched in linear time; flags `i`, `m` and `s`). ` >> ` looks
inside what the part before matched (`id:cart >> role:button[Remove]`), and `nth=<n>` keeps one of the matches, from 0
(`text:Delete >> nth=1`). A selector finds the views a user would look at first: in the top modal, then on screen,
and of a navigation stack only the top screen; the content of a scroll view or a list comes in the order it is on
screen, top to bottom (left to right in a horizontal one), as Tab and screen readers go through it. It matches what the user sees: views with an area, outside `visibility: hidden`, inside the window and
the views that clip them (`overflow: hidden`), or anywhere in the content of a scroll view the user can scroll, which
scrolling brings in (`opacity` and transforms aside, as in Playwright). A step that acts on a view (`press`, `type`, `clear`, `submit`, `scroll`, `longPress`) needs exactly
one: a selector matching several fails the step, and the error says how to narrow it.

| Step | Description |
|---|---|
| `await app.press(selector, options?)` | Presses the view, or the nearest view around it that hears presses (the button around a text): `onPressDown` once a finger went down, then `onPressUp` and `onPress` once it lifted, as the platforms report a tap: the views around it that listen to touches hear the finger (an overlay's `onPressOutside`), and a responder's `onResponderRelease` comes before `onPress`. `options.position` presses at that point in the view, in points from its top left corner, instead of its middle: a part another view does not cover, as a sheet's backdrop around its panel is. What draws over that point still fails the step (`ERR_NSH_TEST_COVERED`), as a press at the middle does. A span of a text is pressed on its characters (`await app.press("Privacy policy")`), headless and on iOS, Android and the desktops. A second press of the same view within 500 ms is its second click (`clicks: 2`, a double press), as the platforms count them. On iOS, a header button of `ios.headerLeftItems` or `ios.headerRightItems` (which UIKit draws) is pressed by `id:<key>` or its label: it presses, or opens its menu. Rejects when it is disabled. `options.button` presses with the mouse's `"middle"`, `"back"` or `"forward"` button instead of the primary one (`"primary"`, the default): the view and the views around it listening hear `onMouseUp` with that `button`, followed by `onAuxClick` unless back navigation consumed `"back"`, and nothing hears a press; the back button goes back as well, as in browsers (on the web, the page's history when it has one). The desktops and the web (headless: a desktop `platform`), headless and `--target windows` for now: other `--target` hosts reject (`ERR_NSH_TEST_UNSUPPORTED`); a phone has no mouse. |
| `await app.longPress(selector)` | Holds a finger on it (or the nearest view around it that hears presses or touches) for its `delayLongPress` (500 ms): `onPressDown`, `onLongPress`, then `onPressUp` once it lifted; no `onPress` follows. The touches' handlers hear the finger (a `ContextMenu` or `Tooltip` opens), lifting that long after it went down in their `timestamp`. |
| `await app.clear(selector)` | Empties the input, as selecting all and deleting does. |
| `await app.type(selector, text)` | Types into the input (or the first input inside the view; `text:` also matches an input's text or placeholder) key by key, as the user's typing does: an input that does not have the focus is pressed to take it (on a device, where the press lands puts the caret; headless, the caret is at the end of what it holds), one that has it is not, so the text goes in at its caret and replaces its selection (after `keyboard.press("mod+a")`, say; headless, only a view that keeps its own selection, such as `Editor`, has one). Each character is an `onKeyPress` and an `onChange`, within `maxLength`. A `\n` in a single-line input is the return key. |
| `await app.submit(selector)` | The return key in the input, as its `submitBehavior` says: `onSubmit` (and the focus leaves a single-line input), or a line break in a multiline one. |
| `await app.scroll(selector, distance)` | Drags the scroll view or list (the view, the one around it, or the first inside it) by `distance` points along its axis, 10 points per frame, within its content, as the user may (`scrollable`). Negative scrolls back. |
| `await app.hover(selector)` | Moves the mouse over the middle of the view: the views under it that it left hear `onMouseLeave`, those it came over `onMouseEnter` and take their `hover:` styles, and those listening hear `onMouseMove` with where it is and no button down. The desktops and the web at any width, a browser in the phone idiom included (headless: a desktop or `"web"` `platform`), and Android (`--target android`), where it moves a mouse as a tablet's or a Chromebook's; an iPhone has no mouse: there it rejects. |
| `await app.wheel(selector, { x?, y? })` | Turns a mouse wheel over the middle of the view by `x`/`y` points, with DOM's signs (positive `y`: the content moves up, as `deltaY`). The nearest view there listening hears `onWheel`, carrying the modifier keys `keyboard.down` holds (`await app.keyboard.down("ctrl")` for a Ctrl-wheel zoom); otherwise the scroll view the platform picks moves along the wheel's axis. Headless (a desktop, `"web"` or `"android"` `platform`), `--target windows` and `--target android` (a tablet's or a Chromebook's mouse, whose notches scroll the distance the system gives them) for now: other `--target` hosts reject with `ERR_NSH_TEST_UNSUPPORTED`; an iPhone has no mouse. |
| `await app.rightClick(selector)` | The mouse's secondary button over the middle of the view: it, or the nearest view around it listening, hears `onContextMenu`, followed by `onMouseUp` (`"right"`) and, when nothing consumed the click with `onContextMenu`, `onAuxClick`. While a menu or popover is open, a click outside it only closes it (unless it has `closeOnPressOutside={false}`: then the click goes on as well), as on the platforms: on macOS, Windows and Linux wherever it lands; on the web only where a view listens. The desktops, the web (headless: a desktop `platform`) and Android (`--target android`), where it presses a mouse's secondary button as a tablet's or a Chromebook's; an iPhone has no mouse: there it rejects. |
| `await app.paste(selector, { text?, html?, files?, uris? })` | Pastes into the input as the user does with that on the clipboard: it takes the focus and hears `onPaste` (`html` the same content with its formatting, `files` are filesystem paths or `file:` URLs whose bytes it gets as `File`s, `uris` `file:` URLs), then its text goes in as `pasteBehavior` says. Headless, on macOS, on iOS and on the web; the machine's clipboard stays as it was. On a host other than headless, the files of one paste reach it together in one message, about 48 MB of files at most. |
| `app.menu()` | The actions of the context menu the app shows (`Menu.popup`), or of the system's edit menu an editor shows over its selection on a phone (`RichEditor`'s, labelled as the platform labels them: `Cut`, `Copy`, `Paste`, `Select All`): `label` (a submenu's after its own, `"Share > Mail"`), `disabled`, and `checked` for a checkable item; `null` when none is open. |
| `await app.chooseMenuItem(label)` | Chooses the open context menu's action, as a click on it does: the app hears `onMenu` (its `onSelect` runs), then the menu closes (an item with `closeOnSelect: false` leaves it open on iOS and Android). From an edit menu, the editor carries out the action; Paste pastes the test's clipboard. On iOS and Android it chooses from the menu the system shows (a `MenuButton`'s, a `ContextMenu`'s; on iOS a header button's too), as a tap does. Rejects when the item is disabled or missing. |
| `await app.closeMenu()` | Closes the open context menu with nothing chosen, as Escape does (on iOS, a tap outside the system's menu; on Android, the back button). |
| `await app.keyboard.press(keys)` | Presses a key with its modifiers, as `keymap` names it (`"mod+k"`, `"shift+/"`, `"escape"`; `mod` is the platform's command key), on a hardware keyboard, on every platform (phones and tablets have one too): the app's shortcut of it hears it (`keymap.bind`, `onKeyCommand`), else the focused view does (`onKeyDown`, but for text typed into a view with `onTextInput`), and a `captureKeys` rule on or around it takes it (on the desktops and the web also around an input, for function keys and a single-line input's Tab), else on a desktop the application menu's item with that shortcut is chosen (`Menu.setApplicationMenu`, its `when` kept while an input has the focus), else on macOS and the web Tab and Shift+Tab move the keyboard focus between the inputs and the views that take presses (`onFocus`, `onBlur`, `focus:` styles), inside the newest dialog while one is open (it gives the focus back to what had it when it closes), and Return or Space presses the view it is on when that view is in the newest dialog (or no dialog is open; else the key goes to the shortcuts); a page pushed onto a `NavStack`, or a back that pops one, takes the focus off the page that no longer shows (its view hears `onBlur`), and on the web (`platform: "web"`) Shift+F10 asks it for its context menu (`onContextMenu` with `pointerType: null`), else the focused input takes a character, Backspace or the return key (and on the desktops and the web Escape, which it reports with `onKeyPress` and which leaves it, `onBlur`, as their fields do; on the desktops and the web an input in the newest dialog keeps the focus and the dialog takes that Escape, as native dialogs close on the first one), else Escape goes back. |
| `await app.keyboard.down(keys)` / `up(keys)` | Holds modifier keys (`"mod"`, `"shift"`, `"alt"`, `"ctrl"`, `"meta"`, joined by `+`) down until `up`: the presses, drags and hovers meanwhile carry them, as a Mod-click or a Shift-drag does. Headless, on Linux and on Windows for now. |
| `await app.dragAndHold(selector, by, options?)` / `app.drop()` | Drags as `drag` does and keeps the finger down until `drop()`, which lifts it where it is, at rest as a finger held still (a back swipe held short of halfway goes back): the steps between look at the screen mid-drag (a drag preview, a drop line), and the time they let pass (a `wait`) passes for the finger, so its touch's `timestamp` on lifting counts it. Headless, on Linux and on iOS. |
| `await app.touch(pointers)` | Several fingers at once, as W3C WebDriver Actions drive touch pointers. Each `TouchPointer` is `{ id, actions }`; a tick runs the n-th action of every finger, then a display frame (or the tick's longest `pause`) passes. An action is `{ type: "down", target, position? }` (on the view `target` names, at `position` from its top left corner, its middle by default), `{ type: "move", position }` (to `position` in the view the finger went down on), `{ type: "up" }`, `{ type: "cancel" }` or `{ type: "pause", duration? }`. The views listening to touches hear them (`onTouch*`, `onResponder*`, `PanResponder`) with `pointerType` `"touch"` and each finger's `id` as its `identifier`; fingers stay down across steps until they lift or are cancelled, and the time between steps (a `wait`) passes for them in their touches' `timestamp`. Native presses, pans and scroll views do not take these touches. Headless only for now. |
| `await app.dropFiles(selector, uris)` | Drops local files (`file:` URLs, as a file manager drags them) or web links (`http:` or `https:` URLs, as a browser drags them) on the middle of the view. The view, or the nearest listening ancestor, receives `onFileDrop` with `file:` URLs in `uris` and web links in `links`. Any other URL rejects the step. Desktops, headless, on Linux and on macOS for now. |
| `await app.drag(selector, { x, y }, options?)` | A finger lands on the middle of the view, rests for 100 ms, moves by `x`, `y` points, 10 per frame, and lifts, as the platform's input takes it: a pan follows it (`pan={{ x, y }}`, `onPanStart`, `onPanEnd` with the release velocity), the views listening to touches hear it (`onTouchStart`, `PanResponder`), a scroll view scrolls with it and, pulled far enough past its top, refreshes (`onRefresh`), and a press under it is cancelled once it moves away. It lifts while it moves, as a quick swipe does. On iOS a drag that starts at the screen's edge comes in over it, as a swipe from the edge does: it starts screen edge pans (`panActivation={{ edge }}`) and the system back swipe. On the desktops and the web it is the mouse, headless too: the touches say `pointerType: "mouse"` and no scroll view scrolls with it, as on those platforms. Started in a selectable view (`View selectable`, a `selectable` `TextView`), it selects across the view's texts, which hears `onSelectionChange` (the selected text as Copy gives it, where it starts and its box); started elsewhere, it clears the selection. |
| `await app.wait(ms)` | Lets the app run for `ms` milliseconds: timers, animations, requests. On a manual clock, moves it by `ms` (`app.clock.runFor`). |
| `await app.waitFor(selector, options?)` | Resolves once a view matches, or with `{ state: "gone" }` once none does; rejects after `timeout` ms (5000). On a manual clock, moves it a display frame at a time while it waits, by `timeout` at most. |
| `await app.waitUntil(condition, options?)` | Resolves once `condition()` returns true, looking again after each change of the app: for what no selector says (`() => app.storage().note === "Milk"`). On a manual clock, moves it a display frame between two looks, by `timeout` at most. |
| `app.shows(selector)` | Whether a view matches now. |
| `app.count(selector)` | How many views match now. |
| `app.enabled(selector)` | Whether the view takes input: neither it nor a view around it is disabled, and an input is not `readonly`. |
| `app.texts(selector?)` | Without a selector, the texts on screen now, in order. With one, the text each view that matches shows, one string per match in the order `count` counts them (`[]` when none does), as Playwright's `allInnerTexts()`: what `texts()` lists of the view and of every view inside it, joined in that order with nothing between (no line breaks between views, unlike `innerText`), a text's nested texts in its characters and its inline views where they stand in it. What does not show is left out, as in `texts()`: views under `visibility: hidden`, a text's hidden runs, and views clipped away (by `overflow: hidden`, a scroll view the user cannot scroll, or the window) or of no size. It trims nothing and reads no `accessibilityLabel`; an input's text is `value`'s, not part of it. Headless and on every `--target`. |
| `app.value(selector)` | The text of an input, `null` when none matches. |
| `app.spanStyle(selector)` | The first matched character’s resolved style, headless and on every `--target`: `color`, optional `backgroundColor`, `fontSize`, `fontWeight`, optional `lineHeight` (absent for the font's natural line height), `letterSpacing`, optional `fontFamily` (the family the app set, as written; absent for the system font), `italic`, `underline`, and `lineThrough`. Colors are `#rrggbbaa`; sizes are in points. |
| `app.viewStyle(selector)` | The matched view’s style as the app set it, headless and on every `--target`: optional `backgroundColor` (absent when transparent), its own `opacity`, `effectiveOpacity` (its opacity times every ancestor’s), and, when it has them, `cornerRadii` (top left, top right, bottom right, bottom left, in points) and `borderWidths` with `borderColors` (top, right, bottom, left). Colors are `#rrggbbaa`. Returns `null` when nothing matches; reports an error for an ambiguous selector. |
| `app.layout(selector)` | Where layout placed the matched view, in the root's points: `x`, `y`, `width`, `height`, `hidden` (it or an ancestor has `visibility: hidden`), and `clipped` (an ancestor with `overflow: hidden` or a scroll view cuts part of it). On macOS, coordinates inside a scroll view include its scroll offset and exclude visual transforms. Returns `null` when nothing on screen matches; reports an error for an ambiguous selector. |
| `app.layoutTree()` | Every view on screen as a tree, for layout checks such as a UI lint: each node has its `type` (`view`, `text`, `image`, `scroll`, `input`, ...), `testID` (absent without one), `frame` (`x`, `y`, `width`, `height` in the root's points), `hidden` (it or an ancestor has `visibility: hidden`), `clipped` (an ancestor with `overflow: hidden` or a scroll view cuts part of it off) and `children`. It has no styles: read those with `app.viewStyle` and `app.spanStyle`. Works headless and on every `--target`, including native scroll offsets. |
| `app.nativeProps(selector)` | The registered native component the matched view hosts (`native()`, `nativeComponent`): its `name` and the `props` the app set last, as JSON. Returns `null` when nothing matches; rejects when the view hosts no native component or the selector is ambiguous. Headless runs only. |
| `await app.nativeEvent(selector, name, data?)` | The matched native component emits its event `name` with `data` (any JSON value), as its platform view does: the app's `onNativeEvent` or the component's `on<Name>` handler hears it. Resolves once the app is quiet. A name the component did not declare finds no handler and is ignored, as on a real platform (a misspelled name does not fail the step). Rejects when no view matches, the selector is ambiguous, the view hosts no native component, or nothing listens to its events (no `onNativeEvent`; a `nativeComponent` that declares `events` has a listener). Headless runs only. |
| `app.nativeCommands(selector)` | The commands the matched native component was sent (`ref.command`) since it mounted, in order: each its `name` and `args` (any JSON value). Reading does not clear the log; removing the view discards it. Returns `null` when nothing matches and `[]` when it was sent none; throws when the view hosts no native component or the selector is ambiguous. Headless only; with `--target` it throws `ERR_NSH_TEST_UNSUPPORTED`. |
| `app.accessibility(selector?)` | The accessibility tree: views on screen with a `role` or an `accessibilityLabel`, each with `role`, `label`, `name` (the accessible name `role:<role>[<name>]` matches: the `accessibilityLabel`, else the texts inside the view; empty for the root), `disabled`, `selected`, `checked` (`"true"`, `"false"` or `"mixed"`), `expanded`, `pressed` (a toggle button's toggle state: `"true"`, `"false"` or `"mixed"`; omitted when `accessibilityState.pressed` is unset), `current` (the ARIA token, such as `"page"` or `"true"`, omitted when unset), `busy` (`accessibilityState.busy`), `value` (`accessibilityValue.text`; omitted when unset), `level`, `description` and `children`. With a selector, the tree from the matched view (`null` when nothing on screen matches); without, from a root that has no role. |
| `app.storage()` | What the app's storage holds now. |
| `await app.back()` | Goes back as the user does (a header's back button, swiping a sheet down; in a sheet showing a pushed page, its header's back button): the innermost stack of the newest modal, else of the screen, that is laid out with a size (not in a tab laid out at no size) pops its top screen (`onDismiss`), or asks it (`onBackRequest`) when it has `preventBack`; without one, the newest modal asks to close (`onRequestClose`). Rejects when there is nothing to go back from. |
| `await app.forward()` | Goes forward in the browser's history, as its forward button does. With `--target web` only; elsewhere it rejects with `ERR_NSH_TEST_UNSUPPORTED`. |
| `app.onDialog(handler)` | Answers the dialogs the app shows from now on (`Alert.alert`, action sheets): `handler` gets the dialog (`title`, `message`, `buttons`, `cancelable`, `sheet`) and returns the text of the button to press, or `null` to close it without one, or a promise of either (to answer once something else happened). |
| `app.dialogs()` | The dialogs the app showed, in order. |
| `app.onPick(handler)` | Answers the picks the app asks for from now on (`Picker.pickImages`, `Picker.pickFiles`): `handler` gets what the pick asks (`kind`: `"images"` or `"files"`, `multiple`, `limit`, `maxDimension`, `quality`, `format`, `filters`, `maxSize`) and returns the files the user picks (`{ name, type?, data: Uint8Array }`, given to the app as they are; one larger than `maxSize` reaches the app unread, `status` `"tooLarge"`), or `null` to cancel, or a promise of either. Without a handler, picks are cancelled. Works headless and on every `--target`, without opening a system picker. |
| `app.picks()` | The picks the app asked for, in order. |
| `await app.fake(name, method, args?)` | Calls the fake a native module gives headless runs in place of a device, by its name, with `args` (an array), and resolves with its JSON answer once the app is quiet. The module documents its fake's methods: `nsh-extra`'s speech recognizer is `"nsh-extra/speech"` ([`Speech`](./nshm.md#speech): `app.fake("nsh-extra/speech", "hear", ["hello"])` speaks for the user), its share sheet `"nsh-extra/share"` ([`Share`](./nshm.md#share): `app.fake("nsh-extra/share", "answer", [{ action: "shared" }])` answers for the user). Headless runs. |
| `app.audio()` | What the app asked of the speaker (`Sound`, `AudioPlayer`), in order: `command` (`"load"`, `"play"`, `"stop"`, `"unload"`, `"open"`, `"preload"`, `"resume"`, `"pause"`, `"seek"`, `"set"`, `"close"`), `src`, and `volume`, `rate`, `position` where they apply. Headless runs. |
| `app.endAudio()` | The players playing reach their end (`end`; those that loop start again). Headless runs. |
| `app.workCounts()` | The work the app did since it opened: `ops` (operations the app's code sent), `commits` and their `mountItems`, `layouts` (views laid out anew) and `textMeasures` (texts measured anew). Each only grows, and the app and the steps alone decide them; see [Holding the work to numbers](#holding-the-work-to-numbers). Headless runs only. |
| `app.clipboard()` | The text on the clipboard now, `null` when it holds none. |
| `app.clipboardItem()` | The item on the clipboard now, `{ text, html? }` (`Clipboard.write`; text alone has no `html`), `null` when it holds none. |
| `app.requests()` | The requests the app made, in order: `method`, `url`, `headers`, `body`. |
| `await app.host.send(name, data?)` | Sends an event of the host app's to the app (`host.on`), then waits until it is quiet. See [Playing the host app](#playing-the-host-app). |
| `app.host.calls()`, `app.host.posts()` | The app's calls and posts that `open`'s `host.handlers` got, in order: `name`, `data`. |
| `app.openedUrls()` | The URLs the app opened (`openUrl`), in order: recorded, never opened. |
| `await app.openWithUrl(url)` | The system hands the app a link that opens it, as when the user opens one while it runs (`UrlScheme.on("open")`; a link of a scheme the app does not claim is dropped, as on a device), then waits until it is quiet. Headless runs only. |
| `await app.failImages(url)` | The images whose source is `url` fail to load from now on, those loading now included: each reports the failure with `onError`, as on a device, so a test checks what the app shows instead (an avatar's initials, a placeholder). `url` is matched whole and `*` in it matches anything (`"https://cdn.example.com/avatars/*"`), as `network` routes are; a bundled image's is `asset:/<path>`. Then waits until the app is quiet. Headless runs only. |
| `await app.failOpenUrls(url)` | The URLs the app opens that match `url` fail to open from now on: `openUrl` resolves `{ opened: false }`, as on a device with no app for them, so a test checks what the app shows then. `url` is matched whole and `*` in it matches anything (`"https://example.com/*"`), as `network` routes are; `app.openedUrls()` still lists them. Then waits until the app is quiet. Headless runs only. |
| `await app.setViewport(width, height)` | Resizes the viewport, as rotating the device or resizing a window does (`windowSize()`). |
| `await app.setColorScheme(scheme)` | Switches the system's appearance to `"light"` or `"dark"`, as the user does. |
| `await app.setLifecycle(state)` | Moves the app to `"background"`, `"inactive"` or `"active"`, as the system does when the user leaves it, switches to another app or window and comes back (`lifecycle()`). Headless runs only. |
| `await app.wake()` | Wakes the system from sleep, as when the user opens a laptop's lid: `wakeCount()` counts one more and `lifecycle()` stays as it was. Headless runs only. |
| `await app.setReservedRegions(regions)` | Replaces the regions the device reserves (`reservedRegions()`) with `regions`, each a `kind` and its `bounds` as `open`'s `reservedRegions` (`[]`: none), as the system reports when a display folds or unfolds. Headless runs only. |
| `await app.setKeyboardHeight(height)` | Makes the software keyboard over the viewport `height` points tall, or puts it away with `0`, as a phone does while an input takes the focus: `keyboardFrame()` and the styles that read `env(keyboard-inset-height)` follow, and so do the overlays that stay clear of it. Rejects a negative or a non-finite height. Headless runs only. As with `keyboardHeight`, a positive height makes text steps use the software keyboard. Pass `0` to resume hardware input. |
| `await app.setNetworkState(state)` | Changes how the device reaches the network as `state` names (`{ kind: "none" }` offline, `{ kind: "cellular", expensive: true }`, `{ cellularData: "restricted" }`; also `constrained`), as the system reports when the route or the user's settings change; what it does not name stays (`network()`). A headless app starts with the kind `"unknown"`, which counts as online. Requests still get their routes (`open`'s `network`). Headless runs only. |
| `await app.setLocaleSettings(settings)` | Changes the locale settings `settings` names (`{ hourCycle: "h23", timeZone: "Asia/Tokyo" }`; also `languages`, `firstDayOfWeek`, `measurementSystem` and `temperatureUnit`, as `open`'s `localeSettings` takes them), as when the user changes the system's or travels; the others stay (`localeSettings()`). Headless runs only. |
| `await app.screenshot(path?)` | A picture of the app as a `Uint8Array`: PNG of its window on graphical targets, UTF-8 Cell JSON on `tui`, also saved at `path` on this machine when given (relative to the current directory). Only a real platform draws the app: see [On a real platform](#on-a-real-platform). |
| `app.windowIds()` | The ids of the app's open windows, in opening order; empty off the desktops and while the app has none. |
| `app.window(id)` | A window of the app on a desktop, by the id the app gave it (`"main"`: a conventional first-window id). Headless runs play a desktop's windows: one display, each window opening where it asks to be, focused unless it is a panel or asks not to be. |
| `await app.reopen()` | Sends the app the OS reopen event, as a Dock/Finder reopen or a later launch does (`Application.on("reopen")`). Headless runs only. |
| `await app.quitRequest()` | Asks the app to quit, as the Quit item does while it listens: `Application.on("quitRequest")` runs, and the app quits only if it calls `Application.quit()`. Headless runs only. |
| `app.quit()` | Whether the app ended (`Application.quit()`, the Quit item, or the last-window policy). Once it has, further steps report a stopped app. |
| `app.window(id).state()` | The window's state as the platform reports it to the app (`WindowState`: `mode`, `minimized`, `visible`, `focused`, `bounds`, `contentBounds`, `display`), `null` while it is not open. |
| `await app.window(id).pressClose()` | Presses the window's close button as the user does: the window reports the press (`onClosePress`, reason `"closeButton"`) and closes when its `closeOnPress` lets it. |
| `await app.window(id).screenshot(path?)` | A picture of the window's content as a `Uint8Array` (PNG), as `app.screenshot` takes of the app's surface, also saved at `path` when given. Only a real platform draws the app. |

A step resolves once the app rendered nothing for 100 ms, no native animation runs that ends by itself and, with
`--target macos` or `linux`, no window the app opened still waits to show (2 s at most, for apps that render all the time; on a
manual clock, also 2 s of the app's time), so what it changed is on
screen when the next line runs; use `waitFor` for what comes later (a response, a timer). On a manual clock a step
does not wait for those 100 ms: it resolves as soon as the app has run everything the step and the clock's time made
due (timers due now, promises, a stubbed response answered at once) and wants no frame, unless a request is still in
flight, so tests on a manual clock run without pauses between their steps. A bundled file the app is reading
(`fetch("asset:/…")`) is waited for, 2 s at most. Headless `nsh test` on a manual clock also waits for
the answers of route functions from `open`'s routes. While a step settles, the driver checks for an owed answer before
each frame. The clock stays still during the wait. The answer then runs at the clock's current time, before the next
frame. These waits share 2 s of real time
from the start of settling, on top of the usual time. After that, frames go on without waiting for answers.
What another thread answers (an `nsh/host` call, the app's own
file I/O, a Rust task's work on a thread) arrives after the step resolves: `waitFor` what it shows.

A long finite animation, such as a song's progress bar, can use up the 2 s wait on each step. The animation keeps
running after the step returns. To check the app during playback in a headless test, open it with a [manual clock](#controlling-time)
and call `app.clock!.pause()` before starting playback. This holds the whole app's clock. Use `await app.clock!.runFor(ms)`
to advance it by a chosen interval.

An animation that loops forever, such as a loading spinner, keeps running in the background while steps and `waitFor` go on, as an infinite
CSS animation does in a browser's tests. A step rejects, failing the test, when nothing matches its selector (the error lists the texts on
screen), when the app threw an exception meanwhile, and when the app asked for what only a real platform answers.

The failures a test may expect carry a `code`, which stays as it is; their messages are for people and may change, so
a test matches the code:

| `code` | The step or query |
|---|---|
| `ERR_NSH_TEST_NOT_FOUND` | Nothing on screen matches the selector, or the open menu has no such item. |
| `ERR_NSH_TEST_DISABLED` | The view the selector names is disabled (a scroll view the user cannot scroll, a disabled menu item). |
| `ERR_NSH_TEST_COVERED` | Another view is drawn over the one `press` names and would take a finger there (an overlay over a button, a bar over a row scrolled under it, a selection's edit menu over a view). Views are where their transforms draw them, animated ones at their current value: a scrim moved off screen covers nothing. A view on top covers with its [hit slop](./touch-and-gestures.md#hit-areas-hitslop) too. |
| `ETIMEDOUT` | `waitFor` or `waitUntil` ran out of time, or the app rendered nothing after `open`. |
| `ERR_NSH_TEST_NO_BACK` | `back()` found nothing to go back from. |
| `ERR_NSH_TEST_UNSUPPORTED` | `open` with `--target` was given an option the target's platform cannot honor: `width` or `height` on iOS and Android, a phone's `platform` on a desktop or the web, a desktop's or the other phone's on iOS or Android, `host.handlers`, `modules`, `urlScheme`, `reservedRegions`. The message names it. Also `forward()` off `--target web`, and `performance.now()` in a test while an app it opened with `clock` on `--target` is open. |

```tsx
await expect(app.press("Pay")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
```

`app.viewStyle("id:card")` checks that a view is dimmed or highlighted without a screenshot. Its `boxShadow` field
lists the view's resolved shadow layers in CSS order, and is absent for a view with no layers. Each layer has `x`,
`y`, `blur` and `spread` in points, a resolved `color` in `#rrggbbaa`, and `inset`.

It reads the values the app set: while an animation runs it reports the animation’s end value, not the frame on screen. Backgrounds a native control paints by itself are not reported; check those with `app.screenshot`.

A headless run draws no native component, but keeps its registered name and last props, so a screen that uses one can be tested without a device:

```tsx
await app.nativeEvent("id:wifi", "change", { checked: true });
expect(app.nativeProps("id:wifi")).toEqual({
  name: "acme.toggle",
  props: { checked: true, title: "Wi-Fi" },
});
```

The component has no role or label there, so select it by `id:`. With `--target` the platform runs the real component, which `app.press` reaches.

Its commands are kept too, which only the host app would otherwise see: a press that calls `ref.command("pulse")` shows in `expect(app.nativeCommands("id:wifi")).toEqual([{ name: "pulse", args: null }]);`.

`app.spanStyle("id:guide")` reads a nested `<Text testID="guide">`; `text:word` reads the first character
of that match. Scope queries with `id:note >> text:word` and select repeated matches with `>> nth=0`.
The query reports an error for a missing, ambiguous or empty span. Updating a span’s `testID` reuses its text
layout and preserves the `onTextLayout` callback count.

`lineHeight` and `letterSpacing` are resolved against the span’s own font size: `leading-loose` on a 10 pt span reads
`lineHeight: 20`, `tracking-wide` reads `letterSpacing: 0.25`. `fontFamily` is the family the app asked for
(`"Inter, sans-serif"` stays a list), not the face the platform falls back to for characters it lacks; a design-system
test checks the family it set, and a screenshot checks what the platform drew:

```tsx
expect(app.spanStyle("id:title")).toMatchObject({ fontSize: 20, lineHeight: 28, fontFamily: "Inter" });
```

The optional second argument of `press` is `PressOptions`: `{ position?: { x: number; y: number }; button?: "primary" | "middle" | "back" | "forward" }`. `position` is
where in the view the press lands, in points from its top left corner; omitting it presses the middle, as before.
It reaches a part of a view another view does not cover, such as a dialog's backdrop around its panel:

```tsx
await app.press("id:backdrop", { position: { x: 12, y: 12 } });
```

`button` presses with another mouse button, as a middle click closing a tab does:

```tsx
await app.press("id:tab-2", { button: "middle" });
expect(app.shows("Tab 2")).toBe(false);
```

The point is in the view the selector names (a text view, for a span). A press at a point something else draws over
fails with `ERR_NSH_TEST_COVERED`, as a press at the middle does. Headless runs and `--target` hosts place it the
same way.

The optional third argument of `drag` and `dragAndHold` is `DragOptions`: `{ hold?: number }`. `hold` is the total rest in milliseconds after the pointer lands and before it moves; omitting it keeps 100 ms. Headless and iOS support custom timing. Unsupported custom timing rejects with `ERR_NSH_TEST_UNSUPPORTED` before a new pointer goes down. Negative, non-finite and unrepresentable durations reject. For a long-press drag, use `{ hold: 600 }` and put `drop()` in `finally` so an assertion failure still lifts the same finger.

### What headless runs play of the platform

A headless run has the real runtime and no platform. It plays the platform's part NSH's protocol defines, and nothing
that only a real platform can do:

- **Native animations run** frame by frame, to their end: `start(callback)` callbacks run, and so does what waits for
  them. Loops without an end run until the app stops them.
- **Going back** pops screens and closes modals as a platform does (`app.back()`).
- **Dialogs are answered**: by the test's `onDialog`, else by their cancel button, else they are closed when they can
  be; a dialog that only its other buttons answer fails the step that showed it until the test says which to press.
- **The clipboard holds text**: what the app copies, read back when it pastes (`clipboard` to start with some).
- **The page's host answers `host`** when the app's `nsh.json` names one in `web.host` ([The page's
  host](#the-pages-host)).
- **The app runs under its capabilities**: what its `nsh.json` declares in `capabilities` is enforced as on a device,
  so what it does not declare is refused.
- **URLs are recorded**: what the app opens is reported opened unless the test fails it (`app.failOpenUrls`), and `app.openedUrls()` lists it.
- **Picks are answered**: with the test's files (`onPick`), else cancelled, so `Picker.pickImages` and `Picker.pickFiles` resolve `[]`.
- **Native modules run on their fakes**: a module that reaches a device gives headless runs a fake in its place, which
  the test drives (`app.fake`). With `nsh-extra`'s `speech`, `Speech.available()` resolves `true`, a session starts
  at once and hears what the fake's `hear` says. With its `share`, a run has a share sheet once the fake's `answer`
  gives it one, which answers each share as it says; before that `Share.available()` resolves `false`. Rust tests that launch `Headless` apps whose modules give fakes take
  turns in one process, as a fake stands in process-wide; apps started with clones of one registry run together.
- **Sound plays to a fake speaker**: sounds decode as WAV (their length from the header; other bytes fail with `decode`), players play a minute of their source at once and end at `endAudio()`.
- **Modals show at once**: `onShow` comes when one is presented.
- **Images are not loaded**: no `onLoad` comes, nor `onError` unless the test fails the image (`app.failImages`), and `Image.getSize` and `Image.prefetch` reject, in the app and in the test file alike. A `blob:` URL's size is read from its bytes, so `Image.getSize` of one resolves.
- **What only a real platform answers fails the step**: an image or files on the clipboard.

### The page's host

An app published to the web gets its host from its page: `nsh.json` `web.host`, a module exporting
`createHost(player)` ([Web](./web.md#the-hosts-functions)). Headless runs load that module for each app a test opens,
before the app starts, in a JavaScript context of its own (timers and `console`, nothing of the browser's, no
imports): its `call` answers the app's [`host.call`](../modules/nsh.md#host), its `post` (or `call` without one)
takes the app's `host.post`, its `player.hostEvent` reaches `host.on`, and `host.available()` is `true`. A `call` that throws, rejects or returns what is not JSON rejects the
app's call with its message, as on the page, and events sent before the app starts reach its top-level listeners
once it does. `--web-host <module>` names another module. The app's `capabilities.host` must list what it calls, as on
the page. A call's timeout and the host's own timers run on the app's time, so a manual clock moves them
(`app.clock.runFor`). In a browser (`--target web`) the development page runs `nsh.json`'s `web.host` for each app as a
published page does; on the other platforms (`--target`) the apps have no host: `host.available()` is `false`.

```tsx
// nsh.json: { "capabilities": { "host": ["echo"] }, "web": { "host": "./host.js" } }
import { open, test } from "nsh/test";

test("calls reach the page's host", async () => {
  const app = await open("./App.tsx");
  await app.press("label:call");
  await app.waitFor('text:{"n":1}');
});
```

`examples/host-echo` has an app, its host and their tests.

### Expectations

`expect(value)` checks values as Jest does, as JS made them: `toBe` is `Object.is`, `toEqual` compares member by
member, and a `Date`, a `Map` or a `Uint8Array` is compared as what it is. Each check throws when it does not hold.
`.not` turns them around: `expect(app.texts()).not.toContain("Error")`. Given a function, `toThrow` checks what calling
it throws; given a promise, or a function that returns one, `rejects` and `resolves` check what it settles to, as in
Jest: `await expect(save()).rejects.toMatchObject({ code: "ERR_ACCESS_DENIED" })`.

| Check | Holds when |
|---|---|
| `toBe(expected)` | The value is `expected`, as `Object.is` says: the same primitive (`NaN` is `NaN`, `0` is not `-0`) or the same object. |
| `toEqual(expected)` | The value equals `expected` member by member, as Jest's `toEqual`: objects by their own enumerable properties (a property that is `undefined` counts as missing), arrays item by item, dates by their time, regular expressions by source and flags, maps and sets by their entries in any order, `ArrayBuffer`s and typed arrays by their bytes, errors by name and message; `NaN` equals `NaN`. An instance of a class equals a plain object with its properties. |
| `toMatchObject(subset)` | The value has every property of `subset`, each equal as `toEqual` says, and objects in it match in turn; other properties are not looked at, and arrays match item by item, all of them. |
| `toContain(item)` | An array, a `Set`, a typed array or another iterable holds `item` (`===`), or a string contains it. |
| `toContainEqual(item)` | An array, a `Set` or another iterable holds an item equal to `item`, as `toEqual` says. |
| `toBeTruthy()`, `toBeFalsy()` | The value is truthy / falsy, as JS sees it. |
| `toMatch(pattern)` | A string contains `pattern` (a string), or matches it (a `RegExp`, run by the JS engine: look-behind, backreferences and named groups work as in JavaScript). |
| `toHaveLength(n)` | The value's `length` is `n`: a string's UTF-16 units, an array's or a typed array's items. |
| `toBeNull()` | The value is `null`. |
| `toBeUndefined()`, `toBeDefined()` | The value is `undefined` / anything else. |
| `toBeNaN()` | The value is `NaN`. |
| `toBeGreaterThan(n)`, `toBeGreaterThanOrEqual(n)`, `toBeLessThan(n)`, `toBeLessThanOrEqual(n)` | A number compares so with `n`. |
| `toThrow(expected?)` | `expect(fn)`: calling `fn` throws. Given `expected`, the error matches it: its message contains a string or matches a `RegExp`; an error class (`TypeError`, a class of the app's) is the error's `name`, and `Error` matches every error; an error has the same message. |
| `rejects.toThrow(expected?)` | `expect(promise)`: the promise rejects, with an error matching `expected` as `toThrow` says. |
| `rejects.toMatchObject(subset)` | `expect(promise)`: the promise rejects with a value matching `subset` as `toMatchObject` says: an error's own properties (`code`, `permission`, ...) with its `name` and `message`. |
| `resolves.toBe(expected)`, `resolves.toEqual(expected)`, `resolves.toMatchObject(subset)` | `expect(promise)`: the promise resolves to a value that holds the check. |

A failing check says what it got and what it expected, written as JS would write them:
`expected Date(2024-01-02T00:00:00.000Z) to equal Date(2024-01-01T00:00:00.000Z)`.

`rejects` and `resolves` have a `.not` of their own too: `await expect(load()).resolves.not.toBe(null)`.

### On a real platform

`nsh test --target macos` (or `linux`, `windows`, `gpui`, `tui`, `web`, `ios`, `android`) runs the same tests on the platform's development host instead of headless:
each `open` starts the app in a window of its own, with a fresh data directory, and the steps act with the platform's
own input at the views their selectors name, as Playwright does in a browser:

- a press is a click at the view's middle, a long press a held click, `type` clicks the input and types its keys,
  `scroll` is a trackpad gesture over the scroll view, `back` is what a user does (Escape on macOS and Linux, the mouse's
  back button on Windows and in GPUI, the browser's back button on the web, a sheet swiped down, VoiceOver's escape
  gesture while a menu, popover or `Sheet` is open, else the header's back button on iOS, the back button on Android);
- a view off screen is scrolled into view first, a gesture at a time; on a touch screen the finger lands where the
  page itself takes it, beside the views that follow a drag (a slider, a drawing area), as a user scrolls; a view at the
  edge of a scroll view already at its end is acted on where it is, without pulling the scroll view past that end
  (where a pull to refresh starts or a page sheet closes); a view a scroll view's content passes under at its edges
  (on iOS a transparent header, a tab bar, the keyboard) is scrolled out from under them, and a step on one
  left under them, or under a bar the system draws or a selection's edit menu, fails with `ERR_NSH_TEST_COVERED`
  instead of pressing what covers it;
- selectors, waits and queries see the same model of the app as headless runs, built from what the host draws, so
  they find the same views;
- dialogs are the platform's own: `app.dialogs()` reads them, and answering one (`onDialog`, or its cancel button
  when the test says nothing) presses its button;
- `Picker.pickImages` and `Picker.pickFiles` go to the test's picker instead of opening a system picker dialog: `app.onPick` answers them (or cancels without a handler) and `app.picks()` records them, as in headless runs;
- `app.screenshot(path)` takes a picture of the window the app shows (the one the test targets, else the frontmost), `app.window(id).screenshot(path)` of another window of the app. Both first wait, as a step does, until the app is quiet and no native animation that ends by itself runs (2 s at most), so a transition that starts as a screen appears shows its end. On macOS and Linux they then wait for the images the window shows (image views and canvases out of sight aside) to be loaded, decoded and drawn (on macOS also faded in), 5 s at most: a picture taken without some logs which; an image that failed is pictured as the app shows it.

```sh
nsh test --target macos                       # the app's tests in macOS windows
nsh test --target linux                       # in GTK windows (--headless on a machine without a display)
nsh test --target windows                     # in Win32 windows
nsh test --target ios                         # in an iOS simulator
nsh test --target android                     # on an Android device or emulator (--device <serial>, else the first)
nsh test --target gpui                        # in GPUI windows (macOS, Windows, Linux)
nsh test --target web                         # in a headless Chrome, Edge or Chromium
nsh test --target tui                         # in an in-memory terminal
nsh test tests/form.test.tsx --target macos   # one file
nsh test --target macos --headless            # nothing on the screen: every platform takes it
```

The window opens at the viewport's size (390 × 844 unless `open` says), within the screen (on macOS, `setViewport`
keeps it there, its top left corner when it is larger); on iOS and Android the app fills the device's screen, at the
device's size. On macOS, Windows, GPUI and Linux the apps run in the background: their windows show, the keyboard stays with
the app you type in, and the steps' clicks, keys and shortcuts go to the windows directly (`--foreground` lets them
become the active app). The app runs as the target's platform (`platform.os`). A manual `clock` works as
it does headless: `app.clock.runFor`, `fastForward` and `setSystemTime` move the app's time at once (timers,
`requestAnimationFrame` a frame apart, `Date`), `app.wait(ms)`, `waitFor` and `waitUntil` move it too, and each frame
the platform shows moves it a frame (1/60 s), so the app's time passes while it animates. The platform's own animations, and a route's
`delay` and its `parts`' delays, take real time. `app.clock.pause()` works on Windows, Linux and macOS: their animations are timed by the held clock, so they stand
until `runFor` moves it and go on from where they stood after `resume()`; the other real platforms reject it with
`ERR_NSH_TEST_UNSUPPORTED`. The app's requests come to the test as they do headless: `network` routes answer them,
a request no route matches fails, and `"live"` lets them through to the host's network; `app.requests()` lists them
all. Sockets and WebSockets connect on the host's network with `"live"`, and are refused as headless otherwise. `storage` is in the app's storage when it starts, and `app.storage()` reads it from the app. `locale`,
the locale settings `localeSettings` names, `reducedMotion` and `safeArea`, when `open` gives them (a default value included), `fontScale` (1 unless it gives one) and `uiScale` hold whatever the platform reports,
and a `colorScheme` it gives switches the system's appearance (`"light"` too); what it leaves out is the platform's, and the app's clipboard calls are served from the
test's own clipboard (`clipboard` is its text at first, `app.clipboard()` and `app.clipboardItem()` read it), so the machine's clipboard stays
as it was; a text input's own copy and paste use the system's. `host.params` reaches the app, `app.host.send` sends
events, and the URLs the app opens are recorded for `app.openedUrls()` instead of being opened. `host.handlers` runs
headless, where the test answers the app's calls. `open` checks its options against the target: `width` and
`height` on iOS and Android, a `platform` of another kind of device (a phone's on a desktop or the web, a desktop's or
the other phone's on iOS or Android), `host.handlers`, `modules`, `urlScheme`, `reservedRegions` and `keyboardHeight` reject with `ERR_NSH_TEST_UNSUPPORTED`, so a test runs as it
is written or says what it needs. A desktop's `platform` (`"macos"` for a desktop's mouse and keys) runs on every
desktop target and the web, as that target's platform and always as a desktop: in the browser the page starts in the
desktop idiom whatever its width, where without a `platform` (or with `"web"`) it measures its idiom as a browser does
(a desktop from 600 points wide). An app with Rust crates of its own runs in a development host built with its crates, which NSH
builds for the platform (on Android for the device's ABI, as `nsh run` does); a Rust app's host runs its root, so `open(".")` starts it there as it does headless.

`nsh test --target tui` runs the tests against the terminal renderer in an in-memory terminal, suitable for CI.
Each `open` uses its own surface and data directory. Set its point dimensions with `open(entry, { width, height })`;
they round up to whole Cells at the app's `nsh.json` `tui.pointsPerCell` scale (8 × 16 points by default).
`app.screenshot("cells.json")` returns and saves UTF-8 JSON: `format: "nsh-tui-cells"`, `version: 1`, `width`,
`height`, and `rows[y][x]` containing each Cell's `symbol`, `fg`, `bg`, `underline` and `modifiers`. Colors use `reset`, lowercase
ratatui color names, `#rrggbb` or `indexed:N`; modifiers are arrays of active style names such as `bold`, `italic`
and `underlined`. Decode the returned bytes with `new TextDecoder().decode(bytes)` and parse the JSON for Cell
snapshot assertions.

On the web, the apps run in the development host's page in a headless Chrome, Edge or Chromium: the one installed
on this machine, or the executable `--browser <PATH>` names (a browser is needed: `nsh test` says where it looked
when it finds none). One browser serves the run, and each `open` gets a page with storage of its own. The input is
the browser's trusted input, as a user's: mouse clicks, wheel scrolling and keys.

On iOS, the apps run in the development host in an iOS simulator: the one `--device` names (by name or UDID), else
the booted one, else the newest iPhone, which `nsh test` boots. The Simulator app opens behind the app you type in,
and the steps reach the app in the simulator directly. The steps are a finger's touches and the software
keyboard's typing, as UIKit gets them from the device. `setColorScheme` switches the simulator's appearance, which
`nsh test` sets back after the app, and the screen has the simulated device's size. The variables of `nsh test`'s
environment that the app declares in `capabilities.process.env` reach the app in the simulator, as on the desktops
(`nsh run --target ios` passes them too); `HOME`, `TMPDIR` and `PATH` hold the simulator's paths for the app.

On Android, the apps run in the development host on a device or emulator: the one `--device` names (by its serial),
else the one `ANDROID_SERIAL` names, else the first one `adb devices` lists, with storage
of their own. Host-process runtimes such as `apksim` (`droidsim`) connect to `127.0.0.1` directly without
`adb reverse`. On a local Android Emulator (`emulator-<port>`), the test host connects to the development machine
at `10.0.2.2` for test steps and assets. Other devices use `adb reverse`. Installation and launch still need ADB.
The steps are a finger's touches and a keyboard's keys, as the app's views get them from the device;
`back` is the system's back. `setColorScheme` switches the device's dark theme, which `nsh test` sets back after the
app. The variables of `nsh test`'s environment that the app declares in `capabilities.process.env` reach the app on
the device, as on the desktops (`nsh run --target android` passes them to a TSX app too); `PATH`, `HOME`, `TMPDIR` and
the other paths Android sets for each app hold the device's values. Packaged apps (`nsh package --target android`)
run with the device's environment.

### Without a window

Add `--headless` and the run shows nothing on your screen, as a headless Chrome does: no window, dialog, menu or file
panel, no Dock icon or tray icon, and no Simulator or emulator window. The apps still run on the platform's own
development host, which draws them, takes the steps' input and gives `app.screenshot()` as it does in a window, so one
command checks the app and its pictures on each platform while you work, or on a machine nobody sits at:

```sh
nsh test --target macos --headless
nsh test --target ios --headless                            # the newest iPhone
nsh test --target ios --headless --device "iPad mini (A17 Pro)"   # another model
nsh test --target android --headless
nsh test --target linux --headless                          # needs no display
```

| Target | How it runs | It needs |
|---|---|---|
| `macos`, `windows`, `gpui` | The windows are drawn at full rate, off the screen. | A logged-in session |
| `linux`, `gpui` on Linux | On a virtual display `nsh` starts for the run. | Xvfb (the `xvfb` package) |
| `ios` | In a simulator of NSH's own, apart from yours. | Xcode with an iOS runtime |
| `android` | In an emulator of NSH's own without a window, or on the connected device `--device` or `ANDROID_SERIAL` names. | The Android emulator and a system image |
| `web`, `tui` | They show nothing either way. | |

What a run starts (the virtual display, the simulator, the emulator) ends with it, also on Ctrl-C. The simulator and
the emulator are kept in NSH's cache directory for the next run: the first one takes longer, as the system sets itself
up, and later ones start in seconds. Runs at the same time get one each. `--device` names one of your
simulators, whose model and system the run's simulator has, and for Android one of your virtual devices by its name,
which the run leaves as it was.

To go through an app step by step without starting it each time, keep it open headless and attach to it
([Driving a running session](#driving-a-running-session)):

```sh
nsh run --target ios --headless               # in one terminal
echo 'await app.press("text:+1"); await app.screenshot("now.png")' | nsh test --attach
```

Without `--target`, `nsh test` runs the app's logic and layout with no platform at all, which is the fastest way to
test a flow; add a target and `--headless` for what only the platform does: its input, its text and its pictures.

### Steps from standard input

Given the app's entry instead of tests, `nsh test` opens the app on the real network, lets it run for 1.2 s, then takes
the steps standard input gives, with `app` the app:

```sh
echo 'await app.press("text:+1"); expect(app.texts()).toContain("1");' | nsh test App.tsx
```

The 1.2 s let the engine's idle garbage collection run before the first step, so an app that lets go of what it still
uses shows it: its handlers stop working.

### Driving a running session

`nsh test --attach` drives the app you already have open with `nsh run` or `nsh dev`, in its window, as it is. Use it
when a problem only shows in that window, for example after a long session with many hot updates. A fresh `nsh test`
instance starts from scratch and would not show it.

Run it in the app's directory, with the steps on standard input:

```sh
nsh run --target gpui                         # in one terminal: the window you work in
echo 'console.log(app.texts()); await app.press("text:+1"); await app.screenshot("now.png")' | nsh test --attach
```

The steps and queries are the ones of [On a real platform](#on-a-real-platform): `press`, `type`, `scroll`, `hover`,
`waitFor`, `texts()`, `shows()`, `layout()`, `accessibility()`, `screenshot(path)` and the others. They act on the
running app with the platform's own input. `app` is that app, at once: nothing waits 1.2 s first.

- `--attach` takes the session running on this machine. When several run, it takes the one of this directory's app.
  `--attach=<port>` names the session's port (the port `nsh run` prints).
- A session can have several hosts connected, such as a GPUI window and a browser. The steps go to the host that
  connected last. `--device <name>` picks another one, by its name as the session's terminal shows it, or by its
  platform as `--target` names it (`--device gpui`). `nsh test --attach` prints the host it took and the others.
- A test file works too: `nsh test tests/repro.test.tsx --attach`. Its `open("./App.tsx")` attaches to the running app.
  `open` takes no options there, because they would set a new app up: `storage`, `network`, `width`, `colorScheme` and
  the others reject with `ERR_NSH_TEST_UNSUPPORTED`.
- The app keeps running when the steps end, and closing it in a test does not quit it. Its requests go to the
  network as usual, so `app.requests()` is empty.
- The steps see the views the app has made. A long list makes its rows as they come near the screen, so a row far
  down is found after a `scroll`.
- `--target`, `--trace`, `--fps`, `--display`, `--foreground` and `--headless` set up an app a test opens, and don't go with
  `--attach`.

The macOS, Linux, Windows, GPUI and iOS development hosts take attached steps. The other hosts (Android, the
terminal and the browser) say that they take none.

Only this machine can drive a session. The dev server takes attached steps on loopback only, refuses any web page
(even its own), and asks for a token that the session writes to a file only your user can read. Other machines on
the network, other users of this machine and pages open in a browser cannot drive your app.

Attaching is for development only. Only the hosts of `nsh run` and `nsh dev` connect to a dev server and keep the
model the steps need; a packaged app (`nsh package`) and an app in its release build have neither, and nothing can
attach to them.

The examples have tests to start from: `examples/gallery-rs` for a Rust app (`cargo test`, one module per demo, and
`App.test.tsx`), `examples/rust-exports` for an app with a Rust crate, `examples/counter` and `examples/gallery/tests`
(storage, inputs, a long list, stubbed requests, dark mode, a manual clock) for TSX apps.

## Tracing with --trace

`--trace` prints every mount batch of the apps the tests open, under the step it came in, and the time of every
commit. In Rust, a test prints the same: `observe` hands it each batch with its step, and `EngineConfig::trace` logs
the `perf` lines through the `log` crate (target `nsh::perf`; install a logger such as `env_logger` in the test):

```rust
let mut config = EngineConfig::new(Root::of::<my_app::App>());
config.trace = true;
let mut app = Headless::start(config).unwrap();
app.observe(|step, batch| nsh_testing::print_batch(&mut std::io::stdout(), step, batch));
app.press("Add").unwrap();
```

`nsh test` takes `--trace` on a test file, or on the app's entry with the steps on standard input:

```sh
nsh test App.test.tsx --trace
nsh test App.tsx --trace                                   # the first frame, then 1.2 s idle
echo 'await app.press("Add")' | nsh test App.tsx --trace    # and a press
echo 'await app.press("Add")' | nsh test App.tsx --trace --target ios   # the same in an iOS simulator
```

With `--target`, the trace is the platform's: the batches the host applied, under the steps that brought them, and
the host's own timings of each commit and event, on the device's hardware.

Use it to:

- check that an app (or a demo) builds, evaluates and renders without errors;
- see exactly which native views a change creates, moves or updates, and how many;
- measure the cost of the first frame, of a tap and of each scrolling frame;
- catch regressions in CI.

### Reading the output

Here is the counter example with one press (`echo 'await app.press("+1")' | nsh test examples/counter/App.tsx
--trace`), shortened:

```text
✓ Bundled App.tsx (3255 B in 6.2 ms)
perf commit: 56 ops, 271µs (list js 5µs), 50 mount items, 15 nodes
perf first frame: eval 187µs, total 820µs
── open(App.tsx): 49 items
   LayoutDirection { rtl: false }
   Create { id: 2, kind: View }
   Create { id: 4, kind: Text }
   Insert { parent: 2, child: 4, before: None }
   ...
   Frame { id: 2, x: 0, y: 0, w: 390, h: 844 }
   Frame { id: 4, x: 24, y: 64, w: 342, h: 34 }
   ...
   Text { id: 4, text: "nsh counter", content: 342x34 @ 0,0 }
   Text { id: 14, text: "0", content: 36x77 @ 0,0 }
perf event Press on view 26
perf event js: 413µs
perf commit: 10 ops, 672µs (list js 7µs), 7 mount items, 18 nodes
── press(+1): 7 items
   Create { id: 42, kind: Text }
   Insert { parent: 32, child: 42, before: None }
   Frame { id: 32, x: 24, y: 366, w: 342, h: 43 }
   Frame { id: 42, x: 0, y: 23, w: 342, h: 20 }
   Text { id: 14, text: "1", content: 36x77 @ 0,0 }
   Text { id: 42, text: "• 1", content: 342x20 @ 0,0 }
   Text { id: 34, text: "Recent values: 1", content: 342x17 @ 0,0 }
✓ App.tsx › steps (1.4s)
```

#### Batches and mount items

Each `── step: N items` block is one **mount batch**, under the step it came in: everything the platform applies to native views for one frame,
in one hop to the main thread. The lines in it are **mount items**:

| Item | Meaning |
|---|---|
| `Create { id, kind }` | Create a native view (`View`, `Text`, `Image`, `Scroll`, ...). |
| `Insert { parent, child, before }` | Put a view into its parent, before a sibling (`None`: at the end). |
| `Remove` / `Delete` | Detach a view from its parent / free it. |
| `ViewStyle { id, style }` | The view's decoration: background, borders, radius, shadow, opacity, transform, ... |
| `ViewProps { id, props }` | Touch and accessibility settings, `testID`. |
| `Events { id, events }` | Which events the view reports (`EventMask(1)` is press). |
| `Frame { id, x, y, w, h }` | Its position and size in its parent, in points. |
| `Text { id, text, content }` | Laid-out text for a text view. |
| `Image { id, source, ... }` | An image to load. |

Only what changed is sent: a tap that changes one number sends one `Text` item; views get no default style and no empty
event mask; unchanged frames are not sent. A frame of scrolling that reveals no new row produces **no batch at all**.

#### The `perf` lines

| Line | Meaning |
|---|---|
| `✓ Bundled App.tsx (3255 B in 14.3 ms)` | Bundling time and bundle size (development settings). |
| `commit: 56 ops, 395µs (list js 6µs), 49 mount items, 21 nodes` | One commit: the operations JS queued, the time the core spent (rendering components, laying out, diffing), JS time spent binding list rows, the mount items produced, and the nodes alive. |
| `turn: 2640µs (timers and tasks 1964µs)` | A turn that committed: its whole time, and what its JS timers and Rust component tasks took before the commit (a Rust component renders in the commit). |
| `first frame: eval 271µs, total 1235µs` | Time to evaluate the bundle, and from start to the first batch. |
| `event Press on view 20` / `event js: 196µs` | An event dispatched, and the time its handler (and what it caused) took in JS. |

> [!NOTE]
> Text is measured with an approximate text engine headless, so text sizes differ a little from a device, which uses
> CoreText or Android's text layout. Explicit `lineHeight` is respected; without it, lines are 1.2 times the
> font size. Character widths remain approximate. Layout logic, view counts and operation counts are the same.

Single-run timings depend a lot on the CPU's clock state (a machine that just woke from idle is slow). Compare runs on
the same machine, look at the minimum of several runs, and trust the op and item counts more than the microseconds.

### Holding the work to numbers

`app.workCounts()` reads the counts `--trace` is about while a test runs, so a test keeps a step's work where it is.
They are the same on every machine and every run, where a timing is not. A step's work is the difference of two
readings:

```tsx
const before = app.workCounts();
await app.press("id:recolor");
const after = app.workCounts();
// A new color lays nothing out and measures no text.
expect(after.layouts - before.layouts).toBe(0);
expect(after.textMeasures - before.textMeasures).toBe(0);
expect(after.mountItems - before.mountItems).toBe(1);
```

In Rust, `Headless::work_counts` returns the same counts (`nsh_core::WorkCounts`).

### Scrolling

```rust
app.scroll("id:photos", px(3000.0)).unwrap();
```

```sh
echo 'await app.scroll("id:photos", 3000)' | nsh test examples/gallery/Bench.tsx --trace
```

`scroll` moves the list 10 points per frame, at 60 frames a second, and each frame's batch is printed:

```text
perf commit: 55 ops, 1667µs (list js 771µs), 46 mount items, 414 nodes
── scroll(id:photos, 3000): 46 items
   Create { id: 792, kind: View }
   Insert { parent: 94, child: 792, before: None }
   ...
```

For a [list](./lists.md), this shows the virtualization at work: which frames bind new rows, how many operations a row
costs, and that frames revealing no new row produce nothing. Use it with a release build (`cargo test --release`,
`nsh test --release` for an app with Rust crates, or `./target/release/nsh` in a checkout) for meaningful
timings.

### In CI

Headless tests need no device or display, so they run on Linux runners: `cargo test` for a Rust app's tests, and
`nsh test`, which needs nothing but the CLI. Any failing test makes either exit with a non-zero code: a test that
fails, an app that does not build or renders nothing, an exception the app throws during a step, an app's engine that
stops on a panic (the failure names the panic and where it was, and the app's later steps fail at once).

```yaml
# .github/workflows/test.yml
jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - uses: native-shell/setup-nsh@v1
      - run: cargo test                            # a Rust app's tests
      - run: nsh test --junit test-results.xml     # its TypeScript tests, or a TSX app's
```

([native-shell/setup-nsh](https://github.com/native-shell/setup-nsh) installs and caches the `nsh` CLI on Linux, macOS and Windows runners; see [Installation](./installation.md#github-actions) for version pinning and other CI systems.)

`--junit <FILE>` also writes the results as a JUnit XML report, which CI services (GitHub Actions test reporters,
GitLab, Jenkins, Azure Pipelines) show per test: a `testsuite` per test file, a `testcase` per test, with what failed,
where, and the texts on screen.

To guard performance, record the item counts of a few interactions (the `── … : N items` lines and the `ops` /
`mount items` numbers of `--trace`) and fail when they grow. Counts are deterministic; timings on shared CI machines
are not.

> [!NOTE]
> Tests run under the `capabilities` the app's `nsh.json` declares, as on a device: what the app does not declare is
> refused in the test too.

## `testID` for UI tests

Headless tests check what the runtime renders, and their `id:` selectors find views by test id. To drive the real
native UI with the platform's test tools (XCUITest, Espresso / UI Automator, Appium, Maestro), give views a test id:
`.test_id(…)` in Rust, `testID` in TSX:

```tsx tabs
<View testID="add-to-cart" onPress={add} style={{ padding: 12 }}>
  <Text testID="cart-count">{`${count()} items`}</Text>
</View>
```

```rust tabs
view()
    .test_id("add-to-cart")
    .p_3()
    .on_press(add)
    .child(text(move || format!("{} items", count.get())).test_id("cart-count"))
```

| Platform | Where `testID` goes |
|---|---|
| iOS | The view's `accessibilityIdentifier` (`app.otherElements["add-to-cart"]` in XCUITest). |
| Android | The accessibility node's view id resource name (`By.res("add-to-cart")` in UI Automator). |

The test id is a method of every element in Rust, components' elements included (`button().test_id("save")`, which
names the component's root), and `testID` a prop of every element and of every Rust component (`Button`, `Dialog`, ...). It does not change what screen readers
say; use `accessibilityLabel` for that (see [Accessibility](./accessibility.md)). In `--trace` output it appears in
the view's `ViewProps` item as `test_id: Some("add-to-cart")`.

## See also

- [Performance](./performance.md): what to look for in these numbers
- [Dev server and debugging](./dev-server-and-debugging.md)
- [Architecture](./architecture.md): ops, commits and mount batches
