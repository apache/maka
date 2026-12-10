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
    TempDirGuard, create_private_file, ensure_private_dir, file_url_for_path,
    find_headless_browser, run_headless_command, sanitize_export_stem, sweep_stale_export_previews,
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
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const HEIGHT_ATTR_PREFIX: &str = "data-maka-export-height=\"";

fn is_valid_png(bytes: &[u8]) -> bool {
    bytes.len() >= 24 && bytes.starts_with(PNG_SIGNATURE)
}

fn inject_measure_script(html: &str, nonce: &str) -> String {
    let csp_with_nonce = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; img-src data: https: http:;"
    );
    let patched_csp = if html.contains("default-src 'none';") {
        html.replacen(
            "default-src 'none'; style-src 'unsafe-inline'; img-src data: https: http:;",
            &csp_with_nonce,
            1,
        )
    } else {
        html.to_owned()
    };

    let script = format!(
        "<script nonce=\"{nonce}\">(function(){{var el=document.getElementById('export-root')||document.body;var h=Math.ceil(Math.max(el?el.getBoundingClientRect().height:0,document.body?document.body.scrollHeight:0));document.documentElement.setAttribute('data-maka-export-height',String(h));}})();</script>"
    );

    if let Some(idx) = patched_csp.rfind("</body>") {
        let mut out = String::with_capacity(patched_csp.len() + script.len());
        out.push_str(&patched_csp[..idx]);
        out.push_str(&script);
        out.push_str(&patched_csp[idx..]);
        out
    } else {
        format!("{patched_csp}{script}")
    }
}

fn parse_measured_height(dom: &str) -> Option<u32> {
    let start = dom.find(HEIGHT_ATTR_PREFIX)? + HEIGHT_ATTR_PREFIX.len();
    let rest = &dom[start..];
    let end = rest.find('"')?;
    let parsed = rest[..end].trim().parse::<u32>().ok()?;
    if parsed == 0 {
        return None;
    }
    Some(parsed.clamp(MIN_EXPORT_HEIGHT_PX, MAX_EXPORT_HEIGHT_PX))
}

fn headless_base_args(profile_dir: &Path) -> Vec<OsString> {
    let mut profile_arg = OsString::from("--user-data-dir=");
    profile_arg.push(profile_dir.as_os_str());
    vec![
        OsString::from("--headless=new"),
        OsString::from("--disable-gpu"),
        OsString::from("--no-first-run"),
        OsString::from("--no-default-browser-check"),
        OsString::from("--disable-extensions"),
        OsString::from("--disable-background-networking"),
        OsString::from("--hide-scrollbars"),
        profile_arg,
    ]
}

async fn render_html_to_png_bytes(browser: &Path, html: &str) -> Result<Vec<u8>, String> {
    let work_dir =
        std::env::temp_dir().join(format!("maka-msg-export-{}", Uuid::now_v7().simple()));
    let work_dir_create = work_dir.clone();
    let guard = tokio::task::spawn_blocking(move || TempDirGuard::create_private(work_dir_create))
        .await
        .map_err(|_| "Prepare export directory failed".to_owned())??;

    let nonce = Uuid::now_v7().simple().to_string();
    let measure_html = inject_measure_script(html, &nonce);
    let render_html = html.to_owned();
    let measure_path = work_dir.join("measure.html");
    let render_path = work_dir.join("render.html");
    let png_path = work_dir.join("card.png");
    let profile1 = work_dir.join("p1");
    let profile2 = work_dir.join("p2");

    let measure_write = measure_path.clone();
    let render_write = render_path.clone();
    tokio::task::spawn_blocking(move || {
        let mut f1 = create_private_file(&measure_write)?;
        f1.write_all(measure_html.as_bytes())
            .map_err(|e| format!("Write measurement HTML: {e}"))?;
        let mut f2 = create_private_file(&render_write)?;
        f2.write_all(render_html.as_bytes())
            .map_err(|e| format!("Write render HTML: {e}"))?;
        Ok::<_, String>(())
    })
    .await
    .map_err(|_| "Prepare export HTML failed".to_owned())??;

    let measure_url = file_url_for_path(&measure_path)?;
    let render_url = file_url_for_path(&render_path)?;

    let mut pass1_args = headless_base_args(&profile1);
    pass1_args.push(OsString::from(format!(
        "--window-size={EXPORT_WIDTH_PX},100"
    )));
    pass1_args.push(OsString::from("--dump-dom"));
    pass1_args.push(OsString::from(&measure_url));

    let pass1 = run_headless_command(
        browser,
        &pass1_args,
        HEADLESS_RENDER_TIMEOUT,
        true,
        "headless card measurement",
    )
    .await;

    let measured_height = match pass1 {
        Ok(out) if out.status.success() => {
            let dom = String::from_utf8_lossy(&out.stdout);
            parse_measured_height(&dom).unwrap_or(FALLBACK_EXPORT_HEIGHT_PX)
        }
        _ => FALLBACK_EXPORT_HEIGHT_PX,
    };

    let mut screenshot_arg = OsString::from("--screenshot=");
    screenshot_arg.push(png_path.as_os_str());
    let mut pass2_args = headless_base_args(&profile2);
    pass2_args.push(OsString::from(format!(
        "--window-size={EXPORT_WIDTH_PX},{measured_height}"
    )));
    pass2_args.push(OsString::from(format!(
        "--force-device-scale-factor={EXPORT_SCALE_FACTOR}"
    )));
    pass2_args.push(screenshot_arg);
    pass2_args.push(OsString::from(&render_url));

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

    let bytes = bytes_res?;
    if !is_valid_png(&bytes) {
        return Err("Rendered output was not a valid PNG image".to_owned());
    }
    Ok(bytes)
}

