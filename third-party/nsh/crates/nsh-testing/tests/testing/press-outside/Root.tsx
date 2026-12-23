import { mount } from "nsh";

import { Panel } from "./Panel";

// No window of its own: the overlay is shown in the surface's root view, as
// on the web and in a desktop app that opens no `<Window>`.
mount(Panel);
