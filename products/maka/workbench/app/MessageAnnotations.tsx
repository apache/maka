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

import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import {
  cleanup,
  computed,
  effect,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type Bounds,
  type ScrollRef,
  type Signal,
  type ViewRef,
} from 'nsh';
import {
  Input,
  TextView,
  type MarkdownExtension,
  type TextViewRange,
  type TextViewMark,
} from 'nsh/base';
import { tr } from './locale';
import { annotationLayout, annotationRanges, type Annotation } from './messageAnnotationCore';
import type { MessageSelection, SelectionLocation } from './messageSelection';
import {
  ActionButton,
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  fieldBoxStyle,
  fontWeights,
  IconButton,
  lineWidth,
  quietFocusStyle,
  radius,
} from './ui';

type Card = Annotation & { draft?: string; initialTop?: number; sourceSize?: Bounds['size'] };
type Editor =
  | { kind: 'write'; target: Card; text: Signal<string> }
  | { kind: 'remove'; target: Card };

const empty: readonly Card[] = [];

export function createMessageAnnotations(
  quote: (quotes: readonly QuoteRef[]) => boolean,
  showPanel: () => void,
  historyOffset: () => number,
) {
  const groups = signal<ReadonlyMap<string, readonly Card[]>>(new Map());
  const open = signal(false);
  const editor = signal<Editor | null>(null);
  const areas = new Map<string, Set<MessageSelection>>();
  const selectionSizes = new WeakMap<Bounds, Bounds['size']>();
  const revision = signal(0);
  const invalidate = () => revision.set(untracked(revision) + 1);
  let sequence = 0;
  const count = computed(() => {
    let total = 0;
    for (const group of groups().values()) total += group.length;
    return total;
  });
  const group = (row: string) => groups().get(row) ?? empty;
  const update = (target: Card, replacement?: Card) => {
    const notes = group(target.row).filter((note) => note.id !== target.id);
    if (replacement) {
      notes.push(replacement);
      notes.sort((a, b) => (a.location.start ?? Infinity) - (b.location.start ?? Infinity));
    }
    const next = new Map(groups());
    if (notes.length) next.set(target.row, notes);
    else next.delete(target.row);
    groups.set(next);
    if (!next.size) open.set(false);
  };
  const suspend = () => {
    const current = editor();
    if (current?.kind === 'write') {
      const { target, text } = current;
      if (!target.quote.note && !text().trim()) update(target);
      else if (text() !== (target.draft ?? target.quote.note))
        update(target, { ...target, draft: text() });
    }
    editor.set(null);
  };
  const edit = (target: Card) => {
    showPanel();
    const current = editor();
    if (current?.kind !== 'write' || current.target.id !== target.id) {
      suspend();
      editor.set({ kind: 'write', target, text: signal(target.draft ?? target.quote.note) });
    } else if (current.target !== target) {
      editor.set({ ...current, target });
    }
    open.set(true);
    invalidate();
  };
  const add = (row: string, quote: QuoteRef, location?: SelectionLocation) => {
    if (!location || !quote.text.trim()) return false;
    const { source, start, localTop, pageBounds } = location;
    const found = group(row).find(
      (note) =>
        note.location.source === source &&
        note.location.start === start &&
        note.quote.text === quote.text,
    );
    const target: Card = {
      id: found?.id ?? `annotation:${++sequence}`,
      row,
      quote: found?.quote ?? { ...quote, note: '' },
      draft: found?.draft,
      location: { source, start, localTop },
      initialTop: pageBounds && pageBounds.origin.y + historyOffset(),
      sourceSize: pageBounds && selectionSizes.get(pageBounds),
    };
    update(target, target);
    edit(target);
    return true;
  };
  const cancel = () => {
    const current = editor();
    if (current?.kind === 'write') {
      const { target } = current;
      if (!target.quote.note) update(target);
      else if (target.draft !== undefined) update(target, { ...target, draft: undefined });
    }
    editor.set(null);
  };
  return {
    add,
    edit,
    open,
    editor,
    count,
    groups,
    quote,
    cancel,
    historyOffset,
    invalidate,
    sources: () => {
      revision();
      return areas;
    },
    forRow: (row: () => string) => {
      const notes = computed(() => group(row()));
      const activeId = computed(() => {
        const target = open() && editor()?.target;
        return target && target.row === row() ? target.id : undefined;
      });
      return {
        notes,
        edit,
        active: (id: string) => activeId() === id,
        bind(selection: MessageSelection) {
          effect(() => {
            const passage = selection.floating();
            if (!passage || passage.localTop === undefined) return;
            const node = selection.area(passage.source);
            void node
              ?.measure()
              .then((box) => {
                if (box) selectionSizes.set(passage.pageBounds, box.bounds.size);
              })
              .catch((reason) => console.error('Measuring selected message', reason));
          });
          effect(() => {
            if (!notes().length) return;
            const key = row();
            const mounted = areas.get(key) ?? new Set<MessageSelection>();
            mounted.add(selection);
            areas.set(key, mounted);
            invalidate();
            return () => {
              mounted.delete(selection);
              if (!mounted.size) areas.delete(key);
              invalidate();
            };
          });
        },
      };
    },
    confirmRemove(target: Card) {
      suspend();
      editor.set({ kind: 'remove', target });
    },
    remove(target: Card) {
      update(target);
      editor.set(null);
    },
    save(target: Card, text: string, withQuote: boolean) {
      const saved = { ...target, draft: undefined, quote: { ...target.quote, note: text.trim() } };
      if (!saved.quote.note || (withQuote && !quote([saved.quote]))) return false;
      update(target, saved);
      editor.set(null);
      return true;
    },
  };
}

