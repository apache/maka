import { effect, type JSX, List, Scroll, signal, Text, UrlScheme, View } from "nsh";
import { createAnimatedValue } from "nsh";
import { BackHandler } from "nsh/mobile";
import { platform } from "nsh";
import { AlertDialog, Dialog, NavPage, NavStack, Input, createNavStack, type SheetDetent } from "nsh/base";
import { safeAreaInsets } from "nsh";
import { Icon, type IconName } from "../icons";
import { nav } from "../nav";
import { Appear, backdrop, Badge, Button, Card, colors, DemoPage, density, dialogCard, dialogText, dialogTitle, Figure, finish, header, hint, hovered, IconTile, Inset, motion, PageHeader, Press, radius, Section, Stat, tints, LabeledToggle } from "../ui";
import { TitleBar } from "../TitleBar";

const edges = ["top", "bottom", "left", "right"] as const;

/** The safe-area insets where it renders, one figure per edge. */
function Insets() {
  const insets = safeAreaInsets();
  return (
    <View style={{ flexDirection: "row" }}>
      <Each of={edges}>{(edge) => <Stat width="25%" label={edge()[0].toUpperCase() + edge().slice(1)} value={`${Math.round(insets()[edge()])} pt`} />}</Each>
    </View>
  );
}

/** A row that opens a screen: an icon, a title, the API it shows, a
 * chevron; a hairline above all but the first, the theme's hover fill. */
function LinkRow(props: { icon: IconName; title: string; note: string; first?: boolean; onPress: () => void }) {
  return (
    <Press onPress={props.onPress} accessibilityLabel={props.title}>
      <View
        hoverStyle={hovered()}
        style={{
          minHeight: density.row + (platform.desktop ? 8 : 12),
          flexDirection: "row",
          alignItems: "center",
          gap: 12,
          paddingHorizontal: density.pad,
          paddingVertical: 6,
          borderTopWidth: props.first ? 0 : 1,
          borderTopColor: colors.line,
        }}
      >
        <Icon name={props.icon} size={16} tint={colors.muted} />
        <View style={{ flex: 1, gap: 1 }}>
          <Text style={{ fontSize: density.body, fontWeight: "500", color: colors.text }}>{props.title}</Text>
          <Text style={{ numberOfLines: 1, fontSize: density.note, color: colors.faint }}>{props.note}</Text>
        </View>
        <Icon name="chevron" size={12} tint={colors.faint} />
      </View>
    </Press>
  );
}

/** The body of a pushed screen: what it shows, then where its safe area is;
 * pulled down, `refresh`'s. */
function Page(props: { intro: string; refresh?: Refresh; children?: JSX.Element }) {
  return (
    <Scroll style={{ flex: 1, backgroundColor: colors.background }} refreshing={props.refresh?.refreshing()} onRefresh={props.refresh?.start}>
      <View style={{ padding: 16, paddingBottom: 40, gap: 16 }}>
        <Appear>
          <Text style={{ fontSize: 15, lineHeight: 21, color: colors.muted, paddingHorizontal: 4 }}>{props.intro}</Text>
        </Appear>
        <Appear index={1}>
          <Section title="Safe area" note="safeAreaInsets()">
            <Insets />
          </Section>
        </Appear>
        <Appear index={2}>
          <View style={{ gap: 16 }}>{props.children}</View>
        </Appear>
      </View>
    </Scroll>
  );
}

/** A pull to refresh that takes a second, and how many it has done. */
interface Refresh {
  refreshing: () => boolean;
  count: () => number;
  start: () => void;
}

function createRefresh(): Refresh {
  const refreshing = signal(false);
  const count = signal(0);
  const start = () => {
    refreshing.set(true);
    setTimeout(() => {
      count.update((n) => n + 1);
      refreshing.set(false);
    }, 1000);
  };
  return { refreshing, count, start };
}

const largeTitleIntro = (refresh: Refresh) =>
  `iOS: the title shrinks into the bar as the content scrolls. Pull down to refresh${refresh.count() ? ` (refreshed ${refresh.count()}×)` : ""}.`;

/** A row of the large title pages: its number and where it starts. */
function OffsetRow(props: { n: number; inset?: number }) {
  return (
    <View
      style={{
        height: 48,
        flexDirection: "row",
        alignItems: "center",
        paddingHorizontal: props.inset ?? 10,
        borderTopWidth: props.n === 1 ? 0 : 1,
        borderTopColor: colors.line,
      }}
    >
      <Text style={{ flex: 1, fontSize: 15, color: colors.text }}>Row {props.n}</Text>
      <Text style={{ fontSize: 13, color: colors.faint, fontVariant: ["tabular-nums"] }}>{`${props.n * 48} pt`}</Text>
    </View>
  );
}

