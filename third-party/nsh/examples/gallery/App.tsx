import { type Bounds, type JSX, computed, effect, type InputRef, mount, Scroll, signal, Text, untracked, View, type ScrollRef } from "nsh";
import { Animated, createAnimatedValue, Easing } from "nsh";
import { fpsEnabled, platform, setFpsEnabled, windowSize } from "nsh";
import process from "process";
import { Window, Application, isAvailable as desktopWindows, Menu as AppMenu } from "nsh/desktop";
import { AlertDialog, Input, Menu, MenuBar, MenuItem, NavPage, NavStack, Scrollbar, TitleBar as WindowTitleBar } from "nsh/base";
import { keymap } from "nsh";
import { appInfo, openUrl, Storage } from "nsh";
import { Icon, LucideIcon, type LucideIconName } from "./icons";
import { TitleBar } from "./TitleBar";
import { Toaster } from "./toast";
import { loadSounds, play, setSoundsOn, soundsOn } from "../nsh-gallery-ui/sound";
import attentionSound from "./sounds/attention.wav";
import closeSound from "./sounds/close.wav";
import errorSound from "./sounds/error.wav";
import openSound from "./sounds/open.wav";
import readySound from "./sounds/ready.wav";
import selectSound from "./sounds/select.wav";
import successSound from "./sounds/success.wav";
import tapSound from "./sounds/tap.wav";
import toggleSound from "./sounds/toggle.wav";
import warningSound from "./sounds/warning.wav";
import { type DemoEntry, nav, selected, shownDemo } from "./nav";
import { field, fieldLook, fieldSize, fieldText } from "../nsh-gallery-ui/demo";
import { Kbd } from "../nsh-gallery-ui/command";
import { alpha, Appear, Banner, colors, desktop, finish, focusedSection, focusRing, header, hovered, IconTile, isDark, lazy, Logo, menuItemLabel, menuItemLook, radius, PageHeader, Press, scrollbarTheme, SIDEBAR, sidebarOpen, paneDocked, TERMINAL_COLUMN, TERMINAL_GAP, TERMINAL_ROW, terminal, SoundToggle, ThemeToggle, ToolButton, DirectionToggle, demoDirection, rtl, appearance, setAppearance, type Appearance, segmentedLook, menuPopup } from "./ui";

// Loaded once, ahead of the first press: a sound plays within a frame then.
loadSounds({
  tap: tapSound,
  select: selectSound,
  toggle: toggleSound,
  open: openSound,
  close: closeSound,
  success: successSound,
  warning: warningSound,
  error: errorSound,
  ready: readySound,
  attention: attentionSound,
});

/** `nsh`'s primitives, from the simplest, in the website's order. */
const primitives: DemoEntry[] = [
  { name: "Text", detail: "Fonts, spans, inline views and images, decorations, truncation, languages", icon: "text", screen: lazy(() => import("./demos/TextDemo").then((m) => m.TextDemo)) },
  { name: "Image", detail: "Resize modes, tint, GIF / WebP, placeholders, blur, fade", icon: "image", screen: lazy(() => import("./demos/Images").then((m) => m.Images)) },
  { name: "Scroll", detail: "Paging, snapping, zoom, scroll events, prepending, keyboard taps", icon: "scroll", screen: lazy(() => import("./demos/Scrolling").then((m) => m.Scrolling)) },
  { name: "List", detail: "Columns, sticky sections, a chat, horizontal lists", icon: "lists", screen: lazy(() => import("./demos/Lists").then((m) => m.Lists)) },
  { name: "Canvas", detail: "2D context: paths, gradients, text, images, native animation", icon: "canvas", screen: lazy(() => import("./demos/CanvasDemo").then((m) => m.CanvasDemo)) },
  { name: "Shader", detail: "WGSL shaders on the GPU: noise, gradients, animated uniforms", icon: "spark", screen: lazy(() => import("./demos/Shaders").then((m) => m.Shaders)) },
  { name: "WebView", detail: "Inline HTML with messages both ways, a web site and its navigation", icon: "media", screen: lazy(() => import("./demos/Media").then((m) => m.WebViewDemo)) },
  { name: "Video", detail: "A player: play, seek, volume and what it reports", icon: "media", screen: lazy(() => import("./demos/Media").then((m) => m.VideoDemo)) },
  { name: "Drag and drop", detail: "Bots dragged into categories, categories reordered with an insertion line", icon: "controls", screen: lazy(() => import("./demos/DragAndDropDemo").then((m) => m.DragAndDropDemo)) },
];

/** `nsh/base`'s components, by name, as the website lists them
 * (`website/tests/elements.test.ts` holds both lists to the website). */
