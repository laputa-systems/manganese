//! Runs the pinned LibJS interpreter behind Vanadium's conformance shell interface.
//! Uses the test realm and module host from Ladybird's test262 runner.

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::contrib::test262::global_object::Test262GlobalObject;
use libjs_rust::gc::root::Root;
use libjs_rust::interpreter::vm::{Vm, VmOptions};
use libjs_rust::layout::cell::Gc;
use libjs_rust::layout::realm::Realm;
use libjs_rust::layout::value::Value;
use libjs_rust::parser_error::ParserError;
use libjs_rust::runtime::agent::AgentRecord;
use libjs_rust::runtime::common_property_names::NAMES;
use libjs_rust::runtime::completion::ThrowCompletionOr;
use libjs_rust::runtime::cyclic_module::ModuleStatus;
use libjs_rust::runtime::promise::PromiseState;
use libjs_rust::runtime::property_attributes::{Attribute, PropertyAttributes};
use libjs_rust::runtime::property_key::PropertyKey;
use libjs_rust::runtime::source_text_module::SourceTextModule;
use libjs_rust::script::Script;
use libjs_rust::source_code::SourceCode;
use libjs_rust::utf16::{Utf16View, utf16_from_wtf8};
use std::process::ExitCode;

enum Failure {
    Usage,
    Shell(String),
    Parse(Vec<ParserError>),
    Resolution(String),
    Runtime(String),
    PendingModule,
}

fn constructor(vm: &Vm, thrown: Value) -> String {
    if thrown.is_object() {
        let ctor = thrown.as_object().get_without_side_effects(vm, &NAMES.constructor);
        if ctor.is_object() {
            let name = ctor.as_object().get_without_side_effects(vm, &NAMES.name);
            if name.is_string() {
                let text = Utf16View::of_string(&name.to_utf16_string_without_side_effects()).to_utf8();
                if !text.is_empty() && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
                    return text;
                }
            }
        }
    }
    "Unknown".into()
}

fn module(vm: &Vm, realm: Gc<Realm>, path: &str, text: Utf16String) -> Result<(), Failure> {
    let source = SourceCode::create(Utf16String::from_utf8(path), text);
    let record = Root::new(vm, SourceTextModule::parse(vm, source, realm, path).map_err(Failure::Parse)?);
    // LibJS links and evaluates through the same call. Failed linking returns
    // the root record to Unlinked. Evaluation failures leave it Evaluated.
    let promise = vm.run_module(record.value()).map_err(|thrown| {
        let name = constructor(vm, thrown.value());
        match record.get().status() {
            ModuleStatus::New | ModuleStatus::Unlinked | ModuleStatus::Linking => Failure::Resolution(name),
            ModuleStatus::Linked | ModuleStatus::Evaluating | ModuleStatus::EvaluatingAsync
                | ModuleStatus::Evaluated => Failure::Runtime(name),
        }
    })?;
    let promise = Root::new(vm, promise);
    vm.run_async_wait_jobs_until(|| promise.get().state() != PromiseState::Pending)
        .map_err(|thrown| Failure::Runtime(constructor(vm, thrown.value())))?;
    match promise.get().state() {
        PromiseState::Fulfilled => Ok(()),
        PromiseState::Pending => Err(Failure::PendingModule),
        PromiseState::Rejected => {
            promise.get().mark_handled(vm);
            Err(Failure::Runtime(constructor(vm, promise.get().result())))
        }
    }
}

