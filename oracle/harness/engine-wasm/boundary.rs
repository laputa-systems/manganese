use libwasm_module::{Error, compile, limits, parser, quickening, types::AddressType, validator};
use std::fs;

const HEADER: &[u8] = b"\0asm\x01\0\0\0";

#[test]
fn checked_in_modules_match_their_expected_validation_outcomes() {
    let fixtures = include_str!("fixtures.txt");
    assert_eq!(fixtures.lines().count(), 49);
    let mut functions = 0;
    let mut rejected = 0;
    for path in fixtures.lines() {
        let bytes = fs::read(path).unwrap_or_else(|error| panic!("{path}: {error}"));
        let mut module = parser::parse(&bytes).unwrap_or_else(|error| panic!("{path}: {error}"));
        assert_eq!(&*module.bytes, bytes, "{path}");
        // The upstream test-atomics.js requires rejection before instantiation.
        if path == "Libraries/LibWasm/Tests/Fixtures/Modules/atomics-misaligned.wasm" {
            let error = validator::validate(&mut module).unwrap_err();
            assert!(matches!(error, Error::Invalid(_)));
            assert_eq!(compile(&bytes).unwrap_err(), error);
            println!("rejected {path}: {error}");
            rejected += 1;
            continue;
        }
        validator::validate(&mut module).unwrap_or_else(|error| panic!("{path}: {error}"));
        let compiled = compile(&bytes).unwrap_or_else(|error| panic!("{path}: {error}"));
        assert_eq!(compiled.bytes, module.bytes, "{path}");
        assert_eq!(compiled.type_identities.len(), module.types.len(), "{path}");
        assert_eq!(compiled.function_infos.len(), module.code.len(), "{path}");
        functions += module.code.len();
        println!("validated {path}");
    }
    assert_eq!(rejected, 1);
    println!("validated {functions} defined functions");
}

#[test]
fn malformed_framing_fails_during_parse() {
    for bytes in [
        b"\0asm".to_vec(),
        b"\0asm\x02\0\0\0".to_vec(),
        [HEADER, &[1, 1, 0, 1, 1, 0]].concat(),
        [HEADER, &[0, 0x80]].concat(),
    ] {
        let error = parser::parse(&bytes).unwrap_err();
        assert!(matches!(error, Error::Malformed(_)));
        assert_eq!(compile(&bytes).unwrap_err(), error);
    }
}

fn memories(count: u8) -> Vec<u8> {
    let mut bytes = HEADER.to_vec();
    let section_size = 1 + count * 2;
    bytes.extend([5, section_size | 0x80, section_size >> 7, count]);
    bytes.extend_from_slice(&[0, 0].repeat(usize::from(count)));
    bytes
}

#[test]
fn memory_limit_is_checked_by_the_decoder() {
    assert_eq!(limits::MAX_MEMORIES, 100);
    assert_eq!(compile(&memories(100)).unwrap().memory_space.len(), 100);
    let bytes = memories(101);
    let error = parser::parse(&bytes).unwrap_err();
    assert!(matches!(error, Error::Invalid(_)));
    assert_eq!(compile(&bytes).unwrap_err(), error);
}

#[test]
fn memory64_and_shared_memory_need_no_feature_flags() {
    let bytes = [HEADER, &[5, 6, 2, 4, 0, 3, 1, 2]].concat();
    let module = compile(&bytes).unwrap();
    assert_eq!(module.memory_space[0].limits.address_type, AddressType::I64);
    assert!(module.memory_space[1].limits.shared);
    assert_eq!(module.memory_space[1].limits.max, Some(2));
}

fn returns_i32(instructions: &[u8]) -> Vec<u8> {
    let size = u8::try_from(instructions.len()).unwrap();
    let mut bytes = HEADER.to_vec();
    bytes.extend([1, 5, 1, 0x60, 0, 1, 0x7f]);
    bytes.extend([3, 2, 1, 0]);
    bytes.extend([10, size + 3, 1, size + 1, 0]);
    bytes.extend_from_slice(instructions);
    bytes
}

#[test]
fn body_and_type_errors_are_deferred_until_validation() {
    let malformed = returns_i32(&[0xff, 0x0b]);
    let mut module = parser::parse(&malformed).unwrap();
    let error = validator::validate(&mut module).unwrap_err();
    assert!(matches!(error, Error::Malformed(_)));
    assert_eq!(compile(&malformed).unwrap_err(), error);

    let no_result = returns_i32(&[0x0b]);
    let shared_without_maximum = [HEADER, &[5, 3, 1, 2, 0]].concat();
    for bytes in [no_result, shared_without_maximum] {
        let mut module = parser::parse(&bytes).unwrap();
        let error = validator::validate(&mut module).unwrap_err();
        assert!(matches!(error, Error::Invalid(_)));
        assert_eq!(compile(&bytes).unwrap_err(), error);
    }
}

#[test]
fn validation_rewrites_the_owned_code_and_populates_side_tables() {
    let instructions = [0x41, 0x80, 1, 0x0b];
    let bytes = returns_i32(&instructions);
    let mut module = parser::parse(&bytes).unwrap();
    assert!(module.function_infos.is_empty());
    assert!(module.type_identities.is_empty());
    let code = module.code[0].code.clone();
    assert_eq!(module.bytes_of(&code), instructions);

    validator::validate(&mut module).unwrap();
    assert_eq!(module.type_identities.len(), 1);
    assert_eq!(module.function_infos.len(), 1);
    assert_eq!(module.bytes_of(&code), [quickening::I32_CONST_FIXED, 128, 0, 0x0b]);
    assert!(bytes.ends_with(&instructions));
    assert_eq!(compile(&bytes).unwrap().bytes, module.bytes);
}
