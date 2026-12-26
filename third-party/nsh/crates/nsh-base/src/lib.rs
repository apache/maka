//! `nsh/base`: the behavior and infrastructure foundation of NSH apps' UI,
//! written in Rust, with no look of its own (as `gpui-base` is GPUI Kit's):
//! controls (`Button`, a link (`Link`), `Checkbox`, avatars (`Avatar`, `AvatarGroup`), a carousel (`Carousel` and its parts), a color picker: `ColorPicker` and its parts, `NumberInput`, `Radio` in a
//! `RadioGroup`, `Slider`, `Switch`, `Toggle` in a `ToggleGroup`, a bar of them and of buttons and links (`Toolbar`, `ToolbarGroup`, `ToolbarSeparator`), a scroll bar of the app's own look (`Scrollbar`), `Tab` in `Tabs`, `Select`, `Combobox`, a command palette (`Command`), an emoji picker (`EmojiPicker`), a one-time code: `OtpInput`), the pages of a set (`Pagination`), items that hold items (`Tree`), a progress bar (`Progress`), disclosure (`Collapsible`, `Accordion` and its parts),
//! the parts of charts (`plot`: `nsh/base/plot`), navigation (stacks and pages, and columns of stacks: `SplitView`), dialogs, popups on the core's overlays
//! (`Popover`, `HoverCard`, `Menu`, `ContextMenu`, `Tooltip`, `Sheet`), a code editor
//! (`Editor`), the changes between two texts (`DiffView`), tables over any number of rows and columns (`DataTable`) and static tables
//! with a table's semantics (`Table` and its parts), toasts (`Toast`,
//! `ToastStack`, `ToastManager`), text input (`Input`), the system's
//! dialogs, and the theme's semantic
//! tokens (`Theme`, as `gpui-base`'s).
//!
//! What it renders lays out or tells the platform, never styles: the look
//! of an app is the app's, drawn with nsh's primitives or the components of
//! its own crate. Its JS face (the `nsh/base` export and its TypeScript
//! declarations) is generated from the components' props and events and the
//! modules' functions. Every host serves it.

mod accordion;
mod alert_dialog;
mod autoscroll;
mod avatar;
mod button;
mod calendar;
mod carousel;
mod checkbox;
mod collapsible;
mod color_picker;
mod combobox;
mod command;
pub mod data_table;
mod date_picker;
#[cfg(feature = "editor")]
mod diff;
pub mod dock;
#[cfg(feature = "editor")]
pub mod editor;
#[cfg(feature = "emoji-picker")]
mod emoji_picker;
mod fold;
mod hover_card;
mod keys;
mod link;
mod link_hint;
mod listbox;
mod mdast_parse;
mod mdast_tree;
mod menu;
mod menu_button;
mod navigation;
mod number_input;
mod numeric;
mod otp_input;
mod pagination;
#[cfg(feature = "plot")]
pub mod plot;
mod popover;
mod popup;
mod presence;
mod progress;
mod radio;
mod resizable;
#[cfg(feature = "rich-editor")]
pub mod rich_editor;
mod roving;
mod scrollbar;
mod select;
mod sheet;
mod shortcut_input;
#[cfg(any(feature = "editor", feature = "rich-editor"))]
mod sink_text;
mod slider;
mod sort;
mod split_view;
mod status_line;
mod switch;
mod syntax;
mod table;
mod tabs;
#[cfg(feature = "term")]
mod term;
pub mod terminal;
pub mod text_view;
#[cfg(not(target_arch = "wasm32"))]
mod updater_prompt;

/// `EmojiPicker`'s emoji (`emoji_picker/emoji.tsv`): the native runtimes
/// embed them; `nsh` publishes them next to a web runtime, which fetches
/// them for its first picker.
#[cfg(all(feature = "emoji-picker", not(target_arch = "wasm32")))]
#[doc(hidden)]
pub use crate::emoji_picker::EMOJI_DATA;

/// The KaTeX fonts `TextView` draws formulas with, in one file,
/// zstd-compressed (about 230 kB of 500 kB; license in
/// `fonts/katex.LICENSE.txt`). The native runtimes embed them; `nsh` publishes
/// them next to a web runtime, which fetches them for its first formula.
#[cfg(all(feature = "math", not(target_arch = "wasm32")))]
#[doc(hidden)]
pub const MATH_FONTS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/katex.pack.zst"));
mod menu_bar;
mod theme;
mod time_field;
mod title_bar;
mod toast;
mod toggle;
mod toolbar;
mod tooltip;
mod tree;
mod window;

use std::sync::Arc;

use nsh_core::element::{ComponentSpec, Registry};
/// `Input`, the native text input (UITextField / UITextView, EditText):
/// TSX's `Input` of `nsh/base`, a host element the core makes.
pub use nsh_core::element::{Input, input};

