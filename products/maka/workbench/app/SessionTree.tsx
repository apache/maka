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

import { cleanup, computed, inputAction, List, Scroll, signal, Text, View, type JSX } from 'nsh';
import { ContextMenu, Menu } from 'nsh/base';
import { SessionMenuItems, type SessionMenuAction } from './SessionMenu';
import type { AgentSession, AgentSessionPage } from '../../../../packages/plugin-sdk/src/index.js';
import { useHost } from './host';
import { tr } from './locale';
import { errorText, renderText, UiError, type UiText } from './text';
import { DialogClose, DialogHeader, ModalDialog } from './ModalDialog';
import { Icon } from './Icon';
import { InlineSkeletonLine } from './Loading';
import { sessionStatusCaption } from './sessionStatus';
import { sessionTitleFull, sessionTitleSummary } from './sessionTitle';
import { sessionTitleLabels } from './sessionTitleUi';
import { sessionActionTarget, type SessionActionTarget } from './sessionLifecycle';
import {
  Button,
  C,
  bodyTextStyle,
  captionTextStyle,
  controlStyle,
  controlHoverStyle,
  controlDisabledStyle,
  quietFocusStyle,
  radius,
  dropdownMotionProps,
  textTooltip,
  floatingStyle,
} from './ui';

type TreeSession = SessionActionTarget & Partial<Pick<AgentSession, 'activity'>>;
export type TreeActions = {
  session: SessionActionTarget;
  action: SessionMenuAction;
  run(operation: () => Promise<void>): Promise<void>;
  current(): boolean;
  close(): void;
};
type Branch = {
  page: AgentSessionPage | null;
  loading: boolean;
  refreshing: boolean;
  error: UiText;
};
type Row = { key: string; depth: number } & (
  | { kind: 'session'; session: TreeSession; parentId: string | null }
  | { kind: 'branch'; parent: TreeSession }
);

const summaryTitle = (session: TreeSession) =>
  sessionTitleSummary(session.title, sessionTitleLabels());
const fullTitle = (session: TreeSession) => sessionTitleFull(session.title, sessionTitleLabels());

function actionTarget(session: TreeSession): SessionActionTarget {
  return {
    id: session.id,
    revision: session.revision,
    title: session.title,
    labels: [...session.labels],
    archived: session.archived,
    pinned: session.pinned,
    workspace: { path: session.workspace.path },
    appliedRole: session.appliedRole ?? null,
    backend: session.backend ?? null,
  };
}

