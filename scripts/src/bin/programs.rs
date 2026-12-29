//! programs: builds each program of `harness/programs` with a release blaze and compares what it
//! prints with its `expected.txt`. `DOC` below is what its usage error prints.
//!
//! Each program is a shape some real project needed and blaze once got wrong: refused, left as a
//! stub, or (`early-exit-drops`, `unsized-and-packed-drops`) built to code that lost a drop. The
//! smoke asks whether blaze works at all; this asks whether those stay right, on whichever target
//! the blaze under test builds for. `expected.txt` is what the Reference says, never a copy of a
//! run nobody read.

#![feature(allocator_api)]

/// What the usage error prints.
const DOC: &str = r#"programs: builds and runs each program of harness/programs, and compares its output.

    cargo +$(cat pins/toolchain) run --locked -q -p scripts --bin programs -- '{"blaze": "<release blaze>", "work": "<empty dir>"}'

    blaze     the release blaze under test (its launcher and fact shim beside it), required
    work      a directory the run may fill: absent or empty, required

Prints one line per program and exits 0 only when each builds with no unbuilt function, exits 0 and
prints its expected.txt, and prints the same by `blaze run`, unless it has a release-only.txt (which
says why); one with a refused.txt instead is checked, and must be refused with exactly
the errors that file lists (`<code> <file>:<line>`, in order of line). Each command runs with BLAZE_PROGRAM=first; a program with a
rebuilt.txt is then built again with BLAZE_PROGRAM=second, and must print that file. One with a
checked.txt (which says why) is checked before it is built, so the build finds its check's answers.
The home is <work>/home, with the machine's toolchain shelf linked in.
"#;

use std::{
    alloc::Global,
    path::{Path, PathBuf},
    time::Duration,
};

use blaze_script::{
    Value,
    child::{self, Ended},
    json,
};

/// Where the programs are, under the repository's root.
const PROGRAMS: &str = "harness/programs";
/// A cold build compiles std's part of the program too.
const BUILD_LIMIT: Duration = Duration::from_secs(600);
const RUN_LIMIT: Duration = Duration::from_secs(60);
/// What a function blaze did not build prints when called, held as text in the executable.
const UNBUILT: &[u8] = b"called unbuilt function";

fn at(path: &Path) -> impl FnOnce(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

/// Copies the folder `from` to `to`: a build writes its lock file and `.blaze` beside the source.
fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    let mut todo = vec![(from.to_owned(), to.to_owned())];
    while let Some((from, to)) = todo.pop() {
        std::fs::create_dir_all(&to).map_err(at(&to))?;
        for entry in std::fs::read_dir(&from).map_err(at(&from))? {
            let entry = entry.map_err(at(&from))?;
            let (source, target) = (entry.path(), to.join(entry.file_name()));
            if entry.file_type().map_err(at(&source))?.is_dir() {
                todo.push((source, target));
            } else {
                std::fs::copy(&source, &target).map_err(at(&source))?;
            }
        }
    }
    Ok(())
}

/// One end (`out` or `err`) of what a command logged at `log`.
fn logged(log: &Path, end: &str) -> Result<String, String> {
    let file = PathBuf::from(format!("{}.{end}", log.display()));
    std::fs::read(&file).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).map_err(at(&file))
}

/// Runs `argv` in `dir`, its output logged at `log`; `given` is the value of `BLAZE_PROGRAM`.
fn launch(argv: &[&Path], dir: &Path, home: &Path, given: &str, log: &Path, limit: Duration) -> Result<Ended, String> {
    let mut words = Vec::new_in(Global);
    words.extend(argv.iter().map(|word| word.display().to_string()));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let env = [("HOME", home.as_os_str()), ("PATH", path.as_os_str()), ("LANG", "C.UTF-8".as_ref()), ("BLAZE_PROGRAM", given.as_ref())];
    child::run_logged(&words, dir, &env, log, limit)
}

