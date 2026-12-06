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

const sideChannelPurposes = new Set([
  'title',
  'probe',
  'summary_aux',
  'side',
  'count_tokens',
  'warmup',
  'control',
]);

/** Maps each step ID to the index of the user message it answers. */
function messageIndexByStep(spec) {
  let message = 0;
  return new Map(
    spec.steps.map((step) => {
      const entry = [step.id, message];
      if (step.finalAnswer?.thenUserMessage) message++;
      return entry;
    }),
  );
}

function summarizeAttempts(items, messageOf) {
  const receiptRevisions = new Set();
  let newestRevision = 0;
  const turnStarts = new Map();
  const turnEnds = new Map();
  const messageRevisions = [];
  let completedAttempts = 0;
  let retries = 0;
  let sideChannelCalls = 0;
  for (const item of items) {
    if (item.revision !== null) newestRevision = Math.max(newestRevision, item.revision);
    if (
      item.purpose === 'main' &&
      Number.isFinite(item.revision) &&
      Number.isFinite(item.headersReceivedNs)
    ) {
      turnStarts.set(
        item.revision,
        Math.min(turnStarts.get(item.revision) ?? Infinity, item.headersReceivedNs),
      );
      const message = messageOf.get(item.stepId);
      if (message !== undefined) (messageRevisions[message] ??= new Set()).add(item.revision);
      const endNs = Math.max(
        item.bodyDroppedNs ?? 0,
        item.lastFrameConsumedNs ?? 0,
        item.finishedNs ?? 0,
      );
      if (item.outcome === 'completed' && endNs > 0) {
        turnEnds.set(item.revision, Math.min(turnEnds.get(item.revision) ?? Infinity, endNs));
      }
    }
    if (item.outcome === 'completed') completedAttempts++;
    if (item.retryReason !== null) retries++;
    if (sideChannelPurposes.has(item.purpose)) sideChannelCalls++;
    for (const id of item.confirmedCallIds) {
      // The scenario emits call_<session scope>_<revision>_<slot>.
      const receipt = /^call_.+_(\d+)_\d+$/.exec(id);
      if (!receipt) throw new Error(`Invalid mock-ai scenario call ID: ${id}`);
      receiptRevisions.add(Number(receipt[1]));
    }
  }
  // One receipt from a parallel batch does not advance the scenario.
  const revisions = [...receiptRevisions]
    .filter((revision) => revision < newestRevision)
    .sort((a, b) => a - b);
  const intervalsMs = revisions
    .map((revision) => (turnStarts.get(revision + 1) - turnStarts.get(revision)) / 1e6)
    .filter((value) => Number.isFinite(value) && value >= 0);
  const headMedianMs = median(intervalsMs.slice(0, 5).sort((a, b) => a - b));
  const tailMedianMs = median(intervalsMs.slice(-5).sort((a, b) => a - b));
  const turnLatencyCurve = {
    intervalsMs,
    headMedianMs,
    tailMedianMs,
    degradationRatio:
      intervalsMs.length >= 10 && headMedianMs > 0 ? tailMedianMs / headMedianMs : null,
  };
  if (messageRevisions.length > 1) {
    // Final answers carry no receipts, so no interval spans two messages. The opening gap runs from the
    // end of the previous answer to the first request of the next message, including the runner's send.
    turnLatencyCurve.byMessage = Array.from(messageRevisions, (set, message) => {
      const owned = [...(set ?? [])];
      const ownIntervals = revisions
        .filter((revision) => set?.has(revision))
        .map((revision) => (turnStarts.get(revision + 1) - turnStarts.get(revision)) / 1e6)
        .filter((value) => Number.isFinite(value) && value >= 0);
      const previousEnd = turnEnds.get(Math.max(...(messageRevisions[message - 1] ?? [])));
      const openingMs =
        message > 0 && owned.length
          ? (turnStarts.get(Math.min(...owned)) - previousEnd) / 1e6
          : null;
      return {
        message: message + 1,
        intervalsMs: ownIntervals,
        medianMs: median(ownIntervals.toSorted((a, b) => a - b)),
        openingMs: Number.isFinite(openingMs) ? openingMs : null,
      };
    });
  }
  return {
    completedAttempts,
    completedToolRounds: revisions.length,
    retries,
    sideChannelCalls,
    turnLatencyCurve,
    receiptRevisions,
  };
}

