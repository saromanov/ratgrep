#!/usr/bin/env python3
"""Cross-check ratgrep against the reference ripgrep."""
import os
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def resolve_ref():
    ref = os.environ.get('REF_RG')
    if ref:
        return ref
    found = shutil.which('rg')
    if not found:
        sys.exit('reference ripgrep (rg) not found: install ripgrep or set REF_RG')
    return found


def resolve_ours():
    ours = os.environ.get('RATGREP_BIN')
    if ours:
        return ours
    return os.path.join(ROOT, 'bin', 'ratgrep')


def build_tree(root):
    def write(rel, data):
        path = os.path.join(root, rel)
        parent = os.path.dirname(path)
        if parent:
            os.makedirs(parent, exist_ok=True)
        mode = 'wb' if isinstance(data, bytes) else 'w'
        with open(path, mode) as f:
            f.write(data)

    write('words', '日本\nfür\nŁódź\n')
    write('occurrences', 'foo foo\nx\nfoo\n')
    write('context', 'foo\n1\n2\n3\nfoo\n')
    write('bom', b'\xef\xbb\xbffoo\n')
    write('.ignore', 'x.log\n')
    write('x.log', '')
    write('d.TXT', '')
    write('nested/sub/other', '')
    write('sherlock.txt',
          'Sherlock Holmes\nJohn Watson\n\nThey live in Baker Street\n'
          'Sherlock Holmes.')
    write('sherlock_nl.txt',
          'Sherlock Holmes\nJohn Watson\n\nThey live in Baker Street\n'
          'Sherlock Holmes.\n')
    write('unicode.txt',
          'Шерлок Холмс\nΑθήνα αθηνα\nSherlock Holmes\n')
    write('sub/a.rs',
          '// Sherlock Holmes test file\n'
          'fn main() { println!("Sherlock"); }\n')
    write('sub/b.py',
          '# Sherlock Holmes python\nprint("sherlock holmes")\n')
    write('sub/c.c',
          '/* Sherlock Holmes C */\nint main(void) { return 0; }\n')
    write('sub/d.h',
          '#ifndef SHERLOCK_H\n#define SHERLOCK_H\n'
          '/* Sherlock Holmes header */\n#endif\n')
    write('sub/e.txt', 'Sherlock Holmes in plain text\n')
    write('sub/.hidden', 'Sherlock Holmes hidden\n')
    write('sub/ignored.log', 'Sherlock Holmes ignored log\n')
    write('sub/keep.log', 'Sherlock Holmes keep log\n')
    write('rootonly', 'Sherlock Holmes rootonly\n')
    write('.gitignore', '*.log\n!keep.log\n/rootonly\n')
    # Without .git the reference rg does not apply .gitignore (only .ignore).
    os.makedirs(os.path.join(root, '.git'), exist_ok=True)
    write('patterns.txt', 'Sherlock\nWatson\n')
    write('bin.dat', b'Sherlock Holmes\nneedle\x00\nneedle\n')

    # A single worker must ignore bytes left over from a longer file.
    write('reuse/long', 'x' * 65536 + '\ntail_marker\n')
    write('reuse/short', 'short\n')
    write('reuse/empty', '')

    # >20MB file: 250000 lines of 100 bytes each.
    needle_lines = {1, 12345, 250000}
    chunks = []
    for i in range(1, 250001):
        prefix = b'%07d ' % i
        if i in needle_lines:
            body = b'needle ' + b'x' * (99 - len(prefix) - 7)
        else:
            body = b'x' * (99 - len(prefix))
        chunks.append(prefix + body + b'\n')
    with open(os.path.join(root, 'big.txt'), 'wb') as f:
        f.write(b''.join(chunks))


def run_bin(binary, args, cwd, stdin):
    env = dict(os.environ)
    env.pop('RIPGREP_CONFIG_PATH', None)
    try:
        p = subprocess.run([binary] + args, cwd=cwd, input=stdin,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                           env=env, timeout=30)
        return p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired:
        return -1, b'', b'timeout'


def group_lines(data):
    groups = {}
    for line in data.splitlines():
        key = line.split(b':', 1)[0] if b':' in line else line
        groups.setdefault(key, []).append(line)
    return groups


def compare(mode, ours, ref):
    if mode == 'exact':
        return ours == ref
    if mode == 'sorted':
        return sorted(ours.splitlines()) == sorted(ref.splitlines())
    if mode == 'grouped':
        return group_lines(ours) == group_lines(ref)
    raise ValueError(mode)


