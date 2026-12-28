import { Canvas, cleanup, computed, effect, Scroll, signal, Text, type TextStyle, untracked, View } from "nsh";
import { createAnimatedValue } from "nsh";
import { Dialog, NavPage } from "nsh/base";
import { safeAreaInsets } from "nsh";
import { toast } from "../../toast";
import { backdrop, Button, colors, finish, header, PageHeader, Sheet, TERMINAL_COLUMN, TERMINAL_GAP, TERMINAL_ROW, terminal } from "../../ui";
import type { Account, Side } from "./account";
import { Depth, OrderBook } from "./Book";
import { Chart } from "./Chart";
import { compact, grouped, type Market, percent, percentTone, price, sectors, type Stock, signed, time, toneOf } from "./market";
import { Block, Cells, Delta, Head, LiveDot, Mark, sharesOf, usd, usdSigned } from "./parts";
import { Flow, Tape } from "./Tape";
import { Ticket } from "./Ticket";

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
            borderColor: colors.surface,
            backgroundColor: toneOf(q().last - q().prevClose),
            translate: [x, 0],
          }}
        />
      </View>
      <Text style={{ fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>H {p(q().high)}</Text>
    </View>
  );
}

/** Who trades and at what price: the mark, the name, a big figure and the
 * day's change; `onTrade` puts Sell and Buy at the end. */
function Quote(props: { market: Market; stock: Stock; code?: boolean; onTrade?: (side: Side) => void }) {
  const q = () => props.stock.quote();
  const change = () => q().last - q().prevClose;
  const figure = () => price(q().last, props.stock).split(".");
  const sector = sectors.find((s) => s.id === props.stock.sector)!.label;
  const moved = () => `${signed(change(), props.stock.tick < 0.01 ? 3 : 2)} today`;
  if (terminal) {
    return (
      <View style={{ paddingHorizontal: TERMINAL_COLUMN, paddingBottom: TERMINAL_ROW }}>
        <View style={{ flexDirection: "row", gap: TERMINAL_GAP }}>
          <If when={props.code}>
            <Text style={{ fontWeight: "600", color: colors.text }}>{props.stock.code}</Text>
          </If>
          <Text style={{ numberOfLines: 1, flex: 1, color: colors.muted }}>{props.stock.name}</Text>
          <Text style={{ color: colors.faint }}>{sector}</Text>
          <Text style={{ color: colors.muted }}>{time(props.market.clock())}</Text>
        </View>
        <View style={{ flexDirection: "row", gap: TERMINAL_GAP }}>
          <Text style={{ fontWeight: "600", color: toneOf(change()) }}>{price(q().last, props.stock)}</Text>
          <View style={{ flex: 1 }} />
          <Delta value={percent(q())} />
          <Text style={{ color: toneOf(change()) }}>{moved()}</Text>
        </View>
        <View style={{ marginTop: TERMINAL_ROW }}>
          <Cells columns={2} cells={dayFigures(props.stock)} />
        </View>
      </View>
    );
  }
  return (
    <View style={{ gap: 14, paddingHorizontal: 2 }}>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 11 }}>
        <Mark stock={props.stock} size={38} />
        <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
          <Text role="header" style={{ numberOfLines: 1, fontSize: 17, fontWeight: "600", letterSpacing: -0.2, color: colors.text }}>{props.code ? props.stock.code : props.stock.name}</Text>
          <Text style={{ numberOfLines: 1, fontSize: 13, color: colors.muted }}>{props.code ? `${props.stock.name}, ${sector.toLowerCase()}` : sector}</Text>
        </View>
        <LiveDot running={() => props.market.running()} size={6} />
        <Text style={{ marginStart: -4, fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>{time(props.market.clock())}</Text>
      </View>
      {/* In a narrow pane the buttons go under the price. */}
      <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", columnGap: 12, rowGap: 12 }}>
        <Text style={{ fontSize: 40, lineHeight: 44, fontWeight: "600", letterSpacing: -1.2, color: colors.text, fontVariant: ["tabular-nums"] }}>
          {figure()[0]}
          <Text style={{ fontWeight: "600", color: colors.faint, fontVariant: ["tabular-nums"] }}>.{figure()[1]}</Text>
        </Text>
        <Delta value={percent(q())} />
        <Text style={{ flex: 1, minWidth: 84, fontSize: 13, fontWeight: "500", fontVariant: ["tabular-nums"], color: toneOf(change()) }}>{moved()}</Text>
        <If when={props.onTrade}>
          <View style={{ flexDirection: "row", gap: 8 }}>
            <View style={{ width: 88 }}>
              <Button label="Sell" variant="secondary" onPress={() => props.onTrade!("sell")} />
            </View>
            <View style={{ width: 88 }}>
              <Button label="Buy" onPress={() => props.onTrade!("buy")} />
            </View>
          </View>
        </If>
      </View>
    </View>
  );
}

