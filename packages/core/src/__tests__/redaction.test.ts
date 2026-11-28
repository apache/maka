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

import assert from 'node:assert/strict';
import { formatWithOptions } from 'node:util';
import { describe, test } from 'node:test';
import {
  generalizedErrorMessage,
  generalizedErrorMessageForLocale,
  redactSecrets,
} from '../redaction.js';

describe('redactSecrets', () => {
  test('masks whole quoted assignments without consuming adjacent diagnostics', () => {
    const cases = [
      [
        'password="correct horse battery staple" next=visible',
        'password="[redacted]" next=visible',
      ],
      [
        "client_secret: 'two secret words' next=visible",
        "client_secret: '[redacted]' next=visible",
      ],
      [
        String.raw`password="a \"quoted\" secret" next=visible`,
        'password="[redacted]" next=visible',
      ],
      ["password='first\nsecond' next=visible", "password='[redacted]' next=visible"],
      ['AWS_SECRET_ACCESS_KEY="two secret words"', 'AWS_SECRET_ACCESS_KEY="[redacted]"'],
      ['label="two visible words" next=visible', 'label="two visible words" next=visible'],
    ];
    for (const [input, expected] of cases) {
      assert.equal(redactSecrets(input), expected);
    }
  });

  test('masks complete quoted secrets nested in harmless diagnostic values', () => {
    const cases = [
      [`label="token='abc def'" next=visible`, `label="token='[redacted]'" next=visible`],
      [`label='password="abc def"' next=visible`, `label='password="[redacted]"' next=visible`],
      [`outer="note: token='first\nsecond'"`, `outer="note: token='[redacted]'"`],
      [
        `label="token='abc def' password='ghi jkl'"`,
        `label="token='[redacted]' password='[redacted]'"`,
      ],
      [`label="token='' next=visible"`, `label="token='[redacted]' next=visible"`],
      [
        `label="token='abc def'" password='ghi jkl'`,
        `label="token='[redacted]'" password='[redacted]'`,
      ],
    ];
    for (const [input, expected] of cases) {
      assert.equal(redactSecrets(input), expected);
      assert.equal(redactSecrets(expected), expected);
      assert.deepEqual(JSON.parse(redactSecrets(JSON.stringify({ message: input }))), {
        message: expected,
      });
    }
  });

  test('masks bearer tokens and provider key prefixes', () => {
    const text = redactSecrets(
      'Authorization: Bearer sk-live-secret-token-value Proxy-Authorization: Basic opaque-proxy-value and ghp_abcdefghijklmnopqrstuvwxyz',
    );
    const inspected = redactSecrets(
      formatWithOptions(
        { colors: false },
        {
          authorization: 'Bearer inspected-secret-value',
          'Proxy-Authorization': 'Basic inspected-proxy-secret',
          proxyAuthorization: 'Token inspected-camel-secret',
        },
      ),
    );

    assert.equal(text.includes('sk-live-secret-token-value'), false);
    assert.equal(text.includes('opaque-proxy-value'), false);
    assert.equal(text.includes('ghp_abcdefghijklmnopqrstuvwxyz'), false);
    assert.match(text, /Authorization: Bearer \[redacted\]/);
    assert.match(text, /Proxy-Authorization: Basic \[redacted\]/);
    assert.equal(inspected.includes('inspected-secret-value'), false);
    assert.equal(inspected.includes('inspected-proxy-secret'), false);
    assert.equal(inspected.includes('inspected-camel-secret'), false);
    assert.match(inspected, /authorization: 'Bearer \[redacted\]'/);
    assert.match(inspected, /'Proxy-Authorization': 'Basic \[redacted\]'/);
    assert.match(inspected, /proxyAuthorization: 'Token \[redacted\]'/);
  });

  test('preserves credential labels while opting raw diagnostics into bearer redaction', () => {
    assert.equal(redactSecrets('Bearer token (required)'), 'Bearer token (required)');
    const diagnostic = JSON.stringify({ message: 'Bearer opaque-session-token' });
    assert.deepEqual(JSON.parse(redactSecrets(diagnostic, { standaloneBearer: true })), {
      message: 'Bearer [redacted]',
    });
  });

  test('masks the rest of an interrupted quoted credential', () => {
    for (const quote of ['"', "'"]) {
      for (const suffix of ['', '\\']) {
        assert.equal(
          redactSecrets(`password=${quote}private words${suffix}`),
          'password=[redacted]',
        );
      }
    }
  });

  test('masks standalone bearer values', () => {
    const text = redactSecrets('prefix Bearer opaque-session-token suffix', {
      standaloneBearer: true,
    });

    assert.equal(text, 'prefix Bearer [redacted] suffix');
    assert.equal(text.includes('opaque-session-token'), false);
  });

  test('applies bounded text patterns to top-level JSON number primitives', () => {
    assert.equal(redactSecrets('1234567890123456789012345678901234567890'), '[redacted]');
  });

  test('replaces bare provider tokens entirely, echoing no part of the match', () => {
    const cases = [
      'token sk-abc12345 done',
      'token sk-ant-abc12345 done',
      'token AIza0123456789_ABCdefGHIjkl done',
      'token ghp_0123456789abcdefghij done',
      'token github_pat_11ABCDEFG0abcdefghijklmnop_qrstuvwxyz0123456789ABCD done',
      'token xoxb-0123456789abcdef done',
      'token 0123456789abcdef0123456789abcdef01234567 done',
    ];
    for (const text of cases) {
      assert.equal(redactSecrets(text), 'token [redacted] done');
    }
  });

  test('masks only sensitive URL query values', () => {
    const text = redactSecrets(
      'https://api.example.test/models?model=x&api_key=secret-value&timeout=30',
    );

    assert.match(text, /https:\/\/api\.example\.test\/models\?model=x/);
    assert.match(text, /api_key=\[redacted\]/);
    assert.match(text, /timeout=30/);
    assert.equal(text.includes('secret-value'), false);
  });

  test('masks URL userinfo credentials without swallowing host or path', () => {
    const cases: Array<[string, string]> = [
      [
        'https://myuser:glpat-AbCdEf12345XyZ@gitlab.com/team/repo.git',
        'https://[redacted]@gitlab.com/team/repo.git',
      ],
      [
        'https://alice:hunter2@internal.example.com/repo.git',
        'https://[redacted]@internal.example.com/repo.git',
      ],
      [
        'https://alice:ATBBxyz123abc456@bitbucket.org/team/repo.git',
        'https://[redacted]@bitbucket.org/team/repo.git',
      ],
      [
        'fatal: unable to access https://deploy:s3cretP@ss@git.corp.example/x.git/: 403',
        'fatal: unable to access https://[redacted]@git.corp.example/x.git/: 403',
      ],
      ['https://user@host.example/team/repo.git', 'https://[redacted]@host.example/team/repo.git'],
      [
        'origin https://alice:hunter2@internal.example.com/repo.git (fetch)',
        'origin https://[redacted]@internal.example.com/repo.git (fetch)',
      ],
      [
        'see https://alice:hunter2@internal.example.com/repo.git.',
        'see https://[redacted]@internal.example.com/repo.git.',
      ],
      [
        'clone (https://alice:hunter2@internal.example.com/repo.git)',
        'clone (https://[redacted]@internal.example.com/repo.git)',
      ],
    ];
    for (const [input, expected] of cases) {
      assert.equal(redactSecrets(input), expected);
    }
    assert.equal(
      redactSecrets('https://api.example.com/v1?token=abc123'),
      'https://api.example.com/v1?token=[redacted]',
    );
    assert.equal(
      redactSecrets('https://ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789@github.com/o/r.git'),
      'https://[redacted]@github.com/o/r.git',
    );
    assert.equal(
      redactSecrets('https://alice:hunter2@api.example.com/v1?token=abc123'),
      'https://[redacted]@api.example.com/v1?token=[redacted]',
    );
    // Negatives: bare https://host must not swallow a later @ across spaces/newlines/quotes.
    assert.equal(
      redactSecrets('see https://example.com and mail bob@corp.com'),
      'see https://example.com and mail bob@corp.com',
    );
    assert.equal(
      redactSecrets('Fetching https://registry.example.com\nContact: support@example.com for help'),
      'Fetching https://registry.example.com\nContact: support@example.com for help',
    );
    assert.equal(
      redactSecrets('{"url":"https://example.com","contact":"me@corp.com"}'),
      '{"url":"https://example.com","contact":"me@corp.com"}',
    );
  });

  test('masks quoted sensitive object keys in serialized JSON', () => {
    const text = redactSecrets(
      JSON.stringify({
        authorization: 'Bearer opaque-session-value',
        apiKey: 'plain-provider-key',
        password: 'correct-horse-battery-staple',
        nested: {
          accessToken: 'nested-token-value',
        },
        keep: 'visible',
      }),
    );

    assert.match(text, /"authorization":"\[redacted\]"/);
    assert.match(text, /"apiKey":"\[redacted\]"/);
    assert.match(text, /"password":"\[redacted\]"/);
    assert.match(text, /"accessToken":"\[redacted\]"/);
    assert.match(text, /"keep":"visible"/);
    assert.equal(text.includes('opaque-session-value'), false);
    assert.equal(text.includes('plain-provider-key'), false);
    assert.equal(text.includes('correct-horse-battery-staple'), false);
    assert.equal(text.includes('nested-token-value'), false);
  });

  test('redacts original string leaves without crossing serialized JSON boundaries', () => {
    const text = redactSecrets(
      JSON.stringify({
        assignment: 'review note\npassword=dummy-value\nrun visible',
        request: 'Authorization: Bearer opaque-value\nnext visible',
      }),
    );

    assert.deepEqual(JSON.parse(text), {
      assignment: 'review note\npassword=[redacted]\nrun visible',
      request: 'Authorization: Bearer [redacted]\nnext visible',
    });
  });

  test('masks common compound credential keys', () => {
    const text = redactSecrets(
      JSON.stringify({
        client_secret: 'client-value',
        refreshToken: 'refresh-value',
        private_key: 'private-value',
        session_token: 'session-value',
        service_account_key: 'service-account-value',
        ssh_key: 'ssh-key-value',
        ssh_private_key: 'ssh-value',
        credentials: 'credential-value',
        cache_key: 'cached-result',
        idempotencyKey: 'request-deduplication',
        issue_key: 'ISSUE-1359',
        keyboard: 'ordinary-keyboard',
        objectKey: 'approval-target',
        public_key: 'published-material',
        tokenCount: 42,
      }),
    );

    assert.doesNotMatch(
      text,
      /client-value|refresh-value|private-value|session-value|service-account-value|ssh-key-value|ssh-value|credential-value/,
    );
    assert.deepEqual(JSON.parse(text), {
      client_secret: '[redacted]',
      refreshToken: '[redacted]',
      private_key: '[redacted]',
      session_token: '[redacted]',
      service_account_key: '[redacted]',
      ssh_key: '[redacted]',
      ssh_private_key: '[redacted]',
      credentials: '[redacted]',
      cache_key: 'cached-result',
      idempotencyKey: 'request-deduplication',
      issue_key: 'ISSUE-1359',
      keyboard: 'ordinary-keyboard',
      objectKey: 'approval-target',
      public_key: 'published-material',
      tokenCount: 42,
    });
  });

  test('masks compound credential assignments without changing authorization schemes', () => {
    const text = redactSecrets(
      'ssh_private_key=ssh-value sessionToken=session-value service-account-key=service-value Authorization: Basic basic-value Proxy-Authorization: Bearer proxy-value issue_key=ISSUE-1359 objectKey=target',
    );

    assert.equal(
      text,
      'ssh_private_key=[redacted] sessionToken=[redacted] service-account-key=[redacted] Authorization: Basic [redacted] Proxy-Authorization: Bearer [redacted] issue_key=ISSUE-1359 objectKey=target',
    );
  });

  test('does not consume a trailing command after a quoted review comment', () => {
    assert.equal(
      redactSecrets('# " review note\npassword=dummy-value\npython deploy.py --target production'),
      '# " review note\npassword=[redacted]\npython deploy.py --target production',
    );
  });

  test('masks sensitive assignments nested in a harmless assignment value', () => {
    const cases: Array<[string, string]> = [
      [
        'Config excerpt: password=FAKE-not-a-real-password-000',
        'Config excerpt: password=[redacted]',
      ],
      ['note: token=FAKE-token-value', 'note: token=[redacted]'],
      ['summary=api_key: FAKE-api-key-value', 'summary=api_key: [redacted]'],
      ['user=alice;password=FAKE-password', 'user=alice;password=[redacted]'],
      ['excerpt: "client_secret=FAKE-secret" done', 'excerpt: "client_secret=[redacted]" done'],
      ['a=b:c=password=FAKE-password', 'a=b:c=password=[redacted]'],
      ['flags: --password=FAKE-password', 'flags: --password=[redacted]'],
      ['note: password=token=FAKE-token', 'note: password=[redacted]'],
    ];
    for (const [input, expected] of cases) {
      assert.equal(redactSecrets(input), expected);
      assert.equal(redactSecrets(expected), expected);
    }
  });

  test('keeps harmless assignment values without a nested sensitive assignment', () => {
    for (const text of [
      'excerpt: plain text',
      'ratio=1:2',
      'time=12:30:00 mode=a:b=c',
      'url=https://example.com/docs:intro?page=2',
      'note: cache-key=cached-result issue_key=ISSUE-1359',
    ]) {
      assert.equal(redactSecrets(text), text);
    }
  });

  test('leaves a sensitive key without a value unchanged', () => {
    for (const text of [
      'password=',
      'note: token: ',
      'excerpt: api_key="',
      'password=\nnext line',
    ]) {
      assert.equal(redactSecrets(text), text);
    }
  });

  test('masks the assignment that a sensitive key without a value takes as its value', () => {
    const cases: Array<[string, string]> = [
      [
        'env: API_TOKEN= DB_PASSWORD="FAKE-not-a-real-password-000"',
        'env: API_TOKEN= [redacted]"[redacted]"',
      ],
      [
        "Usage: --token= --password='FAKE-not-a-real-password-000'",
        "Usage: --token= [redacted]'[redacted]'",
      ],
      ['note: password: token: FAKE-not-a-real-token-000', 'note: password: [redacted] [redacted]'],
    ];
    for (const [input, expected] of cases) {
      assert.equal(redactSecrets(input), expected);
      assert.equal(redactSecrets(expected), expected);
    }
  });

  test('scans long harmless assignment values within a bounded CPU budget', () => {
    const started = process.cpuUsage();
    for (const text of [
      `note: ${'a:'.repeat(100_000)}`,
      `data=${'a-'.repeat(100_000)}`,
      `blob=${'Z'.repeat(200_000)}==`,
      'a-'.repeat(100_000),
      `label="${'a='.repeat(100_000)}visible"`,
      `label="${'x=\"'.repeat(30_000)}visible`,
    ]) {
      assert.equal(redactSecrets(text), text);
    }
    const { user, system } = process.cpuUsage(started);
    const cpuMs = (user + system) / 1_000;
    // Rescanning the rest of the value per nested key or per hyphen, retrying a
    // key at every hyphen of a bare run, or splitting a long uppercase key with
    // backtracking takes seconds to tens of seconds. Count this process's CPU
    // time so being descheduled on a busy CI runner does not spend the budget.
    assert.ok(cpuMs < 5_000, `scanned in ${cpuMs}ms CPU, which must not rescan the value`);
  });

  test('preserves own __proto__ data properties while redacting serialized JSON', () => {
    const redacted = JSON.parse(
      redactSecrets(
        '{"__proto__":{"password":"prototype-secret","keep":"visible"},"apiKey":"api-secret"}',
      ),
    );

    assert.equal(Object.hasOwn(redacted, '__proto__'), true);
    assert.deepEqual(redacted, {
      ['__proto__']: {
        password: '[redacted]',
        keep: 'visible',
      },
      apiKey: '[redacted]',
    });
  });

  test('handles a large batch of malformed sensitive assignment indexes in bounded time', {
    timeout: 15_000,
  }, () => {
    const malformed = 'token['.repeat(50_000);

    assert.equal(redactSecrets(malformed), malformed);
  });

  test('masks standard secret access key names without owning arbitrary access keys', () => {
    const json = redactSecrets(
      JSON.stringify({
        awsSecretAccessKey: 'aws-secret',
        secretAccessKey: 'standard-secret',
        AWS_SECRET_ACCESS_KEY: 'environment-secret',
        accessKey: 'ordinary-access-key',
      }),
    );

    assert.deepEqual(JSON.parse(json), {
      awsSecretAccessKey: '[redacted]',
      secretAccessKey: '[redacted]',
      AWS_SECRET_ACCESS_KEY: '[redacted]',
      accessKey: 'ordinary-access-key',
    });
    assert.equal(
      redactSecrets(
        'awsSecretAccessKey=aws-secret secretAccessKey:standard-secret AWS_SECRET_ACCESS_KEY="environment-secret" accessKey=ordinary-access-key',
      ),
      'awsSecretAccessKey=[redacted] secretAccessKey:[redacted] AWS_SECRET_ACCESS_KEY="[redacted]" accessKey=ordinary-access-key',
    );
  });

  test('masks space-separated AWS CLI secret access key values', () => {
    assert.equal(
      redactSecrets(
        "aws configure set aws_secret_access_key aws-config-secret && aws s3 cp . s3://bucket --secret-access-key 'aws-flag-secret'",
      ),
      "aws configure set aws_secret_access_key [redacted] && aws s3 cp . s3://bucket --secret-access-key '[redacted]'",
    );
    assert.equal(
      redactSecrets('aws configure set aws_secret_access_key "quoted-secret"'),
      'aws configure set aws_secret_access_key "[redacted]"',
    );
  });

  test('masks AWS secrets across POSIX line continuations', () => {
    assert.equal(
      redactSecrets(
        'aws configure set aws_secret_access_key \\\nconfig-secret\nAWS_SECRET_ACCESS_KEY=\\\nenvironment-secret',
      ),
      'aws configure set aws_secret_access_key \\\n[redacted]\nAWS_SECRET_ACCESS_KEY=\\\n[redacted]',
    );
    assert.equal(
      redactSecrets('aws s3 cp . s3://bucket --secret-access-key flag-\\\nsecret'),
      'aws s3 cp . s3://bucket --secret-access-key [redacted]',
    );
    assert.equal(
      redactSecrets('AWS_SECRET_ACCESS_KEY\\\n=environment-secret'),
      'AWS_SECRET_ACCESS_KEY\\\n=[redacted]',
    );
    assert.equal(
      redactSecrets(
        'aws configure set aws_secret_access_\\\nkey config-secret && tool --secret-access-\\\r\nkey flag-secret && AWS_SECRET_ACCESS_\\\nKEY=environment-secret',
      ),
      'aws configure set aws_secret_access_\\\nkey [redacted] && tool --secret-access-\\\r\nkey [redacted] && AWS_SECRET_ACCESS_\\\nKEY=[redacted]',
    );
  });

  test('does not mask similar non-secret AWS CLI tokens', () => {
    const text =
      'aws configure set region us-east-1; aws configure set my_aws_secret_access_\\\nkey visible; tool --secret-access-key-\\\r\nfile credentials.txt; AWS_SECRET_ACCESS_KEY_\\\nFILE=visible';

    assert.equal(redactSecrets(text), text);
  });

  test('masks escaped and non-string sensitive JSON values structurally', () => {
    const text = redactSecrets(
      JSON.stringify({
        password: 'abc"def\\ghi',
        token: 12345,
        secret: { raw: 'object value should not leak' },
        keep: 'visible',
      }),
    );

    assert.match(text, /"password":"\[redacted\]"/);
    assert.match(text, /"token":"\[redacted\]"/);
    assert.match(text, /"secret":"\[redacted\]"/);
    assert.match(text, /"keep":"visible"/);
    assert.equal(text.includes('abc'), false);
    assert.equal(text.includes('def'), false);
    assert.equal(text.includes('object value should not leak'), false);
  });
});

