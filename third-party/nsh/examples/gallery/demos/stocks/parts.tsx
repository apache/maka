import { type CanvasRenderingContext2D, effect, type JSX, type PanActivation, signal, Text, type TouchProps, untracked, View, type ViewProps } from "nsh";
import { Animated, createAnimatedValue, Easing, type AnimatedNode } from "nsh";
import { PanResponder } from "nsh";
import { alpha, colors, TERMINAL_COLUMN, TERMINAL_GAP, TERMINAL_ROW, terminal } from "../../ui";
import { LucideIcon } from "../../icons";
import { grouped, type Quote, sectorColor, signed, type Stock, toneOf } from "./market";

/**
 * A background that flashes green or red when the quote changes and fades
 * on the UI thread: JS only kicks the value, it never animates it. Read it
 * in the style: the colors follow the appearance.
 */
export function flash(quote: () => Quote): () => AnimatedNode {
  const v = createAnimatedValue(0);
  let seen = untracked(quote).changedAt;
  effect(() => {
    const q = quote();
    if (q.changedAt === seen) return;
    seen = q.changedAt;
    v.set(q.dir);
    v.timing(0, { duration: 700, easing: Easing.out(Easing.quad) });
  });
  // A strong tint at ±1 that fades to clear at 0.
  return () =>
    v.interpolate({
      inputRange: [-1, -0.01, 0.01, 1],
      outputRange: [alpha(colors.down, 0.34), alpha(colors.down, 0), alpha(colors.up, 0), alpha(colors.up, 0.34)],
    });
}

/**
 * An opacity that dips and recovers natively when the quote changes: a
 * blink on the price text, no background.
 */
export function blink(quote: () => Quote): AnimatedNode {
  const v = createAnimatedValue(1);
  let seen = untracked(quote).changedAt;
  effect(() => {
    const q = quote();
    if (q.changedAt === seen) return;
    seen = q.changedAt;
    v.set(0.45);
    v.timing(1, { duration: 450, easing: Easing.out(Easing.quad) });
  });
  return v;
}

/**
 * A pulse that loops natively while `running()`: 0 → 1 over 1.4 s, for a
 * ring that grows and fades around a live dot.
 */
export function pulse(running: () => boolean) {
  const v = createAnimatedValue(0);
  const loop = Animated.loop(Animated.timing(v, { toValue: 1, duration: 1400, easing: Easing.out(Easing.cubic) }));
  effect(() => {
    if (running()) loop.start();
    else {
      loop.stop();
      v.timing(0, { duration: 200 });
    }
  });
  return v;
}

/** A dot with a ring that pulses while the market runs. */
export function LiveDot(props: { running: () => boolean; size?: number }) {
  const p = pulse(props.running);
  const size = props.size ?? 8;
  return (
    <View style={{ width: size * 2.5, height: size * 2.5, alignItems: "center", justifyContent: "center" }}>
      <View
        style={{
          position: "absolute",
          width: size,
          height: size,
          borderRadius: size / 2,
          backgroundColor: colors.accent,
          opacity: p.interpolate({ inputRange: [0, 1], outputRange: [0.55, 0] }),
          scale: p.interpolate({ inputRange: [0, 1], outputRange: [1, 2.5] }),
        }}
      />
      <View style={{ width: size, height: size, borderRadius: size / 2, backgroundColor: props.running() ? colors.accent : colors.faint }} />
    </View>
  );
}

/**
 * Handlers for a chart that reads out where the pointer is: a mouse by
 * resting over it, a finger by scrubbing sideways. The platform gives
 * the chart the finger only once it has moved sideways (`panActivation`,
 * decided natively), so vertical drags still scroll the page. `at(x)` gets
 * the position along the chart, then `null` when the finger lifts or the
 * mouse leaves.
 */
export function scrub(at: (x: number | null) => void): TouchProps & Pick<ViewProps, "onMouseMove" | "onMouseLeave"> & { panActivation: PanActivation } {
  const handlers = PanResponder.create({
    onPanResponderGrant: (e) => at(e.locationX),
    onPanResponderMove: (e) => at(e.locationX),
    onPanResponderRelease: () => at(null),
    onPanResponderTerminate: () => at(null),
    onPanResponderTerminationRequest: () => false,
  }).panHandlers;
  return { ...handlers, panActivation: { activeOffsetX: 6, failOffsetY: 8 }, onMouseMove: (e) => at(e.position.x), onMouseLeave: () => at(null) };
}

/** Diagonal stripes over a rectangle (projections, zones). */
export function hatch(cx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, color: string, gap = 6) {
  if (w <= 0 || h <= 0) return;
  cx.save();
  cx.beginPath();
  cx.rect(x, y, w, h);
  cx.clip();
  cx.strokeStyle = color;
  cx.lineWidth = 1;
  cx.beginPath();
  for (let i = -h; i < w; i += gap) {
    cx.moveTo(x + i, y + h);
    cx.lineTo(x + i + h, y);
  }
  cx.stroke();
  cx.restore();
}

