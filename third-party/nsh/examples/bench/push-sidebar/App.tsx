import { Canvas, mount, Scroll, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { Window } from "nsh/desktop";

// Dense 72 × 28 scrollable financial/operations grid (2,016 formatted cells,
// 8,064 text runs, dual status pills, borders, headers, vector gridlines
// Canvas, and Input formula bar) pushed aside by Left (240 pt) and Right
// (260 pt) sidebars via pure `translateX` transitions for Windows
// `render::motion_cache`.
const ROWS = Array.from({ length: 72 }, (_, r) => r);
const COLS = Array.from({ length: 28 }, (_, c) => c);
const GUTTER_W = 40;
const CELL_W = 80;
const CELL_H = 17;
const HEADER_H = 22;
const GRID_W = GUTTER_W + COLS.length * CELL_W;
const GRID_H = HEADER_H + ROWS.length * CELL_H;
const LEFT_W = 240;
const RIGHT_W = 260;

const MOTION = {
  transitionProperty: "transform",
  transitionDuration: 360,
  transitionTimingFunction: "cubic-bezier(0.2, 0, 0, 1)",
} as const;

const SHEETS = Array.from({ length: 20 }, (_, i) => `Q${(i % 4) + 1} Desk ${i + 1}`);
const TICKERS = ["NSH", "D2D", "GPU", "TXT", "VRM", "MEM", "FPS", "DPI", "UIX", "SYS"];

function colLabel(c: number): string {
  return c < 26 ? String.fromCharCode(65 + c) : `A${String.fromCharCode(65 + (c - 26))}`;
}

interface CellData {
  tag: string;
  val: string;
  delta: string;
  flag: string;
  tone: "up" | "down" | "warn" | "info";
}

const GRID_DATA: CellData[][] = ROWS.map((r) =>
  COLS.map((c) => {
    const seed = r * 41 + c * 17;
    const v = ((seed % 997) / 10 + 10).toFixed(1);
    const d = (((seed * 7) % 190) - 90) / 10;
    const tone: CellData["tone"] = d > 2.5 ? "up" : d < -2.5 ? "down" : seed % 5 === 0 ? "warn" : "info";
    const flag = tone === "up" ? "▲" : tone === "down" ? "▼" : tone === "warn" ? "!" : "·";
    return {
      tag: TICKERS[(r + c) % TICKERS.length],
      val: v,
      delta: `${d >= 0 ? "+" : ""}${d.toFixed(1)}`,
      flag,
      tone,
    };
  }),
);

const TONE_BG: Record<CellData["tone"], string> = {
  up: "#dcfce7",
  down: "#fee2e2",
  warn: "#fef3c7",
  info: "#dbeafe",
};
const TONE_FG: Record<CellData["tone"], string> = {
  up: "#166534",
  down: "#991b1b",
  warn: "#92400e",
  info: "#1e40af",
};

const TONE_BORDER: Record<CellData["tone"], string> = {
  up: "#86efac",
  down: "#fca5a5",
  warn: "#fcd34d",
  info: "#93c5fd",
};

const INSPECTOR_ROWS: [string, string][] = [
  ["Grid Matrix", `${ROWS.length} × ${COLS.length} cells`],
  ["Text Runs", `${(ROWS.length * COLS.length * 4).toLocaleString()} runs`],
  ["Grid Extent", `${GRID_W} × ${GRID_H} pt`],
  ["Cell Pitch", `${CELL_W} × ${CELL_H} pt`],
  ["Left Push", `${LEFT_W} pt`],
  ["Right Push", `${RIGHT_W} pt`],
  ["Transition", "360 ms translateX"],
  ["Easing", "cubic-bezier(0.2, 0, 0, 1)"],
  ["Scroll Axes", "Vertical + Horizontal"],
  ["Cache Tier", "Opaque Tier-1 (ClearType)"],
];

function App() {
  const leftOpen = signal(false);
  const rightOpen = signal(false);
  const activeSheet = signal(0);
  const query = signal("=SUMIFS(A1:AB64, Status, \"OK\")");

  const workspaceX = () => {
    const l = leftOpen();
    const r = rightOpen();
    if (l && r) return (LEFT_W - RIGHT_W) / 2;
    if (l) return LEFT_W;
    if (r) return -RIGHT_W;
    return 0;
  };

  return (
    <View style={{ flex: 1, backgroundColor: "#e5e7eb", overflow: "hidden" }}>
      {/* Fixed top control bar: Left & Right toggles remain reachable in every state */}
      <View
        style={{
          height: 40,
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          paddingHorizontal: 10,
          backgroundColor: "#f8fafc",
          borderBottomWidth: 1,
          borderColor: "#cbd5e1",
        }}
      >
        <View
          testID="toggle-left"
          onPress={() => leftOpen.set(!leftOpen())}
          style={{
            paddingHorizontal: 11,
            paddingVertical: 5,
            borderRadius: 5,
            backgroundColor: leftOpen() ? "#1d4ed8" : "#2563eb",
            cursor: "pointer",
          }}
        >
          <Text style={{ fontSize: 12, fontWeight: "600", color: "#ffffff" }}>
            {() => (leftOpen() ? "Left: Open" : "Left")}
          </Text>
        </View>

        <Text style={{ fontSize: 12, fontWeight: "600", color: "#334155" }}>
          {() => `${SHEETS[activeSheet()]} · ${ROWS.length}×${COLS.length} dense formatted grid (${(ROWS.length * COLS.length * 4).toLocaleString()} text runs)`}
        </Text>

        <View
          testID="toggle-right"
          onPress={() => rightOpen.set(!rightOpen())}
          style={{
            paddingHorizontal: 11,
            paddingVertical: 5,
            borderRadius: 5,
            backgroundColor: rightOpen() ? "#1d4ed8" : "#2563eb",
            cursor: "pointer",
          }}
        >
          <Text style={{ fontSize: 12, fontWeight: "600", color: "#ffffff" }}>
            {() => (rightOpen() ? "Right: Open" : "Right")}
          </Text>
        </View>
      </View>

      {/* Main stage: fixed-size dense workspace + Left (240 pt) and Right (260 pt) push sidebars */}
      <View style={{ flex: 1, overflow: "hidden" }}>
        <View
          testID="workspace"
          style={{
            position: "absolute",
            top: 0,
            bottom: 0,
            left: 0,
            right: 0,
            backgroundColor: "#ffffff",
            overflow: "hidden",
            transform: [{ translateX: workspaceX() }],
            ...MOTION,
          }}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 8,
              height: 36,
              paddingHorizontal: 10,
              backgroundColor: "#ffffff",
              borderBottomWidth: 1,
              borderColor: "#e2e8f0",
            }}
          >
            <View style={{ paddingHorizontal: 6, paddingVertical: 2, borderRadius: 4, backgroundColor: "#eff6ff", borderWidth: 1, borderColor: "#bfdbfe" }}>
              <Text style={{ fontSize: 11, fontWeight: "700", color: "#1d4ed8" }}>fx</Text>
            </View>
            <Input
              value={query()}
              onChange={({ value }) => query.set(value)}
              style={{
                flex: 1,
                height: 26,
                fontSize: 12,
                color: "#0f172a",
                backgroundColor: "#f8fafc",
                borderWidth: 1,
                borderColor: "#cbd5e1",
                borderRadius: 4,
                paddingHorizontal: 8,
              }}
            />
            <View style={{ paddingHorizontal: 8, paddingVertical: 3, borderRadius: 4, backgroundColor: "#dcfce7" }}>
              <Text style={{ fontSize: 11, fontWeight: "600", color: "#166534" }}>LIVE · 60 Hz</Text>
            </View>
          </View>

          {/* 2D scrollable dense grid: outer vertical Scroll + inner horizontal Scroll */}
          <Scroll testID="grid-scroll-v" style={{ flex: 1 }}>
            <Scroll testID="grid-scroll-h" horizontal style={{ height: GRID_H }}>
              <View style={{ width: GRID_W, height: GRID_H, backgroundColor: "#ffffff" }}>
                {/* Vector gridlines + subtle row trendlines across the dense sheet */}
                <Canvas
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: GRID_W,
                    height: GRID_H,
                    pointerEvents: "none",
                  }}
                  draw={(cx, { width, height }) => {
                    cx.strokeStyle = "#e2e8f0";
                    cx.lineWidth = 1;
                    cx.beginPath();
                    cx.moveTo(GUTTER_W + 0.5, 0);
                    cx.lineTo(GUTTER_W + 0.5, height);
                    for (let x = GUTTER_W; x <= width; x += CELL_W) {
                      cx.moveTo(x + 0.5, 0);
                      cx.lineTo(x + 0.5, height);
                    }
                    for (let y = HEADER_H; y <= height; y += CELL_H) {
                      cx.moveTo(0, y + 0.5);
                      cx.lineTo(width, y + 0.5);
                    }
                    cx.stroke();
                  }}
                />

                {/* Column Header Row */}
                <View style={{ flexDirection: "row", height: HEADER_H, backgroundColor: "#f1f5f9", borderBottomWidth: 1, borderColor: "#cbd5e1" }}>
                  <View style={{ width: GUTTER_W, height: HEADER_H, alignItems: "center", justifyContent: "center" }}>
                    <Text style={{ fontSize: 10, fontWeight: "700", color: "#64748b" }}>#</Text>
                  </View>
                  {COLS.map((c) => (
                    <View style={{ width: CELL_W, height: HEADER_H, flexDirection: "row", alignItems: "center", justifyContent: "space-between", paddingHorizontal: 5 }}>
                      <Text style={{ fontSize: 10, fontWeight: "700", color: "#334155" }}>{colLabel(c)}</Text>
                      <Text style={{ fontSize: 9, fontWeight: "600", color: "#64748b" }}>{`C${c + 1}`}</Text>
                    </View>
                  ))}
                </View>

                {/* 64 × 28 Rich Formatted Data Rows (3 text runs + rounded status pill per cell) */}
                {ROWS.map((r) => (
                  <View
                    style={{
                      flexDirection: "row",
                      height: CELL_H,
                      backgroundColor: r % 2 === 1 ? "#f8fafc" : "#ffffff",
                    }}
                  >
                    <View style={{ width: GUTTER_W, height: CELL_H, alignItems: "center", justifyContent: "center", backgroundColor: "#f1f5f9" }}>
                      <Text style={{ fontSize: 10, fontWeight: "600", color: "#64748b", fontVariant: ["tabular-nums"] }}>{`${r + 1}`}</Text>
                    </View>
                    {COLS.map((c) => {
                      const cell = GRID_DATA[r][c];
                      return (
                        <View
                          style={{
                            width: CELL_W,
                            height: CELL_H,
                            flexDirection: "row",
                            alignItems: "center",
                            justifyContent: "space-between",
                            paddingHorizontal: 3,
                            gap: 2,
                            borderRightWidth: 1,
                            borderBottomWidth: 1,
                            borderColor: "#e2e8f0",
                          }}
                        >
                          <View style={{ paddingHorizontal: 3, borderRadius: 2, backgroundColor: "#f1f5f9", borderWidth: 1, borderColor: "#cbd5e1" }}>
                            <Text style={{ fontSize: 7.5, fontWeight: "700", color: "#475569" }}>{cell.tag}</Text>
                          </View>
                          <Text style={{ fontSize: 8.5, fontWeight: "600", color: "#0f172a", fontVariant: ["tabular-nums"] }}>{cell.val}</Text>
                          <View style={{ flexDirection: "row", alignItems: "center", paddingHorizontal: 3, borderRadius: 3, borderWidth: 1, borderColor: TONE_BORDER[cell.tone], backgroundColor: TONE_BG[cell.tone], gap: 1 }}>
                            <Text style={{ fontSize: 7, fontWeight: "700", color: TONE_FG[cell.tone] }}>{cell.flag}</Text>
                            <Text style={{ fontSize: 7.5, fontWeight: "600", color: TONE_FG[cell.tone], fontVariant: ["tabular-nums"] }}>{cell.delta}</Text>
                          </View>
                        </View>
                      );
                    })}
                  </View>
                ))}
              </View>
            </Scroll>
          </Scroll>
        </View>

        {/* Left Push Sidebar (240 pt) */}
        <View
          testID="left-sidebar"
          style={{
            position: "absolute",
            top: 0,
            bottom: 0,
            left: 0,
            width: LEFT_W,
            backgroundColor: "#f1f5f9",
            borderRightWidth: 1,
            borderColor: "#cbd5e1",
            overflow: "hidden",
            transform: [{ translateX: leftOpen() ? 0 : -LEFT_W }],
            ...MOTION,
          }}
        >
          <View style={{ paddingHorizontal: 12, paddingVertical: 10, borderBottomWidth: 1, borderColor: "#e2e8f0" }}>
            <Text style={{ fontSize: 11, fontWeight: "700", letterSpacing: 0.6, color: "#475569" }}>WORKBOOK DESKS</Text>
          </View>
          <Scroll style={{ flex: 1 }}>
            <View style={{ padding: 8, gap: 3 }}>
              {SHEETS.map((name, idx) => (
                <View
                  onPress={() => activeSheet.set(idx)}
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    paddingHorizontal: 10,
                    paddingVertical: 6,
                    borderRadius: 5,
                    backgroundColor: activeSheet() === idx ? "#dbeafe" : "transparent",
                    cursor: "pointer",
                  }}
                >
                  <Text
                    style={{
                      fontSize: 12,
                      fontWeight: activeSheet() === idx ? "600" : "400",
                      color: activeSheet() === idx ? "#1d4ed8" : "#1e293b",
                    }}
                  >
                    {name}
                  </Text>
                  <Text style={{ fontSize: 10, color: "#64748b", fontVariant: ["tabular-nums"] }}>{`${ROWS.length}×${COLS.length}`}</Text>
                </View>
              ))}
            </View>
          </Scroll>
        </View>

        {/* Right Push Sidebar (260 pt) */}
        <View
          testID="right-sidebar"
          style={{
            position: "absolute",
            top: 0,
            bottom: 0,
            right: 0,
            width: RIGHT_W,
            backgroundColor: "#f1f5f9",
            borderLeftWidth: 1,
            borderColor: "#cbd5e1",
            overflow: "hidden",
            transform: [{ translateX: rightOpen() ? 0 : RIGHT_W }],
            ...MOTION,
          }}
        >
          <View style={{ paddingHorizontal: 12, paddingVertical: 10, borderBottomWidth: 1, borderColor: "#e2e8f0" }}>
            <Text style={{ fontSize: 11, fontWeight: "700", letterSpacing: 0.6, color: "#475569" }}>GRID INSPECTOR</Text>
          </View>
          <Scroll style={{ flex: 1 }}>
            <View style={{ padding: 10, gap: 8 }}>
              <View
                style={{
                  backgroundColor: "#ffffff",
                  borderWidth: 1,
                  borderColor: "#e2e8f0",
                  borderRadius: 6,
                  padding: 10,
                  gap: 6,
                }}
              >
                {INSPECTOR_ROWS.map(([label, val]) => (
                  <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
                    <Text style={{ fontSize: 11, color: "#64748b" }}>{label}</Text>
                    <Text style={{ fontSize: 11, fontWeight: "600", color: "#0f172a", fontVariant: ["tabular-nums"] }}>
                      {val}
                    </Text>
                  </View>
                ))}
              </View>
            </View>
          </Scroll>
        </View>
      </View>
    </View>
  );
}

mount(() => (
  <Window id="main" title="PushSidebar Dual Bench" defaultSize={{ width: 1280, height: 800 }}>
    {() => <App />}
  </Window>
));
