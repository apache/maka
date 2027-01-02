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

import { computed, context, Scroll, signal, Text, token, View } from 'nsh';
import {
  Accordion,
  AccordionItem,
  AccordionPanel,
  AccordionTrigger,
  Carousel,
  CarouselContent,
  CarouselItem,
  CarouselNext,
  CarouselPrevious,
  Collapsible,
  Sheet,
} from 'nsh/base';
import { Popover } from '@maka-agent/ui';
import {
  type SpecComponentRegistry,
  type SpecElementRenderContext as Context,
  useBoundField,
  useSpecRuntime,
} from '../../../workbench/app/spec/runtime';
import { tr } from '../locale';
import { spacing, type } from '../theme/tokens';
import { Button, GroupDivider, Icon, ScopePills } from '../ui';
import { SheetHeader, sheetInsets } from '../ui/SheetHeader';
import { str } from './values';

function records(value: unknown): Record<string, unknown>[] {
  return Array.isArray(value) ? value.filter((item) => item && typeof item === 'object') : [];
}

function Detail(props: { text: unknown }) {
  return (
    <If when={str(props.text)}>
      <Text style={{ ...type.subheadline, color: token('muted-foreground') }}>
        {str(props.text)}
      </Text>
    </If>
  );
}

const ActiveTab = context<(() => string) | null>(null);

function tabs(ctx: Context) {
  const bound = useBoundField(ctx.bindings, 'value', () => undefined);
  const items = computed(() =>
    records(ctx.props().tabs).map((tab) => ({
      id: str(tab.value),
      label: str(tab.label ?? tab.value),
      content: str(tab.content),
    })),
  );
  const own = signal<string | null>(null);
  const active = () =>
    str(ctx.props().value ?? own() ?? (ctx.props().defaultValue || items()[0]?.id));
  const inline = computed(() => items().find((tab) => tab.id === active())?.content);
  const select = (id: string) => {
    own.set(id);
    bound.write(id);
    ctx.emit('change');
  };
  return (
    <ActiveTab.Provider value={active}>
      <View style={{ gap: 8 }}>
        <ScopePills inset items={items()} selectedId={active()} onSelect={select} />
        <If when={inline()}>
          <Text style={{ ...type.body, color: token('foreground') }}>{inline()}</Text>
        </If>
        <Each
          of={active() !== 'default' && ctx.hasSlot(active()) ? [active()] : []}
          key={(name) => name}
        >
          {(name) => ctx.renderSlot(name())}
        </Each>
        {ctx.children()}
      </View>
    </ActiveTab.Provider>
  );
}

function tabContent(ctx: Context) {
  const active = ActiveTab();
  const visible = () => {
    const { activeValue, value } = ctx.props();
    return typeof activeValue === 'string'
      ? activeValue === str(value)
      : !active || active() === str(value);
  };
  return <If when={visible()}>{ctx.children()}</If>;
}

const row = { flexDirection: 'row', alignItems: 'center', gap: 8 } as const;
const trigger = { ...row, minHeight: spacing.rowMinHeight, paddingHorizontal: 12 } as const;

function DisclosureLabel(props: { title: string; open: boolean }) {
  return (
    <>
      <Text style={{ ...type.bodyMedium, flex: 1, color: token('foreground') }}>{props.title}</Text>
      <Icon name={props.open ? 'chevronDown' : 'chevronRight'} color={token('muted-foreground')} />
    </>
  );
}

function accordion(ctx: Context) {
  const initial = ctx.props().defaultOpen;
  const open = signal(
    Array.isArray(initial) ? initial.map(Number).filter(Number.isInteger).map(String) : ['0'],
  );
  return (
    <Accordion
      value={open()}
      multiple={ctx.props().type === 'multiple'}
      onChange={({ value }) => open.set(value)}
    >
      <Each of={records(ctx.props().items)} key={(_, i) => i}>
        {(item, i) => (
          <AccordionItem value={String(i())}>
            <If when={i() > 0}>
              <GroupDivider />
            </If>
            <AccordionTrigger
              style={trigger}
              class="active:bg-row-pressed"
              accessibilityLabel={str(item().title)}
            >
              <DisclosureLabel title={str(item().title)} open={open().includes(String(i()))} />
            </AccordionTrigger>
            <AccordionPanel reveal style={{ paddingHorizontal: 12, paddingBottom: 12 }}>
              <Detail text={item().content} />
            </AccordionPanel>
          </AccordionItem>
        )}
      </Each>
    </Accordion>
  );
}

function collapsible(ctx: Context) {
  const bound = useBoundField(ctx.bindings, 'open', () => undefined);
  const own = signal(Boolean(ctx.props().defaultOpen));
  const open = () => {
    const value = ctx.props().open;
    return typeof value === 'boolean' ? value : own();
  };
  const toggle = () => {
    const next = !open();
    own.set(next);
    bound.write(next);
    ctx.emit('change');
  };
  return (
    <Collapsible
      open={open()}
      reveal
      content={
        <View style={{ paddingHorizontal: 12, paddingBottom: 12, gap: 8 }}>{ctx.children()}</View>
      }
    >
      <Button
        style={trigger}
        accessibilityLabel={str(ctx.props().title)}
        accessibilityState={{ expanded: open() }}
        onPress={toggle}
      >
        <DisclosureLabel title={str(ctx.props().title)} open={open()} />
      </Button>
    </Collapsible>
  );
}

