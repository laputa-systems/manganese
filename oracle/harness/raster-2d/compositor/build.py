"""Observe software CompositorFrame consumption in the production link."""

from pathlib import Path
import shlex
import shutil
import subprocess

out = Path('/work/out/chromium-wayland-release')
source = Path('/work/src/components/viz/service/display/software_renderer.cc').read_text()


def before(marker: str, body: str) -> None:
    global source
    if source.count(marker) != 1:
        raise ValueError(marker)
    source = source.replace(marker, body + '\n' + marker)


before('  TRACE_EVENT0("viz", "SoftwareRenderer::BeginDrawingFrame");',
       r'  fprintf(stderr, "M5 begin\n");')
before('  TRACE_EVENT0("viz", "SoftwareRenderer::FinishDrawingFrame");',
       r'  fprintf(stderr, "M5 end\n");')
before('  switch (quad->material) {', r'''
  const auto bounds = current_canvas_->getDeviceClipBounds();
  const auto& rect = quad->visible_rect;
  fprintf(stderr, "M5 quad %d %d %d %d %d %d %d %d %d %d %.9g %.9g %.9g %.9g %.9g %.9g %.9g %.9g %.9g %.9g %d\n",
          current_canvas_->imageInfo().width(), current_canvas_->imageInfo().height(),
          rect.x(), rect.y(), rect.right(), rect.bottom(),
          bounds.left(), bounds.top(), bounds.right(), bounds.bottom(),
          sk_device_matrix[0], sk_device_matrix[1], sk_device_matrix[2],
          sk_device_matrix[3], sk_device_matrix[4], sk_device_matrix[5],
          sk_device_matrix[6], sk_device_matrix[7], sk_device_matrix[8],
          quad->shared_quad_state->opacity,
          draw_region || should_apply_rounded_corner ? -1 :
          static_cast<int>(current_paint_.asBlendMode().value_or(SkBlendMode::kClear)));
''')
before('  current_canvas_->drawRect(gfx::RectToSkRect(quad->visible_rect),\n                            current_paint_);', r'''
  fprintf(stderr, "M5 solid %.9g %.9g %.9g %.9g\n", quad->color.fR,
          quad->color.fG, quad->color.fB, quad->color.fA);
''')
before('  current_canvas_->drawImageRect(\n      lock.sk_image(), uv_rect', r'''
  SkPixmap tile;
  if (lock.sk_image()->peekPixels(&tile) && uv_rect.width() <= 64 &&
      uv_rect.height() <= 64 && uv_rect.left() >= 0 && uv_rect.top() >= 0 &&
      uv_rect.right() <= tile.width() && uv_rect.bottom() <= tile.height() &&
      tile.colorType() == kBGRA_8888_SkColorType) {
    std::string bytes;
    constexpr std::string_view hex = "0123456789abcdef";
    for (int y = uv_rect.top(); y < uv_rect.bottom(); ++y) {
      for (int x = uv_rect.left(); x < uv_rect.right(); ++x) {
        uint32_t pixel = *tile.addr32(x, y);
        for (int shift : {16, 8, 0, 24}) {
          bytes += hex[(pixel >> (shift + 4)) & 15];
          bytes += hex[(pixel >> shift) & 15];
        }
      }
    }
    fprintf(stderr, "M5 tile %.9g %.9g %.9g %.9g %s\n", uv_rect.left(), uv_rect.top(),
            uv_rect.width(), uv_rect.height(), bytes.c_str());
  } else {
    fprintf(stderr, "M5 unsupported %d\n", static_cast<int>(tile.colorType()));
  }
''')
scratch = Path('/output')
compiler = '/opt/chromium-llvm/bin/clang++'


def compile_object(name: str, ninja: str) -> Path:
    instrumented = scratch / f'{name}.cc'
    instrumented.write_text(source)
    lines = (out / 'obj' / ninja).read_text().splitlines()
    values = dict(line.split(' = ', 1) for line in lines if ' = ' in line)
    args = [arg for key in ('defines', 'include_dirs', 'cflags', 'cflags_cc')
            for arg in shlex.split(values[key]) if not arg.startswith('-fcrash-diagnostics-dir=')]
    obj = scratch / f'{name}.o'
    subprocess.run([compiler, *args, '-c', instrumented, '-o', obj], cwd=out, check=True)
    return obj


objects = [compile_object('software_renderer', 'components/viz/service/service.ninja')]
paint = Path('/work/src/cc/paint')
source = (paint / 'display_item_list.cc').read_text()
playback = '  paint_op_buffer_.Playback(canvas, params, /*local_ctm=*/true, &offsets);'
before(playback, r'  fprintf(stderr, "M5 paint %p begin\n", static_cast<void*>(canvas));')
source = source.replace(playback, playback + '\n' + r'  fprintf(stderr, "M5 paint %p end\n", static_cast<void*>(canvas));')
objects.append(compile_object('display_item_list', 'cc/paint/paint.ninja'))
source = (paint / 'paint_op.cc').read_text()
for method in ('drawRect', 'drawIRect'):
    before(f'    c->{method}(op->rect, p);', r'''
    const auto clip = c->getDeviceClipBounds();
    const auto color = p.getColor4f();
    const auto matrix = c->getLocalToDeviceAs3x3();
    fprintf(stderr, "M5 paint %p rect %.9g %.9g %.9g %.9g %d %d %d %d %.9g %.9g %.9g %.9g %d %.9g %.9g\n",
            static_cast<void*>(c), static_cast<double>(op->rect.left()),
            static_cast<double>(op->rect.top()), static_cast<double>(op->rect.right()),
            static_cast<double>(op->rect.bottom()), clip.left(), clip.top(), clip.right(),
            clip.bottom(), color.fR, color.fG, color.fB, color.fA,
            matrix.isTranslate() && c->isClipRect() && !p.getShader() &&
            !p.getColorFilter() && !p.getImageFilter() && !p.getMaskFilter() &&
            p.getStyle() == SkPaint::kFill_Style ?
            static_cast<int>(p.asBlendMode().value_or(SkBlendMode::kClear)) : -1,
            matrix.getTranslateX(), matrix.getTranslateY());
''')
objects.append(compile_object('paint_op', 'cc/paint/paint.ninja'))
print('compiled software renderer and paint observers', flush=True)
cache = scratch / 'cache'
cache.mkdir(exist_ok=True)
for artifact in (out / 'thinlto-cache').glob('llvmcache-*'):
    if not (cache / artifact.name).exists():
        shutil.copyfile(artifact, cache / artifact.name)
print('linking', flush=True)
lines = (out / 'obj/chrome/chrome_initial.ninja').read_text().splitlines()
edge, = [line for line in lines if line.startswith('build ./chrome: link ')]
inputs = edge.split(' link ', 1)[1].split(' | ', 1)[0].split()
variables = {}
for line in lines[lines.index(edge) + 1:]:
    if not line.startswith('  '):
        break
    name, value = line.split('=', 1)
    variables[name.strip()] = shlex.split(value)
flags = [flag for flag in variables['ldflags'] if not flag.startswith('-Wl,--thinlto-cache')]
flags += ['-Wl,--thinlto-jobs=3', '-Wl,--threads=3', '-Wl,--thinlto-cache-dir=/output/cache']
flags.append('-Wl,--thinlto-cache-policy=prune_after=0s')
subprocess.run([compiler, *flags, '-o', scratch / 'chrome', *objects, *inputs,
                *variables.get('rlibs', []), *variables.get('libs', [])], cwd=out, check=True)
