#!/usr/bin/env python3
"""Read-only gate for the thin, little-endian Mach-O slices built by Meno."""
import argparse
import collections
import mmap
from pathlib import Path
import struct
import subprocess
import sys

PLATFORMS = {1: 'macosx', 2: 'iphoneos', 7: 'iphonesimulator'}
MINIMUM = {'macosx': (14, 0, 0), 'iphoneos': (17, 0, 0), 'iphonesimulator': (17, 0, 0)}
ARCH = {0x100000C: 'arm64', 0x1000007: 'x86_64'}


def version(v):
    return (v >> 16, (v >> 8) & 255, v & 255)


def label(v):
    return '.'.join(map(str, v if v[2] else v[:2]))


def members(data, filename):
    if data[:8] != b'!<arch>\n':
        if filename.endswith('.a'):
            raise ValueError('expected a thin Apple archive, check the selected slice')
        yield filename, 0, len(data)
        return
    pos = 8
    while pos < len(data):
        header = data[pos:pos+60]
        if header[58:] != b'`\n':
            raise ValueError('bad archive header')
        size = int(header[48:58])
        start = pos + 60
        end = start + size
        if size <= 0 or end > len(data):
            raise ValueError('bad archive member size')
        name = header[:16].strip()
        if name.startswith(b'#1/'):
            length = int(name[3:])
            if not 0 < length < size:
                raise ValueError('bad extended member name')
            name = data[start:start+length].rstrip(b'\0')
            start += length
        name = name.decode().rstrip('/')
        if name not in ('__.SYMDEF', '__.SYMDEF SORTED', '__.SYMDEF_64', '__.SYMDEF_64 SORTED'):
            yield name, start, end
        pos = end + (size & 1)


def inspect(data, start, end):
    if end-start < 32 or data[start:start+4] != b'\xcf\xfa\xed\xfe':
        raise ValueError('expected a thin 64-bit Mach-O object')
    cpu, subtype, kind, count, size = struct.unpack_from('<5I', data, start+4)
    arch = ARCH.get(cpu, hex(cpu))
    if arch == 'arm64' and subtype & 0xffffff == 2:
        arch = 'arm64e'
    pos = start + 32
    limit = pos + size
    if limit > end:
        raise ValueError('truncated load commands')
    builds = []
    for _ in range(count):
        if pos + 8 > limit:
            raise ValueError('missing load command')
        cmd, length = struct.unpack_from('<II', data, pos)
        if length < 8 or pos + length > limit:
            raise ValueError('invalid load command')
        if cmd == 0x32:
            if length < 24:
                raise ValueError('short LC_BUILD_VERSION')
            builds.append(struct.unpack_from('<III', data, pos+8))
        if cmd in (0x24, 0x25):
            if length < 16:
                raise ValueError('short LC_VERSION_MIN')
            platform = 1 if cmd == 0x24 else (7 if arch == 'x86_64' else 2)
            builds.append((platform, *struct.unpack_from('<II', data, pos+8)))
        pos += length
    if pos != limit or len(builds) != 1 or not builds[0][1]:
        raise ValueError('missing or ambiguous deployment metadata')
    platform, minimum, sdk = builds[0]
    return arch, PLATFORMS.get(platform, str(platform)), version(minimum), version(sdk), kind


def check(path, platform, arch, verbose):
    counts = collections.Counter()
    failures = []
    with path.open('rb') as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        archive = data[:8] == b'!<arch>\n'
        for name, start, end in members(data, path.name):
            try:
                cpu, target, minimum, sdk, kind = inspect(data, start, end)
            except ValueError as error:
                raise ValueError(f'{name}: {error}') from error
            row = f'{cpu} {target} min={label(minimum)} sdk={label(sdk)}'
            counts[row] += 1
            if verbose:
                print(f'{row}\t{name}')
            if archive and kind != 1:
                failures.append(f'{name}: expected relocatable object')
            if cpu != arch or target != platform:
                failures.append(f'{name}: wrong slice {cpu} {target}, need {arch} {platform}')
            elif minimum > MINIMUM[platform]:
                failures.append(f'{name}: too new {label(minimum)} for {platform} {label(MINIMUM[platform])}')
    if not counts:
        raise ValueError('no objects')
    for row, count in sorted(counts.items()):
        print(f'{path.name}: {count} x {row}')
    if failures:
        raise ValueError('\n'.join(failures) + '\nRebuild the indicated slice and its dependencies, including Rust std, for the requested target.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('platform', choices=MINIMUM)
    parser.add_argument('paths', nargs='*', type=Path)
    parser.add_argument('--arch', choices=ARCH.values(), default='arm64')
    parser.add_argument('--sdk', action='store_true', help='also require the selected Apple SDK')
    parser.add_argument('--list', action='store_true', help='print each object')
    args = parser.parse_args()
    if not args.paths and not args.sdk:
        parser.error('provide a slice or use --sdk')
    failed = False
    if args.sdk:
        result = subprocess.run(['xcrun', '--no-cache', '--sdk', args.platform, '--show-sdk-path'],
                                capture_output=True, text=True)
        if result.returncode or not Path(result.stdout.strip()).is_dir() or not result.stdout.strip():
            print(f'Missing {args.platform} SDK. Select a developer directory containing this SDK before building.', file=sys.stderr)
            failed = True
        else:
            print(result.stdout.strip())
    for path in args.paths:
        try:
            check(path, args.platform, args.arch, args.list)
        except (OSError, ValueError, struct.error) as error:
            print(f'{path}: {error}', file=sys.stderr)
            failed = True
    return int(failed)


if __name__ == '__main__':
    sys.exit(main())