function sheet(ctx: Context, large: boolean) {
  const runtime = useSpecRuntime();
  const layout = sheetInsets();
  const path = () => {
    const value = ctx.props().openPath;
    return typeof value === 'string' ? value : '';
  };
  const close = () => {
    if (path()) runtime.set(path(), false);
  };
  return (
    <Sheet
      open={Boolean(path() && runtime.get(path()))}
      accessibilityLabel={str(ctx.props().title)}
      detents={large ? ['large'] : ['medium', 'large']}
      closeOnSwipe
      onOpenChange={({ open }) => {
        if (!open) close();
      }}
      backdropStyle={{ backgroundColor: token('scrim') }}
      popupStyle={{
        backgroundColor: token('grouped-bg'),
        ...layout.extraGutters(),
        ...layout.keyboardBounds(),
      }}
    >
      <SheetHeader title={str(ctx.props().title)} action={tr('Close')} onPress={close} />
      <Scroll
        style={{ flexShrink: 1, minHeight: 0 }}
        keyboardShouldPersistTaps="handled"
        contentStyle={{
          paddingHorizontal: spacing.pageX,
          paddingBottom: layout.bottomPadding(),
          gap: 12,
        }}
      >
        <Detail text={ctx.props().description} />
        {ctx.children()}
      </Scroll>
    </Sheet>
  );
}

function popover(ctx: Context, tip: boolean) {
  const label = () => str(tip ? ctx.props().text : ctx.props().trigger);
  return (
    <Popover
      margin={12}
      offset={6}
      popupStyle={{
        backgroundColor: token('surface-elevated'),
        borderRadius: spacing.groupRadius,
        padding: 12,
        maxWidth: 320,
      }}
      trigger={
        tip ? (
          <View
            focusable
            accessibilityLabel={label() || undefined}
            style={{ ...row, minHeight: spacing.rowMinHeight, alignSelf: 'flex-start' }}
          >
            <If when={label()}>
              <Text class="underline" style={{ ...type.bodyMedium, color: token('primary') }}>
                {label()}
              </Text>
            </If>
            {ctx.children()}
          </View>
        ) : (
          <Button
            style={{ ...trigger, alignSelf: 'flex-start' }}
            accessibilityLabel={label() || undefined}
          >
            <Text style={{ ...type.bodyMedium, color: token('primary') }}>{label()}</Text>
          </Button>
        )
      }
    >
      <View style={{ gap: 8 }}>
        <If when={ctx.props().content}>
          <Text style={{ ...type.body, color: token('foreground') }}>
            {str(ctx.props().content)}
          </Text>
        </If>
        <If when={!tip}>{ctx.children()}</If>
      </View>
    </Popover>
  );
}

function carousel(ctx: Context) {
  const items = computed(() => records(ctx.props().items));
  const keys = () => ctx.element().children ?? [];
  const count = () => items().length || keys().length;
  const index = signal(0);
  const current = () => Math.max(0, Math.min(index(), count() - 1));
  return (
    <If when={count()}>
      <Carousel index={current()} onChange={({ index: next }) => index.set(next)}>
        <CarouselContent>
          <If
            when={items().length}
            else={
              <Each of={keys()} key={(key) => key}>
                {(key) => (
                  <CarouselItem style={{ width: '100%' }}>{ctx.renderChild(key)}</CarouselItem>
                )}
              </Each>
            }
          >
            <Each of={items()} key={(_, i) => i}>
              {(item) => (
                <CarouselItem style={{ width: '100%', gap: 4 }}>
                  <If when={item().title}>
                    <Text style={{ ...type.bodyMedium, color: token('foreground') }}>
                      {str(item().title)}
                    </Text>
                  </If>
                  <Detail text={item().description} />
                </CarouselItem>
              )}
            </Each>
          </If>
        </CarouselContent>
        <If when={count() > 1}>
          <View style={{ ...row, justifyContent: 'space-between' }}>
            <CarouselPrevious
              style={trigger}
              class="active:opacity-75 disabled:opacity-45"
              accessibilityLabel={tr('Previous page')}
            >
              <Icon name="chevronLeft" color={token('primary')} />
            </CarouselPrevious>
            <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
              {tr('Page {page} of {total}', { page: current() + 1, total: count() })}
            </Text>
            <CarouselNext
              style={trigger}
              class="active:opacity-75 disabled:opacity-45"
              accessibilityLabel={tr('Next page')}
            >
              <Icon name="chevronRight" color={token('primary')} />
            </CarouselNext>
          </View>
        </If>
      </Carousel>
    </If>
  );
}

export const overlays = {
  Tabs: tabs,
  TabContent: tabContent,
  Accordion: accordion,
  Collapsible: collapsible,
  Dialog: (ctx) => sheet(ctx, false),
  Drawer: (ctx) => sheet(ctx, true),
  Popover: (ctx) => popover(ctx, false),
  Tooltip: (ctx) => popover(ctx, true),
  Carousel: carousel,
} satisfies SpecComponentRegistry;
