// The base domain of the API's test apps (docs/dev/compatibility.md):
// each case is a module of its own, shown alone when the script taps
// `id:case-<case>` (a one-point view over the corner, out of the layout);
// the steps after it are that case's.
import { type JSX, View, mount, signal } from "nsh";
import { Window } from "nsh/desktop";
import BaseStatusBar from "./base-status-bar";
import BaseAccordion from "./base-accordion";
import BaseAlertDialog from "./base-alert-dialog";
import BaseAvatar from "./base-avatar";
import BaseButton from "./base-button";
import BaseCarousel from "./base-carousel";
import BaseCheckbox from "./base-checkbox";
import BaseCollapsible from "./base-collapsible";
import BaseColorPicker from "./base-color-picker";
import BaseCollapsibleReveal from "./base-collapsible-reveal";
import BaseDialog from "./base-dialog";
import BaseDialogBackdrop from "./base-dialog-backdrop";
import BaseDataTable from "./base-data-table";
import BaseDataTableActivate from "./base-data-table-activate";
import BaseDataTableScroll from "./base-data-table-scroll";
import BaseDataTableFitGrow from "./base-data-table-fit-grow";
import BaseDataTableRender from "./base-data-table-render";
import BaseDiff from "./base-diff";
import BaseDock from "./base-dock";
import BaseDockTabScroll from "./base-dock-tab-scroll";
import BaseDockRenderHandle from "./base-dock-render-handle";
import BaseDockToolbar from "./base-dock-toolbar";
import BaseSplitView from "./base-split-view";
import BaseEditor from "./base-editor";
import BaseEditorFonts from "./base-editor-fonts";
import BaseEditorBlocks from "./base-editor-blocks";
import BaseEditorPaste from "./base-editor-paste";
import BaseEditorViewState from "./base-editor-view-state";
import BaseEditorProps from "./base-editor-props";
import BaseEditorOffset from "./base-editor-offset";
import BaseEditorEdits from "./base-editor-edits";
import BaseHoverCard from "./base-hover-card";
import BaseHostAccessibility from "./base-host-accessibility";
import BaseHostProps from "./base-host-props";
import BaseLink from "./base-link";
import BaseNavPage from "./base-nav-page";
import BaseNavTransition from "./base-nav-transition";
import BaseNavSharedScope from "./base-nav-shared-scope";
import BaseNavHeaderItems from "./base-nav-header-items";
import BaseNavStack from "./base-nav-stack";
import BaseNavStackChange from "./base-nav-stack-change";
import BaseNumberInput from "./base-number-input";
import BaseOtpInput from "./base-otp-input";
import BaseShortcutInput from "./base-shortcut-input";
import BasePagination from "./base-pagination";
import BasePopups from "./base-popups";
import BaseMenuChecked from "./base-menu-checked";
import BaseMenuButton from "./base-menu-button";
import BasePlot from "./base-plot";
import BaseProgress from "./base-progress";
import BaseTerminal from "./base-terminal";
import BaseTable from "./base-table";
import BaseRadio from "./base-radio";
import BaseResizable from "./base-resizable";
import BaseRichEditorContentSize from "./base-rich-editor-content-size";
import BaseRichEditorScroll from "./base-rich-editor-scroll";
import BaseRichEditorExtensions from "./base-rich-editor-extensions";
import BaseRichEditorSearch from "./base-rich-editor-search";
import BaseRichEditorAccessory from "./base-rich-editor-accessory";
import BaseRichEditorComposition from "./base-rich-editor-composition";
import BaseRichEditorCorrections from "./base-rich-editor-corrections";
import BaseRichEditorDetails from "./base-rich-editor-details";
import BaseRichEditorKit from "./base-rich-editor-kit";
import BaseRichEditorPasteHooks from "./base-rich-editor-paste-hooks";
import BaseRichEditorReadonlyInput from "./base-rich-editor-readonly-input";
import BaseRichEditorDecorationView from "./base-rich-editor-decoration-view";
import BaseRichEditorNodeView from "./base-rich-editor-node-view";
import BaseRichEditorSession from "./base-rich-editor-session";
import BaseRichEditorTables from "./base-rich-editor-tables";
import BaseRichEditorTaskCheckmark from "./base-rich-editor-task-checkmark";
import BaseRichEditorTableFullWidth from "./base-rich-editor-table-full-width";
import BaseRichEditorView from "./base-rich-editor-view";
import BaseSafeAreaKeyboard from "./base-safe-area-keyboard";
import BaseCombobox from "./base-combobox";
import BaseComboboxParts from "./base-combobox-parts";
import BaseCalendar from "./base-calendar";
import BaseCalendarParts from "./base-calendar-parts";
import BasePlotPaint from "./base-plot-paint";
import BaseDataTableProps from "./base-data-table-props";
import BaseDataTableRows from "./base-data-table-rows";
import BaseTerminalOptions from "./base-terminal-options";
import BaseTerminalProps from "./base-terminal-props";
import BaseDiffProps from "./base-diff-props";
import BaseDiffDecorations from "./base-diff-decorations";
import BaseDiffVisibleRange from "./base-diff-visible-range";
import BaseDiffReveal from "./base-diff-reveal";
import BaseCommand from "./base-command";
import BaseCommandParts from "./base-command-parts";
import BaseDatePicker from "./base-date-picker";
import BaseTimeFieldParts from "./base-time-field-parts";
import BaseCalendarYears from "./base-calendar-years";
import BaseCalendarDefaultMonth from "./base-calendar-default-month";
import BaseDatePickerParts from "./base-date-picker-parts";
import BaseEmojiPicker from "./base-emoji-picker";
import BaseEmojiPickerParts from "./base-emoji-picker-parts";
import BaseScrollbar from "./base-scrollbar";
import BaseSelect from "./base-select";
import BaseSelectableView from "./base-selectable-view";
import BaseSlider from "./base-slider";
import BaseSwitch from "./base-switch";
import BaseTabs from "./base-tabs";
import BaseTabsOrientation from "./base-tabs-orientation";
import BaseTextView from "./base-text-view";
import BaseTimeField from "./base-time-field";
import BaseToast from "./base-toast";
import BaseTextViewSearch from "./base-text-view-search";
import BaseToggle from "./base-toggle";
import BaseTitleBar from "./base-title-bar";
import BaseToolbar from "./base-toolbar";
import BaseTree from "./base-tree";
import BaseTreeItemPress from "./base-tree-item-press";
import BaseTreeSlots from "./base-tree-slots";
import BaseToken from "./base-token";
import BaseSetTheme from "./base-set-theme";
import BaseTokenSteps from "./base-token-steps";
import BaseTokenLineHeights from "./base-token-line-heights";
import BaseTransitionShader from "./base-transition-shader";
import BaseFieldDescribedBy from "./base-field-described-by";
import BaseMenuPresentation from "./base-menu-presentation";
import BaseMenuHeader from "./base-menu-header";
import BaseDropdownPresentation from "./base-dropdown-presentation";
import BaseDropdownHeader from "./base-dropdown-header";

