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

import { effect, keymap, mount, Scroll, signal, Text, View } from 'nsh';
import { MenuItem } from 'nsh/base';
import {
  createTopChromeSidebar,
  headerShowsSidebarToggle,
  inlineTitleBar,
  topChromeBar,
} from '../../app/chrome';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { Button, SidebarTitleRow, SidebarToggle } from '../../app/ui';
import {
  createSidebarHover,
  DEFAULT_SIDEBAR_WIDTH,
  Input,
  Menu,
  Workbench,
} from '../../app/Workbench';

installWorkbenchLocaleCatalog();

const ROWS = Array.from({ length: 24 }, (_, index) => `Row ${index + 1}`);

function SidebarHoverPeek() {
  const mode = signal<'conversations' | 'rooms'>('conversations');
  const convExpanded = signal(false);
  const roomsExpanded = signal(false);
  const sidebarWidth = signal(DEFAULT_SIDEBAR_WIDTH);
  const query = signal('');
  const scrollPos = signal(0);
  let savedScrollY = 0;

  const convHover = createSidebarHover(() => mode() === 'conversations' && !convExpanded());
  const roomsHover = createSidebarHover(() => mode() === 'rooms' && !roomsExpanded());

  const toggleConv = () => {
    convHover?.close();
    convExpanded.set(!convExpanded());
  };
  const toggleRooms = () => {
    roomsHover?.close();
    roomsExpanded.set(!roomsExpanded());
  };
  const pinConv = () => {
    convHover?.close();
    convExpanded.set(true);
  };

  const convTarget = {
    shown: convExpanded,
    toggle: toggleConv,
    ...(convHover && { hover: convHover.hover }),
  };
  const roomsTarget = {
    shown: roomsExpanded,
    toggle: toggleRooms,
    ...(roomsHover && { hover: roomsHover.hover }),
  };
  const topChromeSidebar = createTopChromeSidebar({
    mode,
    blocked: () => false,
    conversations: () => convTarget,
    rooms: () => roomsTarget,
    fallback: convTarget,
  });

  effect(() =>
    keymap.bind('f7', () => {
      mode.set(mode() === 'conversations' ? 'rooms' : 'conversations');
    }),
  );

  const showHeaderToggle = () =>
    headerShowsSidebarToggle({ navigationDocked: convExpanded(), expanded: convExpanded() });

  return (
    <View style={{ flex: 1 }}>
      <If when={topChromeBar}>
        <View style={{ flexDirection: 'row', alignItems: 'center', height: 38, paddingLeft: 8 }}>
          <SidebarToggle
            expanded={topChromeSidebar.shown()}
            toggle={topChromeSidebar.toggle}
            hover={topChromeSidebar.hover}
          />
          <Text>mode:{mode()}</Text>
          <View style={{ flex: 1 }} />
        </View>
      </If>

      <View style={{ flex: 1, display: mode() === 'conversations' ? 'flex' : 'none' }}>
        <Workbench
          sidebarHover={convHover}
          expanded={convExpanded}
          sidebarWidth={sidebarWidth}
          setSidebarWidth={sidebarWidth.set}
          previewShown={() => false}
          previewDialog={() => false}
          closePreview={() => {}}
          navigation={(peek) => (
            <View
              testID={peek() ? 'floating-navigation' : 'docked-navigation'}
              style={{ flex: 1, paddingHorizontal: 12, paddingBottom: 12, gap: 8 }}
            >
              <If when={inlineTitleBar}>
                <SidebarTitleRow
                  toggle={toggleConv}
                  pin={peek() ? pinConv : undefined}
                  hover={convHover?.hover}
                />
              </If>
              <Text>{peek() ? 'Floating navigation' : 'Docked navigation'}</Text>
              <Input
                accessibilityLabel="Search rooms…"
                placeholder="Search rooms…"
                value={query()}
                onChange={({ value }) => query.set(value)}
                style={{ height: 32, borderWidth: 1, paddingHorizontal: 8 }}
              />
              <Menu
                trigger={
                  <Button accessibilityLabel="Navigation actions">
                    <Text>Actions</Text>
                  </Button>
                }
              >
                <MenuItem accessibilityLabel="Rename" onSelect={() => {}}>
                  <Text>Rename</Text>
                </MenuItem>
              </Menu>
              <Scroll
                testID="sidebar-scroll"
                contentOffset={savedScrollY > 0 ? { y: savedScrollY } : undefined}
                onScroll={({ offset }) => {
                  savedScrollY = Math.round(offset.y);
                  scrollPos.set(savedScrollY);
                }}
                style={{ flex: 1, minHeight: 0 }}
                contentStyle={{ gap: 4 }}
              >
                {ROWS.map((row) => (
                  <View style={{ height: 48, justifyContent: 'center' }}>
                    <Text>{row}</Text>
                  </View>
                ))}
              </Scroll>
            </View>
          )}
          preview={() => null}
        >
          <View style={{ flex: 1 }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                height: 48,
                paddingHorizontal: 16,
              }}
            >
              <If when={showHeaderToggle()}>
                <SidebarToggle
                  expanded={convExpanded()}
                  toggle={toggleConv}
                  hover={convHover?.hover}
                />
              </If>
              <Text>Conversation</Text>
              <Text>query:{query()}</Text>
              <Text>scroll:{scrollPos()}</Text>
            </View>
            <View
              style={{ flex: 1, alignItems: 'flex-end', justifyContent: 'center', padding: 32 }}
            >
              <Button accessibilityLabel="Away from the sidebar" onPress={() => {}}>
                <Text>Away</Text>
              </Button>
            </View>
          </View>
        </Workbench>
      </View>

      <View style={{ flex: 1, display: mode() === 'rooms' ? 'flex' : 'none' }}>
        <Workbench
          sidebarHover={roomsHover}
          expanded={roomsExpanded}
          sidebarWidth={sidebarWidth}
          setSidebarWidth={sidebarWidth.set}
          previewShown={() => false}
          previewDialog={() => false}
          closePreview={() => {}}
          navigation={(peek) => (
            <View style={{ flex: 1, padding: 12 }}>
              <Text>{peek() ? 'Floating rooms' : 'Docked rooms'}</Text>
            </View>
          )}
          preview={() => null}
        >
          <View style={{ flex: 1, alignItems: 'flex-end', justifyContent: 'center', padding: 32 }}>
            <Text>Rooms pane</Text>
            <Button accessibilityLabel="Away from rooms" onPress={() => {}}>
              <Text>Away rooms</Text>
            </Button>
          </View>
        </Workbench>
      </View>
    </View>
  );
}

mount(() => <SidebarHoverPeek />);
