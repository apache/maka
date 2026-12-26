// The source of the NSH mark: one WebGL fragment shader draws the glass arch and its bead in the
// logo's 128-unit space, lit from the upper left. The rules it follows are in ../DESIGN.md, "The mark".
//
//   drawMark(canvas, { ground: "light" | "dark", material, eyes, look, at, length, color })
//
// `material` is "mark" (the logo), one of the glass materials "clear" and "white" (white is for dark grounds),
// "lit" (clear glass with a stretch lit in green: `at` its centre along the arch, `length` its length, both
// 0 to 1) "rainbow", or "colour" (the arch in `color`, one of COLOURS).
// `eyes` turns the bead into the mascot's eyes, which turn toward `look`.
const FRAGMENT = `precision highp float;uniform vec2 res;uniform vec4 box;uniform float day,kind,eyes;uniform vec2 look,lit;uniform vec3 tint,color;
const float PI=3.14159265,L=190.814;
// K points to the lamp. s runs along the arch, n is the direction across it
const vec2 K=vec2(-.70711,-.70711);
float arch(vec2 p,out float s,out vec2 n){vec2 q=p-vec2(64.,58.);if(q.y<0.){float l=length(q);s=42.+(atan(q.y,q.x)+PI)*34.;n=q/max(l,1e-3)*sign(l-34.);return abs(l-34.);}float y=min(q.y,42.),sx=q.x<0.?-1.:1.;s=q.x<0.?42.-y:42.+PI*34.+y;vec2 v=vec2(abs(q.x)-34.,q.y-y);float l=length(v);n=l>1e-3?v/l:vec2(1.,0.);n.x*=sx;return l;}
// the lit stretch of the arch: lit.x is its centre along the arch (0 to 1), lit.y its half length
float run(float s){float q=max(abs(s-lit.x*L)-lit.y*L,0.);return exp(-q*q/640.);}
// the rainbow, in its own order along the arch, blended in linear light so no seam or grey shows
vec3 band(int i){return i==0?vec3(.97,.24,.32):i==1?vec3(1.,.54,.20):i==2?vec3(1.,.82,.22):i==3?vec3(.42,.84,.30):i==4?vec3(.16,.76,.86):i==5?vec3(.26,.52,.98):vec3(.60,.38,.96);}
vec3 bow(float s){float x=clamp(s/L,0.,1.)*6.,w=0.;vec3 c=vec3(0.);for(int i=0;i<7;i++){float d=x-float(i),k=exp(-d*d*1.7);vec3 a=band(i);c+=a*a*k;w+=k;}return sqrt(c/w);}
// the arch's colour along its length: one colour, or the rainbow
vec3 hue(float s){return kind>5.5?color:bow(s);}
const float H=8.4,R=8.2,IOR=1.45;
float sd(vec3 q){float s;vec2 n;float d=arch(q.xy,s,n)-10.;vec2 w=vec2(d+R,abs(q.z)-H+R);return min(max(w.x,w.y),0.)+length(max(w,0.))-R;}
vec3 nrm(vec3 q){float s;vec2 n;float d=arch(q.xy,s,n)-10.;vec2 w=max(vec2(d+R,abs(q.z)-H+R),0.);float l=length(w);if(l<1e-4)return vec3(0.,0.,sign(q.z));w/=l;return vec3(n*w.x,sign(q.z)*w.y);}
vec3 thru(vec3 T,float a,float k){return pow(mix(vec3(.90,.955,.945),T,a),vec3(k));}
// a bright studio: white room, one tall window upper left, a soft strip lower right, two grey flags for contrast
vec3 room(vec3 d){float up=dot(d.xy,K);vec3 c=mix(vec3(.70,.77,.78),vec3(1.02,1.04,1.05),smoothstep(-.55,.75,up));c=mix(c,vec3(.42,.52,.50),smoothstep(.62,.98,d.x)*.75);c=mix(c,vec3(.50,.60,.58),smoothstep(.55,.95,-up)*.55);
 vec3 u=normalize(vec3(.80,-.56,.10)),kk=normalize(vec3(-.50,-.66,.56));float lx=dot(d,u),ly=dot(d,cross(kk,u));float w=smoothstep(.0,.03,.62-abs(lx+.05))*smoothstep(.0,.03,.105-abs(ly))*step(0.,dot(d,kk));c+=vec3(1.7)*w;
 float w2=smoothstep(.0,.03,.34-abs(lx-.12))*smoothstep(.0,.02,.030-abs(ly-.21))*step(0.,dot(d,kk));c+=vec3(1.5)*w2;
 float st=smoothstep(.955,.975,dot(d,normalize(vec3(.56,.66,.50))));c+=vec3(.9)*st;return c;}
// how deep the arch's green is: the mark's own is one full green on every ground. Its shadow and its bead go by the ground
float deep(){return kind<.5?1.:1.-day;}
vec3 wall(vec2 q){float g=clamp((q.y-14.)/96.,0.,1.);vec3 c=mix(vec3(1.0,1.04,1.06),vec3(1.05,1.06,1.03),g);float s;vec2 n;float e=arch(q-vec2(1.6,4.),s,n)-10.;c*=1.-.045*smoothstep(5.,-5.,e)*(1.-deep());return c;}
vec3 beyond(vec3 q,vec3 d){vec3 r=room(d);if(d.z<-.05){vec2 h=q.xy+d.xy*((-H-5.-q.z)/d.z);r=mix(r,wall(h),smoothstep(.10,.42,-d.z));}return r;}
// the arch: a hollow tube: outer radius 10, inner 6.9. Colour depth follows the length of glass each ray crosses.
vec3 glass(vec2 p,float d,vec2 n,vec3 T,float a){float x=clamp(d+10.,0.,9.995),Ri=8.15;vec3 N=vec3(n*x/10.,sqrt(1.-x*x/100.));
 float xi=x/(1.+.34*smoothstep(4.,10.,x)*.35);float len=2.*(sqrt(100.-x*x)-sqrt(max(Ri*Ri-xi*xi,0.)));len=mix(len,7.5,smoothstep(8.9,10.,x)*.55);
 vec3 A=-log(clamp(mix(vec3(.84,.925,.945),T,a),.02,.999))*.132;float away=smoothstep(-.35,1.,-dot(n,K)*x/10.);vec2 fp=(p-vec2(64.,64.))/vec2(44.,46.);float far=smoothstep(-.15,1.15,dot(fp,vec2(.10,.80)));float shade=away*.62+far*mix(.78,.22,deep());
 vec3 c=wall(p-n*x*.5)*exp(-A*(max(len-2.5,0.)+3.2*smoothstep(8.,8.5,x)+2.5*smoothstep(8.4,6.6,x))*(1.+1.05*shade));
 // grazing rays leave sideways and pick up the dark flags; far side gathers light
 float side=dot(n,K);c*=1.-.07*smoothstep(7.4,9.8,x)*(.5+.5*side);c+=mix(vec3(1.),T,.55)*smoothstep(5.4,7.8,x)*smoothstep(8.4,7.7,x)*max(-side,0.)*.34*mix(.5,1.,a);
 vec3 V=vec3(0.,0.,-1.);float F=.04+.96*pow(1.-N.z,5.);vec3 r=room(reflect(V,N));c=mix(c,mix(T,vec3(1.),mix(.80,.42,a)),F*.36);
 // one long tapered window line, its faint twin off the inner wall, and the return on the far side
 float ta=smoothstep(.66,1.,side),h=smoothstep(.22,0.,abs(x-7.85)-(.08+.56*ta))*smoothstep(.56,.90,side);
 float h1=smoothstep(.35,0.,abs(x-5.4)-(.05+.30*ta))*smoothstep(.62,.98,side);
 float tb=smoothstep(.45,1.,-side),h2=smoothstep(.30,0.,abs(x-6.7)-(.06+.34*tb))*smoothstep(.40,.95,-side);
 c=mix(c,vec3(1.),h1*.34);c=mix(c,mix(T,vec3(1.),.88),h2*.62);return mix(c,vec3(1.),h*.96);}
// what one point of the bead's surface mirrors: the real arch, or nothing
vec3 ball=vec3(64.,76.,11.);
// lays a colour over a, which is premultiplied
#define OVER(col,k) {float kk=clamp(k,0.,1.);a=a*(1.-kk)+vec4(col,1.)*kk;}
vec4 mirror(vec2 v,vec3 T){vec3 W=vec3(1.,1.,.97),N=vec3(v,sqrt(max(1.-dot(v,v),.0005))),R=reflect(vec3(0.,0.,-1.),N);
 vec3 o=vec3(ball.xy,0.)+N*ball.z;float t=1.,hit=0.;for(int k=0;k<34;k++){float h=sd(o+R*t);if(h<.06){hit=1.;break;}t+=max(h*.95,.06);if(t>85.)break;}
 if(hit>.5){vec3 p=o+R*t,n=nrm(p);float f=1.-abs(dot(n,R)),up=dot((p.xy-vec2(64.,64.))/vec2(46.,48.),K);   // up: 1 at the shoulder under the lamp, -1 at the far foot
  float g=smoothstep(-.55,.85,up);vec3 body=mix(T*vec3(.22,.62,.22),mix(vec3(.46,.90,.22),vec3(.86,1.,.52),smoothstep(.45,1.,g)),g);
  body=mix(body,mix(vec3(.80,1.,.50),W,.55),smoothstep(.40,.56,f)*smoothstep(.76,.62,f)*mix(.15,1.,g));body=mix(body,vec3(.10,.46,.10),smoothstep(.74,.92,f)*.9);
  float sp=pow(max(dot(reflect(R,n),normalize(vec3(K*1.15,.75))),0.),26.);body=mix(body,W,min(sp*1.5,1.)*g);
  float al_=mix(.10,1.,smoothstep(-.45,.42,up));
  if(kind>.5&&kind<2.5){float y=dot(body,vec3(.3,.6,.1));body=kind>1.5?mix(vec3(.52,.72,.81),vec3(.90,.97,1.),y):mix(vec3(.45,.54,.52),W,y);al_*=.62;}
  if(kind>3.5){float s;vec2 m;arch(p.xy,s,m);float y=dot(body,vec3(.3,.6,.1));if(kind>4.5){body=mix(vec3(.80,.88,.92),W,y);al_*=.6;}else{float k=run(s);body=mix(vec3(.62,.70,.66)*y,mix(tint,W,.45*y),k);al_=max(al_*.7,k*.9);}}return vec4(clamp(body,0.,1.)*al_,al_);}
 return vec4(0.);}
// on a dark ground: white glass, or clear in the material studies. OA is how much of it covers the ground; the rest shows through
float OA=1.;
vec3 clearball(vec2 v,vec3 T,float e){float q=length(v),x=q*10.,ax=dot(v,K),sd_=ax/max(q,1e-3),ql=length(v-K*.62)/1.62;vec3 W=vec3(1.),I=kind>.5&&kind<2.5||kind>4.5?vec3(.93,.98,1.):vec3(.90,1.,.88);vec4 a=vec4(0.);
 if(kind<.5||kind>1.5)OVER(mix(kind>1.5&&kind<2.5||kind>4.5?vec3(.97,1.,1.):vec3(.97,1.,.97),kind>1.5&&kind<2.5||kind>4.5?vec3(.84,.90,.94):vec3(.80,.92,.82),smoothstep(.5,-.9,ax)),mix(.70,.84,smoothstep(.45,-1.,ax)))
 else OVER(vec3(.88,.94,.93),.04)  // a breath of haze, no more
 OVER(kind<.5||kind>1.5?vec3(.80,.91,.83):vec3(.62,.74,.68),.50*pow(smoothstep(6.,10.,x),2.)*mix(.12,1.,sd_*sd_))  // glass thickens toward its edge
 OVER(mix(I,kind>3.5&&kind<4.5?mix(tint,vec3(1.),.45):kind>.5&&kind<2.5||kind>4.5?vec3(.92,.98,1.):vec3(.80,1.,.52),.55),.80*pow(smoothstep(.74,.985,ql),2.))  // light leaving lower right
 OVER(W,.90*smoothstep(.050,0.,abs(ql-.940))*smoothstep(.20,.95,-ax))
 {float sp_=mix(.12,.075,smoothstep(-.6,.7,ax)),ws=0.,j0=fract(sin(dot(gl_FragCoord.xy,vec2(12.9898,78.233)))*43758.5)*6.2832;vec4 m=vec4(0.);for(int k=0;k<44;k++){float fk=float(k)+.5,g=fk*2.39996+j0,rr=fk/44.,w=exp(-rr*2.2);m+=w*mirror(v+vec2(cos(g),sin(g))*sqrt(rr)*sp_,T);ws+=w;}m/=ws;a=a*(1.-m.a*.80)+m*.80;}
 float tt=smoothstep(.40,1.,sd_),hw=.50*tt*tt+.001,lum=smoothstep(.42,.95,sd_);OVER(W,smoothstep(e*9.+.05,-e*9.-.03,abs(x-8.95)-hw)*smoothstep(.40,.60,sd_)*mix(.45,1.,lum))
 OVER(vec3(.80,.92,.84),.55*smoothstep(9.45,9.75,x)*mix(.30,1.,sd_*sd_))
 OA=clamp(a.a,0.,1.);return clamp(a.rgb/max(a.a,.001),0.,1.);}
// the clear tube as first drawn: wide wall, dark inside, a window line and a lit inner line
vec3 glass10(vec2 p,float d,vec2 n,vec3 T,float a){float x=clamp(d+10.,0.,9.995),Ri=6.9;vec3 N=vec3(n*x/10.,sqrt(1.-x*x/100.));
 float xi=x/(1.+.34*smoothstep(4.,10.,x)*.35);float len=2.*(sqrt(100.-x*x)-sqrt(max(Ri*Ri-xi*xi,0.)));len=mix(len,7.5,smoothstep(8.9,10.,x)*.55);
 vec3 A=-log(clamp(mix(vec3(.84,.925,.945),T,a),.02,.999))*.132;vec3 c=wall(p-n*x*.5)*exp(-A*max(len-2.5,0.));
 // grazing rays leave sideways and pick up the dark flags; far side gathers light
 float side=dot(n,K);c*=1.-.07*smoothstep(7.4,9.8,x)*(.5+.5*side);c+=mix(vec3(1.),T,.55)*smoothstep(4.2,6.6,x)*smoothstep(7.2,6.5,x)*max(-side,0.)*.34*mix(.5,1.,a);
 vec3 V=vec3(0.,0.,-1.);float F=.04+.96*pow(1.-N.z,5.);vec3 r=room(reflect(V,N));c=mix(c,mix(T,vec3(1.),mix(.80,.42,a)),F*.55);
 // one long tapered window line, its faint twin off the inner wall, and the return on the far side
 float ta=smoothstep(.36,1.,side),h=smoothstep(.22,0.,abs(x-6.75)-(.09+.66*ta))*smoothstep(.30,.56,side);
 float h1=smoothstep(.35,0.,abs(x-4.1)-(.05+.30*ta))*smoothstep(.62,.98,side);
 float tb=smoothstep(.45,1.,-side),h2=smoothstep(.30,0.,abs(x-5.35)-(.06+.34*tb))*smoothstep(.40,.95,-side);
 c=mix(c,vec3(1.),h1*.34);c=mix(c,mix(T,vec3(1.),.88),h2*.62);return mix(c,vec3(1.),h*.96);}
// clear glass: nothing in the body but the ground behind it, evenly all the way round. Its shape is in the wall, the
// soft bend just inside it and the lines of light. c tints the wall
vec4 clear(vec2 p,float d,vec2 n,vec3 c){float x=clamp(d+10.,0.,10.),side=dot(n,K),up=smoothstep(-.95,.95,dot((p-vec2(64.))/vec2(44.,46.),K));vec3 W=vec3(1.),pale=mix(c,W,.55);vec4 a=vec4(0.);
 OVER(c,.07)
 OVER(c,.34*exp(-max(8.-x,0.)/1.3)*(1.-smoothstep(8.,8.3,x)))
 OVER(mix(c*.80,mix(c,W,.18),up),smoothstep(7.8,8.3,x)*mix(.50,.64,up))
 OVER(pale,smoothstep(.55,0.,abs(x-7.95))*mix(.30,.90,smoothstep(-.1,1.,-side)))
 OVER(mix(c,W,.35),smoothstep(9.4,9.8,x)*.55)
 float ta=smoothstep(.50,1.,side);OVER(W,smoothstep(.22,0.,abs(x-7.55)-(.05+.60*ta))*smoothstep(.40,.78,side)*.95)
 return vec4(a.rgb/max(a.a,.001),a.a);}
// the approved arch, solid, graded for a dark ground: deeper and richer, the lamp's side kept bright
vec3 solid(vec2 p,vec3 g){float lit=smoothstep(-.95,.95,dot((p-vec2(64.))/vec2(44.,46.),vec2(-.12,-.80)));
 float hi=smoothstep(.55,.92,min(g.r,min(g.g,g.b)));vec3 c=pow(g,vec3(2.1,1.45,1.7));
 c*=mix(.94,1.10,lit);return clamp(mix(c,vec3(.95,1.,.90),hi*.92),0.,1.);}
// any colour as the same solid glass
vec3 hued(vec2 p,vec3 g){float up=smoothstep(-.95,.95,dot((p-vec2(64.))/vec2(44.,46.),vec2(-.12,-.80)));float hi=smoothstep(.62,.94,min(g.r,min(g.g,g.b)));
 vec3 c=pow(g,vec3(1.38))*mix(kind>5.5?.92:.88,1.,up);return clamp(mix(c,vec3(1.),hi*.92),0.,1.);}
// clear glass with light inside one stretch of it. The glass itself never changes: the light is strongest in
// the middle of the tube, thins out toward the wall and along the arch, and only touches the wall and its lines
vec4 lantern(vec2 p,float d,vec2 n,float s){float x=clamp(d+10.,0.,10.),k=run(s),core=exp(-x*x/34.),wall=smoothstep(7.,8.4,x);
 if(day<.5){vec4 g=clear(p,d,n,mix(vec3(.62,.70,.68),tint,k*.75));float kk=k*(.30+.62*core+.08*wall);vec3 glow=mix(tint,vec3(1.),k*core*core*.42);
  float al=1.-(1.-g.a)*(1.-kk);return vec4((glow*kk*(1.-g.a*.55)+g.rgb*g.a*(1.-kk*.45))/max(al,.001),al);}
 // on light the lit part replaces the ice's blue instead of darkening it, or the two would turn grey
 vec3 g=clamp(glass(p,d,n,tint,0.),0.,1.);float line=smoothstep(.93,.99,min(g.r,min(g.g,g.b)));
 vec3 glow=mix(mix(tint,vec3(1.),.50),mix(tint,vec3(1.),.22),core);glow=mix(glow,tint*.97,wall*.75);
 return vec4(mix(g,glow,k*(1.-line*.9)*mix(.80,.94,max(core,wall))),1.);}
// the black glass bead, reflections traced: every ray that leaves its surface is followed out to the real arch
vec3 onyx(vec2 v,vec3 T,float e){float q2=min(dot(v,v),.9995),q=sqrt(q2),ax=dot(v,K);vec3 N=vec3(v,sqrt(1.-q2)),V=vec3(0.,0.,-1.),R=reflect(V,N),W=vec3(1.,1.,.97);
 // body: smoky glass; light from the upper left crosses it and leaves lower right
 float ql=length(v-K*.62)/1.62;vec3 b=mix(vec3(.012,.020,.015),T*vec3(.16,.42,.20),smoothstep(.25,-.95,ax)*.85);
 b+=T*vec3(.42,.72,.42)*pow(smoothstep(.70,.985,ql),2.)*.80;float th=smoothstep(.055,0.,abs(ql-.945))*smoothstep(.25,.95,-ax);b+=mix(T,W,.45)*th*.50;
 // clear, on a light ground: white light wouldn't show, so the bead is cut from the arch's own glass, wall and lines alike
 if(day>.5&&kind>.5&&kind<1.5){vec4 g=clear(vec2(64.)+v*vec2(44.,46.),(q-1.)*11.,v/max(q,1e-3),vec3(.50,.60,.58));
  float sh=.08*smoothstep(-.1,1.,-ax)*smoothstep(1.,.80,q);OA=1.-(1.-g.a)*(1.-sh);return (g.rgb*g.a+vec3(.42,.54,.51)*sh*(1.-g.a))/max(OA,.001);}
 if(day<.5||kind>.5&&kind<1.5)return clearball(v,T,e);
 if(kind>4.5)return mix(clearball(v,T,e),vec3(.56,.64,.70),smoothstep(.80,1.,q)*.38);
 // the arch, mirrored softly: many nearby directions averaged, wider toward the dark side
 {float sp_=mix(.105,.060,smoothstep(-.6,.7,ax));vec4 m=vec4(0.);float ws=0.,j0=fract(sin(dot(gl_FragCoord.xy,vec2(12.9898,78.233)))*43758.5)*6.2832;for(int k=0;k<44;k++){float fk=float(k)+.5,a=fk*2.39996+j0,rr=fk/44.,w=exp(-rr*2.2);m+=w*mirror(v+vec2(cos(a),sin(a))*sqrt(rr)*sp_*1.25,T);ws+=w;}m/=ws;float mk=mix(.80,.94,day);b=b*(1.-m.a*mk)+m.rgb*mk;}
 // the lamp itself, a long soft window close to the rim, brightest in its middle
 float x=q*10.,sd_=ax/max(q,1e-3),tt=smoothstep(.44,1.,sd_),hw=.44*tt*tt+.001,ac=clamp((x-(9.02-hw))/(2.*hw),0.,1.),lum=smoothstep(.45,1.,sd_)*mix(.45,1.,ac);
 b=mix(b,mix(mix(W,T*.6+.12,day),W,smoothstep(.05,.55,lum)),smoothstep(e*9.+.05,-e*9.-.03,abs(x-9.02)-hw)*smoothstep(.42,.62,sd_)*mix(.45,.98,smoothstep(0.,.7,lum)));
 return clamp(mix(b,mix(vec3(.50,.72,.48),vec3(.012,.035,.018),day),smoothstep(9.45,9.95,x)*mix(.6,.85,day)),0.,1.);}
// the last step of the logo on a light ground: its bright greens are a little less bright, so the arch does not glare on
// white. Lightness is lowered in OKLCH: the hue stays, and so do the white lines, the bead and the pale light on the ground
vec3 dec(vec3 c){return mix(c/12.92,pow((c+.055)/1.055,vec3(2.4)),step(.04045,c));}
vec3 enc(vec3 c){c=clamp(c,0.,1.);return mix(c*12.92,1.055*pow(c,vec3(1./2.4))-.055,step(.0031308,c));}
vec3 toRgb(float L,vec2 k){vec3 v=vec3(L)+k.x*vec3(.3963377774,-.1055613458,-.0894841775)+k.y*vec3(.2158037573,-.0638541728,-1.291485548);v*=v*v;
 return vec3(dot(v,vec3(4.0767416621,-3.3077115913,.2309699292)),dot(v,vec3(-1.2684380046,2.6097574011,-.3413193965)),dot(v,vec3(-.0041960863,-.7034186147,1.707614701)));}
vec3 calm(vec3 c){if(max(c.r,max(c.g,c.b))-min(c.r,min(c.g,c.b))<.08)return c;vec3 l=dec(c);
 vec3 v=pow(vec3(dot(l,vec3(.4122214708,.5363325363,.0514459929)),dot(l,vec3(.2119034982,.6806995451,.1073969566)),dot(l,vec3(.0883024619,.2817188376,.6299787005))),vec3(1./3.));
 float L=dot(v,vec3(.2104542553,.793617785,-.0040720468));vec2 k=vec2(dot(v,vec3(1.9779984951,-2.428592205,.4505937099)),dot(v,vec3(.0259040371,.7827717662,-.808675766)));
 float w=smoothstep(.06,.16,length(k))*smoothstep(.60,.86,L);if(w<=0.)return c;L-=.05*w;
 // a green too strong for sRGB at the new lightness gives up just enough colour to fit
 vec3 o=toRgb(L,k);for(int i=1;i<50;i++){if(min(o.r,min(o.g,o.b))>=-.0005&&max(o.r,max(o.g,o.b))<=1.0005)break;o=toRgb(L,k*(1.-.01*float(i)));}
 return enc(o);}
void main(){vec3 sumc=vec3(0.);float suma=0.;vec2 pxl=box.zw/res;
 for(int S0=0;S0<4;S0++){vec2 jit=S0==0?vec2(-.125,-.375):S0==1?vec2(.375,-.125):S0==2?vec2(.125,.375):vec2(-.375,.125);
 vec2 p=box.xy+(vec2(gl_FragCoord.x,res.y-gl_FragCoord.y)+jit)*pxl;float px=pxl.x*.5;vec3 o=vec3(0.);float al=0.;float s;vec2 n;vec3 T=tint;
 // on light grounds: pale green light that went through the arch, and the bead's neutral shadow
 {float d=arch(p-vec2(1.2,7.2),s,n)-10.;float thr=1.;if(kind>4.5)T=hue(s);else if(kind>3.5)thr=run(s);else if(kind>.5&&kind<1.5){float s1;vec2 n1;thr=.35*smoothstep(-1.,1.,arch(p,s1,n1)-10.);} // none shows through clear glass
  float sh=smoothstep(3.4,-7.5,d);sh*=sh;vec3 sc=kind>3.5?mix(T,vec3(1.),.45):mix(T,vec3(.66,.92,.56),.85);
  float fold=smoothstep(1.9,0.,abs(d+3.6)),A=sh*.50*day*thr;vec3 cc=mix(sc,kind>3.5?mix(T,vec3(1.),.75):vec3(.90,1.,.72),fold*.75);if(kind>.5&&kind<1.5)cc=vec3(.62,.70,.68);o=cc*A;al=A;T=tint;
  vec2 w=(p-vec2(65.1,81.2))/vec2(11.2,11.2);float b=length(w),bs=smoothstep(1.16,.55,b);bs*=bs*.26*day*(1.-eyes);if(kind>.5&&kind<1.5)bs*=.3;o=o*(1.-bs)+vec3(.20,.23,.20)*bs;al+=bs*(1.-al);}
 float d=arch(p,s,n)-10.,cov=smoothstep(px,-px,d);
 if(cov>0.){vec3 g=glass(p,min(d,-.02),n,T,1.);float lamp=max(abs(s-.36*L)-9.,0.);g+=(vec3(1.)-clamp(g,0.,1.))*exp(-lamp*lamp/190.)*vec3(.52,.50,.26);g*=mix(1.,.95,deep());
  vec4 c=vec4(clamp(g,0.,1.),1.);
  if(kind>4.5){g=clamp(glass(p,min(d,-.02),n,hue(s),1.),0.,1.);c.rgb=day<.5?hued(p,g):g;}
  else if(kind>3.5)c=lantern(p,min(d,-.02),n,s);
  else if(kind>1.5)c=vec4(clamp(glass10(p,min(d,-.02),n,T,0.),0.,1.),1.);else if(kind>.5)c=clear(p,min(d,-.02),n,mix(vec3(.50,.60,.58),vec3(.70,.79,.77),1.-day));else if(kind<.5||day<.5)c=vec4(mix(c.rgb,solid(p,c.rgb),deep()),1.);
  o=o*(1.-c.a*cov)+c.rgb*c.a*cov;al=al*(1.-c.a*cov)+c.a*cov;}
 // the bead; its coverage counts twice, which keeps the dark ground from greying the white one
 if(eyes<.5){vec2 v=(p-vec2(64.,76.))/11.;float cv=smoothstep(px/11.,-px/11.,length(v)-1.);
  if(cv>0.){vec3 c=onyx(v,kind>3.5&&kind<4.5?mix(tint,vec3(.75),.35):T,pxl.x/11.);float ca=(day<.5||kind>.5&&kind<1.5||kind>4.5?OA:1.)*cv;if(kind<.5||kind>1.5)ca=1.-(1.-ca)*(1.-ca);o=o*(1.-ca)+c*ca;al=al*(1.-ca)+ca;}}
 // the mascot: two white beads, each holding a small black one that looks where \`look\` points
 else for(int i=0;i<2;i++){ball=i==0?vec3(53.4,78.5,8.6):vec3(74.2,75.5,9.8);vec2 v=(p-ball.xy)/ball.z;float e=pxl.x/ball.z,q=length(v);
  float sh=smoothstep(1.16,.55,length(v-vec2(.10,.47)));sh*=sh*.22*day;o=o*(1.-sh)+vec3(.20,.23,.20)*sh;al+=sh*(1.-al);
  float cv=smoothstep(e*.5,-e*.5,q-1.);if(cv<=0.)continue;vec3 c=clearball(v,T,e);c=mix(vec3(.90,.95,.91),c,1.-(1.-OA)*(1.-OA));
  c=mix(c,vec3(.45,.60,.48),day*smoothstep(.86,1.,q)*.55);
  vec2 u=(v-look*.50)/.68;float m=smoothstep(e,-e,length(u)-1.);
  if(m>0.){float ax=dot(u,K),ql=length(u-K*.62)/1.62;vec3 k=mix(vec3(.012,.020,.015),T*vec3(.16,.42,.20),smoothstep(.25,-.95,ax)*.85)+T*vec3(.42,.72,.42)*pow(smoothstep(.70,.985,ql),2.)*.8;
   k=mix(k,vec3(.012,.035,.018),smoothstep(.93,.99,length(u))*.8);k=mix(k,vec3(.97,1.,.96),max(smoothstep(.31,.23,length(u-K*.50)),smoothstep(.13,.07,length(u+K*.42))*.75));c=mix(c,k,m);}
  o=o*(1.-cv)+c*cv;al=al*(1.-cv)+cv;}
 sumc+=clamp(o,0.,1.);suma+=clamp(al,0.,1.);}
 vec4 px4=vec4(sumc/4.,suma/4.);if(day>.5&&kind<.5&&eyes<.5&&px4.a>0.)px4.rgb=calm(clamp(px4.rgb/px4.a,0.,1.))*px4.a;
 gl_FragColor=px4;}`;
