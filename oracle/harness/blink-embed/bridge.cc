#include <memory>
#include <cstring>
#include <cstdio>
#include <cstdlib>
#include <fcntl.h>
#include <optional>
#include <string>
#include <string_view>
#include <sys/mman.h>
#include <utility>
#include <vector>
#include <fontconfig/fontconfig.h>
#include <unicode/simpletz.h>
#include <v8.h>

#include "base/allocator/partition_alloc_support.h"
#include "base/at_exit.h"
#include "base/check.h"
#include "base/command_line.h"
#include "base/containers/span.h"
#include "base/feature_list.h"
#include "base/files/file.h"
#include "base/files/memory_mapped_file.h"
#include "base/i18n/icu_util.h"
#include "base/message_loop/message_pump.h"
#include "base/run_loop.h"
#include "base/task/thread_pool/thread_pool_instance.h"
#include "base/threading/thread.h"
#include "components/viz/common/surfaces/frame_sink_id.h"
#include "content/child/memory_coordinator/child_memory_coordinator.h"
#include "content/public/common/content_switches.h"
#include "gin/v8_initializer.h"
#include "mojo/core/embedder/embedder.h"
#include "mojo/public/cpp/bindings/binder_map.h"
#include "partition_alloc/partition_address_space.h"
#include "third_party/blink/public/platform/platform.h"
#include "third_party/blink/public/platform/scheduler/web_agent_group_scheduler.h"
#include "third_party/blink/public/platform/scheduler/web_thread_scheduler.h"
#include "third_party/blink/public/platform/web_policy_container.h"
#include "third_party/blink/public/platform/web_runtime_features.h"
#include "third_party/blink/public/mojom/page/prerender_page_param.mojom.h"
#include "third_party/blink/public/web/blink.h"
#include "third_party/blink/public/web/web_document.h"
#include "third_party/blink/public/web/web_document_loader.h"
#include "third_party/blink/public/web/web_element.h"
#include "third_party/blink/public/web/web_frame_widget.h"
#include "third_party/blink/public/web/web_local_frame.h"
#include "third_party/blink/public/web/web_local_frame_client.h"
#include "third_party/blink/public/web/web_navigation_control.h"
#include "third_party/blink/public/web/web_navigation_params.h"
#include "third_party/blink/public/web/web_non_composited_widget_client.h"
#include "third_party/blink/public/web/web_settings.h"
#include "third_party/blink/public/web/web_view.h"
#include "third_party/blink/public/web/web_view_client.h"
#include "third_party/blink/renderer/platform/wtf/allocator/partitions.h"
#include "url/gurl.h"
#include "ui/gfx/geometry/rect.h"
#ifdef MANGANESE_RENDERER
#include <map>
#include "base/auto_reset.h"
#include "base/files/file_descriptor_watcher_posix.h"
#include "content/renderer/service_worker/service_worker_network_provider_for_frame.h"
#include "inspector.h"
#include "input.h"
#include "third_party/blink/public/common/frame/frame_ad_evidence.h"
#include "third_party/blink/public/resources/grit/blink_resources.h"
#include "third_party/blink/public/platform/web_font_render_style.h"
#include "paint.h"
#include "resources.h"
#endif

using HostObserver = int (*)(void*, uint32_t, const char*, size_t);
extern "C" int manganese_blink_host_observe(void*, uint32_t, const char*, size_t);
extern "C" int manganese_blink_lifecycle(void*, uint32_t, const char*, size_t);
extern "C" int manganese_blink_script_probe(blink::WebLocalFrame*,
    blink::scheduler::WebAgentGroupScheduler*, HostObserver, void*);

