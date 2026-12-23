// The core domain of the API's test apps (docs/dev/compatibility.md):
// each case is a module of its own, shown alone when the script taps
// `id:case-<case>` (a one-point view over the corner, out of the layout);
// the steps after it are that case's.
import { type JSX, View, mount, signal } from "nsh";
import { Window } from "nsh/desktop";
import Context from "./context";
import CoreAnimated from "./core-animated";
import CoreCanvas from "./core-canvas";
import CoreElements from "./core-elements";
import CoreErrorBoundary from "./core-error-boundary";
import CoreFrameRate from "./core-frame-rate";
import CoreList from "./core-list";
import CoreListAnchor from "./core-list-anchor";
import CoreListInitialEnd from "./core-list-initial-end";
import CoreListPosition from "./core-list-position";
import CoreMotion from "./core-motion";
import CoreOffscreenCanvas from "./core-offscreen-canvas";
import CoreOverlay from "./core-overlay";
import CorePrimitives from "./core-primitives";
import CoreReactive from "./core-reactive";
import CoreClearSelection from "./core-clear-selection";
import CoreSelectAll from "./core-select-all";
import CoreRef from "./core-ref";
import CoreLoading from "./core-loading";
import CoreResource from "./core-resource";
import CoreReveal from "./core-reveal";
import CoreSharedResize from "./core-shared-resize";
import CoreGpuView from "./core-gpu-view";
import CoreShader from "./core-shader";
import CoreShaderEffects from "./core-shader-effects";
import CoreTemplates from "./core-templates";
import AssetImports from "./asset-imports";
import ModuleUrl from "./module-url";
import WebLoad from "./web-load";
import WebEvaluate from "./web-evaluate";
import WebAvailable from "./web-available";
import ShadersAvailable from "./shaders-available";
import Steps from "./steps";

const cases: Record<string, () => JSX.Element> = {
  "asset-imports": AssetImports,
  "context": Context,
  "core-animated": CoreAnimated,
  "core-canvas": CoreCanvas,
  "core-elements": CoreElements,
  "core-error-boundary": CoreErrorBoundary,
  "core-frame-rate": CoreFrameRate,
  "core-list": CoreList,
  "core-list-anchor": CoreListAnchor,
  "core-list-position": CoreListPosition,
  "core-list-initial-end": CoreListInitialEnd,
  "core-motion": CoreMotion,
  "core-offscreen-canvas": CoreOffscreenCanvas,
  "core-overlay": CoreOverlay,
  "core-primitives": CorePrimitives,
  "core-reactive": CoreReactive,
  "core-clear-selection": CoreClearSelection,
  "core-select-all": CoreSelectAll,
  "core-ref": CoreRef,
  "core-loading": CoreLoading,
  "core-resource": CoreResource,
  "core-reveal": CoreReveal,
  "core-shared-resize": CoreSharedResize,
  "core-gpu-view": CoreGpuView,
  "core-shader": CoreShader,
  "core-shader-effects": CoreShaderEffects,
  "core-templates": CoreTemplates,
  "module-url": ModuleUrl,
  "steps": Steps,
  "web-load": WebLoad,
  "web-evaluate": WebEvaluate,
  "web-available": WebAvailable,
  "shaders-available": ShadersAvailable,
};
const shown = signal("");

mount(() => <Window id="main">{() => (
  <>
    {() => {
      const Case = cases[shown()];
      return Case ? <Case /> : null;
    }}
    <View style={{ position: "absolute", left: 0, top: 0, flexDirection: "row" }}>
      {Object.keys(cases).map(name => (
        <View testID={`case-${name}`} style={{ width: 1, height: 1 }} onPress={() => shown.set(name)} />
      ))}
    </View>
  </>
)}</Window>);
