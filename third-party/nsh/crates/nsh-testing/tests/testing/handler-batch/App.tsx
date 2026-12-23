import { effect, mount, signal, Text, untracked, View } from "nsh";
import { Button, Checkbox, Toggle } from "nsh/base";

// Two writes in one handler: a dependent effect runs once after it, for a
// view's listener and for a Rust component's event alike (#6525).
function App() {
  const a = signal(0);
  const b = signal(0);
  const runs = signal(0);
  effect(() => {
    a();
    b();
    untracked(() => runs.update((n) => n + 1));
  });
  const write = () => {
    a.update((n) => n + 1);
    b.update((n) => n + 1);
  };
  return (
    <View>
      <View testID="view" role="button" onPress={write}>
        <Text>View</Text>
      </View>
      <Button testID="button" onPress={write}>
        <Text>Button</Text>
      </Button>
      <Checkbox testID="checkbox" checked={false} onChange={write}>
        <Text>Checkbox</Text>
      </Checkbox>
      <Toggle testID="toggle" pressed={false} onChange={write}>
        <Text>Toggle</Text>
      </Toggle>
      <Text>{`runs:${runs()}`}</Text>
    </View>
  );
}

mount(App);