#[cfg(feature = "emoji-picker")]
pub use crate::emoji_picker::{
    EmojiAnnotation, EmojiEntry, EmojiGroup, EmojiGroupId, EmojiGroupLabels, EmojiPicker,
    EmojiPickerApi, EmojiPickerElement, EmojiPickerEvent, EmojiPickerProps, EmojiSkinTone,
    emoji_picker,
};
#[cfg(feature = "term")]
pub use crate::term::{
    Terminal, TerminalAnsi, TerminalApi, TerminalColor, TerminalCursor, TerminalElement,
    TerminalEmulator, TerminalEmulatorEvent, TerminalEmulatorFactory, TerminalEvent, TerminalLine,
    TerminalModes, TerminalPalette, TerminalProps, TerminalRun, TerminalSize, TerminalStyle,
    VtEmulator, terminal,
};
pub use crate::{
    accordion::{
        Accordion, AccordionElement, AccordionEvent, AccordionHeader, AccordionHeaderElement,
        AccordionHeaderProps, AccordionItem, AccordionItemElement, AccordionItemProps,
        AccordionPanel, AccordionPanelElement, AccordionPanelProps, AccordionProps,
        AccordionTrigger, AccordionTriggerElement, AccordionTriggerProps, accordion,
        accordion_header, accordion_item, accordion_panel, accordion_trigger,
    },
    alert_dialog::{
        AlertDialog, AlertDialogAction, AlertDialogAnswer, AlertDialogInput, AlertDialogOptions,
        AlertDialogPresentation, AlertDialogResult, AlertDialogRole, alert_dialog,
    },
    avatar::{
        Avatar, AvatarElement, AvatarEvent, AvatarGroup, AvatarGroupElement, AvatarGroupProps,
        AvatarProps, AvatarStatus, avatar, avatar_group,
    },
    button::{Button, ButtonElement, ButtonEvent, ButtonProps, button},
    calendar::{
        Calendar, CalendarElement, CalendarEntry, CalendarEvent, CalendarItemKind, CalendarMonth,
        CalendarProps, CalendarValue, Date, Matcher, YearRange, calendar,
    },
    carousel::{
        Carousel, CarouselContent, CarouselContentElement, CarouselContentProps,
        CarouselControlProps, CarouselElement, CarouselEvent, CarouselItem, CarouselItemElement,
        CarouselItemProps, CarouselNext, CarouselNextElement, CarouselPagination,
        CarouselPaginationElement, CarouselPaginationItem, CarouselPaginationItemElement,
        CarouselPaginationItemProps, CarouselPaginationProps, CarouselPrevious,
        CarouselPreviousElement, CarouselProps, carousel, carousel_content, carousel_item,
        carousel_next, carousel_pagination, carousel_pagination_item, carousel_previous,
    },
    checkbox::{Checkbox, CheckboxElement, CheckboxEvent, CheckboxProps, checkbox},
    collapsible::{Collapsible, CollapsibleElement, CollapsibleProps, collapsible},
    color_picker::{
        ColorArea, ColorAreaElement, ColorAreaProps, ColorChannel, ColorEyeDropper,
        ColorEyeDropperElement, ColorEyeDropperEvent, ColorEyeDropperProps, ColorField,
        ColorFieldElement, ColorFieldProps, ColorFormat, ColorPicker, ColorPickerElement,
        ColorPickerEvent, ColorPickerProps, ColorSlider, ColorSliderElement, ColorSliderProps,
        ColorSpace, ColorSwatch, ColorSwatchElement, ColorSwatchEvent, ColorSwatchProps,
        color_area, color_eye_dropper, color_field, color_picker, color_slider, color_swatch,
    },
    combobox::{Combobox, ComboboxApi, ComboboxElement, ComboboxEvent, ComboboxProps, combobox},
    command::{
        Command, CommandApi, CommandElement, CommandEntry, CommandEvent, CommandGroup, CommandItem,
        CommandProps, command,
    },
    data_table::{
        DataTable, DataTableAlign, DataTableApi, DataTableCell, DataTableCellClass,
        DataTableCellPosition, DataTableCellRange, DataTableClasses, DataTableColumn,
        DataTableColumnGroup, DataTableColumnMove, DataTableColumnPress, DataTableContextMenu,
        DataTableDump, DataTableElement, DataTableEvent, DataTableHeaderCell, DataTablePart,
        DataTablePress, DataTableProps, DataTableRange, DataTableRows, DataTableSelection,
        DataTableSort, DataTableSortDirection, DataTableStyles, DataTableTarget, data_table,
    },
    date_picker::{
        DatePicker, DatePickerElement, DatePickerEvent, DatePickerProps, DatePickerValue,
        DateRangePreset, DateTime, PickedDate, date_picker,
    },
    dock::{DockArea, DockAreaElement, DockAreaEvent, DockAreaProps, dock_area},
    hover_card::{HoverCard, HoverCardElement, HoverCardEvent, HoverCardProps, hover_card},
    link::{Link, LinkElement, LinkEvent, LinkOpenWith, LinkProps, link},
    menu::{
        ContextMenu, ContextMenuElement, ContextMenuEvents, ContextMenuProps, Menu, MenuElement,
        MenuEvent, MenuItem, MenuItemElement, MenuItemEvent, MenuItemProps, MenuList,
        MenuListElement, MenuListEntry, MenuListProps, MenuPresentation, MenuProps, MenuSeparator,
        MenuSeparatorElement, MenuSeparatorProps, Submenu, SubmenuElement, SubmenuEvent,
        SubmenuProps, context_menu, menu, menu_item, menu_list, menu_separator, submenu,
    },
    menu_bar::{MenuBar, MenuBarElement, MenuBarProps, menu_bar},
    menu_button::{
        MenuButton, MenuButtonElement, MenuButtonEvent, MenuButtonItem, MenuButtonProps,
        menu_button,
    },
    navigation::{dialog, nav_page, nav_stack},
    number_input::{
        NumberInput, NumberInputApi, NumberInputElement, NumberInputEvent, NumberInputProps,
        number_input,
    },
    otp_input::{
        OtpInput, OtpInputApi, OtpInputCompleteEvent, OtpInputElement, OtpInputEvent,
        OtpInputProps, OtpInputValidationType, otp_input,
    },
    pagination::{
        Pagination, PaginationElement, PaginationEvent, PaginationItem, PaginationItemKind,
        PaginationItemState, PaginationProps, pagination, pagination_items,
    },
    popover::{Popover, PopoverElement, PopoverEvent, PopoverProps, popover},
    popup::OpenChangeReason,
    presence::{Presence, PresenceElement, PresenceEvent, PresenceProps, presence},
    progress::{Progress, ProgressElement, ProgressProps, progress},
    radio::{
        Radio, RadioElement, RadioEvent, RadioGroup, RadioGroupElement, RadioGroupProps,
        RadioProps, radio, radio_group,
    },
    resizable::{
        HandleEdge, PANEL_MAX_SIZE, PANEL_MIN_SIZE, ResizablePanel, ResizablePanelElement,
        ResizablePanelEvent, ResizablePanelGroup, ResizablePanelGroupElement,
        ResizablePanelGroupEvent, ResizablePanelGroupProps, ResizablePanelProps, ResizableState,
        ResizeHandle, ResizeHandleContext, ResizeHandleElement, ResizeHandleEvent,
        ResizeHandleProps, ResizeHandleState, h_resizable, resizable_panel, resizable_panel_group,
        resize_handle, v_resizable,
    },
    scrollbar::{
        Scrollbar, ScrollbarElement, ScrollbarEntrance, ScrollbarLook, ScrollbarMode,
        ScrollbarMotion, ScrollbarProps, ScrollbarTarget, ScrollbarTheme, scrollbar,
        set_scrollbar_theme,
    },
    select::{
        Select, SelectElement, SelectEntry, SelectEvent, SelectGroup, SelectItem, SelectProps,
        SelectValue, select,
    },
    sheet::{Sheet, SheetDetent, SheetElement, SheetEvent, SheetProps, sheet},
    shortcut_input::{
        ShortcutInput, ShortcutInputElement, ShortcutInputEvent, ShortcutInputProps, shortcut_input,
    },
    slider::{
        Slider, SliderApi, SliderElement, SliderEvent, SliderProps, SliderScale, SliderThumb,
        SliderThumbContext, SliderValue, slider,
    },
    split_view::{
        ColumnVisibility, SplitColumnWidth, SplitView, SplitViewElement, SplitViewEvent,
        SplitViewProps, split_view,
    },
    switch::{Switch, SwitchElement, SwitchEvent, SwitchProps, switch},
    table::{
        Table, TableBody, TableBodyElement, TableCaption, TableCaptionElement, TableCell,
        TableCellElement, TableElement, TableFooter, TableFooterElement, TableHead,
        TableHeadElement, TableHeader, TableHeaderElement, TablePartProps, TableProps, TableRow,
        TableRowElement, table, table_body, table_caption, table_cell, table_footer, table_head,
        table_header, table_row,
    },
    tabs::{Tab, TabElement, TabEvent, TabProps, Tabs, TabsElement, TabsProps, tab, tabs},
    text_view::{
        CodeHighlighter, MarkdownExtension, MarkdownOptions, MarkdownPlugin, MarkdownPlugins,
        StreamEffect, StreamReveal, StreamUnit, TextSelectionFormat, TextSelectionOptions,
        TextView, TextViewApi, TextViewClasses, TextViewCodeAction, TextViewCodeActionEvent,
        TextViewContextMenuSelectEvent, TextViewElement, TextViewEvent, TextViewHeading,
        TextViewHeadingsEvent, TextViewImageContext, TextViewImageFlow, TextViewImageLink,
        TextViewLabels, TextViewLinkPressEvent, TextViewLinkTarget, TextViewLinks, TextViewMark,
        TextViewMarkPressEvent, TextViewMarksMatchEvent, TextViewMath, TextViewMenuItem,
        TextViewPart, TextViewParts, TextViewProps, TextViewRange, TextViewScrollToBlockOptions,
        TextViewSelectionEvent, TextViewStyles, TextViewTaskPressEvent, TextViewVisibleBlocksEvent,
        text_view,
    },
    theme::{DEFAULT_THEME, Theme, ThemeError, theme, theme_overrides, tokens_of},
    time_field::{
        HourCycle, TimeField, TimeFieldElement, TimeFieldEvent, TimeFieldProps,
        TimeFieldSegmentEntry, TimeOfDay, TimePrecision, TimeSegment, time_field,
    },
    title_bar::{TitleBar, TitleBarElement, TitleBarProps, title_bar, title_bar_insets},
    toast::{
        Anchor, SwipeDirection, Toast, ToastAdvance, ToastElement, ToastEvent, ToastManager,
        ToastMotion, ToastOptions, ToastProps, ToastStack, ToastStackElement, ToastStackEvent,
        ToastStackProps, ToastStackState, ToastTransitionStatus, toast, toast_stack,
    },
    toggle::{
        Toggle, ToggleElement, ToggleEvent, ToggleGroup, ToggleGroupElement, ToggleGroupProps,
        ToggleProps, toggle, toggle_group,
    },
    toolbar::{
        Toolbar, ToolbarElement, ToolbarGroup, ToolbarGroupElement, ToolbarGroupProps,
        ToolbarProps, ToolbarSeparator, ToolbarSeparatorElement, ToolbarSeparatorProps, toolbar,
        toolbar_group, toolbar_separator,
    },
    tooltip::{Tooltip, TooltipElement, TooltipEvent, TooltipProps, tooltip},
    tree::{
        Tree, TreeApi, TreeElement, TreeEntry, TreeEvent, TreeItem, TreeItemPress, TreeProps, tree,
    },
};
#[cfg(feature = "editor")]
pub use crate::{
    diff::{
        DiffAnnotation, DiffChange, DiffDecoration, DiffExpand, DiffFile, DiffFileStatus, DiffHunk,
        DiffHunkBounds, DiffIndicators, DiffInline, DiffLayout, DiffLine, DiffLineRange,
        DiffRevealOptions, DiffSeparator, DiffSide, DiffStats, DiffStatsOptions, DiffView,
        DiffViewApi, DiffViewClasses, DiffViewElement, DiffViewEvent, DiffViewPart, DiffViewProps,
        DiffViewStyles, DiffVisibleLines, DiffVisibleRange, diff_view,
    },
    editor::{
        Editor, EditorApi, EditorBlock, EditorBlockPlacement, EditorBounds, EditorChange,
        EditorClasses, EditorCommand, EditorContextMenuEvent, EditorDecoration, EditorDiagnostic,
        EditorDiagnosticCodeDescription, EditorDiagnosticRelatedInformation,
        EditorDiagnosticSeverity, EditorDiagnosticTag, EditorEdit, EditorElement, EditorEvent,
        EditorFoldRange, EditorGutterMark, EditorGutterPlacement, EditorHoverEvent,
        EditorLineNumbers, EditorLocation, EditorOverviewRulerLane, EditorOverviewRulerMark,
        EditorPart, EditorPosition, EditorProps, EditorRange, EditorRect, EditorReplaceAll,
        EditorScrollBeyond, EditorSearch, EditorSearchResult, EditorSelection, EditorStyles,
        EditorTextPressEvent, EditorToken, editor,
    },
};