const components: DemoEntry[] = [
  { name: "Accordion", detail: "An FAQ one answer at a time, settings sections open together, controls and an accordion inside", icon: "collapsible", screen: lazy(() => import("./demos/AccordionDemo").then((m) => m.AccordionDemo)) },
  { name: "Avatar", detail: "A team with presence dots, a stacked group and its overflow, a comment thread, a profile, pictures that fail or load slowly", icon: "image", screen: lazy(() => import("./demos/AvatarDemo").then((m) => m.AvatarDemo)) },
  { name: "Button", detail: "Kinds and sizes, icon and split buttons, progress, copying, hold to confirm", icon: "button", screen: lazy(() => import("./demos/ButtonDemo").then((m) => m.ButtonDemo)) },
  { name: "Carousel", detail: "An onboarding stepped by its buttons, a product's photos with thumbnails, banners that roll on, cards three to a view, a ticker", icon: "image", screen: lazy(() => import("./demos/CarouselDemo").then((m) => m.CarouselDemo)) },
  { name: "Checkbox", detail: "A filter with “Select all”, a checklist, consent, choice cards, sizes", icon: "checkbox", screen: lazy(() => import("./demos/Controls").then((m) => m.CheckboxDemo)) },
  { name: "Collapsible", detail: "Storage and advanced settings under their summaries", icon: "collapsible", screen: lazy(() => import("./demos/Controls").then((m) => m.CollapsibleDemo)) },
  { name: "ColorPicker", detail: "An area, sliders of RGB, HSL, HSB or OKLCH, a field and swatches", icon: "styles", screen: lazy(() => import("./demos/ColorPickerDemo").then((m) => m.ColorPickerDemo)) },
  { name: "Combobox", detail: "Topics picked several at once with search, a reviewer picked alone", icon: "select", screen: lazy(() => import("./demos/Controls").then((m) => m.ComboboxDemo)) },
  { name: "Command", detail: `A ${keymap.label("mod+k")} palette in a dialog, an inline menu, 5 000 files that filter at every keystroke, a search the server answers`, icon: "search", screen: lazy(() => import("./demos/CommandDemo").then((m) => m.CommandDemo)) },
  { name: "DataTable", detail: "A million stocks of sixty columns, their quotes ticking every 33 ms, fixed columns, sorting, selection, resized and moved columns", icon: "table", screen: lazy(() => import("./demos/DataTableDemo").then((m) => m.DataTableDemo)) },
  { name: "DatePicker", detail: "A due date on weekdays, a trip's range with presets, a meeting's day and time", icon: "select", screen: lazy(() => import("./demos/Controls").then((m) => m.DatePickerDemo)) },
  { name: "Dialog", detail: "A deletion confirmed over a scrim, a rename with a form, the system's own alert", icon: "popover", screen: lazy(() => import("./demos/Overlays").then((m) => m.DialogDemo)) },
  { name: "DiffView", detail: "Two texts side by side or unified, changes navigated, reverted and kept, a patch", icon: "diff", screen: lazy(() => import("./demos/DiffDemo").then((m) => m.DiffDemo)) },
  { name: "Dock", detail: "A workspace of tabs dragged between groups and docks, split, closed, zoomed and resized", icon: "dock", screen: lazy(() => import("./demos/Dock").then((m) => m.Dock)) },
  { name: "Editor", detail: "Code with highlighting, several carets, folding, find and replace, a language server: diagnostics, hover, definitions, completion", icon: "code", screen: lazy(() => import("./demos/EditorDemo").then((m) => m.EditorDemo)) },
  { name: "EmojiPicker", detail: "A composer's emoji button and a message's reactions: search, skin tones, every group, recent ones first", icon: "chat", screen: lazy(() => import("./demos/EmojiPickerDemo").then((m) => m.EmojiPickerDemo)) },
  { name: "HoverCard", detail: "People behind mentions, a link preview, a live stock quote, the delays tried, a card pinned open", icon: "popover", screen: lazy(() => import("./demos/HoverCardDemo").then((m) => m.HoverCardDemo)) },
  { name: "Input", detail: "Live validation, passwords, search, input groups, the keyboard over the content", icon: "form", screen: lazy(() => import("./demos/Form").then((m) => m.Form)) },
  { name: "Link", detail: "Links in a paragraph, a navigation the app routes, sites outside the app, a footer, visited and disabled", icon: "link", screen: lazy(() => import("./demos/LinkDemo").then((m) => m.LinkDemo)) },
  { name: "Menu", detail: "A menu bar, submenus, checkable items, context menus on rows, a scrolling menu", icon: "menu", screen: lazy(() => import("./demos/Menus").then((m) => m.Menus)) },
  { name: "NavStack", detail: "Header options, modals, the back button, safe areas", icon: "nav", screen: lazy(() => import("./demos/Navigation").then((m) => m.Navigation)) },
  { name: "NumberInput", detail: "Quantities typed or stepped, within a range, in steps", icon: "stepper", screen: lazy(() => import("./demos/Controls").then((m) => m.NumberInputDemo)) },
  { name: "OtpInput", detail: "A one-time code typed into one field, pasted or filled by the system", icon: "otp", screen: lazy(() => import("./demos/Controls").then((m) => m.OtpInputDemo)) },
  { name: "Pagination", detail: "Search results with a count, a table footer with its page size, a compact pager, ten thousand pages with jump menus", icon: "lists", screen: lazy(() => import("./demos/PaginationDemo").then((m) => m.PaginationDemo)) },
  { name: "Plot", detail: "A live price, an order book's depth, a drawdown, capacity rings, a donut, bars, a profit bridge, a funnel, candles, risk-return bubbles, price targets, dual-axis charts and treemaps, built from plot parts", icon: "chart", screen: lazy(() => import("./demos/Charts").then((m) => m.Charts)) },
  { name: "Popover", detail: "A panel anchored to its trigger; a press outside, Escape or back closes it", icon: "popover", screen: lazy(() => import("./demos/Overlays").then((m) => m.PopoverDemo)) },
  { name: "Progress", detail: "A transfer the app drives, and one of unknown size", icon: "progress", screen: lazy(() => import("./demos/Controls").then((m) => m.ProgressDemo)) },
  { name: "Radio", detail: "Plans, delivery options as cards, a reading preference", icon: "radio", screen: lazy(() => import("./demos/Controls").then((m) => m.RadioDemo)) },
  { name: "Resizable", detail: "Panels resized by dragging the lines between them, within their ranges", icon: "sidebar", screen: lazy(() => import("./demos/Resizable").then((m) => m.Resizable)) },
  { name: "RichEditor", detail: "A document editor on Tiptap's extensions: lists, links, tables, Markdown shortcuts, undo and redo, stock tags and cards as node views", icon: "richtext", screen: lazy(() => import("./demos/RichEditorDemo").then((m) => m.RichEditorDemo)) },
  { name: "Select", detail: "A sort order, fonts in sections with search, a disabled language", icon: "select", screen: lazy(() => import("./demos/Controls").then((m) => m.SelectDemo)) },
  { name: "Sheet", detail: "A panel at an edge, over a backdrop; a swipe, the backdrop, Escape or back closes it", icon: "sheet", screen: lazy(() => import("./demos/Overlays").then((m) => m.SheetDemo)) },
  { name: "ShortcutInput", detail: "Keyboard shortcuts the user records by pressing them", icon: "system", screen: lazy(() => import("./demos/Controls").then((m) => m.ShortcutInputDemo)) },
  { name: "Slider", detail: "A level and a price range the app owns", icon: "sliders", screen: lazy(() => import("./demos/Controls").then((m) => m.SliderDemo)) },
  { name: "SplitView", detail: "Mailboxes, messages and a message in columns: a sidebar that hides, one column at a time on a phone, each column's pages kept", icon: "sidebar", fill: true, screen: lazy(() => import("./demos/SplitViewDemo").then((m) => m.SplitViewDemo)) },
  { name: "Switch", detail: "Settings that take effect at once, one that needs another on", icon: "switch", screen: lazy(() => import("./demos/Controls").then((m) => m.SwitchDemo)) },
  { name: "Tabs", detail: "A section switcher, a disabled tab", icon: "tabs", screen: lazy(() => import("./demos/Controls").then((m) => m.TabsDemo)) },
  { name: "Terminal", detail: "A shell's colors, a progress bar redrawn in place, the keys typed sent back", icon: "terminal", screen: lazy(() => import("./demos/TerminalDemo").then((m) => m.TerminalDemo)) },
  { name: "TextView", detail: "Markdown and HTML documents, extensions, streaming replies", icon: "document", screen: lazy(() => import("./demos/TextViewDemo").then((m) => m.TextViewDemo)) },
  { name: "Toast", detail: terminal ? "Notes on the bottom row that close by themselves, by their action or Escape" : "Notes that close by themselves, by their action or a swipe", icon: "bell", screen: lazy(() => import("./demos/Overlays").then((m) => m.ToastDemo)) },
  { name: "Toggle", detail: "A text toolbar, a segmented view switcher, a favorite star, sizes, a locked group", icon: "controls", screen: lazy(() => import("./demos/ToggleDemo").then((m) => m.ToggleDemo)) },
  { name: "Toolbar", detail: "A text editor's formatting bar, a media player's transport, a vertical tool palette, a locked review bar", icon: "sliders", screen: lazy(() => import("./demos/ToolbarDemo").then((m) => m.ToolbarDemo)) },
  { name: "Tooltip", detail: "A label while the pointer rests on an element, or pinned by the app", icon: "tooltip", screen: lazy(() => import("./demos/Overlays").then((m) => m.TooltipDemo)) },
  { name: "Tree", detail: "A project explorer, a settings sidebar, 10 100 items that stay fast, a read-only outline", icon: "tree", screen: lazy(() => import("./demos/TreeDemo").then((m) => m.TreeDemo)) },
];

/** The subheadings Elements lists `nsh/base`'s demos under, by what each is for. */
const purposes: [string, string[]][] = [
  ["Actions", ["Button", "Link", "Toggle", "Toolbar", "Command"]],
  ["Inputs", ["Input", "NumberInput", "OtpInput", "ShortcutInput", "Checkbox", "Radio", "Switch", "Slider", "Select", "Combobox", "DatePicker", "ColorPicker", "EmojiPicker"]],
  ["Navigation", ["NavStack", "SplitView", "Tabs", "Pagination", "Accordion", "Collapsible", "Carousel", "Tree"]],
  ["Overlays", ["Dialog", "Popover", "HoverCard", "Menu", "Tooltip", "Sheet", "Toast"]],
  ["Data", ["Avatar", "Progress", "DataTable", "Plot", "DiffView"]],
  ["Documents and workspaces", ["TextView", "Editor", "RichEditor", "Terminal", "Dock", "Resizable"]],
];

