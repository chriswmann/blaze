# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

@AGENTS.md

`AGENTS.md` and the generated top part of each `.agents/skills/*/SKILL.md` (down to the end marker)
are written by `scripts/src/bin/rules.rs`. Edit that file, then run its `write` command; never edit
the generated text directly. `.claude/skills` is a symlink to `.agents/skills`.

## Current goal: x86_64 Linux only

This fork supports one platform, `x86_64-unknown-linux-gnu`, on the owner's laptop. Upstream
narrowed v2 to arm64 (macOS on Apple silicon and Linux AArch64).

History that matters:

- Until the v2 integration on 2026-10-30, v1 ran on Linux x86-64 under Cranelift and LLVM. That
  code is in history before that date, and `docs/platforms.md` and `docs/support.md` describe it.
  Neither describes v2.
- `b0f2631d8` (2026-11-27) dropped `x86_64-unknown-linux-gnu` from
  `.github/workflows/release.yaml`. Since then `site/install.sh` reports x86_64 Linux as
  unsupported.
- This clone is shallow. Run `git fetch --shallow-since=<date> origin main` to see earlier history.

Decision (2026-11-29): arm64 and macOS code stays in the tree as the reference implementation, but
is no longer built, tested or released. Each x86_64 piece is written beside its arm64 counterpart.
The arm64 piece is deleted once the x86_64 one works (a whole port, rule 24).

