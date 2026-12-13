#![forbid(unsafe_code)]

#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_pointer_width = "64")))]
compile_error!("the sandbox requires Linux x86-64");

mod network;

pub use network::{BROKER_TRAP, PATH_DENIED, PATH_TRAPPED, STATAT_TRAP, network_worker_filter};

const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
