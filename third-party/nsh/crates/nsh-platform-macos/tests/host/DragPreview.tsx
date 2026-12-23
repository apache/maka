import { mount, signal, Text, View } from "nsh";

// A drag source with a preview, and a drop destination below and to the
// right of it, past two other boxes (#6511). The preview's top left corner
// follows the pointer a frame behind, so a drag down and to the right
// moves the pointer over the preview's panel on every frame.
const got = signal("nothing");

function App() {
  return (
    <View class="flex-1 bg-black">
      <View
        testID="source"
        dragValue="x"
        dragPreview={
          <View class="w-24 h-7 bg-gray-300">
            <Text>preview</Text>
          </View>
        }
        class="w-20 h-8 bg-gray-500"
      >
        <Text>drag me</Text>
      </View>
      <View class="flex-row gap-4 p-4">
        <View class="w-32 h-32 bg-gray-800" />
        <View class="w-32 h-32 bg-gray-800" />
        <View onDrop={() => got.set("target")} class="w-32 h-32 bg-blue-900">
          <View testID="target" class="flex-1" />
        </View>
      </View>
      <Text class="text-white">{`dropped on ${got()}`}</Text>
    </View>
  );
}

mount(App);
