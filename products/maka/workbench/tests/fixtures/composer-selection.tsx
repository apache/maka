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

import { ComposerInput, type ComposerInputRef } from 'maka/host';
import { mount, signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';

mount(() => {
  const report = signal('No captured key');
  const focused = signal(false);
  const selected = signal('none');
  let editor: ComposerInputRef | null = null;
  let selection: string | undefined;
  let captures = 0;
  return (
    <View style={{ flex: 1 }}>
      <Button accessibilityLabel="Focus editor" onPress={() => void editor?.focus()}>
        <Text>Focus editor</Text>
      </Button>
      <ComposerInput
        ref={(node) => {
          editor = node;
        }}
        value="abc"
        sourceOffset={0}
        tokenColor="#ffffff"
        tokenBackgroundColor="#000000"
        tokenIcon=""
        captureKeys={[{ key: 'up' }]}
        style={{ height: 80 }}
        onFocus={() => focused.set(true)}
        onSelectionChange={({ start, end }) => {
          selection = `${start}–${end}`;
          selected.set(selection);
        }}
        onKey={() => {
          report.set(`Capture ${++captures}: ${selection ?? 'unchanged'}`);
          selection = undefined;
        }}
      />
      <Text>{focused() ? 'Editor focused' : 'Editor unfocused'}</Text>
      <Text>{`Selection ${selected()}`}</Text>
      <Text>{report()}</Text>
    </View>
  );
});
