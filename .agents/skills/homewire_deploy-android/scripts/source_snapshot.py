#!/usr/bin/env python3
"""Freeze or verify the current Homewire Rust inputs. No network or deployment."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tomllib

LIMIT = 64 * 1024 * 1024


def git(root, *args):
    return subprocess.check_output(['git', '-C', str(root), *args], stderr=subprocess.DEVNULL).decode().strip()


def inputs(root):
    root = Path(root).resolve()
    if Path(git(root, 'rev-parse', '--show-toplevel')).resolve() != root:
        raise ValueError('Use the Git repository root')
    paths = [Path('Cargo.toml'), Path('Cargo.lock')]
    source = root / 'src'
    if not source.is_dir() or source.is_symlink():
        raise ValueError('Expected a regular src directory')
    for path in source.rglob('*'):
        if path.is_symlink():
            raise ValueError('Symlinked source inputs are unsupported')
        if path.is_file():
            paths.append(path.relative_to(root))
        elif not path.is_dir():
            raise ValueError('Unsupported source input type')
    entries, size = [], 0
    for relative in sorted(paths):  # Match Homewire's canonical Path ordering.
        path = root / relative
        if path.is_symlink() or not path.is_file():
            raise ValueError('Expected regular Cargo and source files')
        with path.open('rb') as stream:
            data = stream.read(LIMIT + 1)
        size += len(data)
        if size > LIMIT:
            raise ValueError('Source inputs exceed the snapshot size limit')
        entries.append((relative.as_posix(), data))
    manifest = tomllib.loads(dict(entries)['Cargo.toml'].decode())
    if (root / 'build.rs').exists() or manifest.get('package', {}).get('build') not in (None, False):
        raise ValueError('Additional build inputs require updating the snapshot contract')
    return entries


def fingerprint(entries):
    digest = hashlib.sha256()
    for name, data in entries:
        digest.update(name.encode() + b'\0' + data + b'\0')
    return digest.hexdigest()


def write_private(path, data):
    descriptor = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
    with os.fdopen(descriptor, 'wb') as stream:
        stream.write(data)


def freeze(root, output):
    root, output = Path(root).resolve(), Path(output).resolve()
    entries = inputs(root)
    digest = fingerprint(entries)
    archive = io.BytesIO()
    with tarfile.open(fileobj=archive, mode='w') as tar:
        for name, data in entries:
            entry = tarfile.TarInfo(name)
            entry.mode, entry.size = 0o600, len(data)
            tar.addfile(entry, io.BytesIO(data))
    if fingerprint(inputs(root)) != digest:
        raise ValueError('Source changed during capture; no candidate was created')
    if output.is_relative_to(root / 'src') or output == root:
        raise ValueError('Snapshot output must be outside source inputs')
    if output.is_relative_to(root) and subprocess.run(
            ['git', '-C', str(root), 'check-ignore', '-q', '--', str(output)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode != 0:
        raise ValueError('In-repository snapshot output must be Git-ignored')
    receipt = {'version': 1, 'source_commit': git(root, 'rev-parse', 'HEAD'),
               'source_dirty': bool(git(root, 'status', '--porcelain')),
               'source_tree_sha256': digest,
               'source_archive_sha256': hashlib.sha256(archive.getvalue()).hexdigest(),
               'file_sha256': {name: hashlib.sha256(data).hexdigest() for name, data in entries}}
    output.mkdir(mode=0o700)
    write_private(output / 'source.tar', archive.getvalue())
    write_private(output / 'source.json', (json.dumps(receipt, indent=2) + '\n').encode())
    return receipt


def verify(root, directory):
    directory = Path(directory)
    receipt = json.loads((directory / 'source.json').read_text())
    if receipt.get('version') != 1:
        raise ValueError('Unsupported snapshot receipt')
    archive = directory / 'source.tar'
    if archive.stat().st_size > LIMIT + 1024 * 1024:
        raise ValueError('Source archive exceeds the size limit')
    if hashlib.sha256(archive.read_bytes()).hexdigest() != receipt['source_archive_sha256']:
        raise ValueError('Frozen source archive changed')
    entries = inputs(root)
    if fingerprint(entries) != receipt['source_tree_sha256']:
        raise ValueError('Working source differs from the frozen candidate')
    if {name: hashlib.sha256(data).hexdigest() for name, data in entries} != receipt['file_sha256']:
        raise ValueError('Source file manifest differs from the frozen candidate')
    return receipt


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    sub = ap.add_subparsers(dest='mode', required=True)
    create = sub.add_parser('freeze')
    create.add_argument('--repo', type=Path, required=True)
    create.add_argument('--output', type=Path, required=True)
    check = sub.add_parser('verify')
    check.add_argument('--repo', type=Path, required=True)
    check.add_argument('--snapshot', type=Path, required=True)
    args = ap.parse_args()
    try:
        receipt = freeze(args.repo, args.output) if args.mode == 'freeze' else verify(args.repo, args.snapshot)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError):
        ap.exit(1, 'Source snapshot failed; inspect inputs, private destination and candidate consistency.\n')
    print(json.dumps({'mode': args.mode, 'source_tree_sha256': receipt['source_tree_sha256'],
                      'source_commit': receipt['source_commit'], 'source_dirty': receipt['source_dirty']}))


if __name__ == '__main__':
    main()
