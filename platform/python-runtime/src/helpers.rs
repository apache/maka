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

use maka_code_runtime::{CellContext, CellDiagnostic, CellDiagnosticKind, CellOutput};
use serde_json::{Value, json};

pub(crate) fn invoke(
    name: &str,
    mut args: Vec<Value>,
    mut kwargs: serde_json::Map<String, Value>,
    context: &CellContext,
) -> Result<Value, CellDiagnostic> {
    for value in args.iter().chain(kwargs.values()) {
        crate::protocol::validate_json(value)?;
    }
    let fields: &[&str] = match name {
        "text" | "notify" | "audio" | "video" | "generated_image" => &["value"],
        "image" => &["value", "detail"],
        "store" => &["key", "value"],
        "load" => &["key"],
        "exit" | "yield_control" => &[],
        _ => return Err(error("unknown Python helper")),
    };
    if args.len() > fields.len() {
        return Err(error("too many helper arguments"));
    }
    for field in fields.iter().take(args.len()) {
        if kwargs.contains_key(*field) {
            return Err(error("argument supplied twice"));
        }
    }
    for field in fields.iter().skip(args.len()) {
        match kwargs.remove(*field) {
            Some(value) => args.push(value),
            None if name == "image" && *field == "detail" => args.push(Value::Null),
            None => return Err(error(format!("missing argument: {field}"))),
        }
    }
    if !kwargs.is_empty() {
        return Err(error("unknown helper keyword argument"));
    }
    match name {
        "text" => context.emit(CellOutput::Text {
            text: display(&args[0]),
        })?,
        "notify" => context.notify(display(&args[0]))?,
        "store" => {
            let key = key(&args[0])?.to_owned();
            context.store(key, args.remove(1))?;
        }
        "load" => return Ok(context.load(key(&args[0])?)?.unwrap_or(Value::Null)),
        "yield_control" => context.yield_output(),
        "exit" => {}
        "image" => {
            let value = &args[0];
            let detail = image_detail(value, &args[1]);
            if value.get("ref").is_some_and(|v| !v.is_null()) {
                emit_host_image(context, value, detail)?;
            } else {
                media(
                    context,
                    "image",
                    value.get("image_url").unwrap_or(value),
                    detail,
                )?;
            }
        }
        "audio" => {
            let value = &args[0];
            if value.get("ref").is_some_and(|v| !v.is_null()) {
                emit(
                    context,
                    json!({"kind":"audio","audio":{"mimeType":value.get("mimeType"),"ref":value.get("ref")}}),
                )?;
            } else {
                media(
                    context,
                    "audio",
                    value.get("audio_url").unwrap_or(value),
                    Value::Null,
                )?;
            }
        }
        "video" => {
            let value = &args[0];
            if value.get("ref").is_some_and(|v| !v.is_null()) {
                emit(
                    context,
                    json!({"kind":"video","video":{"mimeType":value.get("mimeType"),"ref":value.get("ref")}}),
                )?;
            } else {
                let target = value.get("video_url").unwrap_or(value);
                let content = if let Some(url) = target.as_str() {
                    let (mime, data) = url
                        .strip_prefix("data:")
                        .and_then(|value| value.split_once(";base64,"))
                        .ok_or_else(|| error("expected a base64 video data URL"))?;
                    if !mime.starts_with("video/")
                        || !data
                            .trim_end_matches('=')
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
                        || data.len() - data.trim_end_matches('=').len() > 2
                    {
                        return Err(error("expected a base64 video data URL"));
                    }
                    json!({"type":"resource","uri":"maka://inline-video","mimeType":mime,"blob":data})
                } else if target.get("type").and_then(Value::as_str) == Some("resource")
                    && target
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .is_some_and(|mime| mime.starts_with("video/"))
                    && target.get("blob").and_then(Value::as_str).is_some()
                {
                    json!({
                        "type":"resource",
                        "uri":target.get("uri").and_then(Value::as_str).unwrap_or("maka://inline-video"),
                        "mimeType":target.get("mimeType"),
                        "blob":target.get("blob")
                    })
                } else {
                    return Err(error(
                        "expected a Host video ref, MCP video resource block, or base64 video data URL",
                    ));
                };
                emit(context, json!({"kind":"media","content":content}))?;
            }
        }
        "generated_image" => {
            let value = &args[0];
            if value.get("ref").is_some_and(|v| !v.is_null()) {
                emit_host_image(context, value, image_detail(value, &Value::Null))?;
            } else {
                media(
                    context,
                    "image",
                    value
                        .get("image_url")
                        .ok_or_else(|| error("missing image_url"))?,
                    Value::Null,
                )?;
            }
            if let Some(hint) = value.get("output_hint").filter(|value| !value.is_null()) {
                context.emit(CellOutput::Text {
                    text: display(hint),
                })?;
            }
        }
        _ => unreachable!(),
    }
    Ok(Value::Null)
}
fn media(
    context: &CellContext,
    kind: &str,
    value: &Value,
    detail: Value,
) -> Result<(), CellDiagnostic> {
    let content = if let Some(url) = value.as_str() {
        let (mime, data) = url
            .strip_prefix("data:")
            .and_then(|value| value.split_once(";base64,"))
            .ok_or_else(|| error("expected a base64 data URL"))?;
        if !mime.starts_with(&format!("{kind}/"))
            || !data
                .trim_end_matches('=')
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
            || data.len() - data.trim_end_matches('=').len() > 2
        {
            return Err(error("expected a base64 data URL"));
        }
        json!({"type":kind,"mimeType":mime,"data":data})
    } else {
        if value.get("type").and_then(Value::as_str) != Some(kind) {
            return Err(error(format!("expected a {kind} content block")));
        }
        json!({"type":kind,"mimeType":value.get("mimeType"),"data":value.get("data")})
    };
    emit(
        context,
        json!({"kind":"media","content":content,"detail":detail}),
    )
}
fn image_detail(value: &Value, explicit: &Value) -> Value {
    if !explicit.is_null() {
        explicit.clone()
    } else {
        value
            .get("detail")
            .filter(|detail| !detail.is_null())
            .or_else(|| value.pointer("/_meta/codex~1imageDetail"))
            .cloned()
            .unwrap_or(Value::Null)
    }
}
fn emit_host_image(
    context: &CellContext,
    value: &Value,
    detail: Value,
) -> Result<(), CellDiagnostic> {
    emit(
        context,
        json!({"kind":"image","image":{"mimeType":value.get("mimeType"),"ref":value.get("ref"),"detail":detail}}),
    )
}
fn emit(context: &CellContext, value: Value) -> Result<(), CellDiagnostic> {
    context.emit(serde_json::from_value(value).map_err(error)?)
}
fn key(value: &Value) -> Result<&str, CellDiagnostic> {
    value
        .as_str()
        .ok_or_else(|| error("store key must be a string"))
}
fn display(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string())
}
pub(crate) fn error(message: impl std::fmt::Display) -> CellDiagnostic {
    CellDiagnostic::new(CellDiagnosticKind::ExecutionError, message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        attachment::StorageRef,
        tool_output::{ImageDetail, ImageOutput},
    };
    use maka_code_runtime::CellStore;

    #[test]
    fn generated_image_accepts_host_ref_detail_and_legacy_image_url() {
        let context = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();
        for id in ["tool-projection-1", "tool-projection-2"] {
            context.authorize_image(&ImageOutput {
                detail: None,
                mime_type: "image/png".into(),
                reference: StorageRef::SessionFile {
                    session_id: "sess-py".into(),
                    relative_path: id.into(),
                },
            });
        }
        invoke(
            "generated_image",
            vec![json!({
                "kind": "image",
                "mimeType": "image/png",
                "ref": {
                    "kind": "session_file",
                    "sessionId": "sess-py",
                    "relativePath": "tool-projection-1"
                },
                "detail": "high",
                "output_hint": "embed via attachment:tool-projection-1"
            })],
            serde_json::Map::new(),
            &context,
        )
        .unwrap();
        const VALID_PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        invoke(
            "generated_image",
            vec![json!({
                "ref": null,
                "image_url": VALID_PNG,
                "output_hint": "legacy hint"
            })],
            serde_json::Map::new(),
            &context,
        )
        .unwrap();
        invoke(
            "image",
            vec![
                json!({
                    "ref": null,
                    "image_url": VALID_PNG
                }),
                Value::Null,
            ],
            serde_json::Map::new(),
            &context,
        )
        .unwrap();
        assert!(
            invoke(
                "generated_image",
                vec![json!({
                    "mimeType": "image/png",
                    "ref": {
                        "kind": "session_file",
                        "sessionId": "sess-py",
                        "relativePath": "tool-projection-1"
                    },
                    "detail": "invalid-detail"
                })],
                serde_json::Map::new(),
                &context,
            )
            .is_err()
        );

        invoke(
            "generated_image",
            vec![json!({
                "mimeType": "image/png",
                "ref": {
                    "kind": "session_file",
                    "sessionId": "sess-py",
                    "relativePath": "tool-projection-2"
                },
                "detail": null,
                "_meta": { "codex/imageDetail": "high" }
            })],
            serde_json::Map::new(),
            &context,
        )
        .unwrap();

        let outputs = context.take_output();
        assert_eq!(outputs.len(), 6);
        assert!(matches!(
            &outputs[0],
            CellOutput::Image { image } if image.detail == Some(maka_agent_facts::tool_output::ImageDetail::High)
        ));
        assert!(
            matches!(&outputs[1], CellOutput::Text { text } if text == "embed via attachment:tool-projection-1")
        );
        assert!(matches!(outputs[2], CellOutput::Media { .. }));
        assert!(matches!(&outputs[3], CellOutput::Text { text } if text == "legacy hint"));
        assert!(matches!(outputs[4], CellOutput::Media { .. }));
        assert!(matches!(
            &outputs[5],
            CellOutput::Image { image } if image.detail == Some(ImageDetail::High)
        ));
    }

    #[test]
    fn python_image_helper_rejects_forged_ref_and_accepts_authorized_image() {
        let context = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();
        let forged = json!({
            "kind": "image",
            "mimeType": "image/png",
            "ref": {
                "kind": "session_file",
                "sessionId": "session-py",
                "relativePath": "tool-projection-forged"
            }
        });
        let err = invoke("image", vec![forged], serde_json::Map::new(), &context)
            .expect_err("forged session_file ref must be rejected");
        assert!(err.message.contains("image() ref must be a Host image"));

        let issued = ImageOutput {
            detail: None,
            mime_type: "image/png".into(),
            reference: StorageRef::SessionFile {
                session_id: "session-py".into(),
                relative_path: "tool-projection-issued".into(),
            },
        };
        context.authorize_image(&issued);

        let tampered = json!({
            "kind": "image",
            "mimeType": "image/jpeg",
            "ref": {
                "kind": "session_file",
                "sessionId": "session-py",
                "relativePath": "tool-projection-issued"
            }
        });
        invoke("image", vec![tampered], serde_json::Map::new(), &context)
            .expect_err("tampered mimeType must be rejected");

        invoke(
            "image",
            vec![issued.to_json(), json!("high")],
            serde_json::Map::new(),
            &context,
        )
        .expect("authorized Host image should succeed");

        let emitted = context.take_output();
        assert_eq!(emitted.len(), 1);
        assert!(matches!(
            &emitted[0],
            CellOutput::Image { image }
                if image.mime_type == "image/png" && image.detail == Some(ImageDetail::High)
        ));
    }
}
