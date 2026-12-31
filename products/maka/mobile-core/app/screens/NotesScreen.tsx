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
  platform,
  cleanup,
  effect,
  Image,
  List,
  reduceMotion,
  resource,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  token,
  View,
  type Signal,
} from 'nsh';
import { Dialog, NavPage, TextView } from 'nsh/base';
import { formatCompactTime } from '../../../../../plugins/shared/makaServer';
import { Markdown } from '../CodeBlockModal';
import { tr } from '../locale';
import { activeHostInfo, hostById } from '../state/hostPool';
import {
  noteDocument,
  noteImage,
  noteTitle,
  queryNotes,
  type NotesConnection,
  type NotesTarget,
} from '../state/notes';
import { spacing, type } from '../theme/tokens';
import { ActionButton, Button, EmptyState, GroupRow, Icon, ScreenHeader, SearchField } from '../ui';
import { ListSkeleton } from '../ui/Skeleton';

import { ComputerTitle, OfflineComputer } from './settings/ComputerContext';

export function NotesScreen(props: {
  target: NotesTarget;
  backLabel?: string;
  onBack: () => void;
  onOpen: (id: string) => void;
}) {
  const target = props.target;
  const connected = () => {
    const host = activeHostInfo(target.rootId);
    return host?.endpoints.includes('notes') ? [host.generation] : [];
  };
  const search = signal('');
  const request = signal({ query: '', offset: 0 });
  let timer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(timer));
  const change = (value: string) => {
    search.set(value);
    clearTimeout(timer);
    const query = value.trim();
    timer = setTimeout(() => request.set({ query, offset: 0 }), query ? 300 : 0);
  };
  const back = () =>
    props.backLabel?.trim() || (target.noteId ? tr('Notes') : hostById(target.rootId)?.hostName);
  return (
    <NavPage
      title={tr('Notes')}
      headerBackTitle={tr('Notes')}
      headerTitle={<ComputerTitle rootId={target.rootId} title={tr('Notes')} />}
      hidesBottomBarWhenPushed
      header={<ScreenHeader title={tr('Notes')} backLabel={back()} onBack={props.onBack} />}
      style={{ flex: 1 }}
    >
      <View style={{ flex: 1, paddingTop: 12, backgroundColor: token('grouped-bg') }}>
        <If when={!activeHostInfo(target.rootId)}>
          <OfflineComputer rootId={target.rootId} />
        </If>
        <If when={activeHostInfo(target.rootId) && !connected().length}>
          <EmptyState icon="file" title={tr('Connection is unavailable')} />
        </If>
        <Each of={connected()} key={(generation) => generation}>
          {(generation) =>
            target.noteId ? (
              <NoteReader
                target={{ rootId: target.rootId, generation: generation() }}
                id={target.noteId}
              />
            ) : (
              <NotesList
                target={{ rootId: target.rootId, generation: generation() }}
                search={search}
                request={request}
                onChange={change}
                onOpen={props.onOpen}
              />
            )
          }
        </Each>
      </View>
    </NavPage>
  );
}

const pageSize = 40;

