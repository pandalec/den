from __future__ import annotations

from dataclasses import dataclass
from typing import Callable

HEADLESS_CASES = frozenset(
    {
        "ENV-01",
        "ENV-02",
        "ENV-03",
        "SES-01",
        "SES-02",
        "SES-03",
        "SES-04",
        "PRJ-01",
        "PRJ-03",
        "PRJ-04",
        "PRJ-05",
        "TOOL-01",
        "TOOL-02",
        "TOOL-03",
        "TOOL-04",
        "STA-01",
        "EVT-01",
        "CFG-01",
        "CFG-03",
        "CLP-01",
        "RMT-01",
        "RMT-03",
        "RMT-04",
        "RMT-11",
        "RMT-12",
        "RMT-13",
        "RMT-14",
        "RMT-16",
        "RMT-18",
        "REC-04",
        "ERR-01",
        "ERR-02",
        "ERR-03",
        "ERR-04",
        "ERR-05",
        "ERR-06",
        "ERR-07",
        "EDT-01",
        "EDT-02",
        "ROB-01",
        "PKG-01",
        "PKG-02",
        "PKG-03",
        "DOC-01",
        "DOCKER-01",
        "DOCKER-02",
    }
)

PARALLEL_CASES = frozenset(
    {
        "ENV-01",
        "ENV-02",
        "SES-01",
        "SES-02",
        "SES-03",
        "SES-04",
        "PRJ-01",
        "PRJ-03",
        "PRJ-04",
        "PRJ-05",
        "TOOL-01",
        "TOOL-02",
        "TOOL-03",
        "TOOL-04",
        "STA-01",
        "EVT-01",
        "CFG-01",
        "RMT-03",
        "ERR-01",
        "ERR-02",
        "ERR-03",
        "ERR-04",
        "ERR-05",
        "ERR-06",
        "EDT-01",
        "EDT-02",
        "ROB-01",
        "PKG-01",
        "DOC-01",
    }
)

BUDGET_QUIET_SECONDS = 61


@dataclass(frozen=True)
class Case:
    id: str
    title: str
    function: Callable[..., None]
    visual: bool
    parallel: bool


def make_case(case_id: str, title: str, function: Callable[..., None]) -> Case:
    return Case(
        id=case_id,
        title=title,
        function=function,
        visual=case_id not in HEADLESS_CASES,
        parallel=case_id in PARALLEL_CASES,
    )
