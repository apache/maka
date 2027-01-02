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

import { computed, type JSX, signal, type Signal, Text, token, View } from 'nsh';
import { Select } from '@maka-agent/ui';
import { Checkbox, Input, Radio, RadioGroup, Slider, Toggle } from 'nsh/base';
import { Switch as NativeSwitch } from 'nsh-system-controls';
import {
  type SpecComponentRegistry,
  type SpecElementRenderContext as Context,
  useBoundField,
  useRepeatScope,
  useSpecRuntime,
} from '../../../workbench/app/spec/runtime';
import type { SpecSession } from '../../../workbench/app/spec/session';
import { tr } from '../locale';
import { spacing, type } from '../theme/tokens';
import { ActionButton } from '../ui/ActionButton';
import { Icon } from '../ui/Icon';
import { num, str } from './values';

const localEdits = new WeakMap<
  SpecSession,
  { revision: Signal<number>; values?: Map<string, Signal<unknown>> }
>();

export function hasLocalEdits(session: SpecSession) {
  return Boolean(localEdits.get(session)?.values?.size);
}

function field(ctx: Context, key = 'value') {
  const p = ctx.props;
  const checks = () => p().checks;
  const bound = useBoundField(ctx.bindings, key, checks, () => p().validateOn);
  const session = useSpecRuntime().session;
  const scope = useRepeatScope();
  const identity = JSON.stringify([
    scope?.().identity ?? [],
    ctx.elementKey,
    ctx.element().type,
    key,
  ]);
  const edits = localEdits.get(session) ?? { revision: signal(0) };
  localEdits.set(session, edits);
  const own = () => {
    edits.revision();
    return edits.values?.get(identity)?.();
  };
  function change(value: string | number | boolean | string[]) {
    if (bound.path()) {
      bound.write(value);
      if (bound.errors().length) bound.blur();
    } else {
      const values = (edits.values ??= new Map());
      const existing = values.get(identity);
      if (existing) existing.set(value);
      else {
        values.set(identity, signal<unknown>(value));
        edits.revision.update((n) => n + 1);
      }
    }
    ctx.emit('change');
  }
  return {
    ...bound,
    change,
    value: () => (bound.path() ? p()[key] : (own() ?? p()[key])),
    label: () => str(p().label),
    disabled: () => Boolean(p().disabled),
  };
}

function Field(props: {
  label?: string;
  errors: string[];
  helper?: string;
  children: JSX.Element;
}) {
  return (
    <View class="gap-1">
      <If when={props.label}>
        <Text style={{ ...type.subheadlineMedium, color: token('foreground') }}>{props.label}</Text>
      </If>
      {props.children}
      <If when={props.errors.length || props.helper}>
        <Text
          style={{
            ...type.footnote,
            color: token(props.errors.length ? 'destructive' : 'glass-muted'),
          }}
        >
          {props.errors[0] ?? props.helper}
        </Text>
      </If>
    </View>
  );
}

const inputStyle = () => ({
  ...type.body,
  minHeight: spacing.rowMinHeight,
  paddingHorizontal: 12,
  paddingVertical: 8,
  borderRadius: spacing.controlRadius,
  color: token('foreground'),
  backgroundColor: token('inline-command'),
});

function textField(ctx: Context, multiline = false) {
  const p = ctx.props;
  const f = field(ctx);
  const rows = () => Math.max(2, Math.min(12, num(p().rows, 3) || 3));
  return (
    <Field label={f.label()} errors={f.errors()} helper={str(p().helperText)}>
      <Input
        accessibilityLabel={f.label() || str(p().placeholder)}
        value={str(f.value())}
        placeholder={str(p().placeholder)}
        masked={p().type === 'password' || Boolean(p().masked)}
        multiline={multiline}
        submitBehavior={multiline ? 'newline' : undefined}
        readonly={f.disabled()}
        autoCapitalize="none"
        autoCorrect={false}
        onChange={({ value }) => f.change(value)}
        onBlur={() => {
          f.blur();
          ctx.emit('blur');
        }}
        onSubmit={() => ctx.emit('submit')}
        style={{
          ...inputStyle(),
          minHeight: multiline ? rows() * type.body.lineHeight + 16 : spacing.rowMinHeight,
        }}
      />
    </Field>
  );
}

