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

import type { JSX } from 'nsh';
import {
  Clipboard,
  cleanup,
  inputAction,
  openUrl,
  platform,
  Scroll,
  signal,
  Text,
  View,
} from 'nsh';
import { TextView } from 'nsh/base';
import { codeBlockStyles } from '../codeBlockLook';
import type { Output } from '../host';
import { InlineCallout } from '../Feedback';
import { Icon } from '../Icon';
import { handleTextViewLinkContextMenuSelect, textViewLinkContextMenu } from '../LinkContextMenu';
import { tr } from '../locale';
import { formatCount } from '../numberFormat';
import { errorText, renderText } from '../text';
import { toast } from '../toastStore';
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  controlFocusStyle,
  controlStyle,
  fontSizes,
  fontWeights,
  isDark,
  lineWidth,
  radius,
  readingTextStyle,
  textTooltip,
} from '../ui';

export type DocxFileView = {
  kind: 'docx';
  version: string;
  bytes: number;
  markdown: string;
  title?: string;
  author?: string;
  paragraphCount: number;
  wordCount: number;
  truncated: boolean;
};

export type DocxPreviewOutput = Output<'agent', 'readDocxPreview'>;
export type DocxInvalidReason = Extract<DocxPreviewOutput, { kind: 'invalid' }>['reason'];

export type DocxErrorView =
  | { kind: 'docx_error'; errorKind: 'encrypted'; bytes: number }
  | {
      kind: 'docx_error';
      errorKind: 'invalid';
      bytes: number;
      reason: DocxInvalidReason;
    };

export function isDocxFileName(name: string): boolean {
  return /\.docx$/i.test(name.trim());
}

export function isSafeDocxLinkUrl(url: string): boolean {
  const trimmed = url.trim();
  return /^(?:https?:\/\/|mailto:)/i.test(trimmed);
}

const tableRule = (top: number) => ({
  paddingHorizontal: 16,
  borderTopWidth: top,
  borderRightWidth: 0,
  borderBottomWidth: 0,
  borderColor: isDark() ? C.line : C.raised,
});

