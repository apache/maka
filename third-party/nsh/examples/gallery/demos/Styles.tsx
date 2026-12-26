import { cleanup, Image, type JSX, List, Scroll, signal, Text, View, type ViewStyle } from "nsh";
import { Animated, createAnimatedValue, Easing, platform } from "nsh";
import { alpha, Badge, Button, Caption, Card, colors, DemoPage, finish, hint, isDark, mono, photoUrl, Press, radius, Segmented, tints, LabeledToggle } from "../ui";

/** The stage every specimen stands on: the card's light, without its drop shadow. */
const stage = () => ({
  height: 104,
  alignItems: "center",
  justifyContent: "center",
  borderRadius: radius.control,
  borderCurve: "continuous",
  backgroundColor: colors.surface,
  borderWidth: 1,
  borderColor: colors.line,
  backgroundImage: finish.card.backgroundImage,
  boxShadow: isDark() ? "inset 0 1px 0 rgba(255,255,255,0.05)" : "inset 0 1px 0 #ffffff",
}) as const;

/** A specimen box: a raised surface the styles are tried on. */
const box = () =>
  ({
    width: 112,
    height: 76,
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: colors.raised,
  }) as const;

function Label(props: { children: string; color?: string }) {
  return <Text style={{ fontSize: 13, fontWeight: "600", color: props.color ?? colors.text }}>{props.children}</Text>;
}

/**
 * One cell of a two-column grid: the specimen on a stage, a label, the
 * style it shows (`code`, monospaced) and a plain note.
 */
