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
from cases.test_rec_pkg import _upgrade_package
from cases.test_rmt import (
    attach_wrapper_pattern,
    logical_attach_pids,
    registered_hosts,
)


class RestartMachine:
    def __init__(
        self,
        systemd=False,
        executable="/usr/bin/dend",
        pids=(4242,),
        live=True,
        socket_pids=None,
    ):
        self.systemd = systemd
        self.executable = executable
        self.executables = {}
        self.systemd_pids = None
        self.pids = list(pids)
        self.socket_pids = list(socket_pids) if socket_pids is not None else list(pids)
        self.live = set(pids) if live else set()
        self.calls = []
        self.status_calls = 0
        self.status_after = 1
        self.term_kills = True
        self.start_code = 0
        self.spawn_code = 0
        self.stop_code = 0
        self.new_pid = 4343

    def run(self, argv, input=None, env=None):
        self.calls.append(list(argv))
        code = 0
        out = ""
        if argv[:2] == ["kill", "-0"]:
            code = 0 if int(argv[2]) in self.live else 1
        elif argv[:2] in (["kill", "-TERM"], ["kill", "-KILL"]):
            pid = int(argv[2])
            if argv[1] == "-KILL" or self.term_kills:
                self.live.discard(pid)
        elif argv[0] == "readlink":
            pid = int(argv[1].split("/")[2])
            if pid in self.live:
                out = f"{self.executables.get(pid, self.executable)}\n"
            else:
                code = 1
        elif argv[0] == "grep":
            pid = int(argv[-1].split("/")[2])
            systemd = (
                self.systemd
                if self.systemd_pids is None
                else pid in self.systemd_pids
            )
            code = 0 if systemd and pid in self.live else 1
        elif argv[:3] == ["systemctl", "--user", "stop"]:
            code = self.stop_code
        elif argv[:3] == ["systemctl", "--user", "start"]:
            code = self.start_code
            if code == 0:
                self.pids.append(self.new_pid)
                self.socket_pids.append(self.new_pid)
                self.live.add(self.new_pid)
        elif argv[:4] == ["niri", "msg", "action", "spawn"]:
            code = self.spawn_code
            if code == 0:
                self.pids.append(self.new_pid)
                self.socket_pids.append(self.new_pid)
                self.live.add(self.new_pid)
        return common.Proc(argv, code, out, "", 0)

    def shell(self, command, **kw):
        self.calls.append(["shell", command])
        out = ""
        if command.startswith("ss -xlpn"):
            out = "".join(
                f'users:(("dend",pid={pid},fd=10))\n'
                for pid in self.socket_pids
                if pid in self.live
            )
        elif command == "systemctl --user is-active den":
            out = "active\n" if self.systemd and self.live else "inactive\n"
        return common.Proc(["bash", "-c", command], 0, out, "", 0)

    def den(self, *args, **kw):
        self.calls.append(["den", *args])
        self.status_calls += 1
        answering = any(pid in self.live for pid in self.socket_pids)
        code = 0 if answering and self.status_calls >= self.status_after else 1
        return common.Proc(["den", *args], code, "", "", 0)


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

    def test_machine_only_config_and_text_clipboard_cases_do_not_capture_screens(self):
        for case_id in ("CFG-03", "CLP-01"):
            with self.subTest(case=case_id):
                self.assertIn(case_id, policy.HEADLESS_CASES)
                self.assertFalse(policy.make_case(case_id, case_id, lambda run: None).visual)

    def test_mode_only_skip_drops_its_unused_baseline_shots(self):
        with tempfile.TemporaryDirectory() as directory:
            cfg = common.Config(out=Path(directory))
            results = []
            run = common.Run("WIN-01", "visual", cfg, results, visual=True)
            run.status = common.SKIP
            run.shot = "WIN-01/00-before.png"
            shots = cfg.shots / "WIN-01"
            shots.mkdir(parents=True)
            (shots / "00-before.png").write_bytes(b"png")
            with mock.patch.dict(os.environ, {"WAYLAND_DISPLAY": "wayland-1"}):
                run.finish(clean=False)
            self.assertFalse(shots.exists())
            self.assertIsNone(results[-1].shot)

    def test_executed_visual_case_keeps_its_shots(self):
        with tempfile.TemporaryDirectory() as directory:
            cfg = common.Config(out=Path(directory))
            results = [common.Result("WIN-01", common.OK, "shown", 1)]
            run = common.Run("WIN-01", "visual", cfg, results, visual=True)
            run.status = "PASS"
            run.shot = "WIN-01/01-ok.png"
            shots = cfg.shots / "WIN-01"
            shots.mkdir(parents=True)
            (shots / "01-ok.png").write_bytes(b"png")
            with mock.patch.dict(os.environ, {"WAYLAND_DISPLAY": "wayland-1"}):
                run.finish(clean=False)
            self.assertTrue((shots / "01-ok.png").exists())
            self.assertEqual(results[-1].shot, "WIN-01/01-ok.png")

    def test_inventory_matches_the_plan(self):
        planned = [case_id for case_id, _ in runner.PLAN]
        self.assertEqual(len(planned), len(set(planned)))
        collected = {case.id for case in runner.collect()}
        self.assertEqual(collected, set(planned))

    def test_only_accepts_a_case_or_group(self):
        self.assertTrue(runner.wanted("SES-03", "ENV,SES-03"))
        self.assertTrue(runner.wanted("SES-03", "SES"))
        self.assertFalse(runner.wanted("SES-03", "ENV"))

    def test_package_upgrade_only_relieves_copied_vm_files(self):
        class Local:
            def __init__(self, installed):
                self.installed = installed
                self.calls = []

            def run(self, argv, input=None, env=None):
                self.calls.append(list(argv))
                code = 0 if self.installed else 1
                out = "zmx\t\t1.0.2\n" if argv == ["zmx", "version"] else ""
                if argv == ["zmx", "version"] or argv[0] == "test":
                    code = 0
                if argv[:3] == ["sudo", "-n", "pacman"]:
                    code = 0
                return common.Proc(argv, code, out, "", 0)

        copied = Local(installed=False)
        _upgrade_package(SimpleNamespace(local=copied), "/tmp/candidate.pkg")
        transaction = copied.calls[-1]
        self.assertIn("--assume-installed", transaction)
        self.assertIn("zmx=1.0.2", transaction)
        self.assertEqual(transaction.count("--overwrite"), 2)
        self.assertNotIn("--nodeps", transaction)

        owned = Local(installed=True)
        _upgrade_package(SimpleNamespace(local=owned), "/tmp/candidate.pkg")
        transaction = owned.calls[-1]
        self.assertNotIn("--assume-installed", transaction)
        self.assertNotIn("--overwrite", transaction)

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

    def test_clean_waits_for_close_before_killing_wrappers(self):
        class Local:
            def __init__(self):
                self.events = []
                self.closed = False

            def den(self, *args, **kw):
                return common.Proc(["den", *args], 0, "", "", 0)

            def den_list(self):
                return []

            def screens(self):
                return [] if self.closed else [{"id": 2}]

            def run(self, argv, input=None, env=None):
                self.events.append(("run", tuple(argv)))
                return common.Proc(argv, 0, "", "", 0)

            def wait(self, predicate, timeout=8, interval=0.25):
                self.events.append(("wait",))
                self.closed = True
                return predicate()

        local = Local()
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(
            local=local,
            pristine={},
            baseline_sessions=set(),
            baseline_screens={1},
            remote=None,
        )
        with (
            mock.patch.object(common.time, "sleep", lambda _: None),
            mock.patch.object(common, "orphan_watchers", return_value=[42]),
            mock.patch.object(common, "wrapper_pids", return_value=[43]),
            mock.patch.object(common, "deaf_sockets", return_value=[]),
        ):
            run.clean()
        close = next(
            index
            for index, event in enumerate(local.events)
            if event[0] == "run" and "close-window" in event[1]
        )
        wait = local.events.index(("wait",))
        kill = next(
            index
            for index, event in enumerate(local.events)
            if event[0] == "run" and event[1][:2] == ("kill", "-9")
        )
        self.assertLess(close, wait)
        self.assertLess(wait, kill)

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

    def test_strict_screens_distinguishes_an_empty_desktop_from_query_failure(self):
        machine = SimpleNamespace(
            name="den-b",
            run=mock.Mock(
                return_value=common.Proc(["niri"], 1, "", "socket missing", 0)
            ),
        )
        with self.assertRaises(RuntimeError):
            common.Machine.screens_strict(machine)
        machine.run.return_value = common.Proc(["niri"], 0, "[]", "", 0)
        self.assertEqual(common.Machine.screens_strict(machine), [])
        machine.run.return_value = common.Proc(["niri"], 0, "not json", "", 0)
        with self.assertRaises(RuntimeError):
            common.Machine.screens_strict(machine)
        machine.run.return_value = common.Proc(["niri"], 0, "{}", "", 0)
        with self.assertRaises(RuntimeError):
            common.Machine.screens_strict(machine)

    def test_attach_wrapper_pattern_is_session_specific(self):
        pattern = attach_wrapper_pattern("abc123")
        self.assertRegex("ssh -t host attach-session abc123", pattern)
        self.assertNotRegex("ssh -t host attach-session abc124", pattern)
        self.assertNotRegex("ssh -t host attach-session abc123:nvim", pattern)
        self.assertNotRegex("ssh -t host attach-session prefixabc123", pattern)
        self.assertNotRegex("bash -c pgrep -f '[a]ttach-session.*abc123'", pattern)

    def test_logical_attach_ignores_terminal_cmdline_lookalikes(self):
        run = SimpleNamespace(
            cfg=SimpleNamespace(remote="panda@den-b"),
            local=SimpleNamespace(
                shell=mock.Mock(
                    return_value=SimpleNamespace(
                        out=(
                            "123 den host attach panda@den-b abc123\n"
                            "124 ghostty --class=den -e env DEN_LAUNCH=1 den host attach panda@den-b abc123\n"
                            "125 den host attach panda@den-b abc123:nvim\n"
                            "126 den host attach panda@den-b prefixabc123\n"
                            "127 den host attach panda@den-c abc123\n"
                            "128 den host attach panda@den-b abc123 extra\n"
                        )
                    )
                )
            ),
        )
        self.assertEqual(logical_attach_pids(run, "abc123"), [123])
        self.assertEqual(run.local.shell.call_count, 1)

    def test_logical_attach_prefers_the_parent_and_falls_back_to_ssh(self):
        run = SimpleNamespace(
            cfg=SimpleNamespace(remote="panda@den-b"),
            local=SimpleNamespace(
                shell=mock.Mock(
                    return_value=SimpleNamespace(
                        out="123 /usr/bin/den host attach panda@den-b abc123\n"
                    )
                )
            ),
        )
        self.assertEqual(logical_attach_pids(run, "abc123"), [123])
        self.assertEqual(run.local.shell.call_count, 1)
        run.local.shell.side_effect = [SimpleNamespace(out=""), SimpleNamespace(out="456\n")]
        self.assertEqual(logical_attach_pids(run, "abc123"), [456])
        self.assertEqual(run.local.shell.call_count, 3)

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
        host = RestartMachine(systemd=True)
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(host=host, daemon_launches={})
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertTrue(run.remote_restart())
        stop = ["systemctl", "--user", "stop", "den"]
        killed = host.calls.index(["kill", "-TERM", "4242"])
        started = host.calls.index(["systemctl", "--user", "start", "den"])
        self.assertLess(host.calls.index(stop), killed)
        self.assertLess(killed, started)

    def test_remote_restart_waits_for_kill_to_be_reaped(self):
        host = RestartMachine(systemd=True)
        host.term_kills = False
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(host=host, daemon_launches={})
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertTrue(run.remote_restart())
        self.assertIn(["kill", "-KILL", "4242"], host.calls)
        self.assertIn(["systemctl", "--user", "start", "den"], host.calls)

    def test_remote_restart_polls_systemd_start_without_spawning(self):
        host = RestartMachine(systemd=True)
        host.status_after = 3
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(host=host, daemon_launches={})
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertTrue(run.remote_restart())
        self.assertEqual(host.status_calls, 3)
        self.assertFalse(any(call[0] == "niri" for call in host.calls))

    def test_restart_preserves_daemon_launch_mode_and_executable(self):
        for systemd in (False, True):
            local = RestartMachine(
                systemd=systemd,
                executable="/home/panda/.local/bin/dend",
            )
            run = object.__new__(common.Run)
            run.cfg = SimpleNamespace(
                isolated=False,
                local=local,
                daemon_launches={},
            )
            with mock.patch.object(common.time, "sleep", lambda _: None):
                self.assertTrue(run.dend_restart())
            self.assertEqual(
                ["systemctl", "--user", "stop", "den"] in local.calls,
                systemd,
            )
            self.assertEqual(
                ["systemctl", "--user", "start", "den"] in local.calls,
                systemd,
            )
            spawned = [
                "niri",
                "msg",
                "action",
                "spawn",
                "--",
                "/home/panda/.local/bin/dend",
            ]
            self.assertEqual(spawned in local.calls, not systemd)

        host = RestartMachine(executable="/usr/local/bin/dend")
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(host=host, daemon_launches={})
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertTrue(run.remote_restart())
        self.assertIn(
            ["niri", "msg", "action", "spawn", "--", "/usr/local/bin/dend"],
            host.calls,
        )

    def test_start_uses_recorded_mode_when_daemon_is_down(self):
        for systemd in (False, True):
            local = RestartMachine(systemd=systemd, live=False)
            run = object.__new__(common.Run)
            run.cfg = SimpleNamespace(
                isolated=False,
                local=local,
                daemon_launches={
                    "local": common.DaemonLaunch(
                        systemd,
                        "/usr/bin/dend",
                        (4242,),
                    )
                },
            )
            with mock.patch.object(common.time, "sleep", lambda _: None):
                self.assertTrue(run.dend_start())
            self.assertEqual(
                ["systemctl", "--user", "start", "den"] in local.calls,
                systemd,
            )
            self.assertEqual(
                ["niri", "msg", "action", "spawn", "--", "/usr/bin/dend"]
                in local.calls,
                not systemd,
            )

    def test_direct_start_without_launch_identity_fails(self):
        local = RestartMachine(live=False, pids=())
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(
            isolated=False,
            local=local,
            daemon_launches={},
        )
        self.assertFalse(run.dend_start())
        self.assertNotIn(["systemctl", "--user", "start", "den"], local.calls)
        self.assertFalse(any(call[0] == "niri" for call in local.calls))

    def test_restart_targets_only_the_socket_owner(self):
        local = RestartMachine(
            executable="/home/panda/.local/bin/dend",
            pids=(759, 5696),
            socket_pids=(759,),
        )
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(
            isolated=False,
            local=local,
            daemon_launches={},
        )
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertTrue(run.dend_restart())
        self.assertIn(["kill", "-TERM", "759"], local.calls)
        self.assertNotIn(["kill", "-TERM", "5696"], local.calls)
        self.assertNotIn(["kill", "-KILL", "5696"], local.calls)
        self.assertIn(5696, local.live)

    def test_start_rejects_the_existing_socket_owner(self):
        local = RestartMachine()
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(
            isolated=False,
            local=local,
            daemon_launches={},
        )
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertFalse(run.dend_start())
        self.assertIn(
            ["niri", "msg", "action", "spawn", "--", "/usr/bin/dend"],
            local.calls,
        )

    def test_start_rejects_foreign_daemon_identity(self):
        wrong_mode = RestartMachine(systemd=False)
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertFalse(
                common.start_daemon(
                    wrong_mode,
                    common.DaemonLaunch(True, "/usr/bin/dend"),
                    1,
                    0,
                )
            )
        wrong_executable = RestartMachine(
            systemd=False,
            executable="/usr/local/bin/dend",
        )
        with mock.patch.object(common.time, "sleep", lambda _: None):
            self.assertFalse(
                common.start_daemon(
                    wrong_executable,
                    common.DaemonLaunch(False, "/usr/bin/dend"),
                    1,
                    0,
                )
            )

    def test_restart_rejects_launch_identity_mismatch(self):
        for recorded_systemd, detected_systemd in ((True, False), (False, True)):
            local = RestartMachine(systemd=detected_systemd)
            run = object.__new__(common.Run)
            run.cfg = SimpleNamespace(
                isolated=False,
                local=local,
                daemon_launches={
                    "local": common.DaemonLaunch(
                        recorded_systemd,
                        "/usr/bin/dend",
                        (4242,),
                    )
                },
            )
            self.assertFalse(run.dend_restart())
            self.assertFalse(any(call[:2] == ["kill", "-TERM"] for call in local.calls))

        local = RestartMachine(executable="/usr/local/bin/dend")
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(
            isolated=False,
            local=local,
            daemon_launches={
                "local": common.DaemonLaunch(False, "/usr/bin/dend", (4242,))
            },
        )
        self.assertFalse(run.dend_restart())
        self.assertFalse(any(call[:2] == ["kill", "-TERM"] for call in local.calls))

    def test_start_and_stop_fail_closed(self):
        spawn_failure = RestartMachine(pids=(5150,))
        spawn_failure.spawn_code = 1
        self.assertFalse(
            common.start_daemon(
                spawn_failure,
                common.DaemonLaunch(False, "/usr/bin/dend", (4242,)),
                1,
                0,
            )
        )
        start_failure = RestartMachine(systemd=True, pids=(5150,))
        start_failure.start_code = 1
        self.assertFalse(
            common.start_daemon(
                start_failure,
                common.DaemonLaunch(True, "/usr/bin/dend", (4242,)),
                1,
                0,
            )
        )
        stop_failure = RestartMachine(systemd=True)
        stop_failure.stop_code = 1
        self.assertFalse(
            common.stop_daemon(
                stop_failure,
                common.DaemonLaunch(True, "/usr/bin/dend", (4242,)),
            )
        )
        relative = RestartMachine()
        self.assertFalse(
            common.start_daemon(
                relative,
                common.DaemonLaunch(False, "dend", (4242,)),
                1,
                0,
            )
        )
        self.assertFalse(any(call[0] == "niri" for call in relative.calls))

    def test_unknown_identity_fails_all_restart_entry_points(self):
        local = RestartMachine(live=False, pids=())
        run = object.__new__(common.Run)
        run.cfg = SimpleNamespace(
            isolated=False,
            local=local,
            daemon_launches={},
        )
        self.assertFalse(run.dend_stop())
        self.assertFalse(run.dend_restart())
        host = RestartMachine(live=False, pids=())
        run.cfg = SimpleNamespace(host=host, daemon_launches={})
        self.assertFalse(run.remote_restart())

    def test_detect_rejects_ambiguous_socket_owners(self):
        different_executables = RestartMachine(
            pids=(759, 5696),
            socket_pids=(759, 5696),
        )
        different_executables.executables = {
            759: "/home/panda/.local/bin/dend",
            5696: "/usr/local/bin/dend",
        }
        self.assertIsNone(common.detect_daemon_launch(different_executables))
        different_modes = RestartMachine(
            pids=(759, 5696),
            socket_pids=(759, 5696),
        )
        different_modes.systemd_pids = {759}
        self.assertIsNone(common.detect_daemon_launch(different_modes))
        missing_executable = RestartMachine()
        missing_executable.executables = {4242: ""}
        self.assertIsNone(common.detect_daemon_launch(missing_executable))

    def test_recorded_identity_rechecks_ambiguous_owners(self):
        local = RestartMachine(
            pids=(759, 5696),
            socket_pids=(759, 5696),
        )
        local.executables = {
            759: "/home/panda/.local/bin/dend",
            5696: "/usr/local/bin/dend",
        }
        cfg = SimpleNamespace(
            daemon_launches={
                "local": common.DaemonLaunch(False, "/usr/bin/dend", (4242,))
            }
        )
        self.assertIsNone(common.recorded_daemon_launch(cfg, "local", local))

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
