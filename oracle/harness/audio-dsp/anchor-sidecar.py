import json
from pathlib import Path
import sys

sys.path.insert(0, '/launch')
from cdp import Cdp


def main() -> None:
    inputs = Path('/inputs/inputs.json').read_text()
    program = Path('/audio-dsp/anchor.js').read_text()
    client = Cdp.connect_when_ready()
    try:
        page = client.page()
        print(json.dumps(client.evaluate(page, f'({program})({inputs})', timeout=100)))
    finally:
        client.close()


if __name__ == '__main__':
    main()
