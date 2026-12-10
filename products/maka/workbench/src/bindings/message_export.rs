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

use super::browser_export::{
    HeadlessNetworkPolicy, TempDirGuard, create_private_file, enforce_export_html_csp,
    ensure_private_dir, file_url_for_path, find_headless_browser, headless_browser_args,
    run_headless_command, sanitize_export_stem, sweep_stale_export_previews,
};
use super::note_assets;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const EXPORT_WIDTH_PX: u32 = 720;
const EXPORT_SCALE_FACTOR: &str = "2";
const MIN_EXPORT_HEIGHT_PX: u32 = 120;
// 8000 CSS px at 2x scale = 16000 physical px, staying safely under Skia's 16384px texture ceiling.
const MAX_EXPORT_HEIGHT_PX: u32 = 8000;
const FALLBACK_EXPORT_HEIGHT_PX: u32 = 1200;
const HEADLESS_RENDER_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_EXPORT_HTML_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXPORT_TEXT_BYTES: usize = 32 * 1024 * 1024;
// Raw PNG <= 32 MiB (~42.7 MiB Base64) stays below NSH's 48 MiB encoded clipboard cap.
const MAX_RENDERED_PNG_BYTES: u64 = 32 * 1024 * 1024;
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const HEIGHT_ATTR_PREFIX: &str = "data-maka-export-height=\"";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MeasuredHeight {
    height_px: u32,
    truncated: bool,
}

struct RenderedPng {
    png_bytes: Vec<u8>,
    truncated: bool,
}

fn is_valid_png(bytes: &[u8]) -> bool {
    bytes.len() >= 24 && bytes.starts_with(PNG_SIGNATURE)
}

fn validate_html_size(html: &str) -> Result<(), String> {
    if html.len() > MAX_EXPORT_HTML_BYTES {
        return Err("Message is too large to render as an image.".to_owned());
    }
    Ok(())
}

fn validate_rendered_png_len(len: u64) -> Result<(), String> {
    if len == 0 || len > MAX_RENDERED_PNG_BYTES {
        return Err(
            "Rendered image exceeded the maximum supported size — export as Markdown instead."
                .to_owned(),
        );
    }
    Ok(())
}

fn prepare_render_html(raw_html: &str) -> Result<String, String> {
    validate_html_size(raw_html)?;
    enforce_export_html_csp(raw_html, "")
}

fn find_closing_body_tag(html: &str) -> Option<usize> {
    let lower = html.to_ascii_lowercase();
    lower.rfind("</body>")
}

fn prepare_measure_html(raw_html: &str, nonce: &str) -> Result<String, String> {
    validate_html_size(raw_html)?;
    let hardened = enforce_export_html_csp(raw_html, &format!(" script-src 'nonce-{nonce}';"))?;
    let Some(body_close) = find_closing_body_tag(&hardened) else {
        return Err("Export HTML is missing a closing </body> tag".to_owned());
    };
    let script = format!(
        "<script nonce=\"{nonce}\">(function(){{function measure(){{var el=document.getElementById('export-root')||document.body;var h=Math.ceil(Math.max(el?el.getBoundingClientRect().height:0,document.body?document.body.scrollHeight:0));document.documentElement.setAttribute('data-maka-export-height',String(h));}}measure();window.addEventListener('load',function(){{measure();if(document.fonts&&document.fonts.ready){{document.fonts.ready.then(measure,measure);}}}});}})();</script>"
    );
    let mut out = String::with_capacity(hardened.len() + script.len());
    out.push_str(&hardened[..body_close]);
    out.push_str(&script);
    out.push_str(&hardened[body_close..]);
    Ok(out)
}

