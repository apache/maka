import { Canvas, cleanup, computed, createAnimatedValue, Easing, effect, Image, type JSX, LayoutAnimation, keymap, Path2D, platform, reduceMotion, signal, Text, View, type TextStyle, type ViewStyle } from "nsh";
import { Button as BaseButton, Link, Menu, MenuItem, MenuSeparator, Popover, Slider, Toggle, ToggleGroup, Toolbar, ToolbarGroup, ToolbarSeparator } from "nsh/base";
import { alpha, Badge, Caption, Card, chart, Chevron, colors, DemoPage, finish, focusRing, hovered, menuIndicator, menuItemGlyph, menuItemLabel, menuItemLook, menuItemSize, MenuMark, menuSeparator, motion, photoUrl, PopIn, popoverLook, sliderFill, sliderLook, terminal, TERMINAL_GAP, Tip, toggleGlyph, toggleLabel, toggleLook, type ToggleLookOptions, toggleSizes, toolbarRule, toolbarTrack, LastEvent, LabeledToggle, menuPopup } from "../ui";
import { Field } from "./OverlayUi";
import { LucideIcon, type LucideIconName } from "./RichEditorUi";

// `nsh/base`'s `Toolbar` owns the keyboard and the semantics of a bar of
// controls: one Tab stop whose arrow keys (along its `axis`) move between
// the `Button`s, `Toggle`s and `Link`s inside it, its `ToolbarGroup`s and
// `ToggleGroup`s included; screen readers hear a toolbar, its groups by
// name. What each control does and how it all looks are the gallery's:
// the toggles' shared look (`toggleLook`: ghost tools that take the on fill
// when pressed, a press that lightens), a thumb that springs to the tool
// chosen; none of the motion with reduced motion.

const pointer = platform.idiom === "desktop";

/** A tool's side, its icon's and its label's size and a wide tool's padding: compact with a pointer, roomier on a touch screen. */
const TOOL = toggleSizes.regular;

/** The gap between a toolbar's tools: two columns in a terminal, where each tool is its label. */
const GAP = terminal ? TERMINAL_GAP : 2;

/** The fades of the tools' parts (a caret that turns, a zoomed preview); nothing moves with reduced motion. */
const transition = (): ViewStyle => ({
  transitionProperty: "background-color, border-color, box-shadow, transform, opacity",
  transitionDuration: reduceMotion() ? 0 : 140,
  transitionTimingFunction: "ease-out",
});

/** The inset track a horizontal toolbar sits in, as wide as its card. */
const track = (): ViewStyle => ({ ...toolbarTrack(), alignSelf: "stretch" });

/** A hairline between runs of a toolbar's items. */
function Rule(props: { vertical?: boolean }) {
  return <ToolbarSeparator style={toolbarRule(props.vertical)} />;
}

// Glyphs the gallery's Lucide subset lacks, drawn on Lucide's 24-point grid and pen.
const GLYPHS = {
  "skip-back": ["M17.971 4.285A2 2 0 0 1 21 6v12a2 2 0 0 1-3.029 1.715l-9.997-5.998a2 2 0 0 1-.003-3.432z", "M3 20V4"],
  "skip-forward": ["M21 4v16", "M6.029 4.285A2 2 0 0 0 3 6v12a2 2 0 0 0 3.029 1.715l9.997-5.998a2 2 0 0 0 .003-3.432z"],
  shuffle: ["m18 14 4 4-4 4", "m18 2 4 4-4 4", "M2 18h1.973a4 4 0 0 0 3.3-1.7l5.454-8.6a4 4 0 0 1 3.3-1.7H22", "M2 6h1.972a4 4 0 0 1 3.6 2.2", "M22 18h-6.041a4 4 0 0 1-3.3-1.8l-.359-.45"],
  repeat: ["m17 2 4 4-4 4", "M3 11v-1a4 4 0 0 1 4-4h14", "m7 22-4-4 4-4", "M21 13v1a4 4 0 0 1-4 4H3"],
  "repeat-1": ["m17 2 4 4-4 4", "M3 11v-1a4 4 0 0 1 4-4h14", "m7 22-4-4 4-4", "M21 13v1a4 4 0 0 1-4 4H3", "M11 10h1v4"],
  "volume-2": ["M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z", "M16 9a5 5 0 0 1 0 6", "M19.364 18.364a9 9 0 0 0 0-12.728"],
  "volume-x": ["M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z", "m22 9-6 6", "m16 9 6 6"],
  pointer: ["M4.037 4.688a.495.495 0 0 1 .651-.651l16 6.5a.5.5 0 0 1-.063.947l-6.124 1.58a2 2 0 0 0-1.438 1.435l-1.579 6.126a.5.5 0 0 1-.947.063z"],
  square: ["M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z"],
  eraser: ["m7 21-4.3-4.3c-1-1-1-2.5 0-3.4l9.6-9.6c1-1 2.5-1 3.4 0l5.6 5.6c1 1 1 2.5 0 3.4L13 21", "M22 21H7", "m5 11 9 9"],
  "zoom-in": ["M11 3a8 8 0 1 1 0 16 8 8 0 0 1 0-16z", "m21 21-4.3-4.3", "M11 8v6", "M8 11h6"],
  "zoom-out": ["M11 3a8 8 0 1 1 0 16 8 8 0 0 1 0-16z", "m21 21-4.3-4.3", "M8 11h6"],
} as const;
type GlyphName = keyof typeof GLYPHS;
const PATHS = Object.fromEntries(Object.entries(GLYPHS).map(([name, ds]) => [name, ds.map((d) => new Path2D(d))])) as Record<GlyphName, Path2D[]>;