/// Runs `argv` in `dir`; its standard output, or how it failed with the tail of its errors.
fn step(argv: &[&Path], dir: &Path, home: &Path, given: &str, log: &Path, limit: Duration) -> Result<String, String> {
    let why = match launch(argv, dir, home, given, log, limit)? {
        Ended::Exited(run) if run.status == 0 => return logged(log, "out"),
        Ended::Exited(run) => format!("exited {}", run.status),
        Ended::TimedOut { after } => format!("timed out after {after:?}"),
    };
    let errors = logged(log, "err")?;
    let tail: Vec<&str> = errors.lines().rev().take(8).collect();
    Err(format!("{why}\n{}", tail.into_iter().rev().collect::<Vec<_>>().join("\n")))
}

/// The errors `blaze check` printed, as `refused.txt` writes them: `<id>  error[<code>]
/// <file>:<line>:<column>  <message>` gives `<code> <file>:<line>`.
fn errors_of(printed: &str) -> Vec<(u32, String)> {
    let mut found: Vec<(u32, String)> = printed
        .lines()
        .filter_map(|text| {
            let (code, rest) = text.split_once(" error[")?.1.split_once(']')?;
            let mut place = rest.split_whitespace().next()?.split(':');
            let (file, line) = (place.next()?, place.next()?.parse().ok()?);
            Some((line, format!("{code} {file}:{line}")))
        })
        .collect();
    found.sort();
    found
}

/// A program that must be refused: checked, its errors compared with `wanted`.
fn refused(blaze: &Path, dir: &Path, home: &Path, log: &Path, wanted: &str) -> Result<(), String> {
    match launch(&[blaze, "check".as_ref(), ".".as_ref()], dir, home, "first", log, BUILD_LIMIT)? {
        Ended::Exited(run) if run.status == 1 => {}
        Ended::Exited(run) => return Err(format!("the check exited {}, expected 1", run.status)),
        Ended::TimedOut { after } => return Err(format!("the check timed out after {after:?}")),
    }
    let found = errors_of(&logged(log, "out")?);
    if found.iter().map(|(_, error)| error.as_str()).eq(wanted.lines()) {
        return Ok(());
    }
    Err(format!("errors {:?}, expected {:?}", found.iter().map(|(_, error)| error).collect::<Vec<_>>(), wanted.lines().collect::<Vec<_>>()))
}

/// One program: built, held free of unbuilt functions, run and compared.
fn program(blaze: &Path, work: &Path, home: &Path, source: &Path, name: &str) -> Result<(), String> {
    let dir = work.join(name);
    copy_tree(source, &dir)?;
    let refusal = source.join("refused.txt");
    if refusal.exists() {
        let wanted = std::fs::read_to_string(&refusal).map_err(at(&refusal))?;
        return refused(blaze, &dir, home, &work.join(format!("{name}-check")), &wanted);
    }
    let expected = source.join("expected.txt");
    let expected = std::fs::read_to_string(&expected).map_err(at(&expected))?;
    if source.join("checked.txt").exists() {
        let argv = [blaze, "check".as_ref(), ".".as_ref()];
        step(&argv, &dir, home, "first", &work.join(format!("{name}-check")), BUILD_LIMIT).map_err(|why| format!("the check {why}"))?;
    }
    built(blaze, work, home, &dir, name, "first", &expected)?;
    let rebuilt = source.join("rebuilt.txt");
    if !rebuilt.exists() {
        return Ok(());
    }
    let expected = std::fs::read_to_string(&rebuilt).map_err(at(&rebuilt))?;
    built(blaze, work, home, &dir, name, "second", &expected).map_err(|why| format!("built again: {why}"))
}

