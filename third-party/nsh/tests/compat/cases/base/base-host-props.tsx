// A case of the API's test suite (docs/dev/compatibility.md): a component's
// host takes the props of a view: `focusable` false leaves a pressable
// component out of the Tab order, and one given none keeps its own; what
// the app gives it for screen readers (`accessibilityValue`) wins over
// what the component says of itself, which comes back once the app clears
// it. Its script checks each.
import { Text, View, signal } from "nsh";
import { Button, Progress, Switch } from "nsh/base";

function App() {
  const stepped = signal(true);
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Button testID="focus-skipped" focusable={false}>
        <Text>Pointer only</Text>
      </Button>
      <Switch testID="focus-switch" focusable={false} />
      <Button testID="focus-stop">
        <Text>Stop</Text>
      </Button>
      <Progress
        testID="steps"
        value={40}
        accessibilityValue={stepped() ? { text: "Step 2 of 5" } : undefined}
      />
      <View testID="unstep" onPress={() => stepped.set(false)} style={{ height: 20 }} />
    </View>
  );
}

export default App;
