from pathlib import Path
from urllib.request import urlopen

revision = 'd8b153fad69fc3c4d51f8b69cead3634da0c7380'
directory = Path('.work/tmp/jxl')
seen = '''3x3_srgb_lossless 3x3_srgb_lossy 3x3a_srgb_lossless 3x3_jpeg_recompression
animated-red-green animation-1loop orientation6_rotate_90_cw with_icc gray-32x32
progressive-1 progressive-3 progressive_ac green_queen_modular_e3 adobe-rgb
nonpremultiplied_alpha_grid smallest_valid green-32x32'''.split()
holdout = '''3x3a_srgb_lossy 8x8_noise animation-2loops animation-infiniteloop
orientation8_rotate_90_ccw gray-with-icc premultiplied_alpha_grid transparent-32x32
green_queen_vardct_e3 progressive-2 rec2020 color-management-p3-cicp'''.split()


def read(name: str) -> bytes:
    return (directory / (name + '.jxl')).read_bytes()


if __name__ == '__main__':
    directory.mkdir(parents=True, exist_ok=True)
    for name in seen + holdout:
        url = f'https://raw.githubusercontent.com/web-platform-tests/wpt/{revision}/jpegxl/resources/{name}.jxl'
        with urlopen(url, timeout=30) as response:
            data = response.read((1 << 22) + 1)
            if not data or len(data) > 1 << 22:
                raise ValueError(f'invalid fixture size for {name}')
            temporary = directory / (name + '.part')
            temporary.write_bytes(data)
            temporary.replace(directory / (name + '.jxl'))
