//! Date and time formatting (`Intl.DateTimeFormat`, `Date.prototype.
//! toLocale{,Date,Time}String`): the Gregorian calendar, or the Buddhist
//! one where the language prefers it or a tag asks for it (its years 543
//! more, the months and days the same), the fields asked for in the
//! locale's order, 12- or 24-hour times. Times are local (the
//! offset QuickJS's `Date` uses), UTC, or a fixed offset: there is no time
//! zone database.

use super::{
    Part,
    locale::{Calendar, Dates, Field, Locale, Numbers, english_names},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Text {
    Long,
    Short,
    Narrow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Num {
    Numeric,
    TwoDigit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Month {
    Num(Num),
    Text(Text),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HourCycle {
    H11,
    H12,
    H23,
    H24,
}

impl HourCycle {
    pub(crate) fn name(self) -> &'static str {
        match self {
            HourCycle::H11 => "h11",
            HourCycle::H12 => "h12",
            HourCycle::H23 => "h23",
            HourCycle::H24 => "h24",
        }
    }
}

/// The time zone times are written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Zone {
    Local,
    Utc,
    /// Minutes east of UTC.
    Offset(i32),
    /// A zone the app ships (nsh.json `timeZones`), by its index in the
    /// VM's `Zones`.
    Named(u16),
}

/// How `timeZoneName` writes a zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZoneName {
    Short,
    Long,
    ShortOffset,
    LongOffset,
    ShortGeneric,
    LongGeneric,
}

impl ZoneName {
    pub(crate) fn name(self) -> &'static str {
        match self {
            ZoneName::Short => "short",
            ZoneName::Long => "long",
            ZoneName::ShortOffset => "shortOffset",
            ZoneName::LongOffset => "longOffset",
            ZoneName::ShortGeneric => "shortGeneric",
            ZoneName::LongGeneric => "longGeneric",
        }
    }
}

/// Resolved options: the fields to write.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) struct Format {
    pub(crate) weekday: Option<Text>,
    pub(crate) year: Option<Num>,
    pub(crate) month: Option<Month>,
    pub(crate) day: Option<Num>,
    pub(crate) hour: Option<Num>,
    pub(crate) minute: Option<Num>,
    pub(crate) second: Option<Num>,
    /// Digits of the second's fraction (0–3), after the language's decimal
    /// separator.
    pub(crate) fraction: u8,
    /// `None`: the locale's.
    pub(crate) hour_cycle: Option<HourCycle>,
    pub(crate) zone_name: Option<ZoneName>,
    /// `None`: the language's ([`Calendar::resolve`]).
    pub(crate) calendar: Option<Calendar>,
    /// The `dateStyle` the fields came from, where one did: `short` may
    /// order them otherwise, `full` writes the era.
    pub(crate) date_style: Option<&'static str>,
}

impl Format {
    /// The hour cycle used: asked for, or the locale's.
    pub(crate) fn cycle(&self, dates: &Dates) -> HourCycle {
        self.hour_cycle.unwrap_or(if dates.hour12 {
            HourCycle::H12
        } else {
            HourCycle::H23
        })
    }
}

/// A day of the proleptic Gregorian calendar and a time of day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Civil {
    year: i64,
    month: u32,
    day: u32,
    /// 0 = Sunday.
    weekday: u32,
    hour: u32,
    minute: u32,
    second: u32,
    millisecond: u32,
}

fn civil(ms: f64) -> Civil {
    let ms = ms.floor() as i64;
    let days = ms.div_euclid(86_400_000);
    let in_day = ms.rem_euclid(86_400_000) as u32;
    // Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    Civil {
        year,
        month,
        day,
        weekday: (days + 4).rem_euclid(7) as u32,
        hour: in_day / 3_600_000,
        minute: in_day / 60_000 % 60,
        second: in_day / 1000 % 60,
        millisecond: in_day % 1000,
    }
}

fn pad2(n: impl Into<i64>) -> String {
    format!("{:02}", n.into())
}

fn num(n: impl Into<i64>, style: Num) -> String {
    match style {
        Num::Numeric => n.into().to_string(),
        Num::TwoDigit => pad2(n.into().rem_euclid(100)),
    }
}

/// A zone's offset as browsers write it: `GMT+8` / `GMT-5:30`, and with
/// `long` the zero-padded `GMT+08:00`.
fn gmt_name(offset: i32, long: bool) -> String {
    if offset == 0 {
        return "GMT".to_owned();
    }
    let sign = if offset < 0 { '-' } else { '+' };
    let (h, m) = (offset.abs() / 60, offset.abs() % 60);
    if long {
        format!("GMT{sign}{h:02}:{m:02}")
    } else if m == 0 {
        format!("GMT{sign}{h}")
    } else {
        format!("GMT{sign}{h}:{m:02}")
    }
}