function LargeTitle() {
  const refresh = createRefresh();
  return (
    <NavPage title="Large title" {...header} headerLargeTitle headerTransparent header={<PageHeader title="Large title" />}>
      <Page intro={largeTitleIntro(refresh)} refresh={refresh}>
        <Card flush>
          <Inset padding={0} gap={0}>
            <Each of={Array.from({ length: 20 }, (_, i) => i + 1)}>{(i) => <OffsetRow n={i()} />}</Each>
          </Inset>
        </Card>
      </Page>
    </NavPage>
  );
}

/** A large title over a virtualized list, refreshed by a pull. */
function LargeTitleList() {
  const refresh = createRefresh();
  const rows = Array.from({ length: 200 }, (_, i) => i + 1);
  return (
    <NavPage title="Large title list" {...header} headerLargeTitle headerTransparent header={<PageHeader title="Large title list" />}>
      <List
        each={rows}
        estimatedItemSize={48}
        style={{ flex: 1, backgroundColor: colors.background }}
        contentStyle={{ paddingBottom: 40 }}
        refreshing={refresh.refreshing()}
        onRefresh={refresh.start}
        header={<Text style={{ fontSize: 15, lineHeight: 21, color: colors.muted, paddingHorizontal: 20, paddingTop: 16, paddingBottom: 12 }}>{largeTitleIntro(refresh)}</Text>}
      >
        {(i) => <OffsetRow n={i()} inset={20} />}
      </List>
    </NavPage>
  );
}

function Transparent() {
  return (
    <NavPage
      title="Transparent"
      headerTransparent
      headerStyle={{ tintColor: colors.text, color: colors.text }}
      header={<PageHeader title="Transparent" transparent tint={colors.text} />}
    >
      <View style={{ flex: 1, backgroundColor: colors.background, overflow: "hidden", padding: 16, paddingBottom: 56, justifyContent: "flex-end", gap: 16 }}>
        <View style={{ position: "absolute", top: -90, right: -70, width: 320, height: 320, borderRadius: 160, backgroundColor: tints.accent }} />
        <View style={{ position: "absolute", top: 150, left: -110, width: 260, height: 260, borderRadius: 130, backgroundColor: tints.info }} />
        <Appear>
          <View style={{ gap: 12 }}>
            <View style={{ flexDirection: "row" }}>
              <Badge label="headerTransparent" tone="accent" />
            </View>
            <Text style={{ fontSize: 30, fontWeight: "700", letterSpacing: -0.5, color: colors.text }}>Content under the header</Text>
            <Text style={{ fontSize: 15, lineHeight: 21, color: colors.muted }}>
              The circles start at the top of the screen; the bar and its back button float over them.
            </Text>
          </View>
        </Appear>
        <Appear index={1}>
          <Inset>
            <Insets />
          </Inset>
        </Appear>
      </View>
    </NavPage>
  );
}

function CustomHeader() {
  const likes = signal(0);
  // Each call makes the elements anew: the system header (phones) and the
  // app's (desktops, the web) each mount their own.
  const left = () => (
    <Text onPress={() => nav.pop()} hitSlop={10} style={{ color: colors.onAccent, fontSize: 17, fontWeight: "500" }}>
      Close
    </Text>
  );
  const center = () => (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 7 }}>
      <View style={{ width: 10, height: 10, borderRadius: 5, backgroundColor: colors.onAccent }} />
      <Text style={{ color: colors.onAccent, fontSize: 17, fontWeight: "700" }}>Custom title</Text>
    </View>
  );
  const right = () => (
    <View onPress={() => likes.set(likes() + 1)} hitSlop={10} style={{ flexDirection: "row", alignItems: "center", gap: 5 }}>
      <Icon name="star" size={18} tint={colors.onAccent} />
      <Text style={{ color: colors.onAccent, fontSize: 17, fontWeight: "600", fontVariant: ["tabular-nums"] }}>{likes()}</Text>
    </View>
  );
  return (
    <NavPage
      title="Custom"
      headerStyle={{ tintColor: colors.onAccent, backgroundColor: colors.accentFill, color: colors.onAccent }}
      headerBackVisible={false}
      headerLeft={left()}
      headerTitle={center()}
      headerRight={right()}
      header={<PageHeader title="Custom" background={colors.accentFill} left={left()} center={center()} right={right()} />}
    >
      <Page intro="The header's items are views: the star on the right counts presses and re-renders the header.">
        <Section title="Header" note="headerRight">
          <Figure value={String(likes())} unit={likes() === 1 ? "star" : "stars"} />
        </Section>
      </Page>
    </NavPage>
  );
}

