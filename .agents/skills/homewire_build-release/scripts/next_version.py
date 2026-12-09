"""Select an unused TV companion patch version; metadata reads only."""
import argparse
from pathlib import Path
import re
import sys
import xml.etree.ElementTree as ET

VERSION = re.compile(r'(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})')


def code(version):
    if not VERSION.fullmatch(version):
        raise ValueError('Expected a numeric MAJOR.MINOR.PATCH version with components 0..999')
    major, minor, patch = map(int, version.split('.'))
    return major * 1000000 + minor * 1000 + patch


def select_version(base, reserved, installed=None):
    greatest = max([code(base), *(code(v) for v in reserved)])
    if installed is not None:
        version, installed_code = installed
        if type(installed_code) is not int or installed_code < 1:
            raise ValueError('Invalid live package version code')
        greatest = max(greatest, code(version), installed_code)
    candidate = greatest + 1
    if candidate > 999999999:
        raise ValueError('No higher supported companion version is available')
    return f'{candidate // 1000000}.{candidate // 1000 % 1000}.{candidate % 1000}'


def installed_version(text):
    versions = set(re.findall(r'^\s*versionName=(\S+)\s*$', text, re.MULTILINE))
    codes = set(re.findall(r'^\s*versionCode=([0-9]+)(?:\s|$)', text, re.MULTILINE))
    if len(versions) != 1 or len(codes) != 1:
        raise ValueError('Missing or ambiguous live companion package version')
    return versions.pop(), int(codes.pop())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repo', type=Path, required=True)
    parser.add_argument('--config', type=Path)
    parser.add_argument('--build-only', action='store_true', help='Use local metadata without contacting the TV')
    args = parser.parse_args()
    root = args.repo.resolve()
    sys.path.insert(0, str(root / 'companion/tv'))
    import build
    import install
    import release
    config = (args.config or root / '.local/tv-release.json').resolve()
    settings = release.configuration(config)
    manifest = ET.parse(root / 'companion/tv/AndroidManifest.xml').getroot()
    base = manifest.attrib['{http://schemas.android.com/apk/res/android}versionName']
    artifacts = Path(settings['artifacts'])
    reserved = [p.name for p in artifacts.iterdir() if VERSION.fullmatch(p.name)] if artifacts.exists() else []
    live = None
    if not args.build_only:
        env = build.environment(settings['toolchain'])
        # Share the launcher's lock so version inspection cannot race its installer.
        import fcntl
        import os
        with config.with_suffix('.lock').open('a') as lock:
            os.chmod(lock.name, 0o600)
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            with release.route(config, settings, env) as (_, forwarded):
                release.connect_adb(forwarded['serial'], env)
                live = installed_version(install.adb(forwarded['serial'], 'shell', 'dumpsys', 'package', install.PACKAGE))
                # Include reservations created while the helper was preparing its route.
                reserved = [p.name for p in artifacts.iterdir() if VERSION.fullmatch(p.name)] if artifacts.exists() else []
    print(select_version(base, reserved, live))


if __name__ == '__main__':
    try:
        main()
    except Exception as error:
        gate_type = getattr(sys.modules.get('release'), 'GateError', None)
        detail = str(error) if gate_type is not None and isinstance(error, gate_type) else type(error).__name__
        print('Version selection failed (' + detail + '); restore the configured prerequisites. No release was run.', file=sys.stderr)
        sys.exit(1)
