use blaze_own::{AString, AVec, Alloc, Vec};
use blaze_pins::CLANG_JSON as PIN;
use blaze_unit_graph::UnitId;

use super::{
    CInputs, ClangPin, PinError, SHELF_MEMBERS_LINUX, Shelf, Sysroot, c_env, clang_major, clang_pin, depfile_reads,
    for_each_nix_lib_candidate, for_each_nix_rpath_in_flags, for_each_nix_sysroot_candidate, headers_digest, nix_dynamic_linker_in_flags,
    placement, shelf_missing_for, sysroot,
};
use crate::native::Runner;

fn hex(bytes: &[u8; 32]) -> std::string::String {
    format!("{}", blaze_hex::Hex(bytes))
}

/// Both rows of the checked-in table, as D69 pins them.
#[test]
fn the_pin_table_holds_both_archives() {
    let mac = clang_pin(PIN, "aarch64-apple-darwin").expect("the macOS row");
    let linux = clang_pin(PIN, "aarch64-unknown-linux-gnu").expect("the Linux row");
    assert_eq!(
        (mac.name, mac.size, hex(&mac.sha256).as_str()),
        ("LLVM-23.1.4-macOS-ARM64.tar.xz", 1_570_051_292, "5d3179db39adeca5b17a34d82708fe976bc60e055b05fe557878fb3fb64d39ef")
    );
    assert_eq!(
        (linux.name, linux.size, hex(&linux.sha256).as_str()),
        ("LLVM-23.1.4-Linux-ARM64.tar.xz", 1_829_686_400, "9b27cf263d711aa6ebfd4045ab241d947bd09b3cd19ffa5728f48a80c9eb3a91")
    );
    assert_eq!(mac.release, "https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.4");
    let _: ClangPin<'_> = mac;
    assert_eq!(clang_pin(PIN, "x86_64-pc-windows-msvc"), Err(PinError::NoRow { target: "x86_64-pc-windows-msvc" }));
}

/// macOS takes the machine's SDK; Linux ARM64 and x86_64 (D235) use the host `/usr` sysroot; a
/// row of `null` is a typed refusal.
#[test]
fn sysroot_rows_per_target() {
    assert_eq!(sysroot(PIN, "aarch64-apple-darwin"), Ok(Sysroot::MacosSdk));
    assert_eq!(sysroot(PIN, "aarch64-unknown-linux-gnu"), Ok(Sysroot::LinuxHost));
    assert_eq!(sysroot(PIN, "x86_64-unknown-linux-gnu"), Ok(Sysroot::LinuxHost));
    let null = r#"{"sysroots": {"x86_64-unknown-linux-gnu": null}}"#;
    let refused = sysroot(null, "x86_64-unknown-linux-gnu").expect_err("a null row is refused");
    assert_eq!(refused, PinError::NoSysroot { target: "x86_64-unknown-linux-gnu" });
    assert!(refused.to_string().contains("no sysroot pinned for x86_64-unknown-linux-gnu"), "{refused}");
}

/// Linux shelves do not ship macOS-only `bin/ld64.lld` or `lib/libclang.dylib`.
#[test]
fn linux_shelf_members_do_not_require_macos_only_files() {
    assert!(SHELF_MEMBERS_LINUX.is_sorted());
    assert_eq!(shelf_missing_for(Sysroot::LinuxHost, |m| m != "lib/libclang.dylib" && m != "bin/ld64.lld"), None);
    assert_eq!(shelf_missing_for(Sysroot::LinuxHost, |m| m != "bin/clang-23"), Some("bin/clang-23"));
    // bindgen's library, without which `LIBCLANG_PATH` names a folder that has none.
    assert_eq!(shelf_missing_for(Sysroot::LinuxHost, |m| m != "lib/libclang.so"), Some("lib/libclang.so"));
    assert_eq!(shelf_missing_for(Sysroot::MacosSdk, |m| m != "lib/libclang.dylib"), Some("lib/libclang.dylib"));
}

