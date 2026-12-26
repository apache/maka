// A `ShaderTransition` that mounts with a value and changes it: each reads
// the clock, which WebAssembly has only through the page.
import { mount, ShaderTransition, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "nsh/base";

const page = signal(1);

function App() {
  return (
    <View class="flex-1 p-4 gap-4">
      <Button onPress={() => page.update((n) => n + 1)}>Next</Button>
      <Button onPress={() => page.update((n) => n - 1)}>Previous</Button>
      <ShaderTransition value={page()} duration={5000} style={{ height: 120 }}>
        <Text>Page {page()}</Text>
      </ShaderTransition>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
