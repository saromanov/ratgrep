#!/usr/bin/env python3
"""Check the default Unicode word class over every Unicode scalar value."""
import argparse
import hashlib
import zipfile

from conformance import ROOT, resolve_ours, resolve_ref, run_bin

# SHA-256 of the sorted Unicode 17.0.0 word characters encoded as UTF-8.
# Pass the official UCD.zip to verify this fixture independently.
WORD_SHA256 = '2c1e1503b16fb80d87f14f9ae1e27e8d58aa8520de2e0abe6050c22a3705d6ce'


def ucd_words(path):
    words = set()
    properties = {
        'DerivedCoreProperties.txt': {'Alphabetic'},
        'extracted/DerivedGeneralCategory.txt': {'Mn', 'Mc', 'Me', 'Nd', 'Pc'},
        'PropList.txt': {'Join_Control'},
    }
    with zipfile.ZipFile(path) as archive:
        for filename, wanted in properties.items():
            for line in archive.read(filename).decode().splitlines():
                record = line.partition('#')[0].strip()
                if not record:
                    continue
                interval, prop = record.split(';', 1)
                if prop.strip() in wanted:
                    ends = interval.strip().split('..')
                    words.update(map(chr, range(int(ends[0], 16), int(ends[-1], 16) + 1)))
    return words


def matches(binary, data):
    rc, out, err = run_bin(binary, ['-a', '-o', r'\w', '-'], ROOT, data)
    if rc != 0:
        raise SystemExit(f'{binary} exited with {rc}: {err.decode(errors="replace")}')
    # Only LF separates matches. Other Unicode line separators are input data.
    chars = out.decode().rstrip('\n').split('\n')
    if any(len(c) != 1 for c in chars):
        raise SystemExit(f'{binary}: expected one character per match')
    return set(chars)


def check_difference(label, chars):
    if chars:
        sample = ', '.join(f'U+{ord(c):04X}' for c in sorted(chars)[:10])
        raise SystemExit(f'{label} ({len(chars)}): {sample}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('ucd', nargs='?', help='local Unicode 17.0.0 UCD.zip')
    args = parser.parse_args()
    data = '\n'.join(chr(i) for i in range(0x110000)
                     if not 0xD800 <= i <= 0xDFFF).encode()
    ours = matches(resolve_ours(), data)
    ref = matches(resolve_ref(), data)
    check_difference('Missing reference characters', ref - ours)
    if args.ucd:
        expected = ucd_words(args.ucd)
        check_difference('Missing UCD characters', expected - ours)
        check_difference('Unexpected characters', ours - expected)
    digest = hashlib.sha256(''.join(sorted(ours)).encode()).hexdigest()
    if digest != WORD_SHA256:
        raise SystemExit(f'Unicode 17.0.0 word set mismatch: {digest}. '
                         'Pass UCD.zip to identify differing characters.')
    print(f'PASS Unicode 17.0.0: {len(ours)} word characters, '
          f'{len(ref)} in reference, {len(ours - ref)} additional')


if __name__ == '__main__':
    main()
