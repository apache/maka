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

CREATE TABLE host_peer_local_revocations (
    peer_id TEXT PRIMARY KEY NOT NULL
) STRICT;

ALTER TABLE host_peer_access
    ADD COLUMN directory_managed INTEGER NOT NULL DEFAULT 0 CHECK (directory_managed IN (0, 1));

CREATE INDEX host_peer_access_directory_peers ON host_peer_access (peer_id)
    WHERE directory_managed = 1;