describe('generalizedErrorMessageForLocale', () => {
  test('renders the same classification in each locale and the fallback when none matches', () => {
    const timeout = new Error('request timeout after 30s');
    assert.equal(generalizedErrorMessageForLocale(timeout, 'fallback', 'en'), 'Request timed out');
    assert.equal(generalizedErrorMessageForLocale(timeout, 'fallback', 'zh-CN'), '请求超时');
    assert.equal(
      generalizedErrorMessageForLocale(new Error('unclassified'), '操作失败', 'zh-CN'),
      '操作失败',
    );
  });

  test('classifies Chromium network stack error codes as network errors', () => {
    for (const raw of [
      'net::ERR_CONNECTION_RESET',
      'net::ERR_NAME_NOT_RESOLVED',
      'net::ERR_CONNECTION_REFUSED',
      'net::ERR_INTERNET_DISCONNECTED',
    ]) {
      assert.equal(generalizedErrorMessage(new Error(raw)), 'Network error');
      assert.equal(
        generalizedErrorMessageForLocale(new Error(raw), 'fallback', 'zh-CN'),
        '网络错误',
      );
      assert.equal(
        generalizedErrorMessageForLocale(new Error(raw), 'fallback', 'zh-TW'),
        '網路錯誤',
      );
    }
  });
});

