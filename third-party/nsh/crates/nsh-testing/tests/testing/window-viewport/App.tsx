// A desktop app whose main window says its own size, with a modal dialog
// as tall as the window: its foot sits at the window's bottom edge.
import { mount, View } from "nsh";
import { Dialog } from "nsh/base";
import { Window } from "nsh/desktop";

mount(() => (
  <Window id="main" title="Sized" defaultSize={{ width: 1280, height: 820 }}>
    <View testID="root" class="flex-1" />
    <Dialog open onOpenChange={() => {}} accessibilityLabel="Box" role="dialog" class="absolute inset-0">
      <View class="flex-1" />
      <View testID="foot" style={{ height: 40 }} />
    </Dialog>
  </Window>
));
