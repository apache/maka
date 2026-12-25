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
use maka_capabilities::call::Identity;
use maka_host_runtime::storage::Storage;
use maka_plugin_core::{
    scope::Scope,
    storage::{Data, Mutation, Namespace, Scan},
};
use uuid::Uuid;

async fn storage(owner: &Owner, context: &Context, session: &str) -> Result<Storage, String> {
    if !matches!(
        context.scope().identity,
        Identity::Native | Identity::Remote { .. }
    ) {
        return Err("agent_annotation_user_action_required".into());
    }
    owner.require_session(session).await?;
    let namespace = Namespace::new("maka.agent.annotations", Scope::Session(session.to_owned()))
        .map_err(|error| error.to_string())?;
    Ok(Storage::new(
        owner.store.clone(),
        owner.prefix.clone(),
        namespace,
    ))
}

pub(super) async fn list(
    owner: &Owner,
    context: &Context,
    input: AnnotationsRead,
) -> Result<AnnotationsPage, String> {
    let store = storage(owner, context, &input.session_id).await?;
    let page = store
        .live_scan(Scan {
            prefix: String::new(),
            after: input.after.map(|id| id.to_string()),
        })
        .await
        .map_err(|error| error.to_string())?;
    let parse = |key: &str| Uuid::parse_str(key).map_err(|error| error.to_string());
    let mut entries = Vec::with_capacity(page.entries.len());
    for entry in page.entries {
        let Data::Present(value) = entry.record.data else {
            return Err("agent_annotation_record_unavailable".into());
        };
        entries.push(SavedAnnotation {
            id: parse(&entry.key)?,
            revision: entry.record.revision,
            annotation: serde_json::from_value(value).map_err(|error| error.to_string())?,
        });
    }
    Ok(AnnotationsPage {
        entries,
        next_after: page.next_after.as_deref().map(parse).transpose()?,
    })
}

pub(super) async fn change(
    owner: &Owner,
    context: &Context,
    input: AnnotationChange,
) -> Result<HandlerValue, String> {
    context.operation().ok_or("agent_mutation_required")?;
    let store = storage(owner, context, &input.session_id).await?;
    if input.id.is_nil() {
        return Err("agent_annotation_invalid_id".into());
    }
    let (expected_revision, data) = match input.edit {
        AnnotationEdit::Save {
            annotation,
            expected_revision,
        } => {
            match &annotation.target {
                AnnotationTarget::History { position } => position.validate()?,
                AnnotationTarget::Bot { sequence } if *sequence > (1 << 53) - 1 => {
                    return Err("agent_annotation_invalid_sequence".into());
                }
                AnnotationTarget::Bot { .. } => {}
            }
            let quote = &annotation.quote;
            if annotation.source.trim().is_empty()
                || quote.text.trim().is_empty()
                || quote
                    .source
                    .as_ref()
                    .is_some_and(|source| source.session_id != input.session_id)
            {
                return Err("agent_annotation_invalid_passage".into());
            }
            (expected_revision, Data::Present(encode(annotation)?))
        }
        AnnotationEdit::Delete { expected_revision } => (Some(expected_revision), Data::Deleted),
    };
    let state = store
        .prepare(vec![Mutation {
            key: input.id.to_string(),
            expected_revision,
            data,
        }])
        .map_err(|error| error.to_string())?;
    Ok(HandlerValue::Commit {
        value: encode(AnnotationResult {
            revision: expected_revision.unwrap_or(0) + 1,
        })?,
        state,
    })
}
