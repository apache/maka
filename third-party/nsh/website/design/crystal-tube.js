// The crystal tube drawn live for crystal-tube.html: one glass, and the liquid each canvas asks for with data-k.
const F=`precision highp float;uniform vec2 res;uniform float T,K,day,tilt,lvl;
#define PI 3.14159265
float seg(vec2 p,vec2 a,vec2 b){vec2 q=p-a,d=b-a;return length(q-d*clamp(dot(q,d)/dot(d,d),0.,1.));}
mat2 rot(float a){float c=cos(a),s=sin(a);return mat2(c,-s,s,c);}
float smin(float a,float b,float k){float h=max(k-abs(a-b),0.)/k;return min(a,b)-h*h*k*.25;}
float hash(vec2 p){return fract(sin(dot(p,vec2(127.1,311.7)))*43758.5453);}
// the winding tube: x its distance from the middle line, y how far along
vec2 wind(vec2 p){float R=.19,h=PI*R,s=.50,o=.80;vec2 b=vec2(9.,0.);float d,x;
  x=clamp(p.x,-o,s);d=length(p-vec2(x,3.*R));if(d<b.x)b=vec2(d,x+o);
  x=clamp(p.x,-s,s);d=length(p-vec2(x,R));if(d<b.x)b=vec2(d,s+o+h+s-x);
  x=clamp(p.x,-s,s);d=length(p-vec2(x,-R));if(d<b.x)b=vec2(d,s*3.+o+2.*h+x+s);
  x=clamp(p.x,-o,s);d=length(p-vec2(x,-3.*R));if(d<b.x)b=vec2(d,5.*s+o+3.*h+s-x);
  vec2 q=p-vec2(s,2.*R);if(q.x>0.){d=abs(length(q)-R);if(d<b.x)b=vec2(d,s+o+R*(PI*.5-atan(q.y,q.x)));}
  q=p-vec2(-s,0.);if(q.x<0.){d=abs(length(q)-R);if(d<b.x)b=vec2(d,3.*s+o+h+R*(PI*.5-atan(q.y,-q.x)));}
  q=p-vec2(s,-2.*R);if(q.x>0.){d=abs(length(q)-R);if(d<b.x)b=vec2(d,5.*s+o+2.*h+R*(PI*.5-atan(q.y,q.x)));}
  return b;}
vec2 bent(vec2 p){p=rot(tilt)*p;p.y+=.05*p.x*p.x;return p;}
float hsurf(float x){return lvl+.055*exp(-x*x*22.)+.010*sin(x*4.+T*.6);}
// outer glass s with radius r, the room inside si with radius ri
void tube(vec2 p,out float s,out float r,out float si,out float ri){
  if(K<.5){p=bent(p);r=.19;ri=.152;s=seg(p,vec2(-.70,0.),vec2(.70,0.))-r;si=s+r-ri;}
  else if(K<1.5){r=.56;ri=.505;s=length(p)-r;si=length(p)-ri;}
  else if(K<2.5){vec2 b=vec2(0.,-.50);float a=seg(p,b,vec2(0.,.70))-.115,c=length(p-b)-.25;s=smin(a,c,.10);r=mix(.115,.25,smoothstep(-.10,-.42,p.y));
    float e=seg(p,b,vec2(0.,lvl))-.040,f=length(p-b)-.185;si=smin(e,f,.07);ri=mix(.040,.185,smoothstep(-.22,-.40,p.y));}
  else if(K<3.5){r=.115;ri=.086;s=wind(p).x-r;si=s+r-ri;}
  else{r=.175;ri=.143;vec2 c=vec2(0.,.17);float R=.42;s=(p.y>c.y?abs(length(p-c)-R):length(vec2(abs(abs(p.x)-R),min(p.y+.50,0.))))-r;si=s+r-ri;}}
float along(vec2 p){vec2 c=vec2(0.,.17);if(p.y<c.y)return p.x<0.?(p.y+.50)/2.66:1.-(p.y+.50)/2.66;return (.67+.42*(PI-atan(p.y-c.y,p.x)))/2.66;}
void main(){
  vec2 p=(gl_FragCoord.xy*2.-res)/res.y;float px=2./res.y,s,r,si,ri,a,b,c0,d0,e0;tube(p,s,r,si,ri);
  vec2 e=vec2(.004,0.),n,m;float s1,s2,s3,s4,i1,i2,i3,i4;
  tube(p+e.xy,s1,a,i1,b);tube(p-e.xy,s2,a,i2,b);tube(p+e.yx,s3,a,i3,b);tube(p-e.yx,s4,a,i4,b);
  n=vec2(s1-s2,s3-s4);n/=max(length(n),1e-4);m=vec2(i1-i2,i3-i4);m/=max(length(m),1e-4);
  vec3 bg=mix(vec3(.0392,.051,.047),vec3(1.),day),col=bg;vec2 L=normalize(vec2(-.62,.78));
  vec3 deep=vec3(.13,.62,.05),mid=vec3(.345,.84,.14),pale=vec3(.76,.98,.52),hot=vec3(.88,1.,.70);
  if(K>.5&&K<1.5){deep=vec3(.86,.40,.0);mid=vec3(1.,.66,.07);pale=vec3(1.,.86,.42);hot=vec3(1.,.96,.74);}
  if(K>1.5&&K<2.5){deep=vec3(.88,.12,.12);mid=vec3(1.,.29,.24);pale=vec3(1.,.62,.52);hot=vec3(1.,.86,.80);}
  if(K>2.5&&K<3.5){deep=vec3(.07,.36,.90);mid=vec3(.16,.58,1.);pale=vec3(.56,.85,1.);hot=vec3(.86,.96,1.);}
  tube(p+vec2(-.03,.06),a,b,c0,d0);col=mix(col,mix(col*.5,mix(vec3(1.),mix(pale,vec3(.85,.9,.88),.55),.30),day),smoothstep(.09,-.12,a)*.7);
  if(s<px*2.){
    float t=clamp((s+r)/r,0.,1.),lit=dot(n,L),w=r-(K<1.5&&K>.5?.505:ri);
    vec3 gl=mix(bg,mix(vec3(.10,.135,.12),vec3(.972,.985,.98),day),.75);
    float dw=-s; // depth from the outline
    float wd=K>1.5&&K<2.5?.045:(K>.5&&K<1.5?.055:r-ri);
    gl=mix(gl,mix(vec3(.23,.31,.27),vec3(.76,.86,.81),day),smoothstep(wd*1.5,0.,dw)*.55);
    if(K>.5&&K<1.5){gl=mix(gl,vec3(1.),smoothstep(.45,.95,lit*t)*.35*day);}
    vec3 c=gl;float ti=clamp((si+ri)/ri,0.,1.),zi=sqrt(max(1.-ti*ti,0.)),in0=smoothstep(px,-px,si),li=dot(m,L);
    float fill=1.,edge=9.,solid=0.;
    if(K<.5){vec2 q=bent(p);float bx=-clamp(tilt*4.6,-.50,.50);vec2 o=vec2(max(abs(q.x-bx)-.10,0.),q.y-.050);float bu=length(o*vec2(1.,1.1))-.066;fill=smoothstep(-px,px,bu);edge=bu;
      float ia=clamp(-bu/.066,0.,1.);vec3 air=mix(mix(mid,pale,.55),mix(pale,vec3(1.),.75),smoothstep(0.,.30,ia));air=mix(air,vec3(1.),smoothstep(.2,.8,ia)*.75);c=mix(c,air,in0*(1.-fill));}
    if(K>.5&&K<1.5){float y=hsurf(p.x),w0=.024+.050*smoothstep(y+.12,.50,p.y)+.003*sin(p.y*14.+T*2.2);float sw=.008*sin(p.y*6.+T*1.1);float bo=(p.y-y)*.95;float hd=smin(bo,abs(p.x-sw)-w0,.15);edge=hd;fill=smoothstep(px,-px,hd);
      // honey is thick: round light where its own skin bends
      float up=smoothstep(y-.02,y+.10,p.y);float k=clamp(-hd/mix(.075,w0,up),0.,1.);float side=clamp((p.x-sw)/max(w0,.01),-1.,1.);li=mix(li*smoothstep(.35,.8,ti)+.55*(1.-k),dot(vec2(side,.15),L),up);zi*=mix(.45,1.,k);ti=mix(max(ti,1.-k),1.-k,up);}
    if(K>2.5&&K<3.5){float u=wind(p).y,P=1.72;float f=mod(u-T*.16,P);float h=min(f-.0,P-.36-f)-ri;float x=max(-h,0.);float cr=wind(p).x;float cap=length(vec2(x,cr))-ri;edge=cap;fill=smoothstep(px,-px,cap);
      float tc=clamp((cap+ri)/ri,0.,1.);li*=1.-smoothstep(0.,ri*.8,x);ti=max(ti,tc);zi=sqrt(max(1.-ti*ti,0.));}
    vec3 lq=mix(pale,mid,smoothstep(0.,.70,zi));
    lq=mix(lq,deep,smoothstep(.15,1.,-li*ti*.9+.18)*.58);
    lq=mix(lq,pale,smoothstep(.45,.95,ti)*smoothstep(.1,.9,-li)*.65);
    lq=mix(lq,hot,pow(max(li,0.),2.)*smoothstep(.2,.8,ti)*.6);
    vec2 fl=p*vec2(2.1,2.6)+vec2(T*.10,-T*.06)*(K>.5&&K<1.5?.5:1.);float f1=sin(fl.x*1.7+1.6*sin(fl.y*1.3+T*.21))*.5+.5,f2=sin(fl.y*2.3-1.4*sin(fl.x*1.9-T*.17)+1.)*.5+.5;
    lq=mix(lq,pale,pow(f1*f2,1.6)*.45*zi);lq=mix(lq,deep,pow((1.-f1)*f2,1.7)*.42);
    if(K>.5&&K<1.5){lq=mix(lq,pale,smoothstep(.05,-.42,p.y)*.0+exp(-pow(length(p-vec2(.16,-.30))/.26,2.))*.55);}
    if(K>3.5){float u=along(p),fr=.50+.09*sin(T*.30);solid=smoothstep(fr+.13,fr-.20,u+.03*sin(ti*3.+li*1.5));
      vec3 cr=mix(mix(vec3(.17,.23,.20),vec3(.945,.985,.955),day),mix(vec3(.30,.44,.34),vec3(.80,.945,.82),day),smoothstep(.35,.92,ti)*.8);
      cr=mix(cr,mix(vec3(.36,.62,.32),vec3(.72,.94,.60),day),smoothstep(.15,.95,-li*ti)*.62);
      cr=mix(cr,vec3(1.),exp(-pow((ti-.30)/.20,2.))*smoothstep(.0,.9,-li)*mix(.22,.75,day));cr=mix(cr,vec3(1.),exp(-pow((ti-.62)/.10,2.))*smoothstep(.15,.95,li)*mix(.55,.95,day));lq=mix(lq,cr,solid);}
    c=mix(c,lq,in0*fill);
    if(K>.5&&K<1.5)c=mix(c,hot,exp(-pow((edge+.010)/.008,2.))*in0*.75);
    // light on the glass itself
    float bl=smoothstep(.05,.95,lit),ln=wd*.42;
    c=mix(c,vec3(1.),exp(-pow((dw-ln)/(wd*.16+px*.5),2.))*bl*.95);
    float q0=K>.5&&K<1.5?.80:(K>1.5&&K<2.5?.62:.55),qw=K>.5&&K<1.5?.045:.12;
    c=mix(c,vec3(1.),exp(-pow((t-q0)/qw,2.))*pow(max(lit,0.),K>.5&&K<1.5?7.:2.5)*.72);
    c=mix(c,vec3(1.),exp(-pow((dw-ln)/(wd*.14+px*.5),2.))*smoothstep(.35,1.,-lit)*.6);
    c=mix(c,mix(vec3(.30,.42,.36),vec3(.58,.70,.64),day),smoothstep(px*2.6,0.,dw)*.62);
    col=mix(col,c,smoothstep(px,-px,s));}
  gl_FragColor=vec4(col+(hash(gl_FragCoord.xy)-.5)/255.,1.);}`;
