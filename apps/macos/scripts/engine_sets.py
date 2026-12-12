"""Publish a complete UniFFI generation with one same-directory rename."""
import argparse
import contextlib
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import uuid

HERE = Path(__file__).resolve().parents[1]
ROOT = HERE.parents[1]
FRAME = HERE / 'Frameworks'
GATE = HERE / 'scripts/apple-preflight.py'
inspect = runpy.run_path(str(GATE))['check']
XC = 'MenoEngineFFI.xcframework'
LIB = 'libmeno_ffi.a'
SWIFT = 'MenoEngine.swift'
HEADERS = ('MenoEngineFFI.h', 'module.modulemap')
ARCH = platform.machine()
IOS = {'iphoneos': 'aarch64-apple-ios', 'iphonesimulator': 'aarch64-apple-ios-sim'}
REBUILD = 'Run build-engine.sh --apple on an equipped Mac or use a separate source copy for Mac-only work.'


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b''):
            h.update(chunk)
    return h.hexdigest()


def inventory(folder):
    files = {}
    for path in sorted(folder.rglob('*')):
        require(not path.is_symlink(), f'Unexpected symlink in generation: {path}')
        if path.is_file() and path != folder / 'receipt.json':
            require(path.stat().st_size, f'Empty output: {path}')
            files[str(path.relative_to(folder))] = digest(path)
    return files


def inputs():
    paths = [ROOT / 'Cargo.toml', ROOT / 'Cargo.lock']
    for crate in sorted((ROOT / 'crates').iterdir()):
        if crate.is_dir():
            paths.append(crate / 'Cargo.toml')
            paths.extend(sorted(p for p in (crate / 'src').rglob('*') if p.is_file()))
            paths.extend(p for p in [crate / 'build.rs', crate / 'uniffi.toml'] if p.exists())
    return hashlib.sha256(json.dumps([(str(p.relative_to(ROOT)), digest(p)) for p in paths]).encode()).hexdigest()


@contextlib.contextmanager
def lock(frame):
    frame.mkdir(exist_ok=True)
    require(not frame.is_symlink(), 'Unexpected Frameworks link')
    with (frame / '.build.lock').open('a') as f:
        try:
            fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise ValueError('Another engine or app build is running. Retry when it finishes.')
        yield f.fileno()


def active(frame):
    link = frame / 'Current'
    if not link.is_symlink():
        require(not link.exists(), 'Unexpected Current directory. Preserve it and inspect manually.')
        return None
    name = os.readlink(link)
    require(re.fullmatch('set-[0-9a-f]{32}', name) and not (frame/name).is_symlink(),
            'Invalid generation pointer. Preserve Frameworks and inspect manually.')
    return frame / name


def records(xc):
    info = plistlib.loads((xc/'Info.plist').read_bytes())
    require(info['CFBundlePackageType'] == 'XFWK' and info['XCFrameworkFormatVersion'] == '1.0',
            'Unsupported XCFramework')
    return info['AvailableLibraries']


def guard_mac(frame):
    old = active(frame)
    xc = old/XC if old else frame/XC
    if old or os.path.lexists(xc):
        libs = records(xc)
        require(len(libs) == 1 and libs[0]['SupportedPlatform'] == 'macos'
                and not libs[0].get('SupportedPlatformVariant')
                and libs[0]['SupportedArchitectures'] == [ARCH],
                'Existing Apple or different-architecture set protected. ' + REBUILD)
        if old:
            require(json.loads((old/'receipt.json').read_text())['mode'] == 'mac',
                    'Existing Apple set protected. ' + REBUILD)