fn write_fallback_html(export_dir: &Path, html: &str) -> Result<PathBuf, String> {
    ensure_private_dir(export_dir)?;
    sweep_stale_export_previews(export_dir);
    let fallback_path = export_dir.join(format!("maka-message-{}.html", Uuid::now_v7().simple()));
    let mut f = create_private_file(&fallback_path)?;
    f.write_all(html.as_bytes())
        .map_err(|e| format!("Write fallback HTML card: {e}"))?;
    Ok(fallback_path)
}

async fn export_message_image_with_browser<F>(
    browser: Option<PathBuf>,
    mode: &str,
    suggested_title: &str,
    html: String,
    export_dir: PathBuf,
    open_fallback: F,
) -> Result<Value, String>
where
    F: FnOnce(&Path) -> Result<(), String> + Send + 'static,
{
    let is_copy = mode.eq_ignore_ascii_case("copy");
    if is_copy {
        let Some(chrome) = browser else {
            return Ok(json!({
                "copied": false,
                "browserUnavailable": true,
                "mode": "unavailable",
            }));
        };
        let png_bytes = render_html_to_png_bytes(&chrome, &html).await?;
        let data_url = tokio::task::spawn_blocking(move || {
            format!("data:image/png;base64,{}", STANDARD.encode(png_bytes))
        })
        .await
        .map_err(|_| "Encode PNG data URL failed".to_owned())?;
        return Ok(json!({
            "copied": false,
            "dataUrl": data_url,
            "mode": "png_data_url",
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

    let png_bytes = render_html_to_png_bytes(&chrome, &html).await?;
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
    }))
}

pub(super) async fn export_message_text(
    format: String,
    suggested_title: String,
    content: String,
) -> Result<Value, String> {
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
    export_message_image_with_browser(browser, &mode, &suggested_title, html, export_dir, |path| {
        open::that(path).map_err(|e| format!("Open share card in browser: {e}"))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn parse_measured_height_clamps_and_rejects_invalid_values() {
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="420">"#),
            Some(420)
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="40">"#),
            Some(MIN_EXPORT_HEIGHT_PX)
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="99999">"#),
            Some(MAX_EXPORT_HEIGHT_PX)
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="0">"#),
            None
        );
        assert_eq!(
            parse_measured_height(r#"<html data-maka-export-height="NaN">"#),
            None
        );
        assert_eq!(parse_measured_height("<html></html>"), None);
    }

    #[test]
    fn inject_measure_script_adds_nonce_csp_and_script_before_body_close() {
        let base = "<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data: https: http:;\" /></head><body><div id=\"export-root\">Hi</div></body></html>";
        let injected = inject_measure_script(base, "abc123");
        assert!(injected.contains("script-src 'nonce-abc123'"));
        assert!(injected.contains(r#"<script nonce="abc123">"#));
        assert!(injected.ends_with("</script></body></html>"));
    }

    #[tokio::test]
    async fn export_message_image_without_browser_degrades_gracefully() {
        let dir = std::env::temp_dir().join(format!(
            "maka-msg-export-fallback-{}",
            Uuid::now_v7().simple()
        ));
        let guard = TempDirGuard::create_private(dir.clone()).expect("create temp dir");
        let sample_html =
            "<!doctype html><html><body><div id=\"export-root\">Hello</div></body></html>";

        let copy_res = export_message_image_with_browser(
            None,
            "copy",
            "Sample",
            sample_html.to_owned(),
            dir.clone(),
            |_| Ok(()),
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
        assert_eq!(fs::read_to_string(&opened_path).unwrap(), sample_html);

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
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data: https: http:;" />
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

        let png = render_html_to_png_bytes(&browser, tall_html)
            .await
            .expect("headless browser should render valid 2x PNG");
        assert!(is_valid_png(&png));

        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!(width, EXPORT_WIDTH_PX * 2);
        assert!(
            height > 4400,
            "expected full-height 2x PNG (>4400px), got {height}px"
        );
    }
}
