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

import type {
  NetworkProxy,
  SettingsNetworkSnapshot,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import type { MessageKey } from '../../localeCatalog';

type NetworkChange = { networkProxy: NetworkProxy } & (
  | { credential: 'keep' | 'delete' }
  | { credential: 'replace'; secret: string }
);

export function networkChange(
  basis: SettingsNetworkSnapshot,
  draft: { proxy: NetworkProxy; port: string; bypass: string; password: string },
  mode: 'collapsed' | 'expanded',
): NetworkChange | MessageKey | null {
  if (mode === 'collapsed') {
    const authEnabled = basis.proxy.authEnabled && draft.proxy.authEnabled;
    if (!basis.proxy.enabled && authEnabled === basis.proxy.authEnabled) return null;
    return {
      networkProxy: { ...basis.proxy, enabled: false, authEnabled },
      credential: authEnabled ? 'keep' : 'delete',
    };
  }
  const { proxy, port, bypass, password } = draft;
  const value = Number(port);
  if (
    !password &&
    value === basis.proxy.port &&
    bypass === basis.proxy.bypassList.join('\n') &&
    JSON.stringify(proxy) === JSON.stringify(basis.proxy)
  )
    return null;
  const host = proxy.host.trim();
  if (
    (proxy.enabled && (!host || value < 1)) ||
    (port !== '' && (!/^\d+$/.test(port) || value > 65535))
  )
    return 'Enter a proxy host and a port from 1 to 65535.';
  const networkProxy = {
    ...proxy,
    host,
    port: value,
    bypassList: bypass
      .split('\n')
      .map((item) => item.trim())
      .filter(Boolean),
  };
  if (!proxy.authEnabled) return { networkProxy, credential: 'delete' };
  if (password) return { networkProxy, credential: 'replace', secret: password };
  if (!basis.credential.configured) return 'Enter a proxy password.';
  if (
    (['protocol', 'host', 'port', 'username'] as const).some(
      (key) => networkProxy[key] !== basis.proxy[key],
    )
  )
    return 'The proxy address or username changed. Enter the password again or turn off proxy authentication.';
  return { networkProxy, credential: 'keep' };
}
