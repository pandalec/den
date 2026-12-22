from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import common
import policy
import run as runner
from cases.test_err_rob import wait_for_budget_expiry
from cases.test_rmt import attach_wrapper_pattern, registered_hosts


class PolicyTests(unittest.TestCase):
    def test_parallel_cases_are_headless(self):
        self.assertLessEqual(policy.PARALLEL_CASES, policy.HEADLESS_CASES)

    def test_budget_quiet_wait_honors_the_deadline(self):
        self.assertGreater(policy.BUDGET_QUIET_SECONDS, 60)
        with (
            mock.patch("cases.test_err_rob.time.monotonic", return_value=100.0),
            mock.patch("cases.test_err_rob.time.sleep") as sleep,
        ):
            wait_for_budget_expiry(100.0 + policy.BUDGET_QUIET_SECONDS)
            sleep.assert_called_once_with(float(policy.BUDGET_QUIET_SECONDS))
        with (
            mock.patch("cases.test_err_rob.time.monotonic", return_value=200.0),
            mock.patch("cases.test_err_rob.time.sleep") as sleep,
        ):
            wait_for_budget_expiry(100.0)
            sleep.assert_not_called()

    def test_unknown_case_is_visual_and_serial(self):
        case = policy.make_case("NEW-01", "new", lambda run: None)
        self.assertTrue(case.visual)
        self.assertFalse(case.parallel)

    def test_inventory_matches_the_plan(self):
        planned = [case_id for case_id, _ in runner.PLAN]
        self.assertEqual(len(planned), len(set(planned)))
        collected = {case.id for case in runner.collect()}
        self.assertEqual(collected, set(planned))

    def test_only_accepts_a_case_or_group(self):
        self.assertTrue(runner.wanted("SES-03", "ENV,SES-03"))
        self.assertTrue(runner.wanted("SES-03", "SES"))
        self.assertFalse(runner.wanted("SES-03", "ENV"))

    def test_visual_case_skips_without_calling_the_case(self):
        called = []

        def function(run):
            called.append(True)

        case = policy.Case("WIN-01", "visual", function, True, False)
        with tempfile.TemporaryDirectory() as directory:
            cfg = common.Config(headless_local=True, out=Path(directory))
            results, executed = runner.run_cases(cfg, [case])
            self.assertEqual(executed, 1)
            self.assertEqual(called, [])
            self.assertEqual(results[-1].status, common.SKIP)
            self.assertFalse((Path(directory) / "shots").exists())

    def test_headless_look_does_not_capture(self):
        with tempfile.TemporaryDirectory() as directory:
            cfg = common.Config(out=Path(directory))
            results = []
            run = common.Run("ENV-01", "headless", cfg, results, visual=False)
            run.look(common.OK, False)
            self.assertEqual(results, [])
            self.assertFalse((Path(directory) / "shots").exists())

    def test_result_roundtrip(self):
        expected = common.Result("ENV-01", "PASS", None, 0, 1.2, None)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "results.ndjson"
            path.write_text(expected.as_json() + "\n")
            self.assertEqual(runner.read_results(path), [expected])

    def test_attach_wrapper_pattern_is_session_specific(self):
        pattern = attach_wrapper_pattern("abc123")
        self.assertRegex("ssh -t host attach-session abc123", pattern)
        self.assertNotRegex("ssh -t host attach-session abc124", pattern)
        self.assertNotRegex("ssh -t host attach-session abc123:nvim", pattern)
        self.assertNotRegex("ssh -t host attach-session prefixabc123", pattern)
        self.assertNotRegex("bash -c pgrep -f '[a]ttach-session.*abc123'", pattern)

    def test_registered_hosts_matches_complete_entries(self):
        hosts = registered_hosts('hosts = ["panda@den-b", "panda@den-c-docker"]')
        self.assertNotIn("panda@den-c", hosts)
        self.assertIn("panda@den-c-docker", hosts)
        self.assertIn("panda@den-c", registered_hosts('hosts = ["panda@den-c"]'))
        with self.assertRaises(ValueError):
            registered_hosts('hosts = "panda@den-c"')

    def test_worker_failure_cannot_reuse_stale_results(self):
        with tempfile.TemporaryDirectory() as directory:
            cfg = common.Config(out=Path(directory))
            out = cfg.out / "workers" / "parallel-000-env-01"
            out.mkdir(parents=True)
            stale = common.Result("ENV-01", "PASS", None, 0, 1.0, None)
            (out / "results.ndjson").write_text(stale.as_json() + "\n")
            (out / "shots").mkdir()
            (out / "shots" / "stale.png").write_text("stale")
            case = policy.make_case("ENV-01", "env", lambda run: None)
            completed = subprocess.CompletedProcess([], 2, "", "boom")
            with (
                mock.patch.object(runner.subprocess, "run", return_value=completed),
                mock.patch.object(
                    runner, "new_worker_root", return_value=Path(directory) / "root"
                ),
            ):
                worker = runner.run_worker(cfg, [case], "parallel-000-env-01")
            self.assertEqual(worker.code, 2)
            self.assertFalse((out / "shots").exists())
            self.assertTrue(
                any(
                    result.status == common.FAIL and result.note is None
                    for result in worker.results
                )
            )
            self.assertFalse(
                any(
                    result.status == "PASS" and result.note is None
                    for result in worker.results
                )
            )
            self.assertIn("boom", worker.output)

    def test_worker_exit_one_preserves_fresh_case_results(self):
        with tempfile.TemporaryDirectory() as directory:
            cfg = common.Config(out=Path(directory))
            cases = [
                policy.make_case("ENV-01", "env", lambda run: None),
                policy.make_case("SES-01", "session", lambda run: None),
                policy.make_case("PRJ-04", "project", lambda run: None),
            ]

            def finish(command, env, capture_output, text):
                out = Path(command[command.index("--out") + 1])
                results = [
                    common.Result("ENV-01", "PASS", None, 0, 1.0, None),
                    common.Result("SES-01", common.FAIL, None, 0, 1.0, None),
                    common.Result("PRJ-04", common.SKIP, None, 0, 1.0, None),
                ]
                (out / "results.ndjson").write_text(
                    "".join(result.as_json() + "\n" for result in results)
                )
                return subprocess.CompletedProcess(command, 1, "", "case failed")

            with (
                mock.patch.object(runner.subprocess, "run", side_effect=finish),
                mock.patch.object(
                    runner, "new_worker_root", return_value=Path(directory) / "root"
                ),
            ):
                worker = runner.run_worker(cfg, cases, "serial")
            final = {
                result.case: result.status
                for result in worker.results
                if result.note is None
            }
            self.assertEqual(
                final,
                {"ENV-01": "PASS", "SES-01": common.FAIL, "PRJ-04": common.SKIP},
            )

    def test_remote_restart_stops_the_old_daemon_before_starting(self):
        class Host:
            def __init__(self):
                self.calls = []
                self.pids = iter(["4242\n", ""])

            def run(self, argv, input=None, env=None):
                self.calls.append(list(argv))
                if argv[:2] == ["kill", "-TERM"]:
                    self.pids = iter([""])
                return common.Proc(argv, 0, "", "", 0)

            def shell(self, command, **kw):
                self.calls.append(["shell", command])
                out = next(self.pids, "") if command.startswith("pgrep -x dend") else ""
                return common.Proc(["bash", "-c", command], 0, out, "", 0)

            def den(self, *args, **kw):
                self.calls.append(["den", *args])
                return common.Proc(["den", *args], 0, "", "", 0)

        host = Host()
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(host=host)
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertTrue(run.remote_restart())
        self.assertEqual(host.calls[0], ["systemctl", "--user", "stop", "den"])
        killed = host.calls.index(["kill", "-TERM", "4242"])
        started = host.calls.index(["systemctl", "--user", "start", "den"])
        self.assertLess(killed, started)

    def test_remote_restart_waits_for_kill_to_be_reaped(self):
        class Host:
            def __init__(self):
                self.calls = []
                self.pid = "4242\n"
                self.killed = False

            def run(self, argv, input=None, env=None):
                self.calls.append(list(argv))
                if argv[:2] == ["kill", "-KILL"]:
                    self.killed = True
                return common.Proc(argv, 0, "", "", 0)

            def shell(self, command, **kw):
                self.calls.append(["shell", command])
                out = self.pid if command.startswith("pgrep -x dend") else ""
                if self.killed:
                    self.pid = ""
                return common.Proc(["bash", "-c", command], 0, out, "", 0)

            def den(self, *args, **kw):
                self.calls.append(["den", *args])
                return common.Proc(["den", *args], 0, "", "", 0)

        host = Host()
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(host=host)
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertTrue(run.remote_restart())
        self.assertIn(["kill", "-KILL", "4242"], host.calls)
        self.assertIn(["systemctl", "--user", "start", "den"], host.calls)

    def test_remote_restart_never_spawns_a_second_daemon_during_systemd_start(self):
        class Host:
            def __init__(self):
                self.calls = []
                self.pids = iter(["4242\n", ""])
                self.status_calls = 0

            def run(self, argv, input=None, env=None):
                self.calls.append(list(argv))
                return common.Proc(argv, 0, "", "", 0)

            def shell(self, command, **kw):
                self.calls.append(["shell", command])
                if command == "systemctl --user is-active den":
                    out = "activating\n"
                elif command.startswith("pgrep -x dend"):
                    out = next(self.pids, "")
                else:
                    out = ""
                return common.Proc(["bash", "-c", command], 0, out, "", 0)

            def den(self, *args, **kw):
                self.calls.append(["den", *args])
                self.status_calls += 1
                code = 0 if self.status_calls >= 3 else 1
                return common.Proc(["den", *args], code, "", "", 0)

        host = Host()
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(host=host)
        with (
            mock.patch.object(common, "DAEMON_FALLBACK_GRACE", 0, create=True),
            mock.patch.object(common.time, "monotonic", return_value=100),
            mock.patch.object(common.time, "sleep", lambda _: None),
        ):
            self.assertTrue(run.remote_restart())
        self.assertEqual(host.status_calls, 3)
        self.assertNotIn(
            ["niri", "msg", "action", "spawn", "--", "den", "daemon"],
            host.calls,
        )

    def test_worker_pid_ownership(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            process = proc / "42"
            process.mkdir()
            process.joinpath("environ").write_bytes(
                b"PATH=/usr/bin\0DEN_TEST_WORKER_ROOT=/worker/a\0"
            )
            self.assertTrue(common.worker_owns_pid(42, root="/worker/a", proc=proc))
            self.assertFalse(common.worker_owns_pid(42, root="/worker/b", proc=proc))
            self.assertFalse(common.worker_owns_pid(43, root="/worker/a", proc=proc))
            self.assertTrue(common.worker_owns_pid(43, root="", proc=proc))

    def test_worker_root_stays_short(self):
        root = runner.new_worker_root()
        try:
            self.assertEqual(root.parent, Path("/tmp"))
            self.assertLessEqual(len(str(root)), 24)
        finally:
            root.rmdir()

    def test_worker_ssh_config_is_explicit(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with mock.patch.dict(os.environ, {"HOME": "/home/panda", "PATH": "/usr/bin"}, clear=True):
                runner.prepare_worker(root)
                config = root / "home" / ".ssh" / "config"
                wrapper = root / "bin" / "ssh"
                self.assertEqual(os.environ["DEN_TEST_SSH_CONFIG"], str(config))
                self.assertEqual(os.environ["DEN_TEST_REAL_HOME"], "/home/panda")
                self.assertTrue(config.exists())
                self.assertTrue(os.access(wrapper, os.X_OK))
                self.assertIn('-F "$DEN_TEST_SSH_CONFIG"', wrapper.read_text())
                self.assertTrue(os.environ["PATH"].startswith(f"{root / 'bin'}:"))


if __name__ == "__main__":
    unittest.main()