fn parse_measured_height(dom: &str) -> Option<MeasuredHeight> {
    // Restrict attribute parsing to the root <html> start tag so body prose cannot spoof height.
    let lower = dom.to_ascii_lowercase();
    let html_start = lower.find("<html")?;
    let tag_end = html_start + lower[html_start..].find('>')?;
    let html_open_tag = &dom[html_start..=tag_end];

    let start = html_open_tag.find(HEIGHT_ATTR_PREFIX)? + HEIGHT_ATTR_PREFIX.len();
    let rest = &html_open_tag[start..];
    let end = rest.find('"')?;
    let parsed = rest[..end].trim().parse::<u32>().ok()?;
    if parsed == 0 {
        return None;
    }
    Some(MeasuredHeight {
        height_px: parsed.clamp(MIN_EXPORT_HEIGHT_PX, MAX_EXPORT_HEIGHT_PX),
        truncated: parsed > MAX_EXPORT_HEIGHT_PX,
    })
}

fn build_pass1_args(profile_dir: &Path, measure_url: &str) -> Vec<OsString> {
    let mut args = headless_browser_args(profile_dir, HeadlessNetworkPolicy::Isolated);
    args.push(OsString::from(format!(
        "--window-size={EXPORT_WIDTH_PX},100"
    )));
    args.push(OsString::from(format!(
        "--force-device-scale-factor={EXPORT_SCALE_FACTOR}"
    )));
    args.push(OsString::from("--dump-dom"));
    args.push(OsString::from(measure_url));
    args
}

fn build_pass2_args(
    profile_dir: &Path,
    measured_height: u32,
    png_path: &Path,
    render_url: &str,
) -> Vec<OsString> {
    let mut screenshot_arg = OsString::from("--screenshot=");
    screenshot_arg.push(png_path.as_os_str());
    let mut args = headless_browser_args(profile_dir, HeadlessNetworkPolicy::Isolated);
    args.push(OsString::from(format!(
        "--window-size={EXPORT_WIDTH_PX},{measured_height}"
    )));
    args.push(OsString::from(format!(
        "--force-device-scale-factor={EXPORT_SCALE_FACTOR}"
    )));
    args.push(screenshot_arg);
    args.push(OsString::from(render_url));
    args
}

