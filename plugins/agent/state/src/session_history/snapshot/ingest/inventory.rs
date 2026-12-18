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

type EntryPage = (Vec<(u64, Entry)>, Option<u64>);

impl Snapshot {
    pub async fn artifact_record(
        &self,
        session: String,
        id: String,
    ) -> Result<Option<PublishedArtifact>, StoreError> {
        self.data
            .query(ArtifactRecord {
                snapshot: self.clone(),
                session,
                id,
            })
            .await
    }
    pub async fn inventory_entries(
        &self,
        after: Option<u64>,
        limit: u32,
    ) -> Result<EntryPage, StoreError> {
        self.data
            .query(Entries {
                snapshot: self.clone(),
                filter: Filter::All,
                after,
                limit,
            })
            .await
    }
    /// The rows needed to enumerate the verified media closure across Forks/imports.
    pub async fn artifacts_and_markers(
        &self,
        after: Option<u64>,
        limit: u32,
    ) -> Result<(Vec<(u64, Entry)>, Option<u64>), StoreError> {
        self.data
            .query(Entries {
                snapshot: self.clone(),
                filter: Filter::ArtifactsAndMarkers,
                after,
                limit,
            })
            .await
    }
    pub async fn artifact_entries(
        &self,
        owner: RunOwner,
        session: String,
        after: Option<u64>,
        limit: u32,
    ) -> Result<EntryPage, StoreError> {
        self.data
            .query(Entries {
                snapshot: self.clone(),
                filter: Filter::Session(Some(owner), session),
                after,
                limit,
            })
            .await
    }
    /// Original media scopes remain metadata inside this actual Snapshot; this
    /// does not create a current ArtifactStore owner from a serialized locator.
    pub async fn artifact_records(
        &self,
        session: String,
        after: Option<u64>,
        limit: u32,
    ) -> Result<EntryPage, StoreError> {
        self.data
            .query(Entries {
                snapshot: self.clone(),
                filter: Filter::Session(None, session),
                after,
                limit,
            })
            .await
    }
}
struct ArtifactRecord {
    snapshot: Snapshot,
    session: String,
    id: String,
}
impl Query for ArtifactRecord {
    type Output = Option<PublishedArtifact>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        read::authorize(c, &self.snapshot)?;
        let mut statement=c.prepare_cached("SELECT DISTINCT json_extract(entry_json,'$.owner'),json_extract(entry_json,'$.record') FROM agent_history_snapshot_entries WHERE snapshot=?1 AND kind='artifact' AND json_extract(entry_json,'$.session')=?2 AND json_extract(entry_json,'$.record.artifact.id')=?3 LIMIT 2")?;
        let mut rows =
            statement.query(params![self.snapshot.id.to_string(), self.session, self.id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let encoded: String = row.get(1)?;
        let mut record: PublishedArtifact = serde_json::from_str(&encoded)?;
        crate::migrate_v96::normalize_media_kind(&mut record);
        if rows.next()?.is_some() {
            return Err(invalid(
                "historical artifact has ambiguous original scopes or records",
            ));
        }
        Ok(Some(record))
    }
}
enum Filter {
    All,
    ArtifactsAndMarkers,
    Session(Option<RunOwner>, String),
}
struct Entries {
    snapshot: Snapshot,
    filter: Filter,
    after: Option<u64>,
    limit: u32,
}
impl Query for Entries {
    type Output = EntryPage;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        read::authorize(c, &self.snapshot)?;
        let limit = super::super::super::sql::limit(self.limit)?;
        let after = self.after.map(bind_u64).transpose()?.unwrap_or(-1);
        let (sql, values): (&str, Vec<rusqlite::types::Value>) = match &self.filter {
            Filter::All => return inventory_page(c, &self.snapshot, after, limit),
            Filter::ArtifactsAndMarkers => (
                "SELECT ordinal,entry_json FROM agent_history_snapshot_entries WHERE snapshot=?1 AND ordinal>?2 AND (kind='artifact' OR (kind='run' AND historical=1)) ORDER BY ordinal LIMIT ?3",
                vec![
                    self.snapshot.id.to_string().into(),
                    after.into(),
                    i64::from(limit + 1).into(),
                ],
            ),
            Filter::Session(Some(owner), session) => (
                "SELECT ordinal,entry_json FROM agent_history_snapshot_entries WHERE snapshot=?1 AND kind='artifact' AND json_extract(entry_json,'$.owner')=?2 AND json_extract(entry_json,'$.session')=?3 AND ordinal>?4 ORDER BY ordinal LIMIT ?5",
                vec![
                    self.snapshot.id.to_string().into(),
                    serde_json::to_string(owner)?.into(),
                    session.clone().into(),
                    after.into(),
                    i64::from(limit + 1).into(),
                ],
            ),
            Filter::Session(None, session) => (
                "SELECT ordinal,entry_json FROM agent_history_snapshot_entries WHERE snapshot=?1 AND kind='artifact' AND json_extract(entry_json,'$.session')=?2 AND ordinal>?3 ORDER BY ordinal LIMIT ?4",
                vec![
                    self.snapshot.id.to_string().into(),
                    session.clone().into(),
                    after.into(),
                    i64::from(limit + 1).into(),
                ],
            ),
        };
        let mut entries = c
            .prepare_cached(sql)?
            .query_map(rusqlite::params_from_iter(values), |row| {
                Ok((read_u64(row, 0)?, row.get::<_, String>(1)?))
            })?
            .map(|row| {
                let (ordinal, encoded) = row?;
                let mut entry: Entry = serde_json::from_str(&encoded)?;
                if let Entry::Artifact { record, .. } = &mut entry {
                    crate::migrate_v96::normalize_media_kind(record);
                }
                Ok((ordinal, entry))
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let more = entries.len() > limit as usize;
        entries.truncate(limit as usize);
        let next = if more {
            entries.last().map(|(ordinal, _)| *ordinal)
        } else {
            None
        };
        Ok((entries, next))
    }
}

fn inventory_page(
    c: &Connection,
    snapshot: &Snapshot,
    after: i64,
    limit: u32,
) -> Result<EntryPage, StoreError> {
    let mut statement = c.prepare_cached(
        "SELECT p.first_ordinal,maka_content_bytes(b.payload,b.encoding) FROM agent_history_snapshot_inventory_pages p
         JOIN contents b ON b.id=p.content_id
         WHERE p.snapshot=?1 AND p.first_ordinal>=coalesce((
             SELECT max(first_ordinal) FROM agent_history_snapshot_inventory_pages WHERE snapshot=?1 AND first_ordinal<=?2
         ),0) ORDER BY p.first_ordinal",
    )?;
    let mut rows = statement.query(params![snapshot.id.to_string(), after])?;
    let mut entries = Vec::with_capacity(limit as usize);
    while let Some(row) = rows.next()? {
        let first: i64 = row.get(0)?;
        let page: InventoryPage = serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)?;
        for (offset, mut entry) in page.entries.into_iter().enumerate() {
            let ordinal = first + offset as i64;
            if ordinal <= after {
                continue;
            }
            if entries.len() == limit as usize {
                let next = entries.last().map(|(ordinal, _)| *ordinal);
                return Ok((entries, next));
            }
            if let Entry::Artifact { record, .. } = &mut entry {
                crate::migrate_v96::normalize_media_kind(record);
            }
            entries.push((ordinal as u64, entry));
        }
    }
    Ok((entries, None))
}
