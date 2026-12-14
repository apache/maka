import { List, mount, signal, Text, View } from "nsh";

// A list whose first row sticks (#5521). Every row is pressable and says
// which one a press reached.
const rows = Array.from({ length: 40 }, (_, i) => i);
const pressed = signal("Pressed: none");

mount(() => (
  <View style={{ flex: 1 }}>
    <Text testID="pressed">{pressed()}</Text>
    <List each={rows} stickyHeaderIndices={[0]} testID="l" style={{ flex: 1 }}>
      {(i) => (
        <View testID={`row${i()}`} onPress={() => pressed.set(`Pressed: row ${i()}`)} style={{ height: 40 }}>
          <Text>{`Row ${i()}`}</Text>
        </View>
      )}
    </List>
  </View>
));