/// The name `style` writes a zone by: the abbreviation (`EST`) or long name
/// (`Eastern Standard Time`) the locale writes where it has one, else the
/// offset (`GMT+5:30`, `GMT+05:30`).
fn zone_name(
    zone: Zone,
    offset: i32,
    abbr: Option<&str>,
    long: Option<&str>,
    style: ZoneName,
) -> String {
    if zone == Zone::Utc {
        return "UTC".to_owned();
    }
    match style {
        ZoneName::Short | ZoneName::ShortGeneric | ZoneName::LongGeneric => abbr
            .filter(|a| !a.is_empty())
            .map_or_else(|| gmt_name(offset, false), str::to_owned),
        ZoneName::Long => long
            .filter(|name| !name.is_empty())
            .map_or_else(|| gmt_name(offset, true), str::to_owned),
        ZoneName::ShortOffset => gmt_name(offset, false),
        ZoneName::LongOffset => gmt_name(offset, true),
    }
}

/// The parts of the time `ms` (milliseconds since the epoch), written
/// `offset` minutes east of UTC (the zone's offset at that time), the zone
/// named by `abbr` where it has one (a named zone's: `EST`) and by `long`
/// where the data has that (`Eastern Standard Time`). A second's fraction
/// follows the language's decimal separator. The fields' digits and the
/// offset's are the numbering system's; the names are the language's as
/// they are, a Korean month keeping the `1` of `1월` under `-u-nu-fullwide`.
pub(crate) fn format(
    ms: f64,
    offset: i32,
    zone: Zone,
    abbr: Option<&str>,
    long: Option<&str>,
    f: &Format,
    locale: &Locale,
) -> Vec<Part> {
    let (dates, numbers) = (&locale.dates, &locale.numbers);
    let c = civil(ms + f64::from(offset) * 60_000.0);
    let mut parts = Vec::new();
    let calendar = Calendar::resolve(f.calendar.or(locale.calendar), dates);
    let date = date_parts(&c, f, calendar, dates, numbers);
    let time = time_parts(&c, f, locale, zone, offset, abbr, long);
    let has_date = !date.is_empty();
    parts.extend(date);
    if has_date && !time.is_empty() {
        literal(&mut parts, &dates.date_time_sep);
    }
    parts.extend(time);
    parts
}

fn literal(parts: &mut Vec<Part>, text: &str) {
    if text.is_empty() {
        return;
    }
    match parts.last_mut() {
        Some(last) if last.kind == "literal" => last.value.push_str(text),
        _ => parts.push(Part {
            kind: "literal",
            value: text.to_owned(),
        }),
    }
}

fn field(parts: &mut Vec<Part>, kind: &'static str, value: String) {
    parts.push(Part { kind, value });
}

/// The first character of `name`, past a CJK weekday's prefix (`周五`:
/// `五`). A month that is a number with a unit (`10월`) has no narrower
/// form.
fn narrow(name: &str) -> String {
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        return name.to_owned();
    }
    let name = name
        .trim_start_matches("星期")
        .trim_start_matches('周')
        .trim_start_matches('週')
        .trim_matches(['(', ')']);
    name.chars().next().map(String::from).unwrap_or_default()
}

