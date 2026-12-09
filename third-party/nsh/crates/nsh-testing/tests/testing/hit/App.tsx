import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

// Buttons for `press`: ones a press reaches, ones under views drawn over
// them, one of no size and one that hears no press.
function App() {
  const pressed = signal("none");
  const box = (left: number, top: number, width: number, height: number) => ({
    position: "absolute" as const,
    left,
    top,
    width,
    height,
  });
  return (
    <View style={{ flex: 1 }}>
      {/* The honest control: shown, bound, sized. */}
      <View style={box(10, 10, 120, 44)} onPress={() => pressed.set("resume")}>
        <Text>Resume</Text>
      </View>
      {/* Chip 1: bound and shown, but layout collapsed it to zero size. */}
      <View style={box(10, 80, 0, 0)} onPress={() => pressed.set("zero")}>
        <Text>Zero</Text>
      </View>
      {/* Chip 2: bound and sized, but the overlay below covers it. */}
      <View style={box(10, 150, 120, 44)} onPress={() => pressed.set("covered")}>
        <Text>Covered</Text>
      </View>
      <View style={box(0, 140, 200, 70)}>
        <Text>Overlay</Text>
      </View>
      {/* Chip 3: shown and sized, but its press binding never landed. */}
      <View style={box(10, 240, 120, 44)}>
        <Text>Unbound</Text>
      </View>
      {/* Under a view whose clip path leaves it out: the press reaches it. */}
      <View style={box(10, 310, 120, 44)} onPress={() => pressed.set("through")}>
        <Text>Through</Text>
      </View>
      <View style={{ ...box(0, 300, 200, 70), clipPath: "inset(0 0 0 70% round 8px)" }}>
        <Text>Clipped</Text>
      </View>
      {/* A wide target whose middle the overlay below covers: a press at a
          position reaches the part of it nothing covers. */}
      <View
        style={box(10, 390, 200, 90)}
        onPress={(e) =>
          pressed.set(
            `edge at ${e.position.x} ${e.position.y} in ${e.pagePosition.x} ${e.pagePosition.y}`,
          )
        }
      >
        <Text>Wide</Text>
      </View>
      <View style={box(100, 380, 120, 110)}>
        <Text>Center overlay</Text>
      </View>
      {/* A pressable cover over a pressable target. */}
      <View style={box(220, 10, 120, 44)} onPress={() => pressed.set("press target")}>
        <Text>Press target</Text>
      </View>
      <View style={box(210, 0, 180, 70)} onPress={() => pressed.set("press cover")}>
        <Text>Press cover</Text>
      </View>
      {/* A cover that listens to touches over a pressable target. */}
      <View style={box(220, 100, 120, 44)} onPress={() => pressed.set("touch target")}>
        <Text>Touch target</Text>
      </View>
      <View style={box(210, 90, 180, 70)} onTouchStart={() => pressed.set("touch cover")}>
        <Text>Touch cover</Text>
      </View>
      {/* A child drawn over its pressable parent is part of the target. */}
      <View style={box(220, 190, 120, 44)} onPress={() => pressed.set("nested target")}>
        <Text>Nested target</Text>
        <View style={box(0, 0, 120, 44)} />
      </View>
      {/* A hit layer over a target in a pointerEvents: none subtree. */}
      <View style={{ ...box(220, 280, 120, 44), pointerEvents: "none" }}>
        <View style={box(0, 0, 120, 44)} onPress={() => pressed.set("layer target")}>
          <Text>Layer target</Text>
        </View>
      </View>
      <View style={box(210, 270, 180, 70)} onPress={() => pressed.set("hit layer")}>
        <Text>Layer cover</Text>
      </View>
      <Text>{`Pressed: ${pressed()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
