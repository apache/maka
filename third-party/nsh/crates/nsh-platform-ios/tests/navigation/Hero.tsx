// Heroes on UIKit's own pops (`Hero.test.tsx`): a list page with the
// sources, and `animation="shared"` pages with their heroes. Colors are
// what the test finds in its pictures: the photo is magenta, the badge cyan,
// the card (`sharedBounds`) yellow on the list and magenta on its page, and
// an orange band on the hero page shows where that page is.
import { host, mount, Scroll, type ScrollRef, signal, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";

type Route = "list" | "photo" | "bounds" | "pair" | "nested" | "drop" | "away" | "wide" | "tint" | "bare" | "deep" | "more" | "inner" | "aside";
const routes: Route[] = ["photo", "bounds", "pair", "nested", "drop", "away", "wide", "tint", "bare", "deep", "inner", "aside"];
const magenta = "#ff00ff";
const cyan = "#00ffff";
const yellow = "#ffff00";
// A source moving back from its hero (the core's pop) takes longer than a
// test step waits for the app to settle: a second move would still show.
const slow = { type: "easeInEaseOut", duration: 3000 } as const;
// Longer than the steps between UIKit's pop and the picture after it wait
// for the app to settle (press, then look): for the page UIKit pops with
// another, which never shows.
const slower = { type: "easeInEaseOut", duration: 8000 } as const;

function App() {
  const nav = createNavStack<Route>(["list"]);
  const log = signal<string[]>([]);
  const dismissed = signal(0);
  // Set while the user's pop runs: a style change on the source, which
  // must stay hidden.
  const restyled = signal(false);
  const deep = signal(false);
  // The photo on the list holds a view of its own key, for the page whose
  // photo holds one too.
  const dotted = signal(false);
  let list: ScrollRef | undefined;
  const hear = (event: string) => log.update((l) => [...l, event]);
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`depth:${nav.routes().length}`}</Text>
      <Text>{`log:${log().join(",")}`}</Text>
      <Text>{`dismissed:${dismissed()}`}</Text>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) =>
          route === "list" ? (
            <NavPage title="Heroes">
              <Scroll ref={(s) => (list = s)} style={{ flex: 1, backgroundColor: "#ffffff" }}>
                <View style={{ height: 120, flexDirection: "row", alignItems: "center", paddingLeft: 24 }}>
                  <View sharedElement="photo" sharedTransition={deep() ? slower : slow}
                    style={{ width: 80, height: 80, borderRadius: 16, backgroundColor: magenta, opacity: restyled() ? 0.96 : 1, alignItems: "center", justifyContent: "center" }}>
                    {dotted() ? <View sharedElement="dot" style={{ width: 20, height: 20, backgroundColor: cyan }} /> : null}
                  </View>
                  <View sharedBounds="card" sharedTransition={slow}
                    style={{ position: "absolute", left: 180, top: 20, width: 80, height: 80, borderRadius: 16, backgroundColor: yellow }} />
                  <View sharedElement="badge" sharedTransition={slow}
                    style={{ position: "absolute", left: 300, top: 50, width: 20, height: 20, backgroundColor: cyan }} />
                  {/* Past the list's right edge: out of sight. */}
                  <View sharedElement="aside"
                    style={{ position: "absolute", left: 500, top: 50, width: 20, height: 20, backgroundColor: cyan }} />
                </View>
                <Each of={routes}>
                  {(r) => (
                    <View role="button" style={{ height: 52, justifyContent: "center", paddingLeft: 24 }}
                      onPress={() => {
                        log.set([]);
                        restyled.set(false);
                        deep.set(r() === "deep");
                        dotted.set(r() === "inner");
                        nav.push(r());
                      }}>
                      <Text>{`Open ${r()}`}</Text>
                    </View>
                  )}
                </Each>
                <View style={{ height: 1600 }} />
              </Scroll>
            </NavPage>
          ) : (
            <NavPage title={route} animation="shared" headerVisible={route !== "bare"}
              onDismiss={() => dismissed.update((n) => n + 1)}
              onTransitionStart={(e) => {
                hear(`start:${e.closing}`);
                if (!e.closing) return;
                restyled.set(true);
                // The app takes the page out while the finger still moves.
                if (route === "drop") setTimeout(() => nav.pop(), 50);
              }}
              onTransitionEnd={(e) => hear(`end:${e.closing}`)}
              onGestureCancel={(e) => hear(`cancel:${e.closing}`)}>
              <View style={{ flex: 1, backgroundColor: "#ffffff" }}>
                <Hero route={route} />
                <View style={{ height: 24, backgroundColor: "#ff9500", marginTop: 40 }} />
                <View role="button" style={{ height: 52, justifyContent: "center" }}
                  onPress={() => list?.scrollTo({ y: 1200, animated: false })}>
                  <Text>Scroll list away</Text>
                </View>
                <View role="button" style={{ height: 52, justifyContent: "center" }}
                  onPress={() => nav.pop()}>
                  <Text>Pop</Text>
                </View>
                {/* UIKit's pop to the first page, as the back button's
                    menu makes it: the platform's test agent does it for
                    its own tests (`host.call`). */}
                {route === "deep" ? (
                  <View role="button" style={{ height: 52, justifyContent: "center" }}
                    onPress={() => nav.push("more")}>
                    <Text>Open more</Text>
                  </View>
                ) : route === "more" ? (
                  <View role="button" style={{ height: 52, justifyContent: "center" }}
                    onPress={() => void host.call("nsh.ios.popToRoot")}>
                    <Text>Pop to list</Text>
                  </View>
                ) : null}
              </View>
              <View testID="edge" style={{ position: "absolute", left: 0, top: 500, width: 4, height: 100 }} />
            </NavPage>
          )
        }
      </NavStack>
    </View>
  );
}