async fn render_html_to_png_bytes(browser: &Path, html: &str) -> Result<RenderedPng, String> {
    let nonce = Uuid::now_v7().simple().to_string();
    let measure_html = prepare_measure_html(html, &nonce)?;
    let render_html = prepare_render_html(html)?;

    let work_dir =
        std::env::temp_dir().join(format!("maka-msg-export-{}", Uuid::now_v7().simple()));
    let work_dir_create = work_dir.clone();
    let guard = tokio::task::spawn_blocking(move || TempDirGuard::create_private(work_dir_create))
        .await
        .map_err(|_| "Prepare export directory failed".to_owned())??;

    let measure_path = work_dir.join("measure.html");
    let render_path = work_dir.join("render.html");
    let png_path = work_dir.join("card.png");
    let profile1 = work_dir.join("p1");
    let profile2 = work_dir.join("p2");

    let measure_write = measure_path.clone();
    let render_write = render_path.clone();
    let prep_res = tokio::task::spawn_blocking(move || {
        let mut f1 = create_private_file(&measure_write)?;
        f1.write_all(measure_html.as_bytes())
            .map_err(|e| format!("Write measurement HTML: {e}"))?;
        let mut f2 = create_private_file(&render_write)?;
        f2.write_all(render_html.as_bytes())
            .map_err(|e| format!("Write render HTML: {e}"))?;
        Ok::<_, String>(())
    })
    .await
    .map_err(|_| "Prepare export HTML failed".to_owned())
    .and_then(|r| r);
    if let Err(err) = prep_res {
        guard.remove().await;
        return Err(err);
    }

    let measure_url = file_url_for_path(&measure_path)?;
    let render_url = file_url_for_path(&render_path)?;

    let pass1_args = build_pass1_args(&profile1, &measure_url);

    let pass1 = run_headless_command(
        browser,
        &pass1_args,
        HEADLESS_RENDER_TIMEOUT,
        true,
        "headless card measurement",
    )
    .await;

    let measured = match pass1 {
        Ok(out) if out.status.success() => {
            let dom = String::from_utf8_lossy(&out.stdout);
            parse_measured_height(&dom).unwrap_or(MeasuredHeight {
                height_px: FALLBACK_EXPORT_HEIGHT_PX,
                truncated: false,
            })
        }
        Ok(out) => {
            guard.remove().await;
            let detail = String::from_utf8_lossy(&out.stderr);
            let trimmed = detail.trim();
            return Err(if trimmed.is_empty() {
                "Card height measurement failed".to_owned()
            } else {
                format!("Card height measurement failed: {trimmed}")
            });
        }
        Err(err) => {
            guard.remove().await;
            return Err(err);
        }
    };

    let pass2_args = build_pass2_args(&profile2, measured.height_px, &png_path, &render_url);

    let pass2_res = run_headless_command(
        browser,
        &pass2_args,
        HEADLESS_RENDER_TIMEOUT,
        false,
        "headless PNG renderer",
    )
    .await;

    let bytes_res = match pass2_res {
        Ok(out) if out.status.success() => {
            let png_read = png_path.clone();
            tokio::task::spawn_blocking(move || {
                let meta =
                    fs::metadata(&png_read).map_err(|e| format!("Stat rendered PNG: {e}"))?;
                validate_rendered_png_len(meta.len())?;
                fs::read(&png_read).map_err(|e| format!("Read rendered PNG: {e}"))
            })
            .await
            .map_err(|_| "Read rendered PNG task failed".to_owned())
            .and_then(|r| r)
        }
        Ok(out) => {
            let detail = String::from_utf8_lossy(&out.stderr);
            let trimmed = detail.trim();
            if trimmed.is_empty() {
                Err("Image rendering failed".to_owned())
            } else {
                Err(format!("Image rendering failed: {trimmed}"))
            }
        }
        Err(err) => Err(err),
    };

    guard.remove().await;

    let png_bytes = bytes_res?;
    if !is_valid_png(&png_bytes) {
        return Err("Rendered output was not a valid PNG image".to_owned());
    }
    Ok(RenderedPng {
        png_bytes,
        truncated: measured.truncated,
    })
}

fn write_fallback_html(export_dir: &Path, html: &str) -> Result<PathBuf, String> {
    let hardened = prepare_render_html(html)?;
    ensure_private_dir(export_dir)?;
    sweep_stale_export_previews(export_dir);
    let fallback_path = export_dir.join(format!("maka-message-{}.html", Uuid::now_v7().simple()));
    let mut f = create_private_file(&fallback_path)?;
    f.write_all(hardened.as_bytes())
        .map_err(|e| format!("Write fallback HTML card: {e}"))?;
    Ok(fallback_path)
}

