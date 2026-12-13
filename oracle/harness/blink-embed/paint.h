#include "cc/paint/paint_op.h"
#include "cc/paint/paint_op_buffer_iterator.h"
#include "third_party/blink/renderer/core/frame/local_frame_view.h"
#include "third_party/skia/include/core/SkStream.h"
#include "third_party/skia/include/core/SkTypeface.h"
#include "third_party/skia/src/core/SkTextBlobPriv.h"

namespace {
struct Paint {
  uint32_t kind;
  uint32_t color;
  float x, y, right, bottom;
};
using Emit = bool (*)(void*, Paint, const void*, size_t);

class RecordWriter {
 public:
  RecordWriter(void* state, Emit emit) : state_(state), emit_(emit) {}
  bool Write(const cc::PaintRecord& record, unsigned depth = 0) {
    if (depth > 64) return false;
    using enum cc::PaintOpType;
    for (const auto& op : record) {
      switch (op.GetType()) {
        case kSave:
          if (!Send({1, 0, 0, 0, 0, 0})) return false;
          break;
        case kSaveLayerAlpha:
          if (!Send({2, 0, static_cast<const cc::SaveLayerAlphaOp&>(op).alpha, 0, 0, 0})) return false;
          break;
        case kRestore:
          if (!Send({3, 0, 0, 0, 0, 0})) return false;
          break;
        case kTranslate: {
          const auto& move = static_cast<const cc::TranslateOp&>(op);
          if (!Send({4, 0, move.dx, move.dy, 0, 0})) return false;
          break;
        }
        case kConcat: {
          const auto& m = static_cast<const cc::ConcatOp&>(op).matrix;
          if (m != SkM44::Translate(m.rc(0, 3), m.rc(1, 3), 0) ||
              !Send({4, 0, m.rc(0, 3), m.rc(1, 3), 0, 0})) return false;
          break;
        }
        case kClipRect: {
          const auto& clip = static_cast<const cc::ClipRectOp&>(op);
          if (clip.op != SkClipOp::kIntersect || !Rect(5, 0, clip.rect)) return false;
          break;
        }
        case kDrawRect: {
          const auto& draw = static_cast<const cc::DrawRectOp&>(op);
          if (!Fill(draw.flags, draw.rect)) return false;
          break;
        }
        case kDrawIRect: {
          const auto& draw = static_cast<const cc::DrawIRectOp&>(op);
          if (!Fill(draw.flags, SkRect::Make(draw.rect))) return false;
          break;
        }
        case kDrawRecord:
          if (!Send({1, 0, 0, 0, 0, 0}) ||
              !Write(static_cast<const cc::DrawRecordOp&>(op).record, depth + 1) ||
              !Send({3, 0, 0, 0, 0, 0})) return false;
          break;
        case kDrawTextBlob:
          if (!Text(static_cast<const cc::DrawTextBlobOp&>(op))) return false;
          break;
        case kDrawImageRect: {
          const auto& draw = static_cast<const cc::DrawImageRectOp&>(op);
          if (draw.src != SkRect::MakeIWH(draw.image.width(), draw.image.height()) ||
              !Simple(draw.flags) || draw.flags.getAlphaf() != 1) return false;
          auto image = draw.image.GetSwSkImage();
          auto bytes = image ? image->refEncodedData() : nullptr;
          if (!bytes || !Rect(9, 0, draw.dst, bytes->data(), bytes->size())) return false;
          break;
        }
        case kNoop: break;
        default:
          std::fprintf(stderr, "unsupported paint: %s\n", cc::PaintOpTypeToString(op.GetType()).c_str());
          return false;
      }
    }
    return true;
  }

 private:
  bool Simple(const cc::PaintFlags& flags) {
    return !flags.getShader() && !flags.getLooper() && !flags.getImageFilter() &&
        !flags.getColorFilter() && !flags.getPathEffect() &&
        flags.getStyle() == cc::PaintFlags::kFill_Style &&
        (flags.getBlendMode() == SkBlendMode::kSrcOver ||
         (flags.getBlendMode() == SkBlendMode::kSrc && flags.getAlphaf() == 1));
  }
  bool Fill(const cc::PaintFlags& flags, SkRect rect) {
    if (flags.getBlendMode() == SkBlendMode::kClear) return Rect(10, 0, rect);
    return Simple(flags) && Rect(6, flags.getColor(), rect);
  }
  bool Text(const cc::DrawTextBlobOp& draw) {
    if (!Simple(draw.flags) || !draw.blob) return false;
    for (SkTextBlobRunIterator it(draw.blob.get()); !it.done(); it.next()) {
      const auto& font = it.font();
      if (font.getScaleX() != 1 || font.getSkewX() != 0 || font.isEmbolden()) return false;
      int index = 0;
      auto stream = font.getTypeface()->openStream(&index);
      if (!stream || index || stream->getLength() > 16*1024*1024) return false;
      std::vector<uint8_t> bytes(stream->getLength());
      if (stream->read(bytes.data(), bytes.size()) != bytes.size() ||
          !emit_(state_, {7, draw.flags.getColor(), font.getSize(),
              static_cast<float>(font.getHinting()), static_cast<float>(font.getEdging()),
              font.isSubpixel() ? 1.f : 0.f}, bytes.data(), bytes.size())) return false;
      const bool horizontal = it.positioning() == SkTextBlobRunIterator::kHorizontal_Positioning;
      if (!horizontal && it.positioning() != SkTextBlobRunIterator::kFull_Positioning) return false;
      const auto ids = UNSAFE_BUFFERS(base::span(it.glyphs(), it.glyphCount()));
      const auto positions = UNSAFE_BUFFERS(base::span(it.pos(), ids.size() * it.scalarsPerGlyph()));
      for (size_t i = 0; i < ids.size(); ++i) {
        float x = horizontal ? positions[i] : positions[2*i];
        float y = horizontal ? it.offset().y() : positions[2*i+1];
        if (!Send({8, ids[i], draw.x + x, draw.y + y, 0, 0})) return false;
      }
    }
    return true;
  }
  bool Rect(uint32_t kind, uint32_t color, SkRect r, const void* data = nullptr, size_t size = 0) {
    return emit_(state_, {kind, color, r.left(), r.top(), r.right(), r.bottom()}, data, size);
  }
  bool Send(Paint op) { return emit_(state_, op, nullptr, 0); }
  void* state_;
  Emit emit_;
};
}
