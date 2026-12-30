// A `<Window>` whose one child is an expression that reads a signal.
import { mount, signal, Text } from "nsh";
import { Window } from "nsh/desktop";

const count = signal(0);

mount(() => (
  <Window id="main">
    {[count()].map(n => <Text testID="bump" onPress={() => count.set(count() + 1)}>{`Window ${n}`}</Text>)}
  </Window>
));