const byName = new Map(components.map((d) => [d.name, d]));
/** `components`, in the order of their subheadings. */
const byPurpose = purposes.flatMap(([, names]) => names.map((name) => byName.get(name)!));

/** The subheadings Elements lists its demos under. */
const parts = new Map<DemoEntry, string>([
  ...primitives.map((d) => [d, "Primitives"] as const),
  ...purposes.flatMap(([title, names]) => names.map((name) => [byName.get(name)!, title] as const)),
]);

/** The demos: the apps built on NSH, then one demo per element in the
 * purpose's order (`nsh`'s primitives, then `nsh/base`'s components), styling,
 * motion and the platform's APIs. Each module loads when first shown (`lazy`). */
const allGroups: { title: string; demos: DemoEntry[] }[] = [
  {
    title: "Apps",
    demos: [
      { name: "Stocks", panes: true, detail: "A live portfolio, watchlist and stock: allocation, candles, depth, orders, a tick every 50 ms", icon: "stocks", screen: lazy(() => import("./demos/Stocks").then((m) => m.Stocks)) },
      { name: "AI Chat", detail: "Local Claude / Codex, streaming replies, web simulation", icon: "chat", screen: lazy(() => import("./demos/Chat").then((m) => m.Chat)) },
      { name: "Photos", detail: "A long recycled list: images, pull to refresh, paging", icon: "photos", screen: lazy(() => import("./demos/Photos").then((m) => m.Photos)) },
      { name: "Block editor", detail: "A Notion-style document: a / menu of blocks, a handle on each block to add, drag and turn it into another, a toolbar over the selection", icon: "richtext", screen: lazy(() => import("./demos/BlockEditorDemo").then((m) => m.BlockEditorDemo)) },
    ],
  },
  {
    title: "Elements",
    demos: [...primitives, ...byPurpose],
  },
  {
    title: "Styling",
    demos: [
      { name: "Styles", detail: "Corners, borders, shadows, clipping, 3D transforms", icon: "styles", screen: lazy(() => import("./demos/Styles").then((m) => m.Styles)) },
      { name: "Tailwind", detail: "class=\"…\" resolved natively: variants, grid, shadows, motion", icon: "tailwind", screen: lazy(() => import("./demos/Tailwind").then((m) => m.Tailwind)) },
      { name: "Patterns", detail: "Press feedback, a sheet, layout animation, input accessory, dialog options", icon: "components", screen: lazy(() => import("./demos/Components").then((m) => m.Components)) },
    ],
  },
  {
    title: "Motion",
    demos: [
      { name: "Animations", detail: "Easing, sequence / parallel / stagger / loop, springs, interpolation", icon: "animation", screen: lazy(() => import("./demos/Animations").then((m) => m.Animations)) },
      { name: "Gestures", detail: "Pinch, rotate, press states, hit slop, pointer events", icon: "gestures", screen: lazy(() => import("./demos/Gestures").then((m) => m.Gestures)) },
      { name: "Physics", detail: "Drags and springs on the UI thread", icon: "physics", screen: lazy(() => import("./demos/Physics").then((m) => m.Physics)) },
      { name: "Collapsing header", detail: "A header that shrinks to a bar as the page scrolls, headings sticking below it", icon: "header", screen: lazy(() => import("./demos/CollapsingHeader").then((m) => m.CollapsingHeader)) },
    ],
  },
  {
    title: "Platform",
    demos: [
      { name: "System", detail: "Status bar, alerts, action sheets, environment, timers, fetch", icon: "system", screen: lazy(() => import("./demos/System").then((m) => m.System)) },
      { name: "Reactivity", detail: "computed(async fn), <Loading> and linkedSignal: data that loads, a placeholder, a pick that resets", icon: "system", screen: lazy(() => import("./demos/ReactivityDemo").then((m) => m.ReactivityDemo)) },
      { name: "Storage", detail: "nsh/storage: a launch count, a note saved as you type, the stored keys", icon: "storage", screen: lazy(() => import("./demos/Storage").then((m) => m.StorageDemo)) },
      { name: "Updater", detail: "nsh/updater: ask for a newer version, download it, replace the app", icon: "system", screen: lazy(() => import("./demos/Updater").then((m) => m.UpdaterDemo)) },
      { name: "Notifications", detail: "Asking for the permission, a notification shown, replaced and pressed, the badge on the app's icon", icon: "spark", screen: lazy(() => import("./demos/NotificationsDemo").then((m) => m.NotificationsDemo)) },
      { name: "Sound", detail: "A sound for each kind of moment, played with the UI as it changes", icon: "media", screen: lazy(() => import("./demos/SoundDemo").then((m) => m.SoundDemo)) },
      { name: "Media session", detail: "Lock screen, Control Center, shade and headset transport controls", icon: "media", screen: lazy(() => import("./demos/MediaSessionDemo").then((m) => m.MediaSessionDemo)) },
      { name: "URL scheme", detail: "UrlScheme: nsh-gallery:// links that open the app", icon: "system", screen: lazy(() => import("./demos/UrlSchemeDemo").then((m) => m.UrlSchemeDemo)) },
      { name: "Windows", detail: "A writing app's windows: a floating inspector, preferences, a command palette, the document on its own", icon: "layers", screen: lazy(() => import("./demos/WindowsDemo").then((m) => m.WindowsDemo)) },
      { name: "Tray", detail: "nsh/desktop: an icon in the system tray with its tooltip, click and menu", icon: "system", screen: lazy(() => import("./demos/TrayDemo").then((m) => m.TrayDemo)) },
      { name: "Global shortcut", detail: "nsh/desktop: a keystroke heard whichever app has the keyboard", icon: "system", screen: lazy(() => import("./demos/ShortcutDemo").then((m) => m.ShortcutDemo)) },
      { name: "Keyboard", detail: "Held arrows, modifier chords, capture bubbling and native Input ownership", icon: "button", screen: lazy(() => import("./demos/KeyboardDemo").then((m) => m.KeyboardDemo)) },
      { name: "Standard APIs", detail: "Files, processes, TCP, WebSockets, buffers, crypto and utilities", icon: "terminal", screen: lazy(() => import("./demos/Standard").then((m) => m.StandardDemo)) },
    ],
  },
];

/**
 * The demos left out of a terminal's index: those it has nothing to show for, a rich editor (formatting a terminal
 * cannot show), notifications (a terminal posts none) and media controls (a terminal has no Now Playing surface).
 */
const TERMINAL_HIDDEN: Record<string, true> = { Shader: true, WebView: true, Video: true, RichEditor: true, Notifications: true, "Media session": true };
const keyboardAvailable = !terminal && (platform.desktop || platform.os === "web");
const groups = allGroups.map((g) => ({
  ...g,
  demos: g.demos.filter((demo) =>
    (!terminal || !TERMINAL_HIDDEN[demo.name]) && (demo.name !== "Keyboard" || keyboardAvailable)),
}));

/** A group's demos (all of them, or those the search found) in runs under
 * their subheadings: one run without a subheading outside Elements. */
function runs(demos: DemoEntry[]): { title?: string; demos: DemoEntry[] }[] {
  const out: { title?: string; demos: DemoEntry[] }[] = [];
  for (const demo of demos) {
    const title = parts.get(demo);
    if (out.length === 0 || out[out.length - 1].title !== title) out.push({ title, demos: [] });
    out[out.length - 1].demos.push(demo);
  }
  return out;
}

