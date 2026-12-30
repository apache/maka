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

use super::{
    invite::{Read, Write, authorize, bump, validate_display_name},
    *,
};
use maka_agent_facts::room::{ActorProfile, RoomCore};
use maka_room_runtime::{
    ActorId, MemberId, OpenLane, Principal, RoomLayout, SpaceBinding, SpaceId,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum CoreRequest {
    Read,
    Attach { session_id: String, title: String },
    Detach { session_id: String },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SelfAgentBinding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attached_session_hints: Vec<String>,
}

pub(super) fn load_self_agent_binding(
    db: &Connection,
    membership_id: &str,
    chat_only: bool,
    session_hint: Option<String>,
    title: Option<String>,
) -> Result<Option<SelfAgentBinding>, StoreError> {
    if chat_only {
        return Ok(None);
    }
    let mut stmt = db.prepare_cached(
        "SELECT session_hint
         FROM agent_room_actors
         WHERE membership_id = ?1 AND is_default = 0 AND session_hint IS NOT NULL
         ORDER BY session_hint ASC",
    )?;
    let attached_session_hints = stmt
        .query_map([membership_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(SelfAgentBinding {
        session_hint,
        title,
        attached_session_hints,
    }))
}

pub(super) fn has_chat(db: &Connection, owner: &str, room: &str) -> Result<bool, StoreError> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM json_each(spaces) WHERE value->>'package'=?)
         FROM agent_room_spaces WHERE owner=? AND room=?",
        params![maka_room_runtime::CHAT_PACKAGE, owner, room],
        |row| row.get(0),
    )
    .optional()?
    .ok_or(StoreError::SessionNotFound)
}

pub(super) fn require_chat(db: &Connection, owner: &str, room: &str) -> Result<(), StoreError> {
    if !has_chat(db, owner, room)? {
        return Err(invalid("Chat is not mounted in this Room"));
    }
    Ok(())
}

pub(super) fn store_layout(
    db: &Connection,
    owner: &str,
    room: &str,
    layout: &RoomLayout,
) -> Result<bool, StoreError> {
    layout.validate().map_err(invalid)?;
    Ok(db.execute(
        "INSERT INTO agent_room_spaces(owner,room,primary_space_id,spaces,service_bindings)
        VALUES(?,?,?,?,?) ON CONFLICT(owner,room) DO UPDATE SET primary_space_id=excluded.primary_space_id,
        spaces=excluded.spaces, service_bindings=excluded.service_bindings
        WHERE primary_space_id!=excluded.primary_space_id OR spaces!=excluded.spaces OR service_bindings!=excluded.service_bindings",
        params![owner, room, layout.primary.as_str(), serde_json::to_string(&layout.spaces)?, serde_json::to_string(&layout.bindings)?],
    )? > 0)
}

pub fn strip_guest_layout(layout: &mut RoomLayout) {
    for space in &mut layout.spaces {
        space.config = serde_json::json!({});
    }
}

