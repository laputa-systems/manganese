
#[test]
fn instantiate_after_traps_and_rejected_input() {
    let mut store = Store::new();
    let first = instantiate(&mut store, "basics.wasm");
    assert_eq!(call(&mut store, first, "trap", &[]), Err(Trap::Unreachable));
    assert_eq!(call(&mut store, first, "out_of_bounds", &[]), Err(Trap::MemoryOutOfBounds));
    assert_eq!(
        call(&mut store, first, "recurse", &[Value::I32(0)]),
        Err(Trap::StackExhausted)
    );
    assert!(libwasm_engine::compile(b"\0asm").is_err());

    let second = instantiate(&mut store, "checked_memories.wasm");
    let address = Value::I32(100);
    let value = Value::I32(42);
    assert_eq!(
        call(&mut store, second, "store_other", &[address, value]),
        Ok(MarkedValues::default())
    );
    assert_eq!(
        call(&mut store, second, "load_other", &[address]),
        Ok(MarkedValues::without_references(&[value]))
    );
    assert_eq!(
        call(&mut store, first, "add", &[value, address]),
        Ok(MarkedValues::without_references(&[Value::I32(142)]))
    );
}
