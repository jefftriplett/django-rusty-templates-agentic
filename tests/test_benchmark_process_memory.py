import pytest

from scripts import benchmark_process_memory as benchmark


@pytest.mark.parametrize(
    "growth,expected",
    [
        ([100_000, 100_000, 100_000, 100_000], True),
        # A cache or the allocator settling, not a leak.
        ([100_000, 100_000, 0, 0], False),
        ([0, 100_000, 100_000, 100_000], False),
        ([31_000, 31_000, 31_000, 31_000], False),
        ([0, 0, 0, 0], False),
        ([], False),
    ],
)
def test_leaking_needs_growth_in_every_window(growth, expected):
    assert benchmark.leaking(growth, runs=1000, limit=32) is expected


def test_growth_excludes_the_warm_up(monkeypatch):
    calls = []
    monkeypatch.setattr(benchmark, "memory", lambda: len(calls))
    growth = benchmark.measure_growth(lambda: calls.append(1), runs=5, windows=3)
    assert growth == [5, 5, 5]
    assert len(calls) == 5 * (benchmark.WARMUP_WINDOWS + 3)


@pytest.mark.parametrize("engine,exit_code", [("rusty", 1), ("django", 0)])
def test_only_rusty_leaks_fail_the_run(monkeypatch, capsys, engine, exit_code):
    def run_worker(name, case):
        return [10**9] * benchmark.WINDOWS if name == engine else [0]

    monkeypatch.setattr(benchmark, "run_worker", run_worker)
    monkeypatch.setattr(benchmark.sys, "argv", ["memory", "--case", "mixed"])
    assert benchmark.main() == exit_code
    assert "LEAK" in capsys.readouterr().out
