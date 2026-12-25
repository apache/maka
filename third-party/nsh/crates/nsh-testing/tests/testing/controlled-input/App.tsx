import { computed, effect, type InputRef, mount, signal, split, Text, untracked, View } from "nsh";
import { Button, Input, type InputProps } from "nsh/base";

// Inputs whose `value` follows what the app keeps of an edit. Most handlers
// leave it as it was for some edits: the input then goes back to it.

const digits = (text: string) => text.replace(/\D/g, "");

/** Takes digits; counts the runs of an effect that reads what it holds. */
function Digits() {
  const code = signal("");
  const runs = signal(0);
  effect(() => {
    code();
    untracked(() => runs.set(runs() + 1));
  });
  return (
    <View>
      <Input testID="digits" value={code()} onChange={({ value }) => code.set(digits(value))} />
      <Text>{`runs: ${runs()}`}</Text>
    </View>
  );
}

/** Takes three characters. */
function Short() {
  const name = signal("");
  return <Input testID="short" value={name()} onChange={({ value }) => name.set(value.slice(0, 3))} />;
}

/** Takes no edit; "Check" writes the value as it was, a moment later. */
function Late() {
  const text = signal("");
  return (
    <View>
      <Input testID="late" value={text()} />
      <Button onPress={() => setTimeout(() => text.set(text()), 20)}>Check</Button>
    </View>
  );
}

/** Keeps the edit whole and shows its digits. */
function Shown() {
  const typed = signal("");
  const shown = computed(() => digits(typed()));
  return <Input testID="shown" value={shown()} onChange={({ value }) => typed.set(value)} />;
}

/** Keeps its text in an object, a new one for each edit. */
function Entry() {
  const entry = signal({ code: "", edits: 0 });
  return (
    <View>
      <Input
        testID="entry"
        value={entry().code}
        onChange={({ value }) => entry.set({ code: digits(value), edits: entry().edits + 1 })}
      />
      <Text>{`entry edits: ${entry().edits}`}</Text>
    </View>
  );
}

/** Objects of one id are one value to its signal, which keeps the first. */
function Same() {
  const row = signal({ id: 1, name: "ab" }, { equals: (a, b) => a.id === b.id });
  return <Input testID="same" value={row().name} onChange={({ value }) => row.set({ id: 1, name: value })} />;
}

/** Every write of its signal counts as a change. */
function Always() {
  const code = signal("", { equals: false });
  return <Input testID="always" value={code()} onChange={({ value }) => code.set(digits(value))} />;
}

/** Writes the edit, then what it held, in one handler. */
function Undone() {
  const text = signal("ab");
  return (
    <Input
      testID="undone"
      value={text()}
      onChange={({ value }) => {
        text.set(value);
        text.set("ab");
      }}
    />
  );
}

/** Passes every prop but its label on to the input. */
function Labeled(props: InputProps & { label: string }) {
  const [own, input] = split(props, ["label"]);
  return (
    <View>
      <Text>{own.label}</Text>
      <Input {...input} />
    </View>
  );
}

function Wrapped() {
  const code = signal("");
  return <Labeled label="Code" testID="wrapped" value={code()} onChange={({ value }) => code.set(digits(value))} />;
}

/** An edit changes another prop of its input, not the value. */
function Note() {
  const note = signal("");
  const edits = signal(0);
  return (
    <Labeled
      label="Note"
      testID="note"
      value={note()}
      placeholder={`${edits()} edits`}
      onChange={() => edits.set(edits() + 1)}
    />
  );
}

/** Writes its signal as it was whenever a composition moves on. */
function Pinyin() {
  const code = signal("");
  const heard = signal("");
  let field: InputRef | undefined;
  return (
    <View>
      <Input
        testID="pinyin"
        ref={(r) => (field = r)}
        value={code()}
        onChange={({ value }) => {
          heard.set(value);
          code.set(digits(value));
        }}
        onCompositionChange={() => code.set(code())}
      />
      <Button onPress={() => field?.commitComposition()}>Commit</Button>
      <Text>{`heard: ${heard()}`}</Text>
    </View>
  );
}

mount(() => (
  <View>
    <Digits />
    <Short />
    <Late />
    <Shown />
    <Entry />
    <Same />
    <Always />
    <Undone />
    <Wrapped />
    <Note />
    <Pinyin />
  </View>
));