function NotesList(props: {
  target: NotesConnection;
  search: Signal<string>;
  request: Signal<{ query: string; offset: number }>;
  onOpen: (id: string) => void;
  onChange: (value: string) => void;
}) {
  const insets = safeAreaInsets();
  const { search, request } = props;
  const page = resource(request, async (input) => {
    const result = await queryNotes(props.target, 'search', { ...input, limit: pageSize });
    return {
      notes: result.notes.map(({ id, title, updatedAt }) => ({
        id,
        title: noteTitle(title),
        updatedAt,
      })),
      more: result.truncated,
    };
  });
  const status = () => (request().query === search().trim() ? page.state() : 'pending');
  const move = (delta: number) =>
    request.update(({ query, offset }) => ({ query, offset: offset + delta }));

  return (
    <View style={{ flex: 1, paddingBottom: insets().bottom }}>
      <SearchField value={search()} placeholder={tr('Search notes')} onChange={props.onChange} />
      <If when={status() === 'pending' || status() === 'refreshing'}>
        <ListSkeleton />
      </If>
      <If when={status() === 'errored'}>
        <EmptyState
          icon="file"
          title={tr('Could not load notes.')}
          actionTitle={tr('Retry')}
          onAction={page.refetch}
        />
      </If>
      <If when={status() === 'ready' ? page() : null}>
        {(result) => (
          <View style={{ flex: 1 }}>
            <If
              when={result().notes.length > 0}
              else={
                <EmptyState
                  icon="file"
                  title={request().query ? tr('No matching notes') : tr('No notes')}
                  actionTitle={request().query ? tr('Clear search') : tr('Refresh')}
                  onAction={() => (request().query ? props.onChange('') : page.refetch())}
                />
              }
            >
              <List
                each={result().notes}
                keyExtractor={(note) => note.id}
                estimatedItemSize={62}
                keyboardDismissMode="interactive"
                keyboardShouldPersistTaps="handled"
                style={{ flex: 1 }}
              >
                {(note) => (
                  <GroupRow
                    title={note().title}
                    subtitle={formatCompactTime(note().updatedAt)}
                    chevron
                    divider
                    onPress={() => props.onOpen(note().id)}
                  />
                )}
              </List>
            </If>
            <If when={request().offset > 0 || result().more}>
              <View
                style={{
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  gap: 8,
                  paddingHorizontal: spacing.pageX,
                }}
              >
                <View style={{ flexGrow: 1, minWidth: 0 }}>
                  <ActionButton
                    variant="quiet"
                    title={tr('Previous page')}
                    disabled={!request().offset}
                    onPress={() => move(-pageSize)}
                  />
                </View>
                <View style={{ flexGrow: 1, minWidth: 0 }}>
                  <ActionButton
                    variant="quiet"
                    title={tr('Next page')}
                    disabled={!result().more}
                    onPress={() => move(pageSize)}
                  />
                </View>
              </View>
            </If>
          </View>
        )}
      </If>
    </View>
  );
}

type Picture = { id: string; name: string };

