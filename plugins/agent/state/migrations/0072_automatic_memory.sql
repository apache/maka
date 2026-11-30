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

CREATE INDEX agent_memory_automatic_enabled_binding
    ON agent_memory_automatic_sessions(json_extract(permission_basis,'$.binding.id'))
    WHERE enabled=1;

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

ALTER TABLE agent_usage_aux_specs ADD COLUMN automatic_pending INTEGER NOT NULL DEFAULT 0
    CHECK(automatic_pending IN (0,1));
CREATE INDEX agent_memory_automatic_pending_usage ON agent_usage_aux_specs(owner,request)
    WHERE automatic_pending=1;
