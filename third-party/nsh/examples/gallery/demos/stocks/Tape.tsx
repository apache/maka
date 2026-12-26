import { Canvas, computed, effect, signal, Text, type TextStyle, untracked, View } from "nsh";
import { createAnimatedValue, Easing } from "nsh";
import { colors, Legend, TERMINAL_COLUMN, TERMINAL_GAP, TERMINAL_ROW, terminal, tints } from "../../ui";
import { BLOCK, buckets, compact, type Market, price, type Stock, type Trade, time } from "./market";
import { Block, grid, Head, SpringBar } from "./parts";

/** The fewest rows: a tape that grows shows as many as fit. */
const SHOWN = 8;
/** The least height of a row. */
const ROW = 28;
/** Rows past the ones shown, which slide out as new ones come in. */
const SPARE = 4;

/**
 * The tape: the newest trades on top, blocks highlighted. It is one canvas
 * redrawn four times a second; the new rows slide in by a native offset
 * (the canvas redraws itself as the value moves, without JS). While `grow`
 * holds it takes the height left in its column, in whole rows.
 */
export function Tape(props: { market: Market; stock: Stock; grow?: boolean }) {
  const shown = signal<Trade[]>([]);
  const offset = createAnimatedValue(0);
  let top = -1;
  /** The rows that fit in a height, and how high they are to fill it. */
  const fit = (height: number) => {
    const rows = Math.max(SHOWN, Math.floor(height / ROW));
    return { rows, row: height / rows };
  };
  let row = ROW;
  // Four times a second: what came in since, and the slide that shows it.
  effect(() => {
    if (props.market.ticks() % 5) return;
    untracked(() => {
      const trades = props.market.trades();
      const fresh = top < 0 ? 0 : trades.findIndex((t) => t.id <= top);
      top = trades[0]?.id ?? top;
      shown.set(trades);
      const k = fresh < 0 ? SPARE : Math.min(SPARE, fresh);
      if (k) {
        offset.set(-k * row);
        offset.timing(0, { duration: 220, easing: Easing.out(Easing.cubic) });
      }
    });
  });
  const stats = computed(() => {
    let buys = 0, sells = 0, blocks = 0;
    for (const t of props.market.trades()) {
      if (t.side > 0) buys += t.size;
      else sells += t.size;
      if (t.size >= BLOCK) blocks++;
    }
    return { buys, sells, blocks };
  });
  return (
    <Block title="Time & sales" note={`blocks from ${compact(BLOCK)}`} grow={props.grow}>
      <View style={{ flexDirection: "row", flexWrap: "wrap", columnGap: 16, rowGap: terminal ? 0 : 6 }}>
        <Legend color={colors.up} label="At ask" value={compact(stats().buys)} />
        <Legend color={colors.down} label="At bid" value={compact(stats().sells)} />
        <Legend color={colors.info} label="Blocks" value={`${stats().blocks}`} />
      </View>
      <If when={terminal}>
        <TerminalTape stock={props.stock} trades={shown()} />
      </If>
      <If when={!terminal}>
        <View style={{ flexDirection: "row", gap: 10, paddingHorizontal: 8 }}>
          <Head label="Time" width={80} />
          <Head label="Price" flex={1} />
          <Head label="Size" align="right" />
        </View>
        <Canvas
          style={{ minHeight: SHOWN * ROW, flexGrow: 1 }}
          onLayout={({ bounds }) => (row = fit(bounds.size.height).row)}
          accessibilityLabel="Recent trades"
          draw={(cx, { width, height }) => {
            const { rows, row } = fit(height);
            const trades = shown().slice(0, rows + SPARE);
            cx.save();
            cx.beginPath();
            cx.rect(0, 0, width, height);
            cx.clip();
            cx.translate(0, offset);
            cx.textBaseline = "middle";
            trades.forEach((t, i) => {
              const y = i * row + row / 2;
              const block = t.size >= BLOCK;
              const color = t.side > 0 ? colors.up : colors.down;
              if (block) {
                cx.fillStyle = tints.info;
                cx.beginPath();
                cx.roundRect(0, i * row + 2, width, row - 4, 8);
                cx.fill();
              } else if (i) {
                cx.strokeStyle = grid();
                cx.lineWidth = 1;
                cx.beginPath();
                cx.moveTo(0, i * row);
                cx.lineTo(width, i * row);
                cx.stroke();
              }
              cx.font = "12px system-ui";
              cx.textAlign = "left";
              cx.fillStyle = colors.faint;
              cx.fillText(time(t.t), 8, y);
              cx.fillStyle = color;
              cx.beginPath();
              cx.arc(84, y, 3, 0, Math.PI * 2);
              cx.fill();
              cx.font = "14px system-ui";
              cx.fillText(price(t.price, props.stock), 96, y);
              cx.textAlign = "right";
              cx.font = block ? "600 14px system-ui" : "14px system-ui";
              cx.fillStyle = block ? colors.info : colors.text;
              cx.fillText(compact(t.size), width - 8, y);
              if (block) {
                cx.font = "600 10px system-ui";
                cx.fillText("Block", width - 70, y);
              }
            });
            cx.restore();
          }}
        />
      </If>
    </Block>
  );
}

