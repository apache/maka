//! A terminal's default and ANSI colors.

use nsh_core::{
    element::{JsHost, JsIn, JsOwned, JsValue, PropError, TsTypes},
    prelude::*,
};

/// Overrides for the terminal's theme and its first 16 indexed colors.
#[derive(Debug, Clone, Copy, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct TerminalPalette {
    /// Default foreground (otherwise the theme's).
    #[prop(skip_none)]
    pub foreground: Option<Hsla>,
    /// Default background (otherwise the terminal's own).
    #[prop(skip_none)]
    pub background: Option<Hsla>,
    /// The eight normal colors followed by their bright counterparts.
    #[prop(skip_none)]
    pub ansi: Option<TerminalAnsi>,
}

/// The sixteen ANSI colors in index order, normal then bright.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TerminalAnsi(pub [Hsla; 16]);

impl From<[Hsla; 16]> for TerminalAnsi {
    fn from(colors: [Hsla; 16]) -> Self {
        Self(colors)
    }
}

impl Default for TerminalAnsi {
    fn default() -> Self {
        Self(super::ANSI.map(|hex| nsh_core::color::rgb(hex).into()))
    }
}

impl JsValue for TerminalAnsi {
    fn ts_type(types: &mut TsTypes) -> String {
        Vec::<Hsla>::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.array_len()? != Some(16) {
            return Err(value.expected("16 ANSI colors"));
        }
        let mut colors = Self::default();
        for (i, color) in colors.0.iter_mut().enumerate() {
            *color = Hsla::from_js(value.index(i)?.get())?;
        }
        Ok(colors)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_vec().to_js(host)
    }
}
