import { type InputRef, mount, signal } from "nsh";
import { Input } from "nsh/base";

// A file name field that selects the name without its extension as it takes
// the focus (`setSelection`), as a rename field does (#6096).
const value = signal("report.pdf");
let ref: InputRef | undefined;
mount(() => (
  <Input
    testID="name"
    autoFocus
    ref={(r) => (ref = r)}
    value={value()}
    onChange={(e) => value.set(e.value)}
    onFocus={() => ref?.setSelection(0, 6)}
  />
));
