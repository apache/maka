import { Canvas, computed, effect, LayoutAnimation, platform, signal, Text, untracked, View } from "nsh";
import { Select } from "nsh/base";
import { Chevron, colors, finish, focusRing, Legend, listboxProps, OptionRow, radius, TERMINAL_COLUMN, TERMINAL_GAP, TERMINAL_ROW, terminal } from "../../ui";
import { compact, type Level, LEVELS, type Market, price, type Stock } from "./market";
import { alpha, Block, calm, grid, Head, hatch, scrub, SpringBar } from "./parts";

const ROW = terminal ? TERMINAL_ROW : 26;
/** The book's columns: the level, its size and the running total (the price takes the rest). */
const LEVEL_WIDTH = terminal ? 3 * TERMINAL_COLUMN : 28;
const SIZE_WIDTH = terminal ? 8 * TERMINAL_COLUMN : 64;
const COLUMN_GAP = terminal ? TERMINAL_GAP : 10;
/** Ticks either side of the mid price the depth chart spans. */
const SPAN = LEVELS + 2;

const levels = (count: number) => (count === 1 ? "1 level" : `${count} levels`);
/** How many levels a side the book can show. */
const DEPTHS = [1, 3, 5, LEVELS].map((count) => ({ value: String(count), title: levels(count) }));

/** Sizes summed outward from the best price. */
function cumulative(levels: Level[]) {
  let sum = 0;
  return levels.map((l) => (sum += l.size));
}

/**
 * Cumulative depth: bids stepping down to the left, asks to the right, the
 * spread hatched and the mid price dashed. It is calm on purpose: it redraws
 * four times a second, the price axis is a fixed span around the mid, and
 * the size axis widens at once but narrows over about a second. While `grow`
 * holds the chart takes the height left in its column.
 */
