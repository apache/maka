import { mount, signal, Text, untracked, View } from "nsh";
import { Dialog } from "nsh/base";

// A component that passes its children into a Dialog beside a sibling that
// reads a signal; the child flips that signal as it is built (capped, so a
// rebuild loop ends).
const flag = signal(false);
const builds = signal(0);

function Inner() {
  untracked(() => {
    builds.update((n) => n + 1);
    if (builds() < 50) flag.set(!flag());
  });
  return <Text>Inner</Text>;
}

function Modal(props: { children?: JSX.Element }) {
  return (
    <Dialog open onOpenChange={() => {}}>
      <If when={flag()}>
        <Text>Flag on</Text>
      </If>
      {props.children}
    </Dialog>
  );
}

mount(() => (
  <View>
    <Text>{`builds:${builds()}`}</Text>
    <Modal>
      <Inner />
    </Modal>
  </View>
));
