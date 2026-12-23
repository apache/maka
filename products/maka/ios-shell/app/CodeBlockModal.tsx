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

import {
  announce,
  cleanup,
  Clipboard,
  Keyboard,
  platform,
  reduceMotion,
  signal,
  Text,
  token,
  View,
} from 'nsh';
import {
  ContextMenu,
  Dialog,
  Editor,
  TextView,
  type TextViewCodeActionEvent,
  type TextViewProps,
} from 'nsh/base';
import { Share } from 'nsh-extra';
import { codeBlockReader } from './codeBlockReader';
import { tr } from './locale';
import { chatLinkTarget, showToast } from './state/hostPool';
import { hapticImpact, hapticSelection } from './state/preferences';
import { motion, spacing, type } from './theme/tokens';
import { Button, glassSurfaceStyle, Icon } from './ui';

type Reader = ReturnType<typeof codeBlockReader>;
const reading = signal<(Reader & { zoomSource?: string }) | null>(null);
export const codeBlockOpen = () => reading() !== null;
const copying = signal(false);

type CopyResult = 'Copied' | 'Copy failed';

async function copyText(text: string): Promise<CopyResult | undefined> {
  if (!text || copying()) return;
  copying.set(true);
  try {
    await Clipboard.writeText(text);
  } catch (cause) {
    console.warn('Could not copy text', cause);
    return 'Copy failed';
  } finally {
    copying.set(false);
  }
  hapticImpact('light');
  return 'Copied';
}

function codeAction({ id, code, zoomSource }: TextViewCodeActionEvent) {
  if (codeBlockOpen()) return;
  if (id === 'expand') {
    Keyboard.dismiss();
    hapticSelection();
    reading.set({ ...codeBlockReader(code), zoomSource: zoomSource ?? undefined });
  } else if (id === 'copyCode') {
    void copyText(code.code).then((result) => {
      if (result) showToast(tr(result));
    });
  }
}

export function ChatMarkdown(props: TextViewProps & { onShareFile?: (path: string) => void }) {
  const open = { id: 'open', label: tr('Open link'), icon: 'arrow.up.forward.square' };
  const menu = {
    openTextLink: true,
    title: open.label,
    items: [open],
    webLinkItems: [
      open,
      { id: 'copy', label: tr('Copy link'), icon: 'doc.on.doc' },
      { id: 'share', label: tr('Share link…'), icon: 'square.and.arrow.up' },
    ],
    relativeLinkItems: props.onShareFile
      ? [
          { id: 'open', label: tr('Open file'), icon: 'doc' },
          { id: 'copy', label: tr('Copy path'), icon: 'doc.on.doc' },
          { id: 'share', label: tr('Share or save'), icon: 'square.and.arrow.up' },
        ]
      : [],
    async onLinkSelect({ id, url }: { id: string; url: string }) {
      const target = chatLinkTarget(url);
      if (target === 'ignored') return;
      if (target === 'invalid') return showToast(tr('Invalid file'));
      if (target === 'external' ? !/^https?:/i.test(url) : !props.onShareFile) return;
      if (id === 'copy') {
        const result = await copyText(target === 'external' ? url : target.path);
        if (result) showToast(tr(result));
      } else if (id === 'share') {
        if (target !== 'external') return props.onShareFile?.(target.path);
        try {
          await Share.show({ url });
        } catch (cause) {
          console.warn('Could not share link', cause);
          showToast(tr('Could not share link.'));
        }
      }
    },
  };
  return <ContextMenu {...menu} trigger={<Markdown {...props} />} />;
}

export function Markdown(props: TextViewProps) {
  // NSH fixes the action button at 24pt and skips the renderer for its built-in "copy".
  return (
    <TextView
      {...props}
      codeBlockZoom={
        platform.os === 'ios' && Number.parseInt(platform.version, 10) >= 18 && !reduceMotion()
      }
      classes={{ codeBlockHeader: 'px-3 py-3 text-foreground' }}
      codeBlockActions={
        props.codeBlockActions ?? [
          { id: 'expand', label: tr('Expand code block') },
          { id: 'copyCode', label: tr('Copy code block') },
        ]
      }
      onCodeBlockAction={codeAction}
      renderCodeBlockAction={({ id }) => (
        <View
          hitSlop={{ top: 10, bottom: 10 }}
          style={{ width: 44, height: 24, alignItems: 'center', justifyContent: 'center' }}
        >
          <Icon name={id === 'expand' ? 'expand' : 'copy'} size={17} color={token('foreground')} />
        </View>
      )}
    />
  );
}

export const closeCodeBlock = () => reading.set(null);

export function CodeBlockModal() {
  cleanup(closeCodeBlock);
  return (
    <If when={reading()}>
      {(block) => (
        <Dialog
          presentation="fullScreen"
          ios={{ zoomTransition: reduceMotion() ? undefined : block().zoomSource }}
          closeOnEscape
          closeOnSwipe={false}
          animation={reduceMotion() ? 'none' : 'fade'}
          accessibilityLabel={tr('Code block')}
          onOpenChange={({ open }) => {
            if (!open) closeCodeBlock();
          }}
          style={{ flex: 1, backgroundColor: token('surface') }}
        >
          <ReaderBody block={block()} />
        </Dialog>
      )}
    </If>
  );
}

