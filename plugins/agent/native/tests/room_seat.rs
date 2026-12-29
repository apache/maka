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

use maka_agent_facts::durable::RunOwner;
use maka_agent_native::seat::AgentSeat;
use maka_agent_state::room::{
    RoomStore,
    core::{AgentTarget, CoreRequest},
    guest::{ActiveRooms, BeginJoin, Change, Home, Update},
    invite::{Invite, Redemption},
    projection::RoomRequest,
};
use maka_event_log::{
    RootStore, StoreError,
    root::{RootNamespaces, RootOwner},
};
use maka_room_runtime::*;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

struct Lease {
    space: SpaceId,
    principal: Principal,
    active: bool,
}

impl CapabilityLease for Lease {
    fn principal(&self) -> &Principal {
        &self.principal
    }
    fn space(&self) -> &SpaceId {
        &self.space
    }
    fn permits(&self, _: &str) -> bool {
        self.active
    }
    fn revoke(&mut self) {
        self.active = false;
    }
}

struct Counter {
    space: SpaceId,
    owners: HashMap<SeatId, Principal>,
    game: Arc<Mutex<Game>>,
}

struct Game {
    count: u64,
    turn: u64,
}

struct Player {
    seat: SeatId,
    game: Arc<Mutex<Game>>,
}

impl Authority for Counter {
    type Error = &'static str;
    type Session = Player;

    fn start(binding: &SpaceBinding) -> Result<Self, Self::Error> {
        Ok(Self {
            space: binding.id.clone(),
            owners: HashMap::new(),
            game: Arc::new(Mutex::new(Game {
                count: binding.config["initial"]
                    .as_u64()
                    .ok_or("missing initial")?,
                turn: 0,
            })),
        })
    }

    fn open_seat(
        &mut self,
        lease: &dyn CapabilityLease,
        seat: SeatId,
    ) -> Result<Player, Self::Error> {
        if lease.space() != &self.space {
            return Err("wrong space");
        }
        if self.owners.get(&seat) != Some(lease.principal()) {
            return Err("wrong player");
        }
        Ok(Player {
            seat,
            game: self.game.clone(),
        })
    }

