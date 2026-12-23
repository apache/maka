# Embedding NSH in an iOS app

`main.swift` is an existing UIKit app that shows a NSH app below its own
native views.

1. Add `dist/nsh/embed/ios/NativeShell.xcframework` (or `NativeShellDev.xcframework` for
   development builds) to the app target (`cargo xtask ios-embed` builds both). Swift code then
   `import NativeShell`.
2. Build the NSH bundle and add the output folder to the app's resources as
   `nsh`: `nsh build ../embedded --release --out nsh`.
3. Create an `NshAppView` (a `UIView`), add it to a view hierarchy and call
   `try app.loadBundle(at:)` with the URL of `nsh/bundle.nshc`. The app stops when the view is deallocated.

Signed packages (`nsh publish`; see `docs/dev/signed-packages.md`), e.g. updates the app downloads:

```swift
let trust = try NshTrust(stateDirectory: applicationSupport.appendingPathComponent("nsh"))
try trust.addRoot(rootPublicKey)                 // root.pub from `nsh keygen`
let profile = NshTrust.hostProfile               // JSON: send it where packages come from
let info = try await app.loadPackage(at: downloaded, trust: trust)
```

`loadPackage` verifies off the main thread and throws why a package was refused (the running app
stays). Bytecode files only load from inside the app bundle: downloaded code must come as a signed
package (or JS source).

Native components: the app's own views, used from JS with `nativeComponent` (`nsh/native`).
`main.swift` registers `embed.badge`, which `examples/embedded` shows:

```swift
app.register(component: "embed.badge") { context in Badge(context) }  // Badge: NshComponent
```

The component gets its props (`setProp`, JSON as Foundation objects) and commands, emits events with
`context.emit("tap", ["count": n])` and may report its size with `context.setSize(_:)`.

Scroll views: native UI that moves with the app's content in every frame watches a `<Scroll>` by its `nativeID`.
`main.swift` follows `embedded.scroll`, the app's page, and scrolls it back to the top:

```swift
app.watchScroll("embedded.scroll", self)              // NshScrollWatcher: onAttached(_:) / onDetached()
handle.onScroll { x, y, dx, dy in … }                 // main thread, in the frame of the scroll
handle.stopScrolling()
handle.scrollBy(dx: 0, dy: -handle.scrollY, animated: true)
```

The app and its host also talk without a view, through the view's channel (`nsh/host` in the app):

```swift
app.params = ["user": "Ada"]                         // host.params, read when the app starts
app.handle("time") { _ in ["time": now()] }          // answers `await host.call("time")`
app.handle("tapped") { data, _ in log(data) }        // hears `host.post("tapped", …)`
app.send("message", ["text": "Hello"])               // `host.on("message", …)` in the app
```

Handlers run on the main thread; an `async throws` handler's result answers the call and an error it throws rejects
it, and `{ data, reply in … }` answers later with `reply.resolve(_:)` / `reply.reject(_:)`, from any thread.

Scenes and links: the window lives in a scene, as UIKit's scene life cycle wants. `AppDelegate` names
`SceneDelegate` in `application(_:configurationForConnecting:options:)`, as NSH's own iOS runner does, so the
Info.plist needs only `UIApplicationSupportsMultipleScenes` (`false`). The scene hands the links that open the app,
at launch (`connectionOptions`) and while it runs, to the view, which gives the NSH app the links it claims
(`UrlScheme.on("open")`):

```swift
func scene(_ scene: UIScene, openURLContexts URLContexts: Set<UIOpenURLContext>) {
    for context in URLContexts { app.openURL(context.url) }        // a custom scheme's link
}
func scene(_ scene: UIScene, continue userActivity: NSUserActivity) {
    if let url = userActivity.webpageURL { app.openURL(url) }        // a Universal Link
}
```

Theme overrides: "Brand" puts the host's brand over the app's theme. The tokens of a theme file
(`nsh.json`'s `"theme"` format) win over the app's of the same names, light and dark, and
classes such as `bg-primary` restyle at once; `nil` gives the app its own theme back:

```swift
try app.setThemeOverrides(##"{ "cssVars": { "light": { "primary": "#e11d48" } } }"##)
```

With `NativeShellDev.xcframework`, `try app.connectDevServer(URL(string: "ws://127.0.0.1:8790/ws")!)`
loads from `nsh dev` instead and reloads on every change.

`NshAppView` is main-actor isolated; `NshTrust` is thread-safe. The host view controller can forward
the app's status bar: `NshAppView.preferredStatusBarStyle`, `.prefersStatusBarHidden`,
`.preferredStatusBarUpdateAnimation`, and the orientations of the page shown:
`NshAppView.supportedInterfaceOrientations` (`nil` when no page sets them).
