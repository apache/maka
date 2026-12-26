import { Image, mount, signal, Text, View } from "nsh";

// `run.py`'s server, through `adb reverse`: `/slow` answers after seconds, `/quick` at once.
const SERVER = "http://127.0.0.1:8933";
const step = signal(0);
const loaded = signal("");

mount(() => (
  <View style={{ flex: 1, paddingTop: 64, gap: 12 }}>
    <View onPress={() => step.set(step() + 1)}>
      <Text>{`step ${step()}${loaded()}`}</Text>
    </View>
    {step() === 1 ? (
      <View>
        {[1, 2, 3, 4, 5, 6].map((i) => (
          <Image src={`${SERVER}/slow/${i}`} style={{ width: 40, height: 40 }} />
        ))}
      </View>
    ) : null}
    {step() === 2 ? (
      <Image src={`${SERVER}/quick`} onLoad={() => loaded.set(", loaded")} style={{ width: 90, height: 90 }} />
    ) : null}
  </View>
));
