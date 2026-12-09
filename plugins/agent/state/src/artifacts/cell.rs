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
    durable::RunSpec,
    tool_output::ImageOutput,
};
use maka_event_log::connection::Query;
use rusqlite::Connection;
use serde::de::IgnoredAny;
use std::collections::BTreeSet;

// Metadata-only views of Cell/tool media envelopes. Flat structs with IgnoredAny
// stream past arbitrary user values, text, and inline media without buffering.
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
pub(super) struct ToolReturnBody {
    #[serde(default)]
    pub projection: Option<ProjectionView>,
}
#[derive(Deserialize)]
pub(super) struct ProjectionView {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    parts: Vec<ProjectionPartView>,
}
#[derive(Deserialize)]
struct ProjectionPartView {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    image: Option<ImageOutput>,
}

impl ProjectionView {
    pub(super) fn into_images(self) -> Vec<ImageOutput> {
        if self.kind.as_deref() != Some("content") {
            return Vec::new();
        }
        self.parts
            .into_iter()
            .filter_map(|part| {
                (part.kind.as_deref() == Some("artifact"))
                    .then_some(part.image)
                    .flatten()
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InvalidImagePolicy {
    Reject,
    Skip,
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

pub(super) fn bind_projected(
    c: &Connection,
    run: RunId,
    spec: &RunSpec,
    bindings: &[tool::ProjectedImageBinding],
) -> Result<(), StoreError> {
    for binding in bindings {
        bind_images(
            c,
            run,
            spec,
            binding.fact,
            binding.revision,
            &binding.source,
            &binding.origin,
            &binding.images,
            false,
            InvalidImagePolicy::Skip,
        )?;
    }
    Ok(())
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
            if images.is_empty() {
                return Ok(());
            }
            let spec = tool::run_spec(c, run)?;
            bind_images(
                c,
                run,
                &spec,
                recorded.id,
                recorded.revision,
                result,
                &tool::BindingOrigin::Cell { cell: *cell },
                &images,
                true,
                InvalidImagePolicy::Reject,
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
            if images.is_empty() {
                return Ok(());
            }
            let spec = tool::run_spec(c, run)?;
            bind_images(
                c,
                run,
                &spec,
                recorded.id,
                recorded.revision,
                report,
                &tool::BindingOrigin::Cell { cell: *cell },
                &images,
                true,
                InvalidImagePolicy::Skip,
            )
        }
        _ => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
fn bind_images(
    c: &Connection,
    run: RunId,
    spec: &RunSpec,
    fact: FactId,
    revision: u64,
    source: &ContentRef,
    origin: &tool::BindingOrigin,
    images: &[ImageOutput],
    rebind_in_run: bool,
    on_invalid: InvalidImagePolicy,
) -> Result<(), StoreError> {
    if images.is_empty() {
        return Ok(());
    }
    let run_scope = ArtifactReadScope::from(ArtifactScope {
        owner: spec.owner.clone(),
        session: spec.session_id.clone(),
        run,
        through: revision,
    });
    let session = SessionScope {
        owner: spec.owner.clone(),
        session: spec.session_id.clone(),
    };
    let session_scope = ArtifactReadScope::from(session.clone());
    let mut seen = BTreeSet::new();
    for image in images {
        let (material, relative_path, already_in_run) =
            match verify_image(c, run, spec, &run_scope, &session, &session_scope, image) {
                Ok(verified) => verified,
                Err(StoreError::InvalidTransition(_)) if on_invalid == InvalidImagePolicy::Skip => {
                    continue;
                }
                Err(error) => return Err(error),
            };
        if already_in_run && !rebind_in_run {
            continue;
        }
        if !seen.insert(relative_path) {
            continue;
        }
        tool::bind(
            c,
            run,
            spec,
            &material.record,
            tool::BindingEvidence {
                fact,
                revision,
                source,
                origin,
            },
        )?;
    }
    Ok(())
}

fn verify_image(
    c: &Connection,
    run: RunId,
    spec: &RunSpec,
    run_scope: &ArtifactReadScope,
    session: &SessionScope,
    session_scope: &ArtifactReadScope,
    image: &ImageOutput,
) -> Result<(read::Material, String, bool), StoreError> {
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
    identity(relative_path)?;
    let (material, already_in_run) = match read::lookup(c, run_scope, relative_path)? {
        Some(material) => (material, true),
        None => match read::lookup(c, session_scope, relative_path)? {
            Some(material) => (material, false),
            None => match read::producer_scope(c, session.clone(), relative_path)? {
                Some(producer) if producer.run != run => {
                    match read::lookup(c, &ArtifactReadScope::from(producer), relative_path)? {
                        Some(material) => (material, false),
                        None => {
                            return Err(invalid(
                                "Cell image lacks original Run/session artifact evidence",
                            ));
                        }
                    }
                }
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
    if material.record.artifact.kind != maka_agent_facts::artifact::ArtifactKind::Image
        || maka_agent_facts::tool_output::normalize_image_mime(&image.mime_type).is_none()
    {
        return Err(invalid("Cell image requires a supported image artifact"));
    }
    Ok((material, relative_path.clone(), already_in_run))
}

pub(super) struct VerifyImage {
    pub run: RunId,
    pub image: ImageOutput,
}

impl Query for VerifyImage {
    type Output = ();
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let spec = tool::run_spec(c, self.run)?;
        let high_water: i64 = c.query_row(
            "SELECT max(revision) FROM agent_facts WHERE run=?",
            [self.run.to_string()],
            |r| r.get(0),
        )?;
        let run_scope = ArtifactReadScope::from(ArtifactScope {
            owner: spec.owner.clone(),
            session: spec.session_id.clone(),
            run: self.run,
            through: from_sql_integer(high_water)?,
        });
        let session = SessionScope {
            owner: spec.owner.clone(),
            session: spec.session_id.clone(),
        };
        let session_scope = ArtifactReadScope::from(session.clone());
        verify_image(
            c,
            self.run,
            &spec,
            &run_scope,
            &session,
            &session_scope,
            &self.image,
        )?;
        Ok(())
    }
}
