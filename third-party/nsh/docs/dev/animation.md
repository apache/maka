# Animation

- **Animation**: `createAnimatedValue()` → `timing` / `spring` / `decay` (return a Promise), `interpolate` (numbers, colors or
  `"deg"` / `"rad"` angles; `extrapolate` / `extrapolateLeft` / `extrapolateRight`: `clamp` (default) / `extend` / `identity`;
  `easing`), `add/sub/mul/div/mod`, `diffClamp(min, max, { snap })` (bounds numbers or nodes, read each evaluation). A snapping `diffClamp` settles at its nearer bound
  in 200 ms, easing out, when the scroll view whose scroll value it follows (through any nodes) comes to rest
  (`Graph::settle`), at `max` only once its input reached `max`; scrolling that view again ends the settling where it
  is, and a snapping `diffClamp` it reads, settling too, moves its input without ending it. A snapping dependent
  already at a bound holds there while its upstream nodes settle, then follows new scrolling from that baseline.
  Every platform calls it
  where it sends `onScrollEnd`, listened to or not: the desktops through `ScrollHost::settled`
  (`nsh-core`'s `scroll.rs`; macOS from its own `emit`), iOS in `scroll_event`, Android through `Native.scrollEnded`
  (`ScrollBox.settled`), the web through `nsh_scroll_ended` (`nsh.js` `scrollEvent`), the headless driver at its
  scroll steps' and drags' ends. `Easing` (React Native's: `linear`, `ease`, `quad`, `cubic`, `poly`,
  `sin`, `circle`, `exp`, `elastic`, `back`, `bounce`, `bezier`, `in` / `out` / `inOut`) is data decoded in Rust
  (`nsh_core::animation::Easing::Curve`), never a JS function: the curves, their parameters and defaults are one table
  (`nsh_core::js::animation`), which decodes them, declares their types (`animation::declarations`) and gives `nsh`'s `Easing` its curves (`animation::tables`). `Animated.timing` / `spring` / `decay` / `sequence` / `parallel` / `stagger` /
  `delay` / `loop` build a `Composite` tree that runs entirely natively (`AnimationOp::StartComposite`): each step starts at the exact end
  time of the previous one (no frame gaps), `stop()` / `reset()` (back to the values at start) / `start(cb)` report `{ finished }` once
  for the whole tree; leaf animations get internal ids (`LEAF_IDS`) that never reach JS. Stopping, setting, releasing, or
  starting another animation on a value also cancels any composite waiting to animate it before its leaf starts (queued
  before the first tick, in a delay, or in a trailing delay hold), while active leaves still end through `leaf_ends` so
  replacement drivers keep velocity. Leaf ends stay queued while `run_programs` holds the programs locally to advance them. Composites are released when JS
  lets go of them (their finalizers queue `ReleaseComposite`); a run goes on after that. A run does not keep its
  composite (or the values it animates) alive: `nsh-js` remembers live composites by key (`Animations::composites`),
  not in the run's promise, so an endless `Animated.loop` whose values its component released stops with them (a step on
  a released value ends the run unfinished, rather than counting as done, which made loops spin). Rust components build
  the same trees with `nsh_core::element::Animation` (composite keys odd, JS's even).
  `decay` takes `clamp: [min, max]` and `bounce`: at a bound it stops, or a new segment of the closed form starts from the
  bound at the exact time it got there with `-bounce` of its speed (frame-rate independent, several per frame if need be).
  Values have an offset (`setOffset` / `flattenOffset` / `extractOffset`, React Native's): they evaluate to value +
  offset; drivers, `set` and gestures move the value. JS reads a node back with `getValue()` (and `stop()`'s promise):
  `AnimationOp::Read` answers with a `Finished` carrying `value`, through the same path as animation ends (Rust
  components: `AnimatedValue::value()`, its request id odd, answered in `Core::animations_finished`).
  `Easing.sample`, `Animated.sampleSpring` / `sampleDecay` return the curves from `nsh_core::animation::sample_easing` /
  `sample_driver` (the drivers' own code, stepped like frames, at most `MAX_SAMPLES`), so drawn curves are what runs;
  Rust components call `element::sample_easing` / `sample_spring` / `sample_decay` / `sample_decay_within`.
  A driver's numbers are taken as given by the decoders and checked in `Running::new` (`driver.rs` `sanitized`): what
  cannot move a value (stiffness or mass not above 0, a damping or target that is not finite, a NaN or infinite
  duration) ends where it rests; negative damping is none (it oscillates, as an undamped spring does); a velocity that
  is not finite is 0; an easing whose numbers are not finite is linear; a NaN delay is none (an infinite one waits, as
  a sequence's `Delay` does); a NaN deceleration or bounce is 0, the clamps hold infinite ones; bounds that leave no
  finite place (both NaN, or both the same infinity) are none (one NaN bound is the other, as `min` / `max` give it).
  It warns once where an animation starts (`AnimationOp::Start`, `StartComposite`, `sample_driver`), not on each pass
  of a loop. Numbers that still overflow on the way do not reach the views: an easing's frame moves linearly, and
  otherwise the animation ends (a timing or spring at its target, a decay where it started). An overdamped spring is
  two decaying exponentials (`spring`), which do not overflow.
  Bindable: `opacity`, `backgroundColor`, `borderColor` (all sides), a text's `color` (the whole text: iOS and Android draw
  it into a layer and paint over it in the color, `SourceIn` / `SRC_IN`), `translate` / `rotate` / `scale` (`[x, y]` per axis) and the steps of a `transform` list (a motion's,
  `createMotion`: `{ opacity, transform }`), and where views stick: a sticky view's `top` /
  `left` and a list's `stickyHeaderOffset` (`StickyCell::offset`, `docs/dev/scrolling-and-lists.md`), and a registered native
  component's own props (`AnimationProp::ComponentSlot(slot)`, `docs/dev/embedding.md`: the component is handed the value,
  a number or an ARGB color, on the frames it changes). iOS shapes the decoration with a bound
  border color (and the layers for it even while it is transparent: `bound_style`), then sets the colors on those
  layers each frame; Android and web get them as properties, and a bound value shows over the view's own style
  motion (a transition's or keyframes' frames, a layout animation). Driven on the main thread by `CADisplayLink`,
  paused while nothing animates.
- **Deadlines** (frames draw, time ends): every driver is a function of the time elapsed, so what an animation's end
  does (its `{ finished }` to JS, a transition detaching a view, a screen transition settling and sending `Dismiss` /
  `Show`, a scroll's `onScrollEnd`) needs the right time, not frames. While frames stop (a minimized or occluded
  window, a locked screen, a hidden tab) the platforms must still get there. The core tells when the next end comes:
  `Animator::deadline(now)` (the graph's: a timing's end; an unbounded decay's rest in closed form; a spring or a
  bounded decay every `CHECK_SECONDS`; `now` for what has to be stepped to start; none for loops without an end,
  which only frames move), `transition::Live::deadline` (a view's transitions and finite keyframes),
  `navigation::Transitions::deadline` and `scroll::deadline` (a glide's or an eased move's end, a wheel's rest), each
  a millisecond past the end so the step there finds it ended. A backend keeps the earliest with one timer a little
  past it, which steps everything once if no frame ran since it came due, and does nothing while frames come: no
  second clock beside the display's, and no work for a hidden window whose animations only draw. The one exception is
  a test's app (`nsh test --target macos|windows`): it runs as on screen whatever covers its window (the test windows
  do not come to the front, a test machine's screen may be locked), so while it wants frames and the display gives
  none, it gets one a frame later, drawing included (JS frame requests, a list binding rows over frames).
- **First frame**: an animation counts from the first frame anyone sees. The change that starts it often mounts and
  lays out what it shows, which can hold the UI thread right after its first step; display frames step the graph with
  `Graph::tick_frame`, which then counts that animation (or composite) from about the next frame instead of skipping
  its beginning, once. Deadline steps use `Graph::tick` and keep real time. A view's transitions (`transition::Live`:
  layout, style, text color, appearing and disappearing) follow the same rule: display frames step them with
  `Live::step_frame` (iOS a text's color with `TextColor::step_frame`), deadlines with `Live::step`, since a deadline
  is the earliest end of any of the surface's transitions and would shift a longer one that has no frame. Keyframes
  count from their first step. GPUI and headless tests use the plain tick. `scrollValue` writes the scroll offset into an animated value in the same frame; `pan` lets drags drive animated values
  directly, and JS receives the velocity when the drag ends. Animated values referenced by a view's style (or `pan`, `scrollValue`, ...) are kept by its node
  (`nsh-js` `dom.rs`) and derived nodes hold their inputs, so bindings do not break when JS objects are collected. In
  Rust components `AnimatedValue` / `AnimatedNode` are `Copy` handles their owner keeps; the element's bindings, a
  drawing or a composite hold the node while bound (`docs/dev/components.md`, "Animated values").
- **Keyframes and motions** (`nsh_core::animation::motion`): data turned into `Composite` trees, so the graph runs
  them like any composite and no platform has code of its own for them. `keyframes(node, frames, KeyframeTiming)`
  resolves offsets as the Web Animations API does (first 0, last 1, the ones between spread evenly, out-of-order ones
  held), then makes one iteration a `Sequence` of `Timing` runs: a zero-duration jump to the first keyframe (from where
  the value is when there is no keyframe at 0), one run per segment with the easing of the keyframe it starts at (else
  the timing's, CSS `ease` by default: `Easing::EASE`), a `Delay` for a last offset below 1. A delay is a leading
  zero-duration jump to the first keyframe (when it sits at offset 0) and a `Delay`: CSS `animation-fill-mode:
  backwards`, so a delayed entrance (a staggered row) shows its first frame, not the view at rest. Backward iterations mirror
  the offsets and play each curve `Easing::reversed()`; iterations and `alternate` are `Loop`s of one or two passes. A zero-duration `Timing` ends on the frame it starts (`driver.rs`: once any delay has
  elapsed, `t_ms >= duration_ms` finishes immediately while positive durations evaluate
  `ease(easing, 0.0)` on their first active frame), so a keyframe's jump and the next segment start together. `Easing::Steps(count,
  StepPosition)` is CSS `steps()` (Easing Functions Level 2, without the before flag). `stagger_delay(index, count,
  StaggerFrom)` counts each item's intervals from the first, the last, the center (both middles of an even count at
  once) or an index; `Animated.stagger`'s `{ from }` and `Animation::stagger_from` use it. A `MotionSpec` is several
  `MotionChannel`s (opacity, then translations, rotations and scales, the order they bind in) through keyframes with
  one timing, its `composite` a `Parallel` (stop together) over the channels' nodes. With a `spring` (`MotionSpec::spring`,
  JS `spring: { stiffness, damping, mass }`), each channel is one `Driver::Spring` to where its keyframes end (one
  iteration, so `direction` still picks the end) with `velocity: None`, after a plain `Delay`: it starts from the
  value and velocity the interrupted motion left (`Graph::start` replaces that run from its last frame), where
  keyframes replay from their first; keyframes between, `duration`, easings and iterations are not used. `start_values` is where an
  entrance sets the values before its first frame (`createMotion`'s `initial` sets the others; `enter` wins on the
  channels it moves). `Motion::animation` / `motion.animation(..)` return the same tree as a composite, not started,
  so motions compose (`Animated.stagger(.., cards.map((m) => m.animation(..)))`); reduced motion is decided when it
  is made. `PRESETS` (the `presets!` table: name, `MotionKind`, one-line doc,
  timing, tracks) is `MotionPreset`, `motions` in JS (`js::animation::tables`), the `MotionName` declarations, and the
  docs' list; `presets_are_well_formed` checks each kind (enter ends at rest, exit starts at rest, attention does both,
  loops are endless) and the offsets. QuickJS sends `{ type: "keyframes", node, ... }` and `{ type: "motion", channels,
  motion, reduced }` composite specs that `nsh-js` `protocol.rs` decodes through `js::animation`
  (`keyframes_composite`, `motion_spec`: a preset's name, channels' keyframes, or WAAPI-style frames placed by index).
  QuickJS snapshots a motion's initial numbers at creation. A channel gets its native value on the first read or
  when a composite starts a track on it. Reading one transform scale step also makes its product. Binding the
  full `motion.style` reads all nine channels and both products, ready for any later `play` without rebinding.
  Reduced motion is decided in the faces (`createMotion`'s `play` reads the environment, Rust's `Motion::play` reads
  `reduce_motion()`; `ignoreReduceMotion` / `play_ignoring_reduce_motion` opt out): a reduced motion is a zero-duration
  `Timing` per channel to where it ends (`keyframe_ends`). `Animated`, `timing` and `keyframes` play as written.
- **Layout animation**: `LayoutAnimation.configureNext(config)` (or the `easeInEaseOut` / `linear` / `spring` presets) animates
  the next commit's frames, insertions and removals natively. The presets are `LayoutAnimation::EASE_IN_EASE_OUT` /
  `LINEAR` / `SPRING` in Rust (what Rust components pass to `animate_layout`), handed to `nsh`'s `LayoutAnimation` as data; the config's
  decoding and types come from the same module. That animates every frame of the commit, app-wide; a component that
  sizes one region (a reveal) scopes it with `ElementRef::animate_layout(transition)`, `Command::LayoutAnimation`
  sent to the region's node: only the frames its change moves animate (its subtree's, its ancestors' children, and
  the content of those that changed size). The platforms know nothing of the scope: before handing out the batch,
  the core leads each run of frames with the layout animation it takes, an empty one for the rest
  (`core/layout_scope.rs`), as the platforms animate a frame with the last `MountItem::LayoutAnimation` before it.
  Insertions and removals are not scoped (their animations are decided per batch on iOS, Android and the web).
  A list's rows under a turn's layout animation (`core/list_motion.rs`): the core's `ScrollBy` that keeps what shows
  in place (an inverted list's distance from the end, the visible rows) applies at once on the platforms, and a
  recycled cell's frame was another row's. So each list's commit leads a run of frames without animation (the rows
  that stay where they showed when the turn began, moved by what the core scrolled the list since; the cells placed
  for another row, with their content, at their new place) and, after the scroll, the turn's animation with the
  rows' new frames, which they slide to. The engine keeps frames of one view apart in different runs
  (`keep_last_sets`).
- **A physical layout spring** (`LayoutCurve::Spring(Spring)`, `LayoutTransition::spring`): gpui-base's spring,
  `Spring::new(response_ms)` (critically damped, the undamped period `response_ms`) or `Spring::from_stiffness(k)`
  (a mass of 1, as Material 3 Expressive gives its springs), shaped by `.damping_ratio(ζ)`. It is the same `Spring`
  the animation graph's spring driver takes (stiffness, a damping coefficient, mass); the constructors give the
  coefficient from a ratio. `Spring::progress` is the closed form (underdamped, critically damped, overdamped) from
  rest to the target, and `settle_ms` the time it stays within a thousandth of the target after (two for one that
  overshoots visibly; the default 170 / 26 / 1 settles in 701 ms): the curve times itself, so
  `LayoutTransition::run_ms` (what the platforms time the animation by) is `settle_ms` for it and the
  transition's `duration_ms` otherwise. The core's `transition.rs` (the desktops) and the web (a `linear()` easing of
  its samples) follow `progress`; Android runs its closed form (`Spring.java`, curve 6 of `Mounter.Transition`); iOS
  gives the physics to `UISpringTimingParameters` in a `UIViewPropertyAnimator`, which settles by its own threshold,
  a few milliseconds from `settle_ms`. JS names one by its physics: a `type: "spring"` phase with `stiffness`,
  `damping` (the coefficient) or `mass`, the others `Animated.spring`'s defaults (170, 26, 1), decodes to
  `LayoutTransition::spring` (`duration` and `springDamping` unused), in `configureNext` and `ViewRef.animateLayout`
  alike (`js/animation.rs`); without them `type: "spring"` is `LayoutCurve::FittedSpring { damping_ratio }`, a
  spring fitted to the given duration (React Native's `springDamping`).
- **A view that follows another** (`View::follow(target)`, `core/follow.rs`; `nsh/base`'s `Tabs` indicator): its frame
  along its parent's main axis is the target's, placed by the core after layout, with no layout of its own and no
  JS. Following another element runs its `follow_transition` as a layout animation of its own frame alone (a scope of
  the follower's node in `core/layout_scope.rs`, without its ancestors' children: what changes around it in that
  commit changes at once); the first placement and a layout that moves the target place it at once, in the same
  batch. The component decides the transition, `None` under reduced motion (`Tabs`:
  `LayoutTransition::spring(Spring::new(280.0).damping_ratio(0.85))`, settled in 362 ms). A follower hidden (`display: none`) forgets where it was, so
  shown again it is placed at once. A target that changes size in the commit that makes it the target is followed
  to its new frame, animated once; a resize sends no layout animation item. With no follower the pass returns at
  once and `set_frame` notes nothing (`nothing_follows_while_no_view_follows_an_element`).
- **Desktop backends** (Windows, GPUI, Linux, macOS): one platform-free copy of what they animate. `nsh_core::transition`
  holds a view's layout animation, style transition and keyframes (`Live`: curves, springs, interpolation of frames,
  colors, transforms, shadows and corner radii, timing), which each backend steps on its frame clock and applies to its
  own views; a text's color, which lives in its typeset runs rather than its style, transitions as a color the backend
  draws the whole text in over its runs (`Live::text_color`, `transition::recolor`: when the text is one color before
  and after), the way it draws an animated `color`, so no frame typesets the text again; `nsh_core::animation::Animator` holds the graph with its bindings to views, gestures and scroll views
  and hands each bound view its `AnimValues`.
- **Style transitions on a spring** (`Transition::spring`: `transitionTimingFunction: "spring(k, c, m)"`, the class
  `ease-spring-[k,c,m]`, `Styled::ease_spring`): the same `Spring` a layout spring takes, released at rest (but see
  the next item), lasting
  `Spring::settle_ms` (`Transition::run_ms`, which `transition::restyle` / `recolor`, the exit's
  `ElementRef::transition_time` and the platforms time by; `transitionDuration` is not used). The desktops step
  `Spring::progress` (`Curve::Physical`); iOS gives the physics to a `CASpringAnimation` per layer property (sublayer
  paths through `animate_geometry` too; implicit sublayer animations take a curve, `SPRING_CURVE`, without the
  overshoot); Android runs the closed form (`Spring.java`) over the settle time it is sent; the web a CSS `linear()` of its samples. Keyframes take no spring. A `cubic-bezier()` whose `y` leaves 0..1
  overshoots everywhere (nothing clamps `y`; colors and opacity clamp their values, as CSS does).
- **A spring that interrupts a spring** keeps the speed. On the desktops: `Timing::take_over` in `transition.rs`, for
  layout animations, style transitions, a text's color and a view removed while it appears. Each number goes on from
  the last frame at the speed it had there (`Mix` interpolates the numbers of a change in a fixed order, and notes
  their speeds when it is replaced), so a target set again changes nothing and one set back turns smoothly. A curve,
  or a spring with a delay, starts from rest. `transition/motion_tests.rs` films such motions and checks them frame by
  frame. Layout moves, style transitions and a text's color do so on Android and the web too, not a view removed
  while it appears. Android's `Tween.java` (`takeOver`; `TweenTest`) holds the numbers of a move or a transition for its
  `ValueAnimator`. The web's player goes on from the spring's damping ratio and frequency that `encode.rs` sends: a
  layout move gets keyframes with a speed per number (`springFrames`), a CSS transition, which follows one curve, an
  easing with one speed (`goOnSpringing`). That is exact while a change goes back and forth between two values; sent
  to a third one, its numbers go on at the speed they have along their new way together, or from rest when the values
  are of different kinds (a shadow and `none`). `web/spring-browser.test.mjs` checks both. On iOS, UIKit's layout
  springs add up, so an interrupted one keeps its speed by itself; the springs NSH gives a layer (style transitions,
  and what is drawn at a view's size in `Decor::apply_along`) replace each other, and take the speed over in
  `spring.rs` as `initialVelocity`: one number per property, as in a CSS transition.
- **Mobile backends**: style transitions are the platform's (Core Animation on iOS, `ValueAnimator`s in
  `Mounter.java` on Android), and a view's first style does not transition (the desktops' `transition::restyle` skips it,
  iOS waits for a view it has styled before, Android for one with a style to transition from). `Mounter.style` sets the
  new style before the animator starts, so a transition with a delay puts the whole old look back first
  (`tests/transition-delay/run.py`). A text's color follows the same rules as on the desktops and is drawn the same way,
  over the laid-out lines in an in-between color, as an animated `color` is: iOS steps a `transition::TextColor` per
  text (`transition::recolor` decides) on a display link that runs only while one moves (`interaction.rs`
  `TextColors`); on Android the `TEXT` item carries the text's one color (`uniform_color`) and `TextBox.recolor`
  runs a `ValueAnimator` on the view's transition (reduced motion: animators off, at once).
  Infinite style keyframes on Android views pause while the view, an ancestor, or its window is hidden, and
  resume from the held position when shown again. They pause out of sight too (the view's parent not shown or
  wholly off screen, as a scroll view clips it: `Mounter.inSight`) at the frame they reached, and play on from it
  before the frame they come into sight in (`Mounter.heldKeyframes`, the held looks' pre-draw listener): hwui draws a
  window frame for any view invalidated, seen or not. Finite keyframes keep their timing.
- **Web**: animated values run in Rust as elsewhere; layout animations, transitions, keyframes and screen transitions
  are Web Animations and CSS made to match the Linux backend (`web.md` "Animation"); a text's color is a CSS
  transition of its element's `color`, which its runs inherit.
- **Frame rate**: an animation may say the highest rate it needs, in Hz: `frameRate` in the options of `timing`,
  `spring`, `decay`, `Animated.*`, keyframes and motions (`Driver`'s `frame_rate`, `KeyframeTiming::frame_rate`, Rust's
  `Timing::frame_rate` / `Spring::frame_rate`), and `animationFrameRate` beside a keyframe `animation`'s other keys
  (`KeyframeAnimation::frame_rate`). Unset, it needs the screen's highest. `Graph::frame_rate` folds what runs (the
  highest rate; `None` as soon as one runs uncapped; a composite asks for the highest of its steps while it runs),
  `transition::Live::frame_rate` a view's keyframes while they run alone. Platforms that can lower their frame rate
  honor it while nothing else wants frames (macOS: `macos.md` "Frames"; iOS: the graph's display link and Core
  Animation's keyframes; Android: `Native.tick` skips intermediate `Choreographer` frames without touching views, and
  a style keyframe animation's `ValueAnimator` sets its view once a period of the animation clock, `Mounter.keyframes`;
  Windows: the [ticker](windows.md) skips intermediate `WM_NSH_TICK` messages for both kinds of animation);
  the others run at the screen's rate.

## Page transitions

A page comes and goes with its `animation`. `"default"` is the system's push and pop on iOS and Android and no motion
on the desktops (`navigation::screen_motion`) and in a browser's desktop idiom (`nsh.js` `screenMotion`); `"slide"`
slides there too. `"shared"` is a fade around the page's shared elements (heroes):
`core/shared.rs` pairs each one keyed in the commit that pushes the page on top with `shared_source` on the page
below, noted as leaving without leaving, and on the pop that source with the leaving hero of the page that showed,
as same-commit pairs (`pair_heroes`). Every pairing, and the iOS zoom source (`screen_config`), matches the key
within one layout root and one `sharedScope`: the nearest one around the view, or for a zoom, the page's. The
backends only fade the page.
A pop the platform makes itself (a back gesture or back button) cannot wait for JS, so the core sends each hero page's
pairs ahead, as `ScreenConfig::hero_links` (by the same rule as its own pop, sent again only when keys, scopes or the
stack change); the platform moves the heroes along its own transition and tells the engine before the page's
`Dismiss` (`EngineControl::heroes_returned`), and the core then moves nothing back when the app takes the page out.
On Android, `StackBox` flies them in a layer above both pages, on the same progress as the pages (the finger, then
the stack's own animation), and dismisses the page once they land. One animator moves a stack's pages at a time: a
pop during the page's push turns that push back from where it got, and the heroes fly from where they are.
On iOS, the navigation delegate's `willShow` flies them above both pages alongside UIKit's transition (the finger,
then UIKit's own curve), and the page's `Dismiss` follows once it completes.
The pages hear `onTransitionStart` / `onTransitionEnd` / `onGestureCancel` (payload `navigation::transition_payload`)
from the backend that runs the motion: `Nav::start` / `end` on the desktops, `moveScreens` on the web, `StackBox` on
Android, the navigation delegate's `willShow`, `didShow` and its coordinator on iOS; a change at once sends start and
end together.

## Shared moves and their content

`sharedResize` says how a shared element's content follows the moving frame. By default (`"layout"`,
`core/shared_layout.rs`) the core lays a copy of the content out at the size the move starts from, in the commit that
pairs it, and puts each view's frame at both ends in the same batch as the element's, under its layout animation: the
backends animate them as they animate any layout animation's frames, and nothing new is asked of them. Texts keep the
size of their end, and a scroll view moves whole (what it scrolls is not laid out again). The pair's corners go along
with a style transition, as `sharedBounds`' crossfade does. `"clip"` and `"scale"` keep the content at its end's layout:
the core sends `MountItem::FrameContent` before the frame it applies to, and each backend clips and scales the children
in step with the frame animation it already runs (the shared stepper `transition::Live` on the desktops), giving the view
its own `overflow` back when the move ends or another frame replaces it. The view's own paint (background, border,
corners, shadow) follows the frame unscaled.

A move interrupted on its way (the pair changes places again, or its end is made anew) goes on from where it shows. The
core has no animated values: it starts the new view where the old one was going, and puts a `MountItem::FrameFrom` at
the head of the batch, while the old view is still there. The platform keeps how far that one shows from where it goes
and how fast it moves, and adds both to the new view's start; the next frame then takes over as from an interrupted
move of its own (`transition::CarriedFrames` on the desktops, `Tween.carried` on Android, `op_ff` on the web; iOS
gives the new view what UIKit's additive animations of the old one's frame still have to run, `Carried` in `mount.rs`,
and starts a size at rest). `FrameCarry` turns the old view's numbers into the new one's: by the zoom each is in,
and for a view in the content by how far the old bounds' width or height is from its end. `core/tests/shared_motion.rs`
films it. Corners start from the old view's own, not from those it shows.

How a `sharedBounds` pair crossfades is decided in the core as well (`core/shared.rs`): which end fades, and where the
old view is drawn relative to the new one, so that two ends with opaque backgrounds never let the back show through
halfway. The backends only run the removal fade and style transitions the batch asks for.

A move lifts the element and the views it is in above their siblings (`zIndex`) until it settles. Moves that start
in one commit are ranked so that two crossing ones never leave one under the other's lifted container: the one
ending larger goes in front (equal ones in tree order), and one that starts inside another's view and moves on its
own goes in front of that one. A shared element moving inside another one that moves is carried by it and keeps its
place among its siblings. The hero links a page sends (`ScreenConfig::hero_links`) are listed in the same order.

Rust components end a pair as JS does: while a view on the page carries a shared element key, a released view
leaves the tree before what is in it is released (`release_expanded`), so the old end is noted with all it holds;
with no key, views are released as before. A region's run keeps the views of the same kind the last one made, except
across a `when`'s flip (or a `catch_error` going between its view and its fallback), which makes a view with a key
anew (as JS makes each branch), so a pair's two ends can be its two branches; a `dynamic`'s runs keep every view.

## Pointer-driven motion follows the pointer

What the pointer drives follows it in the same frame: a hover's cross line, dots and tooltip, a dragged thumb, a
scroll bar's thumb, a resize handle, a color area's knob, a dragged column, a dock's drag preview, a swiped toast or
sheet. The component sets it (`AnimatedValue::set`, a style, `pan_values`) from the event, never eases or springs it
toward the pointer: a position that trails the hand reads as dropped frames. Transitions and springs are for discrete
changes: a step of the keys (a plot's hover glides to the next row on `motion.pointer`), snapping to a row or a slot
as the pointer enters or leaves it, the app setting a value, a release (a swipe settles or flies off), entering and
exiting (the hover's fade), and data changes. "Follows the hand and still animates" is that split: a plot's cross
line snaps to the row under the pointer at once while its fade in and out animate. The app's transitions on a part
the component moves (`transition-all` on a scroll bar's thumb) must not reach the moving property: the component
moves a wrapper of its own (`scrollbar.rs`'s holder). Tests assert it: a pointer move starts no animation
(`nsh-base/tests/base/plot.rs`).

## Compared with gpui-base's motion

gpui-base (`gpui-kit/crates/base/src/motion.rs`, `motion/*.rs`, `docs/STYLING-AND-MOTION.md`) samples motion on the
frame in Rust for one retained element; NSH describes it once and the native graph plays it on the UI thread. What
maps to what:

| gpui-base | NSH |
|---|---|
| `transition()` / `Transition` (keyed target value, duration, delay, easing, reversal from the sampled value) | Style transitions (`transition*`, Tailwind `transition-*`), which start from what is on screen; `AnimatedValue::timing` for values |
| `spring()` / `Spring` (velocity kept across a target change) | `spring` (a new spring or decay without a velocity continues with the value's current velocity) |
| `Keyframes<T>` / `Keyframe` / `animate_keyframes` | `keyframes` (`AnimatedValue::keyframes`, `Animation::keyframes`, `Animated.keyframes`, motions' tracks) |
| `Discrete<T>` | A keyframe segment with `Easing::Steps(1, …)` (`JumpEnd` switches at the end of the segment, `JumpStart` at its start) |
| `Timing` (iterations, `PlaybackDirection`, `SignedDuration` delay) | `KeyframeTiming` (iterations or endless, the four directions, a delay). Negative delays (starting part-way) are not supported |
| `Easing`: CSS keywords, `cubic_bezier`, `steps` with every `StepPosition` | `Easing`: `Linear`, `EASE`, `EaseIn` / `EaseOut` / `EaseInOut`, `Bezier`, `Steps(count, StepPosition)`, plus React Native's curves |
| `Easing::linear_stops` (CSS `linear()` stops), `Easing::Custom` | Gap: no `linear()` stops yet. App functions as curves are out by design (easings are data evaluated natively) |
| `Sequence` | `Animated.sequence` / `Animation::sequence` (each step starts at the exact end of the one before) |
| `Stagger` / `StaggerOrigin` (first, last, center, index) | `Animated.stagger(ms, list, { from })` / `Animation::stagger_from`, `StaggerFrom` |
| `Presence` / `PresencePhase` (keeps content mounted while it exits) | `createMotion({ enter })` / `motion().entering(..)` for entrances, `await play(exit)` then removing the view for exits. Gap: no presence component that keeps a removed view mounted through its exit |
| `MotionReveal` (measured vertical reveal, clipped) | `nsh/base`'s `Collapsible` `reveal`: a clip view between zero and the content's height whose change is a layout animation of the frames it moves (`ElementRef::animate_layout`; a critically damped spring of `spring_control`'s time, or the app's `revealSpring`), the content kept until it has closed (`docs/dev/components.md` "Children, slots and rows"). Heights are not bindable to animated values, so a reveal is a layout animation, not a progress the app drives; no reveal element of its own yet |
| Reduced motion (transitions and springs snap) | Motions land at their end; the low-level `Animated` / `timing` / `keyframes` play as written and apps choose with `reduce_motion()` |
| `MotionTransform` (translation, scale, rotation, opacity bundle) | A `Motion`'s channels (opacity, translate X / Y, rotate, rotate X / Y, scale, scale X / Y), bound with `style={m.style}` / `bind_motion` |

Beyond gpui-base's: the graph runs on the UI thread with no app code per frame (a busy engine never drops a frame);
interpolation to numbers, colors and angles, arithmetic and `diffClamp`; `decay` with clamps and bounce; gestures
(`pan`, `pinch`, `rotation`) and scroll offsets (`scrollValue`) writing values directly; layout animations of a
commit's frames, insertions and removals; and a library of ready-made motions as data.

## Shaders

Apps draw generative fills (mesh gradients, noise, grain, plasma) with shader views: `<Shader source={wgsl}>`, a
WGSL `fn shade(uv: vec2f) -> vec4f` that the core checks with naga and the platforms render on the GPU (wgpu on the
native backends, WebGL 2 on the web) under the view's children. Animated values among its `uniforms` are value slots
bound as `AnimationProp::CanvasArg`, as a canvas drawing's are, so they move it with no JS per frame; a shader reading
`nsh.time` draws every frame while it is in sight. See [shaders.md](shaders.md).

Layered CSS gradients, `filter: blur()`, `maskImage` and `mixBlendMode` moved by motions and animated values, and
Canvas drawings bound to animated values, remain the tools for fills built from shapes.

Foreground blur transitions use the same style timing on macOS; see
[macos.md](macos.md#foreground-blur-transitions-on-macos) for the wrapper View
contract, layer implementation and validation limits.
