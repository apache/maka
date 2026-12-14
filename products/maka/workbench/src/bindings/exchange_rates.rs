/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use nsh_core::element::{JsHost, JsIn, JsKind, JsOwned, JsValue, PropError, TsTypes};
use nsh_core::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PRIMARY_URL: &str = "https://open.er-api.com/v6/latest/USD";
const FALLBACK_URL: &str = "https://api.frankfurter.dev/v2/rates?base=USD";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const BASE_CURRENCY: &str = "USD";

/// Currency code to USD-based exchange rate map, projected to JS as `Record<string, number>`.
#[derive(Clone, Debug, PartialEq)]
pub struct CurrencyRates(pub HashMap<String, f64>);

impl JsValue for CurrencyRates {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Record<string, number>".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("an object of exchange rates"));
        }
        let nsh_core::JsonValue::Object(fields) = value.to_json()? else {
            return Err(value.expected("an object of exchange rates"));
        };
        let mut rates = HashMap::with_capacity(fields.len());
        for (key, val) in fields {
            let Some(rate) = val.as_f64() else {
                return Err(PropError::expected("a finite number", &val));
            };
            rates.insert(key, rate);
        }
        Ok(Self(rates))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let object = JsOwned::new(host, host.new_object()?);
        for (code, rate) in &self.0 {
            host.set_field(object.get().raw(), code, host.new_number(*rate))?;
        }
        Ok(object)
    }
}

/// Normalized USD-based exchange rates snapshot returned to the calculator UI.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct ExchangeRates {
    pub base: String,
    pub date: String,
    pub fetched_at: u64,
    pub rates: CurrencyRates,
}

#[derive(Deserialize)]
struct OpenErApiResponse {
    result: Option<String>,
    base_code: Option<String>,
    time_last_update_unix: Option<i64>,
    time_last_update_utc: Option<String>,
    rates: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize)]
struct FrankfurterV2Entry {
    date: Option<String>,
    base: Option<String>,
    quote: Option<String>,
    rate: Option<Value>,
}

fn build_client(disable_proxy: bool) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Maka-calculator-exchange-rates");
    if disable_proxy {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| e.to_string())
}

async fn shared_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: tokio::sync::OnceCell<reqwest::Client> = tokio::sync::OnceCell::const_new();
    CLIENT
        .get_or_try_init(|| async {
            tokio::task::spawn_blocking(|| build_client(false))
                .await
                .map_err(|e| e.to_string())?
        })
        .await
}

fn now_unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn normalize_currency_code(code: &str) -> Option<String> {
    let trimmed = code.trim();
    if trimmed.len() == 3 && trimmed.bytes().all(|b| b.is_ascii_alphabetic()) {
        Some(trimmed.to_ascii_uppercase())
    } else {
        None
    }
}

fn sanitize_rates(raw: HashMap<String, f64>) -> HashMap<String, f64> {
    let mut clean = HashMap::with_capacity(raw.len() + 1);
    for (code, rate) in raw {
        if !rate.is_finite() || rate <= 0.0 {
            continue;
        }
        if let Some(normalized_code) = normalize_currency_code(&code) {
            clean.insert(normalized_code, rate);
        }
    }
    clean.insert(BASE_CURRENCY.to_string(), 1.0);
    clean
}

fn extract_rates_from_json(map: serde_json::Map<String, Value>) -> HashMap<String, f64> {
    let mut raw = HashMap::with_capacity(map.len());
    for (code, value) in map {
        if let Some(rate) = value.as_f64() {
            raw.insert(code, rate);
        }
    }
    sanitize_rates(raw)
}

