"""Measure an existing test binary against an isolated, non-idempotent service."""
import argparse
import json
import math
import os
import platform
import subprocess
import time
from pathlib import Path

from runtime_memory_probe import linux_memory_sample

SCENARIOS = ("normal", "lost_receipt", "verifier_unavailable", "restart",
             "resource_recovery", "unresolved", "delivery_pending")
MEMORY = ("VmHWM", "Pss", "SwapPss")


def parse_row(text, scenario):
    rows = [json.loads(line.partition("RECOVERY_SAMPLE ")[2])
            for line in text.splitlines() if "RECOVERY_SAMPLE " in line]
    if len(rows) != 1 or rows[0].get("scenario") != scenario:
        raise ValueError("missing_or_ambiguous_recovery_sample")
    return rows[0]


def aggregate(rows):
    elapsed = sorted(row["elapsed_us"] for row in rows)
    successes = sum(row["task_succeeded"] for row in rows)
    return dict(samples=len(rows), successes=successes, success_rate=successes / len(rows),
                verified=sum(row["verified"] for row in rows),
                delivered=sum(row["fixture_deliveries"] for row in rows),
                duplicate_writes=sum(row["duplicate_writes"] for row in rows),
                p50_us=elapsed[math.ceil(.5 * len(rows))-1], p95_us=elapsed[math.ceil(.95 * len(rows))-1],
                elapsed_us_per_success=sum(elapsed)/successes if successes else None,
                peak_kib={key:max((r[key] for r in rows if key in r), default=None) for key in MEMORY},
                observed_samples={key:sum(key in r for r in rows) for key in MEMORY},
                tokens_per_successful_turn=None, estimated_cost_usd_nanos=None)


def run(binary, scenario):
    env = dict(os.environ, APP_TEST_RECOVERY_SCENARIO=scenario)
    env.pop("APP_TEST_MUTATION_FIXTURE", None)
    peaks = {}
    with subprocess.Popen([binary, "mutation_matrix_counts_real_external_rows_and_keeps_unknown_waiting",
                           "--nocapture", "--test-threads=1"], stdout=subprocess.PIPE, env=env,
                          text=True) as child:
        deadline = time.monotonic() + 30
        while child.poll() is None:
            if time.monotonic() > deadline:
                child.kill()
                raise TimeoutError(scenario)
            if platform.system() == "Linux":
                sample = linux_memory_sample(child.pid, observed_only=True)
                for field in MEMORY:
                    if field in sample:
                        peaks[field] = max(peaks.get(field, 0), sample[field])
            time.sleep(.001)
        output, _ = child.communicate()
        if child.returncode:
            raise RuntimeError(f"test failed: {scenario}")
    row = parse_row(output, scenario)
    return dict(row, **peaks)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--test-binary", required=True, type=Path)
    parser.add_argument("--samples", type=int, default=5, choices=range(1, 101))
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    results = {kind:[] for kind in SCENARIOS}
    for _ in range(args.samples):
        for kind in SCENARIOS:
            results[kind].append(run(args.test_binary.resolve(strict=True), kind))
    data = {"schema_version":1, "revision":subprocess.check_output(["git","rev-parse","HEAD"],text=True).strip(),
            "hardware":dict(platform=platform.platform(), cpu_count=os.cpu_count(), arch=platform.machine()),
            "model":"fixture-verifier-v1", "tool_fixture":"non-idempotent-sqlite-v1",
            "width":1, "cache":"fresh process and databases; OS cache uncontrolled",
            "memory_scope":"sampled test process, excludes its restart subprocess",
            "missing":["provider tokens", "price", "real channel delivery"],
            "scenarios":{k:aggregate(v) for k,v in results.items()}, "observations":results}
    args.output.write_text(json.dumps(data, indent=2)+"\n")
    print("RECOVERY_REPORT", json.dumps({k:v for k,v in data.items() if k != "observations"}))


if __name__ == "__main__":
    main()
