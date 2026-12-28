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

import {
  parseServerInviteLink,
  type ServerInvite,
} from '../../../../../plugins/shared/makaServer.ts';

const PAIR_URI_PREFIX = 'maka://pair/';
const SERVER_URI_PREFIX = 'maka://server/';

export type ConnectLinkRoute =
  | { kind: 'empty' }
  | { kind: 'server'; invitation: ServerInvite }
  | { kind: 'pair'; uri: string }
  | { kind: 'invalid_server' }
  | { kind: 'invalid' };

export function classifyConnectLink(raw: string): ConnectLinkRoute {
  const trimmed = raw.trim();
  if (!trimmed) return { kind: 'empty' };
  if (trimmed.startsWith(SERVER_URI_PREFIX)) {
    try {
      return { kind: 'server', invitation: parseServerInviteLink(trimmed) };
    } catch {
      return { kind: 'invalid_server' };
    }
  }
  if (trimmed.startsWith(PAIR_URI_PREFIX) && trimmed.length > PAIR_URI_PREFIX.length) {
    return { kind: 'pair', uri: trimmed };
  }
  return { kind: 'invalid' };
}
