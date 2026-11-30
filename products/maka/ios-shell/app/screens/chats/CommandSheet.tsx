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

import { cleanup, effect, Scroll, signal, Text, token, View } from 'nsh';
import { Sheet } from 'nsh/base';
import type { AgentBackendPreference, ServiceMethods } from '../../bridge';
import { tr } from '../../locale';
import { settingsRpc } from '../../state/settings/rpc';
import { readDefaultModel, modelBackend } from '../../state/settings/models';
import { ActionButton, GroupRow, InsetGroup, SearchField } from '../../ui';
import { type, spacing } from '../../theme/tokens';

type Skills = ServiceMethods['agent']['skillCandidates']['output']['skills'];

export function CommandSheet(props: {
  rootId: string;
  sessionId: string;
  initialQuery: string;
  backend: AgentBackendPreference | null;
  skillsAvailable: boolean;
  commands: { trigger: string; title: string; run(): void }[];
  chooseSkill: (invocation: string) => void;
  close: () => void;
}) {
  const query = signal(props.initialQuery);
  const result = signal<Skills | string | null>(null);
  const rpc = settingsRpc(props.rootId);
  let request = 0;
  let timer: ReturnType<typeof setTimeout>;
  cleanup(() => {
    ++request;
    clearTimeout(timer);
  });
  effect(() => {
    const current = ++request;
    const backend = props.backend;
    const available = props.skillsAvailable;
    const search = query()
      .trim()
      .replace(/^\/(?:skill:)?/, '');
    result.set(null);
    clearTimeout(timer);
    if (!available) return;
    timer = setTimeout(async () => {
      try {
        let selected = backend;
        if (!selected) {
          const choice = await readDefaultModel(rpc);
          selected = choice && modelBackend(choice);
        }
        if (current !== request) return;
        const skills = selected
          ? (
              await rpc.query('agent', 'skillCandidates', {
                target: { kind: 'session', sessionId: props.sessionId },
                backend: selected,
                query: search,
              })
            ).skills
          : [];
        if (current === request) result.set(skills);
      } catch (error) {
        if (current === request) result.set(String(error));
      }
    }, 120);
  });
  const skills = () => {
    const value = result();
    return Array.isArray(value) ? value : [];
  };
  const commands = () =>
    props.commands.filter(({ trigger, title }) =>
      ('/' + trigger + ' ' + title).toLowerCase().includes(query().trim().toLowerCase()),
    );
  return (
    <Sheet
      open
      accessibilityLabel={tr('Commands')}
      detents={['medium', 'large']}
      grabber
      closeOnSwipe
      onOpenChange={({ open }) => {
        if (!open) props.close();
      }}
      backdropStyle={{ backgroundColor: token('scrim') }}
      popupStyle={{ backgroundColor: token('grouped-bg'), paddingTop: 10 }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          paddingHorizontal: spacing.pageX,
        }}
      >
        <Text role="header" style={{ ...type.headline, color: token('foreground') }}>
          {tr('Commands')}
        </Text>
        <ActionButton title={tr('Done')} variant="quiet" compact onPress={props.close} />
      </View>
      <SearchField
        value={query()}
        placeholder={tr('Search commands and skills')}
        onChange={(value) => query.set(value)}
      />
      <Scroll
        keyboardShouldPersistTaps="handled"
        style={{ flex: 1 }}
        contentStyle={{ paddingBottom: 32 }}
      >
        <If when={commands().length}>
          <InsetGroup>
            <Each of={commands()} key={(entry) => entry.trigger}>
              {(entry) => (
                <GroupRow
                  title={'/' + entry().trigger}
                  subtitle={entry().title}
                  onPress={() => {
                    const { run } = entry();
                    props.close();
                    run();
                  }}
                />
              )}
            </Each>
          </InsetGroup>
        </If>
        <InsetGroup header={tr('Skills')}>
          <Each of={skills()} key={(skill) => skill.reference}>
            {(skill) => (
              <GroupRow
                title={skill().invocation}
                subtitle={skill().description || skill().name}
                onPress={() => props.chooseSkill(skill().invocation)}
              />
            )}
          </Each>
          <If when={!skills().length}>
            <GroupRow
              title={
                !props.skillsAvailable
                  ? tr('Choose skills after this turn finishes')
                  : result() === null
                    ? tr('Loading…')
                    : typeof result() === 'string'
                      ? String(result())
                      : tr('No skills')
              }
            />
          </If>
        </InsetGroup>
      </Scroll>
    </Sheet>
  );
}
