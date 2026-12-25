import { Canvas, cleanup, computed, effect, Scroll, signal, Text, type TextStyle, untracked, View } from "nsh";
import { createAnimatedValue } from "nsh";
import { Dialog, NavPage } from "nsh/base";
import { safeAreaInsets } from "nsh";
import { Icon } from "../../icons";
import { backdrop, Button, colors, finish, header, hovered, PageHeader, Press, radius, Sheet, Stat, TERMINAL_COLUMN, TERMINAL_GAP, TERMINAL_ROW, terminal } from "../../ui";
import { Depth, OrderBook } from "./Book";
import { Chart } from "./Chart";
import { compact, type Market, percent, price, sectors, type Stock, signed, time, toneOf } from "./market";
import { Block, Head, LiveDot } from "./parts";
import { Flow, Tape } from "./Tape";
import { createBanner, type Side, Ticket } from "./Ticket";

/**
 * Where the last price sits in the day, in one line: the low–high span
 * filled, the previous close marked, the last price a knob that springs
 * natively.
 */
function DayRange(props: { stock: Stock }) {
  const q = () => props.stock.quote();
  const x = createAnimatedValue(0);
  let width = 0;
  const span = () => {
    const lo = Math.min(q().low, q().prevClose), hi = Math.max(q().high, q().prevClose);
    return { lo, hi: hi > lo ? hi : lo + props.stock.tick };
  };
  const at = (v: number) => (v - span().lo) / (span().hi - span().lo);
  let placed = false;
  const place = () => {
    if (!width) return;
    const to = at(q().last) * width;
    if (placed) x.spring(to, { stiffness: 220, damping: 24 });
    else x.set(to);
    placed = true;
  };
  effect(() => {
    q();
    untracked(place);
  });
  const p = (v: number) => price(v, props.stock);
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
      <Text style={{ fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>L {p(q().low)}</Text>
      <View
        onLayout={({ bounds }) => {
          width = bounds.size.width;
          place();
        }}
        accessibilityLabel={`Day range ${p(q().low)} to ${p(q().high)}`}
        style={{ flex: 1, height: 16, justifyContent: "center" }}
      >
        <View style={{ height: 4, borderRadius: 2, backgroundColor: colors.track }} />
        <View
          style={{
            position: "absolute",
            left: `${at(q().low) * 100}%`,
            width: `${(at(q().high) - at(q().low)) * 100}%`,
            height: 4,
            borderRadius: 2,
            backgroundColor: colors.fieldBorder,
          }}
        />
        <View style={{ position: "absolute", left: `${at(q().prevClose) * 100}%`, width: 2, height: 12, marginLeft: -1, borderRadius: 1, backgroundColor: colors.muted }} />
        <View
          style={{
            position: "absolute",
            left: -7,
            width: 14,
            height: 14,
            borderRadius: 7,
            borderWidth: 3,
            borderColor: colors.background,
            backgroundColor: toneOf(q().last - q().prevClose),
            translate: [x, 0],
          }}
        />
      </View>
      <Text style={{ fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>H {p(q().high)}</Text>
    </View>
  );
}

/** The quote: a big figure that flashes, a direction arrow that turns
 * natively, the day's range and figures. */
function Quote(props: { market: Market; stock: Stock; code?: boolean; onTrade?: (side: Side) => void }) {
  const q = () => props.stock.quote();
  const change = () => q().last - q().prevClose;
  // Price, arrow and change all follow the day's direction; the arrow
  // turns over natively when it flips.
  let down = change() < 0;
  const turn = createAnimatedValue(down ? 1 : 0);
  effect(() => {
    if (change() < 0 === down) return;
    down = !down;
    turn.spring(down ? 1 : 0, { stiffness: 300, damping: 18 });
  });
  const p = (v: number) => price(v, props.stock);
  const year = computed(() => {
    let lo = Infinity, hi = -Infinity;
    for (const d of props.stock.days) {
      lo = Math.min(lo, d.l);
      hi = Math.max(hi, d.h);
    }
    return { lo, hi };
  });
  const sector = sectors.find((s) => s.id === props.stock.sector)!.label;
  // Four figures to a row; two in the terminal, where each takes one row.
  const width = terminal ? "50%" : "25%";
  const more = signal(terminal);
  return (
    <View style={terminal ? { paddingHorizontal: TERMINAL_COLUMN, paddingBottom: TERMINAL_ROW } : { paddingHorizontal: 16, paddingTop: 12, paddingBottom: 14, gap: 10 }}>
      <View style={{ flexDirection: "row", alignItems: "center", gap: terminal ? TERMINAL_GAP : 8 }}>
        <If when={props.code}>
          <Text style={{ fontSize: 22, fontWeight: "600", letterSpacing: -0.3, color: colors.text }}>{props.stock.code}</Text>
        </If>
        <Text style={{ numberOfLines: 1, flex: 1, fontSize: 15, color: colors.muted }}>
          {props.stock.name}
        </Text>
        <Text style={{ fontSize: 13, color: colors.faint }}>{sector}</Text>
        <If when={!terminal}>
          <LiveDot running={() => props.market.running()} size={6} />
        </If>
        <Text style={{ fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>{time(props.market.clock())}</Text>
      </View>
      {/* In a narrow pane the buttons go under the price. */}
      <View style={{ flexDirection: "row", flexWrap: props.onTrade && !terminal ? "wrap" : "nowrap", alignItems: "center", gap: terminal ? TERMINAL_GAP : 6, rowGap: terminal ? undefined : 10 }}>
        <Text style={{ fontSize: 36, fontWeight: "600", letterSpacing: -1, color: toneOf(change()), fontVariant: ["tabular-nums"] }}>{p(q().last)}</Text>
        <If when={!terminal}>
          <View style={{ rotate: turn.interpolate({ inputRange: [0, 1], outputRange: ["0deg", "180deg"] }) }}>
            <Icon name="arrow-up" size={20} tint={toneOf(change())} />
          </View>
        </If>
        <View style={terminal ? { flex: 1, flexDirection: "row", justifyContent: "flex-end", gap: TERMINAL_GAP } : props.onTrade ? { flex: 1, minWidth: 84, marginLeft: 6, gap: 1 } : { flex: 1, alignItems: "flex-end", gap: 1 }}>
          <Text style={{ fontSize: 15, fontWeight: "600", fontVariant: ["tabular-nums"], color: toneOf(change()) }}>{signed(percent(q()))}%</Text>
          <Text style={{ fontSize: 12, fontVariant: ["tabular-nums"], color: toneOf(change()) }}>{signed(change(), props.stock.tick < 0.01 ? 3 : 2)} today</Text>
        </View>
        <If when={props.onTrade}>
          <View style={{ flexDirection: "row", gap: 8 }}>
            <View style={{ width: 96 }}>
              <Button label="Sell" variant="secondary" onPress={() => props.onTrade!("sell")} />
            </View>
            <View style={{ width: 96 }}>
              <Button label="Buy" onPress={() => props.onTrade!("buy")} />
            </View>
          </View>
        </If>
      </View>
      <If when={!terminal}>
        <DayRange stock={props.stock} />
      </If>
      <View style={{ flexDirection: "row", alignItems: "flex-start", marginTop: terminal ? TERMINAL_ROW : 0 }}>
        <View style={{ flex: 1, flexDirection: "row", flexWrap: "wrap" }}>
          <Stat width={width} label="Open" value={p(q().open)} />
          <Stat width={width} label="Prev close" value={p(q().prevClose)} />
          <Stat width={width} label="Avg price" value={p(q().turnover / (q().volume || 1))} />
          <Stat width={width} label="Amplitude" value={`${(((q().high - q().low) / q().prevClose) * 100).toFixed(2)}%`} />
          <If when={more()}>
            <Stat width={width} label="Volume" value={compact(q().volume)} />
            <Stat width={width} label="Turnover" value={compact(q().turnover)} />
            <Stat width={width} label="120d high" value={p(year().hi)} />
            <Stat width={width} label="120d low" value={p(year().lo)} />
          </If>
        </View>
        <If when={!terminal}>
          <Press
            onPress={() => more.set(!more())}
            role="button"
            accessibilityLabel={more() ? "Fewer figures" : "More figures"}
            hitSlop={8}
            style={{ width: 28, height: 28, marginTop: 6, borderRadius: radius.control, borderCurve: "continuous", alignItems: "center", justifyContent: "center" }}
            hoverStyle={hovered()}
          >
            <Icon name={more() ? "chevron-up" : "chevron-down"} size={16} tint={colors.muted} />
          </Press>
        </If>
      </View>
    </View>
  );
}

const horizons = [5, 20, 60, 120];

/**
 * Ranges over 5 to 120 days as dumbbells (low → high), the last price a
 * line across them and the previous close dashed. The lows and the highs are
 * columns on either side, so no line crosses a figure.
 */
function Ranges(props: { market: Market; stock: Stock }) {
  const rows = computed(() => {
    props.market.pulse();
    const q = untracked(() => props.stock.quote());
    return horizons.map((n) => {
      let lo = q.low, hi = q.high;
      for (const d of props.stock.days.slice(-n)) {
        lo = Math.min(lo, d.l);
        hi = Math.max(hi, d.h);
      }
      return { n, lo, hi };
    });
  });
  // The terminal's table: today's range first, then the horizons'.
  if (terminal) {
    const table = computed(() => {
      const q = untracked(() => props.stock.quote());
      return [{ label: "Today", lo: q.low, hi: q.high }, ...rows().map((row) => ({ label: `${row.n}d`, lo: row.lo, hi: row.hi }))];
    });
    const column: TextStyle = { width: 10 * TERMINAL_COLUMN, textAlign: "right", fontSize: 13, fontVariant: ["tabular-nums"] };
    return (
      <Block title="Ranges" note={`low → high · last ${price(props.stock.quote().last, props.stock)}`}>
        <View style={{ flexDirection: "row", gap: TERMINAL_GAP }}>
          <Head label="Days" width={5 * TERMINAL_COLUMN} />
          <Head label="Low" width={10 * TERMINAL_COLUMN} align="right" />
          <Head label="High" width={10 * TERMINAL_COLUMN} align="right" />
        </View>
        <Each of={table()}>
          {(row) => (
            <View style={{ height: TERMINAL_ROW, flexDirection: "row", gap: TERMINAL_GAP }}>
              <Text style={{ width: 5 * TERMINAL_COLUMN, fontSize: 13, color: colors.muted }}>{row().label}</Text>
              <Text style={[column, { color: colors.down }]}>{price(row().lo, props.stock)}</Text>
              <Text style={[column, { color: colors.up }]}>{price(row().hi, props.stock)}</Text>
            </View>
          )}
        </Each>
      </Block>
    );
  }
  return (
    <Block title="Ranges" note="low → high · each second">
      <Canvas
        style={{ height: horizons.length * 28 + 18 }}
        accessibilityLabel="Price ranges"
        draw={(cx, { width }) => {
          const r = rows();
          const q = untracked(() => props.stock.quote());
          const lo = Math.min(...r.map((x) => x.lo)), hi = Math.max(...r.map((x) => x.hi));
          cx.font = "11px system-ui";
          const wide = (figures: number[]) => Math.max(...figures.map((v) => cx.measureText(price(v, props.stock)).width));
          // Past the days, the low's column and the dot's radius; short of the high's column.
          const lows = 32 + wide(r.map((x) => x.lo));
          const left = lows + 14, right = wide(r.map((x) => x.hi)) + 14;
          const X = (v: number) => left + ((v - lo) / (hi - lo || 1)) * (width - left - right);
          cx.textBaseline = "middle";
          r.forEach((row, i) => {
            const y = 14 + i * 28;
            cx.fillStyle = colors.muted;
            cx.textAlign = "left";
            cx.fillText(`${row.n}d`, 0, y);
            cx.strokeStyle = colors.border;
            cx.lineWidth = 3;
            cx.lineCap = "round";
            cx.beginPath();
            cx.moveTo(X(row.lo), y);
            cx.lineTo(X(row.hi), y);
            cx.stroke();
            for (const [v, c] of [[row.lo, colors.down], [row.hi, colors.up]] as const) {
              cx.fillStyle = c;
              cx.beginPath();
              cx.arc(X(v), y, 4.5, 0, Math.PI * 2);
              cx.fill();
            }
            cx.fillStyle = colors.faint;
            cx.textAlign = "right";
            cx.fillText(price(row.lo, props.stock), lows, y);
            cx.fillText(price(row.hi, props.stock), width, y);
          });
          const bottom = horizons.length * 28;
          cx.strokeStyle = colors.faint;
          cx.lineWidth = 1;
          cx.setLineDash([3, 4]);
          cx.beginPath();
          cx.moveTo(X(q.prevClose), 0);
          cx.lineTo(X(q.prevClose), bottom);
          cx.stroke();
          cx.setLineDash([]);
          cx.strokeStyle = colors.accent;
          cx.lineWidth = 2;
          cx.beginPath();
          cx.moveTo(X(q.last), 0);
          cx.lineTo(X(q.last), bottom);
          cx.stroke();
          cx.fillStyle = colors.accent;
          cx.textAlign = "center";
          // No figure: drawn once a second, it would disagree with the live price above.
          cx.fillText("last", Math.max(12, Math.min(width - 12, X(q.last))), bottom + 10);
        }}
      />
    </Block>
  );
}

/** A stock, pushed: its view under a header. */
export function Detail(props: { market: Market; stock: Stock }) {
  return (
    <NavPage
      title={props.stock.code}
      {...header}
      header={<PageHeader title={props.stock.code} />}
    >
      <StockView market={props.market} stock={props.stock} />
    </NavPage>
  );
}

/**
 * A stock: quote and chart on the first screen, then the book, depth, the
 * tape, the flow and the ranges, all live. Buy / Sell at the bottom open
 * the order ticket in a sheet. `wide` (the desktop layout, beside the
 * watchlist) heads it with the code,
 * draws the chart taller and, while `split` holds, puts the book, the
 * tape, depth and flow in a column right of the quote, chart and ranges;
 * while `pair` holds, the ranges over the depth and the book share a row.
 */
export function StockView(props: { market: Market; stock: Stock; wide?: boolean; split?: () => boolean; pair?: () => boolean }) {
  props.market.focus(props.stock);
  cleanup(() => props.market.focus(null));
  const side = signal<Side>("buy");
  const ticket = signal(false);
  const banner = createBanner();
  const insets = safeAreaInsets();
  const trade = (s: Side) => {
    side.set(s);
    ticket.set(true);
  };
  const stats = () => props.market.stats();
  const footer = (
    <Text
      style={{
        paddingHorizontal: terminal ? TERMINAL_COLUMN : 16,
        paddingTop: terminal ? 0 : 8,
        // Room for the trade bar over the content (a terminal's is below it).
        paddingBottom: terminal ? 0 : props.wide ? 16 : 96 + insets().bottom,
        fontSize: 12,
        color: colors.faint,
        fontVariant: ["tabular-nums"],
      }}
    >
      simulated · {stats().ms.toFixed(2)} ms JS/tick · {stats().updates} quotes/s
    </Text>
  );
  const split = () => props.split?.() ?? false;
  const pair = () => props.pair?.() ?? false;
  const ticketView = (
    <Ticket
      open={ticket}
      stock={props.stock}
      side={side}
      onSide={(s) => side.set(s)}
      onPlaced={(title, detail, s) => {
        ticket.set(false);
        banner.show(title, detail, s);
      }}
    />
  );
  return (
    <View style={{ flex: 1, backgroundColor: colors.background }}>
      <If
        when={props.wide}
        else={
          <Scroll style={{ flex: 1 }}>
            <Quote market={props.market} stock={props.stock} />
            <If when={!terminal}>
              <Block>
                <Chart stock={props.stock} running={() => props.market.running()} />
              </Block>
            </If>
            <OrderBook market={props.market} stock={props.stock} />
            <Tape market={props.market} stock={props.stock} />
            <Depth market={props.market} stock={props.stock} />
            <Flow market={props.market} />
            <Ranges market={props.market} stock={props.stock} />
            {footer}
          </Scroll>
        }
      >
        <Scroll style={{ flex: 1 }}>
          <View style={{ flexDirection: split() ? "row" : "column", alignItems: split() ? "flex-start" : "stretch" }}>
            <View style={{ flex: split() ? 1 : undefined, minWidth: 0 }}>
              <Quote market={props.market} stock={props.stock} code onTrade={terminal ? undefined : trade} />
              <If when={!terminal}>
                <Block>
                  <Chart stock={props.stock} running={() => props.market.running()} height={340} />
                </Block>
              </If>
              <If when={!pair()}>
                <Ranges market={props.market} stock={props.stock} />
              </If>
            </View>
            <View style={{ width: split() ? 380 : undefined, borderLeftWidth: split() ? 1 : 0, borderLeftColor: colors.line }}>
              <If
                when={pair()}
                else={
                  <>
                    {/* Beside the quote it starts under the title bar's line. */}
                    <OrderBook market={props.market} stock={props.stock} first={split()} />
                    <Tape market={props.market} stock={props.stock} />
                    <Depth market={props.market} stock={props.stock} />
                  </>
                }
              >
                <View style={{ flexDirection: "row" }}>
                  <View style={{ flex: 1, minWidth: 0 }}>
                    <Ranges market={props.market} stock={props.stock} />
                    <Depth market={props.market} stock={props.stock} />
                  </View>
                  <View style={{ flex: 1, minWidth: 0, borderLeftWidth: 1, borderLeftColor: colors.line }}>
                    <OrderBook market={props.market} stock={props.stock} />
                  </View>
                </View>
                <Tape market={props.market} stock={props.stock} />
              </If>
              <Flow market={props.market} />
            </View>
          </View>
          {/* Beside the watchlist, a terminal shows the figures once, under the watchlist's own line. */}
          <If when={!terminal}>{footer}</If>
        </Scroll>
      </If>
      {/* The trade bar, over the content; below it in a terminal, which
          draws nothing through it. */}
      <If when={terminal || !props.wide}>
        <View
          style={{
            position: terminal ? "relative" : "absolute",
            left: 0,
            right: 0,
            bottom: 0,
            flexDirection: "row",
            alignItems: "center",
            gap: terminal ? TERMINAL_GAP : 10,
            paddingHorizontal: terminal ? TERMINAL_COLUMN : 16,
            // The terminal's rule is a row of its own: the rest of it is padding.
            paddingTop: terminal ? TERMINAL_ROW - 1 : 10,
            paddingBottom: terminal ? 0 : 10 + insets().bottom,
            // Glass: the page shows through, blurred, as it scrolls under
            // (the terminal, which blurs nothing, hides it).
            ...(terminal ? { backgroundColor: colors.background } : finish.glass),
            borderTopWidth: 1,
            borderTopColor: terminal ? colors.line : finish.glass.borderColor,
          }}
        >
          <View style={terminal ? { flexDirection: "row", gap: TERMINAL_GAP } : { width: 92, gap: 1 }}>
            <Text style={{ fontSize: 15, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>{price(props.stock.quote().last, props.stock)}</Text>
            <Text style={{ fontSize: 12, fontVariant: ["tabular-nums"], color: toneOf(percent(props.stock.quote())) }}>{signed(percent(props.stock.quote()))}%</Text>
          </View>
          <View style={{ flex: 1 }}>
            <Button label="Sell" variant="secondary" onPress={() => trade("sell")} />
          </View>
          <View style={{ flex: 1 }}>
            <Button label="Buy" onPress={() => trade("buy")} />
          </View>
        </View>
      </If>
      {banner.view}
      {/* The ticket: a bottom sheet on phones, a dialog card in the middle
          of the window on desktops (Escape or a click outside closes it). */}
      <If
        when={props.wide}
        else={
          <Sheet open={ticket()} onClose={() => ticket.set(false)}>
            {ticketView}
          </Sheet>
        }
      >
        <Dialog
          open={ticket()}
          animation="fade"
          onOpenChange={({ open }) => ticket.set(open)}
          backdropStyle={backdrop()}
          style={{
            alignSelf: "center",
            marginVertical: "auto",
            width: 400,
            // The terminal's content starts one Cell inside the border.
            ...(terminal ? { paddingVertical: TERMINAL_ROW - 1, paddingHorizontal: 2 * TERMINAL_COLUMN - 1 } : { padding: 20 }),
            borderRadius: 12,
            borderCurve: "continuous",
            borderWidth: 1,
            backgroundColor: colors.surface,
            ...finish.menu,
          }}
        >
          {ticketView}
        </Dialog>
      </If>
    </View>
  );
}
