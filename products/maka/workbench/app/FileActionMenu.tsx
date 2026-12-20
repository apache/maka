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

import { platform, Text } from 'nsh';
import { MenuItem } from 'nsh/base';
import type { FileActions } from './fileActions';
import { tr } from './locale';
import { errorText, renderText } from './text';
import { toast } from './toastStore';
import { C, captionTextStyle, menuRowHoverStyle, menuRowStyle } from './ui';

export function revealLabel() {
  return platform.os === 'macos'
    ? tr('Reveal in Finder')
    : platform.os === 'windows'
      ? tr('Show in File Explorer')
      : tr('Reveal in file manager');
}

export async function runFileAction(id: keyof FileActions, action: () => Promise<void>) {
  try {
    await action();
  } catch (reason) {
    if (id === 'copyImage') {
      toast.show({
        id: 'current-file.copy',
        tone: 'danger',
        message: renderText(errorText(reason, 'Could not copy to the clipboard.')),
      });
      return;
    }
    const reveal = id === 'reveal';
    toast.show({
      id: reveal ? 'current-file.reveal' : 'current-file.open',
      tone: 'danger',
      message: renderText(
        errorText(reason, reveal ? 'Could not reveal this item.' : 'Could not open this item.'),
      ),
    });
  }
}

export function fileActionItems(actions?: FileActions) {
  const items = [];
  if (actions?.copyImage) {
    const copy = actions.copyImage;
    items.push({
      id: 'copyImage' as const,
      label: tr('Copy image'),
      icon: 'copy' as const,
      onSelect: () => void runFileAction('copyImage', copy),
    });
  }
  if (actions?.openInDefaultApp) {
    const open = actions.openInDefaultApp;
    items.push({
      id: 'openInDefaultApp' as const,
      label: tr('Open in default app'),
      icon: 'arrow' as const,
      onSelect: () => void runFileAction('openInDefaultApp', open),
    });
  }
  if (actions?.reveal) {
    const reveal = actions.reveal;
    items.push({
      id: 'reveal' as const,
      label: revealLabel(),
      icon: 'folder' as const,
      onSelect: () => void runFileAction('reveal', reveal),
    });
  }
  return items;
}

export function FileMenuItems(props: { actions: FileActions }) {
  return (
    <Each of={fileActionItems(props.actions)} key={(item) => item.id}>
      {(item) => (
        <MenuItem
          accessibilityLabel={item().label}
          onSelect={() => item().onSelect()}
          style={{ ...menuRowStyle(), minWidth: 160 }}
          hoverStyle={menuRowHoverStyle()}
          focusStyle={menuRowHoverStyle()}
        >
          <Text style={{ ...captionTextStyle, color: C.text }}>{item().label}</Text>
        </MenuItem>
      )}
    </Each>
  );
}