namespace {
#include "font_assets.h"

bool InitializeFonts(std::vector<base::File>& font_files) {
  std::unique_ptr<FcConfig, decltype(&FcConfigDestroy)> config(FcConfigCreate(), FcConfigDestroy);
  if (!config) return false;
  for (const unsigned char* rule : kFrozenFontRules) {
    if (!FcConfigParseAndLoadFromMemory(config.get(), rule, FcTrue)) return false;
  }
  if (!FcConfigSetRescanInterval(config.get(), 0) || !FcConfigBuildFonts(config.get())) return false;
  for (auto bytes : kFrozenFonts) {
    base::File font(memfd_create("manganese-font", MFD_CLOEXEC | MFD_ALLOW_SEALING));
    if (!font.IsValid() || !font.WriteAtCurrentPosAndCheck(bytes) ||
        fcntl(font.GetPlatformFile(), F_ADD_SEALS, F_SEAL_SEAL | F_SEAL_SHRINK |
              F_SEAL_GROW | F_SEAL_WRITE) < 0) return false;
    const auto path = "/proc/self/fd/" + std::to_string(font.GetPlatformFile());
    if (!FcConfigAppFontAddFile(config.get(), reinterpret_cast<const FcChar8*>(path.c_str()))) return false;
    font_files.push_back(std::move(font));
  }
  auto* app_fonts = FcConfigGetFonts(config.get(), FcSetApplication);
  return app_fonts && app_fonts->nfont == std::size(kFrozenFonts) && FcConfigSetCurrent(config.get());
}

class WidgetClient final : public blink::WebNonCompositedWidgetClient {
 public:
  void ScheduleNonCompositedAnimation() override { pending_ = true; }
  bool TakePending() { return std::exchange(pending_, false); }
 private:
  bool pending_ = false;
};

class BridgePlatform final : public blink::Platform {
 public:
  explicit BridgePlatform(scoped_refptr<base::SingleThreadTaskRunner> io) : io_(std::move(io)) {}
  scoped_refptr<base::SingleThreadTaskRunner> GetIOTaskRunner() const override { return io_; }
#ifdef MANGANESE_RENDERER
  std::string GetDataResourceString(int id) override {
#include "ua_styles.h"
    switch (id) {
      case IDR_UASTYLE_HTML_CSS: return {html_css, sizeof(html_css)};
      case IDR_UASTYLE_QUIRKS_CSS: return {quirks_css, sizeof(quirks_css)};
      case IDR_UASTYLE_THEME_CHROMIUM_LINUX_CSS: return {linux_css, sizeof(linux_css)};
      default: return {};
    }
  }
#endif
 private:
  scoped_refptr<base::SingleThreadTaskRunner> io_;
};

class FrameClient final : public blink::WebLocalFrameClient {
 public:
  explicit FrameClient(base::UnguessableToken frame_id, bool child = false)
      : frame_id_(frame_id), child_(child) {}
  base::UnguessableToken GetDevToolsFrameToken() override { return frame_id_; }
#ifdef MANGANESE_RENDERER
  scoped_refptr<Resources> resources;
  scoped_refptr<network::SharedURLLoaderFactory> GetURLLoaderFactory() override {
    return resources;
  }
  blink::WebLocalFrame* CreateChildFrame(
      blink::mojom::TreeScopeType scope, const blink::WebString&, const blink::WebString&,
      const blink::FramePolicy&, const blink::WebFrameOwnerProperties&,
      blink::FrameOwnerElementType, blink::WebPolicyContainerBindParams,
      ukm::SourceId, FinishChildFrameCreationFn complete_creation) override {
    auto* client = new FrameClient(base::UnguessableToken::Create(), true);
    client->resources = resources;
    auto* child = frame_->CreateLocalChild(scope, client, nullptr, blink::LocalFrameToken());
    client->SetFrame(child);
    complete_creation(child, blink::DocumentToken(), blink::InitiatorStateToken(), {},
                      std::make_unique<base::UnguessableToken>(base::UnguessableToken::Create()));
    auto* parent = static_cast<blink::WebLocalFrameImpl*>(frame_)->GetFrame();
    blink::FrameAdEvidence evidence(parent->IsAdFrame());
    if (parent->IsAdScriptInStack())
      evidence.set_created_by_ad_script(blink::mojom::FrameCreationStackEvidence::kCreatedByAdScript);
    evidence.set_is_complete();
    static_cast<blink::WebLocalFrameImpl*>(child)->GetFrame()->SetAdEvidence(evidence);
    return child;
  }
  void BeginNavigation(std::unique_ptr<blink::WebNavigationInfo> info) override {
    if (!child_ || std::exchange(started_navigation_, true) ||
        !control_->IsOnInitialEmptyDocument() ||
        !blink::WebDocumentLoader::WillLoadUrlAsEmpty(info->url_request.Url()) ||
        !info->url_request.HttpMethod().Equals("GET")) return;
    auto* parent = frame_->Parent()->ToWebLocalFrame();
    if (!info->url_request.RequestorOrigin().IsSameOriginWith(parent->GetDocument().GetSecurityOrigin()))
      return;
    auto params = blink::WebNavigationParams::CreateFromInfo(*info);
    params->document_token = frame_->GetDocument().Token();
    params->initiator_state_token = frame_->GetInitiatorStateToken();
    params->origin_to_commit = frame_->GetDocument().GetSecurityOrigin();
    params->is_synchronous_commit_for_bug_778318 = true;
    params->service_worker_network_provider = content::ServiceWorkerNetworkProviderForFrame::CreateInvalidInstance();
    if (info->initiator_frame_token) {
      auto* initiator = blink::WebFrame::FromFrameToken(*info->initiator_frame_token);
      if (initiator && initiator->IsWebLocalFrame())
        params->referrer = initiator->ToWebLocalFrame()->GetDocument().Url().GetString();
    }
    control_->CommitNavigation(std::move(params), nullptr);
  }
  void FrameDetached(blink::DetachReason reason) override {
    if (!child_) return;
    frame_->Close(reason);
    delete this;
  }
#endif
  void BindToFrame(blink::WebNavigationControl* control) override { control_ = control; }
  blink::WebNavigationControl* control() const { return control_; }
  void SetFrame(blink::WebLocalFrame* frame) { frame_ = frame; }
  void BeginLifecycle(void* state) { lifecycle_ = state; lifecycle_ok_ = true; }
  bool EndLifecycle() { lifecycle_ = nullptr; return lifecycle_ok_; }
  void DidDispatchDOMContentLoadedEvent() override { Notify(1); }
  void DidFinishLoad() override { Notify(2); }
 private:
  void Notify(uint32_t kind) {
    if (!lifecycle_) return;
    const std::string url = frame_->GetDocument().Url().GetString().Utf8();
    if (manganese_blink_lifecycle(lifecycle_, kind, url.data(), url.size())) lifecycle_ok_ = false;
  }
  blink::WebNavigationControl* control_ = nullptr;
  const base::UnguessableToken frame_id_;
  const bool child_;
#ifdef MANGANESE_RENDERER
  bool started_navigation_ = false;
#endif
  blink::WebLocalFrame* frame_ = nullptr;
  void* lifecycle_ = nullptr;
  bool lifecycle_ok_ = true;
};
}

