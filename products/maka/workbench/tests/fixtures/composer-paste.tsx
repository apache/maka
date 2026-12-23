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
  const value = signal('');
  const count = signal(0);
  const focused = signal(false);
  const pasted = signal('PasteFiles none');
  let editor: ComposerInputRef | null = null;
  let pasteCount = 0;
  return (
    <View style={{ flex: 1 }}>
      <Button accessibilityLabel="Focus editor" onPress={() => void editor?.focus()}>
        <Text>Focus editor</Text>
      </Button>
      <Button
        accessibilityLabel="Clear editor"
        onPress={() => {
          value.set('');
          count.set(count() + 1);
        }}
      >
        <Text>Clear editor</Text>
      </Button>
      <ComposerInput
        ref={(node) => {
          editor = node;
        }}
        testID="composer-input"
        accessibilityLabel="Composer input"
        value={value()}
        valueCount={count()}
        sourceOffset={0}
        pasteFiles={true}
        tokenColor="#ffffff"
        tokenBackgroundColor="#000000"
        tokenIcon=""
        style={{ height: 80 }}
        onFocus={() => focused.set(true)}
        onChange={(event) => {
          value.set(event.value);
          count.set(event.count);
        }}
        onPasteFiles={(event) => {
          pasteCount += 1;
          pasted.set(
            `PasteFiles ${pasteCount}: uris=${event.uris.join(',')} fallback=${event.fallbackText ?? 'none'}`,
          );
        }}
      />
      <Text>{focused() ? 'Editor focused' : 'Editor unfocused'}</Text>
      <Text>{`Draft ${value()}`}</Text>
      <Text>{pasted()}</Text>
    </View>
  );
});
