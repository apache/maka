// The web check of parts made by name from a TSX entry
// (`crates/nsh-platform-web/web/by-name-browser.test.mjs`, #6538): the entry imports `Shell` only; `Shell` makes
// `Page`, a sibling in the same UI set, by name (`native/src/lib.rs`). `nsh package` splits `Page`'s part off as a
// side module, which the page loads the first time `Shell` makes it.
import { mount } from "nsh";
import { Shell } from "fixture/by-name";

mount(() => <Shell />);
