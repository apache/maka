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
import subprocess
import sys
import tempfile
import types
import unittest
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
from unittest import mock

_AGENT_PATH = Path(__file__).resolve().parent.parent / "harbor" / "maka_host_agent.py"
_SECRET = "sk-test-secret"


@dataclass
class _StubAgentContext:
    n_input_tokens: int | None = None
    n_cache_tokens: int | None = None
    n_output_tokens: int | None = None
    cost_usd: float | None = None


class _StubBaseAgent:
    def __init__(self, logs_dir: Path, model_name: str | None = None, **kwargs: object):
        self.logs_dir = Path(logs_dir)
        self.environment_logs_dir = PurePosixPath("/logs/agent")
        self.model_name = model_name
        self.logger = logging.getLogger("test.maka_host_agent")


def _load_agent_module():
    modules = {}
    for name, attr, stub in (
        ("harbor.agents.base", "BaseAgent", _StubBaseAgent),
        ("harbor.environments.base", "BaseEnvironment", object),
        ("harbor.models.agent.context", "AgentContext", _StubAgentContext),
    ):
        parts = name.split(".")
        for depth in range(1, len(parts) + 1):
            path = ".".join(parts[:depth])
            modules.setdefault(path, types.ModuleType(path))
        setattr(modules[name], attr, stub)

    with mock.patch.dict(sys.modules, modules):
        spec = importlib.util.spec_from_file_location("maka_host_agent_under_test", _AGENT_PATH)
        assert spec is not None and spec.loader is not None
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module


_MOD = _load_agent_module()
MakaInfraError = _MOD.MakaInfraError


@dataclass
class _ExecResult:
    return_code: int = 0
    stdout: str = ""
    stderr: str = ""


class _FakeEnvironment:
    def __init__(self, *, mounted=True, setup_error=None, guest=None, upload_error=None, downloads=None):
        self.mounted = mounted
        self.setup_error = setup_error
        self.guest = guest
        self.upload_error = upload_error
        self.downloads = downloads
        self.exec_calls = []
        self.uploaded_files = []
        self.downloaded_files = []
        self.prepared_logs = False

    async def exec(self, command, cwd=None, env=None, timeout_sec=None, user=None):
        self.exec_calls.append((command, user, timeout_sec))
        if self.setup_error is not None:
            raise self.setup_error
        if command == "id -u && id -g":
            return _ExecResult(stdout="1000\n1000\n")
        if command.startswith("test -f "):
            return _ExecResult(return_code=0 if "trajectory.json" in (self.downloads or {}) else 1)
        if "guest-run" in command and self.guest is not None:
            if isinstance(self.guest, BaseException):
                raise self.guest
            return self.guest
        return _ExecResult()

    async def upload_file(self, source_path, target_path):
        path = Path(source_path)
        self.uploaded_files.append((path, target_path, json.loads(path.read_text(encoding="utf-8"))))
        if self.upload_error is not None:
            raise self.upload_error

    async def download_file(self, source_path, target_path):
        dst = Path(target_path)
        self.downloaded_files.append(dst.name)
        if isinstance(self.downloads, Exception):
            raise self.downloads
        dst.write_bytes(self.downloads[Path(source_path).name])

    def is_path_mounted(self, _container_path, _host_path):
        return self.mounted

    async def prepare_logs_for_host(self):
        self.prepared_logs = True

    def commands(self, text):
        return [call for call in self.exec_calls if text in call[0]]


def _make_agent(logs_dir, **overrides):
    return _MOD.MakaHostAgent(
        logs_dir=logs_dir, model_name="deepseek/deepseek-chat", api_key_env="MAKA_TEST_KEY",
        provider="deepseek", model_id="deepseek-chat", sandbox_mode="danger-full-access",
        **overrides,
    )


def _completed(tokens=(100, 20, 30), cost=0.0005):
    metering = {"complete": {} if cost is None else {"costUsd": cost}}
    input_tokens, cache_tokens, output_tokens = tokens
    return {"completed": {"settlement": {
        "metering": metering, "inputTokens": input_tokens,
        "cacheTokens": cache_tokens, "outputTokens": output_tokens,
    }}}


class MakaHostAgentTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.logs_dir = Path(tmp.name) / "logs"
        self.logs_dir.mkdir()
        env = mock.patch.dict(os.environ, {"MAKA_TEST_KEY": _SECRET})
        env.start()
        self.addCleanup(env.stop)

    def _write_artifacts(self, payload, transcript=b"{}\n"):
        maka = self.logs_dir / "maka"
        maka.mkdir(exist_ok=True)
        raw = payload if isinstance(payload, str) else json.dumps(payload)
        (maka / "guest-result.json").write_text(raw, encoding="utf-8")
        path = maka / "transcript.json"
        if transcript is None:
            path.unlink(missing_ok=True)
        else:
            path.write_bytes(transcript)

    def _run_agent(self, env, agent=None):
        context = _StubAgentContext()
        asyncio.run((agent or _make_agent(self.logs_dir)).run("task", env, context))
        return context

    def _assert_request_cleaned(self, env):
        [(local, remote, payload)] = env.uploaded_files
        self.assertEqual(payload["apiKey"], _SECRET)
        self.assertFalse(local.exists())
        self.assertEqual(env.commands("rm -f "), [(f"rm -f {remote}", "root", 5)])

    def test_setup_wraps_non_infra_exceptions_and_passes_through_cancelled(self):
        agent = _make_agent(self.logs_dir)
        for exc in (
            subprocess.CalledProcessError(1, ["docker"]),
            ValueError("bad value"),
            MakaInfraError("direct infra"),
        ):
            with self.subTest(error=exc):
                with self.assertRaises(MakaInfraError) as ctx:
                    asyncio.run(agent.setup(_FakeEnvironment(setup_error=exc)))
                if isinstance(exc, MakaInfraError):
                    self.assertIs(ctx.exception, exc)
                else:
                    self.assertIs(ctx.exception.__cause__, exc)
        with self.assertRaises(asyncio.CancelledError):
            asyncio.run(agent.setup(_FakeEnvironment(setup_error=asyncio.CancelledError())))

    def test_run_wraps_unexpected_exceptions_and_cleans_up_uploaded_request(self):
        upload = subprocess.CalledProcessError(1, ["docker", "cp"])
        env = _FakeEnvironment(upload_error=upload)
        with self.assertRaises(MakaInfraError) as ctx:
            self._run_agent(env)
        self.assertIs(ctx.exception.__cause__, upload)
        self._assert_request_cleaned(env)

        download = ValueError("download exploded")
        with self.assertRaises(MakaInfraError) as ctx:
            self._run_agent(_FakeEnvironment(mounted=False, downloads=download))
        self.assertIs(ctx.exception.__cause__, download)

        self._write_artifacts(_completed(("not-an-int", 20, 30)))
        env = _FakeEnvironment()
        with self.assertRaises(MakaInfraError):
            self._run_agent(env)
        self.assertEqual(env.commands("rm -f "), [])

    def test_run_cancelled_passes_through_after_request_cleanup(self):
        env = _FakeEnvironment(guest=asyncio.CancelledError())
        with self.assertRaises(asyncio.CancelledError):
            self._run_agent(env)
        self.assertFalse(env.prepared_logs)
        self.assertEqual(env.downloaded_files, [])
        self._assert_request_cleaned(env)

    def test_run_clears_request_uploaded_after_zero_exit_and_validates_artifacts(self):
        for payload, transcript in [
            ("[]", b"{}\n"),
            ({}, b"{}\n"),
            ({"infraFailed": {"infraError": "boom"}}, b"{}\n"),
            ({"completed": {}}, b"{}\n"),
            ({"completed": {"settlement": {"metering": "unknown_mode"}}}, b"{}\n"),
            (_completed(), b""),
            (_completed(), None),
        ]:
            with self.subTest(payload=payload, transcript=transcript):
                self._write_artifacts(payload, transcript)
                env = _FakeEnvironment()
                with self.assertRaises(MakaInfraError):
                    self._run_agent(env)
                [(local, _, _)] = env.uploaded_files
                self.assertFalse(local.exists())
                self.assertEqual(env.commands("rm -f "), [])

    def test_run_populates_context_for_mounted_and_unmounted_artifacts(self):
        env = _FakeEnvironment()
        self._write_artifacts(_completed((120, 40, 25), cost=0.00125))
        trajectory = self.logs_dir / "trajectory.json"
        mounted_source = self.logs_dir / "maka" / trajectory.name
        mounted_source.write_bytes(b'{"session_id": "mounted"}\n')
        self.assertEqual(self._run_agent(env), _StubAgentContext(120, 40, 25, 0.00125))
        self.assertTrue(env.prepared_logs)
        self.assertEqual(trajectory.read_bytes(), b'{"session_id": "mounted"}\n')
        self.assertFalse(mounted_source.exists())

        files = {
            "guest-result.json": json.dumps(_completed((50, 0, 10), cost=None)).encode(),
            "transcript.json": b'{"pages": []}\n',
            "trajectory.json": b'{"session_id": "unmounted"}\n',
        }
        env = _FakeEnvironment(mounted=False, downloads=files)
        (self.logs_dir / "maka" / "guest-result.json").unlink()
        (self.logs_dir / "maka" / "transcript.json").unlink()
        self.assertEqual(self._run_agent(env), _StubAgentContext(50, 0, 10, None))
        tmp = trajectory.with_name(".trajectory.json.tmp")
        self.assertCountEqual(env.downloaded_files, ["guest-result.json", "transcript.json", tmp.name])
        self.assertEqual(trajectory.read_bytes(), files[trajectory.name])

        self._write_artifacts({"subjectStopped": {
            "stopReason": "exceeded maxSteps (1)",
            "settlement": {"metering": "lower_bound"},
        }})
        trajectory.unlink()
        self.assertEqual(self._run_agent(_FakeEnvironment()), _StubAgentContext())
        self.assertFalse(trajectory.exists())

        trajectory.mkdir()
        mounted_source.write_bytes(files[trajectory.name])
        for mounted, expected in [(True, _StubAgentContext()), (False, _StubAgentContext(50, 0, 10, None))]:
            with self.subTest(mounted=mounted), self.assertLogs("test.maka_host_agent", "WARNING") as logs:
                self.assertEqual(self._run_agent(_FakeEnvironment(mounted=mounted, downloads=files)), expected)
                self.assertIn("failed to collect optional trajectory.json", logs.output[0])
                self.assertTrue(trajectory.is_dir())
        trajectory.rmdir()
        env = _FakeEnvironment(mounted=False, downloads=files)
        download = env.download_file

        async def interrupted_download(source, target):
            if source.endswith("/trajectory.json"):
                target.write_bytes(b'{"message":"\xe2\x82')
                raise OSError("interrupted trajectory download")
            await download(source, target)

        with mock.patch.object(env, "download_file", interrupted_download):
            with self.assertLogs("test.maka_host_agent", "WARNING") as logs:
                self.assertEqual(self._run_agent(env), _StubAgentContext(50, 0, 10, None))
                self.assertIn("interrupted trajectory download", logs.output[0])
        self.assertFalse(trajectory.exists())
        self.assertFalse(tmp.exists())

        del files["trajectory.json"]
        self.assertEqual(self._run_agent(_FakeEnvironment(mounted=False, downloads=files)),
                         _StubAgentContext(50, 0, 10, None))
        self.assertFalse(trajectory.exists())

    def test_run_deducts_setup_elapsed_and_fails_when_budget_exhausted(self):
        self._write_artifacts(_completed())
        for budget, readings, remaining in [(5000, [100.0, 101.2], 3800), (1000, [200.0, 201.0], None)]:
            env = _FakeEnvironment()
            agent = _make_agent(self.logs_dir, timeout_ms=budget)
            # Patch the adapter's clock without replacing asyncio's monotonic clock.
            clock = types.SimpleNamespace(monotonic=iter(readings).__next__)
            with mock.patch.object(_MOD, "time", clock):
                if remaining is None:
                    with self.assertRaisesRegex(MakaInfraError, "exhausted before guest-run started"):
                        self._run_agent(env, agent)
                    self.assertEqual(env.commands("guest-run"), [])
                    self._assert_request_cleaned(env)
                else:
                    self._run_agent(env, agent)
                    [(cmd, _, _)] = env.commands("guest-run")
                    self.assertIn(f"--timeout-ms {remaining}", cmd)

    def test_run_persists_guest_failure_without_syncing_logs(self):
        for mounted in (False, True):
            with self.subTest(mounted=mounted):
                logs = self.logs_dir / str(mounted)
                env = _FakeEnvironment(
                    mounted=mounted, guest=_ExecResult(42, "guest output", "cold-start-sentinel")
                )
                with self.assertRaises(MakaInfraError) as ctx:
                    self._run_agent(env, _make_agent(logs))
                self.assertEqual(str(ctx.exception), "maka-eval guest-run exited with 42: cold-start-sentinel")
                self.assertIsNone(ctx.exception.__cause__)
                for stream, expected in [("stdout", "guest output"), ("stderr", "cold-start-sentinel")]:
                    log = logs / "maka" / f"guest-run.{stream}.log"
                    self.assertEqual(log.read_text(encoding="utf-8"), expected)
                self._assert_request_cleaned(env)
                self.assertFalse(env.prepared_logs)
                self.assertEqual(env.downloaded_files, [])


if __name__ == "__main__":
    unittest.main()