export function Depth(props: { market: Market; stock: Stock; grow?: boolean }) {
  const frame = signal(0, { equals: false });
  effect(() => {
    if (props.market.ticks() % 5 === 0) frame.set(0);
  });
  const book = () => {
    frame();
    return untracked(() => props.market.book());
  };
  const totals = computed(() => {
    const b = book();
    const bids = b.bids.reduce((s, l) => s + l.size, 0), asks = b.asks.reduce((s, l) => s + l.size, 0);
    return { bids, asks, imbalance: bids + asks ? (bids - asks) / (bids + asks) : 0 };
  });
  const top = calm(0.25);
  /** Where the pointer is along the chart (0..1): the price there and what waits up to it. */
  const over = signal<number | null>(null);
  let width = 0;
  const reach = (at: number) => {
    const b = book();
    if (!b.bids.length || !b.asks.length) return null;
    const mid = (b.bids[0].price + b.asks[0].price) / 2;
    const tick = props.stock.tick;
    const bid = at <= 0.5;
    // A whole tick, so the price shown is the one the total reaches.
    const pointed = Math.round((mid + (at * 2 - 1) * SPAN * tick) / tick) * tick;
    // Between the two sides, the nearest one's best price.
    const target = bid ? Math.min(pointed, b.bids[0].price) : Math.max(pointed, b.asks[0].price);
    const levels = bid ? b.bids : b.asks;
    let total = 0;
    for (const l of levels) if (bid ? l.price > target - tick / 2 : l.price < target + tick / 2) total += l.size;
    return { price: target, total, bid };
  };
  const note = () => {
    const at = over();
    const r = at === null ? null : reach(at);
    return r ? `${compact(r.total)} shares ${r.bid ? "down" : "up"} to ${price(r.price, props.stock)}` : `cumulative, ${SPAN} ticks each way`;
  };
  return (
    <Block title="Depth" note={note()} grow={props.grow}>
      <If when={!terminal}>
        <Canvas
          style={{ minHeight: 120, flexGrow: 1 }}
          onLayout={(e) => (width = e.bounds.size.width)}
          {...scrub((x) => over.set(x === null || !width ? null : Math.max(0, Math.min(1, x / width))))}
          accessibilityLabel="Depth chart"
          draw={(cx, { width, height }) => {
            const b = book();
            if (!b.bids.length) return;
            const bids = cumulative(b.bids), asks = cumulative(b.asks);
            const tick = props.stock.tick;
            const mid = (b.bids[0].price + b.asks[0].price) / 2;
            const lo = mid - SPAN * tick, hi = mid + SPAN * tick;
            const ymax = top.fit(0, Math.max(bids[bids.length - 1], asks[asks.length - 1]) * 1.1).hi;
            const pad = { top: 4, bottom: 18 };
            const h = height - pad.top - pad.bottom;
            const X = (p: number) => ((p - lo) / (hi - lo)) * width;
            const Y = (v: number) => pad.top + h - (v / ymax) * h;
            cx.strokeStyle = grid();
            cx.lineWidth = 1;
            for (let k = 1; k <= 3; k++) {
              cx.beginPath();
              cx.moveTo(0, pad.top + (h * k) / 4);
              cx.lineTo(width, pad.top + (h * k) / 4);
              cx.stroke();
            }
            const bx = X(b.bids[0].price), ax = X(b.asks[0].price);
            hatch(cx, bx, pad.top, ax - bx, h, colors.border, 4);
            // A side: a step line out from the best price over its wash.
            const side = (levels: Level[], sums: number[], color: string, dir: number) => {
              const steps = () => {
                cx.beginPath();
                cx.moveTo(X(levels[0].price), pad.top + h);
                let y = Y(sums[0]);
                cx.lineTo(X(levels[0].price), y);
                for (let i = 1; i < levels.length; i++) {
                  cx.lineTo(X(levels[i].price), y);
                  y = Y(sums[i]);
                  cx.lineTo(X(levels[i].price), y);
                }
                cx.lineTo(dir < 0 ? 0 : width, y);
              };
              const wash = cx.createLinearGradient(0, Y(sums[sums.length - 1]), 0, pad.top + h);
              wash.addColorStop(0, alpha(color, 0.24));
              wash.addColorStop(1, alpha(color, 0.05));
              steps();
              cx.lineTo(dir < 0 ? 0 : width, pad.top + h);
              cx.closePath();
              cx.fillStyle = wash;
              cx.fill();
              steps();
              cx.strokeStyle = color;
              cx.lineWidth = 1.5;
              cx.lineJoin = "round";
              cx.stroke();
            };
            side(b.bids, bids, colors.up, -1);
            side(b.asks, asks, colors.down, 1);
            cx.strokeStyle = colors.muted;
            cx.setLineDash([2, 3]);
            cx.beginPath();
            cx.moveTo(X(mid), pad.top);
            cx.lineTo(X(mid), pad.top + h);
            cx.stroke();
            cx.setLineDash([]);
            // The pointer's price and the total waiting up to it.
            const at = over();
            const r = at === null ? null : reach(at);
            if (r) {
              const x = X(r.price);
              cx.strokeStyle = alpha(colors.text, 0.3);
              cx.beginPath();
              cx.moveTo(x, pad.top);
              cx.lineTo(x, pad.top + h);
              cx.stroke();
              if (r.total) {
                cx.fillStyle = r.bid ? colors.up : colors.down;
                cx.strokeStyle = colors.surface;
                cx.lineWidth = 2;
                cx.beginPath();
                cx.arc(x, Y(r.total), 4.5, 0, Math.PI * 2);
                cx.fill();
                cx.stroke();
              }
            }
            cx.font = "11px system-ui";
            cx.fillStyle = colors.faint;
            cx.textBaseline = "top";
            cx.textAlign = "left";
            cx.fillText(price(lo, props.stock), 0, pad.top + h + 5);
            cx.textAlign = "right";
            cx.fillText(price(hi, props.stock), width, pad.top + h + 5);
            cx.textAlign = "center";
            cx.fillStyle = colors.text;
            cx.fillText(`mid ${mid.toFixed(tick < 0.01 ? 4 : 3)}`, width / 2, pad.top + h + 5);
          }}
        />
      </If>
      <View style={{ flexDirection: "row", flexWrap: "wrap", columnGap: 16, rowGap: terminal ? 0 : 6 }}>
        <Legend color={colors.up} label="Bids" value={compact(totals().bids)} />
        <Legend color={colors.down} label="Asks" value={compact(totals().asks)} />
        <Legend color={colors.border} label="Imbalance" value={`${totals().imbalance >= 0 ? "+" : ""}${(totals().imbalance * 100).toFixed(0)}%`} />
      </View>
    </Block>
  );
}

/** One level: its label, price, size and running total, over a bar of
 * the running total from the right edge (a depth ladder). */
