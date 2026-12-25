//! The two guest hosts against blaze-build-script's table of WASI at 64-bit pointers (`wasi64`),
//! which blaze-ladder's link gives each import its types from.

use blaze_build_script::wasi64::{PREVIEW1, WASI64_MODULE, answers};
use wasmtime::Module;

/// A module that imports each of `functions` from [`WASI64_MODULE`] with the parameters its
/// letters say.
fn importing(functions: &[(&str, &str)]) -> Vec<u8> {
    fn leb(out: &mut Vec<u8>, mut n: usize) {
        while n >= 0x80 {
            out.push((n & 0x7f) as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }
    fn text(out: &mut Vec<u8>, text: &str) {
        leb(out, text.len());
        out.extend_from_slice(text.as_bytes());
    }
    let (mut types, mut imports) = (Vec::new(), Vec::new());
    leb(&mut types, functions.len());
    leb(&mut imports, functions.len());
    for (at, (name, letters)) in functions.iter().enumerate() {
        types.push(0x60);
        leb(&mut types, letters.len());
        types.extend(letters.bytes().map(|letter| if letter == b'i' { 0x7f } else { 0x7e }));
        leb(&mut types, answers(name));
        types.extend(std::iter::repeat_n(0x7f, answers(name)));
        text(&mut imports, WASI64_MODULE);
        text(&mut imports, name);
        imports.push(0);
        leb(&mut imports, at);
    }
    let mut wasm = b"\0asm\x01\0\0\0".to_vec();
    for (section, bytes) in [(1, types), (2, imports)] {
        wasm.push(section);
        leb(&mut wasm, bytes.len());
        wasm.extend_from_slice(&bytes);
    }
    wasm
}

/// The macro host has every function of the table with the table's types: a module importing them
/// all links. Control: one pointer 32 bits wide does not.
#[test]
fn the_macro_host_has_the_tables_types() {
    let runtime = crate::host::Runtime::new(blaze_own::testing::heap()).expect("the runtime");
    let links = |functions: &[(&str, &str)]| {
        let module = Module::new(runtime.linker.engine(), importing(functions)).expect("a module");
        runtime.linker.instantiate_pre(&module).map(drop).map_err(|e| format!("{e:#}"))
    };
    links(&PREVIEW1).expect("each function, with the table's types");
    let narrow = links(&[("poll_oneoff", "iiii")]).expect_err("the host's pointers are 64 bits wide");
    assert!(narrow.contains("poll_oneoff"), "{narrow}");
}

/// The script host has each function it defines with the table's types.
#[test]
fn the_script_host_has_the_tables_types() {
    let store = std::env::temp_dir().join(format!("blaze-wasi64-{}", std::process::id()));
    let runtime = crate::script::ScriptRuntime::new(&store).expect("the runtime");
    let mut has = 0;
    for function in PREVIEW1 {
        let module = Module::new(runtime.linker.engine(), importing(&[function])).expect("a module");
        match runtime.linker.instantiate_pre(&module).map(drop).map_err(|e| format!("{e:#}")) {
            Ok(()) => has += 1,
            Err(why) => assert!(why.contains("unknown import"), "{}: {why}", function.0),
        }
    }
    assert!(has >= blaze_wasi::FUNCTIONS.len(), "{has} functions are defined");
}