function Tile(props: { label: string; code?: string; note?: string; onPress?: () => void; children: JSX.Element }) {
  return (
    <View style={{ flexBasis: "40%", flexGrow: 1, gap: 8 }}>
      <View onPress={props.onPress} style={stage()}>
        {props.children}
      </View>
      <View style={{ gap: 3, paddingHorizontal: 2 }}>
        <Text style={{ fontSize: 13, fontWeight: "500", color: colors.text }}>{props.label}</Text>
        <If when={props.code}>
          <Text style={{ numberOfLines: 1, fontSize: 12, color: colors.muted, fontFamily: mono }}>
            {props.code}
          </Text>
        </If>
        <If when={props.note}>
          <Text style={{ numberOfLines: 1, fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>
            {props.note}
          </Text>
        </If>
      </View>
    </View>
  );
}

function Grid(props: { children: JSX.Element }) {
  return <View style={{ flexDirection: "row", flexWrap: "wrap", columnGap: 12, rowGap: 16 }}>{props.children}</View>;
}

/** Circular and continuous corners side by side, at the same radius. */
function Corners() {
  const shapes: { label: string; style: () => ViewStyle }[] = [
    { label: "Circular", style: () => ({ width: 60, height: 60, borderRadius: 20, backgroundColor: colors.info }) },
    { label: "Continuous", style: () => ({ width: 60, height: 60, borderRadius: 20, borderCurve: "continuous", backgroundColor: colors.info }) },
    {
      label: "One corner",
      style: () => ({ width: 60, height: 60, borderRadius: 20, borderCurve: "continuous", borderWidth: 2.5, borderColor: colors.accent, borderTopLeftRadius: 4 }),
    },
    { label: "Pill", style: () => ({ width: 60, height: 28, borderRadius: 14, borderCurve: "continuous", backgroundColor: colors.up }) },
  ];
  return (
    <Card icon="styles" title="Corners" subtitle="borderRadius · borderCurve · per corner">
      <View style={{ flexDirection: "row", justifyContent: "space-between" }}>
        <Each of={shapes}>
          {(shape) => (
            <View style={{ alignItems: "center", gap: 10 }}>
              <View style={{ height: 64, justifyContent: "center" }}>
                <View style={shape().style()} />
              </View>
              <Text style={{ fontSize: 12, color: colors.muted }}>{shape().label}</Text>
            </View>
          )}
        </Each>
      </View>
      <Caption label="Continuous corners ease into the edges" note="Radius 20 pt" />
      <Grid>
        <Tile label="Top corners" code="borderTop*Radius" note="28 pt">
          <View style={{ ...box(), borderTopLeftRadius: 28, borderTopRightRadius: 28, borderWidth: 1.5, borderColor: colors.accent }}>
            <Label color={colors.accent}>28 pt</Label>
          </View>
        </Tile>
        <Tile label="Mixed radii" note="44 · 6 · 28 · 0 pt, clockwise">
          <View
            style={{
              ...box(),
              backgroundColor: tints.info,
              borderTopLeftRadius: 44,
              borderTopRightRadius: 6,
              borderBottomRightRadius: 28,
              borderWidth: 2,
              borderColor: colors.info,
            }}
          >
            <Label color={colors.info}>Mixed</Label>
          </View>
        </Tile>
      </Grid>
    </Card>
  );
}

/**
 * Liquid Glass (`glassEffect`) side by side: default static glass vs interactive
 * glass (`glassEffect: "regular interactive"`, iOS 26+ and macOS 27+) in matching pill and round controls,
 * showing pressed, dragged-off and released states in the same card.
 */
function LiquidGlass() {
  const interactive = signal(true);
  const state = signal("Rest — press, hold, or drag off");
  const presses = signal(0);

  const glassStyle = (shape: "pill" | "circle", isInteractive: boolean): ViewStyle => ({
    ...(shape === "pill"
      ? { minWidth: 108, height: 36, paddingHorizontal: 18, borderRadius: 18 }
      : { width: 40, height: 40, borderRadius: 20 }),
    alignItems: "center",
    justifyContent: "center",
    backdropFilter: "blur(20px)",
    glassEffect: isInteractive ? "regular interactive" : "regular",
    backgroundColor: isDark() ? "rgba(255,255,255,0.08)" : "rgba(255,255,255,0.18)",
  });

  function GlassButton(props: { testID: string; name: string; label: string; shape: "pill" | "circle"; isInteractive: () => boolean }) {
    return (
      <View
        testID={props.testID}
        style={glassStyle(props.shape, props.isInteractive())}
        onPressDown={() => state.set(`Holding ${props.name}`)}
        onPressUp={() => state.set(`Released outside ${props.name} (cancelled)`)}
        onPress={() => {
          const next = presses() + 1;
          presses.set(next);
          state.set(`Pressed ${props.name} · ${next}×`);
        }}
      >
        <Text style={{ fontSize: props.shape === "pill" ? 13 : 15, fontWeight: "600", color: colors.text }}>{props.label}</Text>
      </View>
    );
  }

  function GlassColumn(props: { heading: () => string; prefix: string; label: string; symbol: string; isInteractive: () => boolean }) {
    return (
      <View style={{ flex: 1, alignItems: "center", justifyContent: "center", gap: 12 }}>
        <Text style={{ fontSize: 12, fontWeight: "600", color: "#ffffff", textShadow: "0 1px 3px rgba(0,0,0,0.6)" }}>
          {props.heading()}
        </Text>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
          <GlassButton
            testID={`glass-${props.prefix}-pill`}
            name={`${props.label} pill`}
            label={props.label}
            shape="pill"
            isInteractive={props.isInteractive}
          />
          <GlassButton
            testID={`glass-${props.prefix}-circle`}
            name={`${props.label} round`}
            label={props.symbol}
            shape="circle"
            isInteractive={props.isInteractive}
          />
        </View>
      </View>
    );
  }

  return (
    <Card
      icon="spark"
      title="Liquid Glass"
      subtitle="glassEffect · interactive"
      right={<LabeledToggle label="Interactive" value={interactive()} onChange={(v) => interactive.set(v)} />}
    >
      <View
        style={{
          height: 152,
          borderRadius: radius.control,
          borderCurve: "continuous",
          overflow: "hidden",
          backgroundColor: colors.surface,
        }}
      >
        <Image
          src={photoUrl(isDark() ? "moon" : "day", "small")}
          style={{ position: "absolute", left: 0, top: 0, right: 0, bottom: 0, objectFit: "cover" }}
        />
        <View style={{ flex: 1, flexDirection: "row", padding: 16, gap: 16 }}>
          <GlassColumn heading={() => "Default"} prefix="default" label="Default" symbol="+" isInteractive={() => false} />
          <GlassColumn
            heading={() => (interactive() ? "Interactive" : "Interactive (off)")}
            prefix="interactive"
            label="Interactive"
            symbol="★"
            isInteractive={() => interactive()}
          />
        </View>
      </View>
      <Caption
        label={state()}
        note={<Text style={{ fontFamily: mono }}>{interactive() ? 'glassEffect: "regular interactive"' : 'glassEffect: "regular"'}</Text>}
      />
    </Card>
  );
}

/** A blur growing toward the bottom: layers of `backdropFilter`, each masked in further along. */
function ProgressiveBlur() {
  const layers = [1.5, 3, 6, 12, 24];
  return (
    <Card icon="styles" title="Progressive blur" subtitle="backdropFilter · maskImage">
      <View style={{ height: 160, borderRadius: radius.control, borderCurve: "continuous", overflow: "hidden", backgroundColor: colors.surface }}>
        <Each of={Array.from({ length: 8 }, (_, i) => i)}>
          {(i) => (
            <View style={{ height: 20, paddingLeft: 12, justifyContent: "center", backgroundColor: i() % 2 ? colors.info : colors.surface }}>
              <Text style={{ fontSize: 12, color: i() % 2 ? "#fff" : colors.text }}>The quick brown fox {i()}</Text>
            </View>
          )}
        </Each>
        <View style={{ pointerEvents: "none", position: "absolute", left: 0, right: 0, bottom: 0, height: 120 }}>
          <Each of={layers}>
            {(r, i) => (
              <View
                style={{
                  position: "absolute",
                  left: 0,
                  right: 0,
                  top: 0,
                  bottom: 0,
                  backdropFilter: `blur(${r()}px)`,
                  maskImage: `linear-gradient(to bottom, transparent ${(i() / layers.length) * 100}%, black ${((i() + 1) / layers.length) * 100}%)`,
                }}
              />
            )}
          </Each>
        </View>
      </View>
    </Card>
  );
}

function Borders() {
  return (
    <Card icon="components" title="Borders" subtitle="per side · dashed · dotted">
      <Grid>
        <Tile label="Per-side borders" note="6 · 2 · 4 · 1 pt, clockwise">
          <View
            style={{
              ...box(),
              borderTopWidth: 6,
              borderTopColor: colors.danger,
              borderRightWidth: 2,
              borderRightColor: colors.up,
              borderBottomWidth: 4,
              borderBottomColor: colors.info,
              borderLeftWidth: 1,
              borderLeftColor: colors.warn,
            }}
          />
        </Tile>
        <Tile label="Dashed / dotted" code="borderStyle">
          <View style={{ gap: 8 }}>
            <View style={{ width: 112, height: 28, borderRadius: 8, borderWidth: 1.5, borderColor: colors.info, borderStyle: "dashed" }} />
            <View style={{ width: 112, height: 28, borderRadius: 8, borderWidth: 3, borderColor: colors.warn, borderStyle: "dotted" }} />
          </View>
        </Tile>
        <Tile label="Single-side dashes" code="border-t · border-l · border-dashed">
          <View style={{ width: 112, height: 76, gap: 12 }}>
            <View class="h-px w-full border-t border-dashed" style={{ borderColor: colors.info }} />
            <View class="flex-1 border-l-2 border-dashed" style={{ borderColor: colors.info }} />
          </View>
        </Tile>
        <Tile label="Unequal sides" note="4 · 2 · 3 · 1 pt, clockwise">
          <View style={{ ...box(), borderRadius: 16, borderStyle: "dashed", borderColor: colors.info, borderTopWidth: 4, borderRightWidth: 2, borderBottomWidth: 3, borderLeftWidth: 1 }} />
        </Tile>
        <Tile label="Single-side dots" code="border-b-4 · border-dotted">
          <View class="border-b-4 border-dotted" style={{ ...box(), borderColor: colors.warn }} />
        </Tile>
        <Tile label="Colored dashes" note="One color per side">
          <View style={{ ...box(), borderRadius: 16, borderWidth: 3, borderStyle: "dashed", borderTopColor: colors.danger, borderRightColor: colors.up, borderBottomColor: colors.info, borderLeftColor: colors.warn }} />
        </Tile>
      </Grid>
    </Card>
  );
}

/** Shadows that read on a dark page: colored glows rather than black. */
function Shadows() {
  return (
    <Card icon="spark" title="Shadows and glow" subtitle="boxShadow · elevation · text shadow">
      <Grid>
        <Tile label="Glow" code="boxShadow" note="A colored shadow">
          <View
            style={{
              ...box(),
              borderRadius: 16,
              borderCurve: "continuous",
              backgroundColor: colors.accentFill,
              boxShadow: `0 6px 18px ${alpha(colors.accentFill, 0.55)}`,
            }}
          >
            <Label color={colors.onAccent}>Glow</Label>
          </View>
        </Tile>
        <Tile label="Offset shadow" code="boxShadow" note="4, 8 pt · blur 10">
          <View
            style={{
              ...box(),
              backgroundColor: isDark() ? "#1d2740" : "#e7edfb",
              borderTopLeftRadius: 30,
              borderBottomRightRadius: 30,
              borderWidth: 1,
              borderColor: colors.info,
              boxShadow: `4px 8px 10px ${alpha(colors.info, 0.45)}`,
            }}
          >
            <Label color={colors.info}>Offset</Label>
          </View>
        </Tile>
        <Tile label="Image corners" note="Two radii and a shadow">
          <Image
            src="https://pbs.twimg.com/media/HS8AFH2WsAASxLk?format=jpg&name=small"
            style={{
              width: 112,
              height: 76,
              borderTopLeftRadius: 28,
              borderBottomRightRadius: 28,
              backgroundColor: colors.raised,
              boxShadow: isDark() ? "0 8px 12px rgb(0 0 0 / 0.6)" : "0 8px 12px rgb(0 0 0 / 0.22)",
            }}
          />
        </Tile>
        <Tile label="Text shadow" note="Shadow of the glyphs">
          <View style={{ ...box(), backgroundColor: "transparent" }}>
            <Text
              style={{
                fontSize: 24,
                fontWeight: "800",
                color: colors.text,
                letterSpacing: -0.5,
                textShadow: `0 0 8px ${alpha(colors.danger, 0.9)}`,
              }}
            >
              Shadow
            </Text>
          </View>
        </Tile>
        <Tile label="Text corners" note="Radii on a Text">
          <Text
            style={{
              fontSize: 15,
              fontWeight: "600",
              color: colors.up,
              backgroundColor: tints.up,
              borderTopLeftRadius: 14,
              borderBottomRightRadius: 14,
              paddingHorizontal: 14,
              paddingVertical: 8,
            }}
          >
            Text corners
          </Text>
        </Tile>
        <Tile label="Elevation" code="elevation: 10" note="Android">
          <View android={{ elevation: 10 }} style={{ ...box(), borderRadius: 16, backgroundColor: colors.raised, boxShadow: "0 6px 10px rgb(0 0 0 / 0.5)" }}>
            <Label>Elevation</Label>
          </View>
        </Tile>
      </Grid>
    </Card>
  );
}

/**
 * The colors of each gradient, for dark and light mode. The light sets are
 * deeper: a bright yellow or mint is lost on white.
 */
const gradients = {
  rainbow: {
    dark: ["#ff5f6d", "#ff9f43", "#ffd93d", "#4ade80", "#38bdf8", "#818cf8", "#d680ff"],
    light: ["#f5274e", "#ff7a00", "#f7b500", "#2dbd4e", "#0a9bf0", "#5558f5", "#b52df0"],
  },
  sunset: { dark: ["#ffe066", "#ff9f43", "#ff4d6d"], light: ["#ffbe0b", "#ff7a00", "#f0244f"] },
  aurora: { dark: ["#4aa8ff", "#2fd6a3", "#f4e04d"], light: ["#0a7cff", "#00b88a", "#7cc71f", "#f5bd00"] },
  orchid: { dark: ["#ff8fa3", "#f27adf", "#a78bfa"], light: ["#f5386f", "#cc2bdc", "#7440f5"] },
  lagoon: { dark: ["#5eead4", "#4cc3ff", "#8b9cff"], light: ["#00a896", "#0a8cf0", "#5558f5"] },
};

/** The gradient `name` along `angle`, between the positions `from` and `to`. */
function gradient(name: keyof typeof gradients, angle: string, from = "0%", to = "100%") {
  const [first, ...rest] = gradients[name][isDark() ? "dark" : "light"];
  return `linear-gradient(${angle}, ${first} ${from}, ${rest.join(", ")} ${to})`;
}

/** A message whose author's name and avatar share a gradient, as chat apps color a role. */
function Message(props: { initials: string; name: string; role: keyof typeof gradients; time: string; children: string }) {
  return (
    <View style={{ flexDirection: "row", gap: 12 }}>
      <View style={{ width: 36, height: 36, borderRadius: 18, alignItems: "center", justifyContent: "center", backgroundImage: gradient(props.role, "135deg") }}>
        <Text style={{ fontSize: 13, fontWeight: "700", color: isDark() ? "#0c1020" : "#ffffff" }}>{props.initials}</Text>
      </View>
      <View style={{ flex: 1, gap: 2 }}>
        <View style={{ flexDirection: "row", alignItems: "baseline", gap: 8 }}>
          <Text style={{ fontSize: 15, fontWeight: "700", color: "transparent", backgroundImage: gradient(props.role, "90deg"), backgroundClip: "text" }}>{props.name}</Text>
          <Text style={{ fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>{props.time}</Text>
        </View>
        <Text style={{ fontSize: 14, lineHeight: 20, color: colors.text }}>{props.children}</Text>
      </View>
    </View>
  );
}

/**
 * `backgroundClip: "text"`: the text's own `backgroundImage` fills its
 * glyphs, here with a different gradient for each use.
 */
function GradientText() {
  const headline = { fontSize: 34, lineHeight: 40, fontWeight: "700", letterSpacing: -1, textAlign: "center" } as const;
  return (
    <Card icon="text" title="Gradient text" subtitle="backgroundImage · backgroundClip">
      <View style={{ ...stage(), height: 168 }}>
        <Text style={{ ...headline, color: colors.text }}>Write it once.</Text>
        <Text style={{ ...headline, color: "transparent", backgroundImage: gradient("rainbow", "90deg"), backgroundClip: "text" }}>Native everywhere.</Text>
      </View>
      <Grid>
        <Tile label="Top to bottom" code="180deg" note="Yellow above, red below">
          <Text
            style={{
              fontSize: 56,
              lineHeight: 64,
              fontWeight: "700",
              letterSpacing: -2,
              fontVariant: ["tabular-nums"],
              color: "transparent",
              backgroundImage: gradient("sunset", "180deg", "18%", "82%"),
              backgroundClip: "text",
            }}
          >
            120
          </Text>
        </Tile>
        <Tile label="Any script" code="90deg" note="One gradient across the line">
          <Text style={{ fontSize: 34, lineHeight: 44, fontWeight: "700", color: "transparent", backgroundImage: gradient("aurora", "90deg"), backgroundClip: "text" }}>渐变文字</Text>
        </Tile>
      </Grid>
      <View style={{ height: 1, backgroundColor: colors.line }} />
      <Message initials="MC" name="Mira Chen" role="orchid" time="09:41">
        The role colors are in. Each name is one Text with its own gradient.
      </Message>
      <Message initials="JO" name="Jonas Okafor" role="lagoon" time="09:42">
        Dark mode looks right too. It has brighter colors of its own.
      </Message>
    </Card>
  );
}

/** Clipping, stacking order and opacity, each one tap away. */
function Layers() {
  const clip = signal(true);
  const front = signal(0);
  const opacity = createAnimatedValue(0.45);
  const level = signal<"0.2" | "0.45" | "1">("0.45");
  const stack = ["danger", "info", "up"] as const;
  return (
    <Card icon="lists" title="Clipping and layers" subtitle="overflow · zIndex · opacity" right={<LabeledToggle label="Clip" value={clip()} onChange={(v) => clip.set(v)} />}
    >
      <Grid>
        <Tile label={clip() ? "Clipped" : "Visible"} code={`overflow: ${clip() ? "hidden" : "visible"}`} note={hint("Tap to switch", "Click to switch")} onPress={() => clip.set(!clip())}>
          <View
            style={{
              ...box(),
              backgroundColor: tints.warn,
              borderRadius: 22,
              borderWidth: 1.5,
              borderColor: colors.warn,
              overflow: clip() ? "hidden" : "visible",
            }}
          >
            <View style={{ position: "absolute", left: -26, top: -26, width: 72, height: 72, borderRadius: 36, backgroundColor: colors.danger }} />
            <Label color={colors.warn}>{hint("Tap", "Click")}</Label>
          </View>
        </Tile>
        <Tile label="Stacking order" code="zIndex" note={`Front: ${front() + 1} of 3 · tap`} onPress={() => front.set((front() + 1) % 3)}>
          <View style={{ width: 130, height: 84 }}>
            <Each of={stack}>
              {(color, i) => (
                <View
                  style={{
                    position: "absolute",
                    left: 4 + i() * 28,
                    top: 2 + i() * 14,
                    width: 64,
                    height: 52,
                    borderRadius: 12,
                    borderCurve: "continuous",
                    backgroundColor: colors[color()],
                    borderWidth: front() === i() ? 2 : 0,
                    borderColor: colors.text,
                    zIndex: front() === i() ? 10 : 0,
                    boxShadow: isDark() ? "0 3px 6px rgb(0 0 0 / 0.5)" : "0 3px 6px rgb(0 0 0 / 0.18)",
                  }}
                />
              )}
            </Each>
          </View>
        </Tile>
      </Grid>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
        <View style={{ width: 64, height: 64, borderRadius: 14, borderCurve: "continuous", backgroundColor: colors.info, opacity, alignItems: "center", justifyContent: "center" }}>
          <Text style={{ fontSize: 13, fontWeight: "700", color: isDark() ? "#0c1020" : "#ffffff", fontVariant: ["tabular-nums"] }}>{level()}</Text>
        </View>
        <View style={{ flex: 1, gap: 8 }}>
          <Caption label="Opacity" note="Animated natively" />
          <Segmented
            options={[
              { value: "0.2", label: "0.2" },
              { value: "0.45", label: "0.45" },
              { value: "1", label: "1" },
            ]}
            value={level()}
            onChange={(v) => {
              level.set(v);
              opacity.timing(Number(v), { duration: 260, easing: Easing.out(Easing.cubic) });
            }}
          />
        </View>
      </View>
    </Card>
  );
}

/**
 * `clipPath`: a panel opening out of the corner it is anchored to and a wipe
 * between two photographs (`inset(...)`), a card with its corners cut off by
 * a fixed length and a photograph with a slanted edge (`polygon(...)`), each
 * transitioned by name.
 */
function ClipPath() {
  const open = signal(false);
  const wipe = signal(30);
  const cut = signal(18);
  const slant = signal(24);
  const motion = { transitionProperty: "clip-path", transitionDuration: 420, transitionTimingFunction: "cubic-bezier(0.32, 0.72, 0, 1)" } as const;
  const fill = { position: "absolute", left: 0, top: 0, right: 0, bottom: 0 } as const;
  return (
    <Card icon="styles" title="Clip path" subtitle="clipPath: inset() · polygon() · transition">
      <Grid>
        <Tile label={open() ? "Open" : "Closed"} code={open() ? "inset(0 round 16px)" : "inset(0 0 100% 100% round 16px)"} note={hint("Tap to open", "Click to open")} onPress={() => open.set(!open())}>
          <View style={{ width: 132, height: 84 }}>
            <View
              style={{
                ...fill,
                borderRadius: 16,
                borderCurve: "continuous",
                overflow: "hidden",
                backgroundColor: colors.raised,
                borderWidth: 1,
                borderColor: colors.line,
                padding: 10,
                gap: 6,
                clipPath: open() ? "inset(0 round 16px)" : "inset(0 0 100% 100% round 16px)",
                ...motion,
              }}
            >
              <Label color={colors.accent}>Panel</Label>
              <View style={{ height: 6, width: 84, borderRadius: 3, backgroundColor: alpha(colors.accent, 0.35) }} />
              <View style={{ height: 6, width: 60, borderRadius: 3, backgroundColor: alpha(colors.accent, 0.2) }} />
            </View>
            <View testID="clip-toggle" style={{ position: "absolute", right: 6, top: 6, width: 22, height: 22, borderRadius: 11, alignItems: "center", justifyContent: "center", backgroundColor: colors.accentFill }}>
              <Text style={{ fontSize: 14, fontWeight: "700", color: colors.onAccent }}>{open() ? "×" : "+"}</Text>
            </View>
          </View>
        </Tile>
        <Tile label="Wipe" code={`inset(0 ${100 - wipe()}% 0 0)`} note={hint("Tap to move the edge", "Click to move the edge")} onPress={() => wipe.set(wipe() === 30 ? 75 : 30)}>
          <View style={{ width: 132, height: 84, borderRadius: 14, borderCurve: "continuous", overflow: "hidden", backgroundColor: colors.surface }}>
            <Image src={photoUrl("day", "small")} style={{ ...fill, objectFit: "cover" }} />
            <Image testID="wipe" src={photoUrl("moon", "small")} style={{ ...fill, objectFit: "cover", clipPath: `inset(0 ${100 - wipe()}% 0 0)`, ...motion }} />
          </View>
        </Tile>
        <Tile label="Cut corners" code={`calc(100% - ${cut()}px)`} note={hint("Tap to cut less or more", "Click to cut less or more")} onPress={() => cut.set(cut() === 18 ? 6 : 18)}>
          <View
            testID="cut"
            style={{
              width: 132,
              height: 84,
              padding: 12,
              gap: 6,
              justifyContent: "flex-end",
              backgroundImage: `linear-gradient(135deg, ${colors.accentFill}, ${colors.info})`,
              clipPath: `polygon(0 0, calc(100% - ${cut()}px) 0, 100% ${cut()}px, 100% 100%, ${cut()}px 100%, 0 calc(100% - ${cut()}px))`,
              ...motion,
            }}
          >
            <Text style={{ fontSize: 13, fontWeight: "700", color: colors.onAccent, marginLeft: 12 }}>Ticket</Text>
          </View>
        </Tile>
        <Tile label="Slanted edge" code={`polygon(${slant()}% 0, …)`} note={hint("Tap to turn the edge", "Click to turn the edge")} onPress={() => slant.set(slant() === 24 ? 0 : 24)}>
          <View style={{ width: 132, height: 84, borderRadius: 14, borderCurve: "continuous", overflow: "hidden", backgroundColor: colors.surface }}>
            <Image src={photoUrl("moon", "small")} style={{ ...fill, objectFit: "cover" }} />
            <Image
              testID="slant"
              src={photoUrl("day", "small")}
              style={{ ...fill, objectFit: "cover", clipPath: `polygon(${38 + slant()}% 0, 100% 0, 100% 100%, ${62 - slant()}% 100%)`, ...motion }}
            />
          </View>
        </Tile>
      </Grid>
    </Card>
  );
}

/**
 * `maskImage` transitioned by name: a fade that grows in from the bottom
 * edge, each gradient stop moving on its own.
 */
function MaskFade() {
  const faded = signal(false);
  const mask = () =>
    faded() ? "linear-gradient(to bottom, black 40%, transparent 100%)" : "linear-gradient(to bottom, black 100%, transparent 100%)";
  return (
    <Card icon="styles" title="Mask" subtitle="maskImage · transition">
      <Grid>
        <Tile label={faded() ? "Faded" : "Whole"} code={faded() ? "black 40%, transparent 100%" : "black 100%, transparent 100%"} note={hint("Tap to fade", "Click to fade")} onPress={() => faded.set(!faded())}>
          <View
            testID="fade"
            style={{
              width: 132,
              height: 84,
              borderRadius: 14,
              borderCurve: "continuous",
              overflow: "hidden",
              backgroundColor: colors.surface,
              maskImage: mask(),
              transitionProperty: "mask-image",
              transitionDuration: 600,
              transitionTimingFunction: "cubic-bezier(0.32, 0.72, 0, 1)",
            }}
          >
            <Image src={photoUrl("day", "small")} style={{ position: "absolute", left: 0, top: 0, right: 0, bottom: 0, objectFit: "cover" }} />
          </View>
        </Tile>
      </Grid>
    </Card>
  );
}

/** Two faces back to back: each hides while turned away. */
function FlipCard() {
  const angle = createAnimatedValue(0);
  const flipped = signal(false);
  const flip = () => {
    flipped.set(!flipped());
    angle.spring(flipped() ? 180 : 0, { stiffness: 140, damping: 16 });
  };
  const face = {
    position: "absolute",
    left: 0,
    top: 0,
    right: 0,
    bottom: 0,
    borderRadius: radius.card,
    borderCurve: "continuous",
    borderWidth: 1,
    padding: 16,
    justifyContent: "space-between",
    backfaceVisibility: "hidden",
  } as const;
  return (
    <Press onPress={flip} accessibilityLabel="Flip the card">
      <View style={{ height: 132 }}>
        <View
          style={{
            ...face,
            ...(isDark()
              ? {
                  backgroundColor: "#1a2134",
                  backgroundImage: "linear-gradient(180deg, #1e263b 0%, #1a2134 100%)",
                  boxShadow: "inset 0 1px 0 rgba(255,255,255,0.07), 0 10px 24px rgba(0,0,0,0.4)",
                  borderColor: "#2b3a5c",
                }
              : {
                  backgroundColor: "#eef2fc",
                  backgroundImage: "linear-gradient(180deg, #f0f4fd 0%, #ebf0fb 100%)",
                  boxShadow: "inset 0 1px 0 #ffffff, 0 8px 20px rgba(16,20,30,0.10)",
                  borderColor: "#cdd8f3",
                }),
            transform: [{ perspective: 800 }, { rotateY: angle }],
          }}
        >
          <View style={{ flexDirection: "row", justifyContent: "space-between" }}>
            <Badge label="front" tone="info" />
            <Text style={{ fontSize: 13, color: colors.muted, fontVariant: ["tabular-nums"] }}>0°</Text>
          </View>
          <View style={{ gap: 2 }}>
            <Text style={{ fontSize: 20, fontWeight: "600", color: colors.text }}>{hint("Tap to flip", "Click to flip")}</Text>
            <Text style={{ fontSize: 13, color: colors.muted }}>A spring turns it on the UI thread</Text>
          </View>
        </View>
        <View
          style={{
            ...face,
            ...(isDark()
              ? {
                  backgroundColor: "#202814",
                  backgroundImage: "linear-gradient(180deg, #242d16 0%, #1f2714 100%)",
                  boxShadow: "inset 0 1px 0 rgba(255,255,255,0.07), 0 10px 24px rgba(0,0,0,0.4)",
                  borderColor: "#3b4a22",
                }
              : {
                  backgroundColor: "#f1f7e2",
                  backgroundImage: "linear-gradient(180deg, #f2f8e4 0%, #eef5da 100%)",
                  boxShadow: "inset 0 1px 0 #ffffff, 0 8px 20px rgba(16,20,30,0.10)",
                  borderColor: "#d3e3a8",
                }),
            transform: [{ perspective: 800 }, { rotateY: angle.interpolate({ inputRange: [0, 180], outputRange: [180, 360] }) }],
          }}
        >
          <View style={{ flexDirection: "row", justifyContent: "space-between" }}>
            <Badge label="back" tone="accent" />
            <Text style={{ fontSize: 13, color: colors.muted, fontVariant: ["tabular-nums"] }}>180°</Text>
          </View>
          <View style={{ gap: 2 }}>
            <Text style={{ fontSize: 20, fontWeight: "600", color: colors.text }}>backfaceVisibility</Text>
            <Text style={{ fontSize: 13, color: colors.muted }}>hidden: each face hides while turned away</Text>
          </View>
        </View>
      </View>
    </Press>
  );
}

function Transforms() {
  // A slow native sway, so the perspective reads as depth.
  const sway = createAnimatedValue(-30);
  const loop = Animated.loop(
    Animated.sequence([
      Animated.timing(sway, { toValue: 30, duration: 2200, easing: Easing.inOut(Easing.sin) }),
      Animated.timing(sway, { toValue: -30, duration: 2200, easing: Easing.inOut(Easing.sin) }),
    ]),
  );
  loop.start();
  cleanup(() => loop.stop());
  return (
    <Card icon="physics" title="3D transforms" subtitle="perspective · rotateX/Y · skew · origin">
      <FlipCard />
      <Grid>
        <Tile label="Perspective" code="rotateY" note="Swaying, driven natively">
          <View style={{ ...box(), borderRadius: 14, backgroundColor: tints.info, borderWidth: 1, borderColor: colors.info, transform: [{ perspective: 400 }, { rotateY: sway }] }}>
            <Label color={colors.info}>Y axis</Label>
          </View>
        </Tile>
        <Tile label="Tilt" code="rotateX(40deg)">
          <View style={{ ...box(), borderRadius: 14, backgroundColor: tints.accent, borderWidth: 1, borderColor: colors.accent, transform: "perspective(400px) rotateX(40deg)" }}>
            <Label color={colors.accent}>X axis</Label>
          </View>
        </Tile>
        <Tile label="Skew" code="skewX(-12deg)">
          <View style={{ ...box(), borderRadius: 10, backgroundColor: tints.warn, borderWidth: 1, borderColor: colors.warn, transform: "skewX(-12deg)" }}>
            <Label color={colors.warn}>Skew</Label>
          </View>
        </Tile>
        <Tile label="Origin" code="transformOrigin" note="Top left · rotated 30°">
          <View style={{ width: 112, height: 84 }}>
            <View style={{ position: "absolute", left: 30, top: 14, width: 54, height: 54, borderRadius: 6, borderWidth: 1, borderColor: colors.faint, borderStyle: "dashed" }} />
            <View
              style={{
                position: "absolute",
                left: 30,
                top: 14,
                width: 54,
                height: 54,
                borderRadius: 6,
                backgroundColor: alpha(colors.danger, 0.55),
                transformOrigin: "top left",
                transform: "rotate(30deg)",
              }}
            />
            <View style={{ position: "absolute", left: 26, top: 10, width: 8, height: 8, borderRadius: 4, backgroundColor: colors.text }} />
          </View>
        </Tile>
      </Grid>
    </Card>
  );
}

function Numerals() {
  const figure = () => ({ fontSize: 22, color: colors.text, fontWeight: "500" }) as const;
  return (
    <Card icon="text" title="Numerals" subtitle="fontVariant">
      <View style={{ flexDirection: "row", gap: 12 }}>
        <View style={{ flex: 1, gap: 4 }}>
          <Text style={{ fontSize: 12, color: colors.muted }}>Proportional</Text>
          <Text style={figure()}>1,111.11</Text>
          <Text style={figure()}>8,888.88</Text>
        </View>
        <View style={{ width: 1, backgroundColor: colors.line }} />
        <View style={{ flex: 1, gap: 4 }}>
          <Text style={{ fontSize: 12, color: colors.accent, fontFamily: mono }}>tabular-nums</Text>
          <Text style={[figure(), { fontVariant: ["tabular-nums"] }]}>1,111.11</Text>
          <Text style={[figure(), { fontVariant: ["tabular-nums"] }]}>8,888.88</Text>
        </View>
      </View>
      <View style={{ height: 1, backgroundColor: colors.line }} />
      <Caption label={<Text style={{ fontSize: 18, color: colors.text, fontVariant: ["small-caps"] }}>Small Caps</Text>} note={<Text style={{ fontFamily: mono }}>small-caps</Text>} />
      <Caption label={<Text style={{ fontSize: 18, color: colors.text, fontVariant: ["oldstyle-nums"] }}>Oldstyle 1234567890</Text>} note={<Text style={{ fontFamily: mono }}>oldstyle-nums</Text>} />
    </Card>
  );
}

/** Rows, `marginStart` and text under a right-to-left layout: the app's
 * language decides it, and `direction` sets a view's own. */
function RightToLeft() {
  const rtl = signal(false);
  const tones = ["danger", "info", "up"] as const;
  const chip = { width: 40, height: 40, borderRadius: 10, borderCurve: "continuous", alignItems: "center", justifyContent: "center" } as const;
  return (
    <Card
      icon="nav"
      title="Right to left"
      subtitle={rtl() ? "direction: rtl" : "direction: ltr"}
      right={<Button label="Flip" variant="secondary" onPress={() => rtl.set(!rtl())} />}
    >
      <View style={{ direction: rtl() ? "rtl" : "ltr", gap: 12 }}>
      <View style={{ flexDirection: "row", gap: 8 }}>
        <Each of={["1", "2", "3"]}>
          {(n, i) => (
            <View
              style={{
                width: 44,
                height: 44,
                borderRadius: 10,
                alignItems: "center",
                justifyContent: "center",
                backgroundColor: colors[tones[i()]],
                marginStart: i() === 0 ? 16 : 0,
                borderTopStartRadius: 22,
              }}
            >
              <Text style={{ color: isDark() ? "#0c0d0f" : "#ffffff", fontWeight: "700", fontSize: 15 }}>{n()}</Text>
            </View>
          )}
        </Each>
      </View>
      <Text style={{ fontSize: 15, lineHeight: 21, color: colors.text }}>
        Text aligns to the start side; the first box has marginStart 16 and a round top-start corner.
      </Text>
      <Caption label="Horizontal scroll view" note={<Text style={{ fontFamily: mono }}>Scroll</Text>} />
      <Scroll horizontal scrollbar={false} style={{ height: 40 }}>
        <View style={{ flexDirection: "row", gap: 6 }}>
          <Each of={Array.from({ length: 12 }, (_, i) => i + 1)}>
            {(n) => (
              <View style={{ ...chip, backgroundColor: tints.info }}>
                <Text style={{ fontSize: 13, color: colors.info, fontVariant: ["tabular-nums"] }}>{String(n())}</Text>
              </View>
            )}
          </Each>
        </View>
      </Scroll>
      <Caption label="Horizontal list" note={<Text style={{ fontFamily: mono }}>List</Text>} />
      <List each={Array.from({ length: 30 }, (_, i) => i + 1)} horizontal estimatedItemSize={46} scrollbar={false} style={{ height: 40 }}>
        {(n) => (
          <View style={{ ...chip, marginEnd: 6, backgroundColor: tints.accent }}>
            <Text style={{ fontSize: 13, color: colors.accent, fontVariant: ["tabular-nums"] }}>{String(n())}</Text>
          </View>
        )}
      </List>
      <View style={{ height: 1, backgroundColor: colors.line }} />
      <Text style={{ fontSize: 13, textAlign: "start", color: colors.muted }}>textAlign start (the right side right to left)</Text>
      <Text style={{ fontSize: 13, writingDirection: "rtl", color: colors.muted }}>مرحبا بالعالم — writingDirection rtl</Text>
      </View>
    </Card>
  );
}

export function Styles() {
  // A terminal's Cells draw no curves, shadows or depth: it shows the
  // cards its Cells hold (borders, clipping and layers, numerals, the
  // writing direction) and leaves the others out.
  const sections =
    platform.idiom === "terminal"
      ? [Borders, Layers, Numerals, RightToLeft]
      : [Corners, LiquidGlass, ProgressiveBlur, Borders, Shadows, GradientText, Layers, ClipPath, MaskFade, Transforms, Numerals, RightToLeft];
  return <DemoPage cards={sections} />;
}