/** The day's figures and the last 120 days' ends. */
function dayFigures(stock: Stock) {
  const q = () => stock.quote();
  const p = (v: number) => price(v, stock);
  let lo = Infinity, hi = -Infinity;
  for (const d of stock.days) {
    lo = Math.min(lo, d.l);
    hi = Math.max(hi, d.h);
  }
  return [
    { label: "Open", value: () => p(q().open) },
    { label: "Prev close", value: () => p(q().prevClose) },
    { label: "Avg price", value: () => p(q().turnover / (q().volume || 1)) },
    { label: "Amplitude", value: () => `${(((q().high - q().low) / q().prevClose) * 100).toFixed(2)}%` },
    { label: "Volume", value: () => compact(q().volume) },
    { label: "Turnover", value: () => compact(q().turnover) },
    { label: "120d high", value: () => p(Math.max(hi, q().high)) },
    { label: "120d low", value: () => p(Math.min(lo, q().low)) },
  ];
}

/** What the account holds of the stock; nothing while it holds none. */
function Holding(props: { account: Account; stock: Stock }) {
  const held = () => props.account.positions().find((p) => p.stock === props.stock);
  // Kept while the section leaves, so its figures have something to read.
  const shares = () => held()?.shares ?? 0;
  const cost = () => held()?.cost ?? 0;
  const value = () => shares() * props.account.last(props.stock);
  const gain = () => value() - shares() * cost();
  return (
    <If when={held()}>
      <Block title="Your position" note={`${((value() / props.account.value()) * 100).toFixed(1)}% of the portfolio`} flush>
        <Cells
          columns={terminal ? 2 : 4}
          cells={[
            { label: "Shares", value: () => sharesOf(shares()) },
            { label: "Avg cost", value: () => price(cost(), props.stock) },
            { label: "Value", value: () => usd(value(), 0) },
            { label: "Gain", value: () => usdSigned(gain(), 0), tone: () => toneOf(gain()) },
          ]}
        />
      </Block>
    </If>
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
    <Block title="Ranges" note="lows and highs, the last price across them">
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
          cx.strokeStyle = colors.text;
          cx.lineWidth = 1.5;
          cx.beginPath();
          cx.moveTo(X(q.last), 0);
          cx.lineTo(X(q.last), bottom);
          cx.stroke();
          cx.fillStyle = colors.text;
          cx.textAlign = "center";
          // No figure: drawn once a second, it would disagree with the live price above.
          const at = Math.max(12, Math.min(width - 12, X(q.last)));
          cx.fillText("last", at, bottom + 10);
          const before = Math.max(28, Math.min(width - 28, X(q.prevClose)));
          if (Math.abs(before - at) > 44) {
            cx.fillStyle = colors.faint;
            cx.fillText("prev close", before, bottom + 10);
          }
        }}
      />
    </Block>
  );
}

/** A stock, pushed: its view under a header. */
export function Detail(props: { market: Market; account: Account; stock: Stock }) {
  return (
    <NavPage
      title={props.stock.code}
      {...header}
      header={<PageHeader title={props.stock.code} />}
    >
      <StockView market={props.market} account={props.account} stock={props.stock} />
    </NavPage>
  );
}

/**
 * A stock: quote and chart on the first screen, then what the account holds
 * of it, the book, depth, the tape, the flow and the ranges, all live. Buy / Sell at the bottom open
 * the order ticket in a sheet. `wide` (the desktop layout, beside the
 * watchlist) heads it with the code,
 * draws the chart taller and, while `split` holds, puts the book, the
 * tape and depth in a column right of the quote, chart, ranges and flow;
 * while `pair` holds, those sections make two columns under the chart.
 * Columns side by side end together: a section of the shorter one grows.
 */