function summarizePrompt(detail) {
  let promptBytesPeak = null;
  let lastMain;
  for (const point of detail.attribution.promptBytesTrajectory) {
    if (point.purpose !== 'main') continue;
    lastMain = point;
    if (Number.isFinite(point.effectiveContextBytes)) {
      promptBytesPeak = Math.max(promptBytesPeak ?? 0, point.effectiveContextBytes);
    }
  }
  return {
    promptBytesPeak,
    lastRequestWireBytes: Object.hasOwn(detail, 'last_main_request_wire_bytes')
      ? detail.last_main_request_wire_bytes
      : (lastMain?.requestWireBytes ?? null),
    lastRequestEffectiveBytes: Object.hasOwn(detail, 'last_main_request_effective_bytes')
      ? detail.last_main_request_effective_bytes
      : (lastMain?.effectiveContextBytes ?? null),
  };
}

function stressEvidence(spec, detail, receiptRevisions, failures) {
  if (!['deep-grind', 'chaos-storm'].includes(spec.scenario)) return {};
  const main = detail?.items.filter((item) => item.purpose === 'main') ?? [];
  const completedSteps = new Set(
    main
      .filter((item) => item.outcome === 'completed' && receiptRevisions.has(item.revision))
      .map((item) => item.stepId),
  );
  if (spec.scenario === 'deep-grind') {
    const largeSteps = spec.steps.filter((step) => step.largeOutput);
    return {
      largeOutputTurns: {
        completed: detail ? largeSteps.filter((step) => completedSteps.has(step.id)).length : null,
        planned: largeSteps.length,
        total: spec.steps.filter((step) => !step.finalAnswer).length,
        mockVerified: detail?.large_output_verified ?? null,
      },
    };
  }
  if (!detail) return {};

  const emitNames = { http429: 'Http429', http503: 'Http503', disconnect: 'Disconnect' };
  const faultAttempts = new Map(
    main.filter((item) => item.outcome === 'injected_fault').map((item) => [item.faultId, item]),
  );
  const exportedFaults = detail.injected_faults;
  const transport = spec.faults.map(({ step, attempt, emit }) => {
    const id = step + '/' + attempt + ':' + emitNames[emit];
    const fault = faultAttempts.get(id);
    const triggeredCount =
      exportedFaults === undefined
        ? Number(Boolean(fault))
        : exportedFaults.find(
            (row) => row.step === step && row.attempt === attempt && row.emit === emit,
          )?.triggered_count;
    const injected = triggeredCount === 1 && Boolean(fault);
    const retried =
      injected &&
      main.some(
        (item) =>
          item.cursor > fault.cursor &&
          item.stepId === step &&
          item.revision === fault.revision &&
          item.outcome === 'completed' &&
          item.retryReason,
      );
    // In Code Mode a parallelBatch folds into a single exec call; if the client already completed
    // that call before the post-call disconnect and mock-ai accepted every receipt, advancing
    // without duplicating side effects is valid recovery.
    const settledAfterDisconnect =
      injected &&
      emit === 'disconnect' &&
      detail.scenarioCompleted &&
      receiptRevisions.has(fault.revision);
    const recovered = retried || settledAfterDisconnect;
    if (!recovered)
      failures.push(
        'Transport fault ' +
          id +
          (injected ? ' was not recovered' : ' was not injected exactly once'),
      );
    return { id, injected, recovered, settledWithoutReplay: !retried && settledAfterDisconnect };
  });
  const toolSteps = spec.steps.filter(
    (step) => (step.badToolCall ?? step.unknownTool)?.expectHandling === 'toolError',
  );
  const toolErrors = toolSteps.map((step) => {
    // Older exports prove accepted tool errors by their receipts.
    const recovered = completedSteps.has(step.id);
    if (!recovered) failures.push('Tool error ' + step.id + ' was not recovered');
    return { stepId: step.id, recovered };
  });
  const settledWithoutReplay = transport.filter((fault) => fault.settledWithoutReplay).length;
  const counts = {
    injectedFaults: transport.filter((fault) => fault.injected).length,
    transportRetries:
      detail.transport_retries ??
      transport.filter((fault) => fault.recovered && !fault.settledWithoutReplay).length,
    toolErrorRecoveries:
      detail.tool_error_recoveries ?? toolErrors.filter((tool) => tool.recovered).length,
  };
  if (
    !Number.isSafeInteger(counts.transportRetries) ||
    counts.transportRetries + settledWithoutReplay < transport.length
  ) {
    failures.push('Insufficient transport retries: ' + counts.transportRetries);
  }
  if (counts.toolErrorRecoveries !== toolSteps.length) {
    failures.push('Unexpected tool error recovery count: ' + counts.toolErrorRecoveries);
  }
  return { chaos: { ...counts, transport, toolErrors } };
}