const VERTEX = "attribute vec2 a;void main(){gl_Position=vec4(a,0.,1.);}";
const KINDS = { mark: 0, clear: 1, white: 2, lit: 4, rainbow: 5, colour: 6 };
// The colour versions, beside the brand's green.
const COLOURS = {
  red: [1, 0.34, 0.33],
  yellow: [1, 0.78, 0.14],
  blue: [0.17, 0.43, 1],
  sky: [0.2, 0.75, 1],
  violet: [0.58, 0.37, 0.99],
};
const GREEN = [.50,.865,.20];

const stage = document.createElement("canvas");
const gl = stage.getContext("webgl", { premultipliedAlpha: true, preserveDrawingBuffer: true, antialias: false });
if (!gl) throw new Error("the mark needs WebGL");
const program = gl.createProgram();
for (const [type, source] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, FRAGMENT]]) {
  const shader = gl.createShader(type);
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(shader));
  gl.attachShader(program, shader);
}
gl.linkProgram(program);
if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program));
gl.useProgram(program);
gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
gl.enableVertexAttribArray(gl.getAttribLocation(program, "a"));
gl.vertexAttribPointer(gl.getAttribLocation(program, "a"), 2, gl.FLOAT, false, 0, 0);
const uniform = (name) => gl.getUniformLocation(program, name);

