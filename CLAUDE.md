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

Decision (2026-12-07, D235 in `docs/v2/plan/decisions.json`): build scripts run native under the
Linux hermetic runner in every mode, not as wasm; spawned programs (pkg-config, the pinned clang)
run for real inside the sandbox over granted roots, and a run's key holds every file it read.
Proc macros stay wasm. This reverses D215 and D92 for build scripts on this fork. Built:

- Placement: `toolchain::placement` places every build script native in every mode; it reads
  the graph alone (`native_unit::placed`). A proc macro's dependencies' scripts still run inside
  its wasm64 compile.
- A native script missing from the module store is self-compiled for the host
  (`wasm64_compile::compile_native_build_script`: Sota records, an ELF from blaze-export,
  published as `script.bin`).
- The x86_64 sysroot is `linux-host` (`pins/clang.json`): scripts take the Linux host sysroot
  resolved by the command (`FetchEnv::linux_sysroot`), and each `Script` key holds the digest of
  its `include/features.h` (`scripts::SysrootId`). The pinned clang must be unpacked on the shelf
  (`~/.blaze/v2/toolchain/clang/<archive sha256>`, the members of `SHELF_MEMBERS_LINUX`); no
  command fetches it yet.
- The fact shim answers `rustc` (version, try-compiles) and `cargo -V` from the run's probe
  table, which the native key holds (`fact_shim::KEYED`); any refused question fails the run.

Proven 2026-12-08: a pure-Rust script's `OUT_DIR` and `rustc-cfg`, and a project with serde,
serde_json, anyhow, thiserror, libc and clap, build and run with native scripts; a no-op rebuild
stands on its certificate.

Built 2026-12-08: the host's real pkg-config (`pins/clang.json` `host_tools`, `/usr/bin/pkg-config`)
runs inside the sandbox, and every file a run opens, looks at or lists outside its keyed folders
is traced (seccomp user notification, `blaze_proc_macro::host_reads`) and held in the record as a
`host:`/`host-list:` read, answered again by each command (`/blaze/facts/host/<subject>`).
openssl-sys's script passes and `blaze check` of a project using it exits 0; changing
`openssl.pc` reruns the script, restoring it reruns it once more, and a no-op rerun runs none.
`-MD` is stripped from `CFLAGS` on traced runs (a depfile would be written into the read-only
package folder).

Built 2026-12-08: a Linux `-l<name>` outside glibc's table (`Source::Host`) links by the
`DT_SONAME` of `lib<name>.so`, looked for after the run in the script's own host
`rustc-link-search` folders, then the pinned linker folders (`pins/clang.json`
`library_folders`); each look is a `host:` read and the found name is held in the record's
`sonames` (record format `bzbsout9`). The ladder takes a host search folder but looks for no archive in it.
`blaze build --release` and `blaze run` of a project using openssl-sys link `libssl.so.3` and
`libcrypto.so.3` and run; changing a library's soname reruns the script and relinks.

Built 2026-12-08: the fact shim answers `rustc --print cfg` (with `--target`, `--color`,
`--error-format`, `--diagnostic-width`) from `pins/answers/rustc.json`, which the answers key
holds (`probe::print_cfg`); the child's `RUSTC_BOOTSTRAP=-1` prints a stable release's cfgs. Its
output matches the pinned rustc's on five targets. `--print target-features` is answered the same
way (2026-12-25). Any other `--print`, or a flag that moves the
cfgs, is refused and fails the run.

Built 2026-12-25, for the crates of ordinary x86_64 projects (D236 to D240): a script may write in
its own copy of its package and pass machine paths on through `DEP_*`; a macro's C library is
absent by a stated `links` override; `env!("CARGO_MANIFEST_DIR")` in a script's crates is a
folder opened at a numbered slot; a function a macro's module cannot have stops only the macro
that calls it; a script run as a module may start `python3`. Stubs in a release build:
`strings <exe> | grep 'called unbuilt function'` gives each one's reason.

