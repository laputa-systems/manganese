// Moving collection boundary adapted from Ladybird Libraries/LibTest/Rust/src/javascript_test_runner.rs.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause
// See ../engine-js/LICENSE.ladybird.

use ak::Utf16String;
use libjs_rust::gc::heap::Heap;
use libjs_rust::interpreter::vm::{Vm, VmOptions};
use libjs_rust::layout::cell::Gc;
use libjs_rust::layout::realm::Realm;
use libjs_rust::script::Script;

fn address(vm: &Vm, realm: Gc<Realm>, program: &str) -> usize {
    let source = Utf16String::from_utf16(&program.encode_utf16().collect::<Vec<_>>());
    let script = Script::parse_with_filename(vm, &source, realm, "registry.js").expect("parse registry fixture");
    let Ok(value) = vm.run_script(script, None) else { panic!("registry assertions failed") };
    assert!(value.is_object());
    value.as_object().as_ptr().addr()
}

fn main() {
    assert_eq!(std::env::var("LIBJS_JIT").as_deref(), Ok("off"));
    let vm = Vm::create_with(VmOptions::default());
    assert!(Heap::moves_everything());
    let Ok(context) = Realm::initialize_host_defined_realm(&vm, None, None) else { panic!("realm initialization") };
    let run = |program| address(&vm, context.realm().expect("active realm"), program);
    let token = run(r#"
        const tokens = Array.from({length: 64}, () => ({}));
        const targets = Array.from(tokens, () => ({}));
        const cleaned = [];
        const registry = new FinalizationRegistry(i => cleaned.push(i));
        for (let i = 0; i < tokens.length; ++i) registry.register(targets[i], i, tokens[i]);
        registry.unregister({});
        tokens[0]
    "#);
    let target = run("targets[0]");
    vm.finish_execution_generation();
    // SAFETY: The script and its values have left the stack. The VM owns the active global
    // execution context. Only integer observations survive and are never converted back to pointers.
    unsafe { vm.heap().collect_garbage_without_scanning_the_stack() };
    assert_ne!(run("tokens[0]"), token);
    assert_ne!(run("targets[0]"), target);
    run(r#"
        if (cleaned.length || !registry.unregister(tokens[0]) || registry.unregister(tokens[0])) throw Error();
        for (let i = 1; i < 64; ++i) registry.register(targets[i], i, tokens[i]);
        tokens
    "#);
    vm.finish_execution_generation();
    // SAFETY: As above, no frame holds a borrowed cell or a pending script result.
    unsafe { vm.heap().collect_garbage_without_scanning_the_stack() };
    vm.run_queued_finalization_registry_cleanup_jobs();
    run(r#"
        if (cleaned.length) throw Error();
        for (let i = 1; i < 64; ++i) {
            if (!registry.unregister(tokens[i]) || registry.unregister(tokens[i])) throw Error();
        }
        registry
    "#);
    assert_eq!(vm.pop_execution_context(), context.as_non_null());
    println!("moved target and indexed unregister token");
}