function hasMatchingLeadingHeading(markdown: string, title: string): boolean {
  const firstLine = markdown.trimStart().split(/\r?\n/, 1)[0]?.trim() ?? '';
  if (!firstLine.startsWith('#')) return false;
  const headingText = firstLine.replace(/^#+\s*/, '').trim();
  return headingText.toLowerCase() === title.trim().toLowerCase();
}

export function DocxDocumentView(props: {
  view(): DocxFileView;
  onRefresh?: () => void;
  openInDefaultApp?: () => Promise<void>;
  statusBanner?: JSX.Element;
  externalPathLabel?: JSX.Element;
  askButton?: JSX.Element;
  revealButton?: JSX.Element;
  openExternalButton?: JSX.Element;
}) {
  const copying = signal(false);
  const copiedVersion = signal<string | null>(null);
  let mounted = true;
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => {
    mounted = false;
    clearTimeout(copiedTimer);
  });

  const copyDocument = inputAction(async () => {
    const doc = props.view();
    if (copying() || !doc.markdown) return;
    copying.set(true);
    try {
      await Clipboard.writeText(doc.markdown);
      if (mounted) {
        copiedVersion.set(doc.version);
        clearTimeout(copiedTimer);
        copiedTimer = setTimeout(() => {
          if (mounted) copiedVersion.set(null);
        }, 1800);
      }
    } catch (reason) {
      if (mounted) {
        toast.show({
          id: 'docx.copy',
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not copy to the clipboard.')),
        });
      }
    } finally {
      if (mounted) copying.set(false);
    }
  }, null);

  const openDefault = props.openInDefaultApp
    ? inputAction(async () => {
        try {
          await props.openInDefaultApp?.();
        } catch (reason) {
          toast.show({
            id: 'docx.open-default',
            tone: 'danger',
            message: renderText(errorText(reason, 'Could not open this item.')),
          });
        }
      }, null)
    : undefined;

  const metaLine = () => {
    const doc = props.view();
    const parts: string[] = [];
    if (doc.author) parts.push(doc.author);
    parts.push(tr('{words} words', { words: formatCount(doc.wordCount) }));
    parts.push(tr('{paragraphs} paragraphs', { paragraphs: formatCount(doc.paragraphCount) }));
    if (doc.truncated) parts.push(tr('Truncated'));
    return parts.join(' · ');
  };

  const metaTooltip = () => {
    const doc = props.view();
    const parts: string[] = [];
    if (doc.title) parts.push(doc.title);
    parts.push(metaLine());
    return parts.join(' — ');
  };

  const showDocumentTitle = () => {
    const doc = props.view();
    return Boolean(doc.title && !hasMatchingLeadingHeading(doc.markdown, doc.title));
  };

  const hasContent = () => props.view().markdown.trim().length > 0;
  const isCopied = () => copiedVersion() === props.view().version;

  return (
    <View style={{ flex: 1, minHeight: 0, gap: 6 }}>
      <View
        style={{
          gap: 4,
          paddingBottom: 4,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.line,
        }}
      >
        <If when={Boolean(props.externalPathLabel)}>
          <View style={{ flexDirection: 'row', alignItems: 'center', minWidth: 0 }}>
            {props.externalPathLabel}
          </View>
        </If>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          <Text
            tooltip={textTooltip(metaTooltip)}
            style={{
              ...captionTextStyle,
              color: C.muted,
              flex: 1,
              minWidth: 0,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {metaLine()}
          </Text>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            {props.askButton}
            <Button
              accessibilityLabel={isCopied() ? tr('Copied') : tr('Copy document text')}
              tooltip={textTooltip(() => (isCopied() ? tr('Copied') : tr('Copy document text')))}
              disabled={!hasContent() || copying()}
              onPress={copyDocument}
              style={{
                ...controlStyle(),
                minHeight: 28,
                paddingHorizontal: 7,
                alignItems: 'center',
                justifyContent: 'center',
              }}
              focusStyle={controlFocusStyle()}
            >
              <Icon name={isCopied() ? 'check' : 'copy'} size={14} color={C.secondary} />
            </Button>
            <If when={Boolean(props.onRefresh)}>
              <Button
                accessibilityLabel={tr('Refresh current file')}
                tooltip={textTooltip(() => tr('Refresh current file'))}
                onPress={() => props.onRefresh?.()}
                style={{
                  ...controlStyle(),
                  minHeight: 28,
                  paddingHorizontal: 7,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                focusStyle={controlFocusStyle()}
              >
                <Icon name="refresh" size={14} color={C.secondary} />
              </Button>
            </If>
            {props.revealButton}
            {props.openExternalButton}
          </View>
        </View>
      </View>

      {props.statusBanner}

      <If when={props.view().truncated}>
        <InlineCallout
          tone="warning"
          message={tr('This Word document was truncated for preview.')}
          action={
            openDefault
              ? {
                  label: tr('Open in default app'),
                  onPress: openDefault,
                }
              : undefined
          }
        />
      </If>

      <If
        when={hasContent()}
        else={
          <View
            style={{
              flex: 1,
              minHeight: 0,
              padding: 16,
              alignItems: 'center',
              justifyContent: 'center',
              gap: 10,
            }}
          >
            <Icon name="file" size={20} color={C.muted} />
            <Text style={{ ...bodyTextStyle, color: C.secondary, textAlign: 'center' }}>
              {tr('This Word document has no readable text.')}
            </Text>
          </View>
        }
      >
        <Scroll accessibilityLabel={tr('Word document preview')} style={{ flex: 1, minHeight: 0 }}>
          <View selectable style={{ paddingHorizontal: 14, paddingVertical: 12, gap: 10 }}>
            <If when={showDocumentTitle()}>
              <Text
                style={{
                  ...readingTextStyle(),
                  fontSize: fontSizes.heading,
                  fontWeight: fontWeights.semibold,
                  color: C.text,
                }}
              >
                {props.view().title}
              </Text>
            </If>
            <TextView
              markdown={props.view().markdown}
              contentStyle={{ rowGap: 10 }}
              options={{
                preserveLineBreaks: false,
                html: false,
                images: false,
                math: false,
                alerts: false,
              }}
              labels={{ table: tr('Markdown table'), copied: tr('Copied') }}
              contextMenu={textViewLinkContextMenu({ canOpen: true })}
              onContextMenuSelect={(event) =>
                handleTextViewLinkContextMenuSelect({
                  id: event.id,
                  url: event.url ?? undefined,
                })
              }
              onLinkPress={(event) => {
                if (!isSafeDocxLinkUrl(event.url)) return;
                void openUrl(event.url).catch((reason) => {
                  toast.show({
                    id: 'docx.link',
                    tone: 'danger',
                    message: renderText(errorText(reason, 'Could not open the link.')),
                  });
                });
              }}
              styles={{
                root: { ...readingTextStyle(), color: C.text },
                paragraph: readingTextStyle(),
                heading: {
                  ...readingTextStyle(),
                  fontSize: fontSizes.title,
                  fontWeight: fontWeights.semibold,
                  color: C.text,
                },
                heading1: { fontSize: fontSizes.heading },
                heading2: { fontSize: fontSizes.title },
                heading3: { fontSize: fontSizes.subtitle },
                heading4: { fontSize: fontSizes.body },
                heading5: { fontSize: fontSizes.body },
                heading6: { fontSize: fontSizes.body },
                blockquote: { borderLeftColor: C.line, color: C.secondary },
                link: { color: C.accentText },
                code: { color: C.text, backgroundColor: C.card, borderRadius: radius(4) },
                ...codeBlockStyles(C.text, 12),
                ...(platform.idiom === 'terminal'
                  ? {}
                  : {
                      tableGrid: {
                        borderWidth: lineWidth(),
                        borderColor: C.line,
                        borderRadius: radius(10),
                      },
                    }),
                tableCell: {
                  ...readingTextStyle(),
                  ...(platform.idiom === 'terminal' ? {} : tableRule(1)),
                  color: C.text,
                },
                tableHeaderCell: {
                  ...readingTextStyle(),
                  ...(platform.idiom === 'terminal' ? {} : tableRule(0)),
                  color: C.text,
                  fontWeight: fontWeights.semibold,
                },
                tableHead: {
                  backgroundColor: C.card,
                  ...(platform.idiom === 'terminal'
                    ? {}
                    : {
                        borderTopLeftRadius: radius(9),
                        borderTopRightRadius: radius(9),
                      }),
                },
                rule: { backgroundColor: C.line },
              }}
            />
          </View>
        </Scroll>
      </If>
    </View>
  );
}
