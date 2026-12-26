(()=>{const $=i=>document.getElementById(i),calm=matchMedia("(prefers-reduced-motion:reduce)").matches;
// the same line in both languages lights together
document.querySelectorAll(".h-pre [data-l]").forEach(u=>{const set=v=>document.querySelectorAll(`.h-pre [data-l="${u.dataset.l}"]`).forEach(x=>x.classList.toggle("on",v));u.onmouseenter=()=>set(true);u.onmouseleave=()=>set(false)});
let c=0;const lineRun=l=>document.querySelectorAll(`.h-pre [data-l="${l}"]`).forEach(u=>{u.classList.remove("run");void u.offsetWidth;u.classList.add("run")});$("h-tap").onclick=()=>{lineRun(7);setTimeout(()=>{lineRun(4);$("h-out").textContent="Count: "+ ++c},calm?0:180)};
// TSX or Rust: the panel keeps its height, only the code changes
const tabs=[...document.querySelectorAll("#h-code [data-code]")],pick=t=>{for(const b of tabs){const on=b===t;b.setAttribute("aria-checked",on);b.tabIndex=on?0:-1}document.querySelectorAll("#h-code [data-lang]").forEach(p=>p.classList.toggle("off",p.dataset.lang!==t.dataset.code))};
tabs.forEach((b,i)=>{b.onclick=()=>pick(b);b.onkeydown=e=>{if(e.key!=="ArrowLeft"&&e.key!=="ArrowRight")return;e.preventDefault();const n=tabs[(i+1)%tabs.length];pick(n);n.focus()}});
})();