def validate(folder, fingerprint, need_apple=False):
    require(folder is not None and folder.is_dir() and not folder.is_symlink(),
            'Missing engine. Run build-engine.sh first. For iPad use --apple.')
    receipt = json.loads((folder/'receipt.json').read_text())
    mode = receipt['mode']
    require(receipt['version'] == 1 and mode in ('mac','apple'), 'Unknown build receipt')
    require(not need_apple or mode == 'apple', 'Missing iPad slices. ' + REBUILD)
    action = REBUILD if mode == 'apple' else 'Run build-engine.sh again.'
    require(receipt['inputs'] == fingerprint and receipt['files'] == inventory(folder),
            'Stale Rust sources, bindings or framework. ' + action)
    require((folder/'Bindings'/SWIFT).is_file(), 'Missing Swift bindings')
    xc = folder/XC
    expected = {('macos',''): ('macosx', ARCH)}
    if mode == 'apple':
        expected.update({('ios',''): ('iphoneos','arm64'), ('ios','simulator'): ('iphonesimulator','arm64')})
    common = None
    for lib in records(xc):
        key = (lib['SupportedPlatform'],lib.get('SupportedPlatformVariant',''))
        require(key in expected, 'Duplicate or unexpected platform')
        target, arch = expected.pop(key)
        ident = lib['LibraryIdentifier']
        require(re.fullmatch('[A-Za-z0-9_-]+',ident) and lib['SupportedArchitectures'] == [arch]
                and lib['LibraryPath'] == LIB and lib.get('BinaryPath',LIB) == LIB
                and lib['HeadersPath'] == 'Headers', 'Wrong architecture or XCFramework paths')
        base = xc/ident
        with (base/LIB).open('rb') as f:
            require(f.read(8) == b'!<arch>\n', 'Expected a static library')
        inspect(base/LIB,target,arch,False)
        headers = tuple(digest(base/'Headers/MenoEngineFFI'/n) for n in HEADERS)
        require(common is None or common == headers, 'Header mismatch across targets')
        common = headers
    require(not expected, 'Incomplete Apple set. ' + REBUILD)
    return mode


def select(frame, folder):
    # Neither an interrupted build nor a failed rename removes the old set.
    link = frame / ('.next-' + uuid.uuid4().hex)
    link.symlink_to(folder.name)
    try:
        os.replace(link, frame/'Current')
    finally:
        link.unlink(missing_ok=True)


def publish(frame, stage, apple, fingerprint):
    old = active(frame)
    if not apple:
        guard_mac(frame)
    receipt = dict(version=1, mode='apple' if apple else 'mac', inputs=fingerprint,
                   files=inventory(stage), previous=old.name if old else None)
    (stage/'receipt.json').write_text(json.dumps(receipt, sort_keys=True))
    validate(stage, fingerprint, apple)
    require(inputs() == fingerprint, 'Sources changed while building. Retry.')
    destination = frame/('set-' + uuid.uuid4().hex)
    stage.rename(destination)
    select(frame,destination)
    print('Selected', destination)


def rollback(frame):
    current = active(frame)
    require(current, 'No generation selected')
    previous = json.loads((current/'receipt.json').read_text())['previous']
    require(previous and re.fullmatch('set-[0-9a-f]{32}', previous), 'No previous managed generation')
    validate(frame/previous,inputs())
    select(frame,frame/previous)
    print('Restored', previous)


def preflight(apple):
    host = re.search(r'^host: (.+)$', subprocess.check_output(['rustc','-vV'],text=True),re.M)[1]
    require((ARCH,host) in [('arm64','aarch64-apple-darwin'),('x86_64','x86_64-apple-darwin')],
            'Use native Mac Rust tools for this architecture')
    missing = []
    for sdk in ['macosx'] + (list(IOS) if apple else []):
        if subprocess.run([sys.executable,GATE,'--sdk',sdk]).returncode:
            missing.append(sdk)
    if apple:
        if subprocess.run(['xcrun','--no-cache','--find','xcodebuild'],capture_output=True).returncode:
            missing.append('full Xcode')
        if os.getenv('MENO_BUILD_STD') != '1':
            for target in IOS.values():
                path = subprocess.check_output(['rustc','--target',target,'--print','target-libdir'],text=True)
                if not list(Path(path.strip()).glob('libstd-*.rlib')):
                    missing.append(target)
    require(not missing, 'Missing ' + ', '.join(missing) + '. No replacement. ' + REBUILD)
    return host


