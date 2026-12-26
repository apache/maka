import { Canvas, createAnimatedValue, Easing, effect, untracked } from "nsh";
import { colors } from "../../ui";
import { type Stock, toneOf } from "./market";
import { alpha, calm } from "./parts";

/** Points a sparkline draws: few enough for a calm, readable curve. */
const SPARK_POINTS = 24;
/** Minutes each sparkline point averages over. */
const SPARK_SMOOTH = 4;
/** The newest point's ring at its widest: the canvas reaches this far past
 * the plot on every side, so the ring is never clipped. */
const RING = 6;
/** The newest point's radius. */
const DOT = 2.25;
/** The plot's size. */
const SPARK_W = 76;
const SPARK_H = 22;
/** The shortest time between two pulses of a row (ms): each one completes. */
const PULSE_GAP = 600;

/**
 * Today in 76 × 22 pt: a smooth line through a moving average of the
 * minutes' closes ending at the live price, a soft fill under it that
 * fades in from the left and down from the line, the previous close dotted
 * and a dot at the newest point that rings natively on each change. The y
 * range eases instead of jumping.
 */
export function Sparkline(props: { stock: Stock }) {
  const scale = calm(0.1);
  const ring = createAnimatedValue(1);
  const ringRadius = ring.interpolate({ inputRange: [0, 1], outputRange: [DOT, RING] });
  const haloAlpha = ring.interpolate({ inputRange: [0, 1], outputRange: [0.35, 0] });
  const strokeAlpha = ring.interpolate({ inputRange: [0, 1], outputRange: [0.9, 0] });
  let seen = untracked(() => props.stock.quote().changedAt);
  let fired = -Infinity;
  effect(() => {
    const q = props.stock.quote();
    if (q.changedAt === seen) return;
    seen = q.changedAt;
    // A pulse at most every 600 ms, so each one plays out.
    const now = performance.now();
    if (now - fired < PULSE_GAP) return;
    fired = now;
    ring.set(0);
    ring.timing(1, { duration: 700, easing: Easing.out(Easing.cubic) });
  });
  const ys: number[] = [];
  return (
    <Canvas
      style={{ pointerEvents: "none", width: SPARK_W + RING * 2, height: SPARK_H + RING * 2, margin: -RING }}
      draw={(cx, { width, height }) => {
        const minutes = props.stock.minutes();
        const q = props.stock.quote();
        // Each point: the mean close of the minutes before it; the newest
        // point is the last trade.
        const n = Math.min(SPARK_POINTS, minutes.length);
        ys.length = n;
        for (let k = 0; k < n; k++) {
          const end = Math.round((k / Math.max(1, n - 1)) * (minutes.length - 1));
          const start = Math.max(0, end - SPARK_SMOOTH + 1);
          let sum = 0;
          for (let i = start; i <= end; i++) sum += minutes[i].c;
          ys[k] = sum / (end - start + 1);
        }
        ys[n - 1] = q.last;
        let lo = q.prevClose, hi = q.prevClose;
        for (const v of ys) {
          lo = Math.min(lo, v);
          hi = Math.max(hi, v);
        }
        const r = scale.fit(lo, hi);
        const left = RING, right = width - RING, bottom = height - RING;
        const Y = (v: number) => RING + 2 + ((r.hi - v) / (r.hi - r.lo || 1)) * (bottom - RING - 4);
        const X = (k: number) => left + (k / Math.max(1, n - 1)) * (right - left);
        const tone = toneOf(q.last - q.prevClose);
        // A smooth curve: quadratic segments through the midpoints.
        const curve = () => {
          cx.moveTo(X(0), Y(ys[0]));
          for (let k = 1; k < n - 1; k++) {
            cx.quadraticCurveTo(X(k), Y(ys[k]), (X(k) + X(k + 1)) / 2, (Y(ys[k]) + Y(ys[k + 1])) / 2);
          }
          cx.lineTo(X(n - 1), Y(ys[n - 1]));
        };

        // The fill: down from the line's top, strictly under the curve...
        let top = bottom;
        for (const v of ys) top = Math.min(top, Y(v));
        const fill = cx.createLinearGradient(0, top, 0, bottom);
        fill.addColorStop(0, alpha(tone, 0.22));
        fill.addColorStop(1, alpha(tone, 0));
        cx.beginPath();
        curve();
        cx.lineTo(X(n - 1), bottom);
        cx.lineTo(X(0), bottom);
        cx.closePath();
        cx.fillStyle = fill;
        cx.fill();
        // ...and faded in over the first fifth (erased, not overdrawn).
        const fadeTo = left + (right - left) * 0.2;
        const fade = cx.createLinearGradient(left, 0, fadeTo, 0);
        fade.addColorStop(0, "rgba(0,0,0,1)");
        fade.addColorStop(1, "rgba(0,0,0,0)");
        cx.globalCompositeOperation = "destination-out";
        cx.fillStyle = fade;
        cx.fillRect(0, 0, fadeTo, height);
        cx.globalCompositeOperation = "source-over";

        // The previous close, dotted.
        cx.strokeStyle = alpha(colors.muted, 0.4);
        cx.lineWidth = 1;
        cx.setLineDash([1, 3]);
        cx.beginPath();
        cx.moveTo(left, Y(q.prevClose));
        cx.lineTo(right, Y(q.prevClose));
        cx.stroke();
        cx.setLineDash([]);

        cx.beginPath();
        curve();
        cx.strokeStyle = tone;
        cx.lineWidth = 1.25;
        cx.lineJoin = "round";
        cx.lineCap = "round";
        cx.stroke();

        // The newest point and its pulse: a soft halo and a ring that grow
        // and fade natively (the canvas has room for them on every side).
        const x = X(n - 1), y = Y(ys[n - 1]);
        cx.fillStyle = tone;
        cx.strokeStyle = tone;
        cx.globalAlpha = haloAlpha;
        cx.beginPath();
        cx.arc(x, y, ringRadius, 0, Math.PI * 2);
        cx.fill();
        cx.globalAlpha = strokeAlpha;
        cx.lineWidth = 1;
        cx.beginPath();
        cx.arc(x, y, ringRadius, 0, Math.PI * 2);
        cx.stroke();
        cx.globalAlpha = 1;
        cx.beginPath();
        cx.arc(x, y, DOT, 0, Math.PI * 2);
        cx.fill();
      }}
    />
  );
}
