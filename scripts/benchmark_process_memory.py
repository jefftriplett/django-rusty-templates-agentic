"""Check the whole process's memory, including what Rust allocates.

tracemalloc only sees Python's allocations, so a leak in the engine's own
memory would not show up in benchmark_realistic_page.py. This script reads the
process's unique memory (USS) from the operating system instead:

- growth: each case runs in windows after a warm-up. Memory a cache or the
  allocator keeps levels off; a leak grows in every window. A case fails when
  its Rusty process grows by more than --limit bytes per run in every window.
- footprint: memory retained per compiled template, before and after a render.

Each case runs in a fresh process, for Django and Rusty. Use a release build,
and run it locally: USS is too noisy on shared machines to gate CI.

    uv run --with psutil python scripts/benchmark_process_memory.py
    uv run --with psutil python scripts/benchmark_process_memory.py --case mixed
"""

import argparse
import concurrent.futures
import gc
import json
import os
import subprocess
import sys
import threading
import types
from pathlib import Path

ENGINES = ("django", "rusty")
WINDOWS = 4
# Allocators take thousands of renders to settle, so warm up for longer.
WARMUP_WINDOWS = 4
# Runs per window.
CASES = {
    "native": 4000,
    "simple_tags": 4000,
    "mixed": 4000,
    "inheritance": 3000,
    "uncached": 3000,
    "compile": 4000,
    "syntax_error": 6000,
    "render_error": 6000,
    "new_engine": 600,
    "threads": 2000,
}
TEMPLATES = {
    "base.html": "<html>{% block a %}x{% endblock %}</html>",
    "row.html": "<i>{{ row.name|title }}</i>",
    "page.html": (
        "{% extends 'base.html' %}{% block a %}{{ block.super }}"
        "{% for row in rows %}{% include 'row.html' %}{% cycle 'a' 'b' %}"
        "{% ifchanged row.group %}{{ row.group }}{% endifchanged %}{% endfor %}"
        "{% endblock %}"
    ),
}
SOURCES = {
    "native": (
        "{% regroup rows by group as groups %}{% for group in groups %}"
        "{% for row in group.list %}{{ row.name|upper|truncatechars:4 }}"
        "{{ row.price|floatformat:2 }}{% endfor %}{% endfor %}"
    ),
    "simple_tags": (
        "{% load memory_tags %}{% for row in rows %}"
        "{% echo row.name %}{% read row.group %}{% endfor %}"
    ),
    "mixed": (
        "{% load memory_tags %}{% wrap %}{% for row in rows %}{{ row.name }}"
        "{% endfor %}{% endwrap %}{% for row in rows %}{{ row.price }}{% endfor %}"
    ),
}
CARD = (
    "<div>{{ item.name|title }}{% if item.x and item.y %}<p>{{ item.x }}</p>"
    "{% else %}{{ item.y|default:'none' }}{% endif %}"
    "{% for a in item.list %}<li>{{ a.b.c }}</li>{% endfor %}</div>\n"
) * 10


def leaking(growth, runs, limit):
    """Whether every window grew by more than `limit` bytes per run."""
    return bool(growth) and all(window > runs * limit for window in growth)


def memory():
    import psutil

    gc.collect()
    return psutil.Process().memory_full_info().uss


def measure_growth(operation, runs, windows=WINDOWS):
    for _ in range(runs * WARMUP_WINDOWS):
        operation()
    samples = [memory()]
    for _ in range(windows):
        for _ in range(runs):
            operation()
        samples.append(memory())
    return [after - before for before, after in zip(samples, samples[1:])]