/** A custom title longer than the bar: it shrinks and clamps between the
 * back button and the trailing item, which stay on the bar. */
function LongTitle() {
  const title = "A session title long enough to need more than one phone's width";
  const center = () => (
    <View style={{ flex: 1, flexDirection: "row", alignItems: "center", gap: 8 }}>
      <Text style={{ numberOfLines: 1, flex: 1, minWidth: 0, fontSize: 17, fontWeight: "600", color: colors.text }}>
        {title}
      </Text>
      <Icon name="chevron-down" size={18} tint={colors.muted} />
    </View>
  );
  const right = () => (
    <Text hitSlop={10} style={{ color: colors.accent, fontSize: 17, fontWeight: "500" }}>
      Edit
    </Text>
  );
  return (
    <NavPage title="Long title" headerTitle={center()} headerRight={right()} header={<PageHeader title="Long title" center={center()} right={right()} />}>
      <Page intro="The title view takes the room between the bar's items: a long title clamps to one line, and the chevron and Edit stay visible.">
        <Section title="Header" note="headerTitle">
          <Text style={{ color: colors.muted }}>{title}</Text>
        </Section>
      </Page>
    </NavPage>
  );
}

/** Trailing iOS bar buttons with a native menu; other platforms keep the
 * `headerRight` views. */
function NativeBarButtons() {
  const filter = signal<"all" | "open" | "done">("all");
  const log = signal("Tap Edit, Filter or +");
  const editing = signal(false);
  const right = () => (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 14 }}>
      <Text
        onPress={() => {
          editing.set(!editing());
          log.set(editing() ? "Editing" : "Edit");
        }}
        hitSlop={10}
        style={{ color: colors.accent, fontSize: 17, fontWeight: "500" }}
      >
        {editing() ? "Done" : "Edit"}
      </Text>
      <Text
        onPress={() => log.set(`Filter: ${filter()}`)}
        hitSlop={10}
        style={{ color: colors.accent, fontSize: 17, fontWeight: "500" }}
      >
        Filter
      </Text>
      <Text onPress={() => log.set("Add")} hitSlop={10} style={{ color: colors.accent, fontSize: 22, fontWeight: "400" }}>
        +
      </Text>
    </View>
  );
  return (
    <NavPage
      title="Bar buttons"
      {...header}
      headerRight={right()}
      header={<PageHeader title="Bar buttons" right={right()} />}
      ios={{
        headerRightItems: [
          {
            key: "edit",
            label: editing() ? "Done" : "Edit",
            onPress: () => {
              editing.set(!editing());
              log.set(editing() ? "Editing" : "Edit");
            },
          },
          {
            key: "filter",
            label: "Filter",
            menu: [
              {
                label: "All",
                checked: filter() === "all",
                onSelect: () => {
                  filter.set("all");
                  log.set("Filter: all");
                },
              },
              {
                label: "Open",
                checked: filter() === "open",
                onSelect: () => {
                  filter.set("open");
                  log.set("Filter: open");
                },
              },
              {
                label: "Done",
                checked: filter() === "done",
                onSelect: () => {
                  filter.set("done");
                  log.set("Filter: done");
                },
              },
              {
                label: "Danger",
                inline: true,
                submenu: [
                  {
                    label: "Clear filters",
                    destructive: true,
                    symbol: "trash",
                    onSelect: () => {
                      filter.set("all");
                      log.set("Filters cleared");
                    },
                  },
                ],
              },
            ],
          },
          {
            key: "add",
            systemItem: "add",
            label: "Add",
            onPress: () => log.set("Add"),
          },
        ],
      }}
    >
      <Page
        intro={hint(
          "iOS: Edit, Filter (a native menu with a check mark) and + share one Liquid Glass group on iOS 26. Android and the desktops show the same actions as headerRight views.",
          "The trailing actions are views here; on iOS they are UIKit bar buttons with a native Filter menu.",
        )}
      >
        <Section title="Last action" note="onPress / onSelect">
          <Figure value={log()} />
        </Section>
        <Section title="Filter" note="checked menu item">
          <View style={{ flexDirection: "row" }}>
            <Stat width="33%" label="All" value={filter() === "all" ? "On" : "—"} tone={filter() === "all" ? "up" : "neutral"} />
            <Stat width="33%" label="Open" value={filter() === "open" ? "On" : "—"} tone={filter() === "open" ? "up" : "neutral"} />
            <Stat width="34%" label="Done" value={filter() === "done" ? "On" : "—"} tone={filter() === "done" ? "up" : "neutral"} />
          </View>
        </Section>
      </Page>
    </NavPage>
  );
}

