from collections.abc import Iterator
from pathlib import Path
from random import Random

ORACLE = Path('.work/tmp/svg/oracle')
CANDIDATE = Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/svg')


def generated(rng: Random, index: int) -> bytes:
    color = f'#{rng.randrange(1 << 24):06x}'
    x, y = rng.randrange(0, 6), rng.randrange(0, 6)
    w, h = rng.randrange(2, 12), rng.randrange(2, 12)
    rect = f'<rect width="{w}" height="{h}"/>'
    full = '<rect width="16" height="16"/>'
    view = ''
    match index % 10:
        case 0:
            body = f'<path d="M0 0h{w}v{h}H0Z"/>'
        case 1:
            body = f'<g fill="none" stroke="{color}" stroke-width="2">{rect}</g>'
        case 2:
            body = f'<defs><g id="s">{rect}</g></defs><use href="#s" transform="scale(2)"/>'
        case 3:
            body = f'<clipPath id="c">{rect}</clipPath><g clip-path="url(#c)">{full}</g>'
        case 4:
            body = f'<mask id="m" mask-type="alpha">{rect}</mask><g mask="url(#m)">{full}</g>'
        case 5:
            body = f'<pattern id="p" width="12" height="12" patternUnits="userSpaceOnUse">{rect}</pattern><g fill="url(#p)">{full}</g>'
        case 6:
            body = f'<g opacity=".5" fill="{rng.choice(["red", "lime", "blue"])}">{rect}</g>'
        case 7:
            aspect = rng.choice(['none', 'xMidYMid meet', 'xMaxYMin slice'])
            view = f'viewBox="0 0 8 4" preserveAspectRatio="{aspect}"'
            body = rect
        case 8:
            body = f'<linearGradient id="g"><stop offset=".5" stop-color="{color}"/><stop offset=".5" stop-color="lime"/></linearGradient><g fill="url(#g)">{full}</g>'
        case _:
            body = f'<filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="16" height="16"><feOffset dx="2" dy="1"/></filter><g filter="url(#f)">{rect}</g>'
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" {view}>'
            f'<g transform="translate({x} {y})" fill="{color}">{body}</g></svg>').encode()


def corpus() -> Iterator[tuple[str, str, bytes]]:
    for lane, seed, count in [('seen', 931, 50), ('holdout', 1331, 30)]:
        rng = Random(seed)
        yield lane, f"invalid-{lane}", oversized(rng)
        for index in range(count):
            yield lane, f'{lane}-{index:03}', generated(rng, index)


def anchors() -> Iterator[tuple[bytes, int]]:
    rng = Random(712)
    for index in range(10):
        yield generated(rng, index), 0
    shapes = [
        '<circle cx="8" cy="8" r="6" fill="red"/>',
        '<ellipse cx="8" cy="8" rx="6" ry="3"/>',
        '<path d="M1 1Q15 1 15 15Z"/>',
        '<linearGradient id="a"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient><rect width="16" height="16" fill="url(#a)"/>',
        '<radialGradient id="g"><stop stop-color="white"/><stop offset="1"/></radialGradient><rect width="16" height="16" fill="url(#g)"/>',
        '<filter id="blur"><feGaussianBlur stdDeviation="1"/></filter><rect x="4" y="4" width="8" height="8" filter="url(#blur)"/>',
        '<g transform="rotate(20 8 8)"><rect x="4" y="4" width="8" height="8"/></g>',
    ]
    for shape, limit in zip(shapes, (40, 38, 32, 1, 1, 30, 34), strict=True):
        xml = f'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">{shape}</svg>'
        yield xml.encode(), limit


def oversized(rng: Random) -> bytes:
    side = rng.randrange(2049, 65536)
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="16"/>'.encode()
