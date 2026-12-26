import { mount, signal, split, View } from "nsh";
import { Input, type InputProps } from "nsh/base";
import { Field } from "test/fields";

// Inputs that get their props from a function, as from a form's
// `register("name")`. An edit writes the text, or leaves it, and that the
// input was touched, which its placeholder tells.

type Keep = (text: string) => string | undefined;

const digits: Keep = (text) => text.replace(/\D/g, "");
/** Takes no edit: the app saves it later. */
const later: Keep = () => undefined;

/** Gives getters: each prop is read when it is asked for. */
function getters(keep: Keep) {
  const text = signal("");
  const touched = signal(false);
  return () => ({
    get value() {
      return text();
    },
    get placeholder() {
      return touched() ? "Touched" : "New";
    },
    onChange: ({ value }: { value: string }) => {
      const kept = keep(value);
      if (kept !== undefined) text.set(kept);
      touched.set(true);
    },
  });
}

/** Gives values: all the props are read when the function is called. */
function values(keep: Keep) {
  const props = getters(keep);
  return () => ({ ...props() });
}

/** Spreads a prop that holds the input's. */
function Member(props: { label: string; input: InputProps }) {
  return <Input {...props.input} accessibilityLabel={props.label} />;
}

/** Hands on the props it does not take. */
function Rest(props: InputProps & { label: string }) {
  const [own, input] = split(props, ["label"]);
  return <Input {...input} accessibilityLabel={own.label} />;
}

/** Gives each prop by its name. */
function Named(props: InputProps & { label: string }) {
  return (
    <Input
      value={props.value}
      placeholder={props.placeholder}
      onChange={props.onChange}
      accessibilityLabel={props.label}
    />
  );
}

function Inputs(props: { name: string; make: () => () => InputProps }) {
  const call = props.make();
  const member = props.make();
  const rest = props.make();
  const named = props.make();
  const component = props.make();
  return (
    <View>
      <Input {...call()} accessibilityLabel={`${props.name}, call`} />
      <Member input={member()} label={`${props.name}, member`} />
      <Rest {...rest()} label={`${props.name}, rest`} />
      <Named {...named()} label={`${props.name}, named`} />
      <Field {...(component() as object)} label={`${props.name}, component`} />
    </View>
  );
}

mount(() => (
  <View>
    <Inputs name="Note of getters" make={() => getters(later)} />
    <Inputs name="Note of values" make={() => values(later)} />
    <Inputs name="Code of getters" make={() => getters(digits)} />
    <Inputs name="Code of values" make={() => values(digits)} />
  </View>
));