function Locked() {
  return (
    <NavPage title="No swipe back" {...header} popOnSwipe={false} header={<PageHeader title="No swipe back" />}>
      <Page
        intro={hint(
          "The back gesture is off on this screen: no swipe on iOS, no predictive animation on Android. The back buttons still work.",
          "The back gesture is off on this screen (touch screens only). The back button, Escape and Alt+Left still work.",
        )}
      >
        <Section title="Leaving" note="popOnSwipe={false}">
          <View style={{ flexDirection: "row" }}>
            <Stat width="50%" label="Swipe / predictive" value="Off" tone="danger" />
            <Stat width="50%" label="Back buttons" value="On" tone="up" />
          </View>
        </Section>
      </Page>
    </NavPage>
  );
}

/** `popOnBack={false}`: leaving with unsaved text asks first. */
function Unsaved() {
  const text = signal("");
  const focused = signal(false);
  const confirm = async () => {
    const { action } = await AlertDialog.show({
      title: "Discard your changes?",
      actions: [
        { label: "Keep editing", role: "cancel", id: "keep" },
        { label: "Discard", role: "destructive", id: "discard" },
      ],
    });
    if (action === "discard") nav.pop();
  };
  return (
    <NavPage
      title="Unsaved changes"
      {...header}
      popOnBack={text().length === 0}
      onBackPress={confirm}
      header={<PageHeader title="Unsaved changes" onBack={() => (text().length > 0 ? confirm() : nav.pop())} />}
    >
      <Page
        intro={hint(
          "Type something, then go back (header button, swipe, Android back): the screen asks first.",
          "Type something, then go back (header button, Escape, Alt+Left, the mouse's back button): the screen asks first.",
        )}
      >
        <Card icon="form" title="Draft" subtitle="popOnBack + onBackPress" right={<Badge label={text().length > 0 ? "Guarded" : "Empty"} tone={text().length > 0 ? "warn" : "neutral"} />}>
          <Input
            value={text()}
            onChange={({ value }) => text.set(value)}
            onFocus={() => focused.set(true)}
            onBlur={() => focused.set(false)}
            placeholder="A draft"
            style={{
              placeholderColor: colors.muted,
              caretColor: colors.accent,
              selectionColor: colors.accent,
              height: 48,
              paddingHorizontal: 14,
              fontSize: 15,
              color: colors.text,
              backgroundColor: colors.field,
              borderWidth: 1,
              borderColor: focused() ? colors.text : colors.fieldBorder,
              borderRadius: radius.control,
              ...finish.field,
            }}
          />
          <Text style={{ fontSize: 13, color: colors.muted }}>
            {text().length > 0 ? `${text().length} characters would be lost: back asks first` : "Nothing to lose: back pops"}
          </Text>
        </Card>
      </Page>
    </NavPage>
  );
}

function Slid() {
  return (
    <NavPage title="Slide" {...header} animation="slide" header={<PageHeader title="Slide" />}>
      <Page intro="This screen slid in, on desktop too, and slides out." />
    </NavPage>
  );
}

function Faded() {
  return (
    <NavPage title="Fade" {...header} animation="fade" header={<PageHeader title="Fade" />}>
      <Page intro="This screen faded in, and fades out." />
    </NavPage>
  );
}

function Instant() {
  return (
    <NavPage title="No animation" {...header} animation="none" header={<PageHeader title="No animation" />}>
      <Page intro="Shown without a transition, and removed without one." />
    </NavPage>
  );
}

/** Padding by the insets of the root the view renders in, on every edge. */
const safeAreaPadding = {
  paddingTop: "env(safe-area-inset-top)",
  paddingRight: "env(safe-area-inset-right)",
  paddingBottom: "env(safe-area-inset-bottom)",
  paddingLeft: "env(safe-area-inset-left)",
} as const;

function Headerless() {
  return (
    <NavPage headerVisible={false}>
      <View style={{ flex: 1, backgroundColor: colors.background, ...safeAreaPadding }}>
        <View style={{ flex: 1, padding: 16, gap: 16 }}>
          <Appear>
            <View style={{ gap: 8, paddingHorizontal: 4, paddingTop: 12 }}>
              <View style={{ flexDirection: "row" }}>
                <Badge label="headerVisible={false}" tone="accent" />
              </View>
              <Text style={{ fontSize: 30, fontWeight: "700", letterSpacing: -0.5, color: colors.text }}>No header</Text>
              <Text style={{ fontSize: 15, lineHeight: 21, color: colors.muted }}>
                The screen owns the whole surface; padding of env(safe-area-inset-*) keeps it clear of the status bar and the home indicator.
              </Text>
            </View>
          </Appear>
          <Appear index={1}>
            <Section title="Safe area" note="env(safe-area-inset-*)">
              <Insets />
            </Section>
          </Appear>
          <View style={{ flex: 1 }} />
          <Button variant="secondary" label="Back" onPress={() => nav.pop()} />
        </View>
      </View>
    </NavPage>
  );
}

