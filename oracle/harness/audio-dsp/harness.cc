#include <algorithm>
#include <bit>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <span>
#include <string_view>
#include <vector>

#include "base/functional/bind.h"
#include "media/base/audio_sample_types.h"
#include "media/base/sinc_resampler.h"
#include "third_party/blink/renderer/platform/audio/audio_bus.h"
#include "third_party/blink/renderer/platform/audio/fft_frame.h"
#include "third_party/blink/renderer/platform/audio/iir_filter.h"
#include "third_party/blink/renderer/platform/wtf/allocator/partitions.h"

namespace {
constexpr unsigned kMaxRecord = 1 << 20;
constexpr unsigned kMaxFrames = 8192;

class Record {
 public:
  explicit Record(std::span<const uint8_t> bytes) : bytes_(bytes) {}

  template <typename T>
  T Read(unsigned width) {
    if (width > sizeof(T) || width > bytes_.size()) {
      valid_ = false;
      return 0;
    }
    T value = 0;
    for (auto byte : bytes_.first(width))
      value = (value << 8) | byte;
    bytes_ = bytes_.subspan(width);
    return value;
  }

  template <typename T, typename Bits>
  bool Samples(base::span<T> output) {
    for (T& sample : output) {
      sample = std::bit_cast<T>(Read<Bits>(sizeof(T)));
      if (!std::isfinite(sample))
        valid_ = false;
    }
    return valid_;
  }

  bool Complete() const { return valid_ && bytes_.empty(); }