/// The JS module apps import the foundation as.
pub const SPECIFIER: &str = "nsh/base";

/// Every component and module of `nsh/base`, for an engine to serve.
pub fn registry() -> Registry {
    registry_of(parts::ALL.iter().map(|(_, part)| *part))
}

/// The parts of `nsh/base` in `parts` ([`parts`]), for a runtime that
/// serves only those: what no part registers is left out of its binary.
/// Every set has the navigation, `Input` and the theme's tokens.
pub fn registry_of(parts: impl IntoIterator<Item = parts::Part>) -> Registry {
    let mut registry = Registry::ui_set(SPECIFIER);
    for part in parts {
        part(&mut registry);
    }
    registry
        // Navigation and `Input`: made by `nsh-js` (`navigation.rs`,
        // `env.rs`), declared by hand.
        .native_values(&["NavStack", "NavPage", "Dialog", "createNavStack", "Input"])
        // The theme: the app's over the default, as design tokens.
        .tokens_from(theme::read_tokens);
    registry
}

/// The parts [`registry_of`] makes `nsh/base` of. Each registers one
/// component, or a few that go together, with its classes and modules;
/// [`core`](parts::core) the common controls. A runtime built with
/// some of them carries the code of those only, the components' own
/// dependencies included (Markdown's parser with `TextView`, ropey with
/// the `Editor`).
pub mod parts {
    use nsh_core::element::Registry;

