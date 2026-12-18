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

use crate::ContentBlob;
use maka_agent_facts::artifact::{ArtifactKind, PublishedArtifact};
use maka_event_log::StoreError;
use rusqlite::{Connection, params};

const PAGE_LIMIT: i64 = 128;

pub(crate) fn normalize_media_kind(record: &mut PublishedArtifact) -> bool {
    if record.artifact.kind != ArtifactKind::File {
        return false;
    }
    let Some(mime) = record.artifact.mime_type.as_deref() else {
        return false;
    };
    let derived = ArtifactKind::from_mime(mime);
    if matches!(derived, ArtifactKind::Audio | ArtifactKind::Video) {
        record.artifact.kind = derived;
        return true;
    }
    false
}

pub(crate) fn migrate_artifact_media_kinds(c: &Connection) -> Result<(), StoreError> {
    migrate_agent_artifacts(c)?;
    migrate_session_registrations(c)?;
    Ok(())
}

fn migrate_agent_artifacts(c: &Connection) -> Result<(), StoreError> {
    let mut last_session = String::new();
    let mut last_artifact = String::new();
    loop {
        let rows: Vec<(String, String, String)> = {
            let mut stmt = c.prepare_cached(
                "SELECT session, artifact, record_json
                 FROM agent_artifacts
                 WHERE (session > ?1 OR (session = ?1 AND artifact > ?2))
                   AND json_extract(record_json, '$.artifact.kind') = 'file'
                   AND (
                     lower(coalesce(json_extract(record_json, '$.artifact.mimeType'), '')) LIKE 'audio/%'
                     OR lower(coalesce(json_extract(record_json, '$.artifact.mimeType'), '')) LIKE 'video/%'
                   )
                 ORDER BY session, artifact
                 LIMIT ?3",
            )?;
            stmt.query_map(params![last_session, last_artifact, PAGE_LIMIT], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        if rows.is_empty() {
            break;
        }
        let mut update = c.prepare_cached(
            "UPDATE agent_artifacts SET record_json = ?1 WHERE session = ?2 AND artifact = ?3",
        )?;
        for (session, artifact, record_json) in rows {
            let mut record: PublishedArtifact = serde_json::from_str(&record_json)?;
            if normalize_media_kind(&mut record) {
                let upgraded = serde_json::to_string(&record)?;
                update.execute(params![upgraded, session, artifact])?;
            }
            last_session = session;
            last_artifact = artifact;
        }
    }
    Ok(())
}

fn migrate_session_registrations(c: &Connection) -> Result<(), StoreError> {
    let mut last_session = String::new();
    let mut last_artifact = String::new();
    loop {
        let rows: Vec<(String, String, i64, Vec<u8>)> = {
            let mut stmt = c.prepare_cached(
                "SELECT r.session, r.artifact, r.body_content_id, maka_content_bytes(b.payload, b.encoding)
                 FROM agent_session_artifact_registrations r
                 JOIN contents b ON b.id = r.body_content_id
                 WHERE (r.session > ?1 OR (r.session = ?1 AND r.artifact > ?2))
                   AND json_extract(CAST(maka_content_bytes(b.payload, b.encoding) AS TEXT), '$.record.artifact.kind') = 'file'
                   AND (
                     lower(coalesce(json_extract(CAST(maka_content_bytes(b.payload, b.encoding) AS TEXT), '$.record.artifact.mimeType'), '')) LIKE 'audio/%'
                     OR lower(coalesce(json_extract(CAST(maka_content_bytes(b.payload, b.encoding) AS TEXT), '$.record.artifact.mimeType'), '')) LIKE 'video/%'
                   )
                 ORDER BY r.session, r.artifact
                 LIMIT ?3",
            )?;
            stmt.query_map(params![last_session, last_artifact, PAGE_LIMIT], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        if rows.is_empty() {
            break;
        }
        let mut update = c.prepare_cached(
            "UPDATE agent_session_artifact_registrations
             SET body_content_id = ?1
             WHERE session = ?2 AND artifact = ?3",
        )?;
        let mut release = c.prepare_cached(
            "INSERT OR IGNORE INTO pending_content_releases(content_id) VALUES(?1)",
        )?;
        for (session, artifact, old_body_id, raw_bytes) in rows {
            let mut reg: crate::artifacts::Registration = serde_json::from_slice(&raw_bytes)?;
            if normalize_media_kind(&mut reg.record) {
                let new_body_id = ContentBlob::json(&reg)?.store(c)?;
                update.execute(params![new_body_id, session, artifact])?;
                if new_body_id != old_body_id {
                    release.execute(params![old_body_id])?;
                }
            }
            last_session = session;
            last_artifact = artifact;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::artifact::{Artifact, ArtifactSource, PublishedArtifact};
    use maka_agent_facts::durable::{ContentRef, RunOwner};
    use maka_event_log::migration;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn v96_upgrades_agent_artifacts_and_registrations_in_place_without_mutating_payloads() {
        let c = Connection::open_in_memory().unwrap();
        let pre_v96: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS.iter().filter(|m| m.version < 96))
            .copied()
            .collect();
        migration::run(&c, &pre_v96).unwrap();

        let owner: RunOwner = serde_json::from_value(json!({
            "deployment": Uuid::new_v4(),
            "namespace": [Uuid::new_v4()]
        }))
        .unwrap();
        let owner_json = serde_json::to_string(&owner).unwrap();
        let payload = ContentBlob::new(vec![
            b'R', b'I', b'F', b'F', 36, 0, 0, 0, b'W', b'A', b'V', b'E', b'f', b'm', b't', b' ',
        ]);
        let payload_id = payload.store(&c).unwrap();
        let payload_ref: ContentRef = payload.reference().clone();

        let legacy_audio = PublishedArtifact {
            artifact: Artifact {
                id: "art-audio-1".into(),
                session_id: "sess-1".into(),
                turn_id: "upload_op1".into(),
                created_at: 1,
                name: "voice.wav".into(),
                kind: ArtifactKind::File,
                size_bytes: payload_ref.bytes,
                mime_type: Some("audio/wav".into()),
                source: ArtifactSource::UserUpload,
                summary: Some(payload_ref.digest.clone()),
            },
            payload: payload_ref.clone(),
        };
        let legacy_reg = json!({
            "schemaVersion": maka_agent_facts::durable::SCHEMA_VERSION,
            "owner": owner,
            "operation": "op1",
            "origin": { "kind": "upload", "logical_id": "op1" },
            "record": legacy_audio,
        });
        let old_body = ContentBlob::json(&legacy_reg).unwrap();
        let old_body_id = old_body.store(&c).unwrap();

        c.execute(
            "INSERT INTO agent_session_artifact_registrations(session, artifact, owner, operation, body_content_id, content_id, provenance_content_id)
             VALUES('sess-1', 'art-audio-1', ?1, 'op1', ?2, ?3, NULL)",
            params![owner_json, old_body_id, payload_id],
        )
        .unwrap();
        c.execute(
            "INSERT INTO agent_artifacts(session, artifact, owner, record_json, content_id)
             VALUES('sess-1', 'art-audio-1', ?1, ?2, ?3)",
            params![
                owner_json,
                serde_json::to_string(&legacy_audio).unwrap(),
                payload_id
            ],
        )
        .unwrap();

        // Run full catalog to apply v96 on top of v95
        let all: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS.iter())
            .copied()
            .collect();
        migration::run(&c, &all).unwrap();

        // 1. agent_artifacts upgraded in place to Audio
        let upgraded_json: String = c
            .query_row(
                "SELECT record_json FROM agent_artifacts WHERE session='sess-1' AND artifact='art-audio-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let upgraded: PublishedArtifact = serde_json::from_str(&upgraded_json).unwrap();
        assert_eq!(upgraded.artifact.kind, ArtifactKind::Audio);
        assert_eq!(upgraded.payload, payload_ref);

        // 2. agent_session_artifact_registrations upgraded in place to Audio, old body queued for release
        let (new_body_id, new_raw): (i64, Vec<u8>) = c
            .query_row(
                "SELECT r.body_content_id, maka_content_bytes(b.payload, b.encoding)
                 FROM agent_session_artifact_registrations r
                 JOIN contents b ON b.id = r.body_content_id
                 WHERE r.session='sess-1' AND r.artifact='art-audio-1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_ne!(new_body_id, old_body_id);
        let reg_val: serde_json::Value = serde_json::from_slice(&new_raw).unwrap();
        assert_eq!(reg_val["record"]["artifact"]["kind"], "audio");

        let queued: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM pending_content_releases WHERE content_id = ?1",
                [old_body_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(queued, 1);

        // 3. Payload content row is untouched
        let retained_payload: i64 = c
            .query_row(
                "SELECT content_id FROM agent_artifacts WHERE session='sess-1' AND artifact='art-audio-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(retained_payload, payload_id);
    }
}
