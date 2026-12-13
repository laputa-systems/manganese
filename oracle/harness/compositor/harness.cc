#include <algorithm>
#include <array>
#include <charconv>
#include <cmath>
#include <cstdio>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "base/at_exit.h"
#include "base/command_line.h"
#include "base/memory/ref_counted.h"
#include "base/task/single_thread_task_executor.h"
#include "cc/paint/filter_operation.h"
#include "cc/paint/paint_op.h"
#include "cc/trees/property_tree.h"
#include "components/viz/common/display/renderer_settings.h"
#include "components/viz/common/quads/aggregated_render_pass_draw_quad.h"
#include "components/viz/common/quads/picture_draw_quad.h"
#include "components/viz/common/quads/solid_color_draw_quad.h"
#include "components/viz/service/display/display_resource_provider_software.h"
#include "components/viz/service/display/software_output_device.h"
#include "components/viz/service/display/software_renderer.h"
#include "components/viz/service/display_embedder/software_output_surface.h"
#include "third_party/skia/include/core/SkBitmap.h"
#include "ui/gfx/display_color_spaces.h"

namespace {

constexpr int kCoordinateLimit = 16384;
constexpr unsigned kPayloadLimit = 128 * 1024;
constexpr int kTileLimit = 4096;

class Input {
 public:
  explicit Input(std::string_view bytes) : bytes_(bytes) {}

  std::string_view Word() {
    const auto start = bytes_.find_first_not_of(" \t\n\r\f");
    if (start == std::string_view::npos) {
      bytes_ = {};
      return {};
    }
    bytes_.remove_prefix(start);
    const auto word = bytes_.substr(0, bytes_.find_first_of(" \t\n\r\f"));
    bytes_.remove_prefix(word.size());
    return word;
  }

  int Number(int min, int max) {
    auto token = Word();
    if (token.starts_with('+')) {
      token.remove_prefix(1);
      if (token.empty() || token.front() < '0' || token.front() > '9') {
        ok_ = false;
        return min;
      }
    }
    if (token.empty() || (min >= 0 && token.starts_with('-'))) {
      ok_ = false;
      return min;
    }
    int value = 0;
    auto result = std::from_chars(token.data(), token.data() + token.size(), value);
    if (result.ec != std::errc() ||
        result.ptr != token.data() + token.size() || value < min || value > max) {
      ok_ = false;
      return min;
    }
    return value;
  }

  gfx::Rect Rect() {
    const int x = Coordinate();
    const int y = Coordinate();
    const int w = Number(0, 2 * kCoordinateLimit);
    const int h = Number(0, 2 * kCoordinateLimit);
    ok_ &= x + w <= kCoordinateLimit && y + h <= kCoordinateLimit;
    return gfx::Rect(x, y, w, h);
  }

  int Coordinate() { return Number(-kCoordinateLimit, kCoordinateLimit); }

  gfx::Size Size() {
    const int width = Number(1, 256);
    const int height = Number(1, 256);
    return gfx::Size(width, height);
  }

  SkColor4f Color() {
    const float r = Number(0, 255) / 255.f;
    const float g = Number(0, 255) / 255.f;
    const float b = Number(0, 255) / 255.f;
    const float a = Number(0, 255) / 255.f;
    return {r, g, b, a};
  }

  bool ok() const { return ok_; }