/** A drawn glyph. */
function Glyph(props: { name: GlyphName; size?: number; tint: string }) {
  return (
    <Canvas
      style={{ pointerEvents: "none", width: props.size ?? TOOL.icon, height: props.size ?? TOOL.icon }}
      draw={(cx, { width }) => {
        cx.scale(width / 24, width / 24);
        cx.strokeStyle = props.tint;
        cx.lineWidth = 2;
        cx.lineCap = "round";
        cx.lineJoin = "round";
        for (const p of PATHS[props.name]) cx.stroke(p);
      }}
    />
  );
}

type Icon = { icon?: LucideIconName; glyph?: GlyphName };

/**
 * A tool's icon, or its glyph. A terminal draws no icons: there it is the tool's `short` label (its `label` when
 * unset), as text.
 */
function ToolIcon(props: Icon & { tint: string; size?: number; label: string; short?: string; face?: TextStyle }) {
  if (terminal) return <Text style={{ fontSize: TOOL.text, color: props.tint, ...props.face }}>{props.short ?? props.label}</Text>;
  return (
    <>
      <If when={props.icon}>
        <LucideIcon name={props.icon!} size={props.size ?? TOOL.icon} tint={props.tint} />
      </If>
      <If when={props.glyph}>
        <Glyph name={props.glyph!} size={props.size} tint={props.tint} />
      </If>
    </>
  );
}

/** A command of a toolbar: a `Button`, its label what screen readers say and, with a pointer, its tooltip. */
function Command(props: Icon & { label: string; short?: string; text?: string; shortcut?: string; disabled?: boolean; on?: boolean; onPress: () => void }) {
  return (
    <BaseButton accessibilityLabel={props.label} disabled={props.disabled} tooltip={<Tip label={props.label} shortcut={props.shortcut} />} onPress={props.onPress} {...toggleLook({ on: () => !!props.on, text: !!props.text, disabled: () => props.disabled })}>
      <If when={!(terminal && props.text)}>
        <ToolIcon icon={props.icon} glyph={props.glyph} label={props.label} short={props.short} tint={props.on ? colors.text : colors.muted} />
      </If>
      <If when={props.text}>
        <Text style={{ fontSize: TOOL.text, fontWeight: "500", color: colors.text }}>{props.text}</Text>
      </If>
    </BaseButton>
  );
}

/**
 * A popup's trigger in a toolbar: a view the `Menu` or `Popover` gives its presses, focus and `expanded` state, and
 * so one of the toolbar's items (the arrows reach it, Space and Return open it).
 */
function Trigger(props: { label: string; open: boolean; wide?: boolean; tip: JSX.Element; children: JSX.Element }) {
  return (
    <View role="button" accessibilityLabel={props.label} tooltip={props.tip} {...toggleLook({ on: () => props.open, text: props.wide })}>
      {props.children}
    </View>
  );
}

/** An on / off tool of a toolbar: a `Toggle`, the on fill while pressed; an icon, and a label after it when `text` is set. */
function Mark(props: Icon & { label: string; short?: string; face?: TextStyle; text?: string; shortcut?: string; pressed: boolean; disabled?: boolean; onChange: (pressed: boolean) => void }) {
  const look: ToggleLookOptions = { text: !!props.text, disabled: () => props.disabled };
  const pressed = () => props.pressed;
  return (
    <Toggle
      pressed={props.pressed}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      tooltip={<Tip label={props.label} shortcut={props.shortcut} />}
      onChange={({ pressed }) => props.onChange(pressed)}
      {...toggleLook(look)}
    >
      <If when={!(terminal && props.text)}>
        <ToolIcon icon={props.icon} glyph={props.glyph} label={props.label} short={props.short} face={props.face} tint={toggleGlyph(pressed).tint} />
      </If>
      <If when={props.text}>
        <Text style={toggleLabel(pressed, look)}>{props.text}</Text>
      </If>
    </Toggle>
  );
}

type Align = "left" | "center" | "right" | "justify";

/** An alignment in words, for the caption. */
const ALIGNED: Record<Align, string> = { left: "left aligned", center: "centered", right: "right aligned", justify: "justified" };
type Block = "Paragraph" | "Heading" | "Quote";

