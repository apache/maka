// Drives two touch pointers at once with raw pointer events: `app.touch`
// does not reach native pans.
export function createHost(player) {
  const at = (id) => {
    const el = player.root.querySelector(`[data-testid="${id}"]`);
    const r = el.getBoundingClientRect();
    return { el, x: r.left + r.width / 2, y: r.top + r.height / 2 };
  };
  const fire = (target, type, pointerId, x, y) =>
    target.dispatchEvent(new PointerEvent(type, {
      bubbles: true, cancelable: true, composed: true, pointerId, pointerType: "touch",
      isPrimary: pointerId === 11, clientX: x, clientY: y,
      button: type === "pointermove" ? -1 : 0, buttons: type === "pointerup" ? 0 : 1,
      pressure: type === "pointerup" ? 0 : 0.5,
    }));
  let pan, index;
  return {
    call(name) {
      if (name === "fingersDown") {
        pan = at("pan");
        index = at("index");
        // The first finger starts dragging the pan, then the second goes
        // down on the index, whose responder blocks.
        fire(pan.el, "pointerdown", 11, pan.x, pan.y);
        for (let i = 1; i <= 4; i++) fire(pan.el, "pointermove", 11, pan.x, pan.y + 10 * i);
        fire(index.el, "pointerdown", 12, index.x, index.y);
        fire(index.el, "pointermove", 12, index.x, index.y + 20);
        return null;
      }
      if (name === "fingersUp") {
        for (let i = 5; i <= 8; i++) fire(pan.el, "pointermove", 11, pan.x, pan.y + 10 * i);
        fire(pan.el, "pointerup", 11, pan.x, pan.y + 80);
        fire(index.el, "pointerup", 12, index.x, index.y + 20);
        return null;
      }
      throw new Error(`unknown call ${name}`);
    },
  };
}