function numberInput(ctx: Context) {
  const p = ctx.props;
  const f = field(ctx);
  const draft = signal<string | null>(null);
  const step = () => (num(p().step) > 0 ? num(p().step) : 1);
  const clamp = (n: number) =>
    Math.min(num(p().max, Infinity), Math.max(num(p().min, -Infinity), n));
  const current = () => num(Number(f.value()));
  function finish(delta?: number) {
    const raw = draft();
    draft.set(null);
    const n = raw?.trim() ? Number(raw) : NaN;
    if (delta !== undefined) f.change(clamp((Number.isFinite(n) ? clamp(n) : current()) + delta));
    else if (Number.isFinite(n) && clamp(n) !== current()) f.change(clamp(n));
  }
  const stepButton = (up: boolean) => (
    <ActionButton
      title={up ? '+' : '−'}
      accessibilityLabel={(up ? '+ ' : '− ') + f.label()}
      compact
      variant="secondary"
      minHeight={spacing.rowMinHeight}
      disabled={f.disabled()}
      onPress={() => finish(up ? step() : -step())}
    />
  );
  return (
    <Field label={f.label()} errors={f.errors()}>
      <View class="flex-row items-center gap-2">
        {stepButton(false)}
        <Input
          accessibilityLabel={f.label()}
          readonly={f.disabled()}
          value={draft() ?? String(current())}
          style={{ ...inputStyle(), flex: 1, textAlign: 'center' }}
          onChange={({ value }) => {
            draft.set(value);
            const n = Number(value);
            if (value.trim() && Number.isFinite(n) && n === clamp(n)) f.change(n);
          }}
          onBlur={() => {
            finish();
            f.blur();
            ctx.emit('blur');
          }}
          onSubmit={() => {
            finish();
            ctx.emit('submit');
          }}
        />
        {stepButton(true)}
      </View>
    </Field>
  );
}

function options(raw: unknown) {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((item) => {
    if (typeof item === 'string')
      return [{ value: item, title: item, description: '', disabled: false }];
    if (!item || typeof item !== 'object') return [];
    const value = str(item.value, str(item.label));
    return [
      {
        value,
        title: str(item.label, value),
        description: str(item.description),
        disabled: Boolean(item.disabled),
      },
    ];
  });
}

function Caption(props: { title: string; description?: string }) {
  return (
    <View class="shrink gap-0.5">
      <Text style={{ ...type.body, color: token('foreground') }}>{props.title}</Text>
      <If when={props.description}>
        <Text style={{ ...type.footnote, color: token('glass-muted') }}>{props.description}</Text>
      </If>
    </View>
  );
}

function select(ctx: Context, menu = false) {
  const p = ctx.props;
  const f = field(ctx);
  const items = computed(() => options(menu ? p().items : p().options));
  const value = () => (menu || f.value() == null ? null : str(f.value()));
  const title = () =>
    menu
      ? f.label()
      : (items().find((o) => o.value === value())?.title ?? (str(p().placeholder) || '…'));
  return (
    <Field label={menu ? '' : f.label()} errors={f.errors()} helper={str(p().helperText)}>
      <Select
        options={items().map((o) => ({
          value: o.value,
          label: o.title,
          detail: o.description,
          disabled: o.disabled,
        }))}
        value={value()}
        disabled={f.disabled()}
        accessibilityLabel={f.label() || title()}
        offset={4}
        margin={8}
        onChange={(nextValue) => {
          if (nextValue === null) return;
          if (menu) {
            f.write(nextValue);
            ctx.emit('select');
          } else f.change(nextValue);
        }}
        popupStyle={{
          minWidth: 200,
          maxHeight: 320,
          borderRadius: spacing.controlRadius,
          backgroundColor: token('surface-elevated'),
        }}
        trigger={
          <View
            class="flex-row items-center justify-between gap-2 disabled:opacity-45"
            style={inputStyle()}
          >
            <Caption title={title()} />
            <Icon name="chevronDown" size={16} color={token('glass-muted')} />
          </View>
        }
        itemClass="active:bg-row-pressed disabled:opacity-45"
        renderItem={(item) => (
          <View class="min-h-11 flex-row items-center justify-between gap-2 px-3">
            <Caption title={item.title} description={items()[item.index]?.description} />
            <If when={item.value === value()}>
              <Icon name="check" size={18} color={token('primary')} />
            </If>
          </View>
        )}
      />
    </Field>
  );
}

