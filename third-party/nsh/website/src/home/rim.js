// The light in the wide glass arc at the end of the page: it slides to where the pointer is and settles there with a
// little inertia; with no pointer it wanders slowly by itself.
(() => {
  const section = document.querySelector(".h-close"), rim = section.querySelector(".h-rim"), spot = rim.querySelector(".h-rim__spot");
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  // the arc in the drawing's units: its middle, its radius and its centre's height
  const MIDDLE = 720, RADIUS = 1610, CENTRE = 1669;
  let x = MIDDLE, speed = 0, goal = null, raf = 0, last = 0, phase = 0, seen = false;
  function frame(now) {
    raf = 0;
    if (!seen || document.hidden) return;
    const dt = Math.min((now - last) / 1000, 0.05);
    last = now;
    if (goal === null) phase += dt * 0.36;
    const to = goal ?? MIDDLE + Math.sin(phase) * 430, pull = goal === null ? 5 : 46, drag = goal === null ? 4.6 : 11.5;
    speed += ((to - x) * pull - speed * drag) * dt;
    x += speed * dt;
    spot.setAttribute("cx", x.toFixed(1));
    spot.setAttribute("cy", (CENTRE - Math.sqrt(RADIUS ** 2 - (x - MIDDLE) ** 2)).toFixed(1));
    raf = requestAnimationFrame(frame);
  }
  const wake = () => { if (!raf) { last = performance.now(); raf = requestAnimationFrame(frame); } };
  section.addEventListener("pointermove", (e) => {
    if (e.pointerType !== "mouse") return;
    const box = rim.getBoundingClientRect();
    goal = Math.max(130, Math.min(1310, (e.clientX - box.left) / box.width * 1440));
  }, { passive: true });
  // from where the light is, not from the middle, so it never jumps
  section.addEventListener("pointerleave", () => { goal = null; phase = Math.asin(Math.max(-1, Math.min(1, (x - MIDDLE) / 430))); });
  document.addEventListener("visibilitychange", wake);
  new IntersectionObserver((es) => { seen = es[es.length - 1].isIntersecting; if (seen) wake(); }).observe(rim);
})();