def cases():
    stdin_data = b'Sherlock Holmes\nJohn Watson\nno match\n'
    return [
        ('unicode_word_ranges', ['-o', r'\w+', 'words'], 'exact', {}),
        ('count_only_matching', ['-o', '-c', 'foo', 'occurrences'], 'exact', {}),
        ('context_after_limit', ['-m1', '-A2', 'foo', 'context'], 'exact', {}),
        ('match_inside_final_context', ['-n', '-m1', '-A2', 'foo', '-'], 'exact',
         {'stdin': b'foo\nx\nfoo\ny\n'}),
        ('utf8_bom', ['^foo', 'bom'], 'exact', {}),
        ('unknown_type', ['--type', 'nope', 'foo', 'occurrences'], 'exact', {'error': b'nope'}),
        ('glob_override_ignore', ['--files', '-g', 'x.log'], 'exact', {}),
        ('glob_root', ['--files', '-g', '/sub/*'], 'sorted', {}),
        ('iglob_case', ['--files', '--iglob', 'd.txt'], 'exact', {}),
        ('glob_reinclude_root', ['--files', '-g', '!/x.log', '-g', 'x.log'], 'exact', {}),
        ('iglob_reinclude', ['--files', '--iglob', '!X.LOG', '--iglob', 'x.log'], 'exact', {}),
        ('glob_exclude_last', ['--files', '-g', 'x.log', '-g', '!/x.log'], 'exact', {}),
        ('iglob_exclude_last', ['--files', '--iglob', 'x.log', '--iglob', '!X.LOG'], 'exact', {}),
        ('iglob_over_glob', ['--files', '--iglob', 'X.LOG', '-g', '!x.log'], 'exact', {}),
        ('iglob_exclude_over_glob', ['--files', '--iglob', '!X.LOG', '-g', 'x.log'], 'exact', {}),
        ('basic_literal_file', ['Sherlock', 'sherlock.txt'], 'exact', {}),
        ('basic_literal_dir', ['Sherlock', '.'], 'sorted', {}),
        ('n_no_trailing_nl', ['-n', 'Sherlock', 'sherlock.txt'], 'exact', {}),
        ('n_trailing_nl', ['-n', 'Sherlock', 'sherlock_nl.txt'], 'exact', {}),
        ('n_dir', ['-n', 'Sherlock', '.'], 'grouped', {}),
        ('i_file', ['-i', 'sherlock', 'sherlock.txt'], 'exact', {}),
        ('i_dir', ['-i', 'sherlock', '.'], 'sorted', {}),
        ('w_file', ['-w', 'Sherlock', 'sherlock.txt'], 'exact', {}),
        ('w_dot', ['-w', 'Sherlock.Holmes', 'sherlock.txt'], 'exact', {}),
        ('v_file', ['-v', 'Sherlock', 'sherlock.txt'], 'exact', {}),
        ('c_dir', ['-c', 'Sherlock', '.'], 'sorted', {}),
        ('count_matches', ['--count-matches', 'e', 'sherlock.txt'], 'exact', {}),
        ('l_dir', ['-l', 'Sherlock', '.'], 'sorted', {}),
        ('o_file', ['-o', 'e', 'sherlock.txt'], 'exact', {}),
        ('o_dir', ['-n', '-o', 'Sherlock', '.'], 'grouped', {}),
        ('F_file', ['-F', 'Sherlock Holmes.', 'sherlock_nl.txt'], 'exact', {}),
        ('x_file', ['-x', 'Sherlock Holmes', 'sherlock.txt'], 'exact', {}),
        ('e_multi', ['-e', 'Sherlock', '-e', 'Watson', 'sherlock.txt'], 'exact', {}),
        ('f_file', ['-f', 'patterns.txt', 'sherlock.txt'], 'exact', {}),
        ('m_one', ['-m', '1', '-n', 'e', 'sherlock.txt'], 'exact', {}),
        ('r_plain', ['-r', 'X', 'Sherlock', 'sherlock_nl.txt'], 'exact', {}),
        ('r_dollar0', ['-r', '<$0>', 'Sherlock', 'sherlock_nl.txt'], 'exact', {}),
        ('H_file', ['-H', 'Sherlock', 'sherlock.txt'], 'exact', {}),
        ('I_dir', ['-I', 'Sherlock', '.'], 'sorted', {}),
        ('files_mode', ['--files', '.'], 'sorted', {}),
        ('hidden_dir', ['--hidden', 'Sherlock', '.'], 'sorted', {}),
        ('u_dir', ['-u', 'Sherlock', '.'], 'sorted', {}),
        ('uuu_dir', ['-uuu', 'Sherlock', '.'], 'sorted', {}),
        ('t_c', ['-t', 'c', 'Sherlock', '.'], 'sorted', {}),
        ('T_py', ['-T', 'py', 'Sherlock', '.'], 'sorted', {}),
        ('glob_rs', ['-g', '*.rs', 'Sherlock', '.'], 'sorted', {}),
        ('glob_not_py', ['-g', '!*.py', 'Sherlock', '.'], 'sorted', {}),
        ('stdin', ['-n', 'Sherlock'], 'exact', {'stdin': stdin_data}),
        ('cyrillic_i', ['-i', 'шерлок холмс', 'unicode.txt'], 'exact', {}),
        ('greek_i', ['-i', 'αθήνα', 'unicode.txt'], 'exact', {}),
        ('greek_prop', ['\\p{Greek}', 'unicode.txt'], 'exact', {}),
        ('word_class', ['-w', 'Sherlock [A-Z]\\w+', 'sherlock.txt'], 'exact', {}),
        ('long_class_file', ['[A-Za-z]{30}', 'sherlock.txt'], 'exact', {}),
        ('long_class_dir', ['[A-Za-z]{30}', '.'], 'sorted', {}),
        ('the_dir', ['the', '.'], 'sorted', {}),
        ('reuse_files', ['-j', '1', '-n', 'tail_marker|short', 'reuse'], 'sorted', {}),
        ('reuse_blocks', ['-j', '1', '-n', 'needle', 'big.txt'], 'exact', {}),
        ('big_n', ['-n', 'needle', 'big.txt'], 'exact', {}),
        ('big_c', ['-c', 'needle', 'big.txt'], 'exact', {}),
        ('big_o', ['-o', 'needle', 'big.txt'], 'exact', {}),
    ]


