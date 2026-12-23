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

import type { Host, Output } from './host';
import { settingsValue } from './settingsOperations';

export async function installCommunityRoomPlugin(
  host: Pick<Host, 'query' | 'settingsMutation' | 'refresh'>,
  repo: string,
): Promise<{ packageId: string; spaces: string[] }> {
  const read = await host.query('management', 'read', {});
  const url = `https://github.com/${repo}/releases/latest/download/plugin.maka-plugin`;
  const { reply } = await host.settingsMutation('management', 'installUrl', {
    expectedRevision: read.source.reference.revision,
    url,
  });
  const installed = settingsValue(reply) as Output<'management', 'installUrl'>;
  if (installed.status === 'conflict')
    throw new Error(
      `Plugin configuration changed (current revision ${installed.currentRevision}). Refresh and try again.`,
    );
  if (installed.status === 'rejected') throw new Error(installed.diagnostic ?? installed.reason);
  await host.refresh();
  return {
    packageId: installed.value.package.id,
    spaces: (installed.value.entries?.roomSpaces ?? []).map((space) => space.id),
  };
}
