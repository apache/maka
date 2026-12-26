import { cleanup, computed, effect, Scroll, signal, Text, untracked, View, windowSize } from "nsh";
import { createAnimatedValue, LayoutAnimation } from "nsh";
import { Icon } from "../icons";
import { nav } from "../nav";
import { colors, desktop, focusRing, motion, paneWidth, radius, Segmented, TERMINAL_COLUMN, TERMINAL_GAP, TERMINAL_ROW, terminal } from "../ui";
import { toast } from "../toast";
import { type Account, createAccount } from "./stocks/account";
import { Detail, StockView } from "./stocks/Detail";
import { createMarket, grouped, INDEX_BASE, ISSUES, type Market, percent, percentTone, price, type Stock, sectors, signed, time } from "./stocks/market";
import { alpha, Mark, sharesOf, SpringBar } from "./stocks/parts";
import { AccountCard, PortfolioPage, PortfolioView } from "./stocks/Portfolio";
import { Sparkline } from "./stocks/Sparkline";

type Filter = "all" | "gainers" | "losers" | "active";

/** Expanding and collapsing, reordering rows: one native layout animation. */
const relayout = {
  duration: 380,
  update: { type: "spring", springDamping: 0.84 },
  create: { type: "easeInEaseOut", property: "opacity" },
  delete: { type: "easeInEaseOut", property: "opacity" },
} as const;

/** A stock's details, pushed. */
const open = (market: Market, account: Account, stock: Stock) => nav.push({ name: "page", page: () => <Detail market={market} account={account} stock={stock} /> });

/** A sector's mean change as a bar diverging from the middle. */
function SectorBar(props: { label: string; change: () => number; scale: () => number }) {
  const share = () => Math.min(1, Math.abs(props.change()) / props.scale());
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 10, height: terminal ? TERMINAL_ROW : 22 }}>
      <Text style={{ numberOfLines: 1, width: terminal ? 96 : 84, fontSize: 13, color: colors.muted }}>
        {props.label}
      </Text>
      <If when={!terminal} else={<View style={{ flex: 1 }} />}>
        <View style={{ flex: 1, flexDirection: "row", alignItems: "center" }}>
          <View style={{ flex: 1 }}>
            <SpringBar share={() => (props.change() < 0 ? share() : 0)} color={colors.down} from="right" height={8} radius={2} />
          </View>
          <View style={{ width: 1, height: 14, backgroundColor: colors.border }} />
          <View style={{ flex: 1 }}>
            <SpringBar share={() => (props.change() > 0 ? share() : 0)} color={colors.up} height={8} radius={2} />
          </View>
        </View>
      </If>
      <Text style={{ width: 56, textAlign: "right", fontSize: 12, fontVariant: ["tabular-nums"], color: percentTone(props.change()) }}>{signed(props.change())}%</Text>
    </View>
  );
}

/** Advancers vs decliners across the composite and the sectors' moves:
 * what the strip opens to. */
function Breadth(props: { market: Market }) {
  const b = () => props.market.breadth();
  const means = computed(() => {
    props.market.pulse();
    return untracked(() =>
      sectors.map((s) => {
        const members = props.market.stocks.filter((m) => m.sector === s.id);
        return members.reduce((sum, m) => sum + percent(m.quote()), 0) / members.length;
      }),
    );
  });
  const scale = () => Math.max(0.5, ...means().map(Math.abs)) * 1.1;
  return (
    <View style={terminal ? { paddingHorizontal: TERMINAL_COLUMN, paddingBottom: TERMINAL_ROW, gap: TERMINAL_ROW } : { paddingHorizontal: 16, paddingBottom: 14, gap: 10 }}>
      <View style={{ gap: terminal ? 0 : 6 }}>
        <If when={!terminal}>
          <View style={{ flexDirection: "row", height: 6, borderRadius: 3, overflow: "hidden", gap: 2 }}>
            <View style={{ flex: b().up, backgroundColor: colors.up }} />
            <View style={{ flex: b().flat, backgroundColor: colors.faint }} />
            <View style={{ flex: b().down, backgroundColor: colors.down }} />
          </View>
        </If>
        <View style={{ flexDirection: "row" }}>
          <Text style={{ flex: 1, fontSize: 12, fontVariant: ["tabular-nums"], color: colors.up }}>{b().up} up</Text>
          <Text style={{ fontSize: 12, fontVariant: ["tabular-nums"], color: colors.faint }}>
            {b().flat} flat · {ISSUES} issues
          </Text>
          <Text style={{ flex: 1, textAlign: "right", fontSize: 12, fontVariant: ["tabular-nums"], color: colors.down }}>{b().down} down</Text>
        </View>
      </View>
      <View style={{ gap: terminal ? 0 : 2 }}>
        <Each of={sectors}>{(s, i) => <SectorBar label={s().label} change={() => means()[i()]} scale={scale} />}</Each>
      </View>
    </View>
  );
}