/** A dashed horizontal line. */
export function dashed(cx: CanvasRenderingContext2D, x0: number, x1: number, y: number, color: string, dash = [3, 4]) {
  cx.strokeStyle = color;
  cx.lineWidth = 1;
  cx.setLineDash(dash);
  cx.beginPath();
  cx.moveTo(x0, y);
  cx.lineTo(x1, y);
  cx.stroke();
  cx.setLineDash([]);
}

export { alpha };

/** The step of a round scale (1, 2 or 5 times a power of ten) with about `lines` lines over `span`. */
export function stepOf(span: number, lines = 4) {
  const raw = span / lines;
  const power = 10 ** Math.floor(Math.log10(raw || 1));
  const lead = raw / power;
  return power * (lead < 1.5 ? 1 : lead < 3.5 ? 2 : lead < 7.5 ? 5 : 10);
}

/** Grid lines of charts: the hairline color, a step darker on the light page. */
export const grid = () => colors.line;

/**
 * A bar that grows from one edge of its track to `share()` (0..1) with a
 * native spring: the bar is the track's width and slides in, clipped.
 */
export function SpringBar(props: { share: () => number; color: string; from?: "left" | "right"; height?: number; radius?: number }) {
  const x = createAnimatedValue(0);
  let width = 0;
  let placed = false;
  const place = () => {
    if (!width) return;
    const s = Math.max(0, Math.min(1, props.share()));
    const to = (props.from === "right" ? 1 : -1) * (1 - s) * width;
    if (placed) x.spring(to, { stiffness: 180, damping: 22 });
    else x.set(to);
    placed = true;
  };
  effect(() => {
    props.share();
    untracked(place);
  });
  const h = props.height ?? 8;
  return (
    <View
      onLayout={(e) => {
        width = e.bounds.size.width;
        place();
      }}
      style={{ height: h, overflow: "hidden", borderRadius: props.radius ?? h / 2 }}
    >
      <View style={{ position: "absolute", top: 0, bottom: 0, left: 0, right: 0, borderRadius: props.radius ?? h / 2, backgroundColor: props.color, translate: [x, 0] }} />
    </View>
  );
}

/**
 * An axis range that follows its data calmly: it widens at once (nothing
 * is clipped) and narrows by `rate` of the gap per call, so a redraw never
 * jumps the scale. `reset` forgets it (another period, another stock).
 */
export function calm(rate: number) {
  let lo = NaN, hi = NaN;
  return {
    fit(l: number, h: number) {
      if (Number.isNaN(lo)) {
        lo = l;
        hi = h;
      } else {
        lo = l < lo ? l : lo + (l - lo) * rate;
        hi = h > hi ? h : hi + (h - hi) * rate;
      }
      return { lo, hi };
    },
    reset() {
      lo = hi = NaN;
    },
  };
}

/**
 * A section of a page: a quiet frame with the title, a faint note and a
 * control on its top band, the content on the card's surface inside it, and
 * an optional line (`foot`) on the band below. `flush` content reaches the
 * surface's edges (rows, grids of cells); `head` replaces the title's row.
 * While `grow` holds it takes the height left in its column.
 * In the terminal a hairline on a row of its own (all but the `first`), the
 * title on the row below it and the content right under the title.
 */
export function Block(props: {
  title?: string;
  note?: JSX.Element;
  right?: JSX.Element;
  head?: JSX.Element;
  foot?: JSX.Element;
  first?: boolean;
  flush?: boolean;
  gap?: number;
  grow?: boolean;
  children: JSX.Element;
}) {
  if (terminal) {
    return (
      <View style={{ borderTopWidth: props.first ? 0 : 1, borderTopColor: colors.line, paddingHorizontal: TERMINAL_COLUMN, paddingTop: props.first ? 0 : TERMINAL_ROW - 1, paddingBottom: TERMINAL_ROW }}>
        <If when={props.title}>
          {/* The title stays whole: a note with no room beside it goes to the row below. */}
          <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", columnGap: TERMINAL_GAP, minHeight: TERMINAL_ROW }}>
            <Text style={{ flexGrow: 1, flexShrink: 0, fontSize: 15, fontWeight: "600", color: colors.text }}>{props.title}</Text>
            <If when={props.note}>
              <Text style={{ fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>{props.note}</Text>
            </If>
            {props.right}
          </View>
        </If>
        {props.head}
        {props.children}
        {props.foot}
      </View>
    );
  }
  return (
    <View style={{ flexGrow: props.grow ? 1 : 0, borderRadius: FRAME, borderCurve: "continuous", borderWidth: 1, borderColor: colors.border, backgroundColor: alpha(colors.text, 0.025), padding: 3 }}>
      <If when={props.title || props.head}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 8, minHeight: 40, paddingStart: 13, paddingEnd: 8, paddingVertical: 5 }}>
          <If when={props.head} else={
            <>
              <Text role="header" style={{ fontSize: 14, fontWeight: "600", color: colors.text }}>{props.title}</Text>
              <Text style={{ flex: 1, numberOfLines: 1, fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>{props.note}</Text>
              {props.right}
            </>
          }>
            {props.head}
          </If>
        </View>
      </If>
      <View style={{ flexGrow: props.grow ? 1 : 0, borderRadius: FRAME - 4, borderCurve: "continuous", borderWidth: 1, borderColor: colors.line, backgroundColor: colors.surface, overflow: "hidden", ...(props.flush ? {} : { padding: 13, gap: props.gap ?? 10 }) }}>
        {props.children}
      </View>
      <If when={props.foot}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 8, minHeight: 34, paddingHorizontal: 13 }}>{props.foot}</View>
      </If>
    </View>
  );
}