export function SessionTree(props: {
  session: SessionActionTarget;
  current(): boolean;
  close(): void;
  openSession(id: string): void;
  renderActions(target: TreeActions): JSX.Element;
}) {
  const host = useHost();
  const actions = signal<TreeActions | null>(null);
  const busy = signal(false);
  const branches = signal<ReadonlyMap<string, Branch>>(new Map());
  const expanded = signal<ReadonlySet<string>>(new Set([props.session.id]));
  const viewportWidth = signal(0);
  const requests = new Map<string, number>();
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const active = () => alive && props.current();
  const interactive = () => active() && !busy();
  const update = (id: string, branch: Branch) => branches.set(new Map(branches()).set(id, branch));
  const load = async (id: string, restart = false) => {
    const previous = branches().get(id);
    if (!active() || (!restart && (previous?.loading || previous?.refreshing))) return;
    const request = (requests.get(id) ?? 0) + 1;
    requests.set(id, request);
    const displayed = previous?.page ?? null;
    const page = restart ? null : displayed;
    const quiet = restart && Boolean(displayed?.sessions.length);
    update(id, { page: displayed, loading: !quiet, refreshing: quiet, error: '' });
    try {
      const next = await host.query('agent', 'list', {
        filter: 'all',
        includeArchived: true,
        scope: { kind: 'children', sessionId: id },
        position: page?.after
          ? { kind: 'after', revision: page.revision, cursor: page.after }
          : { kind: 'start' },
      });
      if (!active() || requests.get(id) !== request) return;
      if (page && next.revision !== page.revision)
        throw new UiError('The conversation list changed. Refresh to continue.');
      update(id, {
        page: page ? { ...next, sessions: [...page.sessions, ...next.sessions] } : next,
        loading: false,
        refreshing: false,
        error: '',
      });
    } catch (reason) {
      if (active() && requests.get(id) === request)
        update(id, {
          page: displayed,
          loading: false,
          refreshing: false,
          error: errorText(reason, 'Could not load related conversations.'),
        });
    }
  };
  const toggle = (id: string) => {
    if (!interactive()) return;
    const next = new Set(expanded());
    if (next.has(id)) next.delete(id);
    else {
      next.add(id);
      if (!branches().has(id)) void load(id);
    }
    expanded.set(next);
  };
  const open = (id: string) => {
    if (interactive()) props.openSession(id);
  };
  const close = () => {
    if (interactive()) props.close();
  };
  const tree = computed(() => {
    const keys: string[] = [];
    const rowsByKey = new Map<string, Row>();
    let maxDepth = 0;
    const stack: Row[] = [
      { kind: 'session', key: props.session.id, depth: 0, session: props.session, parentId: null },
    ];
    while (stack.length) {
      const row = stack.pop()!;
      keys.push(row.key);
      rowsByKey.set(row.key, row);
      maxDepth = Math.max(maxDepth, row.depth);
      if (row.kind !== 'session' || !expanded().has(row.session.id)) continue;
      const branch = branches().get(row.session.id);
      if (!branch) continue;
      if (
        branch.loading ||
        renderText(branch.error) ||
        !branch.page?.sessions.length ||
        branch.page.after
      )
        stack.push({
          kind: 'branch',
          key: `children:${row.session.id}`,
          depth: row.depth + 1,
          parent: row.session,
        });
      const children = branch.page?.sessions ?? [];
      for (let index = children.length - 1; index >= 0; index -= 1)
        stack.push({
          kind: 'session',
          key: children[index]!.id,
          depth: row.depth + 1,
          session: children[index]!,
          parentId: row.session.id,
        });
    }
    return { keys, rowsByKey, maxDepth };
  });
  const contentWidth = () => Math.max(viewportWidth(), 320 + tree().maxDepth * 16);
  void load(props.session.id);
  return (
    <ModalDialog
      size="editor"
      height={640}
      dismissOnBackdrop
      onCancel={close}
      outside={
        // Create menus inside the tree's modal scope.
        <Each of={actions() ? [actions()!] : []} key={(target) => target}>
          {(item) => props.renderActions(item())}
        </Each>
      }
    >
      <DialogHeader
        title={tr('Child conversations')}
        trailing={<DialogClose disabled={!interactive()} onPress={close} />}
      />
      <Scroll
        horizontal
        onLayout={({ bounds }) => viewportWidth.set(bounds.size.width)}
        style={{ flex: 1, minHeight: 0 }}
      >
        <List
          each={tree().keys}
          keyExtractor={(key) => key}
          estimatedItemSize={48}
          role="tree"
          accessibilityLabel={tr('Child conversations')}
          style={{ width: contentWidth(), height: '100%', flex: 1, minHeight: 0 }}
        >
          {(key) => {
            const currentRow = () => tree().rowsByKey.get(key());
            const branchRow = () => {
              const row = currentRow();
              return row?.kind === 'branch' ? row : null;
            };
            const sessionRow = () => {
              const row = currentRow();
              return row?.kind === 'session' ? row : null;
            };
            return (
              <View>
                <If when={branchRow()}>
                  {(row) => {
                    const parent = () => row().parent;
                    const branch = () => branches().get(parent().id);
                    return (
                      <View
                        style={{
                          minHeight: 48,
                          paddingLeft: row().depth * 16 + 32,
                          paddingRight: 8,
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 8,
                        }}
                      >
                        <If when={branch()?.loading}>
                          <InlineSkeletonLine width={132} label={tr('Loading…')} />
                        </If>
                        <If
                          when={
                            !branch()?.loading &&
                            Boolean(branch()?.error && renderText(branch()!.error))
                          }
                        >
                          <Text style={{ ...captionTextStyle, flex: 1, color: C.danger }}>
                            {branch()?.error ? renderText(branch()!.error) : ''}
                          </Text>
                          <Button
                            accessibilityLabel={tr('Refresh children of {name}', {
                              name: summaryTitle(parent()),
                            })}
                            disabled={!interactive()}
                            onPress={inputAction(() => load(parent().id, true), null)}
                            style={controlStyle()}
                            focusStyle={quietFocusStyle()}
                            disabledStyle={controlDisabledStyle}
                          >
                            <Text style={{ color: C.text }}>{tr('Refresh')}</Text>
                          </Button>
                        </If>
                        <If
                          when={
                            !branch()?.loading && !(branch()?.error && renderText(branch()!.error))
                          }
                        >
                          <If
                            when={branch()?.page?.after}
                            else={
                              <Text style={{ ...captionTextStyle, color: C.muted }}>
                                {tr('No child conversations.')}
                              </Text>
                            }
                          >
                            <Button
                              accessibilityLabel={tr('Load more children of {name}', {
                                name: summaryTitle(parent()),
                              })}
                              disabled={!interactive()}
                              onPress={inputAction(() => load(parent().id), null)}
                              style={controlStyle()}
                              focusStyle={quietFocusStyle()}
                              disabledStyle={controlDisabledStyle}
                            >
                              <Text style={{ color: C.text }}>{tr('Load more')}</Text>
                            </Button>
                          </If>
                        </If>
                      </View>
                    );
                  }}
                </If>
                <If when={sessionRow()}>
                  {(row) => {
                    const session = () => row().session;
                    const present = () => tree().rowsByKey.has(key());
                    const showActions = (
                      target: SessionActionTarget,
                      action: SessionMenuAction,
                    ) => {
                      const current = session();
                      const parentId = row().parentId;
                      if (!interactive() || !present() || current.id !== target.id) return;
                      const menu: TreeActions = {
                        session: sessionActionTarget(current),
                        action,
                        run: async (operation) => {
                          busy.set(true);
                          try {
                            await operation();
                            if (parentId === null) {
                              if (active()) props.close();
                            } else {
                              await load(parentId, true);
                              if (alive && actions() === menu) actions.set(null);
                            }
                          } finally {
                            if (alive) busy.set(false);
                          }
                        },
                        current: () => active() && actions() === menu,
                        close: () => {
                          if (actions() === menu) actions.set(null);
                        },
                      };
                      actions.set(menu);
                    };
                    const menuItems = () => (
                      <SessionMenuItems
                        session={actionTarget(session())}
                        select={(action) => showActions(actionTarget(session()), action)}
                      />
                    );
                    const branch = () => branches().get(session().id);
                    const leaf = () =>
                      branch()?.page?.sessions.length === 0 && !branch()?.page?.after;
                    const caption = () => {
                      const current = session();
                      return [
                        current.archived
                          ? tr('Archived')
                          : current.activity && current.activity !== 'idle'
                            ? sessionStatusCaption[current.activity]
                            : '',
                        current.workspace?.path ?? '',
                      ]
                        .filter(Boolean)
                        .join(' · ');
                    };
                    return (
                      <ContextMenu
                        disabled={!interactive() || !present()}
                        offset={4}
                        margin={8}
                        {...dropdownMotionProps()}
                        popupStyle={floatingStyle()}
                        trigger={
                          <View
                            role="treeitem"
                            accessibilityLevel={row().depth + 1}
                            accessibilityLabel={summaryTitle(session())}
                            accessibilityState={{
                              expanded: leaf() ? undefined : expanded().has(session().id),
                            }}
                            style={{
                              height: 48,
                              paddingLeft: row().depth * 16,
                              flexDirection: 'row',
                              alignItems: 'center',
                            }}
                          >
                            <If when={!leaf()} else={<View style={{ width: 32 }} />}>
                              <Button
                                accessibilityLabel={tr(
                                  expanded().has(session().id)
                                    ? 'Collapse {name}'
                                    : 'Expand {name}',
                                  { name: summaryTitle(session()) },
                                )}
                                disabled={!interactive() || !present()}
                                onPress={inputAction(toggle, session().id)}
                                style={{
                                  ...controlStyle(),
                                  width: 32,
                                  paddingHorizontal: 0,
                                  alignItems: 'center',
                                  justifyContent: 'center',
                                }}
                                focusStyle={quietFocusStyle()}
                                disabledStyle={controlDisabledStyle}
                              >
                                <Icon
                                  name={expanded().has(session().id) ? 'down' : 'right'}
                                  color={C.muted}
                                />
                              </Button>
                            </If>
                            <Button
                              role="link"
                              accessibilityLabel={tr('Open {name}', {
                                name: summaryTitle(session()),
                              })}
                              tooltip={textTooltip(() => fullTitle(session()))}
                              disabled={!interactive() || !present()}
                              onPress={inputAction(open, session().id)}
                              style={{
                                ...controlStyle(),
                                flex: 1,
                                minWidth: 0,
                                height: 48,
                                borderRadius: radius(8),
                                paddingHorizontal: 8,
                                justifyContent: 'center',
                              }}
                              focusStyle={quietFocusStyle()}
                              disabledStyle={controlDisabledStyle}
                            >
                              <Text
                                style={[{ ...bodyTextStyle, color: C.text }, { numberOfLines: 1 }]}
                              >
                                {summaryTitle(session())}
                              </Text>
                              <If when={caption()}>
                                <Text
                                  style={[
                                    { ...captionTextStyle, color: C.muted },
                                    { numberOfLines: 1 },
                                  ]}
                                >
                                  {caption()}
                                </Text>
                              </If>
                            </Button>
                            <Menu
                              align="end"
                              offset={4}
                              margin={8}
                              {...dropdownMotionProps('bottom', 'end')}
                              popupStyle={floatingStyle()}
                              trigger={
                                <Button
                                  accessibilityLabel={tr('Actions for {title}', {
                                    title: summaryTitle(session()),
                                  })}
                                  tooltip={textTooltip(() => tr('Conversation actions'))}
                                  disabled={!interactive() || !present()}
                                  style={{
                                    ...controlStyle(),
                                    width: 32,
                                    paddingHorizontal: 0,
                                    alignItems: 'center',
                                    justifyContent: 'center',
                                  }}
                                  focusStyle={quietFocusStyle()}
                                  disabledStyle={controlDisabledStyle}
                                >
                                  <Icon name="more" color={C.muted} />
                                </Button>
                              }
                            >
                              {menuItems()}
                            </Menu>
                          </View>
                        }
                      >
                        {menuItems()}
                      </ContextMenu>
                    );
                  }}
                </If>
              </View>
            );
          }}
        </List>
      </Scroll>
    </ModalDialog>
  );
}