fn date_parts(
    c: &Civil,
    f: &Format,
    calendar: Calendar,
    dates: &Dates,
    numbers: &Numbers,
) -> Vec<Part> {
    // Languages without names here borrow English ones.
    let names = dates.names.as_ref().unwrap_or_else(|| english_names());
    let mut parts = Vec::new();
    let buddhist = calendar == Calendar::Buddhist;
    let year = if buddhist { c.year + 543 } else { c.year };
    let text_month = matches!(f.month, Some(Month::Text(_)));
    let template = match (text_month, &dates.text) {
        (true, Some(text)) => match (f.month, &dates.text_long) {
            (Some(Month::Text(Text::Long)), Some(long)) => long,
            _ => text,
        },
        _ => match (f.date_style, &dates.short) {
            (Some("short"), Some(short)) => short,
            _ => &dates.numeric,
        },
    };
    // Chinese, Japanese and Korean separators are units (`年`): kept after
    // the last field too.
    let attach = dates.cjk;
    let fields: Vec<(Field, &str)> = template
        .iter()
        .filter(|(field, _)| match field {
            Field::Year => f.year.is_some(),
            Field::Month => f.month.is_some(),
            Field::Day => f.day.is_some(),
        })
        .map(|(field, sep)| (*field, sep.as_str()))
        .collect();
    // A month alone is written by its stand-alone name where the language
    // has one (Chinese `十月`, its narrow `10`), without the unit after it.
    let alone_month = match (fields.as_slice(), f.month) {
        ([(Field::Month, _)], Some(Month::Text(Text::Long))) => names.months_alone.as_ref(),
        ([(Field::Month, _)], Some(Month::Text(Text::Narrow))) => names.months_narrow.as_ref(),
        _ => None,
    };
    if let Some(alone) = alone_month {
        field(&mut parts, "month", alone[c.month as usize - 1].clone());
    }
    for (i, (kind, sep)) in fields.iter().enumerate() {
        if alone_month.is_some() {
            break;
        }
        match kind {
            Field::Year => {
                // The Buddhist era goes before a year alone and in the
                // full style (`พ.ศ. 2569`).
                if buddhist && (fields.len() == 1 || f.date_style == Some("full")) {
                    field(&mut parts, "era", dates.buddhist_era.clone());
                    literal(&mut parts, " ");
                }
                let style = f.year.unwrap_or(Num::Numeric);
                field(&mut parts, "year", numbers.in_digits(num(year, style)));
            }
            Field::Month => {
                // Only a number takes the numbering system's digits: a
                // name keeps its own (`1월`).
                let value = match f.month {
                    // Chinese and Japanese: a month with a name is its
                    // number and the unit after it.
                    Some(Month::Text(_))
                        if dates.cjk && names.months[c.month as usize - 1].is_empty() =>
                    {
                        numbers.in_digits(c.month.to_string())
                    }
                    // Without names: written as a number.
                    Some(Month::Text(_)) if dates.text.is_none() => {
                        numbers.in_digits(c.month.to_string())
                    }
                    Some(Month::Text(Text::Long)) => names.months[c.month as usize - 1].to_owned(),
                    Some(Month::Text(Text::Short)) => {
                        names.months_short[c.month as usize - 1].to_owned()
                    }
                    Some(Month::Text(Text::Narrow)) => match &names.months_narrow {
                        Some(narrow) => narrow[c.month as usize - 1].clone(),
                        None => narrow(&names.months_short[c.month as usize - 1]).to_uppercase(),
                    },
                    Some(Month::Num(style)) => numbers.in_digits(num(c.month, style)),
                    None => String::new(),
                };
                field(&mut parts, "month", value);
            }
            Field::Day => {
                let style = f.day.unwrap_or(Num::Numeric);
                field(&mut parts, "day", numbers.in_digits(num(c.day, style)));
            }
        }
        if attach || i + 1 < fields.len() {
            literal(&mut parts, sep);
        }
    }
    if attach {
        // `2026/10/` (year and month), `2026년 10월 `: the separator goes.
        if let Some(last) = parts.last_mut().filter(|p| p.kind == "literal") {
            let trimmed = last.value.trim_end_matches([' ', '/', '-', ',']).to_owned();
            if trimmed.is_empty() {
                parts.pop();
            } else {
                last.value = trimmed;
            }
        }
    }
    if let Some(style) = f.weekday {
        let i = c.weekday as usize;
        let name = match style {
            Text::Long => names.weekdays[i].to_owned(),
            Text::Short => names.weekdays_short[i].to_owned(),
            Text::Narrow => narrow(&names.weekdays_short[i]),
        };
        // A short weekday standing alone loses the parentheses it has in a
        // date (`金`, `(金)`).
        let name = if parts.is_empty() {
            name.trim_matches(['(', ')']).to_owned()
        } else {
            name
        };
        let weekday = Part {
            kind: "weekday",
            value: name,
        };
        if parts.is_empty() {
            parts.push(weekday);
        } else if dates.weekday_first {
            let mut out = vec![weekday];
            literal(&mut out, &dates.weekday_sep);
            out.append(&mut parts);
            parts = out;
        } else {
            literal(&mut parts, &dates.weekday_sep);
            parts.push(weekday);
        }
    }
    parts
}

