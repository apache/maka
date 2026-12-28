import { Canvas, type CanvasRenderingContext2D, computed, effect, type JSX, signal, Text, token, View } from "nsh";
import { createAnimatedValue } from "nsh";
import { plotTooltip } from "../../../nsh-gallery-ui/look/plot";
import { colors, Legend, Segmented } from "../../ui";
import { type Candle, compact, dateOf, merge, OPEN, percentTone, price, SESSION, sessionsBefore, type Stock, signed, time, toneOf } from "./market";
import { alpha, Block, calm, dashed, grid, pulse, scrub, stepOf } from "./parts";

export type Period = "intraday" | "1m" | "5m" | "15m" | "1D";
const periods: { value: Period; label: string }[] = [
  { value: "intraday", label: "Intraday" },
  { value: "1m", label: "1m" },
  { value: "5m", label: "5m" },
  { value: "15m", label: "15m" },
  { value: "1D", label: "1D" },
];
const averages = [
  {
    n: 5,
    get color() {
      return colors.warn;
    },
  },
  {
    n: 10,
    get color() {
      return colors.info;
    },
  },
  {
    n: 20,
    get color() {
      return token("violet");
    },
  },
];
/** Candle bodies (points) by period. */
const bodies: Record<Period, number> = { intraday: 1, "1m": 5, "5m": 7, "15m": 9, "1D": 5 };
/** Candles between two dates or times on the axis, from the densest, counted from the session's open so the times are round. */
const marks: Record<Period, number[]> = { intraday: [5, 10, 15, 30, 60], "1m": [10, 15, 30, 60], "5m": [6, 12, 24], "15m": [4, 8, 16], "1D": [10, 20, 40] };
/** The least width between two of them. */
const MARK_GAP = 84;
const pad = { left: 0, right: 54, top: 8, bottom: 20 };
/** The crosshair's time, on the axis. */
const PILL = 52;
/** The readout's width. */
const READOUT = 152;
const HEIGHT = 236;

/** Seconds in a candle of a period within the day. */
const spans = { "1m": 60, "5m": 300, "15m": 900 };
/** The sessions before today behind them: enough to fill a wide plot. */
const before = { "1m": 1, "5m": 2, "15m": 6 };

/** The candles of a period: today's minutes merged behind the sessions
 * before, or the days with today last. */
function candles(stock: Stock, period: Period): Candle[] {
  const minutes = stock.minutes();
  if (period === "intraday") return minutes;
  if (period === "1D") {
    const q = stock.quote();
    const today = { t: 0, o: q.open, h: q.high, l: q.low, c: q.last, v: q.volume, a: q.turnover / q.volume };
    return [...stock.days, today];
  }
  return [...sessionsBefore(stock, before[period], spans[period]), ...merge(minutes, spans[period])];
}

/** The mean close of the `n` candles ending at `i` (null before there are `n`). */
function average(data: Candle[], i: number, n: number) {
  if (i < n - 1) return null;
  let sum = 0;
  for (let k = i - n + 1; k <= i; k++) sum += data[k].c;
  return sum / n;
}

/** A polyline through `n` points. */
function line(cx: CanvasRenderingContext2D, n: number, x: (i: number) => number, y: (i: number) => number) {
  cx.beginPath();
  cx.moveTo(x(0), y(0));
  for (let i = 1; i < n; i++) cx.lineTo(x(i), y(i));
}

/** A candle's time or date, as short as the axis takes. */
const label = (c: Candle, period: Period) => (period === "1D" ? (c.t === 0 ? "Today" : dateOf(c.t)) : time(c.t, false));
/** The same with an earlier session's date. */
const moment = (c: Candle, period: Period) => (c.day ? `${dateOf(c.day)}, ${label(c, period)}` : label(c, period));

/** The plot's width from which the periods and three averages of a three-digit price fit in a row. */
const BESIDE = 560;

/** The geometry of one drawing. */
interface Frame {
  first: number;
  count: number;
  lo: number;
  hi: number;
  mainH: number;
  volTop: number;
  volH: number;
  plotW: number;
}

/**
 * The stock's chart: the intraday line, green above the previous close and red
 * below it, with its average price, or candles with MA5 / 10 / 20, both over
 * volume. Rest the pointer on it or drag sideways for the crosshair: its
 * lines move natively, its price and time are on the axes and the readout
 * floats beside it.
 * The plot is 236 pt tall unless `height` says otherwise; `children` go
 * under it, on the same surface.
 */