// `box` is the part of the 128-unit space the canvas shows (x, y, width, height); the default centres the
// arch in a 10:9 canvas.
function drawMark(canvas, { ground = "light", material = "mark", box = [-16, -10, 160, 144], at = 0.5, length = 0.3, color = GREEN, eyes = false, look = [-0.3, 0.1] } = {}) {
  const { width, height } = canvas;
  stage.width = Math.max(stage.width, width);
  stage.height = Math.max(stage.height, height);
  gl.viewport(0, 0, width, height);
  gl.uniform2f(uniform("res"), width, height);
  gl.uniform4f(uniform("box"), ...box);
  gl.uniform1f(uniform("day"), ground === "light" ? 1 : 0);
  gl.uniform1f(uniform("kind"), KINDS[material]);
  gl.uniform3f(uniform("tint"), ...GREEN);
  gl.uniform3f(uniform("color"), ...color);
  gl.uniform2f(uniform("lit"), at, length / 2);
  gl.uniform1f(uniform("eyes"), eyes ? 1 : 0);
  gl.uniform2f(uniform("look"), ...look);
  gl.drawArrays(gl.TRIANGLES, 0, 3);
  const context = canvas.getContext("2d");
  context.clearRect(0, 0, width, height);
  context.drawImage(stage, 0, stage.height - height, width, height, 0, 0, width, height);
}