fn time_parts(
    c: &Civil,
    f: &Format,
    locale: &Locale,
    zone: Zone,
    offset: i32,
    abbr: Option<&str>,
    long: Option<&str>,
) -> Vec<Part> {
    let (dates, numbers) = (&locale.dates, &locale.numbers);
    let mut parts = Vec::new();
    let cycle = f.cycle(dates);
    let twelve = matches!(cycle, HourCycle::H11 | HourCycle::H12);
    let mut clock = Vec::new();
    if let Some(style) = f.hour {
        let h = c.hour;
        let value = match cycle {
            HourCycle::H23 => h,
            HourCycle::H24 if h == 0 => 24,
            HourCycle::H24 => h,
            HourCycle::H12 if h.is_multiple_of(12) => 12,
            HourCycle::H12 => h % 12,
            HourCycle::H11 => h % 12,
        };
        let pad = style == Num::TwoDigit || (!twelve && dates.pad_hour24 && f.minute.is_some());
        field(
            &mut clock,
            "hour",
            numbers.in_digits(if pad { pad2(value) } else { value.to_string() }),
        );
    }
    if let Some(style) = f.minute {
        if !clock.is_empty() {
            literal(&mut clock, ":");
        }
        let value = if f.hour.is_some() {
            pad2(c.minute)
        } else {
            num(c.minute, style)
        };
        field(&mut clock, "minute", numbers.in_digits(value));
    }
    if let Some(style) = f.second {
        if !clock.is_empty() {
            literal(&mut clock, ":");
        }
        let value = if f.minute.is_some() {
            pad2(c.second)
        } else {
            num(c.second, style)
        };
        field(&mut clock, "second", numbers.in_digits(value));
    }
    if f.fraction > 0 {
        if !clock.is_empty() {
            literal(&mut clock, &numbers.decimal);
        }
        let digits = format!("{:03}", c.millisecond);
        field(
            &mut clock,
            "fractionalSecond",
            numbers.in_digits(digits[..usize::from(f.fraction.min(3))].to_owned()),
        );
    }
    if clock.is_empty() {
        if let Some(style) = f.zone_name {
            field(
                &mut parts,
                "timeZoneName",
                numbers.in_digits(zone_name(zone, offset, abbr, long, style)),
            );
        }
        return parts;
    }
    let alone = f.hour.is_some() && f.minute.is_none() && f.second.is_none();
    if twelve && f.hour.is_some() {
        let period = Part {
            kind: "dayPeriod",
            value: if c.hour < 12 { &dates.am } else { &dates.pm }.clone(),
        };
        if dates.period_first {
            parts.push(period);
            literal(&mut parts, &dates.period_space);
            parts.extend(clock);
            if alone {
                literal(&mut parts, dates.hour_suffix.trim_start());
            }
        } else {
            parts.extend(clock);
            literal(&mut parts, &dates.period_space);
            parts.push(period);
        }
    } else {
        parts.extend(clock);
        if alone {
            literal(&mut parts, &dates.hour_suffix);
        }
    }
    if let Some(style) = f.zone_name {
        literal(&mut parts, " ");
        field(
            &mut parts,
            "timeZoneName",
            numbers.in_digits(zone_name(zone, offset, abbr, long, style)),
        );
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::format::locale::resolve;

    /// 2026-10-16 (a Friday) 15:04:05.678 UTC.
    const T: f64 = 1_792_163_045_678.0;

    fn fmt(tag: &str, f: Format) -> String {
        let locale = resolve(&[tag.to_owned()], "en-US");
        format(T, 0, Zone::Utc, None, None, &f, &locale)
            .into_iter()
            .map(|p| p.value)
            .collect()
    }

    const DATE: Format = Format {
        weekday: None,
        year: Some(Num::Numeric),
        month: Some(Month::Num(Num::Numeric)),
        day: Some(Num::Numeric),
        hour: None,
        minute: None,
        second: None,
        fraction: 0,
        hour_cycle: None,
        zone_name: None,
        calendar: None,
        date_style: None,
    };

    const TIME: Format = Format {
        weekday: None,
        year: None,
        month: None,
        day: None,
        hour: Some(Num::Numeric),
        minute: Some(Num::Numeric),
        second: Some(Num::Numeric),
        fraction: 0,
        hour_cycle: None,
        zone_name: None,
        calendar: None,
        date_style: None,
    };

    #[test]
    fn days_follow_the_gregorian_calendar() {
        let c = civil(T);
        assert_eq!((c.year, c.month, c.day, c.weekday), (2026, 10, 16, 5));
        assert_eq!((c.hour, c.minute, c.second, c.millisecond), (15, 4, 5, 678));
        let epoch = civil(0.0);
        assert_eq!(
            (epoch.year, epoch.month, epoch.day, epoch.weekday),
            (1970, 1, 1, 4)
        );
        let before = civil(-1.0);
        assert_eq!(
            (before.year, before.month, before.day, before.hour),
            (1969, 12, 31, 23)
        );
        let leap = civil(951_782_400_000.0);
        assert_eq!((leap.year, leap.month, leap.day), (2000, 2, 29));
    }

    #[test]
    fn numeric_dates_in_the_locales_order() {
        assert_eq!(fmt("en-US", DATE), "10/16/2026");
        assert_eq!(fmt("en-GB", DATE), "16/10/2026");
        assert_eq!(fmt("de-DE", DATE), "16.10.2026");
        assert_eq!(fmt("ja-JP", DATE), "2026/10/16");
        assert_eq!(fmt("ko-KR", DATE), "2026. 10. 16.");
        assert_eq!(fmt("sv-SE", DATE), "2026-10-16");
        let month_day = Format { year: None, ..DATE };
        assert_eq!(fmt("en-US", month_day), "10/16");
        let two = Format {
            year: Some(Num::TwoDigit),
            month: Some(Month::Num(Num::TwoDigit)),
            day: Some(Num::TwoDigit),
            ..DATE
        };
        assert_eq!(fmt("en-US", two), "10/16/26");
    }

    #[test]
    fn dates_with_names() {
        let long = Format {
            weekday: Some(Text::Long),
            month: Some(Month::Text(Text::Long)),
            ..DATE
        };
        assert_eq!(fmt("en-US", long), "Friday, October 16, 2026");
        assert_eq!(fmt("de-DE", long), "Freitag, 16. Oktober 2026");
        assert_eq!(fmt("fr-FR", long), "vendredi 16 octobre 2026");
        assert_eq!(fmt("es-ES", long), "viernes, 16 de octubre de 2026");
        assert_eq!(fmt("zh-CN", long), "2026年10月16日星期五");
        assert_eq!(fmt("ja-JP", long), "2026年10月16日金曜日");
        assert_eq!(fmt("ko-KR", long), "2026년 10월 16일 금요일");
        let short = Format {
            month: Some(Month::Text(Text::Short)),
            ..DATE
        };
        assert_eq!(fmt("en-US", short), "Oct 16, 2026");
        assert_eq!(fmt("en-GB", short), "16 Oct 2026");
        let month_year = Format { day: None, ..short };
        assert_eq!(fmt("en-US", month_year), "Oct 2026");
        assert_eq!(
            fmt(
                "zh-CN",
                Format {
                    day: None,
                    ..month_year
                }
            ),
            "2026年10月"
        );
        let weekday = Format {
            weekday: Some(Text::Short),
            ..Format::default()
        };
        assert_eq!(fmt("en-US", weekday), "Fri");
        assert_eq!(fmt("ja-JP", weekday), "金");
    }

    #[test]
    fn dates_with_names_in_more_languages() {
        let long = Format {
            month: Some(Month::Text(Text::Long)),
            ..DATE
        };
        let short = Format {
            month: Some(Month::Text(Text::Short)),
            ..DATE
        };
        // As browsers format them, but Russian's year without its " г.";
        // Thai's in the Buddhist calendar.
        for (tag, long_date, short_date) in [
            ("tr-TR", "16 Ekim 2026", "16 Eki 2026"),
            ("ru-RU", "16 октября 2026", "16 окт. 2026"),
            ("pl-PL", "16 października 2026", "16 paź 2026"),
            ("sv-SE", "16 oktober 2026", "16 okt. 2026"),
            ("id-ID", "16 Oktober 2026", "16 Okt 2026"),
            ("vi-VN", "16 tháng 10 2026", "16 thg 10, 2026"),
            ("hi-IN", "16 अक्टूबर, 2026", "16 अक्टू॰ 2026"),
            ("th-TH", "16 ตุลาคม 2569", "16 ต.ค. 2569"),
        ] {
            assert_eq!(fmt(tag, long), long_date, "{tag}");
            assert_eq!(fmt(tag, short), short_date, "{tag}");
        }
    }

    /// Each row of #4645's dates as Node 26 (ICU 78.3, CLDR 48) writes it,
    /// `timeZone: "UTC"`.
    #[test]
    fn thai_dates_are_in_the_buddhist_calendar() {
        // `supplementalData.xml` `calendarPreference`: TH `buddhist gregorian`.
        assert_eq!(fmt("th-TH", DATE), "16/10/2569");
        assert_eq!(fmt("th", DATE), "16/10/2569");
        let two = Format {
            year: Some(Num::TwoDigit),
            month: Some(Month::Num(Num::TwoDigit)),
            day: Some(Num::TwoDigit),
            ..DATE
        };
        assert_eq!(fmt("th-TH", two), "16/10/69");
        let month_year = Format { day: None, ..DATE };
        assert_eq!(fmt("th-TH", month_year), "10/2569");
        // The era goes before a year standing alone.
        let year = Format {
            year: Some(Num::Numeric),
            ..Format::default()
        };
        assert_eq!(fmt("th-TH", year), "พ.ศ. 2569");
        let year2 = Format {
            year: Some(Num::TwoDigit),
            ..Format::default()
        };
        assert_eq!(fmt("th-TH", year2), "พ.ศ. 69");
        let long_month_year = Format {
            month: Some(Month::Text(Text::Long)),
            day: None,
            ..DATE
        };
        assert_eq!(fmt("th-TH", long_month_year), "ตุลาคม 2569");
        // `dateStyle: "full"` writes it too; Thai's `วันศุกร์ที่ ` is not
        // modelled, so the weekday keeps its comma.
        let full = Format {
            weekday: Some(Text::Long),
            month: Some(Month::Text(Text::Long)),
            date_style: Some("full"),
            ..DATE
        };
        assert_eq!(fmt("th-TH", full), "วันศุกร์, 16 ตุลาคม พ.ศ. 2569");
        // `-u-ca-gregory` and the `calendar` option ask for Gregorian dates.
        assert_eq!(fmt("th-TH-u-ca-gregory", DATE), "16/10/2026");
        let gregory = Format {
            calendar: Some(Calendar::Gregory),
            ..DATE
        };
        assert_eq!(fmt("th-TH", gregory), "16/10/2026");
        // A language without the era's name stays Gregorian.
        let buddhist = Format {
            calendar: Some(Calendar::Buddhist),
            ..DATE
        };
        assert_eq!(fmt("en-US", buddhist), "10/16/2026");
        assert_eq!(fmt("en-US-u-ca-buddhist", DATE), "10/16/2026");
    }

    /// `fa_AF.xml` `yMd` (gregorian) is `M/d/y`; its `dateFormatLength`
    /// `short` keeps Persian's `y/M/d`.
    #[test]
    fn dari_numeric_dates_put_the_month_first() {
        assert_eq!(fmt("fa-AF-u-ca-gregory", DATE), "۱۰/۱۶/۲۰۲۶");
        // Node's default for `fa-AF` is the Persian calendar, which is not
        // here: the Gregorian date in the same order.
        assert_eq!(fmt("fa-AF", DATE), "۱۰/۱۶/۲۰۲۶");
        let two = Format {
            year: Some(Num::TwoDigit),
            month: Some(Month::Num(Num::TwoDigit)),
            day: Some(Num::TwoDigit),
            ..DATE
        };
        assert_eq!(fmt("fa-AF", two), "۱۰/۱۶/۲۶");
        assert_eq!(fmt("fa-AF", Format { day: None, ..DATE }), "۱۰/۲۰۲۶");
        assert_eq!(fmt("fa-AF", Format { year: None, ..DATE }), "۱۰/۱۶");
        let short = Format {
            date_style: Some("short"),
            ..DATE
        };
        assert_eq!(fmt("fa-AF", short), "۲۰۲۶/۱۰/۱۶");
        assert_eq!(fmt("fa-IR", DATE), "۲۰۲۶/۱۰/۱۶");
    }

    /// `vi.xml`'s stand-alone narrow months inherit root's numbers.
    #[test]
    fn vietnamese_narrow_months_are_numbers() {
        let month = Format {
            month: Some(Month::Text(Text::Narrow)),
            ..Format::default()
        };
        assert_eq!(fmt("vi", month), "10");
        assert_eq!(fmt("vi-VN", month), "10");
        let day = Format {
            day: Some(Num::Numeric),
            ..month
        };
        assert_eq!(fmt("vi", day), "16 10");
        assert_eq!(
            fmt(
                "vi",
                Format {
                    month: Some(Month::Text(Text::Narrow)),
                    ..DATE
                }
            ),
            "16 10, 2026"
        );
    }

    /// `zh.xml`'s wide month is `十月`; standing alone a long month is
    /// written by it and a narrow one is the bare number. In a date both are
    /// the number and `月`, and Traditional Chinese keeps `10月`.
    #[test]
    fn traditional_chinese_regions_use_traditional_hour_suffix() {
        let hour24 = Format {
            hour: Some(Num::Numeric),
            hour_cycle: Some(HourCycle::H23),
            ..Format::default()
        };
        assert_eq!(fmt("zh-TW", hour24), "15時");
        assert_eq!(fmt("zh-HK", hour24), "15時");
        assert_eq!(fmt("zh-MO", hour24), "15時");
        assert_eq!(fmt("zh-CN", hour24), "15时");
        assert_eq!(fmt("zh-SG", hour24), "15时");
    }

    #[test]
    fn chinese_months_standing_alone() {
        let long = Format {
            month: Some(Month::Text(Text::Long)),
            ..Format::default()
        };
        assert_eq!(fmt("zh-CN", long), "十月");
        assert_eq!(fmt("zh", long), "十月");
        assert_eq!(fmt("zh-TW", long), "10月");
        assert_eq!(fmt("zh-HK", long), "10月");
        assert_eq!(fmt("zh-SG", long), "10月");
        assert_eq!(fmt("ja-JP", long), "10月");
        let short = Format {
            month: Some(Month::Text(Text::Short)),
            ..Format::default()
        };
        assert_eq!(fmt("zh-CN", short), "10月");
        let narrow = Format {
            month: Some(Month::Text(Text::Narrow)),
            ..Format::default()
        };
        assert_eq!(fmt("zh-CN", narrow), "10");
        assert_eq!(fmt("zh-TW", narrow), "10");
        assert_eq!(fmt("zh-SG", narrow), "10月");
        assert_eq!(fmt("ja-JP", narrow), "10月");
        assert_eq!(
            fmt(
                "zh-CN",
                Format {
                    month: Some(Month::Text(Text::Long)),
                    ..DATE
                }
            ),
            "2026年10月16日"
        );
        assert_eq!(
            fmt(
                "zh-CN",
                Format {
                    month: Some(Month::Text(Text::Narrow)),
                    ..DATE
                }
            ),
            "2026年10月16日"
        );
        assert_eq!(
            fmt(
                "zh-CN",
                Format {
                    day: Some(Num::Numeric),
                    ..long
                }
            ),
            "10月16日"
        );
    }

    #[test]
    fn turkish_weekdays_follow_the_date() {
        let long = Format {
            weekday: Some(Text::Long),
            month: Some(Month::Text(Text::Long)),
            ..DATE
        };
        assert_eq!(fmt("tr-TR", long), "16 Ekim 2026 Cuma");
        let short = Format {
            weekday: Some(Text::Short),
            month: Some(Month::Text(Text::Short)),
            ..DATE
        };
        assert_eq!(fmt("tr-TR", short), "16 Eki 2026 Cum");
        let numeric = Format {
            weekday: Some(Text::Long),
            ..DATE
        };
        assert_eq!(fmt("tr-TR", numeric), "16.10.2026 Cuma");
    }

    /// Persian as ICU 78 formats it in the Gregorian calendar
    /// (`fa-IR-u-ca-gregory`): `۲۰۲۶/۱۰/۱۶`, `۱۶ اکتبر ۲۰۲۶`,
    /// `جمعه ۱۶ اکتبر ۲۰۲۶`, and unpadded 24-hour times, in its own
    /// digits. Dari writes its month names. Every value is ICU 78's but
    /// the zone's name, which stays English. Native Shell joins a date
    /// and a time with the language's one separator, which is ICU's after
    /// a short month (`both`): ICU writes an ASCII comma after a numeric
    /// date and `ساعت` after a long month.
    #[test]
    fn persian_dates_like_browsers() {
        assert_eq!(fmt("fa-IR", DATE), "۲۰۲۶/۱۰/۱۶");
        let two = Format {
            year: Some(Num::TwoDigit),
            month: Some(Month::Num(Num::TwoDigit)),
            day: Some(Num::TwoDigit),
            ..DATE
        };
        assert_eq!(fmt("fa-IR", two), "۲۶/۱۰/۱۶");
        let month = Format {
            month: Some(Month::Text(Text::Long)),
            ..DATE
        };
        assert_eq!(fmt("fa-IR", month), "۱۶ اکتبر ۲۰۲۶");
        assert_eq!(fmt("fa-AF", month), "۱۶ اکتوبر ۲۰۲۶");
        let long = Format {
            weekday: Some(Text::Long),
            ..month
        };
        assert_eq!(fmt("fa-IR", long), "جمعه ۱۶ اکتبر ۲۰۲۶");
        let narrow = Format {
            weekday: Some(Text::Narrow),
            month: Some(Month::Text(Text::Narrow)),
            ..DATE
        };
        assert_eq!(fmt("fa-IR", narrow), "ج ۱۶ ا ۲۰۲۶");
        assert_eq!(fmt("fa-IR", TIME), "۱۵:۰۴:۰۵");
        let h12 = Format {
            hour_cycle: Some(HourCycle::H12),
            second: None,
            ..TIME
        };
        assert_eq!(fmt("fa-IR", h12), "۳:۰۴ ب.ظ.");
        let both = Format {
            month: Some(Month::Text(Text::Short)),
            hour: Some(Num::Numeric),
            minute: Some(Num::Numeric),
            second: Some(Num::Numeric),
            ..DATE
        };
        assert_eq!(fmt("fa-IR", both), "۱۶ اکتبر ۲۰۲۶، ۱۵:۰۴:۰۵");
        // After a long month a browser writes `ساعت` in place of the comma.
        assert_eq!(
            fmt(
                "fa-IR",
                Format {
                    month: Some(Month::Text(Text::Long)),
                    ..both
                }
            ),
            "۱۶ اکتبر ۲۰۲۶، ۱۵:۰۴:۰۵"
        );
        let hour = Format {
            minute: None,
            second: None,
            ..TIME
        };
        assert_eq!(fmt("fa-IR", hour), "۱۵");
        let fraction = Format {
            fraction: 2,
            ..TIME
        };
        assert_eq!(fmt("fa-IR", fraction), "۱۵:۰۴:۰۵٫۶۷");
        let locale = resolve(&["fa-IR".to_owned()], "en-US");
        // The morning's day period.
        let text: String = format(
            T - 12.0 * 3_600_000.0,
            0,
            Zone::Utc,
            None,
            None,
            &h12,
            &locale,
        )
        .into_iter()
        .map(|p| p.value)
        .collect();
        assert_eq!(text, "۳:۰۴ ق.ظ.");
        // A zone's name keeps its English and takes the digits.
        let zone = Format {
            zone_name: Some(ZoneName::LongOffset),
            ..TIME
        };
        let text: String = format(T, 210, Zone::Offset(210), None, None, &zone, &locale)
            .into_iter()
            .map(|p| p.value)
            .collect();
        assert_eq!(text, "۱۸:۳۴:۰۵ GMT+۰۳:۳۰");
    }

    /// A tag's numbering system (`-u-nu-`) writes the fields' digits, the
    /// fraction's separator and a zone's offset; names keep their own digits,
    /// as Node 26 (ICU 78.3) writes them (Persian in the Gregorian calendar,
    /// which is all this formats).
    #[test]
    fn a_tags_numbering_system_writes_the_fields_digits() {
        assert_eq!(fmt("fa-u-nu-latn", DATE), "2026/10/16");
        assert_eq!(fmt("fa-u-nu-arab", DATE), "٢٠٢٦/١٠/١٦");
        assert_eq!(fmt("fa-u-nu-beng", DATE), "২০২৬/১০/১৬");
        assert_eq!(fmt("en-US-u-nu-arab", DATE), "١٠/١٦/٢٠٢٦");
        assert_eq!(fmt("en-US-u-nu-arabext", DATE), "۱۰/۱۶/۲۰۲۶");
        assert_eq!(fmt("en-US-u-nu-roman", DATE), "10/16/2026");
        assert_eq!(fmt("de-DE-u-nu-beng", DATE), "১৬.১০.২০২৬");
        assert_eq!(fmt("zh-CN-u-nu-hanidec", DATE), "二〇二六/一〇/一六");
        assert_eq!(fmt("zh-CN-u-nu-fullwide", DATE), "２０２６/１０/１６");
        assert_eq!(fmt("ja-JP-u-nu-fullwide", DATE), "２０２６/１０/１６");
        assert_eq!(fmt("hi-u-nu-deva", DATE), "१६/१०/२०२६");
        assert_eq!(fmt("sv-u-nu-arabext", DATE), "۲۰۲۶-۱۰-۱۶");
        assert_eq!(fmt("vi-u-nu-fullwide", DATE), "１６/１０/２０２６");

        let long = Format {
            month: Some(Month::Text(Text::Long)),
            ..DATE
        };
        assert_eq!(fmt("fa-u-nu-latn", long), "16 اکتبر 2026");
        assert_eq!(fmt("fa-u-nu-arab", long), "١٦ اکتبر ٢٠٢٦");
        assert_eq!(fmt("en-US-u-nu-arab", long), "October ١٦, ٢٠٢٦");
        assert_eq!(fmt("de-DE-u-nu-beng", long), "১৬. Oktober ২০২৬");
        // Korean's and Vietnamese's month names are names: they keep the
        // Latin digit in them.
        assert_eq!(fmt("ko-KR", long), "2026년 10월 16일");
        assert_eq!(fmt("ko-KR-u-nu-fullwide", long), "２０２６년 10월 １６일");
        assert_eq!(fmt("ko-KR-u-nu-hanidec", long), "二〇二六년 10월 一六일");
        let narrow = Format {
            month: Some(Month::Text(Text::Narrow)),
            ..DATE
        };
        assert_eq!(fmt("ko-KR", narrow), "2026년 10월 16일");
        assert_eq!(fmt("ko-KR-u-nu-arabext", narrow), "۲۰۲۶년 10월 ۱۶일");
        let month = Format {
            month: Some(Month::Text(Text::Long)),
            ..Default::default()
        };
        assert_eq!(fmt("ko-KR-u-nu-fullwide", month), "10월");
        let day = Format {
            day: Some(Num::Numeric),
            month: Some(Month::Text(Text::Long)),
            ..Default::default()
        };
        assert_eq!(fmt("vi-VN-u-nu-fullwide", day), "１６ tháng 10");
        // A Chinese and a Japanese month with a name is its number and a
        // unit: it takes the digits.
        assert_eq!(fmt("zh-CN-u-nu-hanidec", long), "二〇二六年一〇月一六日");
        assert_eq!(fmt("ja-JP-u-nu-fullwide", long), "２０２６年１０月１６日");

        assert_eq!(fmt("fa-u-nu-latn", TIME), "15:04:05");
        assert_eq!(fmt("fa-u-nu-arab", TIME), "١٥:٠٤:٠٥");
        assert_eq!(fmt("en-US-u-nu-arab", TIME), "٣:٠٤:٠٥ PM");
        // The fraction follows the system's decimal separator.
        let fraction = Format {
            fraction: 3,
            ..TIME
        };
        assert_eq!(fmt("fa-u-nu-arab", fraction), "١٥:٠٤:٠٥٫٦٧٨");
        assert_eq!(fmt("sv-u-nu-arabext", fraction), "۱۵:۰۴:۰۵,۶۷۸");
        assert_eq!(fmt("de-DE-u-nu-beng", fraction), "১৫:০৪:০৫,৬৭৮");
        assert_eq!(fmt("fa-u-nu-latn", fraction), "15:04:05.678");

        // A zone's name is English and takes the digits.
        let zone = Format {
            zone_name: Some(ZoneName::LongOffset),
            ..TIME
        };
        let offset = |tag: &str| {
            let locale = resolve(&[tag.to_owned()], "en-US");
            format(T, 210, Zone::Offset(210), None, None, &zone, &locale)
                .into_iter()
                .map(|p| p.value)
                .collect::<String>()
        };
        assert_eq!(offset("fa-u-nu-latn"), "18:34:05 GMT+03:30");
        assert_eq!(offset("fa-u-nu-arab"), "١٨:٣٤:٠٥ GMT+٠٣:٣٠");
        assert_eq!(
            offset("en-US-u-nu-fullwide"),
            "６:３４:０５ PM GMT+０３:３０"
        );
    }

    #[test]
    fn times_in_12_and_24_hours() {
        assert_eq!(fmt("en-US", TIME), "3:04:05 PM");
        assert_eq!(fmt("en-GB", TIME), "15:04:05");
        assert_eq!(fmt("de-DE", TIME), "15:04:05");
        assert_eq!(fmt("ko-KR", TIME), "오후 3:04:05");
        assert_eq!(fmt("ja-JP", TIME), "15:04:05");
        assert_eq!(fmt("es-MX", TIME), "3:04:05\u{a0}p.\u{a0}m.");
        let h23 = Format {
            hour_cycle: Some(HourCycle::H23),
            ..TIME
        };
        assert_eq!(fmt("en-US", h23), "15:04:05");
        let h12 = Format {
            hour_cycle: Some(HourCycle::H12),
            hour: Some(Num::TwoDigit),
            second: None,
            ..TIME
        };
        assert_eq!(fmt("de-DE", h12), "03:04 PM");
        assert_eq!(fmt("zh-CN", h12), "下午03:04");
        let hour = Format {
            minute: None,
            second: None,
            ..TIME
        };
        assert_eq!(fmt("en-US", hour), "3 PM");
        assert_eq!(fmt("de-DE", hour), "15 Uhr");
        let fraction = Format {
            fraction: 2,
            hour_cycle: Some(HourCycle::H23),
            ..TIME
        };
        assert_eq!(fmt("en-US", fraction), "15:04:05.67");
        // After the language's decimal separator, as browsers write it.
        assert_eq!(fmt("de-DE", fraction), "15:04:05,67");
        let zone = Format {
            zone_name: Some(ZoneName::Short),
            ..TIME
        };
        assert_eq!(fmt("en-US", zone), "3:04:05 PM UTC");
        let both = Format {
            hour: TIME.hour,
            minute: TIME.minute,
            second: TIME.second,
            ..DATE
        };
        assert_eq!(fmt("en-US", both), "10/16/2026, 3:04:05 PM");
        assert_eq!(fmt("ja-JP", both), "2026/10/16 15:04:05");
        assert_eq!(fmt("ko-KR", both), "2026. 10. 16. 오후 3:04:05");
    }

    #[test]
    fn offsets_shift_the_fields() {
        let locale = resolve(&["en-GB".to_owned()], "en-US");
        let text: String = format(
            T,
            8 * 60,
            Zone::Offset(480),
            None,
            None,
            &Format {
                zone_name: Some(ZoneName::Short),
                ..TIME
            },
            &locale,
        )
        .into_iter()
        .map(|p| p.value)
        .collect();
        assert_eq!(text, "23:04:05 GMT+8");
    }
}