async fn export_message_image_with_browser<FOpen, FClip>(
    browser: Option<PathBuf>,
    mode: &str,
    suggested_title: &str,
    html: String,
    export_dir: PathBuf,
    open_fallback: FOpen,
    set_clipboard_image: FClip,
) -> Result<Value, String>
where
    FOpen: FnOnce(&Path) -> Result<(), String> + Send + 'static,
    FClip: FnOnce(String),
{
    validate_html_size(&html)?;
    let is_copy = mode.eq_ignore_ascii_case("copy");
    if is_copy {
        let Some(chrome) = browser else {
            return Ok(json!({
                "copied": false,
                "browserUnavailable": true,
                "mode": "unavailable",
            }));
        };
        let rendered = render_html_to_png_bytes(&chrome, &html).await?;
        let data_url = tokio::task::spawn_blocking(move || {
            format!(
                "data:image/png;base64,{}",
                STANDARD.encode(rendered.png_bytes)
            )
        })
        .await
        .map_err(|_| "Encode PNG data URL failed".to_owned())?;
        set_clipboard_image(data_url);
        return Ok(json!({
            "copied": true,
            "mode": "png",
            "truncated": rendered.truncated,
        }));
    }

    let Some(chrome) = browser else {
        let fallback_path =
            tokio::task::spawn_blocking(move || write_fallback_html(&export_dir, &html))
                .await
                .map_err(|_| "Prepare fallback HTML export failed".to_owned())??;
        let open_path = fallback_path.clone();
        let open_res = tokio::task::spawn_blocking(move || open_fallback(&open_path))
            .await
            .map_err(|_| "Open fallback HTML card task failed".to_owned())?;
        if let Err(err) = open_res {
            let remove_path = fallback_path.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = fs::remove_file(remove_path);
            })
            .await;
            return Err(err);
        }
        return Ok(json!({
            "saved": false,
            "openedFallback": true,
            "path": fallback_path.to_string_lossy(),
            "mode": "browser_html",
        }));
    };

    use nsh_core::file_dialog::{FileFilter, SaveDialog};

    let stem = sanitize_export_stem(suggested_title, "maka-message");
    let chosen = nsh_core::element::pick_save_path(
        SaveDialog::new()
            .file_name(format!("{stem}.png"))
            .filter(FileFilter::new("PNG Image", ["png"])),
    )
    .await?;

    let Some(target_path) = chosen else {
        return Ok(json!({ "saved": false }));
    };

    let rendered = render_html_to_png_bytes(&chrome, &html).await?;
    let png_bytes = rendered.png_bytes;
    let out_path = target_path.clone();
    tokio::task::spawn_blocking(move || {
        fs::write(&out_path, &png_bytes).map_err(|e| format!("Write PNG image: {e}"))
    })
    .await
    .map_err(|_| "Write PNG export task failed".to_owned())??;

    Ok(json!({
        "saved": true,
        "path": target_path.to_string_lossy(),
        "mode": "png",
        "truncated": rendered.truncated,
    }))
}

pub(super) async fn export_message_text(
    format: String,
    suggested_title: String,
    content: String,
) -> Result<Value, String> {
    if content.len() > MAX_EXPORT_TEXT_BYTES {
        return Err("Message is too large to export.".to_owned());
    }
    use nsh_core::file_dialog::{FileFilter, SaveDialog};

    let stem = sanitize_export_stem(&suggested_title, "maka-message");
    let is_markdown = format.eq_ignore_ascii_case("md") || format.eq_ignore_ascii_case("markdown");
    let ext = if is_markdown { "md" } else { "txt" };
    let filter_name = if is_markdown {
        "Markdown Document"
    } else {
        "Plain Text"
    };

    let chosen = nsh_core::element::pick_save_path(
        SaveDialog::new()
            .file_name(format!("{stem}.{ext}"))
            .filter(FileFilter::new(filter_name, [ext])),
    )
    .await?;

    let Some(target_path) = chosen else {
        return Ok(json!({ "saved": false }));
    };

    let out_path = target_path.clone();
    tokio::task::spawn_blocking(move || {
        fs::write(&out_path, content.as_bytes()).map_err(|e| format!("Write message export: {e}"))
    })
    .await
    .map_err(|_| "Write message export task failed".to_owned())??;

    Ok(json!({
        "saved": true,
        "path": target_path.to_string_lossy(),
        "mode": ext,
    }))
}

