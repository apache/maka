import { Canvas, computed, createAnimatedValue, effect, reduceMotion, signal, Text, View } from "nsh";
import { plotTooltip } from "../../../nsh-gallery-ui/look/plot";
import { colors } from "../../ui";
import type { Order, Point, Range } from "./account";
import { dateOf, price, signed, time, toneOf } from "./market";
import { alpha, amountsHidden, dashed, grid, scrub, sharesOf, stepOf, usd, usdSigned } from "./parts";

const pad = { left: 0, right: 58, top: 14 };
/** Under the plot: the orders' badges, the change per step, the dates. */
const ORDERS = 30;
const CHANGES = 34;
const DATES = 22;
/** An order's badge. */
const BADGE = 9;

/**
 * The account's value over a range: the line over its wash, the value it
 * started from dashed, the highest and the lowest named, the orders dotted,
 * the value now on the axis; under it the orders filled along the way, then
 * each step's change as a bar. The pointer reads out any moment and dims
 * what came after it. While amounts are hidden the axis is in percent.
 */
export function ValueChart(props: { points: () => Point[]; range: Range; height: number }) {
  const width = signal(0);
  const points = () => props.points();
  const first = () => points()[0].value;
  const plotW = () => width() - pad.left - pad.right;
  const X = (i: number) => pad.left + (i / Math.max(1, points().length - 1)) * plotW();
  const plotH = () => props.height - pad.top - ORDERS - CHANGES - DATES;
  const scale = computed(() => {
    let lo = Infinity, hi = -Infinity;
    for (const { value } of points()) {
      lo = Math.min(lo, value);
      hi = Math.max(hi, value);
    }
    // Room for the lowest value's name under the line.
    const span = hi - lo || hi * 0.01;
    return { lo: lo - span * 0.16, hi: hi + span * 0.12 };
  });
  const Y = (v: number) => pad.top + ((scale().hi - v) / (scale().hi - scale().lo)) * plotH();
  const axis = (v: number, step: number) => {
    if (amountsHidden()) return `${signed((v / first() - 1) * 100, 1)}%`;
    return `$${(v / 1000).toFixed(step >= 1000 ? 0 : step >= 100 ? 1 : 2)}K`;
  };
  const when = (i: number) => {
    const p = points()[i];
    if (props.range !== "1D") return p.day ? dateOf(p.day) : "Today";
    return i ? time(p.t, false) : "Previous close";
  };
  /** Orders whose badges would touch share one. */
  const badges = computed(() => {
    const out: { x: number; orders: Order[] }[] = [];
    points().forEach((p, i) => {
      if (!p.orders.length) return;
      const x = Math.max(BADGE + 1, Math.min(pad.left + plotW() - BADGE, X(i)));
      const near = out[out.length - 1];
      if (near && x - near.x < BADGE * 2 + 4) near.orders.push(...p.orders);
      else out.push({ x, orders: [...p.orders] });
    });
    return out;
  });

  // Another range fades in: its line has other points, so nothing to follow.
  const shownIn = createAnimatedValue(1);
  let range = props.range;
  effect(() => {
    if (props.range === range) return;
    range = props.range;
    if (reduceMotion()) return;
    shownIn.set(0.15);
    shownIn.timing(1, { duration: 260 });
  });

  const cursor = signal<number | null>(null);
  /** The readout's left edge: on the side with more room, and inside the chart. */
  const tipX = () => {
    const x = X(at());
    return Math.max(0, Math.min(width() - TIP, x > plotW() / 2 ? x - TIP - 12 : x + 12));
  };
  /** At the top; under the point where a narrow chart leaves it over the crosshair. */
  const tipY = () => {
    const x = X(at()), left = tipX();
    const covers = x > left - 6 && x < left + TIP + 6;
    return covers && Y(points()[at()].value) < pad.top + plotH() / 2 ? pad.top + plotH() - TIP_ROOM : pad.top;
  };
  const cx0 = createAnimatedValue(0);
  const cy0 = createAnimatedValue(0);
  const at = () => Math.min(cursor() ?? 0, points().length - 1);
  // The crosshair stays on its moment as the values under it change.
  effect(() => {
    if (cursor() === null) return;
    cx0.set(X(at()));
    cy0.set(Y(points()[at()].value));
  });
  const pick = (x: number | null) => {
    if (x === null || plotW() <= 0) return cursor.set(null);
    cursor.set(Math.max(0, Math.min(points().length - 1, Math.round(((x - pad.left) / plotW()) * (points().length - 1)))));
  };
  const change = () => {
    const i = at();
    return i ? points()[i].value - points()[i - 1].value : 0;
  };

  return (
    <View style={{ height: props.height }}>
      <Canvas
        style={{ height: props.height, opacity: shownIn }}
        onLayout={(e) => width.set(e.bounds.size.width)}
        {...scrub(pick)}
        accessibilityLabel={`Total value, ${props.range}: ${usd(points()[points().length - 1].value)}, ${signed((points()[points().length - 1].value / first() - 1) * 100)}%`}
        draw={(cx, { width }) => {
          const d = points();
          const n = d.length;
          const w = width - pad.left - pad.right;
          const bottom = pad.top + plotH();
          const now = d[n - 1].value;
          const tone = toneOf(now - d[0].value);
          const step = stepOf(scale().hi - scale().lo);
          const tag = Math.max(pad.top + 9, Math.min(bottom - 9, Y(now)));
          cx.font = "11px system-ui";
          cx.lineWidth = 1;
          cx.textBaseline = "middle";
          for (let v = Math.ceil(scale().lo / step) * step; v <= scale().hi; v += step) {
            const y = Y(v);
            cx.strokeStyle = grid();
            cx.beginPath();
            cx.moveTo(pad.left, y);
            cx.lineTo(pad.left + w, y);
            cx.stroke();
            if (Math.abs(y - tag) < 16) continue;
            cx.fillStyle = colors.faint;
            cx.textAlign = "right";
            cx.fillText(axis(v, step), width, y);
          }

          // What the gain is measured from.
          dashed(cx, pad.left, pad.left + w, Y(d[0].value), colors.faint);

          // The line over its wash.
          const line = () => {
            cx.moveTo(X(0), Y(d[0].value));
            for (let i = 1; i < n; i++) cx.lineTo(X(i), Y(d[i].value));
          };
          const wash = cx.createLinearGradient(0, pad.top, 0, bottom);
          wash.addColorStop(0, alpha(tone, 0.2));
          wash.addColorStop(1, alpha(tone, 0));
          cx.beginPath();
          line();
          cx.lineTo(X(n - 1), bottom);
          cx.lineTo(X(0), bottom);
          cx.closePath();
          cx.fillStyle = wash;
          cx.fill();
          cx.beginPath();
          line();
          cx.strokeStyle = tone;
          cx.lineWidth = 1.75;
          cx.lineJoin = "round";
          cx.stroke();
          cx.fillStyle = tone;
          cx.beginPath();
          cx.arc(X(n - 1), Y(now), 3.5, 0, Math.PI * 2);
          cx.fill();

          // The highest and the lowest value, each clear of the line's ends.
          let hi = 0, lo = 0;
          for (let i = 1; i < n; i++) {
            if (d[i].value > d[hi].value) hi = i;
            if (d[i].value < d[lo].value) lo = i;
          }
          for (const [i, name, dy] of [[hi, "High", -9], [lo, "Low", 11]] as const) {
            const text = `${name} ${axis(d[i].value, 100)}`;
            const half = cx.measureText(text).width / 2;
            cx.fillStyle = colors.muted;
            cx.textAlign = "center";
            cx.fillText(text, Math.max(pad.left + half, Math.min(pad.left + w - half, X(i))), Y(d[i].value) + dy);
          }

          // Where on the line each order traded.
          cx.lineWidth = 1.5;
          for (let i = 0; i < n - 1; i++) {
            const { orders } = d[i];
            if (!orders.length) continue;
            cx.fillStyle = colors.surface;
            cx.strokeStyle = orders.every((o) => o.side === "buy") ? colors.up : orders.every((o) => o.side === "sell") ? colors.down : colors.text;
            cx.beginPath();
            cx.arc(Math.max(pad.left + 4, X(i)), Y(d[i].value), 2.75, 0, Math.PI * 2);
            cx.fill();
            cx.stroke();
          }

          // The value now, on the axis.
          cx.fillStyle = tone;
          cx.beginPath();
          cx.roundRect(pad.left + w + 6, tag - 9, pad.right - 6, 18, 5);
          cx.fill();
          cx.fillStyle = colors.surface;
          cx.font = "600 11px system-ui";
          cx.textAlign = "center";
          cx.fillText(axis(now, 100), pad.left + w + 6 + (pad.right - 6) / 2, tag);

          // The orders.
          const oy = bottom + ORDERS / 2 + 2;
          cx.font = "600 10px system-ui";
          for (const b of badges()) {
            const one = b.orders.length === 1 ? b.orders[0] : null;
            cx.lineWidth = 1;
            cx.fillStyle = colors.surface;
            cx.strokeStyle = colors.fieldBorder;
            cx.beginPath();
            cx.arc(b.x, oy, BADGE, 0, Math.PI * 2);
            cx.fill();
            cx.stroke();
            cx.fillStyle = one ? (one.side === "buy" ? colors.up : colors.down) : colors.text;
            cx.fillText(one ? (one.side === "buy" ? "B" : "S") : `${b.orders.length}`, b.x, oy);
          }

          // Each step's change, from the middle.
          const mid = bottom + ORDERS + CHANGES / 2;
          let most = 0;
          for (let i = 1; i < n; i++) most = Math.max(most, Math.abs(d[i].value - d[i - 1].value));
          const bar = Math.max(1, Math.min(10, (w / n) * 0.66));
          for (let i = 1; i < n; i++) {
            const by = d[i].value - d[i - 1].value;
            const h = Math.max(1, (Math.abs(by) / (most || 1)) * (CHANGES / 2 - 3));
            cx.fillStyle = by >= 0 ? colors.up : colors.down;
            cx.fillRect(Math.min(X(i) - bar / 2, pad.left + w - bar), by >= 0 ? mid - h : mid, bar, h);
          }
          cx.font = "11px system-ui";
          cx.textAlign = "right";
          cx.fillStyle = colors.faint;
          cx.fillText("Orders", width, oy);
          cx.fillText(props.range === "1D" ? "Per min" : "Daily", width, mid);

          const marks = w > 420 ? 4 : 2;
          for (let k = 0; k <= marks; k++) {
            const i = Math.round((k / marks) * (n - 1));
            cx.textAlign = k === 0 ? "left" : k === marks ? "right" : "center";
            cx.fillText(props.range === "1D" ? time(d[Math.max(1, i)].t, false) : d[i].day ? dateOf(d[i].day) : "Today", X(i), props.height - DATES / 2 + 2);
          }
        }}
      />
      <If when={cursor() !== null}>
        <View style={{ pointerEvents: "none", position: "absolute", top: 0, left: 0, right: 0, bottom: 0 }}>
          {/* What came after the moment read out, dimmed. */}
          <View style={{ position: "absolute", top: 0, bottom: DATES, left: pad.left, width: plotW() + 1, overflow: "hidden" }}>
            <View style={{ position: "absolute", top: 0, bottom: 0, left: 0, width: plotW() + 1, backgroundColor: alpha(colors.surface, 0.6), translate: [cx0, 0] }} />
          </View>
          <View style={{ position: "absolute", top: pad.top, bottom: DATES, left: 0, width: 1, backgroundColor: alpha(colors.text, 0.22), translate: [cx0, 0] }} />
          <View style={{ position: "absolute", top: -5, left: -5, width: 11, height: 11, borderRadius: 5.5, borderWidth: 2, borderColor: colors.surface, backgroundColor: colors.text, translate: [cx0, cy0] }} />
          <View style={{ position: "absolute", top: tipY(), left: tipX(), width: TIP, ...plotTooltip(), gap: 3 }}>
            <Text style={{ fontSize: 11, fontWeight: "600", color: colors.muted, fontVariant: ["tabular-nums"] }}>{when(at())}</Text>
            <Text style={{ fontSize: 15, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>{usd(points()[at()].value)}</Text>
            <If when={at() > 0}>
              <Text style={{ fontSize: 12, color: toneOf(change()), fontVariant: ["tabular-nums"] }}>
                {usdSigned(change())} {props.range === "1D" ? "this minute" : "on the day"}
              </Text>
            </If>
            <Each of={points()[at()].orders}>
              {(o) => (
                <Text style={{ numberOfLines: 1, fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>
                  {o().side === "buy" ? "Bought" : "Sold"} {sharesOf(o().shares)} {o().stock.code} at {price(o().fill, o().stock)}
                </Text>
              )}
            </Each>
          </View>
        </View>
      </If>
    </View>
  );
}

/** The readout's width: a line about an order fits. */
const TIP = 190;
/** The height kept for it at the bottom: with a line about an order. */
const TIP_ROOM = 92;