/** A demo of the phone's index: its icon, its name and one line of what it shows. */
function DemoRow(props: { demo: DemoEntry; first: boolean }) {
  return (
    <Press onPress={() => nav.push({ name: "demo", demo: props.demo })} accessibilityLabel={props.demo.name}>
      <View style={{ minHeight: 60, flexDirection: "row", alignItems: "center", gap: 14, paddingHorizontal: 16 }}>
        <If when={!props.first}>
          <View style={{ position: "absolute", top: 0, left: 60, right: 0, height: 1, backgroundColor: colors.line }} />
        </If>
        <IconTile name={props.demo.icon} size={30} />
        <View style={{ flex: 1, gap: 1 }}>
          <Text style={{ fontSize: 16, fontWeight: "500", color: colors.text }}>{props.demo.name}</Text>
          <Text style={{ numberOfLines: 1, fontSize: 13, color: colors.muted }}>{props.demo.detail}</Text>
        </View>
        <Icon name="chevron" size={14} tint={colors.faint} />
      </View>
    </Press>
  );
}

function Home() {
  return (
    // iOS 26 draws the large title under the bar's background, so the bar is
    // clear at rest, over the page's same color, and filled once scrolled.
    <NavPage title="Gallery" {...header} headerLargeTitle headerTransparent={platform.os === "ios"} headerBackgroundOnScroll headerRight={<Toggles bar />} header={<PageHeader title="Gallery" root right={<Toggles />} />}>
      <Scroll style={{ flex: 1, backgroundColor: colors.background }}>
        <View style={{ paddingTop: 12, paddingBottom: 40, gap: 28 }}>
          <Banner />
          <Each of={groups}>
            {(group, g) => (
              <Appear index={g()}>
                <View style={{ gap: 8 }}>
                  <View style={{ flexDirection: "row", alignItems: "baseline", paddingHorizontal: 20 }}>
                    <Text style={{ flex: 1, fontSize: 20, fontWeight: "600", letterSpacing: -0.3, color: colors.text }}>{group().title}</Text>
                    <Text style={{ fontSize: 13, color: colors.faint, fontVariant: ["tabular-nums"] }}>{group().demos.length}</Text>
                  </View>
                  <Each of={runs(group().demos)}>
                    {(run, r) => (
                      <>
                        <If when={run().title}>
                          {(title) => <Text style={{ fontSize: 13, fontWeight: "500", color: colors.muted, paddingHorizontal: 20, paddingTop: r() === 0 ? 0 : 8 }}>{title()}</Text>}
                        </If>
                        <View
                          style={{
                            marginHorizontal: 16,
                            backgroundColor: colors.surface,
                            borderRadius: 16,
                            borderCurve: "continuous",
                            borderWidth: 1,
                            borderColor: colors.border,
                            overflow: "hidden",
                          }}
                        >
                          <Each of={run().demos}>{(demo, i) => <DemoRow demo={demo()} first={i() === 0} />}</Each>
                        </View>
                      </>
                    )}
                  </Each>
                </View>
              </Appear>
            )}
          </Each>
        </View>
      </Scroll>
    </NavPage>
  );
}

/** The phone layout: the index, demos pushed over it. */
function Phone() {
  // Back from the desktop layout: the demo it showed stays open.
  if (untracked(wasDesktop)) nav.setRoutes([untracked(nav.routes)[0], { name: "demo", demo: untracked(selected) }]);
  return (
    <NavStack state={nav} style={{ flex: 1, direction: demoDirection() }}>
      {(route) => {
        switch (route.name) {
          case "home":
            return <Home />;
          case "demo": {
            const Demo = route.demo.screen;
            // A demo of its own pages (`fill`) takes the whole page: they show
            // their headers and the way back.
            if (route.demo.fill) {
              return (
                <NavPage title={route.demo.name} headerVisible={false}>
                  <View style={{ flex: 1, backgroundColor: colors.background }}>
                    <Demo />
                  </View>
                </NavPage>
              );
            }
            return (
              <NavPage title={route.demo.name} {...header} header={<PageHeader title={route.demo.name} />}>
                <View style={{ flex: 1, backgroundColor: colors.background }}>
                  <Demo />
                </View>
              </NavPage>
            );
          }
          case "page": {
            const Page = route.page;
            return <Page />;
          }
        }
      }}
    </NavStack>
  );
}

/** The demo the desktop layout shows. */
selected.set(groups[0].demos[0]);
/** Whether the desktop layout has been shown (for the switch back). */
const wasDesktop = signal(false);

/** Shows a demo in the desktop layout, closing what it had pushed; a
 * different demo ticks, quietly. */
const select = (demo: DemoEntry) => {
  if (nav.routes().length > 1) nav.popToRoot();
  if (demo !== untracked(selected)) play("select", { volume: 0.4 });
  selected.set(demo);
};

/** The sound, direction and theme switches, side by side. */
function Toggles(props: { bar?: boolean }) {
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: props.bar ? 0 : 2 }}>
      <SoundToggle bar={props.bar} />
      <DirectionToggle bar={props.bar} />
      <ThemeToggle bar={props.bar} />
    </View>
  );
}

/** What the sidebar's search field holds. */
const query = signal("");

/** The groups and demos whose name or group matches the search, groups left empty dropped. */
const found = computed(() => {
  const q = query().trim().toLowerCase();
  if (!q) return groups;
  return groups
    .map((g) => ({ title: g.title, demos: g.title.toLowerCase().includes(q) ? g.demos : g.demos.filter((d) => d.name.toLowerCase().includes(q)) }))
    .filter((g) => g.demos.length > 0);
});

/** A demo in the sidebar: 28 pt, a fill under the pointer, one flat grey fill
 * when selected, a step stronger while the list has the keyboard focus
 * (`focused`); no edge, light or ring. No stop of Tab: the list is. One
 * row of text in the terminal, which shows the selection as a bar of its own. */
function SidebarRow(props: { demo: DemoEntry; focused: boolean; onLayout: (bounds: Bounds) => void }) {
  const active = () => selected().name === props.demo.name;
  if (terminal) {
    return (
      <View
        onPress={() => select(props.demo)}
        focusable={false}
        onLayout={({ bounds }) => props.onLayout(bounds)}
        role="button"
        accessibilityLabel={props.demo.name}
        accessibilityState={{ selected: active(), current: active() ? "page" : undefined }}
        style={{ height: TERMINAL_ROW, flexDirection: "row", alignItems: "center", paddingHorizontal: TERMINAL_COLUMN }}
      >
        <Text style={{ numberOfLines: 1, flex: 1, fontSize: 14, fontWeight: active() ? "600" : "400", color: colors.text }}>
          {props.demo.name}
        </Text>
      </View>
    );
  }
  return (
    <View
      onPress={() => select(props.demo)}
      focusable={false}
      onLayout={({ bounds }) => props.onLayout(bounds)}
      role="button"
      accessibilityLabel={props.demo.name}
      accessibilityState={{ selected: active(), current: active() ? "page" : undefined }}
      hoverStyle={active() ? undefined : hovered()}
      style={{
        height: 28,
        marginHorizontal: 8,
        flexDirection: "row",
        alignItems: "center",
        gap: 9,
        paddingHorizontal: 9,
        borderRadius: radius.control,
        borderCurve: "continuous",
        backgroundColor: active() ? alpha(colors.text, props.focused ? 0.12 : 0.08) : "transparent",
      }}
    >
      <Icon name={props.demo.icon} size={15} tint={active() ? colors.text : colors.muted} />
      <Text style={{ numberOfLines: 1, flex: 1, fontSize: 13, fontWeight: active() ? "500" : "400", color: active() ? colors.text : alpha(colors.text, 0.78) }}>{props.demo.name}</Text>
    </View>
  );
}

/** Hides or shows the desktop layout's sidebar: the sidebar stays where it
 * is and the content pane slides over it (or off it, uncovering it), so no
 * gap shows while it moves. */
