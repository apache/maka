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

use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, String>;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use uuid::Uuid;

pub trait DeviceKeys: Send + Sync {
    fn protect(&self, dir: &Path, complete: bool) -> Result<()>;
    fn load(&self, id: &str) -> Result<Option<Zeroizing<Vec<u8>>>>;
    fn create(&self, id: &str, bytes: &[u8]) -> Result<()>;
    fn destroy(&self, id: &str) -> Result<()>;
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Owner {
    pub root_id: String,
    pub peer: String,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
pub(crate) struct Routes {
    pub direct: Option<String>,
    pub server: Option<(String, String)>,
    pub name: String,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Access {
    pub device: String,
    pub routes: BTreeMap<Owner, Routes>,
    pub pending_enrollment: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Grant {
    device: String,
    owner: Owner,
    routes: Routes,
}

fn enrollment_tag(id: &str) -> String {
    hex::encode(Sha256::digest(id.as_bytes()))
}

impl Grant {
    fn summary(&self, id: &str, chats: &[Chat]) -> Value {
        json!({
          "id":id,"owner":self.owner,"name":self.routes.name,
          "direct":self.routes.direct,
          "server":self.routes.server.as_ref().map(|(_,binding)|binding),
          "enrollment":self.routes.server.as_ref().map(|(id,_)|enrollment_tag(id)),
          "chats":chats
        })
    }
}

impl Access {
    pub(crate) fn bindings(&self) -> Value {
        let bindings:Vec<_>=self.routes.iter().map(|(owner,routes)|json!({
            "owner":owner,"direct":routes.direct,"server":routes.server.as_ref().map(|(_,binding)|binding)
        })).collect();
        json!({"bindings":bindings, "pending": self.pending_enrollment.as_deref().map(enrollment_tag)})
    }

    fn refresh(&self, grant: &mut Grant, allowed: Option<&[String]>) -> bool {
        if self.device != grant.device {
            return false;
        }
        let old = &grant.routes;
        let mut next = self.routes.get(&grant.owner).cloned().unwrap_or_default();
        if let Some((id, binding)) = &old.server
            && allowed.is_none_or(|tags| tags.contains(&enrollment_tag(binding)))
            && self.pending_enrollment.as_ref() == Some(id)
        {
            next.server = old.server.clone();
            if next.name.is_empty() {
                next.name = old.name.clone()
            }
        }
        if !(old.direct.is_some() && old.direct == next.direct
            || old.server.is_some() && old.server == next.server)
        {
            return false;
        }
        grant.routes = next;
        true
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Task {
    Index,
    Chat {
        id: Uuid,
        session_id: String,
        action: Action,
    },
    #[serde(skip)]
    Reconcile,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Action {
    Recover {
        root_id: maka_remote_client::RootId,
        operation_id: Uuid,
    },
    Draft {
        operation_id: Option<Uuid>,
        text: String,
        title: Option<String>,
        baka: Option<bool>,
    },
    History {
        rows: Vec<Message>,
        baka: bool,
        title: Option<String>,
        end: Option<Order>,
        through: u64,
        complete: bool,
        start: Option<Order>,
    },
    Page {
        before: Option<Order>,
    },
    Forget,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Message {
    order: Order,
    mine: bool,
    text: String,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Order(Vec<u64>, u64, u64);

impl Order {
    fn index(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for n in &self.0 {
            out.push(1);
            out.extend(n.to_be_bytes());
        }
        out.push(0);
        out.extend(self.1.to_be_bytes());
        out.extend(self.2.to_be_bytes());
        out
    }
}

fn error(_: impl std::fmt::Display) -> String {
    "Offline storage unavailable".into()
}

struct Vault(LessSafeKey);

impl Vault {
    fn new(bytes: &[u8]) -> Result<Self> {
        let key = UnboundKey::new(&AES_256_GCM, bytes).map_err(error)?;
        Ok(Self(LessSafeKey::new(key)))
    }
    fn seal(&self, label: &str, data: &impl Serialize) -> Result<Vec<u8>> {
        let mut nonce = [0; 12];
        SystemRandom::new().fill(&mut nonce).map_err(error)?;
        let mut bytes = Zeroizing::new(serde_json::to_vec(data).map_err(error)?);
        let tag = self
            .0
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(label.as_bytes()),
                &mut bytes,
            )
            .map_err(error)?;
        Ok([nonce.as_slice(), bytes.as_slice(), tag.as_ref()].concat())
    }
    fn open<T: DeserializeOwned>(&self, label: &str, bytes: Vec<u8>) -> Result<T> {
        let mut bytes = Zeroizing::new(bytes);
        let (nonce, body) = bytes.split_at_mut_checked(12).ok_or("Invalid cache")?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(error)?;
        let plain = self
            .0
            .open_in_place(nonce, Aad::from(label.as_bytes()), body)
            .map_err(error)?;
        serde_json::from_slice(plain).map_err(error)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Chat {
    session_id: String,
    title: Option<String>,
    baka: bool,
    draft: String,
    operation_id: Option<Uuid>,
    preview: String,
    saved_at: u64,
}

fn session_key(session: &str) -> String {
    hex::encode(Sha256::digest(session.as_bytes()))
}

fn db(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path.join("messages.sqlite")).map_err(error)?;
    if conn
        .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
        .map_err(error)?
        == 0
    {
        conn.execute_batch("PRAGMA auto_vacuum=FULL;")
            .map_err(error)?;
        if conn
            .pragma_query_value(None, "auto_vacuum", |row| row.get::<_, u32>(0))
            .map_err(error)?
            == 0
        {
            conn.execute_batch("VACUUM").map_err(error)?;
        }
        conn.execute_batch("BEGIN; CREATE TABLE IF NOT EXISTS chats(k TEXT PRIMARY KEY, data BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS messages(k TEXT NOT NULL,pos BLOB NOT NULL,data BLOB NOT NULL,PRIMARY KEY(k,pos)) WITHOUT ROWID; PRAGMA user_version=1; COMMIT;").map_err(error)?;
    }
    Ok(conn)
}

fn page(db: &Connection, key: &Vault, k: &str, before: Option<Order>) -> Result<Value> {
    let mut statement = db
        .prepare("SELECT pos,data FROM messages WHERE k=?1 AND pos<?2 ORDER BY pos DESC LIMIT 41")
        .map_err(error)?;
    let mut rows = statement
        .query(params![k, before.map_or(vec![255], |o| o.index())])
        .map_err(error)?;
    let mut out = Vec::<Message>::new();
    let mut more = false;
    while let Some(row) = rows.next().map_err(error)? {
        if out.len() == 40 {
            more = true;
            break;
        }
        let pos: Vec<u8> = row.get(0).map_err(error)?;
        out.push(key.open(
            &format!("{k}/{}", hex::encode(pos)),
            row.get(1).map_err(error)?,
        )?);
    }
    out.reverse();
    Ok(json!({"rows":out,"more":more}))
}

fn apply(db: &mut Connection, key: &Vault, session: String, action: Action) -> Result<Value> {
    if session.is_empty() || session.len() > 256 {
        return Err("Invalid session".into());
    }
    let k = session_key(&session);
    if let Action::Page { before } = action {
        return page(db, key, &k, before);
    }
    let tx = db.transaction().map_err(error)?;
    let bytes: Option<Vec<u8>> = tx
        .query_row("SELECT data FROM chats WHERE k=?1", [&k], |row| row.get(0))
        .optional()
        .map_err(error)?;
    let mut chat = match bytes {
        Some(bytes) => key.open::<Chat>(&k, bytes)?,
        None => Chat {
            session_id: session,
            title: None,
            baka: false,
            draft: String::new(),
            operation_id: None,
            preview: String::new(),
            saved_at: 0,
        },
    };
    match action {
        Action::Page { .. } => unreachable!(),
        Action::Recover { operation_id, .. } => {
            if chat.operation_id != Some(operation_id) {
                return Ok(Value::Null);
            }
            chat.draft.clear();
            chat.operation_id = None;
        }
        Action::Draft {
            text,
            title,
            baka,
            operation_id,
        } => {
            chat.operation_id = operation_id;
            chat.draft = text;
            if title.is_some() {
                chat.title = title;
            }
            if let Some(value) = baka {
                chat.baka = value;
            }
        }
        Action::Forget => {
            tx.execute("DELETE FROM messages WHERE k=?1", [&k])
                .map_err(error)?;
            chat.preview.clear();
        }
        Action::History {
            rows,
            title,
            end,
            baka,
            through,
            complete,
            start,
        } => {
            if title.is_some() {
                chat.title = title;
            }
            if complete || start.is_some() {
                let pos = if complete {
                    vec![]
                } else {
                    start.unwrap().index()
                };
                if let Some(end) = end {
                    tx.execute(
                        "DELETE FROM messages WHERE k=?1 AND pos>=?2 AND pos<?3",
                        params![k, pos, end.index()],
                    )
                    .map_err(error)?;
                } else {
                    tx.execute(
                        "DELETE FROM messages WHERE k=?1 AND pos>=?2",
                        params![k, pos],
                    )
                    .map_err(error)?;
                }
            }
            let mut write = tx
                .prepare_cached("INSERT OR REPLACE INTO messages(k,pos,data) VALUES (?1,?2,?3)")
                .map_err(error)?;
            for msg in rows {
                let pos = msg.order.index();
                let data = key.seal(&format!("{k}/{}", hex::encode(&pos)), &msg)?;
                write.execute(params![k, pos, data]).map_err(error)?;
            }
            chat.baka = baka;
            chat.saved_at = through;
            let last: Option<(Vec<u8>, Vec<u8>)> = tx
                .query_row(
                    "SELECT pos,data FROM messages WHERE k=?1 ORDER BY pos DESC LIMIT 1",
                    [&k],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(error)?;
            chat.preview = if let Some((pos, bytes)) = last {
                key.open::<Message>(&format!("{k}/{}", hex::encode(pos)), bytes)?
                    .text
                    .chars()
                    .take(100)
                    .collect()
            } else {
                String::new()
            };
        }
    }
    if chat.draft.is_empty() && chat.preview.is_empty() {
        tx.execute("DELETE FROM chats WHERE k=?1", [&k])
            .map_err(error)?;
    } else {
        tx.execute(
            "INSERT OR REPLACE INTO chats(k,data) VALUES (?1,?2)",
            params![k, key.seal(&k, &chat)?],
        )
        .map_err(error)?;
    }
    tx.commit().map_err(error)?;
    Ok(json!(chat))
}

fn write_grant(dir: &Path, id: &str, key: &Vault, grant: &Grant) -> Result<()> {
    let temp = tempfile::NamedTempFile::new_in(dir).map_err(error)?;
    fs::write(temp.path(), key.seal(id, grant)?).map_err(error)?;
    temp.persist(dir.join("grant")).map_err(error)?;
    Ok(())
}

fn load(dir: &Path, id: &str, keys: &dyn DeviceKeys) -> Result<(Vault, Grant)> {
    let key = Vault::new(&keys.load(id)?.ok_or("Missing cache key")?)?;
    let grant = key.open(id, fs::read(dir.join("grant")).map_err(error)?)?;
    Ok((key, grant))
}

fn server_fence(base: &Path, access: &Access, update: bool) -> Result<Option<Vec<String>>> {
    let path = base.join("server-bindings");
    if access.pending_enrollment.is_some() {
        return match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(error),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(error(e)),
        };
    }
    if update {
        let tags: Vec<_> = access
            .routes
            .values()
            .filter_map(|r| r.server.as_ref().map(|(_, b)| enrollment_tag(b)))
            .collect();
        let tmp = tempfile::NamedTempFile::new_in(base).map_err(error)?;
        fs::write(tmp.path(), serde_json::to_vec(&tags).map_err(error)?).map_err(error)?;
        tmp.as_file().sync_all().map_err(error)?;
        tmp.persist(path).map_err(error)?;
    }
    Ok(None)
}

fn read_chats(dir: &Path, key: &Vault) -> Result<Vec<Chat>> {
    let db = db(dir)?;
    let mut statement = db.prepare("SELECT k,data FROM chats").map_err(error)?;
    let mut rows = statement.query([]).map_err(error)?;
    let mut chats = Vec::new();
    while let Some(row) = rows.next().map_err(error)? {
        match key.open::<Chat>(
            &row.get::<_, String>(0).map_err(error)?,
            row.get(1).map_err(error)?,
        ) {
            Ok(chat) => chats.push(chat),
            Err(_) => log::error!("Unreadable local chat metadata"),
        }
    }
    Ok(chats)
}

#[derive(Default)]
pub(crate) struct Store {
    current: Option<(Uuid, Connection)>,
}

impl Store {
    pub(crate) fn run(
        &mut self,
        support: &Path,
        keys: &dyn DeviceKeys,
        mut access: Access,
        task: Task,
    ) -> Result<Value> {
        let base = support.join("Offline-v1");
        let fence = support.join("Offline-access");
        if let Task::Chat {
            id,
            session_id,
            action,
        } = task
        {
            let dir = base.join(id.to_string());
            let (key, mut grant) = load(&dir, &id.to_string(), keys)?;
            if let Action::Recover { root_id, .. } = &action
                && grant.owner.root_id != root_id.as_str()
            {
                return Err("Authorization changed".into());
            }
            if !access.refresh(&mut grant, server_fence(&fence, &access, false)?.as_deref()) {
                return Err("Authorization changed".into());
            }
            if self.current.as_ref().map(|(k, _)| *k) != Some(id) {
                self.current = Some((id, db(&dir)?));
            }
            let result = apply(
                &mut self.current.as_mut().unwrap().1,
                &key,
                session_id,
                action,
            );
            if result.is_err() {
                self.current = None;
            }
            return result;
        }
        self.current = None;
        fs::create_dir_all(&fence).map_err(error)?;
        keys.protect(&fence, false)?;
        let allowed = server_fence(&fence, &access, true)?;
        fs::create_dir_all(&base).map_err(error)?;
        keys.protect(&base, true)?;
        let mut result = vec![];
        let mut unknown_owner = false;
        let mut unavailable = false;
        for item in fs::read_dir(&base).map_err(error)? {
            let entry = item.map_err(error)?;
            let dir = entry.path();
            let id = entry.file_name().to_string_lossy().into_owned();
            if let Some(pending) = id
                .strip_prefix("creating-")
                .filter(|id| Uuid::parse_str(id).is_ok())
            {
                if keys.destroy(pending).is_err() || fs::remove_dir_all(dir).is_err() {
                    log::error!("Could not clean interrupted offline partition");
                }
                continue;
            }
            if Uuid::parse_str(&id).is_err() {
                if id.starts_with(".tmp")
                    && id.len() == 10
                    && dir.join("grant").is_file()
                    && fs::remove_dir_all(dir).is_err()
                {
                    log::error!("Could not clean temporary offline directory");
                }
                continue;
            }
            let mut identified = false;
            let mut scan = || -> Result<()> {
                let Some(bytes) = keys.load(&id)? else {
                    fs::remove_dir_all(&dir).map_err(error)?;
                    return Ok(());
                };
                let key = Vault::new(&bytes)?;
                let mut grant: Grant =
                    key.open(&id, fs::read(dir.join("grant")).map_err(error)?)?;
                identified = true;
                let old = grant.routes.clone();
                if !access.refresh(&mut grant, allowed.as_deref()) {
                    keys.destroy(&id)?;
                    fs::remove_dir_all(&dir).map_err(error)?;
                    return Ok(());
                }
                access.routes.remove(&grant.owner);
                if grant.routes != old {
                    write_grant(&dir, &id, &key, &grant)?;
                }
                if matches!(task, Task::Index) {
                    result.push(grant.summary(&id, &read_chats(&dir, &key)?));
                }
                Ok(())
            };
            if scan().is_err() {
                log::error!("Could not reconcile one offline partition");
                unavailable = true;
                unknown_owner |= !identified;
            }
        }
        if !unknown_owner && matches!(task, Task::Index) {
            for (owner, routes) in access.routes {
                let id = Uuid::new_v4().to_string();
                let tmp = base.join(format!("creating-{id}"));
                fs::create_dir(&tmp).map_err(error)?;
                keys.protect(&tmp, true)?;
                let mut bytes = Zeroizing::new([0; 32]);
                SystemRandom::new().fill(&mut *bytes).map_err(error)?;
                let key = Vault::new(&*bytes)?;
                let grant = Grant {
                    owner,
                    routes,
                    device: access.device.clone(),
                };
                write_grant(&tmp, &id, &key, &grant)?;
                keys.create(&id, &*bytes)?;
                if let Err(cause) = fs::rename(&tmp, base.join(&id)) {
                    keys.destroy(&id)?;
                    return Err(error(cause));
                }
                result.push(grant.summary(&id, &[]));
            }
        }
        if unavailable && result.is_empty() {
            return Err("Offline storage unavailable".into());
        }
        Ok(Value::Array(result))
    }
}
#[cfg(test)]
fn run(base: &Path, keys: &dyn DeviceKeys, access: Access, task: Task) -> Result<Value> {
    Store::default().run(base, keys, access, task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Keys(
        Mutex<BTreeMap<String, Vec<u8>>>,
        std::sync::atomic::AtomicBool,
    );
    impl DeviceKeys for Keys {
        fn protect(&self, _: &Path, complete: bool) -> Result<()> {
            if complete && self.1.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("locked".into());
            }
            Ok(())
        }
        fn create(&self, id: &str, key: &[u8]) -> Result<()> {
            assert!(
                self.0
                    .lock()
                    .unwrap()
                    .insert(id.into(), key.into())
                    .is_none()
            );
            Ok(())
        }
        fn load(&self, id: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
            if self.1.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("locked".into());
            }
            Ok(self.0.lock().unwrap().get(id).cloned().map(Zeroizing::new))
        }
        fn destroy(&self, id: &str) -> Result<()> {
            self.0.lock().unwrap().remove(id);
            Ok(())
        }
    }

    fn access(direct: bool, server: bool) -> Access {
        let mut routes = BTreeMap::new();
        if direct || server {
            routes.insert(
                Owner {
                    root_id: "root".into(),
                    peer: "peer".into(),
                },
                Routes {
                    direct: direct.then(|| "pair".into()),
                    server: server.then(|| ("enrol".into(), "authorization".into())),
                    name: "Mac".into(),
                },
            );
        }
        Access {
            device: "phone".into(),
            routes,
            pending_enrollment: None,
        }
    }

    #[test]
    fn dual_path_restart_and_last_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::default();
        let run = |a, t| super::run(dir.path(), &keys, a, t).unwrap();
        let id = run(access(true, false), Task::Index)[0]["id"].clone();
        let request = |action| {
            serde_json::from_value(json!({"kind":"chat","id":id,"sessionId":"a","action":action}))
                .unwrap()
        };
        run(
            access(true, false),
            request(json!({"kind":"draft","text":"never send this"})),
        );
        run(access(true, true), Task::Reconcile);
        let offline = || Access {
            pending_enrollment: Some("enrol".into()),
            ..access(false, false)
        };
        for a in [
            offline(),
            access(false, true),
            access(true, true),
            access(true, false),
            access(true, true),
            offline(),
        ] {
            let result = run(a, Task::Index);
            assert_eq!(result.as_array().unwrap().len(), 1);
            assert_eq!(result[0]["id"], id);
            assert_eq!(result[0]["chats"][0]["draft"], "never send this");
        }
        run(access(false, true), Task::Reconcile);
        assert_eq!(run(offline(), Task::Index)[0]["id"], id);
        run(access(false, false), Task::Reconcile);
        assert!(keys.0.lock().unwrap().is_empty());
        assert_ne!(run(access(true, true), Task::Index)[0]["id"], id);
        assert!(
            super::run(
                dir.path(),
                &keys,
                access(true, true),
                request(json!({"kind":"page"}))
            )
            .is_err()
        );
    }

    #[test]
    fn first_offline_upgrade_preserves_server_only_draft() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::default();
        let run = |a, t| super::run(dir.path(), &keys, a, t).unwrap();
        let id = run(access(false, true), Task::Index)[0]["id"].clone();
        run(access(false,true),serde_json::from_value(json!({"kind":"chat","id":id,"sessionId":"a","action":{"kind":"draft","text":"existing"}})).unwrap());
        fs::remove_file(dir.path().join("Offline-access/server-bindings")).unwrap();
        let db = db(&dir.path().join("Offline-v1").join(id.as_str().unwrap())).unwrap();
        db.execute_batch("PRAGMA user_version=0;PRAGMA auto_vacuum=NONE;VACUUM;")
            .unwrap();
        drop(db);
        let pending = Access {
            pending_enrollment: Some("enrol".into()),
            ..access(false, false)
        };
        let index = run(pending, Task::Index);
        assert_eq!(index[0]["chats"][0]["draft"], "existing");
        assert_eq!(index[0]["id"], id);
    }

    #[test]
    fn locked_revocation_survives_restart_without_directory() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::default();
        let run = |a, t| super::run(dir.path(), &keys, a, t);
        let id = run(access(false, true), Task::Index).unwrap()[0]["id"].clone();
        keys.1.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(run(access(false, false), Task::Reconcile).is_err());
        keys.1.store(false, std::sync::atomic::Ordering::Relaxed);
        let pending = || Access {
            pending_enrollment: Some("enrol".into()),
            ..access(false, false)
        };
        let page = serde_json::from_value(
            json!({"kind":"chat","id":id,"sessionId":"a","action":{"kind":"page"}}),
        )
        .unwrap();
        assert!(run(pending(), page).is_err());
        assert_eq!(run(pending(), Task::Index).unwrap(), json!([]));
        assert!(keys.0.lock().unwrap().is_empty());
    }

    #[test]
    fn damaged_grant_does_not_block_reading_or_removing_a_peer() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::default();
        let both = || {
            let mut a = access(true, false);
            a.routes.insert(
                Owner {
                    root_id: "other".into(),
                    peer: "second".into(),
                },
                Routes {
                    direct: Some("second".into()),
                    ..Default::default()
                },
            );
            a
        };
        let index = super::run(dir.path(), &keys, both(), Task::Index).unwrap();
        let bad = index[0]["id"].as_str().unwrap();
        let good = index[1]["id"].as_str().unwrap();
        fs::write(
            dir.path().join("Offline-v1").join(bad).join("grant"),
            b"bad",
        )
        .unwrap();
        assert_eq!(
            super::run(dir.path(), &keys, both(), Task::Index).unwrap(),
            json!([index[1]])
        );
        assert!(super::run(dir.path(), &keys, access(false, false), Task::Reconcile).is_err());
        assert!(!keys.0.lock().unwrap().contains_key(good));
    }

    #[test]
    fn corrupt_database_does_not_block_new_pairing_or_duplicate_owner() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::default();
        let index = |a| super::run(dir.path(), &keys, a, Task::Index).unwrap();
        let first = index(access(true, false));
        let bad = first[0]["id"].as_str().unwrap();
        fs::write(
            dir.path()
                .join("Offline-v1")
                .join(bad)
                .join("messages.sqlite"),
            b"not a database",
        )
        .unwrap();
        let mut both = access(true, false);
        both.routes.insert(
            Owner {
                root_id: "new".into(),
                peer: "peer2".into(),
            },
            Routes {
                direct: Some("pair2".into()),
                ..Default::default()
            },
        );
        let result = index(both);
        assert_eq!(result.as_array().unwrap().len(), 1);
        assert_eq!(result[0]["owner"]["rootId"], "new");
        assert_eq!(keys.0.lock().unwrap().len(), 2);
    }

    #[test]
    fn recovered_send_only_clears_its_own_durable_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::default();
        let run = |t| super::run(dir.path(), &keys, access(true, false), t).unwrap();
        let id = run(Task::Index)[0]["id"].clone();
        let action = |action| {
            run(serde_json::from_value(
                json!({"kind":"chat","id":id,"sessionId":"a","action":action}),
            )
            .unwrap())
        };
        let op = Uuid::new_v4();
        let draft = |operation: Option<Uuid>| {
            action(json!({"kind":"draft","text":"same","operationId":operation}))
        };
        let recover = || action(json!({"kind":"recover","rootId":"root","operationId":op}));
        draft(Some(op));
        assert_eq!(run(Task::Index)[0]["chats"][0]["operationId"], json!(op));
        assert_eq!(recover()["draft"], "");
        assert_eq!(run(Task::Index)[0]["chats"], json!([]));
        for newer in [None, Some(Uuid::new_v4())] {
            draft(newer);
            assert_eq!(recover(), Value::Null);
            assert_eq!(run(Task::Index)[0]["chats"][0]["draft"], "same");
        }
    }

    #[test]
    fn cannot_rebind_same_name_or_reuse_enrollment() {
        for mut changed in [
            access(true, false),
            access(false, true),
            access(false, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let keys = Keys::default();
            let run = |a| super::run(dir.path(), &keys, a, Task::Index).unwrap();
            let id = run(access(true, true))[0]["id"].clone();
            if let Some(route) = changed.routes.values_mut().next() {
                if route.direct.is_some() {
                    changed.device = "other".into()
                } else {
                    route.server.as_mut().unwrap().1 = "new".into()
                }
            } else {
                changed.routes.insert(
                    Owner {
                        root_id: "root".into(),
                        peer: "stranger".into(),
                    },
                    Routes {
                        direct: Some("pair".into()),
                        name: "Mac".into(),
                        server: None,
                    },
                );
            }
            assert_ne!(run(changed)[0]["id"], id);
            assert!(!keys.0.lock().unwrap().contains_key(id.as_str().unwrap()));
        }
    }

    #[test]
    fn prepending_preserves_ciphertext_of_existing_rows() {
        let dir = tempfile::tempdir().unwrap();
        let key = Vault::new(&[11; 32]).unwrap();
        let mut db = db(dir.path()).unwrap();
        let patch = |n, end| Action::History {
            rows: vec![Message {
                order: Order(vec![n], 0, 0),
                text: n.to_string(),
                mine: true,
            }],
            title: Some("Conversation".into()),
            end,
            baka: false,
            through: 1,
            complete: true,
            start: None,
        };
        apply(&mut db, &key, "chat".into(), patch(2, None)).unwrap();
        let last = |db: &Connection| {
            db.query_row(
                "SELECT data FROM messages ORDER BY pos DESC LIMIT 1",
                [],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .unwrap()
        };
        let original = last(&db);
        let chat = apply(
            &mut db,
            &key,
            "chat".into(),
            patch(1, Some(Order(vec![2], 0, 0))),
        )
        .unwrap();
        assert_eq!(chat["title"], "Conversation");
        assert_eq!(last(&db), original);
        assert_eq!(
            page(&db, &key, &session_key("chat"), None).unwrap()["rows"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn encrypted_paging_overlap_removal_and_draft() {
        let dir = tempfile::tempdir().unwrap();
        let key = Vault::new(&[28; 32]).unwrap();
        let save =
            |action| apply(&mut db(dir.path()).unwrap(), &key, "session".into(), action).unwrap();
        save(Action::Draft {
            operation_id: None,
            text: "unsubmitted text".into(),
            title: None,
            baka: None,
        });
        for (start, end) in [(40, 100), (1, 100), (90, 102)] {
            save(Action::History {
                rows: (start..end)
                    .map(|n| Message {
                        order: Order(vec![n], 0, 0),
                        mine: false,
                        text: format!("display text {n}"),
                    })
                    .collect(),
                baka: true,
                title: None,
                end: None,
                through: 1,
                complete: false,
                start: Some(Order(vec![start], 0, 0)),
            });
        }
        let mut before = None;
        let mut seen = vec![];
        loop {
            let page = save(Action::Page { before });
            let rows = page["rows"].as_array().unwrap();
            seen.extend(rows.iter().rev().map(|r| r["text"].clone()));
            if page["more"] != true {
                break;
            }
            before = Some(serde_json::from_value(rows[0]["order"].clone()).unwrap());
        }
        assert_eq!(seen.len(), 101);
        assert_eq!(seen[0], "display text 101");
        assert_eq!(seen[100], "display text 1");
        let bytes = fs::read(dir.path().join("messages.sqlite")).unwrap();
        let raw = String::from_utf8_lossy(&bytes);
        assert!(!raw.contains("display text") && !raw.contains("unsubmitted text"));
        let mut encrypted = key.seal("chat", &"private").unwrap();
        assert!(key.open::<String>("other", encrypted.clone()).is_err());
        encrypted[15] ^= 1;
        assert!(key.open::<String>("chat", encrypted).is_err());
        assert_eq!(save(Action::Forget)["draft"], "unsubmitted text");
        assert_eq!(save(Action::Page { before: None })["rows"], json!([]));
    }
}
