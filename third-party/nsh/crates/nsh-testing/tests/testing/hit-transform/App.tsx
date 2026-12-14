import { Animated, createAnimatedValue, Easing, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

// Views a transform moves off what they are laid out over, or onto it:
// a press finds them where they are drawn.
function App() {
  const pressed = signal("none");
  const box = (left: number, top: number, width: number, height: number) => ({
    position: "absolute" as const,
    left,
    top,
    width,
    height,
  });
  // How far the drawer's content is pushed aside.
  const open = createAnimatedValue(0);
  return (
    <View style={{ flex: 1 }}>
      {/* A scrim moved off screen covers nothing. */}
      <View style={box(10, 10, 120, 44)} onPress={() => pressed.set("behind")}>
        <Text>Behind</Text>
      </View>
      <View style={{ ...box(0, 0, 200, 70), transform: [{ translateX: -1000 }] }} onPress={() => pressed.set("gone")}>
        <Text>Gone scrim</Text>
      </View>
      {/* A cover laid out to the side, moved over the button. */}
      <View style={box(10, 100, 120, 44)} onPress={() => pressed.set("moved under")}>
        <Text>Moved under</Text>
      </View>
      <View style={{ ...box(300, 90, 200, 70), transform: [{ translateX: -290 }] }} onPress={() => pressed.set("moved cover")}>
        <Text>Moved cover</Text>
      </View>
      {/* A cover shrunk around its center, clear of the button's middle. */}
      <View style={box(10, 190, 120, 44)} onPress={() => pressed.set("shrunk under")}>
        <Text>Shrunk under</Text>
      </View>
      <View style={{ ...box(0, 180, 200, 70), transform: [{ scale: 0.1 }] }} onPress={() => pressed.set("shrunk cover")}>
        <Text>Shrunk cover</Text>
      </View>
      {/* A cover laid out beside the button, grown over it. */}
      <View style={box(10, 270, 120, 44)} onPress={() => pressed.set("grown under")}>
        <Text>Grown under</Text>
      </View>
      <View style={{ ...box(150, 280, 40, 20), transform: [{ scale: 6 }] }} onPress={() => pressed.set("grown cover")}>
        <Text>Grown cover</Text>
      </View>
      {/* A target moved away from where it is laid out, a view there. */}
      <View
        style={{ ...box(300, 500, 100, 40), transform: [{ translateX: -290 }] }}
        onPress={(e) =>
          pressed.set(`shifted at ${e.position.x} ${e.position.y} on the page at ${e.pagePosition.x} ${e.pagePosition.y}`)
        }
        onMouseMove={(e) => pressed.set(`mouse at ${e.position.x} ${e.position.y}`)}
      >
        <Text>Shifted</Text>
      </View>
      <View style={box(290, 490, 120, 60)}>
        <Text>Where shifted was</Text>
      </View>
      {/* A push drawer: its rows, then the content an animation pushes
          aside, with a scrim over all of it. */}
      <View style={box(0, 360, 60, 44)} onPress={() => pressed.set("near row")}>
        <Text>Near row</Text>
      </View>
      <View style={box(90, 360, 60, 44)} onPress={() => pressed.set("far row")}>
        <Text>Far row</Text>
      </View>
      <View style={{ ...box(0, 350, 400, 120), transform: [{ translateX: open }] }}>
        <View style={box(0, 0, 400, 120)} onPress={() => pressed.set("scrim")}>
          <Text>Scrim</Text>
        </View>
      </View>
      <View style={box(250, 10, 120, 44)} onPress={() => Animated.timing(open, { toValue: 200, duration: 1000, easing: Easing.linear }).start()}>
        <Text>Open drawer</Text>
      </View>
      <Text>{`Pressed: ${pressed()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
