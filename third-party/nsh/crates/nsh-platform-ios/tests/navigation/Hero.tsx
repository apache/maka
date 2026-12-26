// Heroes on UIKit's own pops (`Hero.test.tsx`): a list page with the
// sources, and `animation="shared"` pages with their heroes. Colors are
// what the test finds in its pictures: the photo is magenta, the badge cyan,
// the card (`sharedBounds`) yellow on the list and magenta on its page, a
// shader's square green, and an orange band on the hero page shows where
// that page is.
import { host, LayoutAnimation, mount, Scroll, type ScrollRef, Shader, signal, type Signal, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";

type Route = "list" | "photo" | "bounds" | "pair" | "nested" | "drop" | "away" | "wide" | "tint" | "bare" | "deep" | "more" | "inner" | "aside" | "live" | "clear" | "round" | "corners" | "three" | "shrink" | "around";
const routes: Route[] = ["photo", "bounds", "pair", "nested", "drop", "away", "wide", "tint", "bare", "deep", "inner", "aside", "live", "clear", "round", "corners", "three", "shrink", "around"];
const magenta = "#ff00ff";
const cyan = "#00ffff";
const yellow = "#ffff00";
// A plain green the GPU draws: only the screen shows it, not a drawing of
// the view's layers.
const GREEN = /* wgsl */ `
fn shade(uv: vec2f) -> vec4f {
  return vec4f(0.0, 0.8, 0.2, 1.0);
}`;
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
  // Set once the page is in: its badge, or the view around it, shrinks,
  // slower than the steps before the swipe take.
  const shrunk = signal(false);
  // Whether UIKit's next pop is held halfway, for a look at the heroes
  // moving along a pop the back button makes (`host.call`): it runs by
  // itself, with no point a finger holds it at. A call that fails shows
  // why, for the test to tell.
  const held = signal("false");
  const failed = (e: Error) => held.set(`failed: ${e.message}`);
  let list: ScrollRef | undefined;
  const hear = (event: string) => log.update((l) => [...l, event]);
  return (
    <View testID="root" style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`depth:${nav.routes().length}`}</Text>
      {/* One line however long the log grows, on any phone: the list and
          its sources stay where they are. */}
      <Text style={{ numberOfLines: 1 }}>{`log:${log().join(",")}`}</Text>
      <View style={{ flexDirection: "row", gap: 16 }}>
        <Text>{`dismissed:${dismissed()}`}</Text>
        <Text>{`held:${held()}`}</Text>
        <View role="button"
          onPress={() => void host.call("nsh.ios.holdTransition", 0.5).then(() => held.set("true"), failed)}>
          <Text>Hold the pop</Text>
        </View>
        <View role="button"
          onPress={() => void host.call("nsh.ios.releaseTransition").then(() => held.set("false"), failed)}>
          <Text>Let it go</Text>
        </View>
      </View>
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
                  {/* As far across on any phone: the heroes moving on their
                      own into it cross the photo's way alike. */}
                  <View sharedElement="badge" sharedTransition={slow}
                    style={{ position: "absolute", left: "68%", top: 50, width: 20, height: 20, backgroundColor: cyan }} />
                  {/* Past the list's right edge: out of sight. */}
                  <View sharedElement="aside"
                    style={{ position: "absolute", left: "110%", top: 50, width: 20, height: 20, backgroundColor: cyan }} />
                </View>
                {/* Three to a row: all of them show with the sources above
                    them on any phone, so pressing one never scrolls the
                    sources out of sight. */}
                <View style={{ flexDirection: "row", flexWrap: "wrap", paddingLeft: 16 }}>
                  <Each of={routes}>
                    {(r) => (
                      <View role="button" style={{ width: "33%", height: 32, justifyContent: "center", paddingLeft: 8 }}
                        onPress={() => {
                          log.set([]);
                          restyled.set(false);
                          deep.set(r() === "deep");
                          dotted.set(r() === "inner");
                          shrunk.set(false);
                          nav.push(r());
                        }}>
                        <Text>{`Open ${r()}`}</Text>
                      </View>
                    )}
                  </Each>
                </View>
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
              onTransitionEnd={(e) => {
                hear(`end:${e.closing}`);
                if (e.closing || (route !== "shrink" && route !== "around")) return;
                LayoutAnimation.configureNext(LayoutAnimation.create(120_000, "linear"));
                shrunk.set(true);
              }}
              onGestureCancel={(e) => hear(`cancel:${e.closing}`)}>
              <View style={{ flex: 1, backgroundColor: "#ffffff" }}>
                <Hero route={route} shrunk={shrunk} />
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

/** The heroes of each page, at the top, as wide as the window: square on
 * any phone, as their sources are, so a hero's content fills its moving
 * frame up to the corners. */
function Hero(props: { route: Route; shrunk: Signal<boolean> }) {
  const photo = { width: "100%", aspectRatio: 1, backgroundColor: magenta } as const;
  // Wider than tall on any phone.
  const banner = { width: "100%", height: 300, backgroundColor: magenta } as const;
  switch (props.route) {
    case "bounds":
      // Its content fades into the yellow card's.
      return <View sharedBounds="card" style={photo} />;
    case "pair":
      // Two heroes, the badge drawn above the photo on this page: they
      // stack as their sources' sizes say (the bigger one on top).
      return (
        <View>
          <View sharedElement="photo" style={photo} />
          <View sharedElement="badge"
            style={{ position: "absolute", left: 145, top: 100, width: 100, height: 100, backgroundColor: cyan }} />
        </View>
      );
    case "wide":
      // Wider than its square source: its content does not fill the
      // moving frame on the way.
      return <View sharedElement="photo" style={banner} />;
    case "tint":
      // The same, of a half-clear background: as light where its content
      // is as around it.
      return <View sharedElement="photo" style={{ ...banner, backgroundColor: "rgba(255, 0, 255, 0.5)" }} />;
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
    case "live":
      // The badge moving on its own out of a photo that holds what only
      // the screen shows: a shader and a backdrop blur over stripes.
      return (
        <View sharedElement="photo" style={photo}>
          <Shader source={GREEN} paused style={{ position: "absolute", left: "5%", top: "5%", width: "40%", aspectRatio: 1 }} />
          <View style={{ position: "absolute", left: "55%", top: "5%", width: "40%", aspectRatio: 1 }}>
            {[0, 1, 2, 3, 4, 5].map((i) => (
              <View style={{ flex: 1, backgroundColor: i % 2 ? "#ffffff" : "#000000" }} />
            ))}
          </View>
          <View style={{ position: "absolute", left: "55%", top: "5%", width: "40%", aspectRatio: 1, backdropFilter: "blur(16px)" }} />
          {/* Its shadow goes with it, not left in the photo. */}
          <View sharedElement="badge"
            style={{ position: "absolute", left: 170, bottom: 70, width: 100, height: 100, backgroundColor: cyan, boxShadow: "0 12px 24px rgba(0, 0, 0, 0.6)" }} />
        </View>
      );
    case "clear":
      // The same, of a photo of a clear background: nothing of it is
      // behind the badge.
      return (
        <View sharedElement="photo" style={{ width: "100%", aspectRatio: 1 }}>
          <View style={{ height: "50%", backgroundColor: magenta }} />
          <View sharedElement="badge"
            style={{ position: "absolute", left: 170, bottom: 50, width: 100, height: 100, backgroundColor: cyan }} />
        </View>
      );
    case "round":
      // Half-clear with round corners, clipped: its picture keeps its
      // corners, rounder than the moving frame's on the way.
      return (
        <View sharedElement="photo" sharedResize="clip"
          style={{ ...banner, borderRadius: 60, backgroundColor: "rgba(255, 0, 255, 0.5)" }} />
      );
    case "corners":
      // The same, scaled: the picture's four corners are inside the frame.
      return (
        <View sharedElement="photo"
          style={{ ...banner, borderRadius: 60, backgroundColor: "rgba(255, 0, 255, 0.5)" }} />
      );
    case "three":
      // A view whose source does not show (it goes back in the photo),
      // clear but for a yellow band, holding the badge, which moves on its
      // own: nothing of the view is behind the badge.
      return (
        <View sharedElement="photo" style={{ ...photo, alignItems: "center", justifyContent: "center" }}>
          <View sharedElement="aside" style={{ width: 300, height: 300 }}>
            <View style={{ height: 100, backgroundColor: yellow }} />
            <View sharedElement="badge"
              style={{ position: "absolute", left: 180, top: 180, width: 100, height: 100, backgroundColor: cyan }} />
          </View>
        </View>
      );
    case "shrink":
      // The badge moving on its own out of the photo while it still
      // shrinks: larger on the screen than its layout says.
      return (
        <View sharedElement="photo" style={{ ...photo, alignItems: "center", justifyContent: "center" }}>
          <View sharedElement="badge"
            style={{ width: props.shrunk() ? 100 : 240, height: props.shrunk() ? 100 : 240, backgroundColor: cyan }} />
        </View>
      );
    case "around":
      // The same, of the view around the badge, which moves the badge
      // with it (in its top left corner).
      return (
        <View sharedElement="photo" style={{ ...photo, alignItems: "center", justifyContent: "center" }}>
          <View style={{ width: props.shrunk() ? 100 : 300, height: props.shrunk() ? 100 : 300 }}>
            <View sharedElement="badge" style={{ width: 100, height: 100, backgroundColor: cyan }} />
          </View>
        </View>
      );
    case "more":
      // No hero: only the page under it has one.
      return <View style={{ width: "100%", aspectRatio: 1 }} />;
    default:
      return <View sharedElement="photo" style={photo} />;
  }
}

mount(App);
