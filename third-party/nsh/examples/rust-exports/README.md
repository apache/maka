# Rust exports

A tiny ledger whose logic is Rust: a TSX app (`App.tsx`) that uses everything a Rust crate can export to TSX, one
of each. The app's crate is `native/` (`nsh.json` `"rust": "native"`); its `#[native_module("rust-exports/native")]`
function in `native/src/lib.rs` registers them, and `App.tsx` imports them by that specifier:

```tsx
import { Account, Gauge, Ledger } from "rust-exports/native";
```

Their TypeScript declarations, doc comments included, are generated from the Rust types into
`.nsh/types/rust-exports/native.d.ts`, so `nsh check` and the editor check the TSX against the Rust signatures.

| Export | Rust | TSX |
|---|---|---|
| A component | `#[component] fn Gauge` with `#[derive(Props)] GaugeProps` (a required `value`, a defaulted `max` and `step`, an optional `label`, `children`) and `#[derive(Event)] GaugeEvent::Change(f64)` (`native/src/gauge.rs`) | `<Gauge value={spent()} step={25} label="Groceries" onChange={({ value }) => spent.set(value)}>…</Gauge>` |
| A module | `#[module] impl Ledger` (`native/src/ledger.rs`): `format` (a plain `fn`), `copy` (taking `cx: &mut ModuleCx`, returning a count), `fetch_rate` (an `async fn`) | `Ledger.format(1234.5)` returns a string at once; `await Ledger.copy(text)` and `await Ledger.fetchRate()` are Promises (an op returning `()` would be a plain call, `void`; one returning `Result<(), E>` a `Promise<void>`) |
| A class | `#[class] struct Account` and its `#[class] impl` (`native/src/account.rs`) | `new Account("Savings", 120)`, `Account.parse("Checking: 40")` (a static), `account.balance` (a getter), `account.name = "…"` (a setter), `deposit` (`&mut self`), `statement` (`&self`), `transfer(other, 30)` (another instance), `await account.accrue(rate)` (an `async` member), `onChange(listener)` (a `Callback` Rust posts to, also from `accrue`'s task), `dispose()` and `using`; `book`, a `fn` without `pub`, is a helper TS does not see |
| A native component (Windows, macOS, Linux, Android) | `#[native_components(windows)]` (and `macos`, `linux`, `android`) on `fn components` in `native/src/lib.rs`, registering `rust-exports.meter` (`native/src/meter.rs`): the platform's progress bar on macOS, Linux and Android, drawn with Direct2D on Windows; the crate depends on each backend for its platform only | `const Meter = nativeComponent<{ value: number }>("rust-exports.meter", { props: ["value"] })`, then `<Meter value={spent() / 100} style={{ height: 8 }} />`; the hosts `nsh run`, `nsh test --target` and `nsh package` build register it, and elsewhere it is an empty view |
| A GPU renderer | `GpuRenderer for Pulse` (`native/src/pulse.rs`, `nsh-gpu`), registered as `rust-exports.pulse` with `gpu_renderer` in the `#[native_module]` function: it clears the box to a blue pulsing once every `period` seconds, on a render thread of its own at the display's rate, and emits `cycle` | `const Pulse = gpuView<{ period: number }, { cycle: { count: number } }>("rust-exports.pulse", { props: ["period"], events: ["cycle"] })`, then `<Pulse period={2} onCycle={({ count }) => pulses.set(count)}>…</Pulse>`, its children over what it draws; where no GPU renders it draws nothing of its own |

```sh
cargo build -p nsh-cli
./target/debug/nsh run examples/rust-exports              # or --target macos, ios, android, web, ...
./target/debug/nsh check examples/rust-exports            # the TSX against the generated declarations
cargo test -p rust-exports-native                         # the headless tests
```

`nsh` describes the crate with a small program of it and builds the app's hosts with it linked in (`docs/dev/tooling.md`, "Apps with Rust
components of their own"): TSX edits are hot updates, Rust edits rebuild and restart the app. The tests
(`native/tests/rust_exports/`) build `App.tsx` against the crate's set (`rust_exports_native::registry()`) and run it
headless with `nsh-testing`, press through its UI, check what each export shows, and check the declarations TSX
reads.

How each kind of export runs, crosses and is typed: [Building with Rust](../../website/docs/rust.md) and, for
NSH's developers, `docs/dev/rust-classes.md` (classes, module functions, callbacks) and `docs/dev/components.md`
(components). `examples/gallery-rs` is a whole app written in Rust.

### String children

A Rust component can read a JSX string child by declaring a regular value prop
named `children` with type `Prop<SharedString>`. The generated TSX API accepts
`<TextChild>literal</TextChild>` or `<TextChild>{source()}</TextChild>`. Read the
prop within a reactive computation or binding to follow updates. For arbitrary
renderable child nodes, use the `Children` slot type.

See `native/src/lib.rs` and `TextChild.tsx` for a runnable example.