/** The tape in the terminal: a row of text per trade under its columns'
 * heads, the price in the side's color, blocks marked and their size in the
 * accent. */
function TerminalTape(props: { stock: Stock; trades: Trade[] }) {
  const size: TextStyle = { width: 8 * TERMINAL_COLUMN, textAlign: "right", fontSize: 14, fontVariant: ["tabular-nums"] };
  return (
    <View style={{ marginTop: TERMINAL_ROW }}>
      <View style={{ flexDirection: "row", gap: TERMINAL_GAP }}>
        <Head label="Time" width={8 * TERMINAL_COLUMN} />
        <Head label="Price" flex={1} />
        <Head label="Size" width={8 * TERMINAL_COLUMN} align="right" />
      </View>
      <Each of={props.trades.slice(0, SHOWN)}>
        {(trade) => {
          const block = trade().size >= BLOCK;
          return (
            <View style={{ height: TERMINAL_ROW, flexDirection: "row", gap: TERMINAL_GAP }}>
              <Text style={{ width: 8 * TERMINAL_COLUMN, fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>{time(trade().t)}</Text>
              <Text style={{ flex: 1, fontSize: 14, color: trade().side > 0 ? colors.up : colors.down, fontVariant: ["tabular-nums"] }}>{price(trade().price, props.stock)}</Text>
              <If when={block}>
                <Text style={{ fontSize: 10, fontWeight: "600", color: colors.info }}>Block</Text>
              </If>
              <Text style={[size, { fontWeight: block ? "600" : "400", color: block ? colors.info : colors.text }]}>{compact(trade().size)}</Text>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

/** One bucket: sold to the left of the middle, bought to the right. */
function FlowRow(props: { label: string; note: string; buy: () => number; sell: () => number; max: () => number }) {
  return (
    <View style={{ gap: terminal ? 0 : 4 }}>
      <View style={{ flexDirection: "row", alignItems: "baseline", gap: terminal ? TERMINAL_COLUMN : 8 }}>
        <Text style={{ flex: 1, fontSize: 13, color: colors.text }}>
          {props.label}
          <Text style={{ fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}> {props.note}</Text>
        </Text>
        <Text style={{ fontSize: 12, fontVariant: ["tabular-nums"], color: colors.down }}>{compact(props.sell())}</Text>
        <Text style={{ fontSize: 12, fontVariant: ["tabular-nums"], color: colors.faint }}>/</Text>
        <Text style={{ fontSize: 12, fontVariant: ["tabular-nums"], color: colors.up }}>{compact(props.buy())}</Text>
      </View>
      <If when={!terminal}>
        <View style={{ flexDirection: "row", alignItems: "center" }}>
          <View style={{ flex: 1 }}>
            <SpringBar share={() => props.sell() / props.max()} color={colors.down} from="right" height={10} radius={3} />
          </View>
          <View style={{ width: 2, height: 18, marginHorizontal: 2, borderRadius: 1, backgroundColor: colors.border }} />
          <View style={{ flex: 1 }}>
            <SpringBar share={() => props.buy() / props.max()} color={colors.up} height={10} radius={3} />
          </View>
        </View>
      </If>
    </View>
  );
}

/** Bought vs sold volume by order size: who is moving the price. */
export function Flow(props: { market: Market; grow?: boolean }) {
  const flow = () => props.market.flow();
  const max = () => Math.max(1, ...flow().buy, ...flow().sell);
  const net = () => flow().buy.reduce((s, v) => s + v, 0) - flow().sell.reduce((s, v) => s + v, 0);
  const big = () => flow().buy[2] + flow().buy[3] - flow().sell[2] - flow().sell[3];
  return (
    <Block title="Trade flow" note="sold and bought, by order size" grow={props.grow}>
      <Text style={{ fontSize: 22, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>
        {net() >= 0 ? "+" : ""}
        {compact(net())}
        <Text style={{ fontSize: 13, fontWeight: "400", fontVariant: ["tabular-nums"], color: big() >= 0 ? colors.up : colors.down }}>
          {" "}
          net · {big() >= 0 ? "+" : ""}
          {compact(big())} large
        </Text>
      </Text>
      <View style={{ flexGrow: 1, justifyContent: "space-between", gap: terminal ? 0 : 10 }}>
        <Each of={buckets}>
          {(b, i) => <FlowRow label={b().label} note={b().note} buy={() => flow().buy[i()]} sell={() => flow().sell[i()]} max={max} />}
        </Each>
      </View>
    </Block>
  );
}