/** The heroes of each page, at the top: square on the 440-point-wide test
 * phone, as their sources are, so a hero's content fills its moving frame
 * up to the corners. */
function Hero(props: { route: Route }) {
  const photo = { width: "100%", height: 440, backgroundColor: magenta } as const;
  switch (props.route) {
    case "bounds":
      // Its content fades into the yellow card's.
      return <View sharedBounds="card" style={photo} />;
    case "pair":
      // Two heroes, the badge drawn above the photo on this page: they
      // stack as their sources' sizes say (the bigger one on top).
      return (
        <View style={{ height: 440 }}>
          <View sharedElement="photo" style={photo} />
          <View sharedElement="badge"
            style={{ position: "absolute", left: 145, top: 100, width: 100, height: 100, backgroundColor: cyan }} />
        </View>
      );
    case "wide":
      // Wider than its square source: its content does not fill the
      // moving frame on the way.
      return <View sharedElement="photo" style={{ ...photo, height: 300 }} />;
    case "tint":
      // The same, of a half-clear background: as light where its content
      // is as around it.
      return <View sharedElement="photo" style={{ ...photo, height: 300, backgroundColor: "rgba(255, 0, 255, 0.5)" }} />;
    case "nested":
      // The badge in the photo, whose source is not in the photo's:
      // it moves on its own.
      return (
        <View sharedElement="photo" style={{ ...photo, alignItems: "center", justifyContent: "center" }}>
          <View sharedElement="badge" style={{ width: 100, height: 100, backgroundColor: cyan }} />
        </View>
      );
    case "inner":
      // A view in the photo whose source is in the photo's source: it
      // moves in the photo.
      return (
        <View sharedElement="photo" style={{ ...photo, alignItems: "center", justifyContent: "center" }}>
          <View sharedElement="dot" style={{ width: 100, height: 100, backgroundColor: cyan }} />
        </View>
      );
    case "aside":
      // The same, of a view whose source does not show.
      return (
        <View sharedElement="photo" style={{ ...photo, alignItems: "center", justifyContent: "center" }}>
          <View sharedElement="aside" style={{ width: 100, height: 100, backgroundColor: cyan }} />
        </View>
      );
    case "more":
      // No hero: only the page under it has one.
      return <View style={{ height: 440 }} />;
    default:
      return <View sharedElement="photo" style={photo} />;
  }
}

mount(App);
