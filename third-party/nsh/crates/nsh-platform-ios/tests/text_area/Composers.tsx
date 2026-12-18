import { LayoutAnimation, signal, Text, View, type LayoutAnimationConfig } from "nsh";
import { Input } from "nsh/base";

/** Renders the app 200 ms after each edit, and again at 700 ms, once any
 * animation of the narrowing ended (an invisible count). An input reports
 * its caret as it scrolls, as its selection changes and as the app renders:
 * TextKit 2 placing a line it had estimated moves the caret with none of
 * these, and the last report would keep where the estimate put it. */
const renders = signal(0);
const renderSoon = () => {
  setTimeout(() => renders.set(renders() + 1), 200);
  setTimeout(() => renders.set(renders() + 1), 700);
};

/** A multiline input holding `text` that narrows as the user types into
 * it, as a chat composer does when its send button shows beside it, in a
 * layout animation of that update with `animation`. Where its caret is
 * (`onCaretMove`, in the input, its scrolling applied) and how wide it is
 * show below it. */
function Composer(props: { id: string; text: string; animation?: LayoutAnimationConfig }) {
  const typed = signal(false);
  const width = signal(0);
  const caret = signal("none");
  return (
    <View style={{ margin: 8 }}>
      <Input
        testID={props.id}
        multiline
        defaultValue={props.text}
        onChange={() => {
          renderSoon();
          if (typed()) return;
          if (props.animation) LayoutAnimation.configureNext(props.animation);
          typed.set(true);
        }}
        onLayout={(e) => width.set(Math.round(e.bounds.size.width))}
        onCaretMove={(e) => caret.set(`${Math.round(e.bounds.origin.y)} ${Math.round(e.bounds.size.height)}`)}
        style={{ width: typed() ? 240 : 320, height: 100, fontSize: 17 }}
      />
      <Text>{`${props.id} width ${width()}`}</Text>
      <Text>{`${props.id} caret ${caret()}`}</Text>
    </View>
  );
}

/** Four composers of `lines` lines, far more than an input shows: each fits
 * the input's width at first and wraps once it narrows. */
export function Composers(props: { lines: number }) {
  const text = Array.from({ length: props.lines }, (_, i) => `line ${i + 1} of a text that wraps in two`).join("\n");
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Composer id="plain" text={text} />
      {/* UIKit's view animation. */}
      <Composer id="eased" text={text} animation={LayoutAnimation.Presets.easeInEaseOut} />
      {/* A physics spring: UIKit's property animator. */}
      <Composer
        id="spring"
        text={text}
        animation={{ duration: 400, update: { type: "spring", stiffness: 300, damping: 30 } }}
      />
      {/* A view animation of no duration. */}
      <Composer id="instant" text={text} animation={{ duration: 0, update: { type: "easeInEaseOut" } }} />
      <Text style={{ opacity: 0 }}>{`renders ${renders()}`}</Text>
    </View>
  );
}
