//! Fonts the app registers while it runs (`registerFont`): one it
//! downloads or makes, where an imported font is registered before the
//! first frame.

use crate::element::{
    JsError, JsHost, JsIn, JsObject, JsOwned, JsValue, Later, PropError, TsTypes, module,
    services::FetchFailure,
};

/// Fonts registered while the app runs.
#[module]
pub(crate) struct Fonts;

/// What `registerFont` registered.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub(crate) struct RegisteredFont {
    /// Its family name, for `fontFamily`.
    pub(crate) family: String,
}

/// Where a font comes from: its data, or the URL of a file of it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FontSource {
    /// TrueType, OpenType, WOFF or WOFF2 data.
    Data(Vec<u8>),
    /// An `asset:/` file of the app's, or a file on the network.
    Url(String),
}

impl JsValue for FontSource {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string | Uint8Array".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if let Some(url) = value.as_string() {
            return Ok(Self::Url(url));
        }
        value
            .as_bytes()
            .map(Self::Data)
            .ok_or_else(|| value.expected("a URL or a Uint8Array"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            Self::Data(data) => data.to_js(host),
            Self::Url(url) => url.to_js(host),
        }
    }
}

#[module(flat)]
impl Fonts {
    /// Registers a font while the app runs and resolves to `{ family }`, its
    /// family name, for `fontFamily`: a font the app downloaded or made, as
    /// TrueType, OpenType, WOFF or WOFF2 data, or the URL of one (a file of
    /// the app's, `asset:/...`, or one on the network, read as `fetch` reads
    /// it: the `network` capability applies). Text that names the family is
    /// laid out with it from then on, text shown before again. Rejects with
    /// `ERR_ACCESS_DENIED` (`permission` `"network"`, `resource` the URL)
    /// when the capabilities do not grant the URL or a redirect of it, and
    /// with an `Error` when the URL does not load or the data is no font.
    pub(crate) fn register_font(source: FontSource) -> Result<Later<RegisteredFont>, JsError> {
        Ok(Later::new(async move {
            let data = match source {
                FontSource::Data(data) => data,
                FontSource::Url(url) => {
                    // A WOFF font's decoder, in a runtime that loads it when a
                    // font first needs it, downloads along with the font
                    // rather than after it.
                    if crate::text::woff::names_woff(&url) {
                        crate::text::woff::request_ahead();
                    }
                    let response = crate::prelude::fetch(url.as_str())
                        .detailed()
                        .await
                        .map_err(|failure| match failure {
                            FetchFailure::Refused {
                                message,
                                url: refused,
                            } => JsError::access_denied(
                                format!("registerFont: {message}"),
                                "network",
                                refused,
                            ),
                            FetchFailure::Failed(e) => {
                                JsError::Error(format!("registerFont: {url}: {e}"))
                            }
                        })?;
                    if !response.ok() {
                        return Err(JsError::Error(format!(
                            "registerFont: {url}: status {}",
                            response.status()
                        )));
                    }
                    response.body
                }
            };
            let family = crate::prelude::register_font(data)
                .await
                .map_err(|e| JsError::Error(format!("registerFont: {e}")))?;
            Ok(RegisteredFont { family })
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::Fonts;
    use crate::{
        Core, Op,
        element::{FunctionCall, JsEvent, Module, RustCall, RustOp, json_host},
        platform::{FetchEvent, HttpHead},
        text::{ApproxTextEngine, woff},
    };

    fn pacifico_woff2() -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/compat/cases/layout/fonts/Pacifico-Regular.woff2"),
        )
        .expect("Pacifico-Regular.woff2 fixture")
    }

    thread_local! {
        /// How often the core asked this thread's platform for the WOFF
        /// decoder.
        static ASKED: Cell<u32> = const { Cell::new(0) };
    }

    fn ask() {
        ASKED.with(|asked| asked.set(asked.get() + 1));
    }

    fn asked() -> u32 {
        ASKED.with(Cell::get)
    }

    /// A core whose runtime has no WOFF decoder until it asks for it, as a
    /// web runtime published without the decoder's gate, after JS called
    /// `registerFont(url)` (its promise is call 1): the requests its task
    /// made, which nothing answered yet.
    fn register_font_url(url: &str) -> (Core<ApproxTextEngine>, Vec<u32>) {
        woff::reset_for_test(None, Some(ask));
        ASKED.with(|asked| asked.set(0));
        register_font_url_in(url)
    }

    /// [`register_font_url`] in this thread's runtime as it is.
    fn register_font_url_in(url: &str) -> (Core<ApproxTextEngine>, Vec<u32>) {
        let mut c = Core::new(ApproxTextEngine, crate::geometry::size_pt(320.0, 480.0));
        let function = Fonts::FUNCTIONS
            .iter()
            .find(|function| function.name == "registerFont")
            .expect("registerFont");
        let FunctionCall::Start(start) = function.call else {
            panic!("registerFont returns its task")
        };
        let Ok(start) = start(&json_host::JsonHost::with_args(vec![url.into()])) else {
            panic!("the URL converts")
        };
        c.apply(Op::Rust(RustOp {
            call: 1,
            run: RustCall::Task(start),
        }))
        .expect("applied");
        c.run_component_tasks();
        let (mut fetches, mut abandoned) = (Vec::new(), Vec::new());
        c.take_fetches(&mut fetches, &mut abandoned);
        assert_eq!(
            fetches
                .iter()
                .map(|(_, request)| request.url.as_str())
                .collect::<Vec<_>>(),
            [url]
        );
        (c, fetches.into_iter().map(|(id, _)| id).collect())
    }

    /// What `registerFont`'s promise settled with, if it did.
    fn settled(
        c: &mut Core<ApproxTextEngine>,
    ) -> Option<Result<Option<serde_json::Value>, String>> {
        let mut events = Vec::new();
        c.take_events(&mut events);
        events.into_iter().find_map(|event| match event {
            JsEvent::Reply { call: 1, result } => Some(json_host::result(result)),
            _ => None,
        })
    }

    /// Ends request `id` with status `status` and body `body`.
    fn answer(c: &mut Core<ApproxTextEngine>, id: u32, status: u16, body: &[u8]) {
        let head = HttpHead {
            status,
            ..HttpHead::default()
        };
        c.fetch_event(id, FetchEvent::Head(head));
        c.fetch_event(id, FetchEvent::Data(body.to_vec()));
        c.fetch_event(id, FetchEvent::End);
        c.run_component_tasks();
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn a_woff2_url_asks_for_the_decoder_before_its_bytes_arrive() {
        let pacifico_woff2 = pacifico_woff2();
        let (mut c, fetches) = register_font_url("https://fonts.example/Pacifico.woff2?v=2#x");
        // Asked as the download starts, ahead of the font's bytes.
        assert_eq!(asked(), 1);
        answer(&mut c, fetches[0], 200, &pacifico_woff2);
        // The font arrived before the decoder: it waits for the request
        // made ahead, and asks for nothing more.
        assert_eq!(asked(), 1);
        assert_eq!(settled(&mut c), None);
        // The page answers more than once (as the module loads, then as
        // `loadData` ends): only the first ends the request.
        woff::set_decoder(woff::decode);
        assert!(woff::take_request());
        assert!(!woff::take_request());
        c.fonts_changed();
        c.run_component_tasks();
        assert_eq!(
            settled(&mut c),
            Some(Ok(Some(serde_json::json!({ "family": "Pacifico" }))))
        );
        assert_eq!(asked(), 1);
        woff::reset_for_test(Some(woff::decode), None);
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn a_woff2_url_whose_decoder_came_first_registers_at_once() {
        let pacifico_woff2 = pacifico_woff2();
        let (mut c, fetches) = register_font_url("asset:/fonts/Pacifico.WOFF2");
        assert_eq!(asked(), 1);
        // The decoder came before the font: no font waited for it.
        woff::set_decoder(woff::decode);
        assert!(!woff::take_request());
        answer(&mut c, fetches[0], 200, &pacifico_woff2);
        assert_eq!(
            settled(&mut c),
            Some(Ok(Some(serde_json::json!({ "family": "Pacifico" }))))
        );
        assert_eq!(asked(), 1);
        woff::reset_for_test(Some(woff::decode), None);
    }

    #[test]
    fn other_urls_ask_for_no_decoder_ahead_of_their_bytes() {
        for url in [
            "https://fonts.example/Pacifico.ttf",
            "https://fonts.example/Pacifico.otf?format=woff2",
            "https://fonts.example/css?family=Pacifico#font.woff2",
            "https://fonts.example/font",
            "https://fonts.example/dir.woff2/font",
        ] {
            let (_c, _fetches) = register_font_url(url);
            assert_eq!(asked(), 0, "{url}");
        }
        woff::reset_for_test(Some(woff::decode), None);
    }

    #[test]
    fn a_runtime_that_has_the_decoder_asks_for_nothing() {
        woff::reset_for_test(Some(woff::decode), Some(ask));
        ASKED.with(|asked| asked.set(0));
        let (_c, _fetches) = register_font_url_in("https://fonts.example/Pacifico.woff2");
        assert_eq!(asked(), 0);
        woff::reset_for_test(Some(woff::decode), None);
    }

    #[test]
    fn a_woff2_url_that_fails_rejects_as_before_and_its_decoder_request_ends_quietly() {
        let (mut c, fetches) = register_font_url("https://fonts.example/missing.woff2");
        assert_eq!(asked(), 1);
        answer(&mut c, fetches[0], 404, b"not found");
        let Some(Err(error)) = settled(&mut c) else {
            panic!("rejected")
        };
        assert!(
            error.contains("registerFont: https://fonts.example/missing.woff2: status 404"),
            "{error}"
        );
        // The decoder the hint asked for comes later: no font waited for it.
        woff::set_decoder(woff::decode);
        assert!(!woff::take_request());
        assert_eq!(asked(), 1);
        woff::reset_for_test(Some(woff::decode), None);
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn a_decoder_asked_for_ahead_that_does_not_load_is_asked_for_again_by_the_font() {
        let pacifico_woff2 = pacifico_woff2();
        let (mut c, fetches) = register_font_url("https://fonts.example/Pacifico.woff2");
        assert_eq!(asked(), 1);
        // The page answered without running the gate, before the font came.
        assert!(!woff::take_request());
        answer(&mut c, fetches[0], 200, &pacifico_woff2);
        // The font needs the decoder and asks for it, as without the hint.
        assert_eq!(asked(), 2);
        assert_eq!(settled(&mut c), None);
        // That load fails too: the font is refused as before.
        assert!(woff::take_request());
        c.fonts_changed();
        c.run_component_tasks();
        let Some(Err(error)) = settled(&mut c) else {
            panic!("refused")
        };
        assert!(error.contains("WOFF decoder"), "{error}");
        woff::reset_for_test(Some(woff::decode), None);
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn woff2_urls_downloading_at_once_share_one_request() {
        let pacifico_woff2 = pacifico_woff2();
        // The request is the runtime's (one per thread), whichever core asks.
        let (mut c, first) = register_font_url("https://fonts.example/Pacifico.woff2");
        let (mut d, second) = register_font_url_in("https://fonts.example/Other.woff2");
        assert_eq!(asked(), 1);
        answer(&mut c, first[0], 200, &pacifico_woff2);
        answer(&mut d, second[0], 200, &pacifico_woff2);
        assert_eq!(asked(), 1);
        woff::set_decoder(woff::decode);
        assert!(woff::take_request());
        for core in [&mut c, &mut d] {
            core.fonts_changed();
            core.run_component_tasks();
            assert_eq!(
                settled(core),
                Some(Ok(Some(serde_json::json!({ "family": "Pacifico" }))))
            );
        }
        woff::reset_for_test(Some(woff::decode), None);
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn a_font_waiting_for_a_decoder_asked_for_ahead_that_does_not_load_is_refused() {
        let pacifico_woff2 = pacifico_woff2();
        let (mut c, fetches) = register_font_url("https://fonts.example/Pacifico.woff2");
        assert_eq!(asked(), 1);
        answer(&mut c, fetches[0], 200, &pacifico_woff2);
        assert_eq!(settled(&mut c), None);
        // The page answered without running the gate.
        assert!(woff::take_request());
        c.fonts_changed();
        c.run_component_tasks();
        let Some(Err(error)) = settled(&mut c) else {
            panic!("refused")
        };
        assert!(error.contains("WOFF decoder"), "{error}");
        assert_eq!(asked(), 1);
        woff::reset_for_test(Some(woff::decode), None);
    }
}