function Deep(props: { depth: number }) {
  return (
    <NavPage title={`Level ${props.depth}`} {...header} header={<PageHeader title={`Level ${props.depth}`} />}>
      <Page intro="Every push is a native screen; popToRoot() unwinds them all at once.">
        <Card icon="nav" title={`Level ${props.depth}`} subtitle={`${props.depth} deep in the stack`}>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
            <Each of={Array.from({ length: props.depth }, (_, i) => i + 1)}>
              {(level) => (
                <View
                  style={{
                    width: 32,
                    height: 32,
                    borderRadius: 8,
                    alignItems: "center",
                    justifyContent: "center",
                    borderWidth: level() === props.depth ? 0 : 1,
                    borderColor: colors.border,
                    backgroundColor: level() === props.depth ? colors.accentFill : colors.raised,
                    ...(level() === props.depth ? finish.accent : finish.raised),
                  }}
                >
                  <Text style={{ fontSize: 13, fontWeight: "600", fontVariant: ["tabular-nums"], color: level() === props.depth ? colors.onAccent : colors.muted }}>{level()}</Text>
                </View>
              )}
            </Each>
          </View>
          <View style={{ flexDirection: "row", gap: 8 }}>
            <Button flex={1} label="Deeper" icon="plus" onPress={() => nav.push({ name: "page", page: () => <Deep depth={props.depth + 1} /> })} />
            <Button flex={1} label="To the index" variant="secondary" onPress={() => nav.popToRoot()} />
          </View>
        </Card>
      </Page>
    </NavPage>
  );
}

type Sheet = "fullScreen" | "pageSheet" | "stacked" | "formSheet" | "fade" | "dialog" | "kept" | null;

const modals: { key: Exclude<Sheet, null>; title: string; note: string; icon: IconName }[] = [
  { key: "fullScreen", title: "Full screen", note: "Slides up", icon: "mobile" },
  { key: "pageSheet", title: "Page sheet", note: hint("iOS sheet", "A tall centered card"), icon: "components" },
  { key: "stacked", title: "Half-height sheet", note: platform.os === "ios" ? "iOS detents, pages inside" : "Pages inside", icon: "lists" },
  { key: "formSheet", title: "Form sheet", note: hint("iOS, centered", "A smaller centered card"), icon: "form" },
  { key: "fade", title: "Fade", note: "Fades in", icon: "spark" },
  { key: "dialog", title: "Card dialog", note: "Over the page", icon: "bell" },
  { key: "kept", title: "Kept open", note: hint("No swipe to close", "Escape does not close"), icon: "arrow-down" },
];

/** A modal's content: what it is, its safe area, a close button. */
function ModalBody(props: { title: string; note: string; body: string; fullScreen?: boolean; onClose: () => void }) {
  return (
    <View style={{ flex: 1, backgroundColor: colors.background, ...safeAreaPadding }}>
      <If when={props.fullScreen}><TitleBar /></If>
      <View style={{ flex: 1, padding: 16, gap: 16 }}>
        <View style={{ gap: 8, paddingHorizontal: 4, paddingTop: 8 }}>
          <View style={{ flexDirection: "row" }}>
            <Badge label={props.note} tone="accent" />
          </View>
          <Text style={{ fontSize: 28, fontWeight: "700", letterSpacing: -0.5, color: colors.text }}>{props.title}</Text>
          <Text style={{ fontSize: 15, lineHeight: 21, color: colors.muted }}>{props.body}</Text>
        </View>
        <Section title="Safe area" note="the modal's">
          <Insets />
        </Section>
        <View style={{ flex: 1 }} />
        <Button variant="secondary" label="Close" onPress={props.onClose} />
      </View>
    </View>
  );
}

/** The settings a page of the stacked sheet opens, with their choices. */
const sheetPages: { name: string; icon: IconName; choices: string[] }[] = [
  { name: "Appearance", icon: "styles", choices: ["Automatic", "Light", "Dark"] },
  { name: "Notifications", icon: "bell", choices: ["Everything", "Mentions only", "Nothing"] },
  { name: "Sorting", icon: "sliders", choices: ["Newest first", "Oldest first", "By name"] },
];

