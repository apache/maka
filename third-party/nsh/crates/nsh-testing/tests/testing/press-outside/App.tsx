import { mount } from "nsh";
import { Window } from "nsh/desktop";

import { Panel } from "./Panel";

mount(() => <Window id="main">{Panel}</Window>);
