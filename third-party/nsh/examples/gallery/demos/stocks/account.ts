import { batch, computed, effect, type Signal, signal, untracked } from "nsh";
import type { Market, Stock } from "./market";

/** The simulated account: the cash it started with, the orders since, and
 * what follows from them. Positions, costs and the value over time are all
 * worked out from the orders, so an order placed in the ticket shows up in
 * every figure. */

export type Side = "buy" | "sell";

export interface Order {
  id: number;
  stock: Stock;
  side: Side;
  shares: number;
  limit: number;
  /** What it traded at (0 until filled). */
  fill: number;
  fee: number;
  status: "working" | "filled" | "cancelled";
  /** When it filled (or was placed): days before today, and today's market seconds. */
  day: number;
  t: number;
}

export interface Position {
  stock: Stock;
  shares: number;
  /** The average price paid, fees included. */
  cost: number;
}

export type Range = "1D" | "1W" | "1M" | "3M" | "6M";
/** Trading days each range goes back. */
const DAYS: Record<Range, number> = { "1D": 0, "1W": 5, "1M": 22, "3M": 66, "6M": 120 };

/** The account's value at a moment, and the orders filled in it. */
export interface Point {
  value: number;
  /** Days before today; 0 is today. */
  day: number;
  /** Today's market seconds (1D only). */
  t: number;
  orders: Order[];
}

/** Cash 120 trading days ago. */
const OPENING = 190_000;

/** The orders so far: code, side, shares, days before today. */
const past: [string, Side, number, number][] = [
  ["ZNTH", "buy", 400, 112],
  ["NVSM", "buy", 40, 104],
  ["MNTP", "buy", 350, 97],
  ["HLRB", "buy", 130, 80],
  ["TDWS", "buy", 700, 66],
  ["KLPW", "buy", 1200, 47],
  ["ZNTH", "sell", 100, 36],
  ["HRBR", "buy", 500, 24],
  ["MNTP", "sell", 60, 13],
  ["TDWS", "buy", 200, 6],
  ["HLRB", "sell", 20, 2],
];

/** What an order costs to place. */
export const feeOf = (amount: number) => Math.max(1, amount * 0.0003);

/** An order's effect on the cash. */
const cashOf = (o: Order) => (o.side === "buy" ? -1 : 1) * o.shares * o.fill - o.fee;

/** What `orders` (in the order they traded) leave: a position per stock still held, at its average cost. */
function positionsOf(orders: Order[]): Position[] {
  const held = new Map<Stock, Position>();
  for (const o of orders) {
    const p = held.get(o.stock) ?? { stock: o.stock, shares: 0, cost: 0 };
    if (o.side === "buy") {
      p.cost = (p.cost * p.shares + o.shares * o.fill + o.fee) / (p.shares + o.shares);
      p.shares += o.shares;
    } else {
      p.shares -= o.shares;
    }
    if (p.shares > 0) held.set(o.stock, p);
    else held.delete(o.stock);
  }
  return [...held.values()];
}

export type Account = ReturnType<typeof createAccount>;