export function StockView(props: { market: Market; account: Account; stock: Stock; wide?: boolean; split?: () => boolean; pair?: () => boolean }) {
  props.market.focus(props.stock);
  cleanup(() => props.market.focus(null));
  const side = signal<Side>("buy");
  const ticket = signal(false);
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
        paddingBottom: terminal ? 0 : props.wide ? 20 : 96 + insets().bottom,
        fontSize: 12,
        color: colors.faint,
        fontVariant: ["tabular-nums"],
      }}
    >
      Simulated prices. A tick takes {stats().ms.toFixed(2)} ms of JS; {stats().updates} quotes a second.
    </Text>
  );
  const split = () => props.split?.() ?? false;
  const pair = () => props.pair?.() ?? false;
  /** Between the sections: none in the terminal, whose hairlines part them. */
  const gap = terminal ? 0 : 14;
  /** The chart over the day's range and figures; the terminal draws none. */
  const chart = (height?: number) =>
    terminal ? null : (
      <Chart stock={props.stock} running={() => props.market.running()} height={height}>
        <View style={{ paddingHorizontal: 13, paddingBottom: 12 }}>
          <DayRange stock={props.stock} />
        </View>
        <View style={{ borderTopWidth: 1, borderTopColor: colors.line }}>
          <Cells columns={4} cells={dayFigures(props.stock)} />
        </View>
      </Chart>
    );
  const ticketView = (
    <Ticket
      open={ticket}
      account={props.account}
      stock={props.stock}
      side={side}
      onSide={(s) => side.set(s)}
      onPlaced={(o) => {
        ticket.set(false);
        const what = `${sharesOf(o.shares)} ${o.stock.code}`;
        if (o.status === "filled") void toast({ kind: "success", title: `${o.side === "buy" ? "Bought" : "Sold"} ${what}`, description: `Filled at ${price(o.fill, o.stock)}` });
        else void toast({ kind: "info", title: `Order to ${o.side} ${what} placed`, description: `It fills when the price reaches ${price(o.limit, o.stock)}` });
      }}
    />
  );
  return (
    <View style={{ flex: 1, backgroundColor: colors.background }}>
      <If
        when={props.wide}
        else={
          <Scroll style={{ flex: 1 }}>
            <View style={terminal ? undefined : { paddingHorizontal: 12, paddingTop: 14, gap: 12 }}>
              <Quote market={props.market} stock={props.stock} />
              {chart()}
              <Holding account={props.account} stock={props.stock} />
              <OrderBook market={props.market} stock={props.stock} />
              <Tape market={props.market} stock={props.stock} />
              <Depth market={props.market} stock={props.stock} />
              <Flow market={props.market} />
              <Ranges market={props.market} stock={props.stock} />
            </View>
            {footer}
          </Scroll>
        }
      >
        <Scroll style={{ flex: 1 }}>
          <View style={{ flexDirection: split() ? "row" : "column", ...(terminal ? {} : { paddingHorizontal: 20, paddingTop: 16, gap: 14 }) }}>
            <View style={{ flex: split() ? 1 : undefined, minWidth: 0, gap }}>
              <Quote market={props.market} stock={props.stock} code onTrade={terminal ? undefined : trade} />
              {chart(340)}
              <Holding account={props.account} stock={props.stock} />
              <If when={!pair()}>
                <Ranges market={props.market} stock={props.stock} />
              </If>
              <If when={split()}>
                <Flow market={props.market} grow />
              </If>
            </View>
            <View style={{ width: split() ? 360 : undefined, gap }}>
              <If
                when={pair()}
                else={
                  <>
                    {/* Beside the quote it starts under the title bar's line. */}
                    <OrderBook market={props.market} stock={props.stock} first={split()} />
                    <Tape market={props.market} stock={props.stock} grow={split()} />
                    <Depth market={props.market} stock={props.stock} />
                  </>
                }
              >
                <View style={{ flexDirection: "row", gap }}>
                  <View style={{ flex: 1, minWidth: 0, gap }}>
                    <Depth market={props.market} stock={props.stock} grow />
                    <Ranges market={props.market} stock={props.stock} />
                    <Flow market={props.market} />
                  </View>
                  <View style={{ flex: 1, minWidth: 0, gap }}>
                    <OrderBook market={props.market} stock={props.stock} />
                    <Tape market={props.market} stock={props.stock} grow />
                  </View>
                </View>
              </If>
              <If when={!split() && !pair()}>
                <Flow market={props.market} />
              </If>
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
            <Text style={{ fontSize: 12, fontVariant: ["tabular-nums"], color: percentTone(percent(props.stock.quote())) }}>{signed(percent(props.stock.quote()))}%</Text>
          </View>
          <View style={{ flex: 1 }}>
            <Button label="Sell" variant="secondary" onPress={() => trade("sell")} />
          </View>
          <View style={{ flex: 1 }}>
            <Button label="Buy" onPress={() => trade("buy")} />
          </View>
        </View>
      </If>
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