def copy_checked(src, dst):
    before = digest(src)
    shutil.copyfile(src,dst)
    require(digest(dst) == before, f'Incomplete copy of {src.name}')


def assemble(stage, slices, gen):
    xc = stage/XC
    (stage/'Bindings').mkdir()
    copy_checked(gen/SWIFT,stage/'Bindings'/SWIFT)
    libraries = []
    for sdk,path in slices.items():
        mac = sdk == 'macosx'
        arch = ARCH if mac else 'arm64'
        system = 'macos' if mac else 'ios'
        sim = sdk == 'iphonesimulator'
        ident = f'{system}-{arch}' + ('-simulator' if sim else '')
        base = xc/ident
        headers = base/'Headers/MenoEngineFFI'
        headers.mkdir(parents=True)
        copy_checked(path,base/LIB)
        for name in HEADERS:
            copy_checked(gen/name,headers/name)
        row = dict(BinaryPath=LIB, HeadersPath='Headers', LibraryIdentifier=ident,
                   LibraryPath=LIB, SupportedArchitectures=[arch], SupportedPlatform=system)
        if sim:
            row['SupportedPlatformVariant'] = 'simulator'
        libraries.append(row)
    (xc/'Info.plist').write_bytes(plistlib.dumps(dict(AvailableLibraries=libraries,
        CFBundlePackageType='XFWK',XCFrameworkFormatVersion='1.0')))


def check_ipad_sources(stage, temp, run):
    # Use real SDKs, headers and modules. Keep compiler products out of the set.
    for sdk in IOS:
        sim = sdk == 'iphonesimulator'
        ident = 'ios-arm64' + ('-simulator' if sim else '')
        target = 'arm64-apple-ios17.0' + ('-simulator' if sim else '')
        modules = temp / (sdk + '-modules')
        modules.mkdir()
        sdk_path = subprocess.check_output(['xcrun','--sdk',sdk,'--show-sdk-path'],text=True).strip()
        flags = ['swiftc','-j','1','-swift-version','5','-parse-as-library','-sdk',sdk_path,
                 '-target',target,'-I',stage/XC/ident/'Headers','-I',modules]
        for name, files in [('MenoEngine',[stage/'Bindings'/SWIFT]),
                            ('MenoUI',sorted((HERE/'Sources/MenoUI').glob('*.swift')))]:
            run(flags + ['-module-name',name,'-emit-module','-emit-module-path',
                         modules/(name+'.swiftmodule'),*files])
        run(flags + ['-typecheck',HERE.parent/'ipad/MenoApp.swift'])