export type MessageAnnotations = ReturnType<typeof createMessageAnnotations>;
export type RowAnnotations = ReturnType<MessageAnnotations['forRow']>;

type Segment = { key: string; kind: string; text?: string };

export function annotationHighlights(
  row: RowAnnotations | undefined,
  segments: () => readonly Segment[],
  extensions: () => MarkdownExtension[],
  perSegment = false,
) {
  type Highlights = { marks: TextViewMark[]; ranges: TextViewRange[] };
  const highlights = computed(() => {
    const notes = row?.notes();
    const result = new Map<string, Highlights>();
    if (!notes?.length) return result;
    const parts = segments()
      .filter((seg) => seg.kind === 'markdown')
      .map((seg) => ({
        key: seg.key,
        text: TextView.plainText(
          TextView.parse(seg.text!, { preserveLineBreaks: true }, extensions()),
        ),
      }));
    for (const part of parts) {
      const relevant = perSegment
        ? notes.filter((note) => note.location.source === part.key)
        : parts.length === 1
          ? notes
          : notes.filter(
              (note) =>
                !parts.some(
                  (other) => other !== part && other.text.includes(note.quote.text.trim()),
                ),
            );
      const matches = annotationRanges(part.text, relevant, perSegment ? part.key : 'markdown');
      const ranges: TextViewRange[] = [];
      // NSH prose marks find the first matching line. Ranges alone identify repeated text.
      const marks: TextViewMark[] = [];
      for (const { annotation, start, end, unique } of matches) {
        const active = row!.active(annotation.id);
        const markable = unique && !/[\n\t]/.test(annotation.quote.text.trim());
        if (markable) {
          marks.push({
            id: annotation.id,
            title: annotation.quote.note,
            quotes: [annotation.quote.text],
            active,
          });
        }
        if (active || !markable) ranges.push({ start, end });
      }
      result.set(part.key, { marks, ranges });
    }
    return result;
  });
  return {
    at: (key: string) => highlights().get(key),
    press: (id: string, openSide?: (id: string) => void) => {
      const note = row?.notes().find((note) => note.id === id);
      if (note) row!.edit(note);
      else openSide?.(id);
    },
  };
}

export function AnnotationToggle(props: {
  annotations: MessageAnnotations;
  shown: boolean;
  toggle(): void;
}) {
  return (
    <If when={props.annotations.count() > 0}>
      <ActionButton
        tone="quiet"
        icon="squarePen"
        selected={props.shown}
        label={tr('Annotations · {count}', { count: props.annotations.count() })}
        onPress={props.toggle}
      />
    </If>
  );
}