pub(super) async fn export_message_image(
    mode: String,
    suggested_title: String,
    html: String,
) -> Result<Value, String> {
    let browser = tokio::task::spawn_blocking(find_headless_browser)
        .await
        .map_err(|_| "Probe local browser failed".to_owned())?;
    let export_dir = note_assets::cache_dir()?.join("exports");
    export_message_image_with_browser(
        browser,
        &mode,
        &suggested_title,
        html,
        export_dir,
        |path| open::that(path).map_err(|e| format!("Open share card in browser: {e}")),
        nsh_core::element::set_clipboard_image,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn parse_measured_height_scopes_to_html_tag_clamps_and_reports_truncation() {
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="420"><body></body></html>"#),
            Some(MeasuredHeight {
                height_px: 420,
                truncated: false,
            })
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="40"><body></body></html>"#),
            Some(MeasuredHeight {
                height_px: MIN_EXPORT_HEIGHT_PX,
                truncated: false,
            })
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="8000"><body></body></html>"#),
            Some(MeasuredHeight {
                height_px: MAX_EXPORT_HEIGHT_PX,
                truncated: false,
            })
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="8001"><body></body></html>"#),
            Some(MeasuredHeight {
                height_px: MAX_EXPORT_HEIGHT_PX,
                truncated: true,
            })
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="99999"><body></body></html>"#),
            Some(MeasuredHeight {
                height_px: MAX_EXPORT_HEIGHT_PX,
                truncated: true,
            })
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="0"><body></body></html>"#),
            None
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="NaN"><body></body></html>"#),
            None
        );
        // Body prose containing the measurement attribute string must never spoof height.
        assert_eq!(
            parse_measured_height(
                r#"<html lang="en"><body><p>data-maka-export-height="8000"</p></body></html>"#
            ),
            None
        );
        assert_eq!(
            parse_measured_height(
                r#"<HTML lang="en" data-maka-export-height="310"><body>data-maka-export-height="8000"</body></HTML>"#
            ),
            Some(MeasuredHeight {
                height_px: 310,
                truncated: false,
            })
        );
    }

    #[test]
    fn pass1_and_pass2_args_share_scale_factor_and_network_isolation() {
        let profile = PathBuf::from("/tmp/maka-profile");
        let png = PathBuf::from("/tmp/card.png");
        let pass1: Vec<String> = build_pass1_args(&profile, "file:///tmp/measure.html")
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let pass2: Vec<String> = build_pass2_args(&profile, 640, &png, "file:///tmp/render.html")
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let expected_scale = format!("--force-device-scale-factor={EXPORT_SCALE_FACTOR}");
        assert!(pass1.iter().any(|a| a == &expected_scale));
        assert!(pass2.iter().any(|a| a == &expected_scale));
        assert!(
            pass1
                .iter()
                .any(|a| a == "--host-resolver-rules=MAP * ~NOTFOUND")
        );
        assert!(
            pass2
                .iter()
                .any(|a| a == "--host-resolver-rules=MAP * ~NOTFOUND")
        );
    }

    #[test]
    fn prepare_html_enforces_host_csp_and_fails_closed() {
        let base_no_csp = "<!doctype html><html><head><title>x</title></head><body><div id=\"export-root\">Hi</div></body></html>";
        let render = prepare_render_html(base_no_csp).expect("render html");
        assert!(render.contains("default-src 'none'; style-src 'unsafe-inline'; img-src data:;"));
        assert!(!render.contains("https:"));
        assert!(!render.contains("http:"));

        let measure = prepare_measure_html(base_no_csp, "abc123").expect("measure html");
        assert!(measure.contains(
            "default-src 'none'; script-src 'nonce-abc123'; style-src 'unsafe-inline'; img-src data:;"
        ));
        assert!(measure.contains(r#"<script nonce="abc123">"#));
        assert!(measure.ends_with("</script></body></html>"));

        let spoofed_csp = r#"<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src * 'unsafe-inline'" /></head><body>ok</body></html>"#;
        let hardened = prepare_render_html(spoofed_csp).expect("hardened");
        assert!(!hardened.contains("default-src *"));
        assert!(hardened.contains("img-src data:;"));

        assert!(prepare_render_html("<html><body>no head</body></html>").is_err());
        assert!(prepare_measure_html("<html><head></head><div>no body close</div>", "n").is_err());
    }

    #[test]
    fn size_validators_enforce_html_and_png_limits() {
        assert!(validate_html_size("<html></html>").is_ok());
        let oversized = "x".repeat(MAX_EXPORT_HTML_BYTES + 1);
        assert!(validate_html_size(&oversized).is_err());

        assert!(validate_rendered_png_len(0).is_err());
        assert!(validate_rendered_png_len(MAX_RENDERED_PNG_BYTES).is_ok());
        assert!(validate_rendered_png_len(MAX_RENDERED_PNG_BYTES + 1).is_err());
    }

    #[tokio::test]
    async fn export_message_image_without_browser_degrades_gracefully() {
        let dir = std::env::temp_dir().join(format!(
            "maka-msg-export-fallback-{}",
            Uuid::now_v7().simple()
        ));
        let guard = TempDirGuard::create_private(dir.clone()).expect("create temp dir");
        let sample_html = "<!doctype html><html><head><title>Sample</title></head><body><div id=\"export-root\">Hello</div></body></html>";

        let copy_res = export_message_image_with_browser(
            None,
            "copy",
            "Sample",
            sample_html.to_owned(),
            dir.clone(),
            |_| Ok(()),
            |_| panic!("clipboard must not be written when browser is unavailable"),
        )
        .await
        .expect("copy without browser should succeed with structured response");
        assert_eq!(copy_res["browserUnavailable"], json!(true));
        assert_eq!(copy_res["mode"], json!("unavailable"));

        let opened = Arc::new(Mutex::new(None::<PathBuf>));
        let opened_clone = opened.clone();
        let save_res = export_message_image_with_browser(
            None,
            "save",
            "Sample",
            sample_html.to_owned(),
            dir.clone(),
            move |path| {
                *opened_clone.lock().unwrap() = Some(path.to_path_buf());
                Ok(())
            },
            |_| panic!("clipboard must not be written in save mode"),
        )
        .await
        .expect("save without browser should degrade to fallback html");
        assert_eq!(save_res["saved"], json!(false));
        assert_eq!(save_res["openedFallback"], json!(true));
        assert_eq!(save_res["mode"], json!("browser_html"));

        let opened_path = opened
            .lock()
            .unwrap()
            .clone()
            .expect("fallback path opened");
        assert!(opened_path.is_file());
        let saved_html = fs::read_to_string(&opened_path).unwrap();
        assert!(
            saved_html.contains("default-src 'none'; style-src 'unsafe-inline'; img-src data:;")
        );

        guard.remove().await;
    }

    #[tokio::test]
    async fn render_html_to_png_bytes_produces_full_height_2x_png_when_browser_available() {
        let Some(browser) = find_headless_browser() else {
            return;
        };

        let tall_html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
html, body { margin: 0; padding: 0; width: 720px; background: #f3f4f6; }
#export-root { width: 720px; padding: 24px; box-sizing: border-box; display: flow-root; }
.card { background: #fff; border-radius: 14px; padding: 24px; }
.tall { height: 2200px; }
</style>
</head>
<body>
<div id="export-root"><div class="card"><div class="tall">Tall message card</div></div></div>
</body>
</html>"#;

        let rendered = render_html_to_png_bytes(&browser, tall_html)
            .await
            .expect("headless browser should render valid 2x PNG");
        assert!(!rendered.truncated);
        let png = &rendered.png_bytes;
        assert!(is_valid_png(png));

        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!(width, EXPORT_WIDTH_PX * 2);
        assert!(
            height > 4400,
            "expected full-height 2x PNG (>4400px), got {height}px"
        );
    }

    #[tokio::test]
    async fn export_message_image_copy_writes_clipboard_directly_and_reports_truncation() {
        let Some(browser) = find_headless_browser() else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("maka-msg-export-copy-{}", Uuid::now_v7().simple()));
        let guard = TempDirGuard::create_private(dir.clone()).expect("create temp dir");

        let card_html = |height_px: u32| {
            format!(
                r#"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
html, body {{ margin: 0; padding: 0; width: 720px; background: #fff; }}
#export-root {{ width: 720px; display: flow-root; }}
.body {{ height: {height_px}px; }}
</style>
</head>
<body><div id="export-root"><div class="body">Card</div></div></body>
</html>"#
            )
        };

        let mut clipboard_normal = None;
        let normal_res = export_message_image_with_browser(
            Some(browser.clone()),
            "copy",
            "Normal",
            card_html(400),
            dir.clone(),
            |_| Ok(()),
            |uri| clipboard_normal = Some(uri),
        )
        .await
        .expect("copy normal card");
        assert_eq!(normal_res["copied"], json!(true));
        assert_eq!(normal_res["mode"], json!("png"));
        assert_eq!(normal_res["truncated"], json!(false));
        assert!(normal_res.get("dataUrl").is_none());
        let normal_uri = clipboard_normal.expect("clipboard image set");
        let normal_png = STANDARD
            .decode(
                normal_uri
                    .strip_prefix("data:image/png;base64,")
                    .expect("png data url"),
            )
            .expect("valid base64");
        assert!(is_valid_png(&normal_png));

        let mut clipboard_tall = None;
        let tall_res = export_message_image_with_browser(
            Some(browser),
            "copy",
            "Oversized",
            card_html(9200),
            dir,
            |_| Ok(()),
            |uri| clipboard_tall = Some(uri),
        )
        .await
        .expect("copy oversized card");
        assert_eq!(tall_res["copied"], json!(true));
        assert_eq!(tall_res["mode"], json!("png"));
        assert_eq!(tall_res["truncated"], json!(true));
        assert!(tall_res.get("dataUrl").is_none());
        let tall_uri = clipboard_tall.expect("clipboard image set for tall card");
        let tall_png = STANDARD
            .decode(
                tall_uri
                    .strip_prefix("data:image/png;base64,")
                    .expect("png data url"),
            )
            .expect("valid base64");
        assert!(is_valid_png(&tall_png));
        let height = u32::from_be_bytes([tall_png[20], tall_png[21], tall_png[22], tall_png[23]]);
        assert_eq!(height, MAX_EXPORT_HEIGHT_PX * 2);

        guard.remove().await;
    }

    #[tokio::test]
    async fn render_html_to_png_bytes_blocks_loopback_http_and_measures_inline_data_image() {
        let Some(browser) = find_headless_browser() else {
            return;
        };

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hits_bg = hits.clone();
        let stop_bg = stop.clone();
        let server_thread = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((_stream, _)) => {
                        hits_bg.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let mut png_buf = Vec::new();
        let img = image::RgbImage::from_pixel(200, 600, image::Rgb([64, 128, 192]));
        image::DynamicImage::ImageRgb8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut png_buf),
                image::ImageFormat::Png,
            )
            .expect("encode test PNG");
        let data_b64 = STANDARD.encode(&png_buf);

        // Even if caller supplies a permissive CSP and loopback image URL, host CSP + headless flags must block it.
        let html = format!(
            r#"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<meta http-equiv="Content-Security-Policy" content="default-src * 'unsafe-inline';" />
<style>
html, body {{ margin: 0; padding: 0; width: 720px; }}
#export-root {{ width: 720px; display: flow-root; }}
</style>
</head>
<body>
<div id="export-root">
  <img src="data:image/png;base64,{data_b64}" />
  <img src="http://127.0.0.1:{port}/ssrf-probe.png" />
</div>
</body>
</html>"#
        );

        let rendered = render_html_to_png_bytes(&browser, &html)
            .await
            .expect("render with inline PNG and blocked loopback img");
        let png = &rendered.png_bytes;
        stop.store(true, Ordering::Relaxed);
        let _ = server_thread.join();

        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "headless renderer must never contact loopback or remote HTTP hosts"
        );
        assert!(is_valid_png(png));
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!(width, EXPORT_WIDTH_PX * 2);
        assert!(
            height >= 1200,
            "expected inline 600px data PNG to be measured before capture (>=1200px at 2x), got {height}px"
        );
    }
}
