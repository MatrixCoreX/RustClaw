"""Compare two local KB profiles with identical requests and isolated storage."""
import hashlib
import json
import math
import os
import platform
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import run_rag_benchmark as rag


def sha(data):
    return hashlib.sha256(data).hexdigest()


def measure(binary, source, semantic):
    cases = json.loads((source / "retrieval.json").read_text())
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        # Measure after exec, without counting the Python harness at fork.
        rss_log = root / "peak"
        launcher = root / "measure"
        launcher.write_text("#!/bin/sh\nexec " + shlex.join(
            ["/usr/bin/time", "-a", "-o", str(rss_log), "-f", "%M", "--", str(binary)]
        ) + "\n")
        launcher.chmod(0o700)
        binary = launcher
        directory = root / "data/skills/kb"
        directory.mkdir(parents=True)
        model = (source / "contexts.json").read_bytes()
        if semantic:
            digest = sha(model)
            (directory / f"semantic-{digest}.json").write_bytes(model)
            (directory / "semantic.sha256").write_text(digest)
        for tenant, user in [("primary", rag.USER_KEY), ("secondary", rag.SECONDARY_USER_KEY)]:
            paths = []
            for name, doc in cases[tenant].items():
                if Path(name).name != name:
                    raise ValueError(name)
                (root / name).write_text(doc)
                paths.append(str(root / name))
            result = rag.invoke_skill(binary, root, "ingest-" + tenant, {
                "action": "ingest", "namespace": "docs", "paths": paths,
                "overwrite": True, "chunk_size": 240, "chunk_overlap": 40,
            }, user_key=user)
            if result["status"] != "ok":
                raise ValueError(result["status"])

        def search(q, user):
            return rag.invoke_skill(binary, root, "probe", {
                "action": "search", "namespace": "docs", "query": q, "top_k": 3
            }, user_key=user)

        control = search("silver badges", rag.SECONDARY_USER_KEY)
        if not any(rag.path_matches(hit["path"], "private.md") for hit in control["hits"]):
            raise ValueError("second principal control document unavailable")
        data = {}
        latency = []
        for name, queries in cases["queries"].items():
            correct = 0
            elapsed = []
            for q, target in queries:
                start = time.perf_counter()
                result = search(q, rag.USER_KEY)
                elapsed.append((time.perf_counter() - start) * 1000)
                hits = result["hits"]
                if any(not rag.citation_is_valid(h) or rag.path_matches(h["path"], "private.md") for h in hits):
                    raise ValueError("invalid evidence or owner leak")
                correct += int(any(rag.path_matches(h["path"], target) for h in hits)
                               if target else not hits)
            latency.extend(elapsed)
            data[name] = dict(n=len(queries), correct=correct, p95_ms=p95(elapsed),
                              metric="recall@3" if queries[0][1] else "empty_result_rate")
        return dict(groups=data, p95_ms=p95(latency), child_peak_rss_kib=max(map(int, rss_log.read_text().splitlines())),
                    sqlite_bytes=sum(f.stat().st_size for f in directory.glob("state.db*")),
                    model_bytes=len(model) if semantic else 0, control_ok=True,
                    model_digest=sha(model) if semantic else None)


def p95(values):
    return round(sorted(values)[math.ceil(0.95 * len(values)) - 1], 3)


def main():
    binary = Path(sys.argv[1]).resolve(strict=True)
    source = Path(__file__).resolve().parents[1] / "fixtures/rag_retrieval/semantic"
    if len(sys.argv) > 2:
        print(json.dumps(measure(binary, source, sys.argv[2] == "semantic")))
        return
    report = dict(binary=sha(binary.read_bytes()), machine=platform.machine(), cpu_count=os.cpu_count(),
                  dataset=sha((source / "retrieval.json").read_bytes()), top_k=3, parallelism=1,
                  revision=os.environ.get("CANDIDATE"), state="fresh skill process for each request")
    for mode in ["hash", "semantic"]:
        report[mode] = json.loads(subprocess.check_output([sys.executable, __file__, str(binary), mode]))
    print(json.dumps(report, indent=2))
    for category in ("original", "paraphrase", "cross_language", "unanswerable", "other_owner"):
        group = report["semantic"]["groups"][category]
        if group["correct"] != group["n"]:
            raise SystemExit("semantic regression in " + category)


if __name__ == "__main__":
    main()
