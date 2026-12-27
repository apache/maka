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

use maka_agent_state::room::{RoomStore, core::AgentTarget};
use maka_room_runtime::{
    ActionResult, Authority, CapabilityLease, Observation, Principal, SeatAction, SeatEventBatch,
    SeatId, SeatSession, SpaceBinding, SpaceId,
};
use tokio::sync::mpsc;

#[derive(Debug)]
pub struct SeatWake {
    pub room: String,
    pub space: SpaceId,
    pub seat: SeatId,
    pub principal: Principal,
    pub target: AgentTarget,
    pub observation: Observation,
    pub events: SeatEventBatch,
}

pub struct AgentSeat<S, L> {
    rooms: RoomStore,
    room: String,
    binding: SpaceBinding,
    seat: SeatId,
    target: AgentTarget,
    removal: maka_agent_state::room::core::AgentRemoval,
    lease: L,
    session: S,
}

impl<S, L> AgentSeat<S, L>
where
    S: SeatSession + Send,
    S::Error: std::fmt::Display,
    L: CapabilityLease + Send + Sync,
{
    pub async fn open<A: Authority<Session = S, Error = S::Error>>(
        rooms: RoomStore,
        room: String,
        target: AgentTarget,
        lease: L,
        seat: SeatId,
        authority: &mut A,
    ) -> Result<Self, String> {
        if !lease.permits("seat.open") {
            return Err("Seat access denied".into());
        }
        let removal = rooms
            .subscribe_agent_removal(&room, lease.principal().member.as_str(), &target)
            .map_err(|e| e.to_string())?;
        let binding = rooms
            .seat_target(&room, lease.space(), lease.principal(), &target)
            .await
            .map_err(|e| e.to_string())?;
        let session = authority
            .open_seat(&lease, seat.clone())
            .map_err(|e| e.to_string())?;
        Ok(Self {
            rooms,
            room,
            binding,
            seat,
            target,
            removal,
            lease,
            session,
        })
    }

    pub fn revoke(&mut self) {
        self.lease.revoke();
    }

    async fn authorize(&mut self, capabilities: &[&str]) -> Result<(), String> {
        if !capabilities.iter().all(|cap| self.lease.permits(cap)) {
            return Err("Seat access denied".into());
        }
        let current = self
            .rooms
            .seat_target(
                &self.room,
                &self.binding.id,
                self.lease.principal(),
                &self.target,
            )
            .await
            .map_err(|e| e.to_string())?;
        if current != self.binding {
            return Err("Seat binding changed".into());
        }
        if self.removal.has_changed().map_err(|e| e.to_string())? {
            return Err("Seat binding changed".into());
        }
        Ok(())
    }

    pub async fn wake(&mut self, inbox: &mpsc::Sender<SeatWake>) -> Result<(), String> {
        let (observation, events) = self.observe_with_events().await?;
        let permit = inbox.reserve().await.map_err(|e| e.to_string())?;
        permit.send(SeatWake {
            room: self.room.clone(),
            space: self.binding.id.clone(),
            seat: self.seat.clone(),
            principal: self.lease.principal().clone(),
            target: self.target.clone(),
            observation,
            events,
        });
        Ok(())
    }
}

impl<S, L> SeatSession for AgentSeat<S, L>
where
    S: SeatSession + Send,
    S::Error: std::fmt::Display,
    L: CapabilityLease + Send + Sync,
{
    type Error = String;

    async fn observe(&mut self) -> Result<Observation, String> {
        self.authorize(&["seat.observe"]).await?;
        self.session.observe().await.map_err(|e| e.to_string())
    }

    async fn observe_with_events(&mut self) -> Result<(Observation, SeatEventBatch), String> {
        self.authorize(&["seat.observe", "seat.events"]).await?;
        self.session
            .observe_with_events()
            .await
            .map_err(|e| e.to_string())
    }

    async fn act(
        &mut self,
        action: SeatAction,
        turn: Option<String>,
    ) -> Result<ActionResult, String> {
        self.authorize(&["seat.act"]).await?;
        self.session
            .act(action, turn)
            .await
            .map_err(|e| e.to_string())
    }

    async fn events(&mut self) -> Result<SeatEventBatch, String> {
        self.authorize(&["seat.events"]).await?;
        self.session.events().await.map_err(|e| e.to_string())
    }
}
