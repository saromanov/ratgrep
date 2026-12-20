#!/usr/bin/env python3
"""Benchmark ratgrep against the reference ripgrep on the bench-data corpora."""
import argparse
import datetime
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def resolve_ref():
    ref = os.environ.get('REF_RG')
    if ref:
        return ref
    found = shutil.which('rg')
    if not found:
        sys.exit('reference ripgrep (rg) not found: install ripgrep or set REF_RG')
    return found


def run_once(cmd, cwd):
    p = subprocess.Popen(cmd, cwd=cwd, stdin=subprocess.DEVNULL,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    lines = 0
    while True:
        chunk = p.stdout.read(1 << 20)
        if not chunk:
            break
        lines += chunk.count(b'\n')
    err = p.stderr.read()
    rc = p.wait()
    return rc, lines, err


def run_case(case, args, ours_bin, ref_bin, warmup, iterations):
    cwd = case['cwd']
    cmds = {
        'ours': [ours_bin] + args,
        'ref': [ref_bin] + args,
    }
    for tag in ('ours', 'ref'):
        for _ in range(warmup):
            run_once(cmds[tag], cwd)

    state = {
        'ours': {'times': [], 'lines': 0, 'rc': 0},
        'ref': {'times': [], 'lines': 0, 'rc': 0},
    }
    for i in range(iterations):
        order = ('ours', 'ref') if i % 2 == 0 else ('ref', 'ours')
        for tag in order:
            cmd = cmds[tag]
            t0 = time.perf_counter()
            rc, lines, err = run_once(cmd, cwd)
            dt = time.perf_counter() - t0
            st = state[tag]
            st['times'].append(round(dt, 6))
            st['lines'] = lines
            st['rc'] = rc
            if rc not in (0, 1):
                sys.stderr.write(
                    f'warning: rc={rc} cmd={shlex.join(cmd)}: '
                    f'{err.decode("utf-8", "replace")[:200]}\n')

    ours = state['ours']
    ref = state['ref']
    ours['best'] = min(ours['times'])
    ref['best'] = min(ref['times'])
    speedup = None
    if ours['best'] > 0:
        speedup = round(ref['best'] / ours['best'], 3)
    mismatch = (ours['lines'] != ref['lines'] or ours['rc'] != ref['rc'])
    command_ours = 'ratgrep ' + shlex.join(args)
    command_ref = 'rg ' + shlex.join(args)
    return {
        'name': case['name'],
        'command_ours': command_ours,
        'command_ref': command_ref,
        'cwd': case['cwd_label'],
        'ours': ours,
        'ref': ref,
        'speedup': speedup,
        'mismatch': mismatch,
    }


def readme_spec(data_dir):
    cases = []
    linux_dir = os.path.join(data_dir, 'linux')
    if os.path.isdir(linux_dir):
        cases.append({'name': 'linux_default', 'cwd': linux_dir,
                      'cwd_label': 'linux',
                      'args': ['-n', '-w', '[A-Z]+_SUSPEND', '.']})
        cases.append({'name': 'linux_uuu_tc', 'cwd': linux_dir,
                      'cwd_label': 'linux',
                      'args': ['-uuu', '-tc', '-n', '-w', '[A-Z]+_SUSPEND', '.']})

    subtitles = os.path.join(data_dir, 'subtitles')
    full = os.path.join(subtitles, 'en.txt')
    sample = os.path.join(subtitles, 'en.sample.txt')
    if os.path.isfile(full):
        en_rel, label = 'subtitles/en.txt', 'full-en'
    elif os.path.isfile(sample):
        en_rel, label = 'subtitles/en.sample.txt', 'sample-en'
    else:
        en_rel, label = None, None
    corpus = {
        'data_dir': os.path.abspath(data_dir),
        'linux': os.path.isdir(linux_dir),
        'subtitles_en': {'path': en_rel, 'label': label},
    }
    if en_rel:
        specs = [
            ('en_sherlock', ['-w', 'Sherlock [A-Z]\\w+']),
            ('en_sherlock_n', ['-n', '-w', 'Sherlock [A-Z]\\w+']),
            ('en_surround', ['-w', '[A-Z]\\w+ Sherlock [A-Z]\\w+']),
            ('en_long', ['[A-Za-z]{30}']),
            ('en_the', ['the']),
        ]
        for name, flags in specs:
            cases.append({'name': name, 'cwd': data_dir,
                          'cwd_label': 'subtitles',
                          'args': flags + [en_rel]})
    return cases, corpus


def benchsuite_spec(data_dir):
    cases = []
    linux_dir = os.path.join(data_dir, 'linux')
    subtitles = os.path.join(data_dir, 'subtitles')
    corpus = {
        'data_dir': os.path.abspath(data_dir),
        'linux': os.path.isdir(linux_dir),
        'subtitles_en': None,
        'subtitles_ru': None,
    }

    def add(name, args, cwd, label):
        cases.append({'name': name, 'cwd': cwd, 'cwd_label': label,
                      'args': list(args)})

    if os.path.isdir(linux_dir):
        linux_specs = [
            ('linux_PM_RESUME', 'PM_RESUME', [
                ([], ''),
                (['-n'], 'n'),
                (['-n', '-i'], 'ni'),
                (['-n', '-w'], 'nw'),
                (['-n', '--no-mmap'], 'n_no_mmap'),
                (['-n', '--mmap'], 'n_mmap'),
                (['--no-mmap'], 'no_mmap'),
            ]),
            ('linux_RE_RESUME', '[A-Z]+_RESUME', [
                (['-n'], 'n'),
                (['-n', '-i'], 'ni'),
            ]),
            ('linux_greek', '\\p{Greek}', [
                (['-n'], 'n'),
                (['-n', '-i'], 'ni'),
            ]),
            ('linux_word', '\\wAh', [
                (['-n'], 'n'),
            ]),
            ('linux_no_literal', '\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}', [
                (['-n'], 'n'),
                (['-n'], 'n_ascii'),
            ]),
            ('linux_alternates', 'ERR_SYS|PME_TURN_OFF|LINK_REQ_RST|CFG_BME_EVT', [
                (['-n'], 'n'),
                (['-n', '-i'], 'ni'),
            ]),
        ]
        for name, pat, variants in linux_specs:
            for flags, suffix in variants:
                args = list(flags)
                if suffix.endswith('_ascii'):
                    args.append('(?-u)' + pat)
                else:
                    args.append(pat)
                args.append('.')
                cname = f'{name}_{suffix}' if suffix else name
                add(cname, args, linux_dir, 'linux')

    en_sample = os.path.join(subtitles, 'en.sample.txt')
    en_full = os.path.join(subtitles, 'en.txt')
    if os.path.isfile(en_sample):
        en_rel, en_label = 'subtitles/en.sample.txt', 'sample-en'
    elif os.path.isfile(en_full):
        en_rel, en_label = 'subtitles/en.txt', 'full-en'
    else:
        en_rel, en_label = None, None
    if en_rel:
        corpus['subtitles_en'] = {'path': en_rel, 'label': en_label}
        alt = '|'.join([
            'Sherlock Holmes', 'John Watson', 'Irene Adler',
            'Inspector Lestrade', 'Professor Moriarty',
        ])
        specs = [
            ('en_literal', 'Sherlock Holmes', [
                ([], ''),
                (['--no-mmap'], 'no_mmap'),
                (['-n'], 'n'),
                (['-i'], 'i'),
                (['-n', '-i'], 'ni'),
            ]),
            ('en_word', 'Sherlock Holmes', [
                (['-nw'], 'nw'),
                (['-n'], 'n_ascii'),
            ]),
            ('en_alternate', alt, [
                ([], ''),
                (['-n'], 'n'),
                (['-n', '-i'], 'ni'),
            ]),
            ('en_surround', '\\w+\\s+Holmes\\s+\\w+', [
                (['-n'], 'n'),
                (['-n'], 'n_ascii'),
            ]),
            ('en_no_literal', '\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}', [
                (['-n'], 'n'),
                (['-n'], 'n_ascii'),
            ]),
        ]
        for name, pat, variants in specs:
            for flags, suffix in variants:
                args = list(flags)
                if name == 'en_word' and suffix == 'n_ascii':
                    args.append('(?-u:\\b)' + pat + '(?-u:\\b)')
                elif suffix == 'n_ascii':
                    args.append('(?-u)' + pat)
                else:
                    args.append(pat)
                args.append(en_rel)
                cname = f'bench_{name}_{suffix}' if suffix else f'bench_{name}'
                add(cname, args, data_dir, 'subtitles')

    ru_full = os.path.join(subtitles, 'ru.txt')
    if os.path.isfile(ru_full):
        ru_rel = 'subtitles/ru.txt'
        corpus['subtitles_ru'] = {'path': ru_rel, 'label': 'ru'}
        ru_alt = '|'.join([
            'Шерлок Холмс', 'Джон Уотсон', 'Ирен Адлер',
            'инспектор Лестрейд', 'профессор Мориарти',
        ])
        specs = [
            ('ru_literal', 'Шерлок Холмс', [
                ([], ''),
                (['--no-mmap'], 'no_mmap'),
                (['-n'], 'n'),
                (['-i'], 'i'),
                (['-n', '-i'], 'ni'),
            ]),
            ('ru_word', 'Шерлок Холмс', [
                (['-nw'], 'nw'),
                (['-n'], 'n_boundary'),
            ]),
            ('ru_alternate', ru_alt, [
                ([], ''),
                (['-n'], 'n'),
                (['-n', '-i'], 'ni'),
            ]),
            ('ru_surround', '\\w+\\s+Холмс\\s+\\w+', [
                (['-n'], 'n'),
            ]),
            ('ru_no_literal', '\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}\\s+\\w{5}', [
                (['-n'], 'n'),
                (['-n'], 'n_ascii'),
            ]),
        ]
        for name, pat, variants in specs:
            for flags, suffix in variants:
                args = list(flags)
                if suffix == 'n_boundary':
                    args.append('(?-u:^|\\W)' + pat + '(?-u:$|\\W)')
                elif suffix == 'n_ascii':
                    args.append('(?-u)' + pat)
                else:
                    args.append(pat)
                args.append(ru_rel)
                cname = f'bench_{name}_{suffix}' if suffix else f'bench_{name}'
                add(cname, args, data_dir, 'subtitles')

    return cases, corpus


def write_markdown(path, suite, corpus, cases):
    lines = [f'# ratgrep benchmark: {suite}', '',
             f'Generated: {datetime.datetime.now().isoformat(timespec="seconds")}']
    if corpus.get('subtitles_en'):
        lines.append(f'Subtitles EN: {corpus["subtitles_en"]["label"]} '
                     f'({corpus["subtitles_en"]["path"]})')
    if corpus.get('subtitles_ru'):
        lines.append(f'Subtitles RU: {corpus["subtitles_ru"]["path"]}')
    lines += ['',
              '| Case | Command | Lines | Ours (s) | Ref (s) | Speedup | Status |',
              '|---|---|---|---|---|---|---|']
    for c in cases:
        cmd = c['command_ours'].replace('|', '\\|')
        speedup = f'{c["speedup"]:.2f}x' if c['speedup'] is not None else 'n/a'
        status = 'MISMATCH' if c['mismatch'] else 'ok'
        lines.append(
            f'| {c["name"]} | `{cmd}` | {c["ref"]["lines"]} | '
            f'{c["ours"]["best"]:.4f} | {c["ref"]["best"]:.4f} | '
            f'{speedup} | {status} |')
    with open(path, 'w') as f:
        f.write('\n'.join(lines) + '\n')


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--ours', default=os.path.join(ROOT, 'bin', 'ratgrep'))
    ap.add_argument('--ref', default=None,
                    help='reference ripgrep binary (default: REF_RG or rg in PATH)')
    ap.add_argument('--data', default=os.path.join(ROOT, 'bench-data'))
    ap.add_argument('--iterations', type=int, default=3)
    ap.add_argument('--warmup', type=int, default=1)
    ap.add_argument('--suite', choices=['readme', 'benchsuite', 'all'],
                    default='readme')
    ap.add_argument('--out', default=os.path.join(ROOT, 'bench', 'results.json'))
    ap.add_argument('--markdown', default=os.path.join(ROOT, 'bench', 'RESULTS.md'))
    ap.add_argument('--filter', default=None,
                    help='regex filter on case name')
    ap.add_argument('--merge', action='store_true',
                    help='merge cases with existing --out by name')
    args = ap.parse_args()

    if args.ref is None:
        args.ref = resolve_ref()
    for label, path in (('ours', args.ours), ('ref', args.ref)):
        if not os.path.isfile(path):
            sys.exit(f'{label} binary not found: {path}')
    if not os.path.isdir(args.data):
        sys.exit(f'data dir not found: {args.data}')

    specs = []
    corpus = {'data_dir': os.path.abspath(args.data), 'suite': args.suite}
    if args.suite in ('readme', 'all'):
        rcases, rcorpus = readme_spec(args.data)
        specs += rcases
        corpus['readme'] = rcorpus
    if args.suite in ('benchsuite', 'all'):
        bcases, bcorpus = benchsuite_spec(args.data)
        specs += bcases
        corpus['benchsuite'] = bcorpus

    if args.filter:
        rx = re.compile(args.filter)
        specs = [c for c in specs if rx.search(c['name'])]
    if not specs:
        sys.exit('no cases selected')

    results = []
    for i, case in enumerate(specs, 1):
        res = run_case(case, case['args'], args.ours, args.ref,
                       args.warmup, args.iterations)
        results.append(res)
        mark = ' MISMATCH' if res['mismatch'] else ''
        sp = f'{res["speedup"]:.2f}x' if res['speedup'] is not None else 'n/a'
        print(f'[{i}/{len(specs)}] {res["name"]}: '
              f'ours={res["ours"]["best"]:.4f}s '
              f'ref={res["ref"]["best"]:.4f}s speedup={sp} '
              f'lines={res["ours"]["lines"]}/{res["ref"]["lines"]}{mark}')

    payload = {
        'generated_at': datetime.datetime.now().isoformat(timespec='seconds'),
        'corpus': corpus,
        'cases': results,
    }
    output_cases = results
    if args.merge and os.path.isfile(args.out):
        with open(args.out) as f:
            old = json.load(f)
        new_by_name = {c['name']: c for c in results}
        merged = []
        seen = set()
        for c in old.get('cases', []):
            name = c.get('name')
            if name in new_by_name:
                merged.append(new_by_name[name])
                seen.add(name)
            else:
                merged.append(c)
        for c in results:
            if c['name'] not in seen:
                merged.append(c)
        output_cases = merged
        payload['cases'] = merged
    for path in (args.out, args.markdown):
        parent = os.path.dirname(os.path.abspath(path))
        os.makedirs(parent, exist_ok=True)
    with open(args.out, 'w') as f:
        json.dump(payload, f, indent=2, ensure_ascii=False)
    write_markdown(args.markdown, args.suite, corpus, output_cases)
    print(f'wrote {args.out} and {args.markdown}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