const toggleSidebar = () => sidebarOpen.set(!untracked(sidebarOpen));

/** The button that hides and shows the sidebar: at the sidebar's top row,
 * and in the toolbar while the sidebar is hidden. */
function SidebarToggle() {
  return <ToolButton icon="sidebar" label="Toggle sidebar" title="Sidebar" shortcut={keymap.label("mod+b")} on={sidebarOpen()} onPress={toggleSidebar} />;
}

/** The sidebar's search: filters the demos by name or group as you type
 * (Ctrl+K / Cmd+K focuses it, Enter opens the demo named or else the first
 * found, Escape clears it). */
let searchInput: InputRef | undefined;
/** Focuses the sidebar's search (Ctrl+K / Cmd+K, File › Search Demos). */
const focusSearch = () => searchInput?.focus();

function Search() {
  let input: InputRef | undefined;
  keymap.bind("mod+k", focusSearch);
  // The terminal's field is a lone input; elsewhere the input sits in the field's well beside the icon (below).
  const look = terminal
    ? field()
    : {
        get style() {
          return { ...fieldText({ inWell: true }), paddingStart: 8 };
        },
      };
  const box = (
    <Input
      ref={(node) => (input = searchInput = node)}
      {...look}
      value={query()}
      onChange={({ value }) => query.set(value)}
      onKeyPress={(e) => e.key === "Escape" && query.set("")}
      onSubmit={() => {
        const demos = found().flatMap((g) => g.demos);
        const q = query().trim().toLowerCase();
        const demo = demos.find((d) => d.name.toLowerCase() === q) ?? demos[0];
        if (demo) select(demo);
      }}
      placeholder={terminal ? `Search demos  ${keymap.label("mod+k")}` : "Search demos"}
      accessibilityLabel="Search demos"
    />
  );
  if (terminal) return <View style={{ paddingHorizontal: TERMINAL_COLUMN, paddingBottom: TERMINAL_ROW }}>{box}</View>;
  // The row centers the icon on the field, whatever its height; a press on the icon focuses the input.
  return (
    <View style={{ paddingHorizontal: 8, paddingBottom: 8 }}>
      <View {...fieldLook()} onPress={() => input?.focus()} focusable={false}>
        <View style={{ paddingStart: fieldSize.pad, pointerEvents: "none" }}>
          <Icon name="search" size={14} tint={colors.faint} />
        </View>
        {box}
        <View style={{ paddingEnd: 6, pointerEvents: "none" }}>
          <Kbd label={keymap.label("mod+k")} />
        </View>
      </View>
    </View>
  );
}

/**
 * The sidebar's demos by group (those the search finds): one stop of Tab,
 * as a macOS source list is. While the list has the keyboard focus, Up and
 * Down select the demo before and after, Home and End the first and the
 * last, scrolled into view. Tab moves on past all of them, so the demo's
 * page is a few stops away rather than one per demo.
 */
function DemoList() {
  const focused = signal(false);
  let scroller: ScrollRef | undefined;
  // The offset and the height the list shows, and where each group and
  // each demo in its group is: what scrolls the selected demo into view.
  let offset = 0;
  let height = 0;
  const groupTops = new Map<string, number>();
  const rows = new Map<string, { group: string; bounds: Bounds }>();
  const reveal = (name: string) => {
    const row = rows.get(name);
    if (!row || !scroller) return;
    const top = (groupTops.get(row.group) ?? 0) + row.bounds.origin.y;
    const bottom = top + row.bounds.size.height;
    if (top < offset) scroller.scrollTo({ y: top, animated: true });
    else if (bottom > offset + height) scroller.scrollTo({ y: bottom - height, animated: true });
  };
  /** Selects the demo at `to(at, last)` of those shown: `at` the selected one's place (-1 when the search hides it). */
  const move = (to: (at: number, last: number) => number) => {
    const demos = found().flatMap((g) => g.demos);
    if (demos.length === 0) return;
    const at = demos.findIndex((d) => d.name === selected().name);
    const demo = demos[Math.min(Math.max(to(at, demos.length - 1), 0), demos.length - 1)];
    if (demo.name === selected().name) return;
    select(demo);
    reveal(demo.name);
  };
  // Bound only while the list has the focus: elsewhere the arrows are the
  // page's (a plot's, a scroll view's).
  effect(() => {
    if (!focused()) return;
    keymap.bind(
      {
        up: () => move((at) => at - 1),
        down: () => move((at) => at + 1),
        home: () => move(() => 0),
        end: () => move((_, last) => last),
      },
      { repeat: true },
    );
  });
  return (
    <Scroll
      ref={(node) => (scroller = node)}
      onLayout={({ bounds }) => (height = bounds.size.height)}
      onScroll={(e) => (offset = e.offset.y)}
      style={{ flex: 1 }}
    >
      <View focusable={true} onFocus={() => focused.set(true)} onBlur={() => focused.set(false)} style={{ paddingBottom: terminal ? 0 : 12 }}>
        <Each of={found()}>
          {(group, g) => (
            // In the terminal a blank row parts the groups (a row of its own: the
            // sidebar's edge is a border, inside which margins take no rows), titles
            // and subheadings are faint (a subheading italic too), so neither
            // reads as one more demo.
            <View onLayout={({ bounds }) => groupTops.set(group().title, bounds.origin.y)} style={{ gap: terminal ? 0 : 2 }}>
              <If when={terminal && g() > 0}>
                <View style={{ height: TERMINAL_ROW }} />
              </If>
              <Text
                style={[
                  { fontSize: 12, fontWeight: "600", color: colors.text },
                  terminal ? { height: TERMINAL_ROW, paddingHorizontal: TERMINAL_COLUMN, fontWeight: "400", color: colors.faint } : { paddingHorizontal: 17, paddingTop: g() === 0 ? 8 : 20, paddingBottom: 6 },
                ]}
              >
                {terminal ? group().title.toUpperCase() : group().title}
              </Text>
              <Each of={runs(group().demos)}>
                {(run, r) => (
                  <>
                    <If when={terminal && r() > 0 && run().title}>
                      <View style={{ height: TERMINAL_ROW }} />
                    </If>
                    <If when={run().title}>
                      {(title) => (
                        <Text
                          style={[
                            { fontSize: 12, fontWeight: "500", color: colors.faint },
                            terminal ? { height: TERMINAL_ROW, paddingHorizontal: TERMINAL_COLUMN, fontStyle: "italic" } : { paddingHorizontal: 17, paddingTop: r() === 0 ? 0 : 12, paddingBottom: 4 },
                          ]}
                        >
                          {title()}
                        </Text>
                      )}
                    </If>
                    <Each of={run().demos}>
                      {(demo) => <SidebarRow demo={demo()} focused={focused()} onLayout={(bounds) => rows.set(demo().name, { group: group().title, bounds })} />}
                    </Each>
                  </>
                )}
              </Each>
            </View>
          )}
        </Each>
        <If when={found().length === 0}>
          <Text style={{ fontSize: 12, color: colors.muted, paddingHorizontal: terminal ? TERMINAL_COLUMN : 17, paddingTop: terminal ? 0 : 14 }}>No demo matches “{query().trim()}”</Text>
        </If>
      </View>
    </Scroll>
  );
}

/** The desktop layout's sidebar: the window's controls and the toggle, the
 * search, the demos by group, the app and its appearance. It stays put at
 * the window's start; hidden, the content pane covers it (`ContentPane`),
 * whose edge is the line between them. */