/** An iOS page sheet that opens at half the screen with the system's
 * grabber and drags to full height (`detents`, `detent`,
 * `onDetentChange`), holding a stack whose pages come with the system's
 * header, back button and swipe back. Elsewhere the dialog covers the
 * window and the stack shows the app's header. */
function StackedSheet(props: { open: boolean; onClose: () => void }) {
  const detent = signal<SheetDetent>("medium");
  const pages = createNavStack<string>(["Settings"]);
  const chosen = signal<Record<string, string>>({});
  const choice = (name: string) => chosen()[name] ?? sheetPages.find((p) => p.name === name)?.choices[0] ?? "";
  const full = () => detent() === "large";
  // Only iOS's system sheet rests at detents: elsewhere it is full height.
  const detents = platform.os === "ios";
  // The next opening starts at half height, on the first page.
  const done = () => {
    detent.set("medium");
    pages.popToRoot();
    props.onClose();
  };
  return (
    <Dialog
      open={props.open}
      presentation="pageSheet"
      detents={["medium", "large"]}
      detent={detent()}
      onDetentChange={({ detent: next }) => detent.set(next)}
      grabber
      accessibilityLabel="Settings"
      onOpenChange={({ open }) => !open && done()}
      style={{ flex: 1 }}
    >
      <NavStack state={pages} style={{ flex: 1 }}>
        {(route) => (
          <NavPage
            title={route}
            {...header}
            header={<PageHeader title={route} root={route === "Settings"} onBack={() => pages.pop()} />}
            style={{ backgroundColor: colors.background }}
          >
            {route === "Settings" ? (
              <Scroll style={{ flex: 1 }}>
                <View style={{ padding: 16, gap: 16 }}>
                  {detents ? (
                    <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                      <Badge label={full() ? "Full height" : "Half height"} tone="accent" />
                      <Text style={{ flex: 1, fontSize: 13, color: colors.muted }}>Drag the grabber, or scroll up, to change the height.</Text>
                    </View>
                  ) : null}
                  <Card title="Settings" subtitle="Each opens a page" flush>
                    <View>
                      <Each of={sheetPages}>
                        {(page, i) => <LinkRow first={i() === 0} icon={page().icon} title={page().name} note={choice(page().name)} onPress={() => pages.push(page().name)} />}
                      </Each>
                    </View>
                  </Card>
                  <View style={{ flexDirection: "row", gap: 8 }}>
                    {detents ? <Button flex={1} label={full() ? "Half height" : "Full height"} variant="secondary" onPress={() => detent.set(full() ? "medium" : "large")} /> : null}
                    <Button flex={1} label="Done" onPress={done} />
                  </View>
                </View>
              </Scroll>
            ) : (
              <Scroll style={{ flex: 1 }}>
                <View style={{ padding: 16, gap: 16 }}>
                  <Card title={route} subtitle={hint("Back with the header's button or a swipe from the edge", "Back with the header's button")} flush>
                    <View>
                      <Each of={sheetPages.find((p) => p.name === route)?.choices ?? []}>
                        {(name, i) => (
                          <LinkRow
                            first={i() === 0}
                            icon={choice(route) === name() ? "check" : "radio"}
                            title={name()}
                            note={choice(route) === name() ? "Chosen" : ""}
                            onPress={() => {
                              chosen.set({ ...chosen(), [route]: name() });
                              pages.pop();
                            }}
                          />
                        )}
                      </Each>
                    </View>
                  </Card>
                </View>
              </Scroll>
            )}
          </NavPage>
        )}
      </NavStack>
    </Dialog>
  );
}

/** A stack's pages and the app's address, the same code on every
 * platform: the app maps its own routes to an address
 * (`#/messages/Invoice`), opens at `UrlScheme.url()`, gives each page its
 * address as the stack changes (`onChange` → `UrlScheme.setUrl`, the
 * browser's back included, which pops the stack) and hears links
 * (`UrlScheme.on("open")`) and the moves the stack does not account for
 * (`UrlScheme.on("change")`). Only the web shows the address. */