/**
 * The market in one line, on the 16 pt gutters: the composite and its
 * change, the clock. A tap opens breadth and sectors (a layout animation;
 * the chevron turns natively). One row in the terminal.
 */
function MarketStrip(props: { market: Market; clock: boolean }) {
  const opened = signal(false);
  const turn = createAnimatedValue(0);
  const level = () => props.market.composite();
  const change = () => ((level() - INDEX_BASE) / INDEX_BASE) * 100;
  const toggle = () => {
    LayoutAnimation.configureNext(relayout);
    opened.set(!opened());
    turn.spring(opened() ? 1 : 0, motion.settle);
  };
  const height = terminal ? TERMINAL_ROW : 56;
  return (
    <View>
      <View style={{ flexDirection: "row", alignItems: "center", gap: terminal ? TERMINAL_GAP : 12, paddingHorizontal: terminal ? TERMINAL_COLUMN : 16, height }}>
        <View
          onPress={toggle}
          role="button"
          accessibilityLabel={opened() ? "Hide breadth" : "Show breadth"}
          hoverStyle={{ opacity: 0.72 }}
          style={{ flex: 1, flexDirection: "row", alignItems: "center", gap: terminal ? TERMINAL_COLUMN : 8, height, transitionProperty: "opacity", transitionDuration: 120 }}
        >
          <Text style={{ numberOfLines: 1, fontSize: 13, color: colors.muted }}>
            Composite
          </Text>
          <Text style={{ numberOfLines: 1, fontSize: 15, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>
            {grouped(level())}
          </Text>
          <Text style={{ fontSize: 13, fontWeight: "500", color: percentTone(change()), fontVariant: ["tabular-nums"] }}>{signed(change())}%</Text>
          <If when={!terminal}>
            <View style={{ rotate: turn.interpolate({ inputRange: [0, 1], outputRange: ["0deg", "180deg"] }) }}>
              <Icon name="chevron-down" size={12} tint={colors.faint} />
            </View>
          </If>
        </View>
        <If when={props.clock}>
          <Text style={{ fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>{time(props.market.clock())}</Text>
        </If>
      </View>
      <If when={opened()}>
        <Breadth market={props.market} />
      </If>
    </View>
  );
}

/** A watchlist row: the stock's mark, its code and name, today's sparkline,
 * the price and its change, on a flat row. In the desktop layout the row shown
 * beside the list is `active`, and the others light up under the pointer. */
function StockRow(props: { market: Market; stock: Stock; first: boolean; onPress: () => void; wide?: boolean; slim?: boolean; active?: boolean }) {
  const q = () => props.stock.quote();
  const change = () => percent(q());
  return (
    <View
      onPress={props.onPress}
      activeStyle={{ backgroundColor: alpha(colors.text, 0.07) }}
      role="button"
      accessibilityLabel={props.stock.name}
      accessibilityState={props.wide ? { selected: !!props.active } : undefined}
      focusVisibleStyle={focusRing(-3)}
      class={props.wide ? (props.active ? "bg-accent" : "hover:bg-hover") : undefined}
      // Beside the stock, a row is a rounded fill set in from the pane's edges, its text on the 16 pt gutter, a gap keeping it off the next row's.
      style={{ height: props.wide ? 54 : 64, marginVertical: props.wide ? 1 : 0, marginHorizontal: props.wide ? 8 : 0, borderRadius: props.wide ? radius.inset : 0, borderCurve: "continuous", flexDirection: "row", alignItems: "center", gap: 11, paddingHorizontal: props.wide ? 8 : 16 }}
    >
      <If when={!props.first && !props.wide}>
        <View style={{ position: "absolute", top: 0, left: 63, right: 0, height: 1, backgroundColor: colors.line }} />
      </If>
      <If when={!props.slim}>
        <Mark stock={props.stock} size={props.wide ? 32 : 36} />
      </If>
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text style={{ numberOfLines: 1, fontSize: props.wide ? 14 : 16, fontWeight: "600", color: colors.text }}>
          {props.stock.code}
        </Text>
        <Text style={{ numberOfLines: 1, fontSize: props.wide ? 12 : 13, color: colors.muted }}>
          {props.stock.name}
        </Text>
      </View>
      <Sparkline stock={props.stock} />
      <View style={{ width: 70, alignItems: "flex-end", gap: 2 }}>
        <Text style={{ numberOfLines: 1, fontSize: props.wide ? 14 : 16, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>
          {price(q().last, props.stock)}
        </Text>
        <Text style={{ numberOfLines: 1, fontSize: props.wide ? 12 : 13, fontWeight: "500", color: percentTone(change()), fontVariant: ["tabular-nums"] }}>
          {signed(change())}%
        </Text>
      </View>
    </View>
  );
}

/** A watchlist row in the terminal, on one row: code, name, price and
 * change in columns, the prices and changes right-aligned. */
function TerminalStockRow(props: { stock: Stock; onPress: () => void; wide?: boolean; active?: boolean }) {
  const q = () => props.stock.quote();
  const change = () => percent(q());
  return (
    <View
      onPress={props.onPress}
      role="button"
      accessibilityLabel={props.stock.name}
      accessibilityState={props.wide ? { selected: !!props.active } : undefined}
      style={{ height: TERMINAL_ROW, flexDirection: "row", alignItems: "center", gap: TERMINAL_GAP, paddingHorizontal: TERMINAL_COLUMN }}
    >
      <Text style={{ numberOfLines: 1, width: 4 * TERMINAL_COLUMN, fontSize: 16, fontWeight: "600", color: colors.text }}>
        {props.stock.code}
      </Text>
      <Text style={{ numberOfLines: 1, flex: 1, fontSize: 13, color: colors.muted }}>
        {props.stock.name}
      </Text>
      <Text style={{ numberOfLines: 1, width: 9 * TERMINAL_COLUMN, textAlign: "right", fontSize: 16, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>
        {price(q().last, props.stock)}
      </Text>
      <Text style={{ numberOfLines: 1, width: 7 * TERMINAL_COLUMN, textAlign: "right", fontSize: 13, fontWeight: "500", color: percentTone(change()), fontVariant: ["tabular-nums"] }}>
        {signed(change())}%
      </Text>
    </View>
  );
}

/** The watchlist's width beside the stock in the desktop layout. */
const WATCHLIST = 372;
/** Its width in a small window. */
const SLIM = 320;
/** The least a stock or the portfolio keeps beside it: a phone's width. With
 * less, the watchlist is the page and they are pushed over it. */
const DETAIL = 360;
/** The least a terminal's stock keeps beside the watchlist: with less, the
 * watchlist is the page and a stock is pushed over it, as on a phone. */
const TERMINAL_DETAIL = 48 * TERMINAL_COLUMN;

/** A brokerage app: the account over a watchlist, whose quotes change every
 * 50 ms under a one-line market strip; sorted filters re-sort once a second with a layout animation. A
 * stock or the portfolio opens beside the list on desktops, first the
 * portfolio, and is pushed on phones and narrow terminals. Orders placed
 * change the account. Leaving the demo stops the market. */
export function Stocks() {
  const wide = computed(() => desktop() && paneWidth() >= (terminal ? WATCHLIST + TERMINAL_DETAIL : SLIM + DETAIL));
  // A small window's list gives width to the stock beside it, whose header has the clock too.
  const slim = computed(() => wide() && !terminal && paneWidth() < 860);
  const market = createMarket();
  market.start();
  cleanup(() => market.stop());
  const stocks = market.stocks;
  // An order that waited for its price says when it got it: its ticket is long closed.
  const account = createAccount(market, (o) => {
    void toast({ kind: "success", title: `${o.side === "buy" ? "Bought" : "Sold"} ${sharesOf(o.shares)} ${o.stock.code}`, description: `Your limit order filled at ${price(o.fill, o.stock)}` });
  });
  const filter = signal<Filter>("all");
  const ordered = (f: Filter) => {
    const change = (s: Stock) => percent(s.quote());
    if (f === "all") return stocks;
    if (f === "gainers") return stocks.filter((s) => change(s) > 0).sort((a, b) => change(b) - change(a));
    if (f === "losers") return stocks.filter((s) => change(s) < 0).sort((a, b) => change(a) - change(b));
    return [...stocks].sort((a, b) => b.quote().turnover - a.quote().turnover).slice(0, 10);
  };
  const rows = signal<Stock[]>(stocks);
  effect(() => {
    const f = filter();
    market.pulse();
    untracked(() => {
      const next = ordered(f);
      const now = rows();
      if (next.length === now.length && next.every((s, i) => s === now[i])) return;
      LayoutAnimation.configureNext(relayout);
      rows.set(next);
    });
  });
  const counts = computed(() => {
    market.pulse();
    let up = 0, down = 0;
    for (const c of untracked(() => stocks.map((m) => percent(m.quote())))) {
      if (c > 0) up++;
      else if (c < 0) down++;
    }
    return { up, down };
  });
  // Stable options (the segments stay mounted); the counts are getters, so
  // the control tracks the once-a-second counts.
  const options = [
    { value: "all" as const, label: "All", count: stocks.length },
    {
      value: "gainers" as const,
      label: "Gainers",
      get count() {
        return counts().up;
      },
    },
    {
      value: "losers" as const,
      label: "Losers",
      get count() {
        return counts().down;
      },
    },
    { value: "active" as const, label: "Active" },
  ];
  const stats = () => market.stats();
  // Desktop: the stock beside the list; without one, the portfolio.
  const shown = signal<Stock | null>(null);
  const openStock = (stock: Stock) => (wide() ? shown.set(stock) : open(market, account, stock));
  const openPortfolio = () => {
    if (wide()) shown.set(null);
    else nav.push({ name: "page", page: () => <PortfolioPage market={market} account={account} width={() => (desktop() ? paneWidth() : windowSize().width)} onOpen={(stock) => open(market, account, stock)} /> });
  };
  // A phone on its side: the account scrolls with the rows, which have little height left.
  const short = () => !terminal && windowSize().height < 480;
  const card = () => (
    <View style={terminal ? { paddingTop: TERMINAL_ROW } : { paddingHorizontal: wide() ? 8 : 16, paddingTop: wide() ? 8 : 12 }}>
      <AccountCard market={market} account={account} active={wide() && shown() === null} onPress={openPortfolio} />
    </View>
  );
  const watchlist = () => (
    <View style={{ flex: 1, backgroundColor: colors.background }}>
      <If when={!short()}>{card()}</If>
      <MarketStrip market={market} clock={!slim()} />
      <View style={terminal ? { paddingHorizontal: TERMINAL_COLUMN, paddingBottom: TERMINAL_ROW } : { paddingHorizontal: wide() ? 8 : 16, paddingBottom: 6 }}>
        {/* As wide as the rows' fills under it, so the track and the fills share their edges. */}
        <Segmented options={options} value={filter()} onChange={(f) => filter.set(f)} size="small" fill />
      </View>
      <Scroll style={{ flex: 1 }}>
        <If when={short()}>{card()}</If>
        <View>
          <Each of={rows()}>
            {(stock, i) =>
              terminal ? (
                <TerminalStockRow
                  stock={stock()}
                  onPress={() => openStock(stock())}
                  wide={wide()}
                  active={wide() && shown() === stock()}
                />
              ) : (
                <StockRow
                  market={market}
                  stock={stock()}
                  first={i() === 0}
                  onPress={() => openStock(stock())}
                  wide={wide()}
                  slim={slim()}
                  active={wide() && shown() === stock()}
                />
              )
            }
          </Each>
          <If when={!rows().length}>
            <Text style={{ paddingVertical: 32, textAlign: "center", fontSize: 14, color: colors.muted }}>Nothing here right now</Text>
          </If>
        </View>
        <Text style={{ paddingHorizontal: terminal ? TERMINAL_COLUMN : 16, paddingTop: 16, paddingBottom: terminal ? TERMINAL_ROW : 40, fontSize: 12, lineHeight: 17, color: colors.faint, fontVariant: ["tabular-nums"] }}>
          Fictional companies, simulated prices. A tick every 50 ms takes {stats().ms.toFixed(2)} ms of JS; {stats().updates} quotes a second.
        </Text>
      </Scroll>
    </View>
  );
  if (!desktop()) return watchlist();
  // The book and the tape go beside the chart when the stock has the room.
  const split = computed(() => paneWidth() - WATCHLIST >= 860);
  // Narrower than that, the ranges and the book still sit side by side.
  const pair = computed(() => !terminal && !split() && paneWidth() - WATCHLIST >= 560);
  // A window that narrows past the room for both keeps the list alone.
  return (
    <View style={{ flex: 1 }}>
      {wide() ? (
        <View style={{ flex: 1, flexDirection: "row", backgroundColor: colors.background }}>
          <View style={{ width: slim() ? SLIM : WATCHLIST, borderRightWidth: 1, borderRightColor: colors.line }}>{watchlist()}</View>
          <View style={{ flex: 1 }}>
            {(() => {
              const stock = shown();
              if (!stock) return <PortfolioView titled market={market} account={account} width={() => paneWidth() - (slim() ? SLIM : WATCHLIST)} onOpen={openStock} />;
              return <StockView market={market} account={account} stock={stock} wide split={split} pair={pair} />;
            })()}
          </View>
        </View>
      ) : (
        watchlist()
      )}
    </View>
  );
}
