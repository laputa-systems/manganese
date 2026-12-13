#include <array>
#include <cstdio>
#include <cstdlib>
#include <map>
#include <memory>

#include "base/at_exit.h"
#include "base/command_line.h"
#include "base/feature_list.h"
#include "sandbox/linux/system_headers/linux_filter.h"
#include "sandbox/linux/system_headers/linux_seccomp.h"
#include "sandbox/linux/bpf_dsl/policy_compiler.h"
#include "sandbox/linux/bpf_dsl/trap_registry.h"
#include "sandbox/linux/bpf_dsl/verifier.h"
#include "sandbox/linux/syscall_broker/broker_client.h"
#include "sandbox/policy/linux/bpf_gpu_policy_linux.h"
#include "sandbox/policy/linux/bpf_network_policy_linux.h"
#include "sandbox/policy/linux/bpf_renderer_policy_linux.h"
#include "sandbox/policy/linux/bpf_utility_policy_linux.h"
#include "sandbox/policy/linux/sandbox_linux.h"
#include "services/network/network_sandbox_hook_linux.h"

namespace {

using namespace sandbox::policy;
using namespace sandbox::syscall_broker;
using namespace sandbox::bpf_dsl;
using sandbox::CodeGen;

constexpr uint32_t kAuditArchX86_64 = 0xc000003e;
constexpr uint32_t kBroker = 0x00030001;

class Traps final : public TrapRegistry {
 public:
  uint16_t Add(const Handler& handler) override {
    if (handler.fnc == BrokerClient::SIGSYS_Handler)
      return 1;
    return traps_.try_emplace(handler, traps_.size() + 2).first->second;
  }

  bool EnableUnsafeTraps() override { return false; }

 private:
  std::map<Handler, uint16_t> traps_;
};

CodeGen::Program Compile(const Policy& policy) {
  Traps traps;
  return PolicyCompiler(&policy, &traps).Compile();
}

CodeGen::Program CompileGpu() {
  SandboxLinux::GetInstance()->StartBrokerProcess(
      MakeBrokerCommandSet({COMMAND_ACCESS, COMMAND_OPEN, COMMAND_STAT}),
      {BrokerFilePermission::ReadOnly("/etc/drirc")}, SandboxLinux::Options());
  return Compile(GpuProcessPolicy(MremapPolicy::kBlock));
}

uint64_t ReadLittleEndian(const unsigned char* bytes, size_t size) {
  uint64_t result = 0;
  for (size_t i = 0; i < size; ++i)
    result |= static_cast<uint64_t>(bytes[i]) << (8 * i);
  return result;
}

int Serve(const std::array<CodeGen::Program, 4>& programs) {
  constexpr std::array<unsigned char, 4> magic{'M', 'G', 'B', '1'};
  std::array<unsigned char, 4> header;
  if (fread(header.data(), 1, header.size(), stdin) != header.size() ||
      header != magic)
    return 1;
  if (fwrite(magic.data(), 1, magic.size(), stdout) != magic.size() ||
      fflush(stdout))
    return 1;
  size_t count;
  while ((count = fread(header.data(), 1, header.size(), stdin))) {
    std::array<unsigned char, 53> request;
    if (count != header.size() || header != std::array<unsigned char, 4>{0, 0, 0, 53} ||
        fread(request.data(), 1, request.size(), stdin) != request.size() ||
        request[0] >= programs.size())
      return 1;
    arch_seccomp_data data{};
    data.arch = kAuditArchX86_64;
    data.nr = static_cast<int32_t>(ReadLittleEndian(request.data() + 1, 4));
    for (size_t i = 0; i < std::size(data.args); ++i)
      data.args[i] = ReadLittleEndian(request.data() + 5 + 8 * i, 8);
    const char* error = nullptr;
    uint32_t action = Verifier::EvaluateBPF(programs[request[0]], data, &error);
    if (error) {
      fprintf(stderr, "%s\n", error);
      return 1;
    }
    if ((action & SECCOMP_RET_ACTION) == SECCOMP_RET_TRAP &&
        action != kBroker)
      action = SECCOMP_RET_TRAP;
    std::array<unsigned char, 8> response{0, 0, 0, 4};
    for (size_t i = 0; i < 4; ++i)
      response[4 + i] = static_cast<unsigned char>(action >> (8 * i));
    if (fwrite(response.data(), 1, response.size(), stdout) != response.size() ||
        fflush(stdout))
      return 1;
  }
  return ferror(stdin);
}

}  // namespace

int main(int argc, char** argv) {
  base::AtExitManager exit_manager;
  base::CommandLine::Init(argc, argv);
  auto features = std::make_unique<base::FeatureList>();
  features->InitFromCommandLine(
      "NetworkServiceSyscallFilter,NetworkServiceFileAllowlist", "");
  base::FeatureList::SetInstance(std::move(features));
  auto renderer = Compile(RendererProcessPolicy());
  auto utility = Compile(UtilityProcessPolicy());
  auto gpu = CompileGpu();
  network::NetworkPreSandboxHook({"/profile"}, SandboxLinux::Options());
  auto network = Compile(NetworkProcessPolicy());
  return Serve({std::move(renderer), std::move(network), std::move(gpu),
                std::move(utility)});
}
