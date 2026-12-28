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

import { createAnimatedValue, Image, reduceMotion, signal, Text, token, View } from 'nsh';
import { tr } from '../../locale';
import { isPreviewableImage, type DropReview } from '../../state/attachments';
import { motion, spacing, type } from '../../theme/tokens';
import { ActionButton, Button } from '../../ui';
import { AttachmentGlyph, sizeLabel } from './AttachmentStrip';
import { ChatSheet } from './ChatSheet';

export function DropHighlight(props: { top: number; bottom: number }) {
  const opacity = createAnimatedValue(reduceMotion() ? 1 : 0);
  if (!reduceMotion()) void opacity.timing(1, { duration: motion.fast, easing: 'easeOut' });
  return (
    <View
      accessible={false}
      style={{
        pointerEvents: 'none',
        position: 'absolute',
        top: props.top + 2,
        bottom: props.bottom + 2,
        left: 2,
        right: 2,
        borderWidth: 2,
        borderColor: token('glass-accent'),
        borderRadius: spacing.panelRadius,
        opacity: reduceMotion() ? 1 : opacity,
      }}
    />
  );
}

export function DropSheet(props: { review: DropReview; computer: string; title: string }) {
  const canPreview = ({ info }: DropReview['entries'][number]) =>
    isPreviewableImage(info.mimeType) ||
    info.mimeType === 'image/heic' ||
    info.mimeType === 'image/heif';
  // Even a thumbnail hashes the blob and can stay in the decoded cache.
  const selected = signal<number | undefined>(undefined);
  return (
    <ChatSheet
      title={tr('Upload attachments?')}
      scrollId="chat-drop-review"
      ownHeader
      onClose={props.review.cancel}
    >
      <View style={{ gap: 12, paddingVertical: 12 }}>
        <Text role="header" style={{ ...type.headline, color: token('foreground') }}>
          {tr('Upload attachments?')}
        </Text>
        <View style={{ gap: 4 }}>
          <Text style={{ ...type.body, color: token('foreground') }}>
            {tr('Computer: {name}', { name: props.computer })}
          </Text>
          <Text style={{ ...type.body, color: token('foreground') }}>
            {tr('Conversation: {title}', { title: props.title })}
          </Text>
        </View>
        <Each of={props.review.entries} key={(entry) => entry.key}>
          {(entry) => (
            <View style={{ gap: 6 }}>
              <View
                style={{
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  gap: 10,
                  alignItems: 'center',
                  minHeight: 44,
                }}
              >
                <AttachmentGlyph mimeType={entry().info.mimeType} />
                <View style={{ flex: 1, minWidth: 0 }}>
                  <Text style={{ ...type.body, color: token('foreground') }}>
                    {entry().info.name}
                  </Text>
                  <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                    {sizeLabel(entry().info.bytes)}
                  </Text>
                </View>
                <If when={canPreview(entry()) && selected() !== entry().key}>
                  <Button
                    accessibilityLabel={tr('Preview {name}', { name: entry().info.name })}
                    onPress={() => selected.set(entry().key)}
                    style={{
                      minWidth: 44,
                      minHeight: 44,
                      flexShrink: 0,
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text style={{ ...type.body, color: token('primary') }}>{tr('View')}</Text>
                  </Button>
                </If>
              </View>
              <If when={selected() === entry().key}>
                <LocalImage url={entry().local.url} name={entry().info.name} />
              </If>
            </View>
          )}
        </Each>
        <ActionButton
          title={tr('Upload')}
          testID="chat-drop-upload"
          onPress={props.review.confirm}
        />
        <ActionButton title={tr('Cancel')} variant="secondary" onPress={props.review.cancel} />
      </View>
    </ChatSheet>
  );
}

function LocalImage(props: { url: string; name: string }) {
  const failed = signal(false);
  return (
    <If
      when={!failed()}
      else={
        <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
          {tr('Could not load attachment')}
        </Text>
      }
    >
      <Image
        src={props.url}
        accessibilityLabel={props.name}
        onError={() => failed.set(true)}
        style={{
          alignSelf: 'center',
          width: 128,
          maxWidth: '100%',
          height: 128,
          objectFit: 'contain',
        }}
      />
    </If>
  );
}
