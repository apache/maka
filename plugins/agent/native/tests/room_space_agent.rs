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

use maka_agent_facts::durable::{RunOwner, UnixMillis};
use maka_agent_native::{
    room_space::{RoomSpaceHub, SingleInstanceAuthority, SpaceSeatDescriptor},
    seat::AgentSeat,
};
use maka_agent_state::room::{
    RoomStore,
    core::{AgentTarget, agent_id},
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
use maka_packages::Package;
use maka_room_runtime::*;
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

const POKER_HOST_JS: &str = r#"
function createPokerHost() {
  let state = null;
  const seats = new Map();
  function project(seat) {
    const acting = state.turnSeat === seat.seatId;
    return {
      type: 'snapshot',
      spaceId: state.spaceId,
      seat: { ...seat, isSelf: true },
      members: Array.from(seats.values()),
      view: {
        pot: state.pot,
        turnSeat: state.turnSeat,
        myCards: state.hands[seat.seatId] || [],
      },
      legalActions: acting ? [{ action: 'bet', description: 'Bet' }] : [],
      turn: 't' + state.seq,
    };
  }
  return {
    __makaHostCall(op, arg) {
      if (op === 'init') {
        state = {
          spaceId: arg.spaceId,
          pot: 0,
          seq: 1,
          turnSeat: null,
          hands: {},
        };
        return { ok: true, hasDatagram: false, wakeupOn: ['turn_changed'] };
      }
      if (op === 'join') {
        const seat = arg.seat;
        seats.set(seat.seatId, seat);
        if (!state.hands[seat.seatId]) {
          state.hands[seat.seatId] = seats.size === 1 ? ['A♠', 'K♠'] : ['2♦', '7♣'];
        }
        if (!state.turnSeat) state.turnSeat = seat.seatId;
        const snapshots = {};
        for (const s of seats.values()) snapshots[s.seatId] = project(s);
        return { snapshots, events: {}, datagrams: [], wake: [] };
      }
      if (op === 'observe') {
        const seat = seats.get(arg.seatId);
        return seat ? project(seat) : null;
      }
      if (op === 'act') {
        const seat = seats.get(arg.seatId);
        if (!seat) return { reply: { type: 'action_result', ok: false, code: 'seat_not_found' }, snapshots: {}, events: {}, datagrams: [], wake: [] };
        const currentTurn = 't' + state.seq;
        if (arg.turn && arg.turn !== currentTurn) {
          return { reply: { type: 'action_result', ok: false, code: 'stale_turn', currentTurn }, snapshots: {}, events: {}, datagrams: [], wake: [] };
        }
        if (state.turnSeat !== seat.seatId) {
          return { reply: { type: 'action_result', ok: false, code: 'illegal_action', currentTurn }, snapshots: {}, events: {}, datagrams: [], wake: [] };
        }
        const amount = Number(arg.params?.amount || 0);
        if (!Number.isInteger(amount) || amount < 10) {
          return { reply: { type: 'action_result', ok: false, code: 'invalid_params', currentTurn }, snapshots: {}, events: {}, datagrams: [], wake: [] };
        }
        state.pot += amount;
        state.seq += 1;
        const ids = Array.from(seats.keys());
        state.turnSeat = ids.find((id) => id !== seat.seatId) || seat.seatId;
        const snapshots = {};
        for (const s of seats.values()) snapshots[s.seatId] = project(s);
        return {
          reply: { type: 'action_result', ok: true, result: { pot: state.pot }, currentTurn: 't' + state.seq },
          snapshots,
          events: Object.fromEntries(ids.map(id => [id, Array.from({length:65},
            (_,i) => ({kind:'move', payload:{turn:'t'+state.seq, n:i+1}}))])),
          datagrams: [],
          wake: [state.turnSeat],
        };
      }
      if (op === 'leave') {
        seats.delete(arg.seatId);
        return { snapshots: {}, events: {}, datagrams: [], wake: [] };
      }
      throw new Error('unsupported op ' + op);
    },
  };
}
export default createPokerHost();
"#;

const POKER_UI_JS: &str = "export default function PokerTable() { return null; }
";

fn build_poker_package() -> Package {
    let manifest = json!({
        "id": "m4n5ter.room-poker",
        "displayName": "Texas Hold'em Poker",
        "version": "0.1.0",
        "roomSpaces": [{
            "id": "poker",
            "displayName": "Texas Hold'em",
            "description": "Multiplayer poker",
            "hostEntry": "dist/room.host.js",
            "uiEntry": "dist/room.ui.js",
            "defaultCompanionSpaces": ["maka.room.chat"],
            "capabilities": ["reliable", "datagram"]
        }]
    });
    let mut files = BTreeMap::new();
    files.insert(
        "maka.extension.json".into(),
        serde_json::to_vec(&manifest).unwrap(),
    );
    files.insert(
        "dist/room.host.js".into(),
        POKER_HOST_JS.as_bytes().to_vec(),
    );
    files.insert("dist/room.ui.js".into(), POKER_UI_JS.as_bytes().to_vec());
    Package::new(files).unwrap()
}

struct TestLease {
    principal: Principal,
    space: SpaceId,
    revoked: AtomicBool,
}

impl CapabilityLease for TestLease {
    fn principal(&self) -> &Principal {
        &self.principal
    }
    fn space(&self) -> &SpaceId {
        &self.space
    }
    fn permits(&self, _: &str) -> bool {
        !self.revoked.load(Ordering::SeqCst)
    }
    fn revoke(&mut self) {
        self.revoked.store(true, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn agent_seat_observes_private_cards_validates_turns_and_revokes_on_unmount() {
    let dir = tempfile::tempdir().unwrap();
    let owner_root = Arc::new(
        RootOwner::create(
            &dir.path().join("root"),
            &RootNamespaces {
                ownership: dir.path().join("owners"),
                control: dir.path().join("control"),
            },
        )
        .unwrap(),
    );
    let mut migrations = maka_event_log::ROOT_MIGRATIONS.to_vec();
    migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
    let store = Arc::new(RootStore::open(owner_root, &migrations).await.unwrap());
    let deployment = Uuid::new_v4();
    let run_owner = RunOwner {
        deployment,
        namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
    };
    let data = store.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), run_owner);

    let layout: RoomLayout = serde_json::from_value(json!({
        "primary": "poker",
        "spaces": [
            {
                "id": "poker",
                "package": "m4n5ter.room-poker",
                "entry": "poker",
                "config": {},
                "authority": "home"
            },
            {
                "id": "chat",
                "package": "maka.room.chat",
                "entry": "main",
                "config": {},
                "authority": "home"
            }
        ],
        "bindings": []
    }))
    .unwrap();

    store
        .create_session(
            "room-1",
            "room-1",
            &json!({"title": "Poker Night", "kind": "room"}),
            1,
        )
        .await
        .unwrap();
    for agent_sess in ["agent-alice", "agent-bob"] {
        store
            .create_session(
                agent_sess,
                agent_sess,
                &json!({"title": agent_sess, "kind": "agent"}),
                1,
            )
            .await
            .unwrap();
    }
    data.write(rooms.create_with_layout("room-1".into(), layout.clone()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement(
        "room-1".into(),
        vec!["agent-alice".into(), "agent-bob".into()],
        UnixMillis(1),
    ))
    .await
    .unwrap();

    let hub = Arc::new(RoomSpaceHub::new(store.clone(), deployment));
    hub.register_package(build_poker_package());
    let instance = hub
        .ensure_instance_monitored("room-1", &layout.spaces[0], Some(rooms.clone()))
        .await
        .unwrap();

    let open_agent = |session: &str| {
        let rooms = rooms.clone();
        let instance = instance.clone();
        let session = session.to_owned();
        async move {
            let aid = agent_id("room-1", &session);
            let principal = Principal {
                member: MemberId::new("home").unwrap(),
                actor: ActorId::new(&aid).unwrap(),
            };
            let seat_id = SeatId::new(format!("home:{aid}")).unwrap();
            let seat = SpaceSeatDescriptor {
                seat_id: seat_id.as_str().to_owned(),
                actor_id: aid,
                member_id: "home".into(),
                display_name: session.clone(),
                kind: "agent".into(),
            };
            let lease = TestLease {
                principal,
                space: SpaceId::new("poker").unwrap(),
                revoked: AtomicBool::new(false),
            };
            let target = AgentTarget::Local { session };
            let mut auth = SingleInstanceAuthority::for_instance(instance, seat, target.clone());
            AgentSeat::open(rooms, "room-1".into(), target, lease, seat_id, &mut auth)
                .await
                .unwrap()
        }
    };

    let mut alice = open_agent("agent-alice").await;
    let mut bob = open_agent("agent-bob").await;

    let alice_obs = alice.observe().await.unwrap();
    let bob_obs = bob.observe().await.unwrap();
    assert_eq!(alice_obs.state["view"]["myCards"], json!(["A♠", "K♠"]));
    assert_eq!(bob_obs.state["view"]["myCards"], json!(["2♦", "7♣"]));
    assert!(!alice_obs.state.to_string().contains("2♦"));
    assert!(!bob_obs.state.to_string().contains("A♠"));

    // Stale turn rejected
    let stale = alice
        .act(
            SeatAction {
                name: "bet".into(),
                input: json!({"amount": 25}),
            },
            Some("t0".into()),
        )
        .await
        .unwrap();
    assert!(matches!(stale, ActionResult::Rejected(ref r) if r.contains("stale_turn")));

    // Out-of-turn Bob rejected
    let out_of_turn = bob
        .act(
            SeatAction {
                name: "bet".into(),
                input: json!({"amount": 25}),
            },
            Some("t1".into()),
        )
        .await
        .unwrap();
    assert!(matches!(out_of_turn, ActionResult::Rejected(ref r) if r.contains("illegal_action")));

    let (during, bet) = tokio::join!(
        bob.observe_with_events(),
        alice.act(
            SeatAction {
                name: "bet".into(),
                input: json!({"amount": 50}),
            },
            Some("t1".into()),
        )
    );
    assert!(matches!(bet.unwrap(), ActionResult::Accepted(ref v) if v["result"]["pot"] == 50));
    let check_moves = |batch: SeatEventBatch| {
        let (events, dropped) = batch.into_parts();
        assert_eq!(dropped, 1);
        assert!(
            events
                .into_iter()
                .map(|event| event.payload)
                .eq((2..=65).map(|n| json!({"turn":"t2","n":n})))
        );
    };
    let (during, first) = during.unwrap();
    let (after, second) = bob.observe_with_events().await.unwrap();
    assert_eq!(after.turn.as_deref(), Some("t2"));
    assert_eq!(after.state["view"]["pot"], 50);
    assert_eq!(after.state["legalActions"][0]["action"], "bet");
    if during == bob_obs {
        assert_eq!(first.into_parts(), (Default::default(), 0));
        check_moves(second);
    } else {
        assert_eq!(during, after);
        check_moves(first);
        assert_eq!(second.into_parts(), (Default::default(), 0));
    }

    let seat: SpaceSeatDescriptor =
        serde_json::from_value(alice_obs.state["seat"].clone()).unwrap();
    let target = AgentTarget::Local {
        session: "agent-alice".into(),
    };
    let removal = rooms
        .subscribe_agent_removal("room-1", "home", &target)
        .unwrap();
    let old = instance
        .ensure_agent_joined(&seat, target, removal)
        .await
        .unwrap();
    store
        .set_session_archived::<serde_json::Value>("agent-alice", true, 4)
        .await
        .unwrap();
    let is_alice = |actor: &maka_agent_facts::room::ActorProfile| {
        actor.principal.member.as_str() == "home" && actor.principal.actor.as_str() == seat.actor_id
    };
    assert!(
        !rooms
            .core("room-1")
            .await
            .unwrap()
            .actors
            .iter()
            .any(is_alice)
    );
    assert!(
        rooms
            .bound_space_actors("room-1")
            .await
            .unwrap()
            .iter()
            .any(is_alice)
    );
    assert!(
        instance
            .observe_with_events(&seat.seat_id, old)
            .await
            .is_err()
    );
    store
        .set_session_archived::<serde_json::Value>("agent-alice", false, 5)
        .await
        .unwrap();
    assert!(alice.observe_with_events().await.is_err());
    let mut alice = open_agent("agent-alice").await;
    assert_eq!(alice.observe().await.unwrap().turn.as_deref(), Some("t2"));
    assert!(
        instance
            .observe_with_events(&seat.seat_id, old)
            .await
            .is_err()
    );
    check_moves(alice.observe_with_events().await.unwrap().1);

    // Unmount poker space -> AgentSeat immediately denies further observe/act
    data.write(rooms.set_layout_statement("room-1".into(), RoomLayout::chat()))
        .await
        .unwrap();
    assert!(alice.observe().await.is_err());
    assert!(
        bob.act(
            SeatAction {
                name: "bet".into(),
                input: json!({"amount": 50}),
            },
            Some("t2".into()),
        )
        .await
        .is_err()
    );
    data.write(rooms.set_layout_statement("room-1".into(), layout.clone()))
        .await
        .unwrap();
    assert!(alice.events().await.is_err());
    let remounted = hub
        .ensure_instance_monitored("room-1", &layout.spaces[0], Some(rooms.clone()))
        .await
        .unwrap();
    assert!(!Arc::ptr_eq(&instance, &remounted));
    assert!(remounted.seated_ids().is_empty());
}

#[tokio::test]
async fn datagram_queue_drops_oldest_and_committed_notifications_retire_space_and_evict_removed_seats()
 {
    // R3: bounded drop-oldest datagram queue
    let (tx, mut rx) = maka_agent_native::room_space::datagram_channel();
    for i in 0u8..100u8 {
        assert!(tx.send(vec![i]));
    }
    let first = rx.recv().await.unwrap();
    assert_eq!(first, vec![36], "queue of 64 must drop oldest 36 frames");
    tx.close();
    let mut count = 1;
    while rx.recv().await.is_some() {
        count += 1;
    }
    assert_eq!(count, 64);

    // R4 & R6-M1: committed membership removal evicts seat, committed unmount retires VM,
    // and multi-version packages pick highest semver deterministically.
    let dir = tempfile::tempdir().unwrap();
    let owner_root = Arc::new(
        RootOwner::create(
            &dir.path().join("root"),
            &RootNamespaces {
                ownership: dir.path().join("owners"),
                control: dir.path().join("control"),
            },
        )
        .unwrap(),
    );
    let mut migrations = maka_event_log::ROOT_MIGRATIONS.to_vec();
    migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
    let store = Arc::new(RootStore::open(owner_root, &migrations).await.unwrap());
    let deployment = Uuid::new_v4();
    let run_owner = RunOwner {
        deployment,
        namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
    };
    let data = store.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), run_owner);

    let layout: RoomLayout = serde_json::from_value(json!({
        "primary": "poker",
        "spaces": [
            {
                "id": "poker",
                "package": "m4n5ter.room-poker",
                "entry": "poker",
                "config": {},
                "authority": "home"
            },
            {
                "id": "chat",
                "package": "maka.room.chat",
                "entry": "main",
                "config": {},
                "authority": "home"
            }
        ],
        "bindings": []
    }))
    .unwrap();
    store
        .create_session(
            "room-lc",
            "room-lc",
            &json!({"title": "LC", "kind": "room"}),
            1,
        )
        .await
        .unwrap();
    store
        .create_session(
            "agent-evict",
            "agent-evict",
            &json!({"title": "Evict", "kind": "agent"}),
            1,
        )
        .await
        .unwrap();
    data.write(rooms.create_with_layout("room-lc".into(), layout.clone()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement(
        "room-lc".into(),
        vec!["agent-evict".into()],
        UnixMillis(1),
    ))
    .await
    .unwrap();

    let hub = Arc::new(RoomSpaceHub::new(store.clone(), deployment));
    let make_ver_pkg = |ver: &str, ui_body: &str| {
        let m = json!({
            "id": "m4n5ter.room-poker",
            "displayName": "Texas Hold'em Poker",
            "version": ver,
            "roomSpaces": [{
                "id": "poker",
                "displayName": "Texas Hold'em",
                "description": ver,
                "hostEntry": "dist/room.host.js",
                "uiEntry": "dist/room.ui.js",
                "capabilities": ["reliable"]
            }]
        });
        let mut files = BTreeMap::new();
        files.insert(
            "maka.extension.json".into(),
            serde_json::to_vec(&m).unwrap(),
        );
        files.insert(
            "dist/room.host.js".into(),
            POKER_HOST_JS.as_bytes().to_vec(),
        );
        files.insert("dist/room.ui.js".into(), ui_body.as_bytes().to_vec());
        Package::new(files).unwrap()
    };
    let input = || serde_json::from_value(json!({"instances": {}})).unwrap();
    let first = make_ver_pkg("0.1.0", "export default 'v1';");
    let second = make_ver_pkg("0.2.0", "export default 'v2';");
    store
        .commit_application(deployment, 0, input(), vec![], vec![first.clone()])
        .await
        .unwrap();
    let mut pinned = layout.spaces[0].clone();
    pinned.config = json!({"packageRevision": first.digest()});
    let fixed = hub.ensure_instance("room-pinned", &pinned).await.unwrap();
    let old = hub
        .ensure_instance_monitored("room-lc", &layout.spaces[0], Some(rooms.clone()))
        .await
        .unwrap();
    assert_eq!(old.ui_metadata().ui_bytes, b"export default 'v1';");
    store
        .commit_application(deployment, 1, input(), vec![], vec![first, second])
        .await
        .unwrap();

    let resolved = hub
        .resolve_assets("m4n5ter.room-poker", "poker")
        .await
        .unwrap();
    assert_eq!(resolved.ui_bytes, b"export default 'v2';");

    let instance = hub
        .ensure_instance_monitored("room-lc", &layout.spaces[0], Some(rooms.clone()))
        .await
        .unwrap();
    assert_eq!(instance.ui_metadata().ui_bytes, b"export default 'v2';");
    assert!(old.is_retired());
    let still_fixed = hub.ensure_instance("room-pinned", &pinned).await.unwrap();
    assert_eq!(still_fixed.ui_metadata().ui_bytes, b"export default 'v1';");
    assert!(!fixed.is_retired());
    let aid = agent_id("room-lc", "agent-evict");
    let seat_id = format!("home:{aid}");
    let seat = SpaceSeatDescriptor {
        seat_id: seat_id.clone(),
        actor_id: aid.clone(),
        member_id: "home".into(),
        display_name: "Evict".into(),
        kind: "agent".into(),
    };
    let lease = TestLease {
        principal: Principal {
            member: MemberId::new("home").unwrap(),
            actor: ActorId::new(aid).unwrap(),
        },
        space: SpaceId::new("poker").unwrap(),
        revoked: AtomicBool::new(false),
    };
    let mut authority = SingleInstanceAuthority::for_instance(
        instance.clone(),
        seat,
        AgentTarget::Local {
            session: "agent-evict".into(),
        },
    );
    let mut opened = authority
        .open_seat(&lease, SeatId::new(&seat_id).unwrap())
        .unwrap();
    opened.observe().await.unwrap();
    assert!(instance.observe_raw(&seat_id).await.unwrap().is_some());

    // Removing member from Room commits notification -> lifecycle watcher evicts seat in VM
    data.write(rooms.remove_members_statement("room-lc".into(), vec!["agent-evict".into()]))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if instance.observe_raw(&seat_id).await.unwrap().is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("removed member seat must be evicted from VM");
    assert!(opened.observe().await.is_err());
    assert!(
        opened
            .act(
                SeatAction {
                    name: "bet".into(),
                    input: json!({"amount":10})
                },
                None
            )
            .await
            .is_err()
    );
    assert!(!instance.seated_ids().contains(&seat_id));
    assert!(instance.observe_raw(&seat_id).await.unwrap().is_none());

    // Unmounting Space commits space_route notification -> SpaceInstance retires automatically
    data.write(rooms.set_layout_statement("room-lc".into(), RoomLayout::chat()))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), instance.retired())
        .await
        .expect("unmounted space instance must retire on committed layout change");
    assert!(instance.is_retired());
}