 private:
  std::string_view bytes_;
  bool ok_ = true;
};

struct Properties {
  int descendants;
  int effect;
  gfx::Rect clip;
  float opacity;
};

bool ValidRect(const gfx::Rect& rect) {
  return rect.x() >= -kCoordinateLimit && rect.y() >= -kCoordinateLimit &&
         rect.right() <= kCoordinateLimit && rect.bottom() <= kCoordinateLimit;
}

bool ValidTransform(const gfx::Transform& matrix) {
  return std::abs(matrix.rc(0, 0)) <= kCoordinateLimit &&
         std::abs(matrix.rc(0, 1)) <= kCoordinateLimit &&
         std::abs(matrix.rc(1, 0)) <= kCoordinateLimit &&
         std::abs(matrix.rc(1, 1)) <= kCoordinateLimit &&
         std::abs(matrix.rc(0, 3)) <= kCoordinateLimit &&
         std::abs(matrix.rc(1, 3)) <= kCoordinateLimit;
}

viz::SharedQuadState* QuadState(viz::AggregatedRenderPass& pass,
                               const gfx::Transform& transform,
                               const Properties& properties,
                               const gfx::Rect& bounds) {
  auto* state = pass.CreateAndAppendSharedQuadState();
  state->SetAll(transform, bounds, bounds, gfx::MaskFilterInfo(),
                properties.clip, false, properties.opacity, SkBlendMode::kSrcOver,
                0, 0, false);
  return state;
}

void Solid(viz::AggregatedRenderPass& pass, const gfx::Transform& transform,
           const Properties& properties, const gfx::Rect& rect, SkColor4f color) {
  auto* state = QuadState(pass, transform, properties, rect);
  pass.CreateAndAppendDrawQuad<viz::SolidColorDrawQuad>()->SetNew(
      state, rect, rect, color, true);
}

void Picture(viz::AggregatedRenderPass& pass, const gfx::Transform& transform,
             const Properties& properties, const gfx::Rect& tile, SkColor4f color) {
  auto list = base::MakeRefCounted<cc::DisplayItemList>();
  cc::PaintFlags paint;
  paint.setColor(color);
  list->StartPaint();
  list->push<cc::DrawIRectOp>(SkIRect::MakeWH(tile.width(), tile.height()), paint);
  list->EndPaintOfUnpaired(gfx::Rect(tile.size()));
  list->Finalize();
  auto* state = QuadState(pass, transform, properties, tile);
  pass.CreateAndAppendDrawQuad<viz::PictureDrawQuad>()->SetNew(
      state, tile, tile, true, gfx::RectF(tile.size()), false, gfx::Rect(tile.size()), 1.f,
      {}, std::move(list), {});
}

bool ReadPass(Input& input, const gfx::Rect& damage, bool root,
              viz::AggregatedRenderPassList& passes) {
  gfx::Rect viewport(input.Size());
  if (root && viewport.IsEmpty()) {
    return false;
  }
  const size_t count = input.Number(0, 64);
  auto pass = std::make_unique<viz::AggregatedRenderPass>();
  const viz::AggregatedRenderPassId id{passes.size() + 1};
  pass->SetNew(id, viewport, root ? damage : viewport, gfx::Transform());
  pass->has_transparent_background = !root;

  cc::PropertyTrees trees;
  auto& transforms = trees.transform_tree_mutable();
  auto& effects = trees.effect_tree_mutable();
  std::vector<Properties> states{{0, 0, viewport, 1.f}};
  std::vector<viz::AggregatedRenderPassList::value_type> layers;
  int tiles_remaining = kTileLimit;
  for (size_t index = 0; index < count; ++index) {
    const auto parent = states[input.Number(0, index)];
    const int tx = input.Coordinate();
    const int ty = input.Coordinate();
    const int sx = input.Number(1, 4);
    const int sy = input.Number(1, 4);
    const int turns = input.Number(0, 3);
    const int scroll_x = input.Coordinate();
    const int scroll_y = input.Coordinate();
    const bool clipped = input.Number(0, 1);
    const gfx::Rect local_clip = clipped ? input.Rect() : gfx::Rect();
    const float opacity = input.Number(0, 255) / 255.f;

    constexpr std::array<int, 4> cos{1, 0, -1, 0};
    constexpr std::array<int, 4> sin{0, 1, 0, -1};
    cc::TransformNode local;
    local.local = gfx::Transform::Affine(cos[turns] * sx, sin[turns] * sx,
                                         -sin[turns] * sy, cos[turns] * sy, tx, ty);
    const int transform_id = transforms.Insert(local, parent.descendants);
    transforms.UpdateTransforms(transform_id);

    cc::TransformNode scroll;
    scroll.scrolls = true;
    scroll.SetScrollOffset(gfx::PointF(scroll_x, scroll_y), cc::DamageReason::kUntracked);
    const int scroll_id = transforms.Insert(scroll, transform_id);
    transforms.UpdateTransforms(scroll_id);
    const auto& device = transforms.ToScreen(transform_id);
    if (!ValidTransform(device) || !ValidTransform(transforms.ToScreen(scroll_id))) {
      return false;
    }

    cc::EffectNode effect;
    effect.opacity = opacity;
    effect.transform_id = transform_id;
    const int effect_id = effects.Insert(effect, parent.effect);
    effects.UpdateEffects(effect_id);
    auto clip = parent.clip;
    if (clipped) {
      const auto mapped = device.MapRect(local_clip);
      if (!ValidRect(mapped)) {
        return false;
      }
      clip.Intersect(mapped);
    }
    const Properties state{scroll_id, effect_id, clip, effects.Node(effect_id).screen_space_opacity};
    states.push_back(state);
    auto layer = std::make_unique<viz::AggregatedRenderPass>();
    const auto kind = input.Word();
    if (kind == "solid") {
      const auto rect = input.Rect();
      const auto color = input.Color();
      if (!ValidRect(device.MapRect(rect))) {
        return false;
      }
      if (!rect.IsEmpty() && !clip.IsEmpty()) {
        Solid(*layer, device, state, rect, color);
      }
    } else if (kind == "picture") {
      const auto rect = input.Rect();
      const int side = input.Number(1, 255);
      const std::array colors{input.Color(), input.Color()};
      tiles_remaining -= ((rect.width() + side - 1) / side) * ((rect.height() + side - 1) / side);
      if (rect.IsEmpty() || rect.width() > 256 || rect.height() > 256 ||
          tiles_remaining < 0 ||
          colors[0].fA != 1.f || colors[1].fA != 1.f ||
          !ValidRect(device.MapRect(rect))) {
        return false;
      }
      for (int y = rect.y(); !clip.IsEmpty() && y < rect.bottom(); y += side) {
        for (int x = rect.x(); x < rect.right(); x += side) {
          const gfx::Rect tile(x, y, std::min(side, rect.right() - x),
                              std::min(side, rect.bottom() - y));
          if (!device.MapRect(tile).Intersects(clip)) {
            continue;
          }
          const int parity = ((x - rect.x()) / side + (y - rect.y()) / side) % 2;
          Picture(*layer, device, state, tile, colors[parity]);
        }
      }
    } else if (kind == "pass") {
      const int child = input.Number(0, passes.size());
      const int x = input.Coordinate();
      const int y = input.Coordinate();
      const auto filter = input.Word();
      if (static_cast<size_t>(child) >= passes.size() || !device.IsIdentityOrTranslation() ||
          (filter != "none" && filter != "black")) {
        return false;
      }
      const gfx::Rect rect(gfx::Point(x, y), passes[child]->output_rect.size());
      if (!ValidRect(rect) || !ValidRect(device.MapRect(rect))) {
        return false;
      }
      if (!clip.IsEmpty()) {
        auto* shared = QuadState(*layer, device, state, rect);
        auto* quad = layer->CreateAndAppendDrawQuad<viz::AggregatedRenderPassDrawQuad>();
        quad->SetNew(shared, rect, rect, passes[child]->id, viz::kInvalidResourceId, {}, {}, true);
        if (filter == "black") {
          cc::FilterOperations filters;
          filters.Append(cc::FilterOperation::CreateBrightnessFilter(0.f));
          quad->SetFilters(std::move(filters), {}, std::nullopt, gfx::Vector2dF(1, 1), {}, 1.f);
        }
      }
    } else if (kind != "empty") {
      return false;
    }
    layers.push_back(std::move(layer));
  }

  for (auto it = layers.rbegin(); it != layers.rend(); ++it) {
    for (const auto* quad : (*it)->quad_list) {
      pass->CreateAndAppendSharedQuadState()->SetAll(*quad->shared_quad_state);
      if (quad->material == viz::DrawQuad::Material::kAggregatedRenderPass) {
        pass->CopyFromAndAppendRenderPassDrawQuad(
            viz::AggregatedRenderPassDrawQuad::MaterialCast(quad));
      } else {
        pass->CopyFromAndAppendDrawQuad(quad);
      }
    }
  }
  if (root) {
    Solid(*pass, gfx::Transform(), states.front(), viewport, SkColors::kBlack);
  }
  passes.push_back(std::move(pass));
  return input.ok();
}

std::string Render(std::string_view request) {
  if (std::ranges::any_of(request, [](unsigned char c) { return c > 127; })) {
    return {0};
  }
  Input input(request);
  const auto size = input.Size();
  const int count = input.Number(1, 4);
  viz::RendererSettings settings;
  settings.allow_antialiasing = false;
  settings.partial_swap_enabled = true;
  viz::DebugRendererSettings debug;
  auto device = std::make_unique<viz::SoftwareOutputDevice>();
  auto* pixels = device.get();
  viz::SoftwareOutputSurface surface(std::move(device));
  viz::DisplayResourceProviderSoftware resources(nullptr, nullptr);
  viz::SoftwareRenderer renderer(&settings, &debug, &surface, &resources, nullptr);
  renderer.Initialize();
  renderer.SetVisible(true);

  std::string output(1, '\1');
  for (int frame = 0; frame < count; ++frame) {
    auto damage = input.Rect();
    if (frame == 0) {
      damage = gfx::Rect(size);
    } else {
      damage.Intersect(gfx::Rect(size));
    }
    const int pass_count = input.Number(1, 8);
    viz::AggregatedRenderPassList passes;
    for (int index = 0; index < pass_count; ++index) {
      if (!ReadPass(input, damage, index == pass_count - 1, passes)) {
        return {0};
      }
    }
    if (passes.back()->output_rect.size() != size) {
      return {0};
    }
    renderer.DrawFrame(&passes, 1.0f, size, gfx::DisplayColorSpaces(), {}, {});
    const auto bitmap = pixels->ReadbackForTesting();
    for (int y = 0; y < size.height(); ++y) {
      for (int x = 0; x < size.width(); ++x) {
        const uint32_t pixel = *bitmap.getAddr32(x, y);
        for (int shift : {16, 8, 0}) {
          output.push_back(static_cast<char>(pixel >> shift));
        }
        output.push_back(static_cast<char>(255));
      }
    }
  }
  if (!input.ok() || !input.Word().empty()) {
    return {0};
  }
  return output;
}

}  // namespace

