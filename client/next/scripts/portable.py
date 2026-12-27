"""Assemble a private trial alongside an existing Looklook installation.

Build the web bundle and desired NSH package first. Pass the path to an
unpacked, verified official Node distribution to include an offline runtime.
The web kit instead uses an existing Node installation.
"""
import argparse
import json
import plistlib
import shutil
import stat
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile

parser = argparse.ArgumentParser()
parser.add_argument('platform', choices=['web', 'linux', 'windows', 'macos', 'apple-source'])
parser.add_argument('--runtime', type=Path, help='Extracted Node distribution (bin/node or node.exe and LICENSE)')
parser.add_argument('--linux-runner', type=Path,
                    help='Optional verified prebuilt NSH 0.11.0 Linux runner matching the architecture of Node')
parser.add_argument('--nsh-license', type=Path, required=True, help='LICENSE-APACHE from the matching NSH installation')
parser.add_argument('--out', type=Path, required=True)
args = parser.parse_args()
target = args.platform
if args.linux_runner and target != 'linux':
    parser.error('--linux-runner only applies to Linux')
base = Path(__file__).resolve().parents[1]
config = json.loads((base / 'shell/nsh.json').read_text(encoding='utf-8'))

def linux_arch(file):
    with file.open('rb') as binary:
        head = binary.read(20)
    if head[:6] != b'\x7fELF\x02\x01':
        raise ValueError('Expected a little-endian 64-bit ELF file')
    return int.from_bytes(head[18:20], 'little')

def desktop_arch(target, file):
    if target == 'linux':
        arch = linux_arch(file)
        if arch not in (62, 183):
            raise ValueError("Use a 64-bit x86 or ARM Linux build")
        return arch
    with file.open('rb') as binary:
        head = binary.read(64)
        if target == 'windows' and head[:2] == b'MZ':
            binary.seek(int.from_bytes(head[60:64], 'little'))
            pe = binary.read(6)
            if pe[:4] == bytes.fromhex('50450000'):
                return int.from_bytes(pe[4:6], 'little')
        if target == 'macos' and head[:4] == bytes.fromhex('cffaedfe'):
            return int.from_bytes(head[4:8], 'little')
    raise ValueError(f"Unexpected {target} executable {file.name}")

def check_desktop(target, folder, node):
    resources = folder
    if target == 'macos':
        app = folder / 'Contents'
        info = plistlib.loads((app / 'Info.plist').read_bytes())
        if info.get('CFBundleIdentifier') != 'dev.looklook.next':
            raise ValueError("Unexpected macOS app identity")
        loopback = {"NSExceptionDomains": {"127.0.0.1": {"NSExceptionAllowsInsecureHTTPLoads": True}}}
        if info.get("NSAppTransportSecurity") != loopback:
            raise ValueError("Mac trial needs exactly one HTTP exception for 127.0.0.1")
        resources = app / 'Resources'
        runner = app / 'MacOS' / info['CFBundleExecutable']
    else:
        runner = folder / ('LooklookNext' if target == 'linux' else 'Looklook Next.exe')
    if desktop_arch(target, node) != desktop_arch(target, runner):
        raise ValueError("Use NSH and Node builds for the same architecture")
    project = json.loads((resources / 'nsh/app.json').read_bytes())
    if project.get('version') != config['version']:
        raise ValueError("Rebuild the desktop app for the current trial version")
    if project.get('id') != 'dev.looklook.next' or not (resources / 'nsh/bundle.nshc').is_file():
        raise ValueError("Missing Next desktop app or wrong app identity")
    caps = json.loads((resources / 'nsh/capabilities.json').read_bytes())
    if project.get('application') != {'quitMode': 'lastWindowClosed'} or caps.get('application') is not True:
        raise ValueError("Rebuild the desktop app with the last-window exit policy")
    if target != 'macos' and project.get('singleInstance') is not True:
        raise ValueError("Expected a single desktop instance")
    if caps.get('process') != {'execute': [], 'exit': False, 'env': []} or caps.get('host') != ['classic', 'ready']:
        raise ValueError("Unexpected process or host access")

