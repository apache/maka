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
import { useEffect, useMemo, useState } from 'react';
import { ApiError, type MakaServerApi, type SharedConfigSnapshot } from '../lib/api';

export function ConfigView(props: {
  api: MakaServerApi;
  onToast: (message: string) => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const [revision, setRevision] = useState<number>(0);
  const [savedText, setSavedText] = useState('');
  const [text, setText] = useState('');
  const [loading, setLoading] = useState(true);
  const [loadFailed, setLoadFailed] = useState(false);
  const [publishing, setPublishing] = useState(false);
  const [error, setError] = useState('');
  const [conflictRev, setConflictRev] = useState<number | null>(null);

  const load = async () => {
    setLoading(true);
    setLoadFailed(false);
    setError('');
    setConflictRev(null);
    try {
      const snapshot = await props.api.latestConfig();
      const formatted = JSON.stringify(snapshot?.config ?? {}, null, 2);
      setRevision(snapshot?.revision ?? 0);
      setSavedText(formatted);
      setText(formatted);
    } catch (cause) {
      setLoadFailed(true);
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load();
  }, [props.api]);

  const parsed = useMemo(() => {
    if (!text.trim()) return { ok: false as const, error: '' };
    try {
      const value = JSON.parse(text) as SharedConfigSnapshot['config'];
      if (!value || typeof value !== 'object' || Array.isArray(value)) {
        return { ok: false as const, error: props.tr('Invalid JSON') };
      }
      return { ok: true as const, value };
    } catch (cause) {
      return {
        ok: false as const,
        error: cause instanceof Error ? cause.message : props.tr('Invalid JSON'),
      };
    }
  }, [text, props.tr]);

  const dirty = text !== savedText || conflictRev !== null;

  const publish = async (expectedRevision = conflictRev ?? revision) => {
    if (!parsed.ok || publishing || !dirty) return;
    const submittedText = text;
    setPublishing(true);
    setError('');
    setConflictRev(null);
    try {
      const result = await props.api.publishConfig(expectedRevision, parsed.value);
      const normalized = JSON.stringify(parsed.value, null, 2);
      setRevision(result.revision);
      setSavedText(normalized);
      // Only reformat the editor if the user has not kept typing during publish.
      setText((current) => (current === submittedText ? normalized : current));
      props.onToast(props.tr('Config published.'));
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 409 && cause.actualRevision !== undefined) {
        setConflictRev(cause.actualRevision);
        setError(
          props.tr('Config changed on server (revision {rev}). Reload to merge.', {
            rev: cause.actualRevision,
          }),
        );
      } else {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      setPublishing(false);
    }
  };

  const counts = parsed.ok
    ? [
        {
          label: props.tr('Presets'),
          count: Array.isArray(parsed.value.presets) ? parsed.value.presets.length : 0,
        },
        {
          label: props.tr('Skills'),
          count: Array.isArray(parsed.value.skills) ? parsed.value.skills.length : 0,
        },
        {
          label: props.tr('Connections'),
          count: Array.isArray(parsed.value.connectionTemplates)
            ? parsed.value.connectionTemplates.length
            : 0,
        },
        {
          label: props.tr('Aliases'),
          count:
            parsed.value.modelAliases && typeof parsed.value.modelAliases === 'object'
              ? Object.keys(parsed.value.modelAliases).length
              : 0,
        },
      ]
    : [];

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-panel">
      <header className="flex h-12 shrink-0 items-center justify-between gap-3 px-5">
        <div className="flex items-center gap-2.5">
          <h2 className="text-[14px] font-semibold text-ink">{props.tr('Shared config')}</h2>
          {!loading && (
            <span className="rounded-[6px] bg-card px-2 py-0.5 font-mono text-xs text-muted">
              {props.tr('Revision {rev}', { rev: revision })}
            </span>
          )}
        </div>
        <div className="flex items-center gap-2">
          {conflictRev !== null && (
            <button
              type="button"
              onClick={() => void load()}
              className="h-8 rounded-[8px] bg-card px-3 text-[13px] font-medium text-ink hover:bg-card-raised"
            >
              {props.tr('Load server copy')}
            </button>
          )}
          <button
            type="button"
            disabled={loading || publishing || !dirty || !parsed.ok}
            onClick={() => void publish()}
            className="h-8 rounded-[8px] bg-action px-3.5 text-[13px] font-medium text-on-action transition-colors hover:bg-action-hover disabled:bg-pressed disabled:text-muted"
          >
            {publishing
              ? props.tr('Publishing…')
              : conflictRev !== null
                ? props.tr('Publish as rev {rev}', { rev: conflictRev + 1 })
                : props.tr('Publish')}
          </button>
        </div>
      </header>

      <div className="flex min-h-0 flex-1 flex-col px-5 py-5">
        <div className="mx-auto flex min-h-0 w-full max-w-[820px] flex-1 flex-col gap-3">
          {counts.length > 0 && (
            <div className="flex flex-wrap gap-2">
              {counts.map((item) => (
                <div
                  key={item.label}
                  className="inline-flex items-center gap-1.5 rounded-[8px] bg-card px-2.5 py-1 text-xs"
                >
                  <span className="text-muted">{item.label}</span>
                  <span className="font-mono font-medium text-ink">{item.count}</span>
                </div>
              ))}
            </div>
          )}

          {(error || (!loading && !parsed.ok && parsed.error)) && (
            <div
              role="alert"
              className="flex items-center justify-between gap-3 rounded-lg bg-card px-3.5 py-2 text-[13px] text-danger"
            >
              <span>{error || (!parsed.ok ? parsed.error : '')}</span>
              {loadFailed && (
                <button
                  type="button"
                  onClick={() => void load()}
                  className="shrink-0 rounded-md bg-card-raised px-2.5 py-1 text-xs font-medium text-ink hover:bg-pressed"
                >
                  {props.tr('Retry')}
                </button>
              )}
            </div>
          )}

          <textarea
            spellCheck={false}
            value={text}
            disabled={loading}
            onChange={(e) => setText(e.target.value)}
            aria-label={props.tr('Shared config')}
            className="min-h-[320px] w-full flex-1 resize-none rounded-[12px] border border-transparent bg-card p-4 font-mono text-[13px] leading-[1.6] text-ink focus:border-accent focus:outline-none"
          />
        </div>
      </div>
    </div>
  );
}
