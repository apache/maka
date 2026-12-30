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

import { cleanup, keymap, signal, Text, View } from 'nsh';
import { InlineCallout } from '../../../../products/maka/workbench/app/Feedback';
import type { Host, Output } from '../../../../products/maka/workbench/app/host';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import { WorkbenchInput as Input } from '../../../../products/maka/workbench/app/WorkbenchInput';
import {
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  controlDisabledStyle,
  fontSizes,
  fontWeights,
  IconButton,
  lineWidth,
  radius,
  secondaryTextStyle,
  stateLayer,
} from '../../../../products/maka/workbench/app/ui';
import {
  buildCapturedNotePayload,
  DEFAULT_CAPTURE_FOLDER,
  MAX_NOTE_TITLE_LENGTH,
  suggestedCaptureFolders,
} from '../notes';

type NoteDocument = NonNullable<Output<'notes', 'read'>['note']>;

export interface QuickNoteCapturePanelProps {
  readonly host: Host;
  readonly initialTitle?: string;
  readonly folders: () => readonly string[];
  readonly back: () => void;
  readonly close: () => void;
  readonly openStageUri: (uri: string) => Promise<boolean>;
  readonly onSaved?: () => void;
}

export function QuickNoteCapturePanel(props: QuickNoteCapturePanelProps) {
  const title = signal(props.initialTitle?.trim() ?? '');
  const body = signal('');
  const folder = signal(DEFAULT_CAPTURE_FOLDER);
  const tags = signal('');
  const saving = signal(false);
  const errorMessage = signal<string | null>(null);

  const canSave = () => title().trim().length > 0 && !saving();

  const submit = async (openAfter: boolean) => {
    if (saving()) return;
    const payload = buildCapturedNotePayload({
      title: title(),
      body: body(),
      folder: folder(),
      tags: tags(),
    });
    if (!payload.ok) {
      if (payload.error === 'empty-title') {
        errorMessage.set(tr('Enter a note title.'));
      } else if (payload.error === 'title-too-long') {
        errorMessage.set(tr('Note title is too long.'));
      } else {
        errorMessage.set(tr('Invalid folder path.'));
      }
      return;
    }
    errorMessage.set(null);
    saving.set(true);
    try {
      const attempt = await props.host.mutation('notes', 'create', {
        id: payload.id,
        title: payload.title,
        content: payload.content,
      });
      const out = settingsValue(attempt.reply) as { note?: NoteDocument } | undefined;
      const created = out?.note;
      if (!created) throw new Error(tr('Could not create note'));
      props.onSaved?.();
      if (openAfter) {
        const opened = await props.openStageUri(created.uri);
        if (!opened) props.close();
      } else {
        props.close();
      }
    } catch (reason) {
      errorMessage.set(reason instanceof Error ? reason.message : tr('Could not create note'));
    } finally {
      saving.set(false);
    }
  };

  cleanup(
    keymap.bind(
      'escape',
      () => {
        if (!saving()) props.back();
      },
      { when: 'always' },
    ),
  );
  cleanup(
    keymap.bind(
      'mod+enter',
      () => {
        if (canSave()) void submit(true);
      },
      { when: 'always' },
    ),
  );

  const suggestedFolders = () => suggestedCaptureFolders(props.folders(), 4);

  const fieldLabelStyle = {
    ...captionTextStyle,
    color: C.muted,
    fontWeight: fontWeights.medium,
  };

  const fieldBoxStyle = {
    backgroundColor: C.panel,
    borderWidth: lineWidth(),
    borderColor: C.lineSoft,
    borderRadius: radius(8),
    paddingHorizontal: 10,
    color: C.text,
  };

  return (
    <View
      testID="quick-note-capture-panel"
      style={{
        width: '100%',
        flexDirection: 'column',
        backgroundColor: C.sheet,
      }}
    >
      {/* Header */}
      <View
        style={{
          height: 44,
          paddingHorizontal: 12,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          borderBottomWidth: lineWidth(),
          borderColor: C.lineSoft,
        }}
      >
        <IconButton
          compact
          icon="back"
          label={tr('Back')}
          onPress={() => {
            if (!saving()) props.back();
          }}
        />
        <Icon name="note" size={15} color={C.accentText} />
        <Text
          style={{
            ...secondaryTextStyle,
            fontWeight: fontWeights.semibold,
            color: C.text,
            flex: 1,
          }}
        >
          {tr('Quick capture')}
        </Text>
        <Text style={{ ...captionTextStyle, color: C.muted }}>{keymap.label('mod+enter')}</Text>
      </View>

      {/* Form body */}
      <View style={{ padding: 14, gap: 10 }}>
        <View style={{ gap: 4 }}>
          <Text style={fieldLabelStyle}>{tr('Title')}</Text>
          <Input
            testID="quick-capture-title"
            value={title()}
            onChange={({ value }) => {
              title.set(value.slice(0, MAX_NOTE_TITLE_LENGTH));
              if (errorMessage()) errorMessage.set(null);
            }}
            placeholder={tr('Note title')}
            autoFocus
            style={{
              ...fieldBoxStyle,
              ...bodyTextStyle,
              height: 34,
              paddingVertical: 6,
            }}
          />
        </View>

        <View style={{ gap: 4 }}>
          <Text style={fieldLabelStyle}>{tr('Content')}</Text>
          <Input
            testID="quick-capture-body"
            value={body()}
            onChange={({ value }) => body.set(value)}
            placeholder={tr('Write note content in Markdown…')}
            multiline
            style={{
              ...fieldBoxStyle,
              ...secondaryTextStyle,
              height: 132,
              paddingVertical: 8,
            }}
          />
        </View>

        <View style={{ flexDirection: 'row', gap: 10 }}>
          <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
            <Text style={fieldLabelStyle}>{tr('Folder')}</Text>
            <Input
              testID="quick-capture-folder"
              value={folder()}
              onChange={({ value }) => {
                folder.set(value);
                if (errorMessage()) errorMessage.set(null);
              }}
              placeholder={tr('Default: inbox (e.g. projects/wiki)')}
              style={{
                ...fieldBoxStyle,
                ...captionTextStyle,
                height: 30,
                paddingVertical: 5,
              }}
            />
          </View>

          <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
            <Text style={fieldLabelStyle}>{tr('Tags')}</Text>
            <Input
              testID="quick-capture-tags"
              value={tags()}
              onChange={({ value }) => tags.set(value)}
              placeholder={tr('Optional tags (comma-separated)')}
              style={{
                ...fieldBoxStyle,
                ...captionTextStyle,
                height: 30,
                paddingVertical: 5,
              }}
            />
          </View>
        </View>

        <If when={suggestedFolders().length > 1}>
          <View style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 6 }}>
            <Text style={{ fontSize: fontSizes.small, color: C.muted }}>{tr('Folders')}:</Text>
            <Each of={suggestedFolders()} key={(item) => item}>
              {(item) => {
                const selected = () => {
                  const current =
                    folder()
                      .trim()
                      .replace(/^\/+|\/+$/g, '') || DEFAULT_CAPTURE_FOLDER;
                  return current === item();
                };
                return (
                  <Button
                    accessibilityLabel={item()}
                    onPress={() => {
                      folder.set(selected() ? DEFAULT_CAPTURE_FOLDER : item());
                      if (errorMessage()) errorMessage.set(null);
                    }}
                    style={{
                      height: 22,
                      paddingHorizontal: 7,
                      borderRadius: radius(6),
                      backgroundColor: selected() ? stateLayer('selected') : C.card,
                      borderWidth: lineWidth(),
                      borderColor: selected() ? C.accentText : C.lineSoft,
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text
                      style={{
                        fontSize: fontSizes.small,
                        color: selected() ? C.accentText : C.secondary,
                      }}
                    >
                      {item()}
                    </Text>
                  </Button>
                );
              }}
            </Each>
          </View>
        </If>

        <If when={errorMessage() !== null}>
          <InlineCallout
            tone="danger"
            message={errorMessage()!}
            onDismiss={() => errorMessage.set(null)}
          />
        </If>
      </View>

      {/* Footer actions */}
      <View
        style={{
          height: 46,
          paddingHorizontal: 14,
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-end',
          gap: 8,
          borderTopWidth: lineWidth(),
          borderColor: C.lineSoft,
          backgroundColor: C.chrome,
        }}
      >
        <Button
          testID="quick-capture-save"
          accessibilityLabel={tr('Save')}
          disabled={!canSave()}
          onPress={() => void submit(false)}
          style={[
            {
              height: 30,
              paddingHorizontal: 12,
              borderRadius: radius(7),
              backgroundColor: C.card,
              borderWidth: lineWidth(),
              borderColor: C.line,
              alignItems: 'center',
              justifyContent: 'center',
            },
            !canSave() ? controlDisabledStyle : undefined,
          ]}
        >
          <Text
            style={{
              ...captionTextStyle,
              color: C.text,
              fontWeight: fontWeights.medium,
            }}
          >
            {tr('Save')}
          </Text>
        </Button>

        <Button
          testID="quick-capture-save-open"
          accessibilityLabel={tr('Save and open')}
          disabled={!canSave()}
          onPress={() => void submit(true)}
          style={[
            {
              height: 30,
              paddingHorizontal: 14,
              borderRadius: radius(7),
              backgroundColor: C.accent,
              alignItems: 'center',
              justifyContent: 'center',
            },
            !canSave() ? controlDisabledStyle : undefined,
          ]}
        >
          <Text
            style={{
              ...captionTextStyle,
              color: C.onAccent,
              fontWeight: fontWeights.semibold,
            }}
          >
            {tr('Save and open')}
          </Text>
        </Button>
      </View>
    </View>
  );
}
