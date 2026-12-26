import { Image, mount, Scroll, signal, Text, View } from "nsh";
import small from "./fit-asset.png";

const inner = signal("#ff0000");
const moved = signal(false);
const faded = signal(false);
const image = signal(false);
const more = signal(false);
const shadow = signal("#ff00ff");
const list = signal(true);
// What a 0 × 0 box in the first card holds, placed outside it. The box has a color since a view that draws nothing
// is left out of the native views.
const held = signal(false);
const hidden = signal(false);
const aside = signal(false);
// A box shown away from where it is laid out: in a skewed one, or in a shared element on its way.
const scene = signal("");
const grown = signal(false);

const cards = ["#00ffff", "#ffff00", "#0000ff"];

/** Cards scrolling under a blurred bar, and buttons that change what is in the first one. */
mount(() => (
  <View testID="root" style={{ flex: 1, backgroundColor: "#ffffff" }}>
    {() => list() ? (
      <Scroll testID="page" style={{ position: "absolute", left: 0, right: 0, top: 0, height: 400 }}>
        <View style={{ paddingTop: 100 }}>
          <View style={{ height: 200, backgroundColor: "#00ff00", overflow: "hidden" }}>
            <View style={{ flex: 1 }}>
              <View style={{ flex: 1, backgroundColor: inner(), opacity: faded() ? 0 : 1, transform: [{ translateX: moved() ? 1000 : 0 }] }}>
                <Text>card</Text>
              </View>
            </View>
            {() => more() ? <View style={{ position: "absolute", left: 0, right: 0, top: 0, bottom: 0, backgroundColor: "#808080" }} /> : null}
            <View style={{ position: "absolute", left: aside() ? 2000 : 0, top: 0, width: 0, height: 0, backgroundColor: "#ffffff" }}>
              {() => held() ? (
                <View style={{ position: "absolute", left: 0, top: 0, width: 1000, height: 200, backgroundColor: "#808080", visibility: hidden() ? "hidden" : "visible" }} />
              ) : null}
            </View>
            {() => image() ? <Image src={small} resizeMode="stretch" style={{ position: "absolute", left: 0, right: 0, top: 0, bottom: 0 }} /> : null}
          </View>
          {cards.map((color) => (
            <View style={{ height: 200, backgroundColor: color }}><View style={{ height: 20 }} /></View>
          ))}
          <View style={{ height: 600 }} />
        </View>
      </Scroll>
    ) : null}
    <View testID="bar" style={{ position: "absolute", left: 0, right: 0, top: 150, height: 100, backdropFilter: "blur(4px)", pointerEvents: "none" }} />
    <View style={{ position: "absolute", left: 150, top: 480, width: 60, height: 40, backgroundColor: "#ffffff", boxShadow: `0 0 0 60px ${shadow()}` }}>
      <View style={{ width: 10, height: 10 }} />
    </View>
    <View testID="edge" style={{ position: "absolute", left: 100, top: 480, width: 40, height: 40, backdropFilter: "blur(2px)" }} />
    {() => scene() === "skew" ? (
      <View style={{ position: "absolute", left: 100, top: 560, width: 200, height: 160, transform: [{ skewX: "45deg" }] }}>
        <View style={{ position: "absolute", left: 0, top: 120, width: 40, height: 40, backgroundColor: "#0000ff" }}><View style={{ height: 10, backgroundColor: "#0000ff" }} /></View>
      </View>
    ) : null}
    {() => scene() !== "grow" ? null : grown() ? (
      <View sharedElement="grow" sharedResize="scale" sharedTransition={{ duration: 60000, easing: "linear" }} style={{ position: "absolute", left: 20, top: 600, width: 200, height: 100 }}>
        <View style={{ position: "absolute", left: 160, top: 60, width: 40, height: 40, backgroundColor: "#0000ff" }}><View style={{ height: 10, backgroundColor: "#0000ff" }} /></View>
      </View>
    ) : (
      <View sharedElement="grow" style={{ position: "absolute", left: 20, top: 600, width: 100, height: 50 }} />
    )}
    <View testID="tilt" style={{ position: "absolute", left: 172, top: 692, width: 16, height: 16, backdropFilter: "blur(1px)" }} />
    <View testID="half" style={{ position: "absolute", left: 106, top: 636, width: 8, height: 8, backdropFilter: "blur(1px)" }} />
    <View style={{ position: "absolute", left: 0, right: 0, bottom: 40, flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
      {([
        ["blue", () => inner.set("#0000ff")], ["red", () => inner.set("#ff0000")], ["move", () => moved.set(!moved())],
        ["fade", () => faded.set(!faded())], ["add", () => more.set(!more())], ["image", () => image.set(!image())],
        ["shadow", () => shadow.set("#008000")], ["list", () => list.set(!list())],
        ["hold", () => held.set(!held())], ["hide", () => hidden.set(!hidden())], ["aside", () => aside.set(!aside())],
        ["skew", () => scene.set("skew")], ["small", () => scene.set("grow")], ["grow", () => grown.set(true)],
      ] as [string, () => void][]).map(([id, press]) => (
        <View testID={id} onPress={press} style={{ width: 50, height: 30, backgroundColor: "#eeeeee" }}><Text>{id}</Text></View>
      ))}
    </View>
  </View>
));