    #[cfg(feature = "emoji-picker")]
    use crate::EmojiPicker;
    #[cfg(feature = "plot")]
    use crate::plot;
    #[cfg(feature = "rich-editor")]
    use crate::rich_editor;
    use crate::{
        Accordion, AccordionHeader, AccordionItem, AccordionPanel, AccordionTrigger, AlertDialog,
        Avatar, AvatarGroup, Button, Calendar, Carousel, CarouselContent, CarouselItem,
        CarouselNext, CarouselPagination, CarouselPaginationItem, CarouselPrevious, Checkbox,
        Collapsible, ColorArea, ColorEyeDropper, ColorField, ColorPicker, ColorSlider, ColorSwatch,
        Combobox, Command, ContextMenu, DataTable, DatePicker, DockArea, HoverCard, Link, Menu,
        MenuButton, MenuItem, MenuSeparator, NumberInput, OtpInput, Pagination, Popover, Presence,
        Progress, Radio, RadioGroup, ResizablePanel, ResizablePanelGroup, Scrollbar, Select, Sheet,
        ShortcutInput, Slider, SplitView, Submenu, Switch, Tab, Table, TableBody, TableCaption,
        TableCell, TableFooter, TableHead, TableHeader, TableRow, Tabs, TextView, TimeField,
        TitleBar, Toast, ToastStack, Toggle, ToggleGroup, Toolbar, ToolbarGroup, ToolbarSeparator,
        Tooltip, Tree,
    };
    #[cfg(feature = "editor")]
    use crate::{DiffView, Editor};

    /// What a part does: registers its components, classes and modules.
    pub type Part = fn(&mut Registry);

    /// Every part by its name, the order [`crate::registry`] registers them.
    pub const ALL: &[(&str, Part)] = &[
        ("core", core),
        ("menu", menu),
        ("overlays", overlays),
        ("select", select),
        ("command", command),
        ("combobox", combobox),
        ("toast", toast),
        ("pickers", pickers),
        ("color_picker", color_picker),
        #[cfg(feature = "emoji-picker")]
        ("emoji_picker", emoji_picker),
        ("carousel", carousel),
        ("tree", tree),
        ("fields", fields),
        ("text_view", text_view),
        #[cfg(feature = "editor")]
        ("editor", editor),
        #[cfg(feature = "editor")]
        ("diff", diff),
        #[cfg(feature = "rich-editor")]
        ("rich_editor", rich_editor),
        ("data_table", data_table),
        ("table", table),
        ("dock", dock),
        ("resizable", resizable),
        #[cfg(feature = "plot")]
        ("plot", plot),
        #[cfg(feature = "term")]
        ("term", term),
    ];

