import { mount, platform, signal, Text, View } from "nsh";
import { ShortcutInput } from "nsh/base";
import { desktop, Log, RowDivider, RowLabel, sectionSurface, ui } from "./palette";

// A settings page's shortcuts: each row records the keys the user presses
// as the keystroke text keymap takes. Backspace clears a shortcut, Escape
// keeps the one it had.
const mod = platform.os === "macos" || platform.os === "ios" ? "cmd" : "ctrl";
const ROWS: [string, string, string][] = [
  ["New Tab", "Opens an empty tab", `${mod}+t`],
  ["Close Tab", "Closes the current tab", `${mod}+w`],
  ["Find", "Searches the page", `${mod}+f`],
];

const shortcutClass = [
  desktop ? "h-8 min-w-28 rounded-[7px] px-2.5" : "h-11 min-w-32 rounded-lg px-3",
  "items-center justify-center border border-input bg-background dark:bg-input/30 text-[13px] text-foreground",
  "focus:border-ring focus:bg-accent data-empty:text-muted-foreground disabled:opacity-50",
].join(" ");

function App() {
  const keys = signal(ROWS.map(([, , key]) => key));
  const events = signal<string[]>([]);
  const log = (line: string) => events.set([line, ...events()].slice(0, 6));

  return (
    <View style={{ flex: 1, backgroundColor: ui().page, padding: 20, paddingTop: 24, gap: 14 }}>
      <Text style={{ fontSize: 22, fontWeight: "700", color: ui().text }}>shortcut input</Text>
      <Text style={{ color: ui().muted }}>
        {desktop ? "Click a shortcut and press new keys; Backspace clears it, Escape keeps it" : "With a hardware keyboard: tap a shortcut and press new keys"}
      </Text>
      <View style={{ ...sectionSurface(), paddingHorizontal: 16, paddingVertical: 6 }}>
        {ROWS.map(([label, detail], i) => (
          <View style={{ flexDirection: "row", alignItems: "center", gap: 12, paddingVertical: 8 }}>
            <RowDivider show={i > 0} />
            <RowLabel label={label} detail={detail} />
            <ShortcutInput
              value={keys()[i]}
              onChange={({ value }) => {
                keys.set(keys().map((key, j) => (j === i ? value : key)));
                log(`${label}: ${value || "none"}`);
              }}
              onFocus={() => log(`${label}: recording`)}
              placeholder="Record"
              accessibilityLabel={label}
              class={shortcutClass}
            />
          </View>
        ))}
      </View>
      <Log title="onChange · onFocus" lines={events()} minHeight={120} />
    </View>
  );
}

mount(App);
