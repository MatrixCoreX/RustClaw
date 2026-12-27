"""Operator-only, offline KB activation with independent controls and guarded rollback."""
import argparse
import fcntl
import json
import os
import re
import tempfile
from pathlib import Path
import semantic_benchmark as bench

FIXTURE = Path(__file__).resolve().parents[1] / 'fixtures/rag_retrieval/semantic'


def dataset(out):
    cases = json.loads((FIXTURE / 'retrieval.json').read_bytes())
    model = json.loads((FIXTURE / 'contexts.json').read_bytes())
    extra = json.loads((FIXTURE / 'runtime.json').read_bytes())
    for key in ('primary', 'queries'):
        if cases[key].keys() & extra[key].keys():
            raise ValueError('duplicate fixture')
        cases[key].update(extra[key])
    model['contexts'].extend(extra['contexts'])
    (out / 'retrieval.json').write_text(json.dumps(cases, ensure_ascii=False))
    return json.dumps(model, ensure_ascii=False, indent=2).encode(), cases['queries']


def passes(report, queries, max_ms, max_kib):
    baseline, candidate = report['baseline'], report['candidate']
    if any(not entry['control_ok'] or set(entry['groups']) != set(queries)
           for entry in (baseline, candidate)):
        return False
    for name, rows in queries.items():
        old, new = (entry['groups'][name] for entry in (baseline, candidate))
        if not rows or new['n'] != len(rows) or old['n'] != len(rows):
            return False
        if new['correct'] != len(rows) or new['correct'] < old['correct']:
            return False
    return candidate['p95_ms'] <= max_ms and candidate['child_peak_rss_kib'] <= max_kib


def pin(root):
    marker = root / 'semantic.sha256'
    if marker.is_symlink():
        raise ValueError('unsafe pin')
    if not marker.exists():
        return None
    if not marker.is_file() or marker.stat().st_size > 128:
        raise ValueError('invalid pin')
    value = marker.read_text().strip()
    read_model(root, value)
    return value


def read_model(root, value):
    if not re.fullmatch('[a-f0-9]{64}', value):
        raise ValueError('invalid digest')
    file = root / f'semantic-{value}.json'
    if file.is_symlink() or not file.is_file() or file.stat().st_size > 524288:
        raise ValueError('invalid model')
    data = file.read_bytes()
    if bench.sha(data) != value:
        raise ValueError('digest mismatch')
    return data


def switch(root, expected, target, model=None):
    if root.name != 'kb' or root.parent.name != 'skills' or root.absolute() != root.resolve(strict=True):
        raise ValueError('use the canonical private KB directory')
    with os.fdopen(os.open(root / '.semantic.lock', os.O_RDWR | os.O_NOFOLLOW | os.O_CREAT, 0o600), 'r+') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if expected != pin(root):
            raise ValueError('activation changed')
        marker = root / 'semantic.sha256'
        if target is None:
            marker.unlink(missing_ok=True)
        else:
            with tempfile.TemporaryDirectory(dir=root) as tmp:
                stage = Path(tmp)
                if model is not None:
                    if bench.sha(model) != target or len(model) > 524288:
                        raise ValueError('candidate changed')
                    (stage / 'model').write_bytes(model)
                    try:
                        os.link(stage / 'model', root / f'semantic-{target}.json')
                    except FileExistsError:
                        pass
                read_model(root, target)
                (stage / 'marker').write_text(target)
                os.replace(stage / 'marker', marker)
        if pin(root) != target:
            raise ValueError('activation verification failed')


def evaluate(binary, root, candidate, max_ms, max_kib):
    previous = pin(root) if root else None
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp)
        model, queries = dataset(out)
        if candidate:
            if candidate.stat().st_size > 524288:
                raise ValueError('oversize model')
            model = candidate.read_bytes()
        path = out / 'contexts.json'
        path.write_bytes(read_model(root, previous) if previous else model)
        report = {'previous': previous, 'digest': bench.sha(model),
                  'dataset': bench.sha((out / 'retrieval.json').read_bytes()),
                  'binary': bench.sha(binary.read_bytes()),
                  'baseline': bench.measure(binary, out, previous is not None)}
        path.write_bytes(model)
        report['candidate'] = bench.measure(binary, out, True)
        report['accepted'] = passes(report, queries, max_ms, max_kib)
        return report, model


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--model', type=Path)
    parser.add_argument('--kb-root', type=Path)
    parser.add_argument('--max-ms', type=int, default=500)
    parser.add_argument('--max-kib', type=int, default=65536)
    parser.add_argument('--apply', action='store_true')
    parser.add_argument('--rollback', nargs=2, metavar=('CURRENT', 'PREVIOUS_OR_hash'))
    args = parser.parse_args()
    if args.apply and not args.kb_root:
        parser.error('activation needs an explicit --kb-root')
    if args.rollback:
        if not args.apply:
            parser.error('rollback requires --apply')
        current, previous = args.rollback
        switch(args.kb_root, current, None if previous == 'hash' else previous)
        return
    if not args.binary:
        parser.error('benchmark needs --binary')
    report, model = evaluate(args.binary.resolve(strict=True), args.kb_root, args.model,
                             args.max_ms, args.max_kib)
    print(json.dumps(report, indent=2), flush=True)
    if not report['accepted']:
        raise SystemExit('candidate rejected, previous activation retained')
    if args.apply:
        switch(args.kb_root, report['previous'], report['digest'], model)


if __name__ == '__main__':
    main()