**Interim exception to rules 1 and 2 (2026-11-29, owner's decision):** on x86_64, blaze and its
scripts are built and tested with cargo and the pinned nightly (`cargo +"$(cat pins/toolchain)"`).
No blaze can build blaze on x86_64 yet: the Fast tier and the ELF writer emit only arm64.

- The exception covers building and testing blaze's own crates on x86_64, and nothing else.
- No code in blaze may run rustc or cargo because of it.
- It ends when a blaze built this way builds, checks and tests blaze on x86_64. Delete this
  paragraph then.

Known gaps, as found in the tree:

- **hello-world compiles on x86_64 (2026-11-29, `ff21a6fe3`).** `blaze build --release` writes
  a valid x86-64 PIE (`/lib64/ld-linux-x86-64.so.2`): 262,608 bytes, 69 functions, 11 unbuilt
  stubs. It segfaults when run, cause not yet traced. Known gaps on the way to running it:
  - the 11 stubs (functions the x86-64 selector refused, notably `Op::TlsAddr`, with no x86-64
    thread-local access);
  - x86-64 records carry no frame word or unwind rows (no `.eh_frame` FDEs);
  - no x86-64 decoder, so `no_address_word` checks only the site forms.

  The steps below were the plan and are mostly done; see `docs/v2/plan/design/x86-64.md`.
- **Progress on hello-world (before it compiled).** `blaze check` passes on x86_64. The port's
  steps, in order:
  1. Done (`0a48313ce`): the build path carries a `blaze_tier::Machine`, not the arm64 `Isa`.
     This covers `code_records::Builder.machine`, `run_parent::machine()` (with the x86-64 Linux
     base set), `export_machine` and `ExportLtoOpts::for_export`. The Reference emitter is
     reached only through `reference_isa`, which refuses x86-64 by name.
  2. Turn Sota's x86-64 `Emitted` into code records with x86-64 relocations. Today
     `emit_sota_record_planted` and blaze-code's record, layout and patch words are AArch64
     (`blaze-code/src/a64.rs`).
  3. Add `Platform::LinuxX86_64` to blaze-export. It has 15 matches, in `start.rs` (the
     `_start` stub), `export.rs`, `eh_out.rs` and `optimized.rs`, which today refuses
     `Pc32`/`GotPc32` by name. The ELF writer (`elf.rs`, `EM_AARCH64` only) and `native_so.rs`
     need x86-64 too.
  4. The native image (blaze-native `Platform`) and `.eh_frame` for x86-64.
  5. Whatever x86-64 std code the build reaches next.

  `blaze build --release` now stops at step 3 (`engine_export.rs` `host_platform`). `blaze run`
  and `blaze test` also need an x86-64 dev tier: Reference and Fast are arm64-only, and the
  launcher's run mode refuses x86-64. CI (`.github/workflows/blaze.yaml`) and the release
  matrix run only on arm64 and have to be retargeted.
- **The dev tiers are arm64-only.** Code generation passes through one seam
  (`crates/blaze-tier/src/seam.rs`) with four tiers:
  - Reference (`crates/blaze-emit/src/tier.rs`) and Fast, the copy-and-patch JIT tier
    (`crates/blaze-emit/src/compose/fast.rs`), both refuse any machine but `Arch::Arm64`.
  - Sota has an x86-64 emitter (`crates/blaze-emit/src/sota/x86_64.rs`, `enc_x64.rs`), and
    `crates/blaze-tier/src/route.rs` routes both architectures to it.
  - Optimized is the LLVM tier.
- **The ELF writer is AArch64-only.** `crates/blaze-export/src/elf.rs` writes only `EM_AARCH64`
  executables with `R_AARCH64_*` relocations. `native_so.rs` is the same.
- **x86-64 `asm!` is refused.** It is refused by the builder
  (`crates/blaze-build/src/walk/asm.rs`), although typeck accepts x86 register classes
  (`crates/blaze-typeck/src/asm.rs`).
- **Many codegen tests run only on Apple silicon.** About 50 test files in `blaze-emit` and
  `blaze-build` are gated on `all(target_arch = "aarch64", target_os = "macos")`. A green test run
  on x86_64 does not cover them; say so when reporting.
- **Already present:**
  - x86_64 Linux syscall numbers (`crates/blaze-sys/src/linux/nr.rs`)
  - the host triple (`crates/blaze-cli/src/graph.rs`)
  - the launcher's x86-64 arch constants (`crates/blaze-launch-rt`)
  - x86-64 register descriptions (`crates/blaze-tier/src/regs/x86_64.rs`)

Rule 34 (work-on-the-mac) is retired, so building and testing on this machine is allowed.

## Commands

Every command gets a timeout (rule 69), e.g. `timeout -k 30 1200 blaze check . --stats`.

- **Bootstrap on x86_64 (interim, cargo).** This works as of 2026-11-29: 663 s cold on 4 cores,
  about 60 s after a small edit.
  1. `rustup toolchain install "$(cat pins/toolchain)" --profile minimal`
  2. `cargo +"$(cat pins/toolchain)" build --locked --release -p blaze-cli --bin blaze`
  3. Once per home, and again whenever `library/` or bstd's crates change:
     `cargo +"$(cat pins/toolchain)" build --locked -p scripts --bin toolchain_cut`
  4. Then `target/debug/toolchain_cut '{"tree": ".", "targets": ["x86_64-unknown-linux-gnu", "wasm64-blaze-wasip1"], "registry": "<cache dir>", "shelf": "'"$HOME"'/.blaze/v2/toolchain", "write_pin": true, "macro_side": true, "fetch": true}'`.
     It writes `crates/blaze-toolchain/PINNED`, so rebuild blaze after it.
- **The whole workspace compiles with cargo on x86_64.** As of 2026-11-29,
  `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo +"$(cat pins/toolchain)" build --locked --workspace --all-targets`
  exits 0 in 93 min on 4 cores and leaves about 14 GB in `target/debug`.
  - With the default `debug = 1`, the same build passed 45 GB and filled a cloud session's disk.
  - `cargo check` misses one class of error: blaze-text's `{:?}` refuses, at monomorphisation,
    any enum it has no form for. The fix is `blaze_text::debug_from_fmt!` (with
    `#[derive(Debug)]`), `debug_variants!` (fieldless) or a hand-written `DebugForm`.
- The `0.20261122.0` release has an x86_64 build, but it cannot run without a toolchain shelf.
  Use the bootstrap above instead.
- Build the CLI: `blaze build --release -p blaze-cli`. For release artefacts, add
  `--bin blaze -o target/release/blaze`. The other binaries are `blaze-fact-shim` (in `blaze-cli`)
  and `blaze-launcher` (`-p blaze-launcher`).
- Check: `blaze check` takes a directory, not `-p`. `blaze check . --stats` checks the workspace.
- Test one crate, or one test in it: `blaze test crates/<crate> -- <filter>`. The `build-and-test`
  skill says to scope by crate directory, not `-p`.
- Test what a change touches:
  `blaze test $(blaze run -q -p scripts --bin changed -- '{"base": "origin/main", "print": "args"}')`
- New failures against `harness/known-failures.toml`:
  `uv run --frozen harness/failures.py '{"run": {"packages": [...]}}'`
- Repository gate (ratchets, as CI's `gate` job): `just lint`. The rows in `tools/ratchets/` only
  shrink. After a crate split, run `just lint-write`.
- Regenerate the rules: `blaze run -q -p scripts --bin rules -- '{"command": "write"}'`. Verify
  with `'{"command": "check"}'`.
- Scripts in `scripts/src/bin/` each take one JSON value as their argument. Python harnesses run
  through uv (`uv run --frozen python harness/<name>.py '<json>'`).
- Smoke before a merge: `scripts/src/bin/smoke.rs` against a release blaze of the exact tree (the
  `landing` skill).
- Why a build did something: `.blaze/v2/profile.txt`, `blaze why <file[::item]>`,
  `blaze explain <status>` (the `debugging` skill).

Some tooling still runs cargo with the pinned nightly (`pins/toolchain`): `just lint`'s build of
`scripts`, the smoke and its release build. Each of these is a recorded gap, not a pattern to copy.

## Architecture

`docs/v2/plan.md` is the design. Its premise is that every result is a pure function of content,
keyed by a hash of exactly what it read, computed once on one scheduler and kept in one store.

- **Syntax:** `crates/syntax`, `parser`, `stdx` and `syntax-tree` came from rust-analyzer. They are
  edited in place and not synced upstream.
- **Front end (language semantics only):** name resolution (`blaze-scope`), traits
  (`blaze-solve`), types (`blaze-ty`, `blaze-typeck`), bodies and lowering (`blaze-body`,
  `blaze-body-lower`), flow and borrow check (`blaze-flow`, `blaze-borrow`), and const eval
  (`blaze-consteval`). It asks for items only through `blaze-surface`'s `Items` and `Source`. It
  depends on none of the code generator or the store. Fix a semantic divergence in the lowering,
  never by compensating in codegen.
- **Code generation:**
  - MIR is lowered once to LIR (`blaze-lir`: blaze's own columnar IR, after layout, ABI and drops).
  - `blaze-build` builds LIR, and `blaze-emit` holds the tiers behind the `blaze-tier` seam.
  - A dev build compiles each function on its first call with the Fast tier, into the running
    process (`blaze-inproc`, `blaze-launch`, `blaze-launch-rt`). Hot functions tier up to Sota.
  - Release and export builds go through `blaze-export`, which writes ELF and Mach-O itself.
- **Proc macros and pure-Rust build scripts:** compiled to wasm64 (`crates/blaze-cli/src/wasm64_compile.rs`,
  `blaze-export/src/wasm64.rs`) and run sandboxed under Wasmtime. Native build scripts are not
  supported yet (the "Core gap" in `AGENTS.md`).
- **Engine and store:**
  - `blaze-engine` is a sans-IO core in which each task ends `Done`, `Need` (park until the facts it
    read exist) or `Failed`.
  - `blaze-cas` is the content-addressed store. Records are written once and read in place.
  - OS calls live only in `blaze-sys`.
- **CLI:** `crates/blaze-cli` is the program, and `crates/blaze-cli-spec` defines its commands.
- **Toolchain and std:**
  - The pinned nightly is set in `pins/toolchain`. Rust reads every pinned fact through
    `crates/blaze-pins`, and Python through `harness/toolchain_pins.py`.
  - `library/` holds upstream std with blaze's changes. `bstd` (`crates/blaze-std`) is blaze's own
    std.
  - `crates/rustc_abi` mirrors rustc's at the pinned commit.