    // Native hosts register the whole group through `parts::core`. Web
    // runtimes (both TSX and Rust) split it into one gate per control
    // family so apps link only the families they use. Derive their
    // registration, gate names and lookup from the same list, keeping
    // function pointers out of the lookup and name list so neither can
    // pull a control into the main module.
    macro_rules! controls {
        ($($part:ident => [$($ty:ident),+]),+ $(,)?) => {
            fn register_controls(registry: &mut Registry) {
                $(controls::$part(registry);)+
            }

            /// Per-family registration functions for the controls in [`fn@core`].
            ///
            /// Exposed for the web runtime's `nsh_part_<control>` gates so each
            /// gate references only its own family.
            #[doc(hidden)]
            pub mod controls {
                use super::*;

                $(
                    #[doc(hidden)]
                    pub fn $part(registry: &mut Registry) {
                        $(registry.register::<$ty>();)+
                    }
                )+
            }

            #[cfg(all(target_arch = "wasm32", feature = "web-gates"))]
            mod web_controls {
                $(
                    #[unsafe(export_name = concat!("nsh_part_", stringify!($part)))]
                    extern "C" fn $part() {
                        crate::web_gates::add(super::controls::$part);
                    }
                )+
            }

            /// The gate names (`nsh_part_<name>`) of the control families in
            /// [`fn@core`], with no function pointers so reading them never
            /// pulls any control into a linked runtime.
            #[doc(hidden)]
            pub const CONTROL_PART_NAMES: &[&str] = &[$(stringify!($part),)+];

            /// The web runtime's gate name for a control in [`fn@core`].
            #[doc(hidden)]
            pub fn web_control_part(name: &str) -> Option<&'static str> {
                match name {
                    $($(stringify!($ty))|+ => Some(stringify!($part)),)+
                    _ => None,
                }
            }

            #[cfg(test)]
            pub(super) const CONTROL_PARTS: &[(&str, Part)] = &[
                $((stringify!($part), controls::$part),)+
            ];
        };
    }

    controls! {
        accordion => [Accordion, AccordionItem, AccordionHeader, AccordionTrigger, AccordionPanel],
        avatar => [Avatar, AvatarGroup],
        button => [Button],
        link => [Link],
        checkbox => [Checkbox],
        collapsible => [Collapsible],
        pagination => [Pagination],
        radio => [Radio, RadioGroup],
        slider => [Slider],
        scrollbar => [Scrollbar],
        switch => [Switch],
        progress => [Progress],
        tabs => [Tab, Tabs],
        toggle => [Toggle, ToggleGroup],
        title_bar => [TitleBar],
        toolbar => [Toolbar, ToolbarGroup, ToolbarSeparator],
    }

    /// The non-control pieces of [`fn@core`]: the `Scrollbar` and
    /// `AlertDialog` modules and the built-in scroll bar factory.
    ///
    /// The TSX web runtime's `nsh_part_core` registers only this, while
    /// each control family in [`controls`] has its own `nsh_part_<control>`
    /// gate.
    #[doc(hidden)]
    pub fn core_base(registry: &mut Registry) {
        registry
            .module::<Scrollbar>()
            .scrollbars_from(crate::scrollbar::built_in)
            .module::<AlertDialog>();
    }

    /// The controls every app may use: buttons, links, checkboxes, radios,
    /// switches, toggles, toolbars, sliders, scroll bars, paginations,
    /// tabs, collapsibles, accordions, avatars, progress and system
    /// alerts. It also draws the built-in scroll bars. Menus, popups,
    /// pickers, the command palette and toasts are parts of their own, so a
    /// web runtime linked for an app leaves out those it does not use.
    pub fn core(registry: &mut Registry) {
        register_controls(registry);
        core_base(registry);
    }

    /// `Menu`, `ContextMenu` and their items, and `MenuButton` (the
    /// system's menu).
    pub fn menu(registry: &mut Registry) {
        registry
            .register::<ContextMenu>()
            .register::<Menu>()
            .register::<crate::MenuBar>()
            .register::<MenuButton>()
            .register::<MenuItem>()
            .register::<MenuSeparator>()
            .register::<Submenu>();
    }

    /// `Popover`, `HoverCard`, `Sheet` and `Tooltip`.
    pub fn overlays(registry: &mut Registry) {
        registry
            .register::<Popover>()
            .register::<Presence>()
            .register::<HoverCard>()
            .register::<Sheet>()
            .register::<Tooltip>();
    }

    /// `Select`.
    pub fn select(registry: &mut Registry) {
        registry.register::<Select>();
    }

    /// `Command`: a command palette.
    pub fn command(registry: &mut Registry) {
        registry.register::<Command>();
    }

    /// `Combobox`.
    pub fn combobox(registry: &mut Registry) {
        registry.register::<Combobox>();
    }

    /// `Toast`, `ToastStack` and the toast manager.
    pub fn toast(registry: &mut Registry) {
        registry
            .register::<Toast>()
            .register::<ToastStack>()
            .class::<crate::toast::ToastManagerClass>();
    }

    /// `Calendar`, `DatePicker` and `TimeField`: dates and times.
    pub fn pickers(registry: &mut Registry) {
        registry
            .register::<Calendar>()
            .register::<DatePicker>()
            .register::<TimeField>();
    }

    /// `ColorPicker` and its parts.
    pub fn color_picker(registry: &mut Registry) {
        registry
            .register::<ColorPicker>()
            .register::<ColorArea>()
            .register::<ColorSlider>()
            .register::<ColorField>()
            .register::<ColorSwatch>()
            .register::<ColorEyeDropper>();
    }

    /// `EmojiPicker`: a search field over every emoji, with the emoji's
    /// data (fetched by the web runtime the first time a picker shows).
    #[cfg(feature = "emoji-picker")]
    pub fn emoji_picker(registry: &mut Registry) {
        registry.register::<EmojiPicker>().provides("emoji-picker");
    }

    /// `Carousel` and its parts.
    pub fn carousel(registry: &mut Registry) {
        registry
            .register::<Carousel>()
            .register::<CarouselContent>()
            .register::<CarouselItem>()
            .register::<CarouselPrevious>()
            .register::<CarouselNext>()
            .register::<CarouselPagination>()
            .register::<CarouselPaginationItem>();
    }

    /// `Tree`: items that hold items.
    pub fn tree(registry: &mut Registry) {
        registry.register::<Tree>();
    }

    /// `NumberInput`, `OtpInput` and `ShortcutInput`.
    pub fn fields(registry: &mut Registry) {
        registry
            .register::<NumberInput>()
            .register::<OtpInput>()
            .register::<ShortcutInput>();
    }

    /// `TextView`: Markdown and HTML documents.
    pub fn text_view(registry: &mut Registry) {
        registry
            .register::<TextView>()
            .class::<crate::text_view::TextViewLinkTarget>()
            .module::<TextView>();
        // The window of `promptForUpdate`, which shows the notes in a
        // `TextView`. Apps on the web do not update.
        #[cfg(not(target_arch = "wasm32"))]
        registry.setup(crate::updater_prompt::install);
    }

    /// The `Editor`: a code editor.
    #[cfg(feature = "editor")]
    pub fn editor(registry: &mut Registry) {
        registry.register::<Editor>().provides("editor");
    }

    /// `DiffView`: the changes between two texts or of a patch.
    #[cfg(feature = "editor")]
    pub fn diff(registry: &mut Registry) {
        registry
            .register::<DiffView>()
            .module::<DiffView>()
            .provides("diff");
    }

    /// `RichEditor`, with its schema, session and plugin classes and its
    /// module.
    #[cfg(feature = "rich-editor")]
    pub fn rich_editor(registry: &mut Registry) {
        registry.register::<rich_editor::view::RichEditor>();
        rich_editor::js::register(registry);
        registry.provides("rich-editor");
    }

    /// `Terminal`.
    #[cfg(feature = "term")]
    pub fn term(registry: &mut Registry) {
        registry.register::<crate::Terminal>().provides("term");
    }

    /// `DataTable`.
    pub fn data_table(registry: &mut Registry) {
        registry.register::<DataTable>();
    }

    /// `Table` and its parts.
    pub fn table(registry: &mut Registry) {
        registry
            .register::<Table>()
            .register::<TableHeader>()
            .register::<TableBody>()
            .register::<TableFooter>()
            .register::<TableRow>()
            .register::<TableHead>()
            .register::<TableCell>()
            .register::<TableCaption>();
    }

    /// `DockArea`: a dockable workspace; and `SplitView`, whose columns
    /// are the area's outside iOS.
    pub fn dock(registry: &mut Registry) {
        registry.register::<DockArea>().register::<SplitView>();
    }

    /// `ResizablePanelGroup` and `ResizablePanel`.
    pub fn resizable(registry: &mut Registry) {
        registry
            .register::<ResizablePanelGroup>()
            .register::<ResizablePanel>();
    }

    /// Charts' parts, a module of their own: `nsh/base/plot`.
    #[cfg(feature = "plot")]
    pub fn plot(registry: &mut Registry) {
        registry.submodule(plot::registry()).provides("plot");
    }
}