/** Four lines of a paragraph, set as `align` sets them. */
function AlignGlyph(props: { align: Align; tint: string }) {
  return (
    <Canvas
      style={{ pointerEvents: "none", width: TOOL.icon, height: TOOL.icon }}
      draw={(cx, { width }) => {
        cx.scale(width / 24, width / 24);
        cx.strokeStyle = props.tint;
        cx.lineWidth = 2;
        cx.lineCap = "round";
        [16, 10, 14, 8].forEach((w, i) => {
          const len = props.align === "justify" ? 16 : w;
          const x = props.align === "center" ? 12 - len / 2 : props.align === "right" ? 20 - len : 4;
          cx.beginPath();
          cx.moveTo(x, 6 + i * 4);
          cx.lineTo(x + len, 6 + i * 4);
          cx.stroke();
        });
      }}
    />
  );
}

/** The marks; in a terminal each is its letter, set in the mark it toggles, as the icons draw it. */
const MARKS: { value: string; icon: LucideIconName; label: string; short: string; face: TextStyle; shortcut: string }[] = [
  { value: "bold", icon: "bold", label: "Bold", short: "B", face: { fontWeight: "700" }, shortcut: keymap.label("mod+b") },
  { value: "italic", icon: "italic", label: "Italic", short: "I", face: { fontStyle: "italic" }, shortcut: keymap.label("mod+i") },
  { value: "underline", icon: "underline", label: "Underline", short: "U", face: { textDecorationLine: "underline" }, shortcut: keymap.label("mod+u") },
  { value: "strike", icon: "strikethrough", label: "Strikethrough", short: "S", face: { textDecorationLine: "line-through" }, shortcut: keymap.label("mod+shift+x") },
];
const ALIGNS: { value: Align; label: string; short?: string }[] = [
  { value: "left", label: "Align left", short: "Left" },
  { value: "center", label: "Align center", short: "Center" },
  { value: "right", label: "Align right", short: "Right" },
  { value: "justify", label: "Justify" },
];
const BLOCKS: { value: Block; icon: LucideIconName }[] = [
  { value: "Paragraph", icon: "pilcrow" },
  { value: "Heading", icon: "heading-2" },
  { value: "Quote", icon: "text-quote" },
];

/**
 * A row of a toolbar's menu; `checked` makes it one choice of a group (the block, the alignment), its dot the app's
 * mark, or with `check` an on / off tool folded into the menu (a mark), its check the app's.
 */
function Item(props: { label: string; icon?: LucideIconName; onSelect: () => void; checked?: boolean; check?: boolean; disabled?: boolean }) {
  return (
    <MenuItem
      onSelect={props.onSelect}
      disabled={props.disabled}
      checked={props.checked}
      role={props.checked === undefined ? undefined : props.check ? "menuitemcheckbox" : "menuitemradio"}
      indicatorClass={menuIndicator}
      indicator={props.checked === undefined ? undefined : <MenuMark kind={props.check ? "check" : "dot"} size={menuItemSize.icon} tint={colors.text} />}
      {...menuItemLook()}
    >
      <If when={props.icon}>
        <LucideIcon name={props.icon!} {...menuItemGlyph()} />
      </If>
      <Text style={menuItemLabel()}>{props.label}</Text>
    </MenuItem>
  );
}

/** What a narrow formatting bar folds into "⋯" after the alignment, least used first. */
const FOLDS = ["strike", "underline", "redo", "undo"] as const;

/**
 * The width the formatting bar takes once compact (the alignment folded, the block menu's label hidden) with the
 * first `folded` of `FOLDS` folded too: the tools' sides, the rules, the gaps between them, the track's padding and
 * border, and some slack.
 */
function compactWidth(folded: number): number {
  const out = new Set<string>(FOLDS.slice(0, folded));
  const history = ["undo", "redo"].filter((h) => !out.has(h)).length;
  const marks = MARKS.filter((m) => !out.has(m.value)).length;
  const [gap, rule, side] = [2, 9, TOOL.side];
  // The block menu's trigger: its border, padding, icon, gap and chevron.
  const block = 2 + 2 * TOOL.pad + TOOL.icon + 6 + 7;
  const run = (n: number) => n * side + (n - 1) * gap;
  const parts = [...(history ? [run(history), rule] : []), block, rule, run(marks), rule, side, 0, side];
  return parts.reduce((a, b) => a + b, 0) + (parts.length - 1) * gap + 8 + 8;
}

/** The width the bar takes with the alignment and its rule, the block menu still its icon. */
const ALIGN_WIDTH = compactWidth(0) + 9 + ALIGNS.length * TOOL.side + (ALIGNS.length + 1) * 2;
/** The width it takes with the block's name too: the longest one and its gap. */
const FULL_WIDTH = ALIGN_WIDTH + 6 + Math.ceil("Paragraph".length * TOOL.text * 0.56);

/**
 * Toolbar, ToolbarGroup and ToolbarSeparator: a text editor's formatting
 * bar (history, a block menu, marks, an alignment that folds into the
 * overflow menu on a narrow pane, a link popover), a media player's
 * transport, a vertical palette of tools, and a toolbar the app locks.
 */
