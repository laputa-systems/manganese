#include "base/check.h"
#include "base/files/file.h"
#include "base/run_loop.h"
#include <sys/mman.h>
namespace blink { class WebLocalFrame; namespace scheduler { class WebAgentGroupScheduler; } }
using HostObserver = int (*)(void*, uint32_t, const char*, size_t);
extern "C" int manganese_blink_run(int, int, bool, void*, int (*)(void*, void*));
#include "third_party/blink/renderer/core/svg/graphics/svg_image.h"
#include "third_party/blink/renderer/platform/wtf/shared_buffer.h"
#include "third_party/skia/include/core/SkImage.h"
#include <arpa/inet.h>

extern "C" int manganese_blink_lifecycle(void*, uint32_t, const char*, size_t) { return -1; }
extern "C" int manganese_blink_host_observe(void*, uint32_t, const char*, size_t) { return -1; }
extern "C" int manganese_blink_script_probe(blink::WebLocalFrame*,
    blink::scheduler::WebAgentGroupScheduler*, HostObserver, void*) { return -1; }

namespace {
constexpr unsigned char icu_data[] = {
#embed "icudtl.dat"
};
constexpr unsigned char snapshot_data[] = {
#embed "snapshot_blob.bin"
};

int Resource(base::span<const uint8_t> bytes) {
  base::File file(memfd_create("svg", MFD_CLOEXEC));
  CHECK(file.WriteAtCurrentPosAndCheck(bytes));
  return file.TakePlatformFile();
}

std::vector<uint8_t> Render(const std::string& xml) {
  auto image = blink::SVGImage::Create(nullptr);
  image->SetData(blink::SharedBuffer::Create(base::span(xml)), true);
  const auto size = image->Size();
  if (size.IsEmpty() || size.width() > 2048 || size.height() > 2048)
    return {0};
  auto paint = image->PaintImageForCurrentFrame();
  if (!paint) return {0};
  auto bitmap = paint.GetSwSkImage();
  if (!bitmap) return {0};
  std::vector<uint8_t> result(1 + size.width() * size.height() * 4);
  auto info = SkImageInfo::Make(size.width(), size.height(), kRGBA_8888_SkColorType,
                                kPremul_SkAlphaType);
  CHECK(bitmap->readPixels(info, &result[1], info.minRowBytes(), 0, 0, SkImage::kDisallow_CachingHint));
  result[0] = 1;
  return result;
}

int Serve(void*, void*) {
  uint32_t length;
  if (fread(&length, 4, 1, stdin) != 1 || memcmp(&length, "MGB1", 4)) return 1;
  fwrite(&length, 4, 1, stdout);
  fflush(stdout);
  while (fread(&length, 4, 1, stdin) == 1) {
    if (ntohl(length) > 131072) return 1;
    std::string xml(ntohl(length), 0);
    if (fread(xml.data(), 1, xml.size(), stdin) != xml.size()) return 1;
    auto result = Render(xml);
    length = htonl(static_cast<uint32_t>(result.size()));
    fwrite(&length, 4, 1, stdout);
    fwrite(result.data(), 1, result.size(), stdout);
    fflush(stdout);
    base::RunLoop().RunUntilIdle();
  }
  return ferror(stdin) || ferror(stdout);
}
}

int main() {
  _Exit(manganese_blink_run(Resource(icu_data), Resource(snapshot_data), false, nullptr, Serve));
}