Built 2026-12-29 (D241 to D243): `OUT_DIR` is `<profile>/build/<unit>/out` in a private profile
folder of the run; `find` is a host tool and `libclang.so` is on the Linux clang shelf (bindgen in
a script), so a shelf cut before then lacks members of `SHELF_MEMBERS_LINUX`; a macro module's
identity holds the code builder that made it; the parentheses round a forwarded `$e:expr` are
`Delim::Operand`, a `None` group to a proc macro and nothing to `stringify!`. After any change
under `library/`, run `uv run --frozen python harness/library.py digest '{}'` and re-cut the shelf.

Built 2026-12-30: `blaze build` with no `--bin` writes every program of the packages chosen, and
checks a library (no `cdylib` or `staticlib` is written). Which generic instances share code is
read from the types a function names (`TypesNamed`, `AdtSummary::field_drops` in blaze-ladder), so
two builds from empty stores agree on every function. An exit code of 0 does not show an unbuilt
function: look for the count of stubs on the `built` line.

`harness/programs/` holds small programs, each with the output it must print, for shapes that
once built wrongly on x86-64. Run them with a release blaze:
`target/debug/programs '{"blaze": "<blaze>", "work": "<empty folder>"}'`
(`scripts/src/bin/programs.rs`; CI runs it). It builds each, then runs it again by `blaze run`; a
`release-only.txt` beside a program skips the second and says why. Add one for each miscompile or
stub fixed.

**Interim exception to rules 1 and 2 (2026-11-29, owner's decision):** on x86_64, blaze and its
scripts are built and tested with cargo and the pinned nightly (`cargo +"$(cat pins/toolchain)"`).
A cargo-built blaze builds blaze here, and the result works (2026-12-29, "Blaze builds blaze" below),
but several times slower than cargo's build of it, and `blaze test .` has not passed.

- The exception covers building and testing blaze's own crates on x86_64, and nothing else.
- No code in blaze may run rustc or cargo because of it.
- It ends when a blaze built this way builds, checks and tests blaze on x86_64. Delete this
  paragraph then.

**Blaze builds blaze (2026-12-29).** `blaze build --release -p blaze-cli --bin blaze` from an empty
store: 5,655 s on 4 cores, a store of about 40 GB, a 767 MB executable with no unbuilt function.
`blaze-launcher` (168 s) and `blaze-fact-shim` (291 s) build after it. With those three alone,
hello-world checks, builds, runs and tests, `blaze test crates/blaze-hex` passes its 10 tests, and
all 50 programs `harness/programs/` then held passed, built and by `blaze run` (raise its time limits: 55
minutes). Until 2026-12-29 a launcher built by blaze could not run or test a program.
`blaze check .` of blaze from an empty store (2026-12-28): 970–1,251 s, 12.3 GB anonymous at its
peak (the kernel kills at about 13.8), no errors, one item not checked (`pattern_type!(..)` as a
type argument, in a test of blaze-text). The 2026-12-15 and later figures below are history.

Known gaps, as found in the tree:

- **hello-world runs on x86_64 (2026-11-30, `4fbab2d73`).** `blaze build --release` of
  `println!("hello {}", 2 + 2)` writes an x86-64 PIE that prints `hello 4` and exits 0, with
  either panic strategy. Unwinding works: a panic under `catch_unwind` runs its drops and is
  caught, and an uncaught one exits 101. The executable has a `.symtab`, so gdb and `nm` name
  its functions. Functions the Sota x86-64 selector refuses become unbuilt stubs, which print
  their reason and exit 125 when called (`strings <exe> | grep 'called unbuilt function'`).
  hello builds with no stubs (2026-12-07): 128-bit vector `shuffle` (gathered through the red
  zone on baseline SSE2) and `pause` (`llvm.x86.sse2.pause`) are built now, as are memchr's
  `static FN`, vector `bitmask`, and i128 parameters and arithmetic.

  Other gaps: compound parameters, non-C conventions, explicit tail calls of stacked
  arguments, and no x86-64 decoder, so `no_address_word` checks only the site forms. The
  design and the gap table are in `docs/v2/plan/design/x86-64.md`.
- **`blaze run` and `blaze test` work on x86_64 (2026-11-30).** The dev path places Sota's
  x86-64 records in the launcher's process (blaze-code `place`, the launcher's x86-64 stubs,
  thunks, resolver and thread-local root). Build the launcher beside blaze:
  `cargo +"$(cat pins/toolchain)" build --locked --release -p blaze-launcher` (a `--bin blaze`
  build skips it). A test project's plain, `#[should_panic]` and failing tests are reported
  as such. `blaze test crates/blaze-hex` (2026-12-16): 9 pass, 1 not built (an
  i128 used by an operation the selector has no form for). With `RUST_BACKTRACE=1` a failing test takes about 20 s and its backtrace
  prints no frames (not traced yet).
