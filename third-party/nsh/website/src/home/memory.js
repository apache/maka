// The memory arcs: the part under the pointer steps out of its arc and the number runs to the
// memory of an app up to that part. A name in the key does the same on every arc that has the part.
(() => {
  const calm = matchMedia("(prefers-reduced-motion: reduce)"), key = [...document.querySelectorAll(".h-key li")];
  const arcs = [...document.querySelectorAll(".h-gau")].map((box) => {
    const mb = JSON.parse(box.dataset.mb), figure = box.querySelector("b"), name = box.querySelector("small i"), parts = [...box.querySelectorAll("[data-look]")];
    let shown = mb.lit, frame = 0;
    function run(to) {
      cancelAnimationFrame(frame);
      const from = shown, start = performance.now();
      if (calm.matches || from === to) { shown = to; figure.textContent = to; return; }
      (function step(now) {
        const k = Math.min(1, Math.max(0, now - start) / 320);
        shown = from + (to - from) * (1 - (1 - k) ** 3);
        figure.textContent = Math.round(shown);
        if (k < 1) frame = requestAnimationFrame(step);
      })(start);
    }
    function show(look) {
      const at = parts.findIndex((part) => part.dataset.look === look);
      if (look && at < 0) return;
      parts.forEach((part, i) => part.classList.toggle("on", i === at));
      if (look) name.textContent = ` · ${key.find((li) => li.dataset.look === look).textContent.trim()}`;
      box.classList.toggle("named", !!look);
      run(mb[look ?? "lit"]);
    }
    for (const part of parts) part.addEventListener("pointerenter", () => show(part.dataset.look));
    box.querySelector("svg").addEventListener("pointerleave", () => show());
    return show;
  });
  for (const li of key) {
    li.addEventListener("pointerenter", () => arcs.forEach((show) => show(li.dataset.look)));
    li.addEventListener("pointerleave", () => arcs.forEach((show) => show()));
  }
})();
