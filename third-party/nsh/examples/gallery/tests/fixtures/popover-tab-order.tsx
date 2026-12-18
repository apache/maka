import { mount, signal, Text, View, type ViewRef } from "nsh";
import { Window } from "nsh/desktop";
import { Popover } from "nsh/base";

// A stop, a popover with two stops in its panel that `onOpen` focuses,
// and a stop after it, each logging the focus it takes. The panel's view
// is at the end of the window, after the stop that follows the popover.
function App() {
  const log = signal("focus");
  const note = (what: string) => log.set(`${log()} ${what}`);
  let one!: ViewRef;
  const stop = (name: string, ref?: (r: ViewRef) => void) => (
    <View ref={ref} focusable onFocus={() => note(name)} style={{ width: 100, height: 30 }}>
      <Text>{name}</Text>
    </View>
  );
  return (
    <View style={{ flex: 1, paddingTop: 40, paddingLeft: 40, gap: 8 }}>
      <Text>{log()}</Text>
      {stop("before")}
      <Popover onOpen={() => one.focus()} trigger={stop("trigger")}>
        <View>
          {stop("one", (r) => (one = r))}
          {stop("two")}
        </View>
      </Popover>
      {stop("after")}
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
