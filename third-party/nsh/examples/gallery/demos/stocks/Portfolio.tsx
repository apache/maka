import { computed, type JSX, LayoutAnimation, safeAreaInsets, Scroll, signal, Text, token, untracked, View } from "nsh";
import { NavPage } from "nsh/base";
import { Icon, LucideIcon } from "../../icons";
import { alpha, Badge, Button, colors, focusRing, header, hovered, PageHeader, Press, radius, Segmented, TERMINAL_COLUMN, TERMINAL_GAP, TERMINAL_ROW, terminal, ToolButton } from "../../ui";
import type { Account, Order, Position, Range } from "./account";
import { dateOf, grouped, type Market, percent, percentTone, price, type Stock, sectorColor, sectors, signed, time, toneOf } from "./market";
import { amountsHidden, Block, Cells, Delta, LiveDot, Mark, sharesOf, SpringBar, usd, usdShort, usdSigned } from "./parts";
import { Sparkline } from "./Sparkline";
import { ValueChart } from "./ValueChart";

interface Props {
  market: Market;
  account: Account;
  /** The page's width, in points: it decides what goes side by side. */
  width: () => number;
  onOpen: (stock: Stock) => void;
}

const ranges: { value: Range; label: string }[] = (["1D", "1W", "1M", "3M", "6M"] as const).map((r) => ({ value: r, label: r }));
const spans: Record<Range, string> = { "1D": "today", "1W": "past week", "1M": "past month", "3M": "past 3 months", "6M": "past 6 months" };

/** A position's worth, its gain and its price's move today, at the last prices. */
function figures(account: Account, p: Position) {
  const last = account.last(p.stock);
  const q = untracked(() => p.stock.quote());
  const value = p.shares * last;
  const paid = p.shares * p.cost;
  return { last, value, gain: value - paid, gainShare: ((value - paid) / paid) * 100, todayShare: percent(q) };
}

/** What a part of the account is worth: a sector, a holding, the cash. */
interface Slice {
  label: string;
  color: string;
  value: number;
}

/** The parts of the account, the largest first; past `most`, the rest are one. */
function slicesOf(account: Account, by: "sector" | "stock", most = 7): Slice[] {
  const cash: Slice = { label: "Cash", color: colors.fieldBorder, value: account.cash() };
  let parts: Slice[];
  if (by === "stock") {
    const palette = [colors.info, token("violet"), token("hue-sky-text"), colors.warn, colors.code];
    parts = account
      .positions()
      .map((p) => ({ label: p.stock.code, color: "", value: figures(account, p).value }))
      .sort((a, b) => b.value - a.value)
      .map((s, i) => ({ ...s, color: palette[Math.min(i, palette.length - 1)] }));
  } else {
    parts = sectors
      .map((s) => ({ label: s.label, color: sectorColor(s.id), value: account.positions().reduce((sum, p) => (p.stock.sector === s.id ? sum + figures(account, p).value : sum), 0) }))
      .filter((s) => s.value > 0)
      .sort((a, b) => b.value - a.value);
  }
  if (parts.length > most - 1) {
    const rest = parts.slice(most - 2);
    parts = [...parts.slice(0, most - 2), { label: "Others", color: colors.muted, value: rest.reduce((sum, s) => sum + s.value, 0) }];
  }
  return [...parts, cash].filter((s) => s.value > 0);
}

/** The parts, worked out once a second and as orders fill: their shares barely move. */
const calmSlices = (props: { market: Market; account: Account }, by: () => "sector" | "stock") =>
  computed(() => {
    props.market.pulse();
    props.account.positions();
    const kind = by();
    return untracked(() => slicesOf(props.account, kind));
  });

/** Parts of a whole as segments of one bar; `over` keeps one and dims the rest. */
function SliceBar(props: { slices: Slice[]; height: number; over?: number | null }) {
  return (
    <View style={{ flexDirection: "row", gap: 2, height: props.height }}>
      <Each of={props.slices} key="index">
        {(s, i) => (
          <View
            style={{
              flexGrow: s().value,
              flexBasis: 0,
              minWidth: 3,
              borderRadius: 2.5,
              backgroundColor: s().color,
              opacity: props.over == null || props.over === i() ? 1 : 0.3,
              transitionProperty: "opacity",
              transitionDuration: 140,
            }}
          />
        )}
      </Each>
    </View>
  );
}

