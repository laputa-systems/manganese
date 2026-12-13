#include "mojo/public/cpp/bindings/associated_receiver.h"
#include "mojo/public/cpp/bindings/associated_remote.h"
#include "mojo/public/cpp/bindings/remote.h"
#include "third_party/blink/renderer/core/exported/web_dev_tools_agent_impl.h"
#include "third_party/blink/renderer/core/frame/web_local_frame_impl.h"
#include "third_party/inspector_protocol/crdtp/json.h"

namespace {
namespace protocol = blink::mojom::blink;
class Inspector final : public protocol::DevToolsSessionHost {
 public:
  explicit Inspector(blink::WebLocalFrame* frame) {
    auto* impl = static_cast<blink::WebLocalFrameImpl*>(frame);
    mojo::PendingAssociatedRemote<protocol::DevToolsAgentHost> host;
    agent_host_ = host.InitWithNewEndpointAndPassReceiver();
    agent_host_.EnableUnassociatedUsage();
    impl->DevToolsAgentImpl(true)->BindReceiver(std::move(host),
        agent_.BindNewEndpointAndPassDedicatedReceiver());
    auto state = protocol::DevToolsSessionState::New();
    state->browser_originating_session_state = protocol::BrowserOriginatingSessionState::New();
    state->browser_originating_session_state->script_to_evaluate_on_load_once = "";
    state->browser_originating_session_state->paused_in_debugger_message = "";
    agent_->AttachDevToolsSession(receiver_.BindNewEndpointAndPassRemote(),
        session_.BindNewEndpointAndPassReceiver(), io_.BindNewPipeAndPassReceiver(),
        std::move(state), false, false, "", false);
    base::RunLoop().RunUntilIdle();
  }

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
    if (reply_.empty() || reply_.size() > capacity) return -1;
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
  void DispatchProtocolNotification(protocol::DevToolsMessagePtr,
      protocol::RendererOriginatingSessionStatePtr) override {}

  int expected_ = 0;
  base::RepeatingClosure done_;
  std::string reply_;
  mojo::PendingAssociatedReceiver<protocol::DevToolsAgentHost> agent_host_;
  mojo::AssociatedRemote<protocol::DevToolsAgent> agent_;
  mojo::AssociatedReceiver<protocol::DevToolsSessionHost> receiver_{this};
  mojo::AssociatedRemote<protocol::DevToolsSession> session_;
  mojo::Remote<protocol::DevToolsSession> io_;
};
}
