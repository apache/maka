import { mount } from "nsh";
import { Composers } from "./Composers";

/** Forty lines, a long message in a chat composer. */
mount(() => <Composers lines={40} />);