const cases: Record<string, () => JSX.Element> = {
  "base-status-bar": BaseStatusBar,
  "base-accordion": BaseAccordion,
  "base-alert-dialog": BaseAlertDialog,
  "base-avatar": BaseAvatar,
  "base-button": BaseButton,
  "base-carousel": BaseCarousel,
  "base-dialog": BaseDialog,
  "base-dialog-backdrop": BaseDialogBackdrop,
  "base-data-table": BaseDataTable,
  "base-data-table-activate": BaseDataTableActivate,
  "base-data-table-scroll": BaseDataTableScroll,
  "base-data-table-fit-grow": BaseDataTableFitGrow,
  "base-data-table-render": BaseDataTableRender,
  "base-diff": BaseDiff,
  "base-dock": BaseDock,
  "base-dock-tab-scroll": BaseDockTabScroll,
  "base-dock-render-handle": BaseDockRenderHandle,
  "base-dock-toolbar": BaseDockToolbar,
  "base-split-view": BaseSplitView,
  "base-editor": BaseEditor,
  "base-editor-fonts": BaseEditorFonts,
  "base-editor-blocks": BaseEditorBlocks,
  "base-editor-paste": BaseEditorPaste,
  "base-editor-view-state": BaseEditorViewState,
  "base-editor-props": BaseEditorProps,
  "base-editor-offset": BaseEditorOffset,
  "base-editor-edits": BaseEditorEdits,
  "base-hover-card": BaseHoverCard,
  "base-host-accessibility": BaseHostAccessibility,
  "base-host-props": BaseHostProps,
  "base-link": BaseLink,
  "base-nav-page": BaseNavPage,
  "base-nav-transition": BaseNavTransition,
  "base-nav-shared-scope": BaseNavSharedScope,
  "base-nav-header-items": BaseNavHeaderItems,
  "base-nav-stack": BaseNavStack,
  "base-nav-stack-change": BaseNavStackChange,
  "base-number-input": BaseNumberInput,
  "base-otp-input": BaseOtpInput,
  "base-shortcut-input": BaseShortcutInput,
  "base-pagination": BasePagination,
  "base-popups": BasePopups,
  "base-menu-checked": BaseMenuChecked,
  "base-menu-button": BaseMenuButton,
  "base-safe-area-keyboard": BaseSafeAreaKeyboard,
  "base-text-view": BaseTextView,
  "base-selectable-view": BaseSelectableView,
  "base-switch": BaseSwitch,
  "base-checkbox": BaseCheckbox,
  "base-radio": BaseRadio,
  "base-resizable": BaseResizable,
  "base-rich-editor-content-size": BaseRichEditorContentSize,
  "base-rich-editor-scroll": BaseRichEditorScroll,
  "base-rich-editor-extensions": BaseRichEditorExtensions,
  "base-rich-editor-search": BaseRichEditorSearch,
  "base-rich-editor-composition": BaseRichEditorComposition,
  "base-rich-editor-accessory": BaseRichEditorAccessory,
  "base-rich-editor-corrections": BaseRichEditorCorrections,
  "base-rich-editor-details": BaseRichEditorDetails,
  "base-rich-editor-kit": BaseRichEditorKit,
  "base-rich-editor-paste-hooks": BaseRichEditorPasteHooks,
  "base-rich-editor-readonly-input": BaseRichEditorReadonlyInput,
  "base-rich-editor-decoration-view": BaseRichEditorDecorationView,
  "base-rich-editor-node-view": BaseRichEditorNodeView,
  "base-rich-editor-session": BaseRichEditorSession,
  "base-rich-editor-view": BaseRichEditorView,
  "base-rich-editor-tables": BaseRichEditorTables,
  "base-rich-editor-task-checkmark": BaseRichEditorTaskCheckmark,
  "base-rich-editor-table-full-width": BaseRichEditorTableFullWidth,
  "base-tabs": BaseTabs,
  "base-tabs-orientation": BaseTabsOrientation,
  "base-text-view-search": BaseTextViewSearch,
  "base-toggle": BaseToggle,
  "base-title-bar": BaseTitleBar,
  "base-toolbar": BaseToolbar,
  "base-tree": BaseTree,
  "base-tree-item-press": BaseTreeItemPress,
  "base-tree-slots": BaseTreeSlots,
  "base-collapsible": BaseCollapsible,
  "base-color-picker": BaseColorPicker,
  "base-collapsible-reveal": BaseCollapsibleReveal,
  "base-plot": BasePlot,
  "base-progress": BaseProgress,
  "base-terminal": BaseTerminal,
  "base-combobox": BaseCombobox,
  "base-combobox-parts": BaseComboboxParts,
  "base-calendar": BaseCalendar,
  "base-calendar-parts": BaseCalendarParts,
  "base-plot-paint": BasePlotPaint,
  "base-data-table-props": BaseDataTableProps,
  "base-data-table-rows": BaseDataTableRows,
  "base-terminal-options": BaseTerminalOptions,
  "base-terminal-props": BaseTerminalProps,
  "base-diff-props": BaseDiffProps,
  "base-diff-decorations": BaseDiffDecorations,
  "base-diff-visible-range": BaseDiffVisibleRange,
  "base-diff-reveal": BaseDiffReveal,
  "base-command": BaseCommand,
  "base-command-parts": BaseCommandParts,
  "base-date-picker": BaseDatePicker,
  "base-time-field-parts": BaseTimeFieldParts,
  "base-calendar-years": BaseCalendarYears,
  "base-calendar-default-month": BaseCalendarDefaultMonth,
  "base-date-picker-parts": BaseDatePickerParts,
  "base-emoji-picker": BaseEmojiPicker,
  "base-emoji-picker-parts": BaseEmojiPickerParts,
  "base-scrollbar": BaseScrollbar,
  "base-select": BaseSelect,
  "base-slider": BaseSlider,
  "base-table": BaseTable,
  "base-time-field": BaseTimeField,
  "base-toast": BaseToast,
  "base-token": BaseToken,
  "base-set-theme": BaseSetTheme,
  "base-token-steps": BaseTokenSteps,
  "base-token-line-heights": BaseTokenLineHeights,
  "base-transition-shader": BaseTransitionShader,
  "base-field-described-by": BaseFieldDescribedBy,
  "base-menu-presentation": BaseMenuPresentation,
  "base-menu-header": BaseMenuHeader,
  "base-dropdown-presentation": BaseDropdownPresentation,
  "base-dropdown-header": BaseDropdownHeader,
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