function Addressed() {
  const prefix = "#/messages/";
  const opened = (UrlScheme.url() ?? "").split("#")[1] ?? "";
  const start = `#${opened}`.startsWith(prefix) ? ["Inbox", decodeURIComponent(`#${opened}`.slice(prefix.length))] : ["Inbox"];
  const messages = createNavStack<string>(start);
  const changes = signal(0);
  const opens = signal(0);
  const address = signal(UrlScheme.url() ?? "");
  UrlScheme.on("open", ({ url }) => {
    opens.set(opens() + 1);
    address.set(url);
  });
  // A back or forward between entries of the same pages, or an address the
  // user typed (the web): the stack stays, the address shown follows.
  UrlScheme.on("change", ({ url }) => address.set(url));
  // The address without the app's part, then the open message's.
  const addressOf = (top: string) => `${(UrlScheme.url() ?? "").split("#")[0]}${top === "Inbox" ? "" : prefix + encodeURIComponent(top)}`;
  // The app's part of an address: the same on the web (the page's address
  // before it) and elsewhere.
  const shown = (url: string) => (url.includes("#") ? `#${url.split("#")[1]}` : "");
  return (
    <View style={{ gap: 8 }}>
      <View style={{ height: 200, borderRadius: radius.inset, overflow: "hidden", borderWidth: 1, borderColor: colors.line }}>
        <NavStack
          state={messages}
          style={{ flex: 1 }}
          onChange={({ routes }) => {
            changes.set(changes() + 1);
            UrlScheme.setUrl(addressOf(routes[routes.length - 1]));
            address.set(UrlScheme.url() ?? "");
          }}
        >
          {(route) => (
            // The card's surface, not the system's page color, under each page.
            <NavPage
              header={<Text style={{ padding: 12, fontSize: 15, fontWeight: "600", color: colors.text }}>{route}</Text>}
              style={{ backgroundColor: colors.surface }}
            >
              <View style={{ padding: 12, gap: 8 }}>
                {route === "Inbox" ? (
                  <Each of={["Welcome", "Invoice", "Travel"]}>
                    {(name) => <Button label={`Open ${name()}`} variant="secondary" onPress={() => messages.push(name())} />}
                  </Each>
                ) : (
                  <Button label="Back to the inbox" variant="secondary" onPress={() => messages.pop()} />
                )}
              </View>
            </NavPage>
          )}
        </NavStack>
      </View>
      <Text style={{ fontSize: 13, lineHeight: 18, color: colors.muted }}>
        {`${changes()} changes, ${opens()} opens: ${shown(address()) || "no address"}`}
      </Text>
    </View>
  );
}