export function ToolbarDemo() {
  const last = signal("—");

  function Formatting() {
    type State = { marks: string[]; align: Align; block: Block; link: string };
    const state = signal<State>({ marks: ["bold"], align: "left", block: "Paragraph", link: "" });
    const past = signal<State[]>([]);
    const future = signal<State[]>([]);
    const commit = (next: Partial<State>, what: string) => {
      past.set([...past(), state()].slice(-50));
      future.set([]);
      state.set({ ...state(), ...next });
      last.set(what);
    };
    const undo = () => {
      const prev = past().at(-1);
      if (!prev) return;
      future.set([state(), ...future()]);
      past.set(past().slice(0, -1));
      state.set(prev);
      last.set("Undo");
    };
    const redo = () => {
      const next = future()[0];
      if (!next) return;
      past.set([...past(), state()]);
      future.set(future().slice(1));
      state.set(next);
      last.set("Redo");
    };
    const has = (m: string) => state().marks.includes(m);
    const toggleMark = (m: { value: string; label: string }, on: boolean) =>
      commit({ marks: on ? [...state().marks, m.value] : state().marks.filter((v) => v !== m.value) }, `${m.label}: ${on ? "on" : "off"}`);
    // A narrow pane hides the block's name, then folds the alignment into the overflow menu; a narrower one (a phone) folds more, a tool at a
    // time, until the bar fits: "⋯" stays in reach at any width.
    const width = signal(0);
    // A terminal's bar, whose tools are words, folds the alignment at any width and keeps the rest in its one row
    // (the widths here are the icons').
    const compact = () => terminal || (width() > 0 && width() < ALIGN_WIDTH);
    /** Whether the block menu shows its icon alone: the first thing to go. */
    const nameless = () => !terminal && width() > 0 && width() < FULL_WIDTH;
    const folds = computed(() => {
      if (terminal || !compact()) return 0;
      let n = 0;
      while (n < FOLDS.length && compactWidth(n) > width()) n++;
      return n;
    });
    /** Whether `tool` (a fold, or a mark's value) is in "⋯" now. */
    const folded = (tool: string) => (FOLDS.slice(0, folds()) as readonly string[]).includes(tool);
    effect(() => {
      compact();
      nameless();
      folds();
      if (!reduceMotion()) LayoutAnimation.configureNext(LayoutAnimation.Presets.easeInEaseOut);
    });
    const blockOpen = signal(false);
    const moreOpen = signal(false);
    const linkOpen = signal(false);
    const draft = signal("");
    const applyLink = () => {
      commit({ link: draft().trim() }, draft().trim() ? `Link: ${draft().trim()}` : "Link removed");
      linkOpen.set(false);
    };
    const decoration = () => (has("underline") && has("strike") ? "underline line-through" : has("underline") ? "underline" : has("strike") ? "line-through" : "none");
    const block = () => state().block;
    return (
      <Card title="Text formatting" subtitle="Marks, blocks, alignment: one Tab stop" right={<Badge label={`${past().length} edits`} />}>
        <Toolbar accessibilityLabel="Formatting" style={track()} onLayout={({ bounds }) => width.set(bounds.size.width)}>
          <If when={!folded("undo")}>
            <ToolbarGroup accessibilityLabel="History" style={{ gap: GAP }}>
              <Command icon="undo-2" label="Undo" shortcut={keymap.label("mod+z")} disabled={past().length === 0} onPress={undo} />
              <If when={!folded("redo")}>
                <Command icon="redo-2" label="Redo" shortcut={keymap.label("mod+shift+z")} disabled={future().length === 0} onPress={redo} />
              </If>
            </ToolbarGroup>
            <Rule />
          </If>
          <Menu
            offset={6}
            margin={8}
            {...menuPopup({ minWidth: 190 })}
            onOpenChange={({ open }) => blockOpen.set(open)}
            trigger={
              <Trigger label={`Block: ${block()}`} tip={<Tip label="Turn into" />} open={blockOpen()} wide={!terminal}>
                <If when={!terminal}>
                  <LucideIcon name={BLOCKS.find((b) => b.value === block())!.icon} size={TOOL.icon} tint={colors.text} />
                </If>
                <If when={!nameless()}>
                  <Text style={{ fontSize: TOOL.text, color: colors.text }}>{block()}</Text>
                </If>
                <If when={terminal} else={<Chevron open={blockOpen()} />}>
                  <Text style={{ color: colors.faint }}>▾</Text>
                </If>
              </Trigger>
            }
          >
            <Each of={BLOCKS}>
              {(b) => <Item label={b().value} icon={b().icon} checked={block() === b().value} onSelect={() => commit({ block: b().value }, `Block: ${b().value}`)} />}
            </Each>
          </Menu>
          <Rule />
          {/* A toggle group inside the toolbar is one of its groups: its toggles are the toolbar's items. */}
          <ToggleGroup style={{ flexDirection: "row", gap: GAP }}>
            <Each of={MARKS.filter((m) => !folded(m.value))}>
              {(m) => <Mark icon={m().icon} label={m().label} short={m().short} face={m().face} shortcut={m().shortcut} pressed={has(m().value)} onChange={(on) => toggleMark(m(), on)} />}
            </Each>
          </ToggleGroup>
          <If when={!compact()}>
            <Rule />
            <ToolbarGroup accessibilityLabel="Alignment" style={{ gap: GAP }}>
              <Each of={ALIGNS}>
                {(a) => (
                  <Toggle
                    pressed={state().align === a().value}
                    accessibilityLabel={a().label}
                    tooltip={<Tip label={a().label} />}
                    onChange={({ pressed }) => pressed && commit({ align: a().value }, `Align: ${a().value}`)}
                    {...toggleLook()}
                  >
                    <If when={terminal} else={<AlignGlyph align={a().value} tint={state().align === a().value ? colors.text : colors.muted} />}>
                      <Text style={{ fontSize: TOOL.text, color: state().align === a().value ? colors.text : colors.muted }}>{a().short ?? a().label}</Text>
                    </If>
                  </Toggle>
                )}
              </Each>
            </ToolbarGroup>
          </If>
          <Rule />
          <Popover
            open={linkOpen()}
            onOpenChange={({ open }) => {
              if (open) draft.set(state().link);
              linkOpen.set(open);
            }}
            placement="bottom"
            align="start"
            offset={6}
            margin={8}
            trigger={
              <Trigger label="Link" tip={<Tip label="Link" shortcut={keymap.label("mod+k")} />} open={linkOpen() || !!state().link}>
                <ToolIcon icon="link" label="Link" tint={state().link ? colors.accent : colors.muted} />
              </Trigger>
            }
          >
            {/* The popover's field and buttons are stops of their own, not the toolbar's items. */}
            <PopIn style={popoverLook({ width: pointer ? 280 : 320 })}>
              <Text style={{ fontSize: pointer ? 12 : 14, fontWeight: "600", color: colors.text }}>Link to</Text>
              <Field value={draft()} onChange={({ value }) => draft.set(value)} onSubmit={applyLink} placeholder="https://" keyboardType="url" autoCapitalize="none" accessibilityLabel="Link address" autoFocus />
              <View style={{ flexDirection: "row", justifyContent: "flex-end", gap: 6 }}>
                <Command label="Remove link" text="Remove" disabled={!state().link} onPress={() => {
                  draft.set("");
                  applyLink();
                }} />
                <Command label="Apply link" text="Apply" on onPress={applyLink} />
              </View>
            </PopIn>
          </Popover>
          <View style={{ flex: 1 }} />
          <Menu
            align="end"
            offset={6}
            margin={8}
            {...menuPopup({ minWidth: 190 })}
            onOpenChange={({ open }) => moreOpen.set(open)}
            trigger={
              <Trigger label="More formatting" tip={<Tip label="More" />} open={moreOpen()}>
                <ToolIcon icon="ellipsis" label="More formatting" short="⋯" tint={colors.muted} />
              </Trigger>
            }
          >
            {/* What the bar folded: the history, the marks, then the alignment. */}
            <If when={folded("redo")}>
              <If when={folded("undo")}>
                <Item label="Undo" icon="undo-2" disabled={past().length === 0} onSelect={undo} />
              </If>
              <Item label="Redo" icon="redo-2" disabled={future().length === 0} onSelect={redo} />
              <MenuSeparator style={menuSeparator()} />
            </If>
            <If when={folded("strike")}>
              <Each of={MARKS.filter((m) => folded(m.value))}>
                {(m) => <Item label={m().label} icon={m().icon} check checked={has(m().value)} onSelect={() => toggleMark(m(), !has(m().value))} />}
              </Each>
              <MenuSeparator style={menuSeparator()} />
            </If>
            <If when={compact()}>
              <Each of={ALIGNS}>
                {(a) => <Item label={a().label} checked={state().align === a().value} onSelect={() => commit({ align: a().value }, `Align: ${a().value}`)} />}
              </Each>
              <MenuSeparator style={menuSeparator()} />
            </If>
            <Item label="Clear formatting" icon="x" disabled={state().marks.length === 0 && state().block === "Paragraph"} onSelect={() => commit({ marks: [], block: "Paragraph" }, "Clear formatting")} />
            <Item label="Copy as Markdown" icon="copy" onSelect={() => last.set("Copied as Markdown")} />
          </Menu>
        </Toolbar>
        <View style={{ padding: 12, borderRadius: 8, backgroundColor: colors.inset, borderWidth: 1, borderColor: colors.line, borderLeftWidth: block() === "Quote" ? 3 : 1, borderLeftColor: block() === "Quote" ? colors.accent : colors.line }}>
          <Text
            style={{
              fontSize: block() === "Heading" ? (pointer ? 20 : 22) : pointer ? 14 : 16,
              lineHeight: block() === "Heading" ? (pointer ? 26 : 30) : pointer ? 21 : 24,
              color: block() === "Quote" ? colors.muted : colors.text,
              fontWeight: has("bold") || block() === "Heading" ? "700" : "400",
              fontStyle: has("italic") || block() === "Quote" ? "italic" : "normal",
              textDecorationLine: decoration(),
              textAlign: state().align,
            }}
          >
            The quick brown fox jumps over{" "}
            <Text style={{ color: state().link ? colors.accent : undefined, textDecorationLine: state().link ? "underline" : decoration() }}>the lazy dog</Text>, then naps in the sun until the
            evening breeze comes in.
          </Text>
        </View>
        <Caption
          label={pointer ? "Tab in, ← → to move" : "Press a tool; what the bar has no room for folds into ⋯"}
          note={`${state().marks.length} ${state().marks.length === 1 ? "mark" : "marks"}, ${ALIGNED[state().align]}${compact() && !terminal ? `, ${1 + folds()} folded` : ""}`}
        />
      </Card>
    );
  }

  function Player() {
    const TRACKS = [
      { title: "Night Drive", artist: "Halcyon Arcade", length: 214, art: "rollout" },
      { title: "Paper Lanterns", artist: "Mira Sol", length: 187, art: "sunrise" },
      { title: "Low Tide", artist: "The Quiet Fields", length: 243, art: "arc" },
    ] as const;
    const index = signal(0);
    const playing = signal(false);
    const shuffle = signal(false);
    const repeat = signal<"off" | "all" | "one">("off");
    const muted = signal(false);
    const volume = signal(70);
    const elapsed = signal(0);
    // The bar moves natively from where it is to the end over what is left;
    // JS only ticks the clock once a second.
    const progress = createAnimatedValue(0);
    const track = () => TRACKS[index()];
    let timer: ReturnType<typeof setInterval> | undefined;
    const stop = () => {
      if (timer) clearInterval(timer);
      timer = undefined;
      progress.stop();
    };
    cleanup(stop);
    const run = () => {
      stop();
      const left = track().length - elapsed();
      progress.set(elapsed() / track().length);
      progress.timing(1, { duration: left * 1000, easing: Easing.linear });
      timer = setInterval(() => {
        if (elapsed() + 1 >= track().length) return next(true);
        elapsed.set(elapsed() + 1);
      }, 1000);
    };
    const load = (i: number) => {
      index.set((i + TRACKS.length) % TRACKS.length);
      elapsed.set(0);
      progress.set(0);
      if (playing()) run();
    };
    function next(ended = false) {
      if (ended && repeat() === "one") return load(index());
      if (ended && repeat() === "off" && index() === TRACKS.length - 1) {
        playing.set(false);
        stop();
        return;
      }
      load(shuffle() ? index() + 1 + Math.floor(Math.random() * (TRACKS.length - 1)) : index() + 1);
      last.set(`Next: ${track().title}`);
    }
    const previous = () => {
      // Past the first seconds, back to the start of the track.
      load(elapsed() > 3 ? index() : index() - 1);
      last.set(`Previous: ${track().title}`);
    };
    const play = () => {
      playing.set(!playing());
      if (playing()) run();
      else stop();
      last.set(playing() ? `Play: ${track().title}` : "Pause");
    };
    // The play button's icon pops as it swaps.
    const pop = createAnimatedValue(1);
    effect(() => {
      playing();
      if (reduceMotion()) return;
      pop.set(0.7);
      pop.spring(1, motion.press);
    });
    const time = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
    const cycle = () => {
      repeat.set(repeat() === "off" ? "all" : repeat() === "all" ? "one" : "off");
      last.set(`Repeat: ${repeat()}`);
    };
    const big = pointer ? 40 : 52;
    return (
      <Card title="Media player" subtitle="Buttons, toggles and a slider in one bar">
        <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
          {/* The cover: one of the gallery's photos, the raised fill while it loads. */}
          <Image src={photoUrl(track().art, "360x360")} style={{ width: pointer ? 56 : 64, height: pointer ? 56 : 64, borderRadius: 10, borderCurve: "continuous", objectFit: "cover", backgroundColor: colors.raised }} />
          <View style={{ flex: 1, gap: 2 }}>
            <Text style={{ fontSize: pointer ? 14 : 16, fontWeight: "600", color: colors.text, numberOfLines: 1 }}>{track().title}</Text>
            <Text style={{ fontSize: pointer ? 12 : 14, color: colors.muted, numberOfLines: 1 }}>{track().artist}</Text>
          </View>
          <Badge label={`${index() + 1} / ${TRACKS.length}`} />
        </View>
        <View style={{ gap: 4 }}>
          <View style={{ height: 4, borderRadius: 2, overflow: "hidden", backgroundColor: colors.track }}>
            <View style={{ height: 4, width: "100%", borderRadius: 2, backgroundColor: colors.accent, backgroundImage: terminal ? undefined : finish.fill.backgroundImage, transformOrigin: "left", transform: [{ scaleX: progress }] }} />
          </View>
          <View style={{ flexDirection: "row", justifyContent: "space-between" }}>
            <Text style={{ fontSize: 11, color: colors.muted, fontVariant: ["tabular-nums"] }}>{time(elapsed())}</Text>
            <Text style={{ fontSize: 11, color: colors.muted, fontVariant: ["tabular-nums"] }}>-{time(track().length - elapsed())}</Text>
          </View>
        </View>
        <Toolbar accessibilityLabel="Playback" style={{ alignItems: "center", gap: terminal ? TERMINAL_GAP : pointer ? 4 : 8, flexWrap: "wrap" }}>
          <Mark glyph="shuffle" label="Shuffle" pressed={shuffle()} onChange={(on) => {
            shuffle.set(on);
            last.set(`Shuffle: ${on ? "on" : "off"}`);
          }} />
          <ToolbarGroup accessibilityLabel="Transport" style={{ alignItems: "center", gap: terminal ? TERMINAL_GAP : pointer ? 4 : 8 }}>
            <Command glyph="skip-back" label="Previous" onPress={previous} />
            <BaseButton
              accessibilityLabel={playing() ? "Pause" : "Play"}
              tooltip={<Tip label={playing() ? "Pause" : "Play"} shortcut="Space" />}
              onPress={play}
              // The volume's fill (`sliderFill`, `finish.fill`), so the bar's play button, progress and volume are one green.
              style={{ width: terminal ? undefined : big, height: terminal ? undefined : big, borderRadius: big / 2, alignItems: "center", justifyContent: "center", backgroundColor: colors.light, ...(terminal ? {} : { backgroundImage: finish.fill.backgroundImage, borderWidth: 1, borderColor: finish.fill.borderColor }), ...transition() }}
              hoverStyle={{ opacity: 0.9 }}
              activeStyle={{ opacity: 0.7 }}
              focusVisibleStyle={focusRing(2)}
            >
              <View style={{ transform: [{ scale: pop }] }}>
                <If when={playing()} else={<ToolIcon icon="play" label="Play" size={pointer ? 18 : 22} tint={colors.onLight} />}>
                  <ToolIcon icon="pause" label="Pause" size={pointer ? 18 : 22} tint={colors.onLight} />
                </If>
              </View>
            </BaseButton>
            <Command glyph="skip-forward" label="Next" onPress={() => next()} />
          </ToolbarGroup>
          <Command glyph={repeat() === "one" ? "repeat-1" : "repeat"} label={`Repeat: ${repeat()}`} short="Repeat" on={repeat() !== "off"} onPress={cycle} />
          <View style={{ flex: 1 }} />
          <ToolbarGroup accessibilityLabel="Volume" style={{ alignItems: "center", gap: terminal ? TERMINAL_GAP : 6 }}>
            <Mark glyph={muted() || volume() === 0 ? "volume-x" : "volume-2"} label="Mute" pressed={muted()} onChange={(on) => {
              muted.set(on);
              last.set(on ? "Muted" : "Unmuted");
            }} />
            {/* A slider keeps its own arrow keys: it is a stop of its own, after the toolbar's. */}
            <Slider
              value={volume()}
              step={5}
              accessibilityLabel="Volume"
              disabled={muted()}
              onChange={({ value }) => volume.set(value as number)}
              onChangeEnd={({ value }) => last.set(`Volume: ${value}`)}
              rangeStyle={sliderFill(0, volume() / 100)}
              {...sliderLook()}
              style={{ width: pointer ? 96 : 120 }}
            />
          </ToolbarGroup>
        </Toolbar>
      </Card>
    );
  }

  function Palette() {
    const TOOLS: { value: string; label: string; key: string; icon?: LucideIconName; glyph?: GlyphName; hint: string }[] = [
      { value: "select", label: "Select", key: "V", glyph: "pointer", hint: "Click a shape to select it; drag to move it" },
      { value: "hand", label: "Hand", key: "H", icon: "hand", hint: "Drag the canvas to pan around it" },
      { value: "pen", label: "Pen", key: "P", icon: "pencil", hint: "Draw freehand strokes" },
      { value: "shape", label: "Rectangle", key: "R", glyph: "square", hint: "Drag out a rectangle" },
      { value: "text", label: "Text", key: "T", icon: "type", hint: "Click to place a text box" },
      { value: "eraser", label: "Eraser", key: "E", glyph: "eraser", hint: "Locked: the document is read-only for erasing" },
    ];
    const tool = signal("select");
    const zoom = signal(100);
    const at = () => TOOLS.findIndex((t) => t.value === tool());
    // The selection springs to the tool chosen.
    const step = TOOL.side + 2;
    const y = createAnimatedValue(0);
    effect(() => {
      const to = at() * step;
      if (reduceMotion()) y.set(to);
      else y.spring(to, motion.settle);
    });
    const current = () => TOOLS[at()];
    return (
      <Card title="Tool palette" subtitle="A vertical toolbar: ↑ ↓ move, ← → are left alone">
        <View style={{ flexDirection: "row", gap: terminal ? TERMINAL_GAP : 12, alignItems: "stretch" }}>
          {/* A terminal's column of labels lines up at the start; the chosen one is its own band there. */}
          <Toolbar axis="vertical" accessibilityLabel="Tools" style={{ ...toolbarTrack({ vertical: true }), alignSelf: "flex-start", gap: 2 }}>
            <If when={!terminal}>
              <View style={{ pointerEvents: "none", position: "absolute", top: 3, left: 3, width: TOOL.side, height: TOOL.side, borderRadius: TOOL.side / 4 + 1, borderWidth: 1, ...finish.on, transform: [{ translateY: y }] }} />
            </If>
            <Each of={TOOLS}>
              {(t) => (
                <Toggle
                  pressed={tool() === t().value}
                  disabled={t().value === "eraser"}
                  accessibilityLabel={t().label}
                  tooltip={<Tip label={t().label} shortcut={t().key} placement="right" />}
                  onChange={({ pressed }) => {
                    if (!pressed) return;
                    tool.set(t().value);
                    last.set(`Tool: ${t().label}`);
                  }}
                  {...toggleLook({ disabled: () => t().value === "eraser" })}
                  // The thumb shows the chosen tool (a terminal's band is the on fill); no hover over it.
                  pressedStyle={terminal ? finish.on : undefined}
                  hoverStyle={tool() === t().value || t().value === "eraser" ? undefined : hovered()}
                >
                  <ToolIcon icon={t().icon} glyph={t().glyph} label={t().label} tint={tool() === t().value ? colors.text : colors.muted} />
                </Toggle>
              )}
            </Each>
            <Rule vertical />
            <Command glyph="zoom-in" label="Zoom in" disabled={zoom() >= 200} onPress={() => {
              zoom.set(zoom() + 25);
              last.set(`Zoom: ${zoom()}%`);
            }} />
            <Command glyph="zoom-out" label="Zoom out" disabled={zoom() <= 50} onPress={() => {
              zoom.set(zoom() - 25);
              last.set(`Zoom: ${zoom()}%`);
            }} />
          </Toolbar>
          <View style={{ flex: 1, minHeight: 200, borderRadius: 10, borderWidth: 1, borderColor: colors.line, backgroundColor: colors.inset, overflow: "hidden", alignItems: "center", justifyContent: "center", gap: 10, padding: 12 }}>
            <View style={{ transform: [{ scale: zoom() / 100 }], ...transition(), flexDirection: "row", gap: 8, alignItems: "flex-end" }}>
              <View style={{ width: 44, height: 30, borderRadius: 6, backgroundColor: alpha(chart.s1, 0.3), borderWidth: 1, borderColor: alpha(chart.s1, 0.6) }} />
              <View style={{ width: 28, height: 28, borderRadius: 14, backgroundColor: alpha(chart.s3, 0.3), borderWidth: 1, borderColor: alpha(chart.s3, 0.6) }} />
              <View style={{ width: 36, height: 46, borderRadius: 6, backgroundColor: alpha(chart.s2, 0.3), borderWidth: 1, borderColor: alpha(chart.s2, 0.6) }} />
            </View>
            <Text style={{ fontSize: pointer ? 13 : 15, fontWeight: "600", color: colors.text }}>{current().label}</Text>
            <Text style={{ fontSize: pointer ? 12 : 13, color: colors.muted, textAlign: "center" }}>{current().hint}</Text>
            <Text style={{ fontSize: 11, color: colors.muted, fontVariant: ["tabular-nums"] }}>{`${zoom()}%`}</Text>
          </View>
        </View>
      </Card>
    );
  }

  function Disabled() {
    const locked = signal(false);
    const approved = signal(false);
    const comments = signal(true);
    return (
      <Card title="Disabled" subtitle="Everything in it locks, link included" right={<LabeledToggle label="Lock" value={locked()} onChange={(v) => locked.set(v)} />}>
        <Toolbar accessibilityLabel="Review" disabled={locked()} style={{ ...track(), flexWrap: "wrap" }}>
          {/* Approved or not is on or off: a toggle, as the comments are. */}
          <Mark icon="check" text="Approve" label="Approve" pressed={approved()} onChange={(on) => {
            approved.set(on);
            last.set(on ? "Approved" : "Approval withdrawn");
          }} />
          <Mark icon="message-circle" label="Show comments" short="Comments" pressed={comments()} onChange={(on) => {
            comments.set(on);
            last.set(`Comments: ${on ? "shown" : "hidden"}`);
          }} />
          <Rule />
          <ToolbarGroup accessibilityLabel="Share" disabled style={{ gap: GAP }}>
            <Command icon="share-2" label="Share (needs edit access)" short="Share" onPress={() => {}} />
            <Command icon="download" label="Download (needs edit access)" short="Download" onPress={() => {}} />
          </ToolbarGroup>
          <View style={{ flex: 1 }} />
          <Link
            href="https://nsh.dev/docs/review"
            openWith="app"
            onOpen={({ href }) => last.set(`Open: ${href}`)}
            style={{ paddingHorizontal: 8, height: TOOL.side, justifyContent: "center", borderRadius: 6, borderWidth: 1, borderColor: "transparent", ...transition() }}
            hoverStyle={hovered()}
            focusVisibleStyle={focusRing(1)}
            disabledStyle={{ opacity: 0.5 }}
          >
            <Text style={{ fontSize: TOOL.text, color: colors.accent, textDecorationLine: "underline" }}>Review guide</Text>
          </Link>
        </Toolbar>
        <Caption label={locked() ? "Locked: no presses, no Tab stop, dimmed for screen readers" : "The share group is disabled on its own; Tab skips it"} />
      </Card>
    );
  }

  function Last() {
    return (
      <Card title="Last event">
        <LastEvent value={last()} hint="Use a tool" />
      </Card>
    );
  }

  return <DemoPage cards={[Formatting, Player, Palette, Disabled, Last]} />;
}
