"""Map the integrated host's staged files to their pinned runtime paths."""

import os
from pathlib import Path


def replacements(source: Path) -> dict[Path, Path]:
    release = source / 'Build/release'
    driver = Path(os.environ['HOST_DRIVER']).resolve(strict=True)
    libraries = Path(os.environ['HOST_LIBS']).resolve(strict=True)
    return {
        release / 'bin/ladybird': release / 'libexec/ladybird-hub',
        release / 'bin/ladybird-driver': driver / 'bin/ladybird-driver',
        Path('/driver/liblagom-websocket.so.0'): driver / 'lib/liblagom-websocket.so.0.1.0',
        release / 'lib/liblagom-webview.so.0.1.0': libraries / 'liblagom-webview.so.0.1.0',
        release / 'lib/liblagom-fetch.so.0.1.0': libraries / 'liblagom-fetch.so.0.1.0',
    }
