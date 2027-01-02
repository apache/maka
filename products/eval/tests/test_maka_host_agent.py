# Licensed to the Apache Software Foundation (ASF) under one
# or more contributor license agreements.  See the NOTICE file
# distributed with this work for additional information
# regarding copyright ownership.  The ASF licenses this file
# to you under the Apache License, Version 2.0 (the
# "License"); you may not use this file except in compliance
# with the License.  You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing,
# software distributed under the License is distributed on an
# "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
# KIND, either express or implied.  See the License for the
# specific language governing permissions and limitations
# under the License.

from __future__ import annotations

import asyncio
import importlib.util
import json
import logging
import os
import shlex
import sys
import tempfile
import types
import unittest
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
from unittest import mock

try:
    from harbor.agents.base import BaseAgent
    from harbor.environments.base import ExecResult
    from harbor.models.agent.context import AgentContext, ModelUsage
    from harbor.trial.single_step import SingleStepTrial
    from harbor.utils.trajectory_utils import load_model_usage_from_trajectory
    from harbor.utils.trajectory_validator import TrajectoryValidator
except ModuleNotFoundError as exc:
    if exc.name != "harbor":
        raise

    @dataclass
    class ModelUsage:
        n_input_tokens: int = 0
        n_cache_tokens: int = 0
        n_output_tokens: int = 0
        cost_usd: float | None = None

    @dataclass
    class AgentContext:
        n_input_tokens: int | None = None
        n_cache_tokens: int | None = None
        n_output_tokens: int | None = None
        cost_usd: float | None = None
        model_usage: dict[str, ModelUsage] | None = None

    @dataclass
    class ExecResult:
        return_code: int
        stdout: str | None = None
        stderr: str | None = None

    class BaseAgent:
        def __init__(self, logs_dir, model_name=None, **kwargs):
            self.logs_dir = logs_dir
            self.environment_logs_dir = PurePosixPath("/logs/agent")
            self.logger = logging.getLogger(__name__)

    def load_model_usage_from_trajectory(path: Path) -> dict[str, ModelUsage] | None:
        try:
            trajectory = json.loads(path.read_bytes())
        except (OSError, ValueError):
            return None
        usage, unpriced = {}, set()
        for step in trajectory["steps"]:
            model = step.get("model_name") or trajectory["agent"].get("model_name")
            if model is None or (metrics := step.get("metrics")) is None:
                continue
            total = usage.setdefault(model, ModelUsage())
            total.n_input_tokens += metrics.get("prompt_tokens") or 0
            total.n_cache_tokens += metrics.get("cached_tokens") or 0
            total.n_output_tokens += metrics.get("completion_tokens") or 0
            if (cost := metrics.get("cost_usd")) is not None:
                total.cost_usd = (total.cost_usd or 0.0) + cost
            elif metrics.get("prompt_tokens") or metrics.get("completion_tokens"):
                unpriced.add(model)
        for model in unpriced:
            usage[model].cost_usd = None
        return usage or None

    async def _sync_agent_output(agent: BaseAgent, context: AgentContext) -> None:
        if context.model_usage is None:
            context.model_usage = load_model_usage_from_trajectory(
                agent.logs_dir / "trajectory.json"
            )

    TrajectoryValidator = None
    _HARBOR_STUBS = {
        "harbor.agents.base": types.SimpleNamespace(BaseAgent=BaseAgent),
        "harbor.environments.base": types.SimpleNamespace(BaseEnvironment=object),
        "harbor.models.agent.context": types.SimpleNamespace(
            AgentContext=AgentContext, ModelUsage=ModelUsage
        ),
    }
else:
    _HARBOR_STUBS = {}

    async def _sync_agent_output(agent: BaseAgent, context: AgentContext) -> None:
        trial = object.__new__(SingleStepTrial)
        trial.agent = agent
        trial.user_agent = None
        trial._are_agent_logs_downloaded = True
        await trial._sync_agent_output(types.SimpleNamespace(agent_result=context))

_AGENT_PATH = Path(__file__).resolve().parent.parent / "harbor" / "maka_host_agent.py"
_spec = importlib.util.spec_from_file_location("maka_host_agent", _AGENT_PATH)
assert _spec is not None and _spec.loader is not None
_agent = importlib.util.module_from_spec(_spec)
with mock.patch.dict(sys.modules, _HARBOR_STUBS):
    _spec.loader.exec_module(_agent)
