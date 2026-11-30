-- Licensed to the Apache Software Foundation (ASF) under one
-- or more contributor license agreements. See the NOTICE file
-- distributed with this work for additional information
-- regarding copyright ownership. The ASF licenses this file
-- to you under the Apache License, Version 2.0 (the
-- "License"); you may not use this file except in compliance
-- with the License. You may obtain a copy of the License at
--
--     http://www.apache.org/licenses/LICENSE-2.0
--
-- Unless required by applicable law or agreed to in writing,
-- software distributed under the License is distributed on an
-- "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
-- KIND, either express or implied. See the License for the
-- specific language governing permissions and limitations
-- under the License.

CREATE TABLE agent_memory_automatic_sessions (
    owner TEXT NOT NULL,
    session TEXT NOT NULL REFERENCES session_control(id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    epoch INTEGER NOT NULL CHECK(epoch > 0),
    master_epoch INTEGER NOT NULL CHECK(master_epoch >= 0),
    permission_basis TEXT NOT NULL CHECK(json_valid(permission_basis)),
    project TEXT NOT NULL,
    enabled_after INTEGER NOT NULL,
    settled_through INTEGER NOT NULL CHECK(settled_through >= enabled_after),
    pending_through INTEGER CHECK(pending_through > settled_through),
    pending_route TEXT CHECK(json_valid(pending_route)),
    work_through INTEGER CHECK(work_through > settled_through AND work_through <= pending_through),
    work_digest TEXT,
    work_operation TEXT,
    work_route TEXT CHECK(json_valid(work_route)),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    claimed INTEGER NOT NULL DEFAULT 0 CHECK(claimed IN (0,1)),
    CHECK((pending_through IS NULL) = (pending_route IS NULL)),
    CHECK((work_through IS NULL) = (work_digest IS NULL)),
    CHECK((work_through IS NULL) = (work_operation IS NULL)),
    CHECK((work_through IS NULL) = (work_route IS NULL)),
    CHECK(work_through IS NOT NULL OR (attempts = 0 AND claimed = 0)),
    PRIMARY KEY(owner,session)
) WITHOUT ROWID;
CREATE INDEX agent_memory_automatic_session_owner ON agent_memory_automatic_sessions(session);
CREATE INDEX agent_memory_automatic_ready ON agent_memory_automatic_sessions(owner,pending_through,session)
    WHERE enabled=1 AND pending_through IS NOT NULL AND claimed=0;
CREATE INDEX agent_memory_automatic_claimed ON agent_memory_automatic_sessions(owner,session) WHERE claimed=1;

CREATE TABLE agent_memory_automatic_marks (
    run TEXT PRIMARY KEY REFERENCES agent_run_specs(run) ON DELETE CASCADE,
    owner TEXT NOT NULL,
    session TEXT NOT NULL,
    epoch INTEGER NOT NULL,
    route TEXT NOT NULL CHECK(json_valid(route)),
    FOREIGN KEY(owner,session) REFERENCES agent_memory_automatic_sessions(owner,session) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX agent_memory_automatic_marks_session ON agent_memory_automatic_marks(owner,session);

CREATE TABLE agent_memory_automatic_receipts (
    owner TEXT NOT NULL,
    session TEXT NOT NULL,
    after_sequence INTEGER NOT NULL,
    through_sequence INTEGER NOT NULL CHECK(through_sequence > after_sequence),
    outcome TEXT NOT NULL CHECK(outcome IN ('saved','empty','skipped','failed')),
    reason TEXT,
    operation TEXT,
    attempts INTEGER NOT NULL CHECK(attempts >= 0),
    result TEXT CHECK(json_valid(result)),
    CHECK((outcome IN ('skipped','failed')) = (reason IS NOT NULL)),
    CHECK((outcome IN ('saved','empty')) = (result IS NOT NULL)),
    PRIMARY KEY(owner,session,through_sequence),
    FOREIGN KEY(owner,session) REFERENCES agent_memory_automatic_sessions(owner,session) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE UNIQUE INDEX agent_memory_automatic_receipt_operation ON agent_memory_automatic_receipts(operation)
    WHERE operation IS NOT NULL;

-- Revocation preserves the receipt of an already attempted chunk and settles
-- its unclaimed suffix. The next enable closes the remaining disabled interval.
CREATE TRIGGER agent_memory_automatic_disable AFTER UPDATE OF enabled ON agent_memory_automatic_sessions
WHEN OLD.enabled=1 AND NEW.enabled=0 BEGIN
    INSERT INTO agent_memory_automatic_receipts
        (owner,session,after_sequence,through_sequence,outcome,reason,operation,attempts)
    SELECT OLD.owner,OLD.session,OLD.settled_through,OLD.work_through,'skipped',
        'automatic memory disabled',OLD.work_operation,OLD.attempts
    WHERE OLD.work_through IS NOT NULL;

    INSERT INTO agent_memory_automatic_receipts
        (owner,session,after_sequence,through_sequence,outcome,reason,attempts)
    SELECT OLD.owner,OLD.session,coalesce(OLD.work_through,OLD.settled_through),tail,
        'skipped','automatic memory disabled',0
    FROM (
        SELECT h.sequence AS tail FROM agent_namespaces n
        JOIN agent_session_history h ON h.namespace_id=n.id
        WHERE n.owner=OLD.owner AND n.session=OLD.session ORDER BY h.sequence DESC LIMIT 1
    )
    WHERE tail > coalesce(OLD.work_through,OLD.settled_through);

    UPDATE agent_memory_automatic_sessions
    SET epoch=OLD.epoch+1,
        settled_through=max(OLD.settled_through,coalesce((
            SELECT max(r.through_sequence) FROM agent_memory_automatic_receipts r
            WHERE r.owner=OLD.owner AND r.session=OLD.session
        ),0)),
        pending_through=NULL,pending_route=NULL,
        work_through=NULL,work_digest=NULL,work_operation=NULL,work_route=NULL,attempts=0,claimed=0
    WHERE owner=OLD.owner AND session=OLD.session;
    DELETE FROM agent_memory_automatic_marks WHERE owner=OLD.owner AND session=OLD.session;
END;

CREATE TRIGGER agent_memory_automatic_private AFTER UPDATE OF archived,configuration ON session_control
WHEN NEW.archived=1 OR coalesce(NEW.configuration->>'incognito',0)=1
    OR NEW.configuration->>'parentSessionId' IS NOT NULL OR NEW.configuration->>'tools' IS NOT NULL
    OR NEW.configuration->>'$.backend.kind' <> 'model'
BEGIN
    UPDATE agent_memory_automatic_sessions SET enabled=0 WHERE session=NEW.id AND enabled=1;
END;

CREATE TRIGGER agent_memory_automatic_workspace AFTER UPDATE OF configuration ON session_control
WHEN OLD.configuration->>'$.workspace.id' IS NOT NEW.configuration->>'$.workspace.id'
    OR OLD.configuration->>'boundary_revision' IS NOT NEW.configuration->>'boundary_revision'
    OR OLD.configuration->>'$.workspace.permissionEpochAtAttach' IS NOT NEW.configuration->>'$.workspace.permissionEpochAtAttach'
BEGIN
    UPDATE agent_memory_automatic_sessions SET enabled=0 WHERE session=NEW.id AND enabled=1;
END;

CREATE TRIGGER agent_memory_automatic_permission AFTER UPDATE OF permission_epoch ON workspace_bindings
WHEN OLD.permission_epoch<>NEW.permission_epoch BEGIN
    UPDATE agent_memory_automatic_sessions SET enabled=0 WHERE enabled=1 AND session IN (
        SELECT id FROM session_control WHERE json_extract(configuration,'$.workspace.id')=NEW.id
    );
END;

CREATE TRIGGER agent_memory_automatic_hidden AFTER UPDATE OF visible ON session_creations
WHEN OLD.visible=1 AND NEW.visible=0 BEGIN
    UPDATE agent_memory_automatic_sessions SET enabled=0 WHERE session=NEW.session_id AND enabled=1;
END;

CREATE TRIGGER agent_memory_automatic_retire AFTER INSERT ON session_retirements
WHEN NEW.remove_session=1 BEGIN
    UPDATE agent_memory_automatic_sessions SET enabled=0 WHERE session=NEW.session_id AND enabled=1;
END;

CREATE TRIGGER agent_memory_automatic_remove AFTER UPDATE OF remove_session ON session_retirements
WHEN OLD.remove_session=0 AND NEW.remove_session=1 BEGIN
    UPDATE agent_memory_automatic_sessions SET enabled=0 WHERE session=NEW.session_id AND enabled=1;
END;

CREATE TRIGGER agent_memory_automatic_room AFTER INSERT ON agent_rooms BEGIN
    UPDATE agent_memory_automatic_sessions SET enabled=0
    WHERE owner=NEW.owner AND session=NEW.session AND enabled=1;
END;