fn run(vm: &Vm, realm: Gc<Realm>, args: &[String]) -> Result<(), Failure> {
    for argument in args {
        if argument == "--no-can-block" { continue; }
        let (kind, path) = argument.split_once('=').ok_or(Failure::Usage)?;
        if !matches!(kind, "--strict" | "--script" | "--module") || path.is_empty() {
            return Err(Failure::Usage);
        }
        let bytes = std::fs::read(path).map_err(|error| Failure::Shell(format!("{path}: {error}")))?;
        let units = utf16_from_wtf8(&bytes).ok_or_else(|| Failure::Shell(format!("invalid source: {path}")))?;
        if kind == "--module" {
            module(vm, realm, path, Utf16String::from_utf16(&units))?;
        } else {
            let text = if kind == "--strict" {
                let mut strict: Vec<u16> = "'use strict';\n".encode_utf16().collect();
                strict.extend_from_slice(&units);
                Utf16String::from_utf16(&strict)
            } else {
                Utf16String::from_utf16(&units)
            };
            let script = Script::parse_with_filename(vm, &text, realm, path).map_err(Failure::Parse)?;
            vm.run_script(script, None).map_err(|thrown| Failure::Runtime(constructor(vm, thrown.value())))?;
            vm.run_queued_promise_jobs();
            vm.run_queued_finalization_registry_cleanup_jobs();
        }
        let global = realm.global_object();
        let host: &Test262GlobalObject = libjs_rust::gc::class::cast_ref(&*global);
        vm.run_async_wait_jobs_until(|| host.async_test_complete())
            .map_err(|thrown| Failure::Runtime(constructor(vm, thrown.value())))?;
    }
    Ok(())
}

// Like d8, write each converted argument in order and terminate the
// diagnostic line even when a user-defined conversion throws.
fn print_err(vm: &Vm) -> ThrowCompletionOr<Value> {
    for index in 0..vm.argument_count() {
        if index != 0 { eprint!(" "); }
        let value = vm.argument(index);
        if value.is_symbol() {
            match value.as_symbol().description() {
                Some(name) => eprint!("{}", Utf16View::of_string(name).to_utf8()),
                None => eprint!("undefined"),
            }
        } else {
            match value.to_utf16_string(vm) {
                Ok(text) => eprint!("{}", Utf16View::of_string(&text).to_utf8()),
                Err(thrown) => {
                    eprintln!();
                    return Err(thrown);
                }
            }
        }
    }
    eprintln!();
    Ok(Value::UNDEFINED)
}

fn execute(args: &[String]) -> Result<(), Failure> {
    if std::env::var("LIBJS_JIT").as_deref() != Ok("off") {
        return Err(Failure::Shell("set LIBJS_JIT=off for the interpreter comparison".into()));
    }
    let vm = Vm::create_with(VmOptions::default());
    vm.set_agent(AgentRecord { can_block: !args.iter().any(|a| a == "--no-can-block") });
    vm.set_dynamic_imports_allowed(true);
    let create = |realm| Test262GlobalObject::allocate(&vm, realm).upcast();
    let context = Realm::initialize_host_defined_realm(&vm, Some(&create), None)
        .map_err(|_| Failure::Shell("realm initialization failed".into()))?;
    let realm = context.realm().expect("initialized realm");
    realm.global_object().define_native_function(
        &vm, realm, &PropertyKey::from(Utf16FlyString::from_utf8("printErr")),
        libjs_rust::raw_native!(print_err), 0,
        PropertyAttributes::new(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE), None,
    );
    let result = run(&vm, realm, args);
    assert_eq!(vm.pop_execution_context(), context.as_non_null());
    result
}

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let result = execute(&arguments);
    libjs_rust::standard_output::flush();
    match result {
        Ok(()) => return ExitCode::SUCCESS,
        Err(Failure::Usage) => {
            eprintln!("usage: engine-js [--no-can-block] [--script=PATH | --strict=PATH | --module=PATH]...");
            return ExitCode::from(2);
        }
        Err(Failure::Shell(detail)) => eprintln!("engine-js: {detail}"),
        Err(Failure::PendingModule) => eprintln!("engine-js: module did not settle"),
        Err(Failure::Parse(errors)) => {
            eprintln!("vsh: uncaught parse SyntaxError: {:?}", errors.first());
        }
        Err(Failure::Resolution(name)) => eprintln!("vsh: uncaught resolution {name}:"),
        Err(Failure::Runtime(name)) => eprintln!("vsh: uncaught runtime {name}:"),
    }
    ExitCode::FAILURE
}
