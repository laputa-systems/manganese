import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
from concurrent.futures import ThreadPoolExecutor

here = Path(__file__).parent
root = Path('/lane/.work/tmp/video')
os.environ['TMPDIR'] = str(root)
commands = root / 'commands'
with open('/work/metadata/chrome-commands.txt', 'rb') as source, commands.open('wb') as output:
    for line in source:
        if re.search(rb' -o obj/third_party/(dav1d|ffmpeg|libvpx)/\S+\.o(?: |$)', line):
            output.write(line)
subprocess.run(['sha256sum', '-c', here / 'inputs.sha256'], check=True)
subprocess.run(['sha256sum', '-c', 'bridge.sha256'], cwd=here, check=True)


def compile_one(line: str) -> Path:
    args = shlex.split(line)
    args = args[1:] if args[0].endswith('/kache') else ['./nasm', *args[3:]]
    index = args.index('-o') + 1
    obj = build / args[index]
    obj.parent.mkdir(parents=True, exist_ok=True)
    args[args.index(args[index] + '.d')] = str(obj) + '.d'
    args[index] = str(obj)
    subprocess.run(args, check=True)
    return obj


for name in ('first', 'second'):
    build = root / name
    if build.exists():
        shutil.rmtree(build)
    with ThreadPoolExecutor(5) as pool:
        objects = list(pool.map(compile_one, commands.read_text().splitlines()))
    print(name, len(objects), flush=True)

for script in ('link.py', 'inventory.py'):
    subprocess.run(['python3', '-B', here / script], check=True)
