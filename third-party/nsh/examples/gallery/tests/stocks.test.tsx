// The Stocks demo on a manual clock: the portfolio, its ranges, sorting and
// hidden amounts, a stock beside the watchlist, and orders that change the
// account: one that fills at once, one that waits for its price and is
// cancelled, one the account cannot pay for. Then the account's sums, at
// prices the test sets.
import { type App, expect, open, test } from "nsh/test";
import { createAccount, type Order } from "../demos/stocks/account";
import { createMarket, OPEN, percentTone, SESSION, sessionsBefore } from "../demos/stocks/market";

const desktop = { platform: "macos", width: 1440, height: 1000, clock: {} } as const;
const phone = { platform: "ios", width: 390, height: 844, clock: {} } as const;

const start = async (o: typeof desktop | typeof phone) => {
  const app = await open("../App.tsx", o);
  // The desktop's gallery opens on its first demo, this one.
  if (o === phone) await app.press("label:Stocks");
  await app.waitFor("Composite");
  return app;
};

/** The stock codes of the holdings, from the top. */
const held = (app: App) => {
  const texts = app.texts();
  const codes = texts.slice(texts.indexOf("Holdings"), texts.findIndex((t) => /^\d+ stocks?$/.test(t)));
  return codes.filter((t) => /^[A-Z]{4}$/.test(t));
};

test("the portfolio opens first: its value, allocation, holdings and orders", async () => {
  const app = await start(desktop);
  for (const text of ["Total value", "Composition", "Moved most today", "Max drawdown", "Allocation", "Technology", "Holdings", "7 stocks", "Orders", "Sold 20 HLRB", "Today's gain"]) {
    expect(app.texts()).toContain(text);
  }
  expect(app.texts()).toContain("past 3 months");
  await app.press("1D");
  await app.waitFor("today");
  await app.press("Holdings >> nth=0");
  await app.press("Show all 11");
  await app.waitFor("Bought 400 ZNTH");
  await app.press("Show fewer");
  await app.waitFor("Bought 400 ZNTH", { state: "gone" });
});

test("the holdings sort by a title, and turn around with a second press", async () => {
  const app = await start(desktop);
  await app.press("label:Sort by stock");
  const down = held(app);
  expect(down).toEqual([...down].sort());
  await app.press("label:Sort by stock");
  expect(held(app)).toEqual([...down].reverse());
});

test("hidden amounts leave no dollars on the page, and come back", async () => {
  const app = await start(desktop);
  const dollars = () => app.texts().filter((t) => /\$\d/.test(t));
  expect(dollars().length).toBeGreaterThan(10);
  await app.press("label:Hide amounts");
  expect(dollars()).toEqual([]);
  await app.press("label:Show amounts");
  expect(dollars().length).toBeGreaterThan(10);
});

test("a marketable buy fills at once and becomes a position", async () => {
  const app = await start(desktop);
  await app.press("label:Orbex Freight");
  await app.waitFor("Order book");
  expect(app.shows("Your position")).toBe(false);
  await app.press("Buy");
  await app.waitFor("Buy ORBX");
  // Well over the last price: it crosses.
  for (let i = 0; i < 3; i++) await app.press("label:Raise the price");
  await app.press("Review buy");
  await app.press("Place buy order");
  await app.waitFor("Your position");
  await app.press("label:Portfolio");
  await app.waitFor("Bought 100 ORBX");
  expect(held(app)).toContain("ORBX");
  expect(app.texts()).toContain("8 stocks");
});

test("a limit away from the price waits, holds its cash and can be cancelled", async () => {
  const app = await start(desktop);
  await app.press("label:Orbex Freight");
  await app.press("Buy");
  await app.waitFor("Buy ORBX");
  const power = () => app.texts().find((t) => t.endsWith("buying power"))?.replace(/^.* of /, "");
  const before = power();
  for (let i = 0; i < 40; i++) await app.press("label:Lower the price");
  await app.press("Review buy");
  await app.press("Place buy order");
  await app.waitFor("Buy ORBX", { state: "gone" });
  await app.press("Buy");
  await app.waitFor("Buy ORBX");
  expect(power()).not.toBe(before);
  await app.keyboard.press("escape");
  await app.press("label:Portfolio");
  await app.waitFor("Buy 100 ORBX");
  await app.press("label:Cancel the order for ORBX");
  await app.waitFor("Cancelled");
  expect(held(app)).not.toContain("ORBX");
});

