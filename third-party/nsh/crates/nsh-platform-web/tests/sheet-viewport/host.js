export function createHost(player) {
  player.viewportDialogs = true;
  return {
    call(name) {
      if (name === "embed") {
        Object.assign(player.root.parentElement.style, { width: "320px", height: "200px", flex: "none" });
        return null;
      }
      if (name === "sheetGeometry") {
        const modal = document.querySelector(".nsh-modal");
        const body = modal.querySelector('[data-testid="sheet-body"]');
        return [
          player.root.getBoundingClientRect().height,
          modal.getBoundingClientRect().height,
          Math.round(modal.getBoundingClientRect().bottom - body.getBoundingClientRect().top),
        ];
      }
      throw new Error(`unknown call ${name}`);
    },
  };
}
