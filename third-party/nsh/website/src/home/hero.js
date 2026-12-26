// The first screen, eight polished arches, each a platform, close round the app, on a
// clean page with pools of light drifting behind it, which the glass bends. Light slides over them and leans with the pointer; now and then it passes out
// from the bead through all eight; the arch under the pointer, or whose platform is named, lights up. In the middle
// stands the mark, drawn once by its own program; its bead leans a little toward the pointer.
(() => {
  const hero = document.querySelector(".h-hero"), canvas = document.getElementById("hero-light"), stage = document.getElementById("hero-mark"), [arch, bead] = stage.querySelectorAll("img"), names = [...document.querySelectorAll(".h-os button")], readout = document.getElementById("hero-read"), idle = readout.textContent;
  const still = matchMedia("(prefers-reduced-motion:reduce)"), isDark = () => !document.documentElement.classList.contains("light");
  const gl = canvas.getContext("webgl", { alpha: true, premultipliedAlpha: true, antialias: false, powerPreference: "low-power" });
  const FIELD = `precision highp float;
uniform vec2 uRes,uSize; uniform float uT; uniform vec4 uText; uniform vec3 uArch,uPtr;
float h21(vec2 p){p=fract(p*vec2(123.34,456.21));p+=dot(p,p+45.32);return fract(p.x*p.y);}
float vn(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*f*(f*(f*6.-15.)+10.);
  return mix(mix(h21(i),h21(i+vec2(1,0)),f.x),mix(h21(i+vec2(0,1)),h21(i+vec2(1,1)),f.x),f.y);}
void main(){
  vec2 p=vec2(gl_FragCoord.x,uSize.y-gl_FragCoord.y)/uSize*uRes;
  float k=1./max(uRes.y,640.),t=uT*.095;vec2 q=p*k;
  // the pointer parts the stream a little, like a finger in water
  vec2 m=(p-uPtr.xy)*k;float near=uPtr.z*exp(-dot(m,m)*14.);q-=m*near*.45;
  vec2 w=vec2(vn(q*1.1+vec2(t*.7,-t*.4)),vn(q*1.1+vec2(5.2-t*.5,1.3+t*.6)))-.5;
  vec2 f=q+w*.85;
  // the body: wide pools that drift, run together and go out
  float body=vn(f*vec2(1.0,1.5)+vec2(-t*.55,t*.30)+3.);
  // it fills the empty parts of the page: above the arches and beside them; the words and the arches keep clear ground
  vec2 e=(p-vec2(uArch.x-uArch.z*(.55+.35*sin(t*1.1)),uRes.y*(.20+.05*sin(t*1.6))))/vec2(uArch.z*1.9,uRes.y*.34);body+=.36*exp(-dot(e,e))+near*.12;
  vec2 o=(p-uText.xy)/uText.zw,a0=(p-vec2(uArch.x,uRes.y-uArch.y*.8))/(uArch.z*1.02);
  float calm=.46*exp(-pow(dot(o,o),1.5)*.8)+.34*exp(-pow(dot(a0,a0),2.)*.7);
  body=smoothstep(.36,.98,body-calm);
  // the stream: long folds of light that slide along inside the body, some sharp on one side, soft on the other
  float s=(f.y*1.25-f.x*.62)*10.5+w.x*5.2+vn(f*2.1+vec2(-t*1.1,t*.4))*2.6-t*3.4;
  float a=fract(s/6.2832),fold=pow(smoothstep(0.,.80,a),2.2)*smoothstep(1.,.84,a);
  float some=.45+.55*vn(vec2(floor(s/6.2832)*7.3,f.x*1.4+t));
  gl_FragColor=vec4(body,body*fold*some*1.30,0.,1.);
}`;
  const FRAG = `precision highp float;
uniform vec2 uRes; uniform float uDpr, uT, uDark, uCopy; uniform vec3 uArch; uniform vec3 uPtr; uniform float uLit[8]; uniform float uSun, uFoot;
const vec3 CITRUS = vec3(.425,.880,.220);
float h21(vec2 p){p=fract(p*vec2(123.34,456.21));p+=dot(p,p+45.32);return fract(p.x*p.y);}
float vn(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);
  return mix(mix(h21(i),h21(i+vec2(1,0)),f.x),mix(h21(i+vec2(0,1)),h21(i+vec2(1,1)),f.x),f.y);}
float fbm(vec2 p){return .55*vn(p)+.3*vn(p*2.03+7.)+.15*vn(p*4.1+13.);}
vec4 over(vec4 top, vec4 under){return top+under*(1.-top.a);}
uniform sampler2D uField;
// The page with the light in it. The light's shape is drawn first, small, by FIELD: r is the soft body, g the crests.
vec3 sky(vec2 p){
  vec2 l=texture2D(uField,vec2(p.x/uRes.x,1.-p.y/uRes.y)).rg;vec3 c;
  // two greens take turns across the page: the mark's own, and the paler green of a young leaf, which the soft parts keep
  vec2 z=p/max(uRes.y,640.);
  float lime=smoothstep(.58,.84,vn(z*1.55+vec2(uT*.045,-uT*.03)+11.));
  if(uDark>.5){
    c=mix(vec3(.0392,.0471,.0471),mix(vec3(.030,.105,.050),vec3(.045,.110,.052),lime),smoothstep(0.,.85,l.r));
    c=mix(c,mix(vec3(.070,.330,.070),vec3(.125,.345,.085),lime),smoothstep(.05,.75,l.g)*.90);
    c=mix(c,mix(vec3(.340,.820,.200),vec3(.500,.860,.270),lime),smoothstep(.50,1.15,l.g)*.72);
  }else{
    c=mix(vec3(1.),mix(vec3(.925,.988,.885),vec3(.942,.990,.875),lime),smoothstep(0.,.85,l.r));
    c=mix(c,mix(vec3(.660,.950,.490),vec3(.780,.965,.530),lime),smoothstep(.05,.70,l.g)*.90);
    c=mix(c,mix(vec3(.370,.865,.210),vec3(.550,.900,.290),lime),smoothstep(.50,1.10,l.g)*.80);
  }
  return c;
}
// The arch's color at x (its distance from the axis over R): rings, the gap,
// the tube and the core with the bead. Not premultiplied.
vec4 shade(float x, vec2 p, vec2 g, float al){
  float R=uArch.z;
  vec3 L=normalize(vec3(-.42,.62,.66));
  vec3 col; float alpha=1.;
  float t0=uT;
  if(x>.37){
    float u=(x-.37)/.07875, i=min(floor(u),7.), t=2.*(u-i)-1.;
    float h=sqrt(max(0.,1.-t*t*.94));
    vec3 n=normalize(vec3(g*t,h+.08));
    vec2 lq=vec2(al*1.45+t*.3+i*.21,x*3.4-t0*.05);
    float w=fbm(lq+vec2(t0*.035,0.));
    float fold=sin(al*2.3+w*6.2+t0*.11+n.x*1.7)*.5+.5;
    float ch=uDark>.5?smoothstep(.38,1.,fold):smoothstep(.16,.96,fold);
    float apex=exp(-pow((al-uSun+sin(t0*.09)*.10)*(5.2+i*.25),2.));
    float spec=pow(max(dot(n,L),0.),26.);
    float cit=smoothstep(.56,.74,fbm(lq*.72+vec2(19.,t0*.018)))*smoothstep(.2,1.,fold);
    float lit=0.;
    for(int k=0;k<8;k++){if(float(k)==i)lit=uLit[k];}
    // The seam's distance in pixels, so its lines stay crisp at any size.
    float ed=(1.-abs(t))*.039375*R;
    // Each arch is a rod of clear glass: it turns over the strip of light behind it.
    float foot=uRes.y-uFoot-p.y; // the feet stand on clear ground: the light in the glass goes out before it reaches them
    vec3 thru=sky(p+vec2(g.x,-g.y)*t*R*-.30+vec2(0.,-R*.12));
    thru=mix(uDark>.5?vec3(.0392,.0471,.0471):vec3(1.),thru,smoothstep(R*.04,R*.34,foot));
    if(uDark>.5){
      // Dark glass: smoky and translucent, as light's is frosted, with the
      // contrast of polished glass: the light pools in one bright streak over
      // the crown and a few narrow folds, each tube glints along its crest
      // and each seam carries a hairline.
      col=mix(vec3(.085,.105,.098),vec3(.44,.51,.48),ch*ch);
      col+=vec3(.90,.97,.93)*apex*h*(.55+.6*ch);
      col+=vec3(1.)*spec*.55;

      col*=mix(.36,1.,smoothstep(1.,.6,abs(t)));
      col+=vec3(.70,.80,.75)*smoothstep(.2,.0,abs(t+.5))*(.12+.42*ch);
      col*=mix(.30,1.,smoothstep(0.,1.4,ed))*mix(.84,1.,smoothstep(1.,6.,ed));
      col=mix(col,vec3(.80,.93,.85),smoothstep(.9,0.,abs(ed-2.1))*.46);
      vec3 more=max(thru-vec3(.0392,.0471,.0471),0.);
      col+=more*(.70+.55*ch)*mix(.45,1.,h);alpha=1.;
    }else{
      col=mix(vec3(.900,.920,.910),vec3(.996,1.,.998),ch);
      col=mix(col,vec3(1.),apex*h*.4);
      col+=vec3(1.)*spec*.5;

      // The seam is a narrow shadow with a hairline of light just inside it,
      // sized in pixels so it stays crisp whatever the arch's size.
      col*=mix(vec3(.60,.70,.62),vec3(1.),smoothstep(0.,1.3,ed))*mix(.955,1.,smoothstep(1.,6.,ed));
      col=mix(col,vec3(1.),smoothstep(1.,0.,abs(ed-2.1))*.95);
      col*=mix(vec3(1.),thru,.94);
      col=mix(col,vec3(1.),clamp(apex*h*.42+spec*.45,0.,1.));alpha=1.;
    }
    if(lit>.01){
      // A lit arch is the mark's own green glass: a clear body that goes from lime at the upper left to green, a fine
      // deeper rim on both sides, a white line of light just inside the outer rim and its lime answer along the inner one.
      float d=1.-abs(t),ll=.5+.5*cos(al+.785);
      vec3 body=uDark>.5?mix(vec3(.163,.600,.050),vec3(.421,.930,.200),smoothstep(.05,1.,ll)):mix(vec3(.508,.905,.335),vec3(.805,.960,.560),smoothstep(.45,1.,ll));
      vec3 rim=uDark>.5?mix(vec3(.108,.460,.030),vec3(.297,.800,.120),ll):mix(vec3(.235,.760,.070),vec3(.427,.850,.200),ll*ll);
      vec3 lime=uDark>.5?vec3(.543,1.000,.360):vec3(.861,1.000,.660);
      vec3 gl=mix(rim,body,smoothstep(.10,.36,d));
      gl=mix(gl,lime,exp(-pow((t+.56)/.11,2.))*mix(.75,.45,ll));
      gl=mix(gl,lime,exp(-pow((t-.58)/.10,2.))*smoothstep(.55,.05,ll)*.70);
      gl=mix(gl,vec3(1.),exp(-pow((t-.56)/.12,2.))*smoothstep(.70,.93,ll)*(uDark>.5?.80:.96));
      gl*=mix(uDark>.5?vec3(.45):vec3(.783,.900,.740),vec3(1.),smoothstep(0.,1.3,ed));
      col=mix(col,gl,lit);
    }
    if(lit>.01)alpha=mix(alpha,1.,lit);
  }else if(x>.32){
    float k=(x-.32)/.05;
    if(uDark>.5){
      col=vec3(.012,.014,.018)+CITRUS*exp(-k*3.4)*.24;
    }else{
      // In light the gap is white, a faint shade at its walls, lit by the
      // tube's citrus glow.
      float wall=smoothstep(.3,0.,k)+smoothstep(.7,1.,k);
      col=mix(vec3(1.),vec3(.90,.92,.91),wall*.5);
      col=mix(col,vec3(.515,.900,.280),exp(-k*3.4)*.3);
    }
  }else{
    col=mix(sky(p),uDark>.5?vec3(.012,.018,.015):vec3(1.),.90);
  }
  return vec4(col,alpha);
}
// The edge between two parts of the arch nearest to x: a seam between rings,
// or the ring / gap / tube / core edges.
float seam(float x){
  if(x>.37)return .37+min(floor((x-.37)/.07875+.5),7.)*.07875;
  if(x>.345)return .37;
  return .32;
}
float gCover;
vec4 arch(vec2 p){
  float R=uArch.z;
  vec2 q=vec2(p.x-uArch.x,uRes.y-p.y-uArch.y);
  float r,al; vec2 g;
  if(q.y>0.){r=length(q);g=q/max(r,.001);al=atan(q.x,q.y);}
  else{r=abs(q.x);g=vec2(q.x<0.?-1.:1.,0.);al=g.x*(1.5708-q.y/R*1.25);}
  // x is a true distance over R, so a device pixel is dp in x: every edge
  // below is one device pixel wide, neither blurred nor stepped.
  float x=r/R, dp=1./(R*uDpr);
  float mask=clamp(.5+(1.-x)/dp,0.,1.);
  gCover=mask;
  if(mask<=0.)return vec4(0.);
  vec4 c=shade(x,p,g,al);
  c.rgb*=c.a;
  // Within a pixel of an edge, the part beyond it covers the rest of the pixel.
  float b=seam(x), e=(x-b)/dp;
  if(abs(e)<.5){
    float s=e>=0.?1.:-1.;
    vec4 o=shade(b-s*max(abs(x-b),1e-5),p,g,al);
    o.rgb*=o.a;
    c=mix(o,c,.5+abs(e));
  }
  float a=mask*smoothstep(0.,uArch.z*.27,uRes.y-uFoot-p.y);
  return c*a;
}
void main(){
  vec2 p=vec2(gl_FragCoord.x,uRes.y*uDpr-gl_FragCoord.y)/uDpr;
  vec4 a=arch(p);
  // a grain finer than one step in 8 bits keeps the light from banding
  vec3 ground=sky(p)+(h21(gl_FragCoord.xy+fract(uT))-.5)/200.;
  ground=mix(ground,uDark>.5?vec3(.0392,.0471,.0471):vec3(1.),smoothstep(uFoot*1.05,0.,uRes.y-p.y));
  gl_FragColor=vec4(a.rgb+ground*(1.-a.a),1.);
}`;
  let w = 0, h = 0, dpr = 1, text = [0, 0, 1, 1], foot = 0, A = { x: 0, y: 0, r: 1 }, u, uf, progs, target, small, ready = false, start = 0;
  // the final mark, drawn ahead in both themes; its outer edge is 44 units from the curve's centre, .32 of the arches' radius
  const MARK = { light: [stage.dataset.archLight, stage.dataset.beadLight], dark: [stage.dataset.archDark, stage.dataset.beadDark] };
  function layout() {
    if (!hero.offsetParent) return; const b = hero.getBoundingClientRect(), c = document.querySelector(".h-hero .in"), s = getComputedStyle(c), left = c.getBoundingClientRect().left - b.left + parseFloat(s.paddingLeft), content = c.clientWidth - parseFloat(s.paddingLeft) * 2;
    w = b.width; h = b.height; if (target) { small = [Math.ceil(w / 5), Math.ceil(h / 5)]; gl.bindTexture(gl.TEXTURE_2D, target.t); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, small[0], small[1], 0, gl.RGBA, gl.UNSIGNED_BYTE, null); } dpr = Math.min(devicePixelRatio || 1, 2); canvas.width = Math.round(w * dpr); canvas.height = Math.round(h * dpr);
    // the room between the words and the line, and what the names beside it leave free
    const at = (x) => { const q = x.getBoundingClientRect(); return { x: q.left - b.left, y: q.top - b.top, w: q.width, h: q.height }; }, room = at(hero.querySelector(".h-room")), words = at(hero.querySelector(".h-top")), r = Math.min((room.h - 34) / 1.30, room.w / 2, 330);
    foot = h - room.y - room.h; A = { r, x: room.x + room.w - r, y: foot + r * .30 }; hero.style.setProperty("--aw", `${Math.round(r * 2 + Math.max(56, w * .05))}px`); text = [words.x + words.w * .42, words.y + words.h * .52, Math.max(words.w * .56, 180), words.h * .56];
    const k = A.r * .32 / 44; stage.style.cssText = `left:${A.x - 52 * k}px;top:${h - A.y - 50 * k}px;width:${104 * k}px;height:${100 * k}px;--cut:${50 * k - A.y + foot}px;--fade:${A.r * .27}px`;
  }
  function paint() {
    const [a, b] = MARK[isDark() ? "dark" : "light"]; if (arch.src !== a) { arch.src = a; bead.src = b; }
    Promise.all([arch.decode(), bead.decode()]).then(() => { stage.classList.add("on"); wake(); }, () => {});
  }
  const lit = new Float32Array(8), goal = new Float32Array(8), hand = { x: 0, y: 0, on: 0, goal: 0 }; let sun = -.5, lx = 0, ly = 0, named = -1, over = -1, wave = false, waveAt = Infinity, step = 170, inward = false, raf = 0, last = 0, seen = true;
  const later = (now) => { wave = false; waveAt = now + 12000 + Math.random() * 12000; step = 150 + Math.random() * 80; inward = Math.random() < .35; };
  const choose = () => { const on = named >= 0 ? named : over; if (on >= 0 && wave) later(performance.now()); if (!wave) { goal.fill(0); if (on >= 0) goal[on] = 1; } names.forEach((b, i) => b.classList.toggle("on", i === on)); readout.textContent = on >= 0 ? names[on].dataset.stack : idle; wake(); };
  const ringAt = (x, y) => { const a = x - A.x, b = h - y - A.y, v = (b > 0 ? Math.hypot(a, b) : Math.abs(a)) / A.r; return v > .37 && v < 1 ? Math.min(7, Math.floor((v - .37) / .07875)) : -1; };
  addEventListener("pointermove", (e) => {
    if (e.pointerType !== "mouse" || !hero.offsetParent) return; const b = hero.getBoundingClientRect(), inside = e.clientY >= b.top && e.clientY <= b.bottom; hand.goal = inside ? 1 : 0; if (inside) { hand.x = e.clientX - b.left; hand.y = e.clientY - b.top; }
    const i = inside ? ringAt(hand.x, hand.y) : -1; if (i !== over) { over = i; choose(); } wake();
  }, { passive: true });
  names.forEach((b, i) => { b.onpointerenter = b.onfocus = () => { named = i; choose(); }; b.onpointerleave = b.onblur = () => { named = -1; choose(); }; });
  // One picture, now. True while something is still on its way.
  function draw(now) {
    const n = Math.min((now - last) / 33, 3), ease = (x) => 1 - Math.pow(1 - x, n); last = now;
    if (!still.matches && !wave && now >= waveAt) { if (named < 0 && over < 0) wave = true; else later(now); }
    if (wave) { const e = (now - waveAt) / step; for (let i = 0; i < 8; i++) { const k = inward ? 7 - i : i; goal[i] = e > k && e < k + 2 ? 1 : 0; } if (e > 10) { later(now); choose(); } }
    let moving = false; for (let i = 0; i < 8; i++) { const d = goal[i] - lit[i]; if (Math.abs(d) > .002) moving = true; lit[i] += d * ease(.28); }
    hand.on += (hand.goal - hand.on) * ease(.16); if (Math.abs(hand.goal - hand.on) > .002) moving = true;
    const dx = hand.x - A.x, dy = hand.y - (h - A.y), len = Math.hypot(dx, dy) || 1, pull = Math.min(len * .02, A.r * .012) * hand.on, turn = -.5 + (Math.max(-1.2, Math.min(1.2, Math.atan2(dx, Math.max(-dy, len * .25)))) + .5) * .75 * hand.on;
    sun += (turn - sun) * ease(.10); lx += (dx / len * pull - lx) * ease(.14); ly += (dy / len * pull - ly) * ease(.14); bead.style.translate = `${lx.toFixed(2)}px ${ly.toFixed(2)}px`;
    const time = still.matches ? 40 : (now - start) / 1000 + 40;
    gl.useProgram(progs[0]); gl.bindFramebuffer(gl.FRAMEBUFFER, target.f); gl.viewport(0, 0, ...small); gl.uniform2f(uf("uRes"), w, h); gl.uniform2f(uf("uSize"), ...small); gl.uniform1f(uf("uT"), time); gl.uniform4f(uf("uText"), ...text); gl.uniform3f(uf("uArch"), A.x, A.y, A.r); gl.uniform3f(uf("uPtr"), hand.x, hand.y, hand.on); gl.drawArrays(gl.TRIANGLES, 0, 3);
    gl.useProgram(progs[1]); gl.bindFramebuffer(gl.FRAMEBUFFER, null); gl.viewport(0, 0, canvas.width, canvas.height); gl.uniform2f(u("uRes"), w, h); gl.uniform1f(u("uDpr"), dpr); gl.uniform1f(u("uT"), time); gl.uniform1f(u("uDark"), isDark() ? 1 : 0); gl.uniform1f(u("uFoot"), foot); gl.uniform1f(u("uSun"), sun); gl.uniform3f(u("uArch"), A.x, A.y, A.r); gl.uniform3f(u("uPtr"), hand.x, hand.y, hand.on); gl.uniform1fv(u("uLit[0]"), lit);
    gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 3); if (stage.classList.contains("on")) canvas.classList.add("on");
    return moving;
  }
  function frame(now) {
    raf = 0; if (!ready || !seen || document.hidden || !hero.offsetParent) return;
    if (now - last >= 30 && !draw(now) && still.matches) return;
    raf = requestAnimationFrame(frame);
  }
  const wake = () => { if (!raf) raf = requestAnimationFrame(frame); };
  if (gl) {
    const make = (type, src) => { const s = gl.createShader(type); gl.shaderSource(s, src); gl.compileShader(s); return s; };
    progs = [FIELD, FRAG].map((src) => { const x = gl.createProgram(); gl.attachShader(x, make(gl.VERTEX_SHADER, "attribute vec2 a;void main(){gl_Position=vec4(a,0.,1.);}")); gl.attachShader(x, make(gl.FRAGMENT_SHADER, src)); gl.bindAttribLocation(x, 0, "a"); gl.linkProgram(x); return x; });
    const ext = gl.getExtension("KHR_parallel_shader_compile"), wait = () => {
      if (ext && progs.some((x) => !gl.getProgramParameter(x, ext.COMPLETION_STATUS_KHR))) return setTimeout(wait, 40);
      for (const x of progs) if (!gl.getProgramParameter(x, gl.LINK_STATUS)) return console.error(gl.getShaderInfoLog(gl.getAttachedShaders(x)[1]) || gl.getProgramInfoLog(x));
      gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer()); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW); gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
      target = { t: gl.createTexture(), f: gl.createFramebuffer() }; layout(); gl.bindTexture(gl.TEXTURE_2D, target.t); for (const k of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T]) gl.texParameteri(gl.TEXTURE_2D, k, gl.CLAMP_TO_EDGE); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.bindFramebuffer(gl.FRAMEBUFFER, target.f); gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, target.t, 0);
      const names = (x, at = {}) => (y) => (at[y] ??= gl.getUniformLocation(x, y)); uf = names(progs[0]); u = names(progs[1]); ready = true; start = performance.now(); waveAt = start + 500; wake();
    }; wait();
  }
  // The slogan is as wide as the name above it, and both start on the page's edge: by their ink, since the room a
  // letter keeps at its sides grows with its size and would leave the edges a few pixels apart.
  const title = document.querySelector(".h-name"), pen = document.createElement("canvas").getContext("2d");
  // the line's own width, less the room its first and last letters keep at their sides
  const ink = (el, text) => {
    const s = getComputedStyle(el), all = [...text.textContent.trim()]; pen.font = `${s.fontWeight} ${s.fontSize} ${s.fontFamily}`;
    const first = pen.measureText(all[0]), last = pen.measureText(all[all.length - 1]), left = -first.actualBoundingBoxLeft;
    const right = last.width - last.actualBoundingBoxRight + (parseFloat(s.letterSpacing) || 0);
    return { left, width: text.getBoundingClientRect().width - left - right };
  };
  const fit = () => {
    const h = title.querySelector("h1"), p = title.querySelector("p"), name = h.firstElementChild, slogan = p.firstElementChild; p.style.fontSize = "";
    const a = ink(h, name), b = ink(p, slogan); if (!a.width || !b.width || document.documentElement.dir === "rtl") return;
    const k = a.width / b.width; p.style.fontSize = parseFloat(getComputedStyle(p).fontSize) * k + "px"; h.style.marginLeft = -a.left + "px"; p.style.marginLeft = -b.left * k + "px";
  };
  document.fonts.ready.then(fit); let timer;
  // A canvas is wiped when its size is set, and the next frame comes after this one is shown: draw at once, or it flashes.
  new ResizeObserver(() => { fit(); layout(); if (ready && hero.offsetParent) draw(performance.now()); clearTimeout(timer); timer = setTimeout(paint, 60); wake(); }).observe(hero);
  new IntersectionObserver((es) => { seen = es[es.length - 1].isIntersecting; if (seen) wake(); }).observe(hero); document.addEventListener("visibilitychange", wake); new MutationObserver(() => { paint(); wake(); }).observe(document.documentElement, { attributeFilter: ["class"] }); layout(); paint();
})();
