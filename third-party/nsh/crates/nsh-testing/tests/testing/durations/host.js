// A page host whose timers can be put farther out than a clock can
// represent. They never fire; the host must answer later calls all the same.
export function createHost(player) {
  const timer = (ms) => setTimeout(() => player.hostEvent("never", ms), ms);
  return {
    async call(name) {
      if (name === "timerInfinity") timer(Infinity);
      if (name === "timerHuge") timer(1e308);
      if (name === "timer1e22") timer(1e22);
      if (name === "timerAfterHuge") {
        timer(1e308);
        return new Promise((resolve) => setTimeout(() => resolve("normal"), 10));
      }
      return name;
    },
  };
}
