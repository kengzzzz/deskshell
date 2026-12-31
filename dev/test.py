#!/usr/bin/env python3
"""Builds and runs every test of the workspace, many test programs at once."""
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TIMES = ROOT / "target/test-times.json"
AT_ONCE = max(4, (os.cpu_count() or 4) // 2)


def build():
    cargo = subprocess.run(
        ["cargo", "test", "--workspace", "--no-run", "--message-format=json-render-diagnostics"],
        cwd=ROOT, stdout=subprocess.PIPE, text=True,
    )
    if cargo.returncode:
        sys.exit(cargo.returncode)
    jobs = {"doc tests": (["cargo", "test", "--workspace", "--doc"], ROOT)}
    for message in map(json.loads, cargo.stdout.splitlines()):
        if message.get("executable") and message["profile"]["test"]:
            package = Path(message["manifest_path"]).parent
            target = message["target"]
            name = f"{package.name} {target['kind'][0]} {target['name']}"
            # Not for the doc tests: ring builds again when this variable changes.
            jobs[name] = (["env", f"CARGO_MANIFEST_DIR={package}", message["executable"]], package)
    return jobs


def run(job):
    name, (command, folder) = job
    start = time.monotonic()
    # Not a pipe: a process that outlives its test would keep it open.
    with tempfile.TemporaryFile() as log:
        code = subprocess.run(
            command, cwd=folder, stdin=subprocess.DEVNULL, stdout=log, stderr=log
        ).returncode
        seconds = time.monotonic() - start
        log.seek(0)
        output = log.read().decode(errors="replace")
    if code:
        print(f"--- {name} failed with {code}\n{output}", flush=True)
    return name, seconds, code


def main():
    # A shell starts a `&` job with SIGINT ignored, and the tests that stop a program with it fail.
    signal.signal(signal.SIGINT, signal.default_int_handler)
    jobs = build()
    times = json.loads(TIMES.read_text()) if TIMES.exists() else {}
    # The slowest go first, so that none of them is left alone at the end.
    order = sorted(jobs.items(), key=lambda job: -times.get(job[0], 0))
    start = time.monotonic()
    with ThreadPoolExecutor(AT_ONCE) as pool:
        results = list(pool.map(run, order))
    TIMES.write_text(json.dumps({name: round(seconds, 1) for name, seconds, _ in results}))
    failed = [name for name, _, code in results if code]
    name, seconds, _ = max(results, key=lambda result: result[1])
    print(f"{len(results) - len(failed)} of {len(results)} passed in "
          f"{time.monotonic() - start:.0f} s, the slowest was {name} with {seconds:.0f} s")
    if failed:
        sys.exit("failed: " + ", ".join(failed))


main()