describe('generalizedErrorMessage', () => {
  test('classifies provider failures without exposing secret-bearing input', () => {
    for (const [raw, expected] of [
      ['401 Authorization: Bearer sk-live-secret-token-value', 'Authentication failed'],
      ['403 {"error":"bad key","api_key":"sk-live-secret-token-value"}', 'Authentication failed'],
      ['429 Authorization: Bearer sk-live-secret-token-value', 'Rate limit exceeded'],
      ['fetch failed ECONNREFUSED token=secret', 'Network error'],
    ]) {
      const message = generalizedErrorMessage(new Error(raw));
      assert.equal(message, expected);
      assert.doesNotMatch(message, /sk-live-secret-token-value|token=secret/);
    }
  });

  test('does not mistake runtime authority errors for authentication failures', () => {
    assert.equal(
      generalizedErrorMessage(
        new Error('Conversation copy contains durable runtime authority facts'),
        'Conversation copy failed',
      ),
      'Conversation copy failed',
    );
  });

  test('does not mistake builder update metadata 404s for authentication failures', () => {
    const error = new Error(`404 Not Found
Please double check that your authentication token is correct. Due to security reasons, actual status maybe not reported, but 404.`);
    Object.assign(error, { code: 'ERR_UPDATER_CHANNEL_FILE_NOT_FOUND' });

    assert.equal(
      generalizedErrorMessage(error, 'Update metadata is unavailable'),
      'Update metadata is unavailable',
    );
    assert.equal(
      generalizedErrorMessageForLocale(error, '更新元数据不可用', 'zh-CN'),
      '更新元数据不可用',
    );
  });

  test('recognizes provider authentication error spellings', () => {
    for (const message of [
      'AuthenticationError',
      'OAuth2 token expired',
      'User is not authorized',
      'Please authenticate',
      'authToken is missing',
    ]) {
      assert.equal(generalizedErrorMessage(new Error(message)), 'Authentication failed');
    }
  });
});

