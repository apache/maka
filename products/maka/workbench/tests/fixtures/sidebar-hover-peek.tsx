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
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { Button, SidebarToggle } from '../../app/ui';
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

function SidebarHoverPeek() {
  const expanded = signal(false);
  const sidebarHover = createSidebarHover(() => !expanded());
  return (
    <View style={{ flex: 1 }}>
      <View style={{ flexDirection: 'row', alignItems: 'center', height: 40, paddingLeft: 8 }}>
        <SidebarToggle
          expanded={expanded()}
          toggle={() => {
            sidebarHover?.close();
            expanded.set(!expanded());
          }}
          hover={sidebarHover?.hover}
        />
        <View style={{ flex: 1 }} />
        <Button accessibilityLabel="Away from the sidebar">
          <Text>Away</Text>
        </Button>
      </View>
      <View style={{ flex: 1 }}>
        <Workbench
          sidebarHover={sidebarHover}
          expanded={expanded}
          previewShown={() => false}
          previewDialog={() => false}
          closePreview={() => {}}
          navigation={(peek) => (
            <View style={{ flex: 1, padding: 12, gap: 8 }}>
              <Text>{peek ? 'Floating navigation' : 'Docked navigation'}</Text>
              <PeekActions />
            </View>
          )}
          preview={() => null}
        >
          <Text>Conversation</Text>
        </Workbench>
      </View>
    </View>
  );
}

mount(() => <SidebarHoverPeek />);
