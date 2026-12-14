import { mount, Scroll, Text, View, signal } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const pressed = signal(false);
  return <Scroll testID="scroller" style={{ height: 100 }}>
    <View class="flex-row gap-[8px]">
      <View testID="first" onPress={() => pressed.set(!pressed())}
        accessibilityState={{ pressed: pressed() }}
        class="size-[20px] aria-pressed:translate-x-[40px] aria-pressed:translate-y-[3px]" />
      <View testID="second" class="size-[20px]" />
    </View>
    <Text>{pressed() ? "On" : "Off"}</Text>
    <View style={{ height: 500 }} />
  </Scroll>;
}

mount(() => <Window id="main">{App}</Window>);
