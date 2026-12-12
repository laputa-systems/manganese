"""Prepare the renderer's no-GLib/GIO link inputs in a private GN output."""

import argparse
import hashlib
from pathlib import Path
import shlex
import shutil
import subprocess

from reference import ninja_edge, run, run_interruptible


REBUILT_OBJECTS = (
    'obj/base/base/current_thread.o',
    'obj/base/base/message_pump.o',
    'obj/base/base/message_pump_epoll.o',
    'obj/net/net/proxy_config_service_linux.o',
    'obj/ui/base/base/l10n_util.o',
    'obj/ui/events/platform/wayland/wayland_event_watcher/wayland_event_watcher.o',
    'obj/ui/events/platform/wayland/wayland_event_watcher/wayland_event_watcher_fdwatch.o',
    'obj/ui/ozone/platform/wayland/wayland/wayland_syncobj_timeline.o',
    'obj/ui/events/ozone/ozone/device_manager_udev.o',
    'obj/content/browser/browser/browser_main_loop.o',
    'obj/chrome/browser/core/shell_integration_linux.o',
)


def link_input(source: str | Path, target: str | Path) -> str:
    destination = Path(target)
    if not destination.exists():
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.symlink_to(source)
    return str(destination)


def require_digest(path: Path, expected: str) -> None:
    with path.open('rb') as source:
        actual = hashlib.file_digest(source, 'sha256').hexdigest()
    if actual != expected:
        raise ValueError(f'pinned input differs: {path}: {actual}')


def prepare(source: Path, workspace: Path) -> None:
    production = source / 'out/chromium-wayland-release'
    require_digest(production / 'args.gn', 'decfbfc4c83745b54a702f1bb39a2c9565dd4d768c815f4ba7426a651c2963ba')
    if (source / 'metadata/capture-series').read_text().strip() != '089df5777ac1867ec40d4e7548257211804d60d7e48264d8a65f743000d88100':
        raise ValueError('unexpected source-oracle capture series')

    original_tree = source / 'src'
    tree = workspace / 'src'
    for relative, excluded in [(Path('.'), {'chrome', 'out'}), (Path('chrome'), {'build'}),
                               (Path('chrome/build'), {'pgo_profiles'})]:
        for item in (original_tree / relative).iterdir():
            if item.name not in excluded:
                link_input(item, tree / relative / item.name)
    pgo = tree / 'chrome/build/pgo_profiles'
    pgo.mkdir()
    profile = (tree / 'chrome/build/linux.pgo.txt').read_text().strip()
    if not profile or profile != Path(profile).name:
        raise ValueError(f'invalid PGO profile name: {profile!r}')
    shutil.copy2(original_tree / 'chrome/build/pgo_profiles' / profile, pgo / profile)
    (pgo / (profile + '.lock')).touch()
    require_digest(pgo / profile, '10a8cfb789e4bddac1d65ba04314403b912d339111187abf0eb3be00dcac6b32')

    out = workspace / 'out/blink-noglib'
    config = (production / 'args.gn').read_text()
    for feature in ('use_glib', 'use_gio'):
        config = config.replace(f'\n{feature} = true\n', f'\n{feature} = false\n')
    run([str(tree / 'buildtools/linux64/gn'), 'gen', str(out), f'--root={tree}',
         '--fail-on-unused-args', f'--args={config}'], tree)
    shutil.copytree(production / 'gen', out / 'gen', dirs_exist_ok=True, copy_function=link_input)

    ninja = str(tree / 'third_party/ninja/ninja')
    for target in REBUILT_OBJECTS:
        (out / target).parent.mkdir(parents=True, exist_ok=True)
        command = run([ninja, '-t', 'commands', '-s', target], out, capture=True)
        flags = shlex.split(command.decode()) if command else []
        if flags[:2] != ['/usr/local/bin/kache', '/opt/chromium-llvm/bin/clang++'] or flags[-2:] != ['-o', target]:
            raise ValueError(f'unexpected GN compile command for {target}')
        print(f'rebuilding {target}', flush=True)
        run(flags, out)

    for archive, manifest in [('obj/base/libbase.a', 'obj/base/base.ninja'), ('obj/net/libnet.a', 'obj/net/net.ninja')]:
        members, _ = ninja_edge(out / manifest, f'build {archive}: alink ')
        for member in members:
            if not (out / member).is_file():
                link_input((production / member).resolve(strict=True), out / member)
        run(['/opt/chromium-llvm/bin/llvm-ar', 'rcsDT', archive, *members], out)

    objects, variables = ninja_edge(out / 'obj/chrome/chrome_initial.ninja', 'build ./chrome: link ')
    for name in (*objects, *shlex.split(variables['rlibs']), 'icudtl.dat', 'snapshot_blob.bin'):
        if not (out / name).exists():
            link_input((production / name).resolve(strict=True), out / name)
    print(f'no-GLib/GIO GN output: {out}', flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog='In the pinned Linux builder, run python3 -B /lane/oracle/harness/blink-embed/prepare-noglib.py '
               '--source /source --output /lane/.work/tmp/blink-gn. '
               'Ctrl-C discards incomplete output and exits by SIGINT (130 in a shell). A second Ctrl-C forces exit.',
    )
    parser.add_argument('--source', type=Path, required=True, help='read-only prepared source-oracle volume')
    parser.add_argument('--output', type=Path, required=True, help='new directory for the private GN workspace')
    args = parser.parse_args()
    try:
        source = args.source.resolve(strict=True)
        workspace = args.output.resolve()
        if workspace.is_relative_to(source) or workspace.exists():
            parser.error('--output must be a new directory outside --source')
        workspace.mkdir(parents=True)
        try:
            prepare(source, workspace)
        except BaseException:
            shutil.rmtree(workspace)
            raise
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f'{parser.prog}: {error}\n')


if __name__ == '__main__':
    run_interruptible(main)
