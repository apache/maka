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

-- Legacy family removal fenced archive targets with a remove_session=0
-- retirement before the Host could finish them. The native runtime archives by
-- setting session_control.archived and writes no such row, so upgrade the fence
-- to the native shape in place. session_processes has no writer in the native
-- runtime; leftover rows would keep retirement settlement false forever.
-- A row cannot prove an orphaned legacy process group exited: the reclaim
-- assumes it has (or no longer holds the session's workspace).
UPDATE session_control
   SET archived = 1
 WHERE archived = 0
   AND id IN (SELECT session_id FROM session_retirements WHERE remove_session = 0);
DELETE FROM session_retirements WHERE remove_session = 0;
DELETE FROM session_processes;