function ReaderBody(props: { block: Reader }) {
  const wrap = signal(false);
  const numbers = signal(props.block.lineCount > 0);
  const feedback = signal<CopyResult | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;
  cleanup(() => {
    disposed = true;
    clearTimeout(timer);
  });

  const copy = async () => {
    const result = await copyText(props.block.code);
    if (disposed || !result) return;
    feedback.set(result);
    announce(tr(result));
    clearTimeout(timer);
    timer = setTimeout(() => feedback.set(null), 2000);
  };

  const language = () => props.block.language ?? tr('Plain text');
  const copyLabel = () => tr(feedback() ?? 'Copy');
  const controls = {
    flexDirection: 'row',
    alignItems: 'center',
    paddingHorizontal: spacing.pageX,
    gap: 12,
  } as const;
  const button = {
    alignItems: 'center',
    justifyContent: 'center',
    minHeight: spacing.rowMinHeight,
    minWidth: spacing.rowMinHeight,
  } as const;
  return (
    <View
      style={{
        flex: 1,
        paddingTop: 'calc(env(safe-area-inset-top) + 8px)',
        paddingBottom: 'calc(env(safe-area-inset-bottom) + 8px)',
        paddingLeft: 'env(safe-area-inset-left)',
        paddingRight: 'env(safe-area-inset-right)',
        gap: 12,
      }}
    >
      <View style={controls}>
        <View
          style={{
            ...glassSurfaceStyle(spacing.panelRadius),
            flexShrink: 1,
            minWidth: 0,
            minHeight: spacing.rowMinHeight,
            paddingHorizontal: 16,
            paddingVertical: 6,
            justifyContent: 'center',
          }}
        >
          <Text style={{ ...type.headline, color: token('glass-foreground'), numberOfLines: 1 }}>
            {language()}
          </Text>
          <Text style={{ ...type.footnote, color: token('glass-muted'), numberOfLines: 1 }}>
            {tr('{count, plural, one {# line} other {# lines}}', { count: props.block.lineCount })}
          </Text>
        </View>
        <View style={{ flex: 1 }} />
        <Button
          accessibilityLabel={tr('Done')}
          onPress={closeCodeBlock}
          activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
          style={{ ...button, ...glassSurfaceStyle(22, { interactive: true }) }}
        >
          <Icon name="check" color={token('glass-foreground')} />
        </Button>
      </View>
      <Editor
        readOnly
        accessibilityLabel={language()}
        defaultValue={props.block.code}
        language={props.block.language}
        highlighting={false}
        lineNumbers={numbers()}
        softWrap={wrap()}
        folding={false}
        activeLine={false}
        indentGuides={false}
        scrollBeyondLastLine={false}
        fontSize={type.subheadline.fontSize}
        lineHeight={type.body.lineHeight}
        style={{ flex: 1, backgroundColor: token('surface') }}
        styles={{
          content: { paddingHorizontal: spacing.pageX, color: token('foreground') },
          gutter: { paddingLeft: spacing.pageX },
          lineNumber: { color: token('glass-muted') },
          activeLineNumber: { color: token('glass-muted') },
        }}
      />
      <View style={controls}>
        <View
          style={{ ...glassSurfaceStyle(spacing.panelRadius), flexDirection: 'row', padding: 3 }}
        >
          <Button
            accessibilityLabel={wrap() ? tr('Scroll horizontally') : tr('Wrap lines')}
            activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
            onPress={() => {
              hapticSelection();
              wrap.update((value) => !value);
            }}
            style={{ ...button, borderRadius: 22 }}
          >
            <Icon name={wrap() ? 'horizontal' : 'wrap'} color={token('glass-foreground')} />
          </Button>
          <Button
            accessibilityLabel={tr('Line numbers')}
            selected={numbers()}
            disabled={!props.block.code}
            activeStyle={{
              backgroundColor: token(numbers() ? 'glass-primary-pressed-bg' : 'glass-pressed-bg'),
            }}
            onPress={() => {
              hapticSelection();
              numbers.update((value) => !value);
            }}
            style={{
              ...button,
              borderRadius: 22,
              backgroundColor: numbers() ? token('glass-accent') : 'transparent',
            }}
          >
            <Icon
              name="lineNumbers"
              color={token(numbers() ? 'glass-primary-fg' : 'glass-foreground')}
            />
          </Button>
        </View>
        <View style={{ flex: 1 }} />
        <Button
          accessibilityLabel={feedback() ? tr(feedback()!) : tr('Copy code block')}
          disabled={!props.block.code || copying()}
          activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
          onPress={copy}
          style={{
            ...button,
            ...glassSurfaceStyle(spacing.panelRadius, { interactive: true }),
            flexDirection: 'row',
            flexShrink: 1,
            paddingHorizontal: 16,
            paddingVertical: 8,
            gap: 8,
          }}
        >
          <View
            accessibilityElementsHidden
            style={{
              width: 20,
              height: 20,
              position: 'relative',
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <View
              class={`transition-[opacity,transform] duration-${motion.swapIcon} ease-in-out motion-reduce:transition-none`}
              style={{
                position: 'absolute',
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                alignItems: 'center',
                justifyContent: 'center',
                opacity: feedback() === 'Copied' ? 0 : 1,
                scale: feedback() === 'Copied' && !reduceMotion() ? 0.25 : 1,
              }}
            >
              <Icon name="copy" color={token('glass-foreground')} />
            </View>
            <View
              class={`transition-[opacity,transform] duration-${motion.swapIcon} ease-in-out motion-reduce:transition-none`}
              style={{
                position: 'absolute',
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                alignItems: 'center',
                justifyContent: 'center',
                opacity: feedback() === 'Copied' ? 1 : 0,
                scale: feedback() === 'Copied' || reduceMotion() ? 1 : 0.25,
              }}
            >
              <Icon name="check" color={token('glass-foreground')} />
            </View>
          </View>
          <Text
            style={{
              ...type.bodyMedium,
              color: token('glass-foreground'),
              flexShrink: 1,
              numberOfLines: 1,
            }}
          >
            {copyLabel()}
          </Text>
        </Button>
      </View>
    </View>
  );
}