function LevelRow(props: { stock: Stock; level: () => Level | undefined; total: () => number; side: "bid" | "ask"; n: number; max: () => number }) {
  const tint = () => alpha(props.side === "bid" ? colors.up : colors.down, 0.1);
  const share = () => Math.min(1, props.total() / props.max());
  return (
    <View style={{ height: ROW, flexDirection: "row", alignItems: "center", gap: COLUMN_GAP }}>
      <If when={!terminal}>
        <View style={{ position: "absolute", right: 0, top: 1, bottom: 1, width: `${share() * 100}%`, borderRadius: 3, backgroundColor: tint() }} />
      </If>
      <Text style={{ width: LEVEL_WIDTH, fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>
        {props.side === "bid" ? "B" : "A"}
        {props.n}
      </Text>
      <Text style={{ flex: 1, fontSize: 14, color: props.side === "bid" ? colors.up : colors.down, fontVariant: ["tabular-nums"] }}>
        {props.level() ? price(props.level()!.price, props.stock) : "–"}
      </Text>
      <Text style={{ width: SIZE_WIDTH, textAlign: "right", fontSize: 14, color: colors.text, fontVariant: ["tabular-nums"] }}>
        {props.level() ? compact(props.level()!.size) : ""}
      </Text>
      <Text style={{ width: SIZE_WIDTH, paddingRight: terminal ? 0 : 6, textAlign: "right", fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>{compact(props.total())}</Text>
    </View>
  );
}

/**
 * Asks above bids, one to ten levels a side (the change animates the layout),
 * the bid / ask balance springing natively on top.
 */
export function OrderBook(props: { market: Market; stock: Stock; first?: boolean }) {
  const depth = signal(5);
  const open = signal(false);
  const book = () => props.market.book();
  const shown = computed(() => Array.from({ length: depth() }, (_, i) => i));
  const sums = computed(() => ({ bids: cumulative(book().bids), asks: cumulative(book().asks) }), { equals: false });
  // The bars' scale: the deeper side's total, eased like the depth chart's
  // (it runs every tick).
  const scale = calm(0.05);
  const max = computed(() => {
    const s = sums(), n = depth() - 1;
    return scale.fit(0, Math.max(1, s.bids[n] ?? 0, s.asks[n] ?? 0)).hi;
  });
  // Four times a second: a bar sprung on every tick would never arrive.
  const beat = computed(() => Math.floor(props.market.ticks() / 5));
  const share = computed(() => {
    beat();
    const s = untracked(sums), n = depth() - 1;
    const bids = s.bids[n] ?? 0, asks = s.asks[n] ?? 0;
    return bids + asks ? bids / (bids + asks) : 0.5;
  });
  const spread = () => {
    const b = book();
    return b.asks[0] && b.bids[0] ? b.asks[0].price - b.bids[0].price : 0;
  };
  const show = (count: number) => {
    LayoutAnimation.configureNext({
      duration: 360,
      update: { type: "spring", springDamping: 0.85 },
      create: { type: "easeInEaseOut", property: "opacity" },
      delete: { type: "easeInEaseOut", property: "opacity" },
    });
    depth.set(count);
  };
  return (
    <Block
      title="Order book"
      first={props.first}
      right={
        <Select
          items={DEPTHS}
          value={String(depth())}
          onChange={({ value }) => value && show(Number(value))}
          onOpenChange={({ open: next }) => open.set(next)}
          accessibilityLabel="Levels shown"
          align="end"
          {...listboxProps({ minWidth: 128 })}
          trigger={
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: 6,
                height: terminal ? TERMINAL_ROW : platform.desktop ? 26 : 32,
                paddingHorizontal: terminal ? 0 : 9,
                borderRadius: radius.control,
                borderCurve: "continuous",
                ...(terminal ? {} : { borderWidth: 1, borderColor: open() ? colors.faint : colors.border, backgroundColor: colors.raised, ...finish.raised }),
              }}
              hoverStyle={terminal ? undefined : { borderColor: colors.faint }}
              activeStyle={{ opacity: 0.7 }}
              focusVisibleStyle={focusRing()}
            >
              <Text style={{ fontSize: 12, fontWeight: "500", color: colors.text, fontVariant: ["tabular-nums"] }}>{levels(depth())}</Text>
              {/* In the terminal, room for the select's own `▾`. */}
              <If when={terminal} else={<Chevron open={open()} />}>
                <View style={{ width: TERMINAL_COLUMN + 1 }} />
              </If>
            </View>
          }
          renderItem={(item) => <OptionRow item={item} />}
        />
      }
    >
      <View style={{ gap: terminal ? 0 : 5 }}>
        <If when={!terminal}>
          <View style={{ height: 6, borderRadius: 3, overflow: "hidden", backgroundColor: colors.down }}>
            <SpringBar share={share} color={colors.up} height={6} radius={0} />
          </View>
        </If>
        <View style={{ flexDirection: "row" }}>
          <Text style={{ flex: 1, fontSize: 12, color: colors.up, fontVariant: ["tabular-nums"] }}>Bid {(share() * 100).toFixed(0)}%</Text>
          <Text style={{ fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>spread {price(spread(), props.stock)}</Text>
          <Text style={{ flex: 1, textAlign: "right", fontSize: 12, color: colors.down, fontVariant: ["tabular-nums"] }}>{((1 - share()) * 100).toFixed(0)}% Ask</Text>
        </View>
      </View>
      <View style={{ marginTop: terminal ? TERMINAL_ROW : 0 }}>
        <View style={{ flexDirection: "row", gap: COLUMN_GAP, paddingBottom: terminal ? 0 : 4 }}>
          <Head label="Level" width={LEVEL_WIDTH} />
          <Head label="Price" flex={1} />
          <Head label="Size" width={SIZE_WIDTH} align="right" />
          <Head label="Total" width={SIZE_WIDTH} align="right" />
        </View>
        <Each of={shown()}>
          {(i) => {
            const k = () => depth() - 1 - i();
            return <LevelRow stock={props.stock} level={() => book().asks[k()]} total={() => sums().asks[k()] ?? 0} side="ask" n={depth() - i()} max={max} />;
          }}
        </Each>
        {/* The terminal's rule is a row of its own: the rest of it is margin. */}
        <View style={[{ height: 1, backgroundColor: colors.border }, terminal ? { marginBottom: TERMINAL_ROW - 1 } : { marginVertical: 3 }]} />
        <Each of={shown()}>
          {(i) => <LevelRow stock={props.stock} level={() => book().bids[i()]} total={() => sums().bids[i()] ?? 0} side="bid" n={i() + 1} max={max} />}
        </Each>
      </View>
    </Block>
  );
}