export function createAccount(market: Market, onFill: (order: Order) => void) {
  let ids = 0;
  /** In the order they traded: a working one moves to the end as it fills. */
  const orders: Signal<Order[]> = signal(
    past.map(([code, side, shares, day]): Order => {
      const stock = market.stocks.find((s) => s.code === code)!;
      const fill = stock.days[stock.days.length - day].c;
      return { id: ++ids, stock, side, shares, limit: fill, fill, fee: feeOf(shares * fill), status: "filled", day, t: 0 };
    }),
  );
  const filled = computed(() => orders().filter((o) => o.status === "filled"));
  const working = computed(() => orders().filter((o) => o.status === "working"));
  const positions = computed(() => positionsOf(filled()));
  const cash = computed(() => filled().reduce((sum, o) => sum + cashOf(o), OPENING));
  /** Cash no working order has a claim on. */
  const power = computed(() => working().reduce((sum, o) => (o.side === "buy" ? sum - o.shares * o.limit - o.fee : sum), cash()));
  /** Shares of `stock` held that no working order sells. */
  const sellable = (stock: Stock) =>
    working().reduce((sum, o) => (o.side === "sell" && o.stock === stock ? sum - o.shares : sum), positions().find((p) => p.stock === stock)?.shares ?? 0);

  // Four times a second: figures that change faster cannot be read.
  const beat = computed(() => Math.floor(market.ticks() / 5));
  const last = (stock: Stock) => {
    beat();
    return untracked(() => stock.quote().last);
  };
  const invested = computed(() => positions().reduce((sum, p) => sum + p.shares * last(p.stock), 0));
  const value = computed(() => cash() + invested());

  /** The value at a price per stock, with the orders for which `counts` holds. */
  const valueWith = (counts: (o: Order) => boolean, priceOf: (stock: Stock) => number) =>
    untracked(filled).reduce((sum, o) => (counts(o) ? sum + cashOf(o) + (o.side === "buy" ? 1 : -1) * o.shares * priceOf(o.stock) : sum), OPENING);
  const closeOf = (day: number) => (stock: Stock) => stock.days[stock.days.length - day].c;
  /** The value at the previous close. */
  const previous = computed(() => {
    filled();
    return valueWith((o) => o.day >= 1, closeOf(1));
  });

  /** What each stock held or traded today added to the value since the previous close: they sum to `value - previous`. */
  const gains = computed(() => {
    const all = filled();
    const by = new Map<Stock, number>();
    for (const stock of new Set([...positions().map((p) => p.stock), ...all.filter((o) => o.day === 0).map((o) => o.stock)])) {
      const now = last(stock), close = closeOf(1)(stock);
      let gain = 0;
      for (const o of all) {
        if (o.stock !== stock) continue;
        const sign = o.side === "buy" ? 1 : -1;
        gain += o.day ? sign * o.shares * (now - close) : cashOf(o) + sign * o.shares * now;
      }
      by.set(stock, gain);
    }
    return by;
  });

  const history = (range: Range): Point[] => {
    const all = untracked(filled);
    if (range === "1D") {
      const points: Point[] = [{ value: previous(), day: 1, t: 0, orders: [] }];
      const minutes = untracked(() => market.stocks[0].minutes());
      minutes.forEach((m, i) => {
        const end = m.t + 60;
        const at = (stock: Stock) => {
          const own = untracked(() => stock.minutes());
          return own[Math.min(i, own.length - 1)].c;
        };
        points.push({ value: valueWith((o) => o.day > 0 || o.t < end, at), day: 0, t: m.t, orders: all.filter((o) => o.day === 0 && o.t >= m.t && o.t < end) });
      });
      return points;
    }
    const points: Point[] = [];
    for (let day = DAYS[range]; day >= 1; day--) {
      points.push({ value: valueWith((o) => o.day >= day, closeOf(day)), day, t: 0, orders: all.filter((o) => o.day === day) });
    }
    points.push({ value: untracked(value), day: 0, t: 0, orders: all.filter((o) => o.day === 0) });
    return points;
  };

  /** Ends a working order. A press on Cancel can arrive after the fill: that order stays filled. */
  const settle = (id: number, change: Partial<Order>) => {
    const order = orders().find((o) => o.id === id);
    if (order?.status !== "working") return;
    orders.set([...orders().filter((o) => o !== order), { ...order, ...change }]);
  };
  /** Fills the working orders the last price has reached. */
  const match = () => {
    for (const o of working()) {
      const now = o.stock.quote().last;
      if (o.side === "buy" ? now > o.limit : now < o.limit) continue;
      settle(o.id, { status: "filled", fill: now, fee: feeOf(o.shares * now), t: market.clock() });
      onFill(orders().find((x) => x.id === o.id)!);
    }
  };
  effect(() => {
    if (!working().length) return;
    market.ticks();
    untracked(() => batch(match));
  });

  return {
    orders,
    positions,
    cash,
    power,
    sellable,
    last,
    invested,
    value,
    previous,
    gains,
    history,
    /** Places a limit order: it fills at once when the price allows, else it works until it does. */
    place(stock: Stock, side: Side, shares: number, limit: number): Order {
      const order: Order = { id: ++ids, stock, side, shares, limit, fill: 0, fee: feeOf(shares * limit), status: "working", day: 0, t: market.clock() };
      const now = stock.quote().last;
      const crosses = side === "buy" ? now <= limit : now >= limit;
      const next: Order = crosses ? { ...order, status: "filled", fill: now, fee: feeOf(shares * now) } : order;
      orders.set([...orders(), next]);
      return next;
    },
    cancel(order: Order) {
      settle(order.id, { status: "cancelled" });
    },
  };
}
