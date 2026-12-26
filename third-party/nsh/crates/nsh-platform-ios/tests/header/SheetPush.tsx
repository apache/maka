import { mount, signal, Text, View } from "nsh";
import { createNavStack, Dialog, NavPage, NavStack } from "nsh/base";

function Button(props: { label: string; onPress: () => void }) {
  return (
    <View role="button" onPress={props.onPress} style={{ height: 44, justifyContent: "center", paddingHorizontal: 12 }}>
      <Text>{props.label}</Text>
    </View>
  );
}

// A page sheet whose root page draws its own top (no system header) pushes
// a page with the system header, which pushes one without it again. The
// page with the header lists the heights its content got, and what the
// list was when its last transition ended. The page without it counts the
// presses on its top row, under where the bar would be, and tells how the
// back swipe went.
function App() {
  const open = signal(false);
  const nav = createNavStack<string>(["Root"]);
  const heights = signal<number[]>([]);
  const atEnd = signal("none");
  const taps = signal(0);
  const back = signal("idle");
  return (
    <View style={{ flex: 1, paddingTop: 80 }}>
      <Button label="Open sheet" onPress={() => open.set(true)} />
      <Dialog
        open={open()}
        presentation="pageSheet"
        grabber
        detents={["large"]}
        onOpenChange={(e) => open.set(e.open)}
        style={{ flex: 1 }}
      >
        <NavStack state={nav} style={{ flex: 1 }}>
          {(name) => (
            <NavPage
              title={name}
              headerVisible={name === "Header"}
              onTransitionStart={({ closing }) => {
                if (name === "Bare") back.set(closing ? "dragging" : "idle");
              }}
              onGestureCancel={() => {
                if (name === "Bare") back.set("cancelled");
              }}
              onTransitionEnd={() => {
                if (name === "Header") atEnd.set(heights().join(","));
              }}
            >
              <View style={{ flex: 1, paddingTop: name === "Header" ? 0 : 20 }}>
                {name === "Bare" ? <Button label={`Top taps:${taps()} back:${back()}`} onPress={() => taps.set(taps() + 1)} /> : null}
                <Button label={`Push from ${name}`} onPress={() => nav.push(name === "Root" ? "Header" : "Bare")} />
                <Button label={`Pop ${name}`} onPress={() => nav.pop()} />
                <View
                  style={{ flex: 1 }}
                  onLayout={(e) => {
                    if (name !== "Header") return;
                    const h = Math.round(e.bounds.size.height);
                    if (heights().at(-1) !== h) heights.set([...heights(), h]);
                  }}
                >
                  <Text>{name === "Header" ? `heights:${heights().join(",")} at end:${atEnd()}` : name}</Text>
                </View>
                {name === "Bare" ? (
                  <View testID="edge" style={{ position: "absolute", left: 0, top: 200, width: 4, height: 120 }} />
                ) : null}
              </View>
            </NavPage>
          )}
        </NavStack>
      </Dialog>
    </View>
  );
}

mount(App);
