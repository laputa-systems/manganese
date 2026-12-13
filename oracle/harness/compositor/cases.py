from collections.abc import Iterable, Sequence
from pathlib import Path
from random import Random

ORACLE = Path('.work/tmp/compositor/oracle')
CANDIDATE = Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/compositor')

type Rect = tuple[int, int, int, int]
type Color = tuple[int, int, int, int]
type Size = tuple[int, int]
type Pass = tuple[Size, Sequence[str]]
type Frame = tuple[Rect, Sequence[Pass]]


def words(values: Iterable[int | str]) -> str:
    return ' '.join(map(str, values))


def layer(content: str, *, parent: int = 0, translate: Size = (0, 0),
          scale: Size = (1, 1), turns: int = 0, scroll: Size = (0, 0),
          clip: Rect | None = None, opacity: int = 255) -> str:
    return words((parent, *translate, *scale, turns, *scroll,
                  *((0,) if clip is None else (1, *clip)), opacity, content))


def solid(rect: Rect, color: Color) -> str:
    return words(('solid', *rect, *color))


def picture(rect: Rect, side: int, colors: tuple[Color, Color]) -> str:
    return words(('picture', *rect, side, *colors[0], *colors[1]))


def render_pass(index: int, origin: Size, filter_name: str = 'none') -> str:
    return words(('pass', index, *origin, filter_name))


def request(size: Size, frames: Sequence[Frame]) -> bytes:
    lines = [words((*size, len(frames)))]
    for damage, passes in frames:
        lines.append(words((*damage, len(passes))))
        for pass_size, layers in passes:
            lines.append(words((*pass_size, len(layers))))
            lines.extend(layers)
    return ('\n'.join(lines) + '\n').encode('ascii')


def overlap(rng: Random, index: int) -> bytes:
    w, h = size = (rng.randrange(8, 49), rng.randrange(3, 17))
    bounds = (0, 0, w, h)

    def color(alpha: int = 255) -> Color:
        return (rng.randrange(256), rng.randrange(256), rng.randrange(256), alpha)

    child = (size, [layer(solid(bounds, color(rng.randrange(256))))])
    effect = layer(render_pass(0, (0, 0), 'black' if index % 2 else 'none'),
                   opacity=rng.randrange(256))
    tiles = layer(picture(bounds, rng.randrange(2, 10), (color(), color())),
                  scale=(2, 1), opacity=rng.randrange(256))
    group = layer('empty', clip=(1, 0, w - 2, h), opacity=rng.randrange(256), scroll=(1, 0))
    fill = layer(solid(bounds, color(rng.randrange(256))), parent=2, opacity=rng.randrange(256))
    base = [layer(solid(bounds, color())), group]
    return request(size, [
        (bounds, [child, (size, [*base, tiles, fill, effect])]),
        ((2, 1, w - 3, h - 1), [child, (size, [*base, effect, fill, tiles])]),
    ])


def generated(rng: Random, index: int) -> bytes:
    w, h = size = (rng.randrange(6, 30), rng.randrange(6, 30))
    damage = (rng.randrange(-2, 5), rng.randrange(-2, 5), rng.randrange(w + 4), rng.randrange(h + 4))

    def color(alpha: int = 255) -> Color:
        return (rng.randrange(256), rng.randrange(256), rng.randrange(256), alpha)

    def rect() -> Rect:
        return (rng.randrange(-4, 9), rng.randrange(-4, 9), rng.randrange(1, w), rng.randrange(1, h))

    def shift() -> Size:
        return (rng.randrange(-3, 15), rng.randrange(-3, 15))

    background = layer(solid((0, 0, w, h), color()))
    clip = rect()
    parent = layer('empty', translate=shift(), clip=clip, scroll=shift(), opacity=rng.randrange(1, 256))
    foreground = layer(solid(rect(), color(rng.randrange(1, 256))), parent=2,
                       translate=shift(), scale=(rng.randrange(1, 3), rng.randrange(1, 3)),
                       turns=rng.randrange(4), clip=rect(), opacity=rng.randrange(1, 256))
    tiles = layer(picture(rect(), rng.randrange(1, 12), (color(), color())), translate=shift(),
                  clip=rect(), turns=rng.randrange(4))
    passes = []
    if index % 3 != 0:
        child_size = (rng.randrange(2, 8), rng.randrange(2, 8))
        child_rect = (0, 0, *child_size)
        child = [
            layer(solid(child_rect, color(rng.choice((0, 63, 128, 255))))),
            layer(solid((1, 0, child_size[0] - 1, child_size[1]), color())),
        ]
        passes.append((child_size, child))
        effect = [layer(render_pass(0, shift(), 'black' if index % 3 == 1 else 'none'),
                        opacity=rng.randrange(1, 256), clip=rect())]
    else:
        effect = []
    frame = [(size, [background, parent, tiles, foreground, *effect])]
    second = [(size, [layer(solid((0, 0, w, h), color())), parent, foreground, tiles, *effect])]
    return request(size, [((0, 0, w, h), [*passes, *frame]), (damage, [*passes, *second])])


def corpus() -> Iterable[tuple[str, str, bytes]]:
    for lane, seed, count in [('seen', 621817, 64), ('holdout', 256091, 48)]:
        rng = Random(seed)
        for index in range(count):
            yield lane, f'{lane}-{index:03}', generated(rng, index)
    for index, payload in enumerate((
        b'', b'0 3 1', b'8 8 0', b'8 8 1 0 0 8 8 1 8 8 1 1',
        b'8 8 1 0 0 8 8 1 8 8 0 trailing',
    )):
        yield 'seen', f'invalid-{index}', payload
