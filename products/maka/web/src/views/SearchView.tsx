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
import { snippetRuns, type MirrorSearch, type SessionRef } from '@shared/makaServer';
import { Search, X } from 'lucide-react';
import { type FormEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { MakaServerApi } from '../lib/api';

export function SearchView(props: {
  api: MakaServerApi;
  hostName: (rootId: string) => string;
  onOpenSession: (ref: SessionRef) => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const reader = useMemo(() => props.api.mirrorReader(), [props.api]);
  const [query, setQuery] = useState('');
  const [submitted, setSubmitted] = useState('');
  const [hits, setHits] = useState<MirrorSearch['hits']>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const gen = useRef(0);

  const trRef = useRef(props.tr);
  trRef.current = props.tr;

  const runSearch = useCallback(
    async (text: string) => {
      const trimmed = text.trim();
      const id = ++gen.current;
      if (!trimmed) {
        setSubmitted('');
        setHits([]);
        setError('');
        setBusy(false);
        return;
      }
      setSubmitted(trimmed);
      setBusy(true);
      setError('');
      try {
        let reply = await reader({ kind: 'search', query: trimmed });
        if (id !== gen.current) return;
        if (reply.kind === 'changed') {
          reply = await reader({ kind: 'search', query: trimmed });
          if (id !== gen.current) return;
        }
        if (reply.kind === 'ready') {
          setHits((reply.value as MirrorSearch).hits);
        } else if (reply.kind === 'too_large') {
          setError(trRef.current('A message exceeds the mirror page limit.'));
        }
      } catch (cause) {
        if (id === gen.current) {
          setError(
            cause instanceof Error
              ? cause.message
              : trRef.current('Could not load offline conversations.'),
          );
        }
      } finally {
        if (id === gen.current) setBusy(false);
      }
    },
    [reader],
  );

  useEffect(() => {
    const trimmed = query.trim();
    if (!trimmed) {
      void runSearch('');
      return;
    }
    const timer = window.setTimeout(() => {
      void runSearch(trimmed);
    }, 200);
    return () => window.clearTimeout(timer);
  }, [query, runSearch]);

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    void runSearch(query);
  };

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-panel">
      <header className="flex h-12 shrink-0 items-center px-5">
        <h2 className="text-[14px] font-semibold text-ink">{props.tr('Search')}</h2>
      </header>

      <div className="min-h-0 flex-1 overflow-y-auto px-5 py-6">
        <div className="mx-auto w-full max-w-[720px] space-y-5">
          <form onSubmit={handleSubmit} className="relative flex items-center">
            <Search className="pointer-events-none absolute left-3 h-4 w-4 text-muted" />
            <input
              type="search"
              enterKeyHint="search"
              autoFocus
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={props.tr('Search across computers')}
              className="h-11 w-full rounded-[12px] border border-transparent bg-card pr-11 pl-9 text-[14px] text-ink placeholder:text-muted/70 focus:border-accent focus:outline-none md:h-10 md:pr-9"
            />
            {query && (
              <button
                type="button"
                aria-label={props.tr('Close')}
                onClick={() => {
                  setQuery('');
                  void runSearch('');
                }}
                className="absolute right-0 inline-flex h-11 w-11 items-center justify-center rounded-lg text-muted hover:bg-card-raised hover:text-ink md:right-1.5 md:h-7 md:w-7"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </form>

          {error && (
            <div role="alert" className="rounded-lg bg-card px-3.5 py-2.5 text-[13px] text-danger">
              {error}
            </div>
          )}

          {submitted && !busy && !error && hits.length === 0 && (
            <div className="py-10 text-center text-[13px] text-muted">
              {props.tr('No matching conversations.')}
            </div>
          )}

          <div className="space-y-1">
            {hits.map((hit) => {
              const runs = snippetRuns(hit.snippet);
              return (
                <button
                  key={`${hit.rootId}:${hit.sessionId}`}
                  type="button"
                  onClick={() =>
                    props.onOpenSession({
                      rootId: hit.rootId,
                      sessionId: hit.sessionId,
                      kind: hit.kind,
                    })
                  }
                  className="block w-full rounded-[12px] px-3.5 py-2.5 text-left transition-colors hover:bg-card"
                >
                  <div className="flex min-w-0 items-center justify-between gap-2">
                    <span className="min-w-0 truncate text-[14px] font-medium text-ink">
                      {hit.title}
                    </span>
                    <span className="shrink-0 text-xs text-muted">
                      {props.hostName(hit.rootId)}
                    </span>
                  </div>
                  <div className="mt-1 line-clamp-2 text-[13px] text-muted">
                    {runs.map((run, index) =>
                      run.matched ? (
                        <strong key={index} className="font-semibold text-ink">
                          {run.text}
                        </strong>
                      ) : (
                        <span key={index}>{run.text}</span>
                      ),
                    )}
                  </div>
                </button>
              );
            })}
          </div>
        </div>
      </div>
    </div>
  );
}