def setup(engine):
    import django
    from django.conf import settings

    settings.configure(INSTALLED_APPS=[], USE_TZ=True)
    django.setup()
    from django.template import Context, Engine, Library, Node

    if engine == "rusty":
        from django_rusty_templates import Engine

    register = Library()

    @register.simple_tag
    def echo(value):
        return value

    @register.simple_tag(takes_context=True)
    def read(context, value):
        return value

    class Wrap(Node):
        def __init__(self, nodelist):
            self.nodelist = nodelist

        def render(self, context):
            return self.nodelist.render(context)

    @register.tag
    def wrap(parser, token):
        nodelist = parser.parse(("endwrap",))
        parser.delete_first_token()
        return Wrap(nodelist)

    module = types.ModuleType("memory_tags")
    module.register = register
    sys.modules["memory_tags"] = module

    rows = [
        {"name": f"n{index} <b>", "group": index // 5, "price": 1.5 * index}
        for index in range(50)
    ]

    def build(cached=True):
        loader = ("django.template.loaders.locmem.Loader", TEMPLATES)
        if cached:
            loader = ("django.template.loaders.cached.Loader", [loader])
        return Engine(loaders=[loader], libraries={"memory_tags": "memory_tags"})

    return build, lambda: Context({"rows": rows})


def operation(case, build, context):
    from django.template import TemplateDoesNotExist, TemplateSyntaxError

    engine = build(cached=case != "uncached")
    if case in SOURCES:
        template = engine.from_string(SOURCES[case])
        return lambda: template.render(context())
    if case in ("inheritance", "uncached"):
        return lambda: engine.get_template("page.html").render(context())
    if case == "compile":
        return lambda: [engine.from_string(source) for source in SOURCES.values()]
    if case == "new_engine":
        return lambda: build().get_template("page.html").render(context())
    if case == "threads":
        template = engine.get_template("page.html")

        def render_in_thread():
            thread = threading.Thread(target=lambda: template.render(context()))
            thread.start()
            thread.join()

        return render_in_thread
    if case == "syntax_error":

        def failing():
            engine.from_string("{% for x %}{{ a|nope }}")

        expected = TemplateSyntaxError
    else:
        template = engine.from_string(
            "{% for row in rows %}{% include 'missing.html' %}{% endfor %}"
        )

        def failing():
            template.render(context())

        expected = TemplateDoesNotExist

    def fail():
        try:
            failing()
        except expected:
            return
        raise SystemExit(f"{case} did not raise {expected.__name__}")

    return fail


def footprint(build, count=2000):
    from django.template import Context

    engine = build()
    warm = [engine.from_string(CARD) for _ in range(50)]
    before = memory()
    templates = [engine.from_string(f"{CARD}{index}") for index in range(count)]
    compiled = memory()
    empty = Context()
    for template in templates:
        template.render(empty)
    rendered = memory()
    del warm
    return {
        "source_bytes": len(CARD),
        "compiled_bytes": round((compiled - before) / count),
        "rendered_bytes": round((rendered - before) / count),
    }


def worker(engine, case):
    build, context = setup(engine)
    if case == "footprint":
        return footprint(build)
    return measure_growth(operation(case, build, context), CASES[case])


def run_worker(engine, case):
    command = [sys.executable, str(Path(__file__).resolve()), "--worker", engine, case]
    completed = subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True)
    return json.loads(completed.stdout.splitlines()[-1])


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--case", action="append", choices=[*CASES, "footprint"])
    parser.add_argument(
        "--limit", type=float, default=32, help="Bytes of growth allowed per run"
    )
    parser.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) // 2))
    parser.add_argument("--json-output", type=Path)
    parser.add_argument("--worker", nargs=2, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.worker:
        print(json.dumps(worker(*args.worker)))
        return 0

    cases = args.case or [*CASES, "footprint"]
    keys = [(case, engine) for case in cases for engine in ENGINES]
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda key: run_worker(key[1], key[0]), keys))
    report = {case: {} for case in cases}
    for (case, engine), result in zip(keys, results):
        report[case][engine] = result
    leaks = []
    for case, engines in report.items():
        if case == "footprint":
            for engine, values in engines.items():
                print(f"{case:14} {engine:7} {values}")
            continue
        for engine, growth in engines.items():
            leak = leaking(growth, CASES[case], args.limit)
            if leak and engine == "rusty":
                leaks.append(case)
            sizes = " ".join(f"{window / 1024:8.0f}" for window in growth)
            print(f"{case:14} {engine:7} KiB/window {sizes}{'  LEAK' * leak}")
    if args.json_output:
        args.json_output.write_text(json.dumps(report, indent=2) + "\n")
    if leaks:
        print(f"Rusty memory keeps growing: {', '.join(leaks)}")
    return 1 if leaks else 0


if __name__ == "__main__":
    sys.exit(main())