MakaInfraError = _agent.MakaInfraError

_SECRET = "sk-test-secret"
_ROOT = "deepseek-chat"
_ROOT_USAGE = ModelUsage(n_input_tokens=250, n_cache_tokens=40, n_output_tokens=50, cost_usd=0.025)
_TRAJECTORY = {
    "schema_version": "ATIF-v1.8",
    "session_id": "root-session",
    "agent": {"name": "maka-host", "version": "0.4.0", "model_name": _ROOT},
    "steps": [
        {"step_id": 1, "source": "user", "message": "Run the task"},
        {"step_id": 2, "source": "agent", "model_name": _ROOT, "message": "Done.",
         "metrics": {"prompt_tokens": 250, "cached_tokens": 40,
                     "completion_tokens": 50, "cost_usd": 0.025}},
    ],
}


def _model_row(model_id, input_tokens, cache_tokens, output_tokens, known_usd, unvalued=0):
    totals = {
        key: {"known": known, "missing": 0}
        for key, known in (("input", input_tokens), ("cacheRead", cache_tokens), ("output", output_tokens))
    }
    totals["cost"] = {"knownUsd": known_usd, "unvalued": unvalued, "unpriced": unvalued}
    return {"modelId": model_id, "totals": totals}


def _completed(*, delegated=False):
    rows = [_model_row(_ROOT, 250, 40, 50, 0.025)]
    if delegated:
        rows.append(_model_row("worker-model", 500, 80, 100, 0.05, unvalued=1))
    return {"completed": {
        "evidence": {"hostUsage": {"summary": {"byModel": rows}}},
        "settlement": {
            "metering": {"complete": {} if delegated else {"costUsd": 0.025}},
            "inputTokens": 750 if delegated else 250, "cacheTokens": 120 if delegated else 40,
            "outputTokens": 150 if delegated else 50,
        },
    }}


def _artifacts(payload, *, trajectory=True, transcript=b'{"pages": []}'):
    files = {"guest-result.json": json.dumps(payload).encode(), "transcript.json": transcript}
    if trajectory:
        files["trajectory.json"] = json.dumps(_TRAJECTORY).encode()
    return files


class _GuestEnvironment:
    def __init__(self, logs, files=None, *, mounted=True, guest=None, upload_error=None,
                 exec_error=None, interrupt_trajectory=False, setup_delay=0):
        self.logs = logs
        self.files = files or {}
        self.mounted = mounted
        self.guest = guest or ExecResult(return_code=0)
        self.upload_error = upload_error
        self.exec_error = exec_error
        self.interrupt_trajectory = interrupt_trajectory
        self.setup_delay = setup_delay
        self.remote_files = {}
        self.request = None
        self.timeout_ms = None

    async def exec(self, command, **kwargs):
        if self.exec_error is not None:
            raise self.exec_error
        args = shlex.split(command)
        if args[0] == "id":
            await asyncio.sleep(self.setup_delay)
            return ExecResult(return_code=0, stdout="1000\n1000\n")
        if args[0] == "rm":
            for path in args[1:]:
                if not path.startswith("-"):
                    self.remote_files.pop(path, None)
        if args[:2] == ["test", "-f"]:
            return ExecResult(return_code=int(args[-1] not in self.remote_files))
        if args[1:2] != ["guest-run"]:
            return ExecResult(return_code=0)
        if isinstance(self.guest, BaseException):
            raise self.guest
        if "--timeout-ms" in args:
            self.timeout_ms = int(args[args.index("--timeout-ms") + 1])
        if self.guest.return_code == 0:
            request_path = args[args.index("--request-file") + 1]
            request = json.loads(self.remote_files.pop(request_path))
            for name, data in self.files.items():
                if self.mounted:
                    (self.logs / "maka" / name).write_bytes(data)
                else:
                    self.remote_files[f"{request['artifactsDir']}/{name}"] = data
        return self.guest

    async def upload_file(self, source_path, target_path):
        data = source_path.read_bytes()
        self.request = (source_path, target_path, json.loads(data))
        self.remote_files[target_path] = data
        if self.upload_error is not None:
            raise self.upload_error

    async def download_file(self, source_path, target_path):
        data = self.remote_files[source_path]
        if self.interrupt_trajectory and source_path.endswith("/trajectory.json"):
            target_path.write_bytes(data[:20])
            raise OSError("interrupted trajectory download")
        target_path.write_bytes(data)

    def is_path_mounted(self, _container_path, _host_path):
        return self.mounted

    async def prepare_logs_for_host(self):
        pass


class MakaHostAgentTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(tmp.name)
        self.addCleanup(tmp.cleanup)
        env = mock.patch.dict(os.environ, {"MAKA_TEST_KEY": _SECRET})
        env.start()
        self.addCleanup(env.stop)

    def _agent(self, logs, **overrides):
        return _agent.MakaHostAgent(
            logs_dir=logs, model_name=f"deepseek/{_ROOT}", api_key_env="MAKA_TEST_KEY",
            provider="deepseek", model_id=_ROOT, sandbox_mode="danger-full-access", **overrides,
        )

    def _run(self, env, *, context=None, **overrides):
        agent = self._agent(env.logs, **overrides)
        if context is None:
            context = AgentContext()

        async def execute():
            try:
                await agent.run("task", env, context)
            finally:
                await _sync_agent_output(agent, context)

        asyncio.run(execute())
        return context

    def _assert_request_cleaned(self, env):
        local, remote, payload = env.request
        self.assertEqual(payload["apiKey"], _SECRET)
        self.assertFalse(local.exists())
        self.assertNotIn(remote, env.remote_files)

    def _assert_root_trajectory(self, logs):
        path = logs / "trajectory.json"
        self.assertEqual(json.loads(path.read_bytes()), _TRAJECTORY)
        if TrajectoryValidator is not None:
            validator = TrajectoryValidator()
            self.assertTrue(validator.validate(path), validator.errors)
        self.assertEqual(load_model_usage_from_trajectory(path), {_ROOT: _ROOT_USAGE})

    def test_complete_metering_survives_harbor_sync(self):
        env = _GuestEnvironment(self.tmp, _artifacts(_completed(delegated=True)), mounted=False)
        self.assertEqual(self._run(env), AgentContext(
            n_input_tokens=750, n_cache_tokens=120, n_output_tokens=150, model_usage={
                _ROOT: _ROOT_USAGE,
                "worker-model": ModelUsage(n_input_tokens=500, n_cache_tokens=80, n_output_tokens=100),
            },
        ))
        self._assert_root_trajectory(self.tmp)
        self._assert_request_cleaned(env)

        for index, (missing, omit_cache) in enumerate([
            ("cacheRead", True), (None, True), ("cacheRead", False),
            ("input", False), ("output", False),
        ]):
            with self.subTest(missing=missing, omit_cache=omit_cache):
                body = _completed()["completed"]
                if missing is not None:
                    row = body["evidence"]["hostUsage"]["summary"]["byModel"][0]
                    row["totals"][missing]["missing"] = 1
                if omit_cache:
                    del body["settlement"]["cacheTokens"]
                logs = self.tmp / f"incomplete-counts-{index}"
                env = _GuestEnvironment(logs, _artifacts({"completed": body}))
                self.assertEqual(self._run(env), AgentContext(
                    n_input_tokens=250, n_cache_tokens=None if omit_cache else 40,
                    n_output_tokens=50, cost_usd=0.025, model_usage={},
                ))
                self._assert_root_trajectory(logs)

    def test_lower_bound_blocks_root_trajectory_backfill(self):
        body = _completed(delegated=True)["completed"]
        body["settlement"] = {"metering": "lower_bound"}
        body["stopReason"] = "exceeded maxSteps (1)"
        env = _GuestEnvironment(self.tmp, _artifacts({"subjectStopped": body}))
        self.assertEqual(self._run(env), AgentContext(model_usage={}))
        self._assert_root_trajectory(self.tmp)
        self.assertFalse((self.tmp / "maka" / "trajectory.json").exists())

    def test_optional_trajectory_leaves_no_partial_artifact(self):
        for mounted in (True, False):
            with self.subTest(mounted=mounted):
                logs = self.tmp / str(mounted)
                trajectory = logs / "trajectory.json"
                if mounted:
                    trajectory.mkdir(parents=True)
                env = _GuestEnvironment(
                    logs, _artifacts(_completed()), mounted=mounted, interrupt_trajectory=not mounted
                )
                with self.assertLogs(level="WARNING"):
                    context = self._run(env)
                self.assertEqual(context, AgentContext(
                    n_input_tokens=250, n_cache_tokens=40, n_output_tokens=50,
                    cost_usd=0.025, model_usage={_ROOT: _ROOT_USAGE},
                ))
                self.assertCountEqual(logs.iterdir(), [logs / "maka", trajectory] if mounted else [logs / "maka"])
                expected = ["guest-result.json", "transcript.json"]
                if mounted:
                    self.assertEqual(list(trajectory.iterdir()), [])
                    expected.append("trajectory.json")
                self.assertCountEqual((path.name for path in (logs / "maka").iterdir()), expected)

    def test_invalid_required_artifacts_fail_before_grading(self):
        corrupt = _completed()
        row = corrupt["completed"]["evidence"]["hostUsage"]["summary"]["byModel"][0]
        row["totals"]["cost"]["unvalued"] = "0"
        bad_tokens = []
        for key, value in (("outputTokens", []), ("inputTokens", True), ("cacheTokens", -1)):
            payload = _completed()
            payload["completed"]["settlement"][key] = value
            bad_tokens.append((_artifacts(payload), f"invalid '{key}'"))
        bad_cost = _completed()
        bad_cost["completed"]["settlement"]["metering"]["complete"]["costUsd"] = "0.025"
        for index, (files, error) in enumerate([
            *bad_tokens,
            (_artifacts(bad_cost), "invalid 'costUsd'"),
            (_artifacts(corrupt), "invalid hostUsage.summary.byModel"),
            (_artifacts({"completed": {"settlement": {"metering": "unknown"}}}), "invalid 'metering'"),
            (_artifacts(_completed(), transcript=b""), "required guest artifact is empty"),
        ]):
            with self.subTest(error=error):
                env = _GuestEnvironment(self.tmp / f"case-{index}", files)
                context = AgentContext()
                with self.assertRaisesRegex(MakaInfraError, error):
                    self._run(env, context=context)
                self.assertEqual(context, AgentContext())
                self._assert_request_cleaned(env)

    def test_setup_and_upload_failures_preserve_their_causes(self):
        failure = OSError("environment unavailable")
        env = _GuestEnvironment(self.tmp, exec_error=failure)
        with self.assertRaises(MakaInfraError) as error:
            asyncio.run(self._agent(self.tmp).setup(env))
        self.assertIs(error.exception.__cause__, failure)

        env = _GuestEnvironment(self.tmp, upload_error=failure)
        with self.assertRaises(MakaInfraError) as error:
            self._run(env)
        self.assertIs(error.exception.__cause__, failure)
        self._assert_request_cleaned(env)

    def test_cancelled_run_cleans_guest_request(self):
        env = _GuestEnvironment(self.tmp, guest=asyncio.CancelledError())
        with self.assertRaises(asyncio.CancelledError):
            self._run(env)
        self._assert_request_cleaned(env)

    def test_setup_consumes_guest_timeout_budget(self):
        env = _GuestEnvironment(self.tmp / "remaining", _artifacts(_completed(), trajectory=False),
                                mounted=False, setup_delay=0.02)
        self._run(env, timeout_ms=60_000)
        self.assertTrue(0 < env.timeout_ms <= 59_990)
        self.assertCountEqual(env.logs.iterdir(), [env.logs / "maka"])

        env = _GuestEnvironment(self.tmp / "exhausted", _artifacts(_completed()), setup_delay=0.02)
        with self.assertRaisesRegex(MakaInfraError, "exhausted before guest-run started"):
            self._run(env, timeout_ms=1)
        self.assertEqual(list((env.logs / "maka").iterdir()), [])
        self._assert_request_cleaned(env)

    def test_guest_failure_preserves_output_and_cleans_guest_request(self):
        env = _GuestEnvironment(
            self.tmp, guest=ExecResult(return_code=42, stdout="guest output", stderr="cold-start-sentinel")
        )
        with self.assertRaisesRegex(MakaInfraError, "exited with 42: cold-start-sentinel"):
            self._run(env)
        logs = self.tmp / "maka"
        self.assertCountEqual((p.name for p in logs.iterdir()),
                              ["guest-run.stdout.log", "guest-run.stderr.log"])
        self.assertEqual((logs / "guest-run.stdout.log").read_text(), "guest output")
        self.assertEqual((logs / "guest-run.stderr.log").read_text(), "cold-start-sentinel")
        self._assert_request_cleaned(env)


if __name__ == "__main__":
    unittest.main()
