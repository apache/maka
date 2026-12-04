// A case of the API's test suite (docs/dev/compatibility.md): the years
// a one-month `Calendar` of `nsh/base` pages through (`yearRange`, the
// start included, the end not), shown by its year toggle.
import { Text, View } from "nsh";
import { Calendar } from "nsh/base";

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <Calendar
        defaultValue="2026-10-05"
        yearRange={[2020, 2030]}
        renderItem={(item) => <Text>{item.kind === "day" ? `D${item.date}` : `${item.kind}:${item.value}`}</Text>}
      />
    </View>
  );
}

export default App;