/// The specs of `nsh/base`, for the generated JS glue.
pub fn specs() -> Vec<Arc<ComponentSpec>> {
    registry().specs()
}

#[cfg(test)]
mod tests {
    #[test]
    fn select_item_declares_keywords() {
        let declarations = nsh_core::element::declarations(&super::registry(), &[]);
        let item = declarations
            .split_once("export interface SelectItem")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(item.contains("keywords?: (string)[];"), "{item}");
        let entry = declarations
            .split_once("export interface SelectEntry")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(!entry.contains("keywords"), "{entry}");
    }

    /// A `ToggleGroup` may leave its axis out, keeping both pairs of arrow
    /// keys and no orientation: the generated declaration says so.
    #[test]
    fn a_toggle_group_declares_an_optional_axis() {
        let declarations = nsh_core::element::declarations(&super::registry(), &[]);
        let props = declarations
            .split_once("export interface ToggleGroupProps")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(props.contains("axis?: Axis | null;"), "{props}");
    }

    #[test]
    fn press_controls_declare_optional_accessibility_hints() {
        let declarations = nsh_core::element::declarations(&super::registry(), &[]);
        for name in ["Button", "Link", "Switch", "Checkbox", "MenuButton"] {
            let props = declarations
                .split_once(&format!("export interface {name}Props"))
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            assert!(
                props.contains("accessibilityHint?: string | null;"),
                "{props}"
            );
        }
    }

    /// The exports are named after the types (`std::any::type_name`): a
    /// renamed type, or a compiler that formats type names differently,
    /// changes what apps import.
    #[cfg(all(
        feature = "editor",
        feature = "emoji-picker",
        feature = "plot",
        feature = "rich-editor"
    ))]
    #[test]
    fn the_exports_are_pinned() {
        let registry = super::registry();
        let components: Vec<_> = registry.specs().iter().map(|s| s.export.clone()).collect();
        assert_eq!(
            components,
            [
                "Accordion",
                "AccordionHeader",
                "AccordionItem",
                "AccordionPanel",
                "AccordionTrigger",
                "Avatar",
                "AvatarGroup",
                "Button",
                "Calendar",
                "Carousel",
                "CarouselContent",
                "CarouselItem",
                "CarouselNext",
                "CarouselPagination",
                "CarouselPaginationItem",
                "CarouselPrevious",
                "Checkbox",
                "Collapsible",
                "ColorArea",
                "ColorEyeDropper",
                "ColorField",
                "ColorPicker",
                "ColorSlider",
                "ColorSwatch",
                "Combobox",
                "Command",
                "ContextMenu",
                "DataTable",
                "DatePicker",
                "DiffView",
                "DockArea",
                "Editor",
                "EmojiPicker",
                "HoverCard",
                "Link",
                "Menu",
                "MenuBar",
                "MenuButton",
                "MenuItem",
                "MenuSeparator",
                "NumberInput",
                "OtpInput",
                "Pagination",
                "Popover",
                "Presence",
                "Progress",
                "Radio",
                "RadioGroup",
                "ResizablePanel",
                "ResizablePanelGroup",
                "RichEditor",
                "Scrollbar",
                "Select",
                "Sheet",
                "ShortcutInput",
                "Slider",
                "SplitView",
                "Submenu",
                "Switch",
                "Tab",
                "Table",
                "TableBody",
                "TableCaption",
                "TableCell",
                "TableFooter",
                "TableHead",
                "TableHeader",
                "TableRow",
                "Tabs",
                "Terminal",
                "TextView",
                "TimeField",
                "TitleBar",
                "Toast",
                "ToastStack",
                "Toggle",
                "ToggleGroup",
                "Toolbar",
                "ToolbarGroup",
                "ToolbarSeparator",
                "Tooltip",
                "Tree"
            ]
        );
        let modules: Vec<_> = registry.module_specs().iter().map(|m| m.name).collect();
        assert_eq!(
            modules,
            [
                "AlertDialog",
                "DiffView",
                "RichEditorApi",
                "RichExtensionApi",
                "RichTableApi",
                "Scrollbar",
                "TextView"
            ]
        );
        let sets: Vec<_> = registry.sets().iter().map(|s| s.specifier()).collect();
        assert_eq!(sets, [Some("nsh/base"), Some("nsh/base/plot")]);
        let plot: Vec<_> = super::plot::registry()
            .specs()
            .iter()
            .map(|s| s.export.clone())
            .collect();
        assert_eq!(
            plot,
            [
                "Arc",
                "Area",
                "Bar",
                "Cell",
                "Dot",
                "Grid",
                "Line",
                "Pie",
                "Plot",
                "PlotAppearScope",
                "PlotAxis",
                "PlotLabel",
                "RadialGrid",
                "RadialLine",
                "Rule",
                "Sankey",
                "Treemap"
            ]
        );
    }

    /// The parts split `nsh/base` without overlap: together they export
    /// what the whole set does, each export in one part only.
    #[test]
    fn the_parts_split_the_exports() {
        use std::collections::BTreeSet;

        let exports = |registry: &super::Registry| -> BTreeSet<String> {
            let mut out: BTreeSet<String> = registry
                .specs()
                .iter()
                .map(|s| s.export.to_string())
                .collect();
            out.extend(registry.class_specs().iter().map(|c| c.name.to_owned()));
            out.extend(registry.module_specs().iter().map(|m| m.name.to_owned()));
            let sets = registry.sets();
            out.extend(
                sets.iter()
                    .skip(1)
                    .filter_map(|s| s.specifier())
                    .map(str::to_owned),
            );
            out
        };
        let mut seen = BTreeSet::new();
        for (name, part) in super::parts::ALL {
            for export in exports(&super::registry_of([*part])) {
                assert!(
                    seen.insert(export.clone()),
                    "`{export}` is in two parts, one `{name}`"
                );
            }
        }
        assert_eq!(seen, exports(&super::registry()));
        // What every set has, whatever its parts.
        let bare = super::registry_of([]);
        assert_eq!(
            bare.native_value_names(),
            ["NavStack", "NavPage", "Dialog", "createNavStack", "Input"]
        );
        assert!(bare.specs().is_empty());
    }

    /// Every export TS sees has a doc comment (the declarations show it).
    #[test]
    fn every_export_is_documented() {
        assert_eq!(super::registry().undocumented(), Vec::<String>::new());
        #[cfg(feature = "plot")]
        assert_eq!(super::plot::registry().undocumented(), Vec::<String>::new());
    }
}