pub(super) fn layout(db: &Connection, owner: &str, room: &str) -> Result<RoomLayout, StoreError> {
    let (primary, spaces, bindings): (String, String, String) = db
        .query_row("SELECT primary_space_id,spaces,service_bindings FROM agent_room_spaces WHERE owner=? AND room=?", params![owner, room], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?
        .ok_or(StoreError::SessionNotFound)?;
    Ok(RoomLayout {
        primary: SpaceId::new(primary).map_err(invalid)?,
        spaces: serde_json::from_str(&spaces)?,
        bindings: serde_json::from_str(&bindings)?,
    })
}

fn snapshot(db: &Connection, owner: &str, room: &str) -> Result<RoomCore, StoreError> {
    let layout = layout(db, owner, room)?;
    let actors = room_actors(db, owner, room, RosterScope::Visible)?;
    Ok(RoomCore { layout, actors })
}

pub(super) enum RosterScope {
    Visible,
    Bound,
}

fn room_actors(
    db: &Connection,
    owner: &str,
    room: &str,
    scope: RosterScope,
) -> Result<Vec<ActorProfile>, StoreError> {
    let mut actors = Vec::new();
    for entry in home_roster(db, owner, room, scope)? {
        let actor = member_id(room, &entry.address);
        let member = match entry
            .address
            .strip_prefix("maka://root/")
            .and_then(|s| s.split_once("/session/"))
        {
            Some((root, _)) => participant_id("root", room, root),
            None => "home".to_owned(),
        };
        actors.push(ActorProfile {
            principal: Principal {
                member: MemberId::new(member).map_err(invalid)?,
                actor: ActorId::new(actor).map_err(invalid)?,
            },
            name: entry.name,
            avatar_id: entry.avatar_id,
        });
    }
    let mut stmt = db.prepare_cached(
        "SELECT m.membership_id,m.human_display_name,m.human_avatar_id,a.actor_id,a.title,a.avatar_id
        FROM agent_room_memberships m LEFT JOIN agent_room_actors a ON m.membership_id=a.membership_id AND m.mode='collaborate'
        WHERE m.owner=? AND m.room=? AND m.status='active' ORDER BY m.membership_id,a.actor_id",
    )?;
    let mut rows = stmt.query(params![owner, room])?;
    while let Some(row) = rows.next()? {
        let member = MemberId::new(row.get::<_, String>(0)?).map_err(invalid)?;
        if actors.last().is_none_or(|p| p.principal.member != member) {
            actors.push(ActorProfile {
                principal: Principal {
                    member: member.clone(),
                    actor: ActorId::new("human").map_err(invalid)?,
                },
                name: row.get(1)?,
                avatar_id: row.get(2)?,
            });
        }
        if let Some(actor) = row.get::<_, Option<String>>(3)? {
            actors.push(ActorProfile {
                principal: Principal {
                    member,
                    actor: ActorId::new(actor).map_err(invalid)?,
                },
                name: row.get(4)?,
                avatar_id: row.get(5)?,
            });
        }
    }
    Ok(actors)
}

pub(super) fn validate_session_id(id: &str) -> Result<&str, StoreError> {
    if id.trim().is_empty() || id.chars().any(char::is_control) {
        return Err(invalid("Invalid Room agent session ID"));
    }
    Ok(id.trim())
}

fn changed<T>(
    db: &Connection,
    owner: &str,
    room: &str,
    value: T,
    changed: bool,
) -> Result<Prepared<T>, StoreError> {
    if changed {
        bump(db, owner, room)?;
    }
    Ok(Prepared {
        value,
        changed,
        notification: if changed {
            Notification::METADATA.with_sessions([room.to_owned()])
        } else {
            Notification::NONE
        },
    })
}

pub(super) fn member_route(id: &str) -> String {
    format!("\0room/member/{id}")
}

pub(super) fn local_member_route(room: &str, session: &str) -> String {
    format!("\0room/local-member/{}/{room}/{session}", room.len())
}

pub(super) fn guest_agent_route(member: &str, session: &str) -> String {
    format!("\0room/guest-agent/{}/{member}/{session}", member.len())
}

pub fn space_route(room: &str, space: &SpaceId) -> String {
    format!("\0room/space/{}/{room}/{}", room.len(), space.as_str())
}

pub struct LaneLease {
    pub binding: SpaceBinding,
    room: maka_event_log::SessionSubscription,
    member: maka_event_log::SessionSubscription,
    space: maka_event_log::SessionSubscription,
}

impl LaneLease {
    pub async fn revoked(&mut self) -> Result<(), StoreError> {
        tokio::select! {
            result = self.room.changed() => result,
            result = self.member.changed() => result,
            result = self.space.changed() => result,
        }
    }
}

impl RoomStore {
    pub async fn authorize_lane(
        &self,
        peer: String,
        open: OpenLane,
    ) -> Result<LaneLease, StoreError> {
        self.lane_lease(Some(peer), open).await
    }

    pub async fn local_lane(&self, open: OpenLane) -> Result<LaneLease, StoreError> {
        self.lane_lease(None, open).await
    }

    async fn lane_lease(
        &self,
        peer: Option<String>,
        open: OpenLane,
    ) -> Result<LaneLease, StoreError> {
        let room = self.data.subscribe_session_deactivation(&open.room)?;
        let member = self
            .data
            .subscribe_session(&member_route(open.member.as_str()))?;
        let space = self
            .data
            .subscribe_session(&space_route(&open.room, &open.space))?;
        let owner = serde_json::to_string(&self.owner)?;
        let binding = self
            .data
            .query(Read(move |db: &Connection| {
                if let Some(peer) = peer {
                    let guest = authorize(db, &owner, &peer, open.member.as_str())?;
                    if guest.room != open.room || guest.chat_only {
                        return Err(StoreError::SessionNotFound);
                    }
                } else {
                    ensure_room_writable(db, &owner, &open.room)?;
                    if open.member.as_str() != "home" {
                        return Err(StoreError::SessionNotFound);
                    }
                }
                let raw: String = db
                    .query_row(
                        "SELECT value FROM agent_room_spaces, json_each(spaces)
                 WHERE owner=? AND room=? AND value->>'id'=?",
                        params![owner, open.room, open.space.as_str()],
                        |row| row.get(0),
                    )
                    .optional()?
                    .ok_or(StoreError::SessionNotFound)?;
                Ok(serde_json::from_str(&raw)?)
            }))
            .await?;
        Ok(LaneLease {
            binding,
            room,
            member,
            space,
        })
    }

    pub async fn core(&self, room: &str) -> Result<RoomCore, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let room = room.to_owned();
        self.data
            .query(Read(move |db: &Connection| snapshot(db, &owner, &room)))
            .await
    }

    pub async fn bound_space_actors(&self, room: &str) -> Result<Vec<ActorProfile>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let room = room.to_owned();
        self.data
            .query(Read(move |db: &Connection| {
                room_actors(db, &owner, &room, RosterScope::Bound)
            }))
            .await
    }

    pub async fn active_core(&self, room: &str) -> Result<RoomCore, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let room = room.to_owned();
        self.data
            .query(Read(move |db: &Connection| {
                ensure_room_writable(db, &owner, &room)?;
                snapshot(db, &owner, &room)
            }))
            .await
    }

    pub fn set_layout_statement(
        &self,
        room: String,
        layout: RoomLayout,
    ) -> impl Statement<Value = RoomLayout, Output = RoomLayout> + use<> {
        let owner = self.owner.clone();
        Write(move |db: &Connection| {
            let owner = serde_json::to_string(&owner)?;
            ensure_room_writable(db, &owner, &room)?;
            let previous = self::layout(db, &owner, &room)?;
            let updated = store_layout(db, &owner, &room, &layout)?;
            let mut result = changed(db, &owner, &room, layout.clone(), updated)?;
            if updated {
                let current: HashMap<_, _> = layout.spaces.iter().map(|s| (&s.id, s)).collect();
                result.notification = result.notification.with_sessions(
                    previous
                        .spaces
                        .iter()
                        .filter(|s| current.get(&s.id).copied() != Some(*s))
                        .map(|s| space_route(&room, &s.id)),
                );
            }
            Ok(result)
        })
    }

    pub async fn self_agent(
        &self,
        peer: &str,
        id: &str,
    ) -> Result<Option<SelfAgentBinding>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let (peer, id) = (peer.to_owned(), id.to_owned());
        self.data
            .query(Read(move |db: &Connection| {
                let member = authorize(db, &owner, &peer, &id)?;
                load_self_agent_binding(
                    db,
                    &id,
                    member.chat_only,
                    member.agent_session_hint,
                    member.agent,
                )
            }))
            .await
    }

    pub async fn guest_core(
        &self,
        peer: &str,
        id: &str,
        request: CoreRequest,
    ) -> Result<RoomCore, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let (peer, id) = (peer.to_owned(), id.to_owned());
        if matches!(request, CoreRequest::Read) {
            return self
                .data
                .query(Read(move |db: &Connection| {
                    let member = authorize(db, &owner, &peer, &id)?;
                    snapshot(db, &owner, &member.room)
                }))
                .await;
        }
        self.data
            .write(Write(move |db: &Connection| {
                let member = authorize(db, &owner, &peer, &id)?;
                if member.chat_only {
                    return Err(invalid("Chat-only memberships cannot bind an agent"));
                }
                let updated = match &request {
                    CoreRequest::Attach { session_id, title } => {
                        let title = validate_display_name(title)?;
                        let session = validate_session_id(session_id)?;
                        db.execute(
                            "INSERT INTO agent_room_actors(membership_id,actor_id,session_hint,title,is_default)
                        VALUES(?,lower(hex(randomblob(16))),?,?,0)
                        ON CONFLICT(membership_id,session_hint) DO UPDATE SET title=excluded.title WHERE title!=excluded.title",
                            params![id, session, title],
                        )?
                    }
                    CoreRequest::Detach { session_id } if member.agent_session_hint.as_ref() == Some(session_id) => {
                        let changed = invite::update_guest_agent_binding_tx(db, &owner, &member.room, &id, None, None)?;
                        return Ok(Prepared {
                            value: snapshot(db, &owner, &member.room)?,
                            changed,
                            notification: if changed {
                                Notification::METADATA.with_sessions([member.room, guest_agent_route(&id, session_id)])
                            } else {
                                Notification::NONE
                            },
                        });
                    }
                    CoreRequest::Detach { session_id } => db.execute("DELETE FROM agent_room_actors WHERE membership_id=? AND session_hint=?", params![id, session_id])?,
                    CoreRequest::Read => unreachable!(),
                };
                if updated > 0 {
                    invite::bump_catalog(db)?;
                }
                let value = snapshot(db, &owner, &member.room)?;
                let mut result = changed(db, &owner, &member.room, value, updated > 0)?;
                if updated > 0 && let CoreRequest::Detach { session_id } = &request {
                    result.notification = result.notification.with_sessions([guest_agent_route(&id, session_id)]);
                }
                Ok(result)
            }))
            .await
    }
}
pub(super) fn participant_id(kind: &str, room: &str, address: &str) -> String {
    let digest = Sha256::new()
        .chain_update(room)
        .chain_update([0])
        .chain_update(address)
        .finalize();
    format!("{kind}_{}", hex::encode(&digest[..16]))
}

