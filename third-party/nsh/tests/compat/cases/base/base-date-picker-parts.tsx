// A case of the API's test suite (docs/dev/compatibility.md): the parts of
// `DatePicker` of `nsh/base` the app styles on a phone, where its calendar
// is a sheet over a backdrop, open at first (`defaultOpen`): its life
// (`onOpen`, `onCancel`, `onClose`); the sheet, its backdrop, its calendar
// and the calendar's header, body, months and rows; the presets' column, a
// preset and its description; the time's row and field, its segments and
// `:`; the clear button. Each part has a class (and most an inline style)
// of its own, so its script checks each. A second picker without a value
// gives a picked day the app's time (`defaultTime`).
import { Text, View, signal } from "nsh";
import { DatePicker } from "nsh/base";

function App() {
  const log = signal<string[]>([]);
  const add = (line: string) => log.set([...log(), line]);
  const alarm = signal("Alarm: none");
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Text>{`Life: ${log().join(", ")}`}</Text>
      <Text>{alarm()}</Text>
      <DatePicker
        defaultValue="2026-10-09T09:30"
        onOpen={() => add("open")}
        onClose={() => add("close")}
        onCancel={() => add("cancel")}
        defaultOpen
        accessibilityLabel="Parts"
        timePrecision="minute"
        cleanable
        clearButtonAccessibilityLabel="ClearParts"
        clearButton={<Text>ClearX</Text>}
        clearButtonClass="bg-[#010101]"
        presets={[{ label: "Launch", value: "2026-10-20T10:00", description: "LaunchDay" }]}
        presetsClass="bg-[#020202]"
        presetClass="bg-[#030303]"
        presetDescriptionClass="bg-[#040404]"
        backdropClass="bg-[#050505]"
        backdropStyle={{ opacity: 0.4 }}
        popupClass="bg-[#060606]"
        popupStyle={{ opacity: 0.95 }}
        calendarClass="bg-[#070707]"
        calendarStyle={{ opacity: 0.85 }}
        headerClass="bg-[#080808]"
        headerStyle={{ opacity: 0.75 }}
        bodyClass="bg-[#090909]"
        bodyStyle={{ opacity: 0.65 }}
        monthClass="bg-[#0a0a0a]"
        monthStyle={{ opacity: 0.55 }}
        rowClass="bg-[#0b0b0b]"
        rowStyle={{ opacity: 0.45 }}
        timeClass="bg-[#0c0c0c]"
        timeStyle={{ opacity: 0.35 }}
        timeLabel={<Text>PartsTime</Text>}
        timeAccessibilityLabel="PartsField"
        timeFieldClass="bg-[#0d0d0d]"
        timeFieldStyle={{ opacity: 0.25 }}
        segmentClass="bg-[#0e0e0e]"
        separatorClass="bg-[#0f0f0f]"
        separatorStyle={{ opacity: 0.15 }}
        renderSegment={(segment) => <Text>{`S${segment.label}`}</Text>}
        previousAccessibilityLabel="PartsPrev"
        trigger={<View testID="parts" style={{ height: 30 }}><Text>PartsTrigger</Text></View>}
      />
      <DatePicker
        onChange={({ value }) => alarm.set(`Alarm: ${String(value).slice(10)}`)}
        accessibilityLabel="Alarm"
        timePrecision="minute"
        defaultTime="08:15"
        renderItem={(item) => <Text>{item.kind === "day" ? `Day${item.value}` : item.kind}</Text>}
        trigger={<View testID="alarm" style={{ height: 30 }}><Text>AlarmTrigger</Text></View>}
      />
    </View>
  );
}

export default App;