const holding = (n: number) => (n ? `${n} ${n === 1 ? "position" : "positions"} and cash` : "All in cash");

/** The account in the watchlist's column: what it is worth and what it is
 * made of. It opens the portfolio. */
export function AccountCard(props: { market: Market; account: Account; active: boolean; onPress: () => void }) {
  const change = () => (props.account.value() / props.account.previous() - 1) * 100;
  const slices = calmSlices(props, () => "sector");
  if (terminal) {
    return (
      <View onPress={props.onPress} role="button" accessibilityLabel="Portfolio" accessibilityState={{ selected: props.active }} style={{ height: TERMINAL_ROW, flexDirection: "row", gap: TERMINAL_GAP, paddingHorizontal: TERMINAL_COLUMN }}>
        <Text style={{ flex: 1, fontWeight: "600", color: colors.text }}>Portfolio</Text>
        <Text style={{ color: colors.text }}>{usd(props.account.value())}</Text>
        <Text style={{ width: 7 * TERMINAL_COLUMN, textAlign: "right", color: percentTone(change()) }}>{signed(change())}%</Text>
      </View>
    );
  }
  return (
    <View
      onPress={props.onPress}
      role="button"
      accessibilityLabel="Portfolio"
      accessibilityState={{ selected: props.active }}
      hoverStyle={props.active ? undefined : hovered()}
      activeStyle={{ backgroundColor: alpha(colors.text, 0.07) }}
      focusVisibleStyle={focusRing(-2)}
      style={{
        gap: 12,
        padding: 12,
        borderRadius: radius.inset,
        borderCurve: "continuous",
        borderWidth: 1,
        // Selected like the rows under it; otherwise a card.
        borderColor: props.active ? colors.fieldBorder : colors.border,
        backgroundColor: props.active ? token("accent") : colors.surface,
      }}
    >
      <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
        <View style={{ flex: 1, gap: 2 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: colors.text }}>Portfolio</Text>
          <Text style={{ numberOfLines: 1, fontSize: 12, color: colors.muted }}>{holding(props.account.positions().length)}</Text>
        </View>
        <View style={{ alignItems: "flex-end", gap: 2 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>{usd(props.account.value())}</Text>
          <Text style={{ fontSize: 12, fontWeight: "500", color: percentTone(change()), fontVariant: ["tabular-nums"] }}>{signed(change())}%</Text>
        </View>
      </View>
      <SliceBar slices={slices()} height={5} />
    </View>
  );
}

/** A quiet title over a group of figures inside a frame. */
function Group(props: { title: string; line?: boolean; children: JSX.Element }) {
  return (
    <View style={{ gap: 10, padding: 14, borderTopWidth: props.line ? 1 : 0, borderTopColor: colors.line }}>
      <Text style={{ fontSize: 12, fontWeight: "500", color: colors.muted }}>{props.title}</Text>
      {props.children}
    </View>
  );
}

/** What the value is made of: invested and cash. */
function Composition(props: { account: Account; line?: boolean }) {
  const parts = () => [
    { label: "Stocks", color: colors.text, value: props.account.invested() },
    { label: "Cash", color: colors.fieldBorder, value: props.account.cash() },
  ];
  return (
    <Group title="Composition" line={props.line}>
      <SliceBar slices={parts()} height={10} />
      <Each of={parts()} key="index">
        {(s) => (
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <View style={{ width: 9, height: 9, borderRadius: 2.5, backgroundColor: s().color }} />
            <Text style={{ flex: 1, fontSize: 13, color: colors.muted }}>{s().label}</Text>
            <Text style={{ fontSize: 13, fontWeight: "500", color: colors.text, fontVariant: ["tabular-nums"] }}>{usd(s().value)}</Text>
            <Text style={{ width: 40, textAlign: "right", fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>{Math.round((s().value / props.account.value()) * 100)}%</Text>
          </View>
        )}
      </Each>
    </Group>
  );
}

/** The holdings that moved the account the most today. */
function Movers(props: { account: Account; market: Market; line?: boolean; count: number; onOpen: (stock: Stock) => void }) {
  // Once a second: the order would change under the pointer otherwise.
  const top = computed(() => {
    props.market.pulse();
    props.account.positions();
    return [...untracked(props.account.gains)].sort((a, b) => Math.abs(b[1]) - Math.abs(a[1])).slice(0, props.count).map(([stock]) => stock);
  });
  return (
    <Group title="Moved most today" line={props.line}>
      <View style={{ gap: 2, marginVertical: -4 }}>
        <Each of={top()}>
          {(s) => {
            const gain = () => props.account.gains().get(s()) ?? 0;
            const share = () => {
              props.account.last(s());
              return untracked(() => percent(s().quote()));
            };
            return (
              <Press onPress={() => props.onOpen(s())} accessibilityLabel={`Open ${s().name}`} hoverStyle={hovered()} style={{ flexDirection: "row", alignItems: "center", gap: 9, height: 34, marginHorizontal: -8, paddingHorizontal: 8, borderRadius: radius.control, borderCurve: "continuous" }}>
                <Mark stock={s()} size={22} />
                <Text style={{ flex: 1, numberOfLines: 1, fontSize: 13, fontWeight: "500", color: colors.text }}>{s().code}</Text>
                <Text style={{ fontSize: 13, color: toneOf(gain()), fontVariant: ["tabular-nums"] }}>{usdSigned(gain())}</Text>
                <Text style={{ width: 54, textAlign: "right", fontSize: 12, fontWeight: "500", color: percentTone(share()), fontVariant: ["tabular-nums"] }}>{signed(share())}%</Text>
              </Press>
            );
          }}
        </Each>
        <If when={!top().length}>
          <Text style={{ fontSize: 13, color: colors.faint }}>Nothing held today</Text>
        </If>
      </View>
    </Group>
  );
}

/** The value over a range with what it is made of beside it. */
function TotalValue(props: Props) {
  const range = signal<Range>("3M");
  const account = props.account;
  // Once a second, and at once when an order fills.
  const history = computed(() => {
    props.market.pulse();
    account.positions();
    return account.history(range());
  });
  const from = () => history()[0].value;
  const gain = () => account.value() - from();
  /** The deepest fall from a high, in percent. */
  const drawdown = () => {
    let high = -Infinity, worst = 0;
    for (const p of history()) {
      high = Math.max(high, p.value);
      worst = Math.min(worst, p.value / high - 1);
    }
    return worst * 100;
  };
  const unrealized = () => account.positions().reduce((sum, p) => sum + figures(account, p).gain, 0);
  const cells = [
    { label: "Range high", value: () => usdShort(Math.max(...history().map((p) => p.value))) },
    { label: "Range low", value: () => usdShort(Math.min(...history().map((p) => p.value))) },
    { label: "Max drawdown", value: () => `${drawdown().toFixed(2)}%`, tone: () => (drawdown() < 0 ? colors.down : colors.text) },
    { label: "Unrealized gain", value: () => usdSigned(unrealized(), 0), tone: () => toneOf(unrealized()) },
  ];
  const whole = () => usd(account.value()).split(".");
  const beside = () => props.width() >= 740;
  const pair = () => !beside() && props.width() >= 520;
  const phone = () => props.width() < 520;
  if (terminal) {
    return (
      <Block title="Total value" right={<Segmented options={ranges} value={range()} onChange={(r) => range.set(r)} size="small" />}>
        <Text style={{ fontWeight: "600", color: colors.text }}>
          {usd(account.value())} <Text style={{ color: percentTone((gain() / from()) * 100) }}>{signed((gain() / from()) * 100)}%</Text> {spans[range()]}
        </Text>
        <Text style={{ color: colors.muted }}>
          Stocks {usd(account.invested())} · Cash {usd(account.cash())}
        </Text>
        <Cells columns={2} cells={cells} />
      </Block>
    );
  }
  return (
    <Block
      title="Total value"
      note={phone() ? undefined : "stocks and cash"}
      flush
      right={
        // As wide as its labels, on touch screens too, where it would span the row.
        <View style={{ flexShrink: 0 }}>
          <Segmented options={ranges} value={range()} onChange={(r) => range.set(r)} size="small" />
        </View>
      }
      foot={
        <>
          <LiveDot running={() => props.market.running()} size={6} />
          <Text style={{ flex: 1, marginStart: -4, numberOfLines: 1, fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>Simulated prices, {time(props.market.clock())}</Text>
          <If when={!phone()}>
            <Text style={{ fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>
              {props.market.stats().ms.toFixed(2)} ms JS a tick, {props.market.stats().updates} quotes a second
            </Text>
          </If>
        </>
      }
    >
      <View style={{ flexDirection: beside() ? "row" : "column" }}>
        <View style={{ flex: beside() ? 1 : undefined, minWidth: 0, padding: phone() ? 14 : 18, gap: 8 }}>
          <Text style={{ numberOfLines: 1, fontSize: phone() ? 34 : 40, fontWeight: "600", letterSpacing: -1.2, color: colors.text, fontVariant: ["tabular-nums"] }} accessibilityLabel={`Total value ${usd(account.value())}`}>
            {whole()[0]}
            <Text style={{ fontWeight: "600", color: colors.faint, fontVariant: ["tabular-nums"] }}>{whole()[1] ? `.${whole()[1]}` : ""}</Text>
          </Text>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <Delta value={(gain() / from()) * 100} />
            <Text style={{ fontSize: 13, fontWeight: "500", color: toneOf(gain()), fontVariant: ["tabular-nums"] }}>{usdSigned(gain())}</Text>
            <Text style={{ numberOfLines: 1, flexShrink: 1, fontSize: 13, color: colors.muted }}>{spans[range()]}</Text>
          </View>
          <View style={{ marginTop: 6 }}>
            <ValueChart points={history} range={range()} height={phone() ? 270 : 316} />
          </View>
        </View>
        <View style={{ width: beside() ? 268 : undefined, borderStartWidth: beside() ? 1 : 0, borderStartColor: colors.line, borderTopWidth: beside() ? 0 : 1, borderTopColor: colors.line }}>
          <View style={{ flexDirection: pair() ? "row" : "column", flexGrow: 1 }}>
            <View style={{ flex: pair() ? 1 : undefined }}>
              <Composition account={account} />
            </View>
            <View style={{ flex: pair() ? 1 : undefined, borderStartWidth: pair() ? 1 : 0, borderStartColor: colors.line }}>
              <Movers account={account} market={props.market} line={!pair()} count={beside() ? 5 : 3} onOpen={props.onOpen} />
            </View>
          </View>
          <View style={{ borderTopWidth: 1, borderTopColor: colors.line }}>
            <Cells columns={pair() ? 4 : 2} cells={cells} />
          </View>
        </View>
      </View>
    </Block>
  );
}

const views = [
  { value: "sector" as const, label: "Sectors" },
  { value: "stock" as const, label: "Holdings" },
];

/** Where the money is, by sector or by holding: the pointer over a part keeps
 * its segment of the bar and dims the others. */
function Allocation(props: Props) {
  const by = signal<"sector" | "stock">("sector");
  const over = signal<number | null>(null);
  const slices = calmSlices(props, by);
  const total = () => props.account.value();
  const columns = () => (terminal ? 1 : props.width() >= 700 ? slices().length : props.width() >= 460 ? 4 : 2);
  const rows = () => {
    const all = slices();
    return Array.from({ length: Math.ceil(all.length / columns()) }, (_, r) => Array.from({ length: columns() }, (_, c) => all[r * columns() + c] as Slice | undefined));
  };
  return (
    <Block
      title="Allocation"
      flush
      right={
        <View style={{ flexShrink: 0 }}>
          <Segmented options={views} value={by()} onChange={(v) => { over.set(null); by.set(v); }} size="small" />
        </View>
      }
    >
      <If when={!terminal}>
        <View style={{ padding: 14 }}>
          <SliceBar slices={slices()} height={12} over={over()} />
        </View>
      </If>
      <Each of={rows()} key="index">
        {(row, r) => (
          <View style={{ flexDirection: "row", borderTopWidth: terminal ? 0 : 1, borderTopColor: colors.line }}>
            <Each of={row()} key="index">
              {(s, c) => {
                const index = () => r() * columns() + c();
                return (
                  <View
                    onMouseEnter={() => s() && over.set(index())}
                    onMouseLeave={() => over() === index() && over.set(null)}
                    style={terminal ? { flex: 1, flexDirection: "row", gap: TERMINAL_GAP } : { flex: 1, minWidth: 0, gap: 6, paddingVertical: 12, paddingHorizontal: 13, borderStartWidth: c() ? 1 : 0, borderStartColor: colors.line }}
                  >
                    <If when={s()}>
                      <View style={{ flex: terminal ? 1 : undefined, flexDirection: "row", alignItems: "center", gap: 6 }}>
                        <If when={!terminal}>
                          <View style={{ width: 9, height: 9, borderRadius: 2.5, backgroundColor: s()!.color }} />
                        </If>
                        <Text style={{ flexShrink: 1, numberOfLines: 1, fontSize: 12, color: colors.muted }}>{s()!.label}</Text>
                      </View>
                      <Text style={{ fontSize: 16, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>{((s()!.value / total()) * 100).toFixed(1)}%</Text>
                      <Text style={{ numberOfLines: 1, fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>{usdShort(s()!.value)}</Text>
                    </If>
                  </View>
                );
              }}
            </Each>
          </View>
        )}
      </Each>
    </Block>
  );
}

type Column = "stock" | "price" | "today" | "trend" | "shares" | "gain" | "weight" | "value";
/** The columns, with the least page width each shows at. The stock's takes the rest. */
const table: { id: Column; label: string; width: number; from: number; sort: boolean }[] = [
  { id: "price", label: "Price", width: 72, from: 0, sort: true },
  { id: "today", label: "Today", width: 70, from: 0, sort: true },
  { id: "trend", label: "Trend", width: 76, from: 640, sort: false },
  { id: "shares", label: "Shares", width: 92, from: 760, sort: false },
  { id: "weight", label: "Weight", width: 116, from: 900, sort: false },
  { id: "gain", label: "Gain", width: 100, from: 0, sort: true },
  { id: "value", label: "Value", width: 98, from: 0, sort: true },
];

/** Everything held: a table that sorts by its titles; two lines a stock on a phone. */
function Holdings(props: Props) {
  const account = props.account;
  const sort = signal<{ by: Column; down: boolean }>({ by: "value", down: true });
  const phone = () => props.width() < 520;
  const columns = () => table.filter((c) => props.width() >= c.from);
  // Sorted once a second, so a row does not move as it is reached for.
  const rows = computed(() => {
    props.market.pulse();
    const { by, down } = sort();
    const key = (p: Position) => {
      const f = untracked(() => figures(account, p));
      return by === "price" ? f.last : by === "today" ? f.todayShare : by === "gain" ? f.gain : f.value;
    };
    const list = [...account.positions()].sort((a, b) => (by === "stock" ? (a.stock.code < b.stock.code ? 1 : -1) : key(a) - key(b)));
    return down ? list.reverse() : list;
  });
  const sortBy = (by: Column) => {
    LayoutAnimation.configureNext({ duration: 320, update: { type: "spring", springDamping: 0.86 } });
    sort.set(sort().by === by ? { by, down: !sort().down } : { by, down: true });
  };
  const title = (c: { id: Column; label: string; width?: number; sort: boolean }) => {
    const on = () => sort().by === c.id;
    const start = c.id === "stock" || c.id === "trend" || c.id === "weight";
    const label = () => <Text style={{ numberOfLines: 1, fontSize: 12, fontWeight: on() ? "500" : "400", color: on() ? colors.text : colors.muted }}>{c.label}</Text>;
    const box = { width: c.width, flex: c.width ? undefined : 1, flexDirection: "row", alignItems: "center", justifyContent: start ? "flex-start" : "flex-end", gap: 3, height: 24 } as const;
    if (!c.sort) return <View style={box}>{label()}</View>;
    return (
      <View style={box}>
        <Press onPress={() => sortBy(c.id)} accessibilityLabel={`Sort by ${c.label.toLowerCase()}`} accessibilityState={{ selected: on() }} hoverStyle={hovered()} style={{ flexDirection: "row", alignItems: "center", gap: 3, height: 24, paddingHorizontal: 6, marginHorizontal: -6, borderRadius: 6 }}>
          <If when={on()}>
            <Icon name={sort().down ? "chevron-down" : "chevron-up"} size={10} tint={colors.text} />
          </If>
          {label()}
        </Press>
      </View>
    );
  };
  const cell = (id: Column, p: () => Position, f: () => ReturnType<typeof figures>) => {
    // Getters: the texts stay as the figures in them change.
    const text = (value: () => string, color: () => string = () => colors.text, weight: "400" | "500" | "600" = "400") => <Text style={{ numberOfLines: 1, fontSize: 13, fontWeight: weight, color: color(), fontVariant: ["tabular-nums"] }}>{value()}</Text>;
    const under = (value: () => string, color: () => string = () => colors.faint) => <Text style={{ numberOfLines: 1, fontSize: 12, color: color(), fontVariant: ["tabular-nums"] }}>{value()}</Text>;
    const share = () => f().value / account.value();
    switch (id) {
      case "price": return text(() => price(f().last, p().stock));
      case "today": return text(() => `${signed(f().todayShare)}%`, () => percentTone(f().todayShare), "500");
      case "trend": return <Sparkline stock={p().stock} />;
      case "shares": return <>{text(() => sharesOf(p().shares))}{under(() => `avg ${price(p().cost, p().stock)}`)}</>;
      case "gain": return <>{text(() => usdSigned(f().gain, 0), () => toneOf(f().gain), "500")}{under(() => `${signed(f().gainShare)}%`, () => toneOf(f().gain))}</>;
      case "weight": return (
        <View style={{ flexDirection: "row", alignItems: "center", gap: 8, width: "100%" }}>
          <View style={{ flex: 1, height: 5, borderRadius: 2.5, backgroundColor: colors.track }}>
            <SpringBar share={share} color={colors.muted} height={5} />
          </View>
          <Text style={{ width: 38, textAlign: "right", fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>{(share() * 100).toFixed(1)}%</Text>
        </View>
      );
      default: return text(() => usd(f().value), () => colors.text, "600");
    }
  };
  const foot = (
    <>
      <Text style={{ flex: 1, fontSize: 12, color: colors.muted }}>{rows().length} {rows().length === 1 ? "stock" : "stocks"}</Text>
      <Text style={{ fontSize: 13, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>{usd(account.invested())}</Text>
    </>
  );
  return (
    <Block title="Holdings" flush foot={terminal ? undefined : foot}>
      <If when={!phone() && !terminal}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 14, height: 34, paddingHorizontal: 13 }}>
          {title({ id: "stock", label: "Stock", sort: true })}
          <Each of={columns()}>{(c) => title(c())}</Each>
        </View>
      </If>
      <Each of={rows()} key={(p) => p.stock.code}>
        {(p, i) => {
          const f = () => figures(account, p());
          return (
            <View
              onPress={() => props.onOpen(p().stock)}
              role="button"
              accessibilityLabel={`Open ${p().stock.name}`}
              hoverStyle={terminal ? undefined : hovered()}
              activeStyle={{ backgroundColor: alpha(colors.text, 0.07) }}
              focusVisibleStyle={terminal ? undefined : focusRing(-3)}
              style={terminal
                ? { height: TERMINAL_ROW, flexDirection: "row", gap: TERMINAL_GAP }
                : { minHeight: phone() ? 62 : 54, flexDirection: "row", alignItems: "center", gap: phone() ? 11 : 14, paddingHorizontal: 13, borderTopWidth: i() || !phone() ? 1 : 0, borderTopColor: colors.line }}
            >
              <View style={{ flex: 1, minWidth: 0, flexDirection: "row", alignItems: "center", gap: 10 }}>
                <If when={!terminal}>
                  <Mark stock={p().stock} size={phone() ? 34 : 30} />
                </If>
                <View style={{ flex: 1, minWidth: 0, gap: terminal ? 0 : 1 }}>
                  <Text style={{ fontSize: phone() ? 15 : 13, fontWeight: "600", color: colors.text }}>{p().stock.code}</Text>
                  <If when={!terminal}>
                    <Text style={{ numberOfLines: 1, fontSize: phone() ? 13 : 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>
                      {phone() ? `${sharesOf(p().shares)} at ${price(p().cost, p().stock)}` : p().stock.name}
                    </Text>
                  </If>
                </View>
              </View>
              <If
                when={phone() || terminal}
                else={
                  <Each of={columns()}>
                    {(c) => <View style={{ width: c().width, gap: 1, alignItems: c().id === "trend" || c().id === "weight" ? "flex-start" : "flex-end" }}>{cell(c().id, p, f)}</View>}
                  </Each>
                }
              >
                <View style={terminal ? { flexDirection: "row", gap: TERMINAL_GAP } : { alignItems: "flex-end", gap: 1 }}>
                  <Text style={{ fontSize: 15, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>{usd(f().value)}</Text>
                  <Text style={{ fontSize: 13, fontWeight: "500", color: toneOf(f().gain), fontVariant: ["tabular-nums"] }}>
                    {usdSigned(f().gain, 0)} ({signed(f().gainShare, 1)}%)
                  </Text>
                </View>
              </If>
            </View>
          );
        }}
      </Each>
      <If when={!rows().length}>
        <Text style={{ paddingVertical: 28, textAlign: "center", fontSize: 13, color: colors.muted }}>No stocks held. Open one from the watchlist to buy it.</Text>
      </If>
    </Block>
  );
}

/** Orders shown before the rest are asked for. */
const RECENT = 5;

/** The orders: those still working, which can be cancelled, then the newest first. */
function Activity(props: Props) {
  const all = signal(false);
  const orders = computed(() => {
    const newest = [...props.account.orders()].reverse();
    return [...newest.filter((o) => o.status === "working"), ...newest.filter((o) => o.status !== "working")];
  });
  const shown = () => (all() ? orders() : orders().slice(0, RECENT));
  const toggle = () => {
    LayoutAnimation.configureNext({ duration: 320, update: { type: "spring", springDamping: 0.86 }, create: { type: "easeInEaseOut", property: "opacity" }, delete: { type: "easeInEaseOut", property: "opacity" } });
    all.set(!all());
  };
  const verb = (o: Order) => (o.status === "filled" ? (o.side === "buy" ? "Bought" : "Sold") : o.side === "buy" ? "Buy" : "Sell");
  const amount = (o: Order) => (o.side === "buy" ? -1 : 1) * o.shares * (o.fill || o.limit) - o.fee;
  return (
    <Block
      title="Orders"
      flush
      right={<If when={orders().length > RECENT}><Button label={all() ? "Show fewer" : `Show all ${orders().length}`} variant="ghost" size="small" onPress={toggle} /></If>}
    >
      <Each of={shown()} key={(o) => o.id}>
        {(o, i) => (
          <View style={terminal ? { minHeight: TERMINAL_ROW, flexDirection: "row", gap: TERMINAL_GAP } : { minHeight: 54, flexDirection: "row", alignItems: "center", gap: 11, paddingHorizontal: 13, borderTopWidth: i() ? 1 : 0, borderTopColor: colors.line }}>
            <If when={!terminal}>
              <View style={{ width: 30, height: 30, borderRadius: radius.control, borderCurve: "continuous", alignItems: "center", justifyContent: "center", backgroundColor: o().status === "filled" ? alpha(o().side === "buy" ? colors.up : colors.down, 0.12) : colors.raised }}>
                <LucideIcon name={o().status === "working" ? "hourglass" : o().status === "cancelled" ? "x" : o().side === "buy" ? "arrow-down-left" : "arrow-up-right"} size={15} tint={o().status === "filled" ? (o().side === "buy" ? colors.up : colors.down) : colors.muted} />
              </View>
            </If>
            <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
              <Text style={{ numberOfLines: 1, fontSize: 13, fontWeight: "500", color: o().status === "cancelled" ? colors.muted : colors.text, fontVariant: ["tabular-nums"] }}>
                {verb(o())} {sharesOf(o().shares)} {o().stock.code}
              </Text>
              <Text style={{ numberOfLines: 1, fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>
                {o().status === "filled" ? "at" : "limit"} {price(o().fill || o().limit, o().stock)}, {o().day ? dateOf(o().day) : time(o().t)}
              </Text>
            </View>
            <If
              when={o().status === "filled"}
              else={
                <If when={o().status === "working"} else={<Badge label="Cancelled" />}>
                  <Button label="Cancel" accessibilityLabel={`Cancel the order for ${o().stock.code}`} variant="secondary" size="small" onPress={() => props.account.cancel(o())} />
                </If>
              }
            >
              <Text style={{ fontSize: 13, fontWeight: "500", color: colors.text, fontVariant: ["tabular-nums"] }}>{usdSigned(amount(o()))}</Text>
            </If>
          </View>
        )}
      </Each>
    </Block>
  );
}

/** What each stock held or traded today added to the gain or took from it. */
function Contribution(props: Props) {
  const rows = computed(() => {
    props.market.pulse();
    props.account.positions();
    return [...untracked(props.account.gains)].sort((a, b) => b[1] - a[1]).map(([stock]) => stock);
  });
  const today = (stock: Stock) => props.account.gains().get(stock) ?? 0;
  const most = () => Math.max(1, ...rows().map((s) => Math.abs(today(s))));
  const total = () => props.account.value() - props.account.previous();
  return (
    <Block title="Today's gain" right={<Text style={{ paddingEnd: terminal ? 0 : 5, fontSize: 13, fontWeight: "600", color: toneOf(total()), fontVariant: ["tabular-nums"] }}>{usdSigned(total())}</Text>}>
      <View style={{ gap: terminal ? 0 : 6 }}>
        <Each of={rows()}>
          {(s) => (
            <View style={{ flexDirection: "row", alignItems: "center", gap: terminal ? TERMINAL_GAP : 10, height: terminal ? TERMINAL_ROW : 28 }}>
              <Text style={{ width: terminal ? 5 * TERMINAL_COLUMN : 46, fontSize: 13, fontWeight: "500", color: colors.text }}>{s().code}</Text>
              <If when={!terminal} else={<View style={{ flex: 1 }} />}>
                <View style={{ flex: 1, flexDirection: "row", alignItems: "center" }}>
                  <View style={{ flex: 1 }}>
                    <SpringBar share={() => (today(s()) < 0 ? -today(s()) / most() : 0)} color={colors.down} from="right" height={10} radius={2.5} />
                  </View>
                  <View style={{ width: 1, height: 20, marginHorizontal: 2, backgroundColor: colors.border }} />
                  <View style={{ flex: 1 }}>
                    <SpringBar share={() => (today(s()) > 0 ? today(s()) / most() : 0)} color={colors.up} height={10} radius={2.5} />
                  </View>
                </View>
              </If>
              <Text style={{ width: terminal ? 10 * TERMINAL_COLUMN : 72, textAlign: "right", fontSize: 13, color: toneOf(today(s())), fontVariant: ["tabular-nums"] }}>{usdSigned(today(s()))}</Text>
            </View>
          )}
        </Each>
        <If when={!rows().length}>
          <Text style={{ paddingVertical: 20, textAlign: "center", fontSize: 13, color: colors.muted }}>Nothing held or traded today.</Text>
        </If>
      </View>
    </Block>
  );
}

/** Shows or hides the account's amounts. */
function HideAmounts() {
  const label = () => (amountsHidden() ? "Show amounts" : "Hide amounts");
  const toggle = () => amountsHidden.set(!amountsHidden());
  if (terminal) return <Button label={label()} variant="secondary" onPress={toggle} />;
  return <ToolButton glyph={<LucideIcon name={amountsHidden() ? "eye-off" : "eye"} size={16} tint={colors.muted} />} label={label()} onPress={toggle} />;
}

/** The account: its value over time, where the money is, what is held, the orders. */
export function PortfolioView(props: Props & { titled?: boolean }) {
  const insets = safeAreaInsets();
  const inset = () => (props.width() < 520 ? 12 : 20);
  const inner: Props = { market: props.market, account: props.account, width: () => props.width() - 2 * inset(), onOpen: (stock) => props.onOpen(stock) };
  return (
    <Scroll style={{ flex: 1, backgroundColor: colors.background }}>
      <View style={terminal ? {} : { width: "100%", maxWidth: 1240, paddingHorizontal: inset(), paddingTop: props.titled ? 16 : 12, paddingBottom: 28 + insets().bottom, gap: 14 }}>
        <If when={props.titled}>
          <View style={{ flexDirection: "row", alignItems: "center", paddingHorizontal: terminal ? TERMINAL_COLUMN : 2 }}>
            <Text role="header" style={{ flex: 1, fontSize: 22, fontWeight: "600", letterSpacing: -0.3, color: colors.text }}>Portfolio</Text>
            <HideAmounts />
          </View>
        </If>
        <TotalValue {...inner} />
        <Allocation {...inner} />
        <Holdings {...inner} />
        <View style={{ flexDirection: inner.width() >= 700 ? "row" : "column", alignItems: inner.width() >= 700 ? "flex-start" : "stretch", gap: terminal ? 0 : 14 }}>
          <View style={{ flex: inner.width() >= 700 ? 1 : undefined, minWidth: 0 }}>
            <Activity {...inner} />
          </View>
          <View style={{ flex: inner.width() >= 700 ? 1 : undefined, minWidth: 0 }}>
            <Contribution {...inner} />
          </View>
        </View>
      </View>
    </Scroll>
  );
}

/** The portfolio, pushed: its view under a header. */
export function PortfolioPage(props: Props) {
  return (
    <NavPage title="Portfolio" {...header} headerRight={<HideAmounts />} ios={{ headerRightSymbol: amountsHidden() ? "eye.slash" : "eye" }} header={<PageHeader title="Portfolio" right={<HideAmounts />} />}>
      <PortfolioView {...props} />
    </NavPage>
  );
}