int main(int argc, char** argv) {
  base::CommandLine::Init(argc, argv);
  base::AtExitManager at_exit;
  base::SingleThreadTaskExecutor executor;
  std::array<unsigned char, 4> header{};
  if (fread(header.data(), 1, 4, stdin) != 4 ||
      std::string_view(reinterpret_cast<const char*>(header.data()), 4) != "MGB1") {
    return 1;
  }
  if (fwrite(header.data(), 1, 4, stdout) != 4 || fflush(stdout) != 0) {
    return 1;
  }
  for (;;) {
    const auto n = fread(header.data(), 1, 4, stdin);
    if (n == 0 && feof(stdin)) {
      return 0;
    }
    const auto length = (uint32_t{header[0]} << 24) | (uint32_t{header[1]} << 16) |
                        (uint32_t{header[2]} << 8) | header[3];
    if (n != 4 || length > kPayloadLimit) {
      return 1;
    }
    std::string request(length, '\0');
    if (fread(request.data(), 1, length, stdin) != length) {
      return 1;
    }
    const auto response = Render(request);
    const auto size = response.size();
    header = {static_cast<unsigned char>(size >> 24), static_cast<unsigned char>(size >> 16),
              static_cast<unsigned char>(size >> 8), static_cast<unsigned char>(size)};
    if (fwrite(header.data(), 1, 4, stdout) != 4 ||
        fwrite(response.data(), 1, size, stdout) != size || fflush(stdout) != 0) {
      return 1;
    }
  }
}