#[test]
fn a_depfile_lists_what_the_compile_read() {
    let alloc = Alloc::global();
    let text = "out/a.o: /pkg/a.c /SDK/usr/include/stdio.h \\\n  /SDK/usr/include/a\\ b.h\n";
    let mut reads: AVec<'_, AString<'_>> = Vec::new_in(alloc);
    depfile_reads(text, &mut reads, alloc);
    let reads: std::vec::Vec<&str> = reads.iter().map(|r| r.as_str()).collect();
    assert_eq!(reads, ["/pkg/a.c", "/SDK/usr/include/stdio.h", "/SDK/usr/include/a b.h"]);
}

/// The digest is of the set read, not of the order the compiles finished in.
#[test]
fn the_headers_digest_is_of_the_set() {
    let mut one = [("usr/include/stdio.h", [1; 32]), ("usr/include/stdlib.h", [2; 32])];
    let mut two = [("usr/include/stdlib.h", [2; 32]), ("usr/include/stdio.h", [1; 32]), ("usr/include/stdio.h", [1; 32])];
    let mut changed = [("usr/include/stdio.h", [1; 32]), ("usr/include/stdlib.h", [3; 32])];
    assert_eq!(headers_digest(&mut one), headers_digest(&mut two));
    assert_ne!(headers_digest(&mut one), headers_digest(&mut changed));
}

/// D112 N5: bindgen's libclang is told the shelf's resource dir by the pin's major (reth-mdbx-sys:
/// "'stdarg.h' file not found" without it); a table without a numeric `version` is refused.
/// Prints "test toolchain::tests::bindgen_is_told_the_shelf_resource_dir ... ok".
#[test]
fn bindgen_is_told_the_shelf_resource_dir() {
    let alloc = blaze_own::testing::heap().alloc();
    let major = clang_major(PIN).expect("the pin's version");
    assert_eq!(major, "23");
    let shelf = "/h/.blaze/v2/toolchain/clang/5d3179db";
    let c = CInputs {
        shelf: Shelf { dir: shelf, clang_major: major },
        sysroot: "/sdk",
        out_dir: "/o",
        package: "/p",
        seen: blaze_expand::seen::SeenRoot::Package,
        macos_min: "11.0",
    };
    let env = c_env(&c, alloc);
    let args = env.iter().find(|(k, _)| k.as_str() == "BINDGEN_EXTRA_CLANG_ARGS").map(|(_, v)| v.as_str());
    assert_eq!(args, Some("-isysroot /sdk -resource-dir /h/.blaze/v2/toolchain/clang/5d3179db/lib/clang/23"));
    assert_eq!(clang_major("{\"version\": \"x.1\"}"), Err(PinError::NoVersion));
    assert_eq!(clang_major("{\"version\": \"23\"}"), Err(PinError::NoVersion));
    assert_eq!(clang_major("{}"), Err(PinError::NoVersion));
}

/// D235: every script is native; a closure of the toolchain class names its crate as the
/// cause, a pure-Rust one names the script.
#[test]
fn every_script_is_placed_native() {
    let script = UnitId(7);
    let toolchain = Runner::Native { because: UnitId(3) };
    let pure = crate::native::Closure { runner: Runner::Wasm, no_wasm: None };
    let spawns = crate::native::Closure { runner: toolchain, no_wasm: None };
    let no_wasm = crate::native::Closure { runner: toolchain, no_wasm: Some(UnitId(3)) };
    assert_eq!(placement(pure, script), Runner::Native { because: script }, "a pure-Rust script runs native, naming itself");
    assert_eq!(placement(spawns, script), toolchain, "a cc-using script names the toolchain crate");
    assert_eq!(placement(no_wasm, script), toolchain, "a bindgen script names the toolchain crate");
}