function Choice(props: {
  kind: 'checkbox' | 'radio' | 'toggle';
  title: string;
  description?: string;
  checked: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  const row = 'min-h-11 flex-row items-center gap-3 disabled:opacity-45 active:bg-row-pressed';
  if (props.kind === 'toggle')
    return (
      <Toggle
        pressed={props.checked}
        disabled={props.disabled}
        onChange={props.onPress}
        accessibilityLabel={props.title}
        class="min-h-11 min-w-11 max-w-full items-center justify-center rounded-xl px-3 bg-inline-command aria-pressed:bg-primary active:opacity-80 disabled:opacity-45 transition-colors motion-reduce:transition-none"
      >
        <Text
          style={{
            ...type.subheadlineMedium,
            color: token(props.checked ? 'primary-foreground' : 'foreground'),
          }}
        >
          {props.title}
        </Text>
      </Toggle>
    );
  const radio = props.kind === 'radio';
  const Control = radio ? Radio : Checkbox;
  return (
    <Control
      checked={props.checked}
      disabled={props.disabled}
      onChange={props.onPress}
      accessibilityLabel={props.title}
      class={row}
    >
      <View
        class={
          radio
            ? 'size-5 rounded-full border border-glass-muted items-center justify-center'
            : 'size-5 rounded-md border border-glass-muted items-center justify-center'
        }
      >
        <If when={props.checked}>
          {radio ? (
            <View class="size-3 rounded-full bg-primary" />
          ) : (
            <Icon name="check" color={token('primary')} size={16} />
          )}
        </If>
      </View>
      <Caption title={props.title} description={props.description} />
    </Control>
  );
}

function group(ctx: Context, kind: 'radio' | 'multi' | 'buttons' | 'toggles') {
  const p = ctx.props;
  const Group = kind === 'radio' ? RadioGroup : View;
  const buttons = kind === 'buttons';
  const choices = kind === 'radio' || kind === 'multi';
  const f = field(ctx, buttons ? 'selected' : 'value');
  const items = computed(() => options(choices ? p().options : buttons ? p().buttons : p().items));
  const multiple = () => kind === 'multi' || (kind === 'toggles' && p().type === 'multiple');
  const selected = computed(() => {
    const value = f.value();
    return new Set<string>(
      multiple() ? (Array.isArray(value) ? value.map(String) : []) : [str(value)],
    );
  });
  function choose(value: string) {
    if (!multiple()) return f.change(value);
    const next = new Set(selected());
    if (next.has(value)) next.delete(value);
    else next.add(value);
    f.change([...next]);
  }
  return (
    <Field label={choices ? f.label() : ''} errors={f.errors()}>
      <If when={kind === 'multi'}>
        <Text style={{ ...type.footnote, color: token('glass-muted') }}>
          {tr('{count} selected', { count: selected().size })}
        </Text>
      </If>
      <Group
        class={!choices || p().direction === 'horizontal' ? 'flex-row flex-wrap gap-2' : 'gap-1'}
      >
        <Each of={items()} key={(item) => item.value}>
          {(item) => (
            <Choice
              kind={kind === 'radio' ? 'radio' : choices ? 'checkbox' : 'toggle'}
              title={item().title}
              description={item().description}
              checked={selected().has(item().value)}
              disabled={f.disabled() || item().disabled}
              onPress={() => choose(item().value)}
            />
          )}
        </Each>
        {buttons && ctx.children()}
      </Group>
    </Field>
  );
}

function binary(ctx: Context, kind: 'checkbox' | 'toggle') {
  const f = field(ctx, kind === 'checkbox' ? 'checked' : 'pressed');
  return (
    <Field errors={f.errors()}>
      <Choice
        kind={kind}
        title={f.label()}
        description={str(ctx.props().description)}
        checked={f.value() === true}
        disabled={f.disabled()}
        onPress={() => f.change(f.value() !== true)}
      />
    </Field>
  );
}

export const forms = {
  Input: textField,
  TextInput: textField,
  Textarea: (ctx) => textField(ctx, true),
  NumberInput: numberInput,
  Select: select,
  DropdownMenu: (ctx) => select(ctx, true),
  MultiSelect: (ctx) => group(ctx, 'multi'),
  Radio: (ctx) => group(ctx, 'radio'),
  ButtonGroup: (ctx) => group(ctx, 'buttons'),
  ToggleGroup: (ctx) => group(ctx, 'toggles'),
  Checkbox: (ctx) => binary(ctx, 'checkbox'),
  Toggle: (ctx) => binary(ctx, 'toggle'),
  Switch(ctx) {
    const f = field(ctx, 'checked');
    return (
      <View class="min-h-11 flex-row items-center justify-between gap-3">
        <Caption title={f.label()} description={str(ctx.props().description)} />
        <NativeSwitch
          checked={f.value() === true}
          disabled={f.disabled()}
          accessibilityLabel={f.label()}
          style={{ accentColor: token('success'), flexShrink: 0 }}
          onChange={({ checked }) => f.change(checked)}
        />
      </View>
    );
  },
  Slider(ctx) {
    const p = ctx.props;
    const f = field(ctx);
    const value = () => num(f.value(), num(p().min));
    return (
      <View>
        <View class="flex-row justify-between gap-2">
          <Caption title={f.label()} />
          <Caption title={String(value()) + str(p().unit)} />
        </View>
        <Slider
          accessibilityLabel={f.label()}
          value={value()}
          min={num(p().min)}
          max={num(p().max, 100)}
          step={num(p().step, 1)}
          disabled={f.disabled()}
          onChange={({ value }) => f.change(Array.isArray(value) ? value[0] : value)}
          trackStyle={{ height: spacing.rowMinHeight, justifyContent: 'center' }}
          indicatorStyle={{ height: 6, borderRadius: 3, backgroundColor: token('inline-command') }}
          rangeStyle={{ borderRadius: 3, backgroundColor: token('primary') }}
          thumbStyle={{
            width: 22,
            height: 22,
            borderRadius: 11,
            backgroundColor: token('primary'),
          }}
        />
      </View>
    );
  },
  Button(ctx) {
    const p = ctx.props;
    const variant = () => {
      const v = p().variant;
      if (v === 'danger') return 'destructiveFilled';
      if (v === 'ghost') return 'quiet';
      if (v === 'secondary' || v === 'outline') return 'secondary';
      return 'primary';
    };
    return (
      <ActionButton
        title={str(p().label)}
        variant={variant()}
        compact={p().size === 'sm'}
        minHeight={p().size === 'sm' ? spacing.rowMinHeight : undefined}
        disabled={Boolean(p().disabled)}
        onPress={() => ctx.emit('press')}
      />
    );
  },
  Pagination(ctx) {
    const f = field(ctx, 'page');
    const total = () => Math.max(1, Math.round(num(ctx.props().totalPages, 1)));
    const page = () => Math.max(1, Math.min(total(), Math.round(num(f.value(), 1))));
    return (
      <View class="flex-row items-center justify-between gap-2">
        <ActionButton
          title=""
          icon="chevronLeft"
          accessibilityLabel={tr('Previous page')}
          variant="quiet"
          disabled={page() <= 1}
          onPress={() => f.change(page() - 1)}
        />
        <Caption title={tr('Page {page} of {total}', { page: page(), total: total() })} />
        <ActionButton
          title=""
          icon="chevronRight"
          accessibilityLabel={tr('Next page')}
          variant="quiet"
          disabled={page() >= total()}
          onPress={() => f.change(page() + 1)}
        />
      </View>
    );
  },
  ConfirmInput(ctx) {
    const p = ctx.props;
    const bound = useBoundField(ctx.bindings, 'value', () => undefined);
    function answer(ok: boolean) {
      bound.write(ok);
      ctx.emit(ok ? 'confirm' : 'cancel');
    }
    return (
      <View class="gap-3">
        <Caption title={str(p().message)} />
        <View class="flex-row flex-wrap justify-end gap-2">
          <ActionButton
            title={str(p().cancelLabel) || tr('Cancel')}
            variant="quiet"
            onPress={() => answer(false)}
          />
          <ActionButton title={str(p().confirmLabel) || tr('Done')} onPress={() => answer(true)} />
        </View>
      </View>
    );
  },
} satisfies SpecComponentRegistry;