export function reconcileLaneResult({
  laneConfig,
  procResult,
  workspaceProof,
  sessionDetail,
  spec,
  laneWallMs,
}) {
  const { scenario, track, harness, logicalLane, expectedToolRounds, minAttempts } = laneConfig;
  const failures = [];
  const cliPassed =
    procResult?.code === 0 &&
    procResult.signal === null &&
    procResult.termination === null &&
    !procResult.stdinError;
  if (!cliPassed) {
    const exit = procResult
      ? (procResult.termination ?? procResult.signal ?? `exit ${procResult.code}`)
      : 'missing process result';
    const input = procResult?.stdinError ? `, stdin: ${procResult.stdinError}` : '';
    failures.push(`CLI failed (${exit}${input})`);
  }

  const workspacePassed = workspaceProof?.passed === true;
  if (!workspacePassed) {
    const evidence = workspaceProof?.errors?.slice(0, 3).join(', ');
    failures.push(
      evidence ? `Workspace proof failed (${evidence})` : 'Workspace proof missing or failed',
    );
  }

  const mockFailures = [];
  const mock = {};
  if (sessionDetail) {
    const { summary, items, violations, audit, attribution, registration } = sessionDetail;
    const { receiptRevisions, ...attempts } = summarizeAttempts(items, messageIndexByStep(spec));
    Object.assign(mock, attempts, summarizePrompt(sessionDetail), {
      attempts: summary.attempts,
      watchdogViolations: violations,
      mockServiceSumMs: attribution.mockServiceSumNs / 1e6,
      mockUnionMs: attribution.mockUnionNs / 1e6,
      mockSessionWallMs: (attribution.outsideMockWallNs + attribution.mockUnionNs) / 1e6,
    });

    if (
      registration.scenario !== scenario ||
      registration.harness !== harness ||
      (logicalLane !== undefined && registration.logicalLane !== logicalLane) ||
      (laneConfig.runId !== undefined && summary.runId !== laneConfig.runId) ||
      (laneConfig.sessionId !== undefined && summary.sessionId !== laneConfig.sessionId)
    ) {
      mockFailures.push('Mock session identity differs from the lane configuration');
    }
    if (!summary.finalized || sessionDetail.scenarioCompleted !== true) {
      mockFailures.push('Mock scenario completion unverified');
    }
    if (summary.dropped !== 0 || items.length !== summary.attempts) {
      mockFailures.push(
        `Mock attempt export incomplete (${items.length}/${summary.attempts} retained, ${summary.dropped} dropped)`,
      );
    }
    if (audit?.auditIncomplete) mockFailures.push('Watchdog audit incomplete');
    if (violations.length > 0)
      mockFailures.push(`Watchdog reported ${violations.length} violation(s)`);
    if (mock.completedAttempts === 0) mockFailures.push('No completed mock attempts');
    if (expectedToolRounds !== undefined && mock.completedToolRounds !== expectedToolRounds) {
      mockFailures.push(`Completed tool rounds ${mock.completedToolRounds}/${expectedToolRounds}`);
    }
    Object.assign(mock, stressEvidence(spec, sessionDetail, receiptRevisions, mockFailures));
    if (minAttempts !== undefined && mock.attempts < minAttempts) {
      mockFailures.push(`Mock attempts ${mock.attempts}/${minAttempts} minimum`);
    }
  } else {
    mockFailures.push('Mock session detail missing');
    Object.assign(mock, stressEvidence(spec, undefined, undefined, mockFailures));
  }

  const verifiedWork = workspacePassed && mockFailures.length === 0;
  return {
    scenario,
    track,
    harness,
    logicalLane,
    runId: sessionDetail?.summary.runId ?? laneConfig.runId,
    sessionId: sessionDetail?.summary.sessionId ?? laneConfig.sessionId,
    success: cliPassed && verifiedWork,
    verifiedWork,
    failures: [...failures, ...mockFailures],
    laneWallMs,
    peakRssMib: procResult?.peakRssKib > 0 ? procResult.peakRssKib / 1024 : null,
    mockServiceSumMs: mock.mockServiceSumMs ?? null,
    mockUnionMs: mock.mockUnionMs ?? null,
    outsideMockWallMs:
      laneWallMs != null && mock.mockUnionMs <= laneWallMs ? laneWallMs - mock.mockUnionMs : null,
    mockSessionWallMs: mock.mockSessionWallMs ?? null,
    retries: mock.retries ?? null,
    sideChannelCalls: mock.sideChannelCalls ?? null,
    watchdogViolations: mock.watchdogViolations ?? null,
    promptBytesPeak: mock.promptBytesPeak ?? null,
    lastRequestWireBytes: mock.lastRequestWireBytes ?? null,
    lastRequestEffectiveBytes: mock.lastRequestEffectiveBytes ?? null,
    largeOutputTurns: mock.largeOutputTurns,
    chaos: mock.chaos,
    attempts: mock.attempts ?? null,
    completedAttempts: mock.completedAttempts ?? null,
    completedToolRounds: mock.completedToolRounds ?? null,
    turnLatencyCurve: mock.turnLatencyCurve ?? null,
  };
}