def copy(source, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    if source.is_dir():
        shutil.copytree(source, destination)
    else:
        shutil.copy2(source, destination)

def script(directory, os, name, flag, bundled):
    if os == 'windows':
        node = r'"%~dp0bin\node.exe"' if bundled else 'node'
        path = directory / (name + '.cmd')
        path.write_bytes(('@echo off\r\nchcp 65001 >nul\r\ncd /d "%~dp0"\r\n'
            + node + ' "%~dp0scripts\\trial.mjs" --' + flag +
            '\r\nif errorlevel 1 pause\r\n').encode())
    else:
        path = directory / (name + ('.command' if os == 'macos' else '.sh'))
        node = './bin/node' if bundled else 'node'
        path.write_text('#!/bin/sh\ncd "$(dirname "$0")" || exit 1\nexec ' + node +
                        ' scripts/trial.mjs --' + flag + '\n')
        path.chmod(0o755)

with TemporaryDirectory(prefix="next-delivery-") as temp:
    bundle = Path(temp) / 'Looklook Next'
    bundle.mkdir()
    copy(args.nsh_license, bundle / 'licenses/NSH.txt')
    copy(base / 'shell/generated/LICENSE', bundle / 'licenses/Lucide.txt')
    if target == 'apple-source':
        # The NSH package can be built directly in this directory with Xcode on
        # a Mac. No node_modules, credentials, debug keys or signing identity.
        for filename in ['App.tsx', 'Desktop.tsx', 'ui.tsx', 'Navigation.tsx', 'Focus.tsx', 'model.ts',
                         'FocusCopy.tsx', 'FocusReader.tsx', 'FocusEditor.tsx',
                         'Links.tsx', 'Downloads.tsx', 'nsh.json', 'nsh.lock', 'tsconfig.json', 'generated',
                         'ext/next-export/Cargo.toml', 'ext/next-export/Cargo.lock', 'ext/next-export/src']:
            copy(base / 'shell' / filename, bundle / filename)
        copy(base / 'docs/APPLE.md', bundle / 'README.md')
    else:
        marker = '<meta name="looklook-next-version" content="' + config['version'] + '">'
        for page in ['index.html', 'workspace.html']:
            entry = base / 'dist/web' / page
            if not entry.is_file() or marker not in entry.read_text(encoding='utf-8'):
                raise RuntimeError("Build the web target for the current trial version first")
        copy(base / 'dist/web', bundle / 'dist/web')
        for filename in ['serve.mjs','pairing.mjs','trial.mjs','devices.mjs']:
            copy(base / 'scripts' / filename, bundle / 'scripts' / filename)
        manual = (base / 'docs/TRIAL.md').read_text(encoding='utf-8')
        manual = manual.replace('# Looklook Next ', '# Looklook Next ' + config['version'] + ' ', 1)
        (bundle / 'README.md').write_text(manual.replace('](PARITY.md)', '](docs/PARITY.md)'), encoding='utf-8')
        for doc in ['PARITY.md', 'ARCHITECTURE.md']:
            copy(base / 'docs' / doc, bundle / 'docs' / doc)
        if target == 'web':
            platforms=['linux','macos','windows']
        else:
            directory='Looklook Next' + ('.app' if target=='macos' else '')
            copy(base / 'dist' / target / directory, bundle / 'desktop' / directory)
            if not args.runtime:
                raise RuntimeError("Provide --runtime")
            copy(args.runtime / 'LICENSE', bundle / 'licenses/Node.txt')
            binary='node.exe' if target=='windows' else 'bin/node'
            node=bundle / 'bin' / Path(binary).name
            copy(args.runtime / binary, node)
            node.chmod(0o755)
            if args.linux_runner:
                runner = bundle / 'desktop' / directory / 'LooklookNext'
                copy(args.linux_runner, runner)
                runner.chmod(0o755)
            check_desktop(target, bundle / 'desktop' / directory, node)
            platforms=[target]
            script(bundle,target,'Looklook Next','desktop',True)
        for os in platforms:
            for name,flag in [('Open Web','web'), ('Open Classic','classic'), ('Android USB','usb')]:
                script(bundle,os,name,flag,target!='web')
    args.out.parent.mkdir(exist_ok=True,parents=True)
    with ZipFile(args.out,'w',compression=ZIP_DEFLATED,compresslevel=6) as archive:
        for file in sorted(bundle.rglob('*')):
            if not file.is_file(): continue
            if file.name.endswith(('.keystore','.p12','.pem','.map')) or '.nsh' in file.parts:
                raise RuntimeError("Unexpected private build content")
            archive.write(file, file.relative_to(bundle.parent).as_posix())
    with ZipFile(args.out) as archive:
        broken=archive.testzip()
        if broken: raise RuntimeError("Broken archive: "+broken)
        if target!='apple-source' and target!='windows':
            info=archive.getinfo('Looklook Next/Open Web.sh' if target!='macos' else 'Looklook Next/Open Web.command')
            assert (info.external_attr >> 16) & stat.S_IXUSR
    print(args.out, args.out.stat().st_size, 'bytes, verified')
