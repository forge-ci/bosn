"""A full run proves every platform cell, with no hosted Mac cell."""

import re
from pathlib import Path

import verify_full_coverage as full


def test_all_cells_must_succeed() -> None:
    jobs = [
        {"name": name, "conclusion": "success", "id": index}
        for index, name in enumerate(full.REQUIRED, 1)
    ]
    assert full.failures(jobs) == []
    for name in full.REQUIRED:
        assert name in " ".join(full.failures([job for job in jobs if job["name"] != name]))
    jobs[0]["conclusion"] = "skipped"
    assert full.failures(jobs)
    jobs[0]["conclusion"] = "failure"
    assert full.failures(jobs)


def test_a_release_requires_the_real_lint_jobs() -> None:
    """Attested PRs skip lint; the release gate requires these jobs of the full run."""
    workflow = (Path(__file__).resolve().parents[1] / ".github" / "workflows" / "ci.yml").read_text(
        encoding="utf-8"
    )
    for job, name, command in (
        ("lint", "Lint (rustfmt, Clippy, Python, policy)", "soldr lint --check --locked"),
        ("widget", "Desktop widget (Linux, WebKitGTK)", "soldr lint rust --check --locked"),
    ):
        assert name in full.REQUIRED
        body = re.search(rf"(?ms)^  {job}:\n(.*?)(?=^  [\w-]+:\n|\Z)", workflow)
        assert body and f"    name: {name}\n" in body[1] and command in body[1]
