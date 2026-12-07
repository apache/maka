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

import { signal, Text, View } from 'nsh';
import { Input, type RichNodeViewProps } from 'nsh/base';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../../products/maka/workbench/app/locale';
import { SpecView } from '../../../../../products/maka/workbench/app/SpecView';
import {
  Button,
  C,
  captionTextStyle,
  lineWidth,
  radius,
  textTooltip,
} from '../../../../../products/maka/workbench/app/ui';

export function SpecBlockView(props: RichNodeViewProps) {
  const editing = signal(false);
  const draft = signal('');
  const source = () =>
    typeof props.node.attrs.source === 'string' ? props.node.attrs.source : '{}';

  const toggleEdit = () => {
    if (editing()) {
      props.updateAttributes({ source: draft() });
      editing.set(false);
    } else {
      draft.set(source());
      editing.set(true);
    }
  };

  return (
    <View
      style={{
        marginVertical: 8,
        borderRadius: radius(12),
        borderWidth: props.selected ? lineWidth() : 0,
        borderColor: props.selected ? C.accent : 'transparent',
        position: 'relative',
      }}
    >
      <If
        when={editing()}
        else={
          <View style={{ gap: 4 }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'flex-end',
                gap: 2,
              }}
            >
              <Button
                accessibilityLabel={tr('Edit spec JSON')}
                tooltip={textTooltip(() => tr('Edit spec JSON'))}
                onPress={toggleEdit}
                style={{
                  width: 22,
                  height: 22,
                  borderRadius: radius(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="edit" size={12} color={C.muted} />
              </Button>
              <Button
                accessibilityLabel={tr('Remove spec block')}
                onPress={() => props.deleteNode()}
                style={{
                  width: 22,
                  height: 22,
                  borderRadius: radius(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="trash" size={12} color={C.muted} />
              </Button>
            </View>
            <SpecView source={source} />
          </View>
        }
      >
        <View
          style={{
            borderRadius: radius(12),
            borderWidth: lineWidth(),
            borderColor: C.lineSoft,
            backgroundColor: C.card,
            padding: 10,
            gap: 8,
          }}
        >
          <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 6 }}>
            <Button
              accessibilityLabel={tr('Apply spec JSON')}
              onPress={toggleEdit}
              style={{
                height: 26,
                paddingHorizontal: 10,
                borderRadius: radius(6),
                backgroundColor: C.raised,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 4,
              }}
            >
              <Icon name="check" size={13} color={C.accentText} />
              <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Apply')}</Text>
            </Button>
            <Button
              accessibilityLabel={tr('Cancel spec edit')}
              onPress={() => editing.set(false)}
              style={{
                height: 26,
                paddingHorizontal: 8,
                borderRadius: radius(6),
                justifyContent: 'center',
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Cancel')}</Text>
            </Button>
          </View>
          <Input
            multiline
            autoFocus
            value={draft()}
            onChange={({ value }) => draft.set(value)}
            onKeyPress={({ key }) => {
              if (key === 'Escape') editing.set(false);
            }}
            style={{
              ...captionTextStyle,
              minHeight: 160,
              color: C.text,
              backgroundColor: C.panel,
              borderRadius: radius(8),
              padding: 8,
            }}
          />
        </View>
      </If>
    </View>
  );
}