function annotationPositions(model: MessageAnnotations, viewport: () => ScrollRef | undefined) {
  const positions = signal(new Map<string, number>());
  const railTop = signal(0);
  effect(() => {
    const mounted = model.sources();
    const scroll = viewport();
    if (!scroll) return;
    const groups = model.groups();
    const offset = model.historyOffset();
    const sources = new Map<ViewRef, Card[]>();
    for (const [row, selections] of mounted) {
      for (const selection of selections) {
        for (const note of groups.get(row) ?? empty) {
          const node = selection.area(note.location.source);
          if (!node || note.location.localTop === undefined) continue;
          const cards = sources.get(node) ?? [];
          cards.push(note);
          sources.set(node, cards);
        }
      }
    }
    let current = true;
    const measure = async () => {
      const [rail, ...boxes] = await Promise.all([
        scroll.measure(),
        ...Array.from(sources.keys(), (node) => node.measure()),
      ]);
      if (!current || !rail) return;
      const next = new Map<string, number>();
      let index = 0;
      for (const cards of sources.values()) {
        const box = boxes[index++];
        if (!box || box.bounds.size.height <= 0) continue;
        for (const note of cards) {
          const size = box.bounds.size;
          const before = note.sourceSize;
          // NSH exposes the selected line bounds only until the selection clears. Docking can rewrap the message.
          const scale =
            before && before.height > 0 && before.width !== size.width
              ? size.height / before.height
              : 1;
          const line = Math.min(note.location.localTop! * scale, size.height);
          next.set(note.id, box.pagePosition.y + line + offset);
        }
      }
      for (const group of groups.values()) {
        for (const note of group) {
          const previous = positions().get(note.id);
          if (!next.has(note.id) && previous !== undefined) next.set(note.id, previous);
        }
      }
      positions.set(next);
      railTop.set(rail.pagePosition.y);
    };
    void measure().catch((reason) => console.error('Measuring annotation positions', reason));
    return () => {
      current = false;
    };
  });
  return (note: Card) => {
    const top = positions().get(note.id) ?? note.initialTop;
    return top === undefined ? 0 : Math.round(top - model.historyOffset() - railTop());
  };
}

export function AnnotationPanel(props: {
  annotations: MessageAnnotations;
  docked: boolean;
  scrollTick: () => number;
}) {
  const model = props.annotations;
  const close = () => model.open.set(false);
  let scroll: ScrollRef | undefined;
  const height = signal(0);
  const heights = new Map<string, number>();
  const version = signal(0);
  const position = annotationPositions(model, () => scroll);
  const cards = computed(() => {
    const result = [];
    for (const group of model.groups().values()) {
      const saved = group.filter((note) => note.quote.note && note.draft === undefined);
      for (const note of group) {
        const all = saved.length > 1 && note === saved.at(-1) ? saved : undefined;
        result.push({ note, all });
      }
    }
    return result;
  });
  const layout = computed(() => {
    version();
    props.scrollTick();
    return annotationLayout(
      cards().map(({ note, all }) => ({
        id: note.id,
        top: position(note),
        height: heights.get(note.id) ?? 100,
        note,
        all,
      })),
      Math.max(0, height() - 12),
      model.editor()?.target.id,
    );
  });
  effect(() => {
    const offset = layout().scrollTop;
    scroll?.scrollTo({ y: offset, animated: false });
  });
  return (
    <>
      <If when={!props.docked}>
        <View
          style={{ position: 'absolute', top: 0, bottom: 0, left: 0, right: 0 }}
          onPress={close}
        />
      </If>
      <View
        style={{
          ...(props.docked
            ? { flexShrink: 0 }
            : { position: 'absolute' as const, top: 0, bottom: 0, right: 0 }),
          width: 284,
          maxWidth: '100%',
          minHeight: 0,
          backgroundColor: C.sheet,
          borderLeftWidth: lineWidth(),
          borderLeftColor: C.line,
        }}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', padding: 12, gap: 6 }}>
          <Text
            style={{ ...bodyTextStyle, fontWeight: fontWeights.semibold, color: C.text, flex: 1 }}
          >
            {tr('Annotations · {count}', { count: model.count() })}
          </Text>
          <IconButton icon="close" label={tr('Close')} onPress={close} />
        </View>
        <Scroll
          ref={(node) => {
            scroll = node;
          }}
          onLayout={({ bounds }) => {
            height.set(bounds.size.height);
            model.invalidate();
          }}
          style={{ flex: 1, minHeight: 0 }}
        >
          <View
            style={{ paddingHorizontal: 12, paddingBottom: 12, minHeight: layout().minHeight + 12 }}
          >
            <Each of={layout().items} key={(item) => item.card.id}>
              {(item) => {
                const id = item().card.id;
                cleanup(() => {
                  heights.delete(id);
                });
                return (
                  <View
                    style={{ marginTop: item().margin, gap: 8, flexShrink: 0 }}
                    onLayout={({ bounds }) => {
                      if (heights.get(id) === bounds.size.height) return;
                      heights.set(id, bounds.size.height);
                      version.set(untracked(version) + 1);
                    }}
                  >
                    <AnnotationCard model={model} note={item().card.note} />
                    <If
                      when={
                        !!item().card.all && model.editor()?.target.row !== item().card.note.row
                      }
                    >
                      <ActionButton
                        label={tr('Quote all annotations')}
                        icon="snippet"
                        onPress={() => model.quote(item().card.all!.map((note) => note.quote))}
                      />
                    </If>
                  </View>
                );
              }}
            </Each>
          </View>
        </Scroll>
      </View>
    </>
  );
}