def main():
    ref = resolve_ref()
    ours = resolve_ours()
    for label, path in (('ours', ours), ('ref', ref)):
        if not os.path.exists(path):
            sys.exit(f'{label} binary not found: {path}')

    failures = []
    passed = 0
    with tempfile.TemporaryDirectory(prefix='ratgrep-conf-') as tmp:
        build_tree(tmp)
        for name, args, mode, kw in cases():
            stdin = kw.get('stdin')
            o_rc, o_out, o_err = run_bin(ours, args, tmp, stdin)
            r_rc, r_out, r_err = run_bin(ref, args, tmp, stdin)
            if o_rc != r_rc:
                ok = False
                detail = f'exit code ours={o_rc} ref={r_rc}'
            elif 'error' in kw:
                ok = o_rc == 2 and kw['error'] in o_err and not o_out
                detail = 'expected diagnostic on stderr'
            elif o_rc == 2:
                ok = True
                detail = ''
            elif not compare(mode, o_out, r_out):
                ok = False
                detail = f'stdout mismatch ({mode})'
            else:
                ok = True
                detail = ''
            if ok:
                passed += 1
                print(f'PASS {name}')
            else:
                failures.append((name, args, o_rc, r_rc, o_out, r_out,
                                 o_err, r_err, detail))
                print(f'FAIL {name}: {detail}')

    total = passed + len(failures)
    print(f'\n{passed} passed, {len(failures)} failed (total {total})')

    if failures:
        diff_path = os.path.join(ROOT, 'tests', 'conformance_failures.txt')
        with open(diff_path, 'w') as f:
            for name, args, o_rc, r_rc, o_out, r_out, o_err, r_err, detail in failures[:10]:
                f.write(f'=== {name} args={args!r}\n')
                f.write(f'{detail}\n')
                f.write(f'rc ours={o_rc} ref={r_rc}\n')
                f.write('--- ours stdout\n')
                f.write(o_out.decode('utf-8', 'replace')[:2000])
                if not o_out.endswith(b'\n'):
                    f.write('\n')
                f.write('--- ref stdout\n')
                f.write(r_out.decode('utf-8', 'replace')[:2000])
                if not r_out.endswith(b'\n'):
                    f.write('\n')
                if o_err or r_err:
                    f.write('--- ours stderr\n')
                    f.write(o_err.decode('utf-8', 'replace')[:500] + '\n')
                    f.write('--- ref stderr\n')
                    f.write(r_err.decode('utf-8', 'replace')[:500] + '\n')
                f.write('\n')
        print(f'first failures saved to {diff_path}')
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
