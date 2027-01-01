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

export type HostSyncStatus = { kind: 'idle' | 'syncing' } | { kind: 'failed'; error?: string };

export function mergeHostSyncError(
  sync: HostSyncStatus,
  ...errors: (string | undefined)[]
): HostSyncStatus {
  if (sync.kind === 'failed') return sync;
  const error = errors.find((error) => error !== undefined);
  return error === undefined ? sync : { kind: 'failed', error };
}

export function retryHostNotice(
  rootId: string,
  errors: { joinedRooms?: string; search?: string },
  retry: {
    sessions: (rootId: string) => void;
    joinedRooms: (rootId: string) => void;
    search: () => void;
  },
) {
  retry.sessions(rootId);
  if (errors.joinedRooms !== undefined) retry.joinedRooms(rootId);
  if (errors.search !== undefined) retry.search();
}