/// The program `name` copied to `dir`, built with `BLAZE_PROGRAM` as `given`: it holds no unbuilt
/// function and prints `expected`.
fn built(blaze: &Path, work: &Path, home: &Path, dir: &Path, name: &str, given: &str, expected: &str) -> Result<(), String> {
    let exe = work.join(format!("{name}.exe"));
    let argv = [blaze, "build".as_ref(), "--release".as_ref(), "-o".as_ref(), &exe, ".".as_ref()];
    step(&argv, dir, home, given, &work.join(format!("{name}-build")), BUILD_LIMIT).map_err(|why| format!("the build {why}"))?;
    let bytes = std::fs::read(&exe).map_err(at(&exe))?;
    if bytes.windows(UNBUILT.len()).any(|window| window == UNBUILT) {
        return Err(format!("{} holds an unbuilt function (`strings` names it)", exe.display()));
    }
    let printed = step(&[&exe], dir, home, given, &work.join(format!("{name}-run")), RUN_LIMIT).map_err(|why| format!("the program {why}"))?;
    compared(&printed, expected)?;
    if dir.join("release-only.txt").exists() {
        return Ok(());
    }
    // The dev path: each function compiled on its first call, in the launcher's process.
    let argv = [blaze, "run".as_ref()];
    let printed = step(&argv, dir, home, given, &work.join(format!("{name}-dev")), BUILD_LIMIT).map_err(|why| format!("`blaze run` {why}"))?;
    compared(&printed, expected).map_err(|why| format!("`blaze run` {why}"))
}

/// Whether `printed` is `expected`; if not, the first line that differs.
fn compared(printed: &str, expected: &str) -> Result<(), String> {
    if printed == expected {
        return Ok(());
    }
    let (mut got, mut want) = (printed.lines(), expected.lines());
    let mut line = 1usize;
    loop {
        match (got.next(), want.next()) {
            (None, None) => return Err("printed its lines with other line ends".to_owned()),
            (a, b) if a == b => line += 1,
            (a, b) => return Err(format!("line {line}: printed {a:?}, expected {b:?}")),
        }
    }
}

fn run(text: &str) -> Result<bool, String> {
    let value = json::parse(text).map_err(|e| format!("the input is not JSON: {e}\n{DOC}"))?;
    let map = value.into_map().ok_or_else(|| format!("the input is a JSON object\n{DOC}"))?;
    if let Some((key, _)) = map.iter().find(|(key, _)| !["blaze", "work"].contains(key)) {
        return Err(format!("no field `{key}`\n{DOC}"));
    }
    let field = |name: &str| {
        let given = map.get(name).and_then(Value::as_str).ok_or_else(|| format!("field `{name}` is a path\n{DOC}"))?;
        std::path::absolute(given).map_err(at(Path::new(given)))
    };
    let (blaze, work) = (field("blaze")?, field("work")?);
    std::fs::create_dir_all(&work).map_err(at(&work))?;
    if std::fs::read_dir(&work).map_err(at(&work))?.next().is_some() {
        return Err(format!("{} is not empty", work.display()));
    }
    let home = work.join("home");
    let shelf = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?).join(".blaze/v2/toolchain");
    std::fs::create_dir_all(home.join(".blaze/v2")).map_err(at(&home))?;
    std::os::unix::fs::symlink(&shelf, home.join(".blaze/v2/toolchain")).map_err(at(&shelf))?;
    let programs = blaze_script::engine::root().join(PROGRAMS);
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&programs).map_err(at(&programs))? {
        let entry = entry.map_err(at(&programs))?;
        names.push(entry.file_name().into_string().map_err(|name| format!("{name:?}: a program's name is not UTF-8"))?);
    }
    names.sort_unstable();
    if names.is_empty() {
        return Err(format!("{} holds no program", programs.display()));
    }
    let mut all = true;
    for name in &names {
        match program(&blaze, &work, &home, &programs.join(name), name) {
            Ok(()) => println!("{name}: ok"),
            Err(why) => {
                all = false;
                println!("{name}: FAILED: {why}");
            }
        }
    }
    Ok(all)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.as_slice() {
        [text] => run(text),
        _ => Err(DOC.to_owned()),
    };
    match done {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(why) => {
            eprintln!("programs: {why}");
            std::process::exit(2);
        }
    }
}
