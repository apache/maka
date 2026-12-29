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

//! Host observations from the exact original Cell's immutable notification evidence.
use crate::RunError;
use maka_agent_facts::{
    capability::ContentBlock,
    cells::{
        CELL_NOTIFICATION_SCHEMA_VERSION, CellId, CellInterruption, CellNotification,
        CellNotificationBody, CellObservation, CellOutput, CellOwner,
    },
    durable::ContentRef,
    language::Language,
    tool_output::{CellFinalEvidence, ImageDetail},
};
use maka_agent_state::{
    Store, artifacts::ArtifactScope, cells::PendingNotification,
    session_history::snapshot::Snapshot,
};
use maka_model::{
    ModelPreparationResources,
    prompt::{ContentPart, FileData, Message},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use std::io::BufReader;
use tokio_util::sync::CancellationToken;

pub async fn project_cell_notification(
    store: &Store,
    scope: &ArtifactScope,
    notification: &PendingNotification,
    language: Language,
    media_projection: super::MediaProjection,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<(Message, Vec<ContentRef>), RunError> {
    project_cell_notification_from(
        NotificationSource::Live(store),
        scope,
        notification,
        language,
        media_projection,
        resources,
        cancellation,
    )
    .await
}

pub enum NotificationSource<'a> {
    Live(&'a Store),
    Snapshot(&'a Snapshot),
}

pub async fn project_cell_notification_from(
    source: NotificationSource<'_>,
    scope: &ArtifactScope,
    notification: &PendingNotification,
    language: Language,
    media_projection: super::MediaProjection,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<(Message, Vec<ContentRef>), RunError> {
    check(cancellation)?;
    check_source(&source, scope, notification.cell).await?;
    let notice: CellNotification = read_scoped(
        &source,
        scope,
        &notification.content,
        resources,
        cancellation,
    )
    .await?;
    if notice.schema_version != CELL_NOTIFICATION_SCHEMA_VERSION {
        return Err(invalid("unsupported Cell notification schema"));
    }
    let mut observation = match notice.body {
        CellNotificationBody::Text { text } => CellReport {
            body: CellReportBody::Notification {
                cell: notification.cell,
                text,
            },
            output: vec![],
            dependencies: vec![],
        },
        CellNotificationBody::Completed { result } => {
            read_final(
                &source,
                scope,
                notification.cell,
                &CellFinalEvidence::Completed { result },
                resources,
                cancellation,
            )
            .await?
        }
        CellNotificationBody::Interrupted { report } => {
            read_final(
                &source,
                scope,
                notification.cell,
                &CellFinalEvidence::Interrupted { report },
                resources,
                cancellation,
            )
            .await?
        }
    };
    observation
        .dependencies
        .insert(0, notification.content.clone());
    render(
        &source,
        scope,
        observation,
        language,
        media_projection,
        cancellation,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Cell evidence, artifact authority and model preparation resources have independent owners"
)]
pub async fn project_cell_final(
    source: NotificationSource<'_>,
    scope: &ArtifactScope,
    cell: CellId,
    evidence: &CellFinalEvidence,
    language: Language,
    media_projection: super::MediaProjection,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<(Message, Vec<ContentRef>), RunError> {
    check(cancellation)?;
    check_source(&source, scope, cell).await?;
    let observation = read_final(&source, scope, cell, evidence, resources, cancellation).await?;
    render(
        &source,
        scope,
        observation,
        language,
        media_projection,
        cancellation,
    )
    .await
}

async fn check_source(
    source: &NotificationSource<'_>,
    scope: &ArtifactScope,
    cell: CellId,
) -> Result<(), RunError> {
    if let NotificationSource::Live(store) = source {
        let cell = store
            .cells()
            .read(&scope.session, cell)
            .await?
            .ok_or_else(|| invalid("Cell is absent from its original Session"))?;
        if !matches!(cell.owner, CellOwner::Agent { link, .. } if link.run == scope.run) {
            return Err(invalid("Cell belongs to another producer Run"));
        }
    }
    Ok(())
}

enum CellReportBody {
    Notification {
        cell: CellId,
        text: String,
    },
    Completed {
        cell: CellId,
        result: serde_json::Value,
    },
    Interrupted {
        cell: CellId,
        diagnostic: String,
    },
}

struct CellReport {
    body: CellReportBody,
    output: Vec<CellOutput>,
    dependencies: Vec<ContentRef>,
}

async fn read_final(
    source: &NotificationSource<'_>,
    scope: &ArtifactScope,
    cell: CellId,
    evidence: &CellFinalEvidence,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<CellReport, RunError> {
    match evidence {
        CellFinalEvidence::Completed { result } => {
            let observation: CellObservation =
                read_scoped(source, scope, result, resources, cancellation).await?;
            let CellObservation::Completed {
                cell_id,
                content,
                result: value,
            } = observation
            else {
                return Err(invalid(
                    "Cell completion evidence has no completed observation",
                ));
            };
            if cell_id != cell {
                return Err(invalid("Cell completion evidence belongs to another Cell"));
            }
            Ok(CellReport {
                body: CellReportBody::Completed {
                    cell: cell_id,
                    result: value,
                },
                output: content,
                dependencies: vec![result.clone()],
            })
        }
        CellFinalEvidence::Interrupted { report } => {
            let (reported_cell, diagnostic, output) =
                if report.bytes <= super::cell_knowledge::INLINE_BYTES as u64 {
                    let report: CellInterruption =
                        read_scoped(source, scope, report, resources, cancellation).await?;
                    (
                        report.cell,
                        report.diagnostic,
                        report
                            .prior_output
                            .map_or_else(Vec::new, |output| output.content),
                    )
                } else {
                    // Deserialize diagnostics without allocating the optional console/media output.
                    #[derive(Deserialize)]
                    struct Interruption {
                        cell: CellId,
                        diagnostic: String,
                    }
                    let report: Interruption =
                        read_scoped(source, scope, report, resources, cancellation).await?;
                    (report.cell, report.diagnostic, Vec::new())
                };
            if reported_cell != cell {
                return Err(invalid(
                    "Cell interruption evidence belongs to another Cell",
                ));
            }
            Ok(CellReport {
                body: CellReportBody::Interrupted { cell, diagnostic },
                output,
                dependencies: vec![report.clone()],
            })
        }
    }
}

async fn render(
    source: &NotificationSource<'_>,
    scope: &ArtifactScope,
    observation: CellReport,
    language: Language,
    media_projection: super::MediaProjection,
    cancellation: &CancellationToken,
) -> Result<(Message, Vec<ContentRef>), RunError> {
    let modalities = media_projection.modalities;
    let label = maka_agent_facts::i18n::history::cell_async_notification_label(language);
    let mut remaining_text_budget = maka_agent_facts::archive::DEFAULT_CELL_DISPLAY_CHARS;
    let report = match observation.body {
        CellReportBody::Notification { cell, text } => {
            let (bounded, used_json_chars) =
                maka_agent_facts::archive::bound_json_field_text(&text, remaining_text_budget);
            remaining_text_budget = remaining_text_budget.saturating_sub(used_json_chars);
            json!({"cell": cell, "state": "notification", "text": bounded.as_ref()})
        }
        CellReportBody::Completed { cell, result } => {
            let serialized =
                serde_json::to_string(&result).map_err(|error| invalid(error.to_string()))?;
            let chars = serialized.encode_utf16().count();
            let result = if chars <= remaining_text_budget {
                remaining_text_budget -= chars;
                result
            } else {
                let (bounded, used_json_chars) = maka_agent_facts::archive::bound_json_field_text(
                    &serialized,
                    remaining_text_budget,
                );
                remaining_text_budget = remaining_text_budget.saturating_sub(used_json_chars);
                serde_json::Value::String(bounded.into_owned())
            };
            json!({"cell": cell, "state": "completed", "result": result})
        }
        CellReportBody::Interrupted { cell, diagnostic } => {
            let (bounded, used_json_chars) = maka_agent_facts::archive::bound_json_field_text(
                &diagnostic,
                remaining_text_budget,
            );
            remaining_text_budget = remaining_text_budget.saturating_sub(used_json_chars);
            json!({"cell": cell, "state": "interrupted", "diagnostic": bounded.as_ref()})
        }
    };
    let report_json = serde_json::to_string(&report).map_err(|error| invalid(error.to_string()))?;
    let mut content = vec![ContentPart::text(format!("{label}\n{report_json}"))];
    let artifacts;
    let media = match source {
        NotificationSource::Live(store) => {
            artifacts = store.artifacts();
            super::MediaSource::Live {
                artifacts: &artifacts,
                scope: scope.clone().into(),
            }
        }
        NotificationSource::Snapshot(snapshot) => super::MediaSource::Snapshot {
            snapshot,
            scope: scope.clone().into(),
        },
    };
    let total_text_chars: usize = observation
        .output
        .iter()
        .filter_map(|part| match part {
            CellOutput::Text { text } => Some(text.encode_utf16().count()),
            _ => None,
        })
        .sum();
    let mut text_budget = (total_text_chars > remaining_text_budget).then(|| {
        maka_agent_facts::archive::BoundedTextAccumulator::for_plain_text(remaining_text_budget)
    });
    let mut seen_text = false;
    for part in observation.output {
        check(cancellation)?;
        match part {
            CellOutput::Text { text } => {
                if let Some(acc) = text_budget.as_mut() {
                    if seen_text {
                        acc.push_separator();
                    }
                    seen_text = true;
                    let mut kept = String::new();
                    acc.push_chunk(&text, &mut kept);
                    if !kept.is_empty() {
                        content.push(ContentPart::text(kept));
                    }
                } else {
                    content.push(ContentPart::text(text));
                }
            }
            CellOutput::Image { image } => {
                content.push(super::image_reference(&image.reference)?);
                if !modalities.image {
                    content.push(ContentPart::text(crate::history::images::no_vision(
                        language,
                    )));
                    continue;
                }
                let data = super::projection_media_from(
                    &media,
                    &image.reference,
                    &image.mime_type,
                    cancellation,
                )
                .await?;
                content.push(file_data(data, image.mime_type, image.detail));
            }
            CellOutput::Audio { audio } => {
                content.push(super::image_reference(&audio.reference)?);
                if !modalities.audio {
                    content.push(ContentPart::text(
                        crate::history::images::unsupported_media_notice(
                            language,
                            &audio.mime_type,
                            None,
                            None,
                            None,
                            media_projection.video_view_available,
                        ),
                    ));
                    continue;
                }
                let data = super::projection_media_from(
                    &media,
                    &audio.reference,
                    &audio.mime_type,
                    cancellation,
                )
                .await?;
                content.push(file_data(data, audio.mime_type, None));
            }
            CellOutput::Video { video } => {
                content.push(super::image_reference(&video.reference)?);
                if !modalities.video {
                    content.push(ContentPart::text(
                        crate::history::images::unsupported_media_notice(
                            language,
                            &video.mime_type,
                            None,
                            None,
                            video.reference.resource_ref().as_deref(),
                            media_projection.video_view_available,
                        ),
                    ));
                    continue;
                }
                let data = super::projection_media_from(
                    &media,
                    &video.reference,
                    &video.mime_type,
                    cancellation,
                )
                .await?;
                content.push(file_data(data, video.mime_type, None));
            }
            CellOutput::Media {
                content: media,
                detail,
            } => {
                project_media(media, detail, language, media_projection, &mut content)?;
            }
        }
    }
    if let Some(acc) = text_budget
        && acc.truncated()
    {
        let total_utf16 = acc.total_utf16();
        let total_lines = acc.total_lines();
        let tail = acc.finish_tail();
        let mut notice = format!(
            "[output truncated: {total_utf16} chars across {total_lines} lines exceeded display budget of {remaining_text_budget} chars]"
        );
        if let Some(tail) = tail {
            notice.push_str("\n[tailPreview]\n");
            notice.push_str(&tail);
        }
        content.push(ContentPart::text(notice));
    }
    Ok((
        Message::User {
            content,
            provider_options: None,
        },
        observation.dependencies,
    ))
}

pub(super) async fn read_scoped<T: DeserializeOwned + Send + 'static>(
    source: &NotificationSource<'_>,
    scope: &ArtifactScope,
    reference: &ContentRef,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<T, RunError> {
    // Both sources stream the original blob through one fixed reader buffer.
    let work = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(RunError::Cancelled),
        work = resources.acquire_work() => work?,
    };
    let capacity = resources.policy().work_bytes.min(8 * 1024);
    let token = cancellation.clone();
    let decode = move |reader: &mut dyn std::io::Read| -> Result<T, RunError> {
        let _work = work;
        check(&token)?;
        serde_json::from_reader(BufReader::with_capacity(capacity, reader)).map_err(RunError::Json)
    };
    let decoded = match source {
        NotificationSource::Live(store) => {
            let history = store.session_history(scope.owner.clone(), scope.session.clone());
            let cut = history.capture().await?;
            history
                .with_content(&cut, scope.run, reference, move |reader| Ok(decode(reader)))
                .await?
        }
        NotificationSource::Snapshot(snapshot) => {
            snapshot
                .with_content(scope.run, reference, move |reader| Ok(decode(reader)))
                .await?
        }
    }?;
    check(cancellation)?;
    Ok(decoded)
}
fn file(data: String, media_type: String, detail: Option<ImageDetail>) -> ContentPart {
    file_data(FileData::Data(data), media_type, detail)
}
fn file_data(data: FileData, media_type: String, detail: Option<ImageDetail>) -> ContentPart {
    ContentPart::File {
        data,
        media_type,
        provider_options: detail.map(|detail| json!({"openai":{"imageDetail":detail}})),
    }
}
fn omitted_cell_media_notice(kind: &str, mime_type: Option<&str>, reason: &str) -> ContentPart {
    ContentPart::text(maka_agent_facts::tool_output::omitted_cell_media_notice(
        kind, mime_type, reason,
    ))
}
fn project_media(
    media: ContentBlock,
    detail: Option<ImageDetail>,
    language: Language,
    media_projection: super::MediaProjection,
    content: &mut Vec<ContentPart>,
) -> Result<(), RunError> {
    let modalities = media_projection.modalities;
    match media {
        ContentBlock::Text { text } => content.push(ContentPart::text(text)),
        ContentBlock::Image { data, mime_type } => {
            match maka_agent_facts::tool_output::validate_image_base64(&data, &mime_type) {
                Ok((normalized_mime, _)) => {
                    content.push(if modalities.image {
                        file(data, normalized_mime, detail)
                    } else {
                        ContentPart::text(crate::history::images::no_vision(language))
                    });
                }
                Err(reason) => {
                    content.push(omitted_cell_media_notice("image", Some(&mime_type), reason));
                }
            }
        }
        ContentBlock::Audio { data, mime_type } => {
            match maka_agent_facts::tool_output::validate_audio_base64(&data, &mime_type) {
                Ok((normalized_mime, _)) => {
                    content.push(if modalities.audio {
                        file(data, normalized_mime, None)
                    } else {
                        ContentPart::text(crate::history::images::unsupported_media_notice(
                            language,
                            &normalized_mime,
                            None,
                            None,
                            None,
                            media_projection.video_view_available,
                        ))
                    });
                }
                Err(reason) => {
                    content.push(omitted_cell_media_notice("audio", Some(&mime_type), reason));
                }
            }
        }
        ContentBlock::Resource {
            uri,
            mime_type,
            text,
            blob,
        } => {
            content.push(ContentPart::text(
                json!({"type":"resource","uri":uri,"mimeType":mime_type}).to_string(),
            ));
            if let Some(text) = text {
                content.push(ContentPart::text(text));
            }
            if let Some(blob) = blob {
                match mime_type {
                    Some(mime) => {
                        let normalized = maka_agent_facts::attachment::normalize_media_mime(&mime);
                        let validated = if normalized.starts_with("image/") {
                            maka_agent_facts::tool_output::validate_image_base64(&blob, &normalized)
                                .map(|(mime, _)| mime)
                        } else if normalized.starts_with("audio/") {
                            maka_agent_facts::tool_output::validate_audio_base64(&blob, &normalized)
                                .map(|(mime, _)| mime)
                        } else if normalized.starts_with("video/") {
                            maka_agent_facts::tool_output::validate_video_base64(&blob, &normalized)
                                .map(|(mime, _)| mime)
                        } else {
                            maka_agent_facts::tool_output::decode_strict_base64(&blob)
                                .map(|_| mime.clone())
                        };
                        match validated {
                            Ok(mime) if !modalities.allows_mime(&mime) => {
                                content.push(ContentPart::text(
                                    crate::history::images::unsupported_media_notice(
                                        language,
                                        &mime,
                                        None,
                                        None,
                                        Some(&uri),
                                        media_projection.video_view_available,
                                    ),
                                ))
                            }
                            Ok(mime) => content.push(file(blob, mime, detail)),
                            Err(reason) => content.push(omitted_cell_media_notice(
                                "resource",
                                Some(&mime),
                                reason,
                            )),
                        }
                    }
                    None => match maka_agent_facts::tool_output::decode_strict_base64(&blob) {
                        Ok(_) => content.push(ContentPart::text(json!({"blob":blob}).to_string())),
                        Err(reason) => {
                            content.push(omitted_cell_media_notice("resource", None, reason));
                        }
                    },
                }
            }
        }
        descriptor @ ContentBlock::ResourceLink { .. } => {
            content.push(ContentPart::text(
                serde_json::to_string(&descriptor).map_err(|error| invalid(error.to_string()))?,
            ));
        }
        ContentBlock::Unknown { value } => content.push(ContentPart::text(value.to_string())),
    }
    Ok(())
}
fn invalid(message: impl Into<String>) -> RunError {
    RunError::InvalidInput(message.into())
}
fn check(cancellation: &CancellationToken) -> Result<(), RunError> {
    if cancellation.is_cancelled() {
        Err(RunError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::configuration::InputModalities;

    const VALID_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn project_media_degrades_empty_and_corrupt_media_while_preserving_valid_parts() {
        let projection = crate::preparation::MediaProjection::new(
            InputModalities {
                image: true,
                audio: true,
                video: true,
                pdf: true,
            },
            false,
        );
        let mut content = Vec::new();
        project_media(
            ContentBlock::Text {
                text: "before".into(),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("text succeeds");
        project_media(
            ContentBlock::Image {
                data: String::new(),
                mime_type: "image/jpeg".into(),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("empty jpeg degrades instead of killing run");
        project_media(
            ContentBlock::Image {
                data: "/9j/4AAQ".into(),
                mime_type: "image/jpeg".into(),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("truncated jpeg degrades instead of killing run");
        project_media(
            ContentBlock::Audio {
                data: String::new(),
                mime_type: "audio/wav".into(),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("empty audio degrades instead of killing run");
        project_media(
            ContentBlock::Resource {
                uri: "maka://inline-video".into(),
                mime_type: Some("video/mp4".into()),
                text: None,
                blob: Some(String::new()),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("empty video resource degrades instead of killing run");
        project_media(
            ContentBlock::Image {
                data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB".into(),
                mime_type: "image/png".into(),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("24-byte truncated png degrades instead of killing run");
        project_media(
            ContentBlock::Image {
                data: "AAAAGGZ0eXBhdmlmAAAAAGF2aWZtaWYxAAAAMG1ldGEAAAAAAAAAJOppcnAAAAAcaXBjbxAAABRpc3BlAAAAAAAAAAEAAAAB".into(),
                mime_type: "image/avif".into(),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("non-preparable avif degrades instead of killing run");
        project_media(
            ContentBlock::Audio {
                data: VALID_PNG_B64.into(),
                mime_type: "audio/wav".into(),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("png bytes disguised as audio/wav degrade instead of killing run");
        project_media(
            ContentBlock::Resource {
                uri: "maka://inline-image".into(),
                mime_type: Some("image/png; charset=binary".into()),
                text: None,
                blob: Some(VALID_PNG_B64.into()),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("parameterized valid png resource succeeds");
        project_media(
            ContentBlock::Image {
                data: VALID_PNG_B64.into(),
                mime_type: "image/png".into(),
            },
            None,
            Language::EN,
            projection,
            &mut content,
        )
        .expect("valid png succeeds");

        assert!(matches!(
            &content[0],
            ContentPart::Text { text, .. } if text == "before"
        ));
        assert!(matches!(
            &content[1],
            ContentPart::Text { text, .. } if text.contains("Omitted invalid cell image")
        ));
        assert!(matches!(
            &content[2],
            ContentPart::Text { text, .. } if text.contains("Omitted invalid cell image")
        ));
        assert!(matches!(
            &content[3],
            ContentPart::Text { text, .. } if text.contains("Omitted invalid cell audio")
        ));
        assert!(matches!(
            &content[5],
            ContentPart::Text { text, .. } if text.contains("Omitted invalid cell resource")
        ));
        assert!(matches!(
            &content[6],
            ContentPart::Text { text, .. } if text.contains("Omitted invalid cell image")
        ));
        assert!(matches!(
            &content[7],
            ContentPart::Text { text, .. } if text.contains("Omitted invalid cell image")
        ));
        assert!(matches!(
            &content[8],
            ContentPart::Text { text, .. } if text.contains("Omitted invalid cell audio")
        ));
        assert!(matches!(
            &content[10],
            ContentPart::File { media_type, .. } if media_type == "image/png"
        ));
        assert!(matches!(
            content.last(),
            Some(ContentPart::File { media_type, .. }) if media_type == "image/png"
        ));
    }
}
