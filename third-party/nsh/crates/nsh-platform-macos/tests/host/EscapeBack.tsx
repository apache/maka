// `app.back()` behavior on the macOS host (`EscapeBack.test.tsx`):
// 1. In a `closeOnEscape` popup with a focused field inside an inner dialog,
//    one `app.back()` dismisses only the inner dialog; a second closes the popup.
// 2. In an ordinary window while an input is composing marked text, one
//    `app.back()` cancels only the composition and keeps the input focused.
// 3. In an ordinary window, one Escape in a dialog's focused field closes the
//    dialog.
import { mount, signal, Text, View, WebView } from "nsh";
import { Dialog, Input } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const real = signal("asking");
  const popupOpen = signal(false);
  const dialogOpen = signal(false);
  const inputFocused = signal(false);
  const mainFocused = signal(false);
  const mainValue = signal("");
  const composing = signal("");
  const formOpen = signal(false);
  const formFocused = signal(false);
  WebView.inputAvailable().then((available) => real.set(`${available}`));
  return (
    <View style={{ flex: 1, padding: 16, gap: 8 }}>
      <Text>{`Real host: ${real()}`}</Text>
      <Text>{`State: popup=${popupOpen()} dialog=${dialogOpen()} focused=${inputFocused()}`}</Text>
      <Text>{`Main: focused=${mainFocused()} value=[${mainValue()}] composing=[${composing()}]`}</Text>
      <Text>{`Form: open=${formOpen()} focused=${formFocused()}`}</Text>
      <Input
        testID="main-input"
        value={mainValue()}
        onChange={(e) => mainValue.set(e.value)}
        onCompositionChange={(e) => composing.set(e.composing ? e.text : "")}
        onFocus={() => mainFocused.set(true)}
        onBlur={() => mainFocused.set(false)}
        style={{ height: 36 }}
      />
      <View
        role="button"
        accessibilityLabel="Open popup"
        onPress={() => {
          dialogOpen.set(true);
          popupOpen.set(true);
        }}
        style={{ height: 32, justifyContent: "center" }}
      >
        <Text>Open popup</Text>
      </View>
      <View
        role="button"
        accessibilityLabel="Open form"
        onPress={() => formOpen.set(true)}
        style={{ height: 32, justifyContent: "center" }}
      >
        <Text>Open form</Text>
      </View>
      <Dialog open={formOpen()} animation="none" onOpenChange={({ open }) => formOpen.set(open)}>
        <View style={{ width: 240, padding: 12 }}>
          <Input
            testID="form-input"
            autoFocus
            onFocus={() => formFocused.set(true)}
            onBlur={() => formFocused.set(false)}
            style={{ height: 36 }}
          />
        </View>
      </Dialog>
      <Window
        id="escape-popup"
        kind="popup"
        closeOnEscape={true}
        closeOnBlur={false}
        open={popupOpen()}
        onOpenChange={({ open }) => popupOpen.set(open)}
        defaultSize={{ width: 240, height: 140 }}
      >
        <View style={{ flex: 1, padding: 12 }}>
          <Text>Popup body</Text>
          <Dialog
            open={dialogOpen()}
            animation="none"
            onOpenChange={({ open }) => dialogOpen.set(open)}
          >
            <View style={{ flex: 1, padding: 12 }}>
              <Input
                testID="dialog-input"
                autoFocus
                onFocus={() => inputFocused.set(true)}
                style={{ height: 36 }}
              />
            </View>
          </Dialog>
        </View>
      </Window>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
