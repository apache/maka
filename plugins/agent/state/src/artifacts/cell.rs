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
use super::*;
use maka_agent_facts::{
    attachment::StorageRef,
    cells::{CellEvent, CellId},
    external_effects::ExternalEffectEvent,
    tool_output::ImageOutput,
};
use rusqlite::Connection;
use serde::de::IgnoredAny;
use std::collections::BTreeSet;

// Metadata-only views of Cell/tool media envelopes. IgnoredAny streams past
// arbitrary user values and inline media without allocating them.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    #[serde(rename = "state")]
    _state: Completed,
    cell_id: CellId,
    content: Vec<Output>,
    #[serde(rename = "result")]
    _result: IgnoredAny,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Completed {
    Completed,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Interruption {
    cell: CellId,
    #[serde(rename = "diagnostic")]
    _diagnostic: IgnoredAny,
    #[serde(rename = "children")]
    _children: IgnoredAny,
    prior_output: Option<PriorOutput>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PriorOutput {
    content: Vec<Output>,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum OutputKind {
    Text,
    Image,
    Media,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    kind: OutputKind,
    image: Option<ImageOutput>,
    #[serde(rename = "text")]
    _text: Option<IgnoredAny>,
    #[serde(rename = "content")]
    _content: Option<IgnoredAny>,
    #[serde(rename = "detail")]
    _detail: Option<IgnoredAny>,
}
#[derive(Deserialize)]
struct ToolReturnEnvelope {
    #[serde(default)]
    body: Option<ToolReturnBody>,
}
#[derive(Deserialize)]
struct ToolReturnBody {
    #[serde(default)]
    projection: Option<ProjectionView>,
}
#[derive(Deserialize)]
struct ExternalReturnEnvelope {
    #[serde(default)]
    projection: Option<ProjectionView>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ProjectionView {
    Content(ContentProjection),
    Other(IgnoredAny),
}
#[derive(Deserialize)]
struct ContentProjection {
    #[serde(rename = "kind")]
    _kind: ContentKind,
    parts: Vec<ProjectionPartView>,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ContentKind {
    Content,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProjectionPartKind {
    Text,
    Artifact,
    Audio,
}
#[derive(Deserialize)]
struct ProjectionPartView {
    kind: ProjectionPartKind,
    image: Option<ImageOutput>,
    #[serde(rename = "text")]
    _text: Option<IgnoredAny>,
    #[serde(rename = "audio")]
    _audio: Option<IgnoredAny>,
}

fn extract_cell_outputs(content: Vec<Output>) -> Result<Vec<ImageOutput>, StoreError> {
    let mut images = Vec::new();
    for output in content {
        match (output.kind, output.image) {
            (OutputKind::Image, Some(image)) => images.push(image),
            (OutputKind::Text | OutputKind::Media, None) => {}
            _ => {
                return Err(invalid(
                    "Cell image descriptor differs from its output kind",
                ));
            }
        }
    }
    Ok(images)
}

fn extract_projection_images(projection: Option<ProjectionView>) -> Vec<ImageOutput> {
    let Some(ProjectionView::Content(ContentProjection { parts, .. })) = projection else {
        return Vec::new();
    };
    parts
        .into_iter()
        .filter_map(|part| match (part.kind, part.image) {
            (ProjectionPartKind::Artifact, Some(image)) => Some(image),
            _ => None,
        })
        .collect()
}

pub(super) fn completed(
    c: &Connection,
    run: RunId,
    recorded: &RecordedFact,
) -> Result<(), StoreError> {
    match &recorded.fact {
        Fact::Cell {
            event: CellEvent::Completed { cell, result, .. },
        } => {
            let Observation {
                cell_id, content, ..
            } = tool::owned_decode(c, run, result)?;
            if cell_id != *cell || recorded.run != run {
                return Err(invalid(
                    "Cell completion media source differs from original Cell/Run",
                ));
            }
            let images = extract_cell_outputs(content)?;
            bind_images(
                c,
                run,
                recorded,
                result,
                &tool::BindingOrigin::Cell { cell: *cell },
                images,
                true,
            )
        }
        Fact::Cell {
            event: CellEvent::Interrupted { cell, report },
        } => {
            let Interruption {
                cell: report_cell,
                prior_output,
                ..
            } = tool::owned_decode(c, run, report)?;
            if report_cell != *cell || recorded.run != run {
                return Err(invalid(
                    "Cell interruption media source differs from original Cell/Run",
                ));
            }
            let Some(PriorOutput { content }) = prior_output else {
                return Ok(());
            };
            let images = extract_cell_outputs(content)?;
            bind_images(
                c,
                run,
                recorded,
                report,
                &tool::BindingOrigin::Cell { cell: *cell },
                images,
                true,
            )
        }
        Fact::LocalToolReturned { tool, result, .. } => {
            if recorded.run != run {
                return Err(invalid("artifact fact belongs to another Run"));
            }
            let envelope: ToolReturnEnvelope = tool::owned_decode(c, run, result)?;
            let images = extract_projection_images(envelope.body.and_then(|body| body.projection));
            bind_images(
                c,
                run,
                recorded,
                result,
                &tool::BindingOrigin::Tool { tool: tool.clone() },
                images,
                false,
            )
        }
        Fact::ExternalEffect {
            event: ExternalEffectEvent::Returned { key, output, .. },
        } => {
            if recorded.run != run {
                return Err(invalid("artifact fact belongs to another Run"));
            }
            let envelope: ExternalReturnEnvelope = tool::owned_decode(c, run, output)?;
            let images = extract_projection_images(envelope.projection);
            bind_images(
                c,
                run,
                recorded,
                output,
                &tool::BindingOrigin::ExternalTool { key: *key },
                images,
                false,
            )
        }
        _ => Ok(()),
    }
}

fn bind_images(
    c: &Connection,
    run: RunId,
    recorded: &RecordedFact,
    source: &ContentRef,
    origin: &tool::BindingOrigin,
    images: Vec<ImageOutput>,
    rebind_in_run: bool,
) -> Result<(), StoreError> {
    if images.is_empty() {
        return Ok(());
    }
    let spec = tool::run_spec(c, run)?;
    let run_scope = ArtifactReadScope::from(ArtifactScope {
        owner: spec.owner.clone(),
        session: spec.session_id.clone(),
        run,
        through: recorded.revision,
    });
    let session = SessionScope {
        owner: spec.owner.clone(),
        session: spec.session_id.clone(),
    };
    let session_scope = ArtifactReadScope::from(session.clone());
    let mut seen = BTreeSet::new();
    for image in images {
        let StorageRef::SessionFile {
            session_id,
            relative_path,
        } = &image.reference
        else {
            return Err(invalid(
                "Cell image requires an immutable artifact captured by its native producer",
            ));
        };
        if session_id != &spec.session_id {
            return Err(invalid(
                "Cell image requires an explicitly authorized session copy",
            ));
        }
        let (material, already_in_run) = match read::lookup(c, &run_scope, relative_path)? {
            Some(material) => (material, true),
            None => match read::lookup(c, &session_scope, relative_path)? {
                Some(material) => (material, false),
                None => match read::producer_scope(c, session.clone(), relative_path)? {
                    Some(producer) if producer.run != run => (
                        read::lookup(c, &ArtifactReadScope::from(producer), relative_path)?
                            .ok_or_else(|| {
                                invalid("Cell image lacks original Run/session artifact evidence")
                            })?,
                        false,
                    ),
                    _ => {
                        return Err(invalid(
                            "Cell image lacks original Run/session artifact evidence",
                        ));
                    }
                },
            },
        };
        if material.record.artifact.mime_type.as_deref() != Some(image.mime_type.as_str()) {
            return Err(invalid("Cell image MIME differs from original artifact"));
        }
        if already_in_run && !rebind_in_run {
            continue;
        }
        if !seen.insert(relative_path.clone()) {
            continue;
        }
        tool::bind(
            c,
            run,
            &spec,
            &material.record,
            tool::BindingEvidence {
                fact: recorded.id,
                revision: recorded.revision,
                source,
                origin,
            },
        )?;
    }
    Ok(())
}
