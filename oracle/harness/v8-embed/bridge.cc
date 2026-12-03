#include <climits>
#include <cstddef>
#include <cstring>
#include <memory>

#include <libplatform/libplatform.h>
#include <v8.h>

namespace {

struct Runtime {
  std::unique_ptr<v8::Platform> platform;
  std::unique_ptr<v8::ArrayBuffer::Allocator> allocator;
  v8::Isolate* isolate = nullptr;
  v8::Global<v8::Context> context;
};

int copy_value(v8::Isolate* isolate, v8::Local<v8::Value> value,
               char* output, size_t capacity, size_t* length) {
  v8::String::Utf8Value text(isolate, value);
  if (*text == nullptr) return 2;
  *length = static_cast<size_t>(text.length());
  if (*length > capacity) return 3;
  if (*length != 0) std::memcpy(output, *text, *length);
  return 0;
}

}

extern "C" {

void* manganese_v8_create(const char* snapshot) {
#if defined(V8_USE_EXTERNAL_STARTUP_DATA)
  if (!snapshot) return nullptr;
  v8::V8::InitializeExternalStartupDataFromFile(snapshot);
#else
  if (snapshot) return nullptr;
#endif
  auto runtime = std::make_unique<Runtime>();
  runtime->platform = v8::platform::NewDefaultPlatform();
  if (!runtime->platform) return nullptr;
  v8::V8::InitializePlatform(runtime->platform.get());
  if (!v8::V8::Initialize()) {
    v8::V8::DisposePlatform();
    return nullptr;
  }
  runtime->allocator.reset(v8::ArrayBuffer::Allocator::NewDefaultAllocator());
  if (!runtime->allocator) {
    v8::V8::Dispose();
    v8::V8::DisposePlatform();
    return nullptr;
  }
  v8::Isolate::CreateParams params;
  params.array_buffer_allocator = runtime->allocator.get();
  runtime->isolate = v8::Isolate::New(params);
  if (!runtime->isolate) {
    v8::V8::Dispose();
    v8::V8::DisposePlatform();
    return nullptr;
  }
  {
    v8::Isolate::Scope scope(runtime->isolate);
    v8::HandleScope handles(runtime->isolate);
    runtime->isolate->SetMicrotasksPolicy(v8::MicrotasksPolicy::kExplicit);
    v8::Local<v8::Context> context = v8::Context::New(runtime->isolate);
    runtime->context.Reset(runtime->isolate, context);
  }
  return runtime.release();
}

int manganese_v8_eval(void* opaque, const char* source, size_t source_length,
                      char* output, size_t capacity, size_t* length) {
  if (!opaque || !source || !output || !length || source_length > INT_MAX) return 2;
  auto* runtime = static_cast<Runtime*>(opaque);
  v8::Isolate* isolate = runtime->isolate;
  v8::Isolate::Scope scope(isolate);
  v8::HandleScope handles(isolate);
  v8::Local<v8::Context> context = runtime->context.Get(isolate);
  v8::Context::Scope context_scope(context);
  v8::TryCatch caught(isolate);
  v8::Local<v8::String> input;
  if (!v8::String::NewFromUtf8(isolate, source, v8::NewStringType::kNormal,
                               static_cast<int>(source_length)).ToLocal(&input)) return 2;
  v8::Local<v8::Script> script;
  v8::Local<v8::Value> result;
  if (!v8::Script::Compile(context, input).ToLocal(&script) ||
      !script->Run(context).ToLocal(&result)) {
    if (!caught.HasCaught()) return 2;
    int status = copy_value(isolate, caught.Exception(), output, capacity, length);
    return status == 0 ? 1 : status;
  }
  return copy_value(isolate, result, output, capacity, length);
}

int manganese_v8_checkpoint(void* opaque) {
  if (!opaque) return 2;
  auto* runtime = static_cast<Runtime*>(opaque);
  v8::Isolate::Scope scope(runtime->isolate);
  v8::HandleScope handles(runtime->isolate);
  v8::Local<v8::Context> context = runtime->context.Get(runtime->isolate);
  v8::Context::Scope context_scope(context);
  v8::TryCatch caught(runtime->isolate);
  runtime->isolate->PerformMicrotaskCheckpoint();
  return caught.HasCaught() ? 1 : 0;
}

void manganese_v8_destroy(void* opaque) {
  if (!opaque) return;
  std::unique_ptr<Runtime> runtime(static_cast<Runtime*>(opaque));
  runtime->context.Reset();
  runtime->isolate->Dispose();
  v8::V8::Dispose();
  v8::V8::DisposePlatform();
}

}