function Sidebar() {
  return (
    <View
      style={{
        position: "absolute",
        top: 0,
        bottom: 0,
        start: 0,
        width: SIDEBAR,
        backgroundColor: colors.sidebar,
      }}
    >
      {/* The sidebar's part of the window's title bar: it steps aside of the window's controls only where it meets them (at the left, so right to left the sidebar is clear of them). */}
      <WindowTitleBar>
        <View
          style={
            terminal
              ? { flex: 1, height: TERMINAL_ROW, flexDirection: "row", alignItems: "center", justifyContent: "flex-end", paddingHorizontal: TERMINAL_COLUMN, marginBottom: TERMINAL_ROW }
              : { flex: 1, height: 44, flexDirection: "row", alignItems: "center", paddingStart: 17, paddingEnd: 10 }
          }
        >
          {!terminal && <Logo size={22} />}
          {!terminal && <Text style={{ marginStart: 8, fontSize: 15, fontWeight: "600", color: colors.text, letterSpacing: -0.2 }}>NSH</Text>}
          <View style={{ flex: 1 }} />
          <SidebarToggle />
        </View>
      </WindowTitleBar>
      <Search />
      <DemoList />
      <View
        style={[
          { flexDirection: "row", alignItems: "center", borderTopWidth: 1, borderTopColor: colors.sidebarBorder },
          // The rule takes a whole row in the terminal: the rest of it is padding.
          terminal ? { gap: TERMINAL_GAP, paddingTop: TERMINAL_ROW - 1, paddingHorizontal: TERMINAL_COLUMN } : { height: 44, gap: 10, paddingStart: 17, paddingEnd: 10 },
        ]}
      >
        {/* Where NSH lives, for screenshots of the gallery. */}
        <Text style={{ flex: 1, numberOfLines: 1, fontSize: 12, color: colors.muted }}>nsh.dev</Text>
        <SettingsMenu />
      </View>
    </View>
  );
}

/** The desktop layout's content pane, over the sidebar's side of the window.
 * Hiding the sidebar, the pane takes the whole window at once, still where
 * it was, and slides over the sidebar; showing it, the pane slides off the
 * sidebar and takes its place beside it once it gets there. The sidebar
 * never moves. */
function ContentPane(props: { children: JSX.Element }) {
  // How far the pane is from the window's start while it covers the
  // sidebar's place: rightwards, or leftwards right to left.
  const beside = (right: boolean) => (right ? -SIDEBAR : SIDEBAR);
  paneDocked.set(untracked(sidebarOpen));
  const slide = createAnimatedValue(0);
  let first = true;
  let wasRtl = untracked(rtl);
  effect(() => {
    const open = sidebarOpen();
    const flipped = rtl();
    if (first) {
      first = false;
      return;
    }
    // The direction changes the side, at once: only showing and hiding slide.
    if (flipped !== wasRtl) {
      wasRtl = flipped;
      slide.stop();
      slide.set(0);
      paneDocked.set(open);
      return;
    }
    const timing = { duration: 220, easing: Easing.out(Easing.cubic) };
    if (!open) {
      // Docked, the pane takes the whole window, moved off by the sidebar's
      // width so it stays where it was, then slides over the sidebar.
      if (untracked(paneDocked)) {
        paneDocked.set(false);
        slide.set(beside(flipped));
      }
      Animated.timing(slide, { ...timing, toValue: 0 }).start();
      return;
    }
    Animated.timing(slide, { ...timing, toValue: beside(flipped) }).start(({ finished }) => {
      if (!finished || !untracked(sidebarOpen)) return;
      paneDocked.set(true);
      slide.set(0);
    });
  });
  return (
    <View style={{ flex: 1, marginStart: paneDocked() ? SIDEBAR : 0, translate: [slide, 0], backgroundColor: colors.background }}>
      {props.children}
      {/* The line between the sidebar and the pane, just outside the pane's start: it moves with the pane, and off the window with it once the sidebar is covered. */}
      <View style={{ position: "absolute", top: 0, bottom: 0, start: -1, width: 1, backgroundColor: colors.sidebarBorder }} />
    </View>
  );
}

/** One setting of the sidebar's menu, checked while it is on. */
function SettingItem(props: { label: string; icon: JSX.Element; checked: boolean; onSelect: () => void }) {
  const look = menuItemLook({ style: terminal ? { height: TERMINAL_ROW, gap: TERMINAL_GAP } : { height: 32, gap: 10 } });
  return (
    <MenuItem
      checked={props.checked}
      closeOnSelect={false}
      onSelect={props.onSelect}
      {...look}
    >
      {!terminal && props.icon}
      <Text style={menuItemLabel()}>{props.label}</Text>
      {!terminal && (
        <View style={{ width: 16, height: 16, alignItems: "center", justifyContent: "center" }}>
          <If when={props.checked}><Icon name="check" size={14} tint={colors.text} /></If>
        </View>
      )}
    </MenuItem>
  );
}

/** The settings menu's appearance: System, Light and Dark as the segments
 * of a segmented control, each a radio item of the menu (icons alone; the
 * terminal, which draws no icons, names them). */
function ThemeSetting() {
  const look = segmentedLook({ size: "small" });
  const option = (value: Appearance, title: string, icon: LucideIconName) => {
    const on = () => appearance() === value;
    return (
      <MenuItem
        role="menuitemradio"
        checked={on()}
        closeOnSelect={false}
        onSelect={() => setAppearance(value)}
        accessibilityLabel={title}
        hoverStyle={on() ? undefined : { backgroundColor: alpha(colors.text, 0.06) }}
        style={{
          ...(terminal ? { paddingHorizontal: TERMINAL_COLUMN } : { width: 30 }),
          alignItems: "center",
          justifyContent: "center",
          borderRadius: 10,
          borderCurve: "continuous",
          borderWidth: 1,
          borderColor: "transparent",
          ...(on() ? look.thumbStyle : {}),
        }}
      >
        <If when={!terminal} else={<Text style={{ color: on() ? colors.text : colors.muted }}>{title}</Text>}>
          <LucideIcon name={icon} size={14} tint={on() ? colors.text : colors.muted} />
        </If>
      </MenuItem>
    );
  };
  return (
    <View style={{ ...menuItemLook({ style: terminal ? { height: TERMINAL_ROW, gap: TERMINAL_GAP } : { height: 36, gap: 10 } }).style }}>
      {!terminal && <LucideIcon name={isDark() ? "moon" : "sun"} size={16} tint={colors.muted} />}
      <Text style={menuItemLabel()}>Theme</Text>
      <View style={{ ...look.style, alignSelf: "center" }}>
        {option("system", "System", "monitor")}
        {option("light", "Light", "sun")}
        {option("dark", "Dark", "moon")}
      </View>
    </View>
  );
}

/** The sidebar's settings: the performance monitor (`setFpsEnabled`), sounds, the demos' direction and the appearance. */
function SettingsMenu() {
  const flipSounds = () => {
    if (soundsOn()) {
      play("toggle", { rate: 0.9 });
      setSoundsOn(false);
    } else {
      setSoundsOn(true);
      play("toggle");
    }
  };
  const trigger = terminal ? (
    <Text style={{ color: colors.text }}>Menu</Text>
  ) : (
    <View accessibilityLabel="Settings menu" hoverStyle={hovered()} activeStyle={{ backgroundColor: alpha(colors.text, 0.09) }} focusVisibleStyle={focusRing()} style={{ width: 28, height: 28, alignItems: "center", justifyContent: "center", borderRadius: radius.control }}>
      <LucideIcon name="settings" size={16} tint={colors.muted} />
    </View>
  );
  return (
    <Menu placement="top" align="end" offset={6} {...menuPopup({ side: "top", minWidth: 210 })} trigger={trigger}>
      <SettingItem label="FPS" icon={<LucideIcon name="activity" size={16} tint={colors.muted} />} checked={fpsEnabled()} onSelect={() => setFpsEnabled(!fpsEnabled())} />
      <SettingItem label="Sounds" icon={<Icon name="volume-high" size={16} tint={colors.muted} />} checked={soundsOn()} onSelect={flipSounds} />
      <SettingItem label="RTL" icon={<LucideIcon name="pilcrow" size={16} tint={colors.muted} />} checked={rtl()} onSelect={() => rtl.set(!rtl())} />
      <ThemeSetting />
    </Menu>
  );
}

