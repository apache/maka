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
import hljs from 'highlight.js/lib/core';
import bash from 'highlight.js/lib/languages/bash';
import css from 'highlight.js/lib/languages/css';
import diff from 'highlight.js/lib/languages/diff';
import go from 'highlight.js/lib/languages/go';
import javascript from 'highlight.js/lib/languages/javascript';
import json from 'highlight.js/lib/languages/json';
import python from 'highlight.js/lib/languages/python';
import rust from 'highlight.js/lib/languages/rust';
import shell from 'highlight.js/lib/languages/shell';
import sql from 'highlight.js/lib/languages/sql';
import typescript from 'highlight.js/lib/languages/typescript';
import xml from 'highlight.js/lib/languages/xml';
import yaml from 'highlight.js/lib/languages/yaml';
import { Check, Copy } from 'lucide-react';
import { Fragment, type ReactNode, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';

hljs.registerLanguage('bash', bash);
hljs.registerLanguage('sh', bash);
hljs.registerLanguage('zsh', bash);
hljs.registerLanguage('shell', shell);
hljs.registerLanguage('css', css);
hljs.registerLanguage('diff', diff);
hljs.registerLanguage('go', go);
hljs.registerLanguage('javascript', javascript);
hljs.registerLanguage('js', javascript);
hljs.registerLanguage('json', json);
hljs.registerLanguage('python', python);
hljs.registerLanguage('py', python);
hljs.registerLanguage('rust', rust);
hljs.registerLanguage('rs', rust);
hljs.registerLanguage('sql', sql);
hljs.registerLanguage('typescript', typescript);
hljs.registerLanguage('ts', typescript);
hljs.registerLanguage('tsx', typescript);
hljs.registerLanguage('html', xml);
hljs.registerLanguage('xml', xml);
hljs.registerLanguage('yaml', yaml);
hljs.registerLanguage('yml', yaml);

type HljsNode = string | { scope?: string; children?: HljsNode[] };

function renderHljsNodes(nodes: HljsNode[], prefix: string): ReactNode {
  return nodes.map((node, index) => {
    if (typeof node === 'string') return <Fragment key={`${prefix}-${index}`}>{node}</Fragment>;
    const content = node.children ? renderHljsNodes(node.children, `${prefix}-${index}`) : null;
    if (!node.scope) return <Fragment key={`${prefix}-${index}`}>{content}</Fragment>;
    const classes = node.scope
      .split('.')
      .map((part) => `hljs-${part}`)
      .join(' ');
    return (
      <span key={`${prefix}-${index}`} className={classes}>
        {content}
      </span>
    );
  });
}

function highlightCode(code: string, language: string): ReactNode {
  const lang = language.toLowerCase();
  if (!lang || !hljs.getLanguage(lang)) return code;
  const result = hljs.highlight(code, { language: lang, ignoreIllegals: true }) as unknown as {
    _emitter?: { rootNode?: { children?: HljsNode[] } };
  };
  const children = result._emitter?.rootNode?.children;
  return children ? renderHljsNodes(children, 'h') : code;
}

function CodeBlock({
  code,
  language,
  copyLabel,
  copiedLabel,
}: {
  code: string;
  language: string;
  copyLabel: string;
  copiedLabel: string;
}) {
  const [copied, setCopied] = useState(false);
  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      // Clipboard write unavailable.
    }
  };

  return (
    <div className="my-3 overflow-hidden rounded-lg bg-card">
      <div className="flex items-center justify-between border-b border-line px-3 py-1.5 text-xs text-muted">
        <span className="font-mono">{language || 'text'}</span>
        <button
          type="button"
          onClick={() => void handleCopy()}
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-muted transition-colors hover:bg-card-raised hover:text-ink"
        >
          {copied ? (
            <Check className="h-3.5 w-3.5 text-success" />
          ) : (
            <Copy className="h-3.5 w-3.5" />
          )}
          <span>{copied ? copiedLabel : copyLabel}</span>
        </button>
      </div>
      <pre className="m-0 overflow-x-auto px-3 py-2.5 font-mono text-[13px] leading-[1.55] text-ink">
        <code>{highlightCode(code, language)}</code>
      </pre>
    </div>
  );
}

export function Markdown({
  content,
  copyLabel,
  copiedLabel,
}: {
  content: string;
  copyLabel: string;
  copiedLabel: string;
}) {
  return (
    <div className="maka-md text-[14px] leading-[1.65] text-ink [&>*:first-child]:mt-0 [&>*:last-child]:mb-0">
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          h1: ({ children }) => (
            <h1 className="mt-5 mb-2 text-[18px] font-semibold tracking-[-0.015em] text-ink">
              {children}
            </h1>
          ),
          h2: ({ children }) => (
            <h2 className="mt-4 mb-2 text-[16px] font-semibold tracking-[-0.01em] text-ink">
              {children}
            </h2>
          ),
          h3: ({ children }) => (
            <h3 className="mt-3 mb-1.5 text-[14px] font-semibold text-ink">{children}</h3>
          ),
          p: ({ children }) => <p className="my-2.5 text-ink">{children}</p>,
          ul: ({ children }) => <ul className="my-2.5 list-disc space-y-1 pl-5">{children}</ul>,
          ol: ({ children }) => <ol className="my-2.5 list-decimal space-y-1 pl-5">{children}</ol>,
          li: ({ children }) => <li className="text-ink">{children}</li>,
          blockquote: ({ children }) => (
            <blockquote className="my-3 border-l-2 border-line pl-3 text-secondary">
              {children}
            </blockquote>
          ),
          a: ({ href, children }) => (
            <a
              href={href}
              target="_blank"
              rel="noopener noreferrer"
              className="text-accent-text underline decoration-accent/40 underline-offset-2 hover:decoration-accent"
            >
              {children}
            </a>
          ),
          table: ({ children }) => (
            <div className="my-3 overflow-x-auto rounded-lg border border-line">
              <table className="w-full border-collapse text-left text-[13px]">{children}</table>
            </div>
          ),
          th: ({ children }) => (
            <th className="border-b border-line bg-card px-3 py-1.5 font-medium text-secondary">
              {children}
            </th>
          ),
          td: ({ children }) => <td className="border-b border-line px-3 py-1.5">{children}</td>,
          pre: ({ children }) => <>{children}</>,
          code: ({ className, children }) => {
            const match = /language-([\w-]+)/.exec(className ?? '');
            const raw = String(children).replace(/\n$/, '');
            const isBlock = Boolean(match) || raw.includes('\n');
            if (isBlock) {
              return (
                <CodeBlock
                  code={raw}
                  language={match?.[1] ?? ''}
                  copyLabel={copyLabel}
                  copiedLabel={copiedLabel}
                />
              );
            }
            return (
              <code className="rounded bg-card px-1.5 py-0.5 font-mono text-[12.5px] text-ink">
                {children}
              </code>
            );
          },
        }}
      >
        {content}
      </ReactMarkdown>
    </div>
  );
}