 private:
  std::span<const uint8_t> bytes_;
  bool valid_ = true;
};

void Append(const base::span<const float> from, std::vector<float>& output) {
  output.insert(output.end(), from.begin(), from.end());
}

std::vector<float> Render(std::span<const uint8_t> bytes) {
  Record record(bytes);
  const unsigned op = record.Read<unsigned>(1);
  const unsigned frames = record.Read<unsigned>(2);
  if (frames == 0 || frames > kMaxFrames)
    return {};
  std::vector<float> result(frames);
  if (op < 2) {
    auto input = blink::AudioBus::Create(1, frames);
    auto output = blink::AudioBus::Create(1, frames);
    if (!record.Samples<float, uint32_t>(input->Channel(0)->MutableSpan()))
      return {};
    if (op == 0) {
      float gain;
      if (!record.Samples<float, uint32_t>(base::span_from_ref(gain)) || !record.Complete())
        return {};
      output->CopyWithGainFrom(*input, gain);
    } else {
      std::vector<float> gain(frames);
      if (!record.Samples<float, uint32_t>(gain) || !record.Complete())
        return {};
      output->CopyWithSampleAccurateGainValuesFrom(*input, gain);
    }
    const auto data = output->Channel(0)->Span();
    result.assign(data.begin(), data.end());
  } else if (op == 2) {
    const unsigned sources = record.Read<unsigned>(1);
    const unsigned destinations = record.Read<unsigned>(1);
    const unsigned interpretation = record.Read<unsigned>(1);
    if (sources < 1 || sources > 32 || destinations < 1 || destinations > 32 || interpretation > 1)
      return {};
    auto input = blink::AudioBus::Create(sources, frames);
    auto output = blink::AudioBus::Create(destinations, frames);
    for (unsigned i = 0; i < sources; ++i) {
      if (!record.Samples<float, uint32_t>(input->Channel(i)->MutableSpan()))
        return {};
    }
    if (!record.Complete())
      return {};
    output->CopyFrom(*input, interpretation ? blink::AudioBus::kDiscrete
                                            : blink::AudioBus::kSpeakers);
    result.clear();
    for (unsigned i = 0; i < destinations; ++i)
      Append(output->Channel(i)->Span(), result);
  } else if (op == 3) {
    const unsigned chunk = record.Read<unsigned>(2);
    const unsigned ff_count = record.Read<unsigned>(1);
    const unsigned fb_count = record.Read<unsigned>(1);
    if (chunk < 1 || chunk > frames || ff_count < 1 || ff_count > 20 || fb_count < 1 || fb_count > 20)
      return {};
    blink::AudioDoubleArray ff(ff_count), fb(fb_count);
    std::vector<float> input(frames);
    if (!record.Samples<double, uint64_t>(ff.as_span()) ||
        !record.Samples<double, uint64_t>(fb.as_span()) ||
        !record.Samples<float, uint32_t>(input) || !record.Complete() ||
        fb[0] == 0 || std::ranges::all_of(ff.as_span(), [](double value) { return value == 0; }))
      return {};
    const double leading = fb[0];
    for (double& value : ff.as_span())
      value /= leading;
    for (double& value : fb.as_span())
      value /= leading;
    blink::IIRFilter filter(&ff, &fb);
    for (unsigned pos = 0; pos < frames; pos += chunk) {
      const unsigned count = std::min(chunk, frames - pos);
      filter.Process(base::span(input).subspan(pos, count), base::span(result).subspan(pos, count));
    }
  } else if (op == 4 || op == 5) {
    if (frames < 2)
      return {};
    blink::FFTFrame fft(frames);
    if (op == 4) {
      std::vector<float> input(frames);
      if (!record.Samples<float, uint32_t>(input) || !record.Complete())
        return {};
      fft.DoFFT(input);
      result.clear();
      Append(fft.RealData().as_span(), result);
      Append(fft.ImagData().as_span(), result);
    } else {
      if (!record.Samples<float, uint32_t>(fft.RealData().as_span()) ||
          !record.Samples<float, uint32_t>(fft.ImagData().as_span()) || !record.Complete())
        return {};
      fft.DoInverseFFT(result);
    }
  } else if (op == 6) {
    const unsigned request = record.Read<unsigned>(2);
    const unsigned chunk = record.Read<unsigned>(2);
    const unsigned input_frames = record.Read<unsigned>(2);
    const double ratio = std::bit_cast<double>(record.Read<uint64_t>(8));
    if (request < 48 || chunk < 1 || chunk > frames || input_frames > kMaxFrames ||
        !(ratio >= 1.0 / 384.0 && ratio <= 384.0))
      return {};
    std::vector<float> input(input_frames);
    if (!record.Samples<float, uint32_t>(input) || !record.Complete())
      return {};
    base::span<const float> remaining(input);
    media::SincResampler resampler(ratio, request, base::BindRepeating(
        [](base::span<const float>* source, base::span<float> destination) {
          const size_t count = std::min(source->size(), destination.size());
          destination.first(count).copy_from(source->take_first(count));
          std::ranges::fill(destination.subspan(count), 0);
        }, &remaining));
    for (unsigned pos = 0; pos < frames; pos += chunk)
      resampler.Resample(base::span(result).subspan(pos, std::min(chunk, frames - pos)));
  } else if (op == 7) {
    for (auto& sample : result) {
      const auto signed_sample = std::bit_cast<int16_t>(record.Read<uint16_t>(2));
      sample = media::SignedInt16SampleTypeTraits::ToFloat(signed_sample);
    }
    if (!record.Complete())
      return {};
  } else {
    return {};
  }
  return result;
}

void Encode(uint32_t value, std::span<uint8_t, 4> bytes) {
  for (auto& byte : bytes) {
    byte = value >> 24;
    value <<= 8;
  }
}
}

int main() {
  blink::Partitions::Initialize();
  uint8_t header[4];
  if (fread(header, 1, 4, stdin) != 4 || std::string_view(
          reinterpret_cast<const char*>(header), 4) != "MGB1")
    return 1;
  if (fwrite(header, 1, 4, stdout) != 4 || fflush(stdout) != 0)
    return 1;
  while (size_t received = fread(header, 1, 4, stdin)) {
    const uint64_t length = Record(header).Read<uint32_t>(4);
    if (received != 4 || length > kMaxRecord)
      return 1;
    std::vector<uint8_t> input(length);
    if (fread(input.data(), 1, input.size(), stdin) != input.size())
      return 1;
    const auto samples = Render(input);
    std::vector<uint8_t> output(1 + 4 * samples.size());
    output[0] = !samples.empty();
    for (size_t index = 0; index < samples.size(); ++index)
      Encode(std::bit_cast<uint32_t>(samples[index]),
             std::span<uint8_t, 4>(&output[1 + 4 * index], 4));
    Encode(static_cast<uint32_t>(output.size()), header);
    if (fwrite(header, 1, 4, stdout) != 4 ||
        fwrite(output.data(), 1, output.size(), stdout) != output.size() ||
        fflush(stdout) != 0)
      return 1;
  }
  return ferror(stdin) ? 1 : 0;
}
