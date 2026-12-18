from __future__ import annotations


def test_doc_01_doctor_output(run):
    project = run.open_workspace(run.workspace_dir("doctor"))
    run.check("the workspace is open", bool(project) and run.wait_listed(project), project or "no name")
    if not project:
        return

    def journal_entries() -> list:
        dump = run.local.den_json("doctor", "--json")
        if not isinstance(dump, dict):
            return []
        entries = dump.get("journal")
        return entries if isinstance(entries, list) else []

    filled = run.local.wait(lambda: bool(journal_entries()), timeout=15)
    run.check("the open left entries in the journal", bool(filled), str(journal_entries())[:120])
    human = run.local.den("doctor")
    run.check("doctor exits 0", human.code == 0, human.first())
    run.check(
        "the human output names the journal path and the entry count",
        "journal:" in human.out and "entries:" in human.out,
        human.first(2),
    )
    dump = run.local.den_json("doctor", "--json")
    run.check("doctor --json parses as an object", isinstance(dump, dict), str(dump)[:120])
    if isinstance(dump, dict):
        entries = dump.get("journal")
        run.check(
            "the JSON carries a non-empty journal array",
            isinstance(entries, list) and bool(entries),
            str(entries)[:120],
        )
        run.check(
            "the JSON carries observations as an object",
            isinstance(dump.get("observations"), dict),
            str(dump.get("observations"))[:120],
        )
        path = dump.get("path")
        run.check(
            "the JSON names the journal path",
            isinstance(path, str) and path.endswith("journal.log"),
            str(path),
        )
        run.check(
            "the JSON carries seq_last as a number",
            isinstance(dump.get("seq_last"), int),
            str(dump.get("seq_last")),
        )
        run.check(
            "the human output names the same journal path",
            isinstance(path, str) and path in human.out,
            human.first(2),
        )
    run.kill_workspace(project)

    empty = run.cfg.work("doc01") / "state-empty"
    empty.mkdir(parents=True, exist_ok=True)
    missing = run.local.den("doctor", env={"XDG_STATE_HOME": str(empty)})
    run.check(
        "a missing journal is graceful with exit 0",
        missing.code == 0 and "no journal yet" in missing.out,
        missing.first(2),
    )
    missing_json = run.local.den_json("doctor", "--json", env={"XDG_STATE_HOME": str(empty)})
    run.check(
        "the JSON form of a missing journal is empty and not present",
        isinstance(missing_json, dict)
        and missing_json.get("journal") == []
        and missing_json.get("present") is False
        and missing_json.get("seq_last") == 0,
        str(missing_json)[:160],
    )

    corrupt = run.cfg.work("doc01") / "state-corrupt"
    journal = corrupt / "den" / "journal.log"
    journal.parent.mkdir(parents=True, exist_ok=True)
    journal.write_text(
        '{"type":"journal_header","version":1}\n'
        '{"seq":1,"boot":"abc123","at":1700000000000,"type":"launch_registered",'
        '"session":"abcd1234-den"}\n'
        "garbage\n"
    )
    broken = run.local.den("doctor", env={"XDG_STATE_HOME": str(corrupt)})
    run.check(
        "a corrupt journal exits non-zero",
        broken.code != 0,
        f"exit {broken.code}",
        errors_ok=True,
    )
    run.check(
        "the error names the file and the line",
        str(journal) in broken.text and "line 3" in broken.text,
        broken.first(2),
        errors_ok=True,
    )
