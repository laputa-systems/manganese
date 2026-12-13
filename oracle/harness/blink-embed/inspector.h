#include "mojo/public/cpp/bindings/associated_receiver.h"
#include "mojo/public/cpp/bindings/associated_remote.h"
#include "mojo/public/cpp/bindings/remote.h"
#include "third_party/blink/renderer/core/frame/local_frame.h"
#include "third_party/blink/renderer/core/frame/web_local_frame_impl.h"
#include "third_party/blink/renderer/core/inspector/devtools_agent.h"
#include "third_party/blink/renderer/core/inspector/devtools_session.h"
#include "third_party/blink/renderer/core/inspector/inspected_frames.h"
#include "third_party/blink/renderer/core/inspector/inspector_dom_agent.h"
#include "third_party/blink/renderer/core/inspector/inspector_task_runner.h"
#include "third_party/blink/renderer/core/inspector/main_thread_debugger.h"
#include "third_party/blink/renderer/platform/heap/persistent.h"
#include "third_party/inspector_protocol/crdtp/json.h"

namespace {
namespace protocol = blink::mojom::blink;

using InspectorNotify = bool (*)(void*, uint32_t, const uint8_t*, size_t);

struct InspectorOutput {
  void* state = nullptr;
  InspectorNotify notify = nullptr;
  bool failed = false;
};

// WebDevToolsAgentImpl also installs Overlay, which requires a composited widget.
class DocumentClient final : public blink::GarbageCollected<DocumentClient>,
                             public blink::DevToolsAgent::Client {
 public:
  DocumentClient(blink::InspectedFrames* frames, v8::Isolate* isolate)
      : frames_(frames), isolate_(isolate) {}

  void Trace(blink::Visitor* visitor) const override { visitor->Trace(frames_); }
  void AttachSession(blink::DevToolsSession* session, bool) override {
    auto* debugger = blink::MainThreadDebugger::Instance(isolate_);
    session->ConnectToV8(debugger->GetV8Inspector(), debugger->ContextGroupId(frames_->Root()));
    session->CreateAndAppend<blink::InspectorDOMAgent>(isolate_, frames_.Get());
  }
  void DetachSession(blink::DevToolsSession*) override {}
  void InspectElement(const gfx::Point&) override {}
  void DebuggerTaskStarted() override {}
  void DebuggerTaskFinished() override {}

 private:
  blink::Member<blink::InspectedFrames> frames_;
  v8::Isolate* const isolate_;
};

class Inspector final : public protocol::DevToolsSessionHost {
 public:
  Inspector(blink::WebLocalFrame* frame, v8::Isolate* isolate, uint32_t owner,
            InspectorOutput& output) : owner_(owner), output_(output) {
    auto* impl = static_cast<blink::WebLocalFrameImpl*>(frame);
    auto* root = impl->GetFrame();
    auto* frames = blink::MakeGarbageCollected<blink::InspectedFrames>(root);
    auto* client = blink::MakeGarbageCollected<DocumentClient>(frames, isolate);
    backend_ = blink::MakeGarbageCollected<blink::DevToolsAgent>(
        client, frames, root->GetProbeSink(), root->GetInspectorTaskRunner(),
        blink::Platform::Current()->GetIOTaskRunner());
    mojo::PendingAssociatedRemote<protocol::DevToolsAgentHost> host;
    agent_host_ = host.InitWithNewEndpointAndPassReceiver();
    agent_host_.EnableUnassociatedUsage();
    backend_->BindReceiver(std::move(host), agent_.BindNewEndpointAndPassDedicatedReceiver(),
                           impl->GetTaskRunner(blink::TaskType::kInternalInspector));
    auto state = protocol::DevToolsSessionState::New();
    state->browser_originating_session_state = protocol::BrowserOriginatingSessionState::New();
    state->browser_originating_session_state->script_to_evaluate_on_load_once = "";
    state->browser_originating_session_state->paused_in_debugger_message = "";
    agent_->AttachDevToolsSession(receiver_.BindNewEndpointAndPassRemote(),
        session_.BindNewEndpointAndPassReceiver(), io_.BindNewPipeAndPassReceiver(),
        std::move(state), false, true, "", false);
    base::RunLoop().RunUntilIdle();
  }

  ~Inspector() override { backend_->Dispose(); }

  int Send(int id, const char* method, const uint8_t* data, size_t length,
           char* output, size_t capacity) {
    std::vector<uint8_t> cbor;
    if (!crdtp::json::ConvertJSONToCBOR({data, length}, &cbor).ok()) return -1;
    expected_ = id;
    reply_.clear();
    base::RunLoop loop;
    done_ = loop.QuitClosure();
    session_->DispatchProtocolCommand(id, blink::String(method), cbor, "");
    loop.Run();
    done_.Reset();
    if (output_.failed || reply_.empty() || reply_.size() > capacity) return -1;
    std::memcpy(output, reply_.data(), reply_.size());
    return static_cast<int>(reply_.size());
  }

 private:
  void DispatchProtocolResponse(protocol::DevToolsMessagePtr message, int32_t id,
      protocol::RendererOriginatingSessionStatePtr) override {
    if (id != expected_ || !done_) return;
    if (message->data.size() <= 32 * 1024 * 1024)
      reply_.assign(reinterpret_cast<const char*>(message->data.data()), message->data.size());
    done_.Run();
  }
  void DispatchProtocolNotification(protocol::DevToolsMessagePtr message,
      protocol::RendererOriginatingSessionStatePtr) override {
    if (output_.notify && !output_.failed)
      output_.failed = !output_.notify(output_.state, owner_, message->data.data(), message->data.size());
  }

  blink::Persistent<blink::DevToolsAgent> backend_;
  int expected_ = 0;
  base::RepeatingClosure done_;
  std::string reply_;
  const uint32_t owner_;
  InspectorOutput& output_;
  mojo::PendingAssociatedReceiver<protocol::DevToolsAgentHost> agent_host_;
  mojo::AssociatedRemote<protocol::DevToolsAgent> agent_;
  mojo::AssociatedReceiver<protocol::DevToolsSessionHost> receiver_{this};
  mojo::AssociatedRemote<protocol::DevToolsSession> session_;
  mojo::Remote<protocol::DevToolsSession> io_;
};
}
