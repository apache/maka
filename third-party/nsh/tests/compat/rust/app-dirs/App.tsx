import { mount, signal, Text, View } from "nsh";
import process from "process";
import { Directories } from "app/native";

const initial = Directories.sync(process.dataDir);
const later = signal("waiting");
const checked = signal("");
Directories.later(process.dataDir).then((result) => later.set(result));

mount(() => (
  <View class="flex-1 items-center justify-center gap-4">
    <Text>Sync {initial}</Text>
    <Text>Async {later()}</Text>
    <View testID="check" class="px-4 py-2" onPress={() => checked.set(Directories.sync(process.dataDir))}>
      <Text>Check again</Text>
    </View>
    <Text>{checked() && `Checked ${checked()}`}</Text>
  </View>
));
