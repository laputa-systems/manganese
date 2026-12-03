from pathlib import Path

source = Path('/work/src/cc/paint')
out = Path('/tmp/raster-instrument')
out.mkdir(exist_ok=True)
def replace_once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f'expected one anchor: {old!r}, got {text.count(old)}')
    return text.replace(old, new, 1)

display = (source / 'display_item_list.cc').read_text()
display = replace_once(display, '#include <limits>', '#include <array>\n#include <limits>')
display = replace_once(display, '#include "base/trace_event/trace_event.h"', '#include "base/base64.h"\n#include "base/trace_event/trace_event.h"')
display = replace_once(display, '#include "cc/paint/paint_op_buffer_iterator.h"', '#include "cc/paint/paint_op_buffer_iterator.h"\n#include "cc/paint/paint_op_buffer_serializer.h"')
display = replace_once(display, 'namespace cc {\n\nnamespace {', '''namespace cc {
thread_local bool manganese_diagnostic_serialization = false;

namespace {
size_t ManganeseSerialize(void* data, const PaintOp& op,
                          const PaintOp::SerializeOptions& options,
                          const PaintFlags* flags, const SkM44& current,
                          const SkM44& original) {
  alignas(16) std::array<uint8_t, 4096> memory{};
  size_t size = op.Serialize(base::span<uint8_t>(memory), options, flags, current, original);
  if (!size) return 0;
  auto* bytes = static_cast<std::vector<uint8_t>*>(data);
  bytes->insert(bytes->end(), memory.begin(), memory.begin() + size);
  return size;
}
''')
display = replace_once(display, '  paint_op_buffer_.Playback(canvas, params, /*local_ctm=*/true, &offsets);', '''  bool manganese_trace = false;
  TRACE_EVENT_CATEGORY_GROUP_ENABLED(TRACE_DISABLED_BY_DEFAULT("cc.debug.display_items"), &manganese_trace);
  if (manganese_trace && bounds() == gfx::Rect(0, 0, 16, 16) &&
      paint_op_buffer_.size() == 8 && !paint_op_buffer_.has_draw_text_ops() &&
      !paint_op_buffer_.has_discardable_images()) {
    std::vector<uint8_t> bytes;
    PaintOp::SerializeOptions options;
    PaintOpBufferSerializer serializer(ManganeseSerialize, &bytes, options);
    manganese_diagnostic_serialization = true;
    serializer.Serialize(paint_op_buffer_);
    manganese_diagnostic_serialization = false;
    if (serializer.valid()) {
      TRACE_EVENT_INSTANT(TRACE_DISABLED_BY_DEFAULT("cc.debug.display_items"),
                          "manganese::DisplayItemList:serialized", "bytes", base::Base64Encode(bytes));
    } else {
      TRACE_EVENT_INSTANT(TRACE_DISABLED_BY_DEFAULT("cc.debug.display_items"),
                          "manganese::DisplayItemList:serialize_failed");
    }
  }
  paint_op_buffer_.Playback(canvas, params, /*local_ctm=*/true, &offsets);''')
(out / 'display_item_list.cc').write_text(display)

paint = (source / 'paint_op.cc').read_text()
paint = replace_once(paint, '#include "base/types/optional_util.h"', '#include "base/types/optional_util.h"\n#include "base/trace_event/trace_event.h"')
paint = replace_once(paint, 'namespace cc {\nnamespace {', 'namespace cc {\nextern thread_local bool manganese_diagnostic_serialization;\nnamespace {')
paint = replace_once(paint, '  // Need at least enough room for the header.\n  if (memory.size() < PaintOpWriter::kHeaderBytes)', '''  if (!manganese_diagnostic_serialization) {
    TRACE_EVENT_INSTANT(TRACE_DISABLED_BY_DEFAULT("cc.debug.display_items"),
                        "manganese::PaintOp:normal_serialization", "type", static_cast<int>(type));
  }
  // Need at least enough room for the header.
  if (memory.size() < PaintOpWriter::kHeaderBytes)''')
(out / 'paint_op.cc').write_text(paint)