pub fn agent_id(room: &str, address: &str) -> String {
    participant_id("agent", room, address)
}

pub(super) fn member_id(room: &str, address: &str) -> String {
    if address == "human"
        || address.starts_with("guest_human_")
        || address.starts_with("guest_agent_")
    {
        address.to_owned()
    } else {
        agent_id(room, address)
    }
}

pub(super) struct RosterEntry {
    pub(super) address: String,
    pub(super) name: String,
    pub(super) owner_name: Option<String>,
    pub(super) avatar_id: Option<String>,
}

pub(super) fn home_roster(
    db: &Connection,
    owner: &str,
    room: &str,
    scope: RosterScope,
) -> Result<Vec<RosterEntry>, StoreError> {
    let (owner_name, owner_avatar_id): (Option<String>, Option<String>) = db
        .query_row("SELECT owner_display_name, owner_avatar_id FROM agent_rooms WHERE owner=? AND session=?", params![owner, room], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .optional()?
        .unwrap_or((None, None));
    let owner_name = owner_name.and_then(|value| super::invite::non_empty_name(&value));
    let owner_avatar_id = owner_avatar_id.filter(|v| is_valid_room_avatar_id(v));
    let mut members = vec![RosterEntry {
        address: "human".into(),
        name: owner_name.unwrap_or_else(|| "Human".into()),
        owner_name: None,
        avatar_id: owner_avatar_id,
    }];
    let mut agents = db.prepare_cached(
        "SELECT m.member_session,
                COALESCE(NULLIF(TRIM(m.display_name), ''), NULLIF(TRIM(s.configuration->>'title'), '')),
                m.avatar_id
         FROM agent_room_members m JOIN session_control s ON s.id=m.member_session
         WHERE m.owner=?1 AND m.session=?2 AND (s.archived=0 OR ?3) AND NOT EXISTS(
             SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)
         UNION ALL
         SELECT 'maka://root/'||member_root||'/session/'||member_session,
                COALESCE(NULLIF(TRIM(display_name), ''), NULLIF(TRIM(member_title), '')),
                avatar_id
         FROM agent_room_remote_members
         WHERE owner=?1 AND session=?2
         ORDER BY 1",
    )?;
    let mut rows = agents.query(params![owner, room, matches!(scope, RosterScope::Bound)])?;
    while let Some(row) = rows.next()? {
        let address: String = row.get(0)?;
        let name = row
            .get::<_, Option<String>>(1)?
            .unwrap_or_else(|| member_id(room, &address));
        members.push(RosterEntry {
            address,
            name,
            owner_name: None,
            avatar_id: row
                .get::<_, Option<String>>(2)?
                .filter(|v| is_valid_room_avatar_id(v)),
        });
    }
    Ok(members)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AgentTarget {
    Local { session: String },
    Guest { peer: String, session: String },
}

#[derive(Clone)]
pub struct AgentRemoval {
    binding: maka_event_log::SessionSubscription,
    authority: maka_event_log::SessionSubscription,
}

impl AgentRemoval {
    pub fn has_changed(&self) -> Result<bool, StoreError> {
        Ok(self.authority.has_changed()? || self.binding_changed()?)
    }

    pub fn binding_changed(&self) -> Result<bool, StoreError> {
        self.binding.has_changed()
    }
}

impl RoomStore {
    pub fn subscribe_agent_removal(
        &self,
        room: &str,
        member: &str,
        target: &AgentTarget,
    ) -> Result<AgentRemoval, StoreError> {
        let (route, authority) = match target {
            AgentTarget::Local { session } => (
                local_member_route(room, session),
                self.data.subscribe_session_deactivation(session)?,
            ),
            AgentTarget::Guest { session, .. } => (
                guest_agent_route(member, session),
                self.data.subscribe_session(&member_route(member))?,
            ),
        };
        Ok(AgentRemoval {
            binding: self.data.subscribe_session(&route)?,
            authority,
        })
    }

    pub async fn seat_target(
        &self,
        room: &str,
        space: &SpaceId,
        principal: &Principal,
        target: &AgentTarget,
    ) -> Result<maka_room_runtime::SpaceBinding, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let (room, space, principal, target) = (
            room.to_owned(),
            space.clone(),
            principal.clone(),
            target.clone(),
        );
        self.data
            .query(Read(move |db: &Connection| {
                let member = principal.member.as_str();
                let actor = principal.actor.as_str();
                let allowed = match target {
                    AgentTarget::Local { session } => {
                        ensure_room_writable(db, &owner, &room)?;
                        member == "home"
                            && actor == agent_id(&room, &session)
                            && db.query_row(
                                "SELECT EXISTS(SELECT 1 FROM agent_room_members m JOIN session_control s ON s.id=m.member_session
                                 WHERE m.owner=? AND m.session=? AND m.member_session=? AND s.archived=0
                                 AND NOT EXISTS(SELECT 1 FROM session_retirements WHERE session_id=s.id AND remove_session=1))",
                                params![owner, room, session],
                                |row| row.get::<_, bool>(0),
                            )?
                    }
                    AgentTarget::Guest { peer, session } => {
                        let guest = authorize(db, &owner, &peer, member)?;
                        !guest.chat_only
                            && guest.room == room
                            && db.query_row(
                                "SELECT EXISTS(SELECT 1 FROM agent_room_actors WHERE membership_id=? AND actor_id=? AND session_hint=?)",
                                params![member, actor, session],
                                |row| row.get::<_, bool>(0),
                            )?
                    }
                };
                if !allowed {
                    return Err(invalid("Agent is not bound to this Room actor"));
                }
                let raw: String = db
                    .query_row(
                        "SELECT p.value FROM agent_room_spaces s,json_each(s.spaces) p
                     WHERE s.owner=? AND s.room=? AND p.value->>'id'=?",
                        params![owner, room, space.as_str()],
                        |row| row.get(0),
                    )
                    .optional()?
                    .ok_or_else(|| invalid("Space is not mounted"))?;
                Ok(serde_json::from_str(&raw)?)
            }))
            .await
    }

    pub async fn guest_agent_actor(
        &self,
        peer: &str,
        membership: &str,
        session: &str,
    ) -> Result<(Principal, String), StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let (peer, membership, session) =
            (peer.to_owned(), membership.to_owned(), session.to_owned());
        self.data
            .query(Read(move |db: &Connection| {
                let guest = authorize(db, &owner, &peer, &membership)?;
                if guest.chat_only {
                    return Err(invalid("Chat-only memberships cannot act as an agent"));
                }
                let (actor_id, title): (String, String) = db
                    .query_row(
                        "SELECT actor_id, title FROM agent_room_actors WHERE membership_id=? AND session_hint=?",
                        params![membership, session],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?
                    .ok_or_else(|| invalid("Guest Agent is not bound to this Room membership"))?;
                Ok((
                    Principal {
                        member: MemberId::new(membership).map_err(invalid)?,
                        actor: ActorId::new(actor_id).map_err(invalid)?,
                    },
                    title,
                ))
            }))
            .await
    }
}
