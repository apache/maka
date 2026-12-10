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

import { mount, signal, Text, View } from 'nsh';
import { Menu, MenuItem } from 'nsh/base';
import { headerShowsSidebarToggle, inlineTitleBar, topChromeBar } from '../../app/chrome';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { Button, SidebarTitleRow, SidebarToggle } from '../../app/ui';
import { createSidebarHover, holdSidebarHover, Workbench } from '../../app/Workbench';

installWorkbenchLocaleCatalog();

function PeekActions() {
  const open = signal(false);
  holdSidebarHover(open);
  return (
    <Menu
      onOpenChange={({ open: next }) => open.set(next)}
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
  );
}

/** Simulates a docked/hidden sibling workspace whose sidebar has an active hold condition. */
function HiddenSiblingHoldProbe() {
  holdSidebarHover(() => true);
  return <Text>Hidden sibling</Text>;
}

function SidebarHoverPeek() {
  const expanded = signal(false);
  const settingsOpen = signal(false);
  const sidebarHover = createSidebarHover(() => !expanded() && !settingsOpen());
  const toggleSidebar = () => {
    sidebarHover?.close();
    expanded.set(!expanded());
  };
  const pinSidebar = () => {
    sidebarHover?.close();
    expanded.set(true);
  };
  const showHeaderToggle = () =>
    headerShowsSidebarToggle({
      navigationDocked: expanded(),
      expanded: expanded(),
    });

  return (
    <View style={{ flex: 1 }}>
      <If when={topChromeBar}>
        <View style={{ flexDirection: 'row', alignItems: 'center', height: 38, paddingLeft: 8 }}>
          <If when={!settingsOpen()}>
            <SidebarToggle
              expanded={expanded()}
              toggle={toggleSidebar}
              hover={sidebarHover?.hover}
            />
          </If>
          <View style={{ flex: 1 }} />
        </View>
      </If>

      <If when={settingsOpen()}>
        <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center', gap: 12 }}>
          <Text>Settings</Text>
          <Button accessibilityLabel="Back from settings" onPress={() => settingsOpen.set(false)}>
            <Text>Back</Text>
          </Button>
        </View>
      </If>

      <View style={{ flex: 1, display: settingsOpen() ? 'none' : 'flex' }}>
        <Workbench
          sidebarHover={sidebarHover}
          expanded={expanded}
          previewShown={() => false}
          previewDialog={() => false}
          closePreview={() => {}}
          navigation={(peek) => (
            <View
              testID={peek ? 'floating-navigation' : 'docked-navigation'}
              style={{ flex: 1, paddingHorizontal: 12, paddingBottom: 12, gap: 8 }}
            >
              <If when={inlineTitleBar}>
                <SidebarTitleRow
                  toggle={toggleSidebar}
                  pin={peek ? pinSidebar : undefined}
                  hover={sidebarHover?.hover}
                />
              </If>
              <Text>{peek ? 'Floating navigation' : 'Docked navigation'}</Text>
              <PeekActions />
              <Button accessibilityLabel="Open settings" onPress={() => settingsOpen.set(true)}>
                <Text>Settings</Text>
              </Button>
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
                  expanded={expanded()}
                  toggle={toggleSidebar}
                  hover={sidebarHover?.hover}
                />
              </If>
              <View style={{ flex: 1 }} />
              <Button accessibilityLabel="Away from the sidebar">
                <Text>Away</Text>
              </Button>
            </View>
            <View style={{ flex: 1, padding: 16 }}>
              <Text>Conversation</Text>
            </View>
          </View>
        </Workbench>
      </View>

      {/* Hidden docked sibling workspace (like Conversations hidden via display:none when viewing Rooms). */}
      <View style={{ display: 'none' }}>
        <Workbench
          expanded={() => true}
          previewShown={() => false}
          previewDialog={() => false}
          closePreview={() => {}}
          navigation={() => <HiddenSiblingHoldProbe />}
          preview={() => null}
        >
          <Text>Sibling</Text>
        </Workbench>
      </View>
    </View>
  );
}

mount(() => <SidebarHoverPeek />);