/** The selected demo under the window's toolbar: where it is (its group and
 * its name), and the sidebar's toggle while the sidebar is hidden. The
 * terminal's toolbar is one row, then the rule on a row of its own. */
function DemoPane() {
  const group = () => groups.find((g) => g.demos.some((demo) => demo.name === selected().name))?.title ?? "Gallery";
  return (
    <View style={{ flex: 1, backgroundColor: colors.background }}>
      <View style={terminal ? { height: 2 * TERMINAL_ROW, borderBottomWidth: 1, borderBottomColor: colors.line } : undefined}>
        {/* The content pane's part of the window's title bar: clear of the window's controls only while it meets them (the sidebar hidden, or right to left). */}
        <WindowTitleBar style={terminal ? undefined : { borderBottomWidth: 1, borderBottomColor: colors.line }}>
        <View
          style={
            terminal
              ? { flex: 1, height: TERMINAL_ROW, flexDirection: "row", alignItems: "center", gap: TERMINAL_COLUMN, paddingHorizontal: TERMINAL_COLUMN }
              : { flex: 1, height: 43, flexDirection: "row", alignItems: "center", gap: 6, paddingStart: sidebarOpen() && !showsMenuBar ? (selected().panes ? 16 : 32) : 12, paddingEnd: 16 }
          }
        >
          {/* While the sidebar is hidden, its top row's logo and toggle come here. */}
          <If when={!sidebarOpen()}>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 8, marginEnd: terminal ? TERMINAL_COLUMN : 8 }}>
              {!terminal && <Logo size={22} />}
              <SidebarToggle />
            </View>
          </If>
          {/* Windows and Linux: the menu button, which swaps where the demo is for the menu bar until pressed again. */}
          <MenuBarToggle />
          <If
            when={!(showsMenuBar && menuBarShown())}
            else={
              <View style={{ flex: 1, flexDirection: "row" }}>
                <AppMenuBar />
              </View>
            }
          >
            <Text style={{ fontSize: 13, color: colors.muted }}>{group()}</Text>
            <If when={!terminal} else={<Text style={{ fontSize: 13, color: colors.faint }}>›</Text>}>
              <Icon name="chevron" size={12} tint={colors.faint} />
            </If>
            <Text style={{ numberOfLines: 1, flex: 1, fontSize: 13, fontWeight: "600", color: colors.text }}>{selected().name}</Text>
          </If>
        </View>
        </WindowTitleBar>
      </View>
      <View style={{ flex: 1 }}>
        {(() => {
          const Demo = selected().screen;
          return <Demo />;
        })()}
      </View>
    </View>
  );
}

/**
 * The desktop layout: a sidebar of the demos and the selected one beside
 * it, no index to go back to. What a demo pushes opens over it in the
 * content pane, with a back button.
 */
function Desktop() {
  // From the phone layout: show the demo it had open.
  const routes = untracked(nav.routes);
  const open = routes.find((r) => r.name === "demo");
  if (open) selected.set(open.demo);
  if (routes.length > 1) nav.setRoutes([routes[0]]);
  wasDesktop.set(true);
  keymap.bind("mod+b", toggleSidebar);
  const panes = (
    <View style={{ flex: 1, flexDirection: "row", backgroundColor: colors.background, direction: demoDirection() }}>
      <Sidebar />
      <ContentPane>
        <NavStack state={nav} style={{ flex: 1 }}>
          {(route) => {
            if (route.name !== "page") {
              return (
                <NavPage headerVisible={false}>
                  <DemoPane />
                </NavPage>
              );
            }
            const Page = route.page;
            return <Page />;
          }}
        </NavStack>
      </ContentPane>
    </View>
  );
  if (!terminal) return panes;
  return (
    <View style={{ flex: 1, backgroundColor: colors.background }}>
      {panes}
      <KeyHelp />
    </View>
  );
}

/** The keys a terminal's gallery answers, as a TUI's help line has them. */
const KEY_HELP: [string, string][] = [
  ["tab", "next"],
  ["enter", "press"],
  ["ctrl+k", "search"],
  ["ctrl+b", "sidebar"],
  ["ctrl+c", "quit"],
];

/**
 * The terminal's help line under the panes, as Bubbles' `help` draws it: each
 * key muted, what it does fainter, ` • ` between them, a column in from the edge.
 */
function KeyHelp() {
  return (
    <View style={{ flexDirection: "row", height: TERMINAL_ROW, paddingHorizontal: TERMINAL_COLUMN, overflow: "hidden" }}>
      {KEY_HELP.map(([key, does], i) => (
        <Text style={{ numberOfLines: 1, color: colors.faint }}>
          {i > 0 ? " • " : ""}
          <Text style={{ color: colors.muted }}>{key}</Text> {does}
        </Text>
      ))}
    </View>
  );
}

/** The key of the demo left open, shown again on the next launch. */
const LAST_DEMO = "lastDemo";

/** A variable of the environment the gallery runs in that is set, else null. */
function launch(name: string): string | null {
  const value = process.env[name];
  return value ? value : null;
}

/**
 * Reopens the demo left open last time (selected on a desktop, pushed on
 * a phone), then keeps the key current: the demo shown, or none when a
 * phone is back on the index. A name no demo has any more is ignored.
 *
 * `cargo run -- <demo> [--section <title>]` opens another, as GPUI Kit's
 * story does: the runner sets `NSH_GALLERY_DEMO` (a demo's name, any case;
 * a group's title or a subheading opens its first demo),
 * opened instead of the last one, and `NSH_GALLERY_SECTION` (a card's
 * title), the only section of it shown (`focusedSection`), so checking a
 * demo needs no taps or scrolling. `nsh test` reads them as well.
 */
function rememberDemo() {
  const launched = launch("NSH_GALLERY_DEMO");
  focusedSection.set(launch("NSH_GALLERY_SECTION"));
  const restored = signal(false);
  let asked = false;
  effect(() => {
    // Once the window has its size, so the layout is the one that stays
    // (a demo pushed in the phone layout would open again in the desktop's).
    if (asked || windowSize().width === 0) return;
    asked = true;
    (launched != null ? Promise.resolve(launched) : Storage.getItem(LAST_DEMO))
      .then((name) => {
        const wanted = name?.toLowerCase();
        // Nothing kept (a first launch, a test's clean storage): the index.
        if (!wanted) return;
        const all = groups.flatMap((g) => g.demos);
        // A demo by its name, else the first under a group's title or a
        // subheading ("Primitives", "Platform"), which name no demo.
        const demo =
          all.find((d) => d.name.toLowerCase() === wanted) ??
          groups.find((g) => g.title.toLowerCase() === wanted)?.demos[0] ??
          all.find((d) => parts.get(d)?.toLowerCase() === wanted);
        if (launched != null && !demo) console.warn(`NSH_GALLERY_DEMO: no demo or group named "${launched}"`);
        // Only on a fresh start: not over what the user already opened.
        if (demo && untracked(nav.routes).length === 1) {
          if (untracked(desktop)) selected.set(demo);
          else nav.push({ name: "demo", demo });
        }
      })
      .finally(() => restored.set(true));
  });
  effect(() => {
    const open = shownDemo(desktop());
    if (!restored()) return;
    if (open) Storage.setItem(LAST_DEMO, open.name);
    else Storage.removeItem(LAST_DEMO);
  });
}