let mouse=null;const still=matchMedia("(prefers-reduced-motion:reduce)").matches;
for(const c of document.querySelectorAll("canvas")){const g=c.getContext("webgl",{antialias:false,preserveDrawingBuffer:true});
 const sh=(t,s)=>{const o=g.createShader(t);g.shaderSource(o,s);g.compileShader(o);if(!g.getShaderParameter(o,g.COMPILE_STATUS))document.title="ERR "+g.getShaderInfoLog(o);return o};
 const P=g.createProgram();g.attachShader(P,sh(g.VERTEX_SHADER,"attribute vec2 a;void main(){gl_Position=vec4(a,0,1);}"));g.attachShader(P,sh(g.FRAGMENT_SHADER,F));g.linkProgram(P);g.useProgram(P);
 g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),g.STATIC_DRAW);const A=g.getAttribLocation(P,"a");g.enableVertexAttribArray(A);g.vertexAttribPointer(A,2,g.FLOAT,false,0,0);
 const u=n=>g.getUniformLocation(P,n),k=+c.dataset.k,out=c.parentNode.querySelector("output");let tilt=0,v=0,seen=true;
 new IntersectionObserver(e=>seen=e[0].isIntersecting).observe(c);
 const draw=ms=>{if(seen){const d=Math.min(devicePixelRatio,2),w=Math.round(c.clientWidth*d),h=Math.round(c.clientHeight*d);if(c.width!==w||c.height!==h){c.width=w;c.height=h}
  const s=still?0:ms/1000,to=mouse==null?(window.HOLD??(still?0:.10*Math.sin(s/1.9)*Math.max(0,Math.sin(s/6.1)))):mouse;v+=(to-tilt)*.02;v*=.90;tilt+=v;
  const heat=.5+.5*Math.sin(s*.45+.6),lvl=k===1?-.12+.10*Math.sin(s*.16):-.02+.46*heat;if(out){out.style.top=(50-lvl*50)+"%";out.textContent=Math.round(20+60*heat)+"°"}
  g.viewport(0,0,w,h);g.uniform2f(u("res"),w,h);g.uniform1f(u("T"),s);g.uniform1f(u("K"),k);g.uniform1f(u("day"),document.documentElement.classList.contains("dark")?0:1);g.uniform1f(u("tilt"),tilt);g.uniform1f(u("lvl"),lvl);g.drawArrays(g.TRIANGLES,0,3)}
  requestAnimationFrame(draw)};requestAnimationFrame(draw);
 if(!k){c.onpointermove=e=>{const b=c.getBoundingClientRect();mouse=-((e.clientX-b.left)/b.width-.5)*.28};c.onpointerleave=()=>mouse=null}}
