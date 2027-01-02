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

import { cleanup, platform, reduceMotion, Scroll, signal, Text, token, View } from 'nsh';
import { iosAttachments } from 'maka/host';
import { SheetDialog } from '@maka-agent/ui';
import { tr } from '../../locale';
import type { HistoryRow } from '../../state/chat';
import { showToast } from '../../state/hostPool';
import { spacing, type } from '../../theme/tokens';
import { ActionButton } from '../../ui';
import { SheetHeader } from '../../ui/SheetHeader';
import { chatDrag } from './chatDrag';
import { ImageTooLarge, renderReplyImage, replyImageWidth } from './replyImage';
import { PreviewImage } from './PreviewImage';

export function ReplyImagePreview(props: {
  rows: readonly HistoryRow[];
  zoomSource: string;
  close(): void;
}) {
  const image = signal<{ url: string; aspect: number; accessible: string } | null>(null);
  const width = signal(0);
  const zoomed = signal(false);
  const phase = signal<'idle' | 'copying' | 'sharing' | 'shareFailed'>('idle');
  let alive = true;
  cleanup(() => {
    alive = false;
    const current = image();
    if (current) URL.revokeObjectURL(current.url);
  });

  const close = () => {
    if (!alive) return;
    alive = false;
    props.close();
  };
  const finish = (message: string) => {
    if (!alive) return;
    close();
    showToast(message);
  };
  const render = async () => {
    try {
      await new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      );
      if (!alive) return;
      const result = await renderReplyImage(props.rows, () => alive);
      if (!alive) return;
      if (!result) return finish(tr('No text to share.'));
      const { png, width, height, accessible } = result;
      image.set({ url: URL.createObjectURL(png), aspect: height / width, accessible });
    } catch (error) {
      finish(
        error instanceof ImageTooLarge
          ? tr('This reply is too large for one image.')
          : tr('Could not create the image.'),
      );
    }
  };
  void render();

  // Exports read the rendered PNG, not the preview view's decoded pixels.
  const ready = () =>
    alive && image() !== null && (phase() === 'idle' || phase() === 'shareFailed');
  const drag = chatDrag(() => {
    const current = image();
    if (current && ready()) return { image: current.url };
  });
  const share = async () => {
    const current = image();
    if (!current || !ready()) return;
    phase.set('sharing');
    try {
      await iosAttachments.share(current.url, 'reply.png');
      if (alive) phase.set('idle');
    } catch {
      if (alive) phase.set('shareFailed');
    }
  };

  const copy = async () => {
    const current = image();
    if (!current || !ready()) return;
    phase.set('copying');
    try {
      await iosAttachments.copyPng(current.url);
      finish(tr('Copied'));
    } catch {
      finish(tr('Could not copy to the clipboard.'));
    }
  };

  const pageSheet = () => reduceMotion();

  return (
    <SheetDialog
      presentation={pageSheet() ? 'pageSheet' : 'fullScreen'}
      detents={pageSheet() ? ['large'] : undefined}
      grabber={pageSheet()}
      ios={{ zoomTransition: pageSheet() ? undefined : props.zoomSource }}
      closeOnSwipe={!zoomed()}
      animation={pageSheet() ? 'none' : 'fade'}
      accessibilityLabel={tr('Image preview')}
      onOpenChange={({ open }) => {
        if (!open) close();
      }}
      style={{ flex: 1, backgroundColor: token('grouped-bg') }}
    >
      <View
        style={{
          flex: 1,
          paddingTop: pageSheet()
            ? 'calc(env(safe-area-inset-top) + 12px)'
            : 'env(safe-area-inset-top)',
          paddingBottom: 'calc(env(safe-area-inset-bottom) + 8px)',
          paddingLeft: 'env(safe-area-inset-left)',
          paddingRight: 'env(safe-area-inset-right)',
          gap: 8,
        }}
      >
        <SheetHeader
          title={tr('Image preview')}
          action={image() ? tr('Done') : tr('Cancel')}
          onPress={close}
        />
        <View
          style={{ flex: 1, justifyContent: 'center' }}
          onLayout={({ bounds }) => width.set(bounds.size.width)}
        >
          <If
            when={width() > 0 ? image() : null}
            else={
              <Text
                role="progressbar"
                style={{ ...type.body, textAlign: 'center', color: token('foreground') }}
              >
                {tr('Loading…')}
              </Text>
            }
          >
            {(preview) => (
              <Scroll
                style={{ flex: 1 }}
                minimumZoomScale={1}
                maximumZoomScale={4}
                onScroll={({ zoomScale }) => zoomed.set(zoomScale > 1.01)}
                centerContent
              >
                <PreviewImage
                  ref={drag}
                  src={preview().url}
                  accessibilityLabel={preview().accessible}
                  style={{
                    width: Math.min(width(), replyImageWidth),
                    height: Math.min(width(), replyImageWidth) * preview().aspect,
                    objectFit: 'contain',
                  }}
                  onError={() => finish(tr('Could not load image'))}
                />
              </Scroll>
            )}
          </If>
        </View>
        <If when={phase() === 'shareFailed'}>
          <Text style={{ ...type.footnote, textAlign: 'center', color: token('destructive') }}>
            {tr('Could not share attachment')}
          </Text>
        </If>
        <View style={{ paddingHorizontal: spacing.pageX, gap: 8 }}>
          <ActionButton
            title={tr('Share or save')}
            icon="share"
            disabled={!ready()}
            onPress={() => void share()}
          />
          <If when={platform.os === 'ios'}>
            <ActionButton
              variant="secondary"
              title={tr('Copy image')}
              icon="copy"
              disabled={!ready()}
              onPress={() => void copy()}
            />
          </If>
        </View>
      </View>
    </SheetDialog>
  );
}
