import concurrent.futures
import subprocess
from pathlib import Path

import launch


PINS = {
    'browser-use': ('manganese-client-browser-use:070be981', None),
    'agent-browser': ('manganese-client-agent-browser:0.43.0', None),
    'extensions': ('manganese-client-extensions:5205b197', ('extensions', '5205b197073a61f9733a382f3ed1971d4b67e95a')),
    'shadowdriver': ('manganese-client-shadowdriver:31e5919', ('shadowdriver', '31e59198392509062b42a9a7efaf37a7398b8cd9')),
}


def build(name, directory):
    image, source = PINS[name]
    if name == 'shadowdriver':
        repository, revision = source
        builder = Path(__file__).parent / 'shadowdriver/image.sh'
        command = ['sh', str(builder), str(Path.home() / 'repos' / repository), revision, image]
    else:
        command = docker_build(name, directory / name, image, source)
    log = directory / f'{name}-build.log'
    with log.open('w') as output:
        result = subprocess.run(command, stdout=output, stderr=subprocess.STDOUT)
    if result.returncode:
        raise RuntimeError(f'{name} image build failed ({result.returncode}); see {log}')
    return image


def docker_build(name, context, image, source):
    context.mkdir(parents=True)
    if source:
        repository, revision = source
        exported = subprocess.run(['git', '-C', str(Path.home() / 'repos' / repository), 'archive', revision],
                                  capture_output=True, check=True)
        subprocess.run(['tar', '-x', '-C', str(context)], input=exported.stdout, check=True)
    dockerfile = launch.ROOT / 'oracle/workloads/clients' / name / 'Dockerfile'
    return ['docker', 'build', '--progress=plain', '-t', image, '-f', str(dockerfile), str(context)]


def build_all(directory):
    directory.mkdir()
    with concurrent.futures.ThreadPoolExecutor(max_workers=len(PINS)) as executor:
        builds = {name:executor.submit(build, name, directory) for name in PINS}
        return {name:future.result() for name, future in builds.items()}
