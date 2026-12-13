#include "net/http/http_response_headers.h"
#include "services/network/public/cpp/resource_request.h"
#include "services/network/public/cpp/shared_url_loader_factory.h"
#include "services/network/public/cpp/url_loader_completion_status.h"
#include "services/network/public/mojom/url_loader.mojom.h"
#include "services/network/public/mojom/url_response_head.mojom.h"

namespace {
using FetchResource = size_t (*)(void*, bool, const char*, size_t, uint8_t*, size_t);

class Resources final : public network::SharedURLLoaderFactory {
 public:
  Resources(void* state, FetchResource fetch) : state_(state), fetch_(fetch) {}
  void Clone(mojo::PendingReceiver<network::mojom::URLLoaderFactory>) override {}
  std::unique_ptr<network::PendingSharedURLLoaderFactory> Clone() override { return nullptr; }
  void CreateLoaderAndStart(mojo::PendingReceiver<network::mojom::URLLoader>,
      int32_t, uint32_t, const network::ResourceRequest& request,
      mojo::PendingRemote<network::mojom::URLLoaderClient> pending,
      const net::MutableNetworkTrafficAnnotationTag&) override {
    mojo::Remote<network::mojom::URLLoaderClient> client(std::move(pending));
    using enum network::mojom::RequestDestination;
    const bool css = request.destination == kStyle;
    std::vector<uint8_t> data(1 << 20);
    const auto& url = request.url.spec();
    size_t n = 0;
    if ((css || request.destination == kImage) && request.method == "GET" && fetch_) {
      n = fetch_(state_, css, url.data(), url.size(), data.data(), data.size());
    }
    mojo::ScopedDataPipeProducerHandle writer;
    mojo::ScopedDataPipeConsumerHandle reader;
    if (!n || n > data.size() || mojo::CreateDataPipe(static_cast<uint32_t>(n), writer, reader) != MOJO_RESULT_OK ||
        writer->WriteAllData(base::span(data).first(n)) != MOJO_RESULT_OK) {
      client->OnComplete(network::URLLoaderCompletionStatus(net::ERR_FAILED));
      return;
    }
    writer.reset();
    auto head = network::mojom::URLResponseHead::New();
    head->mime_type = css ? "text/css" : "image/png";
    head->headers = net::HttpResponseHeaders::TryToCreate(
        "HTTP/1.1 200 OK\r\nContent-Type: " + head->mime_type + "\r\n\r\n");
    head->content_length = n;
    client->OnReceiveResponse(std::move(head), std::move(reader), std::nullopt);
    client->OnComplete(network::URLLoaderCompletionStatus(net::OK));
  }
  void Detach() { fetch_ = nullptr; }
 private:
  void* state_;
  FetchResource fetch_;
};
}