struct NavigationInput {
  const char* url;
  const char* mime;
  const char* body;
  size_t body_size;
  int status;
  const char* loader_id;
};

namespace {
struct LiveFrame {
  blink::WebLocalFrame* frame;
  blink::WebNavigationControl* control;
  blink::WebFrameWidget* widget;
  WidgetClient& widget_client;
  blink::scheduler::WebAgentGroupScheduler* agent;
  FrameClient& client;
  bool enable_script;
#ifdef MANGANESE_RENDERER
  Inspector& InspectorFor(uint32_t owner) {
    auto& inspector = inspectors[owner];
    if (!inspector)
      inspector = std::make_unique<Inspector>(frame, agent->Isolate(), owner, inspector_output);
    return *inspector;
  }
  InspectorOutput inspector_output{};
  std::map<uint32_t, std::unique_ptr<Inspector>> inspectors{};
#endif
};

bool RunPageCallback(LiveFrame& live, std::string& exception) {
  auto* isolate = live.agent->Isolate();
  v8::Isolate::Scope isolate_scope(isolate);
  v8::HandleScope handles(isolate);
  auto context = live.frame->MainWorldScriptContext();
  if (context.IsEmpty()) return false;
  v8::Context::Scope context_scope(context);
  auto node = live.frame->GetDocument().GetElementById(blink::WebString::FromUtf8("proof"));
  if (node.IsNull()) return false;
  const auto before = node.TextContent();
  {
    v8::TryCatch caught(isolate);
    v8::Local<v8::Script> script;
    if (!v8::Script::Compile(context, v8::String::NewFromUtf8Literal(isolate, "afterLoad()")).ToLocal(&script) ||
        !script->Run(context).IsEmpty() || !caught.HasCaught() || !caught.Exception()->IsNativeError()) return false;
    v8::String::Utf8Value message(isolate, caught.Exception());
    if (!*message) return false;
    exception.assign(*message, message.length());
  }
  auto* queue = context->GetMicrotaskQueue();
  if (!queue || node.TextContent() != before) return false;
  queue->PerformCheckpoint(isolate);
  return node.TextContent() != before;
}
}

#ifdef MANGANESE_RENDERER
extern "C" void manganese_blink_resources(void* handle, void* state, FetchResource fetch) {
  auto& live = *static_cast<LiveFrame*>(handle);
  live.client.resources = base::MakeRefCounted<Resources>(state, fetch);
}

