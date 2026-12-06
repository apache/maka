// A case of the API's test suite (docs/dev/compatibility.md): the parts
// of `Calendar` of `nsh/base` the app styles and draws, and its layout
// props. Two months from October 2026 side by side, weeks starting on
// Monday, the weekends disabled, its arrows labelled by the app; every
// item drawn by `renderItem` (its kind and number), each part styled by
// its class and its inline style.
import { Text, View } from "nsh";
import { Calendar } from "nsh/base";

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <Calendar
        defaultValue="2026-10-05"
        numberOfMonths={2}
        firstDayOfWeek={1}
        disabledMatcher={[0, 6]}
        previousAccessibilityLabel="Earlier"
        nextAccessibilityLabel="Later"
        headerClass="bg-[#110000]"
        headerStyle={{ opacity: 0.9 }}
        bodyClass="bg-[#220000]"
        bodyStyle={{ opacity: 0.8 }}
        monthClass="bg-[#330000]"
        monthStyle={{ opacity: 0.7 }}
        rowClass="bg-[#440000]"
        rowStyle={{ opacity: 0.6 }}
        itemClass="bg-[#550000]"
        itemStyle={{ opacity: 0.5 }}
        renderItem={(item) => (
          <Text>{item.kind === "day" ? `D${item.date}` : item.kind === "weekday" ? `W${item.value}` : `${item.kind}:${item.value}`}</Text>
        )}
      />
    </View>
  );
}

export default App;