const SIDEBAR_OPEN = "sidebarOpen";

/**
 * The gallery's application menu on the desktop: only its own commands.
 * NSH adds the platform's standard menus around them (the app menu, Edit
 * and Window on macOS; Edit and Exit on Windows and Linux), so the bar
 * follows each platform's conventions from this one list.
 *
 * Quitting asks first, as an app with unsaved work does: the Quit item,
 * the quit key and the Dock's Quit reach `quitRequest`, which confirms and
 * then calls `Application.quit()`. However the app quits,
 * `Application.on("quit")` saves whether the sidebar was open, read again
 * at the next launch.
 */
function applicationMenu() {
  if (!desktopWindows) return;
  effect(() => AppMenu.setApplicationMenu(appMenuItems()));
  Application.on("quitRequest", () => void confirmQuit());
  Application.on("reopen", () => Window.get("main")?.focus());
  Storage.getItem(SIDEBAR_OPEN).then((open) => {
    if (open != null) sidebarOpen.set(open === "true");
  });
  Application.on("quit", () => Storage.setItem(SIDEBAR_OPEN, String(untracked(sidebarOpen))));
}


/** An item of the gallery's menus: what `setApplicationMenu` takes. */
type AppMenuEntry =
  | { type: "separator" }
  | {
      label?: string;
      role?: "toggleFullScreen" | "quit" | "about";
      shortcut?: string;
      checked?: boolean;
      disabled?: boolean;
      onSelect?: () => void;
      submenu?: AppMenuEntry[];
    };

/** Every demo of the desktop layout, in the sidebar's order. */
const allDemos = () => groups.flatMap((g) => g.demos);

/** Shows the demo `step` places after the one shown (before, when negative). */
const stepDemo = (step: number) => {
  const demos = allDemos();
  const at = demos.findIndex((d) => d.name === untracked(selected).name);
  const demo = demos[at + step];
  if (demo) select(demo);
};

const separator = { type: "separator" } as const;

/**
 * The gallery's own menus, one list for every desktop: macOS shows it in
 * its menu bar, which NSH completes with the app menu (where `quit` goes),
 * Edit and Window; Windows and Linux draw it in the title bar
 * (`AppMenuBar`).
 */
function appMenuItems(): { label: string; submenu: AppMenuEntry[] }[] {
  const demos = allDemos();
  const at = demos.findIndex((d) => d.name === selected().name);
  return [
    {
      label: "File",
      submenu: [{ label: "Search Demos…", shortcut: "mod+k", onSelect: focusSearch }, separator, { role: "quit" }],
    },
    {
      label: "View",
      submenu: [
        { label: "Sidebar", shortcut: "mod+b", checked: sidebarOpen(), onSelect: toggleSidebar },
        separator,
        {
          label: "Theme",
          submenu: (["system", "light", "dark"] as const).map((value) => ({
            label: value === "system" ? "System" : value === "light" ? "Light" : "Dark",
            checked: appearance() === value,
            onSelect: () => setAppearance(value),
          })),
        },
        { label: "Right to Left", checked: rtl(), onSelect: () => rtl.set(!untracked(rtl)) },
        separator,
        { label: "Frame Rate", checked: fpsEnabled(), onSelect: () => setFpsEnabled(!fpsEnabled()) },
        { label: "Sounds", checked: soundsOn(), onSelect: () => setSoundsOn(!soundsOn()) },
        separator,
        { role: "toggleFullScreen" },
      ],
    },
    {
      label: "Go",
      submenu: [
        { label: "Previous Demo", shortcut: "mod+[", disabled: at <= 0, onSelect: () => stepDemo(-1) },
        { label: "Next Demo", shortcut: "mod+]", disabled: at >= demos.length - 1, onSelect: () => stepDemo(1) },
        separator,
        ...groups.map((group) => ({
          label: group.title,
          submenu: group.demos.map((demo) => ({ label: demo.name, checked: demo.name === selected().name, onSelect: () => select(demo) })),
        })),
      ],
    },
    {
      label: "Help",
      submenu: [
        { label: "NSH Website", onSelect: () => void openUrl("https://nsh.dev") },
        { label: "GitHub", onSelect: () => void openUrl("https://github.com/longbridge/nsh") },
        { label: "X (Twitter)", onSelect: () => void openUrl("https://x.com/native_shell") },
        separator,
        // macOS moves its About to the app menu; the drawn bar shows the gallery's.
        platform.os === "macos" ? { role: "about" } : { label: "About", onSelect: () => void showAbout() },
      ],
    },
  ];
}

/** Windows and Linux draw the menus in the title bar; macOS shows them in its menu bar. */
const showsMenuBar = desktopWindows && platform.os !== "macos" && !terminal;
/** The title bar shows the menu bar in place of where the demo is. */
const menuBarShown = signal(false);

/** The title bar's menu button: shows the menu bar, and hides it again. */
function MenuBarToggle() {
  if (!showsMenuBar) return null;
  return <ToolButton icon="hamburger" label="Menu bar" title="Menu" on={menuBarShown()} onPress={() => menuBarShown.set(!untracked(menuBarShown))} />;
}


/**
 * The application menu in the title bar on Windows and Linux: `nsh/base`'s
 * `MenuBar` draws the same `appMenuItems` macOS shows in its menu bar, with
 * the Edit menu and Quit NSH adds, and runs each choice as the platform's
 * menu does. The look is the gallery's menus', as classes.
 */
function AppMenuBar() {
  return (
    <MenuBar
      class="ms-0.5 flex-row gap-0.5"
      titleClass="h-7 justify-center rounded-[7px] px-2.5 text-[13px] font-medium text-foreground hover:bg-foreground/6 aria-expanded:bg-accent"
      popupClass="min-w-[220px] rounded-[10px] border border-border bg-popover p-1 shadow-lg"
      itemClass="h-[26px] gap-2 rounded-md px-2 text-[13px] text-foreground hover:bg-accent focus:bg-accent active:bg-foreground/10 disabled:opacity-50"
      checkClass="w-3.5 text-[12px] text-foreground"
      shortcutClass="text-[11.5px] text-muted-foreground"
      separatorClass="mx-1 mb-[5px] mt-1 h-px bg-border"
    />
  );
}

/** The About box of the drawn menu bar (macOS shows its own from the app menu). */
async function showAbout() {
  await AlertDialog.show({
    title: appInfo().name,
    description: `Version ${appInfo().version}`,
    actions: [{ label: "OK", role: "cancel", id: "ok" }],
    closeOnEscape: true,
  });
}

let confirming = false;

/** Asks before quitting; the quit key pressed again while it asks does nothing. */
async function confirmQuit() {
  if (confirming) return;
  confirming = true;
  try {
    const { action } = await AlertDialog.show({
      title: "Quit NSH Gallery?",
      description: "The demo you have open is opened again at the next launch.",
      actions: [
        { label: "Cancel", role: "cancel", id: "cancel" },
        { label: "Quit", id: "quit" },
      ],
      closeOnEscape: true,
    });
    if (action === "quit") Application.quit();
    else Application.cancelQuitRequest();
  } finally {
    confirming = false;
  }
}

function App() {
  rememberDemo();
  applicationMenu();
  // Every scroll view and list draws the gallery's bar.
  Scrollbar.setTheme(scrollbarTheme);
  return (
    <View style={{ flex: 1, backgroundColor: colors.background }}>
      <If when={!desktop()}>
        <TitleBar />
      </If>
      <If when={desktop()} else={<Phone />}>
        <Desktop />
      </If>
      <Toaster />
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