extern "C" bool manganese_blink_paint(void* handle, void* state, Emit emit) {
  auto& live = *static_cast<LiveFrame*>(handle);
  auto* frame = static_cast<blink::WebLocalFrameImpl*>(live.frame)->GetFrame();
  if (!frame || !frame->View() ||
      !frame->View()->UpdateAllLifecyclePhases(blink::DocumentUpdateReason::kBeginMainFrame)) return false;
  return RecordWriter(state, emit).Write(frame->View()->GetPaintRecord());
}

extern "C" int manganese_blink_dispatch(void* handle, uint32_t client, int id, const char* method,
    const uint8_t* data, size_t length, char* output, size_t capacity, void* state,
    InspectorNotify notify) {
  auto& live = *static_cast<LiveFrame*>(handle);
  base::AutoReset scoped(&live.inspector_output, InspectorOutput{state, notify});
  const std::string_view name(method);
  if (name.starts_with("Input.") || name == "Emulation.setDeviceMetricsOverride")
    return WidgetCommand(*live.frame, *live.widget, name, id,
                         {reinterpret_cast<const char*>(data), length}, output, capacity);
  if (name == "Network.setUserAgentOverride") {
    auto request = base::JSONReader::ReadDict(
        {reinterpret_cast<const char*>(data), length}, base::JSON_PARSE_RFC);
    if (!request) return -1;
    constexpr char alias[] = "Emulation.setUserAgentOverride";
    request->Set("method", alias);
    const auto json = base::WriteJson(*request);
    if (!json) return -1;
    return live.InspectorFor(client).Send(id, alias,
        reinterpret_cast<const uint8_t*>(json->data()), json->size(), output, capacity);
  }
  return live.InspectorFor(client).Send(id, method, data, length, output, capacity);
}

extern "C" bool manganese_blink_add_script(void* handle, uint32_t client,
    const char* identifier, const char* source, size_t source_size, const char* world,
    size_t world_size, bool command_line, bool immediate, void* state, InspectorNotify notify) {
  auto& live = *static_cast<LiveFrame*>(handle);
  base::AutoReset scoped(&live.inspector_output, InspectorOutput{state, notify});
  if (!immediate) live.frame->View()->GetSettings()->SetForceMainWorldInitialization(true);
  return live.InspectorFor(client).AddScript(blink::String(identifier),
      blink::String::FromUtf8(std::string_view(source, source_size)),
      blink::String::FromUtf8(std::string_view(world, world_size)), command_line, immediate) &&
      !live.inspector_output.failed;
}

extern "C" bool manganese_blink_wait(void* handle, int fd, void* state, InspectorNotify notify) {
  auto& live = *static_cast<LiveFrame*>(handle);
  base::AutoReset scoped(&live.inspector_output, InspectorOutput{state, notify});
  base::RunLoop loop;
  auto watch = base::FileDescriptorWatcher::WatchReadable(fd, loop.QuitClosure());
  loop.Run();
  return !live.inspector_output.failed;
}

extern "C" void manganese_blink_detach(void* handle, uint32_t client) {
  auto& live = *static_cast<LiveFrame*>(handle);
  live.inspectors.erase(client);
}
#endif

