//! Native checks need AppKit on the process main thread and a desktop session.
//!
//! ```sh
//! cargo test -p nsh-platform-macos --test native -- --ignored
//! ```
//!
//! `mount.rs` also measures mounting rows that are not virtualized: with
//! `NSH_MOUNT_BENCH=1` after the checks, with `NSH_MOUNT_BENCH_ONLY=1`
//! alone (no other check runs first, so runs before and after a change
//! measure the same workload in the same process state):
//!
//! ```sh
//! NSH_MOUNT_BENCH_ONLY=1 cargo test --release -p nsh-platform-macos --test native -- --ignored
//! ```
#[cfg(target_os = "macos")]
mod app_appearance;
#[cfg(target_os = "macos")]
mod backdrop_text;
#[cfg(target_os = "macos")]
mod blur_focus;
#[cfg(target_os = "macos")]
mod canvas_bounds;
#[cfg(target_os = "macos")]
mod canvas_tiles;
#[cfg(target_os = "macos")]
mod caret_report;
#[cfg(target_os = "macos")]
mod clamped_scroll;
#[cfg(target_os = "macos")]
mod component_focus;
#[cfg(target_os = "macos")]
mod cut_text;
#[cfg(target_os = "macos")]
mod deleted_scroll;
#[cfg(all(target_os = "macos", feature = "dev"))]
mod deleted_tracking;
#[cfg(target_os = "macos")]
mod disabled_region_tab;
#[cfg(all(target_os = "macos", feature = "js"))]
mod dock_reopen;
#[cfg(target_os = "macos")]
mod download_redirect;
#[cfg(target_os = "macos")]
mod editor_selection_copy;
#[cfg(target_os = "macos")]
mod embedded_scroll;
#[cfg(target_os = "macos")]
mod fading_scroll;
#[cfg(target_os = "macos")]
mod file_panels;
#[cfg(target_os = "macos")]
mod fitting_input;
#[cfg(target_os = "macos")]
mod focus_selection;
#[cfg(target_os = "macos")]
mod fps_collapse;
#[cfg(target_os = "macos")]
mod glass_overlays;
#[cfg(all(target_os = "macos", feature = "shader"))]
mod gpu_view;
#[cfg(target_os = "macos")]
mod hover_cursor;
#[cfg(target_os = "macos")]
mod image_drop_shadow;
#[cfg(target_os = "macos")]
mod image_filter_transition;
#[cfg(target_os = "macos")]
mod image_natural_size;
#[cfg(target_os = "macos")]
mod image_placeholder;
#[cfg(target_os = "macos")]
mod ime;
#[cfg(all(target_os = "macos", feature = "js"))]
mod implicit_quit;
#[cfg(target_os = "macos")]
mod input_align;
#[cfg(target_os = "macos")]
mod input_baseline;
#[cfg(target_os = "macos")]
mod input_clip;
#[cfg(target_os = "macos")]
mod input_focus;
#[cfg(target_os = "macos")]
mod input_hidden;
#[cfg(target_os = "macos")]
mod input_layer_scroll;
#[cfg(target_os = "macos")]
mod input_line_height;
#[cfg(target_os = "macos")]
mod input_press;
#[cfg(all(target_os = "macos", feature = "js"))]
mod input_queue;
#[cfg(target_os = "macos")]
mod input_restyle;
#[cfg(target_os = "macos")]
mod input_scroll_into_view;
#[cfg(target_os = "macos")]
mod input_smoothing;
#[cfg(target_os = "macos")]
mod input_tab_stops;
#[cfg(target_os = "macos")]
mod input_wheel_chain;
#[cfg(target_os = "macos")]
mod inserted_text;
#[cfg(target_os = "macos")]
mod keyboard;
#[cfg(target_os = "macos")]
mod keymap_ime;
#[cfg(target_os = "macos")]
mod layout_animation_bench;
#[cfg(target_os = "macos")]
mod mask_corners;
#[cfg(target_os = "macos")]
mod menu_copy;
#[cfg(target_os = "macos")]
mod menu_labels;
#[cfg(target_os = "macos")]
mod menu_lifetime;
#[cfg(target_os = "macos")]
mod modal_fade;
#[cfg(target_os = "macos")]
mod modal_focus;
#[cfg(target_os = "macos")]
mod momentum_bounce;
#[cfg(target_os = "macos")]
mod mount;
#[cfg(target_os = "macos")]
mod multi_view;
#[cfg(target_os = "macos")]
mod navigation_unmount;
#[cfg(target_os = "macos")]
mod nested_bounce;
#[cfg(target_os = "macos")]
mod nested_indicator;
#[cfg(target_os = "macos")]
mod nested_run_loop;
#[cfg(target_os = "macos")]
mod overlay_above_dock;
#[cfg(target_os = "macos")]
mod overlay_menu_bar;
#[cfg(target_os = "macos")]
mod overlay_open_focus;
#[cfg(target_os = "macos")]
mod pan_input;
#[cfg(target_os = "macos")]
mod popover_input;
#[cfg(target_os = "macos")]
mod popup_key_appearance;
#[cfg(target_os = "macos")]
mod popup_menu_dispatch;
#[cfg(target_os = "macos")]
mod presenting;
#[cfg(target_os = "macos")]
mod press_momentum;
#[cfg(all(target_os = "macos", feature = "updater"))]
mod quit_answer;
#[cfg(target_os = "macos")]
mod quit_requests;
#[cfg(target_os = "macos")]
mod raised_input_tab;
#[cfg(target_os = "macos")]
mod raised_input_unmount;
#[cfg(target_os = "macos")]
mod refresh_dismiss;
#[cfg(all(target_os = "macos", feature = "dev"))]
mod reload_prompt;
#[cfg(target_os = "macos")]
mod removed_focus;
#[cfg(target_os = "macos")]
mod scaled_input;
#[cfg(target_os = "macos")]
mod screen_density;
#[cfg(all(target_os = "macos", feature = "dev"))]
mod screenshot_images;
#[cfg(target_os = "macos")]
mod scroll_hover;
#[cfg(all(target_os = "macos", feature = "dev"))]
mod scroll_indicator_hold;
#[cfg(target_os = "macos")]
mod scroll_indicator_layout;
#[cfg(target_os = "macos")]
mod scroll_thumb_cursor;
#[cfg(target_os = "macos")]
mod scroll_thumb_press;
#[cfg(target_os = "macos")]
mod scrollbar_pinning;
#[cfg(target_os = "macos")]
mod scrollbar_selection;
#[cfg(target_os = "macos")]
mod secure_keymap;
#[cfg(target_os = "macos")]
mod selection_autoscroll;
#[cfg(target_os = "macos")]
mod selection_keys;
#[cfg(target_os = "macos")]
mod selection_menu;
#[cfg(target_os = "macos")]
mod selection_press;
#[cfg(all(target_os = "macos", feature = "shader"))]
mod shader_content;
#[cfg(target_os = "macos")]
mod shake_input;
#[cfg(target_os = "macos")]
mod shrunk_scroll;
#[cfg(target_os = "macos")]
mod stale_text_overflow;
#[cfg(all(target_os = "macos", feature = "dev"))]
mod sticky_lookup;
#[cfg(target_os = "macos")]
mod tap_feedback;
#[path = "../support/window.rs"]
#[cfg(target_os = "macos")]
mod test_window;
#[cfg(target_os = "macos")]
mod text_clip;
#[cfg(target_os = "macos")]
mod text_input_bubble;
#[cfg(target_os = "macos")]
mod text_view_selection;
#[cfg(target_os = "macos")]
mod title_bar;
#[cfg(target_os = "macos")]
mod tooltip_hover;
#[cfg(target_os = "macos")]
mod tooltip_panel_reuse;
#[cfg(target_os = "macos")]
mod transition_hover;
#[cfg(target_os = "macos")]
mod tray_access;
#[cfg(target_os = "macos")]
mod tray_menu_update;
#[cfg(target_os = "macos")]
mod tray_owner;
#[cfg(target_os = "macos")]
mod unbound_animation;
#[cfg(all(target_os = "macos", feature = "dev"))]
mod user_presses;
#[cfg(target_os = "macos")]
mod web_background;
#[cfg(target_os = "macos")]
mod web_file_input;
#[cfg(target_os = "macos")]
mod web_load_wait;
#[cfg(target_os = "macos")]
mod web_url_scheme_component;
#[cfg(target_os = "macos")]
mod web_url_scheme_page;
#[cfg(target_os = "macos")]
mod wheel_momentum;
#[cfg(target_os = "macos")]
mod window_alert;
#[cfg(target_os = "macos")]
mod window_backdrop;
#[cfg(target_os = "macos")]
mod window_blur;
#[cfg(target_os = "macos")]
mod window_bounds_animation;
#[cfg(target_os = "macos")]
mod window_capture;
#[cfg(target_os = "macos")]
mod window_dialog;
#[cfg(target_os = "macos")]
mod window_escape;
#[cfg(target_os = "macos")]
mod window_focus;
#[cfg(target_os = "macos")]
mod window_frames;
#[cfg(target_os = "macos")]
mod window_hover;
#[cfg(target_os = "macos")]
mod window_layout;
#[cfg(target_os = "macos")]
mod window_mode_layout;
#[cfg(target_os = "macos")]
mod window_press;
#[cfg(all(target_os = "macos", feature = "shader"))]
mod window_screen_effect;
#[cfg(target_os = "macos")]
mod window_tab_layout;
#[cfg(target_os = "macos")]
mod zoom;
fn main() {
    if !std::env::args().any(|arg| arg == "--ignored") {
        println!("Native AppKit checks skipped; run with --ignored in a desktop session.");
    } else {
        #[cfg(target_os = "macos")]
        {
            if std::env::var_os("NSH_CARET_REPORT_CHECK_ONLY").is_some() {
                caret_report::run();
            } else if std::env::var_os("NSH_LAYOUT_ANIMATION_BENCH").is_some() {
                layout_animation_bench::run();
            } else if std::env::var_os("NSH_WINDOW_ESCAPE_CHECK_ONLY").is_some() {
                window_escape::run();
            } else if std::env::var_os("NSH_WINDOW_FOCUS_CHECK_ONLY").is_some() {
                window_focus::run();
            } else if std::env::var_os("NSH_INPUT_QUEUE_CHECK_ONLY").is_some() {
                #[cfg(feature = "js")]
                input_queue::run();
                #[cfg(not(feature = "js"))]
                panic!("NSH_INPUT_QUEUE_CHECK_ONLY requires feature `js`");
            } else if std::env::var_os("NSH_TAP_FEEDBACK_CHECK_ONLY").is_some() {
                tap_feedback::run();
            } else if std::env::var_os("NSH_SCROLLBAR_SELECTION_CHECK_ONLY").is_some() {
                scrollbar_selection::run();
            } else if std::env::var_os("NSH_TEXT_VIEW_SELECTION_CHECK_ONLY").is_some() {
                text_view_selection::run();
            } else if std::env::var_os("NSH_APP_APPEARANCE_CASE").is_some() {
                app_appearance::run_case();
            } else if std::env::var_os("NSH_APP_APPEARANCE_CHECK_ONLY").is_some() {
                app_appearance::run();
            } else if std::env::var_os("NSH_QUIT_ANSWER_CASE").is_some() {
                #[cfg(feature = "updater")]
                quit_answer::run_case();
            } else if std::env::var_os("NSH_QUIT_ANSWER_CHECK_ONLY").is_some() {
                #[cfg(feature = "updater")]
                quit_answer::run();
            } else if std::env::var_os("NSH_QUIT_CHECK_CASE").is_some() {
                quit_requests::run_case();
            } else if std::env::var_os("NSH_QUIT_CHECK_ONLY").is_some() {
                quit_requests::run();
            } else if std::env::var_os("NSH_IMPLICIT_QUIT_CASE").is_some() {
                #[cfg(feature = "js")]
                implicit_quit::run_case();
            } else if std::env::var_os("NSH_IMPLICIT_QUIT_CHECK_ONLY").is_some() {
                #[cfg(feature = "js")]
                implicit_quit::run();
            } else if std::env::var_os("NSH_DOCK_REOPEN_CASE").is_some() {
                #[cfg(feature = "js")]
                dock_reopen::run_case();
            } else if std::env::var_os("NSH_DOCK_REOPEN_CHECK_ONLY").is_some() {
                #[cfg(feature = "js")]
                dock_reopen::run();
            } else if std::env::var_os("NSH_RELOAD_PROMPT_CASE").is_some() {
                #[cfg(feature = "dev")]
                reload_prompt::run_case();
            } else if std::env::var_os("NSH_RELOAD_PROMPT_CHECK_ONLY").is_some() {
                #[cfg(feature = "dev")]
                reload_prompt::run();
                #[cfg(not(feature = "dev"))]
                panic!("reload_prompt needs --features dev");
            } else if std::env::var_os("NSH_SCREENSHOT_IMAGES_CASE").is_some() {
                #[cfg(feature = "dev")]
                screenshot_images::run_case();
            } else if std::env::var_os("NSH_SCREENSHOT_IMAGES_CHECK_ONLY").is_some() {
                #[cfg(feature = "dev")]
                screenshot_images::run();
                #[cfg(not(feature = "dev"))]
                panic!("screenshot_images needs --features dev");
            } else if std::env::var_os("NSH_USER_PRESSES_CASE").is_some() {
                #[cfg(feature = "dev")]
                user_presses::run_case();
            } else if std::env::var_os("NSH_USER_PRESSES_CHECK_ONLY").is_some() {
                #[cfg(feature = "dev")]
                user_presses::run();
                #[cfg(not(feature = "dev"))]
                panic!("user_presses needs --features dev");
            } else if std::env::var_os("NSH_TITLE_BAR_CHECK_ONLY").is_some() {
                title_bar::run();
            } else if std::env::var_os("NSH_BACKDROP_TEXT_CHECK_ONLY").is_some() {
                backdrop_text::run();
            } else if std::env::var_os("NSH_MODAL_FADE_CHECK_ONLY").is_some() {
                modal_fade::run();
            } else if std::env::var_os("NSH_MODAL_FOCUS_CHECK_ONLY").is_some() {
                modal_focus::run();
            } else if std::env::var_os("NSH_NAVIGATION_UNMOUNT_CHECK_ONLY").is_some() {
                navigation_unmount::run();
            } else if std::env::var_os("NSH_RAISED_INPUT_UNMOUNT_CHECK_ONLY").is_some() {
                raised_input_unmount::run();
            } else if std::env::var_os("NSH_GPU_VIEW_CHECK_ONLY").is_some() {
                #[cfg(feature = "shader")]
                gpu_view::run();
            } else if std::env::var_os("NSH_SHADER_CONTENT_CHECK_ONLY").is_some() {
                #[cfg(feature = "shader")]
                shader_content::run();
            } else if std::env::var_os("NSH_WINDOW_SCREEN_EFFECT_CHECK_ONLY").is_some() {
                #[cfg(feature = "shader")]
                window_screen_effect::run();
            } else if mount::bench_only() {
                mount::bench_alone();
            } else if std::env::var_os("NSH_LEAF_BENCH_ONLY").is_some() {
                mount::leaf_bench();
            } else if std::env::var_os("NSH_MENU_LABELS_CHECK_ONLY").is_some() {
                window_press::run();
                menu_labels::run();
            } else if std::env::var_os("NSH_MENU_LIFETIME_CHECK_ONLY").is_some() {
                window_press::run();
                menu_lifetime::run();
            } else if std::env::var_os("NSH_POPUP_MENU_DISPATCH_CHECK_ONLY").is_some() {
                window_press::run();
                popup_menu_dispatch::run();
            } else if std::env::var_os("NSH_FILE_PANELS_CHECK_ONLY").is_some() {
                window_press::run();
                file_panels::run();
            } else if std::env::var_os("NSH_WEB_FILE_INPUT_CHECK_ONLY").is_some() {
                window_press::run();
                web_file_input::run();
            } else if std::env::var_os("NSH_TRAY_OWNER_CHECK_ONLY").is_some() {
                window_press::run();
                tray_owner::run();
            } else if std::env::var_os("NSH_TRAY_ACCESS_CHECK_ONLY").is_some() {
                window_press::run();
                tray_access::run();
            } else if std::env::var_os("NSH_TRAY_MENU_UPDATE_CHECK_ONLY").is_some() {
                window_press::run();
                tray_menu_update::run();
            } else if std::env::var_os("NSH_MULTI_VIEW_CHECK_ONLY").is_some() {
                multi_view::run();
            } else if std::env::var_os("NSH_MOUNT_CHECK_ONLY").is_some() {
                mount::run();
            } else if std::env::var_os("NSH_WINDOW_DIALOG_CHECK_ONLY").is_some() {
                window_dialog::run();
            } else if std::env::var_os("NSH_WINDOW_FRAMES_CHECK_ONLY").is_some() {
                window_frames::run();
            } else if std::env::var_os("NSH_WINDOW_LAYOUT_CHECK_ONLY").is_some() {
                window_layout::run();
            } else if std::env::var_os("NSH_WINDOW_ALERT_CHECK_ONLY").is_some() {
                window_alert::run();
            } else if std::env::var_os("NSH_FOCUS_SELECTION_CHECK_ONLY").is_some() {
                focus_selection::run();
            } else if std::env::var_os("NSH_INPUT_ALIGN_CHECK_ONLY").is_some() {
                input_align::run();
            } else if std::env::var_os("NSH_INPUT_BASELINE_CHECK_ONLY").is_some() {
                input_baseline::run();
            } else if std::env::var_os("NSH_INPUT_FOCUS_CHECK_ONLY").is_some() {
                input_focus::run();
            } else if std::env::var_os("NSH_IMAGE_FILTER_TRANSITION_CHECK_ONLY").is_some() {
                image_filter_transition::run();
            } else if std::env::var_os("NSH_IMAGE_DROP_SHADOW_CHECK_ONLY").is_some() {
                image_drop_shadow::run();
            } else if std::env::var_os("NSH_IMAGE_NATURAL_SIZE_CHECK_ONLY").is_some() {
                image_natural_size::run();
            } else if std::env::var_os("NSH_IMAGE_PLACEHOLDER_CHECK_ONLY").is_some() {
                image_placeholder::run();
            } else if std::env::var_os("NSH_INPUT_CLIP_CHECK_ONLY").is_some() {
                input_clip::run();
            } else if std::env::var_os("NSH_INSERTED_TEXT_CHECK_ONLY").is_some() {
                inserted_text::run();
            } else if std::env::var_os("NSH_INPUT_PRESS_CHECK_ONLY").is_some() {
                input_press::run();
            } else if std::env::var_os("NSH_SCROLL_THUMB_PRESS_CHECK_ONLY").is_some() {
                scroll_thumb_press::run();
            } else if std::env::var_os("NSH_SCROLL_THUMB_CURSOR_CHECK_ONLY").is_some() {
                scroll_thumb_cursor::run();
            } else if std::env::var_os("NSH_SCROLLBAR_PINNING_CHECK_ONLY").is_some() {
                scrollbar_pinning::run();
            } else if std::env::var_os("NSH_INPUT_RESTYLE_CHECK_ONLY").is_some() {
                input_restyle::run();
            } else if std::env::var_os("NSH_INPUT_SMOOTHING_CHECK_ONLY").is_some() {
                input_smoothing::run();
            } else if std::env::var_os("NSH_REMOVED_FOCUS_CHECK_ONLY").is_some() {
                removed_focus::run();
            } else if std::env::var_os("NSH_BLUR_FOCUS_CHECK_ONLY").is_some() {
                blur_focus::run();
            } else if std::env::var_os("NSH_INPUT_HIDDEN_CHECK_ONLY").is_some() {
                input_hidden::run();
            } else if std::env::var_os("NSH_INPUT_LINE_HEIGHT_CHECK_ONLY").is_some() {
                input_line_height::run();
            } else if std::env::var_os("NSH_INPUT_TAB_STOPS_CHECK_ONLY").is_some() {
                input_tab_stops::run();
            } else if std::env::var_os("NSH_COMPONENT_FOCUS_CHECK_ONLY").is_some() {
                component_focus::run();
            } else if std::env::var_os("NSH_NATIVE_LAYOUT_CHECK_ONLY").is_some() {
                mount::native_layout();
            } else if std::env::var_os("NSH_DISABLED_REGION_TAB_CHECK_ONLY").is_some() {
                disabled_region_tab::run();
            } else if std::env::var_os("NSH_RAISED_INPUT_TAB_CHECK_ONLY").is_some() {
                raised_input_tab::run();
            } else if std::env::var_os("NSH_FITTING_INPUT_CHECK_ONLY").is_some() {
                fitting_input::run();
            } else if std::env::var_os("NSH_FPS_COLLAPSE_CHECK_ONLY").is_some() {
                fps_collapse::run();
            } else if std::env::var_os("NSH_SCALED_INPUT_CHECK_ONLY").is_some() {
                scaled_input::run();
            } else if std::env::var_os("NSH_SHAKE_INPUT_CHECK_ONLY").is_some() {
                shake_input::run();
            } else if std::env::var_os("NSH_PAN_INPUT_CHECK_ONLY").is_some() {
                pan_input::run();
            } else if std::env::var_os("NSH_GLASS_OVERLAYS_CHECK_ONLY").is_some() {
                glass_overlays::run();
            } else if std::env::var_os("NSH_POPOVER_INPUT_CHECK_ONLY").is_some() {
                popover_input::run();
            } else if std::env::var_os("NSH_POPUP_KEY_APPEARANCE_CHECK_ONLY").is_some() {
                popup_key_appearance::run();
            } else if std::env::var_os("NSH_OVERLAY_ABOVE_DOCK_CHECK_ONLY").is_some() {
                overlay_above_dock::run();
            } else if std::env::var_os("NSH_OVERLAY_MENU_BAR_CHECK_ONLY").is_some() {
                overlay_menu_bar::run();
            } else if std::env::var_os("NSH_OVERLAY_OPEN_FOCUS_CHECK_ONLY").is_some() {
                overlay_open_focus::run();
            } else if std::env::var_os("NSH_ZOOM_CHECK_ONLY").is_some()
                || std::env::var_os("NSH_ZOOM_PINCH_CHECK_ONLY").is_some()
            {
                zoom::run();
            } else if std::env::var_os("NSH_IME_CHECK_ONLY").is_some() {
                ime::run();
            } else if std::env::var_os("NSH_MENU_COPY_CHECK_ONLY").is_some() {
                menu_copy::run();
            } else if std::env::var_os("NSH_EDITOR_SELECTION_COPY_CHECK_ONLY").is_some() {
                editor_selection_copy::run();
            } else if std::env::var_os("NSH_IME_KEYMAP_CHECK_ONLY").is_some() {
                keymap_ime::run();
            } else if std::env::var_os("NSH_SECURE_KEYMAP_CHECK_ONLY").is_some() {
                secure_keymap::run();
            } else if std::env::var_os("NSH_KEYBOARD_CHECK_ONLY").is_some() {
                window_press::run();
                keyboard::run();
                text_input_bubble::run();
            } else if std::env::var_os("NSH_CLAMPED_SCROLL_CHECK_ONLY").is_some() {
                clamped_scroll::run();
            } else if std::env::var_os("NSH_WHEEL_MOMENTUM_CHECK_ONLY").is_some() {
                wheel_momentum::run();
            } else if std::env::var_os("NSH_DELETED_SCROLL_CHECK_ONLY").is_some() {
                deleted_scroll::run();
            } else if std::env::var_os("NSH_DELETED_TRACKING_CHECK_ONLY").is_some() {
                #[cfg(feature = "dev")]
                deleted_tracking::run();
                #[cfg(not(feature = "dev"))]
                panic!("deleted_tracking needs --features dev");
            } else if std::env::var_os("NSH_SCROLL_INDICATOR_HOLD_CHECK_ONLY").is_some() {
                #[cfg(feature = "dev")]
                scroll_indicator_hold::run();
                #[cfg(not(feature = "dev"))]
                panic!("scroll_indicator_hold needs --features dev");
            } else if std::env::var_os("NSH_STICKY_LOOKUP_CHECK_ONLY").is_some() {
                #[cfg(feature = "dev")]
                sticky_lookup::run();
                #[cfg(not(feature = "dev"))]
                panic!("sticky_lookup needs --features dev");
            } else if std::env::var_os("NSH_REFRESH_DISMISS_CHECK_ONLY").is_some() {
                refresh_dismiss::run();
            } else if std::env::var_os("NSH_DOWNLOAD_REDIRECT_CHECK_ONLY").is_some() {
                download_redirect::run();
            } else if std::env::var_os("NSH_WEB_LOAD_WAIT_CHECK_ONLY").is_some() {
                web_load_wait::run();
            } else if std::env::var_os("NSH_WEB_URL_SCHEME_COMPONENT_CHECK_ONLY").is_some() {
                web_url_scheme_component::run();
            } else if std::env::var_os("NSH_WEB_URL_SCHEME_PAGE_CHECK_ONLY").is_some() {
                web_url_scheme_page::run();
            } else if std::env::var_os("NSH_WEB_BACKGROUND_CHECK_ONLY").is_some() {
                web_background::run();
            } else if std::env::var_os("NSH_INPUT_SCROLL_INTO_VIEW_CHECK_ONLY").is_some() {
                input_scroll_into_view::run();
            } else if std::env::var_os("NSH_INPUT_LAYER_SCROLL_CHECK_ONLY").is_some() {
                input_layer_scroll::run();
            } else if std::env::var_os("NSH_INPUT_WHEEL_CHAIN_CHECK_ONLY").is_some() {
                input_wheel_chain::run();
            } else if std::env::var_os("NSH_SELECTION_AUTOSCROLL_CHECK_ONLY").is_some() {
                selection_autoscroll::run();
            } else if std::env::var_os("NSH_SCREEN_DENSITY_CHECK_ONLY").is_some() {
                screen_density::run();
            } else if std::env::var_os("NSH_SCROLL_HOVER_CHECK_ONLY").is_some() {
                scroll_hover::run();
            } else if std::env::var_os("NSH_FADING_SCROLL_CHECK_ONLY").is_some() {
                fading_scroll::run();
            } else if std::env::var_os("NSH_TRANSITION_HOVER_CHECK_ONLY").is_some() {
                transition_hover::run();
            } else if std::env::var_os("NSH_SCROLL_INDICATOR_CHECK_ONLY").is_some() {
                scroll_indicator_layout::run();
            } else if std::env::var_os("NSH_SELECTION_KEYS_CHECK_ONLY").is_some() {
                selection_keys::run();
            } else if std::env::var_os("NSH_SELECTION_MENU_CHECK_ONLY").is_some() {
                selection_menu::run();
            } else if std::env::var_os("NSH_SELECTION_PRESS_CHECK_ONLY").is_some() {
                selection_press::run();
            } else if std::env::var_os("NSH_EMBEDDED_SCROLL_CHECK_ONLY").is_some() {
                embedded_scroll::run();
            } else if std::env::var_os("NSH_VIEW_SCALE_CHECK_ONLY").is_some() {
                canvas_bounds::run_scale();
            } else if std::env::var_os("NSH_CANVAS_BOUNDS_CHECK_ONLY").is_some() {
                canvas_bounds::run();
            } else if std::env::var_os("NSH_CANVAS_TILES_CHECK_ONLY").is_some() {
                canvas_tiles::run();
            } else if std::env::var_os("NSH_MASK_CORNERS_CHECK_ONLY").is_some() {
                mask_corners::run();
            } else if std::env::var_os("NSH_TEXT_CLIP_CHECK_ONLY").is_some() {
                text_clip::run();
            } else if std::env::var_os("NSH_TEXT_CLIP_BENCH_ONLY").is_some() {
                text_clip::bench();
            } else if std::env::var_os("NSH_HOVER_CURSOR_CHECK_ONLY").is_some() {
                hover_cursor::run();
            } else if std::env::var_os("NSH_WINDOW_BLUR_CHECK_ONLY").is_some() {
                window_blur::run();
            } else if std::env::var_os("NSH_WINDOW_HOVER_CHECK_ONLY").is_some() {
                window_hover::run();
            } else if std::env::var_os("NSH_NESTED_BOUNCE_CHECK_ONLY").is_some() {
                nested_bounce::run();
            } else if std::env::var_os("NSH_NESTED_INDICATOR_CHECK_ONLY").is_some() {
                nested_indicator::run();
            } else if std::env::var_os("NSH_PRESS_MOMENTUM_CHECK_ONLY").is_some() {
                press_momentum::run();
            } else if std::env::var_os("NSH_MOMENTUM_BOUNCE_CHECK_ONLY").is_some() {
                momentum_bounce::run();
            } else if std::env::var_os("NSH_SHRUNK_SCROLL_CHECK_ONLY").is_some() {
                shrunk_scroll::run();
            } else if std::env::var_os("NSH_NESTED_RUN_LOOP_CHECK_ONLY").is_some() {
                nested_run_loop::run();
            } else if std::env::var_os("NSH_WINDOW_MODE_LAYOUT_CHECK_ONLY").is_some() {
                window_mode_layout::run();
            } else if std::env::var_os("NSH_WINDOW_BOUNDS_ANIMATION_CHECK_ONLY").is_some() {
                window_bounds_animation::run();
            } else if std::env::var_os("NSH_WINDOW_TAB_LAYOUT_CHECK_ONLY").is_some() {
                window_tab_layout::run();
            } else if std::env::var_os("NSH_PRESENTING_CHECK_ONLY").is_some() {
                presenting::run();
            } else if std::env::var_os("NSH_UNBOUND_ANIMATION_CHECK_ONLY").is_some() {
                unbound_animation::run();
            } else if std::env::var_os("NSH_CUT_TEXT_CHECK_ONLY").is_some() {
                cut_text::run();
            } else if std::env::var_os("NSH_TOOLTIP_HOVER_CHECK_ONLY").is_some() {
                tooltip_hover::run();
            } else if std::env::var_os("NSH_TOOLTIP_PANEL_REUSE_CHECK_ONLY").is_some() {
                tooltip_panel_reuse::run();
            } else if std::env::var_os("NSH_WINDOW_BACKDROP_CHECK_ONLY").is_some() {
                window_backdrop::run();
            } else if std::env::var_os("NSH_STALE_TEXT_OVERFLOW_CHECK_ONLY").is_some() {
                stale_text_overflow::run();
            } else if std::env::var_os("NSH_WINDOW_CAPTURE_CHECK_ONLY").is_some() {
                window_capture::run();
            } else {
                #[cfg(feature = "updater")]
                quit_answer::run();
                quit_requests::run();
                app_appearance::run();
                #[cfg(feature = "js")]
                implicit_quit::run();
                #[cfg(feature = "js")]
                dock_reopen::run();
                window_press::run();
                window_hover::run();
                title_bar::run();
                #[cfg(feature = "dev")]
                reload_prompt::run();
                #[cfg(feature = "dev")]
                screenshot_images::run();
                #[cfg(feature = "dev")]
                user_presses::run();
                window_dialog::run();
                modal_fade::run();
                modal_focus::run();
                navigation_unmount::run();
                raised_input_unmount::run();
                hover_cursor::run();
                #[cfg(feature = "shader")]
                shader_content::run();
                #[cfg(feature = "shader")]
                window_screen_effect::run();
                #[cfg(feature = "shader")]
                gpu_view::run();
                canvas_bounds::run();
                canvas_bounds::run_scale();
                canvas_tiles::run();
                mask_corners::run();
                text_clip::run();
                stale_text_overflow::run();
                menu_labels::run();
                menu_lifetime::run();
                popup_menu_dispatch::run();
                menu_copy::run();
                editor_selection_copy::run();
                file_panels::run();
                web_file_input::run();
                tray_owner::run();
                tray_access::run();
                tray_menu_update::run();
                window_blur::run();
                window_backdrop::run();
                window_capture::run();
                window_frames::run();
                window_layout::run();
                window_mode_layout::run();
                window_bounds_animation::run();
                window_tab_layout::run();
                presenting::run();
                keyboard::run();
                text_input_bubble::run();
                ime::run();
                input_hidden::run();
                input_tab_stops::run();
                component_focus::run();
                mount::native_layout();
                disabled_region_tab::run();
                raised_input_tab::run();
                input_clip::run();
                inserted_text::run();
                image_filter_transition::run();
                image_natural_size::run();
                image_drop_shadow::run();
                image_placeholder::run();
                fitting_input::run();
                input_focus::run();
                input_baseline::run();
                input_align::run();
                input_line_height::run();
                input_restyle::run();
                input_smoothing::run();
                input_press::run();
                scroll_thumb_press::run();
                scroll_thumb_cursor::run();
                scrollbar_pinning::run();
                scrollbar_selection::run();
                removed_focus::run();
                blur_focus::run();
                focus_selection::run();
                text_view_selection::run();
                fps_collapse::run();
                scaled_input::run();
                shake_input::run();
                pan_input::run();
                popover_input::run();
                popup_key_appearance::run();
                overlay_above_dock::run();
                overlay_menu_bar::run();
                overlay_open_focus::run();
                zoom::run();
                deleted_scroll::run();
                #[cfg(feature = "dev")]
                deleted_tracking::run();
                #[cfg(feature = "dev")]
                sticky_lookup::run();
                refresh_dismiss::run();
                clamped_scroll::run();
                wheel_momentum::run();
                fading_scroll::run();
                #[cfg(feature = "dev")]
                scroll_indicator_hold::run();
                screen_density::run();
                scroll_hover::run();
                tooltip_hover::run();
                cut_text::run();
                tooltip_panel_reuse::run();
                transition_hover::run();
                scroll_indicator_layout::run();
                download_redirect::run();
                web_load_wait::run();
                web_url_scheme_component::run();
                web_url_scheme_page::run();
                web_background::run();
                mount::run();
                multi_view::run();
                // Last: it makes the process an accessory app.
                embedded_scroll::run();
                input_wheel_chain::run();
                selection_autoscroll::run();
                selection_keys::run();
                selection_menu::run();
                selection_press::run();
                nested_bounce::run();
                nested_indicator::run();
                nested_run_loop::run();
                backdrop_text::run();
                // Last: they leave the app an accessory, never activated.
                press_momentum::run();
                window_focus::run();
                #[cfg(feature = "js")]
                input_queue::run();
                window_escape::run();
                momentum_bounce::run();
                shrunk_scroll::run();
                tap_feedback::run();
                unbound_animation::run();
            }
        }
    }
}
