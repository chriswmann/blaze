//! The functions a guest names and nothing has: each import from [`ABSENT_C_MODULE`] (a C
//! function whose library the sandbox has not, D237), [`UNBUILT_FN_MODULE`] (a Rust function
//! blaze could not compile for the guest, D239) or [`MISTYPED_C_MODULE`] (a host function called
//! with other types than it has) is defined, for the one module that asks it, as a call that
//! stops the guest naming the function.
//!
//! A macro's module imports one for each function of an overridden `links` package it could
//! reach (blaze-build-script `links_override`): sqlx-macros reaches `SSL_connect` and never
//! calls it while it expands. The same macro reaches tokio's `TcpStream::connect`, which tokio
//! has for no wasm target. The host's linker stays the same for every module: a name is
//! added only to the copy made for the module that imports it.

use blaze_build_script::guest_stops::{ABSENT_C_MODULE, MISTYPED_C_MODULE, UNBUILT_FN_MODULE};
use blaze_wasi::Stop;
use wasmtime::{ExternType, Linker, Module};

use crate::wasmtime_edge::{Fault, Guest, fault};

/// `linker` with every function `module` imports that only stops it, or `None` when it imports
/// none.
/// `stop` is where the host keeps why a run was stopped.
///
/// An import that is no function is left undefined, so the module does not load and the error
/// names it: the code generator writes none (blaze-ladder run/wasm64.rs).
pub(crate) fn linker_for<T: 'static>(
    linker: &Linker<T>,
    module: &Module,
    guest: Guest,
    stop: fn(&mut T) -> &mut Option<Stop>,
) -> wasmtime::Result<Option<Linker<T>>> {
    let mut own: Option<Linker<T>> = None;
    for import in module.imports() {
        let name = import.name();
        let said = match import.module() {
            ABSENT_C_MODULE => format!("called the C function `{name}`, whose library the sandbox has not (a `links` override, blaze-build-script `links_override`)"),
            UNBUILT_FN_MODULE => format!("called a function blaze could not compile for the sandbox: {name}"),
            MISTYPED_C_MODULE => format!("called `{name}`, a function of the sandbox that takes other types (the `wasi` crate 0.11 declares its pointers 32 bits wide)"),
            _ => continue,
        };
        let ExternType::Func(ty) = import.ty() else { continue };
        own.get_or_insert_with(|| linker.clone()).func_new(import.module(), name, ty, move |mut caller, _, _| {
            stop(caller.data_mut()).get_or_insert_with(|| Stop(said.clone()));
            Err(fault(Fault::HostStopped(guest)))
        })?;
    }
    Ok(own)
}

#[cfg(test)]
mod tests {
    use blaze_wasi::Stop;
    use wasmtime::{Engine, Linker, Module, Store};

    use super::{ABSENT_C_MODULE, MISTYPED_C_MODULE, UNBUILT_FN_MODULE, linker_for};
    use crate::wasmtime_edge::Guest;

    /// `(module (import <module> "SSL_new" (func (result i32))) (export "go" (func 0)))`.
    fn reexports_ssl_new(module: &str) -> Vec<u8> {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        wasm.extend_from_slice(&[1, 5, 1, 0x60, 0, 1, 0x7f]);
        let mut import = vec![1, module.len() as u8];
        import.extend_from_slice(module.as_bytes());
        import.push(7);
        import.extend_from_slice(b"SSL_new\0\0");
        wasm.extend_from_slice(&[2, import.len() as u8]);
        wasm.extend_from_slice(&import);
        wasm.extend_from_slice(&[7, 6, 1, 2, b'g', b'o', 0, 0]);
        wasm
    }

    #[test]
    fn a_call_of_an_absent_unbuilt_or_mistyped_function_stops_the_guest_by_name() {
        for from in [ABSENT_C_MODULE, UNBUILT_FN_MODULE, MISTYPED_C_MODULE] {
            stops_by_name(from);
        }
    }

    fn stops_by_name(from: &str) {
        let engine = Engine::default();
        let linker: Linker<Option<Stop>> = Linker::new(&engine);
        let module = Module::new(&engine, reexports_ssl_new(from)).expect("a module");
        let own = linker_for(&linker, &module, Guest::Expansion, |stop| stop).expect("linked").expect("it imports one");
        let mut store = Store::new(&engine, None);
        let instance = own.instantiate(&mut store, &module).expect("loads: nothing is called yet");
        let go = instance.get_typed_func::<(), i32>(&mut store, "go").expect("exported");
        go.call(&mut store, ()).expect_err("stopped");
        let why = store.data().as_ref().expect("the host keeps why").0.as_str();
        assert!(why.contains("SSL_new"), "{why}");
    }

    /// An unknown import of any other module stays unknown: the module does not load.
    #[test]
    fn an_import_of_another_module_is_not_defined() {
        let engine = Engine::default();
        let linker: Linker<Option<Stop>> = Linker::new(&engine);
        let module = Module::new(&engine, reexports_ssl_new("env")).expect("a module");
        assert!(linker_for(&linker, &module, Guest::Expansion, |stop| stop).expect("linked").is_none());
        let error = linker.instantiate_pre(&module).err().expect("unknown import");
        assert!(format!("{error:#}").contains("SSL_new"), "{error:#}");
    }
}
