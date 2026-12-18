import { mount } from "nsh";
import { Composers } from "./Composers";

/** Four hundred lines: after the change of width TextKit 2 estimates where
 * most of them are, and places hundreds of points of them anew with each
 * viewport it lays out. */
mount(() => <Composers lines={400} />);
