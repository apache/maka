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

import { token, View, windowSize } from 'nsh';
import { avatarPalettes } from '../../../../workbench/app/BakaAvatarArt';
import type { BakaAvatar as Avatar } from '../../../../workbench/app/bakaAppearance';
import { tr } from '../../locale';
import { colors, shapes } from '../../state/avatarPresets';
import { spacing } from '../../theme/tokens';
import { Button, Icon, InsetGroup } from '../../ui';
import { BakaAvatar } from '../chats/BakaAvatar';

export function AvatarPresets(props: {
  avatar: Avatar;
  disabled: boolean;
  choose: (avatar: Extract<Avatar, { kind: 'preset' }>) => void;
}) {
  const preset = () => {
    const value = props.avatar;
    return value.kind === 'preset' ? value : undefined;
  };
  return (
    <>
      <InsetGroup header={tr('Shape')}>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', padding: 8 }}>
          {shapes.map(([shape, label]) => (
            <Button
              accessibilityLabel={tr(label)}
              selected={preset()?.shape === shape}
              disabled={props.disabled}
              onPress={() =>
                props.choose({ kind: 'preset', shape, color: preset()?.color ?? 'sky' })
              }
              style={{
                width: '25%',
                height: 58,
                alignItems: 'center',
                justifyContent: 'center',
                borderRadius: spacing.controlRadius,
                borderWidth: 2,
                borderColor: preset()?.shape === shape ? token('primary') : 'transparent',
              }}
            >
              <BakaAvatar
                size={38}
                state="idle"
                portrait={{ kind: 'preset', shape, color: preset()?.color ?? 'sky' }}
              />
            </Button>
          ))}
        </View>
      </InsetGroup>
      <If when={preset()}>
        <InsetGroup header={tr('Color')}>
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              paddingVertical: 4,
              justifyContent: 'center',
            }}
          >
            {colors.map(([color, label]) => (
              <Button
                accessibilityLabel={tr(label)}
                selected={preset()?.color === color}
                disabled={props.disabled}
                onPress={() => props.choose({ ...preset()!, color })}
                style={{
                  width: windowSize().width - 2 * spacing.pageX >= 8 * 44 ? '12.5%' : '25%',
                  height: 48,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <View
                  style={{
                    width: 32,
                    height: 32,
                    borderRadius: 16,
                    alignItems: 'center',
                    justifyContent: 'center',
                    backgroundColor: avatarPalettes[color][1],
                  }}
                >
                  <If when={preset()?.color === color}>
                    <Icon name="check" color={token('primary-foreground')} size={19} />
                  </If>
                </View>
              </Button>
            ))}
          </View>
        </InsetGroup>
      </If>
    </>
  );
}