export function Navigation() {
  const sheet = signal<Sheet>(null);
  const intercept = signal(false);
  const backs = signal(0);
  const cancels = signal(0);
  const close = () => sheet.set(null);
  // A listener hears the button before the stack pops it; listening only
  // while intercepting keeps Android's back gesture previewing the pop.
  effect(() => {
    if (!intercept()) return;
    // Removed with the effect when it runs again.
    BackHandler.on("press", () => {
      backs.set(backs() + 1);
      return true;
    });
  });
  const push = (page: () => JSX.Element) => () => nav.push({ name: "page", page });
  // The card dialog springs up from a little smaller each time it opens.
  const pop = createAnimatedValue(0);
  effect(() => {
    if (sheet() !== "dialog") return;
    pop.set(0);
    pop.spring(1, motion.settle);
  });
  const current = () => modals.find((m) => m.key === sheet());

  return (
    <DemoPage
      cards={[
        () => (
          <Card icon="nav" title="Native stack" subtitle="Headers, transitions, the safe area" right={<Badge label={hint("UIKit / View", platform.os === "linux" ? "GTK 4" : "Native views")} />}>
            <Insets />
          </Card>
        ),
        () => (
          <Card title="Pages" subtitle="Page options, pushed with nav.push" flush>
            <View>
              <LinkRow first icon="text" title="Large title" note="headerLargeTitle" onPress={push(LargeTitle)} />
              <LinkRow icon="lists" title="Large title list" note="headerLargeTitle, List" onPress={push(LargeTitleList)} />
              <LinkRow icon="styles" title="Transparent header" note="headerTransparent" onPress={push(Transparent)} />
              <LinkRow icon="star" title="Custom header items" note="headerLeft / Title / Right" onPress={push(CustomHeader)} />
              <LinkRow icon="text" title="Long custom title" note="headerTitle, clamped" onPress={push(LongTitle)} />
              <LinkRow icon="sliders" title="Native bar buttons" note="ios.headerRightItems" onPress={push(NativeBarButtons)} />
              <LinkRow icon="mobile" title="No header" note="headerVisible={false}" onPress={push(Headerless)} />
              <LinkRow icon="nav" title="Slide in" note='animation="slide"' onPress={push(Slid)} />
              <LinkRow icon="spark" title="Fade in" note='animation="fade"' onPress={push(Faded)} />
              <LinkRow icon="animation" title="No animation" note='animation="none"' onPress={push(Instant)} />
              <LinkRow icon="back" title="No swipe back" note="popOnSwipe={false}" onPress={push(Locked)} />
              <LinkRow icon="form" title="Unsaved changes" note="popOnBack + onBackPress" onPress={push(Unsaved)} />
              <LinkRow icon="lists" title="A deep stack" note="push / popToRoot" onPress={push(() => <Deep depth={1} />)} />
            </View>
          </Card>
        ),
        () => (
          <Card title="Modals" subtitle="Presentation styles and transitions" flush>
            <View>
              <Each of={modals}>{(m, i) => <LinkRow first={i() === 0} icon={m().icon} title={m().title} note={m().note} onPress={() => sheet.set(m().key)} />}</Each>
            </View>
          </Card>
        ),
        () => (
          <Card title="Address" subtitle="onChange, UrlScheme.setUrl">
            <Addressed />
          </Card>
        ),
        () => (
          <Card
            icon="system"
            title="Back button"
            subtitle={hint("Android: BackHandler", "BackHandler: Escape, Alt+Left")}
            right={<LabeledToggle label="Intercept" value={intercept()} onChange={(v) => intercept.set(v)} />}
          >
            <Figure value={String(backs())} unit={backs() === 1 ? "press" : "presses"} note={intercept() ? "caught" : "popped"} tone={intercept() ? "warn" : "accent"} />
            <Text style={{ fontSize: 13, lineHeight: 18, color: colors.muted }}>
              {intercept()
                ? "The handler returns true: back presses stay on this screen."
                : hint("Off: the back button pops this screen.", "Off: Escape pops this screen, or the app's last screen does nothing.")}
            </Text>
          </Card>
        ),
      ]}
    >
      <Dialog
        open={sheet() === "fullScreen" || sheet() === "pageSheet" || sheet() === "formSheet" || sheet() === "fade"}
        presentation={sheet() === "pageSheet" ? "pageSheet" : sheet() === "formSheet" ? "formSheet" : "fullScreen"}
        animation={sheet() === "fade" ? "fade" : "slide"}
        accessibilityLabel={current()?.title ?? ""}
        onOpenChange={({ open }) => !open && close()}
        style={{ flex: 1 }}
      >
        <ModalBody
          fullScreen={sheet() === "fullScreen" || sheet() === "fade"}
          title={current()?.title ?? ""}
          note={String(sheet())}
          body={hint(
            "Close with the button, the back button (Android) or a swipe down (iOS sheets): it closes natively, then tells the app (onOpenChange).",
            sheet() === "pageSheet" || sheet() === "formSheet" ? "Close with the button, Escape or a click outside the card." : "Close with the button or Escape.",
          )}
          onClose={close}
        />
      </Dialog>
      <StackedSheet open={sheet() === "stacked"} onClose={close} />
      <Dialog
        open={sheet() === "kept"}
        presentation="pageSheet"
        accessibilityLabel="Kept open"
        closeOnEscape={false}
        closeOnBackdropPress={false}
        closeOnSwipe={false}
        onCancel={() => cancels.set(cancels() + 1)}
        style={{ flex: 1 }}
      >
        <ModalBody
          title="Kept open"
          note="closeOn*={false}"
          body={`${hint("Swiping it down (iOS) and back (Android)", "Escape and clicks outside")} only call onCancel (${cancels()} so far): the button closes it.`}
          onClose={close}
        />
      </Dialog>
      {/* A card in the middle of the window over the scrim: the backdrop, Escape and back close it. */}
      <Dialog
        open={sheet() === "dialog"}
        animation="fade"
        role="alertdialog"
        accessibilityLabel="Delete “Launch notes”?"
        accessibilityDescription="The note and its 14 comments go for everyone it is shared with. This cannot be undone."
        onOpenChange={({ open }) => !open && close()}
        backdropStyle={backdrop()}
        style={{ margin: "auto", width: platform.desktop ? 360 : 340, maxWidth: "90%" }}
      >
        <View style={{ ...dialogCard(), opacity: pop, scale: pop.interpolate({ inputRange: [0, 1], outputRange: [0.96, 1] }) }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
            <IconTile name="trash" size={36} tint={colors.danger} />
            <View style={{ flex: 1, gap: 2 }}>
              <Text style={dialogTitle()}>Delete “Launch notes”?</Text>
              <Text style={{ fontSize: 12, color: colors.faint }}>Edited 2 hours ago · 3 collaborators</Text>
            </View>
          </View>
          <Text style={dialogText()}>The note and its 14 comments go for everyone it is shared with. This cannot be undone.</Text>
          <View style={{ flexDirection: "row", justifyContent: "flex-end", gap: 8, paddingTop: 4 }}>
            <Button flex={platform.desktop ? undefined : 1} label="Cancel" variant="secondary" onPress={close} />
            <Button flex={platform.desktop ? undefined : 1} label="Delete" icon="trash" variant="danger" onPress={close} />
          </View>
        </View>
      </Dialog>
    </DemoPage>
  );
}