/// The part ([`parts::ALL`]) that registers each component besides the
/// core's, by the component's registered name: what a web runtime of a
/// Rust app loads for a component made by name
/// (`ComponentElement::by_name`).
pub const COMPONENT_PARTS: &[(&str, &str)] = &[
    ("ContextMenu", "menu"),
    ("Menu", "menu"),
    ("MenuBar", "menu"),
    ("MenuButton", "menu"),
    ("MenuItem", "menu"),
    ("MenuSeparator", "menu"),
    ("Submenu", "menu"),
    ("HoverCard", "overlays"),
    ("Popover", "overlays"),
    ("Presence", "overlays"),
    ("Sheet", "overlays"),
    ("Tooltip", "overlays"),
    ("Select", "select"),
    ("Command", "command"),
    ("Combobox", "combobox"),
    ("Toast", "toast"),
    ("ToastStack", "toast"),
    ("Calendar", "pickers"),
    ("DatePicker", "pickers"),
    ("TimeField", "pickers"),
    ("ColorArea", "color_picker"),
    ("ColorEyeDropper", "color_picker"),
    ("ColorField", "color_picker"),
    ("ColorPicker", "color_picker"),
    ("ColorSlider", "color_picker"),
    ("ColorSwatch", "color_picker"),
    #[cfg(feature = "emoji-picker")]
    ("EmojiPicker", "emoji_picker"),
    ("Carousel", "carousel"),
    ("CarouselContent", "carousel"),
    ("CarouselItem", "carousel"),
    ("CarouselNext", "carousel"),
    ("CarouselPagination", "carousel"),
    ("CarouselPaginationItem", "carousel"),
    ("CarouselPrevious", "carousel"),
    ("Tree", "tree"),
    ("NumberInput", "fields"),
    ("OtpInput", "fields"),
    ("ShortcutInput", "fields"),
    ("TextView", "text_view"),
    #[cfg(feature = "editor")]
    ("Editor", "editor"),
    #[cfg(feature = "editor")]
    ("DiffView", "diff"),
    #[cfg(feature = "rich-editor")]
    ("RichEditor", "rich_editor"),
    ("DataTable", "data_table"),
    ("Table", "table"),
    ("TableBody", "table"),
    ("TableCaption", "table"),
    ("TableCell", "table"),
    ("TableFooter", "table"),
    ("TableHead", "table"),
    ("TableHeader", "table"),
    ("TableRow", "table"),
    ("DockArea", "dock"),
    ("SplitView", "dock"),
    ("ResizablePanel", "resizable"),
    ("ResizablePanelGroup", "resizable"),
    #[cfg(feature = "term")]
    ("Terminal", "term"),
];

/// The part that registers component `name` ([`COMPONENT_PARTS`]); `None`
/// for the core's and for names `nsh/base` does not register.
pub fn part_of_component(name: &str) -> Option<&'static str> {
    COMPONENT_PARTS
        .iter()
        .find(|(component, _)| *component == name)
        .map(|(_, part)| *part)
}

/// One `nsh_part_<name>` export per part, with the core split into control
/// families ([`parts::core`]). A Rust web app makes the components of a
/// part by name, and the part's code is only reachable from its gate, so
/// `nsh package` keeps it in a side module the page loads the first time
/// one of them mounts. The gate adds the part to [`gated_parts`].
#[cfg(all(target_arch = "wasm32", feature = "web-gates"))]
mod web_gates {
    use std::cell::RefCell;

    use crate::parts::{self, Part};

    nsh_core::pooled_thread_local! {
        static GATED: RefCell<Vec<Part>> = const { RefCell::new(Vec::new()) };
    }

    /// The parts whose gates ran, in order.
    pub fn gated_parts() -> Vec<Part> {
        GATED.with(|g| g.borrow().clone())
    }

    pub(super) fn add(part: Part) {
        GATED.with(|g| {
            let mut gated = g.borrow_mut();
            if !gated.iter().any(|p| std::ptr::fn_addr_eq(*p, part)) {
                gated.push(part);
            }
        });
    }

