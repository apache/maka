<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# Native Shell (NSH)

This directory contains NSH from [`longbridge/nsh`](https://github.com/longbridge/nsh),
synchronized through revision `5adbb9e2c128fef505f2336b07817e14321c70b3` (0.11.0 + 179 commits).
The original import came from `M4n5ter/nsh`, branch
`tui/terminal-backend`, at `de176695240d550f2b303643b8019146c7989e7f`.

`upstream.json` records the original import and current upstream revision.
`files` holds SHA-256 hashes of the original source bytes; `file_sources`
identifies each file's upstream repository and revision. Local modifications
never replace those provenance hashes. The inventory records the upstream files
present in the maintained tree. Category B SIL OFL-1.1 font binaries
(including `katex.pack.zst`, example/test fonts, and `VariableWeightTest.java`
with an embedded base64 font) are excluded from the ASF source tree; when the
`math` feature is enabled on non-wasm targets, `crates/nsh-base/build.rs` packs
the KaTeX fonts into `OUT_DIR/katex.pack.zst` at build time from the external
`katex` npm package (`node_modules/katex/dist/fonts`, or `KATEX_FONTS`).
Original licenses, source, resources, tests and independent workspaces retain
their attribution.

Earlier backports (`#6306`, `#6358`, `#6812`), the 31 earlier upstreamed
patches (`#6875`, `#6877`–`#6895`, `#6897`–`#6902`, `#6904`–`#6908`), fixes
superseded by upstream 0.11.0 (inline Markdown image clamping `#7214`,
multi-digit ordered list indent `#7260`, cross-platform `blob:`/`data:` video
playback `#7801`, iOS navigation `TopChange`, Windows WebView2 `plan_place`
and AltGr dead-key `Translation`), and the 24 newly upstreamed patches
(`#7924`–`#7928`, `#7932`–`#7936`, `#7939`, `#7941`–`#7950`, `#8054`, `#8055`,
`#8060`) are now part of the synced upstream baseline `5adbb9e2c`. `quickjs-jit` and `quickjs-jit-stdlib`
align with upstream `=0.15.3`. Android local command opcodes sit at `77`–`79`
after upstream `73`–`76`, and `EventKind` aligns upstream `TextInput = 111`
ahead of local `Binary = 112`, `PointerLockChange = 113`, and
`PointerDelta = 114`. Other modules remain at their individual recorded
revisions.

## Upstream integration

Maka uses the canonical NSH component, event, ref, module and typed-style APIs.
Desktop `Input` uses the platform's native editing path; Windows uses upstream's
windowless RichEdit/TSF composition and window-specific IME association. The
structured skill composer uses RichEditor's schema and node-view model, as
upstream's structured editors do. NSH 0.7 moves `Speech` to `nsh-extra`; Maka
desktop dictation uses its own host binding.

Lists (including `display: none` retention), reactive item publication,
component event traversal, caller-scoped `HostCall::sender()` (`HostSender`),
iOS `AppOptions::host`, `TextView` `InContext<Image, TextViewImageContext>`
`renderImage` callbacks, input modality and focus-visible behavior use upstream
implementations. Immutable captured files
provide indexed rows through the same list items memo and cell publication,
without materializing a full JavaScript array. Cached cells distinguish their
current row assignment from retained content, so accessibility follows only
bound rows. Keyed changes use NSH's `ListDiff` and sibling placement logic.
AppKit uses the upstream keyboard monitor for both raw keys and scoped
shortcuts. Windows uses the upstream selection lifecycle when text changes.

Virtual-list scope replacement, pointer-focus override eligibility and GPU
surface collapse/static shader redraw use upstream #3516, #3532 and #3533.
The List items memo also drives empty, separator and viewability checks for
indexed sources. NSH's optional `Share` module now lives in `nsh-extra`;
Maka does not register it.

Asset builds use upstream app roots, package-relative paths and default unresolved-import errors; built-in plugin builds declare the Maka
repository as their shared root. Callers migrate with upstream rather than
keeping aliases or older implementations.

The iOS shell links [`nsh-system-controls` 0.2.0](https://crates.io/crates/nsh-system-controls/0.2.0)
(revision `3d984f8e4168a101c70ef0860537c8d8621edae4`) via the source-only
manifest patch in `third-party/nsh-system-controls` (bumping its NSH
dependency requirements from `0.8` to `0.10` until an official `0.10` release
publishes). Its Cargo dependencies share the host's vendored NSH types; the UI
compiler and runtime register the extension's own module.

Installed plugin modules are immutable compiled artifacts. A compiler contract
change requires rebuilding and repinning external UI packages; invalidating a
build cache alone cannot update installed modules. Built-in packages are rebuilt
and synchronized with the product.

`platform.idiom === "terminal"` distinguishes cell terminals from graphical
windows. `Environment::ctrl_for_command` maps Command shortcuts to Ctrl on
terminal surfaces. Desktop window operations take explicit `WindowRef` values.

## Retained local capabilities

- **Theme fonts:** Maka keeps the full CSS family list for platform fallback
  (#7297) unless the list starts with a system font. Upstream keeps only the
  first family. Preserve this distinction in theme import tests, including
  the numeric `font-weight-*` test added in the 0.9 sync.
- **Diff controls:** DiffView reserves scroll padding for floating iOS chrome and reports hunk bounds and scroll offsets in content coordinates. Line reveals use the viewport between the top and bottom insets. Changing padding moves hunk bounds but does not itself scroll the view. The iOS quote view opts in to tap selection in the code as well as the gutter; both report the displayed file number separately from the diff's internal text index.
- **iOS dictation:** The iOS shell registers only `nsh-extra`’s Speech feature.
  The iOS shell also reuses the Rust audio session and interruption observers for explicit Host dictation without invoking Speech recognition.
  Its iOS backend rejects recognizers without on-device support, requires
  on-device recognition, reports stop failures/timeouts instead of promoting partial
  text, and restores the prior audio session configuration after recording.
  Session-scoped AVFAudio observers end capture on interruptions, hardware route
  changes or engine reconfiguration; teardown runs off the notification queue.
  The iOS multiline Input accepts an `appendParagraph` native command to insert
  at UIKit’s live document end without relying on a selection from a JS snapshot.
- **iOS context menus:** Custom previews report when UIKit requests and releases them. Changing `previewRevision` refreshes the presented snapshot without moving the source view.
- **iOS glass:** A positive `glassContainerSpacing` groups descendant glass effects in a UIKit glass container on iOS 26 and later. The spacing is the merge threshold in points, not a layout gap.
- **iOS bounded row pans:** `panActivation.swipeX` opts a native pan into single-touch recognition, view-local edge exclusion and clamped horizontal values with immediate reversal. The gate and pan check event-wide touches on start and move; the root tracker interrupts an existing swipe even when its stationary finger is on a different row. The gate leaves rejected touches to scrolling. Other platforms and ordinary pans retain their existing behavior.
- **iOS pan activation:** Non-edge horizontal pans and their responder gates
  yield touches on selection handles and horizontally scrollable descendants.
- **iOS keyboard:** The iOS test agent also finds native controls in the
  active input accessory.
  Titled keymap bindings expose discoverable UIKit Command shortcuts. The
  active keymap resolves both menu items and dispatch against editor focus.
  Programmatic Input selection leaves marked text and its caret alone, just
  like insertion. Multiline replacements use UIKit’s own undo manager.
- **iOS accessibility:** The optional `ios.largeContentSymbol` enables UIKit’s Large Content Viewer with an SF Symbol and the current accessibility label. Input labels and identifiers belong to the UIKit editor, not its decoration container, and survive an editor swap. A Sheet grabber can style its visible decoration independently of its touch and accessibility frame.

- **Picker uploads:** `JsHost::blob_bytes` shares bytes from a live object URL
  in the calling VM without deriving an image cache key on the VM thread.
- **iOS file intake:** Picker, paste and drop reads share a resident byte budget
  with scans, encoded photos and movies. PastedFile shares ImageData with JS
  rather than copying bytes. The picker rejects incomplete selections and
  reports excess file counts with `PICK_LIMIT` instead of truncating them.
- **iOS file drops:** Hosts can opt a view's `nativeID` into bounded
  `onFileDrop.files` via `Components::register_file_drop_contents`. This uses
  NSH's picker limits and existing `FileContents` event instead of making
  another temporary copy or granting a path. Only external files qualify.
  Entry reports unknown MIME slots up to the limit plus one (forbidden);
  leave fires at release. Failed or timed-out batches deliver empty files.
  A later drop supersedes a stalled contents batch; mixed file/non-file drags
  are consistently rejected; `nativeID` rebinding also clears pending drops.
  Other views use upstream's listener-scoped URL drop delivery (#6887).
- **Terminal transport:** `crates/nsh-terminal` and `third-party/icy_sixel`
  provide Kitty, Sixel and iTerm2 pixel transport, shared with the AppKit and
  Direct2D offscreen terminal surfaces and the TUI image store. GPUI and its
  embed example remain retired.
- **Linux embedded loading:** both configured and default engine loading read the standalone flag from the owning surface, matching the upstream ownership move.
- **Embedding and packages:** `EmbeddedHost` binds the main `AppView` window to
  `ROOT_ID` and already mounts plain JS roots inline (#3528). Configured host loading, lazy plugin chunks,
  `import.meta.assetBase` resource namespaces, main-thread lifecycle hooks and
  terminal inspection are required by Maka's shells and plugin composition.
- **Scroll ordering:** Before a subscribed drag, momentum or scroll-end
  event, the engine flushes only that view's pending scroll, even inside
  its throttle interval. Other views keep their normal coalescing.
- **Source-aware reading:** TextView preserves canonical source identity,
  byte offsets and reading anchors through Markdown rendering and repair.
  With `sourceId`, new Markdown sources up to 8 KiB without parser plugins
  share a synchronous parsing budget of 3 ms per 16 ms on the engine thread.
  Background parsing keeps the previous display for appends, streaming-mode
  transitions, and extension updates on the same `sourceId`, and starts new
  sources with empty provisional rows. Only a failure of the current request
  displays literal text.
  Passage marks highlight continuously across `Inline::Link` (suppressing
  the outer link underline and leaving link press intact, without reporting
  link-only matches as prose hits) and mark `Inline::Code` pills atomically.
  `TextView.headingOffset` reports the laid-out top of a heading by block
  index without switching the document to a virtual list.
  `TextView.virtualized` allows opting out of parent-viewport list
  virtualization while keeping `sourceId` text anchors, `contentStyle` spacing
  and padding, and non-circular flex layout for block images inside
  shrink-to-fit containers (desktop and terminal); `Core::check_attachments`
  clears cached `attachment_width` when an attachment's layout dirties so
  asynchronously sized images inside shrink-to-fit text blocks expand to their
  loaded width before re-clamping.
  Custom Markdown image renderers expose their own accessible
  controls instead of a labelled wrapper that hides them from screen readers.
  List `viewabilityConfig.viewportInset` excludes floating chrome from the
  reported range and coverage threshold without changing layout or scrolling.
  List geometry replays pending instant scrolls without projecting animated
  targets; end-follow tolerates platform rounding without quantizing reading
  anchors or native overscroll (unreported shrink clamping is now upstream
  via #6904).
  Markdown without source mapping uses the upstream incremental parser,
  including chunked reads for long documents with eligible plugins.
  RichEditor exposes leased geometry for the composer and terminal surfaces.
- **Input ordering and focus fences:** `inputAction`, `ScrollIntent` and
  macOS focus-event fences (`hold_nsevent`) preserve editor actions, IME, paste
  and reload ordering. Subtree-scoped key bindings use upstream
  `onFocusIn`/`onFocusOut` with conditional `keymap.bind` (and `forFocus` /
  `overFocused`); the former `within`/`fallback`/`focusedWithin` vendor patch
  is retired. The local macOS patch fences native editor focus even without
  a direct `onFocus` listener, so queued shortcuts wait for ancestor
  `onFocusIn` bindings to reach the platform.
  Upstreamed and retired from the local patch set: `ReadonlyListSource`
  (#4272), list scroll replay refinements (#4257), RichEditor runtime Tab
  fall-through and read-only hidden input (#4225), conceal/replacement
  decorations (#4217), popup `close_on_escape` (#4108), Android read-only
  soft-keyboard suppression (#4560), browser DOM `IdTable` / generational
  `Rows` reclamation (#4463), reactive memo/effect throw fixes (#4459,
  #4460, #4464, #4470), macOS IME prefix preservation after clearing editor
  input (#5767), macOS active-focus-window control focus release (#5768),
  `Graph::parent` generation guard (#5913), VM callback ownership guard (#5915),
  Apple CoreText CJK `lineHeight` (#5916), Windows verbatim path matching (#5917),
  Windows `SendMessageTimeoutW` rollback (#5918), Windows tray/edit popup screen
  anchoring (#5919), `zh-TW`/`zh-HK`/`zh-MO` traditional hour suffix (#5920),
  shader readback clear test (#5921), `DiffView` root scroll view (#5922),
  scroll cross-axis clamping (#5923), recycled list cell `Position::is_bound`
  (#5924), TUI bare `Ctrl+C` selection copy (#5925), RichEditor IME shortcut
  release (#5930), non-text `LineEdge` navigation (#5932), parallel Brotli-8 web
  precompression (#5935), desktop inline-link context-menu hit-testing (#5936),
  iOS background color-scheme guard (#5937), iOS docked keyboard layout guide
  reconciliation (#5938), macOS paste non-TIFF fallback (#5939), macOS inline
  attachment cell-box materialization (#5940), macOS narrow-sink IME anchor
  guard (#5941), macOS reparent in-tree pad & composition finish (#5942),
  macOS hidden leaf test-agent bounds suppression (#5943), Windows single-line
  RichEdit vertical centering (#5944), Windows IME window targeting & composing
  shortcut yield (#5945), Windows per-window modal focus scope (#5947),
  cross-desktop pointer release invalidation guards (#5948),
  startup `UrlScheme` `MountSink::handled` accounting (#5988),
  `RichEditor` coalesced copy binding stability (#5989),
  detached component shortcut eviction before `Op::Release` (#5991),
  Windows popup swap-chain device-loss recovery (#5994),
  Windows clipboard paste file/image deduplication (#5995),
  Windows `pointerEvents: none` non-layered popup pass-through (#5996),
  Windows multi-window popup dismissal on `WM_ACTIVATE` (#5997),
  Windows `CF_DIB` alongside `PNG` clipboard image export (#5998),
  DataTable auto-fit column borrow release (#6875), bound root style
  preservation across app style updates (#6877), terminal bracket/backslash
  control bytes (#6878), departing page transition callback retention (#6879),
  TUI Enter/Space focused control activation (#6880), CLI checkout discovery
  fixture isolation (#6881), iOS non-directional input accessory focus
  preservation (#6882), iOS single-settlement deferred dialog dismissal
  (#6883), macOS layer-backed text accessibility test lookup (#6884), iOS
  cancelled back-swipe hold test (#6885), macOS multiline input wheel routing
  (#6886), iOS listener-scoped pending file URL drops (#6887), Windows paste
  enablement for files/HTML (#6888), Windows secondary app-window taskbar
  progress restoration (#6889), Windows secondary app-window DPI refresh
  (#6890), Windows maximized auto-hide taskbar gap (#6891), Windows full-display
  overlay levels (#6892), Windows AltGr shortcut suppression (#6893), Windows
  `ShellExecuteW` return-value errors (#6894), Windows DPI-aware restored
  centering (#6895), Windows Win32 shell path normalization (#6897), Windows
  child HWND focus reclamation (#6898), Windows fractional canvas text advance
  (#6899), Linux tray `ItemIsMenu` `PropertiesChanged` (#6900), macOS
  first-frame autofocus wait (#6901), macOS press cancellation on key-window
  loss (#6902), end-follow unreported shrink clamping (#6904), JS responder
  release on subtree removal (#6905), `LocalEngine` pre-`set_wake` host wake
  (#6906), retained JS row refresh on non-column updates (#6907), and single
  parent-viewport row anchoring (#6908).
  Declined upstream `Image.retainPrevious` (#4200) is
  removed; Maka's `LiveImage` uses keyed `<Image>` frame slots instead.
  Retained local extensions include `nsh-updater` `Staged::scratch_dir()`,
  video `captureFrame`, global `font_weight_offset`, desktop UI hot-reload
  fences, overlay focus-loss dismissal, macOS optional `ControlsOffset.y`,
  Windows per-root single instance / tray handoff, and macOS/Windows
  passive-shift press recovery.
- **Localization and TUI:** Maka's CJK locale and international formatting
  support and bandless selection and focus marks remain local extensions.
- **Native lifecycle:** terminal surfaces keep host ownership of windows and
  event loops while honoring menu labels, quit requests and system session
  termination. Stopping an engine revokes its input and frame receipts.
- **Shader submission and retirement (upstream #3534):** Metal uploads and
  surface copies share the submission queue with surface and readback draws.
  Apple and Windows surface pools keep frames that finish during collection
  when they are newer than the selected frame.
  `ShaderView::set_size` synchronously retires displayed/in-flight frames and
  active transitions on zero-area collapse, keeps collapsed and idle
  transitions off the frame clock, and platform layout hooks clear displayed
  surfaces and child masks immediately (including UIKit and desktop root
  resizes for screen shaders).
- **Page transition events:** An iOS programmatic pop captures the outgoing
  controller before UIKit changes the stack (removed-page JS transition
  callback retention is now upstream via #6879).
- **iOS tabs and glass:** `nsh/mobile` adds `TabView`, a `UITabBarController`
  hosting existing navigation stacks. On iOS 26 it follows scroll minimization
  and `UITabAccessory` placement traits; older systems host the accessory
  above the bar or safe bottom. `tabBarHidden` hides both without unmounting
  the accessory. Moving its content out of the hidden layout wrapper keeps
  dialog zoom sources visible. `hasLiquidGlass` reports native material support.
- **TextView code zoom:** With `codeBlockZoom`, each built-in code block registers
  an opaque shared element key returned as `zoomSource` on its actions.
  Mounted blocks track changes to the opt-in. UIKit page zoom providers
  only return visible views inside the transition's source controller.
- **iOS dialog zoom:** Dialogs accept the page `ios.zoomTransition`
  shared key. Sheets request zoom with UIKit's own detent and dismissal
  gestures. A matching full-screen dialog element aligns the fitted picture with the
  source crop. UIKit resolves the current weak source for presentation and
  return, and owns downward interactive dismissal at minimum magnification.
  Escape freezes the return alignment and retains a resizable snapshot until
  dismissal; modal zoom targets are resolved after the batch creates views.
  Dialog `onOpen` reports whether UIKit installed zoom for this presentation,
  so an app can leave the fallback pan to UIKit or its own gesture, not both.
- **iOS header transitions:** Header items can opt into UIKit 26 transition matching with `transitionId`, independent of the page-local key, menu and handler.
- **iOS header menus:** UIKit actions and queued selections keep their original
  JS menu binding alive across header updates and prop removal. The last native
  reference wakes the VM to release callbacks; disposing the page cancels them.
- **iOS navigation:** the persistent system tab bar reconciles directly with
  the visible stack at `didShow`, even when UIKit still exposes the finished
  transition coordinator. A coordinator that refuses an animation does not
  drop the bar update. (Earlier backports `#5502`, `#5326`, and `#5316` are
  now part of the synced upstream baseline `5d7c37b26`, including Android
  `CoverDecode.java`.)
- **iOS image decoding:** ImageIO selects a bounded single-frame raster size
  and uses a 64 MiB decoded-frame budget. Animations that don't fit show their
  first frame rather than accumulating all frames in memory. Once a native zoom
  settles, inline images re-decode from their mounted bytes at the zoomed pixel
  size, within the same bounds, without another download or app load event.
  Natural-size decodes keep Canvas crop coordinates intact when the raster
  fits the byte budget, even past the view-sized long-edge limit.
- **Isolated `<PluginSurface>` sub-surfaces:** `nsh-core`, `nsh-js`,
  `nsh-engine`, `nsh-platform-macos`, `nsh-platform-windows`, and `nsh-testing`
  provide a first-class `<PluginSurface>` element that verifies optional
  SHA-256 `contentHash` and compiles untrusted JS source on the child engine
  thread into a bounded, content-addressed process-local bytecode cache (never
  loading external bytecode), then executes it inside a dedicated sandboxed
  QuickJS VM with enforced heap/stack/CPU limits, physically stripped
  host/system modules and globals, and a frozen `SpaceBridge` primitive
  (`postMessage`, `postBinary`, `onMessage`, `onBinary`) supporting zero-JSON
  `Uint8Array` binary framing with bounded pre-copy validation and microtask
  draining (`run_jobs`). Detaching (`Remove`) stops the child VM immediately
  without waiting for JS GC, re-inserting (`Insert`) restarts cleanly from
  retained props, and child `env.window` tracks each surface's own laid-out
  bounds. On Windows the plugin renders into a DirectComposition portal
  in host paint order. A message-only HWND receives engine and frame wakeups.
  The displaying window routes pointer, keyboard, and IME input through NSH.
  `nsh-platform-ios` `SurfaceOptions::ui_sets` / `AppOptions::ui_sets`
  allow selecting per-surface native registries so guest surfaces never
  inherit host-private modules, and `nsh-platform-web` / `nsh-platform-android`
  keep event and JNI batch encodings aligned.
- **Windows DirectWrite text contrast:** `nsh-platform-windows` keeps Windows'
  native `1.8` gamma and `0.5` enhanced-contrast floors and aligns grayscale
  enhanced contrast with ClearType contrast so dark-on-light CJK strokes are
  not over-bolded while still honoring higher ClearType Tuner values.
- **Markdown heading-after-rule part:** `nsh-base`'s `TextView` exposes
  `Part::HeadingAfterRule` (`headingAfterRule` in generated UI declarations)
  when a heading immediately follows a horizontal rule (`Before::Rule`),
  letting chat Markdown stylesheets tighten the rule-to-heading gap without
  changing ordinary heading spacing.

## Maintenance and verification

On macOS, a queued window resignation captures the close-on-blur policy at the
time focus was lost and rechecks the current policy and key window at delivery.
Autofocus completion and cancellation release buffered keyboard input, including
when an unattached input exhausts its focus attempts (waiting for a newly
opened window's first frame is now upstream via #6901). The local macOS input
patch hides only lifted editor pads when a subtree detaches, keeping in-tree
pads available for autofocus, and preserves `input_paused` guards around
upstream's multiline wheel routing (#6886). Replayed native keys retain their
originating window rather than being dispatched to the main window.
Opening a non-focusable AppKit panel keeps the active native editor focused
in its own window. Hover is picked again when such a panel stops passing
mouse events through, even if AppKit omits the entry event.

The Web mouse fixtures use upstream's pointer metadata assertions (#3566).
AppKit selection drags use accessibility frames converted to window
coordinates (layer-backed text lookup via accessibility is now upstream via
#6884).

Compare retained changes against each recorded upstream baseline. Remove local
patches when upstream supplies the same behavior; migrate all product, plugin,
fixture and build consumers together. Keep provenance, generated declarations,
browser bootstrap, dependency notices and CI input/archive coverage current.

Maka's `scripts/ci.mjs` owns the verification entrypoints. Relevant checks include
core/runtime and component behavior, application contracts, TUI and native
terminal input, plugin resource packaging and platform-native integration.
Windows RichEdit/TSF and AppKit behavior require their respective native runners.
