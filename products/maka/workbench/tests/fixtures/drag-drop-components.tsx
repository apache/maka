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
import { createDropSession, createReorderSession, moveArrayItem } from '../../app/dragDrop';
import { Button } from '../../app/ui';

type NoteItem = { id: string; parent: string };
type FolderTarget = { kind: 'root' } | { kind: 'folder'; path: string };

function DragDropFixture() {
  const tabs = signal<string[]>(['a', 'b', 'c']);
  const tabClicks = signal<string[]>([]);
  const noteClicks = signal<string[]>([]);
  const drops = signal<string[]>([]);

  const reorder = createReorderSession<string>({
    axis: 'horizontal',
    getOrder: () => tabs(),
    onCommit: (id, targetIndex) => {
      const current = tabs();
      const from = current.indexOf(id);
      if (from < 0) return;
      tabs.set(moveArrayItem(current, from, targetIndex));
    },
  });

  const dropSession = createDropSession<NoteItem, FolderTarget>({
    canDrop: (item, target) =>
      target.data.kind === 'root' ? item.parent !== '' : target.data.path !== item.parent,
    onDrop: (item, target) => {
      drops.set([...drops(), `${item.id}->${target.id}`]);
    },
  });

  return (
    <View style={{ width: 420, height: 320, padding: 12, gap: 12 }}>
      <Text>{`TABS:${tabs().join(',')}`}</Text>
      <Text>{`TAB_CLICKS:${tabClicks().join(',')}`}</Text>
      <Text>{`NOTE_CLICKS:${noteClicks().join(',')}`}</Text>
      <Text>{`DROPS:${drops().join(',')}`}</Text>

      <View
        ref={reorder.setTrackRef}
        style={{ flexDirection: 'row', gap: 8, height: 32, alignItems: 'center' }}
      >
        <Each of={tabs()} key={(id) => id}>
          {(id) => (
            <View ref={reorder.registerSlot(id())} style={{ flexDirection: 'row' }}>
              <View
                {...reorder.draggableProps(
                  () => id(),
                  () => ({ label: id() }),
                )}
              >
                <Button
                  testID={`tab-${id()}`}
                  accessibilityLabel={`Tab ${id()}`}
                  onPress={() => tabClicks.set([...tabClicks(), id()])}
                  style={{ width: 96, height: 28, justifyContent: 'center', alignItems: 'center' }}
                >
                  <Text>{`Tab ${id()}`}</Text>
                </Button>
              </View>
            </View>
          )}
        </Each>
      </View>

      <View
        ref={dropSession.registerTarget('root:area', { kind: 'root' }, { priority: 0 })}
        style={{ width: 240, height: 180, gap: 4 }}
      >
        <View
          {...dropSession.draggableProps(
            () => ({ id: 'root-note', parent: '' }),
            () => ({ label: 'Root Note' }),
          )}
        >
          <Button
            testID="note-root"
            accessibilityLabel="Root Note"
            onPress={() => noteClicks.set([...noteClicks(), 'root-note'])}
            style={{ width: 220, height: 32, justifyContent: 'center' }}
          >
            <Text>Root Note</Text>
          </Button>
        </View>
        <View
          ref={dropSession.registerTarget(
            'folder:specs',
            { kind: 'folder', path: 'specs' },
            { priority: 10 },
          )}
          style={{ width: 220, height: 32, justifyContent: 'center' }}
        >
          <Text>Folder Specs</Text>
        </View>
        <View
          {...dropSession.draggableProps(
            () => ({ id: 'specs/child', parent: 'specs' }),
            () => ({ label: 'Specs Child' }),
          )}
        >
          <Button
            testID="note-specs"
            accessibilityLabel="Specs Child"
            onPress={() => noteClicks.set([...noteClicks(), 'specs/child'])}
            style={{ width: 220, height: 32, justifyContent: 'center' }}
          >
            <Text>Specs Child</Text>
          </Button>
        </View>
      </View>
    </View>
  );
}

mount(() => <DragDropFixture />);