describe('generalizedErrorMessageForLocale zh-CN', () => {
  test('maps provider failures to Chinese categories without leaking secrets', () => {
    for (const [raw, expected] of [
      ['Request timeout after 30s', '请求超时'],
      ['HTTP 429 Too Many Requests', '触发模型速率限制'],
      ['OpenAI rate limit reached for model gpt-4', '触发模型速率限制'],
      ['rate exceeded', '触发模型速率限制'],
      ['401 Unauthorized', '鉴权失败'],
      ['HTTP 403 forbidden', '鉴权失败'],
      ['Authentication failed', '鉴权失败'],
      ['HTTP 500 Internal Server Error', '模型服务返回错误'],
      ['Provider returned 503', '模型服务返回错误'],
      ['Bad gateway 502', '模型服务返回错误'],
      ['fetch failed', '网络错误'],
      ['ECONNREFUSED', '网络错误'],
      ['ENOTFOUND api.example.test', '网络错误'],
      ['network unreachable', '网络错误'],
      ['something weird happened', '操作失败'],
      ['401 Authorization: Bearer sk-live-secret-token-value', '鉴权失败'],
    ]) {
      const message = generalizedErrorMessageForLocale(new Error(raw), '操作失败', 'zh-CN');
      assert.equal(message, expected);
      assert.match(message, /[一-鿿]/);
      assert.doesNotMatch(message, /sk-live-secret-token-value/);
    }
    assert.equal(
      generalizedErrorMessageForLocale('non-Error string input', '操作失败', 'zh-CN'),
      '操作失败',
    );
  });

  test('uses a caller-supplied Chinese fallback for unknown errors', () => {
    assert.equal(
      generalizedErrorMessageForLocale(
        new Error('something weird happened'),
        '会话已创建但发送失败，请重试。',
        'zh-CN',
      ),
      '会话已创建但发送失败，请重试。',
    );
  });

  test('does not mistake runtime authority errors for authentication failures', () => {
    assert.equal(
      generalizedErrorMessageForLocale(
        new Error('Conversation copy contains durable runtime authority facts'),
        '无法基于该上下文创建新会话。',
        'zh-CN',
      ),
      '无法基于该上下文创建新会话。',
    );
  });
});