/** A frame's corners; its surface's follow them, 4 points in. */
const FRAME = 14;

/** A stock's mark: its first letter on a tile in its sector's color. */
export function Mark(props: { stock: Stock; size?: number }) {
  const size = props.size ?? 32;
  const color = () => sectorColor(props.stock.sector);
  return (
    <View
      style={{
        width: size,
        height: size,
        borderRadius: size * 0.28,
        borderCurve: "continuous",
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: alpha(color(), 0.13),
      }}
    >
      <Text style={{ fontSize: Math.round(size * 0.42), fontWeight: "600", color: color() }}>{props.stock.code[0]}</Text>
    </View>
  );
}

/** A change in percent on a tint of its direction, an arrow before it. */
export function Delta(props: { value: number; size?: "small" | "regular" }) {
  const small = props.size === "small";
  // Rounded as it is read: "+0.00%" has no direction.
  const value = () => Number(props.value.toFixed(2));
  const text = () => `${signed(value())}%`;
  if (terminal) return <Text style={{ color: toneOf(value()) }}>{text()}</Text>;
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: 3,
        height: small ? 20 : 24,
        paddingHorizontal: small ? 5 : 7,
        borderRadius: 6,
        borderCurve: "continuous",
        backgroundColor: alpha(toneOf(value()), 0.12),
      }}
    >
      <If when={value() !== 0}>
        <LucideIcon name={value() < 0 ? "arrow-down-right" : "arrow-up-right"} size={small ? 11 : 13} tint={toneOf(value())} />
      </If>
      <Text style={{ fontSize: small ? 12 : 13, fontWeight: "600", color: toneOf(value()), fontVariant: ["tabular-nums"] }}>{text()}</Text>
    </View>
  );
}

/** Figures in cells split by hairlines, `columns` to a row, each a label over its value. */
export function Cells(props: { columns: number; cells: { label: string; value: () => string; tone?: () => string }[] }) {
  const rows = () => Array.from({ length: Math.ceil(props.cells.length / props.columns) }, (_, r) => props.cells.slice(r * props.columns, (r + 1) * props.columns));
  return (
    <View>
      <Each of={rows()}>
        {(row, r) => (
          <View style={{ flexDirection: "row", borderTopWidth: r() && !terminal ? 1 : 0, borderTopColor: colors.line }}>
            <Each of={row()}>
              {(cell, c) => (
                <View style={terminal ? { flex: 1 } : { flex: 1, minWidth: 0, gap: 3, paddingVertical: 10, paddingStart: 13, paddingEnd: 4, borderStartWidth: c() ? 1 : 0, borderStartColor: colors.line }}>
                  <Text style={{ numberOfLines: 1, fontSize: 12, color: colors.muted }}>{cell().label}</Text>
                  <Text style={{ numberOfLines: 1, fontSize: 14, fontWeight: "600", color: cell().tone?.() ?? colors.text, fontVariant: ["tabular-nums"] }}>{cell().value()}</Text>
                </View>
              )}
            </Each>
          </View>
        )}
      </Each>
    </View>
  );
}

/** Whether the account's amounts are hidden, as in a shared room: its dollars
 * and its share counts, which give the dollars away. Percentages stay. */
export const amountsHidden = signal(false);
const MASK = "••••";

/** `$1,234.56`, or dots while amounts are hidden. */
export const usd = (value: number, decimals = 2) => (amountsHidden() ? MASK : `${value < 0 ? "-" : ""}$${grouped(Math.abs(value), decimals)}`);
/** `+$1,234.56`: an explicit sign. */
export const usdSigned = (value: number, decimals = 2) => (amountsHidden() ? MASK : `${value < 0 ? "-" : "+"}$${grouped(Math.abs(value), decimals)}`);
/** A count of the account's shares, `1,200`. */
export const sharesOf = (count: number) => (amountsHidden() ? MASK : grouped(count, 0));
/** `$354.4K`. */
export const usdShort = (value: number) => (amountsHidden() ? MASK : `$${(value / 1000).toFixed(1)}K`);

/** A quiet header for columns ("Price", "Size"). */
export function Head(props: { label: string; width?: number; flex?: number; align?: "left" | "right" | "center" }) {
  return (
    <Text
      style={{
        width: props.width,
        flex: props.flex,
        textAlign: props.align ?? "left",
        fontSize: 11,
        color: colors.faint,
        fontVariant: ["tabular-nums"],
      }}
    >
      {props.label}
    </Text>
  );
}