    macro_rules! gates {
        ($($(#[$cfg:meta])* $name:ident => $export:ident,)*) => {
            $(
            $(#[$cfg])*
            #[unsafe(no_mangle)]
            #[allow(unreachable_pub)]
            pub extern "C" fn $export() {
                add(parts::$name);
            }
            )*
        };
    }

    gates!(
    menu => nsh_part_menu,
    overlays => nsh_part_overlays,
    select => nsh_part_select,
    command => nsh_part_command,
    combobox => nsh_part_combobox,
    toast => nsh_part_toast,
    pickers => nsh_part_pickers,
    color_picker => nsh_part_color_picker,
    #[cfg(feature = "emoji-picker")] emoji_picker => nsh_part_emoji_picker,
    carousel => nsh_part_carousel,
    tree => nsh_part_tree,
    fields => nsh_part_fields,
    text_view => nsh_part_text_view,
    #[cfg(feature = "editor")] editor => nsh_part_editor,
    #[cfg(feature = "editor")] diff => nsh_part_diff,
    #[cfg(feature = "rich-editor")] rich_editor => nsh_part_rich_editor,
    data_table => nsh_part_data_table,
    table => nsh_part_table,
    dock => nsh_part_dock,
    resizable => nsh_part_resizable,
    #[cfg(feature = "plot")] plot => nsh_part_plot,
    #[cfg(feature = "term")] term => nsh_part_term,
    );
}

#[cfg(all(target_arch = "wasm32", feature = "web-gates"))]
pub use web_gates::gated_parts;

#[cfg(test)]
mod provided_parts {
    use nsh_core::element::Registry;

    /// The optional parts `set` and its submodules provide, sorted.
    fn provided(set: &Registry) -> Vec<&'static str> {
        let mut parts: Vec<_> = set
            .sets()
            .into_iter()
            .flat_map(|s| s.provided().iter().copied())
            .collect();
        parts.sort();
        parts
    }

    /// The whole set provides the parts of the features this build has.
    #[test]
    fn the_set_provides_the_parts_built_in() {
        let mut built: Vec<&str> = [
            ("diff", cfg!(feature = "editor")),
            ("editor", cfg!(feature = "editor")),
            ("emoji-picker", cfg!(feature = "emoji-picker")),
            ("plot", cfg!(feature = "plot")),
            ("rich-editor", cfg!(feature = "rich-editor")),
            ("term", cfg!(feature = "term")),
        ]
        .into_iter()
        .filter_map(|(part, on)| on.then_some(part))
        .collect();
        built.sort();
        assert_eq!(provided(&crate::registry()), built);
        assert!(
            provided(&crate::registry_of([
                crate::parts::core as crate::parts::Part
            ]))
            .is_empty()
        );
    }

    /// `Editor` and `DiffView` are parts of their own, which a runtime
    /// may register one without the other: each reports only itself.
    #[cfg(feature = "editor")]
    #[test]
    fn the_editor_and_the_diff_view_are_reported_apart() {
        use crate::parts::{Part, core, diff, editor};
        assert_eq!(
            provided(&crate::registry_of([core as Part, editor])),
            ["editor"]
        );
        assert_eq!(
            provided(&crate::registry_of([core as Part, diff])),
            ["diff"]
        );
        assert_eq!(
            provided(&crate::registry_of([core as Part, diff, editor])),
            ["diff", "editor"]
        );
    }
}

#[cfg(test)]
mod component_parts {
    #[test]
    fn rust_web_control_gates_cover_the_core_without_registering_it_at_startup() {
        use crate::parts::{
            ALL, CONTROL_PART_NAMES, CONTROL_PARTS, Part, core, core_base, web_control_part,
        };

        let bare = crate::registry_of([]);
        assert!(bare.tokens(None).unwrap().is_ok());
        assert!(bare.specs().is_empty());
        assert!(bare.module_specs().is_empty());

        let base = crate::registry_of([core_base as Part]);
        assert!(base.specs().is_empty());
        let mut base_modules: Vec<_> = base.module_specs().iter().map(|m| m.name).collect();
        base_modules.sort_unstable();
        assert_eq!(base_modules, ["AlertDialog", "Scrollbar"]);

        let mut controls = Vec::new();
        for &(part, register) in CONTROL_PARTS {
            assert!(CONTROL_PART_NAMES.contains(&part));
            assert!(
                !ALL.iter().any(|(name, _)| *name == part),
                "control gate `{part}` collides with parts::ALL"
            );
            let set = crate::registry_of([register]);
            assert!(set.module_specs().is_empty());
            for spec in set.specs() {
                assert_eq!(web_control_part(&spec.export), Some(part));
                assert_eq!(crate::part_of_component(&spec.export), None);
                controls.push(spec.name);
            }
        }
        assert_eq!(CONTROL_PART_NAMES.len(), CONTROL_PARTS.len());
        let core_set = crate::registry_of([core as Part]);
        let mut expected: Vec<_> = core_set.specs().iter().map(|spec| spec.name).collect();
        controls.sort_unstable();
        expected.sort_unstable();
        assert_eq!(controls, expected);
        let mut core_modules: Vec<_> = core_set.module_specs().iter().map(|m| m.name).collect();
        core_modules.sort_unstable();
        assert_eq!(base_modules, core_modules);
        assert_eq!(web_control_part("Button"), Some("button"));
        assert_eq!(web_control_part("AccordionItem"), Some("accordion"));
        assert_eq!(web_control_part("AlertDialog"), None);
        assert_eq!(web_control_part("Select"), None);
    }

    /// [`super::COMPONENT_PARTS`] names every component each part
    /// registers besides the core's, and no other.
    #[test]
    fn every_part_s_components_are_listed() {
        let core = || crate::parts::core as crate::parts::Part;
        let names = |set: crate::Registry| -> std::collections::BTreeSet<String> {
            set.specs().iter().map(|s| s.export.to_string()).collect()
        };
        let in_core = names(crate::registry_of([core()]));
        let mut listed: Vec<(String, String)> = super::COMPONENT_PARTS
            .iter()
            .map(|(c, p)| ((*c).to_owned(), (*p).to_owned()))
            .collect();
        listed.sort();
        let mut made = Vec::new();
        for (name, part) in crate::parts::ALL {
            if *name == "core" {
                continue;
            }
            for c in names(crate::registry_of([core(), *part])) {
                if !in_core.contains(&c) {
                    made.push((c, (*name).to_owned()));
                }
            }
        }
        made.sort();
        assert_eq!(listed, made);
    }
}