test("an order the account cannot cover says why and cannot be reviewed", async () => {
  const app = await start(desktop);
  await app.press("label:Orbex Freight");
  await app.press("Sell");
  await app.waitFor("You hold no ORBX to sell");
  expect(app.enabled("label:Review sell")).toBe(false);
});

test("a phone pushes the portfolio, and a stock over it", async () => {
  const app = await start(phone);
  expect(app.shows("Total value")).toBe(false);
  await app.press("label:Portfolio");
  await app.waitFor("Total value");
  await app.press("label:Open Kelpwise Foods >> nth=0");
  await app.waitFor("Order book");
  await app.waitFor("Your position");
});

/** An account over a market that stands still; `at` moves a stock's price and ticks once. */
const still = () => {
  const market = createMarket();
  const fills: Order[] = [];
  const account = createAccount(market, (o) => void fills.push(o));
  const find = (code: string) => market.stocks.find((s) => s.code === code)!;
  const at = (code: string, last: number) => {
    const stock = find(code);
    stock.quote.set({ ...stock.quote(), last });
    // The account reads prices on every fifth tick.
    market.ticks.set(market.ticks() + 5);
  };
  const held = (code: string) => account.positions().find((p) => p.stock.code === code);
  const gains = () => [...account.gains().values()].reduce((sum, g) => sum + g, 0);
  return { market, account, fills, find, at, held, gains };
};

test("an order that fills after a sale opens a position at its own price", () => {
  const { account, fills, find, at, held } = still();
  const stock = find("HRBR");
  at("HRBR", 30);
  account.place(stock, "buy", 100, 29);
  account.place(stock, "sell", 500, 30);
  expect(held("HRBR")).toBe(undefined);
  at("HRBR", 28.5);
  expect(fills.map((o) => o.fill)).toEqual([28.5]);
  expect(held("HRBR")?.shares).toBe(100);
  // The fill and its fee of $1, the least.
  expect(held("HRBR")!.cost).toBeCloseTo(28.51, 6);
});

test("the stocks' gains today add up to the account's, bought and sold today too", () => {
  const { account, find, at, gains } = still();
  const total = () => account.value() - account.previous();
  expect(gains()).toBeCloseTo(total(), 4);
  const orbx = find("ORBX");
  at("ORBX", orbx.quote().prevClose * 1.05);
  account.place(orbx, "buy", 400, orbx.quote().last);
  // It rose before it was bought: only the fee counts.
  expect(account.gains().get(orbx)!).toBeCloseTo(-400 * orbx.quote().last * 0.0003, 4);
  const hrbr = find("HRBR");
  account.place(hrbr, "sell", 500, 1);
  at("HRBR", 40);
  expect(account.gains().has(hrbr)).toBe(true);
  expect(gains()).toBeCloseTo(total(), 4);
});

test("a filled order cannot be cancelled, and sold shares are spoken for once", () => {
  const { account, find, at, held } = still();
  const stock = find("HRBR");
  at("HRBR", 30);
  const waiting = account.place(stock, "sell", 500, 31);
  expect(account.sellable(stock)).toBe(0);
  at("HRBR", 31);
  const cash = account.cash();
  account.cancel(waiting);
  expect(account.cash()).toBe(cash);
  expect(held("HRBR")).toBe(undefined);
});

test("the days run up to yesterday, each opening where the one before closed", () => {
  for (const { days, quote } of createMarket().stocks) {
    expect(days.map((d) => d.t)).toEqual(Array.from({ length: 120 }, (_, i) => 120 - i));
    expect(days[119].c).toBeCloseTo(quote().prevClose, 6);
    for (let i = 1; i < days.length; i++) expect(days[i].o).toBeCloseTo(days[i - 1].c, 6);
  }
});