function NoteReader(props: { target: NotesConnection; id: string }) {
  const insets = safeAreaInsets();
  const picture = signal<Picture | null>(null);
  const note = resource(async ({ signal }) => {
    const { note } = await queryNotes(props.target, 'read', { id: props.id });
    if (!note || signal.aborted) return null;
    if (note.id !== props.id) throw new Error('Unexpected note');
    const document = noteDocument(note.content);
    const first = document?.blocks[0];
    const title = noteTitle(note.title);
    const hasTitle =
      first &&
      (first.type === 'heading' || first.type === 'paragraph') &&
      TextView.plainText({ blocks: [first] }) === title;
    return { title: hasTitle ? null : title, document };
  });

  return (
    <Scroll
      style={{ flex: 1 }}
      contentStyle={{
        paddingHorizontal: spacing.pageX,
        paddingBottom: insets().bottom + spacing.sectionGap,
      }}
    >
      <If when={note.loading()}>
        <ListSkeleton />
      </If>
      <If when={note.state() === 'errored'}>
        <EmptyState
          icon="file"
          title={tr('Could not load notes.')}
          actionTitle={tr('Retry')}
          onAction={note.refetch}
        />
      </If>
      <If when={note.state() === 'ready' && !note()}>
        <EmptyState icon="file" title={tr('Note not found')} />
      </If>
      <If when={note()}>
        {(entry) => (
          <View style={{ gap: 16 }}>
            <If when={entry().title}>
              <Text style={{ ...type.title2, color: token('foreground') }}>{entry().title}</Text>
            </If>
            <If
              when={entry().document?.blocks.length}
              else={
                <Text style={{ ...type.body, color: token('muted-foreground') }}>
                  {entry().document
                    ? tr('Empty note')
                    : platform.os === 'android'
                      ? tr('This note is too large to display on this device.')
                      : tr('This note is too large to display on iPhone.')}
                </Text>
              }
            >
              <Markdown
                document={entry().document}
                selectable
                styles={{
                  root: { color: token('foreground') },
                  paragraph: { ...type.body, lineHeight: 24 },
                }}
                renderImage={(image, context) => {
                  const id = /^note-asset:\/\/([a-f0-9]{64}\.(?:png|jpe?g|gif|webp|avif))$/i
                    .exec(image.src)?.[1]
                    .toLowerCase();
                  if (!id)
                    return (
                      <Text style={{ ...type.body, color: token('muted-foreground') }}>
                        {tr('Image not loaded')}
                      </Text>
                    );
                  const name = image.alt || tr('Attachment preview');
                  if (context.flow === 'inline')
                    return (
                      <Button
                        accessibilityLabel={tr('Preview {name}', { name })}
                        onPress={() => picture.set({ id, name })}
                        style={{
                          width: 44,
                          height: 24,
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Icon name="photo" size={18} color={token('primary')} />
                      </Button>
                    );
                  return (
                    <ActionButton
                      variant="secondary"
                      title={image.alt ? tr('Preview {name}', { name }) : name}
                      onPress={() => picture.set({ id, name })}
                    />
                  );
                }}
              />
            </If>
          </View>
        )}
      </If>
      <If when={picture()}>
        {(item) => (
          <NotePicture target={props.target} item={item()} close={() => picture.set(null)} />
        )}
      </If>
    </Scroll>
  );
}

function NotePicture(props: { target: NotesConnection; item: Picture; close: () => void }) {
  const image = resource(({ signal }) => noteImage(props.target, props.item.id, signal));
  const url = signal<string | null>(null);
  effect(() => {
    const result = image();
    if (image.state() !== 'ready' || !result || result.kind !== 'image') return;
    const src = URL.createObjectURL(result.blob);
    url.set(src);
    cleanup(() => URL.revokeObjectURL(src));
  });
  const size = signal({ width: 0, height: 0 });
  return (
    <Dialog
      presentation="fullScreen"
      animation={reduceMotion() ? 'none' : 'fade'}
      accessibilityLabel={props.item.name}
      onOpenChange={({ open }) => {
        if (!open) props.close();
      }}
      style={{ flex: 1, backgroundColor: token('background') }}
    >
      <View
        style={{
          flex: 1,
          paddingTop: 'env(safe-area-inset-top)',
          paddingBottom: 'env(safe-area-inset-bottom)',
          paddingLeft: 'env(safe-area-inset-left)',
          paddingRight: 'env(safe-area-inset-right)',
        }}
      >
        <View style={{ alignItems: 'flex-end', paddingHorizontal: spacing.pageX }}>
          <ActionButton title={tr('Close')} variant="quiet" onPress={props.close} />
        </View>
        <View style={{ flex: 1 }} onLayout={({ bounds }) => size.set(bounds.size)}>
          <If when={image.loading()}>
            <ListSkeleton />
          </If>
          <If when={!image.loading() && !url()}>
            <EmptyState
              icon="file"
              title={
                image()?.kind === 'tooLarge'
                  ? platform.os === 'android'
                    ? tr('This image is too large to display on this device.')
                    : tr('This image is too large to display on iPhone.')
                  : tr('Could not load attachment')
              }
              actionTitle={image()?.kind === 'tooLarge' ? undefined : tr('Retry')}
              onAction={image()?.kind === 'tooLarge' ? undefined : image.refetch}
            />
          </If>
          <If when={size().width && size().height ? url() : null}>
            {(src) => (
              <Scroll
                minimumZoomScale={1}
                maximumZoomScale={4}
                centerContent
                bounces={false}
                scrollbar={false}
                style={{ flex: 1 }}
              >
                <Image
                  testID="note-image-preview"
                  src={src()}
                  accessibilityLabel={props.item.name}
                  style={{ width: size().width, height: size().height, objectFit: 'contain' }}
                  onError={() => url.set(null)}
                />
              </Scroll>
            )}
          </If>
        </View>
      </View>
    </Dialog>
  );
}