extern "C" int manganese_blink_commit(void* handle, const NavigationInput* navigation,
    void* capture, void* lifecycle, char* output, size_t capacity) {
  auto& live = *static_cast<LiveFrame*>(handle);
  auto params = std::make_unique<blink::WebNavigationParams>();
#ifdef MANGANESE_RENDERER
  params->url = blink::WebURL(blink::KURL(blink::String::FromUtf8(
      std::string_view(navigation ? navigation->url : "https://example.test/"))));
#else
  params->url = blink::WebURL(GURL(navigation ? navigation->url : "https://example.test/"));
#endif
  params->http_status_code = navigation ? navigation->status : 200;
  if (navigation && navigation->loader_id) {
    auto loader = base::UnguessableToken::DeserializeFromString(navigation->loader_id);
    if (!loader) return -1;
    params->devtools_navigation_token = *loader;
  }
  params->policy_container = std::make_unique<blink::WebPolicyContainer>();
  constexpr char html[] = "<!doctype html><p id='proof'>Blink document</p>";
  auto body = navigation ? base::span(navigation->body, navigation->body_size)
                         : base::span(html).first<sizeof(html) - 1>();
  blink::WebNavigationParams::FillStaticResponse(params.get(),
      blink::WebString::FromUtf8(navigation ? navigation->mime : "text/html"),
      blink::WebString::FromUtf8("UTF-8"), body);
  std::fprintf(stderr, "blink phase: commit navigation\n");
  live.client.BeginLifecycle(lifecycle);
  live.control->CommitNavigation(std::move(params), nullptr);
  base::RunLoop().RunUntilIdle();
  if (live.widget_client.TakePending()) live.widget->UpdateAllLifecyclePhases(blink::DocumentUpdateReason::kBeginMainFrame);
  std::fprintf(stderr, "blink phase: inspect document\n");
#ifdef MANGANESE_RENDERER
  if (!output) {
    if (live.client.resources) live.client.resources->Detach();
    if (!live.client.EndLifecycle()) return -1;
    const std::string title = live.frame->GetDocument().Title().Utf8();
    return manganese_blink_lifecycle(lifecycle, 5, title.data(), title.size()) == 0 ? 0 : -1;
  }
#endif
  std::string exception;
  const bool page_ok = !navigation || !live.enable_script || RunPageCallback(live, exception);
  const int script_result = capture ? manganese_blink_script_probe(
      live.frame, live.agent, manganese_blink_host_observe, capture) : 0;
  if (script_result) std::fprintf(stderr, "Blink script probe failed at %d\n", script_result);
  auto node = live.frame->GetDocument().GetElementById(blink::WebString::FromUtf8("proof"));
  const std::string text = node.IsNull() ? std::string() : node.TextContent().Utf8();
  std::string result = text;
  if (navigation && !node.IsNull()) {
    const auto document = live.frame->GetDocument();
    const auto rect = node.BoundsInWidget();
    result = document.Url().GetString().Utf8() + "\n" + document.BaseURL().GetString().Utf8() + "\n" + text + "\n" +
        std::to_string(rect.x()) + " " + std::to_string(rect.y()) + " " +
        std::to_string(rect.width()) + " " + std::to_string(rect.height());
    if (!exception.empty()) result += "\n" + exception;
  }
  const bool lifecycle_ok = live.client.EndLifecycle();
  const bool fits = !node.IsNull() && result.size() <= capacity;
  if (fits) std::memcpy(output, result.data(), result.size());
  return fits && page_ok && !script_result && lifecycle_ok ? static_cast<int>(result.size()) : -1;
}

extern "C" bool manganese_blink_in_brp_pool(uintptr_t address) {
  return partition_alloc::IsManagedByPartitionAllocBRPPool(address);
}

