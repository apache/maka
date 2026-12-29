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

use super::{Connection, Query, RoomStore, StoreError, params};

pub(super) const SHARED: &str = "(
    EXISTS(SELECT 1 FROM agent_room_members other
           WHERE other.member_session=s.id
             AND other.session IS NOT json_extract(s.configuration,'$.homeRoom.roomSessionId')
             AND NOT EXISTS(SELECT 1 FROM session_retirements d
                            WHERE d.session_id=other.session AND d.remove_session=1))
    OR EXISTS(SELECT 1 FROM agent_joined_room_actors a
              JOIN agent_joined_remote_rooms joined ON joined.join_id=a.join_id
              WHERE a.local_session_id=s.id AND joined.state='active'
                AND joined.membership_id IS NOT json_extract(s.configuration,'$.homeRoom.membershipId'))
)";

#[derive(PartialEq, Eq)]
pub struct HomeMember {
    pub session: String,
    pub archived: bool,
    pub archived_with_room: bool,
    pub shared: bool,
}

pub struct RoomHomes {
    owner: String,
    room: String,
    pub members: Vec<HomeMember>,
}

impl RoomStore {
    pub async fn homes(&self, room: &str) -> Result<RoomHomes, StoreError> {
        self.data
            .query(RoomHomes {
                owner: serde_json::to_string(&self.owner)?,
                room: room.to_owned(),
                members: Vec::new(),
            })
            .await
    }

    pub async fn active_guest_count(&self, room: &str) -> Result<u64, StoreError> {
        self.data
            .query(GuestCount(
                serde_json::to_string(&self.owner)?,
                room.to_owned(),
            ))
            .await
    }
}

impl Query for RoomHomes {
    type Output = Self;

    fn execute(mut self, c: &Connection) -> Result<Self, StoreError> {
        self.members = self.read(c)?;
        Ok(self)
    }
}

impl RoomHomes {
    fn read(&self, c: &Connection) -> Result<Vec<HomeMember>, StoreError> {
        let mut statement = c.prepare_cached(&format!(
            "SELECT s.id, s.archived, m.archived_with_room,
                    {SHARED}
             FROM agent_room_members m JOIN session_control s ON s.id=m.member_session
             WHERE m.owner=? AND m.session=? AND s.catalog_unpinned=1
               AND json_extract(s.configuration,'$.homeRoom.kind')='local'
               AND json_extract(s.configuration,'$.homeRoom.roomSessionId')=m.session
             ORDER BY m.member_session"
        ))?;
        statement
            .query_map(params![self.owner, self.room], |row| {
                Ok(HomeMember {
                    session: row.get(0)?,
                    archived: row.get(1)?,
                    archived_with_room: row.get(2)?,
                    shared: row.get(3)?,
                })
            })?
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    pub fn validate(&self, c: &Connection) -> Result<(), StoreError> {
        if self.read(c)? != self.members {
            return Err(StoreError::SessionBusy);
        }
        Ok(())
    }

    pub fn mark_archived(
        &self,
        c: &Connection,
        session: &str,
        archived: bool,
    ) -> Result<(), StoreError> {
        c.prepare_cached("UPDATE agent_room_members SET archived_with_room=? WHERE owner=? AND session=? AND member_session=?")?
            .execute(params![archived, self.owner, self.room, session])?;
        Ok(())
    }
}

struct GuestCount(String, String);

impl Query for GuestCount {
    type Output = u64;

    fn execute(self, c: &Connection) -> Result<u64, StoreError> {
        Ok(c.query_row(
            "SELECT COUNT(*) FROM agent_room_memberships WHERE owner=? AND room=? AND status='active'",
            params![self.0, self.1], |row| row.get(0),
        )?)
    }
}
