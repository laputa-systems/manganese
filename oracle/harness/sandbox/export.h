#include <cstdio>
#include <cstdlib>
#include <unistd.h>
#include "sandbox/linux/bpf_dsl/policy_compiler.h"
#include "sandbox/linux/bpf_dsl/bpf_dsl_impl.h"
#include "sandbox/linux/bpf_dsl/policy.h"
#include "sandbox/linux/bpf_dsl/syscall_set.h"

inline size_t next_rule = 0;
inline thread_local bool exporting_rules = false;

inline size_t Leaf(uint32_t action) {
  printf("leaf %u\n", action);
  return next_rule++;
}

inline size_t Match(int argument, size_t width, uint64_t mask, uint64_t value,
             size_t yes, size_t no) {
  printf("match %d %zu %llu %llu %zu %zu\n", argument, width,
         static_cast<unsigned long long>(mask),
         static_cast<unsigned long long>(value), yes, no);
  return next_rule++;
}

inline void Export(const sandbox::bpf_dsl::Policy& policy,
            sandbox::bpf_dsl::PolicyCompiler& compiler) {
  exporting_rules = true;
  printf("pid %d\n", getpid());
  for (uint32_t number : sandbox::SyscallSet::ValidOnly()) {
    auto root = policy.EvaluateSyscall(static_cast<int>(number))->Compile(&compiler);
    printf("root %u %zu\n", number, root);
  }
  auto invalid = policy.InvalidSyscall()->Compile(&compiler);
  printf("invalid %zu\n", invalid);
  exporting_rules = false;
  if (fflush(stdout))
    std::abort();
}