using FrameDriver = int (*)(void*, void*);
using FramePreparation = int (*)(void*, char (*)[32]);
extern "C" int manganese_blink_run(int icu_fd, int snapshot_fd, bool enable_script,
    FramePreparation prepare, void* host, FrameDriver drive) {
  base::File snapshot(snapshot_fd);
  std::fprintf(stderr, "blink phase: command line\n");
  base::AtExitManager at_exit;
  base::CommandLine::Init(0, nullptr);
  base::CommandLine::ForCurrentProcess()->AppendSwitchASCII(
      switches::kProcessType, switches::kRendererProcess);
  auto* allocator = base::allocator::PartitionAllocSupport::Get();
  allocator->ReconfigureEarlyish(switches::kRendererProcess);
  std::fprintf(stderr, "blink phase: ICU and snapshot\n");
  icu::TimeZone::adoptDefault(new icu::SimpleTimeZone(0, UNICODE_STRING_SIMPLE("UTC")));
  if (!base::i18n::InitializeICUWithFileDescriptor(
          icu_fd, base::MemoryMappedFile::Region::kWholeFile)) return -2;
  std::vector<base::File> font_files;
  if (!InitializeFonts(font_files)) return -4;
  gin::V8Initializer::LoadV8SnapshotFromFile(
      std::move(snapshot), nullptr, gin::V8SnapshotFileType::kDefault);
  std::fprintf(stderr, "blink phase: feature list and thread pool\n");
  base::FeatureList::InitInstance("", "");
  allocator->ReconfigureAfterFeatureListInit(switches::kRendererProcess);
  void* malloc_probe = std::malloc(64);
  CHECK(partition_alloc::IsManagedByPartitionAllocBRPPool(
      reinterpret_cast<uintptr_t>(malloc_probe)));
  std::free(malloc_probe);
  base::ThreadPoolInstance::CreateAndStartWithDefaultParams("manganese-blink");
  mojo::core::Init();
  base::Thread io_thread("manganese-blink-io");
  base::Thread::Options io_options;
  io_options.message_pump_type = base::MessagePumpType::IO;
  if (!io_thread.StartWithOptions(std::move(io_options))) return -3;
  std::fprintf(stderr, "blink phase: platform and scheduler\n");
  blink::Platform::InitializeBlink();
  auto scheduler = blink::scheduler::WebThreadScheduler::CreateMainThreadScheduler(
      base::MessagePump::Create(base::MessagePumpType::DEFAULT));
  BridgePlatform platform(io_thread.task_runner());
  mojo::BinderMap binders;
  blink::WebRuntimeFeatures::InitializeMojoJSPermissions();
  std::fprintf(stderr, "blink phase: initialization\n");
  blink::Initialize(&platform, &binders, scheduler.get());
#ifdef MANGANESE_RENDERER
  blink::WebFontRenderStyle::SetHinting(SkFontHinting::kSlight);
  blink::WebFontRenderStyle::SetAutoHint(false);
  blink::WebFontRenderStyle::SetSubpixelPositioning(false);
#endif
  void* buffer_probe = blink::Partitions::BufferMalloc(64, "Manganese allocator witness");
  CHECK(partition_alloc::IsManagedByPartitionAllocBRPPool(
      reinterpret_cast<uintptr_t>(buffer_probe)));
  blink::Partitions::BufferFree(buffer_probe);
  std::fprintf(stderr, "blink allocator: BackupRefPtr active in malloc and Blink buffer roots\n");
  content::ChildMemoryCoordinator memory_coordinator;
  std::optional<base::UnguessableToken> token;
  if (prepare) {
    char frame_id[32]{};
    const int status = prepare(host, &frame_id);
    if (status > 0)
      token = base::UnguessableToken::DeserializeFromString(std::string_view(frame_id, sizeof(frame_id)));
    if (!token) {
      scheduler->Shutdown();
      io_thread.Stop();
      return status == 0 ? 0 : -4;
    }
  } else {
    token = base::UnguessableToken::Create();
  }
  std::fprintf(stderr, "blink phase: create view\n");
  auto agent = scheduler->CreateWebAgentGroupScheduler();
  blink::WebViewClient view_client;
  auto* view = blink::WebView::Create(&view_client, false, nullptr, std::nullopt, false, true,
      nullptr, {}, *agent, {}, std::nullopt, base::UnguessableToken::Create(), nullptr, 0, 0);
  view->GetSettings()->SetJavaScriptEnabled(enable_script);
#ifdef MANGANESE_RENDERER
  view->GetSettings()->SetImagesEnabled(true);
  view->GetSettings()->SetLoadsImagesAutomatically(true);
  view->GetSettings()->SetDefaultFontSize(16);
  view->GetSettings()->SetDefaultFixedFontSize(13);
#endif
  std::fprintf(stderr, "blink phase: create frame\n");
  FrameClient client(*token);
  auto* frame = blink::WebLocalFrame::CreateMainFrame(view, &client, nullptr, {},
      blink::LocalFrameToken(), blink::DocumentToken(), blink::InitiatorStateToken(),
      std::make_unique<blink::WebPolicyContainer>());
  client.SetFrame(frame);
  WidgetClient widget_client;
  auto* widget = frame->InitializeFrameWidget({}, {}, {}, {}, viz::FrameSinkId(1, 1));
  widget->InitializeNonCompositing(&widget_client);
  view->DidAttachLocalMainFrame();
#ifdef MANGANESE_RENDERER
  widget->Resize(gfx::Size(kViewportWidth, kViewportHeight));
#else
  widget->Resize(gfx::Size(640, 480));
#endif
#ifdef MANGANESE_RENDERER
  view->SetIsActive(true);
  widget->SetFocus(true);
#endif
  LiveFrame live{frame, client.control(), widget, widget_client, agent.get(), client, enable_script};
#ifdef MANGANESE_RENDERER
  base::FileDescriptorWatcher inspector_watcher(io_thread.task_runner());
#endif
  const int status = drive(host, &live);
#ifdef MANGANESE_RENDERER
  live.inspectors.clear();
  base::RunLoop().RunUntilIdle();
#endif
  std::fprintf(stderr, "blink phase: close view\n");
  view->Close();
  base::RunLoop().RunUntilIdle();
  agent.reset();
  scheduler->Shutdown();
  io_thread.Stop();
  return status;
}
