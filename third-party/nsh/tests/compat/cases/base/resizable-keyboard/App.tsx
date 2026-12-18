import { mount, platform, signal, Text, View } from "nsh";
import { ResizablePanel, ResizablePanelGroup } from "nsh/base";

mount(() => {
  const vertical = signal(false);
  const locked = signal(false);
  const reports = signal(0);
  const focus = signal("");
  return (
    <View testID={`host-${platform.os}`} class="flex-1 p-4 gap-2 bg-white text-black">
      <View testID="vertical" focusable={false} class="h-6" onPress={() => vertical.set(true)}>
        <Text>Vertical</Text>
      </View>
      <View testID="lock" focusable={false} class="h-6" onPress={() => locked.set(true)}>
        <Text>Lock</Text>
      </View>
      <View focusable role="button" class="h-6" onFocus={() => focus.set("before")}>
        <Text>Before</Text>
      </View>
      <ResizablePanelGroup axis={vertical() ? "vertical" : "horizontal"} disabled={locked()}
        style={{ width: 230, height: 160 }} handleAccessibilityLabel="Resize panels"
        handleClass="bg-red-500 group-focus-visible:bg-blue-500"
        onResize={() => reports.set(reports() + 1)}>
        <ResizablePanel testID="first-panel" size={100} minSize={70} maxSize={115}>
          <Text>First panel</Text>
        </ResizablePanel>
        <ResizablePanel minSize={35}><Text>Second panel</Text></ResizablePanel>
      </ResizablePanelGroup>
      <View focusable role="button" class="h-6" onFocus={() => focus.set("after")}>
        <Text>After</Text>
      </View>
      <Text>{`Last focused control: ${focus()}, reports ${reports()}`}</Text>
    </View>
  );
});
