// A case of the API's test suite (docs/dev/compatibility.md): `SplitView`
// column widths (`sidebarWidth`, `contentWidth`) on a desktop window.
import { Text, View } from "nsh";
import { NavPage, NavStack, SplitView, createNavStack } from "nsh/base";

const sidebar = createNavStack(["sidebar"]);
const content = createNavStack(["content"]);
const detail = createNavStack(["detail"]);

export default function BaseSplitViewWidths() {
  return (
    <View style={{ width: 900, height: 300 }}>
      <SplitView
        style={{ flex: 1 }}
        sidebarWidth={240}
        contentWidth={{ min: 200, ideal: 260, max: 320 }}
        sidebar={
          <NavStack state={sidebar}>
            {() => (
              <NavPage title="Sidebar" testID="split-sidebar">
                <Text>Sidebar column</Text>
              </NavPage>
            )}
          </NavStack>
        }
        content={
          <NavStack state={content}>
            {() => (
              <NavPage title="Content" testID="split-content">
                <Text>Content column</Text>
              </NavPage>
            )}
          </NavStack>
        }
        detail={
          <NavStack state={detail}>
            {() => (
              <NavPage title="Detail" testID="split-detail">
                <Text>Detail column</Text>
              </NavPage>
            )}
          </NavStack>
        }
      />
    </View>
  );
}
