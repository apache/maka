-- Licensed to the Apache Software Foundation (ASF) under one
-- or more contributor license agreements.  See the NOTICE file
-- distributed with this work for additional information
-- regarding copyright ownership.  The ASF licenses this file
-- to you under the Apache License, Version 2.0 (the
-- "License"); you may not use this file except in compliance
-- with the License.  You may obtain a copy of the License at
--
--     http://www.apache.org/licenses/LICENSE-2.0
--
-- Unless required by applicable law or agreed to in writing,
-- software distributed under the License is distributed on an
-- "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
-- KIND, either express or implied.  See the License for the
-- specific language governing permissions and limitations
-- under the License.

CREATE TABLE agent_session_groups (
    id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    name TEXT NOT NULL,
    position INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX agent_session_groups_owner_order
    ON agent_session_groups(owner, position, created_at, id);

CREATE TABLE agent_session_group_members (
    owner TEXT NOT NULL,
    session TEXT NOT NULL,
    group_id TEXT NOT NULL REFERENCES agent_session_groups(id) ON DELETE CASCADE,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (owner, session)
) WITHOUT ROWID, STRICT;
CREATE INDEX agent_session_group_members_group
    ON agent_session_group_members(owner, group_id);

CREATE TRIGGER agent_session_group_insert AFTER INSERT ON agent_session_groups BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;
CREATE TRIGGER agent_session_group_update AFTER UPDATE ON agent_session_groups BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;
CREATE TRIGGER agent_session_group_delete AFTER DELETE ON agent_session_groups BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;
CREATE TRIGGER agent_session_group_member_insert AFTER INSERT ON agent_session_group_members BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;
CREATE TRIGGER agent_session_group_member_update AFTER UPDATE ON agent_session_group_members BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;
CREATE TRIGGER agent_session_group_member_delete AFTER DELETE ON agent_session_group_members BEGIN
    UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1;
END;