describe('localized generalized error messages', () => {
  test('routes one shared classification through each locale catalog', () => {
    const error = new Error('HTTP 503 from provider');
    assert.equal(
      generalizedErrorMessageForLocale(error, 'fallback', 'en'),
      'Provider returned an error',
    );
    assert.equal(generalizedErrorMessageForLocale(error, '後備', 'zh-CN'), '模型服务返回错误');
    assert.equal(generalizedErrorMessageForLocale(error, '備援', 'zh-TW'), '模型服務傳回錯誤');
  });

  test('uses Taiwan terminology for Traditional Chinese categories', () => {
    for (const [raw, expected] of [
      ['Request timeout after 30s', '請求逾時'],
      ['HTTP 429 Too Many Requests', '已達模型速率限制'],
      ['401 Unauthorized', '驗證失敗'],
      ['HTTP 500 Internal Server Error', '模型服務傳回錯誤'],
      ['network unreachable', '網路錯誤'],
      ['something weird happened', '操作失敗'],
    ]) {
      assert.equal(generalizedErrorMessageForLocale(new Error(raw), '操作失敗', 'zh-TW'), expected);
    }
  });

  test('routes each resolved locale without changing the supplied fallback', () => {
    const error = new Error('something weird happened');
    assert.equal(generalizedErrorMessageForLocale(error, '简中后备', 'zh-CN'), '简中后备');
    assert.equal(generalizedErrorMessageForLocale(error, '繁中備援', 'zh-TW'), '繁中備援');
    assert.equal(
      generalizedErrorMessageForLocale(error, 'English fallback', 'en'),
      'English fallback',
    );
  });
});