def build(apple, run):
    if not apple:
        guard_mac(FRAME)
    host = preflight(apple)
    source = inputs()
    cache = ROOT/'target'/'meno-sets'/source
    cargo = ['cargo']
    if os.getenv('MENO_CARGO_CONFIG'):
        cargo += ['--config', str(Path(os.environ['MENO_CARGO_CONFIG']).resolve())]
    if os.getenv('MENO_BUILD_STD') == '1':
        cargo += ['-Zbuild-std=std,panic_unwind']
    cargo += ['build','--locked','--release','-j','1','--target-dir',cache,'-p','meno-ffi']
    targets = {'macosx':host}
    if apple:
        targets.update(IOS)
    slices = {}
    for sdk,target in targets.items():
        run(cargo + ['--lib','--target',target])
        lib = cache/target/'release'/LIB
        inspect(lib,sdk,ARCH if sdk == 'macosx' else 'arm64',False)
        slices[sdk] = lib
    run(cargo + ['--target',host,'--features','bindgen','--bin','uniffi-bindgen-swift'])
    tool = cache/host/'release/uniffi-bindgen-swift'
    inspect(tool,'macosx',ARCH,False)
    with tempfile.TemporaryDirectory(dir=FRAME) as tmp:
        temp = Path(tmp)
        for sdk,lib in slices.items():
            gen = temp/sdk
            gen.mkdir()
            run([tool,lib,gen,'--swift-sources','--headers','--modulemap','--module-name',
                 'MenoEngineFFI','--modulemap-filename','module.modulemap'])
            for name in (*HEADERS,SWIFT):
                require(digest(gen/name) == digest(temp/'macosx'/name),
                        f'UniFFI output differs for {sdk}. Check conditional exports.')
        stage = temp/'package'
        stage.mkdir()
        assemble(stage,slices,temp/'macosx')
        mac = stage/XC/('macos-' + ARCH)
        run(['swiftc','-j','1','-parse-as-library','-module-name','MenoEngine',
             '-target', ARCH+'-apple-macosx14.0','-I',mac/'Headers',
             stage/'Bindings'/SWIFT, HERE/'Tests/EngineSmoke.swift',mac/LIB,'-o',temp/'smoke'])
        run([temp/'smoke'])
        if apple:
            check_ipad_sources(stage,temp,run)
        publish(FRAME,stage,apple,source)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    for name in ('apple','check','check-apple','rollback','mac-build','mac-release','ipad-build'):
        group.add_argument('--'+name,action='store_true')
    args = parser.parse_args()
    os.environ.update(MACOSX_DEPLOYMENT_TARGET='14.0',IPHONEOS_DEPLOYMENT_TARGET='17.0')
    with lock(FRAME) as fd:
        def run(cmd):
            subprocess.run(cmd,check=True,cwd=ROOT,pass_fds=(fd,))
        if args.rollback:
            return rollback(FRAME)
        if not any([args.check,args.check_apple,args.mac_build,args.mac_release,args.ipad_build]):
            return build(args.apple,run)
        ipad = args.check_apple or args.ipad_build
        preflight(ipad)
        folder = active(FRAME)
        fingerprint = inputs()
        validate(folder,fingerprint,ipad)
        print('Verified',folder)
        if args.mac_build or args.mac_release:
            mode = 'release' if args.mac_release else 'debug'
            scratch = HERE/'.build'/'verified'/folder.name
            cmd = ['swift','build','--disable-automatic-resolution','--package-path',HERE,
                   '--scratch-path',scratch,'-j','1','-c',mode,'--product','Meno']
            if os.getenv('MENO_CLOUDKIT') == '1':
                cmd.extend(['-Xswiftc','-DMENO_CLOUDKIT'])
            run(cmd)
            out = scratch/mode
            require(digest(out/LIB) == digest(folder/XC/('macos-'+ARCH)/LIB),
                    'SwiftPM selected a different archive. Discard only this generation’s scratch directory.')
            inspect(out/'Meno','macosx',ARCH,False)
            require(inputs() == fingerprint, 'Sources changed during Swift build. Rebuild the engine.')
            print(out/'Meno')
        if args.ipad_build:
            for sdk in IOS:
                run(['xcodebuild','-project',HERE.parent/'ipad/Meno.xcodeproj','-scheme','Meno',
                     '-jobs','1','-sdk',sdk,'-destination','generic/platform=iOS'+(' Simulator' if sdk=='iphonesimulator' else ''),
                     '-derivedDataPath',HERE/'.build'/folder.name/sdk,'-disableAutomaticPackageResolution',
                     'ARCHS=arm64','CODE_SIGNING_ALLOWED=NO','build'])
                require(inputs() == fingerprint, 'Sources changed during Xcode build. ' + REBUILD)


if __name__ == '__main__':
    try:
        main()
    except (ValueError,OSError,KeyError,TypeError,plistlib.InvalidFileException,subprocess.CalledProcessError) as e:
        sys.exit(f'Engine build stopped: {e}')
