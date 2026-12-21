import { test } from "nsh/test";

let failOnSecond = 0;
test.fails("retry fails passes on second attempt", () => {
  failOnSecond += 1;
  if (failOnSecond >= 2) {
    throw new Error("now failing as expected");
  }
});

let immediateFails = 0;
test.fails("retry fails passes immediately", () => {
  immediateFails += 1;
  throw new Error(`attempt ${immediateFails}`);
});
