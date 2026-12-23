import { computed, linkedSignal, Loading, signal, Text, untracked, View } from "nsh";
import { Button, Caption, Card, colors, DemoPage, mono, Spinner } from "../ui";

const PLANETS = ["Mercury", "Venus", "Earth", "Mars", "Jupiter"];
const MOONS: Record<string, string[]> = {
  Mercury: [],
  Venus: [],
  Earth: ["Moon"],
  Mars: ["Phobos", "Deimos"],
  Jupiter: ["Io", "Europa", "Ganymede", "Callisto"],
};

/** A pretend server: answers after `ms`, aborted when asked. */
const wait = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    const id = setTimeout(resolve, ms);
    signal.addEventListener("abort", () => {
      clearTimeout(id);
      reject(new Error("aborted"));
    });
  });

/**
 * Derived values that load or can be set: `computed(async fn)` loads again
 * when what it reads changes, `<Loading>` shows a placeholder until the
 * first load ends, `linkedSignal` holds a pick until its options change.
 */
export function ReactivityDemo() {
  const planet = signal("Earth");
  const loads = signal(0);

  function Planets() {
    return (
      <Card icon="system" title="Planet" subtitle="The signal the async computed below reads">
        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
          {PLANETS.map((name) => (
            <Button label={name} variant={planet() === name ? "primary" : "secondary"} onPress={() => planet.set(name)} />
          ))}
        </View>
        <Caption label={`planet: ${planet()}`} note={`${loads()} ${loads() === 1 ? "load" : "loads"}`} />
      </Card>
    );
  }

  /** Made under `<Loading>`: its first load holds the boundary. */
  function MoonPanel() {
    const moons = computed(async ({ signal: abort }) => {
      const name = planet();
      untracked(() => loads.set(loads() + 1));
      await wait(900, abort);
      return MOONS[name];
    });
    const moon = linkedSignal(() => moons()?.[0] ?? "none");
    return (
      <View style={{ gap: 12, opacity: moons.loading() ? 0.5 : 1 }}>
        <Caption label={`state: ${moons.state()}`} note={`moon: ${moon()}`} />
        <If when={(moons() ?? []).length > 0} else={<Caption label={`${planet()} has no moons`} />}>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <Each of={moons() ?? []}>
              {(name) => <Button label={name()} variant={moon() === name() ? "primary" : "secondary"} onPress={() => moon.set(name())} />}
            </Each>
          </View>
        </If>
        <Text style={{ fontSize: 12, color: colors.faint, fontFamily: mono }}>{"moons = computed(async () => fetchMoons(planet()))"}</Text>
        <Text style={{ fontSize: 12, color: colors.faint, fontFamily: mono }}>{"moon = linkedSignal(() => moons()?.[0])"}</Text>
      </View>
    );
  }

  function Moons() {
    return (
      <Card icon="lists" title="Moons" subtitle="<Loading> until the first load; a pick that holds until the planet changes">
        <Loading
          fallback={
            <View style={{ flexDirection: "row", alignItems: "center", gap: 8, minHeight: 44 }}>
              <Spinner size={14} tint={colors.muted} />
              <Text style={{ fontSize: 14, color: colors.muted }}>Loading moons…</Text>
            </View>
          }
        >
          <MoonPanel />
        </Loading>
        <Text style={{ fontSize: 12, color: colors.faint }}>Loading again dims the moons and keeps them: only the first load shows the fallback.</Text>
      </Card>
    );
  }

  return <DemoPage cards={[Planets, Moons]} />;
}
