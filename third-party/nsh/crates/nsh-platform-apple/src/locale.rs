//! The user's short date format (`localeSettings()`'s `shortDatePattern`).

use nsh_core::platform::DatePattern;
use objc2_foundation::{
    NSDateFormatter, NSDateFormatterStyle, NSLocale, NSString, NSUserDefaults, ns_string,
};

/// The user's short date format as an ICU pattern: the one set in
/// Language & Region (`AppleICUDateFormatStrings`' `1`, the short style's,
/// where the user changed it), else `locale`'s short date style
/// (`NSDateFormatter`'s, which follows the user's other changes to the
/// current locale). `None` where neither is a pattern.
pub fn short_date_pattern(locale: &NSLocale) -> Option<DatePattern> {
    let own = NSUserDefaults::standardUserDefaults()
        .dictionaryForKey(ns_string!("AppleICUDateFormatStrings"))
        .and_then(|formats| formats.objectForKey(ns_string!("1")))
        .and_then(|format| format.downcast::<NSString>().ok())
        .and_then(|format| DatePattern::parse(&format.to_string()));
    own.or_else(|| {
        let formatter = NSDateFormatter::new();
        formatter.setLocale(Some(locale));
        formatter.setDateStyle(NSDateFormatterStyle::ShortStyle);
        formatter.setTimeStyle(NSDateFormatterStyle::NoStyle);
        DatePattern::parse(&formatter.dateFormat().to_string())
    })
}
