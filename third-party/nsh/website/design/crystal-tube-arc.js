// The segmented arc: glassArc is a copy of src/home/glass-arc.js, a module, which a page opened from disk cannot import.
// An arc of the mark's glass, cut in parts; drawn at build time. Each part knows which way is outward (--x, --y) and
// has a still outline that takes the pointer while the glass moves.
const ARC = (cx, cy, r0, r1, a0, a1) => { const p = (r, a) => { a *= Math.PI / 180; return (cx + r * Math.cos(a)).toFixed(2) + " " + (cy + r * Math.sin(a)).toFixed(2); }, b = a1 - a0 > 180 ? 1 : 0; const k = Math.min(7, (r1 - r0) * .28, (a1 - a0) * Math.PI / 180 * r0 * .32), o = k / r1 * 180 / Math.PI, n = k / r0 * 180 / Math.PI; return `M${p(r0 + k, a0)}L${p(r1 - k, a0)}Q${p(r1, a0)} ${p(r1, a0 + o)}A${r1} ${r1} 0 ${b} 1 ${p(r1, a1 - o)}Q${p(r1, a1)} ${p(r1 - k, a1)}L${p(r0 + k, a1)}Q${p(r0, a1)} ${p(r0, a1 - n)}A${r0} ${r0} 0 ${b} 0 ${p(r0, a0 + n)}Q${p(r0, a0)} ${p(r0 + k, a0)}Z`; };
let arcs = 0;
// parts: [{ v, look: "clear" | "pale" | "lit" }], laid from a0 to a1 with a gap between; the lit ones stand a little prouder
/** @returns {string} */
function glassArc(parts, { cx, cy, r0, r1, a0, a1, gap = 2 }) {
  const id = "ga" + ++arcs, sum = parts.reduce((s, p) => s + p.v, 0), free = a1 - a0 - gap * (parts.length - 1); let a = a0, s = "";
  const grad = (k) => `<radialGradient id="${id}${k}" gradientUnits="userSpaceOnUse" cx="${cx}" cy="${cy}" r="${r1 + 3}">` + [[r0 - 3, "e"], [r0 + (r1 - r0) * .30, "m"], [r0 + (r1 - r0) * .66, "m"], [r1 + 3, "o"]].map(([r, x]) => `<stop offset="${(r / (r1 + 3)).toFixed(3)}" style="stop-color:var(--g-${k}-${x})"/>`).join("") + "</radialGradient>";
  parts.forEach((p) => { const b = a + p.v / sum * free, up = p.look === "lit" ? 3 : 0, q = (d) => ARC(cx, cy, r0 - up + d, r1 + up - d, a + d / r1 * 57, b - d / r1 * 57); const mid = (a + b) / 2 * Math.PI / 180; s += `<g data-look="${p.look}"><g style="--x:${Math.cos(mid).toFixed(3)};--y:${Math.sin(mid).toFixed(3)}"><path d="${q(0)}" fill="url(#${id}${p.look})" style="stroke:var(--g-${p.look}-l)" stroke-width="1" stroke-linejoin="round"/><path d="${q(2.2)}" fill="none" style="stroke:var(--g-${p.look}-h)" stroke-width="1.1" stroke-linejoin="round"/></g><path class="hit" d="${q(-3)}" fill="none"/></g>`; a = b + gap; });
  return `<defs>${["clear", "honey", "red", "blue", "lit"].map(grad).join("")}</defs>${s}`;
}

const ring=document.querySelector("#ring");
ring.innerHTML=glassArc([{v:38,look:"lit"},{v:22,look:"blue"},{v:16,look:"honey"},{v:9,look:"red"},{v:26,look:"clear"}],{cx:200,cy:175,r0:92,r1:134,a0:-215,a1:35,gap:3.2});
for(const g of ring.querySelectorAll("[data-look]")){g.onpointerenter=()=>g.classList.add("on");g.onpointerleave=()=>g.classList.remove("on")}
