#include <array>
#include <cstdint>
#include <cstring>
#include <iostream>
#include <vector>

#include "mojo/core/embedder/embedder.h"
#include "mojo/public/cpp/bindings/lib/array_internal.h"
#include "mojo/public/cpp/bindings/lib/message_fragment.h"
#include "mojo/public/cpp/bindings/lib/message_internal.h"
#include "mojo/public/cpp/bindings/lib/validation_context.h"
#include "mojo/public/cpp/bindings/lib/validation_errors.h"
#include "mojo/public/cpp/bindings/lib/validation_util.h"
#include "mojo/public/cpp/bindings/message.h"
#include "mojo/public/cpp/bindings/message_header_validator.h"
#include "mojo/public/interfaces/bindings/interface_control_messages.mojom-shared-internal.h"
#include "services/viz/public/mojom/compositing/begin_frame_args.mojom-shared-internal.h"
#include "services/viz/public/mojom/compositing/compositor_frame_sink.mojom.h"
#include "services/viz/public/mojom/compositing/compositor_frame_sink.mojom-params-data.h"
#include "services/viz/public/mojom/compositing/compositor_frame_sink.mojom-shared-message-ids.h"

namespace {
using Bytes = std::vector<uint8_t>;
constexpr size_t kMaxRecord = 1 << 20;

template <typename T>
void Append(Bytes& bytes, T value) {
  const auto* start = reinterpret_cast<const uint8_t*>(&value);
  bytes.insert(bytes.end(), start, start + sizeof(value));
}

template <typename T>
T Read(const uint8_t* bytes) {
  T result;
  std::memcpy(&result, bytes, sizeof(result));
  return result;
}

Bytes Inspect(base::span<const uint8_t> wire) {
  if (!mojo::internal::ValidateMessageHeader(wire, nullptr, "mojo box")) {
    return {0};
  }
  mojo::Message message(wire, {});
  Bytes output{1};
  const auto* header = message.header();
  Append(output, header->version);
  Append(output, header->interface_id);
  Append(output, header->name);
  Append(output, header->flags);
  Append(output, header->trace_nonce);
  Append(output, header->version >= 1 ? message.request_id() : uint64_t{0});
  Append(output, header->version >= 3 ? message.header_v3()->creation_timeticks_us : int64_t{0});
  Append(output, message.payload_num_bytes());
  const auto payload = wire.subspan(static_cast<size_t>(message.payload() - message.data()),
                                    message.payload_num_bytes());
  output.insert(output.end(), payload.begin(), payload.end());
  const auto count = message.payload_num_interface_ids();
  Append(output, count);
  for (uint32_t index = 0; index < count; ++index) {
    Append(output, message.payload_interface_ids()[index]);
  }
  return output;
}

Bytes Serialize(base::span<const uint8_t> request) {
  using mojo::internal::Array_Data;
  if (request.size() < 40) {
    return {0};
  }
  const auto payload_size = Read<uint32_t>(request.data() + 32);
  const auto count = Read<uint32_t>(request.data() + 36);
  if (payload_size == 0 || payload_size % 8 ||
      uint64_t{40} + payload_size + uint64_t{count} * 4 != request.size()) {
    return {0};
  }
  const auto flags = Read<uint32_t>(request.data() + 8);
  if ((flags & 3) == 3) {
    return {0};
  }
  auto ids = request.subspan(40 + payload_size);
  for (uint32_t index = 0; index < count; ++index) {
    const auto id = Read<uint32_t>(ids.data() + index * 4);
    if (id == 0 || id == UINT32_MAX) {
      return {0};
    }
  }
  mojo::Message message(Read<uint32_t>(request.data() + 4), flags, payload_size, count, nullptr);
  message.set_interface_id(Read<uint32_t>(request.data()));
  message.set_trace_nonce(Read<uint32_t>(request.data() + 12));
  message.set_request_id(Read<uint64_t>(request.data() + 16));
  message.header_v3()->creation_timeticks_us = Read<int64_t>(request.data() + 24);
  const auto payload_index = message.payload_buffer()->Allocate(payload_size);
  std::memcpy(message.payload_buffer()->Get<unsigned char>(payload_index),
              request.data() + 40, payload_size);
  if (count) {
    mojo::internal::MessageFragment<Array_Data<uint32_t>> array(message);
    array.AllocateArrayData(count);
    std::memcpy(array->storage(), ids.data(), ids.size());
    message.header_v2()->payload_interface_ids.Set(array.data());
  }
  Bytes response{1};
  const auto wire = message.data_as_span();
  response.insert(response.end(), wire.begin(), wire.end());
  return response;
}

Bytes DecodePayload(base::span<const uint8_t> wire) {
  using namespace viz::mojom::internal;
  using viz::mojom::messages::CompositorFrameSink;
  using viz::mojom::messages::CompositorFrameSinkClient;
  namespace control = mojo::interface_control::internal;
  namespace bindings = mojo::internal;
  if (!bindings::ValidateMessageHeader(wire, nullptr, "mojo box payload")) {
    return {0};
  }
  mojo::Message message(wire, {});
  if (!message.payload_num_bytes()) {
    return {0};
  }
  const auto* data = message.payload();
  bindings::ValidationContext context(data, message.payload_num_bytes(), 0,
                                      message.payload_num_interface_ids());
  if (message.name() == UINT32_MAX) {
    if (bindings::ValidateMessageIsRequestExpectingResponse(&message, &context) &&
        control::RunMessageParams_Data::Validate(data, &context)) {
      const auto* params = reinterpret_cast<const control::RunMessageParams_Data*>(data);
      return {1, static_cast<uint8_t>(params->input.tag)};
    }
    if (bindings::ValidateMessageIsResponse(&message, &context) &&
        control::RunResponseMessageParams_Data::Validate(data, &context)) {
      const auto* params = reinterpret_cast<const control::RunResponseMessageParams_Data*>(data);
      if (params->output.is_null()) {
        return {1, 3};
      }
      Bytes output{1, 2};
      Append(output, params->output.data.f_query_version_result.Get()->version);
      return output;
    }
    return {0};
  }
  if (!bindings::ValidateMessageIsRequestWithoutResponse(&message, &context)) {
    return {0};
  }
  if (message.name() == static_cast<uint32_t>(CompositorFrameSinkClient::kOnBeginFramePausedChanged) &&
      CompositorFrameSinkClient_OnBeginFramePausedChanged_Params_Data::Validate(data, &context)) {
    const auto* params = reinterpret_cast<const CompositorFrameSinkClient_OnBeginFramePausedChanged_Params_Data*>(data);
    return {1, 8, params->paused};
  }
  switch (static_cast<CompositorFrameSink>(message.name())) {
    case CompositorFrameSink::kSetParams:
      if (CompositorFrameSink_SetParams_Params_Data::Validate(data, &context)) {
        const auto* params = reinterpret_cast<const CompositorFrameSink_SetParams_Params_Data*>(data)->params.Get();
        return {1, 4, params->wants_animate_only_begin_frames, params->auto_needs_begin_frame,
                params->no_compositor_frame_acks};
      }
      break;
    case CompositorFrameSink::kSetNeedsBeginFrame:
      if (CompositorFrameSink_SetNeedsBeginFrame_Params_Data::Validate(data, &context)) {
        const auto* params = reinterpret_cast<const CompositorFrameSink_SetNeedsBeginFrame_Params_Data*>(data);
        return {1, 5, params->needs_begin_frame};
      }
      break;
    case CompositorFrameSink::kDidNotProduceFrame:
      if (CompositorFrameSink_DidNotProduceFrame_Params_Data::Validate(data, &context)) {
        const auto* ack = reinterpret_cast<const CompositorFrameSink_DidNotProduceFrame_Params_Data*>(data)->ack.Get();
        Bytes output{1, 6};
        Append(output, ack->source_id);
        Append(output, ack->sequence_number);
        Append(output, ack->trace_id);
        Append(output, static_cast<uint8_t>(ack->has_damage));
        return output;
      }
      break;
    case CompositorFrameSink::kNotifyNewLocalSurfaceIdExpectedWhilePaused:
      if (CompositorFrameSink_NotifyNewLocalSurfaceIdExpectedWhilePaused_Params_Data::Validate(data, &context)) {
        return {1, 7};
      }
      break;
    default:
      break;
  }
  return {0};
}

Bytes ValidateClaims(base::span<const uint8_t> request) {
  namespace bindings = mojo::internal;
  if (request.size() < 8 || (request.size() - 8) % 5 != 0) {
    return {0};
  }
  bindings::ValidationContext context(nullptr, 0, Read<uint32_t>(request.data()),
                                      Read<uint32_t>(request.data() + 4));
  for (size_t offset = 8; offset < request.size(); offset += 5) {
    const auto index = Read<uint32_t>(request.data() + offset + 1);
    switch (request[offset]) {
      case 0:
      case 2: {
        bindings::Handle_Data handle(index);
        if ((request[offset] == 0 && !bindings::ValidateHandleOrInterfaceNonNullable(handle, 0, &context)) ||
            !bindings::ValidateHandleOrInterface(handle, &context)) {
          return {0};
        }
        break;
      }
      case 1:
      case 3: {
        bindings::AssociatedEndpointHandle_Data handle(index);
        if ((request[offset] == 1 && !bindings::ValidateHandleOrInterfaceNonNullable(handle, 0, &context)) ||
            !bindings::ValidateHandleOrInterface(handle, &context)) {
          return {0};
        }
        break;
      }
      default:
        return {0};
    }
  }
  return {1};
}

Bytes Run(const Bytes& request) {
  if (request.empty()) {
    return {0};
  }
  const auto body = base::span(request).subspan<1>();
  switch (request[0]) {
    case 0:
    case 2: {
      const Bytes aligned(body.begin(), body.end());
      return request[0] == 0 ? Inspect(aligned) : DecodePayload(aligned);
    }
    case 1:
      return Serialize(body);
    case 3:
      return ValidateClaims(body);
    default:
      return {0};
  }
}

uint32_t ReadLength(const std::array<char, 4>& bytes) {
  uint32_t length = 0;
  for (char byte : bytes) {
    length = (length << 8) | static_cast<uint8_t>(byte);
  }
  return length;
}
}

int main() {
  mojo::core::Init();
  mojo::internal::SetIsValidationErrorLoggingSuppressedForTesting(true);
  std::ios::sync_with_stdio(false);
  std::cin.tie(nullptr);
  std::array<char, 4> frame{};
  if (!std::cin.read(frame.data(), frame.size()) ||
      frame != std::array<char, 4>{'M', 'G', 'B', '1'}) {
    return 1;
  }
  std::cout.write(frame.data(), frame.size()).flush();
  while (std::cin.read(frame.data(), 1)) {
    if (!std::cin.read(frame.data() + 1, 3) || ReadLength(frame) > kMaxRecord) {
      return 1;
    }
    Bytes request(ReadLength(frame));
    if (!request.empty() &&
        !std::cin.read(reinterpret_cast<char*>(request.data()), request.size())) {
      return 1;
    }
    const auto answer = Run(request);
    for (int index = 0; index < 4; ++index) {
      frame[index] = static_cast<char>(answer.size() >> (24 - index * 8));
    }
    std::cout.write(frame.data(), frame.size());
    std::cout.write(reinterpret_cast<const char*>(answer.data()), answer.size()).flush();
    if (!std::cout) {
      return 1;
    }
  }
  return !std::cin.eof();
}
