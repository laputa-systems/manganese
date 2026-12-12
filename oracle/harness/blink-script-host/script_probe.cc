#include <cstddef>
#include <cstdint>
#include <string>

#include <v8.h>
#include "third_party/blink/public/platform/scheduler/web_agent_group_scheduler.h"
#include "third_party/blink/public/platform/web_string.h"
#include "third_party/blink/public/web/web_document.h"
#include "third_party/blink/public/web/web_element.h"
#include "third_party/blink/public/web/web_local_frame.h"
#include "third_party/blink/public/web/web_script_source.h"

using HostObserver = int (*)(void*, uint32_t, const char*, size_t);

extern "C" int manganese_blink_script_probe(
    blink::WebLocalFrame* frame,
    blink::scheduler::WebAgentGroupScheduler* agent,
    HostObserver observe,
    void* state) {
  if (!frame || !agent || !observe || !state) return 1;
  v8::Isolate* isolate = agent->Isolate();
  if (!isolate) return 2;
  v8::Isolate::Scope isolate_scope(isolate);
  v8::HandleScope handles(isolate);
  v8::TryCatch caught(isolate);
  auto source = blink::WebString::FromUtf8(R"JS(
    (() => {
      const node = document.getElementById('proof');
      if (!node || node.textContent !== 'Blink document') throw new Error('missing DOM');
      if (Intl.DateTimeFormat().resolvedOptions().timeZone !== 'UTC' ||
          new Date(0).getTimezoneOffset() !== 0) throw new Error('unexpected renderer timezone');
      globalThis.__manganeseRecords = [];
      new MutationObserver(() => __manganeseRecords.push(node.textContent))
          .observe(node, {childList: true, subtree: true, characterData: true});
      node.textContent = 'JS mutation λ';
      return node.textContent;
    })()
  )JS");
  v8::Local<v8::Value> result = frame->ExecuteScriptAndReturnValue(blink::WebScriptSource(source));
  if (result.IsEmpty() || caught.HasCaught()) return 3;
  v8::Local<v8::Context> context = frame->MainWorldScriptContext();
  if (context.IsEmpty()) return 4;
  v8::Context::Scope context_scope(context);
  v8::String::Utf8Value immediate(isolate, result);
  if (!*immediate || observe(state, 1, *immediate, static_cast<size_t>(immediate.length())) != 0) return 5;
  v8::MicrotaskQueue* queue = context->GetMicrotaskQueue();
  if (queue) queue->PerformCheckpoint(isolate);
  else v8::MicrotasksScope::PerformCheckpoint(isolate);
  if (caught.HasCaught()) return 7;
  {
    v8::TryCatch expected_error(isolate);
    auto throwing = v8::String::NewFromUtf8Literal(isolate, "throw new Error('mutation check')");
    v8::Local<v8::Script> script;
    if (!v8::Script::Compile(context, throwing).ToLocal(&script) ||
        !script->Run(context).IsEmpty() || !expected_error.HasCaught()) return 11;
    v8::String::Utf8Value message(isolate, expected_error.Exception());
    if (!*message || std::string(*message, message.length()) != "Error: mutation check") return 12;
  }
  auto observed = blink::WebString::FromUtf8("JSON.stringify(globalThis.__manganeseRecords)");
  result = frame->ExecuteScriptAndReturnValue(blink::WebScriptSource(observed));
  if (result.IsEmpty() || caught.HasCaught()) return 8;
  v8::String::Utf8Value records(isolate, result);
  if (!*records || observe(state, 2, *records, static_cast<size_t>(records.length())) != 0) return 9;
  auto element = frame->GetDocument().GetElementById(blink::WebString::FromUtf8("proof"));
  if (element.IsNull() || element.TextContent().Utf8() != "JS mutation λ") return 10;
  return 0;
}
