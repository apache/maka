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

import { computed, token } from 'nsh';
import { tr } from '../../locale';
import { activeHostInfo, hostById } from '../../state/hostPool';
import { GroupRow, IconBadge, InsetGroup } from '../../ui';
import { DeviceDetailScreen } from './DeviceDetailScreen';
import { hostSettingGroups, type HostSettingDomain } from './hostSettingDomains';

export function ComputerSettingsScreen(props: {
  rootId: string;
  onBack: () => void;
  onOpenNotes: (rootId: string) => void;
  onOpenAutomations?: (rootId: string) => void;
  onOpen: (domain: HostSettingDomain, rootId: string) => void;
}) {
  const connection = () => activeHostInfo(props.rootId);
  const groups = computed(() =>
    hostSettingGroups(
      connection()?.endpoints ?? hostById(props.rootId)?.endpoints ?? [],
      !!props.onOpenAutomations,
    ),
  );

  return (
    <DeviceDetailScreen
      rootId={props.rootId}
      onBack={props.onBack}
      settings={
        <Each of={groups()} key={(group) => group.header}>
          {(group) => (
            <InsetGroup header={tr(group().header)}>
              <Each of={group().rows} key={(row) => row.domain}>
                {(row, index) => (
                  <GroupRow
                    leading={
                      <IconBadge
                        name={row().icon}
                        background={token(row().badge)}
                        size={28}
                        iconSize={15}
                      />
                    }
                    title={tr(row().title)}
                    disabled={!connection()}
                    multiline
                    chevron={!!connection()}
                    divider={index() < group().rows.length - 1}
                    onPress={() => {
                      if (!connection()) return;
                      const { domain } = row();
                      if (domain === 'notes') props.onOpenNotes(props.rootId);
                      else if (domain === 'automations') props.onOpenAutomations?.(props.rootId);
                      else props.onOpen(domain, props.rootId);
                    }}
                  />
                )}
              </Each>
            </InsetGroup>
          )}
        </Each>
      }
    />
  );
}