test("the candles of earlier sessions add up to their days", () => {
  for (const stock of createMarket().stocks) {
    for (const span of [60, 300, 900]) {
      const all = sessionsBefore(stock, 2, span);
      expect(all.length).toBe((2 * SESSION * 60) / span);
      for (const day of [2, 1]) {
        const own = all.filter((c) => c.day === day), whole = stock.days[120 - day];
        expect(own[0].t).toBe(OPEN);
        expect(own[0].o).toBeCloseTo(whole.o, 6);
        expect(own[own.length - 1].c).toBeCloseTo(whole.c, 6);
        expect(Math.max(...own.map((c) => c.h))).toBeCloseTo(whole.h, 6);
        expect(Math.min(...own.map((c) => c.l))).toBeCloseTo(whole.l, 6);
        for (const c of own) expect(c.l <= Math.min(c.o, c.c) && c.h >= Math.max(c.o, c.c)).toBe(true);
      }
    }
  }
});

test("every period shows the same earlier session, however long the market has run", () => {
  for (const stock of createMarket().stocks) {
    const minutes = sessionsBefore(stock, 1, 60);
    stock.anchor *= 1.01;
    const fives = sessionsBefore(stock, 1, 300);
    expect(fives.map((c) => c.c)).toEqual(minutes.filter((_, i) => i % 5 === 4).map((c) => c.c));
  }
});

test("ten sessions of every stock have a price in every minute", () => {
  for (const stock of createMarket().stocks) {
    expect(sessionsBefore(stock, 10, 60).every((c) => c.l > 0 && c.h >= c.l && c.v > 0)).toBe(true);
  }
});

test("another period lets go of the candle under the pointer", async () => {
  const app = await start(desktop);
  await app.press("label:Kelpwise Foods");
  await app.press("1m");
  await app.hover("label:KLPW 1m chart");
  await app.press("1D");
  await app.waitFor("label:KLPW 1D chart");
  expect(app.texts().some((t) => /^O /.test(t))).toBe(false);
  await app.hover("label:KLPW 1D chart");
  await app.wait(200);
  expect(app.texts().some((t) => /^O /.test(t))).toBe(true);
  expect(app.texts().some((t) => t.includes("NaN"))).toBe(false);
});

test("a change that reads as zero takes neither color", () => {
  expect(percentTone(-0.004)).toBe(percentTone(0));
  expect(percentTone(0.004)).toBe(percentTone(0));
  expect(percentTone(-0.006)).not.toBe(percentTone(0));
});

test("a stock's columns fill up beside each other, however many levels the book shows", async () => {
  const app = await start(desktop);
  await app.press("label:Orbex Freight");
  await app.waitFor("Order book");
  const height = (label: string) => app.layout(`label:${label}`)!.height;
  const show = async (levels: string) => {
    await app.press("label:Levels shown");
    await app.press(levels);
    await app.wait(600);
  };
  // A short book leaves the tape room for more trades.
  await show("1 level");
  expect(height("Depth chart")).toBeCloseTo(120, 0);
  expect(height("Recent trades")).toBeGreaterThan(12 * 28);
  // A long one is what the depth chart grows beside.
  await show("10 levels");
  expect(height("Recent trades")).toBeCloseTo(8 * 28, 0);
  expect(height("Depth chart")).toBeGreaterThan(200);
});

test("a day before today moves about as far as today does", () => {
  const reach = (candles: { h: number; l: number; c: number }[]) => candles.reduce((sum, m) => sum + (m.h - m.l) / m.c, 0) / candles.length;
  const { stocks } = createMarket();
  const ratio = stocks.map((s) => reach(sessionsBefore(s, 1, 60)) / reach(s.minutes()));
  expect(ratio.reduce((a, b) => a + b, 0) / ratio.length).toBeGreaterThan(0.4);
});
