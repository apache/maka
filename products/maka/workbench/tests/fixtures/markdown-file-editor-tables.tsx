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

import { MarkdownFileEditor } from 'maka/host';
import { mount, signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';

const DOC = [
  '# Release Spec',
  '',
  '| Name | Score | Status |',
  '| :--- | ---: | :---: |',
  '| **Alice** | `98` | ~~draft~~ Ready |',
  '',
  '- [ ] Ship table view',
  '- [x] Add unit tests',
  '',
  '---',
].join('\n');

mount(() => {
  const saved = signal(0);
  const value = signal(DOC);
  return (
    <View style={{ flex: 1, padding: 8, gap: 8 }}>
      <Button accessibilityLabel="Blur editor" onPress={() => {}}>
        <Text>Blur editor</Text>
      </Button>
      <MarkdownFileEditor
        initialValue={DOC}
        linkColor="#2563eb"
        accessibilityLabel="Markdown document"
        styles={{
          root: { fontSize: 13, lineHeight: 20, color: '#111827' },
          content: { padding: 8 },
          caret: { backgroundColor: '#111827' },
          nodes: { paragraph: { fontSize: 13, lineHeight: 20 } },
        }}
        previewStyles={{
          tableGrid: { borderWidth: 1, borderColor: '#d1d5db', borderRadius: 8 },
          tableHead: { backgroundColor: '#f3f4f6' },
          tableHeaderCell: { paddingHorizontal: 10, paddingVertical: 6, fontWeight: '600' },
          tableCell: {
            paddingHorizontal: 10,
            paddingVertical: 6,
            borderTopWidth: 1,
            borderColor: '#d1d5db',
          },
        }}
        style={{ flex: 1, minHeight: 0 }}
        onChange={({ value: next }) => value.set(next)}
        onSave={() => saved.set(saved() + 1)}
      />
      <Text>{`Saves: ${saved()}`}</Text>
      <Text>{`Length: ${value().length}`}</Text>
    </View>
  );
});
