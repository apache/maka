import { cleanup, host, keyboardFrame, mount, platform, Scroll, signal, Text, View, windowSize, type ViewRef } from "nsh";
import { Input } from "nsh/base";
import { Window } from "nsh/desktop";

// A page in the surface's own window that is a scroll view of inputs. "plain":
// the scroll view reaches the bottom of the surface and only its keyboard inset
// makes room. "padded": the page's bottom is padded by `env(keyboard-inset-height)`,
// so the app lifts the scroll view above the keyboard itself. Either way the
// focused input ends just above the keyboard, not a keyboard higher.
const FIELDS = 12;

function App() {
  const mode = signal<"plain" | "padded">("plain");
  const report = signal("layout: unmeasured");
  const scrollY = signal(0);
  const fields: (ViewRef | undefined)[] = [];
  let scrollView: ViewRef | undefined;
  let target = FIELDS;
  let timer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => timer && clearTimeout(timer));

  // The field the test taps: the lowest one fully on screen above the bottom
  // of the surface but below where the keyboard will be.
  cleanup(host.on("test:pick", async () => {
    const bottom = windowSize().height;
    for (let i = FIELDS; i >= 1; i--) {
      const m = await fields[i - 1]?.measure();
      if (m && m.pagePosition.y + m.bounds.size.height <= bottom - 16) {
        target = i;
        report.set(`target: field-${i}`);
        return;
      }
    }
  }));

  // Runs `check` once the scroll view has stopped moving (its offset the same
  // for 500 ms, within 3 s), and reports what it says.
  const settled = (check: () => Promise<string | null>) => {
    if (timer) clearTimeout(timer);
    const started = Date.now();
    let last = Number.NaN;
    let since = started;
    report.set("layout: measuring");
    const step = async () => {
      const now = Date.now();
      if (scrollY() !== last) {
        last = scrollY();
        since = now;
      }
      if (now - since < 500 && now - started < 3000) {
        timer = setTimeout(step, 100);
        return;
      }
      const failure = await check();
      report.set(failure === null ? "layout: ok" : `layout: ${failure}`);
    };
    timer = setTimeout(step, 100);
  };

  // The field typed into ends just above the keyboard: not under it, and not
  // scrolled further up than revealing it with its margin takes.
  cleanup(host.on("test:measure", () => settled(async () => {
    const field = await fields[target - 1]?.measure();
    const scroll = await scrollView?.measure();
    if (!field || !scroll) return "unmeasured";
    const top = field.pagePosition.y;
    const keyboardTop = windowSize().height - keyboardFrame().height;
    const gap = keyboardTop - (top + field.bounds.size.height);
    const ok = keyboardFrame().height > 0 && gap >= -1 && gap <= 40 && top >= scroll.pagePosition.y - 1;
    return ok ? null : `field top ${top.toFixed(1)}, scroll top ${scroll.pagePosition.y.toFixed(1)}, gap ${gap.toFixed(1)}`;
  })));

  // The field above it, fully in sight above the keyboard, is focused next:
  // it stays where it is.
  let before = 0;
  cleanup(host.on("test:remember", async () => {
    const field = await fields[target - 2]?.measure();
    if (!field) return;
    before = field.pagePosition.y;
    report.set(`remembered: field-${target - 1}`);
  }));
  cleanup(host.on("test:still", () => settled(async () => {
    const field = await fields[target - 2]?.measure();
    if (!field) return "unmeasured";
    const moved = field.pagePosition.y - before;
    return Math.abs(moved) <= 1 ? null : `field-${target - 1} moved ${moved.toFixed(1)}`;
  })));

  const button = (m: "plain" | "padded", label: string) => (
    <View
      testID={`mode-${m}`}
      role="button"
      onPress={() => { report.set("layout: unmeasured"); mode.set(m); }}
      class={`rounded-full px-4 py-2 ${mode() === m ? "bg-primary" : "bg-muted"}`}
    >
      <Text class={mode() === m ? "text-primary-foreground" : "text-foreground"}>{label}</Text>
    </View>
  );
  return (
    <View class={`flex-1 bg-background pt-[env(safe-area-inset-top)]${mode() === "padded" ? " pb-[env(keyboard-inset-height)]" : ""}`}>
      <View class="gap-2 border-b border-border p-3">
        <Text>{`Platform: ${platform.name} · mode: ${mode()} · ${keyboardFrame().height > 0 ? "keyboard: up" : "keyboard: down"}`}</Text>
        <Text>{report()}</Text>
        <View class="flex-row gap-2">
          {button("plain", "Plain")}
          {button("padded", "Padded")}
        </View>
      </View>
      <Scroll
        ref={ref => { scrollView = ref; }}
        class="flex-1"
        keyboardShouldPersistTaps="handled"
        onScroll={e => scrollY.set(e.offset.y)}
      >
        <View class="gap-3 p-4">
          {Array.from({ length: FIELDS }, (_, i) => (
            <View ref={ref => { fields[i] = ref; }} class="gap-1">
              <Text class="text-sm text-muted-foreground">{`Field ${i + 1}`}</Text>
              <Input testID={`field-${i + 1}`} placeholder={`Field ${i + 1}`} class="min-h-12 rounded-xl bg-muted px-4" />
            </View>
          ))}
        </View>
      </Scroll>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