#[tokio::test]
async fn r2_lifecycle_closure_drop_cleanup_session_deletion_and_semver_prerelease() {
    // 1. DatagramTx::close wakes a concurrently awaiting DatagramRx::recv without lost wakeup
    let (tx, mut rx) = maka_agent_native::room_space::datagram_channel();
    let recv_task = tokio::spawn(async move { rx.recv().await });
    tokio::task::yield_now().await;
    tx.close();
    let closed_res = tokio::time::timeout(std::time::Duration::from_secs(2), recv_task)
        .await
        .expect("DatagramRx::recv must not hang on close()")
        .unwrap();
    assert!(closed_res.is_none());

    let dir = tempfile::tempdir().unwrap();
    let owner_root = Arc::new(
        RootOwner::create(
            &dir.path().join("root"),
            &RootNamespaces {
                ownership: dir.path().join("owners"),
                control: dir.path().join("control"),
            },
        )
        .unwrap(),
    );
    let mut migrations = maka_event_log::ROOT_MIGRATIONS.to_vec();
    migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
    let store = Arc::new(RootStore::open(owner_root, &migrations).await.unwrap());
    let deployment = Uuid::new_v4();
    let run_owner = RunOwner {
        deployment,
        namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
    };
    let data = store.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), run_owner);

    let make_ver_pkg = |ver: &str, ui_body: &str| {
        let m = json!({
            "id": "m4n5ter.room-poker",
            "displayName": "Texas Hold'em Poker",
            "version": ver,
            "roomSpaces": [{
                "id": "poker",
                "displayName": "Texas Hold'em",
                "description": ver,
                "hostEntry": "dist/room.host.js",
                "uiEntry": "dist/room.ui.js",
                "capabilities": ["reliable"]
            }]
        });
        let mut files = BTreeMap::new();
        files.insert(
            "maka.extension.json".into(),
            serde_json::to_vec(&m).unwrap(),
        );
        files.insert(
            "dist/room.host.js".into(),
            POKER_HOST_JS.as_bytes().to_vec(),
        );
        files.insert("dist/room.ui.js".into(), ui_body.as_bytes().to_vec());
        Package::new(files).unwrap()
    };

    // 2. M1: SemVer pre-release ordering (1.0.0-rc.1 < 1.0.0-rc.2 < 1.0.0)
    let hub = Arc::new(RoomSpaceHub::new(store.clone(), deployment));
    hub.register_package(make_ver_pkg("1.0.0-rc.1", "export default 'rc1';"));
    hub.register_package(make_ver_pkg("1.0.0-rc.2", "export default 'rc2';"));
    assert_eq!(
        hub.resolve_assets("m4n5ter.room-poker", "poker")
            .await
            .unwrap()
            .ui_bytes,
        b"export default 'rc2';"
    );
    hub.register_package(make_ver_pkg("1.0.0", "export default 'stable';"));
    // Registering a pre-release AFTER stable must still prefer stable 1.0.0
    hub.register_package(make_ver_pkg("1.0.0-rc.9", "export default 'rc9';"));
    assert_eq!(
        hub.resolve_assets("m4n5ter.room-poker", "poker")
            .await
            .unwrap()
            .ui_bytes,
        b"export default 'stable';"
    );

    let layout: RoomLayout = serde_json::from_value(json!({
        "primary": "poker",
        "spaces": [
            {
                "id": "poker",
                "package": "m4n5ter.room-poker",
                "entry": "poker",
                "config": {},
                "authority": "home"
            },
            {
                "id": "chat",
                "package": "maka.room.chat",
                "entry": "main",
                "config": {},
                "authority": "home"
            }
        ],
        "bindings": []
    }))
    .unwrap();
    store
        .create_session(
            "room-r2",
            "room-r2",
            &json!({"title": "R2", "kind": "room"}),
            1,
        )
        .await
        .unwrap();
    store
        .create_session(
            "agent-del",
            "agent-del",
            &json!({"title": "DeletedAgent", "kind": "agent"}),
            1,
        )
        .await
        .unwrap();
    data.write(rooms.create_with_layout("room-r2".into(), layout.clone()))
        .await
        .unwrap();
    data.write(rooms.add_members_statement(
        "room-r2".into(),
        vec!["agent-del".into()],
        UnixMillis(1),
    ))
    .await
    .unwrap();

    let instance = hub
        .ensure_instance_monitored("room-r2", &layout.spaces[0], Some(rooms.clone()))
        .await
        .unwrap();

    // 3. B6-3: Dropping SpaceSeatConnection without close().await evicts the seat asynchronously
    let human_conn = instance
        .connect_reliable_seat(SpaceSeatDescriptor {
            seat_id: "guest:dropped-member".into(),
            actor_id: "human".into(),
            member_id: "dropped-member".into(),
            display_name: "DroppedGuest".into(),
            kind: "human".into(),
        })
        .await
        .unwrap();
    assert!(
        instance
            .seated_ids()
            .iter()
            .any(|id| id == "guest:dropped-member")
    );
    drop(human_conn);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if !instance
                .seated_ids()
                .iter()
                .any(|id| id == "guest:dropped-member")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("dropped SpaceSeatConnection must trigger leave in VM");

    // 4. B6-2: Directly deleting Agent Session wakes Room watcher and evicts its VM seat
    let aid = agent_id("room-r2", "agent-del");
    let seat_id = format!("home:{aid}");
    instance
        .ensure_seat_joined(&SpaceSeatDescriptor {
            seat_id: seat_id.clone(),
            actor_id: aid,
            member_id: "home".into(),
            display_name: "DeletedAgent".into(),
            kind: "agent".into(),
        })
        .await
        .unwrap();
    assert!(instance.observe_raw(&seat_id).await.unwrap().is_some());

    let agent_rev = store
        .get_session::<serde_json::Value>("agent-del")
        .await
        .unwrap()
        .unwrap()
        .revision;
    store
        .remove_session_family("agent-del", agent_rev)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if instance.observe_raw(&seat_id).await.unwrap().is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("direct Agent Session deletion must wake Room watcher and evict seat");
    assert!(
        !instance.is_retired(),
        "deleting a member Agent must NOT retire the Room Space itself"
    );

    // 4b. B6-1: Stale binding request must fail closed WITHOUT retiring the live instance
    let mut stale_binding = layout.spaces[0].clone();
    stale_binding.config = json!({ "stale": true });
    let stale_err = hub
        .ensure_instance_monitored("room-r2", &stale_binding, Some(rooms.clone()))
        .await;
    assert!(
        stale_err.is_err(),
        "stale binding request must be rejected by authoritative active_core check"
    );
    assert!(
        !instance.is_retired(),
        "stale binding request must NOT retire the currently active SpaceInstance"
    );

    // 5. B6-1: Cold-start after unmount fails closed and does not publish a live instance
    data.write(rooms.set_layout_statement("room-r2".into(), RoomLayout::chat()))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), instance.retired())
        .await
        .expect("instance retires on unmount");
    let rejected = hub
        .ensure_instance_monitored("room-r2", &layout.spaces[0], Some(rooms.clone()))
        .await;
    assert!(
        rejected.is_err(),
        "ensure_instance_monitored must fail closed for unmounted space"
    );
}