- **CI and the release run on GitHub's x86_64 Linux runners (2026-11-30).** `.github/actions/blaze`
  builds blaze, blaze-launcher and blaze-fact-shim from the checkout with cargo (the interim
  exception) and cuts the toolchain shelf, refusing a `PINNED` the cut does not reproduce (re-cut
  it after `library/` or bstd's crates change, then commit it). The merge gate
  (`.github/workflows/blaze.yaml`) runs the hello-world smoke and the x86-64 port's cargo tests;
  not `blaze test .`, which the selector's gaps keep red, nor `blaze check .`, which takes most
  of a 16 GB machine. Since 2026-12-15 a cold `blaze check .` of blaze finishes on 4 cores and
  15 GB (about 500 s after the scripts are built; 120 errors, 144 warnings; exit 1). Since
  2026-12-16 it peaks at 9.0–9.2 GB anonymous memory (13.6–14.3 GB footprint with file pages)
  against the kernel's kill at about 13.9 GB anonymous (`agents/feature-requests.md`,
  "Measured (2026-12-15, runs `fs1`", to `fs22`). The peak is at the end of Bodies: the
  request arena (the engine's reader index, cells and read pool, each counted in the profile's
  "tail request arena" line) and about 1.4 GB of heap made in Heads, 0.33 GB of it the crate
  listings. Those runs left about 31,000 bodies unchecked behind failed scripts. Since
  x86-64 vector shifts were built (2026-12-16), blaze-cli's and blaze-emit's scripts run, about
  28,000 more bodies are checked. A save over a stored answer then made every changed
  entry before running a page, and was killed for memory at the end of Lints (run `shr1`).
  Since 2026-12-17 it makes 4096 pages' entries at a time (`DELTA_RANGE_PAGES`). Runs
  `range1`–`range3` saved with no kill (`query` at most 3.1 GB), but each filled the
  session's disk and stored no answer (feature-requests). From an empty store (2026-12-19) a
  cold run stores its answer (store 26 GB). The next run over it, with nothing edited, is
  killed early in Lints with `api` at 11.5 GB (run `warm1`). Traced (feature-requests,
  2026-12-19): no rerun found the last answer, because the background gc's LRU eviction
  dropped any answer over 9 GiB. Since `e3567820` the last-written roots are kept, and a
  no-edit rerun uses the answer: 19 s, 7.9 GB peak. Over an answer of the same binary
  (2026-12-19, runs `re4`, `re5`) a no-edit rerun takes about 5 s and rewrites 1 page: it
  reruns hyperion-flecs-c's failed script, which stays owed. 4 of 6 full runs were killed within 10 s of Lints ending, in the save: the
  request arena kept 6.2 GB resident, 5.1 GB of it the engine's live answer, and the save's
  arena added 1–3 GB (run `census1`). Since `6f259aa7` (2026-12-20) the save makes 1024
  pages' entries at a time: its arena holds at most 0.46 GB live instead of 1.65, and the
  save's anonymous peak fell from 9.04 to 7.36–7.59 GB, below Bodies' 8.47–8.86. Six full
  runs over another binary's answer then had no kill, with a peak 5.0 GB under the kill line
  (runs `step1a`, `alt1B`–`alt5B`, `docs/v2/plan/design/spill-answer-by-phase.md`), so the
  spec's steps 2 and 3 are not built. A full save also
  grows the store by about 20 GB to write 10 GB of pages; the gc frees the old answer over
  two runs. Traced (run `grow1`): 11.0 GB are the command's records, put in 331 commits of
  32 MiB. Past 128 open segments, each foreground commit also runs a tiered merge
  (`AUTO_TIER_MERGE_FG`), which copied 8.2 GB during the save (feature-requests). Since
  2026-12-20 the save's pages commit past 1 GiB (`PAGE_COMMIT_BYTES`), so its segments are
  born closed and nothing merges them, and the detached gc waits out `GRACE_NS` and unlinks
  what it retired before it exits. Run `grow4`: store 16.9 GB before, 32.3 GB at its peak
  (11 GB of it the new answer's pages beside the old), 15.2 GB about 70 s after the command;
  Bodies 8.81 GB anonymous, the save 8.30 GB. Five more full runs over `45b00d20` (`stop1`–
  `stop5`): no kill, Bodies at most 9.22 GB, the save at most 8.35 GB, the store 15.2–15.4 GB
  90 s after each. Since 2026-12-24 every waiting result's reads are pool ids, fresh arena
  blocks from 1 MiB up are resident by touch, and the heap is trimmed at each phase's end:
  Bodies peaks at 6.88–7.23 GB and the save, now the highest, at 7.59–7.75 GB (runs `ids1`–
  `ids3`).
  GitHub Actions must be enabled on the
  repository (Settings, Actions) for any of it to run. `release.yaml` builds
  `x86_64-unknown-linux-gnu` only and publishes to this repository's GitHub Releases (upstream's
  R2 bucket is not written); `site/install.sh` installs from there. `llvm.yaml` runs by hand
  only (its publish writes upstream's R2).
- **Reference and Fast are arm64-only.** Code generation passes through one seam
  (`crates/blaze-tier/src/seam.rs`) with four tiers:
  - Reference (`crates/blaze-emit/src/tier.rs`) and Fast, the copy-and-patch JIT tier
    (`crates/blaze-emit/src/compose/fast.rs`), both refuse any machine but `Arch::Arm64`.
  - Sota has an x86-64 emitter (`crates/blaze-emit/src/sota/x86_64.rs`, `enc_x64.rs`), and
    `crates/blaze-tier/src/route.rs` routes both architectures to it.
  - Optimized is the LLVM tier.
- **The ELF writer takes both architectures** (`ElfArch` in `crates/blaze-export/src/elf.rs`),
  and so does `native_so.rs` (a native image's shared object).
- **A real project builds and runs (2026-11-30): `chriswmann/ccsbl`** (clap, strum, thiserror,
  tracing, tempfile; 56 crates). `blaze build --release` writes a 16 MB executable (37,265
  functions, 4 stubs then: `concat_swizzle`'s vector `shuffle`, built since 2026-12-07) whose scripts and error paths behave
  as its README says; `blaze run` runs it, and `blaze test` passes its 44 tests. The export
  LTO path stops the build at the first function the x86-64 selector refuses (no stub there),
  so a project's reached code must all be in the selector.
- **x86-64 `asm!` is partly built (2026-12-09).** Sota's x86-64 selector takes operands in
  caller-saved general and xmm registers, and the Intel-syntax forms of blaze-sys's `syscall`,
  std_detect's `cpuid`, crossbeam's locked `or` and libm's `sqrt` and `fma`
  (`crates/blaze-emit/src/sota/asm_x64.rs`). It refuses by name: `naked_asm!`, memory operands
  other than `[reg]`, labels, AT&T syntax and the wider vector classes
  (`docs/v2/plan/design/x86-64.md`).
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
- **Proc macros:** compiled to wasm64 (`crates/blaze-cli/src/wasm64_compile.rs`,
  `blaze-export/src/wasm64.rs`) and run sandboxed under Wasmtime. **Build scripts** run native
  on this fork (D235, above); the wasm build-script path stays only until native runs answer
  every question it does.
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