function median(sorted) {
  if (!sorted.length) return null;
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

export function distribution(records, field) {
  const values = records
    .map((record) => record[field])
    .filter(Number.isFinite)
    .sort((a, b) => a - b);
  const count = values.length;
  if (count === 0) return { median: null, min: null, max: null, p95: null };
  return {
    median: median(values),
    min: values[0],
    max: values[count - 1],
    p95: values[Math.ceil(count * 0.95) - 1],
  };
}

export function comparePerformance(a, b, duration = 'medianLaneWallMs') {
  return (
    b.successRate - a.successRate ||
    b.verifiedWorkRate - a.verifiedWorkRate ||
    (a[duration] ?? Infinity) - (b[duration] ?? Infinity) ||
    a.harness.localeCompare(b.harness)
  );
}

export function aggregateComparison(runRecords) {
  const groups = new Map();
  for (const record of runRecords) {
    const key = JSON.stringify([record.scenario, record.track, record.harness]);
    const group = groups.get(key);
    if (group) group.push(record);
    else groups.set(key, [record]);
  }
  return Array.from(groups.values(), (records) => {
    const [{ scenario, track, harness }] = records;
    const runs = records.length;
    const { median: medianLaneWallMs, p95: p95LaneWallMs } = distribution(records, 'laneWallMs');
    const largeOutput = records.map((lane) => lane.largeOutputTurns).filter(Boolean);
    const chaos = records.map((lane) => lane.chaos).filter(Boolean);
    const sum = (rows, key) => rows.reduce((total, row) => total + row[key], 0);
    return {
      scenario,
      track,
      harness,
      runs,
      successRate: records.filter((record) => record.success).length / runs,
      verifiedWorkRate: records.filter((record) => record.verifiedWork).length / runs,
      medianLaneWallMs,
      p95LaneWallMs,
      ...(scenario === 'deep-grind'
        ? {
            largeOutputTurns: {
              completed: sum(largeOutput, 'completed'),
              planned: sum(largeOutput, 'planned'),
              total: sum(largeOutput, 'total'),
              lanesWithEvidence: largeOutput.filter((row) => row.completed != null).length,
            },
            lastRequestWireBytes: distribution(records, 'lastRequestWireBytes'),
            lastRequestEffectiveBytes: distribution(records, 'lastRequestEffectiveBytes'),
          }
        : {}),
      ...(scenario === 'chaos-storm'
        ? {
            chaos: {
              lanesWithEvidence: chaos.length,
              injectedFaults: sum(chaos, 'injectedFaults'),
              transportRecovered: chaos.reduce(
                (total, lane) => total + lane.transport.filter((fault) => fault.recovered).length,
                0,
              ),
              transportRetries: sum(chaos, 'transportRetries'),
              toolErrorRecoveries: sum(chaos, 'toolErrorRecoveries'),
            },
          }
        : {}),
      outsideMockWallMs: { median: distribution(records, 'outsideMockWallMs').median },
      mockUnionMs: { median: distribution(records, 'mockUnionMs').median },
      peakRssMib: { median: distribution(records, 'peakRssMib').median },
      watchdogViolationsTotal: records.reduce(
        (sum, lane) => sum + (lane.watchdogViolations?.length ?? 0),
        0,
      ),
      retriesTotal: records.reduce((sum, lane) => sum + (lane.retries ?? 0), 0),
    };
  }).sort(
    (a, b) =>
      a.scenario.localeCompare(b.scenario) ||
      a.track.localeCompare(b.track) ||
      comparePerformance(a, b),
  );
}

function markdownText(value) {
  return String(value)
    .replace(/[\r\n]+/g, ' ')
    .replace(/[\\|`*_\[\]<>]/g, '\\$&');
}

function measurement(value) {
  return Number.isFinite(value) ? value.toFixed(1) : '—';
}

function rate(value) {
  return `${(value * 100).toFixed(1)}%`;
}

export function renderMarkdownReport(manifest, summary, lanes, batches) {
  const lines = ['# Harness benchmark', ''];
  if (manifest.runId !== undefined) lines.push(`Run ${markdownText(manifest.runId)}`, '');
  if (summary.length === 0) lines.push('No benchmark runs recorded.');
  else {
    lines.push(
      '| Scenario | Track | Harness | Runs | Success | Verified work | Lane wall median (ms) | Lane wall p95 (ms) | Outside mock median (ms) | Mock union median (ms) | Lane process peak RSS median (MiB) | Mock-observed retries | Violations |',
      '| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |',
    );
    for (const row of summary) {
      const cells = [
        markdownText(row.scenario),
        markdownText(row.track),
        markdownText(row.harness),
        row.runs,
        rate(row.successRate),
        rate(row.verifiedWorkRate),
        measurement(row.medianLaneWallMs),
        measurement(row.p95LaneWallMs),
        measurement(row.outsideMockWallMs.median),
        measurement(row.mockUnionMs.median),
        measurement(row.peakRssMib.median),
        row.retriesTotal,
        row.watchdogViolationsTotal,
      ];
      lines.push(`| ${cells.join(' | ')} |`);
    }
  }

  if (batches?.length) {
    const daemonOwners = new Map(
      manifest.candidates?.map(({ id, daemonOwner }) => [id, daemonOwner]),
    );
    const ranked = batches.toSorted(
      (a, b) => comparePerformance(a, b, 'batchMakespanMs') || a.repeat - b.repeat,
    );
    lines.push(
      '',
      '## Concurrent batches',
      '',
      'Makespan starts after fixture setup and lane registration and includes startup and all lane work. ' +
        'The shared driver exit is included, along with any daemon shutdown inside that driver. ' +
        'Runner-managed daemon shutdown and evidence export are outside makespan. ' +
        'Daemon startup is broken out only for runner-managed daemons. Lane wall is measured separately for each lane.',
      '',
      'Effective tool rounds/s is confirmed tool rounds divided by batch makespan, including startup; it is not steady-state throughput.',
      '',
      '| Harness | Daemon owner | Repeat | Passed | Verified work | Batch makespan (ms) | Daemon startup (ms, included) | Effective tool rounds/s | Median degradation ratio | Termination |',
      '| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |',
    );
    for (const batch of ranked) {
      const ratios = lanes
        .filter(
          (lane) =>
            lane.harness === batch.harness &&
            lane.artifacts.startsWith('repeat-' + batch.repeat + '/'),
        )
        .map((lane) => lane.turnLatencyCurve?.degradationRatio)
        .filter(Number.isFinite)
        .sort((a, b) => a - b);
      lines.push(
        '| ' +
          [
            batch.harness,
            daemonOwners.get(batch.harness) ?? '—',
            batch.repeat,
            batch.successfulLanes + '/' + batch.lanes,
            rate(batch.verifiedWorkRate),
            measurement(batch.batchMakespanMs),
            measurement(batch.daemonStartupMs),
            measurement(batch.effectiveTurnsPerSec),
            measurement(median(ratios)),
            batch.termination ?? '—',
          ]
            .map(markdownText)
            .join(' | ') +
          ' |',
      );
    }
    lines.push(
      '',
      '## Sampled batch resources',
      '',
      'Peaks from 100 ms process-tree samples. Cluster is the union of all monitored live PIDs, excluding the runner and mock. ' +
        'CPU is summed ps %CPU (can exceed 100%). Do not add tree peaks. A driver-owned server is inside the shared driver tree; ' +
        'a shared SDK executes in that tree without a separate daemon. Per-lane processes are included in the cluster.',
      '',
      '| Harness | Repeat | Cluster peak CPU (%) | Cluster peak RSS (MiB) | Peak processes | Shared daemon peak CPU (%) | Shared daemon peak RSS (MiB) | Shared driver/SDK tree peak CPU (%) | Shared driver/SDK tree peak RSS (MiB) | Max lane disk (MiB) | Shared disk (MiB) |',
      '| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |',
    );
    const treePeaks = (tree) => [
      measurement(tree?.peakCpuPercent),
      measurement(tree?.peakProcessCount ? tree.peakRssKib / 1024 : null),
    ];
    for (const batch of ranked) {
      const { shared, ...laneDisk } = batch.diskStateMib ?? {};
      lines.push(
        '| ' +
          [
            batch.harness,
            batch.repeat,
            measurement(batch.peakClusterCpuPercent),
            measurement(batch.peakClusterRssMib),
            batch.peakClusterProcessCount ?? '—',
            ...treePeaks(batch.daemonProcess),
            ...treePeaks(batch.sharedProcess),
            measurement(Math.max(...Object.values(laneDisk))),
            measurement(shared),
          ]
            .map(markdownText)
            .join(' | ') +
          ' |',
      );
    }
  }

  const byMessage = lanes.filter((lane) => lane.turnLatencyCurve?.byMessage);
  if (byMessage.length) {
    lines.push(
      '',
      '## Latency by user message',
      '',
      'Medians across lanes. Opening is the gap from the end of the previous answer to the first model request of the message, ' +
        'including the runner sending it. Turn interval is the time between successive model requests within the message.',
      '',
      '| Harness | Message | Opening median (ms) | Turn interval median (ms) | Turns |',
      '| --- | ---: | ---: | ---: | ---: |',
    );
    for (const harness of new Set(byMessage.map((lane) => lane.harness))) {
      const curves = byMessage
        .filter((lane) => lane.harness === harness)
        .map((lane) => lane.turnLatencyCurve.byMessage);
      for (const [index, { message }] of curves[0].entries()) {
        const rows = curves.map((curve) => curve[index]).filter(Boolean);
        const sorted = (values) => values.filter(Number.isFinite).sort((a, b) => a - b);
        lines.push(
          '| ' +
            [
              harness,
              message,
              measurement(median(sorted(rows.map((row) => row.openingMs)))),
              measurement(median(sorted(rows.flatMap((row) => row.intervalsMs)))),
              median(sorted(rows.map((row) => row.intervalsMs.length))) ?? '—',
            ]
              .map(markdownText)
              .join(' | ') +
            ' |',
        );
      }
    }
  }

  if (manifest.scenario === 'deep-grind' && summary.length) {
    lines.push(
      '',
      '## Deep-grind evidence',
      '',
      '| Harness | Large-output rounds / tool rounds planned | Final main request wire bytes (median) | Final main request effective bytes (median) |',
      '| --- | ---: | ---: | ---: |',
    );
    for (const row of summary) {
      const { completed, planned, total, lanesWithEvidence } = row.largeOutputTurns;
      lines.push(
        `| ${markdownText(row.harness)} | ${completed}/${total} (${planned} large-output rounds planned)${lanesWithEvidence < row.runs ? ' [missing lane evidence]' : ''} | ${row.lastRequestWireBytes.median ?? '—'} | ${row.lastRequestEffectiveBytes.median ?? '—'} |`,
      );
    }
  }
  if (manifest.scenario === 'chaos-storm' && summary.length) {
    lines.push(
      '',
      '## Chaos-storm evidence',
      '',
      '| Harness | Lanes with evidence | Transport faults injected | Transport faults recovered | Transport retries | Tool errors recovered |',
      '| --- | ---: | ---: | ---: | ---: | ---: |',
    );
    for (const { harness, chaos, runs } of summary) {
      lines.push(
        `| ${markdownText(harness)} | ${chaos.lanesWithEvidence}/${runs} | ${chaos.injectedFaults} | ${chaos.transportRecovered} | ${chaos.transportRetries} | ${chaos.toolErrorRecoveries} |`,
      );
    }
  }

  const failed = lanes.filter((lane) => !lane.success || lane.watchdogViolations?.length > 0);
  if (failed.length) {
    lines.push('', '## Failures and violations', '');
    for (const lane of failed) {
      const label = [lane.scenario, lane.track, lane.harness, lane.logicalLane, lane.sessionId]
        .filter((value) => value !== undefined)
        .map(markdownText)
        .join(' / ');
      lines.push(`- ${label} — ${lane.failures.map(markdownText).join('. ')}`);
      for (const violation of lane.watchdogViolations?.slice(0, 3) ?? []) {
        lines.push(
          `  - ${markdownText(violation.kind)} — ${markdownText(violation.detail).slice(0, 240)}`,
        );
      }
      if (lane.watchdogViolations?.length > 3) {
        lines.push(`  - ${lane.watchdogViolations.length - 3} more violation(s)`);
      }
    }
  }
  return `${lines.join('\n')}\n`;
}

export function renderCliffLeaderboard(rows) {
  const lines = [
    '# Breaking-Point Cliff Leaderboard',
    '',
    '| Harness | Highest passing stage | Highest passing stage makespan (ms) | First failed stage | Passed lanes at last stage | Termination | Tool rounds/s at last stage | Peak cluster RSS MiB at last stage |',
    '| --- | ---: | ---: | ---: | ---: | --- | ---: | ---: |',
  ];
  for (const { harness, maxPassedLanes, breakingPoint, stages } of rows) {
    const last = stages.at(-1);
    lines.push(
      '| ' +
        [
          markdownText(harness),
          maxPassedLanes ?? '—',
          measurement(stages.findLast((stage) => stage.passed)?.batchMakespanMs),
          breakingPoint ? `[${breakingPoint.lanes}](${breakingPoint.report})` : '—',
          last ? (last.successfulLanes ?? 0) + '/' + last.lanes : '—',
          breakingPoint
            ? markdownText(
                breakingPoint.termination ?? breakingPoint.errors[0] ?? 'lane verification failed',
              )
            : '—',
          measurement(last?.effectiveTurnsPerSec),
          measurement(last?.peakClusterRssMib),
        ].join(' | ') +
        ' |',
    );
  }
  return lines.join('\n') + '\n';
}
