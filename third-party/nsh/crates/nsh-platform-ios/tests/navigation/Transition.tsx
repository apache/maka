// Page transition events on UIKit (`Transition.test.tsx`): a list page with
// a 48×48 shared element and pages that open with each animation, logging
// what they hear, `onDismiss` (a pop by the user) included. The root page
// logs too: a pop must not reach it.
import { mount, signal, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";

type Animation = "default" | "fade" | "shared";
const animations: Animation[] = ["default", "fade", "shared"];
// Longer than the 0.25 s cross-fade: a `shared` page ends with its hero.
const hero = { type: "easeInEaseOut", duration: 600 } as const;

/** How long after its start a transition ended: not yet, at once (with the
 * start), after the cross-fade, or after the hero's move. */
function ended(ms: number) {
  if (ms < 0) return "no";
  if (ms >= 450) return "after-hero";
  return ms >= 150 ? "after-fade" : "early";
}

function App() {
  const nav = createNavStack<Animation | "root">(["root"]);
  const detail = signal<string[]>([]);
  const root = signal<string[]>([]);
  const endedAfter = signal(-1);
  const interruptedAt = signal(0);
  let interruptFade = false;
  const open = (animation: Animation, interrupt = false) => {
    detail.set([]);
    root.set([]);
    endedAfter.set(-1);
    interruptedAt.set(0);
    interruptFade = interrupt;
    nav.push(animation);
  };
  // When the last `onTransitionStart` came, and how long after it the
  // `onTransitionEnd` that followed came.
  let started = 0;
  const endedAfter = signal(-1);
  const clear = () => {
    detail.set([]);
    root.set([]);
    endedAfter.set(-1);
  };
  const hear = (log: typeof detail, event: string, closing: boolean) =>
    log.update((l) => [...l, `${event}:${closing}`]);
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`depth:${nav.routes().length}`}</Text>
      <Text>{`detail:${detail().join(",")}`}</Text>
      <Text>{`root:${root().join(",")}`}</Text>
      <Text>{`ended:${ended(endedAfter())}`}</Text>
      <Text>{`interrupted-at-depth:${interruptedAt()}`}</Text>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) =>
          route === "root" ? (
            <NavPage title="Transitions"
              onTransitionStart={(e) => hear(root, "start", e.closing)}
              onTransitionEnd={(e) => hear(root, "end", e.closing)}
              onGestureCancel={(e) => hear(root, "cancel", e.closing)}>
              <View style={{ flex: 1, backgroundColor: "#ffffff" }}>
                <Each of={animations}>
                  {(animation) => (
                    <View role="button" style={{ height: 56, flexDirection: "row", alignItems: "center" }}
                      onPress={() => {
                        clear();
                        nav.push(animation());
                      }}>
                      <View sharedElement={`photo-${animation()}`} sharedTransition={hero}
                        style={{ width: 48, height: 48, backgroundColor: "#4f7cff" }} />
                      <Text>{`Open ${animation()}`}</Text>
                    </View>
                  )}
                </Each>
                <Each of={["default", "fade"] as Animation[]}>
                  {(animation) => (
                    <View role="button" style={{ height: 56 }}
                      onPress={() => {
                        clear();
                        nav.push(animation());
                        // A test's own press may come after the motion.
                        setTimeout(() => nav.pop(), 100);
                      }}>
                      <Text>{`Glance ${animation()}`}</Text>
                    </View>
                  )}
                </Each>
              </View>
            </NavPage>
          ) : (
            <NavPage title={route} animation={route}
              onTransitionStart={(e) => {
                started = Date.now();
                endedAfter.set(-1);
                hear(detail, "start", e.closing);
                // A second simulator round-trip can outlast the entire 250 ms fade.
                if (interruptFade && !e.closing) {
                  interruptFade = false;
                  interruptedAt.set(nav.routes().length);
                  nav.pop();
                }
              }}
              onTransitionEnd={(e) => {
                endedAfter.set(Date.now() - started);
                hear(detail, "end", e.closing);
              }}
              onGestureCancel={(e) => hear(detail, "cancel", e.closing)}
              onDismiss={() => detail.update((l) => [...l, "dismiss"])}>
              <View style={{ flex: 1, backgroundColor: "#ffffff" }}>
                <View sharedElement={`photo-${route}`} sharedTransition={hero}
                  style={{ width: "100%", height: 320, backgroundColor: "#4f7cff" }} />
                <View role="button" style={{ height: 56 }}
                  onPress={() => {
                    clear();
                    nav.pop();
                  }}>
                  <Text>Pop</Text>
                </View>
                <View role="button" style={{ height: 56 }}
                  onPress={() => {
                    clear();
                    nav.replace(route === "fade" ? "default" : "fade");
                  }}>
                  <Text>Replace</Text>
                </View>
              </View>
              <View testID="edge" style={{ position: "absolute", left: 0, top: 360, width: 4, height: 100 }} />
            </NavPage>
          )
        }
      </NavStack>
    </View>
  );
}

mount(App);
