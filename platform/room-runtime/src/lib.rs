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

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};

macro_rules! identifier {
    ($($name:ident),+) => {$(
        #[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, &'static str> {
                value.into().try_into()
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = &'static str;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                if value.trim().is_empty() {
                    return Err(concat!(stringify!($name), " cannot be empty"));
                }
                Ok(Self(value))
            }
        }
    )+};
}

identifier!(SpaceId, PackageRef, ProviderRef, MemberId, ActorId, SeatId);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct LaneId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberRole {
    Seat,
    Audience,
}

impl MemberRole {
    pub fn allows(self, direction: Direction) -> bool {
        self == Self::Seat || direction == Direction::FromHome
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    ToHome,
    FromHome,
    Duplex,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneSpec {
    Reliable { direction: Direction },
    Datagram,
    Media,
    Bulk { sha256: [u8; 32] },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OpenLane {
    pub room: String,
    pub member: MemberId,
    pub space: SpaceId,
    pub spec: LaneSpec,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutePlan {
    Home,
    Delegated {
        peer_id: ProviderRef,
        routes: maka_remote_pairing::room_invite::RoomRoutes,
        alpn: String,
        grant_token: String,
        expires_at: u64,
    },
    EdgeFanout {
        peer_id: ProviderRef,
        routes: maka_remote_pairing::room_invite::RoomRoutes,
        alpn: String,
        grant_token: String,
        expires_at: u64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LaneGrant {
    pub id: LaneId,
    pub route: RoutePlan,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthorityPlacement {
    Home,
    Delegated(ProviderRef),
    Peer,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SpaceBinding {
    pub id: SpaceId,
    pub package: PackageRef,
    pub entry: String,
    pub config: Value,
    pub authority: AuthorityPlacement,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ServiceBinding {
    pub consumer: SpaceId,
    pub service: String,
    pub provider: SpaceId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RoomLayout {
    pub primary: SpaceId,
    pub spaces: Vec<SpaceBinding>,
    pub bindings: Vec<ServiceBinding>,
}

pub const CHAT_PACKAGE: &str = "maka.room.chat";

impl RoomLayout {
    pub fn chat() -> Self {
        let primary = SpaceId("chat".into());
        Self {
            spaces: vec![SpaceBinding {
                id: primary.clone(),
                package: PackageRef(CHAT_PACKAGE.into()),
                entry: "main".into(),
                config: serde_json::json!({}),
                authority: AuthorityPlacement::Home,
            }],
            primary,
            bindings: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        let mut ids = HashSet::new();
        for space in &self.spaces {
            if !ids.insert(&space.id) {
                return Err("Duplicate space id");
            }
        }
        if !ids.contains(&self.primary) {
            return Err("Primary space is not mounted");
        }
        let mut services = HashSet::new();
        for binding in &self.bindings {
            if !ids.contains(&binding.consumer) || !ids.contains(&binding.provider) {
                return Err("Service references an unmounted space");
            }
            if !services.insert((&binding.consumer, &binding.service)) {
                return Err("Duplicate service binding");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Principal {
    pub member: MemberId,
    pub actor: ActorId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub turn: Option<String>,
    pub state: Value,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SeatAction {
    pub name: String,
    pub input: Value,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionResult {
    Accepted(Value),
    Rejected(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SeatEvent {
    pub name: String,
    pub payload: Value,
}

const MAX_PENDING_EVENTS: usize = 64;

#[derive(Debug, Default)]
pub struct SeatEventBatch {
    events: VecDeque<SeatEvent>,
    dropped: u64,
}

impl SeatEventBatch {
    pub fn push(&mut self, event: SeatEvent) {
        if self.events.len() == MAX_PENDING_EVENTS {
            self.events.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.events.push_back(event);
    }

    pub fn into_parts(self) -> (VecDeque<SeatEvent>, u64) {
        (self.events, self.dropped)
    }
}

pub trait SeatSession {
    type Error;
    fn observe(&mut self) -> impl Future<Output = Result<Observation, Self::Error>> + Send;
    fn observe_with_events(
        &mut self,
    ) -> impl Future<Output = Result<(Observation, SeatEventBatch), Self::Error>> + Send;
    fn act(
        &mut self,
        action: SeatAction,
        turn: Option<String>,
    ) -> impl Future<Output = Result<ActionResult, Self::Error>> + Send;
    fn events(&mut self) -> impl Future<Output = Result<SeatEventBatch, Self::Error>> + Send;
}

pub trait CapabilityLease {
    fn principal(&self) -> &Principal;
    fn space(&self) -> &SpaceId;
    fn permits(&self, capability: &str) -> bool;
    fn revoke(&mut self);
}

pub trait Authority {
    type Error;
    type Session: SeatSession<Error = Self::Error>;

    fn start(binding: &SpaceBinding) -> Result<Self, Self::Error>
    where
        Self: Sized;
    fn open_seat(
        &mut self,
        lease: &dyn CapabilityLease,
        seat: SeatId,
    ) -> Result<Self::Session, Self::Error>;
    fn stop(self) -> Result<(), Self::Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seat_event_batches_keep_the_latest_64_and_account_for_every_input() {
        let mut batch = SeatEventBatch::default();
        let mut seq = 0;
        for chunks in [
            &[0][..],
            &[1],
            &[63],
            &[64],
            &[65],
            &[40, 40, 50],
            &[80],
            &[3],
            &[100_000],
            &[],
        ] {
            let first = seq;
            for &count in chunks {
                for _ in 0..count {
                    seq += 1;
                    batch.push(SeatEvent {
                        name: "move".into(),
                        payload: Value::from(seq),
                    });
                }
            }
            let (events, dropped) = std::mem::take(&mut batch).into_parts();
            let retained = (seq - first).min(64);
            assert_eq!(events.len() as u64, retained);
            assert_eq!(retained + dropped, seq - first);
            assert!(
                events
                    .into_iter()
                    .map(|event| event.payload)
                    .eq((seq - retained + 1..=seq).map(Value::from))
            );
        }
    }

    #[test]
    fn existing_route_plans_keep_their_wire_shape() {
        for wire in [
            serde_json::json!("home"),
            serde_json::json!({"delegated": {
                "peer_id": "authority",
                "routes": {"relays": [], "directAddrs": ["127.0.0.1:1234"]},
                "alpn": "maka-room/delegated/1",
                "grant_token": "ticket",
                "expires_at": 123
            }}),
        ] {
            let route: RoutePlan = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(route).unwrap(), wire);
        }
    }

    #[test]
    fn layout_requires_distinct_instances_and_resolved_services() {
        assert!(serde_json::from_str::<SpaceId>(r#""  ""#).is_err());
        let mut layout = RoomLayout::chat();
        layout.spaces.push(layout.spaces[0].clone());
        assert!(layout.validate().is_err());
        layout.spaces[1].id = SpaceId::new("chat-2").unwrap();
        layout.bindings.push(ServiceBinding {
            consumer: layout.primary.clone(),
            provider: layout.spaces[1].id.clone(),
            service: "history".into(),
        });
        layout.validate().unwrap();
        layout.spaces.pop();
        assert!(layout.validate().is_err());
        layout.bindings.clear();
        layout.primary = SpaceId::new("missing").unwrap();
        assert!(layout.validate().is_err());
    }
}