    fn stop(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl Game {
    fn observation(&self) -> Observation {
        Observation {
            turn: Some(self.turn.to_string()),
            state: json!({"count":self.count}),
        }
    }

    fn events(&self) -> SeatEventBatch {
        let mut batch = SeatEventBatch::default();
        batch.push(SeatEvent {
            name: "count".into(),
            payload: json!(self.count),
        });
        batch
    }
}

impl SeatSession for Player {
    type Error = &'static str;

    async fn observe(&mut self) -> Result<Observation, Self::Error> {
        Ok(self.game.lock().unwrap().observation())
    }

    async fn observe_with_events(&mut self) -> Result<(Observation, SeatEventBatch), Self::Error> {
        let game = self.game.lock().unwrap();
        Ok((game.observation(), game.events()))
    }

    async fn act(
        &mut self,
        action: SeatAction,
        turn: Option<String>,
    ) -> Result<ActionResult, Self::Error> {
        let mut game = self.game.lock().unwrap();
        if turn != Some(game.turn.to_string()) {
            return Ok(ActionResult::Rejected("stale".into()));
        }
        let current = if game.turn.is_multiple_of(2) {
            "left"
        } else {
            "right"
        };
        if current != self.seat.as_str() {
            return Ok(ActionResult::Rejected("not your turn".into()));
        }
        if action.name != "add" {
            return Err("unknown action");
        }
        game.count += action.input.as_u64().ok_or("expected number")?;
        game.turn += 1;
        Ok(ActionResult::Accepted(json!(game.count)))
    }

    async fn events(&mut self) -> Result<SeatEventBatch, Self::Error> {
        Ok(self.game.lock().unwrap().events())
    }
}

fn layout() -> RoomLayout {
    serde_json::from_value(json!({"primary":"one","spaces":[
        {"id":"one","package":"test.count","entry":"main","config":{"initial":3},"authority":"home"}
    ],"bindings":[]}))
    .unwrap()
}

fn owner() -> RunOwner {
    serde_json::from_value(json!({"deployment":Uuid::new_v4(),"namespace":[Uuid::new_v4()]}))
        .unwrap()
}

async fn open(base: &std::path::Path) -> RootStore {
    let owner = RootOwner::create(
        &base.join("root"),
        &RootNamespaces {
            ownership: base.join("owners"),
            control: base.join("control"),
        },
    )
    .unwrap();
    let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    RootStore::open(Arc::new(owner), &migrations).await.unwrap()
}

#[tokio::test]
async fn custom_room_routes_each_actor_without_chat_and_closes_on_leave() {
    let home_dir = tempfile::tempdir().unwrap();
    let guest_dir = tempfile::tempdir().unwrap();
    let home = open(home_dir.path()).await;
    let guest = open(guest_dir.path()).await;
    let data = home.data_writer().unwrap();
    let local = guest.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner());
    home.create_session("r", "r", &json!({"title":"Counters"}), 1)
        .await
        .unwrap();
    let mut layout = layout();
    data.write(rooms.create_with_layout("r".into(), layout.clone()))
        .await
        .unwrap();
    let error = rooms.state("r").await.unwrap_err();
    assert!(matches!(
        error.underlying(),
        StoreError::InvalidTransition(reason) if reason == "Chat is not mounted in this Room"
    ));
    assert!(matches!(
        rooms.state("missing").await.unwrap_err().underlying(),
        StoreError::SessionNotFound
    ));
    let mut second = layout.spaces[0].clone();
    second.id = SpaceId::new("two").unwrap();
    layout.bindings.push(ServiceBinding {
        consumer: second.id.clone(),
        provider: layout.primary.clone(),
        service: "count".into(),
    });
    layout.spaces.push(second);
    data.write(rooms.set_layout_statement("r".into(), layout.clone()))
        .await
        .unwrap();
    let mut invalid = layout.clone();
    invalid.spaces.pop();
    assert!(
        data.write(rooms.set_layout_statement("r".into(), invalid))
            .await
            .is_err()
    );
    assert_eq!(rooms.core("r").await.unwrap().layout, layout);
    rooms
        .issue_invite(Invite {
            id: "invite".into(),
            room: "r".into(),
            hash: [7; 32],
            label: "Player".into(),
            mode: "collaborate".into(),
            max_uses: 1,
            expires_at: i64::MAX as u64,
        })
        .await
        .unwrap();
    let title = rooms
        .preview_invite("invite".into(), [7; 32])
        .await
        .unwrap();
    assert_eq!(title, "Counters");
    let join = local
        .write(BeginJoin {
            home: Home {
                peer_id: "host".into(),
                root_id: "root".into(),
            },
            invite_id: "invite".into(),
            room_id: "r".into(),
            room_title: title,
            home_name: "Home".into(),
            mode: "collaborate".into(),
            routes_json: "{}".into(),
            local_session_id: None,
            human_display_name: "Sam".into(),
            at: 2,
        })
        .await
        .unwrap();
    let member = rooms
        .redeem(
            "invite".into(),
            [7; 32],
            Redemption {
                peer: "guest".into(),
                join_id: join.join_id.clone(),
                name: join.human_display_name,
                agent: join.agent,
            },
        )
        .await
        .unwrap();
    let update = |change| Update {
        membership_id: member.clone(),
        change,
        at: 3,
    };
    local
        .write(update(Change::Activate {
            new_agent: false,
            join_id: join.join_id,
            routes_json: None,
        }))
        .await
        .unwrap();
    for (session, name) in [("a", "Alpha"), ("b", "Beta")] {
        guest
            .create_session(session, session, &json!({"title":name}), 2)
            .await
            .unwrap();
        rooms
            .guest_core(
                "guest",
                &member,
                CoreRequest::Attach {
                    session_id: session.into(),
                    title: name.into(),
                },
            )
            .await
            .unwrap();
        local
            .write(update(Change::Attach(session.into())))
            .await
            .unwrap();
        let visible = local
            .query(ActiveRooms {
                owner: owner(),
                local_session: Some(session.into()),
            })
            .await
            .unwrap();
        assert_eq!(visible[0].binding.id, member);
        assert_eq!(visible[0].binding.session.as_deref(), Some(session));
    }
    assert!(
        rooms
            .project("guest", &member, RoomRequest::State)
            .await
            .is_err()
    );
    assert!(
        rooms
            .guest_core("other", &member, CoreRequest::Read)
            .await
            .is_err()
    );
    let core = rooms
        .guest_core("guest", &member, CoreRequest::Read)
        .await
        .unwrap();
    assert_eq!(core.layout, layout);
    let principal = |name: &str| {
        core.actors
            .iter()
            .find(|p| p.name == name)
            .unwrap()
            .principal
            .clone()
    };
    let alpha = principal("Alpha");
    let beta = principal("Beta");
    assert_eq!(alpha.member, beta.member);
    assert_ne!(alpha.actor, beta.actor);
    let target = |session: &str| AgentTarget::Guest {
        peer: "guest".into(),
        session: session.into(),
    };
    assert!(
        rooms
            .seat_target("r", &layout.primary, &alpha, &target("b"))
            .await
            .is_err()
    );
    let mut counter = Counter::start(&layout.spaces[0]).unwrap();
    let lease = |principal| Lease {
        space: layout.primary.clone(),
        principal,
        active: true,
    };
    let left = SeatId::new("left").unwrap();
    let right = SeatId::new("right").unwrap();
    counter.owners.insert(left.clone(), beta.clone());
    counter.owners.insert(right.clone(), alpha.clone());
    let mut foreign = lease(beta.clone());
    foreign.space = layout.spaces[1].id.clone();
    let wrong_space = AgentSeat::open(
        rooms.clone(),
        "r".into(),
        target("b"),
        foreign,
        left.clone(),
        &mut counter,
    )
    .await;
    assert!(matches!(wrong_space, Err(reason) if reason == "wrong space"));
    let wrong_player = AgentSeat::open(
        rooms.clone(),
        "r".into(),
        target("a"),
        lease(alpha.clone()),
        left.clone(),
        &mut counter,
    )
    .await;
    assert!(matches!(wrong_player, Err(reason) if reason == "wrong player"));
    let mut other = AgentSeat::open(
        rooms.clone(),
        "r".into(),
        target("a"),
        lease(alpha.clone()),
        right,
        &mut counter,
    )
    .await
    .unwrap();
    let mut seat = AgentSeat::open(
        rooms.clone(),
        "r".into(),
        target("b"),
        lease(beta.clone()),
        left,
        &mut counter,
    )
    .await
    .unwrap();
    let action = || SeatAction {
        name: "add".into(),
        input: json!(4),
    };
    let before = seat.observe().await.unwrap();
    assert_eq!(before.state, json!({"count":3}));
    assert_eq!(
        other.act(action(), before.turn.clone()).await.unwrap(),
        ActionResult::Rejected("not your turn".into())
    );
    assert_eq!(
        seat.act(action(), before.turn.clone()).await.unwrap(),
        ActionResult::Accepted(json!(7))
    );
    assert_eq!(
        seat.act(action(), before.turn).await.unwrap(),
        ActionResult::Rejected("stale".into())
    );
    assert_eq!(other.observe().await.unwrap().state, json!({"count":7}));
    other.revoke();
    assert_eq!(other.events().await.unwrap_err(), "Seat access denied");
    assert_eq!(other.observe().await.unwrap_err(), "Seat access denied");
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    seat.wake(&tx).await.unwrap();
    let wake = rx.recv().await.unwrap();
    assert_eq!(wake.target, target("b"));
    assert_eq!(wake.principal, beta);
    assert_eq!(wake.observation.state, json!({"count":7}));
    let (events, dropped) = wake.events.into_parts();
    assert_eq!(dropped, 0);
    assert_eq!(
        events,
        vec![SeatEvent {
            name: "count".into(),
            payload: json!(7)
        }]
    );
    let removal = |session| {
        rooms
            .subscribe_agent_removal("r", &member, &target(session))
            .unwrap()
    };
    let a = removal("a");
    let b = removal("b");
    rooms
        .guest_core(
            "guest",
            &member,
            CoreRequest::Detach {
                session_id: "a".into(),
            },
        )
        .await
        .unwrap();
    local
        .write(update(Change::Detach("a".into())))
        .await
        .unwrap();
    assert!(
        rooms
            .seat_target("r", &layout.primary, &alpha, &target("a"))
            .await
            .is_err()
    );
    assert_eq!(seat.observe().await.unwrap().turn.as_deref(), Some("1"));
    assert!(a.has_changed().unwrap());
    assert!(!b.has_changed().unwrap());
    let bind = async |session: &str, title: &str| {
        rooms
            .project(
                "guest",
                &member,
                RoomRequest::UpdateAgentBinding {
                    agent_title: Some(title.into()),
                    agent_session_hint: Some(session.into()),
                },
            )
            .await
            .unwrap();
    };
    bind("c", "Gamma").await;
    let c = removal("c");
    bind("c", "Renamed").await;
    assert!(!c.has_changed().unwrap());
    bind("d", "Delta").await;
    assert!(c.has_changed().unwrap());
    let d = removal("d");
    rooms
        .guest_core(
            "guest",
            &member,
            CoreRequest::Detach {
                session_id: "d".into(),
            },
        )
        .await
        .unwrap();
    assert!(d.has_changed().unwrap());
    assert!(!b.has_changed().unwrap());
    assert_eq!(seat.observe().await.unwrap().turn.as_deref(), Some("1"));
    local.write(update(Change::Leave)).await.unwrap();
    rooms
        .revoke_member(&member, Some("guest".into()))
        .await
        .unwrap();
    local.write(update(Change::Revoke)).await.unwrap();
    assert!(b.has_changed().unwrap());
    assert!(seat.events().await.is_err());
    assert!(seat.act(action(), Some("1".into())).await.is_err());
    assert!(
        local
            .query(ActiveRooms {
                owner: owner(),
                local_session: Some("b".into()),
            })
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(rooms.core("r").await.unwrap().actors.len(), 1);
    counter.stop().unwrap();
    home.shutdown().await.unwrap();
    guest.shutdown().await.unwrap();
}

#[tokio::test]
async fn local_agent_revocation_is_room_scoped_and_rebinding_invalidates_open_seats() {
    use maka_agent_facts::durable::UnixMillis;
    let dir = tempfile::tempdir().unwrap();
    let home = open(dir.path()).await;
    let data = home.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner());
    let mut layout = layout();
    home.create_session("agent", "agent", &json!({"title":"Local"}), 1)
        .await
        .unwrap();
    let mut seats = Vec::new();
    for room in ["a", "b"] {
        home.create_session(room, room, &json!({"title":room}), 2)
            .await
            .unwrap();
        data.write(rooms.create_with_layout(room.into(), layout.clone()))
            .await
            .unwrap();
        data.write(rooms.add_members_statement(room.into(), vec!["agent".into()], UnixMillis(3)))
            .await
            .unwrap();
        let principal = rooms
            .core(room)
            .await
            .unwrap()
            .actors
            .into_iter()
            .find(|p| p.name == "Local")
            .unwrap()
            .principal;
        let mut counter = Counter::start(&layout.spaces[0]).unwrap();
        let seat = SeatId::new("left").unwrap();
        counter.owners.insert(seat.clone(), principal.clone());
        let lease = Lease {
            space: layout.primary.clone(),
            principal,
            active: true,
        };
        seats.push(
            AgentSeat::open(
                rooms.clone(),
                room.into(),
                AgentTarget::Local {
                    session: "agent".into(),
                },
                lease,
                seat,
                &mut counter,
            )
            .await
            .unwrap(),
        );
    }
    assert_eq!(seats[0].observe().await.unwrap().state, json!({"count":3}));
    data.write(rooms.remove_members_statement("a".into(), vec!["agent".into()]))
        .await
        .unwrap();
    assert!(
        seats[0]
            .observe()
            .await
            .unwrap_err()
            .contains("Agent is not bound")
    );
    data.write(rooms.add_members_statement("a".into(), vec!["agent".into()], UnixMillis(3)))
        .await
        .unwrap();
    assert!(seats[0].events().await.is_err());
    let turn = seats[1].observe().await.unwrap().turn;
    assert_eq!(
        seats[1]
            .act(
                SeatAction {
                    name: "add".into(),
                    input: json!(2)
                },
                turn
            )
            .await
            .unwrap(),
        ActionResult::Accepted(json!(5))
    );
    layout.spaces[0].config = json!({"initial":42});
    data.write(rooms.set_layout_statement("b".into(), layout))
        .await
        .unwrap();
    assert_eq!(
        seats[1].observe().await.unwrap_err(),
        "Seat binding changed"
    );
    home.set_session_archived::<serde_json::Value>("b", true, 4)
        .await
        .unwrap();
    let error = data
        .write(rooms.set_topic_statement("b".into(), "unavailable".into()))
        .await
        .unwrap_err();
    assert!(matches!(error.underlying(), StoreError::SessionNotFound));
    home.shutdown().await.unwrap();
}