#[test]
fn nix_sysroot_candidates_parses_isystem_and_idirafter_flags() {
    fn collect(flags: &str) -> std::vec::Vec<&str> {
        let mut out = std::vec::Vec::new();
        for_each_nix_sysroot_candidate(flags, |dir| out.push(dir));
        out
    }

    // Real NixOS `nix-support/libc-cflags` shape (trailing space + -fmacro-prefix-map ignored).
    let libc_cflags = "-idirafter /nix/store/2gh2-glibc-2.44-57-dev/include -fmacro-prefix-map=/nix/store/2gh2-glibc-2.44-57-dev/include=/nix/store/eeee-glibc-2.44-57-dev/include ";
    assert_eq!(collect(libc_cflags), ["/nix/store/2gh2-glibc-2.44-57-dev"]);

    // Joined, quoted, trailing-slash, and multiple flags in `NIX_CFLAGS_COMPILE`.
    let nix_cflags = r#"-O2 -isystem/nix/store/aaa-foo-dev/include -isystem "/nix/store/bbb-glibc-dev/include/" -idirafter '/nix/store/ccc-bar-dev/include' -idirafter/nix/store/ddd-baz-dev/include"#;
    assert_eq!(
        collect(nix_cflags),
        [
            "/nix/store/aaa-foo-dev",
            "/nix/store/bbb-glibc-dev",
            "/nix/store/ccc-bar-dev",
            "/nix/store/ddd-baz-dev",
        ]
    );

    // Negative controls: non-matching flags, relative paths, non-`/include` dirs, bare `/include`, dangling flag.
    let non_matching = "-I/nix/store/xxx/include -isystem relative/include -isystem /nix/store/xxx/not-include -isystem /nix/store/xxx/myinclude -idirafter /include -isystem";
    assert!(collect(non_matching).is_empty(), "non-matching flags must yield no candidates");
}

#[test]
fn nix_lib_candidates_parses_crt_and_library_flags() {
    fn collect(flags: &str) -> std::vec::Vec<&str> {
        let mut out = std::vec::Vec::new();
        for_each_nix_lib_candidate(flags, |dir| out.push(dir));
        out
    }

    assert_eq!(
        collect("-B/nix/store/nhph-glibc-2.44-57/lib/ "),
        ["/nix/store/nhph-glibc-2.44-57/lib"]
    );
    assert_eq!(
        collect(r#"-rpath /nix/store/x/lib -L /nix/store/a-glibc/lib/ -L"/nix/store/b-glibc/lib" -B '/nix/store/c-glibc/lib/'"#),
        ["/nix/store/a-glibc/lib", "/nix/store/b-glibc/lib", "/nix/store/c-glibc/lib"]
    );
    // Negative controls: relative paths, bare `/`, unrelated flags, dangling `-L`.
    assert!(collect("-I/nix/store/x/include -L relative/lib -B / -Wl,-rpath=/nix/store/x/lib -L").is_empty());
}

#[test]
fn nix_dynamic_linker_and_rpath_flags_parse_raw_ld_and_wl_forms() {
    fn rpaths(flags: &str) -> std::vec::Vec<&str> {
        let mut out = std::vec::Vec::new();
        for_each_nix_rpath_in_flags(flags, |dir| out.push(dir));
        out
    }

    assert_eq!(
        nix_dynamic_linker_in_flags("-dynamic-linker /nix/store/g-glibc/lib/ld-linux-aarch64.so.1 -rpath /nix/store/g-glibc/lib"),
        Some("/nix/store/g-glibc/lib/ld-linux-aarch64.so.1")
    );
    assert_eq!(
        nix_dynamic_linker_in_flags("-Wl,--dynamic-linker=/nix/store/g-glibc/lib/ld-linux-x86-64.so.2"),
        Some("/nix/store/g-glibc/lib/ld-linux-x86-64.so.2")
    );
    assert_eq!(
        nix_dynamic_linker_in_flags("-Wl,-dynamic-linker,/nix/store/g-glibc/lib/ld-linux-aarch64.so.1"),
        Some("/nix/store/g-glibc/lib/ld-linux-aarch64.so.1")
    );
    assert_eq!(nix_dynamic_linker_in_flags("-dynamic-linker relative/ld.so -L/nix/store/g/lib"), None);

    assert_eq!(
        rpaths("-rpath /nix/store/a/lib/ -Wl,-rpath,/nix/store/b/lib:/nix/store/c/lib -R/nix/store/d/lib --rpath=/nix/store/e/lib"),
        ["/nix/store/a/lib", "/nix/store/b/lib", "/nix/store/c/lib", "/nix/store/d/lib", "/nix/store/e/lib"]
    );
    assert!(rpaths("-rpath relative/lib -Wl,-rpath,/ -L/nix/store/a/lib").is_empty());
}