/// Converts a UTC Unix timestamp in seconds to an ISO 8601 `YYYY-MM-DD` date string.
fn format_utc_date_from_unix_secs(unix_secs: i64) -> Option<String> {
    if unix_secs < 0 {
        return None;
    }
    // Howard Hinnant's civil_from_days algorithm (Gregorian calendar).
    let z = unix_secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    if !(1970..=9999).contains(&year) {
        return None;
    }
    Some(format!("{year:04}-{m:02}-{d:02}"))
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn parse_ascii_u32(segment: &str) -> Option<u32> {
    if segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    segment.parse::<u32>().ok()
}

fn is_valid_iso_date(date: &str) -> bool {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Some(year) = parse_ascii_u32(&date[0..4]) else {
        return false;
    };
    let Some(month) = parse_ascii_u32(&date[5..7]) else {
        return false;
    };
    let Some(day) = parse_ascii_u32(&date[8..10]) else {
        return false;
    };
    (1970..=9999).contains(&year)
        && (1..=12).contains(&month)
        && day >= 1
        && day <= days_in_month(year, month)
}

/// Parses an RFC 2822 UTC date string (e.g. "Fri, 13 Dec 2024 00:02:31 +0000") into `YYYY-MM-DD`.
fn parse_rfc2822_date(raw: &str) -> Option<String> {
    let after_comma = raw.split_once(',').map_or(raw, |(_, rest)| rest).trim();
    let mut parts = after_comma.split_whitespace();
    let day = parse_ascii_u32(parts.next()?)?;
    let month = match parts.next()?.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year = parse_ascii_u32(parts.next()?)?;
    if !(1970..=9999).contains(&year) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

fn parse_open_er_api(body: &[u8], fetched_at: u64) -> Result<ExchangeRates, String> {
    let payload: OpenErApiResponse =
        serde_json::from_slice(body).map_err(|e| format!("Invalid open.er-api JSON: {e}"))?;
    if payload.result.as_deref() != Some("success") {
        return Err("open.er-api did not return success".into());
    }
    match payload.base_code.as_deref() {
        Some(base) if base.eq_ignore_ascii_case(BASE_CURRENCY) => {}
        Some(base) => return Err(format!("Unexpected open.er-api base currency: {base}")),
        None => return Err("open.er-api response missing base_code".into()),
    }
    let rates_map = payload
        .rates
        .ok_or_else(|| "open.er-api response missing rates".to_string())?;
    let rates = extract_rates_from_json(rates_map);
    if rates.len() <= 1 {
        return Err("open.er-api response contained no usable exchange rates".into());
    }
    let date = payload
        .time_last_update_unix
        .and_then(format_utc_date_from_unix_secs)
        .or_else(|| {
            payload
                .time_last_update_utc
                .as_deref()
                .and_then(parse_rfc2822_date)
        })
        .or_else(|| format_utc_date_from_unix_secs((fetched_at / 1000) as i64))
        .ok_or_else(|| "open.er-api response missing valid date".to_string())?;
    Ok(ExchangeRates {
        base: BASE_CURRENCY.to_string(),
        date,
        fetched_at,
        rates: CurrencyRates(rates),
    })
}

fn parse_frankfurter_v2(body: &[u8], fetched_at: u64) -> Result<ExchangeRates, String> {
    let entries: Vec<FrankfurterV2Entry> =
        serde_json::from_slice(body).map_err(|e| format!("Invalid frankfurter v2 JSON: {e}"))?;
    let mut raw = HashMap::with_capacity(entries.len());
    let mut latest_date: Option<String> = None;

    for entry in entries {
        match entry.base.as_deref() {
            Some(base) if base.eq_ignore_ascii_case(BASE_CURRENCY) => {}
            Some(base) => return Err(format!("Unexpected frankfurter base currency: {base}")),
            None => return Err("frankfurter response entry missing base".into()),
        }
        let Some(quote) = entry.quote.as_deref().and_then(normalize_currency_code) else {
            continue;
        };
        let Some(rate) = entry.rate.and_then(|v| v.as_f64()) else {
            continue;
        };
        if !rate.is_finite() || rate <= 0.0 {
            continue;
        }
        let Some(date) = entry.date.filter(|value| is_valid_iso_date(value)) else {
            continue;
        };
        if quote != BASE_CURRENCY
            && latest_date
                .as_deref()
                .is_none_or(|current| date.as_str() > current)
        {
            latest_date = Some(date);
        }
        raw.insert(quote, rate);
    }

    let rates = sanitize_rates(raw);
    if rates.len() <= 1 {
        return Err("frankfurter response contained no usable exchange rates".into());
    }
    let date = latest_date
        .ok_or_else(|| "frankfurter response missing valid YYYY-MM-DD date".to_string())?;
    Ok(ExchangeRates {
        base: BASE_CURRENCY.to_string(),
        date,
        fetched_at,
        rates: CurrencyRates(rates),
    })
}

async fn read_bounded_body(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    if let Some(content_length) = response.content_length()
        && content_length > MAX_RESPONSE_BYTES as u64
    {
        return Err(format!(
            "Exchange rate response exceeded {MAX_RESPONSE_BYTES} byte limit"
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(format!(
                "Exchange rate response exceeded {MAX_RESPONSE_BYTES} byte limit"
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn fetch_and_parse(
    client: &reqwest::Client,
    url: &str,
    parse: impl FnOnce(&[u8]) -> Result<ExchangeRates, String>,
) -> Result<ExchangeRates, String> {
    let response = client.get(url).send().await.map_err(|e| e.to_string())?;
    // Explicitly require 2xx because reqwest::Response::error_for_status() allows 3xx through.
    let status = response.status();
    if !status.is_success() {
        return Err(format!("Unexpected HTTP status {status}"));
    }
    let body = read_bounded_body(response).await?;
    parse(&body)
}

async fn fetch_from_endpoints(
    client: &reqwest::Client,
    primary_url: &str,
    fallback_url: &str,
    fetched_at: u64,
) -> Result<ExchangeRates, String> {
    let primary_err = match fetch_and_parse(client, primary_url, |body| {
        parse_open_er_api(body, fetched_at)
    })
    .await
    {
        Ok(rates) => return Ok(rates),
        Err(err) => err,
    };
    match fetch_and_parse(client, fallback_url, |body| {
        parse_frankfurter_v2(body, fetched_at)
    })
    .await
    {
        Ok(rates) => Ok(rates),
        Err(fallback_err) => Err(format!(
            "Failed to fetch exchange rates (primary: {primary_err}; fallback: {fallback_err})"
        )),
    }
}

/// Fetches latest USD-based exchange rates from hardcoded allowlisted providers with fallback.
pub async fn fetch() -> Result<ExchangeRates, String> {
    let client = shared_client().await?;
    fetch_from_endpoints(client, PRIMARY_URL, FALLBACK_URL, now_unix_millis()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_er_api_response_and_filters_invalid_rates() {
        let json = br#"{
            "result": "success",
            "base_code": "USD",
            "time_last_update_unix": 1734048151,
            "time_last_update_utc": "Fri, 13 Dec 2024 00:02:31 +0000",
            "rates": {
                "USD": 1,
                "cny": 7.254,
                "EUR": 0.9512,
                "JPY": 152.3,
                "BAD": -5.0,
                "ZRO": 0.0,
                "STR": "7.2",
                "NUL": null,
                "TOOLONG": 2.5,
                "X1": 1.2
            }
        }"#;

        let parsed = parse_open_er_api(json, 1_734_050_000_000).expect("valid open.er-api payload");
        assert_eq!(parsed.base, "USD");
        assert_eq!(parsed.date, "2024-12-13");
        assert_eq!(parsed.fetched_at, 1_734_050_000_000);
        assert_eq!(parsed.rates.0.get("USD"), Some(&1.0));
        assert_eq!(parsed.rates.0.get("CNY"), Some(&7.254));
        assert_eq!(parsed.rates.0.get("EUR"), Some(&0.9512));
        assert_eq!(parsed.rates.0.get("JPY"), Some(&152.3));
        assert!(!parsed.rates.0.contains_key("BAD"));
        assert!(!parsed.rates.0.contains_key("ZRO"));
        assert!(!parsed.rates.0.contains_key("STR"));
        assert!(!parsed.rates.0.contains_key("NUL"));
        assert!(!parsed.rates.0.contains_key("TOOLONG"));
        assert!(!parsed.rates.0.contains_key("X1"));
    }

    #[test]
    fn parses_open_er_api_rfc2822_date_when_unix_timestamp_absent() {
        let json = br#"{
            "result": "success",
            "base_code": "USD",
            "time_last_update_utc": "Thu, 29 Feb 2024 00:00:01 +0000",
            "rates": { "USD": 1, "EUR": 0.92 }
        }"#;

        // Pass a fetched_at on a different UTC date (2026-12-13) so only RFC 2822 parsing yields 2024-02-29.
        let parsed = parse_open_er_api(json, 1_797_150_000_000).expect("valid RFC2822 fallback");
        assert_eq!(parsed.date, "2024-02-29");
    }

    #[test]
    fn rejects_open_er_api_non_success_missing_or_wrong_base() {
        let err_status = br#"{ "result": "error", "base_code": "USD", "rates": { "CNY": 7.2 } }"#;
        assert!(parse_open_er_api(err_status, 1_734_050_000_000).is_err());

        let missing_base = br#"{ "result": "success", "rates": { "CNY": 7.2 } }"#;
        assert!(parse_open_er_api(missing_base, 1_734_050_000_000).is_err());

        let wrong_base = br#"{ "result": "success", "base_code": "EUR", "rates": { "USD": 1.1 } }"#;
        assert!(parse_open_er_api(wrong_base, 1_734_050_000_000).is_err());

        let no_usable_rates =
            br#"{ "result": "success", "base_code": "USD", "rates": { "USD": 1, "CNY": -1 } }"#;
        assert!(parse_open_er_api(no_usable_rates, 1_734_050_000_000).is_err());
    }

    #[test]
    fn parses_frankfurter_v2_response_and_filters_invalid_entries() {
        let json = br#"[
            {"date":"2026-12-12","base":"USD","quote":"AAVE","rate":0.0112},
            {"date":"2026-12-12","base":"USD","quote":"cny","rate":7.271},
            {"date":"2026-12-13","base":"USD","quote":"TWD","rate":33.072},
            {"date":"2026-12-13","base":"USD","quote":"VND","rate":26041},
            {"date":"2026-12-14","base":"USD","quote":"USD","rate":1},
            {"date":"2026-12-13","base":"USD","quote":"NEG","rate":-1.2},
            {"date":"2026-12-13","base":"USD","quote":"ZRO","rate":0},
            {"date":"2026-12-13","base":"USD","quote":"BAD","rate":"oops"},
            {"date":"2026-+1-+2","base":"USD","quote":"EUR","rate":0.95}
        ]"#;

        let parsed =
            parse_frankfurter_v2(json, 1_797_150_000_000).expect("valid frankfurter v2 payload");
        assert_eq!(parsed.base, "USD");
        assert_eq!(parsed.date, "2026-12-13");
        assert_eq!(parsed.fetched_at, 1_797_150_000_000);
        assert_eq!(parsed.rates.0.get("USD"), Some(&1.0));
        assert_eq!(parsed.rates.0.get("CNY"), Some(&7.271));
        assert_eq!(parsed.rates.0.get("TWD"), Some(&33.072));
        assert_eq!(parsed.rates.0.get("VND"), Some(&26041.0));
        assert!(!parsed.rates.0.contains_key("AAVE"));
        assert!(!parsed.rates.0.contains_key("NEG"));
        assert!(!parsed.rates.0.contains_key("ZRO"));
        assert!(!parsed.rates.0.contains_key("BAD"));
        assert!(!parsed.rates.0.contains_key("EUR"));
    }

    #[test]
    fn rejects_frankfurter_v2_invalid_dates_missing_or_wrong_base() {
        let bad_date = br#"[{"date":"2024-02-30","base":"USD","quote":"CNY","rate":7.25}]"#;
        assert!(parse_frankfurter_v2(bad_date, 1_734_050_000_000).is_err());

        let signed_date = br#"[{"date":"2026-+1-+2","base":"USD","quote":"CNY","rate":7.25}]"#;
        assert!(parse_frankfurter_v2(signed_date, 1_734_050_000_000).is_err());
        assert_eq!(
            parse_rfc2822_date("Fri, +13 Dec +2024 00:00:00 +0000"),
            None
        );

        let missing_base = br#"[{"date":"2024-12-13","quote":"CNY","rate":7.25}]"#;
        assert!(parse_frankfurter_v2(missing_base, 1_734_050_000_000).is_err());

        let wrong_base = br#"[{"date":"2024-12-13","base":"EUR","quote":"USD","rate":1.1}]"#;
        assert!(parse_frankfurter_v2(wrong_base, 1_734_050_000_000).is_err());

        let empty_array = br#"[]"#;
        assert!(parse_frankfurter_v2(empty_array, 1_734_050_000_000).is_err());
    }

    #[test]
    fn rejects_malformed_json_for_both_sources() {
        assert!(parse_open_er_api(b"{not json", 1_734_050_000_000).is_err());
        assert!(parse_frankfurter_v2(b"{}", 1_734_050_000_000).is_err());
    }

    #[test]
    fn sanitize_rates_drops_nan_infinity_zero_and_negative_values() {
        let mut raw = HashMap::new();
        raw.insert("CNY".to_string(), 7.25);
        raw.insert("NAN".to_string(), f64::NAN);
        raw.insert("INF".to_string(), f64::INFINITY);
        raw.insert("NIF".to_string(), f64::NEG_INFINITY);
        raw.insert("ZRO".to_string(), 0.0);
        raw.insert("NZR".to_string(), -0.0);
        raw.insert("NEG".to_string(), -2.5);
        raw.insert("eur".to_string(), 0.95);
        raw.insert("123".to_string(), 1.5);

        let clean = sanitize_rates(raw);
        assert_eq!(clean.len(), 3);
        assert_eq!(clean.get("USD"), Some(&1.0));
        assert_eq!(clean.get("CNY"), Some(&7.25));
        assert_eq!(clean.get("EUR"), Some(&0.95));
    }

    #[test]
    fn utc_date_conversion_handles_epoch_and_leap_days() {
        assert_eq!(
            format_utc_date_from_unix_secs(0).as_deref(),
            Some("1970-01-01")
        );
        assert_eq!(
            format_utc_date_from_unix_secs(1_709_164_800).as_deref(),
            Some("2024-02-29")
        );
        assert_eq!(
            format_utc_date_from_unix_secs(1_734_048_151).as_deref(),
            Some("2024-12-13")
        );
        assert_eq!(format_utc_date_from_unix_secs(-1), None);
    }

    fn spawn_http_once_with_headers(
        status: &str,
        extra_headers: &str,
        body: Vec<u8>,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let status = status.to_string();
        let extra_headers = extra_headers.to_string();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                hits_clone.fetch_add(1, Ordering::SeqCst);
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}/"), hits)
    }

    fn spawn_http_once(status: &str, body: Vec<u8>) -> String {
        spawn_http_once_with_headers(status, "", body).0
    }

    #[tokio::test]
    async fn rejects_http_redirect_and_falls_back_without_following() {
        use std::sync::atomic::Ordering;

        let client = build_client(true).expect("test client");
        let (redirect_target, target_hits) = spawn_http_once_with_headers(
            "200 OK",
            "",
            br#"{"result":"success","base_code":"USD","time_last_update_unix":1734048151,"rates":{"CNY":999.0}}"#
                .to_vec(),
        );
        let (primary_302, primary_hits) = spawn_http_once_with_headers(
            "302 Found",
            &format!("Location: {redirect_target}\r\n"),
            Vec::new(),
        );
        let fallback_ok = spawn_http_once(
            "200 OK",
            br#"[{"date":"2026-12-13","base":"USD","quote":"CNY","rate":7.25}]"#.to_vec(),
        );

        let res = fetch_from_endpoints(&client, &primary_302, &fallback_ok, 1_797_150_000_000)
            .await
            .expect("302 primary must be rejected and fall back");
        assert_eq!(primary_hits.load(Ordering::SeqCst), 1);
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);
        assert_eq!(res.rates.0.get("CNY"), Some(&7.25));
    }

    #[tokio::test]
    async fn falls_back_when_primary_errors_or_exceeds_size_limit() {
        let client = build_client(true).expect("test client");

        // 1. Primary HTTP 503 -> falls back to Frankfurter v2.
        let primary_503 = spawn_http_once("503 Service Unavailable", b"down".to_vec());
        let fallback_ok = spawn_http_once(
            "200 OK",
            br#"[{"date":"2026-12-13","base":"USD","quote":"CNY","rate":7.25}]"#.to_vec(),
        );
        let res = fetch_from_endpoints(&client, &primary_503, &fallback_ok, 1_797_150_000_000)
            .await
            .expect("fallback succeeds");
        assert_eq!(res.date, "2026-12-13");
        assert_eq!(res.rates.0.get("CNY"), Some(&7.25));
        assert_eq!(res.rates.0.get("USD"), Some(&1.0));

        // 2. Valid open.er-api JSON padded past 256 KiB cap (with distinct CNY 9.99) -> rejected and falls back.
        let mut oversized = br#"{"result":"success","base_code":"USD","time_last_update_unix":1734048151,"rates":{"USD":1,"CNY":9.99}}"#.to_vec();
        oversized.resize(MAX_RESPONSE_BYTES + 128, b' ');
        let primary_big = spawn_http_once("200 OK", oversized);
        let fallback_ok_2 = spawn_http_once(
            "200 OK",
            br#"[{"date":"2026-12-13","base":"USD","quote":"CNY","rate":7.25}]"#.to_vec(),
        );
        let res2 = fetch_from_endpoints(&client, &primary_big, &fallback_ok_2, 1_797_150_000_000)
            .await
            .expect("fallback succeeds after oversized primary");
        assert_eq!(res2.rates.0.get("CNY"), Some(&7.25));

        // 3. Both fail -> returns descriptive combined error.
        let primary_bad = spawn_http_once("500 Internal Server Error", b"boom".to_vec());
        let fallback_bad = spawn_http_once("502 Bad Gateway", b"bad".to_vec());
        let err = fetch_from_endpoints(&client, &primary_bad, &fallback_bad, 1_797_150_000_000)
            .await
            .expect_err("both failing must error");
        assert!(err.contains("primary:"));
        assert!(err.contains("fallback:"));
    }
}
