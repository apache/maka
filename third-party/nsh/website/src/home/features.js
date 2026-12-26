// The features' moving parts: glass that bends what is behind it, typing with an input method, a
// selection under a loupe, components that work, and a word filled by a shader.
(() => {
  const root = document.documentElement, calm = matchMedia("(prefers-reduced-motion: reduce)");
  const wait = (ms) => new Promise((done) => setTimeout(done, ms));

  // Glass. Only Chromium runs an SVG filter on what is behind an element; elsewhere the pieces keep the plain blur.
  // The map says for each point how far it looks toward the middle of the piece: most at the edge, nothing past the rim.
  function lens(piece, filter, rim) {
    const w = Math.round(piece.offsetWidth), h = Math.round(piece.offsetHeight);
    if (!w || !h) return;
    const map = document.createElement("canvas"), r = Math.min(parseFloat(getComputedStyle(piece).borderRadius) || 0, h / 2, w / 2);
    map.width = w; map.height = h;
    const paper = map.getContext("2d"), image = paper.createImageData(w, h);
    for (let y = 0, at = 0; y < h; y++) for (let x = 0; x < w; x++, at += 4) {
      const px = x + 0.5 - w / 2, py = y + 0.5 - h / 2, qx = Math.abs(px) - w / 2 + r, qy = Math.abs(py) - h / 2 + r;
      const ox = Math.max(qx, 0), oy = Math.max(qy, 0), out = Math.hypot(ox, oy), deep = r - out - Math.min(Math.max(qx, qy), 0);
      const nx = out ? ox / out : qx > qy ? 1 : 0, ny = out ? oy / out : qx > qy ? 0 : 1;
      const bend = Math.max(0, 1 - Math.max(deep, 0) / rim) ** 2;
      image.data[at] = 127.5 - 127.5 * bend * nx * Math.sign(px);
      image.data[at + 1] = 127.5 - 127.5 * bend * ny * Math.sign(py);
      image.data[at + 2] = 128; image.data[at + 3] = 255;
    }
    paper.putImageData(image, 0, 0);
    const source = filter.querySelector("feImage");
    source.setAttribute("href", map.toDataURL());
    source.setAttribute("width", w); source.setAttribute("height", h);
  }
  if (navigator.userAgentData?.brands.some((b) => b.brand === "Chromium")) {
    const defs = document.body.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "svg"));
    defs.setAttribute("aria-hidden", "true");
    defs.style.cssText = "position:absolute;width:0;height:0";
    document.querySelectorAll(".f-all [data-lens]").forEach((piece, i) => {
      const [rim, pull, soft] = piece.dataset.lens.split(",").map(Number), id = `f-lens-${i}`;
      defs.insertAdjacentHTML("beforeend", `<filter id="${id}" x="0" y="0" width="100%" height="100%" color-interpolation-filters="sRGB"><feImage x="0" y="0" preserveAspectRatio="none" result="rim"/><feGaussianBlur in="SourceGraphic" stdDeviation="${soft}" result="soft"/><feDisplacementMap in="soft" in2="rim" scale="${pull * 2}" xChannelSelector="R" yChannelSelector="G"/><feColorMatrix type="saturate" values="1.3"/></filter>`);
      piece.style.setProperty("--lens", `url(#${id})`);
      new ResizeObserver(() => lens(piece, defs.querySelector(`#${id}`), rim)).observe(piece);
    });
  }

  // A sample plays only while it is on screen, and rests at its last picture when motion is not wanted.
  function play(sample, round, rest) {
    let seen = false, busy = false;
    async function run() {
      if (busy) return;
      busy = true;
      while (seen && !calm.matches) await round();
      busy = false;
    }
    rest();
    new IntersectionObserver(([entry]) => { seen = entry.isIntersecting; if (seen) run(); }, { threshold: 0.6 }).observe(sample);
    document.addEventListener("visibilitychange", () => { if (seen && !document.hidden) run(); });
  }

  const chat = document.querySelector(".f-chat"), steps = JSON.parse(chat.dataset.steps), typed = chat.querySelector("u"), bar = chat.querySelector("ol"), words = [...bar.children], keys = [...chat.querySelectorAll("kbd")];
  const offer = ([letters, picks]) => {
    typed.textContent = letters; typed.className = ""; bar.classList.remove("off");
    keys.forEach((key) => key.classList.toggle("on", key.textContent === letters.at(-1)));
    words.forEach((word, i) => { word.textContent = picks[i]; word.className = i ? "" : "on"; });
  };
  play(chat, async () => {
    typed.textContent = ""; bar.classList.add("off");
    await wait(900);
    for (const step of steps) { offer(step); await wait(300); }
    keys.forEach((key) => key.classList.remove("on"));
    await wait(900);
    words[0].className = "hit";
    await wait(220);
    typed.textContent = words[0].textContent; typed.className = "done"; bar.classList.add("off");
    await wait(2000);
  }, () => { offer(steps.at(-1)); keys.forEach((key) => key.classList.remove("on")); });

  const note = document.querySelector(".f-note"), lines = [...note.querySelectorAll(":scope > p")].filter((p) => p.textContent.trim());
  // a translation may word the line so that it no longer holds the words to select: its first ones are taken then
  const line = lines.find((p) => p.textContent.includes(note.dataset.pick)) ?? lines[0], pick = line.textContent.includes(note.dataset.pick) ? note.dataset.pick : line.textContent.slice(0, note.dataset.pick.length);
  const mark = note.querySelector(".f-mark"), loupe = note.querySelector(".f-loupe"), menu = note.querySelector(".f-edit"), glyphs = loupe.querySelector("p");
  const knobs = [0, 1].map(() => note.appendChild(document.createElement("i"))), from = line.textContent.indexOf(pick), ZOOM = 1.25;
  // where the letters stand, in the note's own pixels
  function edges() {
    const text = line.firstChild, range = document.createRange(), base = note.getBoundingClientRect(), list = [];
    for (let i = 0; i <= pick.length; i++) { range.setStart(text, from); range.setEnd(text, from + i); list.push(i ? range.getBoundingClientRect().right - base.left : 0); }
    range.setStart(text, from); range.setEnd(text, from + 1);
    list[0] = range.getBoundingClientRect().left - base.left;
    return list;
  }
  let at = edges();
  document.fonts.ready.then(() => { at = edges(); });
  function select(x, count) {
    const top = line.offsetTop + 3, tall = line.offsetHeight - 6, left = at[0], wide = loupe.offsetWidth;
    mark.style.cssText = `translate:${left}px ${top}px;width:${x - left}px;height:${tall}px`;
    knobs[0].style.translate = `${left - 5}px ${top - 8}px`;
    knobs[1].style.translate = `${x - 4}px ${top + tall - 1}px`;
    const place = Math.max(6, Math.min(note.clientWidth - wide - 6, x - wide / 2)), middle = place + wide / 2 - x;
    loupe.style.translate = `${place}px ${top - loupe.offsetHeight - 10}px`;
    glyphs.style.cssText = `transform:translate(${(line.offsetLeft - x) * ZOOM - middle}px,-50%) scale(${ZOOM})`;
    loupe.querySelector("i").style.marginLeft = `${-middle}px`;
    const text = line.textContent;
    if (glyphs.dataset.count !== String(count)) {
      glyphs.dataset.count = count;
      const chosen = document.createElement("mark");
      chosen.textContent = text.slice(from, from + count);
      glyphs.replaceChildren(text.slice(0, from), chosen, text.slice(from + count));
    }
  }
  function open() {
    const middle = (at[0] + at.at(-1)) / 2, room = note.clientWidth - menu.offsetWidth;
    menu.style.translate = `${Math.max(8, Math.min(room - 8, middle - menu.offsetWidth / 2))}px ${line.offsetTop - menu.offsetHeight - 9}px`;
    menu.classList.remove("off"); loupe.classList.add("off");
  }
  const drag = (first, last, ms) => new Promise((done) => {
    const start = performance.now();
    (function move(now) {
      const k = Math.min(1, Math.max(0, now - start) / ms), e = k < 0.5 ? 2 * k * k : 1 - (2 - 2 * k) ** 2 / 2, x = at[first] + (at[last] - at[first]) * e;
      let count = first;
      while (count < last && x >= (at[count] + at[count + 1]) / 2) count++;
      select(x, count);
      if (k < 1) requestAnimationFrame(move); else done();
    })(start);
  });
  play(note, async () => {
    at = edges();
    menu.classList.add("off"); select(at[1], 1);
    await wait(500);
    loupe.classList.remove("off");
    await wait(320);
    await drag(1, pick.length, 1700);
    await wait(260);
    open();
    await wait(2600);
  }, () => { select(at.at(-1), pick.length); open(); });

  // The components. Continue fills the progress and ends in the toast.
  const parts = document.querySelector(".f-parts"), part = (name) => parts.querySelector(`.p-${name}`), go = part("button"), meter = part("progress"), toast = part("toast"), tip = part("tip"), says = tip.querySelector("em"), slide = parts.querySelector("[type=range]");
  const pop = async () => { toast.classList.add("off"); await wait(260); toast.classList.remove("off"); };
  // the looks the same parts can wear
  const styles = [...document.querySelectorAll("#f-looks button")];
  styles.forEach((button, i) => { button.onclick = () => {
    styles.forEach((other) => { other.ariaPressed = String(other === button); });
    button.parentNode.style.setProperty("--at", i);
    parts.dataset.look = button.dataset.lookName;
  }; });
  // The bar is on a spring that is pulled on in steps, as [when, how far]; a new run ends the one before it.
  let full = 64, turn = 0, still = 0;
  function show(speed) {
    const now = Math.round(full);
    meter.style.setProperty("--done", full.toFixed(2)); meter.style.setProperty("--lean", `${Math.max(-26, Math.min(26, speed * -0.16)).toFixed(1)}deg`);
    if (!speed) meter.setAttribute("aria-valuenow", now);
    meter.querySelector("b").textContent = now;
  }
  const load = (steps, anew) => new Promise((done) => {
    const mine = ++turn, end = steps.at(-1)[1], stop = () => { full = end; still = performance.now(); show(0); meter.classList.toggle("full", end === 100); done(); };
    still = Infinity;
    meter.classList.remove("full");
    if (anew) full = 0;
    if (calm.matches) { stop(); return; }
    let speed = 0, last = performance.now();
    const start = last;
    (function pull(now) {
      if (mine !== turn) { done(); return; }
      const goal = steps.findLast(([when]) => now - start >= when)?.[1] ?? full;
      // small, even steps keep the spring the same at every frame rate
      for (let left = Math.min(0.05, Math.max(0, now - last) / 1000); left > 0; left -= 0.004) { speed += ((goal - full) * 130 - speed * 17) * 0.004; full += speed * 0.004; }
      last = now; full = Math.min(100, Math.max(0, full));
      if (goal === end && Math.abs(end - full) < 0.4) { stop(); return; }
      show(speed);
      requestAnimationFrame(pull);
    })(start);
  });
  const story = [[200, 12], [700, 38], [1500, 46], [2100, 79], [2900, 87], [3500, 100]];
  // it plays by itself once whatever was started by hand has ended and been seen
  play(meter, async () => {
    if (performance.now() - still < (full === 100 ? 2200 : 500)) { await wait(100); return; }
    await (full === 100 ? load([[0, 0]]) : load(story, true));
  }, () => show(0));
  meter.onclick = () => { if (!go.dataset.state) load(story, true); };
  parts.onsubmit = async (e) => {
    e.preventDefault();
    if (go.dataset.state) return;
    go.dataset.state = "busy"; toast.classList.add("off");
    await load([[0, 34], [320, 71], [760, 100]], true);
    go.dataset.state = "done"; toast.classList.remove("off");
    await wait(1100);
    delete go.dataset.state;
  };
  toast.onclick = pop;
  slide.oninput = () => { slide.parentNode.style.setProperty("--at", slide.value / 100); slide.nextElementSibling.value = slide.value; };
  slide.oninput();
  const offerCopy = says.textContent;
  tip.onclick = async () => {
    try { await navigator.clipboard.writeText(location.href); } catch { return; }
    says.textContent = says.dataset.done; tip.classList.add("done");
    await wait(1300);
    tip.classList.remove("done"); await wait(160); says.textContent = offerCopy;
  };

  // One design: a part pointed at, in the code or in either picture, gets a band behind its lines, which slides from
  // part to part, while the rest of both pictures fades. An underlined class is swapped for the next one, which
  // both pictures take.
  {
    const same = document.querySelector(".f-s-same"), code = same.querySelector("pre"), pieces = [...same.querySelectorAll("[data-part]")];
    let shown, leaving;
    const point = (name) => {
      clearTimeout(leaving);
      if (name === shown) return;
      if (!name) { leaving = setTimeout(() => { shown = undefined; code.classList.remove("lit"); pieces.forEach((piece) => piece.classList.remove("f-away")); }, 220); return; }
      const rows = [...code.querySelectorAll(`[data-part="${name}"]`)], first = rows[0], final = rows.at(-1);
      // the band comes up where it is needed, and slides only when it is there already
      if (!shown) { code.classList.add("still"); }
      code.style.setProperty("--y", `${first.offsetTop}px`); code.style.setProperty("--h", `${final.offsetTop + final.offsetHeight - first.offsetTop}px`);
      void code.offsetWidth; code.classList.remove("still"); code.classList.add("lit");
      shown = name;
      for (const piece of pieces) piece.classList.toggle("f-away", piece.dataset.part !== name);
    };
    const part = (e) => e.target.closest("[data-part]")?.dataset.part;
    // between two parts the last one stays, so nothing flickers on the way; only leaving the card lets go
    same.addEventListener("pointerover", (e) => point(part(e) ?? shown));
    same.addEventListener("pointerleave", () => point());
    same.addEventListener("focusin", (e) => { if (e.target.matches(":focus-visible")) point(part(e)); });
    same.addEventListener("focusout", () => point());
    same.addEventListener("click", (e) => {
      const word = e.target.closest("[data-swap]");
      if (!word) return;
      const all = word.dataset.swap.split(" "), next = all[(all.indexOf(word.textContent) + 1) % all.length];
      word.textContent = next; same.dataset[word.dataset.sets] = next;
    });
  }

  // The list a model made. Rows that change places slide to them.
  {
    const maker = document.querySelector(".f-maker"), todo = maker.querySelector(".f-todo"), left = todo.querySelector("output"), task = todo.elements.task, list = todo.querySelector(".f-list"), far = todo.querySelector(".f-far"), log = maker.querySelector(".f-log"), tray = maker.querySelector("footer"), asks = [...tray.querySelectorAll("button")], again = tray.querySelector(".again");
    const has = new Set(), firstRows = [...list.children], firstTicks = firstRows.map((row) => !!row.querySelector("input")?.checked), firstLog = [...log.children];
    const shift = (change) => {
      const before = new Map([...list.children].filter((row) => !row.hidden).map((row) => [row, row.offsetTop]));
      // a row that is moved loses the focus, so it is given back
      const at = document.activeElement;
      change();
      if (list.contains(at)) at.focus({ preventScroll: true });
      if (calm.matches) return;
      for (const row of list.children) {
        if (row.hidden) continue;
        const was = before.get(row), move = was === undefined ? null : was - row.offsetTop;
        if (move === null) row.animate([{ opacity: 0, translate: "0 8px" }, {}], { duration: 260, easing: "ease-out" });
        else if (move) row.animate([{ translate: `0 ${move}px` }, {}], { duration: 420, easing: "cubic-bezier(.3,1.15,.5,1)" });
      }
    };
    const ticked = (row) => (row.querySelector("input")?.checked ? 1 : 0);
    function arrange() {
      const rows = [...list.children].filter((row) => row.tagName === "LABEL"), heads = [...list.querySelectorAll("h5")];
      // the order they were made in, then what was asked for
      rows.sort((a, b) => a.dataset.made - b.dataset.made);
      if (has.has("last")) rows.sort((a, b) => ticked(a) - ticked(b));
      for (const head of heads) head.hidden = !has.has("group");
      list.append(...(has.has("group") ? heads.flatMap((head) => [head, ...rows.filter((row) => row.dataset.group === head.dataset.group)]) : [...heads, ...rows]));
    }
    const count = () => {
      const ticks = [...todo.querySelectorAll("[type=checkbox]")], open = ticks.filter((tick) => !tick.checked).length;
      const text = todo.dataset.left.replace("{n}", open);
      if (left.textContent !== text) left.textContent = text;
      far.classList.toggle("on", has.has("bar")); far.style.setProperty("--done", `${(1 - open / ticks.length) * 100}%`);
    };
    let made = 0;
    for (const row of firstRows) if (row.tagName === "LABEL") row.dataset.made = made++;
    todo.onchange = (e) => {
      count();
      if (!has.has("last") || e.target.type !== "checkbox") return;
      // the tick is seen before its row moves
      setTimeout(() => shift(arrange), calm.matches ? 0 : 260);
    };
    todo.onsubmit = (e) => {
      e.preventDefault();
      const name = task.value.trim();
      if (!name) return;
      const row = list.querySelector("label").cloneNode(true);
      row.querySelector("input").checked = false; row.querySelector("span").textContent = name; row.querySelector("small").textContent = "";
      row.dataset.group = 0; row.dataset.made = made++;
      shift(() => { list.append(row); arrange(); });
      list.scrollTo({ top: row.offsetTop - list.offsetTop - list.clientHeight / 2, behavior: calm.matches ? "auto" : "smooth" }); task.value = ""; count();
    };
    count();
    const tell = (piece) => { piece.classList.add("f-come"); log.append(piece); log.scrollTo({ top: log.scrollHeight, behavior: calm.matches ? "auto" : "smooth" }); return piece; };
    const say = (text, name = "") => { const p = document.createElement("p"); p.textContent = text; p.className = name; return p; };
    async function ask(button) {
      if (tray.classList.contains("busy")) return;
      const { does, reply, code } = button.dataset;
      if (does === "again") {
        has.clear(); log.replaceChildren(...firstLog);
        shift(() => { list.replaceChildren(...firstRows); firstRows.forEach((row, i) => { const tick = row.querySelector("input"); if (tick) tick.checked = firstTicks[i]; }); arrange(); });
        const held = document.activeElement === button;
        count(); asks.forEach((one) => { one.hidden = one === button; });
        if (held) asks.find((one) => one !== again).focus({ preventScroll: true });
        return;
      }
      tray.classList.add("busy");
      tell(say(button.textContent, "mine"));
      await wait(calm.matches ? 0 : 420);
      const dots = document.createElement("p"); dots.className = "f-wait"; dots.append(...[0, 1, 2].map(() => document.createElement("i"))); dots.ariaHidden = "true";
      tell(dots);
      await wait(calm.matches ? 0 : 900);
      dots.remove();
      const answer = say(reply), wrote = document.createElement("code"); wrote.textContent = code; answer.append(wrote); tell(answer);
      has.add(does); shift(arrange); count();
      const held = document.activeElement === button;
      button.hidden = true; again.hidden = false;
      if (held) (asks.find((one) => one !== again && !one.hidden) ?? again).focus({ preventScroll: true });
      tray.classList.remove("busy");
    }
    tray.onclick = (e) => { const button = e.target.closest("button"); if (button) { asked = true; log.setAttribute("aria-live", "polite"); ask(button); } };
    // seen for the first time, the model answers one request by itself
    let asked = false;
    const first = new IntersectionObserver(async ([entry]) => {
      if (!entry.isIntersecting) return;
      first.disconnect();
      await wait(1200);
      if (!asked && !calm.matches) ask(asks.find((one) => one !== again));
    }, { threshold: 0.7 });
    first.observe(maker);
  }

  // The price chart plays the last two hours of a real day as if it were now: the line or the
  // candles grow with each trade. A range of the last hours moves along with the time.
  {
    const chart = document.querySelector(".f-line"), figure = chart.closest("figure"), day = chart.dataset.day.split(",").map((moment) => moment.split(" ").map(Number)), moment = figure.querySelector(".f-when"), W = 318, H = 108, OPEN = 270, END = 390, CLOSE = Number(chart.dataset.close);
    const spans = [...figure.querySelectorAll(".f-spans button")], looks = [...figure.querySelectorAll("figcaption button")], quote = figure.querySelector("strong"), change = quote.nextElementSibling;
    const ease = (k) => (k < 0.5 ? 4 * k ** 3 : 1 - (2 - 2 * k) ** 3 / 2), f = (n) => n.toFixed(1), clock = (minute) => `${Math.floor((570 + minute) / 60)}:${String(Math.floor(570 + minute) % 60).padStart(2, "0")}`;
    // the day's prices are three minutes apart; between two of them the trades waver a little
    const trade = (minute) => {
      const i = Math.min(day.length - 1, Math.max(1, Math.ceil(minute / 3) - 1)), [m0, p0] = day[i - 1], [m1, p1] = day[i], k = Math.min(1, Math.max(0, (minute - m0) / (m1 - m0)));
      return p0 + (p1 - p0) * k + Math.sin(minute * 2.2) * 0.12 * Math.sin(Math.PI * k);
    };
    let time = calm.matches ? END : OPEN, tip = trade(time), traded = 0, back = 0, span = 390, candles = 0, pointed = null;
    let was = null, begun = 0, frame = 0, seen = false, last = 0;
    const past = () => [...day.filter(([minute]) => minute < time), [time, tip]];
    const range = () => (span === 390 ? { from: 0, to: 390, candles } : { from: time - span, to: time + candles * span * 0.05, candles });
    const heights = ({ from }) => {
      const prices = past().filter(([minute]) => minute >= from).map(([, price]) => price), low = Math.min(...prices), high = Math.max(...prices), room = Math.max(0.15, (high - low) * 0.12);
      return { low: low - room, high: high + room };
    };
    let view = range(), fit = heights(view);

    function sketch() {
      const { from, to, candles } = view, { low, high } = fit, wide = to - from, x = (minute) => (minute - from) / wide * W, y = (price) => (high - price) / (high - low) * H, points = past();
      const size = high - low > 4 ? 2 : high - low > 2 ? 1 : high - low > 0.8 ? 0.5 : 0.25, each = wide > 240 ? 15 : wide > 90 ? 6 : 3;
      let rules = "", bars = "";
      for (let price = Math.ceil(low / size) * size; price < high; price += size) if (y(price) > 4) rules += `<path class="rule" d="M0 ${f(y(price))}H${W}"/><text x="${W + 34}" y="${f(y(price) + 3.5)}" text-anchor="end">${price.toFixed(size < 0.5 ? 2 : size < 1 ? 1 : 0)}</text>`;
      const label = (minute, at, anchor, seen = 1) => { rules += `<text x="${f(at)}" y="${H + 17}" text-anchor="${anchor}" opacity="${f(seen)}">${clock(minute)}</text>`; };
      if (wide > 240) [from, (from + to) / 2, to].forEach((minute, i) => label(minute, x(minute), ["start", "middle", "end"][i]));
      else for (let step = wide > 90 ? 30 : 15, minute = Math.ceil(from / step) * step; minute <= to; minute += step) label(minute, x(minute), "middle", Math.min(1, Math.max(0, Math.min(x(minute), W - x(minute)) / 14)));
      // one point past the left edge, so the line comes in from it
      const shown = points.slice(Math.max(0, points.findIndex(([minute]) => minute >= from) - 1)), trace = shown.map(([minute, price], i) => `${i ? "L" : "M"}${f(x(minute))} ${f(y(price))}`).join("");
      if (candles > 0) for (let at = 0, before = CLOSE; at < time; at += each) {
        const part = points.filter(([minute]) => minute > at && minute <= at + each).map(([, price]) => price);
        if (!part.length) continue;
        const opened = before, ended = part.at(-1), top = Math.max(opened, ...part), bottom = Math.min(opened, ...part), middle = x(at + each / 2), thick = Math.max(2, each / wide * W * 0.62);
        before = ended;
        if (at + each < from) continue;
        // each candle grows from its middle, a little after the one before it
        const grow = Math.min(1, Math.max(0, candles * 1.6 - Math.max(0, at - from) / wide * 0.6)), waist = (y(opened) + y(ended)) / 2, to = (price) => waist + (y(price) - waist) * grow, a = to(Math.max(opened, ended)), b = Math.max(a + 1, to(Math.min(opened, ended)));
        if (grow) bars += `<path class="${ended >= opened ? "rise" : "fall"}" d="M${f(middle)} ${f(to(top))}V${f(to(bottom))}M${f(middle - thick / 2)} ${f(a)}h${f(thick)}V${f(b)}h${f(-thick)}Z"/>`;
      }
      const near = pointed === null ? points.at(-1) : points.filter(([minute]) => minute >= from).reduce((best, one) => (Math.abs(x(one[0]) - pointed) < Math.abs(x(best[0]) - pointed) ? one : best));
      moment.textContent = pointed === null ? clock(time) : `${clock(near[0])}  ${near[1].toFixed(2)}`;
      moment.classList.toggle("on", pointed !== null);
      chart.querySelector(".base").setAttribute("d", CLOSE > low && CLOSE < high ? `M0 ${f(y(CLOSE))}H${W}` : "");
      chart.querySelector(".rules").innerHTML = rules; chart.querySelector(".bars").innerHTML = bars;
      chart.querySelector(".trace").style.opacity = 1 - candles;
      chart.querySelector(".fill").setAttribute("d", `${trace}V${H}H${f(x(shown[0][0]))}Z`); chart.querySelector(".price").setAttribute("d", trace);
      chart.querySelector(".cross").setAttribute("d", pointed === null ? "" : `M${f(x(near[0]))} 0V${H}`);
      for (const circle of chart.querySelectorAll("circle")) { circle.setAttribute("cx", f(x(near[0]))); circle.setAttribute("cy", f(y(near[1]))); circle.style.opacity = pointed === null && candles > 0 ? 0 : ""; }
      chart.querySelector(".pulse").style.display = pointed === null ? "" : "none";
    }
    function print() {
      const off = Math.round((tip - CLOSE) / CLOSE * 1e4) / 100, text = tip.toFixed(2);
      if (quote.textContent !== text && !calm.matches) quote.animate([{ color: `var(--${tip > Number(quote.textContent) ? "up" : "down"})` }, {}], { duration: 320, easing: "ease-in" });
      quote.textContent = text; change.textContent = `${off < 0 ? "−" : "+"}${Math.abs(off).toFixed(2)}%`; change.className = off < 0 ? "down" : "up";
      figure.classList.toggle("lower", off < 0);
    }
    function step(now) {
      const gone = Math.min(0.05, Math.max(0, (now - last) / 1000)); last = now;
      if (!calm.matches) {
        // eight minutes a second; the day closes, rests, and those hours are played again
        if (time < END) time = Math.min(END, time + gone * 8);
        else if ((back += gone) > 4) { back = 0; time = OPEN; was = view; begun = now; }
        // the line follows every trade; the quote is read a few times a second
        tip = trade(time);
        if (now - traded > 400) { traded = now; print(); }
      }
      const goal = range(), k = was && !calm.matches ? Math.min(1, Math.max(0, now - begun) / 620) : 1, e = ease(k);
      view = k < 1 ? Object.fromEntries(Object.keys(goal).map((key) => [key, was[key] + (goal[key] - was[key]) * e])) : goal;
      if (k === 1) was = null;
      const room = heights(goal), near = calm.matches ? 1 : 1 - Math.exp(-gone * 7);
      fit = { low: fit.low + (room.low - fit.low) * near, high: fit.high + (room.high - fit.high) * near };
      sketch();
      frame = seen && !calm.matches ? requestAnimationFrame(step) : 0;
    }
    const wake = () => { if (!frame) { last = performance.now(); frame = requestAnimationFrame(step); } };
    const choose = (buttons, one) => { buttons.forEach((button) => { button.ariaPressed = String(button === one); }); one.parentNode.style.setProperty("--at", buttons.indexOf(one)); was = view; begun = performance.now(); wake(); };
    spans.forEach((button) => { button.onclick = () => { span = Number(button.dataset.span); choose(spans, button); }; });
    looks.forEach((button, i) => { button.onclick = () => {
      if (candles === i) return;
      candles = i; choose(looks, button);
    }; });
    chart.addEventListener("pointermove", (e) => {
      const box = chart.getBoundingClientRect();
      pointed = Math.max(0, Math.min(W, (e.clientX - box.left) / box.width * chart.viewBox.baseVal.width)); wake();
    });
    chart.addEventListener("pointerleave", () => { pointed = null; wake(); });
    new IntersectionObserver(([entry]) => { seen = entry.isIntersecting; if (seen) wake(); }).observe(chart);
    print(); sketch();
  }

  // A word whose letters are filled by a shader, as a gradient fills text: colors that fold like silk, dragged along by
  // the pointer. How far each spot of color has been dragged is kept on a small grid that the shader reads.
  const canvas = document.querySelector(".f-s-shader canvas"), gl = canvas.getContext("webgl", { antialias: false });
  if (!gl) { canvas.replaceWith(Object.assign(document.createElement("b"), { className: "f-word", textContent: canvas.dataset.word })); return; }
  const program = gl.createProgram();
  for (const [kind, source] of [[gl.VERTEX_SHADER, "attribute vec2 p;void main(){gl_Position=vec4(p,0.,1.);}"], [gl.FRAGMENT_SHADER, `precision highp float;
uniform sampler2D word,drag;uniform vec2 size;uniform vec3 press;uniform float t,dark;
const vec3 LIME=vec3(.42,.86,.10),LEAF=vec3(.10,.76,.30),MINT=vec3(.02,.72,.66),SKY=vec3(.06,.62,.98),BLUE=vec3(.10,.38,.96),IRIS=vec3(.46,.32,.98),ROSE=vec3(.98,.42,.74);
void main(){
  // a press sinks the word around the finger; let go, it springs back past flat
  vec2 off=gl_FragCoord.xy/size.y-press.xy;float dent=exp(-dot(off,off)/.05)*press.z;
  vec2 at=gl_FragCoord.xy/size.y+off*dent*.42,uv=at*size.y/size;
  float ink=texture2D(word,uv).r;
  if(ink<.004){gl_FragColor=vec4(0.);return;}
  vec2 p=at-(texture2D(drag,uv).rg-.50196)*1.6;
  vec2 q=p*2.3;
  for(float i=1.;i<5.;i++)q+=.62/i*sin(i*1.25*q.yx+t*.42*vec2(1.,-.8)+vec2(i*1.7,i*2.6));
  float fold=sin(q.x*1.9+q.y*1.3),band=sin(q.y*2.2-q.x*.8+1.2);
  float x=p.x*size.y/size.x+fold*.13+band*.05;
  vec3 c=mix(LIME,LEAF,smoothstep(.10,.30,x));
  c=mix(c,MINT,smoothstep(.26,.44,x));c=mix(c,SKY,smoothstep(.42,.60,x));c=mix(c,BLUE,smoothstep(.66,.92,x));
  c=mix(c,IRIS,.75*smoothstep(.45,1.,band)*smoothstep(.55,.85,x));
  c=mix(c,ROSE,.50*smoothstep(.72,1.,fold)*smoothstep(.62,.95,x));
  // the light along a fold and the shade beside it
  float shade=smoothstep(.1,-1.,fold),light=pow(max(sin(q.x*1.9+q.y*1.3-.9),0.),7.);
  c=mix(c,c*c*vec3(.55,.92,1.04),shade*mix(.62,.42,dark));
  c+=(1.-c)*light*mix(.30,.46,dark);
  c=mix(c,c*c*vec3(.6,.9,1.),clamp(dent*mix(.8,.4,dark),0.,1.));c+=(1.-c)*clamp(-dent,0.,1.)*.5;
  gl_FragColor=vec4(c*ink,ink);
}`]]) {
    const shader = gl.createShader(kind);
    gl.shaderSource(shader, source); gl.compileShader(shader); gl.attachShader(program, shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return;
  gl.useProgram(program);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  const corner = gl.getAttribLocation(program, "p"), at2 = (name) => gl.getUniformLocation(program, name);
  gl.enableVertexAttribArray(corner);
  gl.vertexAttribPointer(corner, 2, gl.FLOAT, false, 0, 0);
  const sheets = ["word", "drag"].map((name, i) => {
    const sheet = gl.createTexture();
    gl.activeTexture(gl.TEXTURE0 + i); gl.bindTexture(gl.TEXTURE_2D, sheet); gl.uniform1i(at2(name), i);
    for (const [key, value] of [[gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE], [gl.TEXTURE_MIN_FILTER, gl.LINEAR]]) gl.texParameteri(gl.TEXTURE_2D, key, value);
    return gl.TEXTURE0 + i;
  });
  const size = at2("size"), time = at2("t"), dark = at2("dark"), pressed = at2("press"), now = () => performance.now() / 1000;

  // The grid, in heights of the canvas: `flow` is the speed of the liquid, `pulled` how far the color has gone.
  const W = 80, H = 44, REACH = 0.16, flow = new Float32Array(W * H * 2), bytes = new Uint8Array(W * H * 4).fill(128);
  let pulled = new Float32Array(W * H * 2), spare = new Float32Array(W * H * 2), calmAt = 0;
  // A finger at (x, y) going at (vx, vy): the liquid goes along under it and comes back around both sides, in two whirls.
  function stir(x, y, vx, vy) {
    const wide = canvas.width / canvas.height, fast = Math.hypot(vx, vy), hold = Math.min(1, 4.6 / (fast || 1));
    vx *= hold; vy *= hold;
    for (let j = 0, i = 0; j < H; j++) for (let k = 0; k < W; k++, i += 2) {
      const dx = ((k + 0.5) / W * wide - x) / REACH, dy = ((j + 0.5) / H - y) / REACH, far = dx * dx + dy * dy;
      if (far > 9) continue;
      const near = Math.exp(-far), cross = 2 * (dx * vy - dy * vx) * near;
      const fx = vx * near + dy * cross, fy = vy * near - dx * cross;
      flow[i] += (fx - flow[i]) * 0.5 * near ** 0.25; flow[i + 1] += (fy - flow[i + 1]) * 0.5 * near ** 0.25;
    }
    calmAt = now() + 6;
  }
  // The word is let go at (x, y): the color is thrown outward in a ring.
  function toss(x, y, hard) {
    const wide = canvas.width / canvas.height;
    for (let j = 0, i = 0; j < H; j++) for (let k = 0; k < W; k++, i += 2) {
      const dx = (k + 0.5) / W * wide - x, dy = (j + 0.5) / H - y, far = Math.hypot(dx, dy) / 0.17, out = hard * Math.exp(1 - far * far) / 0.17;
      flow[i] += dx * out; flow[i + 1] += dy * out;
    }
    calmAt = now() + 6;
  }
  function run(step) {
    if (now() > calmAt) return;
    const wide = canvas.width / canvas.height, slow = Math.exp(-step * 1.9), back = Math.exp(-step * 0.6);
    for (let j = 0, i = 0; j < H; j++) for (let k = 0; k < W; k++, i += 2) {
      const gx = Math.min(W - 1.001, Math.max(0, k - flow[i] * step * W / wide)), gy = Math.min(H - 1.001, Math.max(0, j - flow[i + 1] * step * H));
      const a = gx | 0, b = gy | 0, u = gx - a, v = gy - b, o = (b * W + a) * 2;
      for (let c = 0; c < 2; c++) {
        const top = pulled[o + c] * (1 - u) + pulled[o + 2 + c] * u, low = pulled[o + W * 2 + c] * (1 - u) + pulled[o + W * 2 + 2 + c] * u;
        spare[i + c] = Math.max(-0.78, Math.min(0.78, (top * (1 - v) + low * v + flow[i + c] * step) * back));
        bytes[i * 2 + c] = 128 + spare[i + c] / 1.6 * 255;
        flow[i + c] *= slow;
      }
    }
    [pulled, spare] = [spare, pulled];
    gl.activeTexture(sheets[1]);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, W, H, 0, gl.RGBA, gl.UNSIGNED_BYTE, bytes);
  }
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, W, H, 0, gl.RGBA, gl.UNSIGNED_BYTE, bytes);

  let frame = 0, seen = false, last = 0, touched = 0;
  const press = { x: 0, y: 0, held: false, deep: 0, speed: 0 };
  function draw() {
    frame = 0;
    if (!canvas.width) return;
    const t = now(), step = Math.min(0.04, t - last);
    last = t;
    // left alone, a stroke still goes through the word now and then
    const round = (t - touched) % 6;
    if (t - touched > 3 && round > 4.6 && !calm.matches) {
      const k = (round - 4.6) / 1.4, wide = canvas.width / canvas.height, way = Math.floor((t - touched) / 6) % 2 ? -1 : 1;
      stir(wide * (0.5 + way * (k - 0.5) * 0.9), 0.5 + 0.12 * Math.sin(k * 9), way * wide * 0.64, 0.77 * Math.cos(k * 9));
    }
    if (calm.matches) press.deep = press.held ? 1 : 0;
    else {
      run(step);
      for (let left = step; left > 0; left -= 0.004) { press.speed += (((press.held ? 1 : 0) - press.deep) * 420 - press.speed * (press.held ? 30 : 11)) * 0.004; press.deep += press.speed * 0.004; }
    }
    gl.uniform3f(pressed, press.x, press.y, press.deep);
    gl.uniform2f(size, canvas.width, canvas.height);
    gl.uniform1f(time, calm.matches ? 4 : t);
    gl.uniform1f(dark, root.classList.contains("light") ? 0 : 1);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    if (seen && !calm.matches) frame = requestAnimationFrame(draw);
  }
  const wake = () => { if (!frame) frame = requestAnimationFrame(draw); };
  function print() {
    if (!canvas.width) return;
    const sheet = document.createElement("canvas"), w = sheet.width = canvas.width, h = sheet.height = canvas.height, ink = sheet.getContext("2d"), font = getComputedStyle(document.querySelector(".home") ?? root).fontFamily, word = canvas.dataset.word;
    ink.fillStyle = "#000"; ink.fillRect(0, 0, w, h);
    ink.textAlign = "center"; ink.fillStyle = "#fff";
    ink.font = `700 100px ${font}`; ink.letterSpacing = "-0.04em";
    const big = Math.floor((100 * w * 0.8) / ink.measureText(word).width);
    ink.font = `700 ${big}px ${font}`; ink.fillText(word, w / 2, h / 2 + big * 0.35);
    gl.activeTexture(sheets[0]);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGB, gl.RGB, gl.UNSIGNED_BYTE, sheet);
    wake();
  }
  new ResizeObserver(([entry]) => {
    const scale = Math.min(devicePixelRatio, 2);
    canvas.width = Math.round(entry.contentRect.width * scale); canvas.height = Math.round(entry.contentRect.height * scale);
    gl.viewport(0, 0, canvas.width, canvas.height); print();
    // setting the size wiped the canvas: draw before this frame is shown, or the word flashes
    cancelAnimationFrame(frame); draw();
  }).observe(canvas);
  document.fonts.load("700 100px 'Figtree Variable'").then(print);
  new IntersectionObserver(([entry]) => { seen = entry.isIntersecting; if (seen) wake(); }).observe(canvas);
  new MutationObserver(wake).observe(root, { attributeFilter: ["class"] });
  let finger;
  canvas.addEventListener("pointerdown", (e) => {
    if (e.button) return;
    const box = canvas.getBoundingClientRect();
    press.x = (e.clientX - box.left) / box.height; press.y = 1 - (e.clientY - box.top) / box.height;
    press.held = true; touched = now(); wake();
  });
  for (const end of ["pointerup", "pointercancel", "blur"]) addEventListener(end, () => {
    if (!press.held) return;
    press.held = false; touched = now();
    // a quick tap still sinks far enough to be seen
    if (!calm.matches) { if (press.deep < 0.7) press.speed = Math.max(press.speed, 17); toss(press.x, press.y, 1.1); }
    wake();
  });
  canvas.addEventListener("pointermove", (e) => {
    const box = canvas.getBoundingClientRect(), next = [(e.clientX - box.left) / box.height, 1 - (e.clientY - box.top) / box.height, now()], from = finger;
    finger = next; touched = next[2];
    if (press.held) { press.x = next[0]; press.y = next[1]; if (calm.matches) wake(); }
    if (!from || next[2] - from[2] > 0.12) return;
    // a fast stroke is filled in between two events
    const long = Math.hypot(next[0] - from[0], next[1] - from[1]), pass = Math.max(0.008, next[2] - from[2]), dots = Math.min(8, Math.ceil(long / 0.05));
    for (let i = 1; i <= dots; i++) stir(from[0] + (next[0] - from[0]) * i / dots, from[1] + (next[1] - from[1]) * i / dots, (next[0] - from[0]) / pass, (next[1] - from[1]) / pass);
  });
})();