export function Chart(props: { stock: Stock; running: () => boolean; height?: number; children?: JSX.Element }) {
  const period = signal<Period>("intraday");
  const cursor = signal<number | null>(null);
  const width = signal(0);
  const live = pulse(props.running);
  // The live point's ring, built once: redraws reuse the same animated nodes.
  const ringAlpha = live.interpolate({ inputRange: [0, 1], outputRange: [0.45, 0] });
  const ringScale = live.interpolate({ inputRange: [0, 1], outputRange: [3 / 13, 1] });
  // Where the live point is: its ring is a view over the canvas, so the
  // pulse animates natively instead of redrawing the chart every frame.
  const liveX = createAnimatedValue(0);
  const liveY = createAnimatedValue(0);
  // The minutes are one array mutated in place: every run is a change.
  const data = computed(() => candles(props.stock, period()), { equals: false });
  const step = () => bodies[period()] + 2;
  const intraday = () => period() === "intraday";
  /** Minutes the intraday axis spans: the session so far (an hour at
   * least) and a narrow margin ahead, never past the close. */
  const span = () => Math.min(SESSION, Math.ceil(Math.max(60, data().length) * 1.06));
  /** The candles shown: today's minutes intraday, else the newest that fit. */
  const view = () => {
    if (intraday()) return { first: 0, count: span() };
    const count = Math.max(1, Math.floor((width() - pad.left - pad.right) / step()));
    return { first: Math.max(0, data().length - count), count };
  };
  const X = (i: number) => {
    const plotW = width() - pad.left - pad.right;
    if (intraday()) return pad.left + ((i + 0.5) / span()) * plotW;
    return pad.left + (i - view().first) * step() + step() / 2;
  };
  // Redrawn on every tick: about a second to settle after the data narrows.
  const scale = calm(0.06);
  effect(() => {
    period();
    scale.reset();
  });

  // The crosshair: two hairlines and a dot placed by animated values.
  const centerX = createAnimatedValue(0);
  const cy = createAnimatedValue(0);
  /** The time's pill, kept inside the plot. */
  const pillX = createAnimatedValue(0);
  const shown = createAnimatedValue(0);
  const pick = (x: number | null) => {
    if (x === null) {
      cursor.set(null);
      shown.timing(0, { duration: 180 });
      return;
    }
    const d = data();
    const plotW = width() - pad.left - pad.right;
    const { first } = view();
    const raw = intraday() ? Math.floor(((x - pad.left) / plotW) * span()) : first + Math.floor((x - pad.left) / step());
    const i = Math.max(first, Math.min(d.length - 1, raw));
    if (cursor() === null) shown.timing(1, { duration: 140 });
    // The drawing this causes puts the crosshair in place.
    cursor.set(i);
  };
  /** The candle the pointer reads: the oldest shown once its own has scrolled away. */
  const pointed = () => {
    const i = cursor();
    return i === null ? null : Math.max(view().first, Math.min(data().length - 1, i));
  };
  const focus = () => {
    const d = data();
    return d[pointed() ?? d.length - 1];
  };
  const p = (v: number) => price(v, props.stock);
  const prevClose = () => props.stock.quote().prevClose;
  /** What the readout's change is from: the previous close, or a candle's from the one before it. */
  const from = () => {
    if (intraday()) return prevClose();
    const d = data(), i = pointed() ?? d.length - 1;
    return i > 0 ? d[i - 1].c : d[i].o;
  };
  /** The readout's left edge: beside the cursor, flipped near the right. */
  const readoutLeft = () => {
    const i = pointed();
    if (i === null) return 0;
    const x = X(i);
    return x > width() / 2 ? Math.max(0, x - READOUT - 10) : Math.min(width() - READOUT, x + 10);
  };

  /** Names a high (`side` -1, over it) or a low (1, under it), inside the plot. */
  const extreme = (cx: CanvasRenderingContext2D, f: Frame, x: number, y: number, text: string, side: 1 | -1) => {
    cx.font = "11px system-ui";
    const half = cx.measureText(text).width / 2;
    cx.fillStyle = colors.muted;
    cx.textAlign = "center";
    cx.textBaseline = "middle";
    cx.fillText(text, Math.max(pad.left + half, Math.min(pad.left + f.plotW - half, x)), y + side * 10);
  };

  /** The volume's bars, the one under the pointer full, and the most of them on the axis. */
  const drawVolume = (cx: CanvasRenderingContext2D, f: Frame, end: number, width: number) => {
    const d = data();
    let most = 0;
    for (let i = f.first; i < end; i++) most = Math.max(most, d[i].v);
    const bar = intraday() ? Math.max(1, (f.plotW / span()) * 0.68) : bodies[period()];
    const r = Math.min(1.5, bar / 3);
    for (let i = f.first; i < end; i++) {
      const c = d[i];
      const h = Math.max(1, (c.v / (most || 1)) * f.volH);
      cx.fillStyle = alpha(c.c >= c.o ? colors.up : colors.down, pointed() === i ? 0.95 : 0.45);
      cx.beginPath();
      cx.roundRect(X(i) - bar / 2, f.volTop + f.volH - h, bar, h, [r, r, 0, 0]);
      cx.fill();
    }
    cx.fillStyle = colors.faint;
    cx.textAlign = "right";
    cx.textBaseline = "top";
    cx.fillText(compact(most), width, f.volTop);
  };

  /** The times or dates along the axis, at round candles, a hairline up from each. */
  const drawTimes = (cx: CanvasRenderingContext2D, f: Frame, end: number) => {
    const d = data();
    const slot = intraday() ? f.plotW / span() : step();
    const steps = marks[period()];
    const every = steps.find((n) => n * slot >= MARK_GAP) ?? steps[steps.length - 1];
    // Intraday the axis is ahead of the data.
    const last = intraday() ? f.count : end;
    const p = period();
    const within = p === "1m" || p === "5m" || p === "15m";
    cx.textBaseline = "top";
    for (let i = f.first; i < last; i++) {
      // Its place in its session: the first is dated, and nothing crowds the next one's date.
      const k = within ? (d[i].t - OPEN) / spans[p] : i;
      if (k % every) continue;
      if (within && k && ((SESSION * 60) / spans[p] - k) * slot < MARK_GAP * 0.7) continue;
      const x = X(i);
      const text = intraday() ? time(OPEN + i * 60, false) : within && !k ? dateOf(d[i].day ?? 0) : label(d[i], p);
      const half = cx.measureText(text).width / 2;
      if (x + half > pad.left + f.plotW) break;
      cx.strokeStyle = grid();
      cx.beginPath();
      cx.moveTo(x, pad.top);
      cx.lineTo(x, f.volTop + f.volH);
      cx.stroke();
      // The crosshair's pill takes the place of a label it would touch.
      const at = pointed();
      if (at !== null && Math.abs(X(at) - x) < PILL / 2 + half + 4) continue;
      cx.fillStyle = colors.faint;
      cx.textAlign = "center";
      cx.fillText(text, Math.max(pad.left + half, x), f.volTop + f.volH + 6);
    }
  };

  const drawIntraday = (cx: CanvasRenderingContext2D, plotW: number, f: Frame) => {
    const d = data();
    const Y = (v: number) => pad.top + ((f.hi - v) / (f.hi - f.lo)) * f.mainH;
    const now = X(d.length - 1);
    const last = d[d.length - 1].c;
    const tone = toneOf(last - prevClose());
    const base = Y(prevClose()), foot = pad.top + f.mainH;
    dashed(cx, pad.left, pad.left + plotW, base, colors.faint);
    // The line and its fill down or up to the previous close: gains over it, losses under it.
    cx.lineJoin = "round";
    for (const [color, top, bottom, far] of [[colors.up, 0, base, pad.top], [colors.down, base, foot + 2, foot]] as const) {
      if (bottom <= top) continue;
      cx.save();
      cx.beginPath();
      cx.rect(pad.left, top, plotW, bottom - top);
      cx.clip();
      const fill = cx.createLinearGradient(0, far, 0, base);
      fill.addColorStop(0, alpha(color, 0.26));
      fill.addColorStop(1, alpha(color, 0.04));
      line(cx, d.length, X, (i) => Y(d[i].c));
      cx.lineTo(now, base);
      cx.lineTo(X(0), base);
      cx.closePath();
      cx.fillStyle = fill;
      cx.fill();
      line(cx, d.length, X, (i) => Y(d[i].c));
      cx.strokeStyle = color;
      cx.lineWidth = 1.75;
      cx.stroke();
      cx.restore();
    }
    // The day's average price.
    line(cx, d.length, X, (i) => Y(d[i].a));
    cx.strokeStyle = colors.warn;
    cx.lineWidth = 1.1;
    cx.stroke();
    // The highest and the lowest close.
    let hi = 0, lo = 0;
    for (let i = 1; i < d.length; i++) {
      if (d[i].c > d[hi].c) hi = i;
      if (d[i].c < d[lo].c) lo = i;
    }
    extreme(cx, f, X(hi), Y(d[hi].c), p(d[hi].c), -1);
    extreme(cx, f, X(lo), Y(d[lo].c), p(d[lo].c), 1);
    // The live point, pulsing natively.
    const ly = Y(last);
    liveX.set(now);
    liveY.set(ly);
    cx.fillStyle = tone;
    cx.beginPath();
    cx.arc(now, ly, 3, 0, Math.PI * 2);
    cx.fill();
  };

  const drawCandles = (cx: CanvasRenderingContext2D, f: Frame) => {
    const d = data();
    const Y = (v: number) => pad.top + ((f.hi - v) / (f.hi - f.lo)) * f.mainH;
    const body = bodies[period()];
    const end = Math.min(d.length, f.first + f.count);
    for (let i = f.first; i < end; i++) {
      const c = d[i];
      const x = X(i);
      const color = c.c >= c.o ? colors.up : colors.down;
      cx.strokeStyle = color;
      cx.lineWidth = 1;
      cx.beginPath();
      cx.moveTo(x, Y(c.h));
      cx.lineTo(x, Y(c.l));
      cx.stroke();
      const top = Y(Math.max(c.o, c.c));
      const h = Math.max(1, Y(Math.min(c.o, c.c)) - top);
      // Rounded at both ends; a rising body is hollow, its edge inside the same outline.
      const r = Math.min(2, body / 2, h / 2);
      const up = c.c >= c.o && h > 1 && body > 1;
      cx.beginPath();
      if (up) cx.roundRect(x - body / 2 + 0.5, top + 0.5, body - 1, h - 1, Math.max(0, r - 0.5));
      else cx.roundRect(x - body / 2, top, body, h, r);
      cx.fillStyle = up ? colors.surface : color;
      cx.fill();
      if (up) cx.stroke();
    }
    cx.lineWidth = 1.2;
    cx.lineJoin = "round";
    for (const a of averages) {
      cx.strokeStyle = a.color;
      cx.beginPath();
      let started = false;
      for (let i = f.first; i < end; i++) {
        const v = average(d, i, a.n);
        if (v === null) continue;
        if (started) cx.lineTo(X(i), Y(v));
        else cx.moveTo(X(i), Y(v));
        started = true;
      }
      cx.stroke();
    }
    let hi = f.first, lo = f.first;
    for (let i = f.first; i < end; i++) {
      if (d[i].h > d[hi].h) hi = i;
      if (d[i].l < d[lo].l) lo = i;
    }
    extreme(cx, f, X(hi), Y(d[hi].h), p(d[hi].h), -1);
    extreme(cx, f, X(lo), Y(d[lo].l), p(d[lo].l), 1);
  };

  /** Two figures side by side in the readout, their columns aligned over rows. */
  const figures = (pair: [string, () => string][]) => (
    <View style={{ flexDirection: "row", gap: 8 }}>
      <Each of={pair}>
        {(f) => (
          <Text style={{ flex: 1, numberOfLines: 1, fontSize: 11, color: colors.muted, fontVariant: ["tabular-nums"] }}>
            {f()[0]} <Text style={{ fontSize: 11, color: colors.text, fontVariant: ["tabular-nums"] }}>{f()[1]()}</Text>
          </Text>
        )}
      </Each>
    </View>
  );
  /** The legend beside the periods, where a card has room for both. */
  const beside = computed(() => !!props.height && (!width() || width() >= BESIDE));
  const legend = () => (
    <View style={{ flexDirection: "row", flexWrap: "wrap", columnGap: 14, rowGap: 6 }}>
      <If
        when={intraday()}
        else={
          <Each of={averages}>
            {(a) => {
              const v = () => average(data(), pointed() ?? data().length - 1, a().n);
              return <Legend color={a().color} label={`MA${a().n}`} value={v() === null ? "–" : p(v()!)} />;
            }}
          </Each>
        }
      >
        <Legend color={toneOf(focus().c - prevClose())} label="Price" value={p(focus().c)} />
        <Legend color={colors.warn} label="Avg" value={p(focus().a)} />
        <Legend color={colors.faint} label="Vol" value={compact(focus().v)} />
      </If>
    </View>
  );
  return (
    <Block
      flush
      head={
        <>
          {/* As wide as its labels beside the legend; across the row over it. */}
          <View style={{ flexShrink: 0, flexGrow: beside() ? 0 : 1, marginStart: -5 }}>
            <Segmented options={periods} value={period()} onChange={(v) => { pick(null); period.set(v); }} size="small" fill={!beside()} />
          </View>
          <If when={beside()}>
            <View style={{ flex: 1 }} />
            {legend()}
          </If>
        </>
      }
    >
      <If when={!beside()}>
        <View style={{ paddingHorizontal: 13, paddingTop: 12 }}>{legend()}</View>
      </If>
      <View style={{ height: props.height ?? HEIGHT, margin: 13 }}>
        <Canvas
          style={{ height: props.height ?? HEIGHT }}
          onLayout={(e) => width.set(e.bounds.size.width)}
          {...scrub(pick)}
          accessibilityLabel={`${props.stock.code} ${period()} chart`}
          draw={(cx, { width, height }) => {
            const d = data();
            const { first, count } = view();
            const end = Math.min(d.length, first + count);
            if (end <= first) return;
            const plotW = width - pad.left - pad.right;
            const volH = 40;
            const mainH = height - pad.top - pad.bottom - volH - 12;
            const volTop = pad.top + mainH + 12;
            let lo = intraday() ? prevClose() : Infinity, hi = intraday() ? prevClose() : -Infinity;
            for (let i = first; i < end; i++) {
              lo = Math.min(lo, d[i].l);
              hi = Math.max(hi, d[i].h);
            }
            // Room for the names of the high and the low.
            const margin = (hi - lo) * 0.13 || hi * 0.01;
            // Intraday the range is the day's, which only widens; candles
            // scroll, so their range eases in rather than jumping.
            const range = intraday() ? { lo: lo - margin, hi: hi + margin } : scale.fit(lo - margin, hi + margin);
            const f: Frame = { first, count, lo: range.lo, hi: range.hi, mainH, volTop, volH, plotW };
            const Y = (v: number) => pad.top + ((f.hi - v) / (f.hi - f.lo)) * mainH;

            const last = d[d.length - 1].c;
            const ly = Math.max(pad.top + 8, Math.min(pad.top + mainH - 8, Y(last)));

            // The grid and the price axis, at round figures (percent from the
            // close intraday, whose own line is the zero); a figure a tag
            // would cover, the last price's or the crosshair's, is left out.
            cx.font = "11px system-ui";
            cx.textBaseline = "middle";
            cx.textAlign = "left";
            cx.lineWidth = 1;
            const at = pointed();
            const cross = at !== null && at < d.length ? Y(d[at].c) : null;
            // The last price's tag steps aside for the crosshair's, below it where the canvas ends above.
            const tagY = cross !== null && Math.abs(ly - cross) < 20 ? cross + (ly >= cross || cross < 29 ? 20 : -20) : ly;
            const unit = intraday() ? prevClose() / 100 : 1;
            const zero = intraday() ? prevClose() : 0;
            const gap = Math.max(stepOf((f.hi - f.lo) / unit, height > 260 ? 5 : 3), intraday() ? 0.01 : props.stock.tick);
            for (let k = Math.ceil((f.lo - zero) / unit / gap); zero + k * gap * unit <= f.hi; k++) {
              const y = Y(zero + k * gap * unit);
              if (k || !intraday()) {
                cx.strokeStyle = grid();
                cx.beginPath();
                cx.moveTo(pad.left, y);
                cx.lineTo(pad.left + plotW, y);
                cx.stroke();
              }
              if (Math.abs(y - tagY) < 16 || (cross !== null && Math.abs(y - cross) < 16)) continue;
              cx.fillStyle = colors.faint;
              cx.textAlign = "right";
              cx.fillText(!intraday() ? p(k * gap) : k ? `${signed(k * gap, gap < 0.1 ? 2 : 1)}%` : "0%", width, y);
            }
            cx.strokeStyle = grid();
            cx.beginPath();
            cx.moveTo(pad.left, volTop + volH);
            cx.lineTo(pad.left + plotW, volTop + volH);
            cx.stroke();

            drawTimes(cx, f, end);
            drawVolume(cx, f, end, width);
            if (intraday()) drawIntraday(cx, plotW, f);
            else drawCandles(cx, f);

            // The last price on the axis.
            const tone = toneOf(intraday() ? last - prevClose() : last - d[d.length - 1].o);
            if (!intraday()) dashed(cx, pad.left, pad.left + plotW, ly, alpha(tone, 0.7), [3, 3]);
            cx.fillStyle = tone;
            cx.beginPath();
            cx.roundRect(pad.left + plotW + 2, tagY - 9, pad.right - 2, 18, 5);
            cx.fill();
            cx.fillStyle = colors.surface;
            cx.textAlign = "center";
            cx.textBaseline = "middle";
            cx.font = "600 11px system-ui";
            cx.fillText(p(last), pad.left + plotW + 2 + (pad.right - 2) / 2, tagY);

            // The crosshair stays on its candle as the chart moves under it.
            if (at !== null && cross !== null) {
              const x = X(at);
              centerX.set(x);
              pillX.set(Math.max(pad.left + PILL / 2, Math.min(pad.left + plotW - PILL / 2, x)));
              cy.set(cross);
            }
          }}
        />
        <If when={intraday()}>
          <View
            style={{
              pointerEvents: "none",
              position: "absolute",
              top: -13,
              left: -13,
              width: 26,
              height: 26,
              borderRadius: 13,
              backgroundColor: toneOf(data()[data().length - 1].c - prevClose()),
              opacity: ringAlpha,
              translate: [liveX, liveY],
              scale: ringScale,
            }}
          />
        </If>
        {/* The crosshair over the canvas, moved by animated values. */}
        <View style={{ pointerEvents: "none", position: "absolute", top: 0, left: 0, right: 0, bottom: 0, opacity: shown }}>
          <View
            style={{
              position: "absolute",
              top: pad.top,
              bottom: pad.bottom,
              left: 0,
              width: 1,
              backgroundColor: colors.muted,
              translate: [centerX, 0],
            }}
          />
          <View
            style={{
              position: "absolute",
              left: pad.left,
              right: pad.right,
              top: 0,
              height: 1,
              backgroundColor: alpha(colors.muted, 0.6),
              translate: [0, cy],
            }}
          />
          <View
            style={{
              position: "absolute",
              top: -4,
              left: -4,
              width: 9,
              height: 9,
              borderRadius: 4.5,
              backgroundColor: colors.text,
              borderWidth: 2,
              borderColor: colors.surface,
              translate: [centerX, cy],
            }}
          />
          <If when={pointed() !== null}>
            {/* Its price and its time, on the axes. */}
            <View style={{ position: "absolute", top: -9, right: 0, width: pad.right - 2, height: 18, borderRadius: 5, alignItems: "center", justifyContent: "center", backgroundColor: colors.text, translate: [0, cy] }}>
              <Text style={{ fontSize: 11, fontWeight: "600", color: colors.surface, fontVariant: ["tabular-nums"] }}>{p(focus().c)}</Text>
            </View>
            <View style={{ position: "absolute", bottom: 0, left: -PILL / 2, width: PILL, height: 18, borderRadius: 5, alignItems: "center", justifyContent: "center", backgroundColor: colors.text, translate: [pillX, 0] }}>
              <Text style={{ numberOfLines: 1, fontSize: 11, fontWeight: "600", color: colors.surface, fontVariant: ["tabular-nums"] }}>{label(focus(), period())}</Text>
            </View>
          </If>
          {/* A phone's intraday line is as small as the card: the legend and the axes read it out. */}
          <If when={pointed() !== null && (props.height || !intraday())}>
            <View
              style={{
                position: "absolute",
                top: pad.top + 2,
                left: readoutLeft(),
                width: READOUT,
                ...plotTooltip(),
                gap: 3,
              }}
            >
              <Text style={{ fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>{moment(focus(), period())}</Text>
              <Text style={{ fontSize: 17, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>
                {p(focus().c)}
                <Text style={{ fontSize: 12, fontWeight: "400", fontVariant: ["tabular-nums"], color: percentTone((focus().c / from() - 1) * 100) }}>
                  {" "}
                  {signed(((focus().c - from()) / from()) * 100)}%
                </Text>
              </Text>
              <If
                when={intraday()}
                else={
                  <>
                    {figures([["O", () => p(focus().o)], ["H", () => p(focus().h)]])}
                    {figures([["L", () => p(focus().l)], ["V", () => compact(focus().v)]])}
                  </>
                }
              >
                {figures([["Avg", () => p(focus().a)], ["Vol", () => compact(focus().v)]])}
              </If>
            </View>
          </If>
        </View>
      </View>
      {props.children}
    </Block>
  );
}
