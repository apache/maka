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

use serde_json::Value;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub fn eval_bin_path() -> PathBuf {
    std::env::var_os("CARGO_BIN_EXE_maka-eval")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_maka-eval")))
}

pub fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

pub fn write_task_toml(dir: &Path, name: &str, timeout_sec: Option<f64>) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let mut toml = format!("[task]\nname = \"{name}\"\n");
    if let Some(secs) = timeout_sec {
        writeln!(toml, "[agent]\ntimeout_sec = {secs}").unwrap();
    }
    std::fs::write(dir.join("task.toml"), toml).unwrap();
    dir.to_path_buf()
}

pub fn write_fake_harbor_cli(dir: &Path, spec: &Value) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("harbor-spec.json"), spec.to_string()).unwrap();

    let mjs = dir.join("fake-harbor.mjs");
    std::fs::write(
        &mjs,
        r#"#!/usr/bin/env node
import { appendFileSync, copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, delimiter, join } from "node:path";
const args = process.argv.slice(2);
if (args[0] !== "run") process.exit(2);
let configPath;
const verifierEnv = [];
for (let i = 1; i < args.length; i++) {
  const value = args[i + 1];
  if (!value || value.startsWith("-")) process.exit(2);
  if (args[i] === "-c" && !configPath) configPath = value;
  else if (args[i] === "--verifier-env") verifierEnv.push(value);
  else process.exit(2);
  i++;
}
if (!configPath) process.exit(2);
const cfg = JSON.parse(readFileSync(configPath, "utf8"));
const { strictMaka, logPath, behavior } = JSON.parse(
  readFileSync(new URL("harbor-spec.json", import.meta.url), "utf8")
);
const job = join(cfg.jobs_dir, cfg.job_name);
const task = basename(cfg.tasks[0].path), agent = cfg.agents[0], kw = agent.kwargs;
const rule = behavior[task]?.[agent.name] ?? behavior[agent.name]
  ?? behavior[`${task}|${kw.thinking_level ?? "none"}|${kw.model_id}`] ?? behavior["*"];
if (!rule) process.exit(3);
if (strictMaka) {
  if (cfg.retry?.max_retries !== 0 || cfg.n_attempts !== 1) process.exit(2);
  const mount = cfg.environment?.mounts?.[0];
  if (mount?.target !== "/opt/maka-agent" || mount?.read_only !== true) process.exit(2);
  const pyDirs = (process.env.PYTHONPATH ?? "").split(delimiter).filter(Boolean);
  if (!pyDirs.some((d) => existsSync(join(d, "maka_host_agent.py")))) process.exit(2);
  mkdirSync(job, { recursive: true });
  writeFileSync(join(job, "argv-verifier-env.json"), JSON.stringify(verifierEnv) + "\n");
}
if (logPath) {
  appendFileSync(logPath, JSON.stringify({
    task, agent: agent.name, thinkingLevel: kw.thinking_level ?? null,
    timeoutMs: kw.timeout_ms ?? null, verifierEnv
  }) + "\n");
}
function waitUntil(ready) {
  const buf = new Int32Array(new SharedArrayBuffer(4));
  for (let i = 0; !ready(); i++) {
    if (i === 500) process.exit(4);
    Atomics.wait(buf, 0, 0, 20);
  }
}
if (rule.concurrentPeers) {
  if (!logPath) process.exit(4);
  waitUntil(() => readFileSync(logPath, "utf8").trim().split("\n").length >= rule.concurrentPeers);
}
if (rule.startedFile) writeFileSync(rule.startedFile, String(process.pid));
if (rule.releaseFile) waitUntil(() => existsSync(rule.releaseFile));
if (rule.trialResult) {
  const trial = join(job, "trial-0"), agentDir = join(trial, "agent");
  const maka = join(agentDir, "maka");
  mkdirSync(maka, { recursive: true });
  if (rule.guestResultFile) copyFileSync(rule.guestResultFile, join(maka, "guest-result.json"));
  else if (rule.guestResult) writeFileSync(join(maka, "guest-result.json"), JSON.stringify(rule.guestResult));
  if (rule.transcriptFile) copyFileSync(rule.transcriptFile, join(maka, "transcript.json"));
  else if (!rule.omitTranscript && !agent.name) writeFileSync(join(maka, "transcript.json"), "{}\n");
  if (rule.trajectoryText !== undefined) writeFileSync(join(agentDir, "trajectory.json"), rule.trajectoryText);
  else if (rule.trajectory) writeFileSync(join(agentDir, "trajectory.json"), JSON.stringify(rule.trajectory));
  writeFileSync(join(trial, "result.json"), JSON.stringify(rule.trialResult) + "\n");
}
process.exit(rule.exitCode ?? 0);
"#,
    )
    .unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mjs, std::fs::Permissions::from_mode(0o755)).unwrap();
        mjs
    }
    #[cfg(windows)]
    {
        let cmd = dir.join("fake-harbor.cmd");
        std::fs::write(&cmd, "@node \"%~dp0fake-harbor.mjs\" %*\r\n").unwrap();
        cmd
    }
}
