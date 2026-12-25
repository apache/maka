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
  cleanup,
  effect,
  inputAction,
  keymap,
  List,
  signal,
  Text,
  windowSize,
  type ListRef,
} from 'nsh';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog, useModalOpen } from './ModalDialog';
import type { CatalogModelReference } from '../../../../packages/plugin-sdk/src/generated/runtime';
import type { ModelAction, ModelSettingsOwner } from './settings';
import type { ServiceMethods } from '../../../../packages/plugin-sdk/src/index.js';
import { tr } from './locale';
import { errorText, renderText } from './text';
import { SettingsButton, SettingsRow, SettingsSearch } from './SettingsPage';
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  controlDisabledStyle,
  quietActiveStyle,
  radius,
  stateLayer,
} from './ui';

type CatalogModel = ServiceMethods['settings']['catalogModels']['output']['models'][number];

export function CatalogModelAssociation(props: {
  settings: ModelSettingsOwner;
  disabled: boolean;
}) {
  const owner = props.settings;
  const opened = signal<ModelAction | null>(null);
  const reference = () => owner.model()?.catalogModel;
  return (
    <>
      <SettingsRow
        label={tr('Catalog model')}
        description={
          reference()
            ? `${reference()!.provider} / ${reference()!.modelId}`
            : tr('Automatic matching')
        }
        status={
          owner.model()?.defaults?.catalogMatched === false
            ? reference()
              ? tr('Associated catalog model is unavailable.')
              : tr('No catalog model matched.')
            : undefined
        }
        trailing={
          <>
            <If when={reference()}>
              <SettingsButton
                label={tr('Automatic matching')}
                accessibilityLabel={tr('Clear catalog association')}
                tone="quiet"
                disabled={props.disabled}
                onPress={() =>
                  owner.chooseCatalogModel({ ...owner.modelAction(), reference: null })
                }
              />
            </If>
            <SettingsButton
              label={tr('Choose model')}
              accessibilityLabel={tr('Associate catalog model')}
              disabled={props.disabled}
              onPress={inputAction(
                (request: ModelAction) => opened.set(request),
                owner.modelAction(),
              )}
            />
          </>
        }
      />
      <If when={opened()}>
        <CatalogModelPicker settings={owner} request={opened()!} close={() => opened.set(null)} />
      </If>
    </>
  );
}

function CatalogModelPicker(props: {
  settings: ModelSettingsOwner;
  request: ModelAction;
  close(): void;
}) {
  const query = signal('');
  const models = signal<CatalogModel[]>([]);
  const after = signal<CatalogModelReference | null>(null);
  const loading = signal(false);
  const failure = signal('');
  const selected = signal(0);
  let alive = true;
  let generation = 0;
  let list: ListRef | undefined;
  const searchFocused = signal(false);
  const modal = useModalOpen(props.close);
  effect(() => {
    if (!searchFocused()) return;
    cleanup(keymap.bind('up', () => move(-1), { when: 'always', repeat: true }));
    cleanup(keymap.bind('down', () => move(1), { when: 'always', repeat: true }));
    cleanup(keymap.bind('escape', modal.dismiss, { when: 'always' }));
  });
  cleanup(() => {
    alive = false;
  });
  const search = async (text: string, more = false) => {
    if (more && (loading() || !after())) return;
    const request = ++generation;
    const cursor = more ? after() : null;
    query.set(text);
    failure.set('');
    loading.set(true);
    if (!more) {
      models.set([]);
      after.set(null);
      selected.set(0);
    }
    try {
      const result = await props.settings.readCatalogModels(text, cursor);
      if (!alive || request !== generation) return;
      models.set(more ? [...models(), ...result.models] : result.models);
      after.set(result.after);
      if (!more && result.models.length) list?.scrollToIndex({ index: 0, animated: false });
    } catch (reason) {
      if (alive && request === generation)
        failure.set(renderText(errorText(reason, 'Could not load models.')));
    } finally {
      if (alive && request === generation) loading.set(false);
    }
  };
  const choose = (reference: CatalogModelReference) => {
    if (!alive || !modal.open() || props.settings.busy()) return;
    props.settings.chooseCatalogModel({ ...props.request, reference });
    modal.dismiss();
  };
  const move = (delta: number) => {
    if (models().length === 0) return;
    const index = Math.max(0, Math.min(models().length - 1, selected() + delta));
    selected.set(index);
    list?.scrollToIndex({ index, animated: false, viewPosition: delta > 0 ? 1 : 0 });
  };
  void search('');
  return (
    <ModalDialog
      open={modal.open()}
      size="form"
      height={windowSize().height * 0.75}
      dismissOnBackdrop
      onCancel={modal.dismiss}
      onClose={modal.onClose}
    >
      <DialogHeader
        title={tr('Associate catalog model')}
        trailing={<DialogClose onPress={modal.dismiss} />}
      />
      <SettingsSearch
        label={tr('Search catalog models')}
        value={query()}
        autoFocus
        change={(value) => {
          void search(value);
        }}
        onSubmit={() => {
          const model = models()[selected()];
          if (model) choose(model.reference);
        }}
        onFocus={() => searchFocused.set(true)}
        onBlur={() => searchFocused.set(false)}
      />
      <List
        each={models()}
        estimatedItemSize={56}
        onLoadMore={() => {
          if (!failure()) void search(query(), true);
        }}
        ref={(node) => {
          list = node;
        }}
        style={{ flex: 1, minHeight: 0 }}
        empty={
          <Text style={{ ...captionTextStyle, color: C.muted }}>
            {loading() ? tr('Loading…') : tr('No matches.')}
          </Text>
        }
      >
        {(item, index) => (
          <Button
            accessibilityLabel={`${item().reference.provider} / ${item().reference.modelId}`}
            selected={selected() === index()}
            disabled={props.settings.busy()}
            onPress={inputAction(choose, item().reference)}
            style={{
              height: 56,
              paddingHorizontal: 10,
              gap: 2,
              justifyContent: 'center',
              borderRadius: radius(8),
              backgroundColor: selected() === index() ? stateLayer('selected') : 'transparent',
            }}
            hoverStyle={{ backgroundColor: stateLayer('hover') }}
            activeStyle={quietActiveStyle()}
            disabledStyle={controlDisabledStyle}
          >
            <Text
              style={{
                ...bodyTextStyle,
                color: C.text,
                numberOfLines: 1,
                textOverflow: 'ellipsis',
              }}
            >
              {item().label}
            </Text>
            <Text
              style={{
                ...captionTextStyle,
                color: C.muted,
                numberOfLines: 1,
                textOverflow: 'ellipsis',
              }}
            >{`${item().reference.provider} / ${item().reference.modelId}`}</Text>
          </Button>
        )}
      </List>
      <If when={failure()}>
        <Text style={{ ...captionTextStyle, color: C.danger }}>{failure()}</Text>
        <DialogFooter>
          <SettingsButton
            label={tr('Retry')}
            disabled={loading()}
            onPress={() => void search(query(), !!after())}
          />
        </DialogFooter>
      </If>
    </ModalDialog>
  );
}
