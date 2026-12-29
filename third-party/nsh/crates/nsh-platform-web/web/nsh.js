// The browser side of nsh's WebAssembly runtime (`nsh-platform-web`):
// loads `nsh.wasm`, runs an app bundle and mounts what the core commits as
// DOM elements. The core lays everything out, so every view is an
// absolutely positioned element at the frame it was given; this file only
// assigns frames and the CSS the Rust side made, draws text runs at their
// laid-out positions, and turns pointer, keyboard and scroll input into
// engine events.
//
//   const player = await createPlayer(container, { wasm: "nsh.wasm" });
//   await player.runModule("app.js");
//
// Apps run on the browser's own JavaScript engine, in a realm of their
// own (`browser/runtime.js`): `runModule` runs a module by URL,
// `runSource` one given as source text (the development host's bundles),
// `hotUpdate` applies the dev server's hot updates in place.
//
// Options: `wasm` (its URL, or a `Response` promise), `glue` (the URL of
// the wasm-bindgen glue of a runtime whose crates call JS through
// wasm-bindgen, which the CLI writes next to it; each player imports an
// instance of its own), `assetBase` (where `asset:/<path>` is served) or
// `assets` (a map from `<path>` to its URL, as `nsh package --target web`
// writes it; relative URLs, these and the others, resolve against the
// page's `document.baseURI` as the player is made, or `baseURL`:
// `player.baseURL`), `baseURL` (the site's base, which the app's relative
// URLs and addresses resolve against instead of the page's: a page served
// at its app's routes names it so, as a strict `base-uri` refuses a
// `<base href>`),
// `readAsset(uri)` (the bytes of an asset the engine needs at
// once, a font: a `Uint8Array` or null), `data` (the URLs of the files the
// runtime fetches when it first needs them, by name, as `nsh package
// --target web` writes them: `{ syntaxes: "nsh-syntaxes.<digest>.bin" }`;
// by default `nsh-<name>.bin` next to this file), `prepareChunk(id)` (a
// promise for what chunk `id` needs once it
// runs, such as fonts for `readAsset`; awaited with the chunk's download),
// `prefetched(url)` (a response promise the page already requested for a
// side module's `url`, taken instead of fetching it again, or undefined),
// `dark`, `idiom` ("phone", "pad" or "desktop" instead of the one the
// pointer and the viewport suggest), `dialogs` ("viewport": `Dialog`,
// `Sheet` and `AlertDialog` cover the whole window, in the browser's top layer, rather
// than the container, which they cover by default and in browsers without
// popovers), `embedded` (true: the page embeds the player in part of
// itself, and swipes the app does not take scroll the page; by default
// only in an iframe), `overlay` (false: no error box), `onError`, `onLog`, `host`
// (the functions `nsh/host`'s `host.call(name, args)` reaches: an object
// whose `call(name, args)` returns the result or a promise of it; a throw
// or a rejection rejects the app's call; its optional `post(name, args)`
// takes the app's `host.post`, which goes to `call` without one, its result
// and failures dropped; without it `host.available()` is
// false). The page sends
// `host.on` listeners events with `player.hostEvent(event, payload)`
// (JSON; it throws when the payload is not); events sent before the app
// runs are delivered, in order, once it starts.
//
// `player.registerComponent(name, factory)` registers a native component
// (`nativeComponent(name)` in the app) before the app runs, as a page's
// host module (`createHost(player)`) does: a factory gets
// `ctx.emit(name, data)`, which reaches the app's `on<Name>`, and
// `ctx.setSize(width, height)`, the size its style leaves open, and
// returns `{ element, setProp(name, value), command?(name, args),
// destroy?() }`: `element` fills the view, `setProp` gets each prop as it
// changes, `undefined` for one removed. Names starting with `nsh/` are
// NSH's own.
//
// A split bundle (`nsh build --split`) loads its chunks on demand: from
// `chunks[id]` when given (`app.<digest>.js` on a CDN), else `id` relative
// to the entry:
//
//   await player.runModule("app.js", { chunks: { "Screen.js": "/app.3f2a.js" } });

const ROOT_ID = 1;
const PRESSED = 1;
const HOVERED = 2;
const FOCUSED = 4;
/** `KeyboardEvent.key`s of modifiers: pressed alone, they leave the input
 * modality as it is (`inputWith`). */
const MODALITY_KEYS_SKIPPED = new Set(["Shift", "Control", "Alt", "AltGraph", "Meta", "CapsLock", "Fn", "Hyper", "Super", "OS"]);
/** Whether keydown `e` is a shortcut, held with Command, Control or Alt
 * and not typing AltGr's character (`Modifiers::holds_shortcut`): as
 * browsers decide `:focus-visible`, it leaves the input modality as it is. */
const modalityShortcut = (e) =>
  (e.metaKey || e.ctrlKey || e.altKey) && !e.getModifierState?.("AltGraph");
const PRESS_EVENTS = ["onPress", "onLongPress", "onPressIn", "onPressOut"];
/** A view listening to one of these receives files dragged in from the system. */
const FILE_DROP_EVENTS = ["onFileDrop", "onFileDragEnter", "onFileDragLeave"];
/** The most files one drop reads, and the most bytes it reads in all (as `Picker.pickFiles`). */
const FILE_DROP_LIMIT = 100;
const FILE_DROP_MAX_BYTES = 512 * 1024 * 1024;
/** The press listeners other than `onLongPress`, which alone leaves the taps to the views around. */
const TAP_EVENTS = ["onPress", "onPressIn", "onPressOut"];
const MOUSE_EVENTS = ["onMouseEnter", "onMouseLeave", "onMouseMove"];
/** The DOM's `buttons` bits, in the order a held button is named by. */
const MOUSE_BUTTONS = [[1, "left"], [2, "right"], [4, "middle"], [8, "back"], [16, "forward"]];
/** The DOM's `button` numbers, in the order a released button is named by. */
const MOUSE_BUTTON_NAMES = ["left", "middle", "right", "back", "forward"];
/** The DOM's `buttons` bit of each `button` number. */
const MOUSE_BUTTON_BITS = [1, 4, 2, 8, 16];
/** The keys whose press or release is reported as a mouse move. */
const MOUSE_MODIFIER_KEYS = new Set(["Control", "Alt", "Shift", "Meta"]);
/** A link the browser can open itself, drawn as an `a`: a `Link` with an
 * `href`, and a link of text that goes somewhere (`fillRun`). */
const LINK_SELECTOR = "a.nsh-v[href], a.nsh-link[href]";
/** The schemes of the addresses a link of text is drawn as an `a` for
 * (`textLinkAddress`): what a browser opens from a page. */
const TEXT_LINK_SCHEMES = new Set(["http:", "https:", "mailto:", "tel:"]);

/**
 * Whether pointer event `e` holds a modifier key. A click with one on a link
 * (`LINK_SELECTOR`) is the browser's, which opens the link in a new tab (Cmd
 * or Ctrl), a new window (Shift) or downloads it (Alt); a plain one is the
 * app's (`installInput`, `pointerDown`).
 */
function heldModifier(e) {
  return e.metaKey || e.ctrlKey || e.shiftKey || e.altKey;
}

/**
 * Whether boundary event `e` (`pointerenter` / `pointerleave`) of view `el`
 * has the pointer come from, or go to, somewhere in `el`: it neither entered
 * nor left. Chromium sends boundary events to a pseudo-element the pointer is
 * on (`hitSlop`'s `::before`) as to a child, retargeted to its view, while an
 * ancestor listens to them in the capture phase: the mouse going from the
 * view's slop or padding onto a child left the view, and coming back entered
 * it. Coming in over the slop, it enters twice in one input, and going out
 * over it leaves twice (`installMouse`).
 */
function withinView(el, e) {
  return !!e.relatedTarget && el.contains(e.relatedTarget);
}
// What lays out a field's text, copied to the hidden copy that finds its
// caret (`caretBounds`).
const CARET_STYLE = [
  "direction", "boxSizing", "width", "height", "borderTopWidth", "borderRightWidth", "borderBottomWidth",
  "borderLeftWidth", "borderStyle", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft", "fontStyle",
  "fontVariant", "fontWeight", "fontStretch", "fontSize", "lineHeight", "fontFamily", "fontFeatureSettings",
  "fontVariationSettings", "textAlign", "textTransform", "textIndent", "letterSpacing", "wordSpacing", "tabSize",
];
/** `accessibilityRole`s whose ARIA role has another name; others are the same. */
const ARIA_ROLES = {
  none: null, header: "heading", image: "img", imagebutton: "button", keyboardkey: "button", adjustable: "slider",
  search: "searchbox", textbox: "textbox", text: null, summary: "status", togglebutton: "button",
  dropdownlist: "combobox",
};

/** The roles ARIA allows `aria-valuenow`, `aria-valuetext`, `aria-valuemin`
 * and `aria-valuemax` on (ARIA 1.2, range widgets). */
const RANGE_ROLES = new Set(["slider", "scrollbar", "spinbutton", "progressbar", "meter"]);

/** Reconcile accessibility props with the element's current attributes. */
function setAriaAttribute(el, name, value) {
  const next = value == null || value === false ? null : String(value);
  if (el.getAttribute(name) === next) return;
  if (next === null) el.removeAttribute(name);
  else el.setAttribute(name, next);
}

/** Elements a browser's Tab stops at without a `tabindex` (`elementTag`'s
 * links and `web={{ element }}` values). */
const NATIVE_STOPS = "a[href], button, input, select, textarea, summary, [contenteditable]";

/** Elements that can be Tab stops (`trapTab`, `overlayTab`): those with a
 * `tabindex` of 0 or more among them are. */
const TAB_STOPS = "[tabindex], input, textarea, select, button, [contenteditable]";

/**
 * The HTML element a view or text is drawn as, from what its props say it
 * is: a heading (`role="header"`, `h1` to `h6` by `accessibilityLevel`,
 * `h2` without one, as ARIA's default), a link (`role="link"` with an
 * `href`, as `Link` sets), else the element `web={{ element }}` names, else
 * a `div`.
 */
export function elementTag(props) {
  if (props.element) return props.element;
  if (props.role === "header") return `h${Math.min(6, Math.max(1, props.level ?? 2))}`;
  if (props.role === "link" && props.href != null) return "a";
  return "div";
}

/** How far a refreshable scroll view is pulled to refresh, and the room its spinner takes while refreshing (as on Linux and macOS), unless the app draws its own indicator (`refreshIndicator`: its height is both). */
const REFRESH_PULL = 64;
const REFRESH_SPACE = 56;
/** How far a touch moves before its drag takes an axis (`nsh-core`'s
 * `input::PAN_SLOP`): less than the browsers' own, so the move that
 * decides comes before they start scrolling. */
const PAN_SLOP = 6;
/** How far from where it went down a touch may still start a pan that left
 * its first way to scrolling: past the browsers' slop, where they have
 * begun to scroll what they can, and near enough that the view does not
 * jump to the finger. */
const PAN_TURN = 24;
/** Euclidean distance (points) a pointer moves before a press or auxiliary
 * click is cancelled (`nsh-core`'s `input::PRESS_SLOP`). */
const PRESS_SLOP = 10;
/** How far apart (points) a finger may go down for two taps to be
 * consecutive (`nsh-core`'s `input::TAP_SLOP`), and how quickly after the
 * last one a press counts on (ms). */
const TAP_SLOP = 24;
const DOUBLE_CLICK_MS = 500;
/** One Ctrl + wheel notch's scale and size in points (`ZOOM_STEP` and
 * `ZOOM_NOTCH` of `crates/nsh-core/src/input.rs`: three lines of 16). */
const ZOOM_STEP = 1.1;
const ZOOM_NOTCH = 48;
/** How long an announcement stays in the live region (ms) before it is
 * cleared, so it is not left in the accessibility tree after it is read
 * (as React Aria's `LiveAnnouncer` does, after the same 7 s). */
const ANNOUNCE_CLEAR = 7000;
/** Desktop scroll bars (`showBar`): thickness, margin, the band along the
 * edge a press grabs (points), and how long a shown bar stays (ms). */
const BAR_THICK = 4;
const BAR_MARGIN = 2;
const BAR_GRAB = 12;
const BAR_HOLD = 700;
/** How long the thumb's fade takes (ms): `.nsh-bar > div`'s transition. */
const BAR_FADE = 300;
/** How long (ms) an animated scroll command of the core's takes here, the
 * length its own animation runs for on the other platforms (`nsh-core`'s
 * `scroll::ANIMATION`, eased out cubically): the browser's
 * `behavior: "smooth"` takes about a second over a long distance, and
 * starts over every time a command retargets it, which a list does as it
 * measures the rows the scroll passes. */
const SCROLL_MS = 300;
/** The browser's momentum or a snap moves (the test agent's `animating`)
 * while its scroll events come at most this far apart, for this long at
 * most: browsers without `scrollend` never end it. */
const MOMENTUM_QUIET_MS = 250;
const MOMENTUM_MOST_MS = 5000;

/** The fades at the start (top / left) and end (bottom / right) of a scroll
 * view's axis (`fadingEdgeLength`, `[start, end]`), `viewport` long, over
 * content `total` long scrolled `offset` from its start: each `[length,
 * strength]`, the content's opacity running from `1 - strength` at the edge
 * to full `length` in. `nsh_core::scroll::fading_edges`, which every
 * platform fades by, so the fade looks the same wherever it is drawn. */
function fadingEdges([start, end], viewport, total, offset) {
  const clamp = (v, lo, hi) => Math.min(Math.max(v, lo), hi);
  const half = Math.max(viewport / 2, 0);
  const max = Math.max(total - viewport, 0);
  const edge = (length, beyond) => {
    length = Math.min(Math.max(length, 0), half);
    return [length, length > 0 ? clamp(beyond / length, 0, 1) : 0];
  };
  return [edge(start, clamp(offset, 0, max)), edge(end, clamp(max - offset, 0, max))];
}

/* Keyframe animations (animate-spin, -ping, -pulse, -bounce) run with
   animation-composition: add: their transforms follow the view's own (as the
   native backends apply them), and --nsh-ko is added to 1 to make the factor
   the view's opacity is multiplied by (opacity: calc(<opacity> * var(--nsh-ko))). */
/** Screen motion (the Linux backend's): a push or pop slides for SLIDE_MS
 * while the screen under it moves by PARALLAX of the width, a fade takes
 * FADE_MS, both easing out cubically (1 - (1 - t)^3, exactly). */
const SLIDE_MS = 300;
const FADE_MS = 200;
/** How long a back that popped pages waits for the app's answer (a page's
 * `onDismiss` follows its slide; an app's own motion may last longer)
 * before its address is the app's `change` (`settlePop`). */
const POP_ANSWER_MS = 1500;
const PARALLAX = 0.3;
const EASE_OUT_CUBIC = "cubic-bezier(0.333,1,0.667,1)";
// Browsers that order Tab and screen readers by `reading-order`
// (`orderReading`); the others keep the DOM's order.
const READING_ORDER = typeof CSS !== "undefined" && !!CSS.supports?.("reading-flow", "source-order");
/** How far back a pointer's velocity is measured (ms). */
const VELOCITY_WINDOW = 100;
/** How long a tap's press on a field waits for the focus the mouse events
 * the browser makes of the tap give it (`awaitFieldFocus`): they follow
 * the lift at once, or after a double tap's wait (about 300 ms). */
const FIELD_PRESS_WAIT_MS = 1000;
/** How long after something animated comes due a timer makes it happen
 * when no animation frame did (`keepDeadline`, `moveScreens`, ...): more
 * than a frame, so that while the page shows its frames always come first. */
const LATE_MS = 50;
/** How long after its time a frame's `requestAnimationFrame` callbacks may
 * run and still step the native animations at that time (`frameTime`):
 * later than that, a task held the frame. */
const FRAME_HELD_MS = 16;
/** How long a dialog waits for the two frames before it comes in
 * (`present`): far more than two frames, so it only waits that long while
 * frames stop (a hidden tab). */
const ENTER_LATE_MS = 250;
/** How long a side module's download may go without progress (no response
 * yet, or no new bytes of its body) before a load that asks for the module
 * again gives it up and requests the module anew (`loadSide`). Progress, not
 * age: a large module that keeps receiving bytes on a slow link is never
 * cut, and a download nobody asks for again keeps waiting. A hung request
 * (a connection that went dead without the browser noticing, a proxy that
 * holds the response) would otherwise hold every later load of the module. */
const SIDE_STALL_MS = 10_000;
/** How long a shader's picture stays as it is before its canvas goes
 * (`dropStillPictures`): longer than the pauses of content that keeps
 * changing, whose canvas is drawn again in place. */
const STILL_PICTURE_MS = 1000;

/** A side module download's progress (`compileSide`): when it last
 * progressed (`at`), whether it still waits on the network (`waiting`), and
 * what gives it up (`controller`). */
function sideWatch() {
  return { controller: new AbortController(), at: performance.now(), waiting: true };
}

/** Marks `watch` as progressed each time `response`'s body (a clone of the
 * one being compiled) receives bytes, and as no longer waiting once all
 * arrived. */
async function watchBody(response, watch) {
  const reader = response.body.getReader();
  const signal = watch.controller.signal;
  const cancel = () => reader.cancel().catch(() => {});
  signal.addEventListener("abort", cancel, { once: true });
  try {
    for (;;) {
      const { done } = await reader.read();
      watch.at = performance.now();
      if (done) break;
    }
    watch.waiting = false;
  } catch {
    // Reported by the compiling read.
  } finally {
    signal.removeEventListener("abort", cancel);
  }
}

/** `promise`, or its rejection with `signal`'s reason once `signal` aborts
 * (`promise` as it is without a signal). */
function abortable(promise, signal) {
  if (!signal || !promise) return promise;
  if (signal.aborted) return Promise.reject(signal.reason);
  return new Promise((resolve, reject) => {
    const abort = () => reject(signal.reason);
    signal.addEventListener("abort", abort, { once: true });
    promise.then(resolve, reject).finally(() => signal.removeEventListener("abort", abort));
  });
}

/** View kinds whose frames, appearing and disappearing are navigation's. */
const NAVIGATED = new Set(["stack", "screen", "modal", "header", "accessory"]);

/** The status of an offscreen render's answer (`nsh_canvas_image`, `src/lib.rs`
 * `CanvasImageStatus`): the image's bytes, or a message why there are none. */
const CANVAS_IMAGE = { FAILED: 0, OK: 1, TOO_LARGE: 2 };

// Only small icons are worth a PNG (`stillCanvas`). Bound readback at high zoom and pixel ratios too.
const ICON_SIZE = 32;
const ICON_PIXELS = (ICON_SIZE * 4) ** 2;
const ICON_REST_MS = 500;
const ICON_BATCH = 32;
const ICON_BUDGET_MS = 4;

/** A data URL without the synchronous registration of a blob URL. */
function blobDataURL(blob) {
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result);
    reader.onerror = reader.onabort = () => resolve(null);
    reader.readAsDataURL(blob);
  });
}

/** An offscreen render over the browser's canvas size limit
 * (`CANVAS_IMAGE.TOO_LARGE`). */
class CanvasTooLarge extends Error {}

function tooLarge(width, height) {
  return `this browser cannot make a ${width} × ${height} pixel canvas (${width * height} pixels): it is over the browser's canvas size limit`;
}

/** A listener that does nothing: a blocking `wheel` listener's presence. */
const noop = () => {};

/** Whether `src` is on the page's origin. */
function sameOrigin(src) {
  try {
    return new URL(src, location.href).origin === location.origin;
  } catch {
    return false;
  }
}

/** The largest bitmap dimension, as the core's f32 density check reads it. */
const MAX_IMAGE_PIXELS = Math.fround(4294967295);

/** `logo@2x.png` → 2: the pixel density a file name declares, 1 without
 * (`nsh_core::image::density`). */
function imageDensity(uri) {
  let s = String(uri);
  if (s.startsWith("http://") || s.startsWith("https://")) {
    const cut = s.search(/[?#]/);
    if (cut >= 0) s = s.slice(0, cut);
  }
  const name = s.split(/[/\\]/).pop();
  const dot = name.lastIndexOf(".");
  const stem = dot < 0 ? name : name.slice(0, dot);
  const at = stem.lastIndexOf("@");
  if (at < 0 || !stem.endsWith("x")) return 1;
  const text = stem.slice(at + 1, -1);
  if (!/^\d+(\.\d+)?$/.test(text)) return 1;
  // The native core parses the suffix as an f32; the largest bitmap's
  // dimension must stay finite when divided by it.
  const n = Math.fround(Number(text));
  return Number.isFinite(n) && n > 0 && Number.isFinite(Math.fround(MAX_IMAGE_PIXELS / n)) ? n : 1;
}

/** Whether CSS `zoom` works here (Firefox has it since 126). */
const ZOOMS = globalThis.CSS?.supports?.("zoom", "0.5") ?? true;

/** The file pixels per point of the image at `uri`: its name's density, but
 * 1 for an SVG, whose size is in points (`Natural::points`). */
function pixelsPerPoint(uri) {
  return uri && !/\.svg(?:[?#]|$)/i.test(uri) ? imageDensity(uri) : 1;
}

/**
 * An `object-position`'s two axes (computed or as `op_img` receives it), each
 * a `share` of the room left in the box and a `length` in px: `"25% 10px"`,
 * `"calc(100% - 10px) 50%"`, `"right 10px bottom 5px"`. The center without one.
 */
function objectPosition(position) {
  const tokens = position?.match(/calc\([^)]*\)|\S+/g) ?? [];
  const center = () => ({ share: 0.5, length: 0 });
  const parse = (token, end = false) => {
    if (token == null || token === "center") return center();
    if (token === "left" || token === "top") return { share: 0, length: 0 };
    if (token === "right" || token === "bottom") return { share: 1, length: 0 };
    const axis = { share: end ? 1 : 0, length: 0 };
    for (const [, sign, number, unit] of token.matchAll(/([+-]?)\s*(\d*\.?\d+(?:e[+-]?\d+)?)(px|%)/g)) {
      const n = (sign === "-" ? -number : +number) * (end ? -1 : 1);
      if (unit === "%") axis.share += n / 100;
      else axis.length += n;
    }
    return axis;
  };
  if (tokens.length === 4) {
    const out = [center(), center()];
    for (let i = 0; i < 4; i += 2) {
      const edge = tokens[i];
      out[edge === "top" || edge === "bottom" ? 1 : 0] = parse(tokens[i + 1], edge === "right" || edge === "bottom");
    }
    return out;
  }
  if (tokens.length === 1 && (tokens[0] === "top" || tokens[0] === "bottom")) return [center(), parse(tokens[0])];
  const swap = tokens[0] === "top" || tokens[0] === "bottom" || tokens[1] === "left" || tokens[1] === "right";
  return swap ? [parse(tokens[1]), parse(tokens[0])] : [parse(tokens[0]), parse(tokens[1])];
}

/**
 * The classes of an `<img>` showing `uri` with `object-fit: mode`. `none` and
 * `scale-down` count a file's pixels as points, so an `@3x` file is zoomed to
 * a third; its box, in percentages, stays, and its lengths are written three
 * times as long. (`srcset`'s `3x` would divide `naturalWidth` too, which
 * `onLoad` reports, and Chrome ignores it for `scale-down`.)
 */
function imageClass(uri, mode, blur, position, pixelated) {
  const density = ZOOMS && (mode === "none" || mode === "scale-down") ? pixelsPerPoint(uri) : 1;
  let name = `nsh-fill nsh-fit-${mode}`;
  if (density !== 1) {
    name += ` ${cssClass(`zoom:${1 / density};`)}`;
    blur *= density;
    position = position?.replace(/(-?[\d.]+)px/g, (_, v) => `${v * density}px`);
  }
  if (blur > 0) name += ` ${cssClass(`filter:blur(${blur}px);`)}`;
  if (position) name += ` ${cssClass(`object-position:${position};`)}`;
  if (pixelated) name += ` ${cssClass("image-rendering:pixelated;")}`;
  return name;
}

function originOf(src) {
  try {
    return new URL(src, location.href).origin;
  } catch {
    return src;
  }
}

const KEYFRAMES = `
@property --nsh-ko { syntax: "<number>"; inherits: false; initial-value: 1; }
@keyframes nsh-spin { from { transform: rotate(0deg); } to { transform: rotate(360deg); } }
@keyframes nsh-ping { 0% { transform: scale(1); --nsh-ko: 0; } 75%, 100% { transform: scale(2); --nsh-ko: -1; } }
@keyframes nsh-pulse { 0%, 100% { --nsh-ko: 0; } 50% { --nsh-ko: -.5; } }
@keyframes nsh-bounce {
  0%, 100% { transform: translateY(-25%); animation-timing-function: cubic-bezier(0.8,0,1,1); }
  50% { transform: translateY(0); animation-timing-function: cubic-bezier(0,0,0.2,1); }
}
@keyframes nsh-spinner { to { transform: rotate(360deg); } }
.nsh-reduce .nsh-bar > div { transition: none !important; }
/* Touches pan only scroll views (the page neither scrolls, zooms nor
   refreshes under the app, and pans and presses get no pointercancel);
   overflow is clipped, never hidden, so that the browser cannot scroll a
   box the core laid out to show a focused field. */
.nsh-root { position: relative; width: 100%; height: 100%; overflow: clip; -webkit-user-select: none; user-select: none;
  -webkit-tap-highlight-color: transparent; -webkit-touch-callout: none;
  touch-action: pinch-zoom; }
.nsh-root * { box-sizing: border-box; }
.nsh-v { position: absolute; margin: 0; padding: 0; min-width: 0; min-height: 0; }
/* Views drawn as document elements (headings, links, \`web={{ element }}\`) look as a view does: none of
   the browser's margins, fonts, colors, underlines or list markers. */
:is(h1, h2, h3, h4, h5, h6, p, a, ul, ol, li, strong, em, blockquote, figure, figcaption, time, address, nav, header,
  footer, main, article, section, aside).nsh-v { display: block; font: inherit; color: inherit; text-decoration: none;
  list-style: none; }
/* The keyboard focus shows as the app draws it (focus: styles), as
   on the desktop backends: no ring of the browser's or the runtime's. */
.nsh-v:focus { outline: none; }
.nsh-scroll { overflow: auto; overscroll-behavior: contain; -webkit-overflow-scrolling: touch; }
.nsh-scroll { touch-action: pan-x pan-y pinch-zoom; }
/* The core places a scroll view's content and its offsets from the left in a right-to-left app too, but the browser
   scrolls a right-to-left box from its right end back, out of reach of what is placed past its right edge, and lines a
   sticky cell up with its track's right. So both are left to right, and what is in them has the app's direction. */
.nsh-scroll, .nsh-track { direction: ltr; }
.nsh-root[dir="rtl"] :is(.nsh-scroll, .nsh-track) > :not(.nsh-scroll, .nsh-track) { direction: rtl; }
/* Embedded (createPlayer's embedded, by default in an iframe), swipes the
   app does not take scroll the embedding page. */
.nsh-root.nsh-embedded { touch-action: pan-x pan-y pinch-zoom; }
/* Views with native pans: none, or the other axis's scrolling. */
.nsh-pan { touch-action: none; }
.nsh-pan-x { touch-action: pan-y; }
.nsh-pan-y { touch-action: pan-x; }
/* A pan of one way leaves the other way to the browser where it can tell
   them apart (CSS's pan-right scrolls right: the finger moves left), else
   the other axis only. */
.nsh-pan-right { touch-action: pan-y; touch-action: pan-right pan-y; }
.nsh-pan-left { touch-action: pan-y; touch-action: pan-left pan-y; }
.nsh-pan-down { touch-action: pan-x; touch-action: pan-x pan-down; }
.nsh-pan-up { touch-action: pan-x; touch-action: pan-x pan-up; }
.nsh-live { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
/* Scroll indicators: a thin, translucent thumb with no track, as on phones,
   rather than the platform's scrollbar (with arrow buttons on Windows).
   Chromium ignores the pseudo-elements once scrollbar-width / scrollbar-color
   are set, so those are only for browsers without them (Firefox). */
.nsh-scroll::-webkit-scrollbar { width: 6px; height: 6px; }
.nsh-scroll::-webkit-scrollbar-track, .nsh-scroll::-webkit-scrollbar-corner { background: transparent; }
.nsh-scroll::-webkit-scrollbar-track:vertical { margin: var(--nsh-bar-t, 0) 0 var(--nsh-bar-b, 0); }
.nsh-scroll::-webkit-scrollbar-track:horizontal { margin: 0 var(--nsh-bar-r, 0) 0 var(--nsh-bar-l, 0); }
.nsh-scroll::-webkit-scrollbar-thumb { border-radius: 3px; background: rgba(128,128,128,.45); }
@supports not selector(::-webkit-scrollbar) {
  .nsh-scroll { scrollbar-width: thin; scrollbar-color: rgba(128,128,128,.45) transparent; }
}
.nsh-noindicator { scrollbar-width: none; }
.nsh-noindicator::-webkit-scrollbar { display: none; }
/* In the desktop idiom nsh draws the scroll bars (showBar) over the
   content, as the desktop backends do: the browser's would take room from
   content laid out for the whole view. The bar is sticky at the scroll
   view's top left, so it stays in place as the content scrolls. */
.nsh-desktop .nsh-scroll { scrollbar-width: none; }
.nsh-desktop .nsh-scroll::-webkit-scrollbar { display: none; }
.nsh-bar { position: sticky; left: 0; top: 0; width: 0; height: 0; z-index: 2147483000; pointer-events: none; }
.nsh-bar > div { position: absolute; border-radius: 2px; background: rgba(0,0,0,.45); transition: opacity .3s; }
/* A thumb taken away after its fade (fadeBar) fades in when shown again;
   the first one shows at once. */
@starting-style { .nsh-bar.nsh-faded > div { opacity: 0; } }
.nsh-dark .nsh-bar > div { background: rgba(255,255,255,.55); }
/* Underlines take the browser's own position and skip the descenders
   they cross (text-decoration-skip-ink: auto), as the native backends draw
   them. A run's own textUnderlineOffset (its style class) sets the offset. */
.nsh-run { position: absolute; white-space: pre; }
.nsh-run.nsh-rtl { direction: rtl; unicode-bidi: bidi-override; }
.nsh-run-bg { position: absolute; pointer-events: none; }
.nsh-border, .nsh-inset { position: absolute; inset: 0; pointer-events: none; }
/* The inset shadows of a view with a border: a box with the border's class, for its widths and corners, under all the
   view holds, where CSS draws them. It shows the shadows only, and the border the rest. */
.nsh-border { box-shadow: none !important; }
.nsh-inset { border-color: transparent !important; }
/* A view of no size (\`display: none\` lays it out at none) draws nothing of
   its own, as on the native backends, which draw inside its bounds: CSS
   would still draw its border overlay (a border-box is never smaller than
   its borders, so four 1px borders make a 2px square), its outline and its
   shadow's spread. Its children stay, a zero-size anchor's included. */
.nsh-empty > .nsh-border { display: none; }
.nsh-empty > .nsh-inset { display: none; }
.nsh-v.nsh-empty { outline: none; box-shadow: none; }
/* The mounter's own styles: no element has an inline style but its frame
   and animated values (generated classes, \`op_css\`, come after these). */
.nsh-page { overscroll-behavior: none; }
.nsh-scheme-light { color-scheme: light; }
.nsh-scheme-dark { color-scheme: dark; }
.nsh-hidden { visibility: hidden; }
.nsh-gone { display: none; }
/* \`pointerEvents\`: "none" takes the whole subtree out; "box-none" the view only, its child views stay targets (its
   own layers, which take no pointer events, keep theirs). */
:where(.nsh-box-none > *) { pointer-events: auto; }
.nsh-box-none { pointer-events: none; }
.nsh-inert, .nsh-inert * { pointer-events: none !important; }
/* A view that can show nothing and take nothing (\`updateAsleep\`). Its clip leaves nothing of it in sight, so the
   browser skips its content's style, layout and paint, as it does off screen. \`auto\` rather than \`hidden\`: the content
   can still take the focus, which has the browser draw it for as long as it holds it. On the view alone: Chromium checks
   each element that has it against the viewport every frame, so a long list's rows would cost more than they save. Not
   on a scroll view, which draws as before: skipped, Chromium has it report offset 0. */
.nsh-asleep:not(.nsh-scroll) { clip-path: inset(100%) !important; content-visibility: auto; }
/* What reads its children in the order they are on screen (\`orderReading\`); in the DOM's order in a sleeping view.
   Chrome (seen in 151 and 159) crashes the page over a \`reading-flow\` in content that \`content-visibility: auto\`
   skips from its first layout on, whatever puts it out of sight. Not given back while the focus is inside: the order
   would change as Tab moves, which then passes stops over. */
.nsh-reading { reading-flow: source-order; }
.nsh-asleep:not(.nsh-scroll) .nsh-reading { reading-flow: normal; }
.nsh-clip { overflow: clip; }
/* A shared element's move clips its children to its moving bounds, whatever its \`overflow\` (\`op_fc\`). */
.nsh-move-clip.nsh-move-clip { overflow: clip; }
/* \`hitSlop\`: a view takes presses this far around its bounds, as on the native backends. The browser hit-tests
   the box around it as the view: outside its parent too, under the views drawn over it, and cut by an ancestor
   that clips its overflow. */
.nsh-slop::before { content: ""; position: absolute; inset: var(--nsh-slop); }
/* Chromium drops the backdrop filters (or their masks) inside a view that clips with \`corner-shape\` corners
   (placeCorners): such a view with a backdrop-filtered view inside clips with circular corners of the radius. */
.nsh-curve-clip:has(.nsh-backdrop) { corner-shape: round !important; border-radius: var(--nsh-round) !important; }
/* A sticky list cell's range of travel (op_sticky): it lifts the cell above the other cells, and with no breadth
   across it takes no pointer events. The cell sticks inside it, at its left in either direction. */
.nsh-track { position: absolute; z-index: 5; }
.nsh-track > .nsh-v { position: sticky; margin-right: auto; }
/* A scroll view's border stays on its edges as the content scrolls. It is the only box there with a height in the
   flow, the viewport's, so it adds nothing to scroll. */
.nsh-scroll > .nsh-border { position: sticky; box-sizing: border-box; width: 100%; height: 100%; }
/* A list with sticky cells keeps their z-index to itself: above its other cells, never over the views after it. */
.nsh-sticky { isolation: isolate; }
/* Its border is over its sticky cells and a pinned bar too: after them, at the bar's z-index (op_sticky). */
.nsh-sticky > .nsh-border { z-index: 6; }
.nsh-fill { position: absolute; left: 0; top: 0; width: 100%; height: 100%; border: 0; }
img.nsh-fill { pointer-events: none; }
.nsh-shader { pointer-events: none; border-radius: inherit; }
/* A shader effect, a running shader transition, the root under a screen effect (op_sh): its children show through its
   shader's canvas over them; at opacity 0 they keep their pointer events. Its inset shadows are its own, as its
   background: the canvas is over them, and has no shadows. */
.nsh-fx > :not(.nsh-fx-out):not(.nsh-nav-shader):not(.nsh-inset) { opacity: 0 !important; }
/* Its canvas is over its children only: never over what comes after it, such as a dialog. */
.nsh-fx { isolation: isolate; }
.nsh-fx-out { pointer-events: none; z-index: 2147483000; }
/* While NSH paints an effect's children (paintInputs): shown at once, without a CSS transition from opacity 0. */
.nsh-painting, .nsh-painting * { transition: none !important; }
.nsh-fit-cover { object-fit: cover; }
.nsh-fit-contain { object-fit: contain; }
.nsh-fit-fill { object-fit: fill; }
.nsh-fit-scale-down { object-fit: scale-down; }
.nsh-fit-none { object-fit: none; }
.nsh-spacer { position: absolute; left: 0; top: 0; width: 1px; height: 1px; pointer-events: none; visibility: hidden; }
/* Over the style's \`overflow: clip\`. */
/* A one-axis scroll view keeps only its own axis's overscroll: a swipe
   across it (vertical over a horizontal one, as over an editor's text
   inside its vertical scroll) scrolls the scroll view around it. */
.nsh-scroll.nsh-ox.nsh-ox { overflow-x: auto; overflow-y: hidden; overscroll-behavior-y: auto; }
.nsh-scroll.nsh-oy.nsh-oy { overflow-x: hidden; overflow-y: auto; overscroll-behavior-x: auto; }
.nsh-scroll.nsh-oxy.nsh-oxy { overflow: auto; }
.nsh-scroll.nsh-onone.nsh-onone { overflow: hidden; }
/* A scroll view whose content fits along its axis has nothing to scroll
   (\`nsh-fits\`): a swipe along it scrolls the scroll view around it, as on
   Android, instead of stopping at its \`contain\` and moving nothing. */
.nsh-scroll.nsh-fits.nsh-fits { overscroll-behavior: auto; }
.nsh-scroll.nsh-zoom.nsh-zoom { touch-action: none; }
.nsh-snap-x { scroll-snap-type: x mandatory; }
.nsh-snap-y { scroll-snap-type: y mandatory; }
.nsh-scroll-animating { scroll-snap-type: none; }
.nsh-snap { position: absolute; left: 0; top: 0; width: 1px; height: 1px; pointer-events: none; scroll-snap-align: start; }
.nsh-snap-stop { scroll-snap-stop: always; }
.nsh-offscreen { position: fixed; left: -9999px; top: 0; opacity: 0; }
.nsh-probe { position: fixed; left: 0; top: 0; width: 0; height: 0; visibility: hidden; pointer-events: none;
  padding: env(safe-area-inset-top, 0px) env(safe-area-inset-right, 0px) env(safe-area-inset-bottom, 0px) env(safe-area-inset-left, 0px); }
.nsh-field.nsh-inset { inset: 0; }
.nsh-ph::placeholder { color: var(--ph); opacity: 1; }
/* A field's selectionColor (--nsh-selection, set with it); without one
   the browser's highlight stays. */
.nsh-field.nsh-sel::selection { background: var(--nsh-selection); }
.nsh-field { position: absolute; border: 0; outline: none; background: transparent; padding: 0; margin: 0;
  resize: none; font: inherit; color: inherit; -webkit-user-select: text; user-select: text; }
.nsh-selectable, .nsh-selectable * { -webkit-user-select: text; user-select: text; -webkit-touch-callout: default; }
.nsh-selectable ::selection { background: var(--nsh-selection, Highlight); }
.nsh-link { cursor: pointer; }
/* A link of text drawn as an a (fillRun) looks as the span it would be:
   its run's color and decoration, none of the browser's link blue,
   underline or focus ring. */
a.nsh-link { color: inherit; text-decoration: none; outline: none; }
/* The keyboard focus on a link of text (linkFocus): the browser's ring
   around each of its elements, as around a link of a web page. */
.nsh-link.nsh-link-focus { outline: 2px solid Highlight; outline: -webkit-focus-ring-color auto 1px; outline-offset: 1px; }
/* With the desktop idiom text is selectable as on a web page unless it is
   set off (selectable={false}) or inside something that takes presses
   or touches (nsh-press). */
.nsh-root .nsh-autoselect, .nsh-root .nsh-autoselect * { -webkit-user-select: text; user-select: text; -webkit-touch-callout: default; }
.nsh-root .nsh-press .nsh-autoselect, .nsh-root .nsh-press .nsh-autoselect *,
.nsh-root .nsh-autoselect.nsh-press, .nsh-root .nsh-autoselect.nsh-press * { -webkit-user-select: none; user-select: none; -webkit-touch-callout: none; }
.nsh-autoselect ::selection { background: var(--nsh-selection, Highlight); }
/* A selectable view (nsh-area) is selectable as a whole, with every idiom
   and inside views that take presses too: one browser selection spans its
   texts, and a drag may start between them. Texts set off (nsh-noselect),
   images and videos are not. Repeated classes outweigh the rules above. */
.nsh-root .nsh-area.nsh-area, .nsh-root .nsh-area.nsh-area * {
  -webkit-user-select: text; user-select: text; -webkit-touch-callout: default; }
.nsh-root .nsh-area .nsh-noselect.nsh-noselect, .nsh-root .nsh-area .nsh-noselect.nsh-noselect *,
.nsh-root .nsh-area.nsh-area img, .nsh-root .nsh-area.nsh-area video { -webkit-user-select: none; user-select: none; }
/* While a mouse drag moves beside a text's runs (\`textDragMove\`), keep the
   text element itself out of native drag hit-testing so the browser does
   not snap the selection back between \`mousemove\` and \`selectionchange\`;
   its \`.nsh-run\` children keep \`user-select: text\`. */
.nsh-root .nsh-mending.nsh-mending.nsh-mending { -webkit-user-select: none; user-select: none; }
/* A page's header (the app's view): above the page's content. */
.nsh-page-header { z-index: 1; }
.nsh-screen { isolation: isolate; }
/* contentBackground (on unless the page sets it off): a fill in the window's color (the page's, nsh-cli's web.rs
   LIGHT and DARK) under the page's content, as the desktop backends draw, so the page below does not show through
   during a push or pop. Not drawn when the page's own
   background is opaque (op_scr), which already hides it; in the screen's stacking context it stays under its children. */
.nsh-screen-fill::after { content: ""; position: absolute; inset: 0; z-index: -1; border-radius: inherit;
  background: #fff; pointer-events: none; }
.nsh-dark .nsh-screen-fill::after { background: #000; }
/* Modals: transparent layers over the root; what shows is the app's. */
.nsh-modal { transition: transform .35s cubic-bezier(.2,.8,.2,1), opacity .25s ease; z-index: 100; }
/* Dialogs and alerts over the window (dialogs: "viewport") are popovers in
   the top layer: above the page, wherever the container is, and as large as
   the window. The second rule undoes the popover's own box; an alert's
   backdrop below and the views' own classes override it. */
.nsh-root > .nsh-viewport { position: fixed; inset: 0; width: auto; height: auto; margin: 0; }
.nsh-viewport { touch-action: none; border: 0; padding: 0; overflow: visible; color: inherit; background-color: transparent; }
/* Anchored overlays over the window (overlays: "viewport", syncFloats) are popovers in the top layer too, at their
   frames in the root moved by where the root is in the window (--nsh-float-x / -y, placeFloats). The second rule
   undoes the popover's own box where the view's classes say nothing. */
.nsh-root > .nsh-float { position: fixed; inset: auto; margin: var(--nsh-float-y, 0px) 0 0 var(--nsh-float-x, 0px);
  touch-action: none; }
:where(.nsh-float) { border: 0; padding: 0; overflow: visible; color: inherit; background-color: transparent; }
.nsh-dialog-backdrop { position: absolute; inset: 0; background: rgba(0,0,0,.35); display: flex;
  align-items: center; justify-content: center; z-index: 1000; }
.nsh-dialog { width: 270px; border-radius: 14px; background: rgba(245,245,245,.97); color: #000; text-align: center;
  font: 13px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; overflow: clip; }
.nsh-dialog h3 { font-size: 17px; font-weight: 600; margin: 18px 16px 4px; }
.nsh-dialog p { margin: 0 16px 18px; }
.nsh-dialog button { display: block; width: 100%; border: 0; border-top: 0.5px solid rgba(0,0,0,.2); background: none;
  font: 17px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; color: #005fcc; padding: 11px; cursor: default; }
/* Dialogs on desktop browsers: the in-surface cards of the Linux and macOS backends. */
/* A desktop alert sits over the window undimmed, as a macOS sheet does: its card's shadow sets it apart. */
.nsh-desktop .nsh-dialog-backdrop { background: none; }
.nsh-desktop .nsh-dialog-backdrop.nsh-sheet-backdrop { background: rgba(0,0,0,.4); }
.nsh-desktop .nsh-dialog { width: min(340px, calc(100% - 64px)); border-radius: 12px; padding: 20px; text-align: left;
  background: #fff; color: #0a0a0a; border: 1px solid #e5e5e5; box-shadow: 0 10px 30px rgba(0,0,0,.25);
  font: 14px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; }
.nsh-desktop .nsh-dialog h3 { margin: 0 0 6px; font-size: 17px; }
.nsh-desktop .nsh-dialog p { margin: 0; font-size: 14px; color: #737373; overflow-wrap: anywhere; }
.nsh-desktop .nsh-dialog-actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 14px; }
.nsh-desktop .nsh-dialog-actions.column { flex-direction: column; }
.nsh-desktop .nsh-dialog button { display: block; width: auto; padding: 7px 16px; border-radius: 8px; border: 1px solid #e5e5e5;
  background: #fff; color: #0a0a0a; font: 500 14px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; }
.nsh-desktop .nsh-dialog-actions.column button { width: 100%; }
.nsh-desktop .nsh-dialog button:hover { background: #f5f5f5; }
.nsh-desktop .nsh-dialog button:active { background: #e5e5e5; }
.nsh-desktop .nsh-dialog button.default { background: #171717; color: #fafafa; border-color: #171717; }
.nsh-desktop .nsh-dialog button.default:hover { background: #262626; }
.nsh-desktop .nsh-dialog button.destructive { background: #dc2626; color: #fff; border-color: #dc2626; }
.nsh-desktop .nsh-dialog button.destructive:hover { background: #b91c1c; }
.nsh-desktop.nsh-dark .nsh-dialog { background: #171717; color: #fafafa; border-color: #262626; }
.nsh-desktop.nsh-dark .nsh-dialog p { color: #a3a3a3; }
.nsh-desktop.nsh-dark .nsh-dialog button { background: #171717; color: #fafafa; border-color: #262626; }
.nsh-desktop.nsh-dark .nsh-dialog button:hover { background: #262626; }
.nsh-desktop.nsh-dark .nsh-dialog button.default { background: #fafafa; color: #171717; border-color: #fafafa; }
.nsh-desktop.nsh-dark .nsh-dialog button.default:hover { background: #e5e5e5; }
.nsh-desktop.nsh-dark .nsh-dialog button.destructive { background: #f87171; color: #0a0a0a; border-color: #f87171; }
/* Phones: an iOS alert. */
.nsh-dialog-actions.row { display: flex; }
.nsh-dialog-actions.row button + button { border-left: 0.5px solid rgba(0,0,0,.2); }
.nsh-dialog button.cancel { font-weight: 600; }
.nsh-desktop .nsh-dialog button.cancel { font-weight: 500; }
.nsh-dialog button.destructive { color: #c4001f; }
.nsh-dialog button:disabled { opacity: .4; }
.nsh-dialog-input { display: block; box-sizing: border-box; width: calc(100% - 32px); margin: 0 16px 16px; padding: 6px 8px;
  border: 0.5px solid rgba(0,0,0,.25); border-radius: 7px; background: #fff; color: inherit; outline: none;
  font: 13px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; }
.nsh-dialog h3 + .nsh-dialog-input { margin-top: 14px; }
.nsh-desktop .nsh-dialog-input { width: 100%; margin: 12px 0 0; padding: 7px 10px; border: 1px solid #e5e5e5;
  border-radius: 8px; font-size: 14px; }
.nsh-desktop .nsh-dialog-input:focus { border-color: #a3a3a3; }
.nsh-dark .nsh-dialog-input { background: rgba(28,28,30,.9); border-color: rgba(255,255,255,.2); }
.nsh-desktop.nsh-dark .nsh-dialog-input { background: #0a0a0a; border-color: #262626; }
.nsh-dark .nsh-dialog { background: rgba(44,44,46,.97); color: #fff; }
.nsh-dark .nsh-dialog button { border-top-color: rgba(255,255,255,.15); color: #5ea8ff; }
.nsh-dark .nsh-dialog button.destructive { color: #ff7b73; }
.nsh-dark .nsh-dialog-actions.row button + button { border-left-color: rgba(255,255,255,.15); }
/* Action sheets: cards at the bottom. */
.nsh-sheet-backdrop { align-items: flex-end; }
.nsh-sheet { width: min(420px, calc(100% - 16px)); margin-bottom: 8px; display: flex; flex-direction: column; gap: 8px;
  font: 13px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; }
.nsh-sheet > div { border-radius: 14px; background: rgba(245,245,245,.97); color: #000; overflow: hidden; text-align: center; }
.nsh-sheet .nsh-sheet-head { padding: 12px 16px; color: #8a8a8e; border-bottom: 0.5px solid rgba(0,0,0,.2); }
.nsh-sheet .nsh-sheet-head b { display: block; font-weight: 600; }
.nsh-sheet button { display: block; width: 100%; border: 0; background: none; padding: 16px; cursor: default;
  font: 19px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; color: #005fcc; }
.nsh-sheet button + button { border-top: 0.5px solid rgba(0,0,0,.2); }
.nsh-sheet button.cancel { font-weight: 600; }
.nsh-sheet button.destructive { color: #c4001f; }
.nsh-dark .nsh-sheet > div { background: rgba(44,44,46,.97); color: #fff; }
.nsh-dark .nsh-sheet button { color: #5ea8ff; border-top-color: rgba(255,255,255,.15); }
.nsh-dark .nsh-sheet button.destructive { color: #ff7b73; }
/* Alert and sheet buttons take focus when they open: no browser outline.
   Keyboard focus shows as a pressed tint on phones, a ring on desktop. */
.nsh-dialog button:focus, .nsh-sheet button:focus { outline: none; }
.nsh-dialog button:focus-visible, .nsh-sheet button:focus-visible { background: rgba(128,128,128,.12); }
.nsh-desktop .nsh-sheet > div { border-radius: 12px; padding: 6px; background: #fff; color: #0a0a0a; border: 1px solid #e5e5e5;
  box-shadow: 0 10px 30px rgba(0,0,0,.25); }
.nsh-desktop .nsh-sheet .nsh-sheet-head { color: #737373; border-bottom: 1px solid #e5e5e5; margin-bottom: 4px; padding: 8px 12px 12px; }
.nsh-desktop .nsh-sheet button { border: 0; border-radius: 8px; padding: 11px 16px; font-size: 16px; color: inherit; }
.nsh-desktop .nsh-sheet button:hover { background: rgba(128,128,128,.12); }
.nsh-desktop .nsh-sheet button.destructive { color: #b91c1c; }
.nsh-desktop.nsh-dark .nsh-sheet > div { background: #171717; color: #fafafa; border-color: #262626; }
.nsh-desktop.nsh-dark .nsh-sheet .nsh-sheet-head { color: #a3a3a3; border-bottom-color: #262626; }
.nsh-desktop.nsh-dark .nsh-sheet button.destructive { color: #f87171; }
.nsh-desktop .nsh-dialog button:focus-visible { box-shadow: 0 0 0 3px rgba(163,163,163,.5); }
.nsh-desktop.nsh-dark .nsh-dialog button:focus-visible { box-shadow: 0 0 0 3px rgba(115,115,115,.5); }
.nsh-live { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
.nsh-layer { position: absolute; left: 0; top: 0; width: 0; height: 0; transform-origin: 0 0; }
.nsh-spinner { position: absolute; left: 50%; width: 20px; height: 20px; margin-left: -10px; pointer-events: none; z-index: 5; }
.nsh-spinner i { position: absolute; left: 8.75px; top: 0; width: 2.5px; height: 5.5px; border-radius: 1.25px;
  background: #404040; transform-origin: 1.25px 10px; opacity: .8; }
.nsh-spinner i:nth-child(2) { transform: rotate(45deg); }
.nsh-spinner i:nth-child(3) { transform: rotate(90deg); }
.nsh-spinner i:nth-child(4) { transform: rotate(135deg); }
.nsh-spinner i:nth-child(5) { transform: rotate(180deg); }
.nsh-spinner i:nth-child(6) { transform: rotate(225deg); }
.nsh-spinner i:nth-child(7) { transform: rotate(270deg); }
.nsh-spinner i:nth-child(8) { transform: rotate(315deg); }
.nsh-spinner.full i { opacity: 1; }
.nsh-spinner.full i:nth-child(2) { opacity: 0.25625; }
.nsh-spinner.full i:nth-child(3) { opacity: 0.3625; }
.nsh-spinner.full i:nth-child(4) { opacity: 0.46875; }
.nsh-spinner.full i:nth-child(5) { opacity: 0.575; }
.nsh-spinner.full i:nth-child(6) { opacity: 0.68125; }
.nsh-spinner.full i:nth-child(7) { opacity: 0.7875; }
.nsh-spinner.full i:nth-child(8) { opacity: 0.89375; }
.nsh-dark .nsh-spinner i { background: #fff; }
.nsh-spinner.spin { animation: nsh-spinner .8s steps(8) infinite; }
.nsh-error { position: absolute; left: 8px; right: 8px; bottom: 8px; max-height: 45%; overflow: auto; z-index: 2000;
  background: #1e1f22; color: #fff; font: 12px/1.4 ui-monospace, Menlo, monospace; padding: 10px 12px;
  border-left: 3px solid #ff6b6b; border-radius: 10px; white-space: pre-wrap; -webkit-user-select: text; user-select: text; }
.nsh-error-copy { float: right; position: sticky; top: 0; margin: 0 0 6px 10px; border: 0; border-radius: 6px;
  background: rgba(255,255,255,.12); color: #fff; font: 600 12px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
  padding: 4px 12px; cursor: default; }
.nsh-error-copy:hover { background: rgba(255,255,255,.2); }
`;

/** An Apple keyboard: Command is the shortcut key, Option+Left moves by word. */
const APPLE = /mac|iphone|ipad/i.test(navigator.userAgentData?.platform ?? navigator.platform);

/**
 * Whether `nsh_key`'s answer consumes the key: a binding that fires (not one
 * passing the key through, `-3 - id`) or a held key's repeat.
 */
const consumedShortcut = (found) => found >= 0 || found === -2;

/** `nsh_key`'s codes of the keys that are not characters. */
const NAMED_KEYS = {
  Enter: 256, Escape: 257, Tab: 258, Backspace: 259, Delete: 260, Insert: 261, ArrowUp: 262, ArrowDown: 263,
  ArrowLeft: 264, ArrowRight: 265, Home: 266, End: 267, PageUp: 268, PageDown: 269,
};
/** The US layout's characters of the punctuation keys (`KeyboardEvent.code`). */
const CODE_CHARS = {
  Minus: "-", Equal: "=", BracketLeft: "[", BracketRight: "]", Backslash: "\\", IntlBackslash: "\\", Semicolon: ";",
  Quote: "'", Comma: ",", Period: ".", Slash: "/", Backquote: "`", Space: " ",
};

/** A name for the history entries of one load of the page. */
function newHistorySession() {
  return `${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`;
}

/** The entries an earlier load of the page wrote, as its state on the
 * current entry `state` tells them (`historyState`): the session, the
 * entry's place and depth, and the depths of those under it; `null` for
 * an entry no load of the player wrote. */
function earlierEntries(state) {
  const { nsh: depth, nshSession: session, nshIndex: index, nshDepths: depths } = state ?? {};
  if (typeof session !== "string" || !Number.isInteger(depth) || depth < 0 || !Number.isInteger(index)) return null;
  if (!Array.isArray(depths) || depths.length !== index || !depths.every((d) => Number.isInteger(d) && d >= 0)) return null;
  return { session, index, depth, depths };
}

/** The schemes of a navigation that replaces the document; others
 * (`mailto:`, `tel:`) go to another app. */
const LEAVING_SCHEMES = /^(?:https?|blob|data|file|about):$/;

/** The current entry's place in the tab's history (the Navigation API's
 * `navigation.currentEntry.index`), `null` where the browser has no
 * Navigation API. */
function navigationIndex() {
  const index = globalThis.navigation?.currentEntry?.index;
  return Number.isInteger(index) && index >= 0 ? index : null;
}

/** How far back a traversal of the page's own may go from the entry at
 * `from` (`delta` < 0) without leaving the document: no further than the
 * document's first entry in the tab's history (`sameDocument` among the
 * Navigation API's entries). A tab whose history is full drops the oldest
 * entries a page pushed with no user action to make room for new ones, so
 * the page can have fewer entries than it pushed. `delta` itself where the
 * browser has no Navigation API. */
function stepWithinDocument(delta, from) {
  const navigation = globalThis.navigation;
  if (delta >= 0 || from == null || typeof navigation?.entries !== "function") return delta;
  const entries = navigation.entries();
  let first = Math.min(from, entries.length - 1);
  while (first > 0 && entries[first - 1]?.sameDocument) first--;
  return Math.max(delta, first - from);
}

/** The offset of local time at `ms` (since the epoch) in seconds east of UTC. */
function localOffset(ms) {
  return 0 - new Date(ms).getTimezoneOffset() * 60;
}

/** The kinds `network()` names for `navigator.connection.type`'s. */
const CONNECTION_KINDS = {
  wifi: "wifi", cellular: "cellular", ethernet: "wired", none: "none",
  bluetooth: "other", wimax: "other", mixed: "other", other: "other",
};

/**
 * How the page reaches the network (`network()`): `none` while the
 * browser says it is offline (`navigator.onLine`, which is true whenever
 * the browser has a link, even one without the internet), else the link
 * `navigator.connection` names (Chromium on Android; desktop browsers name
 * none: `unknown`). The link is expensive when it is cellular, constrained
 * when the user asked to save data (`saveData`).
 */
function webNetwork(nav = typeof navigator === "undefined" ? undefined : navigator) {
  const connection = nav?.connection;
  const kind = nav?.onLine === false ? "none" : CONNECTION_KINDS[connection?.type] ?? "unknown";
  return { kind, expensive: kind === "cellular", constrained: connection?.saveData === true };
}

/**
 * The user's accent color as the browser shows it, the CSS `AccentColor`
 * system color in light and in dark (`accentColor()`): `null` where the
 * browser has no such color. A browser may give a color of its own instead
 * of the user's, to keep the setting private; the page sees the same.
 */
function webAccent(
  doc = typeof document === "undefined" ? undefined : document,
  supports = globalThis.CSS?.supports?.bind(globalThis.CSS),
  computed = globalThis.getComputedStyle,
) {
  if (!doc?.documentElement || !supports?.("color", "AccentColor")) return null;
  const probe = doc.createElement("span");
  probe.style.display = "none";
  probe.style.color = "AccentColor";
  doc.documentElement.append(probe);
  const shade = scheme => {
    probe.style.colorScheme = scheme;
    const rgb = /^rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(computed(probe).color);
    return rgb && `#${rgb.slice(1, 4).map(c => Number(c).toString(16).padStart(2, "0")).join("").toUpperCase()}`;
  };
  const accent = { light: shade("light"), dark: shade("dark") };
  probe.remove();
  return accent.light && accent.dark ? accent : null;
}

/** The browser's time zone (`Asia/Shanghai`), Intl's default; "" when unknown. */
function timeZoneName() {
  return new Intl.DateTimeFormat().resolvedOptions().timeZone ?? "";
}

/**
 * What the browser knows of the regional preferences of `locale`
 * (`localeSettings()`'s `hourCycle` and the like): its hour cycle and first day of the week,
 * and the locale with its likely region (`de` is `de-Latn-DE`), which has
 * the others. Browsers tell no user settings of them.
 */
function regional(locale) {
  const known = { locale };
  try {
    const l = new Intl.Locale(locale);
    known.locale = l.maximize().toString();
    // `weekInfo` before browsers made it `getWeekInfo()`.
    known.firstDay = (l.getWeekInfo?.() ?? l.weekInfo)?.firstDay;
    known.hourCycle = new Intl.DateTimeFormat(locale, { hour: "numeric" }).resolvedOptions().hourCycle;
  } catch {
    // A tag the browser does not take: the region's.
  }
  return known;
}

/** The characters of `text` as `maxLength` counts them: Unicode code
 * points (an emoji is one, though a JS string holds two units for it). */
function charLength(text) {
  let n = 0;
  for (const _ of text) n++;
  return n;
}

let graphemes;

/** The user-perceived characters of `text`; without `Intl.Segmenter`, its code points. */
function clusters(text) {
  graphemes ??= typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
    ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
    : null;
  return graphemes ? Array.from(graphemes.segment(text), (part) => part.segment) : [...text];
}

/** The longest prefix of `text` of at most `max` characters
 * ({@link charLength}) that ends between user-perceived characters, as the
 * core's `clip_chars` cuts: a letter with its accent or an emoji with its
 * skin tone goes in whole or not at all. */
function clipChars(text, max) {
  if (max <= 0) return "";
  if (text.length <= max || charLength(text) <= max) return text;
  graphemes ??= typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
    ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
    : null;
  // Without `Intl.Segmenter`, between code points.
  const parts = graphemes ? graphemes.segment(text) : text;
  let used = 0;
  let end = 0;
  for (const part of parts) {
    const segment = typeof part === "string" ? part : part.segment;
    used += charLength(segment);
    if (used > max) break;
    end += segment.length;
  }
  return text.slice(0, end);
}

/** Selects `field`'s text. An email field has no ranges, and throws on one: all of it, or nothing. */
function setFieldSelection(field, start, end) {
  if (field.type !== "email") field.setSelectionRange(start, end);
  else if (start === 0 && end === field.value.length) field.select();
}

/**
 * The key of a key event as `nsh_key` takes it (-1: none): the character
 * it types without modifiers, or, when Shift or Option change it or the
 * layout types no ASCII there, the US layout's character of the same key
 * (shortcuts work on any layout, as menus' do).
 */
/** Whether a focused `Input` field lets key `e` go on to its ancestors'
 * raw key listeners and capture rules: a function key (F1 to F24), or Tab
 * without Control, Option or Command on a single-line field. Never while an
 * input method composes. */
function fieldPassesKey(field, e) {
  if (e.isComposing || e.keyCode === 229) return false;
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(e.key)) return true;
  return e.key === "Tab" && field.tagName === "INPUT" && !e.ctrlKey && !e.altKey && !e.metaKey;
}

function keyCode(e) {
  // Some IME and webview key events carry no `key`; fall back to `code`.
  const k = typeof e.key === "string" ? e.key : "";
  const named = NAMED_KEYS[k];
  if (named) return named;
  const f = /^F([0-9]{1,2})$/.exec(k);
  if (f) return Number(f[1]) >= 1 && Number(f[1]) <= 24 ? 512 + Number(f[1]) : -1;
  if (k.length === 1 && !e.shiftKey && !e.altKey && k >= " " && k <= "~") return k.toLowerCase().charCodeAt(0);
  const c = e.code ?? "";
  if (/^Key[A-Z]$/.test(c)) return c.charCodeAt(3) + 32;
  if (/^(Digit|Numpad)[0-9]$/.test(c)) return c.charCodeAt(c.length - 1);
  return CODE_CHARS[c]?.charCodeAt(0) ?? -1;
}

/**
 * Whether an input method takes key event `e`. Safari clears `isComposing`
 * before the Return or Escape that ends a composition; only its 229 tells.
 * Android's keyboards send 229 for other keys too, outside a composition.
 */
function composes(e) {
  return e.isComposing || (e.keyCode === 229 && (e.key === "Enter" || e.key === "Escape"));
}

/**
 * The text key event `e` types, in its case and layout (`e.key` when it is
 * one printable user-perceived character: Shift's `A`, `é`, `ж`), for the
 * app's bindings of typed characters (`nsh_key_typed`); "" for a named key
 * (`Enter`, `Dead`), a control character or a key an input method composes
 * (some browsers report 229 rather than `isComposing`).
 */
function typedText(e) {
  if (e.isComposing || e.keyCode === 229) return "";
  const k = typeof e.key === "string" ? e.key : "";
  if (k === "" || /\p{Cc}/u.test(k)) return "";
  graphemes ??= typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
    ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
    : null;
  // Without `Intl.Segmenter`, one code point.
  const count = graphemes ? [...graphemes.segment(k)].length : charLength(k);
  return count === 1 ? k : "";
}

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/** The fewest released classes `sweepClasses` deletes at once: deleting a
 * rule makes the browser go over its sheet again, so they go together. */
const SWEEP_MIN = 256;

/**
 * The style classes of the document, shared by its players: no element
 * carries an inline style but its geometry and animated values. A class
 * named after its CSS (`nsh-` and 8 hex digits of its FNV-1a hash, made by
 * the engine, `op_css`, or here, `cssClass`) is one rule whatever defines
 * it; a view's own rule (`i<id>…` from the engine, `nsh-p<player>-` in
 * front) is replaced as the view's style changes. The engine releases the
 * classes its views no longer use (`op_uncss`). Name -> its CSS text.
 */
const HIDDEN_VISIBILITY_RE = /(?:^|;)\s*visibility\s*:\s*hidden\b/;

const CLASSES = {
  sheets: {},
  rules: new Map(),
  texts: new Map(),
  /** Class names whose CSS declaration sets `visibility: hidden`. */
  hidden: new Set(),
  /** Shared class -> how many players' engines have it defined (`op_css`
   * until `op_uncss`). */
  holds: new Map(),
  /** Classes the runtime makes itself (`cssClass`), kept for good. */
  pinned: new Set(),
  /** Released classes (`op_uncss`) whose rules `sweepClasses` deletes. */
  unused: new Set(),
  /** How many released classes wait before `sweepClasses` deletes them. */
  sweepAt: SWEEP_MIN,
};

/** Deletes the rules of the released classes no element in the document
 * has. A deleted view can still show while it animates out, or inside a
 * screen, modal or view that does: its classes stay until a later sweep.
 * The whole document, not each player's root: a list of roots would keep
 * the elements of players the page has dropped. */
function sweepClasses() {
  const { unused } = CLASSES;
  const shown = new Set();
  for (const el of document.getElementsByTagName("*")) {
    for (const name of el.classList) if (unused.has(name)) shown.add(name);
  }
  const doomed = new Map();
  for (const name of unused) {
    if (shown.has(name)) continue;
    unused.delete(name);
    // Taken again by the runtime's own CSS meanwhile.
    if (CLASSES.pinned.has(name)) continue;
    const rule = CLASSES.rules.get(name);
    CLASSES.rules.delete(name);
    CLASSES.texts.delete(name);
    CLASSES.hidden.delete(name);
    CLASSES.holds.delete(name);
    const sheet = rule?.parentStyleSheet;
    if (!sheet) continue;
    if (!doomed.has(sheet)) doomed.set(sheet, new Set());
    doomed.get(sheet).add(rule);
  }
  // From the end: the indices before a deleted rule stay.
  for (const [sheet, rules] of doomed) {
    const list = sheet.cssRules;
    for (let i = list.length - 1; i >= 0 && rules.size; i--) {
      if (rules.delete(list[i])) sheet.deleteRule(i);
    }
  }
  // The classes still shown wait for the next sweep, which comes once as
  // many more are released as are in use: deleting is linear in the sheet.
  CLASSES.sweepAt = unused.size + Math.max(SWEEP_MIN, CLASSES.rules.size - unused.size);
}

/** A style sheet of the runtime's own, after the page's and the earlier
 * ones, holding `text`: a constructed sheet the document adopts, which a
 * strict `style-src` allows (it refuses `<style>` elements), or in a
 * browser without them a `<style>` element (`id`). */
function runtimeSheet(id, text = "") {
  if (typeof CSSStyleSheet === "function" && "replaceSync" in CSSStyleSheet.prototype && "adoptedStyleSheets" in document) {
    const sheet = new CSSStyleSheet();
    if (text) sheet.replaceSync(text);
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    return sheet;
  }
  const style = document.createElement("style");
  style.id = id;
  style.textContent = text;
  document.head.append(style);
  return style.sheet;
}

/** The sheet of the generated classes (`nsh-classes`), after the runtime's
 * own rules, or of the views' own rules (`nsh-own`): changing a rule makes
 * the browser go over its whole sheet again, so those that change are
 * apart. */
function classSheet(id) {
  if (!CLASSES.sheets[id]) CLASSES.sheets[id] = runtimeSheet(id);
  return CLASSES.sheets[id];
}

/** The document's sheet of the runtime's own rules ([`KEYFRAMES`]), made
 * by the first player of any copy of the runtime on the page. */
const RUNTIME_SHEET = Symbol.for("nsh.runtimeSheet");


/** The `font` a run style's CSS starts with (`font:…;`, as the engine
 * writes it): the CSS font the engine measured the run in, by which
 * `metrics` keeps its ascent. Family names are in double quotes (`\`
 * escaping) and may hold a `;`. Null for none. */
function cssFont(text) {
  if (!text?.startsWith("font:")) return null;
  let quoted = false;
  for (let i = 5; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (quoted) {
      if (c === 92) i++;
      else if (c === 34) quoted = false;
    } else if (c === 34) {
      quoted = true;
    } else if (c === 59) {
      return text.slice(5, i).trim() || null;
    }
  }
  return text.slice(5).trim() || null;
}

/** The CSS font of run style class `name`; null for none. Read from the
 * class's text, not its rule: the browser writes a rule's `font` its own
 * way (with the run's line height in it, `400` left out, or empty beside
 * `font-variant-numeric`), which is not the font the engine measured. */
function runFont(name) {
  return name ? cssFont(CLASSES.texts.get(name)) : null;
}

/** Adds (or, for a view's own rule, replaces) class `name` with `text`.
 * The class is doubled: it wins over the runtime's rules of a class and a
 * pseudo-class (`.nsh-v:focus`), as inline styles did. */
function defineClass(name, text, replace, weight = 2) {
  const rule = CLASSES.rules.get(name);
  if (rule) {
    if (replace) {
      rule.style.cssText = text;
      CLASSES.texts.set(name, text);
      if (HIDDEN_VISIBILITY_RE.test(text)) CLASSES.hidden.add(name);
      else CLASSES.hidden.delete(name);
    } else if (CLASSES.texts.get(name) !== text) {
      console.warn(`[nsh] two styles named ${name}:`, CLASSES.texts.get(name), text);
    }
    return;
  }
  const sheet = classSheet(replace ? "nsh-own" : "nsh-classes");
  try {
    const i = sheet.insertRule(`${`.${name}`.repeat(weight)}{${text}}`, sheet.cssRules.length);
    CLASSES.rules.set(name, sheet.cssRules[i]);
    CLASSES.texts.set(name, text);
    if (HIDDEN_VISIBILITY_RE.test(text)) CLASSES.hidden.add(name);
  } catch (err) {
    console.warn("[nsh] style rule not accepted:", text, err);
  }
}

/** Whether the browser draws `corner-shape` (Chromium; not Safari or Firefox so far). */
const CORNER_SHAPE = typeof CSS !== "undefined" && CSS.supports?.("corner-shape", "squircle");
/** How far along each edge a continuous corner of radius 1 reaches, as Core Animation's. */
const CONTINUOUS_REACH = 1.528;
/** The `superellipse()` that at that reach passes where a circle of radius 1 does on the diagonal. */
const CONTINUOUS_SUPERELLIPSE = 1.7;

/** The largest SVG (in UTF-16 units) shown from a `data:` URL, an icon's
 * size; a larger one is a blob URL, kept out of the CSS rules (never
 * removed) a tint's mask is written in. */
const SVG_DATA_URL_MAX = 4 * 1024;

/** A browser URL for in-memory image `data` (an SVG's text, or bytes) of
 * media type `type`. A small SVG is a `data:` URL: the browser draws one in
 * the frame that first shows it, where a `blob:` URL (even one already
 * decoded) paints a frame or two later (#4578). Others are blob URLs. */
function inlineUrl(data, type) {
  if (typeof data === "string" && type === "image/svg+xml" && data.length <= SVG_DATA_URL_MAX) {
    return `data:image/svg+xml,${encodeURIComponent(data)}`;
  }
  return URL.createObjectURL(new Blob([data], { type }));
}

/** Frees `url`, made by `inlineUrl`: a `data:` URL holds nothing to free. */
function revokeInlineUrl(url) {
  if (url.startsWith("blob:")) URL.revokeObjectURL(url);
}

/**
 * What computed style `cs` transforms `el` by when a picture paints it:
 * `matrix` (`[a, b, c, d, e, f]`) about the point `x`, `y` of its box, and
 * whether it does more than move it (`turns`). Null for no transform. A
 * canvas draws no perspective: the matrix is the projection's slope at the
 * transform's origin.
 */
function paintTransform(cs, el) {
  const set = (v) => (v && v !== "none" ? v : "");
  const translate = set(cs.translate), rotate = set(cs.rotate), scale = set(cs.scale), transform = set(cs.transform);
  if (!translate && !rotate && !scale && !transform) return null;
  // The properties as functions: `rotate` is an angle, or an axis (a letter
  // or a vector) and an angle.
  const turn = rotate.split(" ");
  const angle = turn.pop();
  const axis = { x: [1, 0, 0], y: [0, 1, 0], z: [0, 0, 1] }[turn[0]] ?? (turn.length ? turn : [0, 0, 1]);
  const [sx, sy = sx, sz = 1] = scale.split(" ");
  const m = new DOMMatrix([
    rotate && `rotate3d(${axis.join()},${angle})`,
    scale && `scale3d(${sx},${sy},${sz})`,
    transform,
  ].filter(Boolean).join(" "));
  const [tx, ty = 0] = translate.split(" ").map((v, i) =>
    (v.endsWith("%") ? (parseFloat(v) / 100) * (i ? el.offsetHeight : el.offsetWidth) : parseFloat(v) || 0));
  const [x = 0, y = 0] = (cs.transformOrigin ?? "").split(" ").map((v) => parseFloat(v) || 0);
  const k = m.m44, k2 = k * k;
  const a = (m.m11 * k - m.m41 * m.m14) / k2, b = (m.m12 * k - m.m42 * m.m14) / k2;
  const c = (m.m21 * k - m.m41 * m.m24) / k2, d = (m.m22 * k - m.m42 * m.m24) / k2;
  const same = (v, to) => Math.abs(v - to) < 1e-6;
  return {
    matrix: [a, b, c, d, m.m41 / k + tx, m.m42 / k + ty],
    x,
    y,
    turns: !(same(a, 1) && same(b, 0) && same(c, 0) && same(d, 1)),
    // Its back faces the viewer: a hidden one draws nothing.
    away: cs.backfaceVisibility === "hidden" && m.inverse().m33 < 0,
  };
}

/** What `inherits` found of each animation: reading the keyframes of many takes longer than listing them. */
const INHERITS = new WeakMap();

/** Whether animation `a` changes a style its element's children inherit and pictures paint (their text's color, say). */
function inherits(a) {
  const known = INHERITS.get(a);
  if (known !== undefined) return known;
  const names = a.transitionProperty ? [a.transitionProperty] : (a.effect.getKeyframes?.() ?? []).flatMap((k) => Object.keys(k));
  const found = names.some((name) => /^(--|color$|visibility$|font|letter)/.test(name));
  INHERITS.set(a, found);
  return found;
}

/** `font-stretch`'s keywords, the only widths a `font` shorthand takes, by percentage. */
const STRETCHES = { "50%": "ultra-condensed", "62.5%": "extra-condensed", "75%": "condensed", "87.5%": "semi-condensed",
  "112.5%": "semi-expanded", "125%": "expanded", "150%": "extra-expanded", "200%": "ultra-expanded" };

/** The `font` shorthand of computed style `cs` from its longhands. */
function longhandFont(cs) {
  if (!cs.fontSize) return "";
  return `${cs.fontStyle} ${cs.fontWeight} ${STRETCHES[cs.fontStretch] ?? "normal"} ${cs.fontSize} ${cs.fontFamily}`;
}

/**
 * Where the pieces of `text`, a run `w` wide, go: `[piece, x]`. Canvas has
 * no tabular figures: with `tabular` each digit is centered in a cell, all
 * of one width, which is what the run's width leaves them beside its other
 * text. `apart` is the letter spacing of a canvas that applies none (each
 * character is a piece then).
 */
function placePieces(cx, text, w, tabular, apart) {
  // A digit with a mark on it (a keycap emoji) is not a figure.
  const pieces = apart ? clusters(text) : text.split(/([0-9](?!\p{M}))/u).filter(Boolean);
  const digit = (piece) => tabular && piece >= "0" && piece <= "9" && piece.length === 1;
  const widths = pieces.map((piece) => cx.measureText(piece).width + apart);
  let rest = w;
  let digits = 0;
  pieces.forEach((piece, i) => {
    if (digit(piece)) digits += 1;
    else rest -= widths[i];
  });
  const cell = rest / digits;
  let x = 0;
  return pieces.map((piece, i) => {
    const wide = digit(piece) && cell > 0;
    const at = [piece, wide ? x + (cell - widths[i]) / 2 : x];
    x += wide ? cell : widths[i];
    return at;
  });
}

/** The CSS `zoom` of computed style `cs`: 1 for none. */
function zoomIn(cs) {
  return parseFloat(cs.zoom) || 1;
}

/**
 * `el`'s border box as laid out, before transforms: `[x, y, w, h]` from where
 * its parent's content starts (`contentOrigin`). All in `el`'s own points: a
 * CSS `zoom` of its own scales the place in its parent as it scales the box.
 */
function layoutBox(el) {
  // Inside an inline SVG: nothing a picture paints.
  if (el.offsetWidth === undefined) return [0, 0, 0, 0];
  const cs = getComputedStyle(el);
  const px = (v, whole) => {
    const n = parseFloat(v);
    return Number.isNaN(n) ? whole : n;
  };
  // The offsets are whole points, the styles are not.
  const border = cs.boxSizing === "border-box";
  const w = border ? px(cs.width, el.offsetWidth) : el.offsetWidth;
  const h = border ? px(cs.height, el.offsetHeight) : el.offsetHeight;
  if (cs.position === "absolute" || cs.position === "fixed") {
    return [px(cs.left, el.offsetLeft) + px(cs.marginLeft, 0), px(cs.top, el.offsetTop) + px(cs.marginTop, 0), w, h];
  }
  const parent = el.parentElement;
  if (el.offsetParent === parent) return [el.offsetLeft, el.offsetTop, w, h];
  return [el.offsetLeft - parent.offsetLeft - parent.clientLeft, el.offsetTop - parent.offsetTop - parent.clientTop, w, h];
}

/**
 * How long a picture with letters stays as it is before it is painted again
 * in main memory (`letterCanvas`), in ms.
 */
const LETTERS_REST_MS = 200;
/** The time between the two steps of that, painting it and putting it to use, in ms: about two frames, so that no frame does both (`settleLetters`). */
const LETTERS_STEP_MS = 32;

/**
 * A canvas in main memory for letters a shader samples. On the GPU, Chrome
 * draws a letter damaged now and then, and a picture that does not change
 * keeps it; in main memory it does not, but everything on the canvas is
 * drawn slower, too slow for every frame. So a picture is painted on the
 * GPU while it changes, and once more on such a canvas when it holds
 * letters and has come to rest (`settleLetters`).
 */
function letterCanvas() {
  // The first operation on an element in main memory waits for the GPU's
  // process (12 to 18 ms in Chrome), one on a canvas without an element does not.
  const canvas = typeof OffscreenCanvas !== "undefined" ? new OffscreenCanvas(1, 1) : document.createElement("canvas");
  // The first call decides, later ones give the same context.
  const cx = canvas.getContext("2d", { willReadFrequently: true });
  // Chrome's `save` forgets the language, by which it picks the shapes of Chinese characters.
  cx.save = () => {
    const { lang } = cx;
    Object.getPrototypeOf(cx).save.call(cx);
    cx.lang = lang;
  };
  canvas._steady = true;
  return canvas;
}

/** Frees the pixels of a canvas nothing shows any more now, not when it is collected. */
function freeCanvas(canvas) {
  canvas.width = canvas.height = 0;
}

/**
 * Whether a box in `cx`'s points is on its canvas, at least in part: on the
 * part in use (`_part`) of a shared one. What clips the box is not asked, so
 * one scrolled out of a view inside the picture counts too.
 */
function reaches(cx, x, y, w, h) {
  const { width, height } = cx.canvas._part ?? cx.canvas;
  const m = cx.getTransform();
  const xs = [], ys = [];
  for (const [px, py] of [[x, y], [x + w, y], [x, y + h], [x + w, y + h]]) {
    xs.push(m.a * px + m.c * py + m.e);
    ys.push(m.b * px + m.d * py + m.f);
  }
  return Math.max(...xs) > 0 && Math.min(...xs) < width && Math.max(...ys) > 0 && Math.min(...ys) < height;
}

/** Where the content of `el` starts (inside its border, as scrolled), its box at `x`, `y`. */
function contentOrigin(el, x, y) {
  return [x + el.clientLeft - el.scrollLeft, y + el.clientTop - el.scrollTop];
}

/** The class of CSS text `text` (as the engine names them), defined when
 * new; `weight` repeats it in the selector, over the views' style classes. */
function cssClass(text, weight = 2) {
  let h = 0x811c9dc5;
  for (const b of encoder.encode(text)) h = Math.imul(h ^ b, 0x01000193);
  const name = `nsh-${(h >>> 0).toString(16).padStart(8, "0")}`;
  defineClass(name, text, false, weight);
  // The engine may define and release the same text (`op_uncss`).
  CLASSES.pinned.add(name);
  return name;
}

/** Marks `el`'s inline transform as transiently owned by navigation/modal motion. */
function setTransientTransform(el, value) {
  el._transientTransform = true;
  el.style.transform = value;
}

/** Releases transient transform ownership and restores `el`'s active animation or static style transform. */
function restoreTransform(el) {
  el._transientTransform = false;
  const base = el._animation?.transform || el._transform || "";
  if (el.style.transform !== base) el.style.transform = base;
}

/** When a change of `prop` under the transitions of rule `style` has
 * ended (ms after it): 0 when it does not transition. */
function transitionEnd(style, prop) {
  const props = (style.transitionProperty || "").split(",").map((p) => p.trim());
  const i = props.findIndex((p) => p === prop || p === "all");
  if (i < 0) return 0;
  const ms = (list) => {
    const all = (list || "0s").split(",");
    const v = all[i % all.length].trim();
    return (parseFloat(v) || 0) * (v.endsWith("ms") ? 1 : 1000);
  };
  return Math.max(0, ms(style.transitionDuration) + ms(style.transitionDelay));
}

/** How many pieces a spring's curve is drawn in (`encode.rs` `sampled_easing`). */
const SPRING_PIECES = 48;

/**
 * A spring of damping ratio `zeta` and natural angular frequency `omega`
 * (per ms), `t` ms after it started: how far a value released at rest is
 * (`p`), how far a unit of speed has carried one (`carry`), and how fast
 * both change (`nsh_core::transition`'s `Timing::take_over`).
 */
function springAt([zeta, omega], t) {
  let p;
  let carry;
  if (Math.abs(zeta - 1) < 1e-3) {
    const e = Math.exp(-omega * t);
    carry = t * e;
    p = 1 - e - omega * carry;
  } else if (zeta < 1) {
    const wd = omega * Math.sqrt(1 - zeta * zeta);
    const e = Math.exp(-zeta * omega * t);
    carry = e * Math.sin(wd * t) / wd;
    p = 1 - e * Math.cos(wd * t) - zeta * omega * carry;
  } else {
    const root = omega * Math.sqrt(zeta * zeta - 1);
    const slow = zeta * omega - root;
    const fast = zeta * omega + root;
    const s = Math.exp(-slow * t);
    const f = Math.exp(-fast * t);
    carry = (s - f) / (fast - slow);
    p = 1 - (fast * s - slow * f) / (fast - slow);
  }
  return { p, carry, pRate: omega * omega * carry, carryRate: 1 - p - 2 * zeta * omega * carry };
}

/** The easing of `spring` over `ms`, starting at `speed` (per ms, of the
 * way it goes). */
function springEasing(spring, ms, speed) {
  const curve = [];
  for (let k = 0; k < SPRING_PIECES; k++) {
    const { p, carry } = springAt(spring, ms * k / SPRING_PIECES);
    curve.push((p + speed * carry).toFixed(4));
  }
  return `linear(${curve},1)`;
}

/** The speed all numbers from `from` to `to` have in common, each as a part
 * of its way: those of a move sent back the way it came. One easing then
 * moves them all. Null when they differ. */
function commonSpeed(from, to, speeds) {
  let common = null;
  for (const [i, v] of speeds.entries()) {
    const way = to[i] - from[i];
    if (way === 0 && v === 0) continue;
    const speed = v / way;
    common ??= speed;
    // Not finite: it is where it goes, and moving.
    if (!(Math.abs(speed - common) <= 1e-3 * Math.abs(common) + 1e-9)) return null;
  }
  return common;
}

/** The spring the style transitions of class `name` run on, as `encode.rs`
 * `view_css` notes it in the rule: `{ spring: [zeta, omega], ms, delay }`. */
function springOf(name) {
  const text = name && CLASSES.texts.get(name);
  const noted = text?.includes("/*spring ") && /\/\*spring (\S+) (\S+) (\S+) (\S+)\*\//.exec(text);
  return noted ? { spring: [+noted[1], +noted[2]], ms: +noted[3], delay: +noted[4] } : null;
}

/** The name of CSS property `prop` in a keyframe. */
const cssProp = (prop) => prop.replace(/-([a-z])/g, (_, c) => c.toUpperCase());

/** The numbers of the computed values `a` and `b` of `prop`, when they
 * are alike but for those (else null). */
function alikeNumbers(prop, a, b) {
  if (prop === "transform") {
    // Lists of the same functions go function by function, others as matrices.
    const kinds = (v) => v.replace(/[-+\d.e]+/g, "");
    if (kinds(a) !== kinds(b)) {
      try {
        return [a, b].map((v) => [...new DOMMatrix(v).toFloat64Array()]);
      } catch {
        return null;
      }
    }
  }
  const NUMBER = /-?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/g;
  // Colors by their premultiplied parts, as they are interpolated; an opaque one is written without its alpha.
  const [x, y] = [a, b].map((v) => v.replace(/rgba?\(([^)]*)\)/g, (_, parts) => {
    const [red, green, blue, alpha = 1] = parts.split(",").map(Number);
    return `rgba(${red * alpha}, ${green * alpha}, ${blue * alpha}, ${alpha * 255})`;
  }));
  if (x.replace(NUMBER, "#") !== y.replace(NUMBER, "#")) return null;
  return [x, y].map((v) => (v.match(NUMBER) ?? []).map(Number));
}

/** Puts `el` in class `name` in place of its previous one of `slot`. */
function swapClass(el, slot, name) {
  const old = el[slot];
  if (old === name) return;
  if (old) el.classList.remove(old);
  if (name) el.classList.add(name);
  el[slot] = name;
}

/** The first node of `el` over its inset shadows (`placeInset`). */
function firstOver(el) {
  return el._inset ? el._inset.nextSibling : el.firstChild;
}

/**
 * The one color text view `el` is drawn in (null: several, which its runs
 * carry): on the element, which the runs inherit it from, so a change of it
 * transitions as CSS's `color` does (`transition-colors`, from the color on
 * screen, whatever runs are made meanwhile). A text that was several colors
 * takes its one color at once, as on the native backends.
 */
function setTextColor(el, color) {
  const shown = el._textColor;
  if (color === shown) return;
  el._textColor = color;
  if (color == null) {
    el.style.color = "";
  } else if (shown === null) {
    // From several colors: no transition from the element's stale color.
    const transition = el.style.transition;
    el.style.transition = "none";
    el.style.color = color;
    void getComputedStyle(el).color;
    el.style.transition = transition;
  } else {
    el.style.color = color;
  }
}

/**
 * Fills a run with `text`, the characters of links (`parts`: `[from, to,
 * link]`, UTF-16) in elements inside it that name their link (`links`):
 * inline, they keep the run's shaping and bidi order. A link that takes
 * presses and goes somewhere a browser opens (its `address`,
 * `textLinkAddress`) is an `a`, as a `Link` is: the browser shows where it
 * goes, a click with a modifier key or the middle button opens it there
 * (`LINK_SELECTOR`), and its menu is the browser's link menu
 * (`contextMenu`). Any other link that takes presses is a span read as a
 * link (`role="link"`). Each link's elements are kept in its `parts`, in
 * text order: the first is its stop of Tab (`linkStops`).
 */
function fillRun(run, text, parts, links, join = 0) {
  run._join = join || 0;
  const lead = (join & 1) ? "\u200d" : "";
  const tail = (join & 2) ? "\u200d" : "";
  if (!parts?.length) {
    run.textContent = lead + text + tail;
    return;
  }
  let at = 0;
  for (const [from, to, index] of parts) {
    if (from > at) run.append((at === 0 ? lead : "") + text.slice(at, from));
    const link = links[index];
    const presses = PRESS_EVENTS.some((e) => link.events?.has(e));
    const el = document.createElement(presses && link.address ? "a" : "span");
    el.textContent = (from === 0 ? lead : "") + text.slice(from, to) + (to === text.length ? tail : "");
    el._link = link;
    (link.parts ??= []).push(el);
    if (el.localName === "a") {
      el.setAttribute("href", link.address);
      // A drag selects its characters, as a span's do. Tab reaches only
      // the link's first element, when the link is a stop (`linkStops`).
      el.draggable = false;
      el.tabIndex = -1;
    } else if (presses) {
      el.setAttribute("role", "link");
    }
    // A link's pointer over the I-beam of selectable text, as a browser's
    // `<a>` and the other desktops' link spans.
    if (presses) el.classList.add("nsh-link");
    run.append(el);
    at = to;
  }
  if (at < text.length) run.append(text.slice(at) + tail);
}

/** The text node and offset of character `offset` of a run. */
function runPoint(run, offset) {
  const walker = document.createTreeWalker(run, NodeFilter.SHOW_TEXT);
  let node = null;
  for (let next = walker.nextNode(); next; next = walker.nextNode()) {
    node = next;
    if (offset <= node.length) return [node, offset];
    offset -= node.length;
  }
  return node ? [node, node.length] : [run, 0];
}

/** The character standing for an attachment in a text's content. */
const ATTACHMENT = String.fromCharCode(0xfffc);
/** The vertical gap (points) between two texts from which a copy puts a
 * blank line between them, as `nsh_core::selection::BLOCK_BREAK`. */
const BLOCK_BREAK = 8;

/**
 * The copy texts (`copyText`) of a text's attachments that a copy puts
 * `before` run `run`'s characters (else after them, before the line's
 * break), of those in the selected UTF-16 range `start..end`. `copies` are
 * `[offset, text, run, before]`, as the text's mount item sends them: the
 * runs hold no attachments.
 */
function copiesAround(copies, run, before, start, end) {
  let out = "";
  for (const [at, text, r, b] of copies ?? []) {
    if (r === run && !!b === before && at >= start && at < end) out += text;
  }
  return out;
}

/** Element children of an attachment-only text `el` excluding synthetic
 * runs, backgrounds and border/inset overlays. */
function copyOnlyChildren(el) {
  const out = [];
  for (const child of el?.children ?? []) {
    const cls = child.classList;
    if (cls?.contains("nsh-run") || cls?.contains("nsh-run-bg") || cls?.contains("nsh-inset") || cls?.contains("nsh-border")) {
      continue;
    }
    out.push(child);
  }
  return out;
}

/** Deepest non-overlay element inside an attachment wrapper (e.g. a
 * formula block's `<canvas>`). */
function copyOnlyLeaf(el) {
  let cur = el;
  while (cur) {
    let next = null;
    for (const child of cur.children ?? []) {
      const cls = child.classList;
      if (cls?.contains("nsh-inset") || cls?.contains("nsh-border")) continue;
      next = child;
      break;
    }
    if (!next) break;
    cur = next;
  }
  return cur;
}

/** The UTF-16 offset span `[from, to)` of an attachment-only text `el`
 * covered by `range`, or `null` when `range` does not cover it. */
function copyOnlySpan(el, range) {
  if (!el || !range.intersectsNode(el)) return null;
  if (typeof range.compareBoundaryPoints !== "function") return [0, Infinity];
  const children = copyOnlyChildren(el);
  if (!children.length) return [0, Infinity];
  let firstSlot = Infinity;
  let endSlot = -1;
  for (let i = 0; i < children.length; i++) {
    const child = children[i];
    const leaf = copyOnlyLeaf(child);
    if (!range.intersectsNode(leaf)) continue;
    const sub = document.createRange();
    if (leaf.parentNode) sub.selectNode(leaf);
    else sub.selectNodeContents(child);
    // Range.START_TO_START (0), Range.END_TO_END (2).
    if (range.compareBoundaryPoints(0, sub) > 0) sub.setStart(range.startContainer, range.startOffset);
    if (range.compareBoundaryPoints(2, sub) < 0) sub.setEnd(range.endContainer, range.endOffset);
    if (!sub.collapsed) {
      firstSlot = Math.min(firstSlot, i);
      endSlot = i + 1;
    }
  }
  if (firstSlot >= endSlot) return null;
  if (firstSlot === 0 && endSlot >= children.length) return [0, Infinity];
  const copies = el._copyTexts ?? [];
  let from = Infinity;
  let to = -1;
  for (let k = 0; k < copies.length; k++) {
    const entry = copies[k];
    const slot = entry.length > 4 ? entry[4] : (copies.length === children.length ? k : entry[0]);
    if (slot >= firstSlot && slot < endSlot) {
      from = Math.min(from, entry[0]);
      to = Math.max(to, entry[0] + 1);
    }
  }
  return from < to ? [from, to] : null;
}

/** The name of text view `el`: its text, with the words of its inline views
 * (`_inline`) where they are in it. */
function textLabel(el) {
  if (!el._inline) return el._textLabel;
  const { words, views } = el._inline;
  return words.map((part, i) => part + (views[i] ? viewWords(views[i]) : "")).join("").trimEnd();
}

/** What a screen reader reads of `el`, a view inside a text: its label, or
 * the texts in it. */
function viewWords(el) {
  if (el._dying || el._removing || el._props?.hidden || CLASSES.hidden.has(el._class)) return "";
  if (el._props?.label != null) return el._props.label;
  if (el._textLabel != null) return textLabel(el);
  return [...el.children].filter((child) => child._id !== undefined).map(viewWords).filter(Boolean).join(" ");
}

/** The line break (`lineBreaks`) after `run`: right after it, or after the
 * inline views that end its line. */
function breakAfter(run) {
  let node = run.nextSibling;
  while (node && node._id !== undefined) node = node.nextSibling;
  return node?.nodeType === 3 ? node : null;
}

/** The outermost text with inline views around `el` (or `el`) in `scope`, or
 * null: the runs in it are together in the DOM, but copied in an order of
 * their own (`copyOrder`). */
function outermostInline(el, scope) {
  let out = null;
  for (; el && el !== scope; el = el.parentNode) if (el._inline) out = el;
  return out;
}

/**
 * The runs reached in one text and in its inline views (`[run, text, from,
 * to]`, in the DOM's order) as a copy takes them. The views are among the
 * text's runs in the DOM, but its own runs stay together and the texts in
 * the views come after them, as the native platforms list them. A selection
 * (`range`) that ends in the text's own runs passed over the views: they are
 * left out (`copyText` says what they copy as), unless it started in them.
 * No `range` takes them all.
 */
function copyOrder(reached, range) {
  // Each text's own runs, and the texts in its inline views.
  const texts = new Map();
  const top = [];
  const listed = (text) => {
    let entry = texts.get(text);
    if (entry) return entry;
    entry = { runs: [], inner: [] };
    texts.set(text, entry);
    let around = text.parentNode;
    while (around && !around._inline) around = around.parentNode;
    (around ? listed(around).inner : top).push(entry);
    return entry;
  };
  for (const item of reached) listed(item[0].parentNode).runs.push(item);
  const out = [];
  const take = ({ runs, inner }) => {
    out.push(...runs);
    inner.forEach(take);
  };
  top.forEach(take);
  const end = range?.endContainer;
  const ended = (end?.nodeType === 1 ? end : end?.parentElement)?.closest(".nsh-run")?.parentNode;
  if (!ended?._inline) return out;
  return out.filter(([run]) => run.parentNode === ended || !ended.contains(run) || (run._copyOnly ? run.parentNode : run).contains(range.startContainer));
}

/**
 * Holds selection `sel` while the children of texts with inline views are put
 * in another order (`placeInline`): what it returns selects the same again.
 * An end in a run's characters goes on at them. One in a text itself is
 * between two of its children, whose numbers change: it goes by the runs and
 * views the selection covers, which it covers wherever they are then.
 */
function holdSelection(sel) {
  const range = sel.getRangeAt(0);
  const { startContainer, startOffset, endContainer, endOffset } = range;
  const backward = sel.anchorNode !== startContainer || sel.anchorOffset !== startOffset;
  const hold = (node, offset, end) => {
    const covered = node._inline ? [...node.childNodes].filter((child) => range.intersectsNode(child)) : [];
    if (!covered.length) return () => [node, Math.min(offset, (node.data ?? node.childNodes).length)];
    // Line breaks (`lineBreaks`) are made anew: one goes with the run before it.
    const broken = covered.at(-1).nodeType === 3;
    const nodes = new Set(covered);
    return () => {
      const children = [...node.childNodes];
      const first = children.findIndex((child) => nodes.has(child));
      if (first < 0) return [node, Math.min(offset, children.length)];
      if (!end) return [node, first];
      const last = children.findLastIndex((child) => nodes.has(child)) + 1;
      return [node, broken && children[last]?.nodeType === 3 ? last + 1 : last];
    };
  };
  const start = hold(startContainer, startOffset, false);
  const end = hold(endContainer, endOffset, true);
  return () => {
    if (!startContainer.isConnected || !endContainer.isConnected) return;
    const [from, to] = [start(), end()];
    const [anchor, focus] = backward ? [to, from] : [from, to];
    // WebKit moves its selection and its range apart as nodes move: both count.
    const now = sel.rangeCount ? sel.getRangeAt(0) : null;
    const same = (node, offset, [wantNode, wantOffset]) => node === wantNode && offset === wantOffset;
    if (now && same(now.startContainer, now.startOffset, from) && same(now.endContainer, now.endOffset, to)
      && same(sel.anchorNode, sel.anchorOffset, anchor) && same(sel.focusNode, sel.focusOffset, focus)) return;
    sel.setBaseAndExtent(...anchor, ...focus);
  };
}

/** The offset in a run of a boundary (`container`, `offset`) inside it. */
function runOffset(run, container, offset) {
  const range = document.createRange();
  range.setStart(run, 0);
  range.setEnd(container, offset);
  return range.toString().length;
}

/** The start (or, with `end`, the end) of `run`'s characters, as a
 * selection boundary in its first or last text node; null when it has
 * none. */
function runEdge(run, end) {
  const walker = document.createTreeWalker(run, NodeFilter.SHOW_TEXT);
  let first = null;
  let last = null;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    first ??= node;
    last = node;
  }
  if (!first) return null;
  return end ? [last, last.data.length] : [first, 0];
}

/** Where a caret at viewport point (`x`, `y`) lands inside `run` (whose rect
 * is `box`). Falls back to the nearer logical edge when caret hit-testing
 * misses the run. */
function runCaretAt(run, box, x, y = (box.top + box.bottom) / 2) {
  const caret = document.caretPositionFromPoint?.(x, y);
  if (caret && run.contains(caret.offsetNode)) return [caret.offsetNode, caret.offset];
  const range = document.caretRangeFromPoint?.(x, y);
  if (range && run.contains(range.startContainer)) return [range.startContainer, range.startOffset];
  return runEdge(run, (x - box.left > box.right - x) !== (getComputedStyle(run).direction === "rtl"));
}

/** Collects the non-empty `.nsh-run` children of `text` belonging to the line
 * nearest viewport `y`, in DOM order as `[run, box]` pairs. Uses binary search
 * when `text` has many children laid out top-to-bottom, falling back to a full
 * scan if non-monotonic layout (such as multi-column runs) is detected. */
function nearestLineRuns(text, y) {
  const away = (box) => (y < box.top ? box.top - y : y > box.bottom ? y - box.bottom : 0);
  // The nearest run: the upper one of two equidistant lines across a gap, and
  // the lower one on the shared edge of two touching lines, matching the
  // browser's [top, bottom) hit-test box.
  const better = (b, best) => {
    const db = away(b[1]), d = away(best[1]);
    if (db !== d) return db < d;
    return d === 0 && y >= best[1].bottom && y < b[1].bottom;
  };
  const pickLine = (boxes) => {
    if (!boxes.length) return null;
    const [, near] = boxes.reduce((best, b) => (better(b, best) ? b : best));
    return boxes.filter(([, box]) => box.top < near.bottom && near.top < box.bottom);
  };
  const fullScan = () => {
    const boxes = [];
    for (const child of text.children) {
      if (child.classList.contains("nsh-run") && child.textContent) {
        boxes.push([child, child.getBoundingClientRect()]);
      }
    }
    return pickLine(boxes);
  };
  const children = text.children;
  const n = children.length;
  if (n <= 64) return fullScan();
  const isRun = (i) => {
    const el = children[i];
    return !!el && el.classList.contains("nsh-run") && el.textContent.length > 0;
  };
  let first = -1;
  for (let i = 0; i < n; i++) if (isRun(i)) { first = i; break; }
  if (first < 0) return null;
  let last = first;
  for (let i = n - 1; i > first; i--) if (isRun(i)) { last = i; break; }
  const firstBox = children[first].getBoundingClientRect();
  if (first === last) return [[children[first], firstBox]];
  const lastBox = children[last].getBoundingClientRect();
  if (firstBox.top > lastBox.bottom) return fullScan();
  // Spot-check quartile points (and the run before the midpoint) so a
  // multi-column or out-of-order layout falls back to a full scan immediately.
  let prevTop = firstBox.top;
  for (const frac of [0.25, 0.5, 0.75]) {
    const idx = first + Math.floor((last - first) * frac);
    if (idx <= first || idx >= last || !isRun(idx)) continue;
    const box = children[idx].getBoundingClientRect();
    if (box.bottom < prevTop - 1) return fullScan();
    if (idx > first && isRun(idx - 1) && children[idx - 1].getBoundingClientRect().top > box.bottom + 1) return fullScan();
    prevTop = Math.max(prevTop, box.top);
  }
  if (lastBox.bottom < prevTop - 1) return fullScan();

  // Binary search for the first run whose bottom > y.
  let lo = first, hi = last;
  let loTop = firstBox.top, hiBottom = lastBox.bottom;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    let k = -1;
    for (let i = mid; i >= lo; i--) if (isRun(i)) { k = i; break; }
    if (k < 0) {
      for (let i = mid + 1; i <= hi; i++) if (isRun(i)) { k = i; break; }
      if (k < 0) break;
      lo = k;
    }
    const box = children[k].getBoundingClientRect();
    if (box.bottom < loTop - 1 || box.top > hiBottom + 1) return fullScan();
    if (box.bottom <= y) {
      lo = k + 1;
      loTop = Math.max(loTop, box.top);
    } else {
      hi = k;
      hiBottom = Math.min(hiBottom, box.bottom);
    }
  }
  let pivot = Math.min(lo, last);
  if (!isRun(pivot)) {
    let found = -1;
    for (let i = pivot; i <= last; i++) if (isRun(i)) { found = i; break; }
    if (found < 0) for (let i = pivot - 1; i >= first; i--) if (isRun(i)) { found = i; break; }
    if (found < 0) return null;
    pivot = found;
  }

  // Expand left and right from `pivot` across full line bands so a short run
  // on a mixed-font-size line never stops the scan before a taller run of the
  // same line (or a touching / equidistant sibling line) is seen.
  const pivotBox = children[pivot].getBoundingClientRect();
  let bestAway = away(pivotBox);
  const expand = (start, step, limit) => {
    const out = [];
    let curTop = pivotBox.top;
    let curBottom = pivotBox.bottom;
    let crossed = 0;
    for (let i = start; step > 0 ? i <= limit : i >= limit; i += step) {
      if (!isRun(i)) continue;
      const box = children[i].getBoundingClientRect();
      if (step < 0 ? box.top > curBottom + 1 : box.bottom < curTop - 1) return null;
      const d = away(box);
      const nextBand = step < 0 ? box.bottom <= curTop : box.top >= curBottom;
      if (nextBand) {
        const pastY = step < 0 ? box.bottom <= y : box.top >= y;
        if (crossed >= 2 && pastY && d > bestAway) break;
        crossed = d < bestAway ? 0 : crossed + 1;
        curTop = box.top;
        curBottom = box.bottom;
      } else {
        if (box.top < curTop) curTop = box.top;
        if (box.bottom > curBottom) curBottom = box.bottom;
      }
      if (d < bestAway) bestAway = d;
      out.push([children[i], box]);
    }
    return out;
  };
  const left = expand(pivot - 1, -1, first);
  if (!left) return fullScan();
  const right = expand(pivot + 1, 1, last);
  if (!right) return fullScan();
  left.reverse();
  left.push([children[pivot], pivotBox], ...right);
  return pickLine(left);
}

/**
 * Where a selection at the viewport point (`x`, `y`) goes in `text`, a
 * text's element of absolutely placed runs, as a page's text would take
 * it: on the line nearest `y` (the one whose runs reach it, else the
 * nearest below or above), at its start left of it, at its end right of
 * it (in a right-to-left line the other way), else at the character
 * there. Null when the text has no characters. A browser hit-tests a
 * point beside the runs (past a line's end, between lines) to the text's
 * element itself, before every run.
 */
function textCaretAt(text, x, y) {
  const logical = nearestLineRuns(text, y);
  if (!logical?.length) return null;
  const line = [...logical].sort((a, b) => a[1].left - b[1].left);
  // The line's direction is the text's: a run's own may differ (`nsh-rtl`).
  const rtl = getComputedStyle(text).direction === "rtl";
  const edge = (end) => runEdge(logical[end ? logical.length - 1 : 0][0], end);
  if (x <= line[0][1].left) return edge(rtl);
  if (x >= line[line.length - 1][1].right) return edge(!rtl);
  // Over the line, above or below its runs: the character at `x` on it.
  const [run, box] = line.find(([, b]) => x <= b.right) ?? line[line.length - 1];
  return runCaretAt(run, box, x);
}

/** The runs of the paragraph `run` is in: from the run after the last hard
 * break before it to the run its own paragraph's hard break follows (a
 * soft break, where a long line wrapped, is `" "`; a hard one `"\n"`). */
function paragraphRuns(run) {
  const isRun = (el) => el?.classList?.contains("nsh-run");
  const sibling = (el, back) => {
    let next = back ? el.previousElementSibling : el.nextElementSibling;
    while (next && !isRun(next)) next = back ? next.previousElementSibling : next.nextElementSibling;
    return next;
  };
  let first = run;
  for (let before = sibling(first, true); before && before._after !== "\n"; before = sibling(before, true)) first = before;
  let last = run;
  while (last._after !== "\n") {
    const after = sibling(last, false);
    if (!after) break;
    last = after;
  }
  return [first, last];
}

/** How many players the page made, kept on the document: every copy of the
 * runtime on the page counts with it, so the views' own style rules
 * (`classPrefix`) and DOM ids of two copies' players do not collide, as
 * the rules all apply to the whole document. */
const PLAYERS = Symbol.for("nsh.players");

/** How many players imported each wasm-bindgen glue, by URL. */
const glueImports = new Map();

/**
 * Imports the wasm-bindgen glue at `url` for one player. The glue keeps its
 * module's state (memory views, wasm-bindgen's heap) at its top level, so
 * every player after the first imports it under a URL of its own: another
 * instance of the module. The first keeps the URL the page preloads.
 */
function importGlue(url, base) {
  const href = new URL(String(url), base);
  const imported = glueImports.get(href.href) ?? 0;
  glueImports.set(href.href, imported + 1);
  if (imported > 0) href.searchParams.set("player", String(imported));
  return import(href.href);
}

/**
 * The script a web view's HTML starts with: the first message from the
 * player carrying `token` hands it the port `window.nsh.postMessage`
 * writes to, and which runs `injectJavaScript` and history steps. The
 * page's own `message` listeners never see that message.
 */
function webBridge(token) {
  return `(() => {
  let port = null;
  const queue = [];
  window.nsh = { postMessage(data) { data = String(data); port ? port.postMessage(data) : queue.push(data); } };
  addEventListener("message", (e) => {
    if (port || e.source !== parent || e.data !== ${JSON.stringify(token)} || !e.ports[0]) return;
    e.stopImmediatePropagation();
    port = e.ports[0];
    port.onmessage = (m) => {
      const d = m.data;
      if (d && d.eval != null) { try { (0, eval)(String(d.eval)); } catch (err) { console.error(err); } }
      else if (d && d.go) history.go(d.go);
    };
    for (const data of queue.splice(0)) port.postMessage(data);
  });
})();`;
}

/// Measurements between dropping the measuring context (see `measure_text`):
/// 5000 ≈ 4 seconds for a table that measures on every frame, which holds
/// Blink's shape cache around 5 MB.
const MEASURE_ROUNDS = 5000;

/// The context text is measured with: a `<canvas>` element where there is a
/// document. On macOS, Chrome 69 to 103 crash the renderer when an
/// `OffscreenCanvas` context's `font` names `BlinkMacSystemFont`, as the
/// system font stack (`src/text/css.rs`) does; a `<canvas>` measures the same
/// font the DOM draws.
function measureContext() {
  const canvas = typeof document !== "undefined"
    ? document.createElement("canvas")
    : new OffscreenCanvas(1, 1);
  return canvas.getContext("2d");
}

/**
 * The width of `text` in CSS `font` with `font-variant-numeric` `numeric`
 * as the DOM draws it: measured on a hidden run where there is a document,
 * in `cx` where there is none. Canvas `measureText` measures some text
 * other than as the DOM draws it, and runs laid out at its widths overflow
 * their boxes or stand apart: it has no numeric variants (tabular digits
 * are wider than the proportional ones it measures), places glyphs as at a
 * pixel ratio of 1 (a hinted font and color emoji draw narrower or wider
 * at other ratios), and a font with optical sizes (the system font on
 * Apple platforms) can draw at a different optical size than canvas
 * measures it at. The run's layout is forced for each string; the engine
 * caches the widths and measures figures by their characters.
 */
function measureWidth(cx, font, text, numeric = "normal", features = "normal") {
  const width = measureDrawnText(font, numeric, text, features);
  if (width != null) return width;
  cx.font = font;
  return cx.measureText(text).width;
}

/** Shared hidden `contain: strict` root for single-run measurement (`measureSpan`),
 * batched measurement (`measureBatchGroup`), and font/line-metric probes
 * (`measureProbeGroup`). Keeping all DOM probes inside one containment root
 * prevents a dirty sibling box from breaking Blink's subtree-only layout fast path. */
let measureBox = null;
let measureSpan = null;
let measureTextNode = null;
let measureBatchGroup = null;
let measureProbeGroup = null;
/** Last style applied to `measureSpan` so repeated single measurements skip style writes. */
let measureSpanFont = "";
let measureSpanNumeric = "";
let measureSpanFeatures = "";

function ensureMeasureBox() {
  if (typeof document === "undefined" || !document.body) return false;
  if (!measureBox?.isConnected) {
    measureBox = document.createElement("div");
    measureBox.setAttribute("aria-hidden", "true");
    measureBox.style.cssText = "position:fixed;left:0;top:0;width:0;height:0;overflow:hidden;"
      + "visibility:hidden;pointer-events:none;contain:strict";
    measureSpan = document.createElement("span");
    measureSpan.style.cssText = "position:absolute;left:0;top:0;white-space:pre;"
      + "letter-spacing:normal;word-spacing:normal;text-transform:none;font-kerning:auto;";
    measureTextNode = document.createTextNode("");
    measureSpan.append(measureTextNode);
    measureBox.append(measureSpan);
    document.body.append(measureBox);
    measureBatchGroup = null;
    measureProbeGroup = null;
    measureSpanFont = "";
    measureSpanNumeric = "";
    measureSpanFeatures = "";
  }
  return true;
}

/** Sets a run's OpenType features and variable font axes (`FontSettings::css`), after `font`, which resets them. */
function setFontSettings(style, settings) {
  if (settings === "normal") return;
  const [features, variations = "normal"] = settings.split(";");
  style.fontFeatureSettings = features;
  style.fontVariationSettings = variations;
}

/**
 * The width of `text` in CSS `font` with `font-variant-numeric` `numeric`
 * (`normal`, `tabular-nums`, ...), measured on a hidden span with a run's
 * CSS (font-variant-numeric: Chrome 52, Firefox 34, Safari 9.1), or null
 * without a document to measure in.
 */
function measureDrawnText(font, numeric, text, features = "normal") {
  if (!ensureMeasureBox()) return null;
  if (measureSpanFont !== font || measureSpanNumeric !== numeric || measureSpanFeatures !== features) {
    // `font` resets the variant and feature settings: set it first, as the
    // run's CSS does. Plain text needs no extra feature declaration.
    measureSpan.style.letterSpacing = "normal";
    measureSpan.style.font = font;
    measureSpan.style.fontVariantNumeric = numeric;
    setFontSettings(measureSpan.style, features);
    measureSpanFont = font;
    measureSpanNumeric = numeric;
    measureSpanFeatures = features;
  }
  measureTextNode.nodeValue = text;
  return measureSpan.getBoundingClientRect().width;
}

/**
 * Measures every string in `texts` (styled by `styles[styleIndices[i]]`) in a
 * single DOM layout pass and writes their widths into `out`. Returns false when
 * there is no document body to measure in.
 */
function measureDrawnBatch(styles, texts, styleIndices, out) {
  if (!ensureMeasureBox()) return false;
  if (!measureBatchGroup?.isConnected) {
    measureBatchGroup = document.createElement("div");
    measureBatchGroup.style.cssText = "position:absolute;left:0;top:0;";
    measureBox.append(measureBatchGroup);
  }
  const styleCount = styles.length;
  const groups = new Array(styleCount);
  const frags = new Array(styleCount);
  for (let s = 0; s < styleCount; s++) {
    const [font, numeric, features] = styles[s];
    const group = document.createElement("div");
    group.style.cssText = "position:absolute;left:0;top:0;white-space:pre;"
      + "letter-spacing:normal;word-spacing:normal;text-transform:none;font-kerning:auto;";
    group.style.font = font;
    group.style.fontVariantNumeric = numeric;
    setFontSettings(group.style, features);
    groups[s] = group;
    frags[s] = document.createDocumentFragment();
  }
  const count = texts.length;
  const spans = new Array(count);
  for (let i = 0; i < count; i++) {
    const span = document.createElement("span");
    span.textContent = texts[i];
    spans[i] = span;
    // Plain inline spans separated by `<br>` share one block layout per style
    // group while starting every token at x=0 in `white-space: pre`.
    frags[styleIndices[i]].append(span, document.createElement("br"));
  }
  const rootFrag = document.createDocumentFragment();
  for (let s = 0; s < styleCount; s++) {
    groups[s].append(frags[s]);
    rootFrag.append(groups[s]);
  }
  measureBatchGroup.append(rootFrag);
  // Every DOM write is complete: the first read lays out `measureBox` once
  // (`contain: strict` isolates it from the page), and all later reads reuse it.
  for (let i = 0; i < count; i++) {
    out[i] = spans[i].getBoundingClientRect().width;
  }
  measureBatchGroup.textContent = "";
  return true;
}

/**
 * Measures `texts` across `styles` in one DOM layout pass where there is a
 * document, or on `cx` otherwise. Returns true when `cx` was used.
 */
function measureBatch(cx, styles, texts, styleIndices, out) {
  if (measureDrawnBatch(styles, texts, styleIndices, out)) return false;
  let lastStyle = -1;
  for (let i = 0; i < texts.length; i++) {
    const s = styleIndices[i];
    if (s !== lastStyle) {
      cx.font = styles[s][0];
      lastStyle = s;
    }
    out[i] = cx.measureText(texts[i]).width;
  }
  return true;
}

/** Cluster rectangles in a complete drawn run. Reuse the measuring span;
 * range queries keep shaping and bidi ordering exactly as the DOM draws them.
 * Only the first hit test of a layout pays for these measurements. */
function textClusterBoxes(font, numeric, spacing, text, ranges, features = "normal", rtl = false, wordSpacing = 0) {
  measureDrawnText(font, numeric || "normal", text, features);
  measureSpan.style.direction = rtl ? "rtl" : "ltr";
  measureSpan.style.unicodeBidi = rtl ? "bidi-override" : "normal";
  measureSpan.style.letterSpacing = `${spacing}px`;
  measureSpan.style.wordSpacing = `${wordSpacing}px`;
  const origin = measureSpan.getBoundingClientRect().left;
  const node = measureSpan.firstChild;
  const range = document.createRange();
  const boxes = ranges.map(([start, end]) => {
    range.setStart(node, start);
    range.setEnd(node, end);
    const box = range.getBoundingClientRect();
    return [box.left - origin, box.right - origin];
  });
  measureSpan.style.direction = "ltr";
  measureSpan.style.unicodeBidi = "normal";
  measureSpan.style.wordSpacing = "normal";
  measureSpanFont = "";
  return boxes;
}

/** Whether `locale`'s script is written right to left. */
function rightToLeft(locale) {
  try {
    const l = new Intl.Locale(locale);
    const info = l.getTextInfo?.() ?? l.textInfo;
    if (info?.direction) return info.direction === "rtl";
    const script = l.maximize().script;
    if (script) return ["Arab", "Hebr", "Thaa", "Syrc", "Nkoo", "Adlm", "Rohg"].includes(script);
  } catch {
    // Not a valid tag.
  }
  return /^(ar|he|iw|fa|ur|ps|sd|ug|yi|dv|ckb|syr)(-|$)/i.test(locale);
}

/** Hosts viewport dialogs from a cross-origin player iframe. Call once on
 * the embedding page; the returned function disconnects the host. Same-origin
 * players arrange this directly. Only this iframe's window may request it. */
export function hostPlayerFrame(frame) {
  const win = frame.ownerDocument.defaultView, leases = new Set();
  const closeAll = () => { for (const close of [...leases]) close(); };
  const message = (event) => {
    if (event.source !== frame.contentWindow || event.data?.type !== "nsh:viewport" || !event.ports[0]) return;
    const port = event.ports[0];
    let release;
    const close = () => { release?.(); release = null; port.close(); leases.delete(close); };
    try {
      const lease = frameViewport(frame, event.data.colorScheme === "dark" ? "dark" : "light");
      release = lease.release;
      leases.add(close);
      port.onmessage = (e) => { if (e.data === "release") close(); };
      port.postMessage(lease.rect);
    } catch (error) {
      port.postMessage({ error: String(error) });
      close();
    }
  };
  win.addEventListener("message", message);
  frame.addEventListener("load", closeAll);
  const observer = new win.MutationObserver(() => { if (!frame.isConnected) closeAll(); });
  observer.observe(frame.ownerDocument, { childList: true, subtree: true });
  return () => {
    closeAll(); observer.disconnect();
    win.removeEventListener("message", message);
    frame.removeEventListener("load", closeAll);
  };
}

/** The color scheme `doc` is drawn with: `"dark"` or `"light"`. An iframe
 * whose scheme differs from its document's is painted opaque, so a frame
 * lifted over its page takes its document's. */
function usedColorScheme(doc) {
  const win = doc.defaultView;
  let value = win.getComputedStyle(doc.documentElement).colorScheme;
  if (!value || value === "normal") value = doc.querySelector('meta[name="color-scheme"]')?.content ?? "";
  const words = value.split(/\s+/);
  if (words.includes("dark") && words.includes("light")) return win.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  return words.includes("dark") ? "dark" : "light";
}

/** A modal owns the page around its branch until the last lease ends. */
function lockViewportPage(branch) {
  const doc = branch.ownerDocument, html = doc.documentElement;
  const state = doc._nshViewportPage ??= {
    leases: [], inert: new Map(), overflow: html.style.getPropertyValue("overflow"),
    priority: html.style.getPropertyPriority("overflow"),
  };
  const lease = { branch };
  const sync = () => {
    for (const [node, inert] of state.inert) node.inert = inert;
    state.inert.clear();
    const top = state.leases.at(-1)?.branch;
    if (!top) {
      html.style.setProperty("overflow", state.overflow, state.priority);
      delete doc._nshViewportPage;
      return;
    }
    html.style.setProperty("overflow", "hidden", "important");
    for (let node = top; node?.parentElement; node = node.parentElement) {
      for (const sibling of node.parentElement.children) {
        if (sibling === node || ["HEAD", "SCRIPT", "STYLE"].includes(sibling.tagName)) continue;
        state.inert.set(sibling, sibling.inert); sibling.inert = true;
      }
    }
  };
  state.leases.push(lease); sync();
  return () => { state.leases = state.leases.filter(l => l !== lease); sync(); };
}

/** Elevate the iframe itself without moving/reloading its document. Its
 * popovers can then cover the host viewport while the app keeps its size. */
function frameViewport(frame, colorScheme) {
  if (frame._nshViewport) {
    const state = frame._nshViewport;
    state.users++;
    return { rect: state.rect, release: () => state.release() };
  }
  const doc = frame.ownerDocument, win = doc.defaultView;
  const bounds = frame.getBoundingClientRect();
  const sx = bounds.width / (frame.offsetWidth || bounds.width);
  const sy = bounds.height / (frame.offsetHeight || bounds.height);
  let rect = { left: bounds.left + frame.clientLeft * sx, top: bounds.top + frame.clientTop * sy, sx, sy };
  let outer;
  if (win.parent !== win) {
    // A same-origin ancestor chain is lifted all the way to its outer page.
    const parentFrame = win.frameElement;
    if (!parentFrame) throw new Error("install hostPlayerFrame in the outer embedding page");
    outer = frameViewport(parentFrame, usedColorScheme(doc));
    rect = { left: outer.rect.left + rect.left * outer.rect.sx, top: outer.rect.top + rect.top * outer.rect.sy,
      sx: sx * outer.rect.sx, sy: sy * outer.rect.sy };
  }
  const saved = frame.getAttribute("style"), popover = frame.getAttribute("popover");
  const focused = doc.activeElement;
  const css = win.getComputedStyle(frame);
  let placeholder;
  if (css.position !== "absolute" && css.position !== "fixed") {
    placeholder = doc.createElement("span");
    placeholder.style.cssText = `display:inline-block;width:${frame.offsetWidth}px;height:${frame.offsetHeight}px;vertical-align:${css.verticalAlign};margin:${css.margin}`;
    frame.before(placeholder);
  }
  frame.setAttribute("popover", "manual");
  for (const [name, value] of Object.entries({ position: "fixed", inset: "0", width: "100%", height: "100%",
    "min-width": "0", "min-height": "0", "max-width": "none", "max-height": "none",
    "border-radius": "0", "clip-path": "none", background: "transparent", margin: "0", border: "0", padding: "0", transform: "none", "box-sizing": "border-box",
    "color-scheme": colorScheme })) {
    frame.style.setProperty(name, value, "important");
  }
  try { frame.showPopover(); } catch (error) {
    if (saved === null) frame.removeAttribute("style"); else frame.style.cssText = saved;
    if (popover === null) frame.removeAttribute("popover"); else frame.setAttribute("popover", popover);
    placeholder?.remove(); outer?.release(); throw error;
  }
  const unlock = lockViewportPage(frame);
  frame.focus({ preventScroll: true });
  const state = frame._nshViewport = { users: 1, rect, release() {
    if (frame._nshViewport !== state || --state.users) return;
    observer.disconnect();
    frame.hidePopover();
    if (saved === null) frame.removeAttribute("style"); else frame.style.cssText = saved;
    if (popover === null) frame.removeAttribute("popover"); else frame.setAttribute("popover", popover);
    unlock();
    placeholder?.remove(); outer?.release(); delete frame._nshViewport;
    if (focused?.isConnected) focused.focus({ preventScroll: true });
  } };
  const observer = new win.MutationObserver(() => {
    if (!frame.isConnected) { state.users = 1; state.release(); }
  });
  observer.observe(doc, { childList: true, subtree: true });
  return { rect, release: () => state.release() };
}

const PLUGIN_SANDBOX_CSP =
  "default-src 'none'; script-src 'unsafe-inline' 'wasm-unsafe-eval' blob:; style-src 'unsafe-inline'; img-src data: blob:; font-src data: blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none';";

let pluginRuntimeSourcesPromise = null;

function loadPluginRuntimeSources() {
  if (!pluginRuntimeSourcesPromise) {
    const fetchText = async (rel) => {
      const res = await fetch(new URL(rel, import.meta.url));
      if (!res.ok) throw new Error(`failed to load ${rel}: HTTP ${res.status}`);
      return res.text();
    };
    pluginRuntimeSourcesPromise = Promise.all([
      fetchText("./nsh.js"),
      fetchText("./browser/runtime.js"),
      fetchText("./browser/page.js"),
      fetchText("./browser/bootstrap.js"),
      fetchText("./browser/realm.js"),
      fetchText("./browser/loader.js"),
    ]).then(([nsh, runtime, page, bootstrap, realm, loader]) => ({
      nsh, runtime, page, bootstrap, realm, loader,
    }));
    pluginRuntimeSourcesPromise.catch(() => { pluginRuntimeSourcesPromise = null; });
  }
  return pluginRuntimeSourcesPromise;
}

function buildPluginSandboxSrcdoc(bootToken) {
  const tokenJson = JSON.stringify(bootToken);
  const script = `(function () {
  const TOKEN = ${tokenJson};
  const MAX_MESSAGE_BYTES = 1024 * 1024;
  const MAX_BINARY_BYTES = 16 * 1024 * 1024;
  const MAX_INBOX = 256;
  const blobUrls = [];
  let port = null;
  let child = null;
  let disposed = false;

  const makeBlobUrl = (code) => {
    const url = URL.createObjectURL(new Blob([code], { type: "text/javascript" }));
    blobUrls.push(url);
    return url;
  };

  const cleanupAll = () => {
    if (disposed) return;
    disposed = true;
    try { child?.stop(); } catch {}
    child = null;
    try { port?.close(); } catch {}
    port = null;
    for (const url of blobUrls.splice(0)) {
      try { URL.revokeObjectURL(url); } catch {}
    }
  };

  const createIframeBridge = (messagePort) => {
    const encoder = new TextEncoder();
    const msgListeners = new Set();
    const binListeners = new Set();
    const msgInbox = [];
    const binInbox = [];
    let drainingMsg = false;
    let drainingBin = false;

    const drainMessages = () => {
      if (drainingMsg || !msgListeners.size) return;
      drainingMsg = true;
      try {
        while (msgInbox.length && !disposed && msgListeners.size) {
          const item = msgInbox.shift();
          for (const fn of [...msgListeners]) {
            if (!msgListeners.has(fn) || disposed) continue;
            try { fn(item); } catch (err) { console.error("[nsh:plugin]", err); }
          }
        }
      } finally {
        drainingMsg = false;
      }
    };

    const drainBinaries = () => {
      if (drainingBin || !binListeners.size) return;
      drainingBin = true;
      try {
        while (binInbox.length && !disposed && binListeners.size) {
          const item = binInbox.shift();
          for (const fn of [...binListeners]) {
            if (!binListeners.has(fn) || disposed) continue;
            try { fn(new Uint8Array(item)); } catch (err) { console.error("[nsh:plugin]", err); }
          }
        }
      } finally {
        drainingBin = false;
      }
    };

    const deliverMessage = (data) => {
      if (disposed) return;
      if (!msgListeners.size || msgInbox.length || drainingMsg) {
        if (msgInbox.length >= MAX_INBOX) msgInbox.shift();
        msgInbox.push(data);
        if (msgListeners.size && !drainingMsg) drainMessages();
        return;
      }
      for (const fn of [...msgListeners]) {
        if (!msgListeners.has(fn) || disposed) continue;
        try { fn(data); } catch (err) { console.error("[nsh:plugin]", err); }
      }
    };

    const deliverBinary = (bytes) => {
      if (disposed) return;
      const copy = new Uint8Array(bytes);
      if (!binListeners.size || binInbox.length || drainingBin) {
        if (binInbox.length >= MAX_INBOX) binInbox.shift();
        binInbox.push(copy);
        if (binListeners.size && !drainingBin) drainBinaries();
        return;
      }
      for (const fn of [...binListeners]) {
        if (!binListeners.has(fn) || disposed) continue;
        try { fn(new Uint8Array(copy)); } catch (err) { console.error("[nsh:plugin]", err); }
      }
    };

    const api = Object.freeze({
      postMessage: (data) => {
        if (disposed) return;
        const json = JSON.stringify(data === undefined ? null : data);
        if (json === undefined) throw new TypeError("SpaceBridge.postMessage: value is not JSON-serializable");
        const bytes = encoder.encode(json);
        if (bytes.byteLength > MAX_MESSAGE_BYTES) {
          throw new RangeError("SpaceBridge.postMessage: payload exceeds limit");
        }
        messagePort.postMessage({ type: "message", json });
      },
      postBinary: (input) => {
        if (disposed) return;
        let view;
        if (ArrayBuffer.isView(input)) {
          view = new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
        } else if (input instanceof ArrayBuffer || Object.prototype.toString.call(input) === "[object ArrayBuffer]") {
          view = new Uint8Array(input);
        } else {
          throw new TypeError("SpaceBridge.postBinary: expected a Uint8Array, ArrayBufferView, or ArrayBuffer");
        }
        if (view.byteLength > MAX_BINARY_BYTES) {
          throw new RangeError("SpaceBridge.postBinary: frame exceeds limit");
        }
        const copy = new Uint8Array(view);
        messagePort.postMessage({ type: "binary", buffer: copy.buffer }, [copy.buffer]);
      },
      onMessage: (cb) => {
        if (typeof cb !== "function") throw new TypeError("SpaceBridge.onMessage: expected a function");
        msgListeners.add(cb);
        if (msgInbox.length) drainMessages();
        return () => { msgListeners.delete(cb); };
      },
      onBinary: (cb) => {
        if (typeof cb !== "function") throw new TypeError("SpaceBridge.onBinary: expected a function");
        binListeners.add(cb);
        if (binInbox.length) drainBinaries();
        return () => { binListeners.delete(cb); };
      },
    });

    return { api, deliverMessage, deliverBinary };
  };

  const onInitError = () => {
    window.removeEventListener("message", onInit);
    window.removeEventListener("messageerror", onInitError);
    window.parent.postMessage({ __nshPluginBootError: TOKEN, message: "failed to deserialize plugin init payload" }, "*");
    cleanupAll();
  };

  const onInit = async (event) => {
    if (event.source !== window.parent || !event.data || event.data.__nshPluginInit !== TOKEN) return;
    const messagePort = event.ports && event.ports[0];
    if (!messagePort) return;
    window.removeEventListener("message", onInit);
    window.removeEventListener("messageerror", onInitError);
    port = messagePort;
    const bridge = createIframeBridge(port);
    const pendingControl = [];
    port.onmessageerror = () => {
      if (!disposed) port?.postMessage({ type: "error", message: "plugin bridge messageerror" });
    };
    port.onmessage = (e) => {
      if (disposed) return;
      const msg = e.data;
      if (!msg || typeof msg !== "object") return;
      if (msg.type === "dispose") {
        cleanupAll();
        return;
      }
      if (msg.type === "message") {
        bridge.deliverMessage(msg.data);
        return;
      }
      if (msg.type === "binary") {
        bridge.deliverBinary(new Uint8Array(msg.buffer));
        return;
      }
      if (!child) {
        pendingControl.push(msg);
        return;
      }
      if (msg.type === "resize") child.resized(msg.width, msg.height);
      else if (msg.type === "dark") child.setDark(Boolean(msg.dark));
      else if (msg.type === "uiScale") child.setUiScale(msg.scale);
      else if (msg.type === "environment") child.environmentChanged();
    };
    try {
      const { wasmBytes, sources, source, dark, uiScale } = event.data;
      const wasmModule = await WebAssembly.compile(wasmBytes);
      if (disposed) return;
      const loaderUrl = makeBlobUrl(sources.loader);
      const pageUrl = makeBlobUrl(sources.page);
      const bootstrapUrl = makeBlobUrl(sources.bootstrap);
      const realmUrl = makeBlobUrl(sources.realm.replace("./loader.js", loaderUrl));
      const runtimeUrl = makeBlobUrl(sources.runtime.replace("./page.js", pageUrl));
      const nshUrl = makeBlobUrl(sources.nsh);
      const { createPlayer: createSandboxPlayer } = await import(nshUrl);
      if (disposed) return;
      child = await createSandboxPlayer(document.getElementById("root"), {
        wasmModule,
        baseURL: "https://plugin.invalid/",
        embedded: true,
        overlay: false,
        history: false,
        dark,
        uiScale,
        pluginSandbox: true,
        pluginUrls: { runtimeUrl, bootstrapUrl, realmUrl },
        onError: (msg) => {
          if (!disposed) port?.postMessage({ type: "error", message: String(msg) });
        },
      });
      if (disposed) {
        cleanupAll();
        return;
      }
      for (const msg of pendingControl.splice(0)) {
        if (msg.type === "resize") child.resized(msg.width, msg.height);
        else if (msg.type === "dark") child.setDark(Boolean(msg.dark));
        else if (msg.type === "uiScale") child.setUiScale(msg.scale);
        else if (msg.type === "environment") child.environmentChanged();
      }
      if (!child.browserHost) {
        throw new Error("browser runtime does not support isolated <PluginSurface> execution");
      }
      await child.browserHost.runSource(source, {
        name: "plugin-surface.js",
        sandbox: true,
        spaceBridge: bridge.api,
      });
      if (disposed) return;
      port.postMessage({ type: "ready" });
    } catch (err) {
      if (!disposed) {
        port?.postMessage({ type: "error", message: String(err?.message ?? err) });
      }
      cleanupAll();
    }
  };

  window.addEventListener("message", onInit);
  window.addEventListener("messageerror", onInitError);
  window.parent.postMessage({ __nshPluginBoot: TOKEN }, "*");
})();`.replaceAll("</script", "<\\/script");

  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${PLUGIN_SANDBOX_CSP}"><style>html,body,#root{margin:0;padding:0;width:100%;height:100%;overflow:hidden;background:transparent;}</style></head><body><div id="root"></div><script>${script}</script></body></html>`;
}

/** Loads the runtime and makes a player in `container`. */
export async function createPlayer(container, options = {}) {
  const player = new Player(container, options);
  await player.load(options.wasm ?? (options.wasmModule ? null : new URL("nsh.wasm", import.meta.url)));
  return player;
}

/** A CSS color as `#rrggbb`, `#rrggbbaa` or `rgba(r,g,b,a)` (what the
 * animator writes) in 0..1 components. */
function parseCssColor(value) {
  const v = String(value).trim();
  if (v.startsWith("#")) {
    const n = (i) => parseInt(v.slice(i, i + 2), 16) / 255;
    return [n(1), n(3), n(5), v.length >= 9 ? n(7) : 1];
  }
  const m = v.match(/\(([^)]*)\)/);
  if (!m) return [0, 0, 0, 0];
  const p = m[1].split(",").map(Number);
  return [p[0] / 255, p[1] / 255, p[2] / 255, p.length > 3 ? p[3] : 1];
}

class Player {
  /** The player that last took input (keys go to it while nothing has the focus). */
  static active = null;

  constructor(container, options) {
    this.options = options;
    this.uiScale = options.uiScale ?? 1;
    // The page's URL as the player starts: the runtime's files and the
    // app's relative URLs resolve against it once, so they still load
    // after the address moves to another directory (`history.pushState`
    // to `/sports/football`).
    // The site's base when the page names it (`baseURL`): the page's
    // address is one of the app's routes, below it.
    this.siteBase = options.baseURL == null ? null : new URL(String(options.baseURL), document.baseURI).href;
    this.baseURL = this.siteBase ?? document.baseURI;
    this.assetBase = new URL(options.assetBase || "./", this.baseURL).href;
    const resolve = (urls) => urls && Object.fromEntries(Object.entries(urls).map(([key, url]) => [key, new URL(url, this.baseURL).href]));
    this.assets = resolve(options.assets);
    this.data = resolve(options.data);
    this.container = container;
    if (!document[RUNTIME_SHEET]) {
      Object.defineProperty(document, RUNTIME_SHEET, { value: runtimeSheet("nsh-style", KEYFRAMES) });
    }
    // The page embeds the player in part of itself: swipes the app does not
    // take scroll the page (the root's `nsh-embedded`), and the page keeps
    // its own overscroll (no `nsh-page`). By default only in an iframe.
    const embedded = options.embedded ?? window.top !== window;
    this.root = document.createElement("div");
    this.root.className = embedded ? "nsh-root nsh-embedded" : "nsh-root";
    // Its size is in the class: the core styles the root too (a
    // right-to-left layout), which replaces its inline style.
    container.append(this.root);
    this.views = new Map();
    this.mouseTracked = new Set();
    /** Views listening to `onWheel`; wheels look for none without. */
    this.wheelTracked = new Set();
    /** Live scroll views, so nested bars update without querying the DOM. */
    this.scrolls = new Set();
    // Shader views (`op_sh`), drawn on one WebGL 2 context (`shaderGl`).
    this.shaderViews = new Set();
    // Of the views' own style rules (`op_css`).
    document[PLAYERS] = (document[PLAYERS] ?? 0) + 1;
    this.classPrefix = `nsh-p${document[PLAYERS]}-`;
    // The classes this player's engine has defined and not released
    // (`op_css` until `op_uncss`), with its prefix on its own rules: the
    // engine forgets them all when it stops (`releaseClasses`).
    this.heldClasses = new Set();
    this.timer = 0;
    // The engine trapped: it takes no more calls (`call`).
    this.trapped = false;
    // An `nsh_pump` is queued (`requestPump`).
    this.pumpRequested = false;
    // Whether the engine waits for the next animation frame
    // (`requestFrame`), and the one callback it shares with the player's
    // own steps (`askStep`) and the shaders (`askFrame`).
    this.frame = false;
    this.frameAsked = false;
    this.measure = measureContext();
    this.measureUses = 0;
    this.metricsCache = new Map();
    this.layoutAnimation = null;
    // The batches applied (`apply`): a view styled twice in one starts
    // its transition from the first style (`op_s`).
    this.batchCount = 0;
    // Views created and removed while a layout animation is configured.
    this.appearing = [];
    this.disappearing = [];
    this.changedStacks = new Set();
    // Scroll views (or their content layers) whose content the batch
    // placed or added to (`orderReading`).
    this.readingHosts = new Set();
    // Views removed by the batch being applied (`finishRemovals`).
    this.removals = [];
    this.images = new Map();
    // Browser URLs of the in-memory images (`data:` URIs, blobs) the views
    // show, by the source's URI (`image_bytes`): see `inlineUrl`.
    this.inlineImages = new Map();
    // `svg()`s drawn in their text color: the SVG's text by its address
    // (a promise while it loads), and its URL by address and color
    // (`svgInColor`).
    this.svgTexts = new Map();
    this.coloredSvgs = new Map();
    this.pointers = new Map();
    this.requests = new Map();
    this.websockets = new Map();
    this.fileOperations = new Map();
    this.dark = options.dark ?? matchMedia("(prefers-color-scheme: dark)").matches;
    // The navigation stacks and modals are the browser's history: by
    // default only when the app is the page (in an iframe each push would
    // be an entry of the embedding page's history too).
    this.history = options.history ?? window.top === window;
    // `navigator.mediaSession`: off when embedded so an embedded player never
    // claims its host page's media controls.
    this.mediaSession = !embedded
      && typeof navigator !== "undefined"
      && navigator.mediaSession != null;
    // `Dialog` and `AlertDialog` over the whole window rather than over the
    // container: popovers in the top layer, which every browser engine has
    // had since 2024 (Firefox 125).
    this.viewportDialogs = options.dialogs === "viewport" && typeof HTMLElement.prototype.showPopover === "function";
    if (options.dialogs === "viewport" && !this.viewportDialogs) {
      console.warn("[nsh] this browser has no popovers: dialogs cover the player, not the window");
    }
    // Anchored overlays (popovers, menus, tooltips, a select's list) over
    // the whole window rather than inside the container (`syncFloats`).
    this.viewportOverlays = options.overlays === "viewport" && typeof HTMLElement.prototype.showPopover === "function";
    if (options.overlays === "viewport" && !this.viewportOverlays) {
      console.warn("[nsh] this browser has no popovers: overlays stay inside the player, not over the window");
    }
    // Host events sent before the app runs (`begin`).
    this.hostEvents = [];
    if (!embedded) document.documentElement.classList.add("nsh-page");
  }

  async load(url) {
    // An app's crates that call JS through wasm-bindgen (web-sys, js-sys):
    // the CLI ran `wasm-bindgen --target web` on the runtime, and its glue
    // provides the module's other imports. It loads while the module
    // compiles; a failed compile does not leave its rejection unhandled.
    const glueLoad = this.options.glue ? importGlue(this.options.glue, this.baseURL) : null;
    glueLoad?.catch(() => {});
    const imports = {
      env: {
        __nsh_random_fill: (ptr, len) => {
          try {
            const bytes = this.bytes(ptr, len);
            for (let offset = 0; offset < len; offset += 65536) {
              globalThis.crypto.getRandomValues(bytes.subarray(offset, Math.min(offset + 65536, len)));
            }
            return 0;
          } catch { return -1; }
        },
      },
      nsh: {
        now_ms: () => performance.now(),
        date_now_ms: () => Date.now(),
        // Today where the app runs (`nsh-base`'s calendars).
        local_offset: (ms) => localOffset(ms),
        // Intl's default zone.
        time_zone: (p, cap) => {
          const zone = encoder.encode(timeZoneName());
          if (zone.length <= cap) this.bytes(p, cap).set(zone);
          return zone.length;
        },
        measure_text: (fp, fl, tp, tl) => {
          // Without a document, text is measured on canvas (`measureWidth`):
          // Blink keeps every shaped string in the measuring context's
          // PlainTextPainter (a FrameShapeCache keyed by font), and drops it
          // only under critical memory pressure: an app that measures strings
          // it has not measured before — a price table measuring the numbers
          // that changed, every frame — piles up `blink::PlainTextNode`s
          // without bound (25 MB in 20s, 52 MB in 6 minutes for a 40-row
          // table). A context is cheap, and a fresh one starts empty; the old
          // one, its painter and its cache become unreachable and go.
          if (++this.measureUses >= MEASURE_ROUNDS) {
            this.measureUses = 0;
            this.measure = measureContext();
          }
          return measureWidth(this.measure, this.str(fp, fl), this.str(tp, tl));
        },
        measure_numeric_text: (fp, fl, np, nl, ep, el, tp, tl) =>
          measureWidth(this.measure, this.str(fp, fl), this.str(tp, tl), this.str(np, nl), this.str(ep, el)),
        measure_text_batch: (sbp, sbl, smp, sc, tbp, tbl, imp, ic, op) => {
          const buf = this.wasm.memory.buffer;
          const sBytes = new Uint8Array(buf, sbp >>> 0, sbl >>> 0);
          const sMeta = new Uint32Array(buf, smp >>> 0, sc * 6);
          const styles = new Array(sc);
          for (let s = 0; s < sc; s++) {
            const b = s * 6;
            styles[s] = [
              decoder.decode(sBytes.subarray(sMeta[b], sMeta[b] + sMeta[b + 1])),
              decoder.decode(sBytes.subarray(sMeta[b + 2], sMeta[b + 2] + sMeta[b + 3])),
              decoder.decode(sBytes.subarray(sMeta[b + 4], sMeta[b + 4] + sMeta[b + 5])),
            ];
          }
          const tBytes = new Uint8Array(buf, tbp >>> 0, tbl >>> 0);
          const iMeta = new Uint32Array(buf, imp >>> 0, ic * 3);
          const texts = new Array(ic);
          const styleIndices = new Uint32Array(ic);
          for (let i = 0; i < ic; i++) {
            const b = i * 3;
            styleIndices[i] = iMeta[b];
            texts[i] = decoder.decode(tBytes.subarray(iMeta[b + 1], iMeta[b + 1] + iMeta[b + 2]));
          }
          const out = new Float32Array(buf, op >>> 0, ic);
          if (measureBatch(this.measure, styles, texts, styleIndices, out)) {
            this.measureUses += ic;
            if (this.measureUses >= MEASURE_ROUNDS) {
              this.measureUses = 0;
              this.measure = measureContext();
            }
          }
        },
        text_cluster_boxes: (fp, fl, np, nl, ep, el, spacing, wordSpacing, tp, tl, rp, op, count, rtl) => {
          const input = new Uint32Array(this.wasm.memory.buffer, rp >>> 0, count * 2);
          const ranges = Array.from({ length: count }, (_, i) => [input[2*i], input[2*i+1]]);
          const boxes = textClusterBoxes(this.str(fp, fl), this.str(np, nl), spacing, this.str(tp, tl), ranges, this.str(ep, el), rtl, wordSpacing);
          // DOM layout cannot grow wasm memory, so this view stays valid.
          const output = new Float32Array(this.wasm.memory.buffer, op >>> 0, count * 2);
          boxes.forEach(([left, right], i) => { output[2*i] = left; output[2*i+1] = right; });
        },
        font_ascent: (fp, fl) => this.metrics(this.str(fp, fl))[0],
        font_descent: (fp, fl) => this.metrics(this.str(fp, fl))[1],
        font_x_height: (fp, fl) => this.metrics(this.str(fp, fl))[2],
        register_font: (fp, fl, dp, dl, weight, maxWeight, italic) => {
          const family = this.str(fp, fl);
          const data = this.bytes(dp, dl).slice();
          // A variable font gets its `wght` range: one value would pin the axis.
          const range = maxWeight > weight ? `${weight} ${maxWeight}` : String(weight);
          const face = new FontFace(family, data, { weight: range, style: italic ? "italic" : "normal" });
          document.fonts.add(face);
          this.fontLoading(face.load());
        },
        image_bytes: (up, ul, dp, dl) => {
          const uri = this.str(up, ul);
          const old = this.inlineImages.get(uri);
          // The key names the media type (`data:<type>;nsh-key=…`): browsers
          // draw an SVG blob only with its type.
          const type = uri.startsWith("data:") ? uri.slice(5, uri.indexOf(";")) : "";
          const bytes = this.bytes(dp, dl);
          const text = type === "image/svg+xml" ? new TextDecoder().decode(bytes) : null;
          const url = inlineUrl(text ?? bytes.slice(), type);
          this.inlineImages.set(uri, url);
          if (old && old !== url) this.forgetInlineUrl(old);
          if (text !== null) this.svgTexts.set(url, text);
        },
        release_image: (p, l) => {
          const uri = this.str(p, l);
          const url = this.inlineImages.get(uri);
          this.inlineImages.delete(uri);
          if (url) this.forgetInlineUrl(url);
        },
        submit: (p, l) => {
          const batch = JSON.parse(this.str(p, l));
          this.apply(batch);
        },
        request_frame: () => this.requestFrame(),
        request_pump: () => this.requestPump(),
        report_error: (p, l) => this.showError(this.str(p, l)),
        report_panic: (p, l) => this.reportPanic(this.str(p, l)),
        test_send: (p, l) => this.onTestSend?.(JSON.parse(this.str(p, l))),
        log: (level, p, l) => {
          const message = this.str(p, l);
          (level <= 1 ? console.error : level === 2 ? console.warn : console.log)("[nsh]", message);
          this.options.onLog?.(level <= 1 ? "error" : level === 2 ? "warn" : "log", message);
        },
        read_asset: (p, l) => {
          const data = this.options.readAsset?.(this.str(p, l));
          if (!data) return 0;
          this.withStrings([data], (dp, dl) => this.wasm.nsh_asset_bytes(dp, dl));
          return 1;
        },
        // Where `asset:/…` is served, for the engine to download a file the
        // page did not preload (Rust's `read_asset`).
        asset_url: (up, ul, p, cap) => {
          const url = encoder.encode(this.asset(this.str(up, ul)));
          if (url.length <= cap) this.bytes(p, cap).set(url);
          return url.length;
        },
        // WHATWG URL parsing for `nsh-core` (`url-host`), using the browser's
        // `URL` so a blank app leaves `url`, `idna` and ICU's tables out.
        // Writes a status byte (`0` = serialized `href`, `1` = error message)
        // followed by UTF-8 bytes; returns total bytes needed without writing
        // when it exceeds `cap`.
        parse_url: (ip, il, bp, bl, p, cap) => {
          let tag = 0;
          let text;
          try {
            text = (bl ? new URL(this.str(ip, il), this.str(bp, bl)) : new URL(this.str(ip, il))).href;
          } catch (error) {
            tag = 1;
            text = (error && typeof error.message === "string" && error.message) || "invalid URL";
          }
          const bytes = encoder.encode(text);
          const total = bytes.length + 1;
          if (total <= cap) {
            const out = this.bytes(p, cap);
            out[0] = tag;
            out.set(bytes, 1);
          }
          return total;
        },
        fetch_start: (id, mp, ml, up, ul, hp, hl, bp, bl, kind, follow, cp, cl) =>
          this.fetchStart(id, this.str(mp, ml), this.str(up, ul), JSON.parse(this.str(hp, hl)),
            kind === 1 ? this.bytes(bp, bl).slice() : null, kind === 2, follow !== 0, this.str(cp, cl)),
        fetch_send: (id, p, l) => this.fetchSend(id, this.bytes(p, l).slice()),
        fetch_finish: (id) => this.requests.get(id)?.finish?.(),
        fetch_pause: (id, paused) => this.fetchPause(id, paused !== 0),
        fetch_cancel: (id) => this.fetchCancel(id),
        filesystem_start: (id, p, l, bp, bl) => this.filesystemStart(id, JSON.parse(this.str(p, l)), this.bytes(bp, bl).slice()),
        filesystem_cancel: (id) => this.fileOperations.delete(id),
        websocket_start: (id, p, l) => this.websocketOperation(() => this.websocketStart(id, JSON.parse(this.str(p, l)))),
        websocket_send: (id, p, l, binary) => this.websocketOperation(() => {
          const socket = this.websockets.get(id);
          if (!socket) throw new Error("WebSocket is closed");
          socket.send(binary ? this.bytes(p, l).slice() : this.str(p, l));
        }),
        websocket_close: (id, code, p, l) => this.websocketOperation(() => {
          const socket = this.websockets.get(id);
          if (socket) socket.close(code, this.str(p, l));
        }),
        websocket_buffered: (id) => this.websockets.get(id)?.bufferedAmount ?? 0,
        websocket_pause: (id, paused) => this.websocketPause(id, paused !== 0),
        websocket_cancel: (id) => this.websocketCancel(id),
        load_data: (p, l) => this.loadData(this.str(p, l)),
        // The app's storage (`nsh/storage`): the entries of `localStorage`
        // under the app's prefix. 1 when done, 0 when the browser refused
        // (the error handed over with `nsh_storage_reply`).
        storage_load: (pp, pl) => this.storage(() => {
          const prefix = this.str(pp, pl);
          this.followStorage(prefix);
          const entries = Object.create(null);
          for (let i = 0; i < localStorage.length; i++) {
            const key = localStorage.key(i);
            if (key?.startsWith(prefix)) entries[key.slice(prefix.length)] = localStorage.getItem(key);
          }
          return JSON.stringify(entries);
        }),
        storage_set: (pp, pl, kp, kl, vp, vl) =>
          this.storage(() => localStorage.setItem(this.str(pp, pl) + this.str(kp, kl), this.str(vp, vl))),
        storage_remove: (pp, pl, kp, kl) =>
          this.storage(() => localStorage.removeItem(this.str(pp, pl) + this.str(kp, kl))),
        storage_clear: (pp, pl) => this.storage(() => {
          const prefix = this.str(pp, pl);
          const keys = [];
          for (let i = 0; i < localStorage.length; i++) {
            const key = localStorage.key(i);
            if (key?.startsWith(prefix)) keys.push(key);
          }
          for (const key of keys) localStorage.removeItem(key);
        }),
      },
    };
    // One request either way: a host that does not serve exactly
    // `application/wasm` (streaming compilation rejects any other type,
    // parameters such as `; charset=utf-8` included) gets the body compiled
    // whole instead of streamed.
    this.wasmBytes = this.options.wasmBytes ?? null;
    this.wasmUrl = typeof url === "string" || url instanceof URL ? String(url) : null;
    let module = this.options.wasmModule ?? null;
    if (!module) {
      const response = await (typeof url === "string" || url instanceof URL ? fetch(url) : url);
      if (!this.wasmUrl && response.url) this.wasmUrl = response.url;
      const type = response.headers.get("Content-Type")?.trim().toLowerCase();
      if (type === "application/wasm" && WebAssembly.compileStreaming) {
        if (!this.wasmUrl && !this.wasmBytes && typeof response.clone === "function") {
          this.wasmBytes = await response.clone().arrayBuffer();
        }
        module = await WebAssembly.compileStreaming(response);
      } else {
        const buf = await response.arrayBuffer();
        this.wasmBytes ??= buf;
        module = await WebAssembly.compile(buf);
      }
    }
    this.wasmModule = module;
    const glue = glueLoad && (await glueLoad);
    if (glue) {
      if (typeof glue.__nsh_imports !== "function" || typeof glue.__nsh_finalize !== "function") {
        throw new Error(`the glue ${this.options.glue} exports no __nsh_imports / __nsh_finalize: it must be the glue the nsh CLI adapts (nsh-bindgen.js), not wasm-bindgen's own output`);
      }
      // NSH's own imports (`nsh`, `env`) stay these.
      for (const [name, fields] of Object.entries(glue.__nsh_imports())) {
        imports[name] = name in imports ? { ...fields, ...imports[name] } : fields;
      }
    }
    // A module that links wasm-bindgen without calling JS through it (the
    // compiler's dependencies, oxc-browserslist's dates; a crate's default
    // features) imports intrinsics it never calls here: stubs that say so
    // if they are.
    for (const { module: name, name: field, kind } of WebAssembly.Module.imports(module)) {
      if (kind !== "function" || imports[name]?.[field]) continue;
      imports[name] ??= {};
      imports[name][field] = () => {
        throw new Error(`nsh.wasm called ${name}.${field}, which the web runtime does not provide`);
      };
    }
    if (WebAssembly.Module.imports(module).some(entry => entry.module === "nsh_browser")) {
      const runtimeUrl = this.options.pluginUrls?.runtimeUrl;
      const { createBrowserHost } = await (runtimeUrl == null ? import("./browser/runtime.js") : import(runtimeUrl));
      this.browserHost = createBrowserHost(this);
      imports.nsh_browser = this.browserHost.imports;
    }
    imports.__wbindgen_placeholder__ && (imports.__wbindgen_placeholder__.__wbindgen_describe = () => {});
    const instance = await WebAssembly.instantiate(module, imports);
    this.wasm = this.browserHost ? this.browserHost.bind(instance.exports) : instance.exports;
    // What side modules import (`main`): the instance's own exports.
    this.mainExports = instance.exports;
    this.sideLoads = new Map();
    // Side modules compiled ahead (`prefetchSides`) or kept by a load
    // whose needs failed (`instantiateSide`), by name.
    this.sideModules = new Map();
    this.trapped = false;
    // The glue's own setup (its view of the memory, wasm-bindgen's tables)
    // before any of the app's code runs.
    glue?.__nsh_finalize(instance, module);
    // The parts of `nsh/base`, the standard modules, the features
    // (shaders) and an app's own UI sets this runtime has:
    // one linked for an app (`nsh package`) exports only those it uses.
    if (this.options.pluginSandbox) {
      for (const name of Object.keys(instance.exports)) {
        if (/^nsh_part_/.test(name)) instance.exports[name]();
      }
    } else {
      for (const name of Object.keys(instance.exports)) {
        if (/^nsh_(part|std|feature|ui_set)_/.test(name)) instance.exports[name]();
      }
      // An app's own runtime (Rust components: nsh.json "rust") registers
      // its UI sets before anything starts.
      this.wasm.nsh_app_init?.();
    }
    // Relative request URLs (`fetch("/api")`) are the page's, as in the
    // browser, as it was when the player started.
    this.withStrings([this.baseURL], (p, l) => this.wasm.nsh_set_base_url(p, l));
    this.ac = new AbortController();
    this.disposables = [];
    const ro = new ResizeObserver(() => this.resized());
    ro.observe(this.root);
    this.disposables.push(() => ro.disconnect());
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", (e) => {
      if (this.options.dark === undefined) this.setDark(e.matches);
    }, { signal: this.ac.signal });
    this.installEnvironment();
    this.installInput();
  }

  // Side modules --------------------------------------------------------

  /**
   * Loads the side modules `names` (as `nsh package --target web` maps
   * them per chunk: the parts of `nsh/base`, standard modules and features
   * the main module was published without) in parallel: each downloads
   * and compiles right away, and is instantiated after the side modules it
   * imports from; each gate is called once. `table` is the page's `sides`:
   * by name, `{ url, gate?, needs, onDemand? }` (`onDemand`:
   * only a load that needs it, a chunk's or `loadData`'s, fetches it;
   * `nsh package` marks every side module it writes so). A page awaits it
   * before a chunk that needs them runs (its `prepareChunk`).
   */
  loadSides(names, table) {
    return Promise.all((names ?? []).map((name) => this.loadSide(name, table)));
  }

  /**
   * Downloads and compiles every side module of `table` in the background,
   * at a low priority, so the main module and the app's first screen come
   * first. Failures here are left to the load that needs the module,
   * which tries again. `preloadSides` then instantiates them.
   */
  prefetchSides(table) {
    const names = Object.keys(table ?? {}).filter((name) => !table[name].onDemand);
    for (const name of names) {
      if (this.sideModules.has(name) || this.sideLoads.has(name)) continue;
      const track = { watch: sideWatch() };
      const compiled = this.compileSide(table[name].url, { priority: "low" }, track.watch);
      compiled.track = track;
      compiled.catch(() => {
        if (this.sideModules.get(name) === compiled) this.sideModules.delete(name);
      });
      this.sideModules.set(name, compiled);
    }
  }

  /**
   * Instantiates every side module of `table` once the browser is idle
   * (call it after the app started), so a screen that needs one finds its
   * components registered.
   */
  preloadSides(table) {
    const names = Object.keys(table ?? {}).filter((name) => !table[name].onDemand);
    if (!names.length) return;
    const idle = globalThis.requestIdleCallback ?? ((f) => setTimeout(f, 200));
    idle(() => this.loadSides(names, table).catch((err) => console.warn(`[nsh] preloading side modules: ${err?.message ?? err}`)));
  }

  /**
   * Downloads and compiles the side module at `url` with one request. A
   * download that fails (the network, a server error) rejects as it is:
   * streaming compilation rejects it with the same `TypeError` as a module
   * served with another type, so the type is checked before, not guessed
   * from the error. `watch` (`sideWatch`), when given, follows the
   * download's progress, and aborting its controller gives the download up.
   */
  async compileSide(url, init, watch) {
    const signal = watch?.controller.signal;
    try {
      // A request the page made ahead (`prefetched`): an entry's side module.
      // Made before the app started, a failed one is made again once.
      const ahead = this.options.prefetched?.(url);
      const response = (await abortable(ahead?.catch(() => null), signal)) ?? await fetch(url, signal ? { ...init, signal } : init);
      if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
      if (watch) {
        watch.at = performance.now();
        if (response.body) watchBody(response.clone(), watch);
        else watch.waiting = false;
      }
      // Streaming compilation takes exactly `application/wasm`; a module
      // served with another type is compiled from its bytes.
      const type = response.headers.get("Content-Type")?.trim().toLowerCase();
      if (type !== "application/wasm" || !WebAssembly.compileStreaming) {
        return WebAssembly.compile(await abortable(response.arrayBuffer(), signal));
      }
      return await abortable(WebAssembly.compileStreaming(response), signal);
    } finally {
      if (watch) watch.waiting = false;
    }
  }

  /**
   * The exports of side module `name`, once it and what it needs loaded.
   * Callers share one load; a failed one (the network, a server error) is
   * forgotten, so the next load that needs the module tries again, while
   * the side modules it needs that did load stay loaded. A load asked for
   * again while its download, or that of a side module it needs, has made
   * no progress for `SIDE_STALL_MS` gives that download up and tries again
   * (`restartStalledSides`); its callers wait for the new try.
   */
  loadSide(name, table) {
    let load = this.sideLoads.get(name);
    if (load) {
      this.restartStalledSides(name, table);
      return load;
    }
    const side = table?.[name];
    if (!side) return Promise.reject(new Error(`no side module ${name}`));
    const tries = { attempt: this.trySide(name, side, table) };
    // A try given up for a new one rejects after `tries` moved on to the
    // new one: only the latest try settles the load.
    load = (async () => {
      for (;;) {
        const attempt = tries.attempt;
        try {
          return await attempt.done;
        } catch (err) {
          if (tries.attempt === attempt) throw err;
        }
      }
    })();
    load.tries = tries;
    this.sideLoads.set(name, load);
    load.catch(() => {
      if (this.sideLoads.get(name) === load) this.sideLoads.delete(name);
    });
    return load;
  }

  /** Starts a new try at loading side module `name` (`loadSide`). */
  trySide(name, side, table) {
    const attempt = {
      aborted: false,
      track: null,
      abort() {
        this.aborted = true;
        this.track?.watch?.controller.abort(new DOMException(`${side.url} made no progress`, "AbortError"));
      },
    };
    attempt.done = this.instantiateSide(name, side, table, attempt);
    // The load (`loadSide`) awaits it, unless a newer try replaced it.
    attempt.done.catch(() => {});
    return attempt;
  }

  /**
   * Gives up the pending try at loading side module `name`, and those of
   * the side modules it needs, whose download made no progress for
   * `SIDE_STALL_MS`, and starts each again.
   */
  restartStalledSides(name, table) {
    const tries = this.sideLoads.get(name)?.tries;
    if (!tries) return;
    const watch = tries.attempt.track?.watch;
    if (watch?.waiting && performance.now() - watch.at > SIDE_STALL_MS) {
      const stalled = tries.attempt;
      tries.attempt = this.trySide(name, table[name], table);
      stalled.abort();
    }
    for (const need of table?.[name]?.needs ?? []) this.restartStalledSides(need, table);
  }

  async instantiateSide(name, { url, gate, needs }, table, attempt) {
    const imports = { main: this.mainExports };
    // Compiled ahead when it was prefetched or kept by an earlier load;
    // else now, at full priority, while the side modules it needs load:
    // only its instance waits for theirs.
    const ahead = this.sideModules.get(name);
    this.sideModules.delete(name);
    const track = (attempt.track = ahead?.track ?? { watch: null });
    const compile = () => {
      // A try given up while it waited for the module compiled ahead.
      if (attempt.aborted) throw new DOMException(`${url} made no progress`, "AbortError");
      return this.compileSide(url, undefined, (track.watch = sideWatch()));
    };
    const compiled = ahead ? ahead.catch(() => null).then((module) => module ?? compile()) : compile();
    compiled.track = track;
    // A failure is the load's, once the side modules it needs are in; until
    // then it is not unhandled.
    compiled.catch(() => {});
    let from;
    try {
      from = await Promise.all((needs ?? []).map((need) => this.loadSide(need, table)));
    } catch (err) {
      // Kept for the load that tries again, as a prefetched one is.
      this.sideModules.set(name, compiled);
      compiled.catch(() => {
        if (this.sideModules.get(name) === compiled) this.sideModules.delete(name);
      });
      throw err;
    }
    (needs ?? []).forEach((need, i) => { imports[need] = from[i]; });
    const module = await compiled;
    const instance = await WebAssembly.instantiate(module, imports);
    if (gate) {
      const register = instance.exports[gate];
      if (typeof register !== "function") throw new Error(`${url} exports no ${gate}`);
      register();
      this.afterGate(gate);
    }
    return instance.exports;
  }

  /**
   * What the runtime does once a gate ran after the app started: makes
   * what it registered visible to the running engines. It enters the
   * engine through `call`, like every entry that pumps: the batch it
   * applies may move the focus, and the focus listener's own `call` then
   * waits until this one returns instead of entering the engine inside it.
   */
  afterGate(gate) {
    if (typeof this.wasm.nsh_after_gate !== "function") return;
    this.call((w) => this.withStrings([gate], (p, l) => w.nsh_after_gate(p, l)));
  }

  // Tests ---------------------------------------------------------------

  /**
   * A test session runs (`nsh test --target web`): the module keeps the
   * model of the app its agent asks about, from the next bundle on.
   */
  testStart() {
    // The apps started from now on send their requests to the test
    // (`web/browser/fetch.js`, `web/browser/testing.js`).
    this.testing = true;
    this.wasm.nsh_test_start?.();
  }

  /**
   * What the test sets the app up with (`ServerMessage::TestSetup`): the
   * storage it starts with, whether it traces the app, and what it fixes of
   * the environment and the clipboard. Its requests,
   * and a traced app's batches, then go to the test through `onTestSend`
   * (`{type: "fetch", id, request}`, `{type: "fetch_cancel", id}`,
   * `{type: "trace", items}`).
   */
  testSetup(storage, trace, environment) {
    // The idiom the test asks for (`open`'s desktop `platform`), in place
    // of the measured one, for the apps started from now on.
    this.testIdiom = environment?.idiom;
    if (!this.wasm.nsh_test_setup) return;
    const setup = JSON.stringify({ storage: storage ?? [], trace: !!trace, environment: environment ?? {} });
    this.withStrings([setup], (p, l) => this.wasm.nsh_test_setup(p, l));
  }

  /** The test's answer to the app's request `id` (`ServerMessage::Fetch`). */
  testFetchReply(id, reply) {
    if (!this.wasm.nsh_test_fetch_reply) return;
    this.withStrings([JSON.stringify({ id, reply })], (p, l) => this.wasm.nsh_test_fetch_reply(p, l));
  }

  /** Whether this runtime answers test steps (the development host's). */
  get takesTests() {
    return typeof this.wasm?.nsh_test_answer === "function";
  }

  /**
   * Answers a test step (`nsh_dev::protocol::TestStep`) as an
   * `nsh_dev::protocol::StepOutcome`: the module's model answers what it
   * knows of the app, the page's views where they are. As any call into
   * the engine (`call`): a wait's clock step runs it, and what the batch
   * it applies asks of the engine (a screen's size, a focus it reports)
   * waits for that to return.
   */
  testStep(step) {
    if (!this.takesTests) return { outcome: "failed", message: "this runtime takes no test steps" };
    let len;
    this.call((w) => {
      len = this.withStrings([JSON.stringify(step)], (p, l) => w.nsh_test_answer(p, l));
    });
    if (len === undefined) return { outcome: "failed", message: "the engine trapped: it takes no more calls" };
    const answer = JSON.parse(this.str(this.wasm.nsh_test_answer_ptr(), len));
    if (step.query?.query === "animating" && "done" in answer) {
      // The native graph's, or the page's own (a screen sliding in, a
      // dialog fading, a scroll animated here): a finite animation still
      // running.
      return { outcome: "done", value: answer.done === true || this.pageMoving() };
    }
    if ("done" in answer) return { outcome: "done", value: answer.done ?? null };
    if ("failed" in answer) return { outcome: "failed", message: answer.failed };
    try {
      return { outcome: "done", value: this.testPage(step.query ?? {}) };
    } catch (e) {
      return { outcome: "failed", message: String(e?.message ?? e) };
    }
  }

  /** Whether the page moves something of the app's itself now, with an
   * end: an animated scroll (`_smooth`), a glide's frames (`_glide`), a
   * pan's momentum (`_panGlide`), the browser's momentum or a snap
   * (`_momentum`, while its scroll events come), a zoom or a pull
   * (`_zoomAnimation`, `_pullAnimation`), a field's smooth scroll, a
   * dialog's frames before it comes in (`_entering`), a shader transition,
   * or a finite CSS or Web Animations animation (`pageAnimating`). Never
   * what a person holds (a wheel, a key, a drag) nor the app's own frame
   * loops. */
  pageMoving() {
    const now = performance.now();
    for (const el of this.views.values()) {
      if (el._smooth || el._glide?.frame || el._panGlide || el._zoomAnimation || el._pullAnimation || el._entering) return true;
      if (el._momentum && now - el._scrolledAt < MOMENTUM_QUIET_MS && now - el._momentumAt < MOMENTUM_MOST_MS) return true;
      if (el._field && now < (el._field._smoothUntil ?? 0)) return true;
    }
    for (const el of this.shaderViews) if (el._shader?.running && el.isConnected) return true;
    return this.root ? this.pageAnimating() : false;
  }

  /** Whether a finite CSS or Web Animations animation of the app runs. */
  pageAnimating() {
    return this.root.getAnimations({ subtree: true }).some((a) => {
      if (a.playState !== "running") return false;
      const end = a.effect?.getComputedTiming().endTime;
      return end != null && Number.isFinite(Number(end));
    });
  }

  /** What only the page's views answer of a test agent's question. */
  testPage(query) {
    switch (query.query) {
      case "bounds": {
        // CSS pixels from the viewport's top left: what the browser's input
        // (the DevTools protocol's) takes.
        const el = this.views.get(query.id);
        if (!el?.isConnected) return null;
        const r = el.getBoundingClientRect();
        if (r.width === 0 && r.height === 0) return null;
        return [r.left, r.top, r.width, r.height];
      }
      case "viewport":
        return [window.innerWidth, window.innerHeight];
      case "text_bounds": {
        // Characters `start..end` of a text view: their first box (on their
        // first line), as the other platforms answer.
        const el = this.views.get(query.id);
        if (!el?.isConnected) return null;
        for (const run of el.querySelectorAll(":scope > .nsh-run")) {
          if (run._start == null) continue;
          const lead = (run._join & 1) ? 1 : 0;
          const tail = (run._join & 2) ? 1 : 0;
          const len = run.textContent.length - lead - tail;
          const from = Math.max(query.start - run._start, 0);
          const to = Math.min(query.end - run._start, len);
          if (from >= to) continue;
          const range = document.createRange();
          range.setStart(...runPoint(run, lead + from));
          range.setEnd(...runPoint(run, lead + to));
          const r = range.getBoundingClientRect();
          return [r.left, r.top, r.width, r.height];
        }
        return null;
      }
      case "input_text": {
        const field = this.views.get(query.id)?._field;
        return field ? field.value : null;
      }
      case "dialog_point": {
        const backdrops = this.root.querySelectorAll(".nsh-dialog-backdrop");
        const backdrop = backdrops[backdrops.length - 1];
        if (!backdrop) throw new Error("no dialog is shown");
        if (query.button == null) {
          // Outside its card: the backdrop's corner.
          const r = backdrop.getBoundingClientRect();
          return [r.left + 2, r.top + 2];
        }
        const button = [...backdrop.querySelectorAll("button")].find((b) => b.textContent.trim() === query.button);
        if (!button) throw new Error(`the dialog has no button ${JSON.stringify(query.button)}`);
        const r = button.getBoundingClientRect();
        return [r.left + r.width / 2, r.top + r.height / 2];
      }
    }
    throw new Error(`the page cannot answer ${JSON.stringify(query)}`);
  }

  // Memory --------------------------------------------------------------

  str(ptr, len) {
    return decoder.decode(new Uint8Array(this.wasm.memory.buffer, ptr >>> 0, len >>> 0));
  }

  bytes(ptr, len) {
    return new Uint8Array(this.wasm.memory.buffer, ptr >>> 0, len >>> 0);
  }

  /**
   * Runs a `localStorage` call for the app's storage: 1 and what `f`
   * returned (a string) handed over, or 0 and the error.
   */
  storage(f) {
    let reply, done;
    try {
      reply = f();
      done = 1;
    } catch (e) {
      reply = String(e?.message ?? e);
      done = 0;
    }
    if (typeof reply === "string") this.withStrings([reply], (p, l) => this.wasm.nsh_storage_reply(p, l));
    return done;
  }

  /**
   * Follows what other tabs of the origin change in the app's storage,
   * kept under `prefix` (`storage_load`): a tab gets a `storage` event for
   * each `localStorage` change the others make, never for its own.
   */
  followStorage(prefix) {
    (this.storagePrefixes ??= new Set()).add(prefix);
    if (this.storageListener) return;
    this.storageListener = (e) => this.storageChanged(e);
    window.addEventListener("storage", this.storageListener);
  }

  /**
   * Hands the engine a change another tab made to the app's storage: the
   * value this tab reads now rather than the event's `newValue`, which a
   * write this tab made since the other tab's may have replaced. A `key`
   * of null is `localStorage.clear()`: the engine reads the entries again.
   */
  storageChanged(e) {
    let area;
    try {
      area = localStorage;
    } catch {
      return;
    }
    if (e.storageArea !== area) return;
    for (const prefix of this.storagePrefixes) {
      let kind = 2, key = "", value = "";
      if (e.key !== null) {
        if (!e.key.startsWith(prefix)) continue;
        key = e.key.slice(prefix.length);
        try {
          value = area.getItem(e.key);
        } catch {
          continue;
        }
        kind = value === null ? 0 : 1;
      }
      this.call((w) => this.withStrings([prefix, key, value ?? ""], (pp, pl, kp, kl, vp, vl) =>
        w.nsh_storage_changed(pp, pl, kp, kl, vp, vl, kind)));
    }
  }

  /** Calls `f(ptr, len, ...)` for each string, freeing them afterwards. */
  withStrings(strings, f) {
    const passed = strings.map((s) => {
      const data = typeof s === "string" ? encoder.encode(s) : s;
      const ptr = this.wasm.nsh_alloc(data.length);
      new Uint8Array(this.wasm.memory.buffer, ptr >>> 0, data.length).set(data);
      return [ptr, data.length];
    });
    try {
      return f(...passed.flat());
    } finally {
      for (const [ptr, len] of passed) this.wasm.nsh_dealloc(ptr, len);
    }
  }

  /** Copies `bytes` into memory of its own that the call it is passed to
   * takes over (the engine frees it): its pointer. A file's bytes cross
   * this way, as the one copy in WebAssembly. */
  give(bytes) {
    const ptr = this.wasm.nsh_alloc(bytes.length);
    new Uint8Array(this.wasm.memory.buffer, ptr >>> 0, bytes.length).set(bytes);
    return ptr;
  }

  /** Calls `f(table, count)` with each of `files` (byte arrays) given to
   * the engine in memory of its own (`give`), never joined into one:
   * `table` lists their pointers and lengths as little-endian u32 pairs
   * and is freed afterwards. Each entry of `files` is let go once it is
   * copied, so the page holds no more than the files still to copy. */
  withFiles(files, f) {
    const size = files.length * 8;
    const table = this.wasm.nsh_alloc(size);
    try {
      for (let i = 0; i < files.length; i++) {
        const bytes = files[i];
        files[i] = null;
        const ptr = this.give(bytes);
        // After `give`: growing the memory detaches the views made before.
        const view = new DataView(this.wasm.memory.buffer, table >>> 0, size);
        view.setUint32(i * 8, ptr >>> 0, true);
        view.setUint32(i * 8 + 4, bytes.length, true);
      }
      return f(table, files.length);
    } finally {
      this.wasm.nsh_dealloc(table, size);
    }
  }

  metrics(font) {
    let m = this.metricsCache.get(font);
    if (!m) {
      m = this.fontMetrics(font, this.domMetrics(font));
      this.metricsCache.set(font, m);
    }
    return m;
  }

  /** `[ascent, descent, x-height]` of `font`, the ascent and descent as
   * the DOM lays a run out (`dom`, from `domMetrics`), or canvas's
   * without them. */
  fontMetrics(font, dom) {
    this.measure.font = font;
    const x = this.measure.measureText("x");
    // Ascent and descent as the DOM draws a run (`.nsh-run`: absolutely
    // placed, `font` shorthand, so `line-height: normal`): where its
    // baseline falls in its box. Canvas rounds its font box to whole
    // pixels (Chrome), each font its own way, which put runs of two fonts
    // on one line up to a pixel and a half apart on a phone.
    if (dom) return [dom[0], dom[1], x.actualBoundingBoxAscent ?? 0];
    const t = this.measure.measureText("Hg");
    return [t.fontBoundingBoxAscent ?? 0, t.fontBoundingBoxDescent ?? 0, x.actualBoundingBoxAscent ?? 0];
  }

  /** `[ascent, descent]` of a run in `font` as the DOM lays it out, or
   * null without a document to measure in. */
  domMetrics(font) {
    const [height, ascent] = this.probeRuns([[font, 0]])?.[0] ?? [];
    return height > 0 ? [ascent, height - ascent] : null;
  }

  /**
   * Lays out a probe run (`.nsh-run`, "Hg") for each `[font, height]` of
   * `lines`, in `font` with `line-height` `height` (0: the font's own,
   * `normal`), all in one layout, and gives each one's `[height, baseline]`:
   * its box's height and how far below its top its baseline is. Null
   * without a document to measure in. The probes are contained: laying
   * them out lays out nothing else of a page laid out already.
   */
  probeRuns(lines) {
    if (!ensureMeasureBox()) return null;
    if (!measureProbeGroup?.isConnected) {
      measureProbeGroup = document.createElement("div");
      measureProbeGroup.style.cssText = "position:absolute;left:0;top:0;";
      measureBox.append(measureProbeGroup);
    }
    const runs = lines.map(([font, height]) => {
      const run = document.createElement("span");
      run.className = "nsh-run";
      run.style.cssText = "left:0;top:0";
      // `font` sets the line height too: the height after it.
      run.style.font = font;
      if (height) run.style.lineHeight = `${height}px`;
      const mark = document.createElement("i");
      mark.style.cssText = "display:inline-block;width:0;height:0;vertical-align:baseline";
      run.append("Hg", mark);
      measureProbeGroup.append(run);
      return run;
    });
    // Reads only: the first lays the probes out, the others read that layout.
    const measured = runs.map((run) => {
      const top = run.getBoundingClientRect();
      return [top.height, run.lastChild.getBoundingClientRect().top - top.top];
    });
    measureProbeGroup.textContent = "";
    return measured;
  }

  /**
   * How far below its top a run in `font` with `line-height` `height`
   * (points) has its baseline, as the DOM lays it out (half-leading around
   * the font's own ascent and descent, snapped as the browser snaps it);
   * null without a document to measure in. Kept per font and height:
   * texts have few of either. A batch measures those of its runs before it
   * changes the page (`measureBatchBaselines`); this measures one it did not.
   */
  lineBaseline(font, height) {
    const key = `${height}|${font}`;
    if (!this.lineBaselines?.has(key)) this.measureLineBaselines([[font, height]]);
    return this.lineBaselines.get(key);
  }

  /**
   * Measures the baselines (`lineBaseline`) of `lines`, `[font, height]`
   * pairs, in one probe layout, beside a run in each font at its own
   * height: a font that lays out at no height has none, and `metrics`
   * keeps its ascent and descent (as `domMetrics` measures them).
   */
  measureLineBaselines(lines) {
    const cache = (this.lineBaselines ??= new Map());
    const fonts = [...new Set(lines.map(([font]) => font))];
    const measured = this.probeRuns([...fonts.map((font) => [font, 0]), ...lines]);
    const laidOut = new Set();
    fonts.forEach((font, i) => {
      const [height, ascent] = measured?.[i] ?? [];
      if (!(height > 0)) return;
      laidOut.add(font);
      if (!this.metricsCache.has(font)) this.metricsCache.set(font, this.fontMetrics(font, [ascent, height - ascent]));
    });
    lines.forEach(([font, height], i) => {
      cache.set(`${height}|${font}`, laidOut.has(font) ? measured[fonts.length + i][1] : null);
    });
  }

  /**
   * Measures the baselines of the runs batch `batch` places in lines of
   * their own height (`placeRun`) that are not known yet, all at once and
   * before it changes the page: measured as each run is placed, every new
   * font and height would lay out again all the page the batch had
   * changed so far.
   */
  measureBatchBaselines(batch) {
    if (typeof document === "undefined" || !document.body) return;
    let defined = null;
    let lines = null;
    // Style class -> its font, read once per batch.
    const fonts = new Map();
    for (const item of batch) {
      if (item[0] === "css") {
        // The batch defines a text's run styles before the text (`op_css`).
        const name = this.styleClass(item[1]);
        (defined ??= new Map()).set(name, item[2]);
        fonts.delete(name);
        continue;
      }
      if (item[0] !== "t" || !item[6]) continue;
      const styles = item[7];
      for (const run of item[6]) {
        const height = run[7];
        const name = height && this.styleClass(styles?.[run[3]]);
        if (!name) continue;
        let font = fonts.get(name);
        if (font === undefined) {
          font = cssFont(defined?.get(name) ?? CLASSES.texts.get(name));
          fonts.set(name, font);
        }
        if (!font) continue;
        const key = `${height}|${font}`;
        if (!this.lineBaselines?.has(key)) (lines ??= new Map()).set(key, [font, height]);
      }
    }
    if (lines) this.measureLineBaselines([...lines.values()]);
  }

  /**
   * Places `span`, a run whose glyphs' top is at `top` (`[x, y]` of its
   * line's layout): a run in a line taller or shorter than its font
   * (`height`, a line height the text sets) gets a line box that tall
   * around the same baseline, so a selection highlights the whole line as
   * on a browser's own text, not the font's height. `spread` is what a
   * justified line adds to each of its spaces.
   */
  placeRun(span, name, left, top, height, spread) {
    let lead = 0;
    const font = height ? runFont(name) : null;
    const baseline = font ? this.lineBaseline(font, height) : null;
    if (baseline != null) lead = baseline - this.metrics(font)[0];
    else height = null;
    const line = height ? `${height}px` : "";
    const y = `${top - lead}px`, x = `${left}px`;
    if (span.style.left !== x) span.style.left = x;
    if (span.style.top !== y) span.style.top = y;
    if (span.style.lineHeight !== line) span.style.lineHeight = line;
    const spacing = spread ? `${spread}px` : "";
    if (span.style.wordSpacing !== spacing) span.style.wordSpacing = spacing;
    // Where its glyphs' top is in its box (a snapshot draws them there).
    if (lead) span._lead = lead;
    else delete span._lead;
  }

  /**
   * A face registered from data loads asynchronously: text is measured
   * again once it can be drawn. Faces registered while the app starts hide
   * it until they load, so its first frame shows the right fonts.
   */
  fontLoading(loading) {
    const pending = (this.fontsPending ??= []);
    pending.push(loading.catch((err) => console.warn("[nsh] font failed to load:", err)));
    if (this.starting && !this.root.classList.contains("nsh-hidden")) {
      this.root.classList.add("nsh-hidden");
      // A face that never settles must not keep the app hidden.
      clearTimeout(this.fontTimer);
      this.fontTimer = setTimeout(() => this.root.classList.remove("nsh-hidden"), 3000);
    }
    if (pending.length > 1) return;
    const settle = () => {
      // A copy: faces registered while these load join `fontsPending`, and
      // must be found there when these are done.
      const waiting = [...this.fontsPending];
      Promise.all(waiting).then(() => {
        if (this.fontsPending.length > waiting.length) {
          this.fontsPending = this.fontsPending.slice(waiting.length);
          settle();
          return;
        }
        this.fontsPending = [];
        this.metricsCache.clear();
        this.lineBaselines?.clear();
        this.call((w) => w.nsh_fonts_loaded());
        clearTimeout(this.fontTimer);
        this.root.classList.remove("nsh-hidden");
      });
    };
    settle();
  }

  // Running -------------------------------------------------------------

  /**
   * Runs the app whose entry module is at `entry` (a URL, relative to the
   * page) with the browser's ES module loader, replacing what ran; settles
   * once the entry module ran. Options: `appId` (`nsh.json` `"id"`: the
   * app's storage is kept under it; without one, under the page's path),
   * `capabilities` (the app's `capabilities.json`), `chunks` (a split
   * bundle's chunk ids, relative to the entry, to their URLs) and
   * `imports` (more import map entries).
   */
  runModule(entry, options) {
    if (!this.browserHost) return Promise.reject(new Error("this runtime has no browser JavaScript host"));
    return this.browserHost.run(entry, options);
  }

  /**
   * Runs `code`, an ES module given as source text (a development bundle
   * from the dev server, a compiled playground module), as `runModule`
   * does; settles once it ran. Options: `appId` and `capabilities` (as in
   * `runModule`), `sourceMap` (JSON: inlined, so DevTools shows the
   * original sources) and `name` (what DevTools calls the module).
   */
  runSource(code, { appId = "", capabilities = "", sourceMap = "", name = "" } = {}) {
    if (!this.browserHost) return Promise.reject(new Error("this runtime has no browser JavaScript host"));
    return this.browserHost.runSource(code, { appId, capabilities, sourceMap, name });
  }

  /**
   * Runs the Rust app the module was built for (an app's runtime with
   * `nsh.json` `"root"`): its root component, with no bundle and no JS of
   * the app's, replacing what ran.
   */
  runRust() {
    if (!this.wasm.nsh_start_rust) throw new Error("this runtime has no Rust app");
    const [width, height] = this.reset();
    this.begin(width, (environment) => {
      this.withStrings([environment], (p, l) => this.wasm.nsh_environment(p, l));
      return this.wasm.nsh_start_rust(width, height, this.dark ? 1 : 0, devicePixelRatio || 1);
    });
  }

  /** Stops what ran and empties the root; its size. */
  reset() {
    this.stop();
    this.audioDispose();
    this.askBeforeLeaving(false);
    this.watchPageEnd(false);
    this.resetHistory();
    // The next app sets its own (its first commit comes before the write).
    if (this.windowTitle) {
      this.windowTitle = null;
      this.syncTitleSoon();
    }
    this.app = (this.app ?? 0) + 1;
    this.notifications?.clear();
    const root = this.root;
    root.textContent = "";
    root.append(this.live);
    for (const el of [...(this.valued ?? [])]) this.dropValue(el);
    if (this.values) root.append(this.values);
    this.views.clear();
    this.mouseTracked.clear();
    this.wheelTracked.clear();
    this.clearTextDrag();
    this.scrolls?.clear();
    this.relating = null;
    root._id = ROOT_ID;
    root._kind = "root";
    root._events = new Set();
    root._animation = {};
    this.views.set(ROOT_ID, root);
    const width = root.clientWidth || 390;
    const height = root.clientHeight || 844;
    this.size = [width, height];
    return this.size;
  }

  /** Starts the app with `start(environment)`, which returns the pump delay. */
  begin(width, start, deferEvents = false) {
    this.idiom = this.options.idiom ?? this.testIdiom ?? this.measureIdiom();
    const environment = (this.reported = JSON.stringify(this.environment()));
    this.updateRootClasses();
    // Host events wait for this app's top-level `host.on` listeners, not
    // the replaced app's; those queued after a failed start are dropped.
    this.started = false;
    this.hostEvents ??= [];
    // Fonts registered while it starts hold its first frame back (`fontLoading`).
    this.starting = true;
    // The page's end is the app's (`watchPageEnd`).
    this.watchPageEnd(true);
    // The app's address starts as its first entry's, which the core has
    // before the app's code runs (`nsh_set_page_url`).
    if (this.history) this.withStrings([this.firstUrl], (p, l) => this.wasm.nsh_set_page_url?.(p, l));
    try {
      this.call(() => start(environment));
    } catch (err) {
      // Only a trap (a panic) throws: no app runs to take events.
      this.hostEvents = null;
      throw err;
    } finally {
      this.starting = false;
    }
    // The new engine's overlays go over the window too.
    if (this.viewportOverlays) {
      this.floatArea = null;
      this.placeFloats();
    }
    if (!deferEvents) this.startedApp();
  }

  /** Delivers queued host events after the app installs its listeners. */
  startedApp() {
    this.started = true;
    const events = this.hostEvents;
    this.hostEvents = [];
    for (const json of events) this.eventJson(ROOT_ID, "onHost", json);
  }

  /**
   * Fetches the runtime's data `name` (`nsh-<name>.bin`, or the URL
   * `data[name]` names) and hands it to the engine; a file that is missing
   * or does not load is handed over as none (the code it would highlight
   * stays plain). The code of the gate `nsh_feature_<name>`, if any, comes
   * first: a side module, or an export of a module published whole.
   */
  async loadData(name) {
    // A part of nsh/base or of the app's own UI sets (`ui_set:<set>__<part>`)
    // a Rust app made a component of by name, the
    // shaders of a Rust app (`feature:shader`) or the WOFF decoder a font
    // needs (`feature:woff`): its side module, or its gate in a module
    // published whole; then the engine makes or draws what waited for it.
    // Nothing comes back on failure: the shader keeps showing nothing, and
    // the next one asks again; the fonts that waited are refused, unless a
    // font asked for the decoder again meanwhile (they then wait for that
    // load). A component asks for its part only when it is made: the part
    // is asked for again once the page may load it (`retryParts`), and the
    // engine then makes the components still waiting for it.
    const lazy = /^(part|feature|ui_set):(.+)$/.exec(name);
    if (lazy) {
      const gate = `nsh_${lazy[1]}_${lazy[2]}`;
      const after = () => this.call((w) => this.withStrings([gate], (p, l) => w.nsh_after_gate(p, l)));
      const load = (async () => {
        try {
          if (this.options.sides?.[gate]) await this.loadSide(gate, this.options.sides);
          else this.wasm[gate]?.();
          this.failedParts?.delete(name);
          after();
        } catch (err) {
          console.warn("[nsh]", `${err.message ?? err} (${gate})`);
          // The runtime asks for a feature once at a time: it may ask again.
          if (lazy[1] === "feature") after();
          else (this.failedParts ??= new Set()).add(name);
        }
      })();
      // Fonts registered as the app starts wait for the decoder: like a
      // face that loads, it holds the first frame back (`fontLoading`),
      // and so do the faces registered once it is there.
      if (gate === "nsh_feature_woff") this.fontLoading(load);
      return load;
    }
    const url = this.data?.[name] ?? new URL(`nsh-${name}.bin`, import.meta.url);
    let bytes = null;
    try {
      const gate = `nsh_feature_${name}`;
      if (this.options.sides?.[gate]) await this.loadSide(gate, this.options.sides);
      else this.wasm[gate]?.();
      const response = await fetch(url);
      if (!response.ok) throw new Error(`${response.status} ${response.statusText}`.trim());
      bytes = new Uint8Array(await response.arrayBuffer());
    } catch (err) {
      console.warn("[nsh]", `${err.message ?? err} (${url})`);
    }
    const data = bytes ?? new Uint8Array(0);
    this.call((w) => this.withStrings([name, data], (np, nl, dp, dl) => w.nsh_data(np, nl, dp, dl, bytes ? 1 : 0)));
  }

  /**
   * Compiles one TSX module to what `runSource` takes, in the page (only
   * with `nsh-playground.wasm`): `{ code }` or `{ error }` (with a code
   * frame).
   */
  compile(source, name = "App.tsx") {
    if (!this.wasm.nsh_compile) return { error: "this runtime has no compiler (load nsh-playground.wasm)" };
    const ok = this.withStrings([name, source], (np, nl, sp, sl) => this.wasm.nsh_compile(np, nl, sp, sl));
    const text = this.str(this.wasm.nsh_compiled_ptr(), this.wasm.nsh_compiled_len());
    return ok ? { code: text } : { error: text };
  }

  /**
   * Compiles `source` (one TSX module named `name`) and runs it with
   * `runSource`'s `options`: a promise of the compile error (with a code
   * frame), or of null once the module ran. An error the module throws as
   * it runs is shown as the app's errors are, and rejects the promise.
   */
  async compileAndRun(source, name = "App.tsx", options = {}) {
    const result = this.compile(source, name);
    if (result.error) return result.error;
    await this.runSource(result.code, { name, ...options });
    return null;
  }

  /**
   * Applies a hot update from the dev server (a script replacing changed
   * modules) to the running development bundle: a promise of whether it
   * was applied in place (false: run the new bundle instead). An update
   * whose code throws is shown as the app's errors are; the app keeps the
   * modules that ran, and the next update can fix the rest.
   */
  hotUpdate(code, name = "hot.js", sourceMap = "") {
    if (!this.browserHost) return Promise.resolve(false);
    return this.browserHost.hotUpdate(code, name, sourceMap ?? "");
  }

  stop() {
    if (this.stopping) return;
    this.stopping = true;
    try {
    // Host events wait for the next app (`begin`).
    this.started = false;
    if (this.lockedView && document.pointerLockElement === this.lockedView) document.exitPointerLock();
    this.lockedView = null;
    this.hostEvents ??= [];
    this.frameSession?.close();
    this.viewportPageRelease?.(); this.viewportPageRelease = null;
    for (const layer of this.frameLayers ?? []) layer.remove();
    this.frameLayers?.clear();
    // The next app starts with no alert of the replaced one's, inside the
    // container or over the window: the engine that asked is gone, so none
    // gets `onDialog`.
    this.dialogs = [];
    this.viewportObserver?.disconnect();
    for (const el of this.floats ?? []) this.sinkFloat(el);
    this.floats = [];
    this.fileOperations.clear();
    // Replacing an app skips the individual view deletions.
    this.teardownAllPlugins();
    for (const el of this.gpuViews ?? []) this.dropGpu(el, el._id);
    for (const el of [...(this.componentViews ?? [])]) this.dropComponent(el);
    for (const id of [...this.requests.keys()]) this.fetchCancel(id);
    for (const id of [...this.websockets.keys()]) this.websocketCancel(id);
    clearTimeout(this.timer);
    this.drawQueue?.clear();
    clearTimeout(this.canvasStills?.timer);
    if (this.canvasStills?.frame != null) cancelAnimationFrame(this.canvasStills.frame);
    this.canvasStills = null;
    // Shaders that wait for the same callback still draw in it. The motions
    // that do are of this app's views, whose ids the next one uses again.
    this.frame = false;
    this.frameSteps?.clear();
    clearTimeout(this.keeper?.timer);
    this.keeper = null;
    this.layoutEnds = this.layoutRuns = null;
    this.browserHost?.stop();
    this.storagePrefixes?.clear();
    if (this.storageListener) window.removeEventListener("storage", this.storageListener);
    this.storageListener = null;
    this.wasm?.nsh_stop();
    this.mediaSessionDispose();
    this.releaseClasses();
    if (this.options.pluginSandbox) {
      this.disposeSandbox();
    }
    } finally { this.stopping = false; }
  }

  disposeSandbox() {
    this.trapped = true;
    this.deferred = [];
    this.ac?.abort();
    this.ac = null;
    for (const fn of this.disposables ?? []) {
      try { fn(); } catch {}
    }
    this.disposables = [];
    this.safeProbe?.remove();
    this.safeProbe = null;
    this.live?.remove();
    this.live = null;
    if (Player.active === this) Player.active = null;
    this.wasm = null;
  }

  /**
   * The engine has work that came outside a call into it (`request_pump`:
   * a task a browser callback woke, or what a pump left for the next): one
   * `nsh_pump` in a task of its own, however many ask before it runs;
   * `call` defers it if the engine runs.
   */
  requestPump() {
    if (this.pumpRequested) return;
    this.pumpRequested = true;
    setTimeout(() => {
      this.pumpRequested = false;
      this.call((w) => w.nsh_pump());
    }, 0);
  }

  /** The engine is due again in `delay` ms (-1: only for input). */
  schedule(delay) {
    clearTimeout(this.timer);
    if (delay >= 0) this.timer = setTimeout(() => this.call((w) => w.nsh_pump()), Math.max(0, delay));
  }

  /**
   * Calls into the engine (`f(exports)` returns its next pump delay, or
   * nothing to keep it). The engine is not reentrant: a call made while it
   * runs (from a batch being applied) waits until it returns. After a trap
   * (a panic) it takes no calls: the trap left it in the middle of one, its
   * state still borrowed, so each later call would only panic again
   * (`reportPanic` keeps the first panic's report on screen whichever entry
   * a later one comes from).
   */
  call(f) {
    if (this.trapped) return;
    if (this.depth > 0) {
      (this.deferred ??= []).push(f);
      return;
    }
    this.depth = 1;
    let delay;
    try {
      delay = f(this.wasm);
    } catch (err) {
      if (err instanceof WebAssembly.RuntimeError) this.trap();
      throw err;
    } finally {
      this.depth = 0;
    }
    if (delay !== undefined) this.schedule(delay);
    const deferred = this.deferred;
    if (deferred?.length) {
      this.deferred = [];
      for (const g of deferred) this.call(g);
    }
  }

  /** The engine wants a frame (`request_frame`): the native animations
   * run, or JS asked for one. */
  requestFrame() {
    this.deadlineSoon();
    this.frame = true;
    this.askFrame();
  }

  /**
   * Runs `step(now)` in the next animation frame, before the engine and the
   * shaders: a motion of the player's own of `el` (a scroll, a zoom, a
   * pull). With a callback of its own it could come after the shaders drew,
   * and their pictures of `el` would trail it. Returns what `dropStep`
   * takes, never 0.
   */
  askStep(el, step) {
    const id = (this.lastStep = (this.lastStep ?? 0) + 1);
    (this.frameSteps ??= new Map()).set(id, [el, step]);
    this.askFrame();
    return id;
  }

  /** The step `id` (`askStep`) no longer runs, as `cancelAnimationFrame`; 0 is none. */
  dropStep(id) {
    this.frameSteps?.delete(id);
  }

  /** Runs the steps that wait for this frame; one asked for by them waits for the next. All run: the first error is thrown after them. */
  runSteps(now) {
    if (!this.frameSteps?.size) return;
    let failed = null;
    // Only with shaders to mark: read after a step that changed the layout
    // (a pull), the offsets lay the page out once more in the frame.
    const shaders = this.shaderViews.size > 0;
    for (const [id, [el, step]] of [...this.frameSteps]) {
      if (!this.frameSteps.delete(id)) continue;
      const { scrollLeft, scrollTop } = shaders ? el : {};
      try {
        step(now);
      } catch (err) {
        failed ??= { err };
      }
      if (shaders && (el.scrollLeft !== scrollLeft || el.scrollTop !== scrollTop)) this.scrolledInFrame(el);
    }
    if (failed) throw failed.err;
  }

  /**
   * Marks the pictures that show `el`, just scrolled in a frame: its scroll
   * event, which marks them (`watchInputs`), comes in the next one. Outside
   * a frame the event comes before the shaders draw.
   */
  scrolledInFrame(el) {
    if (!this.inFrame) return;
    for (const view of this.shaderViews) {
      if (view._contentMark && this.shaderHost(view).contains(el)) view._contentMark();
    }
    this._backdropMark?.();
  }

  /**
   * Asks for the next animation frame, once for the player's own steps
   * (`askStep`), the engine and the shaders: with a callback each, shaders
   * whose callback came first would draw before what they read moved.
   */
  askFrame() {
    if (this.frameAsked) return;
    this.frameAsked = true;
    requestAnimationFrame((now) => this.runFrame(now));
  }

  /**
   * An animation frame: the player's own motions step (`askStep`), the
   * engine steps its animations, then the shaders draw, once, with what
   * those wrote, so a shader shows the same moment as the views the same
   * value moves. They draw in a microtask, after those the writes queued:
   * canvases draw (`drawSoon`), and the observers mark the pictures that
   * show a changed view (`watchInputs`).
   */
  runFrame(now) {
    const engine = this.frame;
    if (!engine && !this.frameSteps?.size) {
      this.frameAsked = false;
      if (this.shaderFrameQueued) this.shaderFrame(now);
      return;
    }
    // What the frame changes is drawn in it (`drawSoon`, `shaderDirty`).
    this.inFrame = this.shadersWait = true;
    try {
      try {
        // Before the engine: what they report to it (an offset) is in its step.
        this.runSteps(now);
      } finally {
        if (engine) {
          this.frame = false;
          this.frameAt = performance.now();
          this.call((w) => w.nsh_frame(this.frameTime(now), 1));
        }
      }
    } finally {
      this.inFrame = false;
      // Asked for in this frame: the next one.
      this.frameAsked = false;
      if (this.frame || this.frameSteps?.size) this.askFrame();
      queueMicrotask(() => {
        this.shadersWait = false;
        if (this.shaderFrameQueued) this.shaderFrame(now);
      });
    }
  }

  /**
   * The time an animation frame steps the native animations at: the
   * frame's (when it began, so the steps keep the display's pace), unless a
   * task held the frame, and then when its callbacks run. A press handled
   * before them runs the app's code, which may mount a sheet and start its
   * entrance; stepped at the frame's time, that entrance would start before
   * it was asked for, and its first drawn step would be as far along as the
   * press took (a slow one showed the sheet nearly in place). Never earlier
   * than the frame before.
   */
  frameTime(now) {
    const at = this.frameAt - now > FRAME_HELD_MS ? this.frameAt : now;
    this.steppedAt = Math.max(at, this.steppedAt ?? at);
    return this.steppedAt;
  }

  /** `keepDeadline` once the call into the engine that asked for a frame
   * is over: the engine is not reentrant, and one look after however many
   * asked in it is enough. */
  deadlineSoon() {
    if (this.deadlineQueued) return;
    this.deadlineQueued = true;
    queueMicrotask(() => {
      this.deadlineQueued = false;
      this.keepDeadline();
    });
  }

  /**
   * Makes what the native animations end happen on time while no
   * animation frames come: browsers run no `requestAnimationFrame` in a
   * hidden tab (nor, often, in an iframe out of view), and an animation
   * must still end and tell the app (`finished`). A timer waits for the
   * graph's next deadline (`nsh_deadline`) and `LATE_MS` more; if no frame
   * ran since it came due, it runs one at the current time, which steps
   * the graph there, ends what ended and gives the next deadline. While
   * frames come it does nothing. Nothing waits for what only draws (an
   * animation looping forever, a JS frame request), so a hidden page with
   * a spinner does no work. Browsers throttle a hidden page's timers (to
   * about once a second), which an end there can come as late as.
   */
  keepDeadline() {
    if (this.trapped || !this.wasm?.nsh_deadline) return;
    // Through `call` like every other entry: run inside another call into
    // the engine (a microtask or timer reached from a batch being applied),
    // the engine still holds its state, so the query waits until it returns.
    this.call((wasm) => this.keepDeadlineAt(wasm));
  }

  keepDeadlineAt(wasm) {
    const now = performance.now();
    const at = wasm.nsh_deadline(now);
    if (at < 0) return;
    // One timer at a time: the one waiting for an earlier deadline
    // schedules the next when it fires.
    if (this.keeper && this.keeper.at <= at) return;
    clearTimeout(this.keeper?.timer);
    const keeper = { at, timer: 0 };
    keeper.timer = setTimeout(() => {
      if (this.keeper !== keeper) return;
      this.keeper = null;
      if (!(this.frameAt >= at)) {
        this.frameAt = performance.now();
        this.call((w) => w.nsh_frame(this.frameAt, 0));
      }
      this.keepDeadline();
    }, Math.max(0, at + LATE_MS - now));
    this.keeper = keeper;
  }

  resized(explicitWidth, explicitHeight) {
    const width = explicitWidth ?? this.root.clientWidth;
    const height = explicitHeight ?? this.root.clientHeight;
    if (!this.size || !width || (width === this.size[0] && height === this.size[1])) return;
    this.size = [width, height];
    this.call((w) => w.nsh_resize(width, height));
    this.environmentChanged();
    if (this.viewportOverlays) this.placeFloats();
    for (const el of this.views.values()) if (el._kind === "modal" && el.isConnected && !el._leaving) this.placeModal(el);
  }

  // Environment ---------------------------------------------------------

  /**
   * The kind of device, decided when an app starts (it never changes while
   * it runs, as on every platform): a mouse (a fine pointer that hovers)
   * makes a desktop at any width, as a narrow window does on the native
   * desktops, a touch screen whose short side is at least 600 a tablet,
   * the rest a phone.
   */
  measureIdiom() {
    if (matchMedia("(pointer: fine) and (hover: hover)").matches) return "desktop";
    return Math.min(screen.width, screen.height) >= 600 ? "pad" : "phone";
  }

  /** Follows what the page's environment depends on. */
  installEnvironment() {
    const signal = this.ac?.signal;
    const listenOpts = signal ? { signal } : undefined;
    const changed = () => this.environmentChanged();
    this.reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
    this.reducedMotion.addEventListener("change", changed, listenOpts);
    // The pixel ratio changes with the page's zoom and the screen: a query
    // for the current one says when it no longer holds.
    const resolution = () => {
      if (signal?.aborted) return;
      matchMedia(`(resolution: ${devicePixelRatio || 1}dppx)`).addEventListener("change", () => {
        if (signal?.aborted) return;
        resolution();
        changed();
      }, signal ? { once: true, signal } : { once: true });
    };
    resolution();
    addEventListener("languagechange", changed, listenOpts);
    addEventListener("resize", changed, listenOpts);
    // `network()`: the browser going on- and offline, and its link where it
    // names one (`navigator.connection`, Chromium's).
    addEventListener("online", changed, listenOpts);
    addEventListener("offline", changed, listenOpts);
    navigator.connection?.addEventListener?.("change", changed, listenOpts);
    // `lifecycle()`: hidden (another tab, a minimized window) or without
    // the focus. The time zone (`localeSettings()`) is read again then too: browsers tell no
    // change of the system's zone, which the user makes away from the page.
    document.addEventListener("visibilitychange", changed, listenOpts);
    addEventListener("focus", changed, listenOpts);
    addEventListener("blur", changed, listenOpts);
    this.watchPageCache(changed);
    this.watchPartRetries();
    visualViewport?.addEventListener("resize", changed, listenOpts);
    visualViewport?.addEventListener("scroll", changed, listenOpts);
    const mo = new MutationObserver(changed);
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["dir", "lang"] });
    this.disposables?.push(() => mo.disconnect());
    // `env(safe-area-inset-*)` is only readable through a style it sets.
    this.safeProbe = document.createElement("div");
    this.safeProbe.className = "nsh-probe";
    document.body.append(this.safeProbe);
    if (this.viewportOverlays) this.installFloats();
  }

  /** A page the browser keeps in its back / forward cache (a `pagehide`
   * that is `persisted`) is in the background until a `pageshow` brings it
   * back: the app sees the pair of edges whether or not the browser tells
   * `visibilitychange` around them. A page that is discarded (`pagehide`
   * not `persisted`) ends its app instead (`watchPageEnd`). Neither
   * listener keeps a page out of that cache. */
  watchPageCache(changed) {
    const listenOpts = this.ac ? { signal: this.ac.signal } : undefined;
    const cached = (value) => (event) => {
      if (!event.persisted) return;
      this.pageCached = value;
      changed();
    };
    window.addEventListener("pagehide", cached(true), listenOpts);
    window.addEventListener("pageshow", cached(false), listenOpts);
  }

  /** Asks again for the parts whose load failed (`retryParts`) when the
   * browser is back online or the page is shown again. */
  watchPartRetries() {
    const listenOpts = this.ac ? { signal: this.ac.signal } : undefined;
    const retry = () => this.retryParts();
    addEventListener("online", retry, listenOpts);
    document.addEventListener("visibilitychange", retry, listenOpts);
  }

  /**
   * Loads again each part whose load failed (`loadData`), while the page is
   * online and shown: the components made by name that wait for one asked
   * for it once, when they were made, and would otherwise keep showing
   * nothing. A load that fails again waits for the next time.
   */
  retryParts() {
    if (!this.failedParts?.size || navigator.onLine === false || document.visibilityState === "hidden") return;
    const names = [...this.failedParts];
    this.failedParts.clear();
    for (const name of names) this.loadData(name);
  }

  /** The app's state (`lifecycle()`): `background` while the page is
   * hidden (another tab, a minimized window) or in the back / forward
   * cache, else whether it has the focus. */
  lifecycle() {
    if (this.pageCached || document.visibilityState === "hidden") return "background";
    return document.hasFocus() ? "active" : "inactive";
  }

  /** The page's insets covered by system UI, where they overlap the root
   * (or the client rectangle `r`). */
  safeArea(r = this.root.getBoundingClientRect()) {
    const cs = getComputedStyle(this.safeProbe);
    const px = (v) => parseFloat(v) || 0;
    return [
      Math.max(0, px(cs.paddingTop) - r.top),
      Math.max(0, px(cs.paddingRight) - (innerWidth - r.right)),
      Math.max(0, px(cs.paddingBottom) - (innerHeight - r.bottom)),
      Math.max(0, px(cs.paddingLeft) - r.left),
    ].map(Math.round);
  }

  /**
   * How much of the root the on-screen keyboard covers: mobile browsers
   * shrink the visual viewport under it, not the layout (0 while zoomed).
   */
  keyboardHeight() {
    const vv = visualViewport;
    if (!vv || vv.scale > 1.01) return 0;
    const bottom = this.root.getBoundingClientRect().bottom;
    return Math.max(0, Math.round(bottom - (vv.offsetTop + vv.height)));
  }

  /** What the page knows about the user and the device (`nsh_environment`). */
  environment() {
    const languages = navigator.languages?.length ? navigator.languages : [navigator.language];
    const locale = languages.find(Boolean) ?? Intl.DateTimeFormat().resolvedOptions().locale;
    const dir = document.documentElement.getAttribute("dir");
    // The root's font size is the browser's default text size unless the
    // page sets one: 16px at 100%.
    const fontSize = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
    return {
      idiom: this.idiom,
      locale,
      // The browser's preferred languages (`localeSettings()`), the locale's
      // first; `languagechange` tells their changes.
      languages: [...new Set([locale, ...languages.filter(Boolean)])],
      regional: regional(locale),
      rtl: dir === "rtl" || dir === "ltr" ? dir === "rtl" : rightToLeft(locale),
      reduceMotion: this.reducedMotion.matches,
      // Pages hear of no change of it; it is read again with the rest.
      accentColor: webAccent(),
      fontScale: Math.round(fontSize / 16 * 100) / 100,
      // The page's interface zoom over the app (`uiScale`, `setUiScale`).
      uiScale: this.uiScale,
      pixelRatio: devicePixelRatio || 1,
      safeArea: this.safeArea(),
      keyboard: this.keyboardHeight(),
      appleKeyboard: APPLE,
      host: Boolean(this.options.host),
      lifecycle: this.lifecycle(),
      network: webNetwork(),
      timeZone: timeZoneName(),
      screenColor: typeof window.EyeDropper === "function",
      // `writeClipboard` reports each write's result.
      clipboardWriteResult: true,
      notifications: typeof window.Notification === "function",
      mediaSession: Boolean(this.mediaSession),
      audio: typeof (window.AudioContext ?? window.webkitAudioContext) === "function",
      // Shader views draw until the first one finds no WebGL 2 (`shaderGl`).
      shaders: this._shaderGl !== null,
    };
  }

  /** Reports the environment if it changed since it was last reported. */
  environmentChanged() {
    if (!this.reported) return;
    this.updateRootClasses();
    const json = JSON.stringify(this.environment());
    if (json === this.reported) return;
    this.reported = json;
    this.call(() => this.withStrings([json], (p, l) => this.wasm.nsh_environment(p, l)));
    for (const el of this.pluginViews ?? []) {
      el._plugin?.bridge?.sendControl({ type: "environment" });
      el._plugin?.player?.environmentChanged();
    }
  }

  /** Draws the app `scale` times as large (1, the default), as an
   * interface zoom does; the app lays out in a container that many times
   * smaller. */
  setUiScale(scale) {
    this.uiScale = scale;
    this.environmentChanged();
    for (const el of this.pluginViews ?? []) {
      el._plugin?.bridge?.sendControl({ type: "uiScale", scale });
      el._plugin?.player?.setUiScale(scale);
    }
  }

  setDark(dark) {
    this.dark = dark;
    this.updateRootClasses();
    this.call((w) => w.nsh_set_dark(dark ? 1 : 0));
    for (const el of this.pluginViews ?? []) {
      el._plugin?.bridge?.sendControl({ type: "dark", dark });
      el._plugin?.player?.setDark(dark);
    }
  }

  event(id, name, payload = null) {
    this.eventJson(id, name, JSON.stringify(payload));
  }

  /** {@link event} with its payload already serialized. */
  eventJson(id, name, json) {
    this.call(() => this.withStrings([name, json], (np, nl, pp, pl) =>
      this.wasm.nsh_event(id, np, nl, pp, pl)));
  }

  /**
   * The engine panicked (its panic hook): it traps once this returns, its
   * state still borrowed. The first panic's report stays on screen; what
   * comes after, from any entry into the engine (a pump, an event, the
   * app's own timers calling into it in the browser runtime), only panics
   * again over the borrowed state, so it goes to the console.
   */
  reportPanic(message) {
    const first = !this.trapped;
    this.trap();
    this.showError(message, { overlay: first });
  }

  /** Stops calling an engine that trapped (`call`, `reportPanic`). */
  trap() {
    this.trapped = true;
    this.deferred = [];
    clearTimeout(this.timer);
    // Nothing of the app's can run any more (save, quit): the page leaves
    // as any other.
    this.askBeforeLeaving(false);
    this.watchPageEnd(false);
  }

  showError(message, { overlay = !this.trapped } = {}) {
    console.error("[nsh]", message);
    this.options.onError?.(message);
    // After a panic the overlay keeps its report (`reportPanic`).
    if (this.options.overlay === false || !overlay) return;
    let box = this.root.querySelector(":scope > .nsh-error");
    if (!box) {
      box = document.createElement("div");
      box.className = "nsh-error";
      box.title = "Click to dismiss";
      box.addEventListener("click", () => box.remove());
      this.root.append(box);
    }
    // The Copy button copies the whole error (for pasting into a report or an AI chat).
    const copy = document.createElement("button");
    copy.className = "nsh-error-copy";
    copy.textContent = "Copy";
    copy.addEventListener("click", (event) => {
      event.stopPropagation();
      navigator.clipboard?.writeText(message).then(() => { copy.textContent = "Copied"; }, () => {});
    });
    box.replaceChildren(copy, message);
  }

  /** Loads `img` from `src`, the address of `uri`: an app's asset from
   * another origin (a packaged site's `--asset-url`) as a CORS image, so a
   * canvas and a transition's snapshot may still draw it. */
  setImageSource(img, uri, src) {
    const asset = uri?.startsWith("asset:/") && new URL(src, location.href).origin !== location.origin;
    if (asset) img.crossOrigin = "anonymous";
    else img.removeAttribute("crossorigin");
    img.src = src;
  }

  asset(uri) {
    if (!uri) return uri;
    if (uri.startsWith("asset:/")) {
      const path = uri.slice("asset:/".length).replace(/^\/+/, "");
      return this.assets?.[path] ?? this.assetBase + path;
    }
    // An in-memory image: its bytes came with `image_bytes`.
    const inline = this.inlineImages.get(uri);
    if (inline) return inline;
    // A relative URL is the page's as the player started (`baseURL`), as
    // the app's requests are.
    return /^[a-z][a-z\d+.-]*:/i.test(uri) ? uri : new URL(uri, this.baseURL).href;
  }

  // Mounting ------------------------------------------------------------

  apply(batch) {
    this.batchCount += 1;
    if (this.springing && this.springing > document.timeline.currentTime) this.noteSprings(batch);
    this.measureBatchBaselines(batch);
    // The inputs whose value from JS the batch dropped as stale: a
    // selection JS set with it in the batch is stale too (its offsets are
    // for the text JS had, not for what the user typed since).
    this.staleValues = null;
    for (const item of batch) {
      const handler = this[OP_METHODS.get(item[0]) ?? `op_${item[0]}`];
      if (handler) handler.call(this, item);
    }
    this.staleValues = null;
    this.settleMirrors();
    if (this.sprung) this.goOnSpringing();
    this.endLayoutAnimation();
    if (this.changedStacks.size) this.reconcileStacks();
    if (this.removals.length) this.finishRemovals();
    // After the removals: what the batch took out of the page shows no class.
    if (CLASSES.unused.size >= CLASSES.sweepAt) sweepClasses();
    if (this.readingHosts?.size) this.orderReading();
    if (this.inlining?.size) this.placeInline();
    if (this.relating?.size) this.linkRelations();
    if (this.viewportOverlays) this.syncFloats();
    if (this.focusing?.size) {
      const focusing = this.focusing;
      this.focusing = null;
      for (const el of focusing) if (this.view(el._id) === el) this.focusPressable(el);
    }
    if (this.autoFocusing?.size) this.focusAppeared();
    if (this.pluginViews?.size) this.reconcilePlugins();
    if (this.woken) this.endOldTransitions(batch);
  }

  /** The `autoFocus` inputs the batch put in the page take the focus now,
   * in the turn that applied it: a batch an event's handler made is still
   * in that event, where iOS Safari raises the keyboard for a focus (and
   * only there: not from a timer after it). One not in the page yet (its
   * container comes in a later batch) waits for that batch; one removed
   * meanwhile is forgotten. Like a focus command's, the focus is this
   * press's (`pressFocus`): the mouse events the browser makes of a touch
   * would otherwise take it away, the finger being over the views the
   * press replaced. */
  focusAppeared() {
    for (const el of this.autoFocusing) {
      if (this.views.get(el._id) !== el) {
        this.autoFocusing.delete(el);
        continue;
      }
      if (!el.isConnected) continue;
      this.autoFocusing.delete(el);
      // autoFocus gives the keyboard focus to a field as it appears: one
      // disabled or kept out of the keyboard order cannot take it. It is
      // one-shot, forgotten rather than deferred.
      if (this.keysOff(el) || el._props?.focusable === false || el.closest?.("[inert]")) continue;
      el._field?.focus();
      this.pressFocus = el._field ?? null;
    }
  }

  /** The DOM id of view `id`: unique on the page, beside other players. */
  domId(id) {
    return `${this.classPrefix}v${id}`;
  }

  relationId(source, id) {
    const target = this.view(id);
    if (target) return target.id || (target.id = this.domId(id));
    (this.relating ??= new Set()).add(source);
    return "";
  }

  /** The views that name others (`aria-activedescendant`,
   * `aria-controls`, `aria-describedby`) point at them by DOM id, after
   * the batch made them: a row may be made after the field naming it. A
   * view named that is not there yet is looked for again after the next
   * batch. A value its content doesn't say describes it too, after the
   * app's description (`valueNode`). */
  linkRelations() {
    const pending = this.relating;
    this.relating = null;
    for (const el of pending) {
      // Skip deleted views, not detached-but-live ones (e.g. a closed overlay):
      // clearing or updating their attributes while detached keeps them in sync
      // when they are re-inserted without a new ViewProps.
      if (el._id != null && this.view(el._id) !== el) continue;
      const p = el._props ?? {};
      // The element that keeps the focus: an input's field.
      const focused = el._field ?? el;
      for (const [name, target] of [
        ["aria-activedescendant", p.activeDescendant],
        ["aria-controls", p.controls],
        ["aria-describedby", p.describedBy],
      ]) {
        if (focused !== el) el.removeAttribute(name);
        const ids = Array.isArray(target)
          ? target.map(id => this.relationId(el, id)).filter(Boolean)
          : target == null ? [] : [this.relationId(el, target)].filter(Boolean);
        if (name === "aria-describedby") {
          const valueId = this.valueNode(el)?.id;
          if (valueId) ids.push(valueId);
        }
        if (ids.length) focused.setAttribute(name, ids.join(" "));
        else focused.removeAttribute(name);
      }
    }
  }

  /** The hidden node holding view `el`'s value, which describes it: the
   * value of a role that takes no `aria-value*` (`updateAria`), while its
   * content doesn't say it. Hidden, it is read only through the
   * description, never a second time as text of the page. Its hint
   * follows the value there: a description from `aria-describedby`
   * replaces `aria-description`. */
  valueNode(el) {
    // An input's field holds its value (its props may come before it).
    if (el._field) this.dropValue(el);
    let node = el._valueNode;
    if (el._value == null || this.saysValue(el)) {
      node?.remove();
      el._valueNode = null;
      return null;
    }
    if (!node) {
      node = el._valueNode = document.createElement("div");
      node.id = `${this.domId(el._id)}-value`;
    }
    if (!this.values) {
      this.values = document.createElement("div");
      this.values.hidden = true;
    }
    if (this.values.parentNode !== this.root) this.root.append(this.values);
    if (node.parentNode !== this.values) this.values.append(node);
    const text = el._props?.hint ? `${el._value}, ${el._props.hint}` : el._value;
    if (node.textContent !== text) node.textContent = text;
    return node;
  }

  /** Whether view `el` says its value where a screen reader reads it:
   * its name, or its content (a combo box's value, or the name of a view
   * with no label of its own), holds the value's words in any spacing
   * and punctuation (a select's chosen titles, one per chip). Texts on
   * their way out don't count. */
  saysValue(el) {
    const words = (text) => ` ${text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim()} `;
    const value = words(el._value);
    if (value === "  ") return false;
    const label = el.getAttribute("aria-label");
    const read = [label ?? ""];
    if (label == null || el.getAttribute("role") === "combobox") {
      const gone = (view) => {
        for (let e = view; e && e !== el; e = e.parentNode) if (e._dying || e._removing || e._leftWith) return true;
        return false;
      };
      for (const view of [el, ...el.querySelectorAll("*")]) if (view._textLabel && !gone(view)) read.push(view._textLabel);
    }
    return words(read.join(" ")).includes(value);
  }

  /** Text in view `el` came, changed or went: the views around it whose
   * value describes them look again at whether their content says it
   * (`valueNode`), after the batch. */
  contentChanged(el) {
    this.inlineChanged(el.parentNode);
    if (!this.valued?.size) return;
    for (let view = el; view && view !== this.root; view = view.parentNode) {
      if (view._value != null) (this.relating ??= new Set()).add(view);
    }
  }

  /** What is read in `el` changed: the texts it is in, as (part of) an
   * inline view, are named again after the batch (`placeInline`). */
  inlineChanged(el) {
    if (!this.inlining) return;
    for (let view = el; view && view !== this.root; view = view.parentNode) {
      if (view._inline) this.inlining.add(view._id);
    }
  }

  /** The texts whose inline views came, moved or changed in the batch: each
   * view goes among the runs in the DOM where it is in the text, which is
   * the order a screen reader reads them in, and its words into the text's
   * name. The core places a view by its frame alone, which finds it here.
   * The views stay and the runs go around them, unless the views themselves
   * changed places: a move may reload a frame or restart an animation. */
  placeInline() {
    const texts = [...this.inlining].map((id) => this.view(id)).filter((el) => el?._inline);
    this.inlining.clear();
    const sel = getSelection();
    const held = sel?.rangeCount && texts.some((el) => el.contains(sel.anchorNode) || el.contains(sel.focusNode))
      ? holdSelection(sel) : null;
    for (const el of texts) {
      const { places } = el._inline;
      this.lineBreaks(el);
      const left = [...el.children].filter((child) => child._id !== undefined && child._frame && !child._dying && !child._removing);
      const views = places.map((place) => {
        const at = left.findIndex(({ _frame: [x, y] }) => place
          ? Math.abs(x - place[0]) < 0.5 && Math.abs(y - place[1]) < 0.5
          // Cut off by a line limit: the core moves it far away.
          : x <= -100000);
        return at < 0 ? null : left.splice(at, 1)[0];
      });
      el._inline.views = views;
      // The views beside each run: after it (0), before it (1) or after its
      // line's break (2).
      const beside = new Map();
      views.forEach((view, i) => {
        if (!view || !places[i]) return;
        const [, , run, side] = places[i];
        if (!beside.has(run)) beside.set(run, [[], [], []]);
        beside.get(run)[side].push(view);
      });
      const order = new Set();
      const add = (nodes) => nodes?.forEach((node) => order.add(node));
      for (const run of el.querySelectorAll(":scope > .nsh-run")) {
        const [after, before, below] = beside.get(run._run) ?? [];
        // The line's break (`lineBreaks`) ends its line, views and all.
        const end = breakAfter(run);
        add(before);
        order.add(run);
        add(after);
        if (end) order.add(end);
        add(below);
      }
      // Those cut off, and those of a text with no words, come last.
      add(views.filter(Boolean));
      const inline = new Set(views);
      const nodes = [...order].reverse();
      let next = null;
      for (const view of nodes) {
        if (!inline.has(view)) continue;
        if (next && !(view.compareDocumentPosition(next) & Node.DOCUMENT_POSITION_FOLLOWING)) this.placeChild(el, view, next);
        next = view;
      }
      // Appended runs stay under a border drawn over them.
      next = el._borderOver && el._border?.parentNode === el ? el._border : null;
      for (const node of nodes) {
        if (!inline.has(node)) this.placeChild(el, node, next);
        next = node;
      }
    }
    held?.();
    // Named once all are placed: a view may hold another such text.
    for (const el of texts) this.nameText(el);
  }

  /** Text view `el` is named by its text, unless the app named it. */
  nameText(el) {
    el._textLabel = textLabel(el);
    if (el._props?.label != null) return;
    if (el._field) this.fieldAria(el, el._field);
    else el.setAttribute("aria-label", el._textLabel);
  }

  /** View `el`'s value no longer describes it (it is gone). */
  dropValue(el) {
    if (el._value == null) return;
    el._value = null;
    this.valued.delete(el);
    el._valueNode?.remove();
    el._valueNode = null;
  }

  /** `el` was placed or added in `parent`: when that is a scroll view's
   * content, its reading order is set again after the batch. */
  readingChanged(parent) {
    if (!READING_ORDER || !parent) return;
    // A sticky cell is in a track among the other cells.
    const host = parent._list ? parent.parentNode : parent;
    if (host && (host._kind === "scroll" || host._screenOrder || host.classList.contains("nsh-layer"))) (this.readingHosts ??= new Set()).add(host);
  }

  /** The browser's selection, and the copy of it, follow the DOM, so the
   * content of the scroll views in selectable view `area` is put there in
   * the order it is on screen (as `orderReading` reads it): a list's
   * recycled cells are not in their rows' order otherwise, and a drag
   * over them selected rows out of order. Done as a selection is about to
   * start (the press `press` in the area, `pointerDown`; select all), not
   * as the content changes: a scroll costs nothing. Only the children out
   * of place move (`placeChild`, which keeps a focused field, and a frame
   * and running animations where the browser has `moveBefore`), and never
   * the one pressed: Firefox starts the selection at the content's start
   * when the cell under the press moved before its `mousedown`. Left as
   * it is: content the selection reaches into (a move of the cell one of
   * its ends is in would cut it), unless that selection is `replaced` by
   * the one starting, a caret there too when the press extends from it
   * (Shift); and content with children that overlap, which paint in the
   * DOM's order (a list's cells never do). */
  orderSelecting(area, replaced = false, press = null) {
    const selection = getSelection();
    const held = !replaced && selection?.rangeCount && (press?.shiftKey || !selection.isCollapsed) ? selection.getRangeAt(0) : null;
    const hosts = [...area.querySelectorAll(".nsh-scroll, .nsh-layer, .nsh-screen-order")];
    if (area.matches(".nsh-scroll, .nsh-screen-order")) hosts.push(area);
    for (const host of hosts) {
      if (held?.intersectsNode(host)) continue;
      const scroll = host._kind === "scroll" || host._screenOrder ? host : host.parentNode;
      const horizontal = scroll?._screenOrder ? scroll._screenOrder === "horizontal" : !!scroll?._horizontal;
      // Each child's start and end along the axis, then across it, and
      // its place among them in the DOM.
      const kids = [];
      for (const child of host.children) {
        if (child._pinned) continue;
        const f = (child._list ? child.firstElementChild : child)?._frame;
        if (!f || (child._id === undefined && !child._list)) continue;
        const at = kids.length;
        kids.push(horizontal ? [f[0], f[0] + f[2], f[1], f[1] + f[3], child, at] : [f[1], f[1] + f[3], f[0], f[0] + f[2], child, at]);
      }
      if (kids.length < 2) continue;
      const after = kids[kids.length - 1][4].nextSibling;
      kids.sort((a, b) => a[0] - b[0] || a[2] - b[2]);
      if (kids.every((k, i) => k[5] === i)) continue;
      // Sorted along the axis, a child overlaps only those that start
      // before it ends.
      const overlap = kids.some((k, i) => {
        for (let j = i + 1; j < kids.length && kids[j][0] < k[1]; j++) {
          if (kids[j][2] < k[3] && k[2] < kids[j][3]) return true;
        }
        return false;
      });
      if (overlap) continue;
      // The most children already in order among themselves stay (the
      // longest increasing run of their places): a scroll moves the cells
      // it recycled, whichever way it went, not the cells around them.
      const stays = new Set();
      const before = [];
      const longest = (from, to, fits) => {
        const ends = [];
        for (let i = from; i < to; i++) {
          if (!fits(kids[i][5])) continue;
          let lo = 0, hi = ends.length;
          while (lo < hi) {
            const mid = (lo + hi) >> 1;
            if (kids[ends[mid]][5] < kids[i][5]) lo = mid + 1;
            else hi = mid;
          }
          before[i] = lo ? ends[lo - 1] : -1;
          ends[lo] = i;
        }
        for (let i = ends.length ? ends[ends.length - 1] : -1; i >= 0; i = before[i]) stays.add(i);
      };
      // The child pressed stays, with the longest runs in order before
      // it and after it.
      const pressed = press ? kids.findIndex((k) => k[4].contains(press.target)) : -1;
      if (pressed < 0) longest(0, kids.length, () => true);
      else {
        // Without `moveBefore`, `placeChild` moves the children around
        // the one the focus is in, the pressed one among them perhaps.
        const active = typeof host.moveBefore === "function" ? null : document.activeElement;
        if (active && kids.some((k, i) => i !== pressed && k[4].contains(active))) continue;
        const at = kids[pressed][5];
        longest(0, pressed, (place) => place < at);
        stays.add(pressed);
        longest(pressed + 1, kids.length, (place) => place > at);
      }
      for (let i = kids.length - 1; i >= 0; i--) {
        if (!stays.has(i)) this.placeChild(host, kids[i][4], i + 1 < kids.length ? kids[i + 1][4] : after);
      }
    }
  }

  /** Whether the primary mouse press `e` in a selectable view makes the
   * browser start a selection in place of the one there is: not with
   * Shift (it extends that one), nor on that selection (the browser keeps
   * it for the press) or on a scroll view's own scroll bar, nor where a
   * press selects nothing (`areaSelects`). */
  replacesSelection(e) {
    if (e.pointerType !== "mouse" || e.shiftKey || !this.areaSelects(e.target)) return false;
    const target = e.target;
    if (target.classList?.contains("nsh-scroll") && (e.offsetX >= target.clientWidth || e.offsetY >= target.clientHeight)) return false;
    const selection = getSelection();
    if (!selection?.rangeCount || selection.isCollapsed) return true;
    const caret = document.caretPositionFromPoint?.(e.clientX, e.clientY);
    const range = caret ? null : document.caretRangeFromPoint?.(e.clientX, e.clientY);
    const [node, offset] = caret ? [caret.offsetNode, caret.offset] : [range?.startContainer, range?.startOffset];
    return !node || !selection.getRangeAt(0).isPointInRange(node, offset);
  }

  /** Tab and screen readers go through a scroll view's content in the
   * order it is on screen, along the scroll axis, then across it, as on
   * the other platforms. A list's recycled cells stay where they were
   * made in the DOM, which is also the order they paint in, so the DOM is
   * not in their rows' order: `reading-order` gives the rows' order
   * without moving them (a move would blur a focused field, restart
   * animations and reload frames inside them). In a selectable view they
   * are moved all the same as a selection starts (`orderSelecting`). */
  orderReading() {
    for (const host of this.readingHosts) {
      const scroll = host._kind === "scroll" || host._screenOrder ? host : host.parentNode;
      const horizontal = scroll?._screenOrder ? scroll._screenOrder === "horizontal" : !!scroll?._horizontal;
      const kids = [];
      for (const child of host.children) {
        const f = (child._list ? child.firstElementChild : child)?._frame;
        if (f && (child._id !== undefined || child._list)) kids.push(horizontal ? [f[0], f[1], child] : [f[1], f[0], child]);
      }
      kids.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
      host.classList.add("nsh-reading");
      // Each child's position along the axis is its order when those are
      // apart by a pixel or more: a cell keeps it while the list scrolls,
      // so only the cells bound to other rows are written again (the rank
      // in the window would shift every cell's by one whenever a row
      // enters or leaves it). Otherwise (a grid's row, positions too
      // close or out of range), the rank.
      const ordered = kids.every(([at], i) => Math.abs(at) < 2e9 && (i === 0 || Math.floor(at) > Math.floor(kids[i - 1][0])));
      kids.forEach(([at, , child], i) => {
        const order = ordered ? Math.floor(at) : i;
        if (child._readingOrder === order) return;
        child._readingOrder = order;
        child.style.readingOrder = String(order);
      });
    }
    this.readingHosts.clear();
  }

  /** The batch is applied: views it removed leave the page, unless they
   * are inside a modal, screen or view that is animating out, which takes
   * them along (an app removes the content with its container, and the
   * content must still show while the container leaves). */
  finishRemovals() {
    const removals = this.removals;
    this.removals = [];
    for (const el of removals) {
      if (!el._removing) continue;
      el._removing = false;
      let up = el.parentNode;
      while (up && up !== this.root && !(up._leaving || up._popping || up._removedFrom || up._dying)) up = up.parentNode;
      if (up && up !== this.root) el._leftWith = up;
      else el.remove();
    }
  }

  view(id) {
    return this.views.get(id);
  }

  op_c([, id, kind]) {
    let el;
    if (kind === "canvas") {
      el = document.createElement("div");
      const canvas = document.createElement("canvas");
      canvas.className = "nsh-fill";
      el.append(canvas);
      el._canvas = canvas;
      el._slots = [];
    } else if (kind === "web") {
      el = document.createElement("div");
      const frame = document.createElement("iframe");
      frame.className = "nsh-fill";
      el.append(frame);
      el._frameEl = frame;
      frame.addEventListener("load", () => this.webLoaded(el));
    } else if (kind === "video") {
      el = document.createElement("div");
      const video = document.createElement("video");
      video.playsInline = true;
      video.className = "nsh-fill";
      el.append(video);
      el._video = video;
      this.wireVideo(el, video);
    } else if (kind === "plugin") {
      el = document.createElement("div");
      const host = document.createElement("div");
      host.className = "nsh-fill";
      el.append(host);
      el._pluginHost = host;
      el._plugin = {
        props: null,
        dirty: false,
        running: false,
        gen: 0,
        player: null,
        bridge: null,
        size: [0, 0],
      };
      (this.pluginViews ??= new Set()).add(el);
    } else {
      el = document.createElement("div");
    }
    el._id = id;
    el._kind = kind;
    el._events = new Set();
    el._animation = {};
    el._frame = null;
    el._clips = kind === "scroll" || kind === "stack" || kind === "image";
    el.className = kind === "scroll" ? "nsh-v nsh-scroll" : "nsh-v";
    if (kind === "image") {
      const img = document.createElement("img");
      img.draggable = false;
      // Hidden until its source loads (and while empty or failed): no browser
      // loading frame or broken-image icon.
      img.className = "nsh-fill nsh-fit-cover nsh-hidden";
      img.addEventListener("load", () => this.imageLoaded(el, img));
      img.addEventListener("error", () => this.imageFailed(el));
      el.append(img);
      el._img = img;
      el._loaded = false;
      el.classList.add("nsh-clip");
    }
    if (kind === "scroll") {
      (this.scrolls ??= new Set()).add(el);
      el._spacer = document.createElement("div");
      el._spacer.className = "nsh-spacer";
      el.append(el._spacer);
      el._applied = 0;
      el.addEventListener("scroll", () => this.scrolled(el), { passive: true });
      el.addEventListener("scrollend", () => this.scrollEnded(el));
      // The user takes over a scroll animation of the core's.
      const takeOver = () => this.endScrollAnimation(el, false);
      for (const type of ["wheel", "pointerdown", "touchstart", "keydown"]) el.addEventListener(type, takeOver, { passive: true });
    }
    if (kind === "screen") el.classList.add("nsh-screen");
    if (kind === "modal") el.classList.add("nsh-modal");
    if (kind === "stack" || kind === "plugin") el.classList.add("nsh-clip");
    if (this.layoutAnimation?.create) this.appearing.push([el, this.layoutAnimation.create]);
    this.views.set(id, el);
  }

  op_i([, parentId, childId, beforeId]) {
    const parent = this.view(parentId);
    const child = this.view(childId);
    if (!parent || !child) return;
    if (child._kind === "modal") {
      child._host = parent;
      this.goneModals?.delete(child);
      this.present(child);
      return;
    }
    const before = beforeId == null ? null : this.view(beforeId);
    if (child._kind === "header") {
      child._headerParent = parent;
      return;
    }
    // Back before its removal finished animating.
    if (child._dying) this.revive(child);
    child._removedFrom = null;
    child._removing = false;
    child._leftWith = null;
    const host = parent._layer ?? parent;
    // Appended children stay under a border drawn over them.
    const last = host._borderOver && host._border?.parentNode === host ? host._border : null;
    const wasOff = this.keysOff(child);
    this.placeChild(host, child, before && before.parentNode === host ? before : last);
    if (parent._mirrored) this.placeFrame(child);
    // Into or out of a disabled view: its stops follow (`keysOff`).
    if (wasOff !== this.keysOff(child)) this.keysOffChanged(child, true);
    this.contentChanged(child);
    if (this.leftPlaying?.size) this.videosBack(child);
    this.showHosted(child);
    this.readingChanged(host);
    if (parent._inline) this.inlining.add(parent._id);
    if (parent._kind === "stack") {
      this.changedStacks.add(parent);
      this.stackChanged(parent, child);
    }
  }

  /** `<Video>`s the browser paused as they left the document, back with
   * `el`: those the app has not paused since play on. */
  videosBack(el) {
    for (const v of this.leftPlaying) {
      if (!el.contains(v)) continue;
      this.leftPlaying.delete(v);
      if (v._paused === false && v._src && v._video.paused && v.isConnected) this.playVideo(v, v._video);
    }
  }

  /// Puts `child` before `ref` in `host`. Moving an already-connected view
  /// (a `zIndex` / `sharedElement` restack, or `sharedBounds` reparenting its
  /// fading view) uses atomic `moveBefore` when available so iframes do not
  /// reload and focus, scroll offsets, and animations stay intact. Without
  /// `moveBefore`, a same-parent restack preserves focus first (never moving
  /// whichever side holds `document.activeElement`), and otherwise spares an
  /// iframe inside `child` by moving its siblings when none of them hold
  /// focus or an iframe.
  placeChild(host, child, ref) {
    ref ??= null;
    if (child.parentNode === host && (child === ref || child.nextSibling === ref)) return;
    if (
      typeof host.moveBefore === "function"
      && child.isConnected
      && host.isConnected
      && child.getRootNode?.() === host.getRootNode?.()
    ) {
      host.moveBefore(child, ref);
      return;
    }
    if (child.parentNode !== host) {
      host.insertBefore(child, ref);
      return;
    }
    const active = typeof document !== "undefined" ? document.activeElement : null;
    const hasFocus = (el) => !!active && active !== document.body && el.contains(active);
    const hasFrame = (el) => el._kind === "web" || !!el.querySelector?.("iframe");
    const keepFocus = hasFocus(child);
    const keepFrame = !keepFocus && hasFrame(child);
    if (!keepFocus && !keepFrame) {
      host.insertBefore(child, ref);
      return;
    }
    const moved = [];
    let forward = ref === null;
    if (!forward) {
      for (let n = child.nextSibling; n; n = n.nextSibling) {
        if (n === ref) { forward = true; break; }
      }
    }
    if (forward) {
      for (let n = child.nextSibling; n && n !== ref; n = n.nextSibling) moved.push(n);
    } else {
      for (let n = ref; n && n !== child; n = n.nextSibling) moved.push(n);
    }
    if (keepFrame && moved.some((n) => hasFocus(n) || hasFrame(n))) {
      host.insertBefore(child, ref);
      return;
    }
    if (forward) {
      for (const n of moved) host.insertBefore(n, child);
    } else {
      const anchor = child.nextSibling;
      for (const n of moved) host.insertBefore(n, anchor);
    }
  }

  op_r([, id]) {
    const el = this.view(id);
    if (!el) return;
    this.teardownPluginsInSubtree(el);
    this.cancelAuxIn(el);
    this.cancelImeIn(el);
    this.hideHosted(el);
    if (el._kind === "modal") {
      this.goneModals?.delete(el);
      this.dismiss(el);
      return;
    }
    this.contentChanged(el);
    const parent = el.parentNode;
    const focused = el.contains(document.activeElement);
    this.detach(el, parent);
    if (parent?._kind === "stack") this.stackChanged(parent);
    this.screenGone(el, focused);
  }

  /** Modals presented from inside `el`, which leaves the tree, go with it:
   * they are the root's children, out of `el`'s subtree, and the browser's
   * graph deletes them only once their nodes are collected. */
  hideHosted(el) {
    for (const modal of [...this.root.children]) {
      const host = modal._host;
      if (modal._kind !== "modal" || modal._leaving || !host || (host !== el && !el.contains(host))) continue;
      (this.goneModals ??= new Set()).add(modal);
      this.dismiss(modal, true);
      this.hideHosted(modal);
    }
  }

  /** `el` is back in the tree: the modals that went with it come back. */
  showHosted(el) {
    if (!this.goneModals?.size) return;
    for (const modal of this.goneModals) {
      const host = modal._host;
      if ((host !== el && !el.contains(host)) || !this.root.contains(host) || this.leavingTree(host)) continue;
      this.goneModals.delete(modal);
      this.present(modal);
      this.showHosted(modal);
    }
  }

  /** `el` or a view around it left the tree but is still on the page: removed
   * by this batch (until `finishRemovals`), animating out or a popped screen.
   * An insert above it must not bring back the modals that went with it. */
  leavingTree(el) {
    for (let up = el; up && up !== this.root; up = up.parentNode) {
      if (up._removing || up._dying || up._removedFrom || up._leaving || up._popping) return true;
    }
    return false;
  }

  /** Takes `el` out of `parent`: a screen once its stack is reconciled
   * (it may animate out), a view animating its removal when it ends. */
  detach(el, parent) {
    if (el._dying || el._removedFrom) return;
    if (el._kind === "screen" && parent?._kind === "stack") {
      el._removedFrom = parent;
      this.changedStacks.add(parent);
    } else if (this.layoutAnimation?.delete && parent && !this.navigated(el, parent)) {
      const entry = [el, this.layoutAnimation.delete];
      el._dying = entry;
      el.style.pointerEvents = "none";
      this.disappearing.push(entry);
    } else {
      el._removing = true;
      this.removals.push(el);
    }
  }

  op_d([, id]) {
    const el = this.view(id);
    if (!el) return;
    this.teardownPluginsInSubtree(el);
    this.pluginViews?.delete(el);
    this.cancelAuxIn(el);
    this.cancelImeIn(el);
    this.views.delete(id);
    this.mouseTracked.delete(id);
    this.wheelTracked.delete(id);
    if (el._kind === "scroll") this.scrolls?.delete(el);
    if (el._shader) this.dropShader(el);
    if (el._canvas) {
      this.drawQueue?.delete(el);
      this.cancelStill(el);
    }
    this.dropGpu(el, id);
    this.dropComponent(el);
    this.dropValue(el);
    this.contentChanged(el);
    if (el._video) {
      this.cancelFrameCapture(el);
      this.leftPlaying?.delete(el);
      // A removed media element keeps playing until it is collected.
      clearInterval(el._progressTimer);
      el._video.pause();
      el._video.removeAttribute("src");
      el._video.load();
    }
    if (el._kind === "modal") {
      this.goneModals?.delete(el);
      this.dismiss(el);
      return;
    }
    const parent = el.parentNode;
    const focused = el.contains(document.activeElement);
    this.detach(el, parent);
    if (parent?._kind === "stack") this.stackChanged(parent);
    this.screenGone(el, focused);
  }

  /** A screen left its stack: the focus goes back to what had it when the
   * screen was pushed, unless it moved elsewhere meanwhile. */
  screenGone(el, focused) {
    const restore = el._restoreFocus;
    el._restoreFocus = null;
    const focus = document.activeElement;
    if (restore?.isConnected && (focused || !focus || focus === document.body)) restore.focus({ preventScroll: true });
  }

  op_f([, id, x, y, w, h]) {
    const el = this.view(id);
    // Where a modal sits, and its size, are the platform's (a sheet is a
    // card inside the root): the core lays it out at the size reported.
    if (!el || el._kind === "modal") return;
    // A view that had a frame moves from where it shows (a running
    // animation's frame); a new one's first frame does not animate, nor
    // does a sticky cell's (the browser keeps it in its track).
    const update = this.layoutAnimation?.update;
    // It takes the place of a view on its way (`op_ff`): it starts where that
    // one shows, and its next frame moves on from there.
    const carried = this.carried?.get(id);
    if (carried?.by) {
      const { by } = carried;
      [x, y, w, h] = [x + by[0], y + by[1], Math.max(0, w + by[2]), Math.max(0, h + by[3])];
      carried.by = null;
    } else if (carried) this.carried.delete(id);
    const from = update && el._frame && !el._track && !this.navigated(el, el.parentNode) ? this.shownFrame(el) : null;
    // What `op_fc` said holds for this frame alone.
    const content = this.frameContent?.[0] === id ? this.frameContent : null;
    if (content) this.frameContent = null;
    const speeds = from && (carried ? carried.speeds(update) : this.frameSpeeds(el, update));
    el._frameAnimation?.cancel();
    el._frameAnimation = null;
    this.endContent(el);
    const resized = !el._frame || el._frame[2] !== w || el._frame[3] !== h;
    // A stack laid out at no size (`display: none`: a tab not selected) or
    // at one again changes whether it shows (`stackShown`).
    const emptied = el._kind === "stack" && el._frame && !(el._frame[2] > 0 && el._frame[3] > 0) !== !(w > 0 && h > 0);
    const seen = this.seenByKeys(el);
    if (resized && el._mirrored) this.mirrorChanges(el);
    el._frame = [x, y, w, h];
    if (resized && el._kind === "scroll") {
      this.scrollFits(el);
      this.snapMarkers(el);
      this.fadeEdges(el);
    }
    // No size: nothing of its own shows (`.nsh-empty`).
    el.classList.toggle("nsh-empty", !(w > 0 && h > 0));
    if (emptied) this.syncHistorySoon();
    if (seen !== this.seenByKeys(el)) {
      if (el._pressable || el._props?.focusable || el.matches?.(NATIVE_STOPS)) this.updateFocusable(el);
      if (el._field) this.fieldStop(el);
      if (el._links) this.linkStops(el);
    }
    this.placeFrame(el);
    if (resized && el._clips) this.placeNestedBars(el);
    this.readingChanged(el.parentNode);
    if (el.parentNode?._inline) this.inlining.add(el.parentNode._id);
    if (resized && el._corners) this.placeCorners(el);
    if (from && from.some((v, i) => v !== el._frame[i])) {
      const box = (f) => ({ left: this.leftOf(el, f), top: `${f[1]}px`, width: `${f[2]}px`, height: `${f[3]}px` });
      // One curve for all its numbers, unless they go on at speeds of their own.
      const speed = speeds && commonSpeed(from, el._frame, speeds);
      const frames = speeds && speed === null ? this.springFrames(from, el._frame, speeds, update) : [from, el._frame];
      const t = speeds ? { ...update, easing: speed === null ? "linear" : springEasing(update.spring, update.duration, speed) } : update;
      const a = this.animateLayout(el, frames.map(box), t);
      // The next frame comes one after the last, not at its start.
      if (speeds) a.startTime = document.timeline.currentTime;
      a._motion = { from, to: el._frame, speeds, t: update };
      a.onfinish = () => {
        if (el._frameAnimation !== a) return;
        el._frameAnimation = null;
        this.endContent(el);
      };
      el._frameAnimation = a;
      if (content) this.followContent(el, content, frames, t, a.startTime);
    }
    // A canvas moved keeps its pixels (rows of a table move every scroll).
    if (el._kind === "canvas" && resized) this.drawSoon(el);
    if (el._kind === "plugin" && resized && el._plugin) {
      el._plugin.size = [w, h];
      el._plugin.bridge?.sendControl({ type: "resize", width: w, height: h });
      el._plugin.player?.resized(w, h);
    }
    if (el._shader) this.shaderDirty(el);
    if (el._kind === "stack") for (const screen of el.children) if (screen._kind === "screen") this.reportRoot(screen, w, h, this.screenInsets(screen));
  }

  placeFrame(el) {
    if (el === this.root && this.frameSession) return;
    const f = el._frame;
    if (!f) return;
    if (el._track) {
      this.placeTrack(el);
      return;
    }
    const s = el.style;
    s.left = this.leftOf(el, f);
    s.top = `${f[1]}px`;
    s.width = `${f[2]}px`;
    s.height = `${f[3]}px`;
  }

  /** A class from the engine: a view's own rules are the player's. */
  styleClass(name) {
    return name && name.charCodeAt(0) === 105 ? this.classPrefix + name : name;
  }

  op_css([, name, text]) {
    const own = name.charCodeAt(0) === 105;
    const key = own ? this.classPrefix + name : name;
    defineClass(key, text, own);
    // Defined again after its release, before a sweep deleted it.
    CLASSES.unused.delete(key);
    if (!own) CLASSES.holds.set(key, (CLASSES.holds.get(key) ?? 0) + 1);
    this.heldClasses.add(key);
  }

  /** Classes the engine no longer uses, after the batch's items: its
   * deleted views' own rules, and shared classes none of its views has.
   * Their rules go in a later sweep (`sweepClasses`). */
  op_uncss([, ...names]) {
    for (const name of names) this.releaseClass(this.styleClass(name));
  }

  /** Releases `key` (a class name as the sheets have it) for this player. */
  releaseClass(key) {
    if (!this.heldClasses.delete(key)) return;
    if (key.startsWith(this.classPrefix)) {
      if (CLASSES.rules.has(key)) CLASSES.unused.add(key);
      return;
    }
    // Another player's engine may still have it.
    const holds = (CLASSES.holds.get(key) ?? 1) - 1;
    if (holds > 0) {
      CLASSES.holds.set(key, holds);
      return;
    }
    CLASSES.holds.delete(key);
    if (CLASSES.rules.has(key) && !CLASSES.pinned.has(key)) CLASSES.unused.add(key);
  }

  /** Releases every class this player's engine holds: the engine forgets
   * them as it stops (`nsh_stop`), and the next app defines what it uses. */
  releaseClasses() {
    for (const key of [...this.heldClasses]) this.releaseClass(key);
  }

  /** Visual style: its class replaces the previous one; the frame,
   * style transform, and animated properties are inline. */
  op_s([, id, css, border, tint, transform, ...corners]) {
    const el = this.view(id);
    if (!el) return;
    const name = this.styleClass(css);
    // Styled twice in one batch, the second time with a transition (a
    // shared element's corners, a `sharedBounds` view fading in): the
    // first style is where the transition starts, so the browser takes it
    // in before the second replaces it, as it would one batch apart.
    if (el._styledIn === this.batchCount && name !== el._class && el.isConnected) {
      const t = CLASSES.rules.get(name)?.style.transitionProperty;
      if (t && t !== "none") void getComputedStyle(el).opacity;
    }
    el._styledIn = this.batchCount;
    // A view's first style does not transition.
    if (el._class) this.springs(el, name);
    swapClass(el, "_class", name);
    this.updateAsleep(el);
    if (el._screen) this.screenFill(el);
    const nextTransform = transform || "";
    if (nextTransform !== (el._transform || "")) {
      el._transform = nextTransform;
      if (!el._animation.transform && !el._transientTransform) el.style.transform = nextTransform;
    }
    if (CORNER_SHAPE) {
      // Marks the views a clipping `corner-shape` ancestor must not hide (`.nsh-curve-clip`).
      const backdrop = CLASSES.rules.get(el._class)?.style.backdropFilter;
      el.classList.toggle("nsh-backdrop", !!backdrop && backdrop !== "none");
    }
    const overflow = CLASSES.rules.get(el._class)?.style.overflow;
    el._clips = !!(overflow && overflow !== "visible") || el._kind === "scroll" || el._kind === "stack" || el._kind === "image";
    const framed = !!el._border;
    if (border) {
      if (!el._border) el._border = document.createElement("div");
      el._border.className = `nsh-border ${this.styleClass(border)}`;
      el._border._cornerClass = null;
      if (el._animation["border-color"]) el._border.style.borderColor = el._animation["border-color"];
      // As on iOS and macOS: a view that does not clip has its border under
      // its child views (a label on an outlined field covers it), over its
      // own fills (a shader, text runs); a clipping one (a rounded card with
      // a full-bleed image) has it over its children, as a layer border.
      el._borderOver = el._clips || el.classList.contains("nsh-clip");
      let next = null;
      if (!el._borderOver) {
        next = el.firstChild;
        while (next && (next === el._border || next._kind === undefined)) next = next.nextSibling;
      }
      if (el._border.nextSibling !== next || el._border.parentNode !== el) el.insertBefore(el._border, next);
    } else if (el._border) {
      el._border.remove();
      el._border = null;
    }
    this.placeInset(el, border && this.styleClass(border), framed && el.isConnected);
    el._corners = corners.length ? corners : null;
    this.placeCorners(el);
    if (el._kind === "image") {
      el._tint = tint;
      this.applyTint(el);
    }
  }

  /** The inset shadows of `el`, whose border has class `border`: under
   * its children, a border drawn over them or not. A scroll view would
   * scroll the box away, so its own element draws them, under the border.
   * With a transition of the shadow, the box stays for it as the shadow
   * goes, and one made for a border already shown (`framed`) starts it. */
  placeInset(el, border, framed) {
    const style = border ? CLASSES.rules.get(border)?.style : null;
    const shadow = style?.boxShadow;
    if (!shadow && !el._inset && !el._insetClass) return;
    if (el._kind === "scroll") {
      const outer = CLASSES.rules.get(el._class)?.style.boxShadow;
      swapClass(el, "_insetClass", shadow ? cssClass(`box-shadow:${outer ? `${outer},` : ""}${shadow};`, 3) : null);
      return;
    }
    const fades = !!style?.transitionProperty?.includes("box-shadow");
    if (shadow || (el._inset && fades)) {
      const made = !el._inset;
      if (made) el._inset = document.createElement("div");
      el._inset.className = `nsh-inset ${border}`;
      el._inset._cornerClass = null;
      if (el._inset.parentNode !== el) el.insertBefore(el._inset, el.firstChild);
      if (made && framed && fades) {
        el._inset.style.boxShadow = "none";
        void getComputedStyle(el._inset).boxShadow;
        el._inset.style.boxShadow = "";
      }
    } else if (el._inset) {
      el._inset.remove();
      el._inset = null;
    }
  }

  /**
   * `borderCurve: "continuous"` as CSS `corner-shape`, which shapes the view's
   * border, shadows, clip and backdrop too. Corners reach as far along the
   * edges as iOS's, and pass where circular corners of the radius do on the
   * diagonal, so a radius looks as round as on the native backends. Without
   * room to reach that far they stay circular, so a pill stays a pill, as
   * `nsh-platform-macos`'s; so do browsers without `corner-shape`.
   *
   * Chromium (verified in 156) shows no backdrop filter, or one without its
   * mask, inside a view that clips with `corner-shape` corners. A clipping
   * view (`nsh-curve-clip`) falls back to circular corners of the radius
   * (`--nsh-round`) while a backdrop-filtered view (`nsh-backdrop`, `op_s`)
   * is inside it.
   */
  placeCorners(el) {
    const r = el._corners;
    const f = el._frame;
    const fits = CORNER_SHAPE && r && f && Math.max(...r) * CONTINUOUS_REACH <= Math.min(f[2], f[3]) / 2;
    const name = fits
      ? cssClass(
          `border-radius:${r.map((v) => `${v * CONTINUOUS_REACH}px`).join(" ")};corner-shape:superellipse(${CONTINUOUS_SUPERELLIPSE});--nsh-round:${r.map((v) => `${v}px`).join(" ")};`,
          3,
        )
      : null;
    swapClass(el, "_cornerClass", name);
    if (CORNER_SHAPE) {
      const overflow = fits ? CLASSES.rules.get(el._class)?.style.overflow : "";
      const clips = fits && ((overflow && overflow !== "visible") || el.classList.contains("nsh-scroll") || el.classList.contains("nsh-clip"));
      el.classList.toggle("nsh-curve-clip", !!clips);
    }
    if (el._border) swapClass(el._border, "_cornerClass", name);
    if (el._inset) swapClass(el._inset, "_cornerClass", name);
  }

  /**
   * A view's bound opacity and transform, sampled by the animator from
   * frame time `start` for `ms` (#6333): played as a Web Animation, which
   * the compositor keeps moving while the main thread is held. The inline
   * values `op_a` writes stay underneath it. `ms` 0 cancels it.
   */
  op_w([, id, start, ms, keyframes]) {
    const el = this.view(id);
    if (!el) return;
    el._handoff?.cancel();
    el._handoff = null;
    // A screen or modal motion moving the view's transform inline
    // (`setTransientTransform`) is not overridden.
    if (!ms || !keyframes || !el.animate || el._transientTransform) return;
    const a = el.animate(keyframes, { duration: ms, fill: "none" });
    // Aligned with the frame the samples start at, not the next one. When a
    // task held the frame, `start` can be later than the timeline's time;
    // starting there keeps the animation in step with the graph (the inline
    // values show until then) instead of running ahead of it (#6419).
    if (start > 0) a.startTime = start;
    a.onfinish = () => {
      if (el._handoff === a) el._handoff = null;
      a.cancel();
    };
    el._handoff = a;
  }

  op_a([, id, prop, value]) {
    const el = this.view(id);
    if (!el) return;
    // A view that left the page keeps its bindings until its node is
    // collected (`op_d`), which may be long after: a view mounted and
    // removed again and again (a looping pulse inside a condition) would
    // have every batch write many views no one sees. One that was on the
    // page and is off it now is skipped; it is written again with the
    // batch that inserts it again (every batch writes every bound value,
    // after its inserts). One never on the page yet is written, so it
    // shows its values once it is; one animating out is still on it.
    if (el.isConnected) el._onPage = true;
    else if (el._onPage) return;
    if (prop.startsWith("canvas:") && el._shader) {
      this.shaderSlot(el, Number(prop.slice(7)), value);
      return;
    }
    if (prop.startsWith("canvas:")) {
      const slot = Number(prop.slice(7));
      const v = isNaN(Number(value)) ? value : Number(value);
      // The animator sends every bound value with each batch: a value
      // that stayed draws nothing again. Only a canvas view creates
      // `_slots`: a shader view whose shader has not mounted yet (a lazily
      // loaded `feature:shader`, #6235) keeps them until `op_sh` writes
      // them, instead of throwing out of the batch.
      const slots = (el._slots ??= []);
      if (slots[slot] === v) return;
      slots[slot] = v;
      this.drawSoon(el);
      return;
    }
    if (prop === "sticky-offset") {
      // A sticky cell sticks this much further in (an animated offset).
      const offset = Number(value);
      if (el._stickyOffset === offset) return;
      el._stickyOffset = offset;
      if (el._track) this.placeTrack(el);
      return;
    }
    // The animator sends every bound value with each batch. Compared with
    // what the view shows, not what was last sent: navigation and modals'
    // motions write a view's transform and opacity too.
    if (prop === "transform" && value === "") {
      el._animation[prop] = "";
      if (!el._transientTransform) {
        const base = el._transform || "";
        if (el.style.transform !== base) el.style.transform = base;
      }
      return;
    }
    const shown = prop === "border-color" || prop === "color" ? el._animation[prop] : el.style.getPropertyValue(prop);
    if (shown === value) return;
    el._animation[prop] = value;
    if (prop === "opacity") this.updateAsleep(el);
    if (prop === "border-color") {
      // Borders are drawn by an overlay.
      if (el._border) el._border.style.borderColor = value;
      return;
    }
    if (prop === "color") {
      // Each run has its own color.
      for (const span of el.querySelectorAll(":scope > .nsh-run")) span.style.color = value;
      return;
    }
    el.style.setProperty(prop, value);
  }

  op_t([, id, cx, cy, , , runs, styles, selectable, selection, color, backgrounds, links, copies, label, views]) {
    const el = this.view(id);
    if (!el) return;
    // What its attachments copy as (`copyText`): `[offset, text, run,
    // before]`, by where the copy puts them among the runs.
    el._copyTexts = copies?.length ? copies : null;
    if (el._textColor && color && color !== el._textColor) this.springs(el, el._class);
    setTextColor(el, color ?? null);
    if (!this.updateRuns(el, cx, cy, runs, styles, backgrounds, links)) this.replaceRuns(el, cx, cy, runs, styles, backgrounds, links);
    el.classList.toggle("nsh-selectable", !!selectable);
    el.classList.toggle("nsh-autoselect", selectable == null);
    el.classList.toggle("nsh-noselect", selectable === false);
    // Its `--nsh-selection`.
    swapClass(el, "_selection", this.styleClass(selection));
    // Named by all of it (`label`, sent when a line limit cut it), not by
    // the lines left and their `…`. With inline views (`views`: where they
    // are) `label` is the words around them: theirs join it as the batch
    // ends, when they are in it (`placeInline`).
    el._inline = views ? { words: label, places: views, views: el._inline?.views ?? [] } : null;
    if (views) (this.inlining ??= new Set()).add(id);
    else el._textLabel = label ?? runs.map((r) => r[2] + (r[6] ?? "")).join("").trimEnd();
    this.nameText(el);
    this.contentChanged(el);
  }

  /**
   * A text of plain runs that had plain runs (a cell's new value, a
   * counter, an answer streamed in): its spans take the new texts and
   * places in place, and only the runs it gained or lost are made or
   * removed, so a text that changes often remakes no nodes for the lines
   * that stayed. False when the runs cannot be updated so (backgrounds,
   * links, runs of parts).
   */
  updateRuns(el, cx, cy, runs, styles, backgrounds, links) {
    if (backgrounds?.length || links?.length || !runs.length) return false;
    const spans = [];
    for (const child of el.children) {
      if (child.classList.contains("nsh-run-bg")) return false;
      if (child.classList.contains("nsh-run")) spans.push(child);
    }
    if (!spans.length) return false;
    for (let i = 0; i < runs.length; i++) {
      const [, , text, , , parts] = runs[i];
      if (parts || !text) return false;
      if (i >= spans.length) continue;
      const node = spans[i].firstChild;
      // Only a span holding one text node, as `fillRun` leaves plain text.
      if (!node || node.nodeType !== 3 || node.nextSibling) return false;
    }
    // The runs it lost go; those it gained follow the last span kept (past
    // its line's break, which `lineBreaks` keeps).
    for (const span of spans.splice(runs.length)) span.remove();
    let before = spans[spans.length - 1]?.nextSibling;
    if (before?.nodeType === 3) before = before.nextSibling;
    while (spans.length < runs.length) {
      const span = document.createElement("span");
      span.append(document.createTextNode(""));
      if (el._animation.color) span.style.color = el._animation.color;
      el.insertBefore(span, before ?? null);
      spans.push(span);
    }
    runs.forEach(([x, y, text, style, start, , after, height, rtl, spread, join], i) => {
      const span = spans[i];
      const name = this.styleClass(styles[style]);
      const className = (name ? `nsh-run ${name}` : "nsh-run") + (rtl ? " nsh-rtl" : "");
      if (span.className !== className) span.className = className;
      span._styleClass = name || null;
      this.placeRun(span, name, cx + x, cy + y, height, spread);
      span._join = join || 0;
      const drawn = ((join & 1) ? "\u200d" : "") + text + ((join & 2) ? "\u200d" : "");
      if (span.firstChild.data !== drawn) span.firstChild.data = drawn;
      span._start = start;
      span._run = i;
      if (after) span._after = after;
      else delete span._after;
    });
    this.lineBreaks(el);
    return true;
  }

  /**
   * The characters a line broke at (`after`: the space a soft break ate,
   * a hard break's newline) as text between the runs' spans, so the
   * text's `textContent` reads as it was written ("it now brings", never
   * "it nowbrings"): what search engines and the page's markup see. They
   * are whitespace beside absolutely placed spans, which collapses: nothing
   * shows of them.
   */
  lineBreaks(el) {
    // A break already in its place stays: a text that changes often (an
    // answer streamed in) moves no nodes for the lines it did not change.
    const spans = [...el.querySelectorAll(":scope > .nsh-run")];
    const kept = new Map();
    for (const span of spans) {
      const node = breakAfter(span);
      if (node && node.data === span._after) kept.set(span, node);
    }
    const nodes = new Set(kept.values());
    for (const node of [...el.childNodes]) if (node.nodeType === 3 && !nodes.has(node)) node.remove();
    for (const span of spans) if (span._after && !kept.has(span)) span.after(span._after);
  }

  /** The runs of a text made again: its spans and their backgrounds. */
  replaceRuns(el, cx, cy, runs, styles, backgrounds, links) {
    const frag = document.createDocumentFragment();
    // Span backgrounds, behind the runs: one box per span and line.
    for (const [x, y, w, h, r, color] of backgrounds ?? []) {
      const box = document.createElement("div");
      box.className = "nsh-run-bg";
      box.style.cssText = `left:${cx + x}px;top:${cy + y}px;width:${w}px;height:${h}px;` +
        `border-radius:${r}px;background:${color}`;
      frag.append(box);
    }
    // Nested texts that take presses: `[node, events, stop, href?]`, which
    // runs name (`stop`: a stop of Tab, `TextLink::focus_stop`); one that
    // goes somewhere a browser opens is drawn as an `a`.
    const spans = (links ?? []).map(([node, events, stop, href]) => ({
      node,
      events: new Set(events),
      stop: !!stop,
      address: this.textLinkAddress(href),
    }));
    // A link with the focus keeps it as its text is drawn again (a style
    // of its `focus:` state, new characters): its new element takes it.
    const active = document.activeElement;
    const focused = active?._link && el.contains(active) ? active._link.node : null;
    runs.forEach(([x, y, text, style, start, parts, after, height, rtl, spread, join], i) => {
      const span = document.createElement("span");
      const name = this.styleClass(styles[style]);
      span.className = (name ? `nsh-run ${name}` : "nsh-run") + (rtl ? " nsh-rtl" : "");
      span._styleClass = name || null;
      this.placeRun(span, name, cx + x, cy + y, height, spread);
      fillRun(span, text, parts, spans, join);
      // Where its characters are in the text (UTF-16, as JS strings).
      span._start = start;
      // Which run it is (attachments' copy texts name it).
      span._run = i;
      // The line's break, for copying (`copy`).
      if (after) span._after = after;
      if (el._animation.color) span.style.color = el._animation.color;
      frag.append(span);
    });
    if (!runs.length && el._copyTexts) {
      // Placeholder run so `.nsh-run` selection walks visit attachment-only
      // selectable texts (such as display formula blocks) in DOM order.
      const span = document.createElement("span");
      span.className = "nsh-run";
      span._start = 0;
      span._run = 0;
      span._copyOnly = true;
      frag.append(span);
    }
    el._relinking = true;
    try {
      for (const span of [...el.querySelectorAll(":scope > .nsh-run, :scope > .nsh-run-bg")]) span.remove();
      el.insertBefore(frag, firstOver(el));
      el._links = spans.length ? spans : null;
      this.linkStops(el);
      const part = focused === null ? null : spans.find((l) => l.node === focused && l.parts?.[0]?.tabIndex === 0)?.parts[0];
      part?.focus({ preventScroll: true });
    } finally {
      el._relinking = false;
    }
    // The keyboard focus left with a link that is gone or no stop now.
    const now = document.activeElement;
    if (el._focusedLink != null && !(now?._link?.node === el._focusedLink && el.contains(now))) this.linkFocus(el, null);
    else this.linkRing(el);
    this.lineBreaks(el);
    if (spans.some((l) => l.stop) && !el._linkFocusListeners) this.installLinkFocus(el);
    if (!el._linkHoverListeners && spans.some((l) => l.events.has("onMouseEnter") || l.events.has("onMouseLeave"))) {
      this.installLinkHover(el);
    }
  }

  /**
   * The mouse over the links of text `el` (the `_link` of the run spans
   * under it): a link listening hears `onMouseEnter` when the mouse comes
   * over its characters (on any of its lines) and `onMouseLeave` when it
   * leaves them, as the other desktops report a link's hover (the core
   * shows a link's hint, its URL, by them). Installed once per text; the
   * listeners read the spans the runs have now.
   */
  installLinkHover(el) {
    el._linkHoverListeners = true;
    const follow = (e) => {
      if (e.pointerType !== "mouse") return;
      const link = e.type === "pointerleave" ? null : (e.target?._link ?? null);
      const old = el._linkHover;
      if ((old?.node ?? null) === (link?.node ?? null)) {
        // Moving on the same link: a hint waiting on it follows the
        // pointer, to show below where it rests.
        if (e.type === "pointermove" && link?.events.has("onMouseEnter")) {
          this.event(link.node, "onMouseMove", this.mouseEvent(el, e, true));
        }
        return;
      }
      el._linkHover = link;
      if (old?.events.has("onMouseLeave")) this.event(old.node, "onMouseLeave", this.mouseEvent(el, e, true));
      if (link?.events.has("onMouseEnter")) this.event(link.node, "onMouseEnter", this.mouseEvent(el, e, true));
    };
    el.addEventListener("pointerover", follow);
    el.addEventListener("pointermove", follow);
    el.addEventListener("pointerleave", follow);
  }

  /**
   * The stops of Tab among the links of text `el` (`TextLink::focus_stop`),
   * as the core and the other platforms have them: a link that takes
   * presses comes after its text, in text order, its first element the
   * stop (a link over two lines is one stop). Not while the text is out of
   * the keyboard's reach (`seenByKeys`), disabled or hidden.
   */
  linkStops(el) {
    const p = el._props;
    const reach = this.seenByKeys(el) && !this.keysOff(el) && !p?.hidden;
    for (const link of el._links ?? []) {
      const stop = reach && link.stop && PRESS_EVENTS.some((e) => link.events.has(e));
      link.parts?.forEach((part, i) => {
        if (stop && i === 0) part.tabIndex = 0;
        // An `a` is a stop of its own unless told otherwise.
        else if (part.localName === "a") part.tabIndex = -1;
        else part.removeAttribute("tabindex");
      });
      if (!stop && document.activeElement?._link === link) document.activeElement.blur();
    }
  }

  /**
   * The keyboard focus on the links of text `el`, as on its stops of Tab
   * (`installFocus`): a link the keyboard (or `focus()`) focused is
   * `focus:` and hears `onFocus`, then `onBlur` as the focus leaves it,
   * and shows the focus ring over all its characters (`linkRing`). A link
   * has no view to hold its states: it is focused or not.
   */
  installLinkFocus(el) {
    el._linkFocusListeners = true;
    el.addEventListener("focusin", (e) => {
      const link = e.target._link;
      if (el._relinking || !link?.stop) return;
      if (!this.linkFocusCall && !e.target.matches(":focus-visible")) return;
      this.linkFocus(el, link.node);
    });
    el.addEventListener("focusout", (e) => {
      if (el._relinking || !e.target._link) return;
      this.linkFocus(el, null);
    });
  }

  /** Link `node` of text `el` takes the keyboard focus (`null`: none of
   * its links has it). */
  linkFocus(el, node) {
    const old = el._focusedLink ?? null;
    if (old === node) return;
    el._focusedLink = node;
    this.linkRing(el);
    if (old !== null) this.call((w) => w.nsh_states(old, 0));
    if (node !== null) this.call((w) => w.nsh_states(node, FOCUSED));
    if (old !== null) this.event(old, "onBlur");
    if (node !== null) this.event(node, "onFocus");
  }

  /** The focus ring on the elements of text `el`'s focused link. */
  linkRing(el) {
    for (const link of el._links ?? []) {
      for (const part of link.parts ?? []) part.classList.toggle("nsh-link-focus", link.node === el._focusedLink);
    }
  }

  /** `focus()` on link `node` of a text: its stop takes the keyboard
   * focus, as a view's does (`focusPressable`). */
  focusLink(node) {
    for (const part of this.root.querySelectorAll(".nsh-link")) {
      if (part._link.node !== node || part.tabIndex !== 0) continue;
      const text = this.viewOf(part);
      if (document.activeElement === part) {
        if (text) this.linkFocus(text, node);
        return;
      }
      this.linkFocusCall = true;
      try {
        part.focus({ focusVisible: true, preventScroll: true });
      } finally {
        this.linkFocusCall = false;
      }
      return;
    }
  }

  /** The press of the link of text whose element `focus` is, when it is a
   * stop of Tab that takes presses: Return and Space press it, as they
   * press a view (`keyDown`). */
  focusedLinkPress(focus) {
    if (!focus?._link?.stop || focus.tabIndex !== 0) return null;
    const view = this.viewOf(focus);
    return view ? this.linkPress(focus, view) : null;
  }


  op_e([, id, events]) {
    const el = this.view(id);
    if (!el) return;
    const listened = el === this.root && el._events?.has("onBackPress");
    el._events = new Set(events);
    if (el === this.root && listened !== el._events.has("onBackPress")) {
      // The app started or stopped hearing the back button: its entry
      // (`holdsBack`) comes or goes.
      if (!listened) this.backLetGo = false;
      this.syncHistorySoon();
    }
    if (el._events.has("onMouseMove")) this.mouseTracked.add(id);
    else this.mouseTracked.delete(id);
    if (el._events.has("onWheel")) this.wheelTracked.add(id);
    else this.wheelTracked.delete(id);
    // Taking presses (`onPress`) makes a Tab stop that Return and Space
    // press (`ViewProps::focus_stop`); a view that hears only its press
    // going down or up, or a long press, is none, as on the other
    // platforms. A long press still makes a button (`updateAria`).
    el._pressable = el._events.has("onPress");
    el._button = el._pressable || el._events.has("onLongPress");
    this.updateTextInput(el);
    this.updateFocusable(el);
    this.updateTouchAction(el);
    if (el._kind === "scroll" && el._events.has("onRefresh")) this.installPull(el);
    if (!el._mouseEvents && MOUSE_EVENTS.some((e) => el._events.has(e))) this.installMouse(el);
  }

  /**
   * A view that listens with `onTextInput` (not an `Input`): while focused,
   * an invisible `<input>` proxy anchored at its top-left corner holds DOM
   * focus so the browser's IME composes and places its candidate window
   * there without touching the view's own child DOM.
   */
  updateTextInput(el) {
    const listens = el._kind !== "input" && !el._field && !!el._events?.has("onTextInput");
    if (listens && !el._textInput) {
      el._textInput = true;
      if (document.activeElement === el) this.activateImeProxy(el);
    } else if (!listens && el._textInput) {
      el._textInput = false;
      this.deactivateImeProxy(el, true);
    }
  }

  activateImeProxy(el) {
    if (!el._textInput || !el.isConnected) return;
    let proxy = el._imeProxy;
    if (!proxy) {
      proxy = document.createElement("input");
      proxy.type = "text";
      proxy.className = "nsh-ime-proxy";
      proxy.tabIndex = -1;
      proxy.setAttribute("aria-hidden", "true");
      proxy.autocomplete = "off";
      proxy.setAttribute("autocorrect", "off");
      proxy.setAttribute("autocapitalize", "off");
      proxy.spellcheck = false;
      proxy.style.cssText =
        "position:absolute;left:0;top:0;width:1px;height:1px;opacity:0;pointer-events:none;border:0;padding:0;margin:0;overflow:hidden;font-size:16px;";
      proxy._imeOwner = el;
      proxy._composing = false;
      proxy._compText = "";
      proxy.addEventListener("compositionstart", (e) => {
        if (!el._textInput) return;
        proxy._composing = true;
        proxy._compText = e.data ?? "";
        this.textInputComposition(el, true, proxy._compText);
      });
      proxy.addEventListener("compositionupdate", (e) => {
        if (!proxy._composing) return;
        const text = e.data ?? "";
        if (text === proxy._compText) return;
        proxy._compText = text;
        this.textInputComposition(el, true, text);
      });
      proxy.addEventListener("compositionend", (e) => {
        if (!proxy._composing) return;
        proxy._composing = false;
        const text = e.data ?? proxy.value ?? "";
        proxy._compText = "";
        proxy.value = "";
        if (text) this.event(el._id, "onTextInput", { text });
        this.textInputComposition(el, false, "");
      });
      proxy.addEventListener("beforeinput", (e) => {
        if (!el._textInput) return;
        if (proxy._composing || composes(e)) return;
        e.preventDefault();
        if (e.inputType === "insertText" || e.inputType === "insertReplacementText") {
          const text = e.data ?? "";
          if (text) this.event(el._id, "onTextInput", { text });
        }
      });
      proxy.addEventListener("input", () => {
        if (!el._textInput || proxy._composing) return;
        const text = proxy.value;
        proxy.value = "";
        if (text) this.event(el._id, "onTextInput", { text });
      });
      proxy.addEventListener("blur", () => {
        if (proxy._imeDetaching) return;
        this.cancelImeProxy(el, proxy);
        this.setState(el, FOCUSED, false);
        if (!el._keyFocus) return;
        el._keyFocus = false;
        this.event(el._id, "onBlur");
      });
      el._imeProxy = proxy;
      el.appendChild(proxy);
    } else if (proxy.parentNode !== el) {
      el.appendChild(proxy);
    }
    if (document.activeElement === proxy) return;
    el._imeRedirect = true;
    try {
      proxy.focus({ preventScroll: true });
    } finally {
      el._imeRedirect = false;
    }
  }

  cancelImeProxy(el, proxy) {
    if (!proxy || !proxy._composing) return;
    proxy._composing = false;
    proxy._compText = "";
    proxy.value = "";
    this.textInputComposition(el, false, "");
  }

  deactivateImeProxy(el, restoreFocus) {
    const proxy = el._imeProxy;
    if (!proxy) return;
    const hadFocus = document.activeElement === proxy;
    this.cancelImeProxy(el, proxy);
    proxy._imeDetaching = true;
    try {
      proxy.remove();
      el._imeProxy = null;
      if (restoreFocus && hadFocus && el.tabIndex === 0 && el.isConnected) {
        el._imeRestoring = true;
        try {
          el.focus({ preventScroll: true });
        } finally {
          el._imeRestoring = false;
        }
      }
    } finally {
      proxy._imeDetaching = false;
    }
  }

  cancelImeIn(el) {
    if (el._imeProxy) this.deactivateImeProxy(el, false);
    for (const proxy of el.querySelectorAll?.(".nsh-ime-proxy") ?? []) {
      const owner = proxy._imeOwner;
      if (owner) this.deactivateImeProxy(owner, false);
    }
  }

  textInputComposition(el, composing, text) {
    if (el._events?.has("onCompositionChange")) {
      this.event(el._id, "onCompositionChange", { composing, text: composing ? text : "" });
    }
  }

  /**
   * `onMouseEnter` / `onMouseLeave` of `el`, from the mouse's pointer
   * events (pointerenter and pointerleave reach the views around the one
   * under the mouse too, as with `:hover`), with or without a button down;
   * leaving, from where the mouse went. Whether the mouse is over `el`
   * (`_hoverIn`) also decides who hears a modifier key change
   * (`modifiersChanged`). The mouse moving within `el` neither enters nor
   * leaves it (`withinView`), and of an entry or exit a view with `hitSlop`
   * hears twice, the second is none. Moves are `mouseMoved`'s.
   */
  installMouse(el) {
    el._mouseEvents = true;
    el.addEventListener("pointerenter", (e) => {
      if (e.pointerType !== "mouse" || withinView(el, e)) return;
      // The slop's own entry, the second of one input (`withinView`); a later
      // entry while `_hoverIn` is set is one: a view taken out from under the
      // mouse hears no leave.
      if (el._hoverIn && el._enteredAt === e.timeStamp) return;
      el._hoverIn = true;
      el._enteredAt = e.timeStamp;
      if (el._events.has("onMouseEnter")) this.event(el._id, "onMouseEnter", this.mouseEvent(el, e, true));
    });
    el.addEventListener("pointerleave", (e) => {
      if (!el._hoverIn || withinView(el, e)) return;
      el._hoverIn = false;
      if (el._events.has("onMouseLeave")) this.event(el._id, "onMouseLeave", this.mouseEvent(el, e, true));
    });
  }

  /**
   * The `MouseEvent` payload of `el` for the mouse at `e`'s `clientX` /
   * `clientY`, with `e`'s modifiers and held button: the position in `el`
   * with its transforms undone, null when they leave no area, unless
   * `always`, which takes its box's offset then.
   */
  mouseEvent(el, e, always = false) {
    let position = this.mousePoint(el, e);
    if (!position) {
      if (!always) return null;
      const r = el.getBoundingClientRect();
      const z = this.cssZoom(el);
      position = [(e.clientX - r.left) / z, (e.clientY - r.top) / z];
    }
    const [pageX, pageY] = this.point(e);
    const held = MOUSE_BUTTONS.find(([bit]) => e.buttons & bit);
    return {
      position: { x: position[0], y: position[1] },
      pagePosition: { x: pageX, y: pageY },
      modifiers: { control: !!e.ctrlKey, alt: !!e.altKey, shift: !!e.shiftKey, platform: !!e.metaKey },
      pressedButton: held ? held[1] : null,
      pointerType: e.pointerType === "pen" ? "pen" : "mouse",
      pressure: e.pressure ?? (held ? 0.5 : 0),
      tiltX: e.tiltX || 0,
      tiltY: e.tiltY || 0,
    };
  }

  op_ts([, id, states]) {
    const el = this.view(id);
    if (!el) return;
    el._tracked = states;
    // The focus is reported whatever is tracked (the core works out
    // `focus-within` from it): it stays; the rest is forgotten.
    el._states = (el._states || 0) & FOCUSED;
    if (states & HOVERED && !el._hoverListeners) this.installHover(el);
  }

  /** `hover:` of view `el` (`op_ts`), from the mouse's pointer events (a
   * leave to somewhere in it is none, `withinView`). */
  installHover(el) {
    el._hoverListeners = true;
    el.addEventListener("pointerenter", (e) => e.pointerType === "mouse" && this.setState(el, HOVERED, true));
    el.addEventListener("pointerleave", (e) => withinView(el, e) || this.setState(el, HOVERED, false));
  }

  /** Tells the core the input modality (0 the keyboard, 1 a pointer);
   * the engine's control passes on only a change. */
  inputWith(modality) {
    // Optional: test stand-ins for the engine may lack it.
    if (this.wasm) this.call((w) => w.nsh_input_modality?.(modality));
  }

  setState(el, bit, on) {
    // The focus is reported whatever is tracked (`reported_states`).
    if (!(((el._tracked || 0) | FOCUSED) & bit)) return;
    const states = el._states || 0;
    const next = on ? states | bit : states & ~bit;
    if (next === states) return;
    el._states = next;
    this.call((w) => w.nsh_states(el._id, next));
  }

  op_vp([, id, props]) {
    let el = this.view(id);
    if (!el) return;
    el = this.retag(el, elementTag(props));
    if (props.href != null) el.setAttribute("href", this.siteBase ? this.linkHref(props.href) : props.href);
    else el.removeAttribute("href");
    const wasOff = !!el._props?.disabled;
    el._props = props;
    // A shown overlay's place in the Tab order (`overlayTab`).
    el._tabAfter = props.tabAfter ?? null;
    if (el._tabAfter == null) this.tabAfters?.delete(el);
    else (this.tabAfters ??= new Set()).add(el);
    // A list in its parent's viewport: its cells are read in screen order.
    if (el._screenOrder !== props.screenOrder) {
      el._screenOrder = props.screenOrder;
      // Found by its class as a selection starts (`orderSelecting`).
      el.classList.toggle("nsh-screen-order", !!props.screenOrder);
      this.readingChanged(el);
    }
    if (props.testID) el.dataset.testid = props.testID;
    else delete el.dataset.testid;
    const pe = props.pointerEvents;
    el.classList.toggle("nsh-inert", pe === "none");
    this.updateAsleep(el);
    el.classList.toggle("nsh-box-none", pe === "box-none");
    el.classList.toggle("nsh-area", !!props.selectableView);
    // `hitSlop`, as [top, right, bottom, left]: the box around the view `.nsh-slop` draws for the hit test.
    const [top, right, bottom, left] = (props.hitSlop ?? [0, 0, 0, 0]).map((v) => Math.max(0, v));
    const slop = top || right || bottom || left ? `${-top}px ${-right}px ${-bottom}px ${-left}px` : null;
    if ((el._slop ?? null) !== slop) {
      el._slop = slop;
      el.classList.toggle("nsh-slop", !!slop);
      if (slop) el.style.setProperty("--nsh-slop", slop);
      else el.style.removeProperty("--nsh-slop");
    }
    this.updateFocusable(el);
    if (el._field) this.fieldStop(el);
    if (el._links) this.linkStops(el);
    if (wasOff !== !!props.disabled) this.keysOffChanged(el);
    this.updateTouchAction(el);
  }

  /**
   * The view drawn as the HTML element `elementTag` gives it (`h1`, `a`,
   * `p`, `nav`, ...), else a `div`: the element is replaced by one of that
   * tag carrying its attributes, children, fields and listeners, so search
   * engines and the page's markup see the document's structure while the
   * layout, styles and events stay the view's. Views whose element holds a
   * control of its own (images, scroll views, canvases, ...) keep theirs.
   */
  retag(el, tag) {
    if (el.localName === tag || (el._kind !== "view" && el._kind !== "text")) return el;
    const next = document.createElement(tag);
    // Inline styles (a frame's) through the CSSOM: a strict `style-src`
    // refuses a `style` attribute set as text.
    for (const { name, value } of el.attributes) if (name !== "style") next.setAttribute(name, value);
    if (el.style.cssText) next.style.cssText = el.style.cssText;
    for (const key of Object.keys(el)) next[key] = el[key];
    if (this.valued?.delete(el)) this.valued.add(next);
    next.append(...el.childNodes);
    el.replaceWith(next);
    this.views.set(el._id, next);
    // Listeners stay with the element they were added to, and a new view's
    // tracked states and events come before the props that name its tag
    // (a `Link`'s `href`): the flags copied above say which to add again.
    if (el._mouseEvents) this.installMouse(next);
    if (el._hoverListeners) this.installHover(next);
    if (el._focusListeners) this.installFocus(next);
    if (el._linkHoverListeners) this.installLinkHover(next);
    if (el._linkFocusListeners) this.installLinkFocus(next);
    if (tag === "a") next.draggable = false;
    return next;
  }

  op_al([, id, label]) {
    const el = this.view(id);
    if (!el) return;
    (el._props ??= {}).label = label;
    this.updateAria(el);
  }

  /** ARIA attributes from the accessibility props (`op_vp`). */
  updateAria(el) {
    const p = el._props ?? {};
    this.inlineChanged(el.parentNode);
    const set = (name, value) => setAriaAttribute(el, name, value);
    // An input that takes presses is still a text box, read on its field:
    // its view is no button around it. Nor is a view that is no element
    // (`accessible: false`), as on the other platforms: what it holds is
    // read on its own (a rich editor's text area, which places its caret).
    const pressable = el._button && el._kind !== "input" && p.accessible !== false;
    const role = ARIA_ROLES[p.role] ?? (p.role && p.role !== "none" ? p.role : pressable ? "button" : null);
    // A combo box or text box that is an input is its field, which keeps
    // the focus (`fieldAria`); the view around it is no second element.
    set("role", el._field && (p.role === "combobox" || p.role === "textbox") ? null : role);
    if (!el._field) {
      set("aria-label", p.label ?? el._textLabel);
      set("aria-description", p.hint);
    }
    // A stop in a disabled view (`updateFocusable`) is read as disabled
    // too: ARIA applies an ancestor's `aria-disabled` only to descendants
    // that can take the focus, and Chromium follows that.
    set("aria-disabled", (p.disabled || el._keysOff) && "true");
    // ARIA has no `aria-selected` on a button, so nobody hears it there: a
    // selected button is a pressed one. Only `true` arrives, so one says it is
    // not pressed once it has been: before that it may be no toggle button. The
    // current item of a set (a pagination's page) is read as current already,
    // and what opens something (a popup, a disclosure), selected while that is
    // open, as expanded: `aria-pressed` would make it a toggle button instead.
    const button = role === "button";
    if (!button) el._toggled = false;
    const said = p.current || p.hasPopup || p.expanded != null;
    if (button && p.selected && !said) el._toggled = true;
    const toggled = el._toggled && !said ? String(!!p.selected) : null;
    set("aria-selected", !button && p.selected && "true");
    set("aria-checked", p.checked);
    set("aria-busy", p.busy && "true");
    // `false` too: a collapsed combo box or disclosure says so.
    set("aria-expanded", p.expanded == null ? null : String(p.expanded));
    set("aria-haspopup", p.hasPopup && "true");
    set("aria-pressed", p.pressed ?? toggled);
    set("aria-current", p.current);
    set("aria-invalid", p.invalid && "true");
    if (el._field) this.fieldAria(el, el._field);
    set("aria-level", p.level);
    const [min, max, now, text] = p.value ?? [];
    // On a range widget only: ARIA refuses `aria-value*` on any other role.
    const range = RANGE_ROLES.has(role);
    set("aria-valuemin", range ? min : null);
    set("aria-valuemax", range ? max : null);
    set("aria-valuenow", range ? now : null);
    set("aria-valuetext", range ? text : null);
    // Any other role's value (a combo box's, a button's) describes it
    // (`valueNode`); an input's field holds its own.
    const value = range || el._field ? null : (text ?? now);
    if (value != null && value !== "") {
      el._value = String(value);
      (this.valued ??= new Set()).add(el);
    } else if (el._value != null) {
      el._value = null;
      this.valued.delete(el);
    }
    set("aria-live", p.live);
    set("aria-hidden", p.hidden && "true");
    set("aria-orientation", p.orientation);
    const related = p.activeDescendant != null || p.controls != null || p.describedBy != null || el._value != null;
    if (related || el._related) {
      // Linked once the batch is applied (`linkRelations`).
      el._related = related;
      (this.relating ??= new Set()).add(el);
    }
  }

  /** The stops of the keyboard focus (Tab), as `ViewProps::focus_stop`
   * decides: pressables (Enter and Space press them) unless `focusable`
   * false, and any `focusable` view, pressable or not (its keys reach it
   * through the app's keymap); never disabled ones, those hidden from
   * assistive technologies or those with no area (`seenByKeys`), nor any
   * in a disabled view (`keysOff`). An input's
   * view is none, `focusable` or pressable: its field is its one stop
   * (`fieldStop`), as on the desktops. */
  updateFocusable(el) {
    const p = el._props;
    const seen = this.seenByKeys(el);
    // The walk up (`keysOff`) only for a view that could be a stop.
    const stop = el._kind !== "input" && (p?.focusable ?? !!el._pressable) && !p?.hidden && seen;
    const native = !el._a11yFocus && el.matches?.(NATIVE_STOPS);
    const off = (stop || (native && seen)) && this.keysOff(el);
    el._keysOff = !!off;
    const focusable = stop && !off;
    if (focusable) el.tabIndex = 0;
    // Programmatic focus only for what screen-reader focus moved to; an
    // element Tab reaches without a `tabindex` (a link, `web={{ element }}`)
    // keeps none while it has no area, is hidden, is in a disabled view, or
    // is kept out of Tab order (`focusable={false}`).
    else if (el._a11yFocus || (native && (!seen || off || p?.focusable === false || p?.hidden))) el.tabIndex = -1;
    else if (el.hasAttribute("tabindex")) el.removeAttribute("tabindex");
    // No longer a stop with the focus on it: it leaves, as on macOS (browsers
    // move it without a `blur`, which would leave `focus:` on).
    if (!focusable && !el._a11yFocus) {
      if (el._imeProxy && document.activeElement === el._imeProxy) el._imeProxy.blur();
      else if (document.activeElement === el) el.blur();
    }
    if (focusable && !el._focusListeners) this.installFocus(el);
    this.updateAria(el);
  }

  /** `focus:` classes, `onFocus` and `onBlur` of Tab stop `el`
   * (`updateFocusable`): they follow the keyboard focus (the browser draws
   * a ring only then), not the focus a click would give. */
  installFocus(el) {
    el._focusListeners = true;
    el.addEventListener("focus", () => {
      if (el._imeRestoring) return;
      if (el._textInput) {
        this.keyFocus(el);
        this.activateImeProxy(el);
        return;
      }
      if (!el._focusCall && !el.matches(":focus-visible")) return;
      this.keyFocus(el);
    });
    el.addEventListener("blur", () => {
      if (el._imeRedirect) return;
      this.setState(el, FOCUSED, false);
      if (!el._keyFocus) return;
      el._keyFocus = false;
      this.event(el._id, "onBlur");
    });
  }

  /** Whether the keyboard reaches view `el` (a Tab stop, an input's
   * field): it has an area. The core lays out each view of a
   * `display: none` subtree at no size, which hides nothing in a browser,
   * so Tab would stop at what it holds; macOS keeps the same rule
   * (`NshView::seen_by_keys`), and browsers already pass by
   * `visibility: hidden`. A view before its first frame counts: its props
   * come first, and the frame then decides. */
  seenByKeys(el) {
    const f = el._frame;
    return !f || (f[2] > 0 && f[3] > 0);
  }

  /** Whether view `el` or a view it is in is disabled: the keyboard passes
   * over all of a disabled view, Tab and `focus()` alike, as the core's Tab
   * order (`tab_neighbor`), Linux and a browser's disabled `fieldset` do. */
  keysOff(el) {
    for (let v = el; v && v !== this.root; v = v.parentElement) {
      if (v._props?.disabled) return true;
    }
    return false;
  }

  /** The keyboard's stops in view `el`'s subtree, after `el` became
   * disabled or enabled, or `el` itself too (`self`) after it moved in or
   * out of a disabled view (`keysOff`): each takes its place in Tab again,
   * and one holding the focus gives it up. */
  keysOffChanged(el, self = false) {
    for (const v of self ? [el, ...el.querySelectorAll("*")] : el.querySelectorAll("*")) {
      if (v._id == null) continue;
      if (v._pressable || v._props?.focusable || v._a11yFocus || v.matches(NATIVE_STOPS)) this.updateFocusable(v);
      if (v._field) this.fieldStop(v);
      if (v._links) this.linkStops(v);
    }
  }

  /** Input `el`'s field is a Tab stop while its view and its content box
   * have an area (`seenByKeys`), its view is not hidden from assistive
   * technologies (`props.hidden`), and neither it nor a view it is in is
   * disabled (`keysOff`); one that hides or is disabled with the focus in
   * it gives the focus up, as a hidden Tab stop does. */
  fieldStop(el) {
    const field = el._field;
    if (!field) return;
    const c = el._content;
    const seen = this.seenByKeys(el) && (!c || (c[2] > 0 && c[3] > 0)) && !el._props?.hidden && !this.keysOff(el);
    if (seen) field.removeAttribute("tabindex");
    else field.tabIndex = -1;
    if (!seen && document.activeElement === field) field.blur();
  }

  /** The name, description and states of input view `el` go on its `field`:
   * the field is the element screen readers read as the input. */
  fieldAria(el, field) {
    const p = el._props ?? {};
    const set = (name, value) => setAriaAttribute(field, name, value);
    set("aria-label", (p.label ?? el._textLabel) || null);
    set("aria-description", p.hint || null);
    // Props may arrive before the field exists; its wrapper then held the name.
    setAriaAttribute(el, "aria-label", null);
    setAriaAttribute(el, "aria-description", null);
    set("aria-invalid", p.invalid && "true");
    // A combo box's field is the combo box: the focus stays in it while
    // its list is open, and its active descendant is the highlighted row.
    const combobox = p.role === "combobox";
    // A text box's field is the text box, and a textarea is multi-line.
    const textbox = p.role === "textbox";
    set("role", combobox ? "combobox" : textbox ? "textbox" : null);
    set("aria-multiline", textbox && field.tagName === "TEXTAREA" ? "true" : null);
    set("aria-expanded", combobox && p.expanded != null ? String(p.expanded) : null);
    set("aria-haspopup", combobox && p.hasPopup && "listbox");
    // A field made after the relations takes them (`linkRelations`).
    if (el._related) (this.relating ??= new Set()).add(el);
  }

  /** The keyboard focus reached pressable `el`: `focus:` and `onFocus`. */
  keyFocus(el) {
    el._keyFocus = true;
    this.setState(el, FOCUSED, true);
    this.event(el._id, "onFocus");
  }

  /** `focus()` on a view that is a stop of Tab: it takes the keyboard
   * focus as Tab gives it, with the ring (`focusVisible`, where browsers
   * take it) and `focus:` whatever the browser's heuristics decide after a
   * click; one a click focused becomes keyboard focused. */
  focusPressable(el) {
    if (el.tabIndex !== 0) return;
    if (el.isConnected === false || el._leftWith) {
      // A reused popup item may still be detached or leaving with its old
      // popup when its focus command runs. Focus it after the batch puts it
      // back and finishes removals; the browser ignores or undoes it now.
      (this.focusing ??= new Set()).add(el);
      return;
    }
    if (document.activeElement === el || (el._imeProxy && document.activeElement === el._imeProxy)) {
      if (!el._keyFocus) this.keyFocus(el);
      if (el._textInput) this.activateImeProxy(el);
      return;
    }
    el._focusCall = true;
    try {
      el.focus({ focusVisible: true, preventScroll: true });
    } finally {
      el._focusCall = false;
    }
  }

  /** The axes the native pan of `el` moves along (`input::Candidate::pan`):
   * those it drives values of, both when it only listens; null without a pan. */
  panAxes(el) {
    const bound = el._gestures?.pan;
    if (bound) return { x: !!(bound & 1), y: !!(bound & 2) };
    return el._events.has("onPanStart") || el._events.has("onPanEnd") ? { x: true, y: true } : null;
  }

  /** The `panActivation` of `el` while something follows it, its native pan
   * or its responder (`input::gate_activation`): a view whose pan is off
   * leaves the drags to its content and the views around it. */
  gateOf(el) {
    const gate = el._props?.panActivation;
    return gate && (el._events.has("onTouch") || this.panAxes(el)) ? gate : null;
  }

  /** What touches on `el` leave to the browser: nothing on views with
   * native pinches or rotations, or pans along both axes; a pan along one
   * axis leaves scrolling along the other. A `panActivation` decides
   * instead of the bound values, as in `input::Candidate::accepts`: one
   * along one axis leaves the other, and one with a way the drags the
   * other way too, where the browser offers it. Views that take presses or
   * touches are marked: text in them is not selected by default. */
  updateTouchAction(el) {
    const pan = this.panAxes(el);
    const pinch = el._gestures?.pinch || el._gestures?.rotation;
    const presses = PRESS_EVENTS.some((e) => el._events.has(e));
    el.classList.toggle("nsh-press", !!(presses || pan || pinch || el._events.has("onTouch")));
    const gate = this.gateOf(el);
    const way = gate ? this.panWay(gate) : undefined;
    const horizontal = gate ? (way ? way === "left" || way === "right" : gate[0] != null && gate[1] == null) : pan && !pan.y;
    const vertical = gate ? (way ? way === "up" || way === "down" : gate[1] != null && gate[0] == null) : pan && !pan.x;
    el.classList.toggle("nsh-pan", !!(pinch || (pan && !horizontal && !vertical)));
    el.classList.toggle("nsh-pan-x", !pinch && !way && !!horizontal);
    el.classList.toggle("nsh-pan-y", !pinch && !way && !!vertical);
    for (const w of ["left", "right", "up", "down"]) el.classList.toggle(`nsh-pan-${w}`, !pinch && way === w);
  }

  // Layout animations (`LayoutAnimation`): frames move, new views appear
  // and removed ones disappear with Web Animations, which run over the
  // views' own (inline and class) styles without replacing them, as the
  // Linux backend does (`transition.rs`). Not for navigation's views, nor
  // with reduced motion.

  // configureNext calls in the same commit share the batch. A batch may
  // switch phases several times, e.g. to crossfade a shared container.
  afterLayout(done) {
    (this.layoutEnds ??= []).push(done);
  }

  op_la([, create, update, del]) {
    if (this.layoutEnds) this.layoutRuns ??= [];
    this.layoutAnimation = this.reduceMotion() ? null : { create, update, delete: del };
  }

  /** View `id` goes on with the frame move of view `from`, whose place it
   * takes (`MountItem::FrameFrom`): how far that one shows from where it
   * goes and how fast it moves, each number times its rate, or all by its
   * width (`side` 1) or height (2) alone. `op_f` takes it up. */
  op_ff([, id, from, side, ...rates]) {
    const old = this.view(from);
    if (!old?._frameAnimation) return;
    const carry = (v) => rates.map((rate, i) => rate * v[side ? side + 1 : i]);
    const by = carry(this.shownFrame(old).map((v, i) => v - old._frame[i]));
    const first = this.carried?.get(id);
    if (first) {
      first.by = first.by.map((v, i) => v + by[i]);
      return;
    }
    const { _motion: motion, currentTime: at } = old._frameAnimation;
    const speeds = (t) => {
      const own = this.speedsAt(motion, at, t);
      return own && carry(own);
    };
    (this.carried ??= new Map()).set(id, { by, speeds });
  }

  /** How the content of view `id` follows its next frame, a shared
   * element's move (`MountItem::FrameContent`): `mode` 0 clips it, 1 also
   * scales it from `w` × `h`, the size it is laid out at. */
  op_fc([, id, mode, w, h]) {
    this.frameContent = [id, mode, w, h];
  }

  /** While `el` moves through the frames `boxes` with `t`, its children are
   * clipped to its moving bounds (its border drawn over them, as for a view
   * that clips), and with `mode` 1 scaled from the size they are laid out
   * at to the bounds' width, centered (`SharedResize::scale_to`). The scale
   * is linear in the bounds' size, so each child's runs from its start to
   * its end on the frame's curve: its own `translate` and `scale` over its
   * place and transform, about its transform origin. */
  followContent(el, [, mode, w, h], boxes, t, startTime) {
    el.classList.add("nsh-move-clip");
    const run = { border: false, anims: [] };
    el._contentRun = run;
    if (el._border && !el._borderOver) {
      el.appendChild(el._border);
      run.border = true;
    }
    if (mode !== 1 || !(w > 0)) return;
    const fit = (bw, bh) => {
      const k = bw / w;
      return [k, (bw - w * k) / 2, (bh - h * k) / 2];
    };
    const fits = boxes.map((f) => fit(f[2], f[3]));
    for (const c of el.children) {
      if (c._kind === undefined || !c._frame) continue;
      const [ox, oy] = getComputedStyle(c).transformOrigin.split(" ").map((v) => parseFloat(v) || 0);
      const px = c._frame[0] + ox;
      const py = c._frame[1] + oy;
      const frames = fits.map(([k, ax, ay]) => ({
        translate: `${(k - 1) * px + ax}px ${(k - 1) * py + ay}px`,
        scale: `${k}`,
      }));
      const a = this.animateLayout(c, frames, t);
      if (startTime != null) a.startTime = startTime;
      run.anims.push(a);
    }
  }

  /** `el`'s move ended (or another frame replaced it): its children show as
   * its style says again. */
  endContent(el) {
    const run = el._contentRun;
    if (!run) return;
    el._contentRun = null;
    el.classList.remove("nsh-move-clip");
    for (const a of run.anims) a.cancel();
    if (run.border && el._border?.parentNode === el && !el._borderOver) {
      let next = el.firstChild;
      while (next && (next === el._border || next._kind === undefined)) next = next.nextSibling;
      el.insertBefore(el._border, next);
    }
  }

  /** Views whose frames, appearing and disappearing belong to navigation. */
  navigated(el, parent) {
    return NAVIGATED.has(el._kind) || parent?._kind === "stack";
  }

  /** The frame `el` shows: where a running layout animation has it. */
  shownFrame(el) {
    if (!el._frameAnimation) return el._frame;
    const cs = getComputedStyle(el);
    const f = [cs.left, cs.top, cs.width, cs.height].map((v) => parseFloat(v) || 0);
    const list = this.mirrorOf(el);
    if (list) f[0] = list._mirrorWidth - f[0] - f[2];
    return f;
  }

  /** The speeds (per ms) of the numbers of `el`'s frame on the last frame,
   * when a move with `t` goes on at them: it is a spring, without a delay,
   * and interrupts one. */
  frameSpeeds(el, t) {
    const running = el._frameAnimation;
    return running && this.speedsAt(running._motion, running.currentTime, t);
  }

  /** `frameSpeeds` of the move `old`, `time` into its animation. */
  speedsAt(old, time, t) {
    if (!old?.t.spring || !t.spring || t.delay > 0) return null;
    const at = time - old.t.delay;
    // At its start (no frame since) it moves only at the speeds it took over.
    if (!(old.speeds ? at >= 0 : at > 0) || at >= old.t.duration) return null;
    const { pRate, carryRate } = springAt(old.t.spring, at);
    return old.from.map((v, i) => (v === old.to[i] ? 0 : (old.to[i] - v) * pRate + (old.speeds?.[i] ?? 0) * carryRate));
  }

  /** The frames of a move from `from` to `to` on the spring of `t`, whose
   * numbers start at `speeds`. One that is where it goes stays there. */
  springFrames(from, to, speeds, t) {
    const frames = [];
    for (let k = 0; k < SPRING_PIECES; k++) {
      const { p, carry } = springAt(t.spring, t.duration * k / SPRING_PIECES);
      const f = from.map((v, i) => (v === to[i] ? v : v + (to[i] - v) * p + speeds[i] * carry));
      frames.push([f[0], f[1], Math.max(0, f[2]), Math.max(0, f[3])]);
    }
    frames.push(to);
    return frames;
  }

  /** The CSS transitions of `els` and their border and inset shadow, by
   * element. Listed for the whole tree at once: asked element by element,
   * each takes the browser as long as that. */
  transitionsOf(els) {
    const parts = new Map();
    for (const el of els) for (const part of [el, el._border, el._inset]) if (part) parts.set(part, []);
    for (const a of parts.size ? this.root.getAnimations({ subtree: true }) : []) {
      if (a.transitionProperty) parts.get(a.effect.target)?.push(a);
    }
    return parts;
  }

  /** Before `batch` changes them: notes the spring transitions its views are
   * on, for `goOnSpringing` to go on at their speeds. All at once, as
   * listing them has the browser style what changed since. */
  noteSprings(batch) {
    const now = document.timeline.currentTime;
    const els = new Set();
    for (const [op, id] of batch) {
      const el = op === "s" || op === "t" ? this.views.get(id) : null;
      if (el?._springing > now) els.add(el);
    }
    const parts = this.transitionsOf(els);
    for (const el of els) {
      const on = springOf(el._class);
      if (!on) continue;
      const running = [];
      for (const part of [el, el._border, el._inset]) {
        for (const a of parts.get(part) ?? []) {
          const at = a.currentTime - on.delay;
          if (!(a._speed ? at >= 0 : at > 0)) continue;
          const { p, carry, pRate, carryRate } = springAt(on.spring, at);
          const speed = a._speed ?? 0;
          const [from, to] = a.effect.getKeyframes().map((k) => k[cssProp(a.transitionProperty)]);
          running.push({
            old: a, part, from, to,
            at: p + speed * carry, rate: pRate + speed * carryRate,
            line: a._line ?? { a: from, b: to, from: 0, to: 1 },
          });
        }
      }
      if (running.length) (this.sprung ??= new Map()).set(el, running);
    }
  }

  /** `el` changes under class `name`: a spring it then transitions on may
   * run from now. */
  springs(el, name) {
    const on = springOf(name);
    el._springing = on && document.timeline ? document.timeline.currentTime + on.delay + on.ms : 0;
    // Until when any view's may.
    this.springing = Math.max(this.springing ?? 0, el._springing);
  }

  /** The batch is applied: a spring transition that replaced one on its way
   * goes on at the speed that one had. CSS has a transition follow one
   * curve, so the speed is one number too: along the line between two
   * values while a change goes back and forth between them, whatever they
   * are; to a third value, how fast its numbers moved along their new way
   * together, or none for values of another kind. */
  goOnSpringing() {
    const changes = [];
    const parts = this.transitionsOf(this.sprung.keys());
    for (const [el, running] of this.sprung) {
      const on = springOf(el._class);
      if (!on) continue;
      for (const { old, part, from, to, at, rate, line } of running) {
        const prop = old.transitionProperty;
        const a = parts.get(part)?.find((a) => a.transitionProperty === prop);
        // Still on its way to the same value, or at once.
        if (!a || a === old) continue;
        const [start, end] = a.effect.getKeyframes().map((k) => k[cssProp(prop)]);
        let along = 0;
        let way = 0;
        if (end === line.a || end === line.b) {
          const reach = line.to - line.from;
          a._line = { ...line, from: line.from + reach * at, to: end === line.a ? 0 : 1 };
          along = reach * rate;
          way = a._line.to - a._line.from;
        } else {
          const was = alikeNumbers(prop, from, to);
          const is = alikeNumbers(prop, start, end);
          for (const [i, v] of was && is && was[0].length === is[0].length ? is[0].entries() : []) {
            const d = is[1][i] - v;
            along += d * (was[1][i] - was[0][i]) * rate;
            way += d * d;
          }
        }
        // After a delay it has stood still.
        changes.push([a, on, way && !on.delay ? along / way : 0]);
      }
    }
    this.sprung = null;
    for (const [a, { spring, ms }, speed] of changes) {
      a._speed = speed;
      // CSS shortens a transition taken back, as a curve needs; not a spring.
      a.effect.updateTiming({ duration: ms, easing: springEasing(spring, ms, speed) });
      if (speed) a.startTime = document.timeline.currentTime;
    }
  }

  /** Runs `keyframes` on `el` with layout transition `t`. */
  animateLayout(el, keyframes, t, fill = "backwards") {
    const options = { duration: t.duration, delay: t.delay, easing: t.easing, fill };
    let animation;
    try {
      animation = el.animate(keyframes, options);
    } catch {
      // A browser without `linear()` easings (a spring).
      animation = el.animate(keyframes, { ...options, easing: "ease-out" });
    }
    this.layoutRuns?.push(animation.finished);
    return animation;
  }

  /** The batch is applied: views it created appear, those it removed
   * disappear. */
  endLayoutAnimation() {
    this.layoutAnimation = null;
    this.frameContent = null;
    this.carried = null;
    const appearing = this.appearing;
    const disappearing = this.disappearing;
    if (appearing.length) this.appearing = [];
    if (disappearing.length) this.disappearing = [];
    for (const [el, transition] of appearing) {
      if (el.parentNode && !el._dying && !this.navigated(el, el.parentNode)) this.appear(el, transition);
    }
    for (const entry of disappearing) {
      const [el, transition] = entry;
      // Revived by a later insert in the same batch, or superseded by a later removal.
      if (el._dying !== entry) continue;
      if (!el.parentNode) {
        el._dying = false;
        el.style.pointerEvents = "";
        continue;
      }
      // A view inside one that disappears goes with it.
      let up = el.parentNode;
      while (up && up !== this.root && !up._dying) up = up.parentNode;
      if (up?._dying) {
        el._dying = false;
        el._leftWith = up;
        continue;
      }
      this.disappear(el, transition);
    }
    if (this.layoutRuns) {
      const ends = this.layoutEnds;
      const runs = this.layoutRuns;
      this.layoutEnds = this.layoutRuns = null;
      // Cancellation rejects finished. It ends that phase too. With
      // reduced motion or no changed views the batch finishes at once.
      Promise.allSettled(runs).then(() => {
        for (const done of ends) queueMicrotask(done);
      });
    }
  }

  appear(el, t) {
    this.animateLayout(el, t.property === "scale"
      // Not quite zero: a singular matrix cannot be inverted for picking.
      ? { transform: ["scale(0.01)", "scale(1)"], composite: "add" }
      // To the view's own opacity: multiplied by the progress.
      : [{ opacity: 0, offset: 0 }], t);
  }

  disappear(el, t) {
    const opacity = getComputedStyle(el).opacity;
    const a = this.animateLayout(el, t.property === "scale"
      ? { transform: ["scale(1)", "scale(0.01)"], composite: "add" }
      : [{ opacity }, { opacity: 0 }], t, "both");
    el._dying = a;
    a.onfinish = () => {
      if (el._dying !== a) return;
      el._dying = false;
      a.cancel();
      el.style.pointerEvents = "";
      el.remove();
      this.dropLeftWith(el);
    };
  }

  /** `el` is inserted again before its removal finished animating. */
  revive(el) {
    if (el._dying instanceof Animation) el._dying.cancel();
    el._dying = false;
    el.style.pointerEvents = "";
    this.dropLeftWith(el);
  }

  /** Views removed inside `el` while it disappeared leave it now. */
  dropLeftWith(el) {
    for (const child of el.querySelectorAll(".nsh-v")) {
      if (child._leftWith !== el) continue;
      child._leftWith = null;
      child.style.pointerEvents = "";
      child.remove();
    }
  }

  /** The views in the core's logical tree order (`MountItem::TreeOrder`),
   * which `zIndex` leaves alone where it moves a view after its siblings
   * in the DOM: Tab follows it (`overlayTab`, `tabStops`, #6276).
   * `restacked` while some view comes after a sibling it precedes. */
  op_tord([, ids]) {
    let restacked = false;
    // Views no longer in the tree keep no place in it.
    for (const el of this.ordered ?? []) el._order = undefined;
    const ordered = [];
    for (let i = 0; i < ids.length; i++) {
      const el = this.view(ids[i]);
      if (el) {
        el._order = i;
        ordered.push(el);
      }
    }
    this.ordered = ordered;
    for (let i = 0; i < ids.length && !restacked; i++) {
      const el = this.view(ids[i]);
      let prev = el?.previousElementSibling;
      while (prev && prev._order == null) prev = prev.previousElementSibling;
      if (prev && prev._order > i) restacked = true;
    }
    this.restacked = restacked;
  }

  op_dir([, rtl]) {
    this.root.dir = rtl ? "rtl" : "ltr";
  }

  // The app's appearance (`setColorScheme`): 0 the system's, 1 light, 2 dark.
  op_appearance([, appearance]) {
    this.appearance = appearance;
    this.root.classList.toggle("nsh-scheme-light", appearance === 1);
    this.root.classList.toggle("nsh-scheme-dark", appearance === 2);
    this.updateRootClasses();
  }

  /** Dark appearance as shown: the app's, else the system's. */
  get shownDark() {
    return this.appearance ? this.appearance === 2 : this.dark;
  }

  // Images

  /**
   * `src`, `objectFit`, `placeholder` (shown until the image loads,
   * then faded out over `fadeDuration`), `blurRadius` (a CSS blur) and
   * `objectPosition` (CSS's, empty for the center) and `imageRendering:
   * "pixelated"` (`pixelated`, sharp squares when enlarged).
   * Any URL the browser loads works: `asset:/` and http(s); `data:` URIs and
   * `blob:` URLs arrive as bytes (`image_bytes`) and show from browser URLs
   * (`inlineUrl`).
   */
  op_img([, id, uri, mode, placeholder, blur, fade, position, color, pixelated]) {
    const el = this.view(id);
    if (!el?._img) return;
    const img = el._img;
    el._fit = mode;
    el._position = position || "";
    el._pixelated = !!pixelated;
    // Each has its own file's density; `nsh-hidden` is their state.
    img._density = pixelsPerPoint(uri);
    img.className = imageClass(uri, mode, blur, position, pixelated) + (img.classList.contains("nsh-hidden") ? " nsh-hidden" : "");
    el._fade = fade;
    const ph = placeholder ? this.asset(placeholder) : "";
    if (ph && !el._ph) {
      el._ph = document.createElement("img");
      el._ph.draggable = false;
      el.insertBefore(el._ph, img);
    }
    if (el._ph) {
      el._ph._density = pixelsPerPoint(placeholder);
      el._ph.className = imageClass(placeholder, mode, blur, position, pixelated) + (el._ph.classList.contains("nsh-hidden") ? " nsh-hidden" : "");
      if (ph) {
        if (el._ph.getAttribute("src") !== ph) this.setImageSource(el._ph, placeholder, ph);
      } else {
        el._ph.remove();
        el._ph = null;
      }
    }
    let src = this.asset(uri ?? "");
    const rawSrc = src;
    // An `svg()`: its `currentColor` is `color`, its text color, written
    // into a copy of it (an SVG an `<img>` draws sees no page CSS), shown
    // once that copy is made.
    if (color && src) {
      const key = `${src}\n${color}`;
      if (el._srcKey === key) return;
      el._srcKey = key;
      const colored = this.svgInColor(src, color);
      if (typeof colored !== "string") {
        colored.then(() => {
          if (el._srcKey !== key || !el._img) return;
          el._srcKey = null;
          this.op_img([, id, uri, mode, placeholder, blur, fade, position, color, pixelated]);
        });
        if (el._src) return;
        src = "";
      } else {
        src = colored;
      }
    } else {
      el._srcKey = null;
    }
    if (el._src === src) {
      this.applyTint(el);
      return;
    }
    // Recoloring an already-loaded `svg()` keeps the previous image visible
    // while the new `data:image/svg+xml` URL decodes, avoiding a blank flash
    // on theme switches (including shader transition snapshots).
    const recolor = Boolean(color && el._loaded && el._svgSrc === rawSrc && !el._ph && fade <= 0);
    el._svgSrc = color && rawSrc ? rawSrc : null;
    el._src = src;
    el._loaded = recolor;
    if (el._ph) {
      clearTimeout(el._phTimer);
      el._ph.classList.remove("nsh-hidden");
    }
    if (!src) {
      img.removeAttribute("src");
      this.applyTint(el);
      return;
    }
    // After the batch: its events may come after its props.
    queueMicrotask(() => el._events.has("onLoadStart") && this.event(id, "onLoadStart"));
    // Shown when it loaded: faded in over the placeholder, or at once.
    img.style.transition = "";
    img.style.opacity = fade > 0 ? "0" : "";
    this.setImageSource(img, uri, src);
    // Only an image that had to load fades in (the native backends').
    if (img.complete && img.naturalWidth > 0) {
      el._loaded = true;
      img.style.opacity = "";
    }
    this.applyTint(el);
  }

  /** `src`, an SVG, with its `currentColor` painted `color`: its URL,
   * or a promise while its text loads. An SVG without `currentColor`, or
   * one that does not load as text, is `src` itself. */
  svgInColor(src, color) {
    const key = `${src}\n${color}`;
    const done = this.coloredSvgs.get(key);
    if (done) return done;
    let text = this.svgTexts.get(src);
    if (text === undefined) {
      // A failed download is no text and is not kept; forget it after this
      // task, though, or `op_img`'s ask as it settles would fetch again.
      const forget = () => setTimeout(() => this.forgetColoredSvgs(src));
      text = fetch(src)
        .then((r) => (r.ok ? r.text() : (forget(), "")))
        .catch(() => (forget(), ""));
      this.svgTexts.set(src, text);
    }
    const make = (text) => {
      const url = /currentcolor/i.test(text)
        ? inlineUrl(text.replace(/currentcolor/gi, color), "image/svg+xml")
        : src;
      this.coloredSvgs.set(key, url);
      return url;
    };
    if (typeof text === "string") return make(text);
    return text.then((loaded) => {
      if (this.svgTexts.get(src) === text) this.svgTexts.set(src, loaded);
      return this.coloredSvgs.get(key) ?? make(loaded);
    });
  }

  /** Frees in-memory image URL `url`, no longer a source's, with its
   * colored copies: unless another source has the same `data:` URL (the
   * same SVG). */
  forgetInlineUrl(url) {
    for (const other of this.inlineImages.values()) if (other === url) return;
    for (const other of this.notificationIcons?.values() ?? []) if (other === url) return;
    revokeInlineUrl(url);
    this.forgetColoredSvgs(url);
  }

  /** Drops the colored copies of in-memory SVG `blob`, released. */
  forgetColoredSvgs(blob) {
    this.svgTexts.delete(blob);
    const prefix = `${blob}\n`;
    for (const [key, url] of this.coloredSvgs) {
      if (!key.startsWith(prefix)) continue;
      if (url !== blob) revokeInlineUrl(url);
      this.coloredSvgs.delete(key);
    }
  }

  applyTint(el) {
    if (!el._img) return;
    if (el._tint && el._src) {
      el._img.classList.add("nsh-hidden");
      const fit = el._fit;
      const size =
        fit === "fill" ? "100% 100%" : fit === "scale-down" ? "contain" : fit === "none" ? "auto" : fit || "cover";
      const url = `url(${JSON.stringify(el._src)})`;
      const place = `${el._position || "center"} / ${size} no-repeat`;
      const mask = `${url} ${place}`;
      // At its natural size, an `@3x` file is a third of its pixels; a browser without `image-set` keeps the mask above.
      const density = el._img._density ?? 1;
      const dense = fit === "none" && density !== 1 ? `mask:image-set(${url} ${density}x) ${place};` : "";
      // Over the view's own background. `image-rendering` applies to the mask too (CSS Images 3).
      const rendering = el._pixelated ? "image-rendering:pixelated;" : "";
      swapClass(el, "_tintClass", cssClass(`background-color:${el._tint};-webkit-mask:${mask};mask:${mask};${dense}${rendering}`, 3));
    } else {
      el._img.classList.toggle("nsh-hidden", !el._loaded);
      swapClass(el, "_tintClass", null);
    }
  }

  imageLoaded(el, img) {
    // Ignore a load queued before the source was cleared, or it would unhide an empty `<img>`.
    if (!el._src) return;
    el._loaded = true;
    if (!el._tint) img.classList.remove("nsh-hidden");
    if (el._fade > 0) {
      img.style.transition = `opacity ${el._fade}ms linear`;
      img.style.opacity = "";
    }
    if (el._ph) {
      const ph = el._ph;
      clearTimeout(el._phTimer);
      el._phTimer = setTimeout(() => { if (el._ph === ph) ph.classList.add("nsh-hidden"); }, el._fade > 0 ? el._fade : 0);
    }
    if (el._events.has("onLoad")) this.event(el._id, "onLoad", { width: img.naturalWidth, height: img.naturalHeight });
    if (el._events.has("onLoadEnd")) this.event(el._id, "onLoadEnd");
  }

  imageFailed(el) {
    // Ignore an error queued before the source was cleared.
    if (!el._src) return;
    // No broken-image icon: the placeholder, or nothing, shows.
    el._loaded = false;
    el._img.classList.add("nsh-hidden");
    if (el._events.has("onError")) this.event(el._id, "onError", { message: `failed to load ${el._src}` });
    if (el._events.has("onLoadEnd")) this.event(el._id, "onLoadEnd");
  }

  // Shader views. Every shader view draws on one WebGL 2 context (a page
  // gets few contexts): the program renders into its canvas at the view's
  // size, and the picture moves to the view's own canvas. A fill's canvas
  // is under its children, inside its rounded corners; an effect's and a
  // running transition's is over them (`nsh-fx-out`, the children at
  // opacity 0 under it, `nsh-fx`, keeping their pointer events), and the
  // children are its pictures (`paintTree`). A screen effect or transition
  // does the same for the whole surface (the root), and a page's or a
  // dialog's `transitionShader` runs over the stack or the root
  // (`shaderNav`). A view renders when what it reads changed (size,
  // uniforms, animated slots, pictures) or, reading the time or running a
  // transition, on animation frames while it is in sight. A fill can
  // limit the frames driven only by time.

  op_sh(item) {
    const [, id, layer] = item;
    const el = this.view(id);
    if (!el) return;
    // Changed constant words only. The live buffer also holds the latest
    // animated values, and the view keeps its clock and pictures.
    if (typeof layer === "number") {
      const s = el._shader;
      if (!s) return;
      for (let i = 2; i < item.length; i += 2) s.words[item[i]] = item[i + 1];
      // A new layer also retries a refused frame and restores its effect.
      if (s.failed) return this.op_sh(["sh", id, { ...s.layer, words: s.words }]);
      this.shaderDirty(el);
      return;
    }
    if (!layer) {
      this.dropShader(el);
      return;
    }
    const old = el._shader;
    if (old && old.layer.role !== layer.role) this.dropShader(el);
    const kept0 = el._shader;
    const words = new Uint32Array(layer.words);
    const same = kept0 && kept0.layer.key === layer.key && JSON.stringify(kept0.layer.slots) === JSON.stringify(layer.slots);
    // Animated slots keep their values while the program and slots stay.
    if (same) {
      for (const [word, kind] of layer.slots) {
        const n = kind === 3 ? 3 : kind === 4 ? 4 : 1;
        for (let i = 0; i < n; i++) if (word + i < words.length) words[word + i] = kept0.words[word + i];
      }
    }
    const now = performance.now();
    const kept = kept0 ? kept0.kept + (kept0.since != null ? now - kept0.since : 0) : 0;
    el._shader = {
      layer,
      words,
      kept,
      since: layer.paused ? null : now,
      dirty: true,
      progress: same && kept0.moved ? kept0.progress : layer.progress,
      moved: same && kept0.moved,
      running: kept0?.running ?? null,
      pictures: kept0?.pictures ?? [null, null, null, null],
      fresh: kept0?.fresh ?? [false, false, false, false],
      textures: kept0?.textures ?? [null, null, null, null],
      stale: 0,
      // Bits of the pictures with letters painted on the GPU, as in `reads` (`settleLetters`).
      loose: 0,
    };
    // Animated values that arrived before the shader did (a lazily loaded
    // `feature:shader` mounts it later) were kept in `_slots`: write them
    // now: once an animation settles its value is not sent again.
    if (!el._canvas && el._slots) {
      const pending = el._slots;
      el._slots = undefined;
      pending.forEach((v, slot) => this.shaderSlot(el, slot, v));
    }
    // Bits of the pictures it reads: 1 content, 2 backdrop, 4 from, 8 to.
    el._shader.reads = layer.pictures.reduce((bits, [, input]) => bits | (1 << input), 0);
    const role = layer.role;
    const host = role >= 3 ? this.root : el;
    const draws = this.shaderDraws(layer, el);
    if (role === 3 && draws) this.screenShader = el;
    else if (this.screenShader === el) this.screenShader = null;
    if (!el._shaderCanvas) {
      const canvas = document.createElement("canvas");
      canvas.className = role === 0 ? "nsh-fill nsh-shader" : "nsh-fill nsh-fx-out";
      canvas._shaderOutput = true;
      if (role === 0) el.insertBefore(canvas, firstOver(el));
      else host.append(canvas);
      el._shaderCanvas = canvas;
      el._shaderVisible = true;
      if (typeof IntersectionObserver !== "undefined" && role < 3) {
        el._shaderObserver = new IntersectionObserver((entries) => {
          el._shaderVisible = entries[entries.length - 1].isIntersecting;
          if (el._shaderVisible) this.shaderDirty(el);
        });
        el._shaderObserver.observe(el);
      }
    }
    // An effect, and a screen effect, draws its children through its
    // shader always; a transition only while one runs. One that cannot
    // draw shows them as they are, as the native backends do without a GPU.
    if (!draws) this.endTransition(el);
    else if (role === 1 || role === 3) host.classList.add("nsh-fx");
    this.shaderViews.add(el);
    this.watchInputs(el);
    this.shaderDirty(el);
  }

  /**
   * A GPU view (`gpu`): while the app's runtime runs its renderer (`drawn`),
   * a WebGPU canvas first among its children, inheriting its corners, which
   * the renderer draws into (`nsh-gpu`, `memory.__nshGpuCanvases`). Its
   * size in device pixels (`devicePixelContentBoxSize` where there is one,
   * times zoom) and whether it is in sight go back to the runtime, which
   * renders on its own animation frames.
   */
  op_gpu([, id, drawn]) {
    const el = this.view(id);
    if (!el) return;
    if (!drawn) {
      this.dropGpu(el, id);
      return;
    }
    if (el._gpuCanvas) return;
    const canvas = document.createElement("canvas");
    canvas.className = "nsh-fill nsh-shader nsh-gpu";
    canvas.dataset.nshGpu = String(id);
    el.insertBefore(canvas, firstOver(el));
    (this.gpuViews ??= new Set()).add(el);
    el._gpuCanvas = canvas;
    // Node ids are local to a player. Its WebAssembly.Memory is shared
    // with its renderer and stays the same object when its buffer grows.
    (this.wasm.memory.__nshGpuCanvases ??= new Map()).set(id, canvas);
    const report = (width, height) => {
      if (el._gpuCanvas !== canvas) return;
      const zoom = Math.min(4, this.zoomOf(el));
      const pw = Math.max(1, Math.round(width * zoom));
      const ph = Math.max(1, Math.round(height * zoom));
      // Setting a canvas's size clears it, even to the same size: the runtime
      // configures it (wgpu) and draws a frame at once (nsh_gpu_size).
      this.call((w) => { w.nsh_gpu_size(id, pw, ph, (devicePixelRatio || 1) * zoom); });
    };
    if (typeof ResizeObserver !== "undefined") {
      el._gpuResize = new ResizeObserver((entries) => {
        const entry = entries[entries.length - 1];
        const device = entry.devicePixelContentBoxSize?.[0];
        if (device) report(device.inlineSize, device.blockSize);
        else {
          const box = entry.contentBoxSize?.[0];
          const ratio = devicePixelRatio || 1;
          report((box?.inlineSize ?? canvas.clientWidth) * ratio, (box?.blockSize ?? canvas.clientHeight) * ratio);
        }
      });
      try {
        el._gpuResize.observe(canvas, { box: "device-pixel-content-box" });
      } catch {
        el._gpuResize.observe(canvas);
      }
    } else {
      const ratio = devicePixelRatio || 1;
      report(canvas.clientWidth * ratio, canvas.clientHeight * ratio);
    }
    if (typeof IntersectionObserver !== "undefined") {
      el._gpuObserver = new IntersectionObserver((entries) => {
        if (el._gpuCanvas === canvas) this.call((w) => { w.nsh_gpu_visible(id, entries[entries.length - 1].isIntersecting ? 1 : 0); });
      });
      el._gpuObserver.observe(el);
    }
  }

  /** Takes a GPU view's canvas and watchers away. */
  dropGpu(el, id) {
    if (!el._gpuCanvas) return;
    const canvases = this.wasm.memory.__nshGpuCanvases;
    if (canvases?.get(id) === el._gpuCanvas) canvases.delete(id);
    el._gpuCanvas.remove();
    this.gpuViews.delete(el);
    el._gpuCanvas = null;
    el._gpuResize?.disconnect();
    el._gpuResize = null;
    el._gpuObserver?.disconnect();
    el._gpuObserver = null;
  }

  /** The element a shader view's pictures and output are of: the view, or the root for a screen's. */
  shaderHost(el) {
    return el._shader && el._shader.layer.role >= 3 ? this.root : el;
  }

  /** Takes a shader view's layer, canvas and watchers away. */
  dropShader(el) {
    const s = el._shader;
    if (!s) return;
    const host = this.shaderHost(el);
    if (this.screenShader === el) this.screenShader = null;
    // The root keeps it while a screen effect is on it.
    if (host !== this.root || !this.screenShader) host.classList.remove("nsh-fx");
    el._shaderCanvas?.remove();
    el._shaderCanvas = null;
    el._shaderObserver?.disconnect();
    el._shaderObserver = null;
    el._contentObserver?.disconnect();
    el._contentObserver = null;
    if (el._contentMark) {
      host.removeEventListener("scroll", el._contentMark, true);
      host.removeEventListener("load", el._contentMark, true);
      el._contentMark = null;
    }
    this.freeTextures(s);
    el._shader = null;
    this.shaderViews.delete(el);
    this.backdrops?.delete(el);
    this.watchBackdrops();
  }

  /** The core says what a shader's pictures show changed. */
  op_shi([, id]) {
    const el = this.view(id);
    const s = el?._shader;
    if (!s) return;
    s.stale |= s.reads;
    this.shaderDirty(el);
  }

  /**
   * A shader transition starts, before the rest of its batch: what shows
   * now (its children, or the transition as it is drawn) is its
   * `sample_from`, its children painted after the batch its `sample_to`,
   * and `nsh.progress` goes from 0 to 1 over `ms` on animation frames.
   */
  op_sht([, id, ms, reverse]) {
    const el = this.view(id);
    const s = el?._shader;
    if (!s || (s.layer.role !== 2 && s.layer.role !== 4) || s.failed || !this.shaderDraws(s.layer)) return;
    const now = performance.now();
    const r = s.running;
    if (reverse && r && now - r.start < r.ms && s.pictures[3]) {
      // Back to the value the run left: it turns around from where it is,
      // its `sample_to` held while it goes back toward `sample_from`.
      s.running = { start: now - (r.ms - (now - r.start)), ms: r.ms, reverse: !r.reverse, held: !r.held };
      if (!s.running.held) s.stale |= 8;
      if (this.renderShader(el, now)) this.shaderStarted(el);
      else this.shaderFailed(el);
      return;
    }
    const host = this.shaderHost(el);
    const box = this.shaderBox(el);
    if (!box) return;
    this.moving = undefined;
    const from = this.pictureCanvas(el, 2, box);
    if (s.running && el._shaderCanvas.width) {
      // What the running one shows.
      from.cx.setTransform(1, 0, 0, 1, 0, 0);
      from.cx.drawImage(el._shaderCanvas, 0, 0, from.canvas.width, from.canvas.height);
    } else {
      this.paintHost(from.cx, host, null, host);
    }
    s.fresh[2] = true;
    s.running = { start: performance.now(), ms: Math.max(1, ms), reverse: false };
    // Its children after the batch, on the next frame; until then what it
    // drew before.
    s.pictures[3] = null;
    s.fresh[3] = true;
    s.stale |= 8;
    host.classList.add("nsh-fx");
    if (this.renderShader(el, performance.now())) this.shaderStarted(el);
    else this.shaderFailed(el);
  }

  /** A page's or a dialog's `transitionShader` (`layer`, `ms`), or none. */
  op_shn([, id, layer, ms]) {
    const el = this.view(id);
    if (!el) return;
    el._navShader = layer ? { layer, ms } : null;
  }

  /**
   * A page's or a dialog's change through its `transitionShader` over
   * `host` (the stack, the root): `upper` (the page that comes or goes,
   * the dialog) and what is before it is its `sample_to`, what is before it
   * alone its `sample_from`, and `nsh.progress` how much of the upper side
   * shows: 0 to 1, or 1 to 0 when `reverse`. The views are where they end
   * at once under it. Calls `done` when it ends; false where it cannot run
   * (`shaderDraws`, or a first frame the browser refuses) and when the
   * user asks for less motion: the page's or the dialog's own motion runs
   * then. One that still runs over `host` ends first (its `done` runs), so
   * the new one starts from where it ends.
   */
  shaderNav(host, upper, nav, reverse, done) {
    this.endNavShader(host);
    if (this.reduceMotion()) return false;
    const r = host.getBoundingClientRect();
    if (!r.width || !r.height || !this.shaderDraws(nav.layer)) return false;
    this.moving = undefined;
    // In the host's own points, whatever transforms it is under.
    this.watchPaint();
    const [w, h] = this.turned(host) ? [host.offsetWidth, host.offsetHeight] : [r.width, r.height];
    const o = document.createElement("div");
    o.className = "nsh-nav-shader";
    Object.assign(o.style, { position: "absolute", left: "0", top: "0", width: `${w}px`, height: `${h}px`, zIndex: "2147483001", pointerEvents: "none" });
    const canvas = document.createElement("canvas");
    canvas.className = "nsh-fill";
    canvas._shaderOutput = true;
    o.append(canvas);
    const layer = { ...nav.layer, role: 2, overflow: 0 };
    o._frame = [0, 0, w, h];
    o._shaderCanvas = canvas;
    o._shaderVisible = true;
    o._shader = {
      layer,
      words: new Uint32Array(layer.words),
      kept: 0,
      since: performance.now(),
      dirty: true,
      progress: reverse ? 1 : 0,
      running: {
        start: performance.now(),
        ms: Math.max(1, nav.ms),
        reverse,
        done: () => {
          o.remove();
          if (host._navOverlay === o) host._navOverlay = null;
          done?.();
        },
      },
      pictures: [null, null, null, null],
      fresh: [false, false, true, true],
      textures: [null, null, null, null],
      stale: 0,
      reads: 0,
      nav: true,
    };
    const from = this.pictureCanvas(o, 2, [w, h, 0]);
    this.paintHost(from.cx, host, upper, null);
    const to = this.pictureCanvas(o, 3, [w, h, 0]);
    this.paintHost(to.cx, host, null, null);
    host.append(o);
    if (!this.renderShader(o, performance.now())) {
      o.remove();
      this.freeTextures(o._shader);
      return false;
    }
    host._navOverlay = o;
    this.shaderViews.add(o);
    this.shaderStarted(o);
    // Its frames end it (`shaderFrame`); without them (a hidden tab) this
    // does, and the change is reported on time all the same.
    const running = o._shader.running;
    setTimeout(() => { if (o._shader.running === running) this.endTransition(o); }, running.ms + LATE_MS);
    return true;
  }

  /**
   * A page's or a dialog's change through its shader that still runs over
   * `host` (a stack, the root) ends at once, settled and reported: another
   * change of it starts from there.
   */
  endNavShader(host) {
    const o = host?._navOverlay;
    if (o?._shader?.running) this.endTransition(o);
  }

  /**
   * Paints `host`'s children up to `stop` for a picture: an effect's (or
   * the root with a screen effect) as they show without the effect, and so
   * those of the effects a stop is in: its backdrop is what is under it
   * there, which the effect's own output replaces only on the screen. `cx`
   * is in points from the top-left of `over`: `host` itself, a view in it
   * (a backdrop's reader), or a point of the window (`{ left, top }`) for a
   * host under no transform. The picture is in the own coordinates of
   * `over`, so it is the same whatever the transforms above it are.
   */
  paintHost(cx, host, stop, owner, over = host) {
    // A canvas changed since the last frame shows its new drawing.
    this.flushDraws();
    this.watchPaint();
    let touched = 0;
    for (let n = host; n; n = n.parentElement) touched = this.stampOf(n, touched);
    const lifted = host.classList.contains("nsh-fx") ? [host] : [];
    for (const el of stop instanceof Map ? stop.keys() : stop ? [stop] : []) {
      for (let n = this.effectAbove(el, host); n; n = this.effectAbove(n, host)) if (!lifted.includes(n)) lifted.push(n);
    }
    for (const el of lifted) {
      el.classList.add("nsh-painting");
      el.classList.remove("nsh-fx");
    }
    try {
      const view = over === host || over.parentElement !== undefined;
      if (!view || !this.turned(over)) {
        this.paintTree(cx, host, view ? over.getBoundingClientRect() : over, 1, stop, owner, touched);
        return;
      }
      if (over !== host) {
        // The host as it is seen from `over`.
        const back = this.placeIn(over, host).inverse();
        if (!Number.isFinite(back.a)) return;
        cx.transform(back.a, back.b, back.c, back.d, back.e, back.f);
      }
      this.paintTree(cx, host, host.getBoundingClientRect(), 1, stop, owner, touched, over === host || this.turned(host) ? contentOrigin(host, 0, 0) : null);
    } finally {
      for (const el of lifted) {
        el.classList.add("nsh-fx");
        el.classList.remove("nsh-painting");
      }
      // Lifting and putting back the class is the picture's own
      // doing, which changes no style it keeps.
      this._paintObserver.takeRecords();
    }
  }

  /** The nearest view above `el` and in `host` whose effect hides its children (`nsh-fx`); null for none. */
  effectAbove(el, host) {
    for (let n = el.parentElement; n && n !== host; n = n.parentElement) if (n.classList.contains("nsh-fx")) return n;
    return null;
  }

  /**
   * Whether `el` or an ancestor (the page's around the root among them) is
   * rotated, scaled (by a CSS `zoom` too) or skewed: its rectangle in the
   * window is then not its box. A move alone does not count.
   */
  turned(el) {
    const path = [];
    for (let n = el; n; n = n.parentElement) path.push(n);
    // Kept styles are the root's and what it holds (`watchPaint`).
    let kept = false;
    let touched = 0;
    for (let i = path.length - 1; i >= 0; i--) {
      const n = path[i];
      kept ||= n === this.root;
      touched = this.stampOf(n, touched);
      if (kept) {
        const { transform, zoom } = this.paintStyle(n, touched);
        if (transform?.turns || zoom !== 1) return true;
        continue;
      }
      const cs = getComputedStyle(n);
      if (paintTransform(cs, n)?.turns || zoomIn(cs) !== 1) return true;
    }
    return false;
  }

  /** The matrix from `el`'s own points (from its top-left) to `host`'s, which holds it: layout and transforms between them. */
  placeIn(el, host) {
    const path = [];
    for (let n = el; n !== host; n = n.parentElement) path.push(n);
    const m = new DOMMatrix();
    let at = contentOrigin(host, 0, 0);
    let x = 0, y = 0;
    for (let i = path.length - 1; i >= 0; i--) {
      const n = path[i];
      const cs = getComputedStyle(n);
      const zoom = zoomIn(cs);
      if (zoom !== 1) {
        // From here on in its own points.
        m.translateSelf(at[0], at[1]);
        m.scaleSelf(zoom);
        at = [0, 0];
      }
      const box = layoutBox(n);
      x = at[0] + box[0];
      y = at[1] + box[1];
      const t = paintTransform(cs, n);
      if (t) {
        m.translateSelf(x + t.x, y + t.y);
        m.multiplySelf(new DOMMatrix(t.matrix));
        m.translateSelf(-x - t.x, -y - t.y);
      }
      at = contentOrigin(n, x, y);
    }
    return m.translateSelf(x, y);
  }

  /**
   * Notices the changes in the surface that make a kept paint style
   * (`paintStyle`) stale: each mutation stamps its element (`_touched`),
   * which stales its own style and its descendants'; a change of the color
   * scheme stales all. Called before painting reads any: what changed since
   * the last picture is read again, and `moving` holds the elements an
   * animation or a CSS transition of the browser's runs on now, whose
   * styles change with no mutation (null for none), each with whether that
   * changes the styles of what it holds too (`inherits`). Listing those costs as
   * much as there are, so all the pictures of a frame share one list:
   * what takes pictures forgets it first (`moving` undefined).
   */
  watchPaint() {
    if (this.moving === undefined) {
      const running = this.root?.getAnimations?.({ subtree: true });
      this.moving = running?.length ? new Map() : null;
      for (const a of running ?? []) {
        const el = a.effect?.target;
        if (el) this.moving.set(el, this.moving.get(el) || inherits(a));
      }
    }
    if (this._paintObserver) {
      this.touchAll(this._paintObserver.takeRecords());
      return;
    }
    this.paintGen = 0;
    this.paintReset = 0;
    this._paintObserver = new MutationObserver((list) => this.touchAll(list));
    this._paintObserver.observe(this.root, { subtree: true, childList: true, attributes: true });
    this._paintScheme = () => {
      this.paintReset = ++this.paintGen;
    };
    globalThis.matchMedia?.("(prefers-color-scheme: dark)").addEventListener?.("change", this._paintScheme);
  }

  /** Stamps the elements `list`'s mutations changed (`watchPaint`). */
  touchAll(list) {
    for (const m of list) if (m.type !== "characterData") m.target._touched = ++this.paintGen;
  }

  /** The newest stamp of `el` and of what is above it, whose own is `above`; `Infinity` while an animation changes what they pass down. */
  stampOf(el, above) {
    return this.moving?.get(el) ? Infinity : Math.max(above, el._touched ?? 0);
  }

  /**
   * What `el` paints with from its computed style, kept until a change
   * reaches it: `touched` is the newest stamp of it and its ancestors
   * (`watchPaint`), so a picture taken again reads the styles of what
   * changed only. A style that changes with no mutation is not kept: while
   * the browser animates the element (`moving`) or one it inherits from
   * (`touched` is `Infinity`, `stampOf`), and while an effect hides it,
   * which puts it at an opacity that is not its own.
   */
  paintStyle(el, touched) {
    const passing = touched === Infinity || this.moving?.has(el) || el.parentElement?.classList?.contains("nsh-fx");
    const kept = passing ? null : el._paintStyle;
    if (kept && kept.stamp >= touched && kept.stamp >= this.paintReset) return kept;
    const cs = getComputedStyle(el);
    const visibleColor = (c) => c && c !== "transparent" && !/rgba\([^)]*,\s*0\)$/.test(c);
    const side = (w, st, col) => {
      const n = parseFloat(w) || 0;
      return n > 0 && st !== "none" && st !== "hidden" && visibleColor(col) ? [n, col] : null;
    };
    const bg = cs.backgroundColor;
    const borders = [
      side(cs.borderTopWidth, cs.borderTopStyle, cs.borderTopColor),
      side(cs.borderRightWidth, cs.borderRightStyle, cs.borderRightColor),
      side(cs.borderBottomWidth, cs.borderBottomStyle, cs.borderBottomColor),
      side(cs.borderLeftWidth, cs.borderLeftStyle, cs.borderLeftColor),
    ];
    const border = borders[0] && borders.every((b) => b && b[0] === borders[0][0] && b[1] === borders[0][1])
      ? borders[0]
      : null;
    const ow = parseFloat(cs.outlineWidth) || 0;
    const outline = ow > 0 && cs.outlineStyle !== "none" && cs.outlineStyle !== "hidden" && visibleColor(cs.outlineColor)
      ? [ow, cs.outlineColor, parseFloat(cs.outlineOffset) || 0]
      : null;
    const style = {
      stamp: this.paintGen,
      shown: cs.display !== "none",
      opacity: Number(cs.opacity),
      hidden: cs.visibility === "hidden",
      radii: [cs.borderTopLeftRadius, cs.borderTopRightRadius, cs.borderBottomRightRadius, cs.borderBottomLeftRadius]
        .map((v) => parseFloat(v) || 0),
      background: visibleColor(bg) ? bg : null,
      border,
      borders: border ? null : borders.some(Boolean) ? borders : null,
      outline,
      clips: cs.overflowX !== "visible" || cs.overflowY !== "visible",
      // Empty beside a setting the shorthand has no place for (`font-variant-numeric`).
      font: cs.font || longhandFont(cs),
      caps: cs.fontVariantCaps && cs.fontVariantCaps !== "normal" ? cs.fontVariantCaps : null,
      spacing: parseFloat(cs.letterSpacing) || 0,
      tabular: /tabular-nums/.test(cs.fontVariantNumeric) || /"tnum"(?! 0)/.test(cs.fontFeatureSettings),
      // A run's font as the engine measured it, by which `metrics` keeps its ascent.
      measured: el.classList.contains("nsh-run") ? runFont(el.classList[1]) : null,
      color: cs.color,
      objectFit: cs.objectFit,
      objectPosition: cs.objectPosition,
      transform: paintTransform(cs, el),
      zoom: zoomIn(cs),
    };
    if (!passing) el._paintStyle = style;
    return style;
  }

  /** A shader view's box: its size in points and its overflow, `[w, h, m]`. */
  shaderBox(el) {
    const s = el._shader;
    if (s.layer.role >= 3) return this.size?.[0] > 0 ? [this.size[0], this.size[1], 0] : null;
    if (!el._frame) return null;
    return [el._frame[2], el._frame[3], Math.max(0, s.layer.overflow || 0)];
  }

  /**
   * Device pixels per point of a view's pictures: a fill's `renderScale`
   * scales them as it scales its output, as the shader samples them by
   * position (painting and uploading them is most of a backdrop's cost).
   */
  pictureRatio(s) {
    return (devicePixelRatio || 1) * (s.layer.renderScale ?? 1);
  }

  /** The canvas of a view's picture `input`, covering its box and the overflow around it; its context in points from the view's top-left. */
  pictureCanvas(el, input, box) {
    const s = el._shader;
    const c = (s.pictures[input] ??= document.createElement("canvas"));
    s.fresh[input] = true;
    c._paintedAt = performance.now();
    return { canvas: c, cx: this.clearPicture(s, c, box) };
  }

  /** Has `canvas` the size of a view's pictures and empty; its context as `pictureCanvas` gives it. */
  clearPicture(s, canvas, [w, h, m]) {
    const ratio = this.pictureRatio(s);
    const pw = Math.max(1, Math.round((w + 2 * m) * ratio));
    const ph = Math.max(1, Math.round((h + 2 * m) * ratio));
    const cx = canvas.getContext("2d");
    // Setting a canvas's size reallocates it: only when the size changes,
    // else the picture is cleared and drawn again in place.
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    } else {
      cx.setTransform(1, 0, 0, 1, 0, 0);
      cx.clearRect(0, 0, pw, ph);
    }
    cx.setTransform(ratio, 0, 0, ratio, m * ratio, m * ratio);
    return cx;
  }

  /**
   * Paints a view's content (`input` 0) or its backdrop (1): the surface up
   * to the view (what draws after it is above it), as it shows without a
   * screen effect.
   */
  paintPicture(el, input, cx) {
    cx.canvas._letters = false;
    if (input) this.paintHost(cx, this.root, el, this.root, el);
    else {
      const host = this.shaderHost(el);
      this.paintHost(cx, host, null, host);
    }
  }

  /**
   * Has the pictures with letters that did not change for `LETTERS_REST_MS`
   * painted in main memory (`letterCanvas`), without a frame that takes
   * long: one after the other, the oldest first (one that shows another
   * was painted after it), and each in two steps, as painting and uploading
   * it take about as long: it is painted beside the one in use, and copied
   * onto that some frames later, if it did not change until then. Copying
   * does no harm to a letter, and a canvas on the GPU is uploaded faster.
   */
  settleLetters() {
    this.settleTimer = null;
    const ready = this._settled;
    this._settled = null;
    let el = null;
    let input = 0;
    let at = Infinity;
    for (const view of this.shaderViews) {
      const s = view._shader;
      // One out of sight waits until a frame draws it again (`shaderFrame`).
      if (!s || !view.isConnected || !view._shaderVisible) continue;
      for (const n of [0, 1]) {
        // One that is due for painting is not at rest; the canvas of one
        // unchanged for long may be gone (`dropStillPictures`).
        const painted = s.pictures[n]?._paintedAt ?? 0;
        if (s.loose & ~s.stale & (1 << n) && painted < at) [el, input, at] = [view, n, painted];
      }
    }
    const s = el?._shader;
    const box = el && this.shaderBox(el);
    const use = ready && box && ready.s === s && ready.input === input && ready.at === at;
    if (use) {
      const { cx } = this.pictureCanvas(el, input, box);
      cx.setTransform(1, 0, 0, 1, 0, 0);
      cx.drawImage(ready.canvas, 0, 0);
      s.loose &= ~(1 << input);
      this.shaderDirty(el);
      this.settleLater(LETTERS_STEP_MS);
    }
    if (ready) freeCanvas(ready.canvas);
    if (!el || use) return;
    const left = at + LETTERS_REST_MS - performance.now();
    if (left > 0) {
      this.settleLater(left);
      return;
    }
    if (!box) {
      s.loose &= ~(1 << input);
      this.settleLater(LETTERS_STEP_MS);
      return;
    }
    const canvas = letterCanvas();
    this.moving = undefined;
    const cx = this.clearPicture(s, canvas, box);
    // As on the picture in use, an element outside the page: an
    // `OffscreenCanvas` would write as the document does (its `dir`, `lang`).
    cx.direction = "ltr";
    cx.lang = "";
    this.paintPicture(el, input, cx);
    // Holds no view until the next frame.
    this.moving = undefined;
    try {
      // The browser keeps the operations and draws them when the pixels are
      // asked for: now, not in the frame that uploads them.
      canvas.getContext("2d").getImageData(0, 0, 1, 1);
      this._settled = { s, input, at, canvas };
    } catch {
      // Tainted, so WebGL would refuse it (`renderShader`): the one in use stays.
      freeCanvas(canvas);
      s.loose &= ~(1 << input);
    }
    this.settleLater(LETTERS_STEP_MS);
  }

  /** Has `settleLetters` run in `ms`, unless it is to run already. */
  settleLater(ms) {
    this.settleTimer ??= setTimeout(() => this.settleLetters(), Math.ceil(ms));
  }

  /** Watches what a view's shader pictures: its children (or the surface for a screen's) and what is behind it. */
  watchInputs(el) {
    const s = el._shader;
    const role = s.layer.role;
    const host = this.shaderHost(el);
    const content = role !== 0 && (s.reads & (role === 2 || role === 4 ? 8 : 1));
    const backdrop = s.reads & 2;
    if (content && !el._contentObserver) {
      const mark = (list) => {
        if (list && !this.shownChange(list)) return;
        if (!el._shader) return;
        el._shader.stale |= el._shader.reads & 9;
        this.shaderDirty(el);
      };
      el._contentObserver = new MutationObserver(mark);
      el._contentObserver.observe(host, { subtree: true, childList: true, attributes: true, attributeOldValue: true, characterData: true });
      el._contentMark = () => mark();
      host.addEventListener("scroll", el._contentMark, true);
      host.addEventListener("load", el._contentMark, true);
    }
    this.backdrops ??= new Set();
    if (backdrop) this.backdrops.add(el);
    else this.backdrops.delete(el);
    this.watchBackdrops();
    s.stale |= s.reads;
  }

  /** Whether mutations change what shows: not a shader's own canvas, nor painting's class toggles (`paintHost`). */
  shownChange(list) {
    const plain = (c) => (c ?? "").split(" ").filter((n) => n && n !== "nsh-fx" && n !== "nsh-painting").join(" ");
    return list.some((m) => !(m.target._shaderOutput || m.target.parentElement?._shaderOutput ||
      (m.type === "attributes" && m.attributeName === "class" && plain(m.oldValue) === plain(m.target.getAttribute("class")))));
  }

  /** A change anywhere in the surface changes what is behind every backdrop shader. */
  watchBackdrops() {
    const backdrops = this.backdrops ?? new Set();
    for (const el of backdrops) if (!el._shader) backdrops.delete(el);
    const wanted = backdrops.size > 0;
    if (wanted && !this._backdropObserver) {
      const mark = (list) => {
        if (list && !this.shownChange(list)) return;
        for (const el of this.backdrops) {
          if (!el._shader) continue;
          el._shader.stale |= 2;
          this.shaderDirty(el);
        }
      };
      this._backdropObserver = new MutationObserver(mark);
      this._backdropObserver.observe(this.root, { subtree: true, childList: true, attributes: true, attributeOldValue: true, characterData: true });
      this._backdropMark = () => mark();
      this.root.addEventListener("scroll", this._backdropMark, true);
      this.root.addEventListener("load", this._backdropMark, true);
      // A CSS transition (an image's fade in) changes no attribute as it ends:
      // what is behind would keep its first moment. An effect's children are
      // painted without theirs (`paintHost`), and one of their opacity also
      // runs each time a picture hides them again: marking for it would
      // take pictures without end.
      this._backdropEnd = (e) => {
        if (e.propertyName !== "opacity" || !e.target.parentElement?.classList.contains("nsh-fx")) mark();
      };
      this.root.addEventListener("transitionend", this._backdropEnd, true);
    } else if (!wanted && this._backdropObserver) {
      this._backdropObserver.disconnect();
      this.root.removeEventListener("scroll", this._backdropMark, true);
      this.root.removeEventListener("load", this._backdropMark, true);
      this.root.removeEventListener("transitionend", this._backdropEnd, true);
      this._backdropObserver = this._backdropMark = this._backdropEnd = null;
    }
  }

  /**
   * Paints, once for several views, the backdrops due this frame
   * (`stale & 2`): the surface is painted once over the union of their
   * boxes and each picture is copied out of it when painting reaches its
   * view (`paintTree` with a map of stops), the pixels painting up to that
   * view gives there. Views close to each other share one painting
   * (`backdropSets`); the others paint their own in `paintInputs`.
   */
  shareBackdrops() {
    const due = [];
    const others = [];
    for (const el of this.shaderViews) {
      const s = el._shader;
      if (!s || !el.isConnected || !el._shaderVisible || s.nav || s.failed || s.layer.role >= 3) continue;
      const runs = (s.layer.animated && s.since != null) || Boolean(s.running);
      if (!(s.dirty || runs || s.stale)) continue;
      const box = this.shaderBox(el);
      if (!box || !this.shaderDraws(s.layer, el)) continue;
      if (s.stale & 2) due.push({ el, box });
      else others.push({ el, box });
    }
    if (due.length < 2) return;
    this.watchPaint();
    const drawn = [...due, ...others];
    for (const d of drawn) {
      const [w, h, m] = d.box;
      const r = d.el.getBoundingClientRect();
      d.x = r.left - m;
      d.y = r.top - m;
      d.right = r.right + m;
      d.bottom = r.bottom + m;
      d.ratio = this.pictureRatio(d.el._shader);
      d.effect = this.effectAbove(d.el, this.root);
      d.pw = Math.max(1, Math.round((w + 2 * m) * d.ratio));
      d.ph = Math.max(1, Math.round((h + 2 * m) * d.ratio));
    }
    const meets = (a, b) => a.x < b.right && b.x < a.right && a.y < b.bottom && b.y < a.bottom;
    // One under a transform paints its own, in its own coordinates.
    const apart = due.filter((d) => !drawn.some((o) => o !== d && meets(d, o)) && !this.turned(d.el));
    if (apart.length < 2) return;
    for (const set of this.backdropSets(apart)) {
      const { x, y, w, h, at, ratio } = set;
      const c = (this._sharedBackdrop ??= document.createElement("canvas"));
      const cx = c.getContext("2d");
      c._letters = false;
      c._part = { width: w, height: h };
      const limit = 4 * w * h;
      if (c.width >= w && c.height >= h && c.width * c.height <= limit) {
        cx.setTransform(1, 0, 0, 1, 0, 0);
        cx.clearRect(0, 0, w, h);
      } else {
        const gw = Math.max(c.width || 0, w);
        const gh = Math.max(c.height || 0, h);
        c.width = gw * gh <= limit ? gw : w;
        c.height = gw * gh <= limit ? gh : h;
      }
      cx.setTransform(ratio, 0, 0, ratio, 0, 0);
      const stops = new Map();
      for (const [d, [ox, oy]] of at) {
        const snap = () => {
          const picture = this.pictureCanvas(d.el, 1, d.box);
          picture.cx.setTransform(1, 0, 0, 1, 0, 0);
          picture.cx.drawImage(c, ox, oy, d.pw, d.ph, 0, 0, d.pw, d.ph);
        };
        stops.set(d.el, snap);
        d.el._shader.stale &= ~2;
        d.el._shader.loose &= ~2;
      }
      // The surface up to each view, as it shows without a screen effect.
      this.paintHost(cx, this.root, stops, this.root, { left: x, top: y });
      // Views painting never reached (in a subtree that does not show) have
      // the whole surface, as painting up to them gives.
      for (const snap of stops.values()) snap();
      if (c._letters) for (const [d] of at) d.el._shader.loose |= 2;
    }
  }

  /**
   * The sets of backdrops (`shareBackdrops`) one painting can serve: each
   * starts on a whole pixel of their union, which covers at most twice
   * their pixels (painting costs about as much as the pixels it covers, so
   * views far apart paint their own). Greedy, in order; only sets of two or
   * more, each with its union in points and pixels and where each picture
   * starts in it.
   */
  backdropSets(due) {
    const whole = (v) => Math.abs(v - Math.round(v)) < 1e-3;
    const sets = [];
    for (const d of due) {
      const px = d.pw * d.ph;
      const ratio = d.ratio;
      let joined = false;
      for (const set of sets) {
        // One painting has one scale: only views at the same one share it.
        if (set.ratio !== ratio) continue;
        // And lifts the same effects (`paintHost`): a view outside one sees its output.
        if (set.effect !== d.effect) continue;
        const dx = (d.x - set.x) * ratio;
        const dy = (d.y - set.y) * ratio;
        if (!whole(dx) || !whole(dy)) continue;
        const nx = dx < 0 ? d.x : set.x;
        const nw = dx < 0 ? Math.max(set.w + Math.round(-dx), d.pw) : Math.max(set.w, Math.round(dx) + d.pw);
        const ny = dy < 0 ? d.y : set.y;
        const nh = dy < 0 ? Math.max(set.h + Math.round(-dy), d.ph) : Math.max(set.h, Math.round(dy) + d.ph);
        const nown = set.own + px;
        if (nw * nh > 2 * nown) continue;
        set.x = nx;
        set.y = ny;
        set.w = nw;
        set.h = nh;
        set.own = nown;
        set.members.push(d);
        joined = true;
        break;
      }
      if (!joined) sets.push({ members: [d], x: d.x, y: d.y, w: d.pw, h: d.ph, own: px, ratio, effect: d.effect });
    }
    const out = [];
    for (const set of sets) {
      if (set.members.length < 2) continue;
      const { ratio } = set;
      const at = set.members.map((d) => [d, [Math.round((d.x - set.x) * ratio), Math.round((d.y - set.y) * ratio)]]);
      out.push({ x: set.x, y: set.y, w: set.w, h: set.h, at, ratio });
    }
    return out;
  }

  /** Paints the pictures a view's shader reads that changed: its children (content, or a running transition's `to`) and what is behind it. */
  paintInputs(el) {
    const s = el._shader;
    const stale = s.stale;
    s.stale = 0;
    const role = s.layer.role;
    const box = this.shaderBox(el);
    if (!stale || !box || s.nav) return;
    const transition = role === 2 || role === 4;
    if (transition && stale & 8 && s.running && !s.running.held) {
      const host = this.shaderHost(el);
      this.paintHost(this.pictureCanvas(el, 3, box).cx, host, null, host);
    }
    for (const input of [0, 1]) {
      if (!(stale & (1 << input)) || (input === 0 && (transition || role === 0))) continue;
      const { canvas, cx } = this.pictureCanvas(el, input, box);
      this.paintPicture(el, input, cx);
      s.loose = canvas._letters ? s.loose | (1 << input) : s.loose & ~(1 << input);
    }
  }

  /**
   * Paints `node`'s children into `cx`, in points from `base`'s top-left:
   * backgrounds, rounded corners, borders, outlines, images, canvases (other
   * shaders' pictures among them), text runs and their clipping, with
   * their opacities and transforms (perspective as it is at the
   * transform's origin). Stops at `stop` (returns true); skips `owner`'s own
   * shader canvas. Gradients and shadows are left out. Boxes are the
   * window's rectangles where nothing is transformed; from a rotated,
   * scaled (by a CSS `zoom` too) or skewed view down they are its layout's, drawn through its
   * matrix, and `within` is where `node`'s content starts in `cx`. `stop`
   * can be a `Map` of elements to callbacks instead (`shareBackdrops`):
   * each is called where painting would stop at its element, which leaves
   * the map; painting stops once the map is empty.
   */
  paintTree(cx, node, base, opacity, stop, owner, touched = Infinity, within = null) {
    const stops = stop instanceof Map ? stop : null;
    const veiled = node.classList?.contains("nsh-fx");
    for (const child of node.children) {
      if (stops) {
        const snap = stops.get(child);
        if (snap) {
          snap();
          stops.delete(child);
          if (stops.size === 0) return true;
        }
      } else if (child === stop) return true;
      if (node._kind === "image" && node._tint && node._src && (child === node._img || (child === node._ph && node._loaded))) continue;
      if (child._shaderOutput && (child.parentElement === owner || child.classList.contains("nsh-fx-out") && !child.parentElement.classList.contains("nsh-fx"))) continue;
      if (child.classList.contains("nsh-nav-shader")) continue;
      // An effect's output shows in place of its children.
      if (veiled && !child.classList.contains("nsh-fx-out")) continue;
      const stamp = this.stampOf(child, touched);
      const cs = this.paintStyle(child, stamp);
      if (!cs.shown) continue;
      const t = cs.transform;
      const alpha = opacity * cs.opacity;
      if (alpha <= 0 || cs.hidden || t?.away) {
        if (stops) {
          for (const [el, snap] of stops) {
            if (child.contains(el)) {
              snap();
              stops.delete(el);
            }
          }
          if (stops.size === 0) return true;
        } else if (stop && child.contains(stop)) return true;
        continue;
      }
      // Boxes come from the layout the first one reads (painting writes
      // nothing that would lay it out again).
      let at = within;
      const zoom = cs.zoom;
      if ((t?.turns || zoom !== 1) && !at) {
        const r = node.getBoundingClientRect();
        at = contentOrigin(node, r.left - base.left, r.top - base.top);
      }
      let x, y, w, h;
      if (at) {
        [x, y, w, h] = layoutBox(child);
        // Zoomed, it and what it holds are painted in its own points.
        if (zoom === 1) {
          x += at[0];
          y += at[1];
        }
      } else {
        const r = child.getBoundingClientRect();
        x = r.left - base.left;
        y = r.top - base.top;
        w = r.width;
        h = r.height;
      }
      const radii = cs.radii.map((v) => Math.min(v, w / 2, h / 2));
      const shape = () => {
        cx.beginPath();
        cx.roundRect(x, y, w, h, radii);
      };
      cx.save();
      if (zoom !== 1) {
        cx.translate(at[0], at[1]);
        cx.scale(zoom, zoom);
      }
      if (at && t) {
        cx.translate(x + t.x, y + t.y);
        cx.transform(...t.matrix);
        cx.translate(-x - t.x, -y - t.y);
      }
      cx.globalAlpha = alpha;
      // `applyTint` puts `background-color` on the view to feed its CSS mask.
      const tinted = child._kind === "image" && Boolean(child._tint && child._src);
      if (cs.background && !tinted) {
        cx.fillStyle = cs.background;
        shape();
        cx.fill();
      }
      if (cs.border) {
        const [bw, color] = cs.border;
        cx.strokeStyle = color;
        cx.lineWidth = bw;
        cx.beginPath();
        cx.roundRect(x + bw / 2, y + bw / 2, Math.max(0, w - bw), Math.max(0, h - bw), radii.map((v) => Math.max(0, v - bw / 2)));
        cx.stroke();
      } else if (cs.borders) {
        const [top, right, bottom, left] = cs.borders;
        const strokeSide = (entry, x1, y1, x2, y2) => {
          cx.strokeStyle = entry[1];
          cx.lineWidth = entry[0];
          cx.beginPath();
          cx.moveTo(x1, y1);
          cx.lineTo(x2, y2);
          cx.stroke();
        };
        if (top) strokeSide(top, x, y + top[0] / 2, x + w, y + top[0] / 2);
        if (right) strokeSide(right, x + w - right[0] / 2, y, x + w - right[0] / 2, y + h);
        if (bottom) strokeSide(bottom, x, y + h - bottom[0] / 2, x + w, y + h - bottom[0] / 2);
        if (left) strokeSide(left, x + left[0] / 2, y, x + left[0] / 2, y + h);
      }
      if (cs.outline) {
        const [ow, color, offset] = cs.outline;
        const delta = offset + ow / 2;
        cx.strokeStyle = color;
        cx.lineWidth = ow;
        cx.beginPath();
        cx.roundRect(
          x - delta,
          y - delta,
          Math.max(0, w + 2 * delta),
          Math.max(0, h + 2 * delta),
          radii.map((v) => (v > 0 ? Math.max(0, v + delta) : 0)),
        );
        cx.stroke();
      }
      if (child.tagName === "IMG") {
        if (child.complete && child.naturalWidth && this.paintable(child)) this.paintImage(cx, child, cs, x, y, w, h, radii);
      } else if (tinted) {
        this.paintTintedImage(cx, child, x, y, w, h, radii);
      } else if (child.tagName === "CANVAS") {
        const letters = node._canvas === child && node._letters && cx.canvas._letters !== undefined && reaches(cx, x, y, w, h);
        if (letters) cx.canvas._letters = true;
        // Its drawing once more, for this picture alone: the page's own
        // canvas stays on the GPU, where it is redrawn fast.
        const drawn = letters && cx.canvas._steady ? this.steadyDrawing(node) : child;
        // One a cross-origin image tainted (`draw`) would taint the
        // picture, which WebGL then refuses to upload.
        if (drawn.width && drawn.height && !drawn._tainted) {
          // A fill's canvas inherits its view's rounded corners.
          cx.save();
          shape();
          cx.clip();
          cx.drawImage(drawn, x, y, w, h);
          cx.restore();
        }
        if (drawn !== child) freeCanvas(drawn);
      } else if (child.classList.contains("nsh-run")) {
        // A run that only carries an attachment's copy text has no letters to paint.
        if (child.textContent) {
          if (cx.canvas._letters === false) cx.canvas._letters = reaches(cx, x, y, w, h);
          this.paintRun(cx, child, cs, x, y, w);
        }
      }
      // A view that clips its content (a scroll view among them) clips it here too.
      if (cs.clips) {
        shape();
        cx.clip();
      }
      const done = this.paintTree(cx, child, base, alpha, stop, owner, stamp, at && contentOrigin(child, x, y));
      cx.restore();
      if (done) return true;
    }
    return false;
  }

  /** A text run in its box `w` wide: its glyphs as the DOM draws them, as far as canvas can. */
  paintRun(cx, run, cs, x, y, w) {
    cx.font = cs.font;
    cx.fillStyle = cs.color;
    cx.textBaseline = "alphabetic";
    if (cs.caps) cx.fontVariantCaps = cs.caps;
    if (cs.spacing) cx.letterSpacing = `${cs.spacing}px`;
    // The spaces of a justified line, as wide as on the page.
    cx.wordSpacing = run.style.wordSpacing || "0px";
    cx.direction = run.classList.contains("nsh-rtl") ? "rtl" : "ltr";
    cx.textAlign = "left";
    const text = run.textContent;
    // Its baseline as the DOM lays it out, which canvas rounds otherwise (`fontMetrics`).
    let ascent = this.metricsCache?.get(cs.measured)?.[0];
    if (ascent == null) {
      const m = cx.measureText(text);
      ascent = m.fontBoundingBoxAscent ?? m.actualBoundingBoxAscent;
    }
    // Its glyphs sit `_lead` below its top in a line box of its line's height.
    const baseline = y + (run._lead ?? 0) + ascent;
    const apart = cs.spacing && !("letterSpacing" in cx);
    if (!apart && !(cs.tabular && /[0-9]/.test(text))) {
      cx.fillText(text, x, baseline);
      return;
    }
    let kept = run._pieces;
    if (kept?.cs !== cs || kept.text !== text || kept.w !== w) {
      kept = run._pieces = { cs, text, w, at: placePieces(cx, text, w, cs.tabular, apart ? cs.spacing : 0) };
    }
    for (const [piece, dx] of kept.at) cx.fillText(piece, x + dx, baseline);
  }

  /** Whether an image can be painted without tainting the picture (same origin, `data:` or CORS). */
  paintable(img) {
    const src = img.currentSrc || img.src;
    // A `data:` URL's origin reads "null", but its image never taints.
    if (src.startsWith("data:")) return true;
    try {
      return new URL(src, location.href).origin === location.origin || img.crossOrigin != null;
    } catch {
      return false;
    }
  }

  /** An image in its box, fitted and placed as its `object-fit` and `object-position` say. */
  paintImage(cx, img, cs, x, y, w, h, radii) {
    // In points, as `imageClass` shows it: where it zooms the image out, the
    // box and the position's lengths are in the file's pixels already.
    const density = (cs.zoom ?? 1) === 1 ? img._density ?? 1 : 1;
    const iw = img.naturalWidth / density, ih = img.naturalHeight / density;
    let dw = w, dh = h;
    const fit = cs.objectFit;
    if (fit === "contain" || fit === "cover" || fit === "scale-down") {
      const s = fit === "cover" ? Math.max(w / iw, h / ih) : Math.min(w / iw, h / ih, fit === "scale-down" ? 1 : Infinity);
      dw = iw * s;
      dh = ih * s;
    } else if (fit === "none") {
      dw = iw;
      dh = ih;
    }
    cx.save();
    cx.beginPath();
    cx.roundRect(x, y, w, h, radii);
    cx.clip();
    const [px, py] = objectPosition(cs.objectPosition);
    cx.drawImage(
      img,
      x + (w - dw) * px.share + px.length,
      y + (h - dh) * py.share + py.length,
      dw, dh,
    );
    cx.restore();
  }

  /** A tinted `<Image>` (`applyTint` hides its `<img>` under a CSS mask), composited on a scratch canvas. */
  paintTintedImage(cx, el, x, y, w, h, radii) {
    const img = el._img;
    if (!(w > 0 && h > 0) || el._loaded === false || !img?.complete || !img.naturalWidth || !this.paintable(img)) return;
    const density = img._density ?? 1;
    const iw = img.naturalWidth / density;
    const ih = (img.naturalHeight || img.naturalWidth) / density;
    if (!(iw > 0 && ih > 0)) return;
    const m = cx.getTransform?.();
    let sx, sy;
    if (m && Number.isFinite(m.a) && Number.isFinite(m.d)) {
      sx = Math.hypot(m.a, m.b);
      sy = Math.hypot(m.c, m.d);
    } else {
      sx = sy = globalThis.devicePixelRatio || 1;
    }
    const pw = Math.min(4096, Math.round(w * sx));
    const ph = Math.min(4096, Math.round(h * sy));
    if (!(pw > 0 && ph > 0)) return;
    // A picture painted in main memory (`letterCanvas`) would read a scratch on the GPU back, icon by icon.
    const key = cx.canvas?._steady ? "_steadyTintCanvas" : "_tintCanvas";
    let c = this[key];
    let tcx = c?.getContext?.("2d");
    if (!tcx) {
      const next = cx.canvas?._steady ? letterCanvas() : globalThis.document?.createElement?.("canvas");
      tcx = next?.getContext?.("2d");
      if (!tcx) return;
      this[key] = c = next;
    }
    const limit = 4 * pw * ph;
    if (c.width >= pw && c.height >= ph && c.width * c.height <= limit) {
      tcx.setTransform(1, 0, 0, 1, 0, 0);
      tcx.clearRect(0, 0, c.width, c.height);
    } else {
      const gw = Math.max(c.width || 0, pw);
      const gh = Math.max(c.height || 0, ph);
      c.width = gw * gh <= limit ? gw : pw;
      c.height = gw * gh <= limit ? gh : ph;
    }
    let dw = w, dh = h;
    const fit = el._fit || "cover";
    if (fit === "contain" || fit === "cover" || fit === "scale-down") {
      // Match `applyTint`, which uses `contain` for `scale-down`.
      const s = fit === "cover" ? Math.max(w / iw, h / ih) : Math.min(w / iw, h / ih);
      dw = iw * s;
      dh = ih * s;
    } else if (fit === "none") {
      dw = iw;
      dh = ih;
    }
    const [px, py] = objectPosition(el._position);
    tcx.setTransform(pw / w, 0, 0, ph / h, 0, 0);
    tcx.globalAlpha = 1;
    tcx.globalCompositeOperation = "source-over";
    tcx.imageSmoothingEnabled = !el._pixelated;
    tcx.drawImage(
      img,
      (w - dw) * px.share + px.length,
      (h - dh) * py.share + py.length,
      dw,
      dh,
    );
    tcx.globalCompositeOperation = "source-in";
    tcx.fillStyle = el._tint;
    tcx.fillRect(0, 0, w, h);
    cx.save();
    cx.beginPath();
    cx.roundRect(x, y, w, h, radii);
    cx.clip();
    if (el._pixelated) cx.imageSmoothingEnabled = false;
    cx.drawImage(c, 0, 0, pw, ph, x, y, w, h);
    cx.restore();
  }

  /** Writes an animated value into its slot (`op_a`'s `canvas:N`): a number, or a CSS color; the progress slot moves `nsh.progress`. */
  shaderSlot(el, slot, value) {
    const s = el._shader;
    if (slot === s.layer.progressSlot) {
      s.progress = Number(value);
      s.moved = true;
      this.shaderDirty(el);
      return;
    }
    const entry = s.layer.slots[slot];
    if (!entry) return;
    const [word, kind] = entry;
    // A view of the words as floats, kept while they are the same words.
    if (s.f32?.buffer !== s.words.buffer) s.f32 = new Float32Array(s.words.buffer);
    const f32 = s.f32;
    if (kind >= 3) {
      const c = parseCssColor(value);
      for (let i = 0; i < (kind === 3 ? 3 : 4); i++) f32[word + i] = c[i];
    } else if (kind === 0) {
      f32[word] = Number(value);
    } else {
      s.words[word] = kind === 1 ? Math.trunc(Number(value)) | 0 : Math.max(0, Math.trunc(Number(value))) >>> 0;
    }
    this.shaderDirty(el);
  }

  shaderDirty(el) {
    if (el._shader) el._shader.dirty = true;
    if (this.shaderFrameQueued) return;
    this.shaderFrameQueued = true;
    // Marked by the engine's frame, it draws at the end of that one
    // (`runFrame`); anything else waits for the next.
    if (!this.shadersWait) this.askFrame();
  }

  /** A transition drew its first frame as it started: it goes on with the next animation frame, not again in the one it started in. */
  shaderStarted(el) {
    el._shader.started = Boolean(this.shadersWait);
    this.shaderDirty(el);
  }

  /**
   * The shaders' views in the order a frame draws them. When pictures are
   * due, or may come due as the frame draws (a screen effect's, by each
   * shader in the surface), those they show draw before they are taken, so
   * in the order the views paint: what comes before a view in the surface
   * before it, a fill, which is under what it holds (their backdrop),
   * before that, any other, which pictures what it holds, after that, and
   * the screens' last, which picture all.
   */
  shadersInOrder() {
    const views = [...this.shaderViews];
    if (views.length < 2 || !(this.screenShader || views.some((el) => el._shader?.stale))) return views;
    const screen = (el) => el._shader?.layer.role >= 3;
    const fill = (el) => el._shader?.layer.role === 0;
    return views.sort((a, b) => {
      if (screen(a) !== screen(b)) return screen(a) ? 1 : -1;
      const at = a.compareDocumentPosition(b);
      // One holds the other: a fill comes first, another role last.
      if (at & 16) return fill(a) ? -1 : 1;
      if (at & 8) return fill(b) ? 1 : -1;
      return at & 4 ? -1 : at & 2 ? 1 : 0;
    });
  }

  shaderFrame(t) {
    this.shaderFrameQueued = false;
    // A loss or a restore whose event has not come yet (`shaderLost`).
    const gl = this._shaderGl;
    if (gl && gl.isContextLost() !== Boolean(this._shaderLost)) {
      if (this._shaderLost) this.shaderRestored();
      else this.shaderLost();
    }
    let again = false;
    let shared = false;
    this.moving = undefined;
    const now = performance.now();
    for (const el of this.shadersInOrder()) {
      const s = el._shader;
      if (!s) {
        this.shaderViews.delete(el);
        continue;
      }
      const started = s.started;
      s.started = false;
      if (s.layer.role >= 3 && !s.nav) this.screenShown(el);
      if (!el.isConnected) {
        // A page's or a dialog's overlay whose host went: it ends.
        if (s.nav || s.running) this.endTransition(el);
        continue;
      }
      if (s.running && now - s.running.start >= s.running.ms) {
        this.endTransition(el);
        continue;
      }
      const runs = (s.layer.animated && s.since != null) || Boolean(s.running);
      if (!el._shaderVisible || !(s.dirty || runs || s.stale)) continue;
      if (started) {
        // Its first frame was drawn as it started, in this very frame.
        again = true;
        continue;
      }
      const hz = s.layer.frameRate;
      const changed = s.dirty || s.stale;
      if (hz && !changed && !s.running && t + 1e-6 < s.nextFrame) {
        again = true;
        continue;
      }
      if (!shared) {
        shared = true;
        this.shareBackdrops();
      }
      s.dirty = false;
      // One that cannot draw paints no pictures and takes no frames.
      if (s.failed || !this.shaderDraws(s.layer, el)) continue;
      if (s.stale) this.paintInputs(el);
      if (s.loose) this.settleLater(LETTERS_REST_MS);
      if (!this.renderShader(el, now)) {
        this.shaderFailed(el);
        continue;
      }
      if (hz) {
        // As in the native shader clock, keep fractional display ticks,
        // and start afresh after a change or a missed interval.
        const step = 1000 / hz;
        if (changed || s.nextFrame == null || t >= s.nextFrame + step) s.nextFrame = t;
        s.nextFrame += step;
      }
      again ||= runs;
    }
    // Holds no view until the next frame.
    this.moving = undefined;
    this.fitSharedCanvas(now);
    // A view this frame marked (a screen effect another shader drew under,
    // `shaderDirty`) has queued the next one already: a second callback
    // would run the next frame twice, and each of those twice again.
    if (again && !this.shaderFrameQueued) {
      this.shaderFrameQueued = true;
      this.askFrame();
    }
  }

  /**
   * A screen effect's or transition's canvas is on the root, outside its
   * view: it shows while the view is in the surface (a view removed, such
   * as with its page, may come back).
   */
  screenShown(el) {
    const shown = el.isConnected;
    const canvas = el._shaderCanvas;
    if (!canvas || canvas.hidden === !shown) return;
    canvas.hidden = !shown;
    if (el._shader.layer.role !== 3) return;
    if (shown && !el._shader.failed && this.shaderDraws(el._shader.layer)) this.screenShader = el;
    else if (this.screenShader === el) this.screenShader = null;
    this.root.classList.toggle("nsh-fx", Boolean(this.screenShader));
  }

  /**
   * A view whose frame the browser refused (`renderShader`) shows its
   * children as they are, as one that cannot draw, until its next layer
   * (`op_sh`) tries again; a page's or a dialog's change ends at once.
   */
  shaderFailed(el) {
    el._shader.failed = true;
    if (this.screenShader === el) this.screenShader = null;
    this.endTransition(el);
  }

  /**
   * A transition ended, or a view's shader cannot draw: its children show
   * as they are (a page's or a dialog's overlay goes).
   */
  endTransition(el) {
    const s = el._shader;
    const run = s.running;
    s.running = null;
    if (s.nav) {
      // The overlay goes for good, and its pictures' textures with it:
      // GPU memory the garbage collector does not see.
      this.freeTextures(s);
      this.shaderViews.delete(el);
      run?.done?.();
      return;
    }
    const host = this.shaderHost(el);
    if (host !== this.root || !this.screenShader) host.classList.remove("nsh-fx");
    s.pictures[2] = s.pictures[3] = null;
    this.freeTextures(s, [2, 3]);
    const canvas = el._shaderCanvas;
    canvas.width = 0;
  }

  /** Deletes the textures of a view's pictures `inputs` (all of them by default). */
  freeTextures(s, inputs = [0, 1, 2, 3]) {
    const gl = this._shaderGl;
    for (const input of inputs) {
      const t = s.textures[input];
      if (t && gl) gl.deleteTexture(t);
      s.textures[input] = null;
    }
  }

  /** The shared WebGL 2 context; `null` where there is none (said once). */
  shaderGl() {
    if (this._shaderGl !== undefined) return this._shaderGl;
    // Never in the document, but not an `OffscreenCanvas`: Firefox reads the
    // whole of one back for each copy to a view (`drawShader`), tens of
    // milliseconds for a large one, and copies this one on the GPU.
    const canvas = document.createElement("canvas");
    const gl = canvas.getContext("webgl2", { premultipliedAlpha: true, antialias: false, preserveDrawingBuffer: false });
    if (!gl) {
      console.warn("[nsh] shaders: no WebGL 2; shader views draw nothing");
    } else {
      // The browser takes the context away on a GPU reset or when it
      // evicts the tab's; `preventDefault` asks for it back.
      canvas.addEventListener("webglcontextlost", (e) => {
        e.preventDefault();
        this.shaderLost();
      });
      canvas.addEventListener("webglcontextrestored", () => this.shaderRestored());
    }
    this._shaderGl = gl;
    this._shaderPrograms = new Map();
    // The app's `shadersAvailable()` turns false.
    if (!gl) this.environmentChanged();
    return gl;
  }

  /**
   * The shared canvas, at least `pw` × `ph` pixels: each view draws into
   * its top-left corner. Setting its size reallocates its drawing buffer,
   * so it fits the largest view that draws rather than each in turn (a
   * screen effect drawn among small shaders would resize it twice a
   * frame), and shrinks only once the views have needed less for a while
   * (`fitSharedCanvas`).
   */
  sharedCanvas(gl, pw, ph) {
    const canvas = gl.canvas;
    const need = (this._shaderNeed ??= [0, 0]);
    need[0] = Math.max(need[0], pw);
    need[1] = Math.max(need[1], ph);
    if (canvas.width < pw) canvas.width = pw;
    if (canvas.height < ph) canvas.height = ph;
    return canvas;
  }

  /**
   * After a frame that drew: the shared canvas shrinks to the largest view
   * drawn since it became larger than needed, a second on.
   */
  fitSharedCanvas(now) {
    const need = this._shaderNeed;
    this._shaderNeed = null;
    // A view drew: the context is there.
    const canvas = need && this.shaderGl()?.canvas;
    if (!canvas) return;
    if (canvas.width <= need[0] && canvas.height <= need[1]) {
      this._shaderSmaller = null;
      return;
    }
    const smaller = (this._shaderSmaller ??= { since: now, size: [0, 0] });
    smaller.size = [Math.max(smaller.size[0], need[0]), Math.max(smaller.size[1], need[1])];
    if (now - smaller.since < 1000) return;
    this._shaderSmaller = null;
    [canvas.width, canvas.height] = smaller.size;
  }

  /**
   * Whether `layer`'s shader draws: there is WebGL 2, its context is not
   * lost, and the driver takes its program. Effects and transitions hide
   * their children under their canvas only then.
   */
  shaderDraws(layer, el) {
    const gl = this.shaderGl();
    if (!gl || gl.isContextLost()) return false;
    const program = this.shaderProgram(gl, layer);
    const revision = layer.sourceRevision;
    if (program === false && layer.role === 0 && revision && el && el._refusedRevision !== revision) {
      el._refusedRevision = revision;
      // The core handles attachment and listeners; only a replaced view or source is stale.
      queueMicrotask(() => {
        if (this.view(el._id) === el && el._shader?.layer.sourceRevision === revision) {
          this.call((w) => w.nsh_shader_pipeline_refused(el._id, BigInt(revision)));
        }
      });
    }
    return Boolean(program);
  }

  /**
   * The shared context is lost: what was made on it went with it, and
   * every shader view shows its children as one that cannot draw does (a
   * running change ends, settled and reported) until it comes back.
   */
  shaderLost() {
    if (this._shaderLost) return;
    this._shaderLost = true;
    console.warn("[nsh] shaders: the WebGL context was lost; shader views show their children until it is back");
    this._shaderPrograms = new Map();
    this._emptyTexture = null;
    this.screenShader = null;
    this.root.classList.remove("nsh-fx");
    for (const el of [...this.shaderViews]) {
      const s = el._shader;
      if (!s) continue;
      s.textures = [null, null, null, null];
      this.endTransition(el);
    }
  }

  /**
   * The shared context is back: programs and textures are made again as
   * the views draw, and effects hide their children under their canvas
   * again.
   */
  shaderRestored() {
    if (!this._shaderLost) return;
    this._shaderLost = false;
    // Programs the driver refused while the context was gone are tried again.
    this._shaderPrograms = new Map();
    this._emptyTexture = null;
    for (const el of this.shaderViews) {
      const s = el._shader;
      if (!s) continue;
      s.textures = [null, null, null, null];
      s.stale |= s.reads;
      const role = s.layer.role;
      if ((role === 1 || role === 3) && !s.failed && el.isConnected && this.shaderDraws(s.layer)) {
        if (role === 3) this.screenShader = el;
        this.shaderHost(el).classList.add("nsh-fx");
      }
      this.shaderDirty(el);
    }
  }

  /** The cached program, false for a driver refusal, or null when no program could be obtained. */
  shaderProgram(gl, layer) {
    const cached = this._shaderPrograms.get(layer.key);
    if (cached !== undefined) return cached;
    const compile = (type, source) => {
      const shader = gl.createShader(type);
      if (!shader) return null;
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      const compiled = gl.getShaderParameter(shader, gl.COMPILE_STATUS);
      if (!compiled) {
        console.warn("[nsh] shader:", gl.getShaderInfoLog(shader));
        return compiled;
      }
      return shader;
    };
    const vs = compile(gl.VERTEX_SHADER, layer.vs);
    const fs = vs && compile(gl.FRAGMENT_SHADER, layer.fs);
    let program = fs && gl.createProgram();
    if (program) {
      gl.attachShader(program, vs);
      gl.attachShader(program, fs);
      gl.linkProgram(program);
      const linked = gl.getProgramParameter(program, gl.LINK_STATUS);
      if (!linked) {
        console.warn("[nsh] shader:", gl.getProgramInfoLog(program));
        program = linked;
      }
    }
    let entry = program;
    if (program) {
      const block = (name, binding) => {
        if (!name) return null;
        const index = gl.getUniformBlockIndex(program, name);
        if (index === gl.INVALID_INDEX) return null;
        gl.uniformBlockBinding(program, index, binding);
        return gl.createBuffer();
      };
      const samplers = (layer.pictures ?? []).map(([name, input]) => [gl.getUniformLocation(program, name), input]);
      entry = { program, builtins: block(layer.nsh, 0), uniforms: block(layer.u, 1), samplers, vao: gl.createVertexArray() };
    }
    // GL can return false for a status query as the context is lost.
    if (entry === false && gl.isContextLost()) return null;
    this._shaderPrograms.set(layer.key, entry);
    return entry;
  }

  /** The texture of picture `input` (transparent without one), uploaded again after a paint. */
  shaderTexture(gl, s, input) {
    const picture = s.pictures[input];
    // Its canvas went (`dropStillPictures`): the texture still shows it.
    const kept = !picture && !s.fresh[input] && s.textures[input];
    if (kept) {
      gl.bindTexture(gl.TEXTURE_2D, kept);
      return kept;
    }
    if (!picture) {
      if (!this._emptyTexture) {
        this._emptyTexture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, this._emptyTexture);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4));
      }
      return this._emptyTexture;
    }
    let t = s.textures[input];
    if (!t) {
      t = s.textures[input] = gl.createTexture();
      s.fresh[input] = true;
    }
    gl.bindTexture(gl.TEXTURE_2D, t);
    if (s.fresh[input]) {
      s.fresh[input] = false;
      gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);
      try {
        // Throws for a tainted picture (`renderShader`).
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, picture);
      } finally {
        gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
      }
      for (const [k, v] of [[gl.TEXTURE_MIN_FILTER, gl.LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE]]) {
        gl.texParameteri(gl.TEXTURE_2D, k, v);
      }
      if (input < 2) this.stillPicturesTimer ??= setTimeout(() => this.dropStillPictures(), STILL_PICTURE_MS);
    }
    return t;
  }

  /**
   * Lets go of the canvases of pictures that have not changed for
   * `STILL_PICTURE_MS`: their textures show them from then on, and a
   * change paints a new canvas. Only what a view holds and what is behind
   * it: a transition's pictures go with it (`endTransition`).
   */
  dropStillPictures() {
    this.stillPicturesTimer = null;
    const now = performance.now();
    let next = Infinity;
    for (const { _shader: s } of this.shaderViews) {
      if (!s) continue;
      for (const input of [0, 1]) {
        const c = s.pictures[input];
        // One not uploaded yet is all there is of it.
        if (!c || s.fresh[input] || !s.textures[input]) continue;
        const left = c._paintedAt + STILL_PICTURE_MS - now;
        if (left > 0) {
          next = Math.min(next, left);
          continue;
        }
        // Frees its pixels now, not when it is collected.
        c.width = c.height = 0;
        s.pictures[input] = null;
      }
    }
    if (next < Infinity) this.stillPicturesTimer = setTimeout(() => this.dropStillPictures(), Math.ceil(next));
  }

  /**
   * Draws a view's frame: false when the browser refuses it, as WebGL
   * refuses to upload a tainted picture (a canvas a cross-origin image
   * tainted where `paintTree` could not tell). The caller shows the
   * children then (`shaderFailed`), and the frame, or the batch it was
   * drawn in, goes on with the other views.
   */
  renderShader(el, t) {
    try {
      this.drawShader(el, t);
      return true;
    } catch (err) {
      console.warn("[nsh] shader:", err);
      return false;
    }
  }

  drawShader(el, t) {
    const s = el._shader;
    const gl = this.shaderGl();
    if (!gl) return;
    const box = this.shaderBox(el);
    if (!box) return;
    const program = this.shaderProgram(gl, s.layer);
    if (!program) return;
    const role = s.layer.role;
    // A transition draws through its shader only while one runs.
    if ((role === 2 || role === 4) && !s.running) return;
    const [w, h, m] = box;
    // `renderScale` (a fill's): fewer pixels, which the canvas' CSS size
    // stretches over the box.
    let ratio = (devicePixelRatio || 1) * Math.min(4, this.zoomOf(el)) * (s.layer.renderScale ?? 1);
    ratio = Math.min(ratio, 4096 / Math.max(w + 2 * m, h + 2 * m, 1));
    const pw = Math.max(1, Math.round((w + 2 * m) * ratio));
    const ph = Math.max(1, Math.round((h + 2 * m) * ratio));
    const canvas = this.sharedCanvas(gl, pw, ph);
    const time = (s.kept + (s.since != null ? t - s.since : 0)) / 1000;
    let progress = s.progress;
    if (s.running) {
      const p = Math.min(1, Math.max(0, (t - s.running.start) / s.running.ms));
      progress = s.running.reverse ? 1 - p : p;
    }
    // Its top-left corner of the shared canvas (GL's y goes up).
    gl.viewport(0, canvas.height - ph, pw, ph);
    gl.enable(gl.SCISSOR_TEST);
    gl.scissor(0, canvas.height - ph, pw, ph);
    gl.useProgram(program.program);
    gl.bindVertexArray(program.vao);
    if (program.builtins) {
      gl.bindBuffer(gl.UNIFORM_BUFFER, program.builtins);
      // `struct Nsh` (core's `shader::builtins`, 32 bytes): size, time,
      // scale, progress and overflow.
      const builtins = (s.builtins ??= new Float32Array(8));
      builtins.set([w, h, Math.max(0, time), pw / Math.max(w + 2 * m, 1e-6), progress, m, 0, 0]);
      gl.bufferData(gl.UNIFORM_BUFFER, builtins, gl.DYNAMIC_DRAW);
      gl.bindBufferBase(gl.UNIFORM_BUFFER, 0, program.builtins);
    }
    if (program.uniforms) {
      gl.bindBuffer(gl.UNIFORM_BUFFER, program.uniforms);
      gl.bufferData(gl.UNIFORM_BUFFER, s.words, gl.DYNAMIC_DRAW);
      gl.bindBufferBase(gl.UNIFORM_BUFFER, 1, program.uniforms);
    }
    program.samplers.forEach(([location, input], unit) => {
      gl.activeTexture(gl.TEXTURE0 + unit);
      gl.bindTexture(gl.TEXTURE_2D, this.shaderTexture(gl, s, input));
      gl.uniform1i(location, unit);
    });
    gl.disable(gl.BLEND);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    const target = el._shaderCanvas;
    if (target.width !== pw || target.height !== ph) {
      target.width = pw;
      target.height = ph;
    }
    if (role !== 0 && role < 3) {
      // Over its box and the overflow around it.
      const st = target.style;
      const left = `${-m}px`;
      if (st.left !== left || st.width !== `${w + 2 * m}px` || st.height !== `${h + 2 * m}px`) {
        [st.left, st.top, st.width, st.height] = [left, left, `${w + 2 * m}px`, `${h + 2 * m}px`];
      }
    }
    // A copy on the GPU of its corner, which the next view draws over.
    target._2d ??= target.getContext("2d");
    target._2d.globalCompositeOperation = "copy";
    target._2d.drawImage(canvas, 0, 0, pw, ph, 0, 0, pw, ph);
    // The first frame of this source (`onReady`), once.
    const revision = s.layer.sourceRevision;
    if (revision && el._drawnRevision !== revision) {
      el._drawnRevision = revision;
      queueMicrotask(() => {
        if (this.view(el._id) === el && el._shader?.layer.sourceRevision === revision) {
          this.call((w) => w.nsh_shader_first_frame(el._id, BigInt(revision)));
        }
      });
    }
    // A screen effect pictures what shaders in the surface drew.
    const screen = this.screenShader;
    if (screen && screen !== el && screen._shader && role !== 3 && !s.nav) {
      screen._shader.stale |= 1;
      if (!screen._shader.dirty) this.shaderDirty(screen);
    }
  }

  // Scroll views

  // The start of a horizontal right-to-left list (`_mirrored`) is at its
  // right: the core's frames and offsets count from there, and its cells and
  // offsets turn into the browser's here. Its cells are placed from
  // `--nsh-mirror`, the width of what it scrolls, so they stay in place as
  // that changes; its offset from the left then moves by as much
  // (`settleMirrors`). What reads the browser's offset for itself (bars,
  // glides, touches, snap points) stays left to right.

  /** The mirrored list `el` is a cell of, or undefined. */
  mirrorOf(el) {
    const host = el.parentNode;
    const list = host?.classList?.contains("nsh-layer") ? host.parentNode : host;
    return list?._mirrored ? list : undefined;
  }

  /** The CSS `left` of `el` at frame `f`. */
  leftOf(el, f) {
    // The core parks cells it does not show 1,000,000 to the left (`HIDDEN`):
    // to the right the list would scroll to them.
    return f[0] > -500000 && this.mirrorOf(el) ? `calc(var(--nsh-mirror) - ${f[0] + f[2]}px)` : `${f[0]}px`;
  }

  /** `el`'s offset along x as the core counts it. */
  offsetX(el) {
    return el._mirrored ? el._mirrorMax - el.scrollLeft : el.scrollLeft;
  }

  /** Mirrored list `el` or its content is about to change width: keeps
   * where it is, before the browser clamps it. */
  mirrorChanges(el) {
    this.mirrors ??= new Map();
    if (!this.mirrors.has(el)) this.mirrors.set(el, this.scrollAim(el)[0]);
  }

  /** The mirrored lists whose width or content changed keep their distance
   * from the right: before the core scrolls them, and as a batch ends (they
   * are in the document then). */
  settleMirrors() {
    for (const [el, x] of this.mirrors ?? []) {
      this.mirrors.delete(el);
      const width = el._frame?.[2] ?? 0;
      const was = el._mirrorMax;
      el._mirrorWidth = Math.max(el._content?.[0] ?? 0, width);
      el._mirrorMax = el._mirrorWidth - width;
      el.style.setProperty("--nsh-mirror", `${el._mirrorWidth}px`);
      if (el._mirrorMax !== was || el.scrollLeft !== x) this.shiftScroll(el, el._mirrorMax - was, 0, [x, el.scrollTop]);
      this.mirrorMoved(el);
    }
  }

  /** Whether mirrored list `el` is elsewhere than the core was last told. */
  mirrorUntold(el) {
    return Math.abs(this.offsetX(el) - el._told) > 0.5;
  }

  /** Tells the core where mirrored list `el` is now, if it moved: with its
   * content changed too, the browser's offset can be the same as before, and
   * no scroll event follows. */
  mirrorMoved(el) {
    if (el._mirrored && this.mirrorUntold(el)) this.reportHeld(el);
  }

  setMirrored(el, mirrored) {
    if (mirrored === !!el._mirrored) return;
    const offset = this.offsetX(el);
    (this.mirrors ??= new Map()).delete(el);
    el._mirrored = mirrored;
    el._mirrorMax = 0;
    el._told = offset;
    if (mirrored) this.mirrors.set(el, -offset);
    else el.scrollLeft = offset;
    for (const child of (el._layer ?? el).children) if (child._frame) this.placeFrame(child);
    for (const cell of el._tracks?.values() ?? []) this.placeTrack(cell);
  }

  op_sc([, id, horizontal, indicator, mirrored, replaced]) {
    const el = this.view(id);
    if (!el) return;
    this.setMirrored(el, !!(horizontal && mirrored));
    el._horizontal = horizontal;
    el._indicator = indicator;
    el._replaced = replaced;
    this.scrollOverflow(el);
    this.fadeEdges(el);
    el.classList.toggle("nsh-noindicator", !indicator);
    if (el._bar && !this.barShown(el)) this.showBar(el);
  }

  op_scs([, id, w, h]) {
    const el = this.view(id);
    if (!el?._spacer) return;
    if (el._mirrored) this.mirrorChanges(el);
    el._content = [w, h];
    this.scrollFits(el);
    // Also refreshes the fading edges.
    this.placeLayer(el);
    this.snapMarkers(el);
    // The last sticky cell travels to the end of the content.
    for (const cell of el._tracks?.values() ?? []) this.placeTrack(cell);
  }

  op_sb([, id, dx, dy]) {
    const el = this.view(id);
    if (!el) return;
    el._applied++;
    this.settleMirrors();
    this.shiftScroll(el, el._mirrored ? -dx : dx, dy);
    this.mirrorMoved(el);
  }

  /** Moves `el` and the scrolls it is in by (`dx`, `dy`) of the browser's
   * offsets, from `aim`. */
  shiftScroll(el, dx, dy, aim = this.scrollAim(el)) {
    // A scroll animation of the core's in flight moves with the content,
    // as on the native backends (`nsh-core`'s `shifted`): it goes on from
    // the content it was on.
    const s = el._smooth;
    if (s) {
      s.fromX += dx;
      s.fromY += dy;
      s.x += dx;
      s.y += dy;
    }
    // So does a glide of the wheel's or the keys' (`scrollSmoothly`):
    // its next frame would put the offset back.
    const a = el._glide;
    if (a) {
      a.x += dx;
      a.y += dy;
      if (a.at) a.at = [a.at[0] + dx, a.at[1] + dy];
    }
    // From where the last of these put it, not from the offset the
    // browser reports back: that is rounded (to pixels), and several in
    // one frame each adding to a rounded offset leave the list short of
    // where the core put it by more than its slack. A list following its
    // end then takes itself for scrolled up and stops following.
    const [x, y] = aim;
    el.scrollLeft = x + dx;
    el.scrollTop = y + dy;
    el._aim = [x + dx, y + dy];
    this.scrolledInFrame(el);
  }

  /** Where the core's last `ScrollBy` put `el`, while the browser's offset
   * is that one rounded; else (the user or another scroll moved it since)
   * the browser's. */
  scrollAim(el) {
    const [x, y] = el._aim ?? [NaN, NaN];
    const near = (aim, at) => Math.abs(aim - at) < 1;
    return [near(x, el.scrollLeft) ? x : el.scrollLeft, near(y, el.scrollTop) ? y : el.scrollTop];
  }

  op_sbh([, id, behavior]) {
    const el = this.view(id);
    if (!el) return;
    const refresh = el._behavior?.refreshIndicator?.height !== behavior.refreshIndicator?.height;
    const bar = String(this.barInset(el)) !== String(behavior.bar ?? [0, 0, 0, 0]);
    el._behavior = behavior;
    // The browser's own indicator (phones) keeps its track within the
    // insets where its scroll bar can be styled (`.nsh-scroll`'s track).
    if (bar) {
      const [top, right, bottom, left] = this.barInset(el);
      el.style.setProperty("--nsh-bar-t", `${top}px`);
      el.style.setProperty("--nsh-bar-r", `${right}px`);
      el.style.setProperty("--nsh-bar-b", `${bottom}px`);
      el.style.setProperty("--nsh-bar-l", `${left}px`);
    }
    // A refresh in progress keeps the room of the indicator now showing.
    if (refresh && el._refreshing && !el._pulling && el._pull > 0) this.animatePull(el, this.refreshSpace(el));
    if (refresh) this.updateSpinner(el);
    if (this.zooms(el)) {
      this.ensureLayer(el);
      el._zoom = Math.min(Math.max(el._zoom, behavior.minZoom), behavior.maxZoom);
      this.placeLayer(el);
    }
    // Fading edges fade the content layer, made once they are set.
    if (this.fades(el)) this.ensureLayer(el, false);
    this.scrollOverflow(el);
    this.snapMarkers(el);
    this.fadeEdges(el);
  }

  /** Scrolls only along the view's axis, and not at all while scrolling is
   * disabled. With `overflow: auto` on both axes, a vertical view's own bar
   * narrows it below its content's laid-out width and adds a horizontal bar.
   * Inline, over the style's `overflow`. */
  scrollOverflow(el) {
    const scroll = el._behavior?.enabled === false ? "hidden" : "auto";
    // Zoomable content scrolls both ways, panned and pinched here (touch-action none).
    const zooms = this.zooms(el);
    const axes = scroll === "hidden" ? "nsh-onone" : zooms ? "nsh-oxy" : el._horizontal ? "nsh-ox" : "nsh-oy";
    swapClass(el, "_overflow", axes);
    el.classList.toggle("nsh-zoom", zooms);
    this.scrollFits(el);
  }

  /** Whether the content of scroll view `el` fits along its axis, which
   * leaves it nothing to scroll (`nsh-fits`): its overscroll is the scroll
   * view's around it then, as a native Android scroll view hands its parent
   * what it cannot take. A zoomable view keeps its own. */
  scrollFits(el) {
    const axis = el._horizontal ? 0 : 1;
    const fits = !!el._content && !!el._frame && !this.zooms(el) && el._content[axis] <= el._frame[2 + axis] + 0.5;
    el.classList.toggle("nsh-fits", fits);
  }

  snapMarkers(el) {
    const b = el._behavior;
    for (const m of el._markers ?? []) m.remove();
    el._markers = [];
    el._snapPoints = null;
    el.classList.remove("nsh-snap-x", "nsh-snap-y");
    if (!b || !el._content || !el._frame) return;
    const axis = el._horizontal ? 0 : 1;
    const viewport = el._frame[2 + axis];
    const max = Math.max(0, el._content[axis] - viewport);
    let points = [];
    if (b.snapInterval > 0) {
      const interval = b.snapInterval;
      const shift = b.snapAlignment === "center" ? (viewport - interval) / 2
        : b.snapAlignment === "end" ? viewport - interval : 0;
      const count = Math.max(0, Math.ceil((max + shift) / interval));
      for (let i = 0; i <= count; i++) points.push(Math.min(max, Math.max(0, i * interval - shift)));
    } else if (b.snapOffsets.length) points = b.snapOffsets.map(p => Math.min(max, Math.max(0, p)));
    else if (b.paging && viewport > 0) {
      for (let i = 0; i <= Math.ceil(max / viewport); i++) points.push(Math.min(max, i * viewport));
    }
    if (!points.length) return;
    if (el._mirrored) points = points.map((p) => max - p);
    el._snapPoints = [...points].sort((a, b) => a - b);
    el.classList.add(el._horizontal ? "nsh-snap-x" : "nsh-snap-y");
    for (const p of points) {
      const m = document.createElement("div");
      m.className = b.paging || b.snapInterval > 0 ? "nsh-snap nsh-snap-stop" : "nsh-snap";
      m.style.cssText = el._horizontal ? `left:${p}px` : `top:${p}px`;
      el.append(m);
      el._markers.push(m);
    }
  }

  // Sticky list cells stick with the browser's `position: sticky`, so they
  // move with its scrolling, in step with the compositor; a shift set from
  // the page's scroll events trails it by a frame. Each sits in a track
  // spanning its range of travel, from its frame to the scroll offset
  // `end` plus its size, out of which the next sticky cell pushes it.

  op_sticky([, id, cells]) {
    const el = this.view(id);
    if (!el) return;
    const tracks = (el._tracks ??= new Map());
    const ranges = new Map(cells.map(([cellId, start, end, pinned]) => [cellId, [start, end, !!pinned]]));
    el.classList.toggle("nsh-sticky", ranges.size > 0);
    // Cells no longer sticky go back to their frames: a recycled cell
    // shows another item now. Removed ones take their tracks along.
    for (const [cellId, cell] of tracks) {
      const range = ranges.get(cellId);
      if (range && this.view(cellId) === cell && !!cell._track?._pinned === range[2]) continue;
      tracks.delete(cellId);
      this.unstick(cell);
    }
    let hasPinned = false;
    for (const [cellId, range] of ranges) {
      const cell = this.view(cellId);
      if (!cell) continue;
      if (range[2]) {
        hasPinned = true;
        el._hasPinned = true;
      }
      if (!cell._track) {
        // A frame update earlier in this batch may have started an animation
        // in content coordinates. Sticky positioning uses insets in the track.
        cell._frameAnimation?.cancel();
        cell._frameAnimation = null;
        const track = document.createElement("div");
        track.className = "nsh-track";
        track._list = el;
        if (range[2]) {
          // A built-in bar pins to the viewport in both axes: outside the
          // pull/zoom layer, with a zero-size sticky anchor whose box adds
          // no scrollable breadth of its own.
          track._pinned = true;
          track.style.zIndex = "6";
          const anchor = document.createElement("div");
          anchor.style.position = "sticky";
          anchor.style.left = "0";
          anchor.style.top = "0";
          anchor.style.width = "0px";
          anchor.style.height = "0px";
          anchor.style.marginRight = "auto";
          track.append(anchor);
          anchor.append(cell);
          track._anchor = anchor;
          const before = el._borderOver && el._border?.parentNode === el ? el._border : null;
          el.insertBefore(track, before);
        } else {
          // Where the list's cells are: in it, or in its content layer; the
          // cells of a list in the scroll view's viewport are in that list,
          // which keeps their z-index to itself.
          const own = el._layer ?? el;
          const host = cell.parentNode ?? own;
          track._page = host !== own;
          if (track._page) host.classList.add("nsh-sticky");
          host.insertBefore(track, cell.parentNode === host ? cell : null);
          track.append(cell);
        }
        cell._track = track;
        this.readingChanged(track.parentNode);
        tracks.set(cellId, cell);
      }
      cell._range = range;
      // The animated offsets come after the batch's ops (`sticky-offset`):
      // one that became a number is no longer added.
      cell._stickyOffset = undefined;
      this.placeTrack(cell);
    }
    el._hasPinned = hasPinned;
  }

  /** `cell` leaves its track for its place among the list's cells. */
  unstick(cell) {
    const track = cell._track;
    cell._track = null;
    cell._range = null;
    if (track._pinned) {
      if (cell.parentNode === track._anchor) {
        const layer = track._list?._layer;
        if (layer) {
          track.remove();
          layer.append(cell);
        } else {
          track.replaceWith(cell);
        }
      } else {
        track.remove();
      }
    } else if (cell.parentNode === track) {
      track.replaceWith(cell);
    } else {
      track.remove();
    }
    if (cell.style.margin) cell.style.margin = "";
    this.placeFrame(cell);
    this.readingChanged(cell.parentNode);
  }

  /** Where the views around `track` (up to its scroll view) put it in the
   * scroll view's content along its axis. */
  trackOrigin(track, horizontal) {
    const list = track._list;
    let at = 0;
    for (let n = track.parentNode; n && n !== list && n !== list._layer; n = n.parentNode) {
      const f = n._frame;
      if (f) at += horizontal ? f[0] : f[1];
    }
    return at;
  }

  /** Places `cell`'s track along its range of travel and the cell in it:
   * it sticks the distance from its range's start to its frame's from the
   * scroll view's start; with an end inset, from the viewport's end. */
  placeTrack(cell) {
    const f = cell._frame;
    const range = cell._range;
    if (!f || !range) return;
    const list = cell._track._list;
    const horizontal = !!list._horizontal;
    const [at, size] = horizontal ? [f[0], f[2]] : [f[1], f[3]];
    if (cell._track._pinned) {
      const track = cell._track;
      const t = track.style;
      const content = list._content?.[horizontal ? 0 : 1] ?? 0;
      t.left = horizontal ? "-4096px" : "0px";
      t.top = horizontal ? "0px" : "-4096px";
      t.width = horizontal ? `${content + 4096}px` : "0px";
      t.height = horizontal ? "0px" : `${content + 4096}px`;
      const s = cell.style;
      s.left = `${f[0]}px`;
      s.top = `${f[1]}px`;
      s.right = "auto";
      s.bottom = "auto";
      s.width = `${f[2]}px`;
      s.height = `${f[3]}px`;
      this.placeBuiltInBar(list);
      return;
    }
    // The last one's range ends past the content: it travels to its end
    // (not at all before the list's content size arrives). A page list's
    // ranges end within it, and are in the scroll view's content, where
    // the list starts at `origin`.
    const page = cell._track._page;
    const origin = page ? this.trackOrigin(cell._track, horizontal) : 0;
    const t = cell._track.style;
    const s = cell.style;
    const travel = range[1] - range[0];
    if (travel < 0) {
      // `bottom` / `right`: the track reaches from the containing block's
      // start to the cell's normal place, and the cell is held at the
      // viewport's end less its inset while that place is past it.
      const lead = -travel;
      cell._trackLead ??= document.createElement("div");
      if (cell._trackLead.parentNode !== cell._track) {
        cell._track.insertBefore(cell._trackLead, cell);
      }
      cell._trackLead.style.width = `${horizontal ? lead : 0}px`;
      cell._trackLead.style.height = `${horizontal ? 0 : lead}px`;
      t.left = `${horizontal ? f[0] + travel : f[0]}px`;
      t.top = `${horizontal ? f[1] : f[1] + travel}px`;
      t.width = `${horizontal ? size - travel : 0}px`;
      t.height = `${horizontal ? 0 : size - travel}px`;
      const viewport = list._frame
        ? list._frame[horizontal ? 2 : 3]
        : horizontal
          ? list.clientWidth
          : list.clientHeight;
      const inset = `${range[0] - (at + origin) - size + viewport}px`;
      s.left = "auto";
      s.top = "auto";
      s.right = horizontal ? inset : "auto";
      s.bottom = horizontal ? "auto" : inset;
      s.width = `${f[2]}px`;
      s.height = `${f[3]}px`;
      return;
    }
    cell._trackLead?.remove();
    const content = list._content?.[horizontal ? 0 : 1] ?? 0;
    const length = size + Math.max(0, page ? travel : Math.min(travel, content - at - size));
    // A mirrored list's cells travel to the left, from the track's right.
    const mirrored = !page && list._mirrored;
    t.left = mirrored ? `calc(var(--nsh-mirror) - ${at + length}px)` : `${f[0]}px`;
    t.top = `${f[1]}px`;
    t.width = `${horizontal ? length : 0}px`;
    t.height = `${horizontal ? 0 : length}px`;
    const inset = `${at + origin - range[0] + (cell._stickyOffset ?? 0)}px`;
    if (s.margin || mirrored) s.margin = mirrored ? "0 0 0 auto" : "";
    s.left = horizontal && !mirrored ? inset : "auto";
    s.top = horizontal ? "auto" : inset;
    if (s.right || mirrored) s.right = mirrored ? inset : "auto";
    if (s.bottom) s.bottom = "auto";
    s.width = `${f[2]}px`;
    s.height = `${f[3]}px`;
  }

  // Desktop scroll bars (the desktop idiom): nsh's own, thin, over the
  // content, shown while the view scrolls or the mouse reaches its thumb and
  // fading after, and dragged by the mouse as a scroll bar's thumb, as on
  // the desktop backends.

  /** Whether `el` has a bar: a scroll view along one axis with its
   * indicator, on either axis, unless a built-in bar of the app's takes
   * its place. */
  barShown(el) {
    return this.desktopUI && el._kind === "scroll" && !this.zooms(el) && el._behavior?.enabled !== false && !!(el._indicator && !el._replaced);
  }

  /** `el`'s thumb along its axis: `[start, length, travel, max offset]`, or null when the content fits. */
  barThumb(el) {
    const h = !!el._horizontal;
    const view = h ? el.clientWidth : el.clientHeight;
    const total = h ? el.scrollWidth : el.scrollHeight;
    // Its track keeps within the view's `scrollbarInset`.
    const [top, right, bottom, left] = this.barInset(el);
    const [before, after] = h ? [left, right] : [top, bottom];
    const room = view - before - after;
    if (total <= view + 0.5 || room <= 4 * BAR_MARGIN) return null;
    const track = room - 2 * BAR_MARGIN;
    const len = Math.min(track, Math.max(32, (track * view) / total));
    const max = total - view;
    const t = Math.min(Math.max((h ? el.scrollLeft : el.scrollTop) / max, 0), 1);
    return [before + BAR_MARGIN + t * (track - len), len, track - len, max];
  }

  /** `el`'s `scrollbarInset`: `[top, right, bottom, left]`. */
  barInset(el) {
    return el._behavior?.bar ?? [0, 0, 0, 0];
  }

  /** Whether `p` clips its descendants (without calling `getComputedStyle`
   * on NSH views, whose clip state is tracked on `op_c` / `op_s`). */
  isClipping(p) {
    if (p._id !== undefined) return !!p._clips;
    if (p.classList?.contains("nsh-layer") || p.classList?.contains("nsh-track")) return false;
    if (typeof getComputedStyle !== "function") return false;
    const st = getComputedStyle(p);
    return /(auto|scroll|hidden|clip)/.test(`${st.overflow}${st.overflowX}${st.overflowY}`);
  }

  /** The part of `el` the scroll views and clips around it leave in sight,
   * in `el`'s coordinates: a horizontal view taller than the one it is in
   * keeps its bar on that part's bottom. Returns `null` when no ancestor
   * clips `el` (avoiding layout reads on unnested scroll views). */
  barVisible(el) {
    let clippers = null;
    for (let p = el.parentElement; p; p = p.parentElement) {
      if (this.isClipping(p)) (clippers ??= []).push(p);
      if (p === this.root) break;
    }
    if (!clippers) return null;
    const z = this.cssZoom(el);
    const r = el.getBoundingClientRect();
    let top = 0, left = 0, bottom = el.clientHeight, right = el.clientWidth;
    for (const p of clippers) {
      const pr = p.getBoundingClientRect();
      top = Math.max(top, (pr.top - r.top) / z);
      left = Math.max(left, (pr.left - r.left) / z);
      bottom = Math.min(bottom, (pr.bottom - r.top) / z);
      right = Math.min(right, (pr.right - r.left) / z);
    }
    return { top, left, bottom, right };
  }

  /** The edge `el`'s bar runs along (its right, or a horizontal view's bottom),
   * moved in by its inset, or `null` when nothing of `el` is visible. */
  barEdge(el, visible = this.barVisible(el)) {
    const [, right, bottom] = this.barInset(el);
    if (!visible) return el._horizontal ? el.clientHeight - bottom : el.clientWidth - right;
    if (visible.bottom <= visible.top || visible.right <= visible.left) return null;
    return el._horizontal ? visible.bottom - bottom : visible.right - right;
  }

  /** Writes `el`'s thumb style from already-read `thumb` and `edge`. */
  applyBar(el, thumb, edge) {
    if (!el._bar) return;
    if (!thumb || edge === null) {
      el._bar.firstChild.style.display = "none";
      return;
    }
    const pos = edge - BAR_THICK - BAR_MARGIN;
    const [start, len] = thumb;
    el._bar.firstChild.style.cssText = el._horizontal
      ? `left:${start}px;top:${pos}px;width:${len}px;height:${BAR_THICK}px`
      : `left:${pos}px;top:${start}px;width:${BAR_THICK}px;height:${len}px`;
  }

  /** Translation that shifts a built-in bar (as large as `el`) to its visible
   * trailing edge, or `[0, 0]` when unclipped or completely out of sight. */
  builtInBarShift(el, visible) {
    if (!visible || visible.bottom <= visible.top || visible.right <= visible.left) return [0, 0];
    return [
      el._horizontal ? 0 : visible.right - el.clientWidth,
      el._horizontal ? visible.bottom - el.clientHeight : 0,
    ];
  }

  /** Applies `[dx, dy]` to `el`'s pinned built-in bars without reading layout. */
  applyBuiltInBar(el, dx, dy) {
    for (const track of el.children) {
      if (!track._pinned) continue;
      const cell = track._anchor?.firstElementChild;
      if (!cell) continue;
      if (dx || dy) cell.style.translate = `${dx}px ${dy}px`;
      else if (cell.style.translate) cell.style.translate = "";
    }
  }

  /** Reads layout for nested scroll views under `el` before any DOM writes,
   * walking only live scroll views (`this.scrolls`), never the DOM subtree. */
  readNestedBars(el) {
    if (!this.scrolls || this.scrolls.size <= 1) return null;
    let updates = null;
    for (const child of this.scrolls) {
      if (child === el || !child.isConnected || !el.contains(child)) continue;
      const hasOverlay = !!(child._bar && child._bar.firstChild?.style.display !== "none");
      const hasBuiltIn = !!child._hasPinned;
      if (!hasOverlay && !hasBuiltIn) continue;
      const visible = this.barVisible(child);
      const thumb = hasOverlay && this.barShown(child) ? this.barThumb(child) : null;
      const edge = thumb ? this.barEdge(child, visible) : null;
      const [dx, dy] = hasBuiltIn ? this.builtInBarShift(child, visible) : [0, 0];
      (updates ??= []).push({ child, hasOverlay, thumb, edge, hasBuiltIn, dx, dy });
    }
    return updates;
  }

  /** Writes the nested bar updates gathered by `readNestedBars`. */
  applyNestedBars(updates) {
    for (const u of updates) {
      if (u.hasOverlay) this.applyBar(u.child, u.thumb, u.edge);
      if (u.hasBuiltIn) this.applyBuiltInBar(u.child, u.dx, u.dy);
    }
  }

  /** Nested bars follow a parent that scrolled or resized: their visible part moved. */
  placeNestedBars(el) {
    const updates = this.readNestedBars(el);
    if (updates) this.applyNestedBars(updates);
  }

  /** A built-in bar is as large as its scroll view. When ancestors clip
   * the view, the bar's trailing edge moves to the visible part. */
  placeBuiltInBar(el) {
    if (el._hasPinned === false) return;
    if (el._hasPinned === undefined) {
      let any = false;
      for (const track of el.children) {
        if (track._pinned) { any = true; break; }
      }
      if (!any) return;
    }
    const [dx, dy] = this.builtInBarShift(el, this.barVisible(el));
    this.applyBuiltInBar(el, dx, dy);
  }

  /** Shows `el`'s bar where its content is; it fades after `BAR_HOLD`
   * unless the mouse holds it. */
  showBar(el) {
    const thumb = this.barShown(el) ? this.barThumb(el) : null;
    const edge = thumb ? this.barEdge(el) : null;
    if (!thumb || edge === null) {
      clearTimeout(el._barTimer);
      this.fadeBar(el);
      return;
    }
    if (!el._bar) {
      el._bar = document.createElement("div");
      el._bar.className = "nsh-bar";
      el._bar.append(document.createElement("div"));
      el.insertBefore(el._bar, el.firstChild);
    }
    this.applyBar(el, thumb, edge);
    clearTimeout(el._barTimer);
    if (!el._barHeld) el._barTimer = setTimeout(() => this.fadeBar(el), BAR_HOLD);
  }

  /** Fades `el`'s thumb out, then takes it away until `showBar` places it
   * again. A thumb lies within the view it was placed for: once the view
   * shrinks, the browser would still count it as scrollable overflow,
   * faded or not, and keep the offset past the content's end. */
  fadeBar(el) {
    if (!el._bar) return;
    el._bar.firstChild.style.opacity = "0";
    el._barTimer = setTimeout(() => {
      if (!el._bar) return;
      el._bar.classList.add("nsh-faded");
      el._bar.firstChild.style.display = "none";
    }, BAR_FADE);
  }

  /** Whether the pointer reaches the draggable thumb, even while faded. */
  barHit(el, e) {
    if (!this.barShown(el)) return false;
    const thumb = this.barThumb(el);
    if (!thumb) return false;
    const r = el.getBoundingClientRect();
    const z = this.cssZoom(el);
    const [x, y] = [(e.clientX - r.left) / z, (e.clientY - r.top) / z];
    const [along, across] = el._horizontal ? [x, y] : [y, x];
    const edge = this.barEdge(el);
    if (edge === null) return false;
    return across >= edge - BAR_GRAB && across <= edge && along >= thumb[0] - 4 && along <= thumb[0] + thumb[1] + 4;
  }

  /** Content hover leaves the bar and its fade timer unchanged. */
  hoverBar(el, e) {
    if (this.barHit(el, e)) this.showBar(el);
  }

  /** A mouse press on the bar of a scroll view around `e`'s target grabs
   * it, faded or not: the content moves the other way, so the thumb
   * follows the pointer. */
  grabBar(e) {
    const view = this.viewOf(e.target);
    if (!view) return false;
    for (const el of this.ancestors(view)) {
      if (!this.barHit(el, e)) continue;
      const h = !!el._horizontal;
      e.preventDefault();
      el._barHeld = true;
      // Snapping would move the content under the thumb: back once it ends.
      el.style.scrollSnapType = "none";
      this.drive(el, 1);
      this.scrollEvent(el, "onScrollDragStart");
      this.pointers.set(e.pointerId, {
        mode: "bar", scroll: el, start: h ? e.clientX : e.clientY, offset: h ? el.scrollLeft : el.scrollTop,
        touchPath: [], states: [], pans: [],
      });
      this.showBar(el);
      return true;
    }
    return false;
  }

  dragBar(p, e) {
    const el = p.scroll;
    const thumb = this.barThumb(el);
    if (!thumb || thumb[2] <= 0) return;
    const z = this.cssZoom(el);
    const d = (((el._horizontal ? e.clientX : e.clientY) - p.start) / z) * (thumb[3] / thumb[2]);
    if (el._horizontal) el.scrollLeft = p.offset + d;
    else el.scrollTop = p.offset + d;
  }

  releaseBar(el) {
    el._barHeld = false;
    this.scrollEvent(el, "onScrollDragEnd");
    this.drive(el, -1);
    el._restoreSnap = true;
    // Snapping views settle on the nearest snap point.
    if (!el._snapPoints || !this.snapTo(el, this.snapPoint(el, 0))) {
      el._restoreSnap = false;
      el.style.scrollSnapType = "";
      this.ownEnd(el);
    }
    this.showBar(el);
  }

  scrolled(el) {
    el._scrolledAt = performance.now();
    if (el._commandEnd) this.waitCommandEnd(el);
    // Still moving after the finger left (touch scrolling is the
    // browser's): a glide.
    if (el._released && !el._momentum && performance.now() - el._released < 150) {
      el._momentum = true;
      el._momentumAt = el._scrolledAt;
      this.scrollEvent(el, "onMomentumStart");
    }
    // The page still scrolls when a trapped engine can no longer be called.
    if (this.trapped) {
      if (this.desktopUI) this.showBar(el);
      return;
    }
    // Pulled to refresh, the offset is negative, as on the native backends.
    this.call((w) => {
      // Reading an offset after positioning the thumb forces a layout on every scroll.
      const { scrollLeft, scrollTop } = el;
      const nested = this.readNestedBars(el);
      if (this.desktopUI) this.showBar(el);
      if (nested) this.applyNestedBars(nested);
      // Kept for the fading edges, which then never read layout.
      el._offset = [scrollLeft, scrollTop];
      this.fadeEdges(el);
      let x = scrollLeft;
      if (el._mirrored) {
        // Its content changed, and it is as far from its start as before.
        if (!this.mirrorUntold(el)) return;
        x = el._told = this.offsetX(el);
        cancelAnimationFrame(el._heldFrame);
        el._heldFrame = 0;
      }
      return w.nsh_scroll(el._id, x, scrollTop - (el._pull ?? 0), el._applied);
    });
  }

  /** The browser's scrolling stopped: the end, unless the scroll is driven
   * here (`drive`) or a finger still holds it. */
  scrollEnded(el) {
    // A browser wheel's scroll goes on while its events keep coming
    // (`wheelNatively`): a `scrollend` between two notches is not its end,
    // which waits for the fallback, as one scroll of nsh's ends once.
    if (el._wheelAt && performance.now() - el._wheelAt < 200) return;
    clearTimeout(el._commandEnd);
    el._commandEnd = 0;
    // A scroll animation of the core's (`animateScroll`) is driven here:
    // every frame of it sets the offset, and the `scrollend` the frame
    // before it drew is not its end. It ends on its own last frame.
    if (el._driven || el._touchDrag) return;
    // The browser's end of a scroll that ended here (`ownEnd`).
    const own = el._ownEnd;
    el._ownEnd = null;
    if (own && own[0] === el.scrollLeft && own[1] === el.scrollTop) return;
    el._released = 0;
    if (el._restoreSnap) {
      el._restoreSnap = false;
      el.style.scrollSnapType = "";
    }
    if (el._momentum) {
      el._momentum = false;
      this.scrollEvent(el, "onMomentumEnd");
    }
    this.scrollEvent(el, "onScrollEnd");
  }

  // Content layers: the children of a zoomable or refreshable scroll view
  // go into a layer that scales them (zoom) and moves them down (pull to
  // refresh); the core's frames stay the unzoomed ones. A view with fading
  // edges fades its layer, which leaves the bars out (`fadeEdges`).

  /** `el`'s content layer, made now if it has none. `moves`: for a zoom or
   * a pull, whose offsets are nsh's (the browser no longer wheels it,
   * `wheelLock`); a layer that only fades leaves them the browser's. */
  ensureLayer(el, moves = true) {
    if (moves) el._layerMoves = true;
    if (el._layer) return el._layer;
    const layer = document.createElement("div");
    layer.className = "nsh-layer";
    // Its views, and the tracks its sticky cells sit in.
    for (const child of [...el.children]) {
      if (child._pinned) continue;
      if (child._id !== undefined || child._list) layer.append(child);
    }
    el.insertBefore(layer, el._spacer.nextSibling);
    el._layer = layer;
    el._zoom = 1;
    el._pull = 0;
    return layer;
  }

  zooms(el) {
    const b = el._behavior;
    return el._kind === "scroll" && !!b && b.maxZoom > b.minZoom;
  }

  /** Where the zoomed content starts in the scrolled area: centered while smaller than the viewport in a zoomable
   * view with `centerContent` (`ScrollState::centered`); a layer that only pulls (to refresh) centers nothing. */
  layerOffset(el) {
    if (!this.zooms(el) || !el._behavior.centerContent || !el._frame || !el._content) return [0, 0];
    const z = el._zoom ?? 1;
    return [Math.max(0, (el._frame[2] - el._content[0] * z) / 2), Math.max(0, (el._frame[3] - el._content[1] * z) / 2)];
  }

  /** Places the layer and sizes the scrolled area for the zoom and the pull. */
  placeLayer(el) {
    const [w, h] = el._content ?? [1, 1];
    const z = el._zoom ?? 1;
    const pull = el._pull ?? 0;
    el._spacer.style.width = `${w * z}px`;
    el._spacer.style.height = `${h * z + pull}px`;
    if (!el._layer) return;
    const [ox, oy] = this.layerOffset(el);
    el._layer.style.transform = `translate(${ox}px, ${oy + pull}px)${z !== 1 ? ` scale(${z})` : ""}`;
    // The fade is in the layer's coordinates, which this moved.
    this.fadeEdges(el);
  }

  /** Whether `el` has fading edges (`fadingEdgeLength`) and this browser
   * masks (without, the content shows unfaded). */
  fades(el) {
    const fade = el._behavior?.fade;
    return el._kind === "scroll" && !!fade && (fade[0] > 0 || fade[1] > 0) && !!this.maskProperty();
  }

  /** The mask properties this browser takes: `"mask"` (`style.mask*`),
   * WebKit's `"webkitMask"`, or `""` for none. */
  maskProperty() {
    if (this.fadeMask === undefined) {
      const supports = (p) => typeof CSS !== "undefined" && !!CSS.supports?.(`${p}-image`, "linear-gradient(#000, #000)");
      this.fadeMask = supports("mask") ? "mask" : supports("-webkit-mask") ? "webkitMask" : "";
    }
    return this.fadeMask;
  }

  /** Fades `el`'s content at the ends of its axis as content passes them
   * (`fadingEdges`), with a mask on its content layer: the mask of the
   * scroll view itself would fade its scroll bar too (the browser's, and
   * nsh's own and a built-in bar, which stay out of the layer). The layer
   * scrolls, so the mask is placed at the offset of the last scroll event
   * (no layout read), in the layer's coordinates (moved by a pull, scaled
   * by a zoom). It reaches a content's length past the viewport both ways:
   * the browser may scroll a frame before the mask follows, which then
   * shows the fade a little off, never content cut away. No fade, no mask. */
  fadeEdges(el) {
    const layer = el._layer;
    if (!layer) return;
    const p = this.maskProperty();
    const s = layer.style;
    const unmask = () => {
      if (!el._fadeImage) return;
      el._fadeImage = el._fadeBox = el._fadePosition = null;
      for (const k of ["Image", "Size", "Position", "Repeat", "Origin", "Clip"]) s[p + k] = "";
      for (const k of ["left", "top", "width", "height", "borderLeft", "borderTop", "boxSizing", "transformOrigin"]) s[k] = "";
    };
    if (!this.fades(el) || !el._frame || !el._content) return unmask();
    const h = !!el._horizontal;
    const axis = h ? 0 : 1;
    const z = el._zoom ?? 1;
    const pull = el._pull ?? 0;
    const view = el._frame[2 + axis];
    const total = el._content[axis] * z;
    const [x, y] = el._offset ?? [0, 0];
    const offset = h ? x : y - pull;
    const [[l0, s0], [l1, s1]] = fadingEdges(el._behavior.fade, view, total, offset);
    if (!(l0 > 0 && s0 > 0) && !(l1 > 0 && s1 > 0)) return unmask();
    // A mask shows only within its element's box (Chromium draws none on
    // an empty one, `mask-clip: no-clip` or not), so the layer's box,
    // a point at its origin, takes in the content: a transparent border
    // reaches back past the origin, where its views' frames start, without
    // moving them. It ends at the content's end, adding nothing to the
    // scrolled area (the spacer's), as nothing back from the origin does.
    const [fw, fh] = [el._frame[2] / z, el._frame[3] / z];
    const [cw, ch] = el._content;
    const [x0, x1] = [-fw, cw];
    const [y0, y1] = [-fh, ch];
    const box = `${x0} ${x1} ${y0} ${y1}`;
    if (el._fadeBox !== box) {
      el._fadeBox = box;
      s.boxSizing = "border-box";
      s.left = `${x0}px`;
      s.top = `${y0}px`;
      s.borderLeft = `${-x0}px solid transparent`;
      s.borderTop = `${-y0}px solid transparent`;
      s.width = `${x1 - x0}px`;
      s.height = `${y1 - y0}px`;
      // Zoomed about the content's origin, as before.
      s.transformOrigin = `${-x0}px ${-y0}px`;
    }
    // The viewport in the layer's coordinates.
    const [ox, oy] = this.layerOffset(el);
    const start = ((h ? x : y) - (h ? ox : oy + pull)) / z;
    const len = view / z;
    const pad = (total + view) / z;
    const across = (el._content[1 - axis] * z + el._frame[3 - axis]) / z;
    const image = `linear-gradient(${h ? "to right" : "to bottom"}, rgba(0,0,0,${1 - s0}) ${pad}px, #000 ${pad + l0 / z}px, `
      + `#000 ${pad + len - l1 / z}px, rgba(0,0,0,${1 - s1}) ${pad + len}px)`;
    if (el._fadeImage !== image) {
      el._fadeImage = image;
      s[`${p}Image`] = image;
      s[`${p}Size`] = h ? `${len + 2 * pad}px ${2 * across}px` : `${2 * across}px ${len + 2 * pad}px`;
      s[`${p}Repeat`] = "no-repeat";
      // Placed from the content's origin, over the whole box.
      s[`${p}Origin`] = "padding-box";
      s[`${p}Clip`] = "border-box";
    }
    const position = h ? `${start - pad}px ${-across}px` : `${-across}px ${start - pad}px`;
    if (el._fadePosition !== position) {
      el._fadePosition = position;
      s[`${p}Position`] = position;
    }
  }

  /** The zoom the content of `el` is shown at (its zoomable scroll views', multiplied). */
  zoomOf(el) {
    let z = 1;
    for (let e = el.parentNode; e && e !== this.root; e = e.parentNode) if (e._layer && e._zoom) z *= e._zoom;
    return z;
  }

  /** Zooms `el` to `scale` with content point (cx, cy) (unzoomed) at (fx, fy) in its viewport. */
  zoomContent(el, scale, cx, cy, fx, fy) {
    el._zoom = scale;
    this.placeLayer(el);
    const [ox, oy] = this.layerOffset(el);
    el.scrollLeft = cx * scale + ox - fx;
    el.scrollTop = cy * scale + oy - fy;
    this.call((w) => w.nsh_zoom(el._id, scale));
    this.scrolled(el);
  }

  /** The content point (unzoomed) at (fx, fy) in the viewport of `el`. */
  contentPoint(el, fx, fy) {
    const [ox, oy] = this.layerOffset(el);
    const z = el._zoom ?? 1;
    return [(el.scrollLeft + fx - ox) / z, (el.scrollTop + fy - oy) / z];
  }

  /** The zoom limits; past them by a rubber band while pinching when `bouncesZoom`. */
  limitZoom(el, scale, rubber) {
    const b = el._behavior;
    const min = b.minZoom;
    const max = Math.max(b.maxZoom, min);
    if (scale > max) return rubber && b.bouncesZoom ? max * Math.pow(scale / max, 0.3) : max;
    if (scale < min) return rubber && b.bouncesZoom ? min * Math.pow(scale / min, 0.3) : min;
    return scale;
  }

  /** Animates the zoom to `scale` with content point (cx, cy) moving to (fx, fy). */
  animateZoom(el, scale, cx, cy, fx, fy, done) {
    this.stopZoom(el);
    const z0 = el._zoom;
    const [x0, y0] = this.contentPoint(el, fx, fy);
    const t0 = performance.now();
    const step = (now) => {
      // Running while a frame is asked for: not after the last, nor after
      // one that throws.
      el._zoomAnimation = 0;
      const t = Math.min(1, (now - t0) / 250);
      const k = 1 - Math.pow(1 - t, 3);
      this.zoomContent(el, z0 + (scale - z0) * k, x0 + (cx - x0) * k, y0 + (cy - y0) * k, fx, fy);
      if (t < 1) el._zoomAnimation = this.askStep(el, step);
      else done?.();
    };
    el._zoomAnimation = this.askStep(el, step);
  }

  /** Stops `el`'s zoom animation (`animateZoom`) where it is. */
  stopZoom(el) {
    this.dropStep(el._zoomAnimation);
    el._zoomAnimation = 0;
  }

  /** A zoom ended: back within the limits, and canvases drawn again at the new resolution. */
  zoomEnded(el, fx, fy) {
    const settled = () => {
      for (const canvas of el._layer?.querySelectorAll("canvas, .nsh-canvas-still") ?? []) {
        const view = this.viewOf(canvas);
        if (view) this.drawSoon(view);
      }
    };
    const target = this.limitZoom(el, el._zoom, false);
    if (Math.abs(target - el._zoom) > 1e-3) {
      const [cx, cy] = this.contentPoint(el, fx, fy);
      this.animateZoom(el, target, cx, cy, fx, fy, settled);
    } else settled();
  }

  /** `zoomTo({ scale, x, y, animated })`: content point (x, y) to the middle of the viewport, or the point there now. */
  zoomCommand(el, scale, x, y, animated) {
    if (!this.zooms(el) || !el._frame) return;
    // Not one of the core's counted scrolls (`ScrollBy`, `ScrollTo`), as on the other platforms.
    const target = this.limitZoom(el, scale, false);
    const fx = el._frame[2] / 2;
    const fy = el._frame[3] / 2;
    const [px, py] = this.contentPoint(el, fx, fy);
    const cx = x ?? px;
    const cy = y ?? py;
    if (animated) this.animateZoom(el, target, cx, cy, fx, fy, () => this.zoomEnded(el, fx, fy));
    else {
      this.zoomContent(el, target, cx, cy, fx, fy);
      this.zoomEnded(el, fx, fy);
    }
  }

  /** Ctrl+wheel (and touchpad pinches, which browsers send as one) zooms the zoomable scroll view under the pointer; whether there was one. */
  wheelZoom(e) {
    const el = this.ancestors(this.viewOf(e.target)).find((v) => this.zooms(v) && v._behavior.pinch);
    if (!el) return false;
    const r = el.getBoundingClientRect();
    const fx = e.clientX - r.left;
    const fy = e.clientY - r.top;
    // A mouse wheel's notches are large deltas, a touchpad pinch's small ones.
    const dy = e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY;
    const factor = Math.abs(dy) >= 50 ? Math.pow(1.25, -Math.sign(dy)) : Math.exp(-dy * 0.01);
    const [cx, cy] = this.contentPoint(el, fx, fy);
    this.stopZoom(el);
    this.zoomContent(el, this.limitZoom(el, el._zoom * factor, false), cx, cy, fx, fy);
    clearTimeout(el._wheelZoomTimer);
    el._wheelZoomTimer = setTimeout(() => this.zoomEnded(el, fx, fy), 200);
    return true;
  }

  /** `onPinch` of Safari's touchpad pinches (gesture events, `phase` 0 /
   * 1 / 2): the nearest view around the target that listens hears the
   * pinch from its start to its end; true when it takes it: no view that
   * pinches natively (a zoomable scroll view, `pinch` values) is nearer,
   * nor is it one (`input::wheel_listener`). Other browsers send a pinch
   * as Ctrl + wheel, which `onWheel` hears. */
  pinchEvent(e, phase) {
    let p = this.pinching;
    if (phase === 0) {
      p = this.pinching = null;
      const view = this.viewOf(e.target);
      let nearer = false;
      for (const el of view ? this.ancestors(view) : []) {
        const zooms = (this.zooms(el) && el._behavior.pinch) || !!el._gestures?.pinch;
        if (el._events?.has("onPinch")) {
          p = this.pinching = { el, takes: !nearer && !zooms, scale: 1 };
          break;
        }
        nearer ||= zooms;
      }
    }
    if (!p) return false;
    if (!p.el.isConnected) {
      this.pinching = null;
      return false;
    }
    if (p.takes) e.preventDefault();
    const r = p.el.getBoundingClientRect();
    const z = this.cssZoom(p.el);
    const [pageX, pageY] = this.point(e);
    // Nothing changes at the end, as on the native backends.
    const delta = phase === 2 ? 0 : e.scale / (p.scale || 1) - 1;
    p.scale = e.scale;
    this.event(p.el._id, "onPinch", {
      position: { x: (e.clientX - r.left) / z, y: (e.clientY - r.top) / z },
      pagePosition: { x: pageX, y: pageY },
      delta,
      phase: phase === 0 ? "start" : phase === 1 ? "move" : "end",
      modifiers: { control: e.ctrlKey, alt: e.altKey, shift: e.shiftKey, platform: e.metaKey },
    });
    if (phase === 2) this.pinching = null;
    return p.takes;
  }

  /** Safari's touchpad pinches (gesture events; it sends no ctrl+wheel). */
  gestureZoom(e, phase) {
    const el = phase === 0
      ? this.ancestors(this.viewOf(e.target)).find((v) => this.zooms(v) && v._behavior.pinch)
      : this.gesture;
    if (!el) return;
    e.preventDefault();
    const r = el.getBoundingClientRect();
    const fx = (e.clientX ?? r.left + r.width / 2) - r.left;
    const fy = (e.clientY ?? r.top + r.height / 2) - r.top;
    if (phase === 0) {
      this.gesture = el;
      el._gestureStart = el._zoom;
    }
    const [cx, cy] = this.contentPoint(el, fx, fy);
    this.zoomContent(el, this.limitZoom(el, el._gestureStart * e.scale, true), cx, cy, fx, fy);
    if (phase === 2) {
      this.gesture = null;
      this.zoomEnded(el, fx, fy);
    }
  }

  /** Safari's touchpad pinches (gesture events) on a view with `pinch`
   * values: `nsh_transform_gesture` from the start to the end. iOS Safari
   * sends these for two-finger touches too, which the touch path already
   * pinches (`startTwoFinger`). */
  gesturePinch(e, phase) {
    let p = this.gesturePinchState;
    if (phase === 0) {
      this.gesturePinchState = p = null;
      if (this.gesture) return;
      for (const q of this.pointers.values()) if (q.pointerType === "touch") return;
      const view = this.viewOf(e.target);
      const el = view && this.ancestors(view).find((v) => v._gestures?.pinch);
      if (!el) return;
      p = this.gesturePinchState = { el, scale: e.scale ?? 1 };
    }
    if (!p) return;
    if (!p.el.isConnected) {
      this.gesturePinchState = null;
      return;
    }
    e.preventDefault();
    p.scale = e.scale ?? p.scale;
    this.call((w) => w.nsh_transform_gesture(p.el._id, 0, phase, p.scale));
    if (phase === 2) this.gesturePinchState = null;
  }

  // Pull to refresh (vertical scroll views with `onRefresh`, and
  // `refreshing`): dragged past the top, the content moves down over a
  // spinner; released far enough, it refreshes and keeps room for the
  // spinner until `refreshing` turns false. Only touches pull (mouse drags
  // never scroll), through touch events here (the browser scrolls them
  // otherwise).

  op_ref([, id, refreshing]) {
    const el = this.view(id);
    if (!el || el._kind !== "scroll" || el._horizontal) return;
    this.ensureLayer(el);
    const was = !!el._refreshing;
    el._refreshing = refreshing;
    if (refreshing) el._refreshDismissing = false;
    else if (was && el._pull > 0) el._refreshDismissing = true;
    if (!el._pulling) {
      if (refreshing && el.scrollTop <= 0.5) this.animatePull(el, this.refreshSpace(el));
      else if (!refreshing && el._pull > 0) this.animatePull(el, 0);
    }
    this.updateSpinner(el);
  }

  refreshThreshold(el) {
    return el._behavior?.refreshIndicator?.height ?? REFRESH_PULL;
  }

  refreshSpace(el) {
    return el._behavior?.refreshIndicator?.height ?? REFRESH_SPACE;
  }

  refreshable(el) {
    return el._kind === "scroll" && !el._horizontal && !this.zooms(el) && (el._events.has("onRefresh") || el._refreshing);
  }

  installPull(el) {
    this.ensureLayer(el);
    if (el._pullTouch) return;
    el._pullTouch = true;
    let start = null;
    el.addEventListener("touchstart", (e) => {
      start = e.touches.length === 1 && this.refreshable(el) && el._behavior?.enabled !== false
        ? { x: e.touches[0].clientX, y: e.touches[0].clientY, v: el.scrollTop - el._pull, vertical: false, pulling: false }
        : null;
    }, { passive: true });
    el.addEventListener("touchmove", (e) => {
      if (!start || e.touches.length !== 1) return;
      const dy = e.touches[0].clientY - start.y;
      if (!start.vertical) {
        // As a vertical scroll view's drag on the native backends, the pull
        // starts past the pan slop and only along its axis: a swipe more
        // sideways than down (a horizontal scroll view inside) is the
        // browser's, from its first move.
        const dx = e.touches[0].clientX - start.x;
        if (Math.hypot(dx, dy) <= PAN_SLOP) return;
        if (Math.abs(dx) > Math.abs(dy)) {
          start = null;
          return;
        }
        start.vertical = true;
      }
      const v = start.v - dy;
      if (v >= 0 && el._pull <= 0) return;
      // Once the browser scrolls, the gesture is its own.
      if (!e.cancelable) {
        start = null;
        return;
      }
      e.preventDefault();
      if (!start.pulling) {
        start.pulling = true;
        el._pulling = true;
        if (!el._refreshing) el._refreshDismissing = false;
        this.stopPull(el);
      }
      this.dragPull(el, v);
    }, { passive: false });
    const end = () => {
      if (start?.pulling) {
        el._pulling = false;
        this.releasePull(el);
      }
      start = null;
    };
    el.addEventListener("touchend", end);
    el.addEventListener("touchcancel", end);
  }

  /** A drag to offset `v` (negative: pulled past the top by that much). */
  dragPull(el, v) {
    if (v >= 0) {
      this.setPull(el, 0);
      el.scrollTop = v;
      return;
    }
    el.scrollTop = 0;
    const over = -v;
    // Refreshing, the spinner's room is the pull's start.
    const space = this.refreshSpace(el);
    this.setPull(el, el._refreshing ? Math.min(over, space) + Math.max(0, over - space) * 0.5 : over * 0.5);
  }

  releasePull(el) {
    if (!el._refreshing && el._events.has("onRefresh") && el._pull >= this.refreshThreshold(el)) {
      // Shown right away, as UIRefreshControl does; JS turns it off.
      el._refreshing = true;
      el._refreshDismissing = false;
      this.event(el._id, "onRefresh");
    }
    this.animatePull(el, el._refreshing && el._pull > 0 ? this.refreshSpace(el) : 0);
  }

  setPull(el, pull) {
    if (pull === el._pull) return;
    el._pull = pull;
    if (pull <= 0) el._refreshDismissing = false;
    this.placeLayer(el);
    this.updateSpinner(el);
    this.scrolled(el);
    this.call((w) => w.nsh_pull(el._id, pull));
  }

  animatePull(el, target) {
    this.stopPull(el);
    const from = el._pull ?? 0;
    if (from === target) return;
    const t0 = performance.now();
    const step = (now) => {
      // Running while a frame is asked for: not after the last, nor after
      // one that throws.
      el._pullAnimation = 0;
      const t = Math.min(1, (now - t0) / 250);
      this.setPull(el, from + (target - from) * (1 - Math.pow(1 - t, 3)));
      if (t < 1) el._pullAnimation = this.askStep(el, step);
    };
    el._pullAnimation = this.askStep(el, step);
  }

  /** Stops `el`'s pull animation (`animatePull`) where it is. */
  stopPull(el) {
    this.dropStep(el._pullAnimation);
    el._pullAnimation = 0;
  }

  /** The spinner above the content: its spokes appear as it is pulled, turn while refreshing, and keep turning while fading out on dismiss. */
  updateSpinner(el) {
    // Off, the app draws its own (from `pullValue`).
    const shown = el._pull > 0 && !el._behavior?.refreshIndicator;
    let spinner = el._spinner;
    if (!shown) {
      if (spinner) {
        spinner.classList.add("nsh-gone");
        spinner.classList.remove("spin", "full");
        spinner.style.opacity = "";
      }
      return;
    }
    if (!spinner) {
      spinner = el._spinner = document.createElement("div");
      spinner.className = "nsh-spinner";
      for (let i = 0; i < 8; i++) {
        spinner.append(document.createElement("i"));
      }
      el.append(spinner);
    }
    spinner.classList.remove("nsh-gone");
    const space = this.refreshSpace(el);
    spinner.style.top = `${el._pull - space / 2 - 10}px`;
    const active = !!(el._refreshing || el._refreshDismissing);
    const progress = active ? 1 : Math.min(1, el._pull / this.refreshThreshold(el));
    const count = Math.min(8, Math.ceil(progress * 8));
    [...spinner.children].forEach((spoke, i) => spoke.classList.toggle("nsh-hidden", i >= count));
    // Pulled all the way, the spokes fade behind the lead one.
    spinner.classList.toggle("full", progress >= 1);
    spinner.classList.toggle("spin", active);
    spinner.style.opacity = el._refreshDismissing ? String(Math.min(1, el._pull / space)) : "";
  }


  // Canvas

  op_cv([, id, ops]) {
    const el = this.view(id);
    if (!el) return;
    el._ops = ops;
    el._letters = ops.some(([name]) => name === "fillText" || name === "strokeText");
    // An image whose download failed is asked for again when the app draws
    // it again, not on every frame an animated value redraws the canvas.
    for (const [name, uri] of ops) {
      if (name !== "drawImage") continue;
      const src = this.asset(uri);
      if (this.images.get(src)?.failed) this.images.delete(src);
    }
    this.drawSoon(el);
  }

  /**
   * Draws canvas view `el` once before the next paint. Each input event,
   * timer or socket message is a task with a batch of its own, and several
   * can come between two frames (pointer moves, a stream of updates): each
   * replays the whole drawing, only the last of them is ever shown, and the
   * replays hold the main thread the input waits on. So a change waits for
   * the next frame, and the canvases changed before it draw once there. A
   * change made in a frame (the engine's `nsh_frame` stepping an animated
   * value) draws at the end of its callback, before that frame's paint: a
   * `requestAnimationFrame` asked for there would come a frame late.
   */
  drawSoon(el) {
    (this.drawQueue ??= new Set()).add(el);
    if (this.drawQueued) return;
    this.drawQueued = true;
    const run = () => {
      this.drawQueued = false;
      this.flushDraws();
    };
    if (this.inFrame) queueMicrotask(run);
    else requestAnimationFrame(run);
  }

  /** Draws the canvases waiting for a frame (`drawSoon`) now: a picture of them (`paintHost`) shows what they draw. */
  flushDraws() {
    const queue = this.drawQueue;
    if (!queue?.size) return;
    this.drawQueue = new Set();
    for (const el of queue) this.draw(el);
  }

  draw(el, canvas = el._canvas) {
    if (!canvas || !el._frame || !el._ops) return;
    this.cancelStill(el);
    if (el._still) {
      el._still.replaceWith(canvas);
      el._still = null;
    }
    // Zoomed in, drawn at the resolution it is shown at.
    const ratio = (devicePixelRatio || 1) * Math.min(4, this.zoomOf(el));
    const [, , w, h] = el._frame;
    const pw = Math.max(1, Math.round(w * ratio));
    const ph = Math.max(1, Math.round(h * ratio));
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    }
    const cx = canvas.getContext("2d");
    cx.setTransform(ratio, 0, 0, ratio, 0, 0);
    cx.clearRect(0, 0, w, h);
    // What text takes from the page's canvas, as another one is not in its
    // place (after the size, which resets a context).
    if (canvas !== el._canvas) {
      const cs = getComputedStyle(el._canvas);
      cx.direction = cs.direction;
      cx.lang = (el._canvas.closest("[lang]") ?? document.documentElement).lang;
      cx.letterSpacing = cs.letterSpacing === "normal" ? "0px" : cs.letterSpacing;
      cx.wordSpacing = cs.wordSpacing;
    }
    this.replayCanvas(cx, el._ops, el._slots, (uri) => {
      const img = this.canvasImage(uri, el);
      // A cross-origin image without CORS taints the canvas for good
      // (the browser never clears the flag): shaders' pictures leave
      // it out (`paintTree`).
      if (img && !this.paintable(img)) canvas._tainted = true;
      return img;
    });
    // A canvas and an image can round a fractional edge differently.
    if (w > 0 && h > 0 && w <= ICON_SIZE && h <= ICON_SIZE && pw * ph <= ICON_PIXELS &&
        Number.isInteger(w) && Number.isInteger(h) && w * ratio === pw && h * ratio === ph &&
        !el._slots.length && !canvas._tainted && el._ops.length && canvas.isConnected) this.queueStill(el);
  }

  cancelStill(el) {
    this.canvasStills?.queue.delete(el);
    if (el._settling) el._settling = null;
  }

  /**
   * A redraw removes the old entry before adding the new one, so the
   * earliest deadline comes first. Share one timer and spread the work
   * of a long list over frames, even when all its icons rest at once.
   */
  queueStill(el) {
    const pending = (this.canvasStills ??= { queue: new Map() });
    pending.queue.set(el, performance.now() + ICON_REST_MS);
    if (pending.timer != null || pending.frame != null) return;
    const frame = () => {
      pending.timer = null;
      pending.frame = requestAnimationFrame(run);
    };
    const run = () => {
      pending.frame = null;
      const now = performance.now();
      let count = 0;
      for (const [icon, due] of pending.queue) {
        if (due > now) {
          pending.timer = setTimeout(frame, Math.ceil(due - now));
          return;
        }
        // toBlob can read pixels back from the GPU before it returns.
        // Always start one. Limit the count too when readback is cheap.
        if (count > 0 && (count >= ICON_BATCH || performance.now() - now >= ICON_BUDGET_MS)) return frame();
        pending.queue.delete(icon);
        this.stillCanvas(icon);
        count++;
      }
    };
    pending.timer = setTimeout(frame, ICON_REST_MS);
  }

  /**
   * Chromium can keep a compositor layer per canvas, even a small icon
   * drawn just once. Let a decoded picture take its place until the next
   * draw. Keep the canvas on screen throughout encoding and decoding.
   */
  async stillCanvas(el) {
    // Only vector drawings. A font or image may still be loading.
    if (el._ops.some(([op]) => op === "drawImage" || op === "fillText" || op === "strokeText")) return;
    const canvas = el._canvas;
    const pending = this.canvasStills;
    const still = (el._settling = document.createElement("img"));
    const current = () => this.canvasStills === pending && el._settling === still &&
      !this.drawQueue?.has(el) && canvas.parentNode === el && canvas.isConnected && !el._slots.length;
    try {
      if (!current()) return;
      const blob = await new Promise((resolve) => canvas.toBlob(resolve));
      if (!blob || !current()) return;
      const uri = await blobDataURL(blob);
      if (!uri || !current()) return;
      still.className = "nsh-fill nsh-canvas-still";
      still.alt = "";
      still.draggable = false;
      still.src = uri;
      await still.decode();
      if (!current()) return;
      canvas.replaceWith(still);
      el._still = still;
      canvas.width = 0; // Release the backing store. The next draw sets its size again.
    } catch {
      // Encoding failed or the page disallows data images. Keep the drawing.
    } finally {
      if (el._settling === still) el._settling = null;
    }
  }

  /**
   * Canvas view `el`'s drawing on a canvas in main memory (`letterCanvas`),
   * for the caller to free; the page's own where its text takes something
   * from the page that a context cannot be given: it would look different.
   */
  steadyDrawing(el) {
    const cs = getComputedStyle(el._canvas);
    const plain = (v, none) => !v || v === none;
    if (!plain(cs.webkitFontSmoothing, "auto") || !plain(cs.fontFeatureSettings, "normal") || !plain(cs.fontVariantLigatures, "normal")) {
      return el._canvas;
    }
    const canvas = letterCanvas();
    this.draw(el, canvas);
    return canvas;
  }

  /**
   * Replays a drawing (`cv`'s operations, `src/canvas.rs`) onto 2D context
   * `cx`, whose transform maps points: `slots` are its animated values
   * (missing ones read 0), `image(uri)` the loaded image a `drawImage`
   * names, or none (it draws nothing).
   */
  replayCanvas(cx, ops, slots, image) {
    cx.save();
    const v = (n) => (Array.isArray(n) && n[0] === "$" ? (slots?.[n[1]] ?? 0) : n);
    const paint = (p) => {
      if (Array.isArray(p) && p[0] === "$") return slots?.[p[1]] ?? "transparent";
      if (p && typeof p === "object" && p.g) {
        const a = p.args;
        const g = p.g === "linear" ? cx.createLinearGradient(a[0], a[1], a[2], a[3])
          : p.g === "radial" ? cx.createRadialGradient(a[0], a[1], a[2], a[3], a[4], a[5])
            : cx.createConicGradient(a[0], a[1], a[2]);
        for (const [offset, color] of p.stops) g.addColorStop(Math.min(1, Math.max(0, offset)), color);
        return g;
      }
      return p;
    };
    const path = (ops) => {
      const p = new Path2D();
      for (const [name, ...args] of ops) {
        if (name === "roundRect") p.roundRect(...args.slice(0, 4).map(v), args[4].map(v));
        else p[name](...args.map(v));
      }
      return p;
    };
    for (const [name, ...args] of ops) {
      try {
        if (name.startsWith("=")) {
          const prop = name.slice(1);
          cx[prop] = prop.endsWith("Style") ? paint(args[0]) : v(args[0]);
        } else if (name === "fill" || name === "clip") {
          if (args[0]) cx[name](path(args[0]), args[1]);
          else cx[name](args[1]);
        } else if (name === "stroke") {
          if (args[0]) cx.stroke(path(args[0]));
          else cx.stroke();
        } else if (name === "shadowOffset") {
          cx.shadowOffsetX = args[0];
          cx.shadowOffsetY = args[1];
        } else if (name === "roundRect") {
          cx.roundRect(...args.slice(0, 4).map(v), args[4].map(v));
        } else if (name === "drawImage") {
          const img = image(args[0]);
          if (!img) continue;
          // The source in the image's pixels; a missing destination size
          // is the source's over the file name's density (`@3x`), as an
          // `Image`'s, never the screen's (`CanvasImage::density`).
          const [sx, sy, sw, sh] = args[1] ?? [0, 0, img.naturalWidth || img.width, img.naturalHeight || img.height];
          const [dx, dy, dw, dh] = args.slice(2).map(v);
          const density = imageDensity(args[0]);
          cx.drawImage(
            img, sx, sy, sw, sh, dx, dy,
            Number.isFinite(dw) ? dw : sw / density,
            Number.isFinite(dh) ? dh : sh / density,
          );
        } else if (name === "fillText" || name === "strokeText") {
          cx[name](args[0], ...args.slice(1).map(v));
        } else if (name === "setLineDash") {
          cx.setLineDash(args[0]);
        } else if (typeof cx[name] === "function") {
          cx[name](...args.map(v));
        }
      } catch (err) {
        console.warn("[nsh] canvas", name, err);
      }
    }
    cx.restore();
  }

  /**
   * `OffscreenCanvas.convertToBlob` (`Command::RenderCanvas`): the drawing
   * replayed as `draw` replays a canvas view's, into a transparent
   * `width` × `height` pixel canvas of its own at `scale` pixels per point,
   * its animated values at 0, once the images it names have loaded (a
   * failed one draws nothing), and encoded as `type`. The bytes, or why
   * there are none, go to the engine (`nsh_canvas_image`, with a
   * `CANVAS_IMAGE` status): a canvas over the browser's size limit
   * (`offscreenCanvas`) answers `TOO_LARGE`, which the app gets as
   * `ERR_NSH_QUOTA_EXCEEDED`.
   */
  async renderCanvas(request, ops, width, height, scale, type) {
    const app = this.app;
    let status = CANVAS_IMAGE.OK;
    let bytes;
    try {
      const uris = [...new Set(ops.filter(([name]) => name === "drawImage").map(([, uri]) => uri))];
      const images = new Map(await Promise.all(uris.map(async (uri) => [uri, await this.offscreenImage(uri)])));
      const { canvas, cx } = this.offscreenCanvas(width, height);
      cx.setTransform(scale, 0, 0, scale, 0, 0);
      this.replayCanvas(cx, ops, null, (uri) => images.get(uri));
      let blob;
      try {
        blob = canvas.convertToBlob
          ? await canvas.convertToBlob({ type })
          : await new Promise((resolve) => canvas.toBlob(resolve, type));
      } catch (err) {
        // A size the canvas took but the encoder has no memory for.
        if (err?.name === "RangeError" || err?.name === "IndexSizeError") throw new CanvasTooLarge(tooLarge(width, height));
        throw err;
      }
      // `toBlob` hands no error, only nothing, when the bitmap is too large to encode.
      if (!blob) throw new CanvasTooLarge(tooLarge(width, height));
      bytes = new Uint8Array(await blob.arrayBuffer());
    } catch (err) {
      status = err instanceof CanvasTooLarge ? CANVAS_IMAGE.TOO_LARGE : CANVAS_IMAGE.FAILED;
      bytes = String(err?.message ?? err);
    }
    if (app !== this.app) return;
    this.call((w) => this.withStrings([bytes], (p, l) => w.nsh_canvas_image(request, status, p, l)));
  }

  /**
   * A `width` × `height` pixel canvas and its 2D context for an offscreen
   * render, or a `CanvasTooLarge` when the browser cannot make one that size.
   * Past their limits (iOS WebKit's is 16777216 pixels in all; Chromium's and
   * Firefox's are larger than the core's own) browsers make no context,
   * throw, or make a canvas that silently draws nothing, so one opaque pixel
   * is drawn in the far corner and read back before the drawing: a canvas
   * that kept it holds every pixel. Sizes that failed are remembered
   * (`tooLargeCanvases`): any size at least as large in both sides fails
   * again without allocating.
   */
  offscreenCanvas(width, height) {
    const known = (this.tooLargeCanvases ??= []);
    if (known.some(([w, h]) => width >= w && height >= h)) throw new CanvasTooLarge(tooLarge(width, height));
    const fail = () => {
      known.push([width, height]);
      if (known.length > 8) known.shift();
      return new CanvasTooLarge(tooLarge(width, height));
    };
    let canvas;
    let cx;
    try {
      canvas = typeof OffscreenCanvas !== "undefined"
        ? new OffscreenCanvas(width, height)
        : Object.assign(document.createElement("canvas"), { width, height });
      cx = canvas.getContext("2d");
    } catch {
      throw fail();
    }
    if (!cx) throw fail();
    const x = width - 1;
    const y = height - 1;
    let kept;
    try {
      cx.fillRect(x, y, 1, 1);
      kept = cx.getImageData(x, y, 1, 1).data[3] === 255;
      cx.clearRect(x, y, 1, 1);
    } catch {
      kept = false;
    }
    if (!kept) throw fail();
    return { canvas, cx };
  }

  /**
   * The image at `uri` for an offscreen render, loaded (null when it fails):
   * one that would taint the canvas (another origin's without CORS) is
   * asked for again with CORS, so the image can still be read back. One that
   * fails is skipped with a warning, as every platform skips it; when it
   * loads without CORS but not with it, the warning says that its server
   * sends no CORS headers.
   */
  offscreenImage(uri) {
    const src = this.asset(uri);
    const cached = this.images.get(src);
    if (cached?.ready && this.paintable(cached.img)) return Promise.resolve(cached.img);
    const load = (cors) => new Promise((resolve) => {
      const img = new Image();
      if (cors) img.crossOrigin = "anonymous";
      img.onload = () => resolve(img);
      img.onerror = () => resolve(null);
      img.src = src;
    });
    const cors = !/^(data|blob):/.test(src) && !sameOrigin(src);
    return load(cors).then(async (img) => {
      if (img) return img;
      if (cors && await load(false)) {
        console.warn(`[nsh] offscreen canvas: ${uri} is skipped: its server (${originOf(src)}) sends no CORS headers (Access-Control-Allow-Origin), so the page cannot read it back; on the web, images come from the page's origin or servers that allow CORS`);
      } else {
        console.warn(`[nsh] offscreen canvas: ${uri} could not be loaded and is skipped`);
      }
      return null;
    });
  }

  canvasImage(uri, el) {
    const src = this.asset(uri);
    let entry = this.images.get(src);
    if (!entry) {
      const img = new Image();
      entry = { img, ready: false, waiting: new Set() };
      img.onload = () => {
        entry.ready = true;
        for (const w of entry.waiting) this.drawSoon(w);
      };
      // A failed download is not tried again by the draws that follow (an
      // animated canvas draws every frame): it stays failed until a new
      // drawing (`op_cv`) forgets it, and the next draw asks again.
      img.onerror = () => {
        entry.failed = true;
        entry.waiting.clear();
      };
      this.setImageSource(img, uri, src);
      this.images.set(src, entry);
    }
    if (entry.ready) return entry.img;
    if (entry.failed) return null;
    entry.waiting.add(el);
    return null;
  }

  // Gestures

  /** `pan`: the axes with a bound value (1: x, 2: y). */
  op_g([, id, pan, pinch, rotation]) {
    const el = this.view(id);
    if (!el) return;
    el._gestures = { pan, pinch, rotation };
    this.updateTouchAction(el);
  }

  // Inputs

  /** A field; `css` is the class of its text (font, color, alignment,
   * line height, placeholder and caret colors). */
  op_in([, id, config, css]) {
    const el = this.view(id);
    if (!el) return;
    let field = el._field;
    const tag = config.multiline ? "TEXTAREA" : "INPUT";
    // The field the new kind replaces, if any: the text and the edit count
    // are the user's (the core sends a value only when it changes), and the
    // selection and the focus move with them, as on iOS and macOS.
    let restoreFocus = false;
    let restoreSelection = null;
    if (!field || field.tagName !== tag) {
      const old = field;
      const value = old ? old.value : "";
      const known = old ? old._known : "";
      const count = old ? old._count : 0;
      // An email field has no selection range (`selectionStart` is null).
      const range = old && old.type !== "email" ? [old.selectionStart, old.selectionEnd] : null;
      const focused = !!old && document.activeElement === old;
      old?.remove();
      field = document.createElement(tag);
      field.className = "nsh-field";
      field.value = value;
      field._count = count;
      // The text last reported or set: an `input` event that leaves it
      // (a composition's end in Safari, after the text it committed was
      // reported) reports nothing.
      field._known = known;
      this.wireInput(el, field);
      el._field = field;
      el.append(field);
      if (el._content) this.placeContent(el);
      else this.fieldStop(el);
      if (focused) {
        restoreFocus = true;
        restoreSelection = range;
      }
    }
    swapClass(field, "_class", this.styleClass(css));
    this.fieldAria(el, field);
    // Filling the view, or placed at its content's frame (`placeContent`).
    field.classList.toggle("nsh-inset", !el._content);
    field.placeholder = config.placeholder;
    if (!config.multiline) {
      field.type = config.secure ? "password"
        : config.keyboard === "email-address" ? "email"
          : config.keyboard === "url" ? "url"
            : config.keyboard === "phone-pad" ? "tel" : "text";
      field.inputMode = { "number-pad": "numeric", numeric: "decimal", "decimal-pad": "decimal", "numbers-and-punctuation": "text", "phone-pad": "tel", "email-address": "email", url: "url" }[config.keyboard] ?? "text";
    }
    // A textarea that submits shows the return key's action too.
    if (!config.multiline || config.submit !== "newline") {
      field.enterKeyHint = { done: "done", go: "go", next: "next", search: "search", send: "send" }[config.returnKey] ?? "enter";
    } else field.removeAttribute("enterkeyhint");
    field.readOnly = !config.editable;
    // A password shown as plain text (a password field that is not secure)
    // is never capitalized or checked (the closest the browser has to
    // Android's visible password keyboard).
    const password = !config.secure && (config.autoComplete === "current-password" || config.autoComplete === "new-password");
    const correct = config.autoCorrect && !password;
    field.autocapitalize = password || config.autoCapitalize === "none" ? "off" : config.autoCapitalize;
    field.spellcheck = correct;
    // `spellcheck` alone only stops suggestions: Chrome on Android still asks
    // the keyboard to autocorrect unless this attribute is off.
    field.setAttribute("autocorrect", correct ? "on" : "off");
    if (config.autoComplete != null) field.setAttribute("autocomplete", config.autoComplete);
    else field.removeAttribute("autocomplete");
    field._maxLength = config.maxLength ?? null;
    this.fieldLimit(field);
    const first = !el._config;
    el._config = config;
    field.classList.toggle("nsh-ph", !!config.placeholderColor);
    field.classList.toggle("nsh-sel", !!config.selectionColor);
    // A built-in bar of the app's takes the textarea's indicator's place.
    field.classList.toggle("nsh-noindicator", !!config.noIndicator);
    this.inputScrolled(el, field);
    if (first && config.autoFocus) {
      // Focused once the batch has put it in the page (`focusAppeared`).
      (this.autoFocusing ??= new Set()).add(el);
    }
    // Focused and placed after its type and `_config` are set: its focus
    // listener selects all for `selectTextOnFocus`, and the user's selection
    // goes back after that. `_selectOnUp` is cleared so a later mouseup does
    // not select all again.
    if (restoreFocus) {
      field.focus();
      if (restoreSelection?.[0] != null && field.type !== "email") {
        setFieldSelection(field, restoreSelection[0], restoreSelection[1]);
      }
      field._selectOnUp = false;
    }
  }

  wireInput(el, field) {
    field.addEventListener("beforeinput", (e) => this.beforeInput(field, e));
    field.addEventListener("input", () => this.textChanged(el, field));
    field.addEventListener("scroll", () => this.inputScrolled(el, field), { passive: true });
    if (typeof ResizeObserver === "function") {
      new ResizeObserver(() => this.inputScrolled(el, field)).observe(field);
    }
    // An input method's composition: the app's value is held while it
    // lasts (`op_iv`), since setting a field's value ends the composition
    // and commits its text as typed (pinyin letters instead of the
    // characters chosen).
    field.addEventListener("compositionstart", (e) => {
      field._composing = true;
      this.fieldLimit(field);
      this.compositionChanged(el, field, e.data ?? "");
    });
    field.addEventListener("compositionupdate", (e) => this.compositionChanged(el, field, e.data ?? ""));
    field.addEventListener("compositionend", () => {
      field._composing = false;
      // The committed text is reported before the end (browsers differ in
      // whether its `input` event comes before or after).
      this.textChanged(el, field);
      this.compositionChanged(el, field, "");
      const pending = field._pending;
      field._pending = null;
      if (pending) this.op_iv([, el._id, ...pending]);
    });
    field.addEventListener("keydown", (e) => {
      // A key a shortcut takes (`keyDown`, after this) is the shortcut's
      // alone, as on the native platforms, where the field never sees it: a
      // RichEditor would delete twice on Backspace, and a Return an
      // autocomplete list binds would submit the field as well. The match
      // is made once, here, before the field acts on the key: `keyDown`
      // reuses it, so that a table the field's own events change (a submit
      // that rebinds Return) does not match the same key again.
      const found = this.shortcut(e, true);
      // So is a letter a binding of typed characters takes while the field
      // edits (a menu the pointer opened over it): matched here too, so the
      // field reports no key press for it.
      const typed = found === -1 ? this.typedMatch(e, true, false) : null;
      this.fieldKey = { event: e, found, typed };
      const taken = consumedShortcut(found) || (!!typed && consumedShortcut(typed.found));
      if (el._events.has("onKeyPress") && !taken) {
        const key = e.key === "Backspace" || e.key === "Enter" || e.key === "Escape" || e.key?.length === 1 ? e.key : null;
        if (key) this.event(el._id, "onKeyPress", { key });
      }
      // Return submits unless it inserts a line break (`submitBehavior`);
      // Shift / Alt+Return always do in a textarea, and a return that
      // commits an input method's composition never submits.
      const submit = el._config?.submit ?? "blurAndSubmit";
      const lineBreak = field.tagName === "TEXTAREA" && (submit === "newline" || e.shiftKey || e.altKey);
      if (e.key === "Enter" && !lineBreak && !e.isComposing && e.keyCode !== 229 && !taken) {
        e.preventDefault();
        this.event(el._id, "onSubmitEditing", { text: field.value, count: field._count });
        if (submit === "blurAndSubmit") field.blur();
      }
    });
    // `selectTextOnFocus`: focus selects the whole text, however it comes. A
    // press that focuses the field places the caret after the focus (on
    // its mousedown or its mouseup, by browser), so the press's mouseup
    // selects it again unless the press made its own selection: a drag's
    // range, a Shift-click's extension, or a second click on the focused
    // field (a double click's word).
    field.addEventListener("pointerdown", (e) => {
      if (document.activeElement === field) field._selectOnUp = false;
      else field._shiftPress = e.shiftKey;
    });
    const pressEnded = () => { field._shiftPress = false; };
    field.addEventListener("pointerup", pressEnded);
    field.addEventListener("pointercancel", pressEnded);
    field.addEventListener("mouseup", (e) => {
      if (!field._selectOnUp) return;
      field._selectOnUp = false;
      if (field.selectionStart !== field.selectionEnd) return;
      e.preventDefault();
      setFieldSelection(field, 0, field.value.length);
      this.selectionChanged(el, field);
    });
    field.addEventListener("focus", () => {
      if (field._refocusing) return;
      this.setState(el, FOCUSED, true);
      this.event(el._id, "onFocus");
      if (el._config?.selectTextOnFocus && !field._shiftPress) {
        setFieldSelection(field, 0, field.value.length);
        field._selectOnUp = true;
        this.selectionChanged(el, field);
      }
      this.fieldPressed(field);
    });
    field.addEventListener("blur", () => {
      if (field._refocusing) return;
      field._selectOnUp = false;
      this.setState(el, FOCUSED, false);
      this.event(el._id, "onBlur");
    });
    field.addEventListener("select", () => this.selectionChanged(el, field));
    field.addEventListener("keyup", () => this.selectionChanged(el, field));
    field.addEventListener("pointerup", () => this.selectionChanged(el, field));
    // Scrolling the text moves the caret.
    field.addEventListener("scroll", () => this.caretMoved(el, field));
    field.addEventListener("paste", (e) => this.pasted(el, e));
  }

  /** Holds the press of a tap on `field`'s input for the focus the mouse
   * events the browser makes of the tap give the field (`pressOut`), and
   * no longer than those events last: the tap's click, a key or
   * `FIELD_PRESS_WAIT_MS` drops it, so that a focus that comes later
   * another way (Tab, the app's) reports no press. */
  awaitFieldFocus(field, report) {
    this.dropFieldPress();
    const timer = setTimeout(() => this.dropFieldPress(), FIELD_PRESS_WAIT_MS);
    this.fieldPress = { field, report, timer };
  }

  /** Reports the press that waits for `field`'s focus, if any
   * (`awaitFieldFocus`). */
  fieldPressed(field) {
    const press = this.fieldPress;
    if (press?.field !== field) return;
    this.dropFieldPress();
    press.report();
  }

  /** Forgets the press that waits for a field's focus, if any. */
  dropFieldPress() {
    clearTimeout(this.fieldPress?.timer);
    this.fieldPress = null;
  }

  /** The click of a tap ends the mouse events the browser makes of it: a
   * press still waiting for its field's focus (`awaitFieldFocus`) is
   * reported when the click is on that field's input (the focus did not
   * come), and dropped otherwise. */
  fieldClicked(e) {
    const press = this.fieldPress;
    if (!press) return;
    if (this.viewOf(e.target)?._field === press.field) this.fieldPressed(press.field);
    else this.dropFieldPress();
  }

  /** Reports how far `el`'s textarea scrolled, and its text's height and
   * its viewport's, while a bar of the app's follows it (`reportScroll`). */
  inputScrolled(el, field) {
    if (!el._config?.reportScroll || field.tagName !== "TEXTAREA") return;
    const now = [field.scrollTop, field.clientWidth, field.scrollHeight, field.clientHeight];
    if (field._scrolled?.every((v, i) => v === now[i])) return;
    field._scrolled = now;
    this.call((w) => w.nsh_input_scroll(el._id, ...now));
  }

  /** `field`'s `maxlength` for its `maxLength`: the browser counts UTF-16
   * units, `maxLength` characters ({@link charLength}), so the limit is the
   * units the text has plus one per character of room left, set again
   * after each edit. An input method's composition, whose text the page
   * cannot cut, stays within `maxLength` characters that way: a character
   * of one unit leaves the limit as it was, one of two (an emoji) raises it
   * by one. */
  fieldLimit(field) {
    const max = field._maxLength;
    if (max == null) {
      field.removeAttribute("maxlength");
      return;
    }
    const value = field.value;
    field.maxLength = value.length + Math.max(0, max - charLength(value));
  }

  /** Before the user's insertion of known text (typing, a paste, a drop, the
   * app's `insertText`) into `field`: its `maxlength` takes exactly what of
   * that text fits by characters ({@link clipChars}), so the browser cuts
   * it there itself, keeping its own undo. */
  beforeInput(field, e) {
    const max = field._maxLength;
    if (max == null || !e.inputType?.startsWith("insert")) return;
    const text = e.inputType === "insertCompositionText" ? null : e.data ?? e.dataTransfer?.getData("text/plain") ?? null;
    if (text == null) {
      this.fieldLimit(field);
      return;
    }
    const value = field.value;
    const start = field.selectionStart ?? value.length;
    const end = field.selectionEnd ?? start;
    const kept = value.slice(0, start) + value.slice(end);
    field.maxLength = kept.length + clipChars(text, max - charLength(kept)).length;
  }

  textChanged(el, field) {
    this.fieldLimit(field);
    this.inputScrolled(el, field);
    if (field.value === field._known) return;
    field._known = field.value;
    field._count++;
    this.event(el._id, "onChangeText", { text: field.value, count: field._count });
  }

  compositionChanged(el, field, text) {
    const composing = !!field._composing;
    const last = field._composition;
    if (last && last[0] === composing && last[1] === text) return;
    field._composition = [composing, text];
    if (el._events.has("onCompositionChange")) this.event(el._id, "onCompositionChange", { composing, text });
  }

  selectionChanged(el, field) {
    this.caretMoved(el, field);
    if (!el._events.has("onSelectionChange")) return;
    const sel = [field.selectionStart ?? 0, field.selectionEnd ?? 0];
    if (el._selection && el._selection[0] === sel[0] && el._selection[1] === sel[1]) return;
    el._selection = sel;
    this.event(el._id, "onSelectionChange", { start: sel[0], end: sel[1] });
  }

  /** A paste into a field: what the clipboard holds (`onPaste`, each file's
   * bytes handed to WebAssembly as they are, `withFiles`), and the field's
   * own paste of the text unless `pasteBehavior` is `"report"`. The browser
   * gives the clipboard only to this event, the user's paste. */
  pasted(el, e) {
    if (el._config?.pasteInserts === false) e.preventDefault();
    if (!el._events.has("onPaste")) return;
    const data = e.clipboardData;
    const text = data?.getData("text/plain") ?? "";
    const html = data?.getData("text/html") ?? "";
    const files = [...(data?.files ?? [])];
    // A file larger than `pasteMaxSize` is not read: its name, type and size.
    const max = el._config?.pasteMaxSize ?? Infinity;
    const read = files.filter((f) => f.size <= max);
    // A file manager's files are local paths the page cannot read: their
    // `file:` URLs, when the browser lists them.
    const uris = (data?.getData("text/uri-list") ?? "").split(/\r?\n/).filter((u) => u.startsWith("file:"));
    Promise.all(read.map((f) => f.arrayBuffer().catch(() => null))).then((buffers) => {
      const json = JSON.stringify({
        text,
        html,
        files: files.flatMap((f) => {
          const i = read.indexOf(f);
          const name = f.name || "image.png";
          if (i < 0) return { name, type: f.type, size: f.size, read: false };
          // Unreadable (a folder): left out, as from a drop.
          return buffers[i] ? { name, type: f.type, size: buffers[i].byteLength } : [];
        }),
        uris,
      });
      const bytes = buffers.filter(Boolean).map((b) => new Uint8Array(b));
      buffers.length = 0;
      this.call(() => this.withStrings([json], (jp, jl) => this.withFiles(bytes, (fp, fl) => this.wasm.nsh_paste(el._id, jp, jl, fp, fl))));
    });
  }

  /** `onCaretMove` while the field has the focus, if its caret moved. */
  caretMoved(el, field) {
    if (!el._events.has("onCaretMove") || document.activeElement !== field) return;
    const caret = this.caretBounds(el, field);
    const key = caret.join();
    if (el._caret === key) return;
    el._caret = key;
    const [x, y, width, height] = caret;
    this.event(el._id, "onCaretMove", { bounds: { origin: { x, y }, size: { width, height } } });
  }

  /** Puts the caret of view `el`'s field where a click at (`x`, `y`) in
   * `el` would, after the focus a press passed on to the input gave it
   * (`Command::SetSelectionAt`): a data table's cells lie under the layer
   * that takes the press. Nothing while the field is not focused, nor right
   * after a focus that selected its text (`selectTextOnFocus`), as a click's
   * keeps that. A browser without `caretPositionFromPoint` leaves the caret
   * where the focus put it. */
  placeCaret(el, field, x, y) {
    if (document.activeElement !== field || !document.caretPositionFromPoint) return;
    const selected = field._selectOnUp;
    field._selectOnUp = false;
    const { length } = field.value;
    // An email field tells no selection (null).
    if (selected && length && !field.selectionStart && (field.selectionEnd ?? length) === length) return;
    // In the page (`el` may be scaled), and in the field: a press beside its
    // text, on the input's padding, takes the nearest line.
    const outer = el.getBoundingClientRect();
    const inner = field.getBoundingClientRect();
    const px = outer.left + x * (outer.width / el.offsetWidth || 1);
    const py = outer.top + y * (outer.height / el.offsetHeight || 1);
    const left = Math.min(Math.max(px, inner.left + 1), inner.right - 1);
    const top = Math.min(Math.max(py, inner.top + 1), inner.bottom - 1);
    // The browser finds a caret only in what a pointer there reaches: what
    // covers the field lets the point through meanwhile.
    const opened = [];
    const events = (view, value) => {
      const { style } = view;
      opened.push([style, style.getPropertyValue("pointer-events"), style.getPropertyPriority("pointer-events")]);
      style.setProperty("pointer-events", value, "important");
    };
    let caret = null;
    try {
      events(field, "auto");
      let over = document.elementFromPoint(left, top);
      while (over && over !== field && !over.contains(field) && over.style && opened.length < 32) {
        events(over, "none");
        over = document.elementFromPoint(left, top);
      }
      if (over === field) caret = document.caretPositionFromPoint(left, top);
    } finally {
      for (const [style, value, priority] of opened.reverse()) style.setProperty("pointer-events", value, priority);
    }
    if (caret?.offsetNode !== field) return;
    const at = Math.min(caret.offset, length);
    setFieldSelection(field, at, at);
    this.selectionChanged(el, field);
  }

  /** The caret at the selection's end in view `el` (`[x, y, width,
   * height]`): a field tells no caret's place, so a hidden copy of it
   * (its font, box and wrapping) holds the text up to the caret and a
   * marker where the caret is, as libraries for textarea carets do. */
  caretBounds(el, field) {
    const style = getComputedStyle(field);
    const area = field.tagName === "TEXTAREA";
    const mirror = this._caretMirror ??= document.createElement("div");
    const m = mirror.style;
    for (const p of CARET_STYLE) m[p] = style[p];
    m.position = "absolute";
    m.visibility = "hidden";
    m.top = "0";
    m.left = "-9999px";
    m.overflow = "hidden";
    m.whiteSpace = area ? "pre-wrap" : "pre";
    m.overflowWrap = area ? "break-word" : "normal";
    document.body.appendChild(mirror);
    const end = field.selectionEnd ?? field.value.length;
    const before = field.value.slice(0, end);
    mirror.textContent = field.type === "password" ? "•".repeat(before.length) : before;
    const marker = document.createElement("span");
    // Something to measure, even at the end of the text.
    marker.textContent = field.value.slice(end) || ".";
    mirror.appendChild(marker);
    const fontSize = parseFloat(style.fontSize) || 16;
    const height = parseFloat(style.lineHeight) || fontSize * 1.2;
    const border = (side) => parseFloat(style[`border${side}Width`]) || 0;
    let x = marker.offsetLeft + border("Left") - field.scrollLeft;
    // A single line is centered in its box.
    let y = area
      ? marker.offsetTop + border("Top") - field.scrollTop
      : (field.clientHeight - height) / 2 + border("Top");
    mirror.remove();
    x += field.offsetLeft;
    y += field.offsetTop;
    return [x, y, 1, height];
  }

  op_iv([, id, text, count]) {
    const el = this.view(id);
    const field = el?._field;
    if (!field) return;
    if (count < field._count) {
      (this.staleValues ??= new Set()).add(id);
      return;
    }
    if (field._composing) {
      field._pending = [text, count];
      return;
    }
    field._known = text;
    if (field.value !== text) {
      const end = field.selectionEnd;
      const atEnd = end === field.value.length;
      // The app's value is never cut to `maxLength`, as on every platform
      // (the browser's `maxlength` limits only the user's edits).
      field.value = text;
      // Keep the caret as core and the native platforms do, at the end if it was there.
      if (document.activeElement === field && field.selectionStart != null) {
        let caret = atEnd ? text.length : Math.min(end, text.length);
        if (caret > 0 && caret < text.length &&
            text.charCodeAt(caret - 1) >= 0xd800 && text.charCodeAt(caret - 1) <= 0xdbff &&
            text.charCodeAt(caret) >= 0xdc00 && text.charCodeAt(caret) <= 0xdfff) caret--;
        field.setSelectionRange(caret, caret);
        this.selectionChanged(el, field);
      }
      this.fieldLimit(field);
    }
  }

  op_ic([, id, x, y, w, h]) {
    const el = this.view(id);
    if (!el) return;
    el._content = [x, y, w, h];
    this.placeContent(el);
  }

  placeContent(el) {
    const field = el._field;
    if (!field || !el._content) return;
    const [x, y, w, h] = el._content;
    field.classList.remove("nsh-inset");
    field.style.left = `${x}px`;
    field.style.top = `${y}px`;
    field.style.width = `${w}px`;
    field.style.height = `${h}px`;
    this.fieldStop(el);
    // Its text may wrap elsewhere now.
    this.caretMoved(el, field);
  }

  // Navigation

  op_scr([, id, height, preventBack, header, animation, contentBackground]) {
    const el = this.view(id);
    if (!el) return;
    el._screen = { height, preventBack, header, animation, contentBackground: contentBackground !== false };
    this.placeHeader(el);
    this.screenFill(el);
    const stack = el.parentNode;
    if (stack?._kind === "stack" && stack._frame) this.reportRoot(el, stack._frame[2], stack._frame[3], this.screenInsets(el));
  }

  /** Gives screen `screen` its `contentBackground` fill (`.nsh-screen-fill`) unless it is off or the screen's own
   * background color is opaque, as the desktop backends do (CSSOM writes an opaque color as `rgb(…)`). Like their
   * fill, it covers a translucent background of the screen's own. */
  screenFill(screen) {
    const opaque = /^rgb\(/.test(CLASSES.rules.get(screen._class)?.style.backgroundColor || "");
    screen.classList.toggle("nsh-screen-fill", !!screen._screen?.contentBackground && !opaque);
  }

  /** Puts screen `screen`'s `header` (the app's view, which the core
   * places at its top) in it, above its content; NSH draws no header. */
  placeHeader(screen) {
    const id = screen._screen?.header;
    const header = id != null ? this.view(id) : null;
    if (screen._header && screen._header !== header) screen._header.remove();
    screen._header = header;
    if (!header) return;
    header.classList.add("nsh-page-header");
    if (header.parentNode !== screen) screen.append(header);
  }

  /** The insets of screen `screen`'s content: the page's safe area, but
   * the top's when its `header` covers it. */
  screenInsets(screen) {
    const safe = this.safeProbe ? this.safeArea() : [0, 0, 0, 0];
    return screen._screen?.header != null ? [0, safe[1], safe[2], safe[3]] : safe;
  }

  /** Back on screen `screen`: `onBackPress` when the app listens, then
   * it pops unless `popOnBack` is false. */
  goBack(screen) {
    if (screen._events?.has("onBackRequest")) this.event(screen._id, "onBackRequest");
    if (screen._screen?.preventBack) {
      this.backRefused = true;
      return;
    }
    const stack = screen.parentNode;
    const screens = stack ? [...stack.children].filter((s) => s._kind === "screen") : [];
    const below = screens[screens.indexOf(screen) - 1];
    if (below) {
      clearTimeout(stack._hideTimer);
      below.classList.remove("nsh-hidden");
      restoreTransform(below);
    }
    stack._top = below ?? null;
    screen._popping = true;
    // The screen goes, then the app is told (and removes it); an address
    // the browser's back moved waits for the app's answer (`settlePop`).
    this.dismissing = (this.dismissing ?? 0) + 1;
    const dismissed = () => {
      this.dismissing -= 1;
      this.event(screen._id, "onDismiss");
      if (this.popAnswer) setTimeout(() => this.settlePop(), 0);
    };
    // Through its shader, with its own motion, or at once.
    this.moveScreens(screen, below, false, dismissed);
    this.syncHistorySoon();
  }

  /** A stack's screens, without one going back. */
  screensOf(stack) {
    return [...stack.children].filter((s) => s._kind === "screen" && !s._popping && !s._removedFrom);
  }

  /** How screen `screen` comes and goes: `{ duration, fade }`, or null
   * for at once. By default it slides on phones and tablets and changes at
   * once in the desktop idiom, as on the desktops
   * (`nsh_core::navigation::screen_motion`). */
  screenMotion(screen) {
    let animation = screen?._screen?.animation ?? "default";
    if (animation === "default") animation = this.idiom === "desktop" ? "none" : "slide";
    if (animation === "none") return null;
    if (animation === "fade" || this.reduceMotion()) return { duration: FADE_MS, fade: true };
    return { duration: SLIDE_MS, fade: false };
  }

  /** The browser's back showed its own motion (`hasUAVisualTransition`):
   * the top screen of the stack that goes back leaves without one of the
   * player's, when it leaves before the app's answer is late. */
  browserMoved() {
    const stack = this.backStack(this.backModal(true));
    const screens = stack ? this.screensOf(stack) : [];
    const top = screens[screens.length - 1];
    if (top) top._browserMoved = performance.now();
  }

  /** Animates a stack's top screen changing from `old` to `top`:
   * pushed (`pushing`) or popped. Calls `done` when the motion ends. */
  moveScreens(old, top, pushing, done) {
    // The page that comes or goes hears its transition start and end.
    const page = pushing ? top : old;
    const tell = (name) => {
      if (page?._events?.has(name)) this.event(page._id, name, { closing: !pushing });
    };
    tell("onTransitionStart");
    const ended = () => {
      tell("onTransitionEnd");
      done?.();
    };
    // Through the page's `transitionShader`: the page below is its lower
    // side, the page above its upper one.
    const upper = pushing ? top : old;
    const stack = (top ?? old)?.parentNode;
    this.endNavShader(stack);
    // Gone back by the browser with its own motion (`browserMoved`): a
    // second one would slide the page below in again.
    const moved = !pushing && old?._browserMoved != null && performance.now() - old._browserMoved < POP_ANSWER_MS;
    if (old) old._browserMoved = null;
    if (upper?._navShader && stack && !moved) {
      if (!pushing) old.style.pointerEvents = "none";
      if (this.shaderNav(stack, upper, upper._navShader, !pushing, ended)) return;
    }
    const motion = moved ? null : this.screenMotion(pushing ? top : old);
    if (!motion) {
      // At once: the screen that leaves or is covered shows no more.
      if (pushing) this.hideCovered(stack);
      else if (old) old.style.visibility = "hidden";
      ended();
      return;
    }
    const options = { duration: motion.duration, easing: EASE_OUT_CUBIC };
    const shift = (from, to) => [{ transform: `translateX(${from}%)` }, { transform: `translateX(${to}%)` }];
    const parallax = -PARALLAX * 100;
    let a;
    if (pushing) {
      a = top.animate(motion.fade ? [{ opacity: 0 }, { opacity: 1 }] : shift(100, 0), options);
      if (!motion.fade && old) {
        old.animate(shift(0, parallax), options);
        setTransientTransform(old, `translateX(${parallax}%)`);
      }
    } else {
      a = old.animate(motion.fade ? [{ opacity: 1 }, { opacity: 0 }] : shift(0, 100), { ...options, fill: "forwards" });
      old.style.pointerEvents = "none";
      if (!motion.fade && top) top.animate(shift(parallax, 0), options);
    }
    // Web Animations finish as the page renders, which stops with its
    // frames (a hidden tab): a timer ends the change on time without them.
    let finish = () => {
      finish = null;
      clearTimeout(timer);
      ended();
    };
    const timer = setTimeout(() => finish?.(), motion.duration + LATE_MS);
    a.onfinish = () => finish?.();
  }

  /** The batch is applied: the stacks it changed animate to their new top
   * screen, and screens removed from them leave (the top one animating out). */
  reconcileStacks() {
    const stacks = this.changedStacks;
    this.changedStacks = new Set();
    for (const stack of stacks) {
      const screens = this.screensOf(stack);
      const top = screens[screens.length - 1] ?? null;
      const old = stack._top ?? null;
      const shown = stack._shown ?? [];
      stack._top = top;
      stack._shown = screens;
      const removed = old?._removedFrom === stack;
      let leaving = null;
      if (old && top && old !== top && stack._frame?.[2] > 0) {
        if (!shown.includes(top)) {
          this.moveScreens(removed ? null : old, top, true);
        } else if (removed && !old._popping) {
          // Popped by the app: it slides out, then leaves.
          leaving = old;
          old._popping = true;
          this.moveScreens(old, top, false, () => {
            old._popping = false;
            old.style.pointerEvents = "";
            if (old._removedFrom === stack) {
              old._removedFrom = null;
              old.remove();
              this.dropLeftWith(old);
            }
          });
        }
      }
      for (const screen of [...stack.children]) {
        if (screen._removedFrom === stack && screen !== leaving) {
          screen._removedFrom = null;
          screen._popping = false;
          screen.remove();
          this.dropLeftWith(screen);
        }
      }
    }
  }


  /** The newest modal that is presented and not leaving. */
  topModal() {
    const modals = [...this.root.children].filter((el) => el._kind === "modal" && !el._leaving);
    return modals[modals.length - 1] ?? null;
  }

  /** Whether modal `el` goes: dismissed, or mounted only for its
   * component's own exit motion (`ModalConfig::closing`: a `Sheet` sliding
   * out). It has no history entry any more. */
  modalGoing(el) {
    return !!(el._leaving || el._modal?.closing);
  }

  /** Whether view `el` is in a modal that goes (`modalGoing`), its stacks'
   * pages with it. */
  inGoingModal(el) {
    let top = el;
    while (top.parentNode && top.parentNode !== this.root) top = top.parentNode;
    return top._kind === "modal" && this.modalGoing(top);
  }

  /** The modal a back goes to. The browser's back (`browserBack`) left the
   * entry of what is under one that goes, so it passes over that one;
   * Escape stays with it until it is gone, as on the other platforms. */
  backModal(browser = this.fromBrowser) {
    const top = this.topModal();
    if (!browser || !top || !this.modalGoing(top)) return top;
    const modals = [...this.root.children].filter((el) => el._kind === "modal" && !this.modalGoing(el));
    return modals[modals.length - 1] ?? null;
  }

  /**
   * Puts view `el` to sleep while it can show nothing and take nothing:
   * its style's opacity is 0, no animation writes its opacity, and it takes
   * no pointer events (a page stacked under the shown one, a menu closed
   * with `opacity-0 pointer-events-none`). Asleep (`.nsh-asleep`), its
   * subtree costs the browser no style, layout or paint, so the animations
   * and changes inside it are free while no one can see them; a page of a
   * few such screens otherwise repaints all of them for each frame a spinner
   * on one of them draws. The engine still lays it out (its frames are
   * inline), its texts and labels stay in the DOM (Chromium leaves them out
   * of the accessibility tree), and a view in it can take the focus, by a
   * command or by Tab, and keep it. It falls asleep once its opacity
   * transition has finished (`sleepAfterFade`), and wakes in the batch that
   * shows it or makes it a target.
   */
  updateAsleep(el) {
    const style = CLASSES.rules.get(el._class)?.style;
    const asleep = style?.opacity === "0" && !el._animation?.opacity && el.classList.contains("nsh-inert");
    if (asleep === !!el._asleep) return;
    el._asleep = asleep;
    if (!asleep) {
      if (el.classList.contains("nsh-asleep")) (this.woken ??= []).push(el);
      el.classList.remove("nsh-asleep");
    } else if (!transitionEnd(style, "opacity")) el.classList.add("nsh-asleep");
    else queueMicrotask(() => this.sleepAfterFade(el._id));
  }

  /**
   * Puts view `id` to sleep once the opacity transition its style started
   * has finished: the browser's own end of it, so a clock that holds the
   * page's animations (a frame capture, a paused test clock) holds this too.
   * Run after the batch that styled it, so the browser takes in the batch's
   * styles once. Looked up by id: `retag` may have replaced the element.
   */
  sleepAfterFade(id) {
    const el = this.views.get(id);
    if (!el?._asleep) return;
    const fade = el.isConnected ? el.getAnimations?.().find((a) => a.transitionProperty === "opacity") : null;
    if (!fade || fade.playState === "finished") {
      el.classList.add("nsh-asleep");
      return;
    }
    // Cancelled (restyled meanwhile): asleep still, it waits for the next one.
    fade.finished.then(
      () => this.sleepAfterFade(id),
      () => this.sleepAfterFade(id),
    );
  }

  /**
   * Ends the transitions of what changed in the views `batch` woke while
   * they slept. The browser takes in those styles only now, and would run
   * their transitions in sight, long after the change. What the batch itself
   * changed still transitions.
   */
  endOldTransitions(batch) {
    const changed = new Set(batch.map((item) => item[1]));
    for (const el of this.woken) {
      for (const a of el.getAnimations?.({ subtree: true }) ?? []) {
        if (!a.transitionProperty || !a.pending) continue;
        const target = a.effect.target;
        // The view's own `clip-path` comes back from the one that hid its content.
        const own = target === el && a.transitionProperty === "clip-path";
        if (own || !changed.has(target.closest(".nsh-v")?._id)) a.finish();
      }
    }
    this.woken = null;
  }

  /** `back`, for an entry the browser went back over (`popState`). */
  browserBack() {
    this.fromBrowser = true;
    try {
      return this.back();
    } finally {
      this.fromBrowser = false;
    }
  }

  /** Whether stack `el` shows: in the tree, visible, and laid out with a
   * size, as the views around it. `display: none` (a tab not selected) is
   * laid out by the core at zero size, which the browser's
   * `checkVisibility` does not see. */
  stackShown(el) {
    if (!el.isConnected || !(el.checkVisibility?.({ visibilityProperty: true }) ?? true)) return false;
    // It and the views around it: a page of a stack laid out at no size is
    // laid out at its stack's.
    for (let view = el; view && view !== this.root; view = view.parentElement) {
      const frame = view._frame;
      if (frame && !(frame[2] > 0 && frame[3] > 0)) return false;
    }
    return true;
  }

  /** The innermost shown stack (inside `within`, else anywhere) that goes
   * back: it has a screen under the top one, or a top one that asks. */
  backStack(within) {
    const candidates = [];
    for (const el of this.views.values()) {
      if (el._kind !== "stack" || !this.stackShown(el) || (within ? !within.contains(el) : this.inGoingModal(el))) continue;
      const screens = this.screensOf(el);
      if (screens.length > 1 || screens[screens.length - 1]?._screen?.preventBack) candidates.push(el);
    }
    return candidates.find((c) => !candidates.some((o) => o !== c && c.contains(o))) ?? null;
  }

  /**
   * Going back (Escape, the browser's or the mouse's back button): a stack
   * inside the newest modal pops, else that modal asks to close; without a
   * modal the app's `onBackPress` hears it first when it listens (it sends
   * `Command::Back` when no listener takes it), else the innermost stack
   * pops. Decided here from what is mounted, as on Android and desktops.
   * Whether something took it.
   */
  back() {
    if (!this.backModal() && this.root._events?.has("onBackPress")) {
      this.event(ROOT_ID, "onBackPress");
      return true;
    }
    return this.defaultBack();
  }

  /** Going back as without the app's listeners (`Command::Back`). */
  defaultBack() {
    const modal = this.backModal();
    const stack = this.backStack(modal);
    if (stack) {
      const screens = this.screensOf(stack);
      this.goBack(screens[screens.length - 1]);
      return true;
    }
    if (modal) {
      this.requestClose(modal);
      return true;
    }
    return false;
  }

  // History: one entry per screen over the bottom one of each shown stack
  // and per presented modal, so that the browser's back button goes back
  // in the app. Entries the app takes away itself are gone back over
  // (`history.go`), their `popstate` ignored. Each entry has its depth
  // (`nsh`), its place among this load's entries (`nshIndex`) and the
  // depths of the entries under it (`nshDepths`): an address the user
  // typed is an entry at the depth it was typed at, and a back or forward
  // between entries of one depth moves the app's address (`change`).

  installHistory() {
    this.historyDepth = 0;
    this.ignoredPops = 0;
    // A reload, or a page come back to from another document, starts on an
    // entry an earlier load wrote, with the entries after it kept: the
    // pages the app first shows over its start take those entries over
    // (`takeEarlierEntries`) rather than pushing ones that drop them.
    this.earlierEntries = earlierEntries(history.state);
    // A press or key of the user's is a navigation of its own: its pages
    // get new entries, as the browser drops the forward ones for them.
    for (const type of ["pointerdown", "keydown"]) {
      window.addEventListener(type, () => (this.earlierEntries = null), { capture: true, once: true });
    }
    // Entries are this page load's: those of an earlier load (a reload
    // keeps them, with their depths) are foreign, below this one's, until
    // its first pages take them over.
    this.historySession = newHistorySession();
    // The current entry's place, and the depth of each entry up to the
    // newest (what a back of the app's own goes back over), and the address
    // each had when the player last wrote it or was on it (what
    // `takeOverEntry` checks the entry under against).
    this.historyIndex = 0;
    this.heldIndex = -1;
    this.historyDepths = [0];
    this.historyUrls = [location.href];
    history.replaceState(this.historyState(0), "");
    // The app's first entry's place in the tab's history, where the
    // browser says (`navigationIndex`): a state-less entry before it is the
    // page's own, from before the player, not an address the user typed.
    this.historyBase = navigationIndex();
    // The address of the app's first entry, where every run starts, and of
    // the entry shown (a page the app keeps on a back keeps it).
    this.firstUrl = this.shownUrl = location.href;
    window.addEventListener("popstate", (e) => {
      this.cancelAllAux();
      this.popState(e);
    });
    this.watchLeaving();
  }

  /**
   * A navigation to another document (the app's host page or a link sent
   * the page elsewhere) is cancelled by a traversal asked for after it
   * started and before it commits: a step of the player's own
   * (`stepHistory`) would bring the page back to its entry. From such a
   * navigation's `navigate` event (not a download, nor a link to a scheme
   * the browser hands to another app, `mailto:` or `tel:`) the player's
   * steps wait: the entry they go to is kept (`owedTo`, a Navigation API
   * index) and their `popstate` stays counted. They are taken once the
   * page is known to stay: it shows again from the back / forward cache,
   * or the user presses or types on it. A navigation that ends without
   * leaving (a 204 or a response that downloads) has no event of its own,
   * so the user's next press or key ends every wait of it, with or without
   * a step waiting. A traversal of the user's meanwhile (the browser's
   * back) cancels the navigation itself: its `popstate` is taken as the
   * steps' when it lands on their entry, the rest goes after it when it
   * lands above, and it is the user's own when it lands below or goes
   * forward. A navigation the page cancels (`defaultPrevented`) leaves
   * nothing. Only the Navigation API tells; without it, or with its
   * entries unavailable (an opaque origin), the steps go at once.
   */
  watchLeaving() {
    this.leaving = [];
    this.owedTo = null;
    this.restOfStep = 0;
    // The player's own steps asked for whose `navigate` has not come yet.
    this.ownSteps = [];
    const navigation = globalThis.navigation;
    if (!navigation?.addEventListener) {
      this.ownSteps = null;
      return;
    }
    navigation.addEventListener("navigate", (e) => {
      if (!e.destination?.sameDocument) {
        // A `mailto:` or `tel:` link fires one too, and the page stays.
        if (e.downloadRequest == null && LEAVING_SCHEMES.test(new URL(e.destination.url).protocol)) this.leaving.push(e);
      } else if (e.navigationType === "traverse") {
        // The player's own step, asked for before the navigation started,
        // leaves it going.
        if (this.ownSteps.length) {
          this.ownSteps.shift();
          return;
        }
        // Pushes and replaces (the player's own entries among them) and a
        // `#fragment` followed leave the navigation going.
        this.leaving.length = 0;
        const at = e.destination.index;
        this.settleStep(at > navigationIndex() ? null : at, true);
      }
    });
    window.addEventListener("pageshow", (e) => {
      if (!e.persisted) return;
      // Nothing of the page's is on its way any more, a step the browser
      // dropped (one that fires no `navigate`) among them.
      this.ownSteps.length = 0;
      this.leaving.length = 0;
      this.settleStep(this.ownIndex(), false);
    });
    const acted = (e) => {
      if (e.repeat) return;
      this.leaving.length = 0;
      this.settleStep(this.ownIndex(), false);
    };
    for (const type of ["pointerdown", "keydown"]) window.addEventListener(type, acted, true);
  }

  /** Whether a navigation to another document is under way (`watchLeaving`). */
  pageLeaving() {
    if (this.leaving?.length) this.leaving = this.leaving.filter((e) => !e.defaultPrevented);
    return !!this.leaving?.length;
  }

  /**
   * The page stays, at the entry `at` (a traversal's when `traversal`,
   * whose `popstate` is still to come; `null`: one the steps don't reach
   * from, the user's forward): the steps that waited go from there.
   */
  settleStep(at, traversal) {
    const to = this.owedTo;
    if (to == null) return;
    this.owedTo = null;
    if (at != null && at > to) {
      if (traversal) this.restOfStep = to - at;
      else this.goOwn(to - at);
    } else if (!traversal || at == null || at < to) {
      // No `popstate` of the steps' comes: what waited for it goes now.
      if (!--this.ignoredPops) this.syncHistorySoon();
    }
  }

  /** The entry the player's own steps still on their way land on. */
  ownIndex() {
    const at = navigationIndex();
    return at == null ? null : at + (this.ownSteps ?? []).reduce((sum, step) => sum + step, 0);
  }

  /** A traversal of the player's own (`watchLeaving` tells its `navigate`
   * from the user's). One the browser dropped the page's entries for stops
   * at the page's first (`stepWithinDocument`), and that entry takes the
   * place of the one it was for once it lands (`popState`). */
  goOwn(delta) {
    const step = stepWithinDocument(delta, this.ownIndex());
    if (step !== delta) this.shortStep = true;
    if (!step) {
      // Already at the page's first entry: `history.go(0)` would reload
      // the page. It lands where it is.
      setTimeout(() => this.popState({ state: history.state }), 0);
      return;
    }
    // With the API's entries unavailable no `navigate` comes either.
    if (navigationIndex() != null) this.ownSteps?.push(step);
    history.go(step);
  }

  /** Goes `delta` entries through the history, its `popstate` ignored;
   * while the page is leaving it waits (`watchLeaving`), steps that come
   * meanwhile going with it in one: the entry it goes to is the current
   * one's index after the player's own steps still on their way. */
  stepHistory(delta) {
    if (this.owedTo != null) {
      this.owedTo += delta;
      return;
    }
    const at = this.ownIndex();
    if (at == null || !this.pageLeaving()) {
      this.ignoredPops++;
      this.goOwn(delta);
      return;
    }
    this.ignoredPops++;
    this.owedTo = at + delta;
  }

  /** Whether the entry the user went to is before the app's first: the
   * page's own (a `#fragment` followed while the app loaded, a `pushState`
   * of the host page's), which looks to `popstate` like an address the user
   * typed. Only the Navigation API tells them apart; without it a
   * state-less entry is taken as typed. */
  beforeFirstEntry() {
    const index = navigationIndex();
    return index != null && this.historyBase != null && index < this.historyBase;
  }

  /** The player's keys on an entry, over `kept`: the keys the page's own
   * code wrote on it (a host page's or the app's `pushState`), which an
   * entry rewritten in place keeps. */
  historyState(depth, index = this.historyIndex, kept = history.state) {
    return { ...(kept ?? {}), nsh: depth, nshSession: this.historySession, nshIndex: index, nshDepths: this.historyDepths.slice(0, index) };
  }

  /**
   * The entries of an earlier load (`earlierEntries`) the run started on,
   * once the pages it shows as it starts go deeper than its first entry
   * (`depth`): its session goes on from that entry, which becomes the
   * entry of those pages, so the forward entries after it stay (a push
   * would drop them) and the entries under it are where its backs go.
   * Pages deeper than the earlier load's are pushed after it. Returns the
   * depth the entries now have. An app whose first pages are its root only
   * (a wide layout) keeps the entry as its first, in a session of its own.
   */
  takeEarlierEntries(depth, earlier) {
    const have = this.historyDepth;
    if (!earlier || have || this.historyIndex || this.historyDepths.length !== 1 || this.ignoredPops) return have;
    const at = Math.min(depth, earlier.depth);
    this.historySession = earlier.session;
    this.historyIndex = earlier.index;
    this.historyDepths = [...earlier.depths, at];
    // The addresses under it are learned as the user lands on them.
    this.historyUrls = Array(earlier.index);
    this.historyUrls.push(location.href);
    if (this.historyBase != null) this.historyBase -= earlier.index;
    history.replaceState(this.historyState(at), "");
    this.historyDepth = at;
    return at;
  }

  /** A new run starts at the app's first entry. */
  resetHistory() {
    if (!this.history) return;
    // A later run starts afresh (the first one starts where the load did).
    if (this.app) this.earlierEntries = null;
    this.pageUrl = null;
    this.pageUrlPush = false;
    this.pageUrlDepth = null;
    this.earlierUrls = null;
    this.endPopAnswer();
    const index = this.historyIndex;
    this.historyIndex = 0;
    this.historyDepths = [0];
    this.historyUrls.length = 1;
    this.historyDepth = 0;
    this.heldIndex = -1;
    if (!index) return;
    this.stepHistory(-index);
  }

  /** A new entry after the current one, at `depth`, with address `url`
   * (the current one's when not given): those after it go. It has the
   * player's keys only: the page's own keys on the current entry stay
   * there, as a copy above it would be a second entry of what the page's
   * code pushed, which its own traversals would land on. */
  pushEntry(depth, url) {
    const index = this.historyIndex + 1;
    history.pushState(this.historyState(depth, index, null), "", url);
    this.historyDepths.length = index;
    this.historyDepths.push(depth);
    this.historyUrls.length = index;
    this.historyUrls.push(location.href);
    this.historyIndex = index;
  }

  /** The newest entry before the current one at most `depth` deep: where
   * a back of the app's own to `depth` goes. */
  entryAtDepth(depth) {
    for (let i = this.historyIndex - 1; i > 0; i--) if (this.historyDepths[i] <= depth) return i;
    return 0;
  }

  /** A link's `href` under the site's base, as a `<base href>` would have
   * it (the page's own address is one of the app's routes). */
  linkHref(href) {
    try {
      return new URL(String(href), this.siteBase).href;
    } catch {
      return String(href);
    }
  }

  /**
   * The `href` a link of text going to `href` (`TextView`'s links,
   * `AttributedText::link_hrefs`) is drawn with as an `a` (`fillRun`), as a
   * `Link`'s is (`linkHref` under the site's base), or null to draw it as a
   * span: an address a browser opens from a page (`TEXT_LINK_SCHEMES`: a
   * web page, a path of the site, mail and phone links). An `#anchor` is a
   * heading of the text's own document, and any other scheme (an app's own
   * routes, `javascript:`) is the app's to route: a span.
   */
  textLinkAddress(href) {
    href = href?.trim();
    if (!href || href.startsWith("#")) return null;
    let url;
    try {
      url = new URL(href, this.siteBase ?? document.baseURI);
    } catch {
      return null;
    }
    if (!TEXT_LINK_SCHEMES.has(url.protocol)) return null;
    return this.siteBase ? url.href : href;
  }

  /** What the app's relative addresses and links resolve against: the
   * site's base (`baseURL`), else the page's current base, as
   * `history.replaceState` resolves them. */
  addressBase() {
    return this.siteBase ?? document.baseURI;
  }

  /** `UrlScheme.setUrl` / `set_app_url`: the current entry's address, once
   * the entries of the pages pushed or popped with it exist
   * (`syncHistory`); with `push` (`history: "push"`) an entry of its own
   * after it, unless the turn pushed a page's (which takes the address) or
   * it is the address shown. In one turn the last address wins, and a push
   * wins over a replace. An address of an earlier turn that is not written
   * yet when a later turn pushes pages stays its own turn's
   * (`keepEarlierUrl`). Resolved against `addressBase()`; one of another
   * origin is dropped (TS's `setUrl` throws for it first, in `runtime.js`). */
  setPageUrl(url, push = false) {
    if (!this.history) return;
    let resolved;
    try {
      resolved = new URL(url, this.addressBase());
    } catch {
      console.warn(`[nsh] the app's address is not a URL: ${url}`);
      return;
    }
    if (resolved.origin !== location.origin) {
      console.warn(`[nsh] the app's address is not of the page's origin: ${resolved.href}`);
      return;
    }
    this.keepEarlierUrl();
    this.pageUrl = resolved.href;
    if (push && this.earlyPushed) {
      // An entry of its own was written for this task's push already
      // (`pushEarly`): the turn's last address is that entry's.
      push = false;
    }
    if (push) this.pageUrlPush = true;
    const sets = (this.pageUrlSets = (this.pageUrlSets ?? 0) + 1);
    // The depth of the pages the turn leaves shown, once all of its batch
    // is applied (`keepEarlierUrl`).
    this.pageUrlDepth = null;
    queueMicrotask(() => {
      if (this.pageUrlSets === sets && this.pageUrl != null) this.pageUrlDepth = this.backDepth();
    });
    this.syncHistorySoon(push);
  }

  /**
   * The address of an earlier turn that is not written yet, now that a
   * later turn sets one. The entries are written a task later
   * (`syncHistorySoon`), and an animation frame can run before that task:
   * the turns of two frames then reach one `syncHistory`. An address is the
   * entry's of the pages its turn left shown: when a later turn pushed
   * pages above them, it is written there before their entries
   * (`writeEarlierUrls`), not on the entry of the pages pushed after it.
   * Kept by depth, the last turn's at each.
   */
  keepEarlierUrl() {
    if (this.pageUrl == null || this.pageUrlDepth == null) return;
    (this.earlierUrls ??= new Map()).set(this.pageUrlDepth, { url: this.pageUrl, push: this.pageUrlPush });
    this.pageUrl = null;
    this.pageUrlPush = false;
    this.pageUrlDepth = null;
  }

  /**
   * Writes the addresses of earlier turns (`keepEarlierUrl`) when the
   * pages shown went deeper than the entries: the current entry's address,
   * an entry of its own for a push, and the entries pushed for the pages
   * above it get the addresses their turns left. Returns them by depth for
   * those entries. Otherwise (no page pushed, a traversal waited for, the
   * app's own back entry current) the turns' addresses are one as before:
   * the last wins, and a push over a replace.
   */
  writeEarlierUrls(depth, have, held) {
    let earlier = this.earlierUrls;
    this.earlierUrls = null;
    const deeper = depth > have && !held && !this.ignoredPops;
    if (deeper && this.pageUrl != null && this.pageUrlDepth != null && this.pageUrlDepth < depth) {
      // A later turn pushed pages and set no address: this one is the
      // entry's of the pages under them.
      (earlier ??= new Map()).set(this.pageUrlDepth, { url: this.pageUrl, push: this.pageUrlPush });
      this.pageUrl = null;
      this.pageUrlPush = false;
      this.pageUrlDepth = null;
    }
    if (!earlier?.size) return null;
    if (!deeper) {
      // The address set since is the turn's last (`keepEarlierUrl` keeps
      // one only for the address that follows it).
      for (const { push } of earlier.values()) if (push) this.pageUrlPush = true;
      return null;
    }
    const current = earlier.get(have);
    if (current && current.url !== location.href) {
      try {
        // Absolute: `setPageUrl` resolved it.
        if (current.push) this.pushEntry(have, current.url);
        else history.replaceState(history.state, "", current.url);
        this.historyUrls[this.historyIndex] = current.url;
        this.shownUrl = current.url;
        if (!this.historyIndex) this.firstUrl = current.url;
      } catch (error) {
        this.showError(`UrlScheme.setUrl(${JSON.stringify(current.url)}): ${error?.message ?? error}`);
      }
    }
    return earlier;
  }

  /** Whether an address pushed now can have its entry at once, in the task
   * the app pushed it in: no page has an entry (no modal, no stack screen
   * above its first), none is going, and no traversal is waited for. Then
   * nothing later in the turn can take an entry away under it. */
  canPushEarly() {
    if (this.historyDepth || this.ignoredPops || this.dismissing > 0 || this.popAnswer) return false;
    if ([...(this.root?.children ?? [])].some((el) => el._kind === "modal")) return false;
    return this.backDepth() === 0;
  }

  /**
   * A push with no page open (a list's row that opens a screen of its own
   * address): the entry is written now, before the browser draws the new
   * screen, not a task later (`syncHistorySoon`). Chrome on Android pictures
   * an entry as the page leaves it and shows that picture under a back
   * swipe; written after the new screen was drawn, the entry under it was
   * pictured with that screen. Later addresses of the same task replace
   * this entry's (in a turn the last one wins). With a page open it waits as
   * before: a sheet's dismissal can reach the player a task after the push,
   * and an entry written early would be gone back over with the sheet's.
   */
  pushEarly() {
    this.earlyPushed = true;
    setTimeout(() => {
      this.earlyPushed = false;
    }, 0);
    this.syncHistory();
  }

  // The document's title: a mounted `Head`'s (`nsh/web`), else the main
  // window's (`WindowRef.set({ title })`, where the app is the page), else
  // the page's own. A browser gives an entry the document's title while it
  // is current, so the title is written once the turn's entries exist: a
  // page pushed with it takes it, the entry left keeps its own, and on a
  // page popped it waits for the traversal to land.

  /** The title of `nsh/web`'s heads, merged (`null`: none sets one). */
  setHeadTitle(title) {
    this.headTitle = title ?? null;
    this.syncTitleSoon();
  }

  /** The main window's title; an empty one gives the page its own back. */
  setWindowTitle(title) {
    if (!this.history) return;
    this.windowTitle = title || null;
    this.syncTitleSoon();
  }

  syncTitleSoon() {
    if (this.pageTitle === undefined) this.pageTitle = document.title;
    if (this.titleSync) return;
    this.titleSync = setTimeout(() => {
      this.titleSync = 0;
      // `syncHistory` and a traversal's landing write it after theirs.
      if (!this.historySync && !this.ignoredPops) this.syncTitle();
    }, 0);
  }

  syncTitle() {
    if (this.pageTitle === undefined) return;
    const title = this.headTitle ?? this.windowTitle ?? this.pageTitle;
    if (document.title !== title) document.title = title;
  }

  backDepth() {
    let depth = [...this.root.children].filter((el) => el._kind === "modal" && !this.modalGoing(el)).length;
    for (const el of this.views.values()) {
      if (el._kind === "stack" && this.stackShown(el) && !this.inGoingModal(el)) {
        depth += Math.max(0, this.screensOf(el).length - 1);
      }
    }
    return depth + (this.holdsBack() ? 1 : 0);
  }

  /**
   * Whether the app hears the back button itself: the root's `onBackPress`
   * (a back listener of the app's, or an overlay listening to `onCancel`).
   * It then has one entry of its own, above those of its pages and dialogs,
   * so that the browser's back reaches it as Android's back button does
   * while the app listens, instead of leaving the page or the address under
   * it. A back none of its listeners took and nothing went back from
   * (`Command::Back` with nothing to go back) lets the browser go on
   * (`letBackGo`): the entry is not held again until the app stops
   * listening and listens again.
   */
  holdsBack() {
    return !this.backLetGo && !!this.root?._events?.has("onBackPress");
  }

  /** Writes the turn's entries a task later, once all of it reached the
   * player; with `push` (an address pushed) at once when it can
   * (`pushEarly`). */
  syncHistorySoon(push = false) {
    if (!this.history) return;
    if (push && this.canPushEarly()) return this.pushEarly();
    if (this.historySync) return;
    this.historySync = setTimeout(() => {
      this.historySync = 0;
      this.syncHistory();
    }, 0);
  }

  syncHistory() {
    const depth = this.backDepth();
    let have = this.historyDepth;
    // Entries pushed now would go after the entry a waiting step leaves
    // (`stepHistory`): they are written once its traversal lands.
    if (this.owedTo != null && depth > have) return;
    // The first pages shown on an earlier load's entry take its entries.
    const earlierLoad = this.earlierEntries;
    this.earlierEntries = null;
    if (depth > have) have = this.takeEarlierEntries(depth, earlierLoad);
    const held = depth > have && this.heldIndex === this.historyIndex && this.holdsBack();
    const earlier = this.writeEarlierUrls(depth, have, held);
    if (held) this.liftHeldEntry();
    for (let i = have + 1; i <= depth; i++) this.pushEntry(i, earlier?.get(i)?.url);
    if (earlier && this.pageUrl == null) this.shownUrl = location.href;
    if (depth < have && this.takeOverEntry(depth)) {
      // The address is on the entry the page that went had (`takeOverEntry`).
    } else if (depth < have) {
      // Back over the entries above `depth`, the addresses the user typed
      // at those depths included; a level that has no entry left gets one
      // once the traversal lands.
      const to = this.entryAtDepth(depth);
      const delta = to - this.historyIndex;
      // Where it lands, before it may (a browser lands later).
      this.historyIndex = to;
      this.historyDepth = Math.min(depth, this.historyDepths[to] ?? 0);
      this.stepHistory(delta);
    } else {
      this.historyDepth = depth;
    }
    // The address goes to the entry the traversal lands on (its
    // `popstate` syncs again).
    if (this.pageUrl != null && !this.ignoredPops) {
      const url = this.pageUrl;
      // An entry of its own, at the depth of the pages shown, when the
      // turn pushed no page's and the address is not the one shown.
      const push = this.pageUrlPush && depth <= have && url !== location.href;
      this.pageUrl = null;
      this.pageUrlPush = false;
      this.pageUrlDepth = null;
      try {
        // Absolute: `setPageUrl` resolved it.
        if (push) this.pushEntry(depth, url);
        else history.replaceState(history.state, "", url);
        this.historyUrls[this.historyIndex] = url;
        this.shownUrl = url;
        if (!this.historyIndex) this.firstUrl = url;
      } catch (error) {
        this.showError(`UrlScheme.setUrl(${JSON.stringify(url)}): ${error?.message ?? error}`);
      }
    }
    if (!this.ignoredPops) this.syncTitle();
    // The entry the app's own back entry (`holdsBack`) is, the current one.
    this.heldIndex = this.holdsBack() ? this.historyIndex : -1;
  }

  /**
   * Pages or dialogs come while the app's own back entry (`holdsBack`) is
   * the current one: they take its place and it moves above them, so that
   * it stays the top entry and the one under it is the page shown when it
   * goes (a menu that opened a page, still listening while it fades out).
   * The turn's address goes on it now, and so on the entries pushed after
   * it; written on the top one only, the app's entry going would go back
   * to the address before the page.
   */
  liftHeldEntry() {
    const url = this.pageUrl;
    if (url == null || url === location.href) return;
    try {
      // Absolute: `setPageUrl` resolved it.
      history.replaceState(history.state, "", url);
      this.historyUrls[this.historyIndex] = url;
    } catch (error) {
      this.showError(`UrlScheme.setUrl(${JSON.stringify(url)}): ${error?.message ?? error}`);
    }
  }

  /**
   * A turn that takes away the one page whose entry is the current one (a
   * modal, a stack's screen) and pushes an address (a sheet's item that
   * opens a page of the app's): the address takes that entry over, at the
   * depth of the pages left, instead of going back over it and pushing an
   * entry of its own once the traversal lands. Nothing waits for a
   * traversal, and the entry under it is not left again. A browser pictures
   * an entry as the page leaves it, and Chrome on Android shows that
   * picture under a back swipe: left again here, after the app's new page
   * was drawn (the traversal lands a task or more later), the entry under
   * it was pictured with that page. Its picture stays the one taken as the
   * page that went came. Not with entries after the current one (the user
   * went back onto it), which a push drops and this would keep. Nor with
   * the address of the entry under it (a sheet with an address of its own
   * closing onto its opener's), which the back lands on and the push then
   * makes nothing of: here two entries of one address would have a back
   * between them that moves nothing. Returns whether it did.
   */
  takeOverEntry(depth) {
    const url = this.pageUrl;
    if (url == null || !this.pageUrlPush || url === location.href) return false;
    if (this.entryAtDepth(depth) !== this.historyIndex - 1 || this.historyDepths.length !== this.historyIndex + 1) return false;
    const under = this.historyUrls[this.historyIndex - 1];
    if (under == null || url === under) return false;
    this.pageUrl = null;
    this.pageUrlPush = false;
    try {
      // Absolute: `setPageUrl` resolved it.
      history.replaceState(this.historyState(depth), "", url);
    } catch (error) {
      this.showError(`UrlScheme.setUrl(${JSON.stringify(url)}): ${error?.message ?? error}`);
    }
    this.historyDepths[this.historyIndex] = depth;
    this.historyUrls[this.historyIndex] = url;
    this.historyDepth = depth;
    this.shownUrl = url;
    return true;
  }

  popState(e) {
    if (this.ignoredPops > 0) {
      if (--this.ignoredPops) return;
      if (this.restOfStep) {
        // The user's traversal went part of the way of steps that waited
        // (`settleStep`): the rest goes now.
        const delta = this.restOfStep;
        this.restOfStep = 0;
        this.ignoredPops++;
        this.goOwn(delta);
        return;
      }
      if (this.shortStep) {
        // It stopped short of the entry it was for (`goOwn`): the entry it
        // landed on becomes that one, with its depth and address.
        this.shortStep = false;
        const index = this.historyIndex;
        history.replaceState(this.historyState(this.historyDepths[index] ?? 0), "", this.historyUrls[index]);
      }
      // A traversal of the player's own landed: the address waiting for it
      // goes to the entry, or the core takes the entry's (the app did not
      // set one). Levels the entry lacks get theirs.
      if (this.historyDepth < this.backDepth()) this.syncHistorySoon();
      if (this.pageUrl != null) this.syncHistorySoon();
      else this.tellAddress(false);
      if (!this.historySync) this.syncTitle();
      return;
    }
    // A move of the user's: an answer the app owed for the one before is
    // not waited for any more.
    this.endPopAnswer();
    this.earlierEntries = null;
    const have = this.historyDepth;
    if (e.state?.nshSession !== this.historySession) {
      if (e.state?.nsh == null && location.href !== this.shownUrl && !this.beforeFirstEntry()) {
        // An address the user gave the page (a `#fragment` typed in the
        // address bar): an entry after the current one, at its depth, as
        // if the app had pushed it. The app's pages stay; it shows what
        // the address names (`change`).
        const index = this.historyIndex + 1;
        this.historyDepths.length = index;
        this.historyDepths.push(have);
        this.historyUrls.length = index;
        this.historyUrls.push(location.href);
        this.historyIndex = index;
        history.replaceState(this.historyState(have, index), "");
        this.tellAddress("address");
        return;
      }
      // Back past the app's first entry: the app goes back to its start.
      // An earlier load's entries (a reload keeps them) are passed over,
      // as if the page had been left from its first screen.
      this.historyDepth = 0;
      this.historyIndex = 0;
      for (let i = 0; i < have; i++) if (!this.browserBack()) break;
      if (e.state?.nsh == null) return;
      // An earlier load's entry (a reload keeps them): an address the app
      // is handed from outside, as a link (`open`). The entry becomes the
      // app's first, in a session of its own, so this load's entries after
      // it are an earlier load's too.
      this.historySession = newHistorySession();
      this.historyDepths = [0];
      this.historyUrls = [location.href];
      history.replaceState(this.historyState(0), "");
      this.historyBase = navigationIndex();
      this.firstUrl = location.href;
      // The pages the app opens for it take the earlier load's entries.
      this.earlierEntries = earlierEntries(e.state);
      this.tellAddress(true);
      return;
    }
    const at = e.state.nsh ?? 0;
    // This load's entries all have their place; which way the user went.
    const index = Number.isInteger(e.state.nshIndex) ? e.state.nshIndex : at;
    const reason = index < this.historyIndex ? "back" : "forward";
    this.historyIndex = index;
    this.historyDepths[index] = at;
    this.historyUrls[index] = location.href;
    if (at > have) {
      // Forward to a screen the stack no longer has: an address the app is
      // handed from outside, as a link (`open`), and its pages' entries go
      // on from here. An app that shows nothing for it goes back where it
      // was (`syncHistory`).
      this.historyDepth = at;
      this.tellAddress(true);
      this.syncHistorySoon();
      return;
    }
    if (at === have) {
      // Between entries of one depth (addresses the user typed): the app's
      // pages are as the entry has them, and it shows what the address
      // names.
      if (!index) this.firstUrl = location.href;
      this.tellAddress(location.href !== this.shownUrl ? reason : false);
      return;
    }
    // A pop the app hears at once (no motion, a modal) may give the address
    // itself from `onChange`, before the entry's below.
    const sets = this.pageUrlSets;
    const before = this.shownUrl;
    if (at < have) {
      // Back (several entries from the back button's menu): what the app
      // does not let go back gets its entry again.
      this.historyDepth = at;
      let popped = 0;
      let refused = false;
      // The core answers a back press in the call that reports it: a
      // `Command::Back` with nothing to go back (`defaultBack`) comes while
      // it is asked.
      // The browser has shown the way back itself (iOS Safari's edge
      // swipe): the page it uncovered stays as it is, not slid in again.
      if (e.hasUAVisualTransition) this.browserMoved();
      this.backAsked = true;
      try {
        while (at + popped < have) {
          this.backRefused = false;
          const depth = this.backDepth();
          if (!this.browserBack()) break;
          // Only asked (`popOnBack` false, a dialog that does not close by
          // itself), and the app did not go back as it answered.
          refused = this.backRefused && this.backDepth() >= depth;
          if (refused) break;
          popped++;
        }
      } finally {
        this.backAsked = false;
      }
      if (this.backUntaken) {
        // None of the app's listeners took the back of its own entry and
        // nothing went back (Android would leave the app): the browser goes
        // on from the entry under it, as without the entry.
        this.backUntaken = false;
        this.backLetGo = true;
        this.syncHistorySoon();
        setTimeout(() => history.back(), 0);
        return;
      }
      const kept = at + popped < have;
      // The app kept its page: its entry keeps the address it showed (an
      // app's `onChange` sets the address of a page it went back to part of
      // the way).
      // The page's own depth, as a dialog it opened as it was asked has its
      // entry above (`writeEarlierUrls`).
      if (kept && !popped && this.pageUrl == null) {
        this.pageUrl = this.shownUrl;
        this.pageUrlDepth = have;
      }
      // Now, not a task later: the app may go back itself before that (a
      // pop from a timer), and the address would go on the entry under it.
      if (refused) this.syncHistory();
      else this.syncHistorySoon();
      if (kept) return;
    }
    // The app went back: the address is the entry's (`UrlScheme.url()`),
    // with no `open`, as its stack went back already; a `setUrl` from its
    // `onChange` wins, whether it came during the pops or comes after.
    if (!index) this.firstUrl = location.href;
    if (this.pageUrlSets !== sets) {
      this.shownUrl = location.href;
      return;
    }
    this.tellAddress(false);
    // An app whose pages do not set the address (no `onChange` for them)
    // hears an entry's address that differs from the one it had
    // (`change`), once the pages it popped are dismissed: it answers the
    // dismissal after their slide, and an address it sets then wins.
    if (location.href !== before) this.awaitPopAnswer({ sets, url: location.href, reason });
  }

  /** Waits for the app's answer to a back that popped its pages (`popped`:
   * `sets`, `url`, `reason`), at most `POP_ANSWER_MS`. */
  awaitPopAnswer(popped) {
    this.popAnswer = popped;
    popped.timer = setTimeout(() => {
      popped.expired = true;
      this.settlePop();
    }, POP_ANSWER_MS);
    setTimeout(() => this.settlePop(), 0);
  }

  /** Once the pages a back popped are dismissed: the address is a
   * `change` unless the app set one meanwhile. */
  settlePop() {
    const popped = this.popAnswer;
    if (!popped || (this.dismissing > 0 && !popped.expired)) return;
    this.endPopAnswer();
    if (this.pageUrlSets !== popped.sets || location.href !== popped.url) return;
    this.tellAddress(popped.reason);
  }

  endPopAnswer() {
    clearTimeout(this.popAnswer?.timer);
    this.popAnswer = null;
  }

  /** Tells the core the entry's address: with `open` when the app is handed
   * it from outside (`true`), as a move the app did not make when `how` is
   * its reason (`"back"`, `"forward"`, `"address"`: `change`), else as the
   * address only (`quiet`). */
  tellAddress(how) {
    this.shownUrl = location.href;
    const url = this.shownUrl;
    const payload = how === true
      ? { url, page: true }
      : typeof how === "string" ? { url, page: true, change: how } : { url, page: true, quiet: true };
    this.event(ROOT_ID, "onUrlScheme", payload);
  }

  /** Hides the screens of `stack` under its top one. */
  hideCovered(stack) {
    clearTimeout(stack._hideTimer);
    for (const screen of this.screensOf(stack).slice(0, -1)) screen.classList.add("nsh-hidden");
  }

  stackChanged(stack, added) {
    const screens = this.screensOf(stack);
    clearTimeout(stack._hideTimer);
    // The screen under the top one shows while the top one moves.
    stack._hideTimer = setTimeout(() => this.hideCovered(stack), 400);
    screens.forEach((screen, i) => {
      const top = i === screens.length - 1;
      screen.classList.toggle("nsh-hidden", !(top || i === screens.length - 2));
      if (screen === added && i > 0) {
        const focus = document.activeElement;
        if (focus && focus !== document.body && this.root.contains(focus) && !added.contains(focus)) added._restoreFocus = focus;
      }
      // A slide leaves the one under it shifted (`moveScreens`).
      if (top) restoreTransform(screen);
      this.placeHeader(screen);
    });
    if (added && stack._frame) this.reportRoot(added, stack._frame[2], stack._frame[3], this.screenInsets(added));
    this.syncHistorySoon();
  }

  reportRoot(el, width, height, insets = [0, 0, 0, 0]) {
    const [top, right, bottom, left] = insets;
    this.call((w) => w.nsh_root_size(el._id, width, height, top, right, bottom, left));
  }

  // Modals

  op_mc([, id, animation, closeOnEscape, closing = false]) {
    const el = this.view(id);
    if (!el) return;
    const wasClosing = el._modal?.closing ?? false;
    el._modal = { animation, closeOnEscape, closing };
    // Its entry goes in the turn that closes it, not once its slide ended,
    // so the turn's address can take it over (`takeOverEntry`); opened
    // again on its way out it gets one again.
    if (closing !== wasClosing && el.isConnected) this.syncHistorySoon();
    if (el.isConnected && !el._leaving) this.placeModal(el);
    // Its config comes after its insert in the batch that presents it: it
    // starts out of sight the way it now comes in.
    if (el._entering) {
      restoreTransform(el);
      el.style.opacity = "";
      this.hideModal(el, this.modalMotion(el));
    }
  }

  /** Sizes presented modal `el` to the root (a transparent layer over it,
   * whatever its presentation) and reports its size and the safe area.
   * Over the window (`viewportDialogs`) the CSS sizes it: a popover at the
   * window's top left, wherever the container is, as large as the window
   * without its scroll bars. */
  placeModal(el) {
    const viewport = this.viewportDialogs;
    const [w, h] = viewport ? [el.clientWidth, el.clientHeight] : this.size;
    // The safe area is measured in the window's pixels; a layer at the
    // app's scale (`scaleLayer`) is laid out in the app's.
    const [sx, sy] = (viewport && this.frameScale) || [1, 1];
    const box = viewport ? { left: 0, top: 0, right: w * sx, bottom: h * sy } : undefined;
    const insets = this.safeProbe
      ? this.safeArea(box).map((inset, i) => Math.round(inset / (i % 2 ? sx : sy)))
      : [0, 0, 0, 0];
    const frame = [0, 0, w, h];
    el._frame = frame;
    if (!viewport) this.placeFrame(el);
    const key = `${frame[2]},${frame[3]},${insets}`;
    if (el._reported !== key) {
      el._reported = key;
      this.reportRoot(el, frame[2], frame[3], insets);
    }
  }

  /** The motion modal `el` comes and goes with: `"slide"`, `"fade"` or
   * `"none"` (slides fade when the user asked for less motion). */
  modalMotion(el) {
    const animation = el._modal?.animation ?? "slide";
    return animation === "slide" && this.reducedMotion?.matches ? "fade" : animation;
  }

  /** Modal `el` out of sight, as it starts and ends: below the root's
   * bottom edge (the window's, over the window), or transparent. */
  hideModal(el, motion) {
    const frame = el._frame ?? [0, 0, ...this.size];
    const below = (this.viewportDialogs ? frame[3] : this.size[1]) - frame[1];
    if (motion === "slide") setTransientTransform(el, `translateY(${below}px)`);
    if (motion === "fade") el.style.opacity = "0";
  }

  present(el) {
    this.endNavShader(this.root);
    const motion = this.modalMotion(el);
    el._leaving = false;
    el.style.pointerEvents = "";
    this.dropLeftWith(el);
    el._closed = false;
    el._reported = null;
    // The focus leaves the views under it, and comes back when it closes.
    const focus = document.activeElement;
    el._restoreFocus = focus !== document.body && this.root.contains(focus) ? focus : null;
    el._restoreFocus?.blur();
    el.setAttribute("aria-modal", "true");
    this.root.append(el);
    if (this.viewportDialogs) {
      this.raise(el);
      // Alerts stay above the dialogs, as over the container.
      for (const alert of this.dialogs ?? []) this.raise(alert);
      // The window's size changes without a `resize` too: a scroll bar
      // of the page comes or goes.
      (this.viewportObserver ??= new ResizeObserver((entries) => {
        for (const { target } of entries) if (target.isConnected && !target._leaving) this.placeModal(target);
      })).observe(el);
    }
    this.placeModal(el);
    el.style.transition = "none";
    this.hideModal(el, motion);
    // This presentation's (truthy): a timer of an earlier one finds
    // another.
    const entering = el._entering = {};
    this.scopeFocus();
    this.syncHistorySoon();
    // In two frames, once its starting place has been drawn, or without
    // frames after a while (a hidden tab: its `onShow` still comes).
    const enter = () => {
      // Dismissed before it came in (`endPresentation` reported it shown),
      // or presented again meanwhile: nothing more to do.
      if (el._entering !== entering) return;
      el._entering = false;
      if (el._navShader && !this.viewportDialogs) {
        // Through its `transitionShader` over the root: it shows at once under it.
        restoreTransform(el);
        el.style.opacity = "";
        if (this.shaderNav(this.root, el, el._navShader, false, () => this.event(el._id, "onShow"))) {
          requestAnimationFrame(() => { el.style.transition = ""; });
          return;
        }
      }
      el.style.transition = "";
      restoreTransform(el);
      el.style.opacity = "";
      el._showTimer = setTimeout(() => {
        el._showTimer = 0;
        this.event(el._id, "onShow");
      }, motion === "none" ? 0 : 350);
    };
    requestAnimationFrame(() => requestAnimationFrame(enter));
    setTimeout(enter, ENTER_LATE_MS);
  }

  /**
   * Modal `el`'s presentation, if it is still under way, ends at once,
   * shown and reported, as a shader's does (`endNavShader`): one dismissed
   * before it came in, or while its own motion runs, reports `onShow`
   * before the dismissal, never after it.
   */
  endPresentation(el) {
    if (!el._entering && !el._showTimer) return;
    el._entering = false;
    clearTimeout(el._showTimer);
    el._showTimer = 0;
    this.event(el._id, "onShow");
  }

  /** Takes modal `el` away; `onDismiss` follows unless `reported`. */
  dismiss(el, reported = el._closed) {
    if (el._leaving) return;
    this.endNavShader(this.root);
    this.endPresentation(el);
    el._leaving = true;
    const motion = this.modalMotion(el);
    // Through its `transitionShader`: pictured as it shows, then gone under it at once.
    const shader = el._navShader && !this.viewportDialogs && this.shaderNav(this.root, el, el._navShader, true, () => {
      if (el._leaving) {
        el.remove();
        this.viewportObserver?.unobserve(el);
        this.releaseFrame(el);
        this.dropLeftWith(el);
      }
      if (!reported) this.event(el._id, "onDismiss");
    });
    if (shader) {
      el.style.transition = "none";
      el.style.opacity = "0";
      el.style.pointerEvents = "none";
    } else {
      this.hideModal(el, motion);
    }
    this.scopeFocus();
    this.syncHistorySoon();
    // Back to what had the focus when it came in, unless a modal or dialog
    // left over it keeps that out of reach: closing a modal opened from
    // another, the focus returns into the one under it.
    const restore = el._restoreFocus;
    const top = this.dialogs?.[this.dialogs.length - 1] ?? this.topModal();
    if (restore?.isConnected && (!top || top.contains(restore))) restore.focus({ preventScroll: true });
    if (shader) return;
    setTimeout(() => {
      if (el._leaving) {
        el.remove();
        this.viewportObserver?.unobserve(el);
        this.releaseFrame(el);
        this.dropLeftWith(el);
      }
      if (!reported) this.event(el._id, "onDismiss");
    }, motion === "none" ? 0 : 350);
  }

  /** Shows `el`, a child of the root, in the top layer over what is there
   * already (`viewportDialogs`): above the page around the container,
   * whatever its stacking, transforms and clipping. Moving it in the DOM,
   * as appending does, takes it out of the top layer. */
  /** Keep the app's layout fixed while its iframe covers the host page. */
  holdFrame(el) {
    if (typeof window === "undefined") return;
    const layers = this.frameLayers ??= new Set();
    if (layers.has(el)) return;
    layers.add(el);
    if (layers.size > 1) return;
    this.viewportPageRelease = lockViewportPage(this.root);
    if (window.parent === window) return;
    const root = this.root, box = root.getBoundingClientRect();
    const properties = ["position", "left", "top", "width", "height", "transform", "transform-origin"];
    const saved = properties.map((p) => [p, root.style.getPropertyValue(p), root.style.getPropertyPriority(p)]);
    const backgrounds = [document.documentElement, document.body].map((node) =>
      [node, node.style.getPropertyValue("background"), node.style.getPropertyPriority("background")]);
    for (const [node] of backgrounds) node.style.setProperty("background", "transparent", "important");
    const pin = (rect) => {
      const values = ["fixed", `${rect.left + box.left * rect.sx}px`, `${rect.top + box.top * rect.sy}px`,
        `${root.clientWidth}px`, `${root.clientHeight}px`, `scale(${rect.sx},${rect.sy})`, "0 0"];
      properties.forEach((p, i) => root.style.setProperty(p, values[i], "important"));
    };
    pin({ left: 0, top: 0, sx: 1, sy: 1 });
    const session = this.frameSession = { close: null };
    let cancelled = false, release, timer;
    const close = session.close = () => {
      if (cancelled) return;
      cancelled = true; clearTimeout(timer);
      window.removeEventListener("pagehide", close);
      for (const [p, value, priority] of saved) root.style.setProperty(p, value, priority);
      for (const [node, value, priority] of backgrounds) node.style.setProperty("background", value, priority);
      release?.();
      if (this.frameSession === session) {
        this.frameSession = null;
        this.frameScale = null;
        for (const layer of layers) this.scaleLayer(layer);
      }
    };
    window.addEventListener("pagehide", close, { once: true });
    const ready = (lease) => {
      if (cancelled) { lease.release(); return; }
      release = lease.release; pin(lease.rect);
      this.frameScale = [lease.rect.sx, lease.rect.sy];
      for (const layer of layers) {
        this.scaleLayer(layer);
        if (layer._kind === "modal") this.placeModal(layer);
      }
    };
    try {
      if (window.frameElement) {
        ready(frameViewport(window.frameElement, usedColorScheme(document)));
        return;
      }
    } catch (error) {
      console.warn("[nsh] iframe viewport host:", error);
    }
    const channel = new MessageChannel();
    release = () => { channel.port1.postMessage("release"); channel.port1.close(); };
    channel.port1.onmessage = ({ data }) => {
      clearTimeout(timer);
      if (data.error) { console.warn("[nsh] iframe viewport host:", data.error); close(); return; }
      ready({ rect: data, release });
    };
    // The parent opted in with hostPlayerFrame(frame); the transferred port
    // is private to this request, and its host checks the source window.
    const request = () => {
      if (cancelled) return;
      window.parent.postMessage({ type: "nsh:viewport", colorScheme: usedColorScheme(document) }, "*", [channel.port2]);
      timer = setTimeout(() => {
        console.warn("[nsh] install hostPlayerFrame(iframe) on the embedding page for viewport dialogs");
        close();
      }, 1500);
    };
    // The host releases the previous document's leases on iframe load.
    // Send after this document's load, including for initially open dialogs.
    if (document.readyState === "complete") request();
    else window.addEventListener("load", request, { once: true });
  }

  releaseFrame(el) {
    this.frameLayers?.delete(el);
    if (!this.frameLayers?.size) {
      this.frameSession?.close();
      this.viewportPageRelease?.(); this.viewportPageRelease = null;
    }
  }

  raise(el) {
    this.holdFrame(el);
    if (!el.popover) {
      el.classList.add("nsh-viewport");
      el.popover = "manual";
      // A blocking wheel listener of its own: the browser waits for the
      // root's (`wheel`) only over the root's box, and scrolls the page
      // under the rest of the layer at once.
      el.addEventListener("wheel", () => {}, { passive: false });
    }
    if (el.matches(":popover-open")) el.hidePopover();
    el.showPopover();
    this.scaleLayer(el);
  }

  /** Draws layer `el` over the window at the app's scale: the website
   * shows its phone and desktop frames scaled down, and a dialog over the
   * page keeps the size it has in the app. It is laid out as large as the
   * window divided by that scale, then scaled to cover the window. */
  scaleLayer(el) {
    const [sx, sy] = this.frameScale ?? [1, 1];
    const scaled = sx !== 1 || sy !== 1;
    if (!scaled && !el._scaled) return;
    el._scaled = scaled;
    el.style.width = scaled ? `${100 / sx}%` : "";
    el.style.height = scaled ? `${100 / sy}%` : "";
    el.style.scale = scaled ? `${sx} ${sy}` : "";
    el.style.transformOrigin = scaled ? "0 0" : "";
  }

  // Overlays over the window ------------------------------------------

  /** `overlays: "viewport"`: follows where the root is in the window, which
   * the page's scrolling and layout move, and the presses on the page
   * around it. */
  installFloats() {
    const moved = () => this.placeFloats();
    // Any scroll view of the page around the container moves it: a
    // capturing listener hears them all. The app's own scroll views move
    // nothing of it, and their scrolling is a hot path: left alone.
    addEventListener("scroll", (e) => {
      if (!(e.target instanceof Node && this.root.contains(e.target))) moved();
    }, { capture: true, passive: true });
    addEventListener("resize", moved);
    // The on-screen keyboard shrinks the visual viewport only.
    visualViewport?.addEventListener("resize", moved);
    // What is above the container on the page changing size moves it
    // without a scroll.
    new ResizeObserver(moved).observe(document.documentElement);
    document.addEventListener("pointerdown", (e) => this.pressAround(e), true);
    this.placeFloats();
  }

  /**
   * Anchored overlays drawn over the window (`overlays: "viewport"`): the
   * root's children from its first overlay placed against an anchor on
   * (the core puts the overlays above the root's own views, in the order
   * they stack) are manual popovers in the browser's top layer, so the
   * container's clipping, stacking and transforms leave them whole. Each
   * stays where it is in the root, so its events, focus and `inert` are as
   * before; the overlays shown after it are lifted with it, to stay above
   * it. Overlays without an anchor before the first (a fixed view, a
   * backdrop) stay in the container. A lifted view the batch moved in the
   * DOM left the top layer, and is raised again with those above it.
   */
  syncFloats() {
    const lifted = [];
    for (const child of this.root.children) {
      if (child._id === undefined || child._kind === "modal") continue;
      if (lifted.length || child._props?.anchored) lifted.push(child);
    }
    const before = this.floats ?? [];
    let kept = 0;
    while (kept < lifted.length && lifted[kept] === before[kept] && lifted[kept].matches(":popover-open")) kept++;
    for (const el of before) if (!lifted.includes(el)) this.sinkFloat(el);
    if (kept === lifted.length) {
      this.floats = lifted;
      return;
    }
    // Raising again what is open takes the focus out of it.
    const focus = document.activeElement;
    for (const el of lifted.slice(kept)) this.liftFloat(el);
    this.floats = lifted;
    // Dialogs and alerts over the window stay above them.
    for (const layer of this.root.children) {
      if (layer.classList.contains("nsh-viewport") && layer.matches(":popover-open")) {
        layer.hidePopover();
        layer.showPopover();
      }
    }
    if (focus && focus !== document.activeElement && focus.isConnected) focus.focus({ preventScroll: true });
    this.placeFloats();
  }

  /** Shows overlay `el` in the top layer, above what is there already. */
  liftFloat(el) {
    el.classList.add("nsh-float");
    el.popover = "manual";
    // As a dialog's layer (`raise`): the browser waits for the root's
    // blocking `wheel` listener only over the root's box. Added once, and
    // again to a view drawn as another element since (`retag`).
    el.addEventListener("wheel", noop, { passive: false });
    if (el.matches(":popover-open")) el.hidePopover();
    el.showPopover();
  }

  /** Overlay `el` is drawn in the container again (or went). */
  sinkFloat(el) {
    if (!el.classList.contains("nsh-float")) return;
    if (el.matches(":popover-open")) el.hidePopover();
    el.removeAttribute("popover");
    el.classList.remove("nsh-float");
    el.removeEventListener("wheel", noop);
  }

  /**
   * Where the lifted overlays go: their frames are in the root's
   * coordinates, moved by where the root is in the window (its CSS
   * variables), and the core places them in the window less its safe
   * area, in those coordinates (`nsh_overlay_area`), so they flip and
   * stay inside it by the window's edges rather than the container's.
   */
  placeFloats() {
    if (!this.wasm || this.stopping) return;
    const r = this.root.getBoundingClientRect();
    const x = `${r.left}px`, y = `${r.top}px`;
    if (this.floatOrigin !== x + y) {
      this.floatOrigin = x + y;
      this.root.style.setProperty("--nsh-float-x", x);
      this.root.style.setProperty("--nsh-float-y", y);
    }
    // The window without its scroll bars, less its safe area.
    const doc = document.documentElement;
    const [w, h] = [doc.clientWidth, doc.clientHeight];
    const [top, right, bottom, left] = this.safeProbe
      ? this.safeArea({ left: 0, top: 0, right: w, bottom: h })
      : [0, 0, 0, 0];
    // Not under the on-screen keyboard, which covers the layout viewport's
    // bottom (as `keyboardHeight`; not while zoomed).
    const vv = visualViewport;
    const visible = vv && vv.scale <= 1.01 ? Math.min(h, vv.offsetTop + vv.height) : h;
    const area = [left - r.left, top - r.top, Math.max(0, w - left - right), Math.max(0, visible - top - bottom)];
    const key = area.join();
    if (this.floatArea === key) return;
    this.floatArea = key;
    this.call((wasm) => wasm.nsh_overlay_area(...area));
  }

  /** A press on the page around the container while overlays are lifted
   * over it: they hear `onPressOutside`, as for a press in the root
   * outside them (a popover closes). */
  pressAround(e) {
    if (!this.floats?.length || this.stopping || !this.wasm) return;
    if (e.target instanceof Node && this.root.contains(e.target)) return;
    const [x, y] = this.point(e, null);
    this.call((w) => w.nsh_press_outside(x, y));
  }

  /** Going back or Escape on a modal: it asks to close (`onRequestClose`,
   * reason `"cancel"`); with `closeOnEscape` it closes natively, then
   * reports `onDismiss`. */
  requestClose(el) {
    this.event(el._id, "onRequestClose", { reason: "cancel" });
    if ((el._modal?.closeOnEscape ?? true) && !el._leaving) {
      el._closed = true;
      this.event(el._id, "onDismiss");
      this.dismiss(el, true);
    } else {
      this.backRefused = true;
    }
  }

  /** Only the newest modal or dialog takes the focus, input and the
   * screen reader: what lies under it is inert. */
  scopeFocus() {
    const top = this.dialogs?.[this.dialogs.length - 1] ?? this.topModal();
    for (const child of this.root.children) {
      if (child === this.live || child === this.values || child.classList.contains("nsh-error")) continue;
      child.inert = (child._kind === "modal" && !!child._leaving) || (!!top && child !== top);
    }
  }

  // Web views and videos

  /**
   * A web view is an <iframe>. HTML (`html`) loads as
   * `srcdoc` in a sandbox with an origin of its own (it never reaches the
   * player's page), with a bridge script first: the page's
   * `window.nsh.postMessage(data)` reaches `onMessage`
   * through a `MessageChannel`, and `injectJavaScript` runs through it.
   * `injectedJavaScriptBeforeContentLoaded` / `injectedJavaScript` are
   * scripts at the document's start and end. A URL loads as it is
   * (sandboxed without its origin when it is the player's own); the browser
   * hides what such a page does, so it only gets `postMessage` and load
   * events, with the URL it was given.
   */
  op_plugin([, id, source, contentHash, heapMb, stackKb, cpuBudgetMs]) {
    const el = this.view(id);
    const state = el?._plugin;
    if (!state) return;
    const next = {
      source: source ?? null,
      contentHash: contentHash ?? null,
      heapMb: heapMb ?? null,
      stackKb: stackKb ?? null,
      cpuBudgetMs: cpuBudgetMs ?? null,
    };
    const prev = state.props;
    if (
      !prev ||
      prev.source !== next.source ||
      prev.contentHash !== next.contentHash ||
      prev.heapMb !== next.heapMb ||
      prev.stackKb !== next.stackKb ||
      prev.cpuBudgetMs !== next.cpuBudgetMs
    ) {
      state.props = next;
      state.dirty = true;
      state.failedKey = null;
    }
  }

  pluginPropsKey(props) {
    if (!props) return null;
    return JSON.stringify([props.source, props.contentHash, props.heapMb, props.stackKb, props.cpuBudgetMs]);
  }

  isPluginAttached(el) {
    if (!el?.isConnected || el._removing || el._dying) return false;
    let up = el.parentNode;
    while (up && up !== this.root) {
      if (up._removing || up._dying || up._leaving) return false;
      up = up.parentNode;
    }
    return up === this.root;
  }

  teardownPlugin(el) {
    const state = el?._plugin;
    if (!state) return;
    state.gen += 1;
    state.running = false;
    state.cleanupBoot?.();
    state.cleanupBoot = null;
    state.bridge?.dispose();
    state.bridge = null;
    const frame = state.frame;
    state.frame = null;
    if (frame) {
      try { frame.remove(); } catch {}
    }
    const child = state.player;
    state.player = null;
    if (child) {
      try { child.stop(); } catch {}
      try { child.root?.remove(); } catch {}
    }
    if (el._pluginHost) el._pluginHost.textContent = "";
  }

  teardownPluginsInSubtree(rootEl) {
    if (!this.pluginViews?.size || !rootEl) return;
    for (const el of this.pluginViews) {
      if (el === rootEl || rootEl.contains(el)) {
        if (el._plugin) el._plugin.failedKey = null;
        this.teardownPlugin(el);
      }
    }
  }

  teardownAllPlugins() {
    if (!this.pluginViews?.size) return;
    for (const el of this.pluginViews) {
      if (el._plugin) el._plugin.failedKey = null;
      this.teardownPlugin(el);
    }
    this.pluginViews.clear();
  }

  reconcilePlugins() {
    for (const el of this.pluginViews ?? []) {
      this.reconcilePlugin(el);
    }
  }

  reconcilePlugin(el) {
    const state = el?._plugin;
    if (!state) return;
    const attached = this.isPluginAttached(el);
    if (!attached) {
      state.failedKey = null;
      if (state.running || state.frame || state.player || state.bridge) this.teardownPlugin(el);
      return;
    }
    const source = state.props?.source ?? null;
    if (!source) {
      state.failedKey = null;
      if (state.running || state.frame || state.player || state.bridge) this.teardownPlugin(el);
      state.dirty = false;
      return;
    }
    const key = this.pluginPropsKey(state.props);
    if (!state.dirty && state.failedKey === key) {
      return;
    }
    if (!state.running || state.dirty) {
      state.dirty = false;
      state.failedKey = null;
      this.startPlugin(el);
    }
  }

  pluginMessageEvent(id, json) {
    this.call(() => this.withStrings([json], (ptr, len) =>
      this.wasm.nsh_event_plugin_message?.(id, ptr, len)));
  }

  pluginBinaryEvent(id, bytes) {
    this.call(() => {
      const len = bytes.byteLength;
      const ptr = len ? this.wasm.nsh_alloc(len) : 0;
      try {
        if (len) new Uint8Array(this.wasm.memory.buffer, ptr, len).set(bytes);
        return this.wasm.nsh_event_plugin_binary?.(id, ptr, len);
      } finally {
        if (len) this.wasm.nsh_free?.(ptr, len);
      }
    });
  }

  takePluginBinary(handle) {
    const len = this.wasm.nsh_plugin_binary_len?.(handle) ?? 0;
    if (!len) {
      this.wasm.nsh_take_plugin_binary?.(handle, 0, 0);
      return new Uint8Array(0);
    }
    const ptr = this.wasm.nsh_alloc(len);
    try {
      const n = this.wasm.nsh_take_plugin_binary?.(handle, ptr, len) ?? 0;
      return new Uint8Array(this.wasm.memory.buffer, ptr, n).slice();
    } finally {
      this.wasm.nsh_free?.(ptr, len);
    }
  }

  createPluginPortProxy(el, gen, fail) {
    const MAX_MESSAGE_BYTES = 1024 * 1024;
    const MAX_BINARY_BYTES = 16 * 1024 * 1024;
    const MAX_INBOX = 256;
    const encoder = new TextEncoder();
    const pending = [];
    let port = null;
    let disposed = false;

    const alive = () => !disposed && el._plugin?.gen === gen && this.isPluginAttached(el);

    const postToPort = (entry) => {
      if (!port || disposed) return;
      if (entry.type === "binary") {
        const copy = new Uint8Array(entry.bytes);
        port.postMessage({ type: "binary", buffer: copy.buffer }, [copy.buffer]);
      } else {
        port.postMessage(entry);
      }
    };

    const enqueue = (entry) => {
      if (!alive()) return;
      if (port) {
        postToPort(entry);
        return;
      }
      if (pending.length >= MAX_INBOX) pending.shift();
      pending.push(entry);
    };

    return {
      attachPort: (nextPort) => {
        if (disposed || !alive()) {
          try { nextPort.close(); } catch {}
          return;
        }
        port = nextPort;
        port.onmessage = (event) => {
          if (!alive()) return;
          const msg = event.data;
          if (!msg || typeof msg !== "object") return;
          if (msg.type === "ready") {
            this.event(el._id, "onReady", null);
          } else if (msg.type === "message") {
            if (typeof msg.json !== "string") return;
            if (encoder.encode(msg.json).byteLength > MAX_MESSAGE_BYTES) return;
            this.pluginMessageEvent(el._id, msg.json);
          } else if (msg.type === "binary") {
            if (!(msg.buffer instanceof ArrayBuffer) && Object.prototype.toString.call(msg.buffer) !== "[object ArrayBuffer]") return;
            const bytes = new Uint8Array(msg.buffer);
            if (bytes.byteLength > MAX_BINARY_BYTES) return;
            this.pluginBinaryEvent(el._id, bytes);
          } else if (msg.type === "error") {
            fail(msg.message ?? "plugin error");
          }
        };
        for (const entry of pending.splice(0)) postToPort(entry);
      },
      deliverMessage(data) {
        enqueue({ type: "message", data });
      },
      deliverBinary(bytes) {
        const copy = ArrayBuffer.isView(bytes)
          ? new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength).slice()
          : new Uint8Array(0);
        enqueue({ type: "binary", bytes: copy });
      },
      sendControl(msg) {
        if (!alive()) return;
        if (port) port.postMessage(msg);
        else pending.push(msg);
      },
      dispose() {
        disposed = true;
        pending.length = 0;
        if (port) {
          try { port.postMessage({ type: "dispose" }); } catch {}
          try { port.close(); } catch {}
          port.onmessage = null;
          port = null;
        }
      },
    };
  }

  async startPlugin(el) {
    const state = el?._plugin;
    if (!state) return;
    this.teardownPlugin(el);
    const props = state.props;
    if (!props?.source) return;
    const propsKey = this.pluginPropsKey(props);
    const gen = state.gen;
    state.running = true;

    const fail = (message) => {
      if (state.gen !== gen) return;
      state.failedKey = propsKey;
      this.teardownPlugin(el);
      if (this.isPluginAttached(el)) {
        this.event(el._id, "onError", { message: String(message) });
      }
    };

    const proxy = this.createPluginPortProxy(el, gen, fail);
    state.bridge = proxy;

    try {
      const bytes = new TextEncoder().encode(props.source);
      const MAX_SOURCE_BYTES = 4 * 1024 * 1024;
      if (bytes.byteLength > MAX_SOURCE_BYTES) {
        return fail(`plugin source of ${bytes.byteLength} bytes exceeds limit of ${MAX_SOURCE_BYTES} bytes`);
      }
      if (props.contentHash) {
        if (!globalThis.crypto?.subtle?.digest) {
          return fail("SHA-256 verification requires WebCrypto SubtleCrypto");
        }
        const digest = new Uint8Array(await globalThis.crypto.subtle.digest("SHA-256", bytes));
        const actual = Array.from(digest, (b) => b.toString(16).padStart(2, "0")).join("");
        const expected = props.contentHash.trim().toLowerCase().replace(/^sha256:/, "");
        if (actual !== expected) {
          return fail(`plugin contentHash mismatch: expected ${expected}, got ${actual}`);
        }
      }
      if (state.gen !== gen || !this.isPluginAttached(el)) return;
      let wasmBytes = this.wasmBytes;
      if (!wasmBytes && this.wasmUrl) {
        const res = await fetch(this.wasmUrl);
        if (!res.ok) {
          return fail(`failed to load WebAssembly bytes: HTTP ${res.status}`);
        }
        wasmBytes = await res.arrayBuffer();
        this.wasmBytes = wasmBytes;
      }
      if (!wasmBytes) {
        return fail("parent WebAssembly bytes are unavailable for <PluginSurface>");
      }
      const sources = this.options.pluginRuntimeSources ?? await loadPluginRuntimeSources();
      if (state.gen !== gen || !this.isPluginAttached(el)) return;

      // Mount an opaque-origin <iframe sandbox="allow-scripts"> (no allow-same-origin)
      // with strict CSP so untrusted plugin code cannot touch window.top/parent,
      // host storage/cookies, or network APIs.
      const bootToken = globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random().toString(36).slice(2)}`;
      const frame = document.createElement("iframe");
      frame.setAttribute("sandbox", "allow-scripts");
      frame.referrerPolicy = "no-referrer";
      frame.style.cssText = "border:0;width:100%;height:100%;display:block;background:transparent;";
      state.frame = frame;

      const channel = new MessageChannel();
      proxy.attachPort(channel.port1);

      const onBoot = (event) => {
        if (state.gen !== gen || event.source !== frame.contentWindow || !event.data) return;
        if (event.data.__nshPluginBootError === bootToken) {
          window.removeEventListener("message", onBoot);
          state.cleanupBoot = null;
          fail(event.data.message ?? "plugin boot failed");
          return;
        }
        if (event.data.__nshPluginBoot !== bootToken) return;
        window.removeEventListener("message", onBoot);
        state.cleanupBoot = null;
        // Transfer a fresh ArrayBuffer copy because WebAssembly.Module cannot cross
        // agent clusters into an opaque-origin sandbox iframe.
        const copy = new Uint8Array(wasmBytes).slice();
        frame.contentWindow?.postMessage(
          {
            __nshPluginInit: bootToken,
            wasmBytes: copy.buffer,
            sources,
            source: props.source,
            dark: this.dark,
            uiScale: this.uiScale,
            width: state.size?.[0] ?? 0,
            height: state.size?.[1] ?? 0,
          },
          "*",
          [channel.port2, copy.buffer],
        );
      };
      window.addEventListener("message", onBoot);
      state.cleanupBoot = () => window.removeEventListener("message", onBoot);

      frame.srcdoc = buildPluginSandboxSrcdoc(bootToken);
      el._pluginHost.append(frame);
    } catch (error) {
      fail(error?.message ?? String(error));
    }
  }

  op_web([, id, url, html, base, before, after, scroll, js]) {
    const el = this.view(id);
    const frame = el?._frameEl;
    if (!frame) return;
    const key = JSON.stringify([url, html, base, before, after, scroll, js]);
    if (el._web === key) return;
    el._web = key;
    el._port?.close();
    el._port = null;
    el._token = html != null && js ? Math.random().toString(36).slice(2) : null;
    const sandbox = ["allow-forms", "allow-popups", "allow-popups-to-escape-sandbox", "allow-modals", "allow-downloads"];
    if (js) sandbox.push("allow-scripts");
    let same = false;
    if (html == null && url) {
      try {
        same = new URL(url, location.href).origin === location.origin;
      } catch {
        // Not a URL the frame can load anyway.
      }
      // Pages of other sites keep their own origin (their storage works); one of the player's own must not reach it.
      if (!same) sandbox.push("allow-same-origin");
    }
    frame.setAttribute("sandbox", sandbox.join(" "));
    if (html != null) {
      let head = "";
      if (base) head += `<base href="${base.replace(/"/g, "&quot;")}">`;
      // By URL where the browser host is (`browser/web-bridge.js`): a
      // strict `script-src` the web view inherits allows it ('self').
      const bridge = this.browserHost?.webBridge;
      if (el._token) {
        head += bridge
          ? `<script src="${bridge.replace(/&/g, "&amp;").replace(/"/g, "&quot;")}" data-nsh-token="${el._token}"></script>`
          : `<script>${webBridge(el._token)}</script>`;
      }
      if (!scroll) head += "<style>html,body{overflow:hidden!important}</style>";
      if (before) head += `<script>${before.replace(/<\/script/gi, "<\\/script")}</script>`;
      const tail = after ? `<script>${after.replace(/<\/script/gi, "<\\/script")}</script>` : "";
      // After a doctype, which must stay first (quirks mode otherwise).
      const doctype = /^\s*<!doctype[^>]*>/i.exec(html)?.[0] ?? "";
      el._webUrl = base ?? "about:srcdoc";
      el._webTitle = new DOMParser().parseFromString(html, "text/html").title;
      frame.removeAttribute("src");
      frame.removeAttribute("scrolling");
      frame.srcdoc = doctype + head + html.slice(doctype.length) + tail;
    } else {
      el._webUrl = url ?? "";
      el._webTitle = "";
      frame.removeAttribute("srcdoc");
      if (scroll) frame.removeAttribute("scrolling");
      else frame.setAttribute("scrolling", "no");
      // A relative URL is the site's (`linkHref`), which no `<base href>`
      // names when the page gives it to the player.
      if (url) frame.src = this.siteBase ? this.linkHref(url) : url;
      else frame.removeAttribute("src");
    }
    // After the batch: its events may come after its props.
    if (html != null || url) queueMicrotask(() => this.webNavigation(el, "onLoadStart", true));
  }

  webNavigation(el, name, loading) {
    const state = { url: el._webUrl ?? "", title: el._webTitle ?? "", loading, canGoBack: false, canGoForward: false };
    if (el._events.has(name)) this.event(el._id, name, state);
    if (el._events.has("onNavigationStateChange")) this.event(el._id, "onNavigationStateChange", state);
  }

  webLoaded(el) {
    const frame = el._frameEl;
    if (!frame.getAttribute("src") && !frame.hasAttribute("srcdoc")) return;
    if (el._token) {
      const channel = new MessageChannel();
      channel.port1.onmessage = (e) => {
        if (el._events.has("onMessage")) this.event(el._id, "onMessage", { data: String(e.data) });
      };
      el._port?.close();
      el._port = channel.port1;
      frame.contentWindow?.postMessage(el._token, "*", [channel.port2]);
    }
    this.webNavigation(el, "onLoad", false);
  }

  op_video([, id, src, poster, paused, muted, volume, rate, repeat, fit, controls, progressInterval]) {
    const el = this.view(id);
    const video = el?._video;
    if (!video) return;
    const url = src ? this.asset(src) : "";
    // The poster shows until the first frame is ready (`loadeddata`), as
    // on the other platforms, not until playback starts as `<video>`'s own.
    const posterUrl = poster ? this.asset(poster) : "";
    if (posterUrl !== el._poster || url !== el._src) {
      el._poster = posterUrl;
      if (posterUrl && (url !== el._src || video.readyState < 2)) video.poster = posterUrl;
      else video.removeAttribute("poster");
    }
    // `paused` is acted on when it changes (or for a new source): `play()`
    // on a video that ended starts it over, and one its controls paused
    // would play on, whenever another prop (the volume, say) changed.
    const toggled = url !== el._src || paused !== el._paused;
    el._paused = paused;
    if (url !== el._src) {
      this.cancelFrameCapture(el, "video source changed before frame capture completed");
      el._src = url;
      if (url) video.src = url;
      else {
        // Removing `src` leaves the old video playing: `load()` without one
        // unloads it, and fires no `pause` to stop the progress events.
        clearInterval(el._progressTimer);
        el._progressTimer = 0;
        video.removeAttribute("src");
        video.load();
      }
    }
    const nextProgressInterval = progressInterval > 0 ? progressInterval : 250;
    if (nextProgressInterval !== el._progressInterval && el._progressTimer) {
      clearInterval(el._progressTimer);
      el._progressTimer = setInterval(el._progress, nextProgressInterval);
    }
    el._progressInterval = nextProgressInterval;
    video.muted = muted;
    video.volume = Math.min(1, Math.max(0, volume));
    try {
      video.playbackRate = rate;
    } catch {
      if (!el._rateWarned) {
        el._rateWarned = true;
        console.warn(`[nsh] the browser refused the video's playback rate of ${rate}`);
      }
    }
    video.loop = repeat;
    video.controls = controls;
    video.className = `nsh-fill nsh-fit-${fit}`;
    if (!toggled) return;
    if (paused) video.pause();
    else if (url && video.paused) this.playVideo(el, video);
  }

  /** Plays `<Video>` `el`'s media element `video`, as its props say. */
  playVideo(el, video) {
    const src = el._src;
    video.play().catch((err) => {
      if (err?.name !== "NotAllowedError") return;
      // Browsers only start sound on their own after a user gesture: the
      // next update tries again, though `paused` did not change.
      if (el._src === src && el._paused === false) el._paused = null;
      if (!el._autoplayWarned) {
        el._autoplayWarned = true;
        console.warn("[nsh] the browser did not let the video play before a user gesture (muted videos can)");
      }
    });
  }

  /** `<Video>`'s events from the media element's. */
  cancelFrameCapture(el, error = null) {
    el?._frameCapture?.cancel(error);
  }

  wireVideo(el, video) {
    const emit = (name, payload) => el._events.has(name) && this.event(el._id, name, payload);
    // JSON has no Infinity: a live stream's duration is one.
    const duration = () => (Number.isFinite(video.duration) ? video.duration : 0);
    const progress = () => emit("onProgress", { currentTime: video.currentTime, duration: duration() });
    const stopProgress = () => {
      clearInterval(el._progressTimer);
      el._progressTimer = 0;
    };
    el._progress = progress;
    let buffering = false;
    const buffer = (on) => {
      if (buffering === on) return;
      buffering = on;
      emit("onBuffer", { isBuffering: on });
    };
    video.addEventListener("loadstart", () => {
      if (video.getAttribute("src")) emit("onLoadStart");
    });
    video.addEventListener("loadedmetadata", () =>
      emit("onLoad", { duration: duration(), width: video.videoWidth, height: video.videoHeight }));
    video.addEventListener("loadeddata", () => video.removeAttribute("poster"));
    video.addEventListener("playing", () => {
      buffer(false);
      stopProgress();
      if (el._events.has("onProgress")) el._progressTimer = setInterval(progress, el._progressInterval ?? 250);
    });
    video.addEventListener("pause", () => {
      stopProgress();
      progress();
      // Out of the document, the browser paused it: one the app has not
      // paused plays on when it is back (`op_i`).
      if (!video.isConnected && el._paused === false) (this.leftPlaying ??= new Set()).add(el);
    });
    video.addEventListener("waiting", () => buffer(true));
    video.addEventListener("canplay", () => buffer(false));
    video.addEventListener("ended", () => {
      stopProgress();
      progress();
      emit("onEnd");
    });
    video.addEventListener("error", () => {
      stopProgress();
      const e = video.error;
      if (e && video.getAttribute("src")) emit("onError", { message: e.message || `media error ${e.code}` });
    });
  }

  // Commands

  op_cmd([, id, name, ...args]) {
    const el = this.view(id);
    switch (name) {
      case "focus":
        if (el?._field) {
          if (this.keysOff(el)) break;
          el._field.focus();
          this.pressFocus = el._field;
        } else if (el) this.focusPressable(el);
        // No view: a link of a text (`TextLink`).
        else this.focusLink(id);
        break;
      case "blur": {
        // A view that is not a field lets go of the focus it holds only: a
        // field focused elsewhere keeps it. The root (`dismiss_keyboard`)
        // blurs whatever has the focus.
        const active = document.activeElement;
        if (el?._field) el._field.blur();
        else if (id === ROOT_ID || (el && el.contains(active)) || active?._link?.node === id) active?.blur?.();
        break;
      }
      case "pointerLock":
        if (!el) break;
        if (args[0]) {
          el.requestPointerLock?.()?.catch((err) => console.warn("[nsh] pointer lock:", err));
        } else if (document.pointerLockElement === el) document.exitPointerLock();
        break;
      case "clearSelection": {
        // The selection of the selectable view `el` is, is in or holds:
        // `selectionchange` then reports `""`.
        const sel = getSelection();
        const anchor = sel?.rangeCount ? sel.anchorNode : null;
        const area = anchor && this.areaOf(anchor.nodeType === 1 ? anchor : anchor.parentElement);
        if (el && area && (el.contains(area) || area.contains(el))) sel.removeAllRanges();
        break;
      }
      case "selectAll": {
        // All the texts of the selectable view `el` is or is in, as Ctrl+A
        // does there: `selectionchange` then reports them.
        const area = el && this.areaOf(el);
        if (area) {
          this.orderSelecting(area, true);
          getSelection()?.selectAllChildren(area);
        }
        break;
      }
      case "setSelection":
        if (!this.staleValues?.has(id) && el?._field) setFieldSelection(el._field, args[0], args[1]);
        break;
      case "setSelectionAt":
        if (el?._field) this.placeCaret(el, el._field, args[0], args[1]);
        break;
      case "insertText": {
        // As the user's typing: the browser's undo history keeps it and
        // `input` reports it. `execCommand` edits the focused field only.
        const field = el?._field;
        if (!field) break;
        if (field._composing) {
          // The input method's text would be committed around it (as on Linux).
          console.warn("insertText: an input method is composing; nothing inserted");
          break;
        }
        if (field.readOnly) {
          console.warn("insertText: the input is read-only; nothing inserted");
          break;
        }
        if (document.activeElement !== field) field.focus();
        if (!document.execCommand("insertText", false, args[0])) {
          field.setRangeText(args[0], field.selectionStart, field.selectionEnd, "end");
          field.dispatchEvent(new Event("input", { bubbles: true }));
        }
        break;
      }
      case "commitComposition": {
        const field = el?._field;
        if (!field?._composing) break;
        // The text being composed is in the field's value already. A value
        // held for the composition's end replaces it now: setting a field's
        // value ends its composition.
        const pending = field._pending;
        if (pending) {
          field._pending = null;
          field._composing = false;
          this.op_iv([, id, ...pending]);
          this.compositionChanged(el, field, "");
          break;
        }
        // No API ends a composition but leaving the field, where the input
        // method commits it (`compositionend`): the field takes the focus
        // back at once, and the app hears neither.
        field._refocusing = true;
        try {
          field.blur();
          field.focus();
        } finally {
          field._refocusing = false;
        }
        break;
      }
      case "scrollTo":
        if (!el) break;
        // A textarea's text (a built-in bar's drags).
        if (el._field) {
          const field = el._field;
          field.scrollTo({ top: args[1], behavior: args[2] ? "smooth" : "instant" });
          // Moving until its `scrollend`, or its time without one (a
          // browser without the event): a later scroll takes the time on.
          field._smoothUntil = args[2] ? performance.now() + SCROLL_MS + 200 : 0;
          if (args[2] && !field._smoothEnds) {
            field._smoothEnds = true;
            field.addEventListener("scrollend", () => { field._smoothUntil = 0; });
          }
          break;
        }
        this.scrollCommand(el, args[0], args[1], args[2]);
        break;
      case "scrollToEnd": {
        if (!el) break;
        const [x, y] = el._horizontal ? [el.scrollWidth, 0] : [0, el.scrollHeight];
        this.scrollCommand(el, x, y, args[0]);
        break;
      }
      case "zoomTo": if (el) this.zoomCommand(el, ...args); break;
      case "setResponder":
        this.responderBlocks = !!args[0];
        if (this.responderBlocks) this.blockPans(el);
        break;
      case "clearResponder": this.responderBlocks = false; break;
      case "dialog":
        this.dialog(args[0], args[1], args[2], args[3], args[4] ?? [], args[5] ?? true, args[6] ?? false,
          args[7] ?? null, args[8] ?? null, args[9] ?? false, args[10] ?? false);
        break;
      case "closeDialog": this.closeDialog(args[0]); break;
      case "reload": {
        const frame = el?._frameEl;
        if (!frame) break;
        // The frame is another origin: it is loaded again rather than told to.
        if (frame.hasAttribute("srcdoc")) frame.srcdoc = frame.srcdoc;
        else if (frame.getAttribute("src")) frame.src = frame.getAttribute("src");
        this.webNavigation(el, "onLoadStart", true);
        break;
      }
      case "postMessage": el?._frameEl?.contentWindow?.postMessage(args[0], "*"); break;
      case "pluginMessage":
        if (el?._plugin) {
          if (this.isPluginAttached(el)) this.reconcilePlugin(el);
          el._plugin.bridge?.deliverMessage(args[0]);
        }
        break;
      case "pluginBinary": {
        const bytes = this.takePluginBinary(args[0]);
        if (el?._plugin) {
          if (this.isPluginAttached(el)) this.reconcilePlugin(el);
          el._plugin.bridge?.deliverBinary(bytes);
        }
        break;
      }
      case "injectJavaScript":
      case "goBack":
      case "goForward":
        if (el?._port) el._port.postMessage(name === "injectJavaScript" ? { eval: args[0] } : { go: name === "goBack" ? -1 : 1 });
        else if (el?._frameEl && !el._noBridgeWarned) {
          el._noBridgeWarned = true;
          console.warn(`[nsh] web view: ${name} only reaches HTML sources (a page of another site is the browser's own)`);
        }
        break;
      case "seek": {
        const video = el?._video;
        if (!video) break;
        this.cancelFrameCapture(el, "video seeked before frame capture completed");
        const ended = video.ended;
        video.currentTime = args[0];
        // The browser paused it at its end: one the app has not paused
        // plays on from where it was sought, as on the other platforms.
        if (ended && el._paused === false && !video.loop) this.playVideo(el, video);
        break;
      }
      case "captureFrame": {
        const request = String(args[0] ?? "");
        const targetTime = typeof args[1] === "number" && Number.isFinite(args[1]) ? Math.max(0, args[1]) : null;
        const video = el?._video;
        if (!video) {
          this.event(id, "onFrameCapture", { request, error: "video player is not ready" });
          break;
        }
        const drawNow = () => {
          const width = video.videoWidth || 0;
          const height = video.videoHeight || 0;
          if (width <= 0 || height <= 0) {
            this.event(id, "onFrameCapture", { request, error: "no decoded video frame available yet" });
            return;
          }
          try {
            const canvas = document.createElement("canvas");
            canvas.width = width;
            canvas.height = height;
            const ctx = canvas.getContext("2d");
            if (!ctx) {
              this.event(id, "onFrameCapture", { request, error: "2D canvas context unavailable" });
              return;
            }
            ctx.drawImage(video, 0, 0, width, height);
            const uri = canvas.toDataURL("image/png");
            this.event(id, "onFrameCapture", { request, uri, width, height });
          } catch (err) {
            this.event(id, "onFrameCapture", { request, error: err instanceof Error ? err.message : String(err) });
          }
        };
        const needsSeek = targetTime !== null
          && (Boolean(video.seeking) || Boolean(el._frameCapture) || Math.abs((video.currentTime || 0) - targetTime) > 0.05);
        if (needsSeek) {
          this.cancelFrameCapture(el, "superseded by a newer captureFrame request");
          const capture = { request, cleanup() {} };
          const finish = (cb) => {
            if (el._frameCapture !== capture) return;
            el._frameCapture = null;
            capture.cleanup();
            cb();
          };
          const onSeeked = () => finish(drawNow);
          const onFailed = () => finish(() => {
            this.event(id, "onFrameCapture", { request, error: "failed to seek video for frame capture" });
          });
          capture.cleanup = () => {
            video.removeEventListener("seeked", onSeeked);
            video.removeEventListener("error", onFailed);
            video.removeEventListener("abort", onFailed);
            video.removeEventListener("emptied", onFailed);
          };
          capture.cancel = (error) => {
            if (el._frameCapture !== capture) return;
            el._frameCapture = null;
            capture.cleanup();
            if (error) this.event(id, "onFrameCapture", { request, error });
          };
          el._frameCapture = capture;
          video.addEventListener("seeked", onSeeked);
          video.addEventListener("error", onFailed);
          video.addEventListener("abort", onFailed);
          video.addEventListener("emptied", onFailed);
          try {
            video.currentTime = targetTime;
          } catch (err) {
            capture.cancel(err instanceof Error ? err.message : String(err));
          }
        } else {
          drawNow();
        }
        break;
      }
      case "notificationPermission": this.notificationPermission(args[0], args[1]); break;
      case "showNotification": this.showNotification(...args); break;
      case "closeNotification": this.notifications?.get(args[0])?.close(); break;
      case "closeAllNotifications":
        for (const notification of this.notifications?.values() ?? []) notification.close();
        this.notifications?.clear();
        break;
      case "mediaSessionMetadata": this.setMediaSessionMetadata(args[0], args[1], args[2]); break;
      case "mediaSessionPlaybackState": this.setMediaSessionPlaybackState(args[0]); break;
      case "mediaSessionActions": this.setMediaSessionActions(args[0], args[1], args[2]); break;
      case "audioLoad": this.audioLoad(args[0], () => this.audioBytesFromBase64(args[1]), args[3]); break;
      case "audioLoadUrl": this.audioLoad(args[0], () => this.audioFetch(args[1], args[2]), args[3]); break;
      case "audioPlay": this.audioPlay(args[0], args[1], args[2]); break;
      case "audioStop": this.audioStop(args[0]); break;
      case "audioUnload": this.audioUnload(args[0]); break;
      case "playerOpen": this.playerOpen(args[0], args[1], { volume: args[2], rate: args[3], loop: args[4] }); break;
      case "playerPreload": this.playerPreload(args[0]); break;
      case "playerResume": this.playerResume(args[0]); break;
      case "playerPause": this.playerPause(args[0]); break;
      case "playerSeek": this.playerSeek(args[0], args[1]); break;
      case "playerSet": this.playerSet(args[0], { volume: args[1], rate: args[2], loop: args[3] }); break;
      case "playerClose": this.playerClose(args[0]); break;
      case "setBadge": this.setBadge(args[0]); break;
      case "openUrl": this.event(ROOT_ID, "onOpenUrl", { id: args[0], opened: this.openUrl(args[1]) }); break;
      case "setClipboard": this.writeClipboard(args[0], undefined, (written) => this.event(ROOT_ID, "onClipboardWrite", { written })); break;
      case "setClipboardItem": this.writeClipboard(args[0], args[1] ?? undefined, (written) => this.event(ROOT_ID, "onClipboardWrite", { written })); break;
      case "readClipboard": this.readClipboard(args[0], args[1]); break;
      case "setClipboardImage": this.writeClipboardImage(args[0]); break;
      case "readClipboardImage": this.readClipboardImage(args[0], args[1]); break;
      // Pages see no local paths: never any files.
      case "readClipboardFiles": this.event(ROOT_ID, "onClipboard", { id: args[0], has: false, files: "" }); break;
      case "pickScreenColor": this.pickScreenColor(args[0]); break;
      case "renderCanvas": this.renderCanvas(...args); break;
      case "pickImages": this.pickImages(args[0], args[1], args[2], args[3], args[4]); break;
      case "pickFiles": this.pickFiles(args[0], args[1], args[2], args[3]); break;
      case "hostCall": this.hostCall(args[0], args[1], args[2]); break;
      case "hostPost": this.hostPost(args[0], args[1]); break;
      // `ref.command(name, args)` of a registered native component.
      case "native": {
        try {
          el?._component?.command?.(args[0], args[1]);
        } catch (error) {
          this.componentFailed(args[0], error);
        }
        break;
      }
      case "imageInfo": this.imageInfo(args[0], args[1]); break;
      case "back": if (!this.defaultBack() && this.backAsked) this.backUntaken = true; break;
      case "setAppUrl": this.setPageUrl(args[0]); break;
      case "pushAppUrl": this.setPageUrl(args[0], true); break;
      case "quitOnRequest": this.askBeforeLeaving(!args[0]); break;
      // The app's `quit()`: its answer while it is asked about leaving the
      // page (the page may go); a page cannot close its own tab, so at
      // other times the page stays as it is.
      case "quit": if (this.quitAsked) this.quitAsked.granted = true; break;
      case "setTitle": this.setWindowTitle(args[0]); break;
      case "exitApp": {
        const app = this.app;
        // Finish the current engine call before releasing its surface.
        queueMicrotask(() => { if (this.app === app) this.reset(); });
        break;
      }
      case "announce":
        this.announce(args[0]);
        break;
      case "a11yFocus":
        if (!el) break;
        // An input: its field, as `focus` gives it.
        if (el._field) {
          el._field.focus();
          break;
        }
        // A page moves a screen reader only with the keyboard focus: a
        // field the user is typing in keeps it, and the view is read out
        // instead, as the screen reader would read it there.
        if (this.typing(el)) {
          const text = (el.getAttribute("aria-label") || el.textContent || "").trim();
          if (text) this.announce(text);
          break;
        }
        if (!el.hasAttribute("tabindex") || el.tabIndex < 0) {
          el.tabIndex = -1;
          el._a11yFocus = true;
        }
        el.focus({ preventScroll: true });
        break;
      default: break;
    }
  }



  /** Whether leaving the page (closing its tab, reloading, going to
   * another site) asks the app first: on while the app listens to quit
   * requests (`quitOnRequest` false). A `beforeunload` listener can keep a
   * page out of the back / forward cache in some browsers, so it is there
   * only while it is needed. */
  askBeforeLeaving(ask) {
    if (typeof window === "undefined" || !ask === !this.leaveGuard) return;
    if (ask) {
      this.leaveGuard = (event) => {
        if (this.deliverQuitRequest()) return;
        event.preventDefault();
        // Browsers before `preventDefault` was enough.
        event.returnValue = "";
      };
      window.addEventListener("beforeunload", this.leaveGuard);
    } else {
      window.removeEventListener("beforeunload", this.leaveGuard);
      this.leaveGuard = null;
    }
  }

  /** The user is leaving the page: the app hears the quit request as the
   * desktops' quit key reports it, its listeners running before this
   * returns. Whether the app quit meanwhile: the page then leaves without
   * asking. Otherwise the browser asks the user, and what the listeners
   * started (their own question, a save) is on the page should the user
   * stay. A request the engine cannot take now (it is running: the page
   * left from inside an engine call) or that fails leaves the question to
   * the browser. This only decides: `beforeunload` comes before the
   * browser commits to leaving, and the page may still stay (the user
   * cancels another listener's question, the navigation is a download),
   * so the app's quit listeners start only once the page is really gone
   * (`watchPageEnd`). */
  deliverQuitRequest() {
    if (this.depth > 0 || this.trapped) return false;
    const asked = { granted: false };
    this.quitAsked = asked;
    try {
      this.call((w) => w.nsh_quit_request());
    } catch (err) {
      console.error("[nsh]", err);
      return false;
    } finally {
      this.quitAsked = null;
    }
    return asked.granted;
  }

  /** While an app runs: the page being discarded ends it, as the process
   * ending ends a desktop app, whichever way the user left (the app let
   * the page go, the user chose to leave in the browser's question,
   * nothing listened to quit requests). Its quit listeners start then,
   * once (`nsh_quit`): what they do synchronously completes, work they
   * await runs for as long as the page remains. A `pagehide` that keeps
   * the page in the back / forward cache (`persisted`) ends nothing: the
   * app runs on when the page comes back. A `pagehide` listener keeps no
   * page out of that cache. */
  watchPageEnd(watch) {
    if (typeof window === "undefined" || !watch === !this.pageEnd) return;
    if (watch) {
      this.pageEnd = (event) => {
        if (event.persisted) return;
        this.watchPageEnd(false);
        this.call((w) => w.nsh_quit());
      };
      window.addEventListener("pagehide", this.pageEnd);
    } else {
      window.removeEventListener("pagehide", this.pageEnd);
      this.pageEnd = null;
    }
  }

  /** Has screen readers read `text` (`announce`), through the live region. */
  announce(text) {
    // Cleared first: the same text again is announced again.
    this.live.textContent = "";
    clearTimeout(this.liveClear);
    if (this.announcements) {
      this.announcements.push(text);
      return;
    }
    this.announcements = [text];
    setTimeout(() => {
      this.live.textContent = this.announcements.join("\n");
      this.announcements = null;
      this.liveClear = setTimeout(() => (this.live.textContent = ""), ANNOUNCE_CLEAR);
    }, 50);
  }

  /** Whether the keyboard focus is in a text field, other than `el`, that
   * the user may be typing in (`setAccessibilityFocus` leaves it there). */
  typing(el) {
    const a = document.activeElement;
    if (!a || a === el || !a.isConnected || a.closest?.("[inert]")) return false;
    if (a.isContentEditable) return true;
    if (a.tagName === "TEXTAREA") return true;
    return a.tagName === "INPUT" && !/^(button|checkbox|color|file|hidden|image|radio|range|reset|submit)$/.test(a.type);
  }

  /**
   * `Clipboard.writeText` / `write`: `text`, and `html` when given as
   * `text/html` beside it (one item, as a browser copies a selection).
   * Within the user's gesture (a key or a press whose batch is applied
   * while its event runs, as a RichEditor's copy is) a copy command whose
   * event takes the types, as ProseMirror copies: synchronous, with no
   * permission or secure context. Else the async Clipboard API (a secure
   * context; some browsers want a gesture), then a copy command over a
   * selected offscreen text area.
   */
  writeClipboard(text, html, done = () => {}) {
    if (navigator.userActivation?.isActive !== false && this.copyCommand(text, html)) return done(true);
    const copy = () => {
      const focused = document.activeElement;
      const area = document.createElement("textarea");
      area.value = text;
      area.className = "nsh-offscreen";
      document.body.append(area);
      // Safari copies only a selection.
      area.select();
      const written = this.copyCommand(text, html);
      area.remove();
      // The selection took the focus from the field that had it (a
      // RichEditor's input).
      if (focused && focused !== document.body && focused.isConnected) focused.focus({ preventScroll: true });
      done(written);
    };
    if (html !== undefined && navigator.clipboard?.write && typeof ClipboardItem === "function") {
      const item = new ClipboardItem({
        "text/plain": new Blob([text], { type: "text/plain" }),
        "text/html": new Blob([html], { type: "text/html" }),
      });
      navigator.clipboard.write([item]).then(() => done(true), copy);
    } else if (html === undefined && navigator.clipboard?.writeText) {
      navigator.clipboard.writeText(text).then(() => done(true), copy);
    } else {
      copy();
    }
  }

  /** A copy command whose `copy` event puts `text`, and `html` when
   * given, on the clipboard; whether it did. Cancelling `beforecopy` lets
   * Blink and WebKit copy with nothing selected. */
  copyCommand(text, html) {
    const doc = globalThis.document;
    if (typeof doc?.execCommand !== "function") return false;
    let done = false;
    const enable = (event) => event.preventDefault();
    const fill = (event) => {
      if (!event.clipboardData) return;
      event.clipboardData.setData("text/plain", text);
      if (html !== undefined) event.clipboardData.setData("text/html", html);
      event.preventDefault();
      // Not the copy of selected text (`copyText`) as well.
      event.stopImmediatePropagation();
      done = true;
    };
    doc.addEventListener("beforecopy", enable, true);
    doc.addEventListener("copy", fill, true);
    try {
      doc.execCommand("copy");
    } catch {
      // Refused: the caller tries the next way.
    } finally {
      doc.removeEventListener("beforecopy", enable, true);
      doc.removeEventListener("copy", fill, true);
    }
    return done;
  }

  /**
   * `Clipboard.readText` / `hasText`: browsers only tell by reading,
   * which may ask the user (Chromium asks once per site; Safari and Firefox
   * show a paste button), and fails in an insecure context. `hasText`
   * reads too: there is no way to ask without reading.
   */
  // `pickScreenColor`: the browser's eyedropper (`EyeDropper`, which the
  // environment's `screenColor` reports). The color packed as 0xRRGGBBAA;
  // none when the user pressed Escape.
  async pickScreenColor(request) {
    const app = this.app;
    let color;
    try {
      const { sRGBHex } = await new EyeDropper().open();
      color = parseInt(sRGBHex.slice(1, 7), 16) * 256 + 255;
    } catch {}
    if (app === this.app) {
      this.event(ROOT_ID, "onScreenColor", color === undefined ? { id: request } : { id: request, color });
    }
  }

  // Audio (`Sound`, `AudioPlayer`) -----------------------------------------
  //
  // One `AudioContext` per runtime (an NSH engine: `reset` disposes it):
  // sounds are decoded into `AudioBuffer`s at load and played by an
  // `AudioBufferSourceNode` (+ a `GainNode`) per play; players are
  // `HTMLAudioElement`s. Browsers keep a context suspended and refuse
  // `play()` until the page's first user gesture: a sound played before it is
  // silence, a player's `play()` is `Failed { not-allowed }`.

  audioEvent(id, event, fields) {
    this.event(ROOT_ID, "onAudio", { id, event, ...fields });
  }

  audioState() {
    return (this.audio ??= { ctx: null, sounds: new Map(), voices: [], players: new Map(), unlock: null });
  }

  /** The context, made on first use; resumed by the page's gestures. */
  audioContext() {
    const audio = this.audioState();
    if (audio.ctx) return audio.ctx;
    const Context = window.AudioContext ?? window.webkitAudioContext;
    if (typeof Context !== "function") return null;
    const ctx = (audio.ctx = new Context());
    const types = ["pointerdown", "keydown", "touchend", "click"];
    const unlock = () => {
      ctx.resume?.().then?.(() => {
        if (ctx.state === "running") release();
      }, () => {});
    };
    const release = () => {
      for (const type of types) window.removeEventListener(type, unlock, { capture: true });
      audio.unlock = null;
    };
    const listen = () => {
      for (const type of types) window.addEventListener(type, unlock, { capture: true, passive: true });
      audio.unlock = release;
    };
    listen();
    // Safari interrupts a running context for a call, Siri or a locked screen,
    // and does not always resume it: the next gesture does.
    ctx.addEventListener("statechange", () => {
      if (ctx.state !== "running" && ctx.state !== "closed" && this.audio === audio) listen();
    });
    return ctx;
  }

  audioBytesFromBase64(text) {
    const binary = atob(text);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes.buffer;
  }

  /** The bytes at `url` (`asset:/` or http(s)); past `maxBytes` is a quota error. */
  async audioFetch(url, maxBytes) {
    let response;
    try {
      response = await fetch(this.asset(url));
    } catch (err) {
      throw { code: "network", message: String(err?.message ?? err) };
    }
    if (!response.ok) throw { code: "network", message: `HTTP ${response.status}` };
    const length = Number(response.headers.get("content-length"));
    if (length > maxBytes) throw { code: "quota-exceeded", message: `${length} bytes (at most ${maxBytes})` };
    let bytes;
    try {
      bytes = await response.arrayBuffer();
    } catch (err) {
      throw { code: "network", message: String(err?.message ?? err) };
    }
    if (bytes.byteLength > maxBytes) {
      throw { code: "quota-exceeded", message: `${bytes.byteLength} bytes (at most ${maxBytes})` };
    }
    return bytes;
  }

  /** `AudioCommand::Load` / `LoadUrl`: decode what `source()` gives. */
  async audioLoad(id, source, maxDuration) {
    const audio = this.audioState();
    const entry = { buffer: null, voices: new Set() };
    audio.sounds.get(id)?.voices.forEach((voice) => this.audioEndVoice(voice));
    audio.sounds.set(id, entry);
    const fail = (error) => {
      if (audio.sounds.get(id) !== entry) return;
      audio.sounds.delete(id);
      this.audioEvent(id, "failed", { error: error?.code ?? "decode", message: String(error?.message ?? error ?? "") });
    };
    try {
      const ctx = this.audioContext();
      if (!ctx) return fail({ code: "unavailable", message: "no Web Audio" });
      const bytes = await source();
      if (audio.sounds.get(id) !== entry) return;
      let buffer;
      try {
        buffer = await ctx.decodeAudioData(bytes);
      } catch (err) {
        return fail({ code: "decode", message: String(err?.message ?? err ?? "undecodable audio") });
      }
      if (audio.sounds.get(id) !== entry) return;
      const truncated = buffer.duration > maxDuration;
      if (truncated) {
        // Only `maxDuration` of it is kept, as on the other platforms.
        const frames = Math.max(1, Math.floor(maxDuration * buffer.sampleRate));
        const short = ctx.createBuffer(buffer.numberOfChannels, frames, buffer.sampleRate);
        for (let c = 0; c < buffer.numberOfChannels; c++) {
          short.copyToChannel(buffer.getChannelData(c).subarray(0, frames), c);
        }
        buffer = short;
      }
      entry.buffer = buffer;
      this.audioEvent(id, "loaded", {
        duration: buffer.duration,
        bytes: buffer.length * buffer.numberOfChannels * 4,
        truncated,
      });
    } catch (err) {
      fail(err);
    }
  }

  audioEndVoice(voice) {
    const audio = this.audioState();
    audio.voices = audio.voices.filter((v) => v !== voice);
    voice.sound.voices.delete(voice);
    voice.src.onended = null;
    try { voice.src.stop(); } catch { /* not started or already stopped */ }
    try { voice.src.disconnect(); voice.gain.disconnect(); } catch { /* already */ }
  }

  audioPlay(id, volume, rate) {
    const audio = this.audioState();
    const sound = audio.sounds.get(id);
    const ctx = audio.ctx;
    // Before the first gesture the context is suspended: silence, not a sound
    // that starts late.
    if (!sound?.buffer || !ctx || ctx.state !== "running") return;
    // At most 32 voices at once: the oldest stops.
    while (audio.voices.length >= 32) this.audioEndVoice(audio.voices[0]);
    const src = ctx.createBufferSource();
    src.buffer = sound.buffer;
    src.playbackRate.value = rate;
    const gain = ctx.createGain();
    gain.gain.value = volume;
    src.connect(gain).connect(ctx.destination);
    const voice = { src, gain, sound };
    src.onended = () => this.audioEndVoice(voice);
    audio.voices.push(voice);
    sound.voices.add(voice);
    src.start();
  }

  audioStop(id) {
    this.audioState().sounds.get(id)?.voices.forEach((voice) => this.audioEndVoice(voice));
  }

  audioUnload(id) {
    const audio = this.audioState();
    this.audioStop(id);
    audio.sounds.delete(id);
  }

  playerOpen(id, src, settings) {
    const audio = this.audioState();
    audio.players.get(id) && this.playerClose(id);
    audio.players.set(id, { id, src, settings, el: null, failed: false, buffering: false, stopped: false, timer: 0, closed: false });
  }

  playerEmit(player, event, fields) {
    if (!player.closed) this.audioEvent(player.id, event, fields);
  }

  playerDuration(el) {
    return Number.isFinite(el.duration) ? el.duration : undefined;
  }

  playerProgress(player) {
    const el = player.el;
    if (!el) return;
    this.playerEmit(player, "progress", { position: el.currentTime, duration: this.playerDuration(el) });
  }

  playerStopTimer(player) {
    clearInterval(player.timer);
    player.timer = 0;
  }

  playerFail(player, error, message) {
    this.playerStopTimer(player);
    player.failed = true;
    this.playerEmit(player, "failed", { error, message });
  }

  /** The element of `player`, made (and loading) on first need. */
  playerElement(player) {
    if (player.el) return player.el;
    const el = (player.el = new Audio());
    el.preload = "auto";
    this.playerApply(player);
    const buffer = (on) => {
      if (player.buffering === on) return;
      player.buffering = on;
      this.playerEmit(player, "buffer", { buffering: on });
    };
    el.addEventListener("loadedmetadata", () =>
      this.playerEmit(player, "load", { duration: this.playerDuration(el) }));
    el.addEventListener("playing", () => {
      buffer(false);
      this.playerStopTimer(player);
      player.timer = setInterval(() => this.playerProgress(player), 250);
      // Media keys, headsets and lock screens can resume the element too.
      if (player.stopped) this.playerEmit(player, "playing");
      player.stopped = false;
    });
    el.addEventListener("waiting", () => buffer(true));
    el.addEventListener("canplay", () => buffer(false));
    el.addEventListener("pause", () => {
      this.playerStopTimer(player);
      player.stopped = true;
      // The end pauses the element too: `ended` is what that reports.
      if (el.ended) return;
      this.playerProgress(player);
      this.playerEmit(player, "paused");
    });
    el.addEventListener("ended", () => {
      this.playerStopTimer(player);
      player.stopped = true;
      this.playerProgress(player);
      this.playerEmit(player, "ended");
    });
    el.addEventListener("error", () => {
      if (!el.getAttribute("src")) return;
      const http = /^https?:/i.test(player.src);
      this.playerFail(player, http ? "network" : "decode", el.error?.message || `media error ${el.error?.code}`);
    });
    el.src = this.asset(player.src);
    return el;
  }

  playerApply(player) {
    const el = player.el;
    if (!el) return;
    el.volume = Math.min(1, Math.max(0, player.settings.volume));
    // Loading a source resets the rate to the default one.
    el.defaultPlaybackRate = player.settings.rate;
    el.playbackRate = player.settings.rate;
    el.loop = Boolean(player.settings.loop);
  }

  playerPreload(id) {
    const player = this.audioState().players.get(id);
    if (player) this.playerElement(player);
  }

  playerResume(id) {
    const player = this.audioState().players.get(id);
    if (!player) return;
    // After a failure, play again from a fresh load.
    if (player.failed && player.el) {
      player.failed = false;
      player.el.removeAttribute("src");
      player.el.load();
      player.el.src = this.asset(player.src);
    }
    player.failed = false;
    const el = this.playerElement(player);
    if (el.ended) el.currentTime = 0;
    player.stopped = false;
    el.play().then(() => {
      this.playerEmit(player, "playing");
    }, (err) => {
      // A `pause()` or a new load interrupts a pending `play()`: not a failure.
      if (err?.name === "AbortError") return;
      // A failed load sets the element's `error`: its `error` event reports it.
      if (el.error) return;
      this.playerFail(
        player,
        err?.name === "NotAllowedError" ? "not-allowed" : err?.name === "NotSupportedError" ? "not-supported" : "failed",
        String(err?.message ?? err),
      );
    });
  }

  playerPause(id) {
    const player = this.audioState().players.get(id);
    if (!player) return;
    if (!player.el || player.el.paused) this.playerEmit(player, "paused");
    else player.el.pause();
  }

  playerSeek(id, position) {
    const player = this.audioState().players.get(id);
    if (!player) return;
    const el = this.playerElement(player);
    const duration = this.playerDuration(el);
    el.currentTime = duration === undefined ? position : Math.min(position, duration);
    this.playerProgress(player);
  }

  playerSet(id, settings) {
    const player = this.audioState().players.get(id);
    if (!player) return;
    player.settings = settings;
    this.playerApply(player);
  }

  playerClose(id) {
    const audio = this.audioState();
    const player = audio.players.get(id);
    if (!player) return;
    player.closed = true;
    this.playerStopTimer(player);
    audio.players.delete(id);
    const el = player.el;
    if (el) {
      el.pause();
      el.removeAttribute("src");
      el.load();
      player.el = null;
    }
  }

  /** Frees everything the audio of the engine that ran held (`reset`). */
  audioDispose() {
    const audio = this.audio;
    if (!audio) return;
    for (const id of [...audio.players.keys()]) this.playerClose(id);
    for (const voice of [...audio.voices]) this.audioEndVoice(voice);
    audio.sounds.clear();
    audio.unlock?.();
    audio.ctx?.close?.().catch?.(() => {});
    this.audio = null;
  }

  // `Notifications.permission` / `requestPermission`: `Notification`'s own
  // values. A browser refuses a prompt the user did not cause by answering
  // `default` or `denied`.
  async notificationPermission(request, ask) {
    const app = this.app;
    let permission = window.Notification.permission;
    if (ask && permission === "default") {
      try {
        permission = await window.Notification.requestPermission();
      } catch (err) {
        console.warn(`[nsh] notifications: ${err}`);
      }
    }
    if (app === this.app) this.event(ROOT_ID, "onNotification", { id: request, permission });
  }

  // `Notifications.show`: replaces the one of the same id (`tag`). Android's
  // browsers have the class but throw: only a service worker shows there.
  // The browser loads the `icon` itself, and shows the notification without
  // one that does not load.
  showNotification(request, id, title, body, silent, icon) {
    const app = this.app;
    let shown = false;
    if (window.Notification.permission === "granted") {
      try {
        const url = icon ? this.asset(icon) : "";
        const notification = new window.Notification(title, { body, tag: id, silent, ...(url && { icon: url }) });
        if (url.startsWith("blob:")) this.holdIcon(notification, url);
        notification.onclick = () => {
          window.focus();
          notification.close();
          if (app === this.app) this.event(ROOT_ID, "onNotification", { pressed: id });
        };
        (this.notifications ??= new Map()).set(id, notification);
        shown = true;
      } catch (err) {
        console.warn(`[nsh] notifications: ${err}`);
      }
    }
    this.event(ROOT_ID, "onNotification", { id: request, shown });
  }

  // Keeps the in-memory image at `url` for `notification`, which the browser
  // loads after `showNotification` returned: the core lets go of it at once.
  holdIcon(notification, url) {
    const icons = (this.notificationIcons ??= new Map()).set(notification, url);
    notification.onshow = notification.onerror = notification.onclose = () => {
      if (!icons.delete(notification)) return;
      if (![...this.inlineImages.values()].includes(url)) this.forgetInlineUrl(url);
    };
  }

  // `Notifications.setBadge`: an installed web app's icon, where browsers
  // have the Badging API.
  setBadge(count) {
    const set = count > 0 ? navigator.setAppBadge?.(count) : navigator.clearAppBadge?.();
    set?.catch?.((err) => console.warn(`[nsh] setBadge: ${err}`));
  }

  // `MediaSession` (`navigator.mediaSession`): metadata, playbackState and
  // transport action handlers (`play`, `pause`, `stop`).
  setMediaSessionMetadata(title, artist, album) {
    if (!this.mediaSession || !navigator?.mediaSession) return;
    this.mediaSessionDirty = true;
    try {
      if (title == null) {
        navigator.mediaSession.metadata = null;
        return;
      }
      const init = { title };
      if (artist != null) init.artist = artist;
      if (album != null) init.album = album;
      navigator.mediaSession.metadata = typeof MediaMetadata === "function"
        ? new MediaMetadata(init)
        : init;
    } catch (err) {
      console.warn(`[nsh] mediaSession: ${err}`);
    }
  }

  setMediaSessionPlaybackState(state) {
    if (!this.mediaSession || !navigator?.mediaSession) return;
    this.mediaSessionDirty = true;
    try {
      navigator.mediaSession.playbackState = state;
    } catch (err) {
      console.warn(`[nsh] mediaSession: ${err}`);
    }
  }

  setMediaSessionActions(play, pause, stop) {
    if (!this.mediaSession || !navigator?.mediaSession) return;
    this.mediaSessionDirty = true;
    const app = this.app;
    for (const [action, enabled] of [["play", play], ["pause", pause], ["stop", stop]]) {
      try {
        navigator.mediaSession.setActionHandler(
          action,
          enabled ? () => { if (app === this.app) this.event(ROOT_ID, "onMediaSession", { action }); } : null,
        );
      } catch {
        // Browsers throw TypeError for an action they do not support.
      }
    }
  }

  mediaSessionDispose() {
    if (!this.mediaSessionDirty) return;
    this.mediaSessionDirty = false;
    if (typeof navigator === "undefined" || !navigator?.mediaSession) return;
    try { navigator.mediaSession.metadata = null; } catch {}
    try { navigator.mediaSession.playbackState = "none"; } catch {}
    for (const action of ["play", "pause", "stop"]) {
      try { navigator.mediaSession.setActionHandler(action, null); } catch {}
    }
  }

  // `openUrl` (the URL passed nsh_core::open_url's check): a web page in a
  // new tab, another scheme (mailto:, tel:, ...) through the browser's
  // handler. Whether the browser let it open (a blocked pop-up is false).
  openUrl(url) {
    let opened = null;
    try {
      opened = window.open(url, "_blank");
    } catch (err) {
      console.warn(`[nsh] openUrl: ${err}`);
    }
    // The page opened knows nothing of this one.
    if (opened) {
      try { opened.opener = null; } catch {}
    }
    return !!opened;
  }

  async readClipboard(request, hasOnly) {
    const app = this.app;
    let text = "";
    try {
      text = (await navigator.clipboard?.readText()) ?? "";
    } catch {
      // Denied, or no clipboard access (an insecure context).
    }
    const payload = { id: request, has: text.length > 0 };
    if (!hasOnly && text) payload.text = text;
    if (app === this.app) this.event(ROOT_ID, "onClipboard", payload);
  }

  /**
   * `Clipboard.writeImage`: a `data:` URI's image as a clipboard item.
   * Browsers write images as PNG only, so another format is decoded and
   * encoded again. The write starts before that, with the PNG to come:
   * Safari only writes within the user's gesture, which an `await` loses.
   * The PNG holds a GIF's first frame only, so another format also goes on
   * as it is, as browsers' own Copy Image does: an `<img>` of it as HTML,
   * which pastes give the app, and in Chromium a `web ` format, which
   * `readClipboardImage` prefers.
   */
  writeClipboardImage(uri) {
    // Decoded here: the CSP of a page whose app restricts `network` keeps `fetch` from `data:` URIs.
    const base64 = /^data:([^;,]*);base64,/.exec(uri);
    const original = base64
      ? Promise.resolve().then(() => new Blob([this.audioBytesFromBase64(uri.slice(base64[0].length))], { type: base64[1] }))
      : fetch(uri).then((response) => response.blob());
    const png = (async () => {
      const blob = await original;
      if (blob.type === "image/png") return blob;
      const bitmap = await createImageBitmap(blob, { imageOrientation: "from-image" });
      try {
        const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
        canvas.getContext("2d").drawImage(bitmap, 0, 0);
        return await canvas.convertToBlob({ type: "image/png" });
      } finally {
        bitmap.close();
      }
    })();
    const fail = (err) => console.warn(`[nsh] Clipboard.writeImage: ${err?.message ?? err}`);
    // Handled by the write; this keeps it from reporting twice when the write never starts.
    png.catch(() => {});
    try {
      const data = { "image/png": png };
      // The types go in now, before the image has loaded: `data:` URIs say theirs.
      const type = base64?.[1] ?? "";
      if (type !== "image/png") {
        const src = uri.replace(/&/g, "&amp;").replace(/"/g, "&quot;");
        data["text/html"] = new Blob([`<img src="${src}">`], { type: "text/html" });
        if (type && ClipboardItem.supports?.(`web ${type}`)) data[`web ${type}`] = original;
      }
      return navigator.clipboard.write([new ClipboardItem(data)]).catch(fail);
    } catch (err) {
      // No clipboard (an insecure context) or no `ClipboardItem`.
      fail(err);
      return Promise.resolve();
    }
  }

  /**
   * `Picker.pickImages`: a file input of images. Files are read as they are,
   * unless one is larger than `maxDimension` (or a JPEG with a `quality`):
   * then it is drawn upright at the size that fits and encoded again (a PNG
   * stays a PNG), as `nsh_core::picker` says. A cancelled input sends none.
   */
  pickImages(request, limit, maxDimension, quality, current) {
    const app = this.app;
    const input = document.createElement("input");
    input.type = "file";
    input.accept = current ? "image/*" : "image/jpeg,image/png,image/gif,image/webp";
    input.multiple = limit > 1;
    input.style.display = "none";
    let answered = false;
    const answer = async (files) => {
      if (answered) return;
      answered = true;
      input.remove();
      const picked = [];
      for (const file of files.slice(0, limit)) {
        try {
          picked.push(await this.preparePicked(file, maxDimension, quality, current));
        } catch {
          // Unreadable: left out.
        }
      }
      if (app !== this.app) return;
      this.call((w) => {
        for (const p of picked) {
          this.withStrings([p.name, p.type], (np, nl, tp, tl) =>
            w.nsh_picked_file(np, nl, tp, tl, ...this.giveFile(p), p.width, p.height, p.lastModified));
        }
        return w.nsh_picked(request);
      });
    };
    input.addEventListener("change", () => answer([...(input.files ?? [])]));
    input.addEventListener("cancel", () => answer([]));
    this.root.append(input);
    input.click();
  }

  /**
   * `Picker.pickFiles`: a file input offering `accept` (empty: any file). The
   * bytes and names stay as they are; a file larger than `maxBytes` is not
   * read (its `size` tells first): it answers with its name and size only.
   * A cancelled input sends none.
   */
  pickFiles(request, limit, accept, maxBytes) {
    const app = this.app;
    const input = document.createElement("input");
    input.type = "file";
    if (accept) input.accept = accept;
    input.multiple = limit > 1;
    input.style.display = "none";
    let answered = false;
    const answer = async (files) => {
      if (answered) return;
      answered = true;
      input.remove();
      const picked = [];
      for (const file of files.slice(0, limit)) {
        if (file.size > maxBytes) {
          console.warn(`nsh: the picked ${file.name} is not read: larger than ${maxBytes} bytes`);
          picked.push({ name: file.name, type: file.type, bytes: null, size: file.size, lastModified: file.lastModified });
          continue;
        }
        try {
          picked.push({
            name: file.name,
            type: file.type,
            bytes: new Uint8Array(await file.arrayBuffer()),
            lastModified: file.lastModified,
          });
        } catch {
          // Unreadable: left out.
        }
      }
      if (app !== this.app) return;
      this.call((w) => {
        for (const p of picked) {
          if (p.bytes === null) {
            this.withStrings([p.name, p.type], (np, nl, tp, tl) =>
              w.nsh_picked_too_large(np, nl, tp, tl, p.size, p.lastModified));
          } else {
            this.withStrings([p.name, p.type], (np, nl, tp, tl) =>
              w.nsh_picked_file(np, nl, tp, tl, ...this.giveFile(p), 0, 0, p.lastModified));
          }
        }
        return w.nsh_picked(request);
      });
    };
    input.addEventListener("change", () => answer([...(input.files ?? [])]));
    input.addEventListener("cancel", () => answer([]));
    this.root.append(input);
    input.click();
  }

  /** Gives picked file `p`'s bytes to the engine (`give`) and lets them go
   * here: `[pointer, length]` for `nsh_picked_file`. */
  giveFile(p) {
    const bytes = p.bytes;
    p.bytes = null;
    return [this.give(bytes), bytes.length];
  }

  async preparePicked(file, maxDimension, quality, current) {
    const type = file.type.toLowerCase();
    let bitmap = null;
    try {
      bitmap = await createImageBitmap(file, { imageOrientation: "from-image" });
    } catch {
      // A format the browser does not decode: kept as it is.
    }
    const width = bitmap?.width ?? 0;
    const height = bitmap?.height ?? 0;
    const longer = Math.max(width, height);
    const scale = maxDimension > 0 && longer > maxDimension;
    const requality = quality >= 0 && type === "image/jpeg";
    // Follows `PickRequest::needs_encoding`: a foreign image becomes a JPEG in the compatible format.
    const convert = !current && !["image/jpeg", "image/png", "image/gif", "image/webp"].includes(type);
    const keep = { name: file.name, type, lastModified: file.lastModified, width, height };
    if (!bitmap || !(scale || requality || convert)) {
      bitmap?.close();
      return { ...keep, bytes: new Uint8Array(await file.arrayBuffer()) };
    }
    const factor = scale ? maxDimension / longer : 1;
    const w = Math.max(1, Math.round(width * factor));
    const h = Math.max(1, Math.round(height * factor));
    const canvas = new OffscreenCanvas(w, h);
    canvas.getContext("2d").drawImage(bitmap, 0, 0, w, h);
    bitmap.close();
    const png = type === "image/png" && scale;
    const out = await canvas.convertToBlob(png ? { type: "image/png" } : { type: "image/jpeg", quality: quality >= 0 ? quality : 0.9 });
    return { ...keep, type: out.type, width: w, height: h, bytes: new Uint8Array(await out.arrayBuffer()) };
  }

  /** `Clipboard.readImage` / `hasImage`: the first image item, as a `data:` URI with its size. */
  async readClipboardImage(request, hasOnly) {
    const app = this.app;
    const answer = (payload) => app === this.app && this.event(ROOT_ID, "onClipboard", { id: request, ...payload });
    let blob = null;
    try {
      for (const item of (await navigator.clipboard?.read()) ?? []) {
        // The original `writeClipboardImage` kept beside its PNG first.
        const type = item.types.find((t) => t.startsWith("web image/")) ?? item.types.find((t) => t.startsWith("image/"));
        if (type) {
          blob = await item.getType(type);
          if (type.startsWith("web ")) blob = new Blob([blob], { type: type.slice(4) });
          break;
        }
      }
    } catch {
      // Denied, or no clipboard access (an insecure context).
    }
    if (!blob || hasOnly) return answer({ has: !!blob });
    const uri = await blobDataURL(blob);
    if (!uri) return answer({ has: true });
    const img = new Image();
    img.onload = () => answer({ has: true, uri, width: img.naturalWidth, height: img.naturalHeight });
    img.onerror = () => answer({ has: true });
    img.src = uri;
  }

  /**
   * `nsh/host`'s `host.call`: `options.host.call(name, args)`, answered
   * with `onHost` `{ type: "reply" }` whatever happens (the app's call waits for the
   * reply): a missing host, a throw, a rejection or a result that is not
   * JSON answer `ok: false` with the error's message.
   */
  async hostCall(request, name, args) {
    // Answers for an app that was replaced meanwhile are dropped.
    const app = this.app;
    let reply;
    try {
      const host = this.options.host;
      if (typeof host?.call !== "function") throw new Error("this page has no host (createPlayer's `host`)");
      const value = (await host.call(name, args)) ?? null;
      reply = JSON.stringify({ type: "reply", id: request, ok: true, value });
    } catch (err) {
      reply = JSON.stringify({ type: "reply", id: request, ok: false, error: String(err?.message ?? err) });
    }
    if (app === this.app) this.eventJson(ROOT_ID, "onHost", reply);
  }

  /**
   * `nsh/host`'s `host.post`: `options.host.post(name, args)`, or its
   * `call(name, args)` when it has no `post`. Nothing goes back to the
   * app, so a throw, a rejection or a result is dropped.
   */
  hostPost(name, args) {
    const host = this.options.host;
    try {
      const done = typeof host?.post === "function" ? host.post(name, args) : host?.call?.(name, args);
      Promise.resolve(done).catch(() => {});
    } catch {}
  }

  /**
   * Sends `event` with `payload` to the app's `host.on(event)` listeners.
   * The payload is serialized here, so one that is not JSON throws to the
   * caller rather than inside a deferred engine call. Events sent before
   * the app runs wait for it (`begin`).
   */
  hostEvent(event, payload = null) {
    const json = JSON.stringify({ type: "event", event: String(event), payload: payload ?? null });
    if (this.started) this.eventJson(ROOT_ID, "onHost", json);
    else this.hostEvents?.push(json);
  }

  /** `Image.getSize` / `prefetch`: loads the image (the browser keeps it cached for the views that show it). */
  imageInfo(request, uri) {
    const img = new Image();
    // Answers for an app that was replaced meanwhile are dropped.
    const app = this.app;
    const answer = (payload) => app === this.app && this.event(ROOT_ID, "onImageInfo", { id: request, ...payload });
    img.onload = () => answer({ width: img.naturalWidth, height: img.naturalHeight });
    img.onerror = () => answer({ error: `failed to load ${uri}` });
    this.setImageSource(img, uri, this.asset(uri));
  }

  // Network -------------------------------------------------------------

  /** A browser operation returns its error without reentering the engine. */
  /** Executes app-private fs/promises requests using persistent browser OPFS. */
  filesystemStart(id, request, bytes) {
    const token = {};
    this.fileOperations.set(id, token);
    const active = () => this.fileOperations.get(id) === token;
    const error = (code, message = code) => Object.assign(new Error(message), { code });
    const parts = (path) => {
      const value = path.split("/").filter(Boolean);
      if (value.some(p => p === "." || p === ".." || p.includes("\\"))) throw error("EACCES");
      return value;
    };
    const execute = async () => {
      if (!navigator.storage?.getDirectory) throw error("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM", "This browser does not provide Origin Private File System storage");
      const origin = await navigator.storage.getDirectory();
      // Hashing makes arbitrary app IDs safe as a single OPFS directory name.
      const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(request.namespace));
      const namespace = Array.from(new Uint8Array(hash), b => b.toString(16).padStart(2, "0")).join("");
      const apps = await origin.getDirectoryHandle("nsh-files", {create:true});
      const root = await apps.getDirectoryHandle(namespace, {create:true});
      const directory = async (names, create = false) => {
        let dir = root;
        for (const name of names) dir = await dir.getDirectoryHandle(name, {create});
        return dir;
      };
      const locate = async (path) => {
        const names = parts(path);
        if (!names.length) return {handle:root, parent:root, name:""};
        const name = names.pop(), parent = await directory(names);
        let handle;
        try {handle = await parent.getFileHandle(name);} catch (e) {
          if (e.name !== "TypeMismatchError") throw e;
          handle = await parent.getDirectoryHandle(name);
        }
        return {handle,parent,name};
      };
      const names = parts(request.path), name = names.at(-1);
      if (!active()) return {};
      if (request.op === "mkdir") {
        if (!names.length) {if (!request.recursive) throw error("EEXIST"); return {};}
        if (request.recursive) {await directory(names,true); return {};}
        const parent = await directory(names.slice(0,-1));
        try {await locate(request.path); throw error("EEXIST");} catch(e) {if(e.name !== "NotFoundError") throw e;}
        await parent.getDirectoryHandle(name,{create:true}); return {};
      }
      if (request.op === "write") {
        if (!name) throw error("EISDIR");
        const parent = await directory(names.slice(0,-1));
        let handle;
        try {handle=await parent.getFileHandle(name,{create:true});} catch(e) {if(e.name === "TypeMismatchError") throw error("EISDIR");throw e;}
        if (!active()) return {};
        const writer = await handle.createWritable();
        try {
          if (!active()) {await writer.abort(); return {};}
          await writer.write(bytes);
          if (!active()) {await writer.abort(); return {};}
          await writer.close();
        } catch(e) {await writer.abort().catch(()=>{});throw e;}
        return {};
      }
      let item;
      try {item = await locate(request.path);} catch(e) {if(request.op === "exists" && (e.name === "NotFoundError" || e.name === "TypeMismatchError")) return {kind:"exists",value:false}; throw e;}
      const {handle,parent} = item;
      const isDir = handle.kind === "directory";
      switch(request.op) {
        case "exists": return {kind:"exists",value:true};
        case "read": {
          if(isDir) throw error("EISDIR");
          const file=await handle.getFile();
          if(file.size > request.maxBytes) throw error("EFBIG", "File exceeds the configured read limit");
          return {kind:"bytes",bytes:new Uint8Array(await file.arrayBuffer())};
        }
        case "entries": {
          if(!isDir) throw error("ENOTDIR");
          const entries=[]; let nameBytes=0;
          for await (const [name,entry] of handle.entries()) {
            nameBytes += new TextEncoder().encode(name).length;
            if(entries.length >= request.maxEntries || nameBytes > request.maxNameBytes) throw error("EFBIG", "Directory exceeds the configured listing limit");
            entries.push({name,directory:entry.kind === "directory"});
          }
          return {kind:"entries",entries};
        }
        case "stat": {
          const file=isDir?null:await handle.getFile();
          return {kind:"metadata",file:!isDir,directory:isDir,size:file?.size??0,mtime:file?.lastModified??0};
        }
        case "readlink": throw error("EINVAL", "OPFS entries are regular files and directories");
        case "unlink": if(isDir) throw error("EISDIR"); if (!active()) return {}; await parent.removeEntry(item.name); return {};
        case "rmdir":
          if(!isDir) throw error("ENOTDIR");
          if(!item.name) throw error("EBUSY");
          for await (const _ of handle.keys()) throw error("ENOTEMPTY");
          if (!active()) return {};
          await parent.removeEntry(item.name); return {};
        case "rename": {
          const to=parts(request.to), targetName=to.pop();
          if(!item.name || !targetName) throw error("EBUSY");
          const target=await directory(to);
          if(await parent.isSameEntry(target) && item.name===targetName) return {};
          try {
            const existing = (await locate(request.to)).handle;
            if(existing.kind === "directory" && !isDir) throw error("EISDIR");
            if(existing.kind === "file" && isDir) throw error("ENOTDIR");
            if(existing.kind === "directory") {
              for await (const _ of existing.keys()) throw error("ENOTEMPTY");
            }
          } catch(e) {if(e.name !== "NotFoundError") throw e;}
          if(typeof handle.move !== "function") throw error("ENOTSUP", "This browser does not support atomic OPFS rename for this entry");
          // The browser's move preserves a file's identity; never emulate it with copy/delete.
          if (!active()) return {};
          await handle.move(target,targetName); return {};
        }
        default: throw error("ENOTSUP");
      }
    };
    execute().then(result => {
      if(!active()) return;
      const bytes=result.bytes??new Uint8Array(); delete result.bytes;
      this.call(w => this.withStrings([JSON.stringify(result),bytes], (p,l,bp,bl) => w.nsh_filesystem_reply(id,p,l,bp,bl)));
      this.fileOperations.delete(id);
    }, e => {
      if(!active()) return;
      const codes={NotFoundError:"ENOENT",TypeMismatchError:"ENOTDIR",NotAllowedError:"EACCES",SecurityError:"EACCES",QuotaExceededError:"ENOSPC",InvalidModificationError:"ENOTEMPTY",NotSupportedError:"ENOTSUP"};
      const reply={error:String(e?.message??e),code:e?.code&&typeof e.code === "string"?e.code:(codes[e?.name]??"EIO"),syscall:request.op,path:request.path};
      this.call(w => this.withStrings([JSON.stringify(reply),new Uint8Array()], (p,l,bp,bl) => w.nsh_filesystem_reply(id,p,l,bp,bl)));
      this.fileOperations.delete(id);
    });
  }

  websocketOperation(operation) {
    try {
      operation();
      return 1;
    } catch (error) {
      this.withStrings([String(error?.message ?? error)], (p, l) => this.wasm.nsh_websocket_reply(p, l));
      return 0;
    }
  }

  websocketStart(id, request) {
    const socket = new WebSocket(request.url, request.protocols);
    socket.binaryType = "arraybuffer";
    this.websockets.set(id, socket);
    const report = (kind, value, code = 0, clean = false) => {
      if (this.websockets.get(id) !== socket) return;
      this.call((w) => {
        // A queued callback from before stop or a hot replacement cannot enter the new engine.
        if (this.websockets.get(id) !== socket) return w.nsh_pump();
        // Count UTF-8 without allocating an encoded copy of an oversized peer message.
        const limit = 8 * 1024 * 1024;
        let length = typeof value === "string" ? 0 : value.byteLength;
        if (typeof value === "string") {
          for (let i = 0; i < value.length && length <= limit; i++) {
            const ch = value.charCodeAt(i);
            if (ch < 0x80) length++;
            else if (ch < 0x800) length += 2;
            else if (ch >= 0xd800 && ch <= 0xdbff && i + 1 < value.length &&
              value.charCodeAt(i + 1) >= 0xdc00 && value.charCodeAt(i + 1) <= 0xdfff) {
              length += 4;
              i++;
            } else length += 3;
          }
        }
        if (length > limit) {
          const message = "WebSocket message exceeds the 8 MiB limit";
          return this.withStrings([message], (p, l) => {
            try {
              w.nsh_websocket_event(id, 3, p, l, 0, 0);
              return w.nsh_websocket_event(id, 4, p, l, 1009, 0);
            } finally { this.websocketCancel(id); }
          });
        }
        return this.withStrings([value], (p, l) => w.nsh_websocket_event(id, kind, p, l, code, clean ? 1 : 0));
      });
    };
    // The browser's WebSocket has no flow control: while the app's unread
    // messages fill their queue (`websocket_pause`), the socket's events
    // wait here, in order, outside the engine's memory.
    const hold = { paused: false, events: [], report };
    socket.nshHold = hold;
    const deliver = (...event) => {
      if (hold.paused || hold.events.length) hold.events.push(event);
      else report(...event);
    };
    socket.onopen = () => deliver(0, socket.protocol);
    socket.onmessage = (event) => deliver(typeof event.data === "string" ? 1 : 2,
      typeof event.data === "string" ? event.data : new Uint8Array(event.data));
    socket.onerror = () => deliver(3, "Browser WebSocket failed (network, TLS, origin or server handshake error)");
    socket.onclose = (event) => deliver(4, event.reason, event.code, event.wasClean);
  }

  /** Holds (`paused`) or delivers again the events of socket `id`. */
  websocketPause(id, paused) {
    const socket = this.websockets.get(id);
    const hold = socket?.nshHold;
    if (!hold) return;
    hold.paused = paused;
    if (paused || !hold.events.length) return;
    // The engine resumes from inside a call: the held events enter it in a
    // task of their own, one at a time, until it pauses the socket again.
    setTimeout(() => {
      while (!hold.paused && hold.events.length && this.websockets.get(id) === socket) {
        hold.report(...hold.events.shift());
      }
    });
  }

  websocketCancel(id) {
    const socket = this.websockets.get(id);
    if (!socket) return;
    this.websockets.delete(id);
    socket.onopen = socket.onmessage = socket.onerror = socket.onclose = null;
    try { socket.close(); } catch { /* The browser already ended this socket. */ }
  }

  /**
   * Request `id` from the engine's `fetch` (`net.rs`): made with the
   * browser's `fetch`, its head and body chunks reported back as they come.
   * A streamed body (`streamed`) is collected until `fetch_finish`.
   */
  fetchStart(id, method, url, headers, body, streamed, follow, cache) {
    const request = { controller: new AbortController(), paused: false, resume: null, reader: null, done: false };
    this.requests.set(id, request);
    const report = (f) => {
      if (this.requests.get(id) === request) this.call(f);
    };
    const fail = (message) => {
      report((w) => this.withStrings([message], (p, l) => w.nsh_fetch_failed(id, p, l)));
      this.requests.delete(id);
    };
    const send = async (body) => {
      const init = { method, headers: new Headers(), body, redirect: follow ? "follow" : "manual", cache: cache || "default", signal: request.controller.signal };
      for (const [name, value] of headers) {
        try {
          init.headers.append(name, value);
        } catch {
          // A name or value the browser refuses.
        }
      }
      let response;
      try {
        response = await fetch(url, init);
      } catch (e) {
        if (request.controller.signal.aborted) return;
        fail(`fetch ${method} ${url} failed: ${e?.message ?? e} (a network error, or a cross-origin server that does not allow this page's origin)`);
        return;
      }
      if (response.type === "opaqueredirect") {
        // Browsers hide a redirect that is not followed: neither its status
        // nor its Location can be delivered (`redirect: "manual"`) or
        // checked against the app's capabilities before the next hop.
        fail(`fetch ${method} ${url} was redirected: on the web a redirect is only followed by the browser, not delivered or checked hop by hop`);
        return;
      }
      const list = [];
      response.headers.forEach((value, name) => list.push([name, value]));
      report((w) => this.withStrings([response.url || url, response.statusText, JSON.stringify(list)], (up, ul, tp, tl, hp, hl) =>
        w.nsh_fetch_head(id, response.status, up, ul, tp, tl, hp, hl, response.redirected ? 1 : 0)));
      if (!response.body) {
        report((w) => w.nsh_fetch_end(id));
        this.requests.delete(id);
        return;
      }
      request.reader = response.body.getReader();
      try {
        for (;;) {
          while (request.paused) await new Promise((resolve) => (request.resume = resolve));
          if (this.requests.get(id) !== request) return;
          const { done, value } = await request.reader.read();
          if (done) break;
          report((w) => this.withStrings([value], (p, l) => w.nsh_fetch_data(id, p, l)));
        }
      } catch (e) {
        if (!request.controller.signal.aborted) fail(`fetch ${method} ${url}: the body broke off: ${e?.message ?? e}`);
        return;
      }
      report((w) => w.nsh_fetch_end(id));
      this.requests.delete(id);
    };
    if (streamed) {
      // Chromium streams uploads only over HTTP/2, other browsers not at
      // all: the chunks are collected and sent as one body.
      request.chunks = [];
      request.wanted = () => report((w) => w.nsh_fetch_body_wanted(id));
      request.finish = () => {
        const chunks = request.chunks;
        request.chunks = null;
        if (chunks) send(new Blob(chunks));
      };
      request.wanted();
    } else {
      send(body ?? undefined);
    }
  }

  fetchSend(id, chunk) {
    const request = this.requests.get(id);
    if (!request?.chunks) return;
    request.chunks.push(chunk);
    request.wanted();
  }

  fetchPause(id, paused) {
    const request = this.requests.get(id);
    if (!request) return;
    request.paused = paused;
    if (!paused && request.resume) {
      request.resume();
      request.resume = null;
    }
  }

  fetchCancel(id) {
    const request = this.requests.get(id);
    if (!request) return;
    this.requests.delete(id);
    request.controller.abort();
    request.resume?.();
  }

  /**
   * `Alert.alert` / action sheets, drawn inside the surface: with the
   * desktop idiom as the Linux and macOS backends' cards (up to three
   * buttons in a row, the last regular one the default), otherwise as
   * iOS's alert and action sheet. Answers the button's index, -1 when
   * dismissed (a click beside it, or Escape, when cancelable); Escape
   * presses the cancel button if any (`keyDown`, `_cancel`). An alert with
   * `input` (not null) has a text field starting with it, focused, its
   * text answered as `value`: Enter in it presses the default button, and
   * while a `required` field is empty only the cancel buttons are enabled.
   */
  dialog(dialogId, title, message, buttons, styles, cancelable, sheet, input = null, placeholder = null,
    selectAll = false, required = false) {
    // `AlertDialog` always brings the app's actions: no label of NSH's own.
    const list = buttons;
    const style = (i) => styles[i] ?? "default";
    const desktop = this.desktopUI;
    const backdrop = document.createElement("div");
    backdrop.className = sheet ? "nsh-dialog-backdrop nsh-sheet-backdrop" : "nsh-dialog-backdrop";
    const focused = document.activeElement;
    const restore = focused !== document.body && this.root.contains(focused) ? focused : null;
    let answered = false;
    // A tap's compatibility click lands after the press that opened the
    // dialog: only clicks pressed inside it (or from the keyboard) count.
    let down = null;
    backdrop.addEventListener("pointerdown", (e) => { down = e.target; }, true);
    const pressed = (e, el) => e.detail === 0 || (down !== null && el.contains(down));
    // Off the surface, once: false when it was already.
    const takeDown = () => {
      if (answered) return false;
      answered = true;
      backdrop.remove();
      this.releaseFrame(backdrop);
      this.dialogs = this.dialogs.filter((d) => d !== backdrop);
      this.scopeFocus();
      if (restore?.isConnected) restore.focus({ preventScroll: true });
      return true;
    };
    let field = null;
    const close = (index) => {
      if (!takeDown()) return;
      this.event(ROOT_ID, "onDialog", field ? { id: dialogId, index, value: field.value } : { id: dialogId, index });
    };
    backdrop._dialogId = dialogId;
    backdrop._takeDown = takeDown;
    const cancel = list.findIndex((_, i) => style(i) === "cancel");
    backdrop._cancel = () => (cancel >= 0 ? close(cancel) : cancelable && close(-1));
    const button = (index) => {
      const b = document.createElement("button");
      b.textContent = list[index];
      if (style(index) !== "default") b.classList.add(style(index));
      b.addEventListener("click", (e) => pressed(e, b) && close(index));
      return b;
    };
    let focus = null;
    const box = document.createElement("div");
    box.setAttribute("role", "alertdialog");
    box.setAttribute("aria-modal", "true");
    box.setAttribute("aria-label", title ?? message ?? "");
    if (sheet) {
      box.className = "nsh-sheet";
      const options = document.createElement("div");
      if (title || message) {
        const head = document.createElement("div");
        head.className = "nsh-sheet-head";
        if (title) {
          const b = document.createElement("b");
          b.textContent = title;
          head.append(b);
        }
        if (message) {
          const span = document.createElement("span");
          span.textContent = message;
          if (title) {
            span.setAttribute("id", `${this.classPrefix}dialog-${dialogId}`);
            box.setAttribute("aria-describedby", span.getAttribute("id"));
          }
          head.append(span);
        }
        options.append(head);
      }
      list.forEach((_, i) => {
        if (i === cancel) return;
        const b = button(i);
        focus ??= b;
        options.append(b);
      });
      if (options.firstChild) box.append(options);
      if (cancel >= 0) {
        const card = document.createElement("div");
        const b = button(cancel);
        focus ??= b;
        card.append(b);
        box.append(card);
      }
    } else {
      box.className = "nsh-dialog";
      if (title) {
        const h = document.createElement("h3");
        h.textContent = title;
        box.append(h);
      }
      if (message) {
        const p = document.createElement("p");
        p.textContent = message;
        if (title) {
          p.setAttribute("id", `${this.classPrefix}dialog-${dialogId}`);
          box.setAttribute("aria-describedby", p.getAttribute("id"));
        }
        box.append(p);
      }
      if (input !== null) {
        field = document.createElement("input");
        field.type = "text";
        field.className = "nsh-dialog-input";
        field.value = input;
        if (placeholder !== null) field.placeholder = placeholder;
        field.setAttribute("aria-label", title ?? message ?? placeholder ?? "");
        box.append(field);
      }
      const actions = document.createElement("div");
      // Desktop: up to three in a row; iOS: two side by side.
      const row = desktop ? list.length <= 3 : list.length === 2;
      actions.className = `nsh-dialog-actions ${row ? "row" : "column"}`;
      // The last regular button is the default action (Return).
      let preferred = -1;
      for (let i = list.length - 1; i >= 0 && preferred < 0; i--) if (style(i) === "default") preferred = i;
      list.forEach((_, i) => {
        const b = button(i);
        if (i === preferred) {
          if (desktop) b.classList.add("default");
          focus = b;
        }
        actions.append(b);
      });
      focus ??= actions.firstChild;
      box.append(actions);
      if (field) {
        const all = [...actions.children];
        const enable = () => {
          if (!required) return;
          const empty = field.value === "";
          all.forEach((b, i) => { b.disabled = empty && style(i) !== "cancel"; });
        };
        enable();
        field.addEventListener("input", enable);
        field.addEventListener("keydown", (e) => {
          if (e.key !== "Enter" || composes(e)) return;
          e.preventDefault();
          const b = all[preferred];
          if (b && !b.disabled) close(preferred);
        });
        focus = field;
      }
    }
    backdrop.addEventListener("click", (e) => e.target === backdrop && down === backdrop && cancelable && close(-1));
    backdrop.append(box);
    this.root.append(backdrop);
    if (this.viewportDialogs) this.raise(backdrop);
    (this.dialogs ??= []).push(backdrop);
    this.scopeFocus();
    focus?.focus({ preventScroll: true });
    if (field) {
      if (selectAll) field.select();
      else field.setSelectionRange(field.value.length, field.value.length);
    }
  }

  /** Takes back the dialog `dialog` showed as `dialogId` (`closeDialog`), reporting nothing: the core answered it. */
  closeDialog(dialogId) {
    this.dialogs?.find((d) => d._dialogId === dialogId)?._takeDown();
  }

  /** Dialogs and other system UI look as the desktop backends' with the desktop idiom, else as on phones. */
  get desktopUI() {
    return this.idiom === "desktop";
  }

  /** Classes system UI (dialogs, spinners) styles itself with. */
  updateRootClasses() {
    this.root.classList.toggle("nsh-dark", this.shownDark);
    this.root.classList.toggle("nsh-desktop", this.desktopUI);
    this.root.classList.toggle("nsh-reduce", this.reduceMotion());
  }

  /** The user asked for less motion (`Environment::reduce_motion`). */
  reduceMotion() {
    return !!this.reducedMotion?.matches;
  }

  /**
   * Registers native component `name` (`nativeComponent(name)` in the app)
   * for elements created from then on, replacing one of that name: a
   * page's host module (`createHost(player)`) registers its components so,
   * before the app runs. Names starting with `nsh/` are NSH's own and are
   * refused.
   */
  registerComponent(name, factory) {
    if (typeof name !== "string" || !name || name.startsWith("nsh/")) throw new Error(`cannot register native component "${name}"`);
    if (typeof factory !== "function") throw new Error(`native component "${name}": the factory is not a function`);
    (this.registeredComponents ??= new Map()).set(name, factory);
    this.missingComponents?.delete(name);
  }

  /** The factory `registerComponent` registered for `name`. */
  componentFactory(name) {
    return this.registeredComponents?.get(name);
  }

  /**
   * A registered native component (`registerComponent`) in view
   * `id`: its element fills the view. Without one of that name, or when its
   * factory throws, the box stays empty (said once per name).
   */
  op_comp([, id, name]) {
    const el = this.view(id);
    const factory = this.componentFactory(name);
    if (el && factory) {
      const ctx = {
        emit: (event, data = null) => {
          if (el._component === component) this.event(id, "onNativeEvent", { name: event, data });
        },
        setSize: (width, height) => {
          if (el._component === component) this.call((w) => w.nsh_component_size(id, width, height));
        },
      };
      let component;
      try {
        component = factory(ctx);
      } catch (error) {
        this.componentFailed(name, error);
        return;
      }
      if (!component?.element) {
        this.componentFailed(name, new Error("its factory returned no element"));
        return;
      }
      this.dropComponent(el);
      component.element.classList.add("nsh-fill");
      el.append(component.element);
      el._component = component;
      (this.componentViews ??= new Set()).add(el);
      return;
    }
    if (this.missingComponents?.has(name)) return;
    (this.missingComponents ??= new Set()).add(name);
    const message = `native component "${name}" is not available on the web: its view stays empty`;
    console.warn("[nsh]", message);
    this.options.onLog?.("warn", message);
  }

  /** Props of view `id`'s component that changed: `[name, value]`, `[name]` for one removed. */
  op_cprops([, id, props]) {
    const component = this.view(id)?._component;
    if (!component) return;
    for (const [name, value] of props) {
      try {
        component.setProp?.(name, value);
      } catch (error) {
        this.componentFailed(name, error);
      }
    }
  }

  /** Takes down the component in `el` (its view is removed, or the app stops). */
  dropComponent(el) {
    const component = el._component;
    if (!component) return;
    el._component = null;
    this.componentViews?.delete(el);
    try {
      component.destroy?.();
    } catch (error) {
      this.componentFailed("destroy", error);
    }
    component.element?.remove();
  }

  componentFailed(what, error) {
    const message = `native component ${what} failed: ${error?.message ?? error}`;
    console.error("[nsh]", message);
    this.options.onLog?.("error", message);
  }

  // Input ---------------------------------------------------------------

  /** The view element an event target is in. */
  viewOf(target) {
    let el = target;
    while (el && el !== this.root && el._id === undefined) el = el.parentNode;
    return el && el._id !== undefined ? el : null;
  }

  /** Whether `target` is an element inside a registered native component. */
  inComponent(target) {
    const view = this.viewOf(target);
    return view !== target && !!view?._component;
  }

  ancestors(el) {
    const out = [];
    for (let e = el; e && e !== this.root.parentNode; e = e.parentNode) if (e._id !== undefined) out.push(e);
    return out;
  }

  /** Convert viewport coordinates through the view's composed 2D transforms. */
  mousePoint(el, e) {
    let a = 1, b = 0, c = 0, d = 1;
    for (let node = el; node; node = node.parentElement) {
      const style = getComputedStyle(node);
      if (style.transform !== "none") {
        const m = new DOMMatrix(style.transform);
        [a, b, c, d] = [m.a * a + m.c * b, m.b * a + m.d * b,
          m.a * c + m.c * d, m.b * c + m.d * d];
      }
      // `scale` applies after `transform` (a layer at the app's scale,
      // `scaleLayer`).
      if (style.scale && style.scale !== "none") {
        const [sx, sy = sx] = style.scale.split(" ").map(Number);
        [a, b, c, d] = [sx * a, sy * b, sx * c, sy * d];
      }
      const zoom = parseFloat(style.zoom);
      if (zoom > 0 && zoom !== 1) [a, b, c, d] = [zoom * a, zoom * b, zoom * c, zoom * d];
      // Top-layer views ignore their DOM ancestors' transforms (including
      // the preserved app scale inside an elevated iframe), while CSS zoom
      // still scales them through their ancestors.
      if (node.classList?.contains("nsh-viewport")) {
        const z = this.cssZoom(node.parentElement);
        if (z !== 1) [a, b, c, d] = [z * a, z * b, z * c, z * d];
        break;
      }
    }
    const r = el.getBoundingClientRect();
    const det = a * d - b * c;
    if (!det) return null;
    const style = getComputedStyle(el);
    const w = parseFloat(style.width), h = parseFloat(style.height);
    // The bounding rectangle includes transform origins and scrolling;
    // its top left is the minimum of the transformed border-box corners.
    const x = e.clientX - r.left + Math.min(0, a * w, c * h, a * w + c * h);
    const y = e.clientY - r.top + Math.min(0, b * w, d * h, b * w + d * h);
    return [(d * x - c * y) / det, (a * y - b * x) / det];
  }

  /**
   * `onMouseMove` of the views under the mouse and the views they are in
   * (inside out), with or without a button down. Mouse motion follows the
   * hit view, even during pointer capture. The engine keeps the latest
   * per view for the frame.
   */
  mouseMoved(e) {
    if (e.pointerType !== "mouse" || !this.mouseTracked.size) return;
    const target = document.elementFromPoint(e.clientX, e.clientY);
    if (!target || !this.root.contains(target)) return;
    for (const el of this.ancestors(this.viewOf(target))) {
      if (!el._events?.has("onMouseMove")) continue;
      const payload = this.mouseEvent(el, e);
      if (payload) this.event(el._id, "onMouseMove", payload);
    }
  }

  /**
   * `onMouseUp` of the views under the mouse and the views they are in
   * (inside out), with the button released. A `pointercancel` releases
   * nothing.
   */
  mouseUp(e) {
    // A `button` this build cannot name is no release to report: the engine
    // drops such a payload too, and a real mouse only reports 0-4.
    const button = MOUSE_BUTTON_NAMES[e.button];
    if (!button) return;
    const target = document.elementFromPoint(e.clientX, e.clientY);
    if (!target || !this.root.contains(target)) return;
    for (const el of this.ancestors(this.viewOf(target))) {
      if (!el._events?.has("onMouseUp")) continue;
      const payload = this.mouseEvent(el, e);
      if (!payload) continue;
      payload.button = button;
      this.event(el._id, "onMouseUp", payload);
    }
  }

  /** The `onAuxClick` button descriptor for DOM `button`, or null for the
   * primary button (`0`) and invalid numbers. Named buttons omit
   * `nativeButton`; extra buttons (`>= 5`) report `{ button: "other",
   * nativeButton }`. */
  auxButton(button) {
    if (!Number.isInteger(button) || button <= 0) return null;
    const named = MOUSE_BUTTON_NAMES[button];
    return named ? { button: named } : { button: "other", nativeButton: button };
  }

  /** Whether DOM mouse button `e.button` is currently held in `e.buttons`
   * (used for W3C chorded `pointermove` transitions). */
  isMouseButtonHeld(e) {
    const bit = MOUSE_BUTTON_BITS[e.button] ?? (e.button < 31 ? 1 << e.button : 0);
    return bit ? !!(e.buttons & bit) : !this.auxPresses?.has(`${e.pointerId}:${e.button}`);
  }

  /** Whether view `el` is still attached inside `this.root` and not leaving
   * the tree. */
  isLiveAuxView(el) {
    for (let up = el; up; up = up.parentNode) {
      if (up._removing || up._dying || up._removedFrom || up._leaving || up._popping) return false;
      if (up === this.root) return true;
    }
    return false;
  }

  /** Whether a secondary click at `target` is consumed by `onContextMenu` or
   * a native link, field, selectable text or hosted control menu. */
  takesContextMenu(target) {
    if (!target || this.inComponent?.(target)) return true;
    if (target.closest?.(".nsh-dialog-input, iframe, video")) return true;
    const view = this.viewOf(target);
    if (!view) return true;
    const textLink = target.closest?.("a.nsh-link[href]") ?? null;
    for (const el of this.ancestors(view)) {
      if (el._events?.has("onContextMenu")) return true;
      if ((el.localName === "a" && el.hasAttribute?.("href")) || (el === view && textLink)) return true;
      if (el.matches?.(".nsh-field, .nsh-selectable")) return true;
    }
    return false;
  }

  /** Whether a mouse back-button press (`button === 3`) is consumed by app or
   * browser history back navigation. */
  takesBack() {
    if (this.history) {
      if ((this.historyIndex ?? 0) > 0) return true;
      if (globalThis.navigation?.canGoBack === true) return true;
      const index = navigationIndex();
      if (index != null && index > 0) return true;
    }
    const modal = this.root?.children ? this.topModal() : null;
    if (!modal && this.root?._events?.has("onBackPress")) return true;
    return !!(modal || (this.root?.children && this.backStack(modal)));
  }

  /** Whether a mouse forward-button press (`button === 4`) is consumed by
   * browser history forward navigation. */
  takesForward() {
    if (!this.history) return false;
    if ((this.historyIndex ?? 0) + 1 < (this.historyUrls?.length ?? 0)) return true;
    if (globalThis.navigation?.canGoForward === true) return true;
    const index = navigationIndex();
    const entries = typeof globalThis.navigation?.entries === "function" ? globalThis.navigation.entries() : null;
    return index != null && Array.isArray(entries) && index + 1 < entries.length;
  }

  /** Whether an existing browser or NSH action consumes `button` at `target`. */
  auxConsumed(button, target) {
    if (!target || this.inComponent?.(target) || target.closest?.("iframe, video")) return true;
    if (button === 1 && target.closest?.(LINK_SELECTOR)) return true;
    if (button === 2 && this.takesContextMenu(target)) return true;
    if (button === 3 && this.takesBack()) return true;
    if (button === 4 && this.takesForward()) return true;
    return false;
  }

  /** Records a non-primary mouse press for `onAuxClick`. */
  auxDown(e) {
    if (!this.auxButton(e.button)) return;
    const key = `${e.pointerId}:${e.button}`;
    this.auxPresses?.delete(key);
    const hit = e.target && this.isLiveAuxView(this.viewOf(e.target))
      ? e.target
      : globalThis.document?.elementFromPoint?.(e.clientX, e.clientY);
    if (!hit || this.auxConsumed(e.button, hit)) return;
    const target = this.viewOf(hit);
    if (!target || !this.isLiveAuxView(target)) return;
    const layer = this.windowLayer?.(hit) ?? null;
    const [startX, startY] = this.point(e, layer);
    (this.auxPresses ??= new Map()).set(key, {
      pointerId: e.pointerId,
      button: e.button,
      startX,
      startY,
      layer,
      target,
      chain: this.ancestors(target),
    });
  }

  /** Updates active non-primary mouse presses for `e.pointerId`, dropping any
   * sequence that crossed Euclidean `PRESS_SLOP`. */
  auxMove(e) {
    if (!this.auxPresses?.size) return;
    for (const [key, entry] of [...this.auxPresses]) {
      if (entry.pointerId !== e.pointerId) continue;
      const [x, y] = this.point(e, entry.layer);
      if (Math.hypot(x - entry.startX, y - entry.startY) > PRESS_SLOP) {
        this.auxPresses.delete(key);
      }
    }
  }

  /** Completes a non-primary mouse press after `mouseUp`, dispatching
   * `onAuxClick` from the nearest live shared ancestor outward. */
  auxUp(e) {
    const desc = this.auxButton(e.button);
    if (!desc || !this.auxPresses?.size) return;
    const key = `${e.pointerId}:${e.button}`;
    const entry = this.auxPresses.get(key);
    if (!entry) return;
    this.auxPresses.delete(key);
    const [x, y] = this.point(e, entry.layer);
    if (Math.hypot(x - entry.startX, y - entry.startY) > PRESS_SLOP) return;
    if (!this.isLiveAuxView(entry.target)) return;
    const hit = globalThis.document?.elementFromPoint?.(e.clientX, e.clientY);
    if (!hit || this.auxConsumed(e.button, hit)) return;
    const releaseView = this.viewOf(hit);
    if (!releaseView || !this.isLiveAuxView(releaseView)) return;
    const releaseChain = this.ancestors(releaseView);
    const startIdx = releaseChain.findIndex((el) => this.isLiveAuxView(el) && entry.chain.includes(el));
    if (startIdx < 0) return;
    const modifiers = { control: !!e.ctrlKey, alt: !!e.altKey, shift: !!e.shiftKey, platform: !!e.metaKey };
    const [pageX, pageY] = this.point(e);
    for (let i = startIdx; i < releaseChain.length; i++) {
      const el = releaseChain[i];
      if (!this.isLiveAuxView(el) || el._props?.disabled || !el._events?.has("onAuxClick")) continue;
      const position = this.mousePoint(el, e);
      if (!position) continue;
      this.event(el._id, "onAuxClick", {
        position: { x: position[0], y: position[1] },
        pagePosition: { x: pageX, y: pageY },
        modifiers,
        ...desc,
      });
    }
  }

  cancelAuxButton(pointerId, button) {
    this.auxPresses?.delete(`${pointerId}:${button}`);
  }

  cancelAuxPointer(pointerId) {
    if (!this.auxPresses?.size) return;
    for (const [key, entry] of [...this.auxPresses]) {
      if (entry.pointerId === pointerId) this.auxPresses.delete(key);
    }
  }

  cancelAuxByButton(button) {
    if (!this.auxPresses?.size) return;
    for (const [key, entry] of [...this.auxPresses]) {
      if (entry.button === button) this.auxPresses.delete(key);
    }
  }

  cancelAuxIn(removed) {
    if (!this.auxPresses?.size || !removed) return;
    for (const [key, entry] of [...this.auxPresses]) {
      for (let up = entry.target; up; up = up.parentNode) {
        if (up === removed) {
          this.auxPresses.delete(key);
          break;
        }
      }
    }
  }

  cancelAllAux() {
    this.auxPresses?.clear();
  }

  installInput() {
    const root = this.root;
    const signal = this.ac?.signal;
    const opts = signal ? { signal } : undefined;
    const capOpts = signal ? { capture: true, signal } : true;
    const activeOpts = signal ? { passive: false, signal } : { passive: false };
    this.installFileDrop(root);
    document.addEventListener("pointerlockchange", () => {
      const el = document.pointerLockElement;
      const next = el && this.view(el._id) === el ? el : null;
      const previous = this.lockedView;
      if (previous === next) return;
      this.lockedView = next;
      if (previous && this.view(previous._id) === previous && previous._events.has("onPointerLockChange")) {
        this.event(previous._id, "onPointerLockChange", { locked: false });
      }
      if (next?._events.has("onPointerLockChange")) this.event(next._id, "onPointerLockChange", { locked: true });
    }, opts);
    root.addEventListener("mousemove", (e) => {
      const el = this.lockedView;
      if (el && e.target === el && el._events.has("onPointerDelta") && (e.movementX || e.movementY)) {
        this.event(el._id, "onPointerDelta", { deltaX: e.movementX, deltaY: e.movementY });
      }
    }, opts);
    // What the user gives input with, told before it acts (the capture
    // phase, ahead of the app's handlers and the browser's focus moves):
    // the core shows the focus by it (`focus-visible:`), as the browser
    // decides `:focus-visible`. Only a change crosses to the engine. A
    // modifier alone or a shortcut (`modalityShortcut`) leaves it.
    root.addEventListener("pointerdown", () => this.inputWith(1), capOpts);
    window.addEventListener(
      "keydown",
      (e) => MODALITY_KEYS_SKIPPED.has(e.key) || modalityShortcut(e) || this.inputWith(0),
      capOpts,
    );
    root.addEventListener("pointerdown", (e) => this.pointerDown(e), opts);
    // A responder that blocks native scrolling (`setResponder`, a
    // `TouchClaim`'s `block_native`) keeps its touches: the browser would
    // scroll the scroll view around it and cancel them. One the browser
    // already scrolls (`cancelable` false) stays the browser's, as a
    // native scroll view that started dragging first takes them over.
    root.addEventListener("touchmove", (e) => {
      // So does a pan that started (its `pointermove` comes first), of a
      // finger or a pen, which has touches too: along one axis it leaves the
      // other to the browser, which would take over a drag that turns.
      const panned = () => [...this.pointers.values()].some((p) => p.mode === "pan" && p.pointerType !== "mouse" && p.pan?.contains(e.target));
      if (e.cancelable && (this.responderBlocks || panned())) e.preventDefault();
    }, activeOpts);
    // A link (`Link` with an `href`) is the app's to press: a plain click
    // stays in the app (its `onPress`), a click with a modifier or the
    // middle button opens its `href` as the browser would, and the link
    // takes no press then (`pointerDown`). A click with no pointer presses
    // what it lands on (`clickPress`).
    root.addEventListener("click", (e) => {
      const link = e.target instanceof Element ? e.target.closest(LINK_SELECTOR) : null;
      if (link && e.button === 0 && !heldModifier(e)) e.preventDefault();
      this.fieldClicked(e);
      this.clickPress(e);
    }, opts);
    window.addEventListener("pointermove", (e) => this.pointerMove(e), activeOpts);
    window.addEventListener("pointerup", (e) => this.pointerUp(e, false), opts);
    window.addEventListener("pointercancel", (e) => this.pointerUp(e, true), opts);
    window.addEventListener("blur", () => {
      this.hoverButtons = 0;
      this.cancelAllAux();
      for (const [pointerId, p] of [...this.pointers]) {
        p.scrolls = null;
        this.pointerUp({ pointerId, buttons: 0 }, true);
      }
      this.clearTextDrag();
      if (this._selectionDrag != null) {
        this._selectionDrag = null;
        this.areaSelectionChanged();
      }
      if (this.keyPress) this.keyPressEnd(false);
    }, opts);
    // A drag never drags images or text out of the app.
    root.addEventListener("dragstart", (e) => e.preventDefault(), opts);
    root.addEventListener("mousedown", (e) => this.mouseDown(e), opts);
    root.addEventListener("contextmenu", (e) => {
      if (this.contextMenu(e)) this.cancelAuxByButton(2);
    }, opts);
    root.addEventListener("copy", (e) => this.copyText(e), opts);
    // A mouse drag that selects text, for `mendTextSelection`.
    root.addEventListener("pointerdown", (e) => this.textDragPointer(e), capOpts);
    window.addEventListener("pointermove", (e) => this.textDragPointer(e), capOpts);
    window.addEventListener("pointerup", (e) => this.textDragPointer(e), capOpts);
    window.addEventListener("pointercancel", (e) => this.textDragPointer(e), capOpts);
    window.addEventListener("mousemove", (e) => this.textDragMove(e), capOpts);
    // A selectable view's `onSelectionChange`: what a copy would give.
    document.addEventListener("selectionchange", () => {
      this.mendTextSelection();
      this.areaSelectionChanged();
    }, opts);
    root.addEventListener("wheel", (e) => this.wheel(e), activeOpts);
    // Safari's touchpad pinches (it sends no ctrl+wheel).
    root.addEventListener("gesturestart", (e) =>
      this.pinchEvent(e, 0) || this.gestureZoom(e, 0) || this.gesturePinch(e, 0), opts);
    root.addEventListener("gesturechange", (e) =>
      this.pinchEvent(e, 1) || (this.gesture && this.gestureZoom(e, 1)) || this.gesturePinch(e, 1), opts);
    root.addEventListener("gestureend", (e) =>
      this.pinchEvent(e, 2) || (this.gesture && this.gestureZoom(e, 2)) || this.gesturePinch(e, 2), opts);
    root.addEventListener("pointermove", (e) => {
      this.mouseMoved(e);
      if (e.pointerType !== "mouse") return;
      this.auxMove(e);
      // A button pressed or released while another is still held comes as a
      // move that names it (`pointerdown`/`pointerup` are only the first and
      // last buttons).
      if (e.button >= 0) {
        if (!this.isMouseButtonHeld(e)) {
          this.mouseUp(e);
          if (e.button > 0) this.auxUp(e);
        } else if (e.button > 0) {
          this.auxDown(e);
        }
      }
      this.hover = [e.clientX, e.clientY];
      this.hoverButtons = e.buttons;
      // Reveal only a draggable thumb under the pointer.
      if (!this.desktopUI || e.buttons) return;
      const view = this.viewOf(e.target);
      if (view) for (const el of this.ancestors(view)) if (el._kind === "scroll") this.hoverBar(el, e);
    }, opts);
    root.addEventListener("focusin", () => {
      if (!this.trapped) Player.active = this;
    }, opts);
    window.addEventListener("keydown", (e) => this.keyDown(e), opts);
    window.addEventListener("keyup", (e) => this.keyUp(e), opts);
    // The mouse's back button goes back in the app (with history, as the
    // browser's back button does).
    root.addEventListener("mouseup", (e) => {
      if (e.button !== 3 || this.history) return;
      e.preventDefault();
      this.back();
    }, opts);
    this.live = document.createElement("div");
    this.live.className = "nsh-live";
    this.live.setAttribute("aria-live", "polite");
    if (this.history) this.installHistory();
  }

  /**
   * `onContextMenu` of the nearest view around `e`'s target that listens,
   * unless a field or selectable text is nearer (it keeps the browser's
   * menu); true when a view took it. A link on the way (a `Link`, a link
   * of the text) keeps the browser's menu (open in a new tab, copy the
   * link) unless the view that listens is a `ContextMenu`'s trigger
   * (`contextMenuTrigger`), which takes it, as the other backends do; a
   * plain view's or page's `onContextMenu` leaves it to the browser. The
   * browser raises `contextmenu` for pointer gestures and accessibility
   * actions. `keyDown` handles the Menu key and Shift+F10 too: Chromium on
   * macOS does not raise that event for them. Keyboard requests name no
   * pointer and start at the view's bottom-start corner.
   */
  contextMenu(e, keyboard = false) {
    const view = this.viewOf(e.target);
    if (!view) return false;
    // A link of text drawn as an `a` (`fillRun`), inside `view`.
    const textLink = e.target?.closest?.("a.nsh-link[href]") ?? null;
    let link = false;
    for (const el of this.ancestors(view)) {
      if (el._events?.has("onContextMenu")) {
        if (link && !el._props?.contextMenuTrigger) return true;
        e.preventDefault();
        // Chromium can name a mouse for keyboard context menus, but no
        // button (-1). Older MouseEvents without pointerType are mouse input.
        const pointerType = keyboard || e.button === -1 ? null : e.pointerType === undefined ? "mouse" : e.pointerType || null;
        let at = e;
        let position = pointerType === null ? null : this.mousePoint(el, e);
        if (!position) {
          const r = el.getBoundingClientRect();
          if (pointerType === null) {
            const rtl = getComputedStyle(el).direction === "rtl";
            at = { clientX: rtl ? r.right : r.left, clientY: r.bottom, target: e.target };
          }
          const z = this.cssZoom(el);
          position = [(at.clientX - r.left) / z, (at.clientY - r.top) / z];
        }
        const [pageX, pageY] = this.point(at);
        this.event(el._id, "onContextMenu", {
          position: { x: position[0], y: position[1] },
          pagePosition: { x: pageX, y: pageY },
          modifiers: { control: e.ctrlKey, alt: e.altKey, shift: e.shiftKey, platform: e.metaKey },
          pointerType: ["mouse", "pen", "touch"].includes(pointerType) ? pointerType : pointerType && "mouse",
        });
        return true;
      }
      // A link (`Link` with an `href`, or a link of the text that is
      // `view`): the browser's menu, unless a `ContextMenu`'s trigger
      // around it takes it.
      if ((el.localName === "a" && el.hasAttribute("href")) || (el === view && textLink)) link = true;
      else if (el.matches(".nsh-field, .nsh-selectable")) return link;
    }
    return link;
  }

  /** Whether the browser handles presses at `target` itself: fields,
   * selectable text, hosted pages and videos. */
  editable(target) {
    if (this.inComponent(target)) return true;
    return !!target?.closest?.(".nsh-field, .nsh-dialog-input, .nsh-selectable, iframe, video") || !!this.textAt(target) || this.areaGap(target);
  }

  /** Whether `target` is in a selectable view outside its texts, where a
   * drag starts a selection as between a web page's paragraphs: not in a
   * view inside the area that takes presses (they keep theirs) nor in a
   * text set off. */
  areaGap(target) {
    const area = target?.closest?.(".nsh-area");
    if (!area || target.closest(".nsh-noselect")) return false;
    const press = target.closest(".nsh-press");
    return !press || !area.contains(press);
  }

  /** The text at `target` that is selectable by default: not set off, and
   * in a selectable view, or (desktop idiom) in nothing that takes presses
   * or touches. */
  textAt(target) {
    const text = target?.closest?.(".nsh-autoselect");
    if (!text) return null;
    if (text.closest(".nsh-area")) return text;
    return !text.closest(".nsh-press") ? text : null;
  }

  /** The selectable view `el` is in: the outermost, as an area inside
   * another is part of it. */
  areaOf(el) {
    let area = null;
    const start = el?.closest ? el : el?.parentElement;
    for (let a = start?.closest?.(".nsh-area"); a; a = a.parentElement?.closest(".nsh-area")) area = a;
    return area;
  }

  /** Whether a primary press on `target` can start a browser text selection
   * inside a selectable view (`.nsh-area`). */
  areaSelects(target) {
    const el = target?.closest ? target : target?.parentElement;
    if (!el || !this.areaOf(el)) return false;
    if (el.closest(".nsh-field, [contenteditable], iframe, video, img, .nsh-noselect")) return false;
    return this.editable(el);
  }

  /** This player takes the keys: the focus is in it, or it was the last
   * one used and the focus is on no element. */
  takesKeys() {
    if (this.trapped) return false;
    const focus = document.activeElement;
    if (focus && focus !== document.body) return this.root.contains(focus);
    return (Player.active ?? this) === this;
  }

  // Keyboard

  /**
   * A modifier key went down or up while the mouse rests over the page
   * with no button down: the hovered views that listen hear
   * `onMouseMove` again where it is, with the modifiers as they are now
   * (an editor underlines a definition while Mod is held), as they would
   * on the next move.
   */
  modifiersChanged(e) {
    if (!MOUSE_MODIFIER_KEYS.has(e.key) || e.repeat || !this.hover || this.hoverButtons || !this.mouseTracked.size) return;
    const [x, y] = this.hover;
    const target = document.elementFromPoint(x, y);
    if (!target || !this.root.contains(target)) return;
    // The mouse where it rests, with the keys as they are now; its target
    // says which root view's coordinates its page position is in.
    const at = { target, clientX: x, clientY: y, buttons: 0, ctrlKey: e.ctrlKey, altKey: e.altKey, shiftKey: e.shiftKey, metaKey: e.metaKey };
    for (const el of this.ancestors(this.viewOf(target))) {
      if (!el._hoverIn || !el._events?.has("onMouseMove")) continue;
      const payload = this.mouseEvent(el, at);
      if (payload) this.event(el._id, "onMouseMove", payload);
    }
  }

  /** Whether `view` or an enabled logical ancestor hears raw keys
   * (`onKeyDown` / `onKeyUp`) or captures them (`captureKeys`), from the
   * core's own tree: an overlay's content is that tree's, whatever its DOM
   * ancestry. Only then does a transition need a `KeyEvent`. Cheap, and
   * without allocation. */
  keyInterest(view) {
    return this.wasm?.nsh_key_interest?.(view._id) > 0;
  }

  /**
   * Reports a raw key transition on `view` to the core, which decides with
   * the mounted capture rules of it and its enabled ancestors and routes
   * one event to the view and its ancestors (no duplicates here): true
   * when the policy captured the key, so the browser's default does not
   * run. The event carries what the browser reported — `e.key` as its
   * logical key (its actual case and layout) and the DOM's own `e.code`
   * (`KeyA`, `ArrowLeft`; empty when the browser names none) — never a
   * US-layout guess, and never derived from the logical key. `stroke` is
   * the page's canonical shortcut key (`keyCode(e)`), the one `nsh_key`
   * matches and `captureKeys` names: not a layout guess from the code.
   */
  rawKey(view, down, e, stroke) {
    if (!this.wasm?.nsh_key_event) return false;
    // An input method owns a composing key (some browsers report 229 rather
    // than `isComposing`): the raw key is not the app's.
    if (e.isComposing || e.keyCode === 229) return false;
    const key = typeof e.key === "string" && e.key !== "" ? e.key : "Unidentified";
    const code = typeof e.code === "string" ? e.code : "";
    const altGraph = typeof e.getModifierState === "function" && e.getModifierState("AltGraph");
    const modifiers = (e.ctrlKey ? 1 : 0) | (e.altKey ? 2 : 0) | (e.shiftKey ? 4 : 0) | (e.metaKey ? 8 : 0) | (altGraph ? 16 : 0);
    // When the browser saw the key, on `performance.now()`'s clock, as the
    // touches' time.
    const time = typeof e.timeStamp === "number" ? e.timeStamp : performance.now();
    let captured = false;
    // The event's entry into the engine returns the pump delay, as every
    // entry does; the capture answer of that transition comes separately.
    this.call(() => {
      const delay = this.withStrings([key, code], (kp, kl, cp, cl) =>
        this.wasm.nsh_key_event(view._id, down ? 1 : 0, stroke, kp, kl, cp, cl,
          modifiers, e.repeat ? 1 : 0, time));
      captured = this.wasm.nsh_key_captured?.() > 0;
      return delay;
    });
    return captured;
  }

  /** The view that holds the keyboard focus in this player, when it is a
   * view of the app's and not a native field, page or video, which keeps
   * its own keys. With nothing focused (the page's body, or the root),
   * the window's root hears the keys, as `document.body` does: the newest
   * modal's root while one is presented. A system dialog keeps its keys. */
  keyFocusView(e) {
    const focus = document.activeElement;
    if (!focus || focus === document.body || focus === this.root) {
      if (this.dialogs?.length) return null;
      return this.topModal() ?? this.root;
    }
    if (!this.root.contains(focus)) return null;
    if (focus._imeOwner) return focus._imeOwner;
    // An `Input`'s field lets the keys it does not use go on to its
    // ancestors: a function key, or Tab on a single-line field
    // (`nsh_core::keyboard::input_passes_key`).
    if (focus.classList?.contains("nsh-field") && e && fieldPassesKey(focus, e)) return this.viewOf(focus);
    if (focus.isContentEditable || focus.closest?.(".nsh-field, [contenteditable], iframe, video")) return null;
    return this.viewOf(focus);
  }

  /**
   * The app's shortcut (`nsh/keymap`) key `e` fires, matched natively
   * against the mounted table: its binding, -2 for a held key whose binding
   * does not repeat, -1 for none, `-3 - id` for binding `id` that passes the
   * key through (reported, then the key goes on). `control`: a control
   * that Return and Space press has the focus, so they fire only the
   * focus' own bindings (`Keymap::find_at`).
   */
  shortcut(e, editing, control = false) {
    const code = composes(e) ? -1 : keyCode(e);
    if (code < 0) return -1;
    const mods = (e.ctrlKey ? 1 : 0) | (e.altKey ? 2 : 0) | (e.shiftKey ? 4 : 0) | (e.metaKey ? 8 : 0);
    return this.wasm.nsh_key(code, mods, (editing ? 1 : 0) | (control ? 2 : 0), e.repeat ? 1 : 0);
  }

  /**
   * Matches the text `e` types (`typedText`) against the app's bindings of
   * typed characters (`Keymap::find_typed`): the text and `nsh_key_typed`'s
   * answer (the binding, -1 for none, -2 for a held key's repeat), or null
   * when the key types no text a binding takes. Never while an input method
   * composes.
   */
  typedMatch(e, editing, control) {
    if (!this.wasm?.nsh_key_typed || !(this.wasm.nsh_key_takes_typed?.() > 0)) return null;
    const text = typedText(e);
    if (!text) return null;
    const altGraph = typeof e.getModifierState === "function" && e.getModifierState("AltGraph");
    const mods = (e.ctrlKey ? 1 : 0) | (e.altKey ? 2 : 0) | (e.shiftKey ? 4 : 0) | (e.metaKey ? 8 : 0) | (altGraph ? 16 : 0);
    const focus = (editing ? 1 : 0) | (control ? 2 : 0);
    const found = this.withStrings([text], (p, l) =>
      this.wasm.nsh_key_typed(p, l, mods, focus, e.repeat ? 1 : 0, APPLE ? 1 : 0));
    return { text, found };
  }

  /**
   * Reports the binding of typed characters `e` fires (`typedMatch`, or
   * `match`, the one a field's own handler made of it) with the text: true
   * when the key is consumed (fired, or a held key's repeat).
   */
  typedKey(e, editing, control, match) {
    const typed = match === undefined ? this.typedMatch(e, editing, control) : match;
    if (!typed) return false;
    const { text, found } = typed;
    if (found >= 0) this.call((w) => this.withStrings([text], (p, l) => w.nsh_key_typed_command(found, p, l)));
    return consumedShortcut(found);
  }

  keyDown(e) {
    // The match a field's own handler made of this key (`wireInput`).
    const fieldKey = this.fieldKey?.event === e ? this.fieldKey : null;
    this.fieldKey = null;
    // A key ends a tap's mouse events (`awaitFieldFocus`).
    this.dropFieldPress();
    if (this.wasm) this.modifiersChanged(e);
    if (!this.wasm || !this.takesKeys()) return;
    // Where the key was pressed, not where the focus is by now: a field's
    // own handler (its submit, its Escape) may have closed the field, and
    // the focus with it, before the key reached the window. The path was
    // fixed when the key was dispatched.
    const path = e.composedPath();
    const focus = path.includes(this.root) ? path[0] : document.activeElement;
    // A listening view composing: every key is the input method's.
    if (focus?._imeOwner && (focus._composing || composes(e))) return;
    const inRoot = path.includes(this.root) || (focus && this.root.contains(focus));
    const editing = inRoot && (!!focus?._imeOwner || !!focus.isContentEditable || !!focus.closest(".nsh-field, .nsh-dialog-input, [contenteditable], iframe")
      || (this.inComponent(focus) && focus.matches("input, textarea, select")));
    const plain = !e.ctrlKey && !e.altKey && !e.metaKey;
    // The control the focus is on, which Return and Space press (a stop
    // that takes no presses, a `focusable` chart, hears them through the
    // shortcuts only); a system dialog over the page keeps its own keys.
    // A link of text with the focus is such a control (`focusedLinkPress`).
    const link = inRoot && !editing ? this.focusedLinkPress(focus) : null;
    const control = inRoot && !editing && (!!focus._pressable || !!link) && !this.dialogs?.length;
    // The app's shortcuts first, where the focus is (`nsh/keymap`), then
    // reported. On a control, Return and Space fire only the focus' own.
    // A key a field heard first keeps the match made before the field
    // acted on it, as the native targets match shortcuts before the field.
    const found = fieldKey ? fieldKey.found : this.shortcut(e, editing, control);
    if (found <= -3) {
      const id = -3 - found;
      this.call((w) => w.nsh_key_command(id));
    } else if (found !== -1) {
      e.preventDefault();
      e.stopPropagation();
      if (found >= 0) this.call((w) => w.nsh_key_command(found));
      return;
    }
    // A key no binding took that types text goes to the bindings of typed
    // characters (a list's typeahead), with the text in its case.
    if (found === -1 && this.typedKey(e, editing, control, fieldKey ? fieldKey.typed : undefined)) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    if (e.defaultPrevented || composes(e)) return;
    // A listening view's typing keys go to `onTextInput` (its hidden input
    // proxy's `beforeinput`), not as raw keys, as a field's are.
    if (
      focus?._imeOwner &&
      !e.ctrlKey && !e.altKey && !e.metaKey &&
      (e.key?.length === 1 || e.key === "Dead")
    ) return;
    // A key the focus hears as a raw transition goes to the core with the
    // browser's own logical key and DOM code, and its canonical
    // shortcut stroke for `captureKeys`; a mounted capture rule takes it
    // before the browser's defaults, as the native backends do. The core
    // answers from its own logical tree (an overlay's ancestors included).
    // Native fields, pages and videos keep their own keys.
    const keyView = this.keyFocusView(e);
    if (keyView && this.keyInterest(keyView) && this.rawKey(keyView, true, e, keyCode(e))) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    // Then they press the control (`nsh_core::input::presses_focused_control`):
    // a binding of Return elsewhere does not act instead of the control the
    // focus was moved to.
    if (control && plain && (e.key === "Enter" || e.key === " ")) {
      e.preventDefault();
      e.stopPropagation();
      if (e.repeat) return;
      // Return presses at once, Space when it is released, as buttons do.
      this.keyPress = { press: link ?? focus, states: this.ancestors(focus).filter((v) => v._tracked & PRESSED) };
      this.pressIn(this.keyPress);
      for (const v of this.keyPress.states) this.setState(v, PRESSED, true);
      if (e.key === "Enter") this.keyPressEnd(true);
      return;
    }
    if (e.key === "Tab" && !e.ctrlKey && !e.altKey && !e.metaKey && (this.overlayTab(e.shiftKey, focus) || this.trapTab(e.shiftKey, focus))) {
      e.preventDefault();
      return;
    }
    const dialog = this.dialogs?.[this.dialogs.length - 1];
    if (dialog) {
      if (e.key === "Escape") {
        e.preventDefault();
        dialog._cancel();
      }
      return;
    }
    if (editing) {
      // Escape leaves the field; in the newest modal it goes back there
      // instead, as native dialogs close on the first Escape.
      if (e.key === "Escape" && plain && focus.classList.contains("nsh-field")) {
        e.preventDefault();
        if (!(this.topModal()?.contains(focus) && this.defaultBack())) focus.blur();
      }
      return;
    }
    if (inRoot && plain && ((e.key === "F10" && e.shiftKey) || (e.key === "ContextMenu" && !e.shiftKey))) {
      // Prevent the native default when handled, so browsers that also
      // generate contextmenu do not open the same menu twice.
      if (this.contextMenu(e, true)) return;
    }
    if (this.selectionKey(e)) return;
    const backKey = e.key === "BrowserBack" || (e.altKey && !APPLE && e.key === "ArrowLeft") || (e.metaKey && APPLE && e.key === "[") || (e.metaKey && APPLE && e.key === "ArrowLeft" && !e.altKey && !e.ctrlKey && !e.shiftKey);
    if ((e.key === "Escape" && plain) || backKey) {
      // With history the browser goes back itself on its keys (`popState`).
      if (backKey && this.history) return;
      if (this.back()) e.preventDefault();
      return;
    }
    if (plain && !focus?.closest?.("video") && this.scrollKey(e, inRoot ? focus : null)) e.preventDefault();
  }

  /** Tab (`back`: with Shift) in the newest alert or modal: past its last
   * stop (its first going back), or from outside it, the focus wraps around
   * to the stop at its other end, as on the native targets; it never leaves
   * for the page or the views behind. True when it moved the focus. */
  trapTab(back, focus) {
    const modal = this.dialogs?.[this.dialogs.length - 1] ?? this.topModal();
    if (!modal) return false;
    const stops = [...modal.querySelectorAll(TAB_STOPS)]
      .filter((el) => el.tabIndex >= 0 && !el.disabled && !el.closest("[inert]") && el.getClientRects().length > 0);
    if (!stops.length) return false;
    const at = stops.indexOf(focus?.closest?.(TAB_STOPS) ?? focus);
    const inside = at >= 0 && modal.contains(focus);
    if (inside && (back ? at > 0 : at < stops.length - 1)) return false;
    stops[back ? stops.length - 1 : 0].focus();
    return true;
  }

  /** Tab (`back`: with Shift) while overlays shown are placed in the Tab
   * order (`ViewProps::tab_after`, `tabAfter`): their views are at the end
   * of the root (or of the newest modal), but their content comes right
   * after the view the core names, as the other backends order it
   * (`nsh_core::input::tab_order`): a popover's content follows its
   * trigger. Where that order and the DOM's agree, the browser moves the
   * focus itself; elsewhere this does. In a modal the focus wraps around,
   * as `trapTab` has it; out of the page, the browser takes it from the
   * last stop, with those overlays passed over. True when it moved the
   * focus. */
  overlayTab(back, focus) {
    if ((!this.tabAfters?.size && !this.restacked) || this.dialogs?.length) return false;
    const tabAfters = this.tabAfters ?? new Set();
    for (const el of tabAfters) if (!el.isConnected) tabAfters.delete(el);
    const modal = this.topModal();
    const scope = modal ?? this.root;
    const overlays = [...tabAfters].filter((el) => scope.contains(el));
    if (!overlays.length && !this.restacked) return false;
    const order = this.tabStops(scope, true);
    if (!scope.contains(focus)) {
      // From outside the modal: to the stop at its end the key goes to.
      if (!modal || !order.length) return false;
      order[back ? order.length - 1 : 0].focus();
      return true;
    }
    const stop = focus?.closest?.(TAB_STOPS) ?? focus;
    const at = order.indexOf(stop);
    if (at < 0) return false;
    const dom = this.tabStops(scope, false);
    const near = dom[dom.indexOf(stop) + (back ? -1 : 1)];
    let next = order[at + (back ? -1 : 1)];
    if (!next && modal) next = order[back ? order.length - 1 : 0];
    if (!next) {
      // Out of the page: past the overlays the DOM puts after this stop
      // (they came before it), until the browser has moved the focus.
      if (!near) return false;
      const passed = overlays.filter((el) => !el.inert && !el.contains(stop));
      // And the stops before it in the tree a `zIndex` put after it in the
      // DOM (#6276).
      if (this.restacked) {
        for (const el of back ? order.slice(at + 1) : order.slice(0, at)) {
          if (!el.inert && !el.contains(stop)) passed.push(el);
        }
      }
      for (const el of passed) el.inert = true;
      setTimeout(() => {
        for (const el of passed) el.inert = false;
        // A modal shown since makes what is under it inert again.
        if (this.dialogs?.length || this.topModal()) this.scopeFocus();
      });
      return false;
    }
    if (next === near) return false;
    next.focus();
    return true;
  }

  /** The Tab stops under `scope`, in DOM order (a scroll view's content
   * in its `reading-order` where the browser reads it so: not in a
   * sleeping view, `orderReading`), with overlays placed after the view
   * their `tabAfter` names when `placed`, as `nsh_core::input::tab_order`
   * walks: right after it, before its children; one whose view is not met
   * stays where it is. */
  tabStops(scope, placed) {
    const out = [];
    const waiting = new Map();
    const visit = (el) => {
      if (el.inert) return;
      if (el.matches(TAB_STOPS) && el.tabIndex >= 0 && !el.disabled && el.getClientRects().length > 0) out.push(el);
      let children = [...el.children];
      if (el.classList.contains("nsh-reading") && getComputedStyle(el).readingFlow === "source-order") {
        children.sort((a, b) => (Number(a.style?.readingOrder) || 0) - (Number(b.style?.readingOrder) || 0));
      } else if (placed && this.restacked) {
        // Views a `zIndex` moved after their siblings go back to their
        // place in the tree (`op_tord`); other elements keep theirs.
        const slots = [];
        const views = [];
        children.forEach((child, i) => {
          if (child._order != null) {
            slots.push(i);
            views.push(child);
          }
        });
        views.sort((a, b) => a._order - b._order);
        slots.forEach((slot, i) => (children[slot] = views[i]));
      }
      const rest = [];
      const overlays = [];
      for (const child of children) {
        const after = placed && child._tabAfter != null ? this.view(child._tabAfter) : null;
        if (!after) {
          rest.push(child);
          continue;
        }
        overlays.push([after, child]);
        const list = waiting.get(after);
        if (list) list.push(child);
        else waiting.set(after, [child]);
      }
      const own = waiting.get(el);
      if (own) {
        waiting.delete(el);
        for (const overlay of own) visit(overlay);
      }
      for (const child of rest) visit(child);
      // Not met under this view: where they are.
      for (const [after, overlay] of overlays) {
        const list = waiting.get(after);
        const i = list ? list.indexOf(overlay) : -1;
        if (i < 0) continue;
        list.splice(i, 1);
        if (!list.length) waiting.delete(after);
        visit(overlay);
      }
    };
    visit(scope);
    return out;
  }

  keyUp(e) {
    if (this.wasm) this.modifiersChanged(e);
    // The release of a key the core reports on the focused view: it decides
    // anew whether the mounted capture policy matches this transition
    // (`nsh_key_event`), as a browser delivers the release to whatever has
    // the focus now.
    let captured = false;
    const activeIme = document.activeElement?._imeOwner ? document.activeElement : null;
    if (activeIme && (activeIme._composing || composes(e))) return;
    if (this.wasm && !e.isComposing && e.keyCode !== 229 && this.takesKeys()) {
      const keyView = this.keyFocusView(e);
      if (keyView && this.keyInterest(keyView)) captured = this.rawKey(keyView, false, e, keyCode(e));
    }
    if (captured) {
      e.preventDefault();
      e.stopPropagation();
      // A release the policy took cancels what an uncaptured press armed
      // (Space down, Shift pressed, Space released): no onPress, and the
      // pressed states clear. Another key's captured release leaves it.
      if (e.key === " " && this.keyPress) this.keyPressEnd(false);
      return;
    }
    if (e.key === " " && this.keyPress) this.keyPressEnd(true);
  }

  keyPressEnd(inside) {
    const p = this.keyPress;
    this.keyPress = null;
    this.pressOut(p, inside);
    for (const v of p.states) this.setState(v, PRESSED, false);
  }

  /** The selectable text `el` is in. */
  selectableText(el) {
    return el?.closest(".nsh-selectable") ?? this.textAt(el);
  }

  /** Per-pass caches shared across selection text, bounds and start helpers. */
  _selectionContext(knownArea = null) {
    const rects = new Map();
    const areaScales = new Map();
    const areas = new Map();
    const selectable = new Map();
    const ancestorHidden = new Map();
    const inlineOrders = new Map();
    return {
      rect(el) {
        let r = rects.get(el);
        if (!r) { r = el.getBoundingClientRect(); rects.set(el, r); }
        return r;
      },
      areaScale(area) {
        let s = areaScales.get(area);
        if (s === undefined) {
          s = area.offsetHeight ? this.rect(area).height / area.offsetHeight : 1;
          areaScales.set(area, s);
        }
        return s;
      },
      areaOf: (el) => {
        if (knownArea) return knownArea;
        if (areas.has(el)) return areas.get(el);
        const a = this.areaOf(el);
        areas.set(el, a);
        return a;
      },
      isSelectable: (run) => {
        const parent = run.parentNode;
        if (parent && selectable.has(parent)) return selectable.get(parent);
        const ok = !!this.selectableText(run);
        if (parent) selectable.set(parent, ok);
        return ok;
      },
      // Of a text with inline views: the run copied right before each text in
      // it but the first (`before`), and the one copied last (`last`).
      inlineOrder: (text) => {
        let order = inlineOrders.get(text);
        if (order) return order;
        order = { before: new Map(), last: null };
        for (const [run] of copyOrder([...text.querySelectorAll(".nsh-run")].map((run) => [run]), null)) {
          const { last, before } = order;
          if (last && last.parentNode !== run.parentNode) before.set(run.parentNode, last);
          order.last = run;
        }
        inlineOrders.set(text, order);
        return order;
      },
      ancestorHidden,
    };
  }

  /** Whether `run` is hidden via `visibility: hidden` without forcing a
   * `getComputedStyle` layout/style recalc per run. */
  _isRunHidden(run, ancestorHidden) {
    const own = run.style?.visibility;
    if (own === "hidden") return true;
    if (own === "visible") return false;
    if (run._styleClass && CLASSES.hidden.has(run._styleClass)) return true;
    let el = run.parentNode;
    const chain = [];
    let hidden = false;
    while (el && el !== this.root) {
      if (ancestorHidden?.has(el)) {
        hidden = ancestorHidden.get(el);
        break;
      }
      const v = el.style?.visibility;
      if (v === "hidden" || el.classList?.contains("nsh-hidden") || (el._class && CLASSES.hidden.has(el._class))) {
        hidden = true;
        break;
      }
      if (v === "visible") {
        hidden = false;
        break;
      }
      if (ancestorHidden) chain.push(el);
      el = el.parentNode;
    }
    if (ancestorHidden) for (const node of chain) ancestorHidden.set(node, hidden);
    return hidden;
  }

  /** Whether `run` is the first `.nsh-run` child of its parent element. */
  _isFirstRun(run) {
    if (run._run != null) return run._run === 0;
    const parent = run.parentNode;
    if (!parent) return false;
    for (let el = parent.firstElementChild; el; el = el.nextElementSibling) {
      if (el.classList?.contains("nsh-run")) return el === run;
    }
    return false;
  }

  /** The last `.nsh-run` inside `root` in document order, or null. */
  _lastRunInside(root) {
    let cur = root.lastElementChild;
    while (cur) {
      if (cur.classList?.contains("nsh-run")) return cur;
      if (cur.lastElementChild) {
        cur = cur.lastElementChild;
        continue;
      }
      while (cur && cur !== root && !cur.previousElementSibling) cur = cur.parentElement;
      if (!cur || cur === root) break;
      cur = cur.previousElementSibling;
    }
    return null;
  }

  /** The run before text `el` inside `stop` in the order texts are copied
   * in (the document's, but in a text with inline views: `copyOrder`), or
   * null. */
  _previousRunBefore(el, stop, ctx) {
    const outer = outermostInline(el, stop);
    if (outer && outer !== el) {
      const before = ctx.inlineOrder(outer).before.get(el);
      if (before) return before;
    }
    let cur = outer ?? el;
    while (cur && cur !== stop) {
      let sib = cur.previousElementSibling;
      while (sib) {
        const last = sib.classList?.contains("nsh-run") ? sib : this._lastRunInside(sib);
        if (last) {
          const text = outermostInline(last.parentNode, stop);
          return text ? ctx.inlineOrder(text).last : last;
        }
        sib = sib.previousElementSibling;
      }
      cur = cur.parentElement;
    }
    return null;
  }

  /** The list marker of a single selectable text `el` in `area` (same rule
   * as {@link listMarkers}), found in O(1) via reverse sibling walk instead
   * of scanning every `.nsh-run` in the document. */
  _markerFor(el, area, ctx) {
    if (!area) return null;
    const prevRun = this._previousRunBefore(el, area, ctx);
    if (!prevRun) return null;
    const c = prevRun.parentNode;
    if (!c || ctx.areaOf(c) !== area || ctx.isSelectable(prevRun)) return null;
    const text = c.textContent.trim();
    if (!text || [...text].length > 4 || text.includes("\n")) return null;
    const scale = ctx.areaScale(area);
    const at = ctx.rect(c);
    const frame = ctx.rect(el);
    const beside = at.right <= frame.left + scale && at.top < frame.top + 24 * scale && frame.top < at.bottom;
    return beside ? text : null;
  }

  /** Narrowest list of `.nsh-run` elements under `scope` that can intersect
   * `range`, using `range.commonAncestorContainer` when it lies within `scope`. */
  _runsForRange(scope, range) {
    const common = range.commonAncestorContainer;
    if (common && scope.contains(common)) {
      const commonEl = common.nodeType === 1 ? common : common.parentElement;
      if (commonEl) {
        const single = commonEl.closest?.(".nsh-run");
        if (single && scope.contains(single)) return [single];
        const inside = commonEl.querySelectorAll(".nsh-run");
        if (inside.length) return inside;
        const host = this.selectableText(commonEl);
        if (host && scope.contains(host)) {
          const run = host.querySelector(":scope > .nsh-run");
          if (run?._copyOnly) return [run];
        }
        return inside;
      }
    }
    return scope.querySelectorAll(".nsh-run");
  }

  /** The list marker of each selectable text (as
   * `nsh_core::selection::marker_of`): the last unselectable text of its
   * area before it, when that is short (up to 4 characters, one line) and
   * drawn to its left on its first row (a list item's `•`, `2.` or `a)`). */
  listMarkers(only = null) {
    const out = new Map();
    const ctx = this._selectionContext(only && only.classList?.contains("nsh-area") ? only : null);
    let chrome = null;
    let last = null;
    for (const run of (only ?? this.root).querySelectorAll(".nsh-run")) {
      const el = run.parentNode;
      if (el === last) continue;
      last = el;
      const area = ctx.areaOf(el);
      if (!area) continue;
      if (!ctx.isSelectable(run)) {
        chrome = { el, area };
        continue;
      }
      if (!chrome) continue;
      const { el: c, area: chromeArea } = chrome;
      chrome = null;
      if (chromeArea !== area) continue;
      const text = c.textContent.trim();
      if (!text || [...text].length > 4 || text.includes("\n")) continue;
      const scale = ctx.areaScale(area);
      const at = ctx.rect(c);
      const frame = ctx.rect(el);
      const beside = at.right <= frame.left + scale && at.top < frame.top + 24 * scale && frame.top < at.bottom;
      if (beside) out.set(el, text);
    }
    return out;
  }

  /** What copying the selection in text gives: its runs in order, each
   * line's break after its last run (`_after`) and a newline between
   * texts; absolutely placed runs would each be a line of their own. In a
   * selectable view, texts on one row (their boxes overlap vertically: a
   * table's cells) are joined by a tab instead, a text that continues the
   * one before it (`continuesText`: a wrapped line's later part) by
   * nothing, attachments (which the runs do not hold) give their copy texts
   * (`copyText`) where the layout put them among the runs, and hidden runs
   * are left out, as the native platforms copy. */
  copyText(e) {
    if (e.target.closest?.(".nsh-field")) return;
    const out = this.selectedText();
    // Nothing selectable selected, or hidden characters only: the
    // clipboard keeps what it has.
    if (!out) return;
    e.preventDefault();
    e.clipboardData.setData("text/plain", out);
  }

  /** Internal selection extraction returning both the copied text and the
   * visible reached runs so `areaSelectionChanged` can compute bounds and
   * start offset without re-scanning the DOM. `begin` is the first thing
   * copied: which of a run's `parts` it is in, and how much of that part
   * is copied. Given one (`find`) instead of a range, all of `only` is
   * copied, as far as it takes to know where that is in it: `start`. */
  _selectedText(only, range, trim, ctx, find = null) {
    const scope = only ?? this.root;
    const rows = [];
    let last = null;
    let lastArea = null;
    let lastBox = null;
    let found = false;
    let begin = null;
    let place = null;
    const write = (run, part, s, skipped = 0) => {
      if (!s) return;
      found = true;
      begin ??= { run, part, length: s.length, skipped };
      const area = ctx.areaOf(run.parentNode);
      if (last !== run.parentNode) {
        const box = area ? ctx.rect(run.parentNode) : null;
        const cells = rows.at(-1)?.cells;
        if (last && area && area === lastArea && run.parentNode._props?.continuesText) {
          cells[cells.length - 1] = cells.at(-1).replace(/\n$/, "");
        } else if (last && area && area === lastArea && box.top < lastBox.bottom && lastBox.top < box.bottom) {
          cells[cells.length - 1] = cells.at(-1).replace(/\n$/, "");
          cells.push("");
        } else {
          const scale = area ? ctx.areaScale(area) : 1;
          const gap = !!last && !!area && area === lastArea && (box.top - lastBox.bottom) / scale >= BLOCK_BREAK - 0.5;
          rows.push({ cells: [""], gap });
        }
        last = run.parentNode;
        lastArea = area;
        lastBox = box;
      }
      const cells = rows.at(-1).cells;
      cells[cells.length - 1] += s;
      if (find?.run === run && find.part === part) {
        // Characters and an attachment-only text's copies are taken from an
        // offset on, copy texts beside characters up to their end.
        const at = part === "text" || run._copyOnly ? find.skipped : s.length - find.length;
        place = { row: rows.length - 1, cell: cells.length - 1, at: cells.at(-1).length - s.length + at };
      }
    };
    const visibleRuns = [];
    /** Copies `reached`, the runs reached in one text (and its inline views). */
    const take = (reached, inline) => {
      const covered = new Map();
      for (const [run, , from, to] of reached) {
        if (run._start == null || !run.parentNode._copyTexts) continue;
        const span = covered.get(run.parentNode);
        const start = run._start + from, end = run._start + Math.max(from, to);
        covered.set(run.parentNode, span ? [Math.min(span[0], start), Math.max(span[1], end)] : [start, end]);
      }
      for (const [run, text, from, to, slots] of inline ? copyOrder(reached, range) : reached) {
        if (run._copyOnly) {
          if (this._isRunHidden(run, ctx.ancestorHidden)) continue;
          if (this._isFirstRun(run)) {
            const marker = this._markerFor(run.parentNode, ctx.areaOf(run.parentNode), ctx);
            if (marker) write(run, "marker", marker + " ");
          }
          visibleRuns.push(run);
          const copies = (before, start, end) => copiesAround(run.parentNode._copyTexts, run._run, before, start, end);
          write(run, "before", copies(true, ...slots), copies(true, 0, slots[0]).length);
          write(run, "after", copies(false, ...slots), copies(false, 0, slots[0]).length);
          continue;
        }
        const span = covered.get(run.parentNode);
        // A text taken from its start gets its list marker before it.
        if (from === 0 && from < to && this._isFirstRun(run)) {
          const area = ctx.areaOf(run.parentNode);
          const marker = this._markerFor(run.parentNode, area, ctx);
          if (marker) write(run, "marker", marker + " ");
        }
        const copies = (before) => span ? copiesAround(run.parentNode._copyTexts, run._run, before, span[0], span[1]) : "";
        write(run, "before", copies(true));
        if (from < to) {
          found = true;
          // A hidden run (`visibility: hidden` on a span) keeps its place
          // but is not copied; the line's break after it still is.
          if (!this._isRunHidden(run, ctx.ancestorHidden)) {
            visibleRuns.push(run);
            const copied = (s) => (ctx.areaOf(run.parentNode) ? s.replaceAll(ATTACHMENT, "") : s);
            write(run, "text", copied(text.slice(from, to)), copied(text.slice(0, from)).length);
          }
        }
        write(run, "after", copies(false));
        if (from < to && to === text.length && run._after) write(run, "break", run._after);
      }
    };
    // Text by text: a text with inline views goes with all the texts in them.
    let reached = [];
    let text = null;
    let inline = null;
    for (const run of find ? scope.querySelectorAll(".nsh-run") : this._runsForRange(scope, range)) {
      if (!(find || run._copyOnly || range.intersectsNode(run)) || !ctx.isSelectable(run)) continue;
      // A link's characters are in a span inside the run; edge joiners
      // (`_join`) shape cursive runs in the DOM without being copied.
      const lead = (run._join & 1) ? 1 : 0;
      const tail = (run._join & 2) ? 1 : 0;
      const drawn = run.textContent;
      const chars = lead || tail ? drawn.slice(lead, drawn.length - tail) : drawn;
      // One of an attachment-only text has none: its attachments are copied.
      const span = !run._copyOnly ? null : find ? [0, Infinity] : copyOnlySpan(run.parentNode, range);
      if (!chars && !span) continue;
      if (run.parentNode !== text) {
        text = run.parentNode;
        const outer = this.inlining ? outermostInline(text, this.root) : null;
        if (reached.length && !(outer && outer === inline)) {
          take(reached, inline);
          reached = [];
          // The breaks before a row depend on how many cells it has: what is
          // looked for is known to be where it is once a row follows its own.
          if (place && place.row < rows.length - 1) break;
        }
        inline = outer;
      }
      const at = (node, offset) => Math.max(0, Math.min(chars.length, runOffset(run, node, offset) - lead));
      const from = !find && run.contains(range.startContainer) ? at(range.startContainer, range.startOffset) : 0;
      const to = !find && run.contains(range.endContainer) ? at(range.endContainer, range.endOffset) : chars.length;
      reached.push([run, chars, from, to, span]);
    }
    take(reached, inline);
    if (!found) return null;
    let out = "";
    let start = 0;
    rows.forEach((row, n) => {
      if (n > 0) {
        const block = row.gap && row.cells.length === 1 && rows[n - 1].cells.length === 1;
        const breaks = block ? "\n\n" : "\n";
        while (!out.endsWith(breaks)) out += "\n";
      }
      if (place?.row === n) start = out.length + place.at + row.cells.slice(0, place.cell).reduce((sum, cell) => sum + cell.length + 1, 0);
      out += row.cells.join("\t");
    });
    return {
      text: trim ? out.replace(/\s+$/, "") : out,
      visibleRuns,
      begin,
      start,
    };
  }

  /** The selected text as {@link copyText} copies it, or null when nothing
   * selectable in this player is selected; within `only` (an element)
   * when given, of `given` (a range) instead of the selection when given. */
  selectedText(only = null, given = null) {
    let range = given;
    if (!range) {
      const sel = getSelection();
      if (!sel?.rangeCount || sel.isCollapsed || !this.root.contains(sel.anchorNode)) return null;
      range = sel.getRangeAt(0);
    }
    const ctx = this._selectionContext(only && only.classList?.contains("nsh-area") ? only : null);
    return this._selectedText(only, range, !given, ctx)?.text ?? null;
  }

  /** Where the selection starts in the copy of all of `area` (UTF-16
   * units): what maps it back to the document the area shows. That is
   * where the first thing it copies is in that copy, in the copy's own
   * order: the DOM's differs in a text with inline views (`copyOrder`). At
   * the start of a text it is after the break a copy puts before that
   * text, as on the native platforms. */
  _selectionStart(area, range, selInfo, ctx) {
    if (!area.contains(range.startContainer)) return 0;
    const { begin } = selInfo ?? this._selectedText(area, range, false, ctx) ?? {};
    return begin ? this._selectedText(area, null, false, ctx, begin).start : 0;
  }

  selectionStart(area) {
    const sel = getSelection();
    if (!sel?.rangeCount) return 0;
    const range = sel.getRangeAt(0);
    const ctx = this._selectionContext(area);
    return this._selectionStart(area, range, null, ctx);
  }

  /** The box around `runs` inside `range` in `area` (`[x, y, width, height]`
   * in the area's own points), or null when they show nowhere. */
  _selectionBoundsForRuns(area, range, runs, ctx) {
    let left = Infinity;
    let top = Infinity;
    let right = -Infinity;
    let bottom = -Infinity;
    for (const run of runs) {
      const rects = run._copyOnly ? [ctx.rect(run.parentNode)] : (() => {
        const part = document.createRange();
        part.selectNodeContents(run);
        if (run.contains(range.startContainer)) part.setStart(range.startContainer, range.startOffset);
        if (run.contains(range.endContainer)) part.setEnd(range.endContainer, range.endOffset);
        return part.getClientRects();
      })();
      for (const r of rects) {
        // The empty box at a line's end where the selection only reaches its break.
        if (r.width <= 0 || r.height <= 0) continue;
        left = Math.min(left, r.left);
        top = Math.min(top, r.top);
        right = Math.max(right, r.right);
        bottom = Math.max(bottom, r.bottom);
      }
    }
    if (left > right) return null;
    // In the area's own points: a transform around it (a scaled player,
    // a zoomed scroll view) scales what the browser measures on screen.
    const box = ctx.rect(area);
    const sx = area.offsetWidth ? box.width / area.offsetWidth : 1;
    const sy = area.offsetHeight ? box.height / area.offsetHeight : 1;
    return [(left - box.left) / sx, (top - box.top) / sy, (right - left) / sx, (bottom - top) / sy];
  }

  /** The box around the selection's characters in `area` (`[x, y, width,
   * height]` in the area, from its top left corner, as its layout places
   * it), or null when they show nowhere: the boxes of the selected parts of
   * the texts it reaches, united, as the native platforms report it
   * (`SelectionModel::selected_bounds`). */
  selectionBounds(area) {
    const sel = getSelection();
    if (!sel?.rangeCount || sel.isCollapsed) return null;
    const range = sel.getRangeAt(0);
    const ctx = this._selectionContext(area);
    const runs = [];
    for (const run of this._runsForRange(area, range)) {
      const hit = run._copyOnly ? !!copyOnlySpan(run.parentNode, range) : range.intersectsNode(run);
      if (!hit || !ctx.isSelectable(run)) continue;
      if (this._isRunHidden(run, ctx.ancestorHidden)) continue;
      runs.push(run);
    }
    return this._selectionBoundsForRuns(area, range, runs, ctx);
  }

  /** The document's selection changed: the selectable view it is in (the
   * outermost) hears its text (`onSelectionChange`) with the box around it
   * as of now (`bounds`, to which the core adds `pageBounds`), and one it
   * left hears "" (nothing selected), each only when its text or the box
   * changed (the same text selected elsewhere is a change). */
  areaSelectionChanged() {
    const sel = getSelection();
    const anchor = sel?.rangeCount ? sel.anchorNode : null;
    const inRoot = anchor && this.root.contains(anchor);
    const area = inRoot ? this.areaOf(anchor.nodeType === 1 ? anchor : anchor.parentElement) : null;
    const last = this._selectedArea;
    if (last && last !== area) {
      this._selectedArea = null;
      if (last._selectedText && last._events?.has("onSelectionChange") && last.isConnected) {
        this.event(last._id, "onSelectionChange", { text: "", start: 0, dragging: false });
      }
      last._selectedText = "";
      last._selectedBox = "";
      last._selectedDragging = false;
    }
    if (!area) return;
    this._selectedArea = area;
    if (!area._events?.has("onSelectionChange")) return;
    const collapsed = !sel?.rangeCount || sel.isCollapsed;
    const range = collapsed ? null : sel.getRangeAt(0);
    const customText = this.selectedText !== Player.prototype.selectedText;
    const customStart = this.selectionStart !== Player.prototype.selectionStart;
    const ctx = range ? this._selectionContext(area) : null;
    const selInfo = !customText && range ? this._selectedText(area, range, true, ctx) : null;
    const text = customText ? (this.selectedText(area) ?? "") : (selInfo?.text ?? "");
    const box = text
      ? (selInfo ? this._selectionBoundsForRuns(area, range, selInfo.visibleRuns, ctx) : this.selectionBounds(area))
      : null;
    const key = box ? box.join() : "";
    const dragging = Boolean(text && this._selectionDrag?.area === area);
    if (
      text === (area._selectedText ?? "")
      && key === (area._selectedBox ?? "")
      && dragging === (area._selectedDragging ?? false)
    ) return;
    area._selectedText = text;
    area._selectedBox = key;
    area._selectedDragging = dragging;
    const start = !text ? 0 : customStart ? this.selectionStart(area) : this._selectionStart(area, range, selInfo, ctx);
    const payload = { text, start, dragging };
    if (box) {
      const [x, y, width, height] = box;
      payload.bounds = { origin: { x, y }, size: { width, height } };
    }
    this.event(area._id, "onSelectionChange", payload);
  }

  /** Select all and Escape in selectable text with a selection: within it. */
  selectionKey(e) {
    const sel = getSelection();
    const anchor = sel?.anchorNode;
    const el = anchor?.nodeType === 1 ? anchor : anchor?.parentElement;
    // After select all in a selectable view the selection starts at the
    // view itself, outside its texts.
    const text = sel?.rangeCount && !sel.isCollapsed && anchor && this.root.contains(anchor)
      ? this.selectableText(el) ?? this.areaOf(el)
      : null;
    if (!text) return false;
    if (e.key === "a" && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey) {
      e.preventDefault();
      // In a selectable view: all of its texts, its lists' cells in
      // their rows' order.
      const area = this.areaOf(text);
      if (area) this.orderSelecting(area, true);
      sel.selectAllChildren(area ?? text);
      return true;
    }
    if (e.key === "Escape") {
      e.preventDefault();
      sel.removeAllRanges();
      return true;
    }
    return false;
  }

  /** Arrows (40 points), Page Up / Down and Space / Shift+Space (a page),
   * Home / End scroll the scroll view around the focus, else the one under
   * the pointer. */
  scrollKey(e, focus) {
    const k = e.key;
    const horizontal = k === "ArrowLeft" || k === "ArrowRight";
    if (!["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "PageUp", "PageDown", " ", "Home", "End"].includes(k)) return false;
    if (e.shiftKey && k !== " ") return false;
    let start = focus && focus !== this.root ? focus : null;
    if (!start && this.hover) start = document.elementFromPoint(this.hover[0], this.hover[1]);
    const chain = this.scrollChain(start);
    const el = chain.find((v) => !!v._horizontal === horizontal) ?? (horizontal ? null : chain[0]);
    if (!el) return false;
    const h = !!el._horizontal;
    const pos = h ? el.scrollLeft : el.scrollTop;
    const max = h ? el.scrollWidth - el.clientWidth : el.scrollHeight - el.clientHeight;
    const page = (h ? el.clientWidth : el.clientHeight) * 0.875;
    // The key's move, as `nsh_key_scroll` takes it: by points (0), by
    // pages (1), to the start (2), to the end (3).
    const [kind, amount] = { ArrowUp: [0, -40], ArrowLeft: [0, -40], ArrowDown: [0, 40], ArrowRight: [0, 40],
      PageUp: [1, -1], PageDown: [1, 1], " ": [1, e.shiftKey ? -1 : 1], Home: [2, 0], End: [3, 0] }[k];
    // Onward is to the left in a mirrored list; the arrows go where they point.
    const mirrored = !!el._mirrored;
    const d = [amount, mirrored ? -amount * page : amount * page, -pos, max - pos][mirrored && kind > 1 ? 5 - kind : kind];
    if (el._snapPoints) {
      if (kind === 2 || kind === 3) this.snapTo(el, el._snapPoints[(kind === 2) !== mirrored ? 0 : el._snapPoints.length - 1]);
      else this.snapStep(el, Math.sign(d));
    } else this.scrollSmoothly(el, h ? d : 0, h ? 0 : d, true);
    // A list follows its real end from here on (rows never rendered are
    // only estimated), and the other keys leave it.
    this.call((w) => w.nsh_key_scroll(el._id, kind, mirrored && kind === 0 ? -amount : amount));
    return true;
  }

  // Wheels and touchpads

  /** The scroll views around `target` that scroll, innermost first. */
  scrollChain(target) {
    const view = target ? this.viewOf(target) : null;
    return view ? this.ancestors(view).filter((v) => v._kind === "scroll" && v._behavior?.enabled !== false) : [];
  }

  /**
   * A wheel or touchpad scroll goes to the innermost scroll view along its
   * axis that can move that way (a vertical wheel scrolls a horizontal view
   * when no vertical one can), and stays on it until the scroll ends
   * (events 200 ms apart). Where the browser would scroll the same view, it
   * does (`wheelNatively`): its notches glide as every page's. Otherwise
   * notches glide here; Ctrl + wheel (a touchpad's pinch) pinches the view
   * under the pointer and never zooms the page.
   */
  wheel(e) {
    // A view listening to `onWheel` nearer than the scroll views under the
    // pointer takes the wheel: nothing scrolls, zooms or pinches.
    if (this.wheelEvent(e)) {
      e.preventDefault();
      return;
    }
    if (e.ctrlKey) {
      e.preventDefault();
      // Over a zoomable scroll view it zooms that, else it pinches.
      if (!this.wheelZoom(e)) this.wheelPinch(e);
      return;
    }
    const unit = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? this.size[1] : 1;
    let dx = e.deltaX * unit;
    let dy = e.deltaY * unit;
    if (e.shiftKey && !dx) [dx, dy] = [dy, 0];
    // A vertical wheel moves a horizontal view onward: to the left in a mirrored list.
    const onward = (v) => (v._mirrored ? -dy : dy);
    const now = performance.now();
    let lock = this.wheelLock;
    if (!lock || now - lock.t > 200 || !lock.el.isConnected) {
      const chain = this.scrollChain(e.target);
      const horizontal = Math.abs(dx) > Math.abs(dy);
      const can = (v, d) => {
        const h = !!v._horizontal;
        const pos = h ? v.scrollLeft : v.scrollTop;
        const max = h ? v.scrollWidth - v.clientWidth : v.scrollHeight - v.clientHeight;
        return d < 0 ? pos > 0.5 : d > 0 && pos < max - 0.5;
      };
      const el = chain.find((v) => !!v._horizontal === horizontal && can(v, horizontal ? dx : dy))
        ?? (horizontal ? null : chain.find((v) => v._horizontal && can(v, onward(v))));
      // The browser scrolls it itself, with its own smooth wheel and the
      // touchpad's momentum, when it would pick the same view: the
      // innermost along the scroll's axis (`overscroll-behavior: contain`
      // keeps the scroll on it at its edge, as `wheelLock` does), not
      // snapping (one snap point per scroll) and without a content layer
      // (zoom, pull to refresh), whose offsets are nsh's.
      const native = !!el && !el._snapPoints && !el._layerMoves
        && el === chain.find((v) => !!v._horizontal === horizontal);
      // Nothing to scroll: the page around may, unless a dialog or an
      // alert covers it.
      this.wheelLock = lock = el ? { el, total: 0, snapped: false, native } : null;
      if (!lock) {
        const edge = chain.find((v) => !!v._horizontal === horizontal && v._events?.has("onScrollIntent"));
        const d = horizontal ? dx : dy;
        if (edge && d !== 0) {
          this.event(edge._id, "onScrollIntent", { intent: "scroll", delta: d });
        }
        if (this.viewportDialogs && e.target.closest?.(".nsh-viewport")) e.preventDefault();
        return;
      }
    }
    lock.t = now;
    const el = lock.el;
    const d = el._horizontal ? dx || onward(el) : dy;
    if (d !== 0 && el._events?.has("onScrollIntent")) {
      this.event(el._id, "onScrollIntent", { intent: "scroll", delta: d });
    }
    if (lock.native) {
      this.wheelNatively(el);
      return;
    }
    e.preventDefault();
    if (el._snapPoints) {
      // One snap point per scroll.
      lock.total += d;
      if (!lock.snapped && Math.abs(lock.total) >= 20) {
        lock.snapped = true;
        this.snapStep(el, Math.sign(lock.total));
      }
      return;
    }
    // Wheel notches glide; touchpads move with the fingers.
    // Pixel-mode input may already contain touchpad inertia, including large
    // deltas. Its magnitude cannot distinguish a notch from a finger.
    const smooth = e.deltaMode !== 0;
    this.scrollSmoothly(el, el._horizontal ? d : 0, el._horizontal ? 0 : d, smooth);
  }

  /**
   * A wheel the browser scrolls `el` with (`wheel`): Chrome and Safari
   * send a mouse's notches in pixels, as a touchpad's deltas, so nsh could
   * not tell them apart and moved each notch at once, where every page
   * glides. The offsets reach the core as any scroll's do (`scrolled`).
   * A glide of the keys' stops where it is, without an end: the wheel's
   * scroll goes on from there. The end is the browser's `scrollend` once
   * no event came for 200 ms (`scrollEnded`: one scroll, as nsh's own
   * wheels end once), or 200 ms after the last scroll event where it sends
   * none (`waitCommandEnd`, which `scrolled` keeps waiting while it moves).
   */
  wheelNatively(el) {
    el._wheelAt = performance.now();
    const a = el._glide;
    if (a) {
      this.dropStep(a.frame);
      clearTimeout(a.timer);
      clearTimeout(a.watch);
      el._glide = null;
      this.drive(el, -1);
    }
    this.waitCommandEnd(el);
  }

  /**
   * `onWheel` of the nearest view around `e`'s target that listens; true
   * when it takes the wheel: no scroll view is nearer, nor is it one
   * (`input::wheel_listener`). One scroll stays where it went
   * (`input::WheelLatch`): a view that took it keeps it while it keeps
   * coming (events 200 ms apart, whichever way it turns, as `wheelLock`
   * keeps a scroll view's), and a scroll going on in a scroll view
   * (`wheelLock`) is only observed. Deltas are lines for
   * `DOM_DELTA_LINE`, points otherwise (a page is the viewport's height).
   */
  wheelEvent(e) {
    if (!this.wheelTracked?.size) return false;
    const now = performance.now();
    const held = this.wheelTaker;
    let el = null;
    let takes = false;
    if (held && now - held.t < 200
      && held.el.isConnected && held.el._events?.has("onWheel")) {
      el = held.el;
      takes = true;
    } else {
      [el, takes] = this.wheelListenerOf(e.target) ?? [null, false];
      if (takes && !e.ctrlKey) takes = this.wheelAlong(el, e);
      const lock = this.wheelLock;
      if (takes && lock && now - lock.t <= 200 && lock.el.isConnected) takes = false;
    }
    this.wheelTaker = takes ? { el, t: now } : null;
    if (!el) return false;
    const r = el.getBoundingClientRect();
    const z = this.cssZoom(el);
    const [pageX, pageY] = this.point(e);
    const page = e.deltaMode === 2 ? this.size[1] : 1;
    this.event(el._id, "onWheel", {
      position: { x: (e.clientX - r.left) / z, y: (e.clientY - r.top) / z },
      pagePosition: { x: pageX, y: pageY },
      delta: { x: e.deltaX * page, y: e.deltaY * page },
      deltaMode: e.deltaMode === 1 ? "lines" : "points",
      modifiers: { control: e.ctrlKey, alt: e.altKey, shift: e.shiftKey, platform: e.metaKey },
    });
    return takes;
  }

  /** Whether listener `el` takes wheel `e` along its axis
   * (`input::wheel_along`): a `panActivation` naming one axis takes only
   * wheels along it (Ctrl + wheel is checked by the caller); the others
   * reach the scroll views around it. */
  wheelAlong(el, e) {
    const a = el._props?.panActivation;
    if (!a) return true;
    const [ax, ay, fx, fy] = a;
    const way = this.panWay(a);
    const x = way ? way === "left" || way === "right" : ax != null || fy != null;
    const y = way ? !x : ay != null || fx != null;
    if (x === y) return true;
    let [dx, dy] = [e.deltaX, e.deltaY];
    if (e.shiftKey && !dx) [dx, dy] = [dy, 0];
    return (Math.abs(dx) > Math.abs(dy)) === x;
  }

  /** The nearest view around `target` listening to `onWheel`, and whether
   * it takes the wheel (`input::wheel_listener`): no scroll view is nearer,
   * nor is it one. */
  wheelListenerOf(target) {
    const view = this.viewOf(target);
    if (!view) return null;
    let scrollSeen = false;
    for (const el of this.ancestors(view)) {
      const scrolls = el._kind === "scroll";
      if (el._events?.has("onWheel")) return [el, !scrollSeen && !scrolls];
      scrollSeen ||= scrolls;
    }
    return null;
  }

  /** Moves `el` by (`dx`, `dy`), gliding there when `smooth`; once it
   * settles (no more input for 200 ms), `onScrollEnd`. */
  scrollSmoothly(el, dx, dy, smooth) {
    let a = el._glide;
    if (!a) {
      a = el._glide = { x: el.scrollLeft, y: el.scrollTop, frame: 0, timer: 0, last: 0 };
      this.drive(el, 1);
    }
    // Direct input takes over where the glide is displayed, not where it
    // was going. Keep fractional direct deltas between browser roundings.
    if (!smooth && a.frame) {
      [a.x, a.y] = a.at ?? [el.scrollLeft, el.scrollTop];
    }
    a.x = Math.min(Math.max(a.x + dx, 0), el.scrollWidth - el.clientWidth);
    a.y = Math.min(Math.max(a.y + dy, 0), el.scrollHeight - el.clientHeight);
    const settle = () => {
      if (a.frame || a.timer) return;
      el._glide = null;
      this.drive(el, -1);
      this.ownEnd(el);
    };
    if (!smooth) {
      this.dropStep(a.frame);
      a.frame = 0;
      el.scrollLeft = a.x;
      el.scrollTop = a.y;
    } else if (!a.frame) {
      a.last = performance.now();
      // Where the glide is: browsers round the offsets they are given.
      a.at = [el.scrollLeft, el.scrollTop];
      const step = (now) => {
        const k = 1 - Math.pow(0.75, (now - a.last) / 16.7);
        a.last = now;
        const x = a.at[0] + (a.x - a.at[0]) * k;
        const y = a.at[1] + (a.y - a.at[1]) * k;
        const done = Math.abs(a.x - x) < 0.5 && Math.abs(a.y - y) < 0.5;
        a.at = done ? [a.x, a.y] : [x, y];
        el.scrollLeft = a.at[0];
        el.scrollTop = a.at[1];
        a.frame = done ? 0 : this.askStep(el, step);
        if (done) settle();
      };
      a.frame = this.askStep(el, step);
    }
    // Its frames stopped (a hidden tab): it is where it was going, and
    // ends there.
    const watch = () => {
      if (!a.frame || el._glide !== a) return;
      if (performance.now() - a.last < 200) {
        a.watch = setTimeout(watch, 200);
        return;
      }
      this.dropStep(a.frame);
      a.frame = 0;
      a.at = [a.x, a.y];
      el.scrollLeft = a.x;
      el.scrollTop = a.y;
      settle();
    };
    clearTimeout(a.timer);
    a.timer = setTimeout(() => {
      a.timer = 0;
      clearTimeout(a.watch);
      if (a.frame) watch();
      else settle();
    }, 200);
  }

  /** Stops `el`'s glide where it is for a scroll command of the core's to
   * (`x`, `y`), as the native backends interrupt theirs: left running, its
   * next frame would put the offset back. The browser's `scrollend` after
   * the command's scroll ends the scroll it stopped; a command that leaves
   * the view where it is moves nothing, and no `scrollend` follows, so its
   * `onScrollEnd` is sent here. */
  stopGlide(el, x, y) {
    if (!this.cancelGlide(el)) return;
    if (this.scrolledTo(el, x, y)) {
      this.ownEnd(el);
    } else {
      // A fractional destination may round back to the current offset,
      // in which case the browser sends no scrollend. Moving commands
      // keep this fallback waiting through their scroll events.
      this.waitCommandEnd(el);
    }
  }

  /** Stops `el`'s glide where it is, for something that takes it over;
   * whether there was one. */
  cancelGlide(el) {
    const a = el._glide;
    if (!a) return false;
    this.dropStep(a.frame);
    clearTimeout(a.timer);
    clearTimeout(a.watch);
    el._glide = null;
    this.drive(el, -1);
    return true;
  }

  /** Stops a zoomable view's pan glide where it is, as a touch, a pinch or
   * a scroll command takes it over: its end runs once, as if its momentum
   * had run out. */
  stopPanGlide(el) {
    const a = el._panGlide;
    if (!a) return;
    this.dropStep(a.frame);
    a.end();
  }

  /** `ScrollTo` and `ScrollToEnd` of the core: puts `el` at (`x`, `y`),
   * animating it over `SCROLL_MS` when `animated`. */
  scrollCommand(el, x, y, animated) {
    el._applied++;
    this.settleMirrors();
    if (el._mirrored) x = el._mirrorMax - x;
    // A command takes over the view's pan momentum, as the native
    // backends interrupt theirs.
    this.stopPanGlide(el);
    if (!animated) {
      this.endScrollAnimation(el, false);
      this.stopGlide(el, x, y);
      const [left, top] = [el.scrollLeft, el.scrollTop];
      el.scrollTo({ left: x, top: y, behavior: "instant" });
      this.scrolledInFrame(el);
      // Held where it was by the ends of its content, it moved nothing, and
      // no scroll event follows: the core takes the view to be at (`x`, `y`)
      // until it is told, and shows the rows of a list there (none, past
      // the end of a short one).
      if (el.scrollLeft === left && el.scrollTop === top && (Math.abs(left - x) >= 1 || Math.abs(top - y) >= 1)) {
        this.reportHeld(el);
      }
      this.mirrorMoved(el);
      return;
    }
    // The animation below ends the scroll it takes over, so the glide
    // only stops.
    this.cancelGlide(el);
    this.animateScroll(el, x, y);
  }

  /** Reports where `el` is in the next frame, as a scroll event would: an
   * `onScroll` that scrolls past the end again must not run within itself. */
  reportHeld(el) {
    el._heldFrame ||= requestAnimationFrame(() => {
      el._heldFrame = 0;
      if (this.view(el._id) !== el) return;
      const x = (el._told = this.offsetX(el));
      this.call((w) => w.nsh_scroll(el._id, x, el.scrollTop - (el._pull ?? 0), el._applied));
    });
  }

  /** Moves `el` to (`x`, `y`) over `SCROLL_MS`, eased out cubically, as
   * the core animates a scroll of its own on the other platforms. A
   * command that retargets one in flight carries on from where it is, as
   * the core's `animate_to` does. */
  animateScroll(el, x, y) {
    let a = el._smooth;
    if (!a) {
      a = el._smooth = { fromX: 0, fromY: 0, x: 0, y: 0, start: 0, frame: 0, step: null, watch: 0 };
      a.step = (now) => this.stepScroll(el, a, now);
      el.classList.add("nsh-scroll-animating");
      this.drive(el, 1);
    }
    a.fromX = el.scrollLeft;
    a.fromY = el.scrollTop;
    a.x = x;
    a.y = y;
    a.start = performance.now();
    // Its frames stopped (a hidden tab): it is where it was going, and
    // ends there, as a glide's do (`scrollSmoothly`). One timer an
    // animation, not one a frame.
    clearTimeout(a.watch);
    a.watch = setTimeout(() => {
      el.scrollLeft = a.x;
      el.scrollTop = a.y;
      this.endScrollAnimation(el, true);
    }, SCROLL_MS + 200);
    if (!a.frame) a.frame = this.askStep(el, a.step);
  }

  /** One frame of `el`'s scroll animation (`animateScroll`). */
  stepScroll(el, a, now) {
    const t = Math.max(0, Math.min((now - a.start) / SCROLL_MS, 1));
    const k = 1 - (1 - t) ** 3;
    el.scrollLeft = a.fromX + (a.x - a.fromX) * k;
    el.scrollTop = a.fromY + (a.y - a.fromY) * k;
    if (t < 1) {
      a.frame = this.askStep(el, a.step);
      return;
    }
    a.frame = 0;
    this.endScrollAnimation(el, true);
  }

  /** `el`'s scroll animation is over: `reached` when it ran to its target,
   * which ends the scroll, rather than being taken over by input or a
   * command that does not animate. */
  endScrollAnimation(el, reached) {
    const a = el._smooth;
    if (!a) return;
    this.dropStep(a.frame);
    clearTimeout(a.watch);
    el._smooth = null;
    el.classList.remove("nsh-scroll-animating");
    this.drive(el, -1);
    if (reached) this.ownEnd(el);
  }

  /** Whether `el` is where a scroll to (`x`, `y`) leaves it: browsers
   * clamp the offsets of scrolls. A fractional destination they round
   * away from lands elsewhere, and ends on the fallback below. */
  scrolledTo(el, x, y) {
    const at = (to, pos, max) => Math.min(Math.max(to, 0), max) === pos;
    return at(x, el.scrollLeft, el.scrollWidth - el.clientWidth) && at(y, el.scrollTop, el.scrollHeight - el.clientHeight);
  }

  /** Ends a command rounded to the current offset when no browser event
   * follows; scroll events keep a moving command's fallback waiting. */
  waitCommandEnd(el) {
    clearTimeout(el._commandEnd);
    el._commandEnd = setTimeout(() => {
      this.scrollEnded(el);
      el._ownEnd = [el.scrollLeft, el.scrollTop];
    }, 200);
  }

  /** The snap point of a snapping view next to where it is towards `dir`
   * (0: the nearest). */
  snapPoint(el, dir) {
    const pos = el._horizontal ? el.scrollLeft : el.scrollTop;
    const points = el._snapPoints;
    if (dir > 0) return points.find((p) => p > pos + 1);
    if (dir < 0) return [...points].reverse().find((p) => p < pos - 1);
    return points.reduce((a, b) => (Math.abs(b - pos) < Math.abs(a - pos) ? b : a));
  }

  /** Scrolls a snapping view to its next snap point towards `dir`. */
  snapStep(el, dir) {
    if (dir) this.snapTo(el, this.snapPoint(el, dir));
  }

  /** Glides to snap point `target` as the momentum of a scroll (the
   * browser's `scrollend` ends it); false when it is there. */
  snapTo(el, target) {
    const h = !!el._horizontal;
    if (target == null || Math.abs(target - (h ? el.scrollLeft : el.scrollTop)) < 1) return false;
    el._momentum = true;
    el._momentumAt = el._scrolledAt = performance.now();
    this.scrollEvent(el, "onMomentumStart");
    el.scrollTo({ [h ? "left" : "top"]: target, behavior: "smooth" });
    return true;
  }

  /** Ctrl + wheel pinches the view under the pointer (animated values),
   * ending when the wheel stops for 150 ms. */
  wheelPinch(e) {
    let t = this.wheelPinchState;
    if (!t) {
      const view = this.viewOf(e.target);
      const el = view && this.ancestors(view).find((v) => v._gestures?.pinch);
      if (!el) return;
      t = this.wheelPinchState = { el, scale: 1, timer: 0 };
      this.call((w) => w.nsh_transform_gesture(el._id, 0, 0, 1));
    }
    t.scale *=
      e.deltaMode === 1
        ? Math.pow(ZOOM_STEP, -((e.deltaY * 16) / ZOOM_NOTCH))
        : e.deltaMode === 2 || Math.abs(e.deltaY) >= 50
          ? Math.pow(ZOOM_STEP, -Math.sign(e.deltaY))
          : Math.exp(-e.deltaY / 100);
    this.call((w) => w.nsh_transform_gesture(t.el._id, 0, 1, t.scale));
    clearTimeout(t.timer);
    t.timer = setTimeout(() => {
      this.wheelPinchState = null;
      this.call((w) => w.nsh_transform_gesture(t.el._id, 0, 2, t.scale));
    }, 150);
  }

  /** Counts what drives `el`'s scrolling here (zoomable views' pans,
   * glides, wheels, keys): meanwhile the browser's `scrollend` is not the
   * end. */
  drive(el, n) {
    el._driven = Math.max(0, (el._driven ?? 0) + n);
  }

  /** `onScrollEnd` of a scroll driven here; the browser's `scrollend`
   * that may follow at the same offset is not another. */
  ownEnd(el) {
    el._ownEnd = [el.scrollLeft, el.scrollTop];
    this.scrollEvent(el, "onScrollEnd");
  }

  scrollEvent(el, name) {
    // Snapping animated values that follow it settle, listened to or not.
    if (name === "onScrollEnd") this.call((w) => w.nsh_scroll_ended(el._id));
    if (el._events.has(name)) this.event(el._id, name, { x: this.offsetX(el), y: el.scrollTop });
  }

  /** Where `e` is in the coordinates of the root view it is on: the root,
   * or `layer`, a dialog over the window. `transform` is `layer`'s
   * (`pointTransform`), for a caller that maps several positions. */
  point(e, layer = this.windowLayer(e.target), transform = this.pointTransform(layer)) {
    const [left, top, sx, sy] = transform;
    return [e.clientX / sx - left, e.clientY / sy - top];
  }

  /**
   * Files and web links dragged in (`onFileDragEnter`, `onFileDragLeave`,
   * `onFileDrop`): the nearest view up from the one under the pointer that
   * listens takes the drag. Only there is the browser's default (opening
   * the file or link) cancelled; elsewhere the page behaves as without NSH.
   * Only `Files` and `text/uri-list` drags count; plain text drags are left
   * alone. Moving between a receiver's children enters and leaves nothing.
   */
  installFileDrop(root) {
    const hasType = (e, type) => [...(e.dataTransfer?.types ?? [])].includes(type);
    const hasFiles = (e) => hasType(e, "Files");
    const canDrop = (e) => hasFiles(e) || hasType(e, "text/uri-list");
    const receiver = (target) => {
      for (let el = target; el && el !== root.parentNode; el = el.parentNode) {
        if (el._events && FILE_DROP_EVENTS.some((n) => el._events.has(n))) return el;
      }
      return null;
    };
    let current = null;
    let leaveTimer = 0;
    const leave = () => {
      clearTimeout(leaveTimer);
      leaveTimer = 0;
      const old = current;
      current = null;
      if (old?._events.has("onFileDragLeave")) this.event(old._id, "onFileDragLeave");
    };
    const track = (e) => {
      if (!canDrop(e)) return;
      const el = receiver(e.target);
      clearTimeout(leaveTimer);
      leaveTimer = 0;
      if (el !== current) {
        leave();
        current = el;
        if (el?._events.has("onFileDragEnter")) {
          // Only the file types: the browser hides dragged files and links until the drop.
          const mimeTypes = [...e.dataTransfer.items].filter((i) => i.kind === "file").map((i) => i.type);
          this.fileDrop(el, 0, { mimeTypes, files: [] }, []);
        }
      }
      if (el?._events.has("onFileDrop")) {
        e.preventDefault();
        e.dataTransfer.dropEffect = "copy";
      }
    };
    root.addEventListener("dragenter", track);
    root.addEventListener("dragover", track);
    // A leave toward a child is followed at once by its enter: leave only
    // when none comes.
    root.addEventListener("dragleave", (e) => {
      if (!canDrop(e) || !current) return;
      clearTimeout(leaveTimer);
      leaveTimer = setTimeout(leave, 50);
    });
    root.addEventListener("drop", (e) => {
      if (!canDrop(e)) return;
      const el = receiver(e.target);
      const target = current;
      clearTimeout(leaveTimer);
      leaveTimer = 0;
      current = null;
      if (target && (target !== el || !el?._events.has("onFileDrop")) && target._events.has("onFileDragLeave")) this.event(target._id, "onFileDragLeave");
      if (!el?._events.has("onFileDrop")) return;
      e.preventDefault();
      if (!hasFiles(e)) {
        // Hover acceptance of `text/uri-list` is provisional because browsers
        // hide drag data until drop; if no acceptable link survives Rust's
        // `web_link`, an entered destination ends the drag with leave.
        const links = e.dataTransfer.getData("text/uri-list")
          .split(/\r?\n/)
          .map((u) => u.trim())
          .filter((u) => u && !u.startsWith("#"));
        const entered = target === el && el._events.has("onFileDragLeave");
        if (!links.length) {
          if (entered) this.event(el._id, "onFileDragLeave");
          return;
        }
        const [x, y] = this.point(e);
        this.fileDrop(el, 1, entered ? { mimeTypes: [], x, y, files: [], links, entered: true } : { mimeTypes: [], x, y, files: [], links }, []);
        return;
      }
      // The items are only readable in this handler: keep the `File`s now.
      // Directories are left out (their `File` has no bytes to read).
      const files = [];
      const mimeTypes = [];
      for (const item of e.dataTransfer.items) {
        if (item.kind !== "file") continue;
        mimeTypes.push(item.type);
        if (item.webkitGetAsEntry?.()?.isDirectory) continue;
        const file = item.getAsFile();
        if (file && files.length < FILE_DROP_LIMIT) files.push(file);
      }
      const [x, y] = this.point(e);
      const app = this.app;
      let budget = FILE_DROP_MAX_BYTES;
      Promise.all(files.map(async (f) => {
        if (f.size > budget) return null;
        budget -= f.size;
        try {
          return new Uint8Array(await f.arrayBuffer());
        } catch {
          return undefined;
        }
      })).then((buffers) => {
        if (app !== this.app) return;
        const parts = [];
        const meta = [];
        files.forEach((f, i) => {
          const b = buffers[i];
          if (b === undefined) return; // Unreadable: left out.
          if (b === null) console.warn(`nsh: the dropped ${f.name} is not read: past ${FILE_DROP_MAX_BYTES} bytes a drop`);
          meta.push({ name: f.name, type: f.type, size: b ? b.byteLength : f.size, read: !!b, lastModified: f.lastModified });
          if (b) parts.push(b);
        });
        buffers.length = 0;
        this.fileDrop(el, 1, { mimeTypes, x, y, files: meta }, parts);
      });
    });
  }

  /** Sends a file drag (`kind` 0: enter, 1: drop) of `el` to the engine,
   * with the read files' bytes, each file on its own (`withFiles`). */
  fileDrop(el, kind, info, parts) {
    const json = JSON.stringify(info);
    this.call(() => this.withStrings([json], (jp, jl) => this.withFiles(parts, (fp, fl) => this.wasm.nsh_file_drop(el._id, kind, jp, jl, fp, fl))));
  }

  /** Effective CSS zoom factor on `el` (accumulated through ancestors). */
  cssZoom(el) {
    if (el && typeof el.currentCSSZoom === "number" && el.currentCSSZoom > 0) return el.currentCSSZoom;
    if (typeof getComputedStyle !== "function") return 1;
    let z = 1;
    for (let node = el; node; node = node.parentElement) {
      const v = parseFloat(getComputedStyle(node).zoom);
      if (v > 0) z *= v;
    }
    return z;
  }

  /** The scale layer `layer` is drawn at (`scaleLayer`), including external CSS zoom. */
  layerScale(layer) {
    const [fx, fy] = (layer && this.frameScale) || [1, 1];
    const z = this.cssZoom(layer || this.root);
    return [fx * z, fy * z];
  }

  /** The top left of `el` in the coordinates `point` gives for `layer`. */
  corner(el, layer) {
    const r = el.getBoundingClientRect();
    const [left, top, sx, sy] = this.pointTransform(layer);
    return [r.left / sx - left, r.top / sy - top];
  }

  /** The dialog over the window (`viewportDialogs`) that `node` is in, if
   * any: a root view of its own, laid out in the window's coordinates. */
  windowLayer(node) {
    return this.viewportDialogs ? node?.closest?.(".nsh-modal.nsh-viewport") ?? null : null;
  }

  /** How `point` maps a client position for `layer`: `[left, top, sx, sy]`, `(x, y)`
   * being at `(x / sx - left, y / sy - top)`, where `left`, `top` is the top left
   * of the root, or of the window for a dialog over it (`layer`), whose motion
   * moves its views, not their layout. It reads the root's box and the CSS
   * zoom (without `currentCSSZoom`, every ancestor's computed style): a
   * pointer move reads it once for itself and its coalesced samples. */
  pointTransform(layer) {
    const [sx, sy] = this.layerScale(layer);
    if (layer) return [0, 0, sx, sy];
    const r = this.root.getBoundingClientRect();
    return [r.left / sx, r.top / sy, sx, sy];
  }

  touchEvent(phase, changedId, activated) {
    const points = [];
    for (const [id, p] of this.pointers) {
      if (!p.touchPath.length) continue;
      const target = p.touchPath[0];
      const view = this.view(target);
      const [left, top] = view ? this.corner(view, p.layer) : [0, 0];
      points.push({
        id, target, path: p.touchPath,
        pageX: p.x, pageY: p.y,
        x: p.x - left,
        y: p.y - top,
        changed: id === changedId,
        pointerType: p.pointerType,
        pressure: p.pressure, tiltX: p.tiltX, tiltY: p.tiltY,
        eraser: !!p.eraser, barrel: !!p.barrel,
        coalesced: id === changedId ? p.coalesced ?? [] : [],
      });
      if (id === changedId) p.coalesced = [];
    }
    if (!points.length) return;
    // The keys held when the changed pointer went down, as its press's.
    const modifiers = this.pointers.get(changedId)?.modifiers;
    const json = JSON.stringify({ phase, time: performance.now(), points, activated, modifiers });
    this.call(() => this.withStrings([json], (p, l) => this.wasm.nsh_touch(p, l)));
  }

  /** A click moves no keyboard focus to what it presses and selects
   * nothing, as in native apps, but ends a field's editing; fields, selectable text and hosted
   * pages and videos take it as usual. A touch moves the focus as the
   * browser does (a tap outside a field leaves it, and the keyboard
   * closes), unless its own press put the focus in a field (an editor's
   * text): the mouse events the browser makes of the touch would take the
   * focus to the pressable, and close the keyboard as it opens. */
  mouseDown(e) {
    // A tap whose press focused a field (a focus command or `autoFocus`,
    // `pressFocus`) keeps it, wherever the finger was: the mousedown the
    // browser makes of the tap would move the focus to the view tapped,
    // selectable text too (a terminal's rows), and the keyboard the focus
    // raised would close as it opens. A tap on another field takes it.
    if (this.lastPointer === "touch" && this.pressFocus && this.pressFocus === document.activeElement
        && !e.target?.closest?.(".nsh-field")) {
      e.preventDefault();
      return;
    }
    if (e.button === 0 && e.detail === 3 && this.selectParagraph(e.target)) {
      this.clearTextDrag();
      e.preventDefault();
      return;
    }
    if (this.editable(e.target)) return;
    // A press on an input around its field (its padding) is the field's,
    // as on Linux and Windows: it takes the focus there, from a click as it
    // goes down and from a tap as the finger lifts, as on the field itself.
    const field = this.viewOf(e.target)?._field;
    if (field && e.button === 0) {
      e.preventDefault();
      if (!document.hasFocus()) window.focus();
      field.focus();
      return;
    }
    if (this.lastPointer === "touch" && !(this.pressFocus && this.pressFocus === document.activeElement)) return;
    e.preventDefault();
    // A click anywhere else ends a field's editing, as on the desktops and
    // on a web page: a list's keys then reach the list, not the field. A
    // click in a `focusable={false}` view (a completion list, a format
    // toolbar) keeps it.
    const focus = document.activeElement;
    const view = this.viewOf(e.target);
    if (e.button === 0 && view && focus?.classList?.contains("nsh-field") && this.viewOf(focus)
        && !this.ancestors(view).some((v) => v._kind === "input" || v._props?.focusable === false)) {
      focus.blur();
    }
    // Which would also keep the keys from an app in an iframe.
    if (!document.hasFocus()) window.focus();
  }

  /** A triple click in selectable text selects the paragraph under it, as
   * on a page: the text's characters from its last hard break before the
   * press to the next. A browser selects the line instead (each line is
   * an absolutely placed run, a block of its own). False when `target` is
   * no selectable text's. */
  selectParagraph(target) {
    let run = target?.closest?.(".nsh-run");
    if (!run) {
      const candidate = this.selectableText(target)?.querySelector(":scope > .nsh-run");
      if (candidate?._copyOnly) run = candidate;
    }
    if (!run || !this.selectableText(run) || run.closest(".nsh-noselect")) return false;
    if (run._copyOnly) {
      const children = copyOnlyChildren(run.parentNode);
      if (!children.length) return false;
      const first = copyOnlyLeaf(children[0]);
      const last = copyOnlyLeaf(children[children.length - 1]);
      if (!first.parentNode || !last.parentNode) return false;
      const from = Array.prototype.indexOf.call(first.parentNode.childNodes, first);
      const to = Array.prototype.indexOf.call(last.parentNode.childNodes, last) + 1;
      this.clearTextDrag();
      getSelection()?.setBaseAndExtent(first.parentNode, from, last.parentNode, to);
      return true;
    }
    const [first, last] = paragraphRuns(run);
    const start = runEdge(first, false);
    const end = runEdge(last, true);
    if (!start || !end) return false;
    this.clearTextDrag();
    getSelection()?.setBaseAndExtent(...start, ...end);
    return true;
  }

  /** Marks `el` (or clears the previous element when null) as non-selectable
   * while a drag moves over its blank background beside its `.nsh-run` lines,
   * so native `mousemove` drag hit-testing skips the element instead of
   * snapping the selection back before `selectionchange` mends it. */
  setMendingText(el) {
    const prev = this._mendingText ?? null;
    if (prev === el) return;
    prev?.classList?.remove("nsh-mending");
    el?.classList?.add("nsh-mending");
    this._mendingText = el ?? null;
  }

  /** Starts tracking an active mouse text drag and attaches a capture-phase
   * `scroll` listener so autoscrolling or wheel-scrolling with a stationary
   * pointer keeps updating `.nsh-mending` and the mended selection. */
  startTextDrag(drag) {
    this.textDrag = drag;
    if (!this._textDragScroll && typeof window !== "undefined") {
      this._textDragScroll = () => this.textDragScroll();
      window.addEventListener?.("scroll", this._textDragScroll, { capture: true, passive: true });
    }
  }

  /** Ends any in-flight mouse text drag, detaches its temporary scroll
   * listener, and restores its temporary class. */
  clearTextDrag() {
    this.setMendingText(null);
    this.textDrag = null;
    if (this._textDragScroll && typeof window !== "undefined") {
      window.removeEventListener?.("scroll", this._textDragScroll, true);
      this._textDragScroll = null;
    }
  }

  /** The formula attachment pressed at viewport point (`x`, `y`) over `el`:
   * the text, the attachment's view in it, and how far into the view the
   * press is, so the selection's side can follow the pointer after a scroll.
   * Null when the press is on none. */
  _formulaAt(el, x, y) {
    if (!el || !this.root.contains(el)) return null;
    const own = this.selectableText(el);
    const text = own?.querySelector?.(":scope > .nsh-run")?._copyOnly ? own : this._copyOnlyTextInRow(el, y);
    const hit = text && this._nearestCopyOnlyChild(text, x, y);
    return hit ? { el: text, child: hit[0], relX: x - hit[1].left } : null;
  }

  /** Whether the pointer of `drag` was ever away from where it went down. A
   * scroll or a `selectionchange` before that extends no selection. */
  _dragMoved(drag) {
    return !!drag.moved || drag.from[0] !== drag.to[0] || drag.from[1] !== drag.to[1];
  }

  /** The pointer of the drag is at viewport point (`x`, `y`). */
  _dragTo(x, y) {
    const drag = this.textDrag;
    drag.to = [x, y];
    if (this._dragMoved(drag)) drag.moved = true;
  }

  /** The drag's starting caret: at the formula it started on, on the side the
   * pointer left it by, or the caret beside a text's lines, resolved and
   * cached once (while `drag.from` still matches the initial viewport layout
   * before scrolling). The cache is dropped cleanly if its node is later
   * detached or shortened. Null for a drag that started on a text's
   * characters: the browser's own anchor stands. */
  dragAnchor(drag) {
    if (drag.formula) {
      const { el, child, relX } = drag.formula;
      if (!child?.isConnected || !this.root.contains(child)) {
        drag.formula = null;
        return null;
      }
      const box = child.getBoundingClientRect();
      return this._copyOnlyCaretForChild(el, child, box, box.left + relX, drag.to[0], drag.to[1]);
    }
    if (!("anchor" in drag)) {
      const hit = document.elementFromPoint(drag.from[0], drag.from[1]);
      drag.formula = this._formulaAt(hit, drag.from[0], drag.from[1]);
      const el = drag.formula ? null : this.textBlankTarget(hit);
      drag.anchor = el ? textCaretAt(el, drag.from[0], drag.from[1]) : null;
      if (drag.formula) {
        drag.synthetic = true;
        return this.dragAnchor(drag);
      }
    }
    const anchor = drag.anchor;
    if (!anchor) return null;
    const [node, offset] = anchor;
    if (!node?.isConnected || !this.root.contains(node)
        || (node.nodeType === 3 && offset > node.data.length)) {
      drag.anchor = null;
      return null;
    }
    return anchor;
  }

  /** Returns `el` when it is a selectable text container inside this player
   * holding `.nsh-run` children (meaning a hit on `el` itself landed beside
   * its runs, not on one); null otherwise. */
  textBlankTarget(el) {
    if (!el || !this.root.contains(el) || !el.querySelector?.(":scope > .nsh-run") || !this.selectableText(el)) return null;
    return el;
  }

  /** The selectable text element directly under viewport point (`x`, `y`)
   * when that point is beside its `.nsh-run` lines (on the element itself,
   * not on a run); null otherwise. */
  textBlankAt(x, y) {
    return this.textBlankTarget(document.elementFromPoint(x, y));
  }

  /** Resolves the blank selectable text element for a pointer/mouse event,
   * reusing `e.target` when the event targets a DOM node to avoid an extra
   * `elementFromPoint` hit-test on long texts. */
  textBlankForEvent(e) {
    const t = e.target;
    if (t && t !== window && t !== document) return this.textBlankTarget(t);
    return this.textBlankAt(e.clientX, e.clientY);
  }

  /** A primary mouse button's press, moves, release and cancel: where a drag
   * that selects text went down and where it is (viewport points) while the
   * button is held. On the release the selection is mended once more, as
   * the drag left it. */
  textDragPointer(e) {
    if (e.type === "pointercancel") {
      if (!e.pointerType || e.pointerType === "mouse") this.clearTextDrag();
      return;
    }
    if (e.pointerType !== "mouse") return;
    if (e.type === "pointerdown") {
      this.clearTextDrag();
      if (e.button === 0 && this.editable(e.target)
          && !e.target?.closest?.(".nsh-field, .nsh-dialog-input, iframe, video")) {
        const from = [e.clientX, e.clientY];
        const pressed = this.textBlankForEvent(e);
        const anchor = pressed && !e.shiftKey ? textCaretAt(pressed, from[0], from[1]) : null;
        const drag = { from, to: [e.clientX, e.clientY], anchor };
        const formula = e.shiftKey || anchor ? null
          : this._formulaAt(e.target?.nodeType === 1 ? e.target : document.elementFromPoint(...from), ...from);
        // The browser anchors no selection on a formula: the drag makes it all.
        if (formula) Object.assign(drag, { formula, synthetic: true });
        // A press beside a text's lines puts the caret there before any move.
        else if (pressed) drag.pressed = pressed;
        this.startTextDrag(drag);
      }
      return;
    }
    if (!this.textDrag) return;
    if (e.type === "pointermove" && e.buttons != null && !(e.buttons & 1)) {
      this.clearTextDrag();
      return;
    }
    this._dragTo(e.clientX, e.clientY);
    if (e.type === "pointermove") {
      // A drag the browser selects nothing for has no `selectionchange` to mend.
      if ((this.textDrag.synthetic || !getSelection()?.rangeCount) && this.mendTextSelection()) this.areaSelectionChanged();
      return;
    }
    if (e.type === "pointerup") {
      if (this.mendTextSelection(this.textBlankForEvent(e))) this.areaSelectionChanged();
      this.clearTextDrag();
    }
  }

  /** Finds a single attachment-only selectable text wrapped by a small
   * centering row (e.g. a formula block's `scroll().horizontal()` ->
   * centering `view()`), in O(1) without scanning `.nsh-area`. */
  _copyOnlyTextInRow(el, y) {
    if (!el || el.classList?.contains("nsh-area") || !this.areaOf(el) || !this.areaGap(el)) {
      return null;
    }
    const soleChild = (node) => {
      let found = null;
      for (const child of node?.children ?? []) {
        const cls = child.classList;
        if (cls?.contains("nsh-inset") || cls?.contains("nsh-border") || cls?.contains("nsh-track")) {
          continue;
        }
        if (found) return null;
        found = child;
      }
      return found;
    };
    let cur = el;
    for (let depth = 0; depth < 2; depth++) {
      const single = soleChild(cur);
      if (!single) return null;
      const run = single.querySelector?.(":scope > .nsh-run");
      if (run?._copyOnly) {
        if (!this.selectableText(run)) return null;
        const box = single.getBoundingClientRect();
        return y >= box.top - 8 && y <= box.bottom + 8 ? single : null;
      }
      cur = single;
    }
    return null;
  }

  /** While a mouse drag moves over the blank background of a selectable text
   * element, suppresses native drag hit-testing on that element and mends
   * the selection synchronously before the browser updates it. */
  textDragMove(e) {
    if (!this.textDrag) return;
    if (e.buttons != null && !(e.buttons & 1)) {
      this.clearTextDrag();
      return;
    }
    this._dragTo(e.clientX, e.clientY);
    const el = getSelection()?.rangeCount ? this.textBlankForEvent(e) : null;
    this._setMendingBlank(el);
    if (el) this.mendTextSelection(el);
  }

  /** `setMendingText` for the blank text element `el` under a drag, but for
   * an attachment-only text: what it selects is its own children, which
   * would not be selectable with it. */
  _setMendingBlank(el) {
    this.setMendingText(el?.querySelector(":scope > .nsh-run")?._copyOnly ? null : el);
  }

  /** Re-evaluates `.nsh-mending` and the mended focus when a container scrolls
   * while a mouse text drag holds the pointer stationary (e.g. browser
   * autoscroll or wheel scrolling), so selection never freezes under
   * `.nsh-mending` and cleanly exits `.nsh-mending` if a run scrolls under
   * the pointer. */
  textDragScroll() {
    const drag = this.textDrag;
    const sel = getSelection();
    if (!drag || !sel || !this._dragMoved(drag)) return;
    const [x, y] = drag.to;
    const wasMending = this._mendingText != null;
    const el = sel.rangeCount ? this.textBlankAt(x, y) : null;
    this._setMendingBlank(el);
    if (!el && wasMending && !drag.synthetic) {
      const run = document.elementFromPoint(x, y)?.closest?.(".nsh-run");
      if (run && this.root.contains(run) && this.selectableText(run)) {
        const focus = runCaretAt(run, run.getBoundingClientRect(), x, y);
        if (!focus) return;
        const [a, ao] = this.dragAnchor(drag) ?? [sel.anchorNode, sel.anchorOffset];
        const [f, fo] = focus;
        if (a === sel.anchorNode && ao === sel.anchorOffset && f === sel.focusNode && fo === sel.focusOffset) return;
        sel.setBaseAndExtent(a, ao, f, fo);
        return;
      }
    }
    if (this.mendTextSelection(el)) this.areaSelectionChanged();
  }

  /** The view of attachment-only text `el` nearest viewport point (`x`, `y`)
   * and its box, or null when it has none. */
  _nearestCopyOnlyChild(el, x, y) {
    const children = copyOnlyChildren(el);
    if (!children.length) return null;
    let best = null;
    let bestDist = Infinity;
    for (const child of children) {
      const box = child.getBoundingClientRect();
      const dx = x < box.left ? box.left - x : x > box.right ? x - box.right : 0;
      const dy = y < box.top ? box.top - y : y > box.bottom ? y - box.bottom : 0;
      const d = dy * 1e6 + dx;
      if (d < bestDist) {
        bestDist = d;
        best = [child, box];
      }
    }
    return best;
  }

  /** The caret beside `child`, a view (at `box`) of attachment-only text `el`,
   * for a selection's end at `x` whose other end is at (`otherX`, `otherY`):
   * on the side that takes the attachment in. */
  _copyOnlyCaretForChild(el, child, box, x, otherX = x, otherY = box.top) {
    const leaf = copyOnlyLeaf(child);
    const parent = leaf.parentNode;
    if (!parent) return null;
    const idx = Array.prototype.indexOf.call(parent.childNodes, leaf);
    if (idx < 0) return null;
    const rtl = getComputedStyle(el).direction === "rtl";
    let after;
    if (x < box.left || x > box.right) {
      after = (x > box.right) !== rtl;
    } else if (otherY < box.top) {
      after = true;
    } else if (otherY > box.bottom) {
      after = false;
    } else if (Math.abs(otherX - x) < 4) {
      after = (Math.min(x, otherX) >= (box.left + box.right) / 2) !== rtl;
    } else {
      after = (x > otherX) !== rtl;
    }
    return [parent, after ? idx + 1 : idx];
  }

  _copyOnlyCaretAt(el, x, y, otherX = x, otherY = y) {
    const hit = this._nearestCopyOnlyChild(el, x, y);
    return hit ? this._copyOnlyCaretForChild(el, hit[0], hit[1], x, otherX, otherY) : null;
  }

  /** While a mouse drag selects text: an end of the selection whose point
   * is beside a text's lines (over the text's element, on none of its
   * runs) goes where that point is on the lines (`textCaretAt`). A browser
   * hit-tests such a point (past the end of a line, between two lines) to
   * the element, before every run, so a drag past the end of a short last
   * line selected back to the text's start. The selection is set only
   * when an end moves, so the `selectionchange` it makes mends nothing
   * and sets nothing again. An end on a formula, whose element holds no
   * characters, goes beside it, on the side that takes it in. `focusEl` is
   * the text element the pointer is beside the lines of, when the caller
   * knows it. True when the selection was set. */
  mendTextSelection(focusEl = null) {
    const drag = this.textDrag;
    const sel = getSelection();
    if (!drag || !sel) return false;
    const moved = this._dragMoved(drag);
    if (!moved && !(drag.pressed && sel.rangeCount)) return false;
    const anchor = this.dragAnchor(drag)
      ?? (sel.rangeCount ? [sel.anchorNode, sel.anchorOffset] : null);
    const copyOnlyFocus = (targetEl, tx, ty) => {
      if (drag.formula && drag.formula.el === targetEl && drag.formula.child?.isConnected) {
        const fBox = drag.formula.child.getBoundingClientRect();
        return this._copyOnlyCaretAt(targetEl, tx, ty, fBox.left + drag.formula.relX, (fBox.top + fBox.bottom) / 2);
      }
      if (anchor?.[0] && !targetEl.contains(anchor[0]) && typeof anchor[0].compareDocumentPosition === "function") {
        const pos = anchor[0].compareDocumentPosition(targetEl);
        if (pos & 4) return this._copyOnlyCaretAt(targetEl, tx, ty, drag.from[0], -Infinity);
        if (pos & 2) return this._copyOnlyCaretAt(targetEl, tx, ty, drag.from[0], Infinity);
      }
      return this._copyOnlyCaretAt(targetEl, tx, ty, drag.from[0], drag.from[1]);
    };
    const [tx, ty] = drag.to;
    let focusCaret = null;
    const el = moved ? focusEl ?? document.elementFromPoint(tx, ty) : null;
    if (!moved) {
      focusCaret = drag.anchor ?? textCaretAt(drag.pressed, tx, ty);
    } else if (el && this.root.contains(el)) {
      const own = this.selectableText(el);
      const beside = el.querySelector?.(":scope > .nsh-run");
      if (own?.querySelector?.(":scope > .nsh-run")?._copyOnly) {
        focusCaret = copyOnlyFocus(own, tx, ty);
      } else if (own && (drag.synthetic || !sel.rangeCount || beside)) {
        focusCaret = textCaretAt(beside ? el : own, tx, ty);
      } else {
        // A centered attachment-only text row (e.g. a formula block):
        // dragging from its horizontal margins hits the centering view.
        const rowText = this._copyOnlyTextInRow(el, ty);
        if (rowText) {
          focusCaret = copyOnlyFocus(rowText, tx, ty);
        } else if (drag.synthetic && this.areaOf(el) && this.areaGap(el)) {
          const area = this.areaOf(el);
          for (const dy of [-12, 12, -24, 24]) {
            const hit = document.elementFromPoint(tx, ty + dy);
            if (!hit || !this.root.contains(hit) || this.areaOf(hit) !== area) continue;
            const nearOwn = this.selectableText(hit);
            if (nearOwn?.querySelector?.(":scope > .nsh-run")?._copyOnly) {
              focusCaret = copyOnlyFocus(nearOwn, tx, ty + dy);
            } else if (nearOwn) {
              focusCaret = textCaretAt(nearOwn, tx, ty + dy);
            } else {
              const nearRow = this._copyOnlyTextInRow(hit, ty + dy);
              if (nearRow) focusCaret = copyOnlyFocus(nearRow, tx, ty + dy);
            }
            if (focusCaret) break;
          }
        }
      }
    }
    if (!focusCaret && drag.synthetic && drag.lastFocus) {
      const [node, offset] = drag.lastFocus;
      if (node.isConnected && this.root.contains(node) && offset <= (node.data ?? node.childNodes).length) {
        focusCaret = drag.lastFocus;
      }
    }
    const focus = focusCaret ?? (sel.rangeCount ? [sel.focusNode, sel.focusOffset] : null);
    if (!anchor?.[0] || !focus?.[0]) return false;
    if (focusCaret && (focus[0] !== anchor[0] || focus[1] !== anchor[1])) {
      drag.lastFocus = focus;
    }
    if (!sel.rangeCount && anchor[0] === focus[0] && anchor[1] === focus[1]) return false;
    if (sel.rangeCount && anchor[0] === sel.anchorNode && anchor[1] === sel.anchorOffset
        && focus[0] === sel.focusNode && focus[1] === sel.focusOffset) {
      return false;
    }
    sel.setBaseAndExtent(anchor[0], anchor[1], focus[0], focus[1]);
    return true;
  }

  pointerDown(e) {
    this.lastPointer = e.pointerType;
    // The field this press makes the app focus, if any (`mouseDown`).
    this.pressFocus = null;
    // A field's press that waited for a focus that never came (`pressOut`).
    this.dropFieldPress();
    // A press without a move still holds a button: a modifier key then
    // fires no hover move (`modifiersChanged`).
    if (e.pointerType === "mouse") this.hoverButtons = e.buttons;
    if (!this.trapped) Player.active = this;
    if (e.button > 0) {
      if (e.pointerType === "mouse") this.auxDown(e);
      return;
    }
    // A click with a modifier key on a link is the browser's, as a middle
    // click is: it opens the link in a new tab or window (the click
    // listener of `installInput` leaves it to the browser), so the link
    // does not also take the press and open it here.
    if (heldModifier(e) && e.target?.closest?.(LINK_SELECTOR)) return;
    if (e.pointerType === "mouse" && this.desktopUI && this.grabBar(e)) return;
    // A press in a selectable view may start or extend a selection: its
    // lists' cells are in their rows' order in the DOM first. Not a
    // touch's, which scrolls far more often than it selects (by a long
    // press): the cells would be put in order as every scroll starts.
    const pressed = e.pointerType === "touch" ? null : this.areaOf(e.target);
    if (pressed) this.orderSelecting(pressed, this.replacesSelection(e), e);
    // A drag selects in selectable text and fields instead of panning a
    // zoomable view.
    const selects = this.editable(e.target);
    if (this._selectionDrag == null && e.isPrimary !== false && this.areaSelects(e.target)) {
      this._selectionDrag = { id: e.pointerId, area: this.areaOf(e.target) };
    }
    // A press elsewhere clears a selection in text, as on a web page (the
    // browser does not, as presses here select nothing).
    const sel = getSelection();
    if (!selects && e.pointerType === "mouse" && sel?.rangeCount && !sel.isCollapsed && this.root.contains(sel.anchorNode)) {
      sel.removeAllRanges();
    }
    const target = this.viewOf(e.target);
    if (!target) {
      // Beside every view: no tap to count on from (`tapCount`).
      this.lastTap = null;
      return;
    }
    // A press anywhere on an input (its field or the padding around it).
    const field = target._field ?? null;
    const chain = this.ancestors(target);
    // Its positions are in the coordinates of the root view it went down on.
    const layer = this.windowLayer(e.target);
    const [x, y] = this.point(e, layer);
    // Mouse drags never scroll (the wheel, the touchpad, the keyboard and
    // the scroll bar do: dragging the content is a touchscreen's way);
    // touches scroll natively, except in zoomable views, which pan and
    // pinch here.
    const scrollView = field ? null : chain.find((v) => v._kind === "scroll") ?? null;
    const link = field ? null : this.linkPress(e.target, target);
    // An edge pan starts only from its edge of the page (of the window for
    // a dialog over it): away from it, neither of its pans does.
    const [w, h] = layer ? [innerWidth, innerHeight] : [this.root.clientWidth, this.root.clientHeight];
    const admits = (v) => this.startsAt(v._props?.panActivation, x, y, w, h);
    const pans = chain.filter((v) => this.panAxes(v) && admits(v));
    const gate = chain.find((v) => this.gateOf(v) && admits(v)) ?? null;
    // Scroll views strictly inside a panning view keep the drags of a finger or a pen they can scroll (`scrollTakes`).
    const innerScrolls = (host) => (e.pointerType !== "mouse" && host
      ? chain.slice(0, chain.indexOf(host)).filter((v) => v._kind === "scroll")
      : null);
    // A text field takes its own presses (the caret, a selection, the
    // focus), on it or on the padding around it: its input hears them as
    // a press when it listens, as on Linux and Windows, but no view
    // around it does.
    const press = field ? this.pickPress([target]) : link ? { press: link } : this.pickPress(chain);
    const now = performance.now();
    const p = {
      x, y, layer, startX: x, startY: y, startT: now, t: now, vx: 0, vy: 0,
      pointerType: e.pointerType,
      pressure: e.pressure, tiltX: e.tiltX || 0, tiltY: e.tiltY || 0,
      ...penButtons(e),
      touchPath: chain.filter((v) => v._events.has("onTouch")).map((v) => v._id),
      ...press,
      field,
      // What presses report: the modifier keys at the press and its clicks.
      modifiers: { control: e.ctrlKey, alt: e.altKey, shift: e.shiftKey, platform: e.metaKey },
      clicks: e.pointerType === "touch" ? this.tapCount(press.press, x, y, now) : this.clickCount(x, y, now),
      // The pan that started, of those that may, innermost first: a mouse drags only the nearest (`pickPan`).
      pan: null,
      pans: pans.slice(0, e.pointerType === "mouse" ? 1 : undefined).map((el) => ({ el, scrolls: innerScrolls(el) })),
      scroll: !selects && scrollView && e.pointerType !== "mouse" && this.zooms(scrollView) ? scrollView : null,
      // Touch scrolling is the browser's, reported from here (`touchScroll`).
      scrolls: e.pointerType === "touch" ? chain.filter((v) => v._kind === "scroll") : null,
      zoom: chain.find((v) => this.zooms(v) && v._behavior.pinch) ?? null,
      pinch: chain.find((v) => v._gestures?.pinch || v._gestures?.rotation) ?? null,
      // `panActivation`: decided here as the pointer moves (PanActivation::decide).
      gate,
      gateScrolls: innerScrolls(gate),
      gateState: 0,
      states: chain.filter((v) => v._tracked & PRESSED),
      mode: null,
    };
    this.pointers.set(e.pointerId, p);
    // A touch on a view still gliding stops it, as a decelerating scroll
    // view stops under the finger on iOS and Android.
    if (p.scroll) this.stopPanGlide(p.scroll);
    if (p.zoom && p.zoom !== p.scroll) this.stopPanGlide(p.zoom);
    if (p.touchPath.length) this.touchEvent(0, e.pointerId);
    if (this.pointers.size === 2) this.startTwoFinger();
    if (p.press) this.pressIn(p);
    for (const v of p.states) this.setState(v, PRESSED, true);
    // A field in a draggable view still takes focus: preventing the default
    // would keep the browser from focusing it (and, around the field, keep
    // the mouse events that do from coming).
    if ((p.scroll || p.pans.length) && !field) e.preventDefault();
  }

  /** The press of the views in `chain` (innermost first): `{ press,
   * longPress }`. The innermost enabled view with a press listener gets it;
   * one that listens only to `onLongPress` leaves the taps to the nearest
   * enabled view outwards that listens to them, as a long press recognizer
   * takes no taps from the views around it, and keeps the long press
   * (`input::pick_press`). */
  pickPress(chain) {
    const taps = (v) => TAP_EVENTS.some((n) => v._events.has(n));
    let long = null;
    for (const v of chain) {
      if (v._props?.disabled || !PRESS_EVENTS.some((n) => v._events.has(n))) continue;
      if (!long) {
        if (taps(v)) return { press: v, longPress: null };
        long = v;
      } else if (taps(v)) {
        return { press: v, longPress: long };
      }
    }
    return { press: long, longPress: null };
  }

  /** The press target of a press on a link's run in text view `view`: the
   * link's node, its events, placed as the text (as on the other
   * platforms, a link's press reports positions in its text). */
  linkPress(target, view) {
    const link = target?._link;
    if (!link || !PRESS_EVENTS.some((n) => link.events.has(n))) return null;
    return {
      _id: link.node,
      _events: link.events,
      _props: view._props,
      getBoundingClientRect: () => view.getBoundingClientRect(),
    };
  }

  pressIn(p) {
    const el = p.press;
    p.pressed = true;
    if (el._events.has("onPressIn")) this.event(el._id, "onPressIn", this.pressPayload(p));
    const long = p.longPress ?? el;
    if (long._events.has("onLongPress")) {
      p.longTimer = setTimeout(() => {
        p.long = true;
        this.event(long._id, "onLongPress", this.pressPayload(p));
      }, long._props?.longPressDelay ?? 500);
    }
  }

  pressOut(p, inside) {
    const el = p.press;
    if (!el || !p.pressed) return;
    p.pressed = false;
    clearTimeout(p.longTimer);
    if (el._events.has("onPressOut")) this.event(el._id, "onPressOut", this.pressPayload(p));
    if (!inside || p.long) return;
    // A finished tap: the finger's next press counts on from it.
    if (p.pointerType === "touch") this.lastTap = { id: el._id, x: p.startX, y: p.startY, t: p.startT, n: p.clicks };
    if (!el._events.has("onPress")) return;
    const payload = this.pressPayload(p);
    // Linux and Windows report a field's press after the focus it gives. A
    // click focuses it as it goes down; a touch only with the mouse events
    // the browser makes of it once the finger lifts: its press waits for
    // that focus (or the click that follows, should the focus not come).
    const field = p.field;
    if (field && p.pointerType !== "mouse" && document.activeElement !== field) {
      this.awaitFieldFocus(field, () => this.event(el._id, "onPress", payload));
    } else {
      this.event(el._id, "onPress", payload);
    }
  }

  /** Presses the view a click with no pointer lands on: `element.click()`
   * or a `click` a script makes (`detail` 0), as Return presses the
   * focused view (`keyDown`), with no position. A pointer's click counts
   * its clicks (`detail` 1 or more) and was pressed as the pointer went up
   * (`pointerUp`). Return and Space on a focused control make no click:
   * `keyDown` prevents the browser's own activation. What a pointer cannot
   * press, a click does not either: an inert view, a disabled one
   * (`pickPress`), a link with a modifier key (the browser opens it). A
   * field's presses stay its own (`pointerDown`). */
  clickPress(e) {
    if (e.detail !== 0) return;
    if (e.target?.closest?.("[inert], .nsh-inert")) return;
    if (heldModifier(e) && e.target?.closest?.(LINK_SELECTOR)) return;
    const target = this.viewOf(e.target);
    if (!target || target._field) return;
    const link = this.linkPress(e.target, target);
    const p = link ? { press: link } : this.pickPress(this.ancestors(target));
    if (!p.press) return;
    this.pressIn(p);
    this.pressOut(p, true);
  }

  /** The payload of pointer `p`'s press events, `{ position, pagePosition,
   * modifiers, clicks }` as handlers get it; none for a press from the
   * keyboard (`keyPress`) or a click (`clickPress`), which has no pointer. */
  pressPayload(p) {
    if (p.x === undefined) return null;
    const [left, top] = this.corner(p.press, p.layer);
    return {
      position: { x: p.x - left, y: p.y - top },
      pagePosition: { x: p.x, y: p.y },
      modifiers: p.modifiers,
      clicks: p.clicks,
    };
  }

  /** The consecutive taps a finger's press of `el` at `(x, y)` (root
   * coordinates) and `now` is, counted as on Linux and Windows
   * (`nsh-core`'s `input::TapCounter`): one more than the last finished tap
   * (`pressOut`) when that went down on the same view, quickly before and
   * close by. Every press uses that tap up, one on nothing pressable (no
   * `el`) too, so two fingers down together are no double tap. */
  tapCount(el, x, y, now) {
    const last = this.lastTap;
    this.lastTap = null;
    const follows = el && last?.id === el._id && now - last.t <= DOUBLE_CLICK_MS && Math.hypot(x - last.x, y - last.y) <= TAP_SLOP;
    return follows ? last.n + 1 : 1;
  }

  /** A mouse's or a pen's click count at `(x, y)` (root coordinates) and
   * `now`: 2 or 3 when it follows the last one quickly and close by. */
  clickCount(x, y, now) {
    const last = this.lastClick;
    const n = last && now - last.t <= DOUBLE_CLICK_MS && Math.abs(x - last.x) <= 5 && Math.abs(y - last.y) <= 5 ? (last.n % 3) + 1 : 1;
    this.lastClick = { t: now, x, y, n };
    return n;
  }

  /** Remembers where pointer `p` is at `now` (ms), for its velocity. */
  track(p, now) {
    const samples = (p.samples ??= []);
    samples.push([now, p.x, p.y]);
    if (samples.length > 16) samples.shift();
  }

  /** Pointer `p`'s velocity in points per second over its last
   * VELOCITY_WINDOW ms (zero after a pause), as the Linux backend
   * measures it: events come at uneven intervals, a pair of them is noise. */
  velocity(p) {
    const samples = p.samples ?? [];
    const newest = samples[samples.length - 1];
    if (!newest) return [0, 0];
    let oldest = newest;
    for (let i = samples.length - 2; i >= 0 && newest[0] - samples[i][0] <= VELOCITY_WINDOW; i--) oldest = samples[i];
    const dt = newest[0] - oldest[0];
    if (dt < 1) return [0, 0];
    return [(newest[1] - oldest[1]) / dt * 1000, (newest[2] - oldest[2]) / dt * 1000];
  }

  pointerMove(e) {
    if (e.pointerType === "mouse" && this.auxPresses?.size) {
      this.auxMove(e);
      if (e.button > 0 && !this.isMouseButtonHeld(e)) this.cancelAuxButton(e.pointerId, e.button);
    }
    const p = this.pointers.get(e.pointerId);
    if (!p) return;
    if (p.mode === "bar") {
      e.preventDefault();
      this.dragBar(p, e);
      return;
    }
    // The move and the samples merged into it map with one read of the
    // root's box and zoom.
    const transform = this.pointTransform(p.layer);
    const [x, y] = this.point(e, p.layer, transform);
    const now = performance.now();
    const dt = Math.max(1, now - p.t);
    p.vx = ((x - p.x) / dt) * 1000;
    p.vy = ((y - p.y) / dt) * 1000;
    const dx = x - p.lastX0 || 0;
    p.lastX0 = x;
    p.x = x;
    p.y = y;
    p.t = now;
    p.pressure = e.pressure;
    p.tiltX = e.tiltX || 0;
    p.tiltY = e.tiltY || 0;
    Object.assign(p, penButtons(e));
    // The samples the browser merged into this move, but its own: only
    // `onTouch` listeners get them (`touchEvent`).
    if (p.touchPath.length) {
      p.coalesced = (e.getCoalescedEvents?.() ?? []).slice(0, -1).map((c) => {
        const [cx, cy] = this.point(c, p.layer, transform);
        return { pageX: cx, pageY: cy, pressure: c.pressure, tiltX: c.tiltX || 0, tiltY: c.tiltY || 0, time: c.timeStamp };
      });
    }
    this.track(p, now);
    const tx = x - p.startX;
    const ty = y - p.startY;
    const activated = this.decideGate(p, tx, ty);
    if (p.touchPath.length) this.touchEvent(1, e.pointerId, activated);
    if (this.twoFinger) {
      this.moveTwoFinger();
      return;
    }
    // A scroll view waits while the gate's pan may still activate, and
    // never gets an activated one.
    const gated = p.gate && p.gateState !== 2;
    if (gated && p.gateState === 1) e.preventDefault();
    if (!p.mode && Math.hypot(tx, ty) > 6) {
      const decision = this.pickPan(p, tx, ty);
      if (decision) {
        p.mode = "pan";
        this.call((w) => w.nsh_pan(p.pan._id, 0, 0, 0, 0, 0, p.startX, p.startY));
      } else if (decision === false && p.scroll && !gated) {
        p.mode = "scroll";
        p.at = [p.scroll.scrollLeft, p.scroll.scrollTop];
        p.dragged = [0, 0];
        p.handoff = [null, null];
        this.stopZoom(p.scroll);
        this.drive(p.scroll, 1);
        this.scrollEvent(p.scroll, "onScrollDragStart");
      }
      if (p.mode || Math.hypot(tx, ty) > 10) {
        this.pressOut(p, false);
        for (const v of p.states) this.setState(v, PRESSED, false);
      }
    }
    if (p.mode === "pan") {
      e.preventDefault();
      const [vx, vy] = this.velocity(p);
      this.call((w) => w.nsh_pan(p.pan._id, 1, tx, ty, vx, vy, p.startX, p.startY));
    } else if (p.mode === "scroll") {
      e.preventDefault();
      const d = [p.dragged[0] - tx, p.dragged[1] - ty];
      p.dragged = [tx, ty];
      for (const axis of [0, 1]) this.chainDrag(p, axis, d[axis]);
    }
    void dx;
  }

  /**
   * Moves the zoomable view pointer `p` pans by `d` along `axis` (0: x),
   * and what it cannot take the nearest scroll view around it that can
   * move that way, as UIKit's nested scroll views do: a pager pages from
   * an image not zoomed in, or panned to its edge. Turning back, that view
   * goes back to where it was before the image pans again.
   */
  chainDrag(p, axis, d) {
    if (!d) return;
    const pos = (el) => (axis ? el.scrollTop : el.scrollLeft);
    const max = (el) => Math.max(0, axis ? el.scrollHeight - el.clientHeight : el.scrollWidth - el.clientWidth);
    const set = (el, v) => (axis ? (el.scrollTop = v) : (el.scrollLeft = v));
    let h = p.handoff[axis];
    if (h && (h.at - h.start) * d < 0) {
      const back = Math.abs(d) < Math.abs(h.at - h.start) ? d : h.start - h.at;
      h.at += back;
      set(h.el, h.at);
      d -= back;
    }
    const s = p.scroll;
    const at = Math.min(Math.max(p.at[axis] + d, 0), max(s));
    d -= at - p.at[axis];
    p.at[axis] = at;
    set(s, at);
    if (Math.abs(d) < 0.01) return;
    if (!h) {
      const el = this.ancestors(s).slice(1).find((v) => v._kind === "scroll" && v._behavior?.enabled !== false
        && (this.zooms(v) || !!v._horizontal === !axis) && (d < 0 ? pos(v) > 0.5 : pos(v) < max(v) - 0.5));
      if (!el) return;
      h = p.handoff[axis] = { el, start: pos(el), at: pos(el) };
      // It snaps once released (`releaseHandoff`), not under the finger.
      el.style.scrollSnapType = "none";
      if (el._momentum) {
        el._momentum = false;
        this.scrollEvent(el, "onMomentumEnd");
      }
      this.drive(el, 1);
      this.scrollEvent(el, "onScrollDragStart");
    }
    h.at = Math.min(Math.max(h.at + d, 0), max(h.el));
    set(h.el, h.at);
  }

  /** Ends the part of a drag scroll view `el` took along `axis`
   * (`chainDrag`), released at `v` points per second: a snapping view
   * settles on a snap point, another glides. */
  releaseHandoff(el, axis, v) {
    this.scrollEvent(el, "onScrollDragEnd");
    if (el._snapPoints) {
      this.drive(el, -1);
      el._restoreSnap = true;
      if (!this.snapTo(el, this.releaseSnap(el, v / 1000))) {
        el._restoreSnap = false;
        el.style.scrollSnapType = "";
        this.ownEnd(el);
      }
    } else {
      el.style.scrollSnapType = "";
      // Its end undoes `drive`.
      this.glide(el, axis ? 0 : v, axis ? v : 0);
    }
  }

  /** The snap point a snapping view released at `v` (points per ms)
   * settles on, as the core's `snap_target` picks it: faster than 0.3,
   * pages and snap intervals (one stop per scroll here) move one point,
   * other snap points round where the glide would go that way; slower,
   * the nearest. */
  releaseSnap(el, v) {
    const b = el._behavior;
    const dir = v > 0.3 ? 1 : v < -0.3 ? -1 : 0;
    if (!dir || b.paging || b.snapInterval > 0) return this.snapPoint(el, dir);
    // Snapping glides decelerate by 0.99 per ms (`scroll::rate`).
    const projected = (el._horizontal ? el.scrollLeft : el.scrollTop) - v / Math.log(0.99);
    const points = el._snapPoints;
    return (dir > 0 ? points.find((q) => q >= projected - 0.5) : [...points].reverse().find((q) => q <= projected + 0.5))
      ?? this.snapPoint(el, dir);
  }

  /** Whether a scroll view inside a panning view can scroll for a touch
   * drag of (`dx`, `dy`), as Android's `Box.scrollTakes` checks before
   * intercepting: the drag is its scroll, and the pan around it takes
   * only what it cannot. */
  scrollTakes(scrolls, dx, dy) {
    if (!scrolls?.length) return false;
    const ax = Math.abs(dx), ay = Math.abs(dy);
    for (const el of scrolls) {
      if (el._behavior?.enabled === false) continue;
      const maxX = Math.max(0, el.scrollWidth - el.clientWidth);
      const maxY = Math.max(0, el.scrollHeight - el.clientHeight);
      if (this.zooms(el)) {
        if ((ax >= ay && (dx < 0 ? el.scrollLeft < maxX - 0.5 : dx > 0 && el.scrollLeft > 0.5))
          || (ay > ax && (dy < 0 ? el.scrollTop < maxY - 0.5 : dy > 0 && el.scrollTop > 0.5))) {
          return true;
        }
        continue;
      }
      if (el._horizontal) {
        if (ax > ay && (dx < 0 ? el.scrollLeft < maxX - 0.5 : dx > 0 && el.scrollLeft > 0.5)) return true;
      } else if (ay > ax && (dy < 0 ? el.scrollTop < maxY - 0.5 : dy > 0 && el.scrollTop > 0.5)) {
        return true;
      }
    }
    return false;
  }

  /** Starts the nearest pan (`p.pan`) that takes pointer `p`'s drag of
   * (dx, dy), true then. Every move asks all of them again, innermost first
   * (`input::pick`): undefined while one waits for its `panActivation`,
   * which those around it wait for too, else false. A pan with a
   * `panActivation` starts when that activates; one along one axis takes
   * only touches (and pens) that move mostly along it, as the browser
   * scrolls the others; and an inner scroll view keeps any touch drag it can
   * scroll. Those two leave the drag to a scroll the browser has yet to
   * begin (`pointercancel`), so a drag that turns may still start the pan
   * within `PAN_TURN` of where it went down. Past that it is given up, as
   * the native backends give up at the first move that starts nothing (their
   * scroll views start with it), so that the view never jumps far to the
   * finger. A pan unbound since the pointer went down takes nothing. */
  pickPan(p, dx, dy) {
    let left = false;
    for (const { el, scrolls } of p.pans) {
      const axes = p.pointerType === "mouse" ? { x: true, y: true } : this.panAxes(el);
      if (!axes) continue;
      const activation = el._props?.panActivation;
      if (activation) {
        const decision = this.decideActivation(activation, dx, dy);
        if (decision === undefined) return undefined;
        if (!decision) continue;
      }
      const along = activation || (axes.x && axes.y) || (Math.abs(dx) > Math.abs(dy) ? axes.x : axes.y);
      if (along && !this.scrollTakes(scrolls, dx, dy)) {
        p.pan = el;
        return true;
      }
      left = true;
    }
    if (!left || Math.hypot(dx, dy) > PAN_TURN) p.pans = [];
    return false;
  }

  /** The gate's node id when its pan activates with this move (else undefined). */
  decideGate(p, dx, dy) {
    if (!p.gate || p.gateState !== 0) return undefined;
    const decision = this.decideActivation(p.gate._props.panActivation, dx, dy);
    if (decision === false || (decision && this.scrollTakes(p.gateScrolls, dx, dy))) {
      p.gateState = 2;
      return undefined;
    }
    if (!decision) return undefined;
    p.gateState = 1;
    this.pressOut(p, false);
    return p.gate._id;
  }

  /** The way `panActivation` `a` (`[activeX, activeY, failX, failY,
   * direction, edge]`) activates in, if any: away from its edge, else its
   * direction (`PanActivation::way`). */
  panWay(a) {
    const away = { left: "right", right: "left", top: "down", bottom: "up" };
    return a[5] != null ? away[a[5]] : a[4] ?? undefined;
  }

  /** `PanActivation::decide` on a drag by (dx, dy): true activates, false
   * fails, undefined waits. */
  decideActivation(a, dx, dy) {
    const [ax, ay, fx, fy] = a;
    const past = (limit, d) => limit != null && Math.abs(d) > limit;
    if (past(fx, dx) || past(fy, dy)) return false;
    const way = this.panWay(a);
    if (way) {
      const horizontal = way === "left" || way === "right";
      const along = (way === "right" || way === "down" ? 1 : -1) * (horizontal ? dx : dy);
      const across = Math.abs(horizontal ? dy : dx);
      const limit = (horizontal ? ax : ay) ?? 10;
      if (along > limit && along >= across) return true;
      const acrossFails = (horizontal ? fy : fx) == null && across > limit && across > along;
      return -along > limit || acrossFails ? false : undefined;
    }
    const active = ax == null && ay == null ? Math.hypot(dx, dy) > 10 : past(ax, dx) || past(ay, dy);
    return active ? true : undefined;
  }

  /** `PanActivation::starts_at`: whether a pointer going down at (x, y) in
   * an area of `w` × `h` may start the pans of a view with `panActivation`
   * `a`: anywhere without an edge, else within 20 points of it. */
  startsAt(a, x, y, w, h) {
    switch (a?.[5]) {
      case "left": return x <= 20;
      case "right": return x >= w - 20;
      case "top": return y <= 20;
      case "bottom": return y >= h - 20;
      default: return true;
    }
  }

  pointerUp(e, cancelled) {
    if (this._selectionDrag != null && e.pointerId === this._selectionDrag.id) {
      this._selectionDrag = null;
      this.areaSelectionChanged();
    }
    if (e.pointerType === "mouse") {
      this.hoverButtons = e.buttons;
      // Before the press's end, as the desktops report it, and for every
      // button: a secondary click tracks no pointer down (`pointerDown`).
      if (!cancelled) {
        this.mouseUp(e);
        if (e.button > 0) this.auxUp(e);
      } else {
        this.cancelAuxPointer(e.pointerId);
      }
    } else if (cancelled) {
      this.cancelAuxPointer(e.pointerId);
    }
    const p = this.pointers.get(e.pointerId);
    if (!p) return;
    if (p.mode === "bar") {
      this.pointers.delete(e.pointerId);
      this.releaseBar(p.scroll);
      return;
    }
    if (cancelled && p.scrolls?.length) this.touchScroll(p);
    // A release is where the pointer lifted; a cancel has no position of its own.
    if (!cancelled) [p.x, p.y] = this.point(e, p.layer);
    p.pressure = 0;
    if (p.touchPath.length) this.touchEvent(cancelled ? 3 : 2, e.pointerId);
    this.pointers.delete(e.pointerId);
    for (const v of p.states) this.setState(v, PRESSED, false);
    if (this.twoFinger) {
      this.endTwoFinger();
      return;
    }
    if (p.mode === "pan") {
      // Released after a pause: no speed left.
      this.track(p, performance.now());
      const [vx, vy] = this.velocity(p);
      this.call((w) => w.nsh_pan(p.pan._id, cancelled ? 3 : 2, p.x - p.startX, p.y - p.startY, vx, vy, p.startX, p.startY));
    } else if (p.mode === "scroll") {
      this.scrollEvent(p.scroll, "onScrollDragEnd");
      this.track(p, performance.now());
      const [vx, vy] = cancelled ? [0, 0] : this.velocity(p);
      const glide = [-p.vx, -p.vy];
      for (const axis of [0, 1]) {
        if (!p.handoff[axis]) continue;
        // The image stays at its edge; the view around goes on.
        glide[axis] = 0;
        this.releaseHandoff(p.handoff[axis].el, axis, axis ? -vy : -vx);
      }
      this.glide(p.scroll, glide[0], glide[1]);
    } else if (p.press) {
      const rect = p.press.getBoundingClientRect();
      // A release counts 8 points past the view's hit slop, which a press may have gone down in.
      const slop = p.press._props?.hitSlop ?? [0, 0, 0, 0];
      const z = slop.some((v) => v > 0) && p.press instanceof Element ? this.cssZoom(p.press) : 1;
      const [top, right, bottom, left] = slop.map((v) => Math.max(0, v) * z + 8);
      const inside = e.clientX >= rect.left - left && e.clientX <= rect.right + right && e.clientY >= rect.top - top && e.clientY <= rect.bottom + bottom;
      this.pressOut(p, inside && !cancelled);
    }
  }

  /**
   * A blocking JS responder (`el`) took the touches: the pans around it do
   * not start for the pointers down now, and one that started before the
   * grant came back is cancelled (a drag on a list's index in a sheet does
   * not drag the sheet), as the native backends do. Only the pans of its
   * ancestors stop: another finger's drag on a pan elsewhere goes on.
   */
  blockPans(el) {
    for (const p of this.pointers.values()) {
      if (!el) continue;
      p.pans = p.pans.filter((o) => o.el === el || !o.el.contains(el));
      if (!p.pan || p.pan === el || !p.pan.contains(el)) continue;
      if (p.mode === "pan") {
        this.call((w) => w.nsh_pan(p.pan._id, 3, p.x - p.startX, p.y - p.startY, 0, 0, p.startX, p.startY));
        p.mode = "blocked";
      }
      p.pan = null;
    }
  }

  /** The browser took a touch to scroll (`pointercancel`): the drag of
   * the scroll view along the way it moved, until the fingers lift. */
  touchScroll(p) {
    const dx = p.startX - p.x;
    const dy = p.startY - p.y;
    const horizontal = Math.abs(dx) > Math.abs(dy);
    const el = p.scrolls.find((v) => !!v._horizontal === horizontal) ?? p.scrolls[0];
    if (el._touchDrag) return;
    el._touchDrag = true;
    el._momentum = false;
    (this.touchDrags ??= new Set()).add(el);
    this.scrollEvent(el, "onScrollDragStart");
    if (!!el._horizontal === horizontal && el._events.has("onScrollIntent")) {
      const delta = horizontal ? (el._mirrored ? -dx : dx) : dy;
      const at = horizontal ? this.offsetX(el) : el.scrollTop;
      const max = horizontal ? el.scrollWidth - el.clientWidth : el.scrollHeight - el.clientHeight;
      if ((delta < 0 && at <= 0.5) || (delta > 0 && at >= max - 0.5)) {
        this.event(el._id, "onScrollIntent", { intent: "scroll", delta });
      }
    }
    if (!this.touchEndListener) {
      this.touchEndListener = (e) => {
        if (e.touches.length) return;
        for (const v of this.touchDrags) {
          v._touchDrag = false;
          v._released = performance.now();
          this.scrollEvent(v, "onScrollDragEnd");
          // Without a glide no scroll follows (nor, sometimes, `scrollend`).
          setTimeout(() => v._released && !v._momentum && this.scrollEnded(v), 200);
        }
        this.touchDrags.clear();
      };
      window.addEventListener("touchend", this.touchEndListener);
      window.addEventListener("touchcancel", this.touchEndListener);
    }
  }

  /** Momentum after a touch panned a zoomable view (other touch scrolling
   * is the browser's), at `(vx, vy)` points per second. */
  glide(s, vx, vy) {
    let w = Math.abs(vx) > 80 ? vx / 1000 : 0;
    let v = Math.abs(vy) > 80 ? vy / 1000 : 0;
    let last = performance.now();
    const momentum = v !== 0 || w !== 0;
    let over = false;
    let pan = null;
    const end = () => {
      if (over) return;
      over = true;
      if (s._panGlide === pan) s._panGlide = null;
      this.drive(s, -1);
      this.snapMarkers(s);
      if (momentum) this.scrollEvent(s, "onMomentumEnd");
      this.ownEnd(s);
    };
    if (!v && !w) {
      end();
      return;
    }
    this.scrollEvent(s, "onMomentumStart");
    const step = (now) => {
      const dt = now - last;
      last = now;
      s.scrollTop += v * dt;
      s.scrollLeft += w * dt;
      v *= Math.pow(0.995, dt);
      w *= Math.pow(0.995, dt);
      if (Math.abs(v) > 0.02 || Math.abs(w) > 0.02) pan.frame = this.askStep(s, step);
      else end();
    };
    pan = { frame: this.askStep(s, step), end };
    s._panGlide = pan;
  }

  startTwoFinger() {
    const [a, b] = [...this.pointers.values()];
    // A pinch takes over from a pan that moved a scroll view around.
    for (const p of [a, b]) {
      if (!p.handoff) continue;
      for (const axis of [0, 1]) if (p.handoff[axis]) this.releaseHandoff(p.handoff[axis].el, axis, 0);
      p.handoff = [null, null];
    }
    const el = a.pinch ?? b.pinch;
    if (!el) {
      const zoom = a.zoom ?? b.zoom;
      if (zoom) this.startPinchZoom(zoom, a, b);
      return;
    }
    for (const p of [a, b]) this.pressOut(p, false);
    this.twoFinger = { el, dist: Math.hypot(a.x - b.x, a.y - b.y), angle: Math.atan2(b.y - a.y, b.x - a.x) };
    if (el._gestures?.pinch) this.call((w) => w.nsh_transform_gesture(el._id, 0, 0, 1));
    if (el._gestures?.rotation) this.call((w) => w.nsh_transform_gesture(el._id, 1, 0, 0));
  }

  twoFingerAmounts() {
    const [a, b] = [...this.pointers.values()];
    const t = this.twoFinger;
    if (!a || !b) return [t.scale ?? 1, t.rotation ?? 0];
    const scale = Math.hypot(a.x - b.x, a.y - b.y) / Math.max(1, t.dist);
    const rotation = ((Math.atan2(b.y - a.y, b.x - a.x) - t.angle) * 180) / Math.PI;
    t.scale = scale;
    t.rotation = rotation;
    return [scale, rotation];
  }

  /** Two fingers on a zoomable scroll view: the content point between them stays between them as they spread and move. */
  startPinchZoom(el, a, b) {
    for (const p of [a, b]) this.pressOut(p, false);
    this.stopZoom(el);
    this.stopPanGlide(el);
    const [left, top] = this.corner(el, a.layer);
    const fx = (a.x + b.x) / 2 - left;
    const fy = (a.y + b.y) / 2 - top;
    this.twoFinger = { zoom: el, dist: Math.hypot(a.x - b.x, a.y - b.y), scale: el._zoom, point: this.contentPoint(el, fx, fy) };
  }

  moveTwoFinger() {
    const t = this.twoFinger;
    if (t.zoom) {
      const [a, b] = [...this.pointers.values()];
      if (!a || !b) return;
      const [left, top] = this.corner(t.zoom, a.layer);
      t.focus = [(a.x + b.x) / 2 - left, (a.y + b.y) / 2 - top];
      const scale = this.limitZoom(t.zoom, (t.scale * Math.hypot(a.x - b.x, a.y - b.y)) / Math.max(1, t.dist), true);
      this.zoomContent(t.zoom, scale, t.point[0], t.point[1], t.focus[0], t.focus[1]);
      return;
    }
    const [scale, rotation] = this.twoFingerAmounts();
    if (t.el._gestures?.pinch) this.call((w) => w.nsh_transform_gesture(t.el._id, 0, 1, scale));
    if (t.el._gestures?.rotation) this.call((w) => w.nsh_transform_gesture(t.el._id, 1, 1, rotation));
  }

  endTwoFinger() {
    const t = this.twoFinger;
    this.twoFinger = null;
    if (t.zoom) {
      const f = t.focus ?? [t.zoom.clientWidth / 2, t.zoom.clientHeight / 2];
      this.zoomEnded(t.zoom, f[0], f[1]);
    } else {
      const scale = t.scale ?? 1;
      const rotation = t.rotation ?? 0;
      if (t.el._gestures?.pinch) this.call((w) => w.nsh_transform_gesture(t.el._id, 0, 2, scale));
      if (t.el._gestures?.rotation) this.call((w) => w.nsh_transform_gesture(t.el._id, 1, 2, rotation));
    }
    // Fingers still down stay tracked so their own lift or cancel reports
    // their touch end, but they no longer press, pan or scroll.
    for (const p of this.pointers.values()) {
      p.press = null;
      p.longPress = null;
      p.pressed = false;
      clearTimeout(p.longTimer);
      p.pan = null;
      p.pans = [];
      p.scroll = null;
      p.scrolls = null;
      p.zoom = null;
      p.pinch = null;
      p.gate = null;
      p.gateScrolls = null;
      p.mode = null;
      for (const v of p.states ?? []) this.setState(v, PRESSED, false);
      p.states = [];
    }
  }
}

/** The method that applies each kind of mount item, by the item's name
 * (`["f", …]` is `op_f`'s): the names of `Player`'s `op_` methods, made once, so a
 * batch builds no string per item. `apply` still looks the method up on the
 * player (a player's own one wins), and a name not here as `op_<name>`. */
const OP_METHODS = new Map(
  Object.getOwnPropertyNames(Player.prototype)
    .filter((name) => name.startsWith("op_"))
    .map((name) => [name.slice(3), name]),
);

/** A pen's eraser end (the DOM's eraser button, `buttons & 32`) and held
 * barrel button (`buttons & 2`) in pointer event `e`. */
function penButtons(e) {
  const pen = e.pointerType === "pen";
  return { eraser: pen && (e.buttons & 32) !== 0, barrel: pen && (e.buttons & 2) !== 0 };
}