function AnnotationCard(props: { model: MessageAnnotations; note: Card }) {
  const model = props.model;
  const editing = () => model.editor()?.target.id === props.note.id;
  const excerpt = () => (
    <View
      style={{ paddingLeft: 8, borderLeftWidth: 2, borderLeftColor: editing() ? C.accent : C.line }}
    >
      <Text style={{ numberOfLines: editing() ? 3 : 2, ...captionTextStyle, color: C.secondary }}>
        {props.note.quote.text}
      </Text>
    </View>
  );
  return (
    <View
      style={{
        gap: 8,
        padding: 10,
        borderRadius: radius(12),
        backgroundColor: C.panel,
        borderColor: editing() ? C.accent : C.lineSoft,
        borderWidth: lineWidth(),
      }}
    >
      <If
        when={editing()}
        else={
          <>
            <Button
              accessibilityLabel={props.note.quote.text}
              onPress={() => model.edit(props.note)}
              focusStyle={quietFocusStyle()}
              style={{ gap: 8, alignItems: 'stretch' }}
            >
              {excerpt()}
              <If when={props.note.draft !== undefined}>
                <Text style={{ ...captionTextStyle, color: C.accentText }}>{tr('Draft')}</Text>
              </If>
              <Text style={{ ...bodyTextStyle, color: C.text, numberOfLines: 4 }}>
                {props.note.draft ?? props.note.quote.note}
              </Text>
            </Button>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <ActionButton
                tone="quiet"
                label={tr('Quote')}
                disabled={props.note.draft !== undefined}
                icon="snippet"
                onPress={() => model.quote([props.note.quote])}
              />
              <View style={{ flex: 1 }} />
              <IconButton
                compact
                icon="edit"
                label={tr('Edit note')}
                onPress={() => model.edit(props.note)}
              />
              <IconButton
                compact
                icon="trash"
                label={tr('Remove note')}
                onPress={() => model.confirmRemove(props.note)}
              />
            </View>
          </>
        }
      >
        {excerpt()}
        <Each of={model.editor() ? [model.editor()!] : []} key={(entry) => entry.kind}>
          {(entry) => <AnnotationEditor model={model} editor={entry()} />}
        </Each>
      </If>
    </View>
  );
}

function AnnotationEditor(props: { model: MessageAnnotations; editor: Editor }) {
  const model = props.model;
  const editor = props.editor;
  if (editor.kind === 'remove') {
    const target = editor.target;
    return (
      <>
        <Text style={{ numberOfLines: 5, ...bodyTextStyle, color: C.text }}>
          {target.draft ?? target.quote.note}
        </Text>
        <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 4 }}>
          <ActionButton tone="quiet" label={tr('Cancel')} onPress={model.cancel} />
          <ActionButton label={tr('Delete')} tone="danger" onPress={() => model.remove(target)} />
        </View>
      </>
    );
  }
  const text = editor.text;
  const failed = signal(false);
  return (
    <>
      <Input
        autoFocus
        multiline
        submitBehavior="newline"
        accessibilityLabel={tr('Comment on quote')}
        placeholder={tr('Add a comment…')}
        value={text()}
        onChange={({ value }) => text.set(value)}
        style={{
          ...fieldBoxStyle(),
          ...bodyTextStyle,
          color: C.text,
          minHeight: 66,
          maxHeight: 160,
          padding: 8,
          borderRadius: radius(8),
        }}
        focusStyle={{ borderColor: C.accent }}
      />
      <If when={failed()}>
        <Text style={{ ...captionTextStyle, color: C.danger }}>
          {tr('Could not save the draft.')}
        </Text>
      </If>
      <View style={{ flexDirection: 'row', justifyContent: 'flex-end', flexWrap: 'wrap', gap: 4 }}>
        <ActionButton tone="quiet" label={tr('Cancel')} onPress={model.cancel} />
        <View style={{ flex: 1 }} />
        <ActionButton
          label={tr('Save and quote')}
          icon="snippet"
          iconOnly
          disabled={!text().trim()}
          onPress={() => {
            if (!model.save(props.editor.target, text(), true)) failed.set(true);
          }}
        />
        <ActionButton
          label={tr('Save')}
          disabled={!text().trim()}
          tone="primary"
          onPress={() => model.save(props.editor.target, text(), false)}
        />
      </View>
    </>
  );
}
