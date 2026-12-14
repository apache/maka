// A piano roll's falling notes drawn on a Canvas every display frame, with
// and without a glow (`shadowBlur`) on every note: the scene of the
// third-party comparison with Flutter (December 2026) that found
// Canvas shadows costly on Android and, before v0.9.0, on Apple platforms.
//
// The buttons switch the glow and the density (a simple piece's ~40 notes in
// view, a dense one's ~160); `docs/dev/performance.md` records the results:
//
//   nsh test examples/bench/falling-notes --target macos --fps -v
//   nsh package examples/bench/falling-notes --target android --abi arm64-v8a -o out
//   python3 examples/bench/falling-notes/android_bench.py
import { Canvas, cleanup, effect, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

const KEYS = 52; // white keys of an 88-key piano
const SECONDS = 4; // a note falls the height of the view in this time
const LOOP = 32; // seconds of notes, played in a loop

type Note = { key: number; at: number; length: number; hue: number };

// A fixed pseudo-random piece so every run draws the same notes.
function piece(perSecond: number): Note[] {
  let seed = 7;
  const next = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
  const notes: Note[] = [];
  for (let i = 0; i < perSecond * LOOP; i++) {
    notes.push({ key: Math.floor(next() * KEYS), at: next() * LOOP, length: 0.15 + next() * 0.6, hue: Math.floor(next() * 6) });
  }
  return notes;
}

const COLORS = ["#4f9dff", "#ff6b6b", "#ffd166", "#06d6a0", "#c77dff", "#ff9f1c"];
const SIMPLE = piece(10);
const DENSE = piece(40);

function App() {
  const glow = signal(true);
  const dense = signal(false);
  const time = signal(0);
  const fps = signal(0);

  effect(() => {
    let id = 0;
    let frames = 0;
    let second = performance.now();
    const start = second;
    const tick = (now: number) => {
      time.set((now - start) / 1000);
      frames++;
      if (now - second >= 1000) {
        fps.set(frames);
        frames = 0;
        second = now;
      }
      id = requestAnimationFrame(tick);
    };
    id = requestAnimationFrame(tick);
    cleanup(() => cancelAnimationFrame(id));
  });

  const button = (id: string, label: () => string, press: () => void) => (
    <View
      role="button"
      testID={id}
      onPress={press}
      style={{ paddingHorizontal: 12, paddingVertical: 6, borderRadius: 6, backgroundColor: "#2a2f3a" }}
    >
      <Text style={{ color: "#e6e6e6" }}>{label}</Text>
    </View>
  );

  return (
    <View style={{ flex: 1, backgroundColor: "#0e1117" }}>
      <View style={{ flexDirection: "row", gap: 8, padding: 8, alignItems: "center" }}>
        {button("glow", () => (glow() ? "Glow on" : "Glow off"), () => glow.update((g) => !g))}
        {button("dense", () => (dense() ? "Dense" : "Simple"), () => dense.update((d) => !d))}
        <Text testID="fps" style={{ color: "#9aa4b2" }}>{() => `${fps()} fps`}</Text>
      </View>
      <Canvas
        style={{ flex: 1 }}
        draw={(cx, size) => {
          const t = time() % LOOP;
          const notes = dense() ? DENSE : SIMPLE;
          const w = size.width / KEYS;
          const pps = size.height / SECONDS;
          const shadow = glow();
          cx.shadowBlur = shadow ? 16 : 0;
          for (const n of notes) {
            // Seconds until the note reaches the keyboard at the bottom.
            let ahead = n.at - t;
            if (ahead < -n.length) ahead += LOOP;
            if (ahead > SECONDS) continue;
            const h = n.length * pps;
            const y = size.height - ahead * pps - h;
            const color = COLORS[n.hue];
            cx.fillStyle = color;
            if (shadow) cx.shadowColor = color;
            cx.beginPath();
            cx.roundRect(n.key * w + 1, y, w - 2, h, 4);
            cx.fill();
          }
        }}
      />
    </View>
  );
}

mount(() => <Window id="main" title="Falling notes">{App}</Window>);
