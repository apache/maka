import { Dialog, Input, type InputRef } from "nsh/base";
import { mount, signal, Text, View } from "nsh";

const button = { height: 28 };

/** An input that is disabled, itself or (`region`) by the view around it.
 * "again" enables it and calls `focus()` on it in one update; the text
 * counts the times it took the focus. */
function Field(props: { name: string; multiline?: boolean; region?: boolean }) {
  const value = signal("");
  const off = signal(false);
  const focuses = signal(0);
  let input!: InputRef;
  return (
    <View>
      <View testID={`${props.name}-region`} disabled={!!props.region && off()}>
        <Input
          ref={input}
          testID={props.name}
          multiline={props.multiline}
          style={{ height: 40, backgroundColor: "#eeeeee" }}
          value={value()}
          disabled={!props.region && off()}
          onChange={(e) => value.set(e.value)}
          onFocus={() => focuses.update((n) => n + 1)}
        />
      </View>
      <View testID={`${props.name}-off`} onPress={() => off.set(true)} style={button}>
        <Text>{`${props.name} ${off() ? "off" : "on"} ${focuses()} "${value()}"`}</Text>
      </View>
      <View
        testID={`${props.name}-again`}
        onPress={() => {
          off.set(false);
          input.focus();
        }}
        style={button}
      >
        <Text>enable and focus</Text>
      </View>
    </View>
  );
}

/** A view that is enabled in the update that mounts an `autoFocus` input in
 * it, before the input is made or (`after`) after it. */
function Late(props: { name: string; after?: boolean }) {
  const shown = signal(false);
  const on = signal(false);
  const focuses = signal(0);
  return (
    <View>
      <View
        testID={props.name}
        onPress={() => {
          if (props.after) shown.set(true);
          on.set(true);
          shown.set(true);
        }}
        style={button}
      >
        <Text>{`${props.name} ${focuses()}`}</Text>
      </View>
      <View disabled={!on()}>
        {shown() ? (
          <Input autoFocus style={{ height: 32 }} onFocus={() => focuses.update((n) => n + 1)} />
        ) : null}
      </View>
    </View>
  );
}

/** An input that is disabled for screen readers only: it still takes text. */
function Said() {
  const value = signal("");
  return (
    <View>
      <Text>{`said "${value()}"`}</Text>
      <View testID="said" accessibilityState={{ disabled: true }}>
        <Input
          accessibilityState={{ disabled: true }}
          style={{ height: 32, backgroundColor: "#eeeeee" }}
          value={value()}
          onChange={(e) => value.set(e.value)}
        />
      </View>
    </View>
  );
}

/** A dialog written in a disabled view: it is not in that view. */
function InDialog() {
  const open = signal(false);
  const value = signal("");
  return (
    <View>
      <View testID="open" onPress={() => open.set(true)} style={button}>
        <Text>{`dialog "${value()}"`}</Text>
      </View>
      <View disabled>
        <Dialog open={open()} onOpenChange={(next) => open.set(next)}>
          <Input
            testID="in-dialog"
            style={{ width: 200, height: 40, backgroundColor: "#eeeeee" }}
            value={value()}
            onChange={(e) => value.set(e.value)}
          />
        </Dialog>
      </View>
    </View>
  );
}

mount(() => (
  <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
    <Late name="before" />
    <Late name="after" after />
    <Said />
    <InDialog />
    <Field name="single" />
    <Field name="multi" multiline />
    <Field name="region" multiline region />
  </View>
));
