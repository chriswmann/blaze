//! D112 interim: the multi-call fact shim, the one seam by which a NATIVE build script's
//! machine probes (`sw_vers -productVersion`, `pkg-config --libs ..`) are answered from the
//! command's fact pins, as the wasm path answers them ([`crate::facts`]). Main's ruling for
//! brief N7 (2026-11-16): a probe is answered from the pins, never by granting the machine's
//! own tool; a question not in the table is refused by name; exec interposition under Seatbelt
//! is not wanted.
//!
//! The native runner (blaze-proc-macro `native_facts`) makes, per run, a folder holding
//! `bin/<program>` for each of [`PROGRAMS`] (links to the one shim binary, first on the
//! script's `PATH`), the [`PINS_FILE`] it writes from the command's pins ([`encode_pins`]),
//! and a writable `log/` where the shim appends each question ([`log_entry`]). The shim
//! (blaze-cli's `blaze-fact-shim` binary, its IO in blaze-proc-macro's `native_facts::shim_main`)
//! dispatches on its `argv[0]`, answers ONLY
//! from that pins file, and exits [`REFUSED_CODE`] naming the program and its arguments on
//! standard error for anything else: it never falls through to the machine's tool. The runner
//! reads the log back ([`log_entries`]) and files each question as one of the run's READS
//! (its subject [`crate::facts::subject`]'s form, its digest worked out again by blaze from
//! the pins), so the record's validity covers exactly the facts the script asked.
//!
//! The list of programs is the facts table's own: the programs [`crate::facts::question`]
//! answers a form of, but the C compilers (a native script runs the pinned clang by its
//! absolute path; a compiler name on `PATH` would shadow nothing the runner sets). `uname` and
//! `xcrun` have no row in the facts table today, so they are not linked: a script spawning
//! them gets the sandbox's refusal as before. A row added to facts.rs is linked by adding its
//! program here (the test below holds every name to a form `question` answers).
//!
//! INTERIM (D112): the shim exists only while native scripts run outside the deterministic
//! sandbox; every record of a native run stays local (marked `host-tool` or not, never offered
//! to a shared cache). Sans-IO: the binary and the runner do the IO.
#![blaze::sans_io]

use blaze_ids::ContentId;
use blaze_own::{AString, AVec, Alloc, String, Vec};
use blaze_text::{PutDisplay as _, Writes as _};

use crate::{
    facts::{self, Pins},
    probe, probe_ask,
};

/// The programs the shim answers as from the fact pins, by `argv[0]`'s last component. Sorted.
pub const PROGRAMS: [&str; 3] = ["pkg-config", "pkgconf", "sw_vers"];

/// The programs the shim answers as from the run's key's answers ([`ANSWERS_FILE`]: the pinned
/// nightly's version text and the side's probe table, `probe::answers_id` in the run's key, as
/// the wasm path answers them, spawn_route.rs `Route::Rustc` and `Route::CargoVersion`). Their
/// questions are no reads: the key already holds every answer they can get (D235). Sorted.
pub const KEYED: [&str; 2] = ["cargo", "rustc"];

/// Under the run's facts folder: the keyed answers' file ([`encode_answers`]).
pub const ANSWERS_FILE: &str = "answers";

const ANSWERS_HEAD: &str = "blaze rustc answers 1\n";

/// The shim binary's file name.
pub const SHIM_NAME: &str = "blaze-fact-shim";

/// The variable naming the run's facts folder (the runner sets it in the script's
/// environment; children inherit it).
pub const FOLDER_VAR: &str = "BLAZE_FACT_SHIM_RUN";

/// Under the run's facts folder: the links, the pins file, the log folder and the log.
pub const BIN_DIR: &str = "bin";
pub const PINS_FILE: &str = "pins";
pub const LOG_DIR: &str = "log";
pub const LOG_FILE: &str = "asked";

/// The exit code of a refused question (a shell's "command not found", so a script that
/// checks the code sees no answer).
pub const REFUSED_CODE: i32 = 127;

const PINS_HEAD: &str = "blaze fact pins 1\n";
const NO_PINS: &str = "blaze fact pins none\n";
const FIELDS: [&str; 3] = ["clang_version_text", "macos_product_version", "macos_build_version"];

/// Why the pins file or the log cannot be read: each names the file's part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShimError {
    /// The pins file does not start with either head.
    PinsHead,
    /// A field of the pins file is missing, out of order, or its length is wrong.
    PinsField { field: &'static str },
    /// Bytes after the last field.
    PinsTrailing,
    /// A log entry with no kind byte, no NUL end, or a subject not UTF-8.
    LogEntry { at: usize },
    /// The answers file has no head, no `host` line, or a row that is not `<64 hex> <0|1>`,
    /// sorted: the line's byte offset.
    Answers { at: usize },
}

impl core::fmt::Display for ShimError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ShimError::PinsHead => write!(f, "the fact shim's {PINS_FILE} file has no `blaze fact pins` head (D112)"),
            ShimError::PinsField { field } => write!(f, "the fact shim's {PINS_FILE} file: field `{field}` is missing or malformed (D112)"),
            ShimError::PinsTrailing => write!(f, "the fact shim's {PINS_FILE} file has bytes after its last field (D112)"),
            ShimError::LogEntry { at } => write!(f, "the fact shim's {LOG_DIR}/{LOG_FILE}: entry at byte {at} is malformed (D112)"),
            ShimError::Answers { at } => write!(f, "the fact shim's {ANSWERS_FILE} file: the line at byte {at} is malformed (D235)"),
        }
    }
}

/// The pins file's text: [`NO_PINS`] when the command has none (each question is then refused
/// by name), else the head and each field as `<name> <byte length>\n<value>\n`.
pub fn encode_pins(pins: Option<&Pins<'_>>, out: &mut AString<'_>) {
    let Some(pins) = pins else {
        out.push_str(NO_PINS);
        return;
    };
    out.push_str(PINS_HEAD);
    let values = [pins.clang_version_text, pins.macos_product_version, pins.macos_build_version];
    for (name, value) in FIELDS.iter().zip(values) {
        out.push_str(name);
        out.push(' ');
        push_decimal(value.len(), out);
        out.push('\n');
        out.push_str(value);
        out.push('\n');
    }
}

fn push_decimal(mut n: usize, out: &mut AString<'_>) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for d in &digits[at..] {
        out.push(*d as char);
    }
}

/// The pins a pins file holds; `None` for the no-pins file.
pub fn decode_pins(text: &str) -> Result<Option<Pins<'_>>, ShimError> {
    if text == NO_PINS {
        return Ok(None);
    }
    let mut rest = text.strip_prefix(PINS_HEAD).ok_or(ShimError::PinsHead)?;
    let mut values: [&str; 3] = [""; 3];
    for (slot, field) in values.iter_mut().zip(FIELDS) {
        let bad = ShimError::PinsField { field };
        let (line, after) = rest.split_once('\n').ok_or(bad)?;
        let (name, len) = line.split_once(' ').ok_or(bad)?;
        if name != field {
            return Err(bad);
        }
        let len: usize = len.parse().map_err(|_| bad)?;
        *slot = after.get(..len).ok_or(bad)?;
        rest = after.get(len..).and_then(|r| r.strip_prefix('\n')).ok_or(bad)?;
    }
    if !rest.is_empty() {
        return Err(ShimError::PinsTrailing);
    }
    Ok(Some(Pins { clang_version_text: values[0], macos_product_version: values[1], macos_build_version: values[2] }))
}

/// The keyed answers a run's shim reads ([`ANSWERS_FILE`]): the run's host (rustc's default
/// target and `-vV`'s `host:` line) and its side's probe table rows, sorted by key.
#[derive(Debug, PartialEq, Eq)]
pub struct Answers<'t, 'a> {
    pub host: &'t str,
    pub rows: AVec<'a, (ContentId, bool)>,
}

/// The answers file's text for a run on `host` with `table`: the head, `host <triple>`, then
/// each row as `<key hex> <0|1>`, in the table's (sorted) order.
pub fn encode_answers(host: &str, table: &probe::Table<'_>, out: &mut AString<'_>) {
    out.push_str(ANSWERS_HEAD);
    out.push_str("host ");
    out.push_str(host);
    out.push('\n');
    for row in table.rows {
        out.hex_bytes(&row.key.0).str(if row.accepted { " 1\n" } else { " 0\n" });
    }
}

/// The answers [`encode_answers`] wrote; anything else is refused at the line it breaks.
pub fn decode_answers<'t, 'a>(text: &'t str, alloc: Alloc<'a>) -> Result<Answers<'t, 'a>, ShimError> {
    let rest = text.strip_prefix(ANSWERS_HEAD).ok_or(ShimError::Answers { at: 0 })?;
    let mut at = ANSWERS_HEAD.len();
    let (line, mut rest) = rest.split_once('\n').ok_or(ShimError::Answers { at })?;
    let host = line.strip_prefix("host ").filter(|host| !host.is_empty()).ok_or(ShimError::Answers { at })?;
    at += line.len() + 1;
    let mut rows: AVec<'a, (ContentId, bool)> = Vec::new_in(alloc);
    while !rest.is_empty() {
        let bad = ShimError::Answers { at };
        let (line, after) = rest.split_once('\n').ok_or(bad)?;
        let (hex, accepted) = line.split_once(' ').ok_or(bad)?;
        let key = ContentId(blaze_hex::decode_array::<32>(hex.as_bytes()).map_err(|_| bad)?);
        let accepted = match accepted {
            "1" => true,
            "0" => false,
            _ => return Err(bad),
        };
        if let Some(&(last, _)) = rows.last()
            && last >= key
        {
            return Err(bad);
        }
        rows.push((key, accepted));
        at += line.len() + 1;
        rest = after;
    }
    Ok(Answers { host, rows })
}

/// The shim's answer to `argv0 args..`, a program of [`KEYED`], from the run's `answers`:
/// `rustc`'s version forms and try-compiles as the wasm path answers them
/// (blaze-proc-macro script_sandbox.rs `Route::Rustc`), `rustc --print target-features` and
/// `--print cfg` from the pinned answers ([`probe::print_target_features`], [`probe::print_cfg`]; `bootstrap` is the child's `RUSTC_BOOTSTRAP`, whose `-1`
/// makes the nightly print a stable release's cfgs), `cargo`'s version. A try-compile's
/// input is read by the driver through `input` (stdin, or a file under the working folder). A
/// question no answer covers is refused by name (rule 3): the run then fails naming it.
pub fn ask_keyed<'a>(
    argv0: &str,
    args: &[&str],
    answers: Option<&Answers<'_, '_>>,
    release: probe::Release,
    input: &mut dyn FnMut(probe_ask::Snippet<'_>) -> Result<AVec<'a, u8>, AString<'a>>,
    alloc: Alloc<'a>,
) -> Reply<'a> {
    let name = program_name(argv0);
    let mut subject = String::from_str_in(name, alloc);
    for arg in args {
        subject.push('\n');
        subject.push_str(arg);
    }
    let refuse = |subject: AString<'a>, why: &dyn Fn(&mut AString<'a>)| refused(name, args, "D235, rule 3", subject, why, alloc);
    let said = |code: i32, stdout: AString<'a>, stderr: AString<'a>, subject: AString<'a>| Reply { code, stdout, stderr, answered: true, subject };
    let Some(answers) = answers else {
        return refuse(subject, &|o| {
            o.str("the run's ").str(ANSWERS_FILE).str(" file was not given");
        });
    };
    match name {
        "cargo" if probe::is_cargo_version(name, args) => said(0, probe::cargo_version(alloc), String::new_in(alloc), subject),
        "cargo" => refuse(subject, &|o| {
            o.str("only cargo's version is answered; blaze runs no cargo (rule 1)");
        }),
        "rustc" => match probe_ask::classify(args, alloc) {
            Err(no) => refuse(subject, &|o| {
                o.str("argument ").int(no.at).str(" is not read: ").put_display(&no.why);
            }),
            Ok(probe_ask::Ask::Version { verbose }) => said(0, probe::version(verbose, answers.host, alloc), String::new_in(alloc), subject),
            Ok(probe_ask::Ask::Print { .. }) => match crate::probe_check::read_line(args, alloc) {
                Err(no) => refuse(subject, &|o| {
                    o.str("argument ").int(no.at).str(" of a `--print` line is not read: ").put_display(&no.why);
                }),
                Ok(crate::probe_check::Line::Print { what: crate::probe_check::PrintKind::Cfg, target }) => {
                    match probe::print_cfg(blaze_pins::ANSWERS_JSON, target.unwrap_or(answers.host), release, alloc) {
                        Ok(printed) => said(0, printed, String::new_in(alloc), subject),
                        Err(why) => refuse(subject, &|o| {
                            o.str("`--print cfg` for ").str(target.unwrap_or(answers.host)).str(": ").str(why.what());
                        }),
                    }
                }
                Ok(crate::probe_check::Line::Print { what: crate::probe_check::PrintKind::TargetFeatures, target }) => {
                    match probe::print_target_features(blaze_pins::ANSWERS_JSON, target.unwrap_or(answers.host), alloc) {
                        Ok(printed) => said(0, printed, String::new_in(alloc), subject),
                        Err(why) => refuse(subject, &|o| {
                            o.str("`--print target-features` for ").str(target.unwrap_or(answers.host)).str(": ").str(why.what());
                        }),
                    }
                }
                Ok(crate::probe_check::Line::Print { what, .. }) => refuse(subject, &|o| {
                    o.str("`--print ").str(what.text()).str("` is not answered yet (only `cfg` and `target-features` are)");
                }),
                Ok(_) => refuse(subject, &|o| {
                    o.str("a `--print` line read as another question");
                }),
            },
            Ok(probe_ask::Ask::Compile(compile)) => {
                let bytes = match input(compile.input) {
                    Ok(bytes) => bytes,
                    Err(why) => {
                        return refuse(subject, &|o| {
                            o.str("the try-compile's input: ").str(why.as_str());
                        });
                    }
                };
                let mut rows: AVec<'_, probe::Row> = Vec::with_capacity_in(answers.rows.len(), alloc);
                rows.extend(answers.rows.iter().map(|&(key, accepted)| probe::Row { key, accepted }));
                let answered = probe_ask::answer(&compile, answers.host, &bytes, &probe::Table { rows: &rows });
                match answered.verdict {
                    probe_ask::Verdict::Accepted(_) => said(0, String::new_in(alloc), String::new_in(alloc), subject),
                    probe_ask::Verdict::Rejected(rejection) => said(1, String::new_in(alloc), rejection.stderr(&compile, &bytes, alloc), subject),
                    probe_ask::Verdict::Unanswered(_) => refuse(subject, &|o| {
                        o.str("no pinned row answers this try-compile for ").str(answered.target).str(" (its key ").hex_bytes(&answered.key.0).byte(b')');
                    }),
                }
            }
        },
        _ => refuse(subject, &|o| {
            o.str("`").str(name).str("` is not a program the keyed answers cover (fact_shim::KEYED)");
        }),
    }
}

/// The reply refusing `name args..` under `ruling`: `stderr` names the question and `why`.
fn refused<'a>(name: &str, args: &[&str], ruling: &str, subject: AString<'a>, why: &dyn Fn(&mut AString<'a>), alloc: Alloc<'a>) -> Reply<'a> {
    let mut stderr = String::new_in(alloc);
    stderr.str(SHIM_NAME).str(": `").str(name);
    for arg in args {
        stderr.byte(b' ').str(arg);
    }
    stderr.str("` refused (").str(ruling).str("): ");
    why(&mut stderr);
    stderr.byte(b'\n');
    Reply { code: REFUSED_CODE, stdout: String::new_in(alloc), stderr, answered: false, subject }
}

/// What the shim prints and exits with for one question, and the log's subject.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply<'a> {
    pub code: i32,
    pub stdout: AString<'a>,
    pub stderr: AString<'a>,
    /// Whether it was answered from the pins (else refused with [`REFUSED_CODE`]).
    pub answered: bool,
    /// The question in [`facts::subject`]'s form (a form `question` does not read: the
    /// program's name, then one argument per line).
    pub subject: AString<'a>,
}

/// The program's name as the shim dispatches on it: `argv[0]`'s last component.
pub fn program_name(argv0: &str) -> &str {
    argv0.rsplit('/').next().unwrap_or(argv0)
}

/// The shim's answer to `argv0 args..` from `pins` (the run's pins file, decoded).
pub fn ask<'a>(argv0: &str, args: &[&str], pins: Option<&Pins<'_>>, alloc: Alloc<'a>) -> Reply<'a> {
    let name = program_name(argv0);
    let question = if PROGRAMS.contains(&name) { facts::question(name, args) } else { None };
    let subject = match &question {
        Some(fact) => facts::subject(fact, alloc),
        None => {
            let mut s = String::from_str_in(name, alloc);
            for arg in args {
                s.push('\n');
                s.push_str(arg);
            }
            s
        }
    };
    let refuse = |subject: AString<'a>, why: &dyn Fn(&mut AString<'a>)| refused(name, args, "D112 interim, rule 3", subject, why, alloc);
    let Some(fact) = question else {
        if !PROGRAMS.contains(&name) {
            return refuse(subject, &|o| {
                o.str("`").str(name).str("` is not a program the fact shim answers (fact_shim::PROGRAMS)");
            });
        }
        return refuse(subject, &|o| {
            o.str("not a question the pinned facts table answers (blaze_build_script::facts)");
        });
    };
    let Some(pins) = pins else {
        return refuse(subject, &|o| {
            o.str("no pinned fact: the command gave no fact pins (brief P)");
        });
    };
    match facts::answer(&fact, pins, alloc) {
        Ok(answer) => Reply { code: answer.code, stdout: answer.stdout, stderr: answer.stderr, answered: true, subject },
        Err(no) => refuse(subject, &|o| {
            o.put_display(&no);
        }),
    }
}

/// One log entry: `a` (answered) or `r` (refused), the subject, a NUL (an argument holds none).
pub fn log_entry(reply: &Reply<'_>, out: &mut AVec<'_, u8>) {
    out.push(if reply.answered { b'a' } else { b'r' });
    out.extend_from_slice(reply.subject.as_bytes());
    out.push(0);
}

/// The log's entries in the order written: (answered, subject).
pub fn log_entries<'l, 'a>(log: &'l [u8], alloc: Alloc<'a>) -> Result<AVec<'a, (bool, &'l str)>, ShimError> {
    let mut out = Vec::new_in(alloc);
    let mut at = 0;
    while at < log.len() {
        let bad = ShimError::LogEntry { at };
        let answered = match log[at] {
            b'a' => true,
            b'r' => false,
            _ => return Err(bad),
        };
        let end = log[at + 1..].iter().position(|b| *b == 0).ok_or(bad)? + at + 1;
        let subject = core::str::from_utf8(&log[at + 1..end]).map_err(|_| bad)?;
        out.push((answered, subject));
        at = end + 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use blaze_own::{String, Vec};

    use super::{PROGRAMS, REFUSED_CODE, ShimError, ask, decode_pins, encode_pins, log_entries, log_entry};
    use crate::facts::{Pins, question};

    const PINS: Pins<'static> = Pins { clang_version_text: "clang version 23.1.4\nTarget: arm64-apple-darwin\n", macos_product_version: "27.0.1", macos_build_version: "26A434" };

    /// The pins file round-trips (the clang text holds newlines), the no-pins file reads as
    /// none, and a damaged file is refused naming its field. Prints "pins file: round trip".
    #[test]
    fn the_pins_file_round_trips() {
        let alloc = blaze_own::testing::heap().alloc();
        let mut text = String::new_in(alloc);
        encode_pins(Some(&PINS), &mut text);
        assert_eq!(decode_pins(text.as_str()), Ok(Some(PINS)));
        let mut none = String::new_in(alloc);
        encode_pins(None, &mut none);
        assert_eq!(decode_pins(none.as_str()), Ok(None));
        let cut = &text.as_str()[..text.len() - 3];
        assert_eq!(decode_pins(cut), Err(ShimError::PinsField { field: "macos_build_version" }));
        println!("pins file: round trip");
    }

    /// N7: `sw_vers -productVersion` answers the pinned version; with no pins it is refused
    /// with 127 naming the program and its argument; a form the table lacks is refused by name;
    /// the log keeps both kinds with their subjects. Prints "fact shim: sw_vers answered 27.0.1;
    /// no pins: 127 by name".
    #[test]
    fn sw_vers_is_answered_from_the_pins_and_refused_without_them() {
        let alloc = blaze_own::testing::heap().alloc();
        let reply = ask("/run/bin/sw_vers", &["-productVersion"], Some(&PINS), alloc);
        assert_eq!((reply.code, reply.stdout.as_str(), reply.answered), (0, "27.0.1\n", true));
        assert_eq!(reply.subject.as_str(), "sw_vers\n-productVersion");
        let refused = ask("sw_vers", &["-productVersion"], None, alloc);
        assert_eq!((refused.code, refused.answered, refused.stdout.as_str()), (REFUSED_CODE, false, ""));
        assert!(refused.stderr.as_str().contains("`sw_vers -productVersion` refused"), "{}", refused.stderr.as_str());
        let odd = ask("sw_vers", &["-productVersion", "-buildVersion"], Some(&PINS), alloc);
        assert_eq!(odd.code, REFUSED_CODE);
        let uname = ask("uname", &["-r"], Some(&PINS), alloc);
        assert!(uname.stderr.as_str().contains("not a program the fact shim answers"), "{}", uname.stderr.as_str());

        let mut log = Vec::new_in(alloc);
        log_entry(&reply, &mut log);
        log_entry(&refused, &mut log);
        let entries = log_entries(&log, alloc).expect("a whole log");
        assert_eq!(&*entries, &[(true, "sw_vers\n-productVersion"), (false, "sw_vers\n-productVersion")]);
        assert_eq!(log_entries(b"xsw_vers\0", alloc).err(), Some(ShimError::LogEntry { at: 0 }));
        println!("fact shim: sw_vers answered 27.0.1; no pins: 127 by name");
    }

    /// D235: a native script's `rustc` and `cargo` are answered from the run's keyed answers as
    /// the wasm path answers them: `-vV` names the host, `cargo -V` the pinned cargo, anyhow's
    /// pinned try-compile is accepted by the table's row. CONTROL (rule 23): with the rows
    /// taken away, the same try-compile is refused by name, never guessed. The answers file
    /// round-trips. Prints "keyed: rustc -vV host x86_64-unknown-linux-gnu; anyhow probe 0,
    /// without rows 127".
    #[test]
    fn rustc_and_cargo_are_answered_from_the_keyed_answers() {
        let alloc = blaze_own::testing::heap().alloc();
        let host = "x86_64-unknown-linux-gnu";
        let rows = crate::probe::pinned_rows(host, crate::pinned::TEMPO, alloc);
        let table = crate::probe::Table { rows: &rows };
        let mut text = String::new_in(alloc);
        super::encode_answers(host, &table, &mut text);
        let answers = super::decode_answers(text.as_str(), alloc).expect("the answers file reads back");
        assert_eq!(answers.rows.len(), rows.len(), "every row round-trips");
        let mut no_input = |_: crate::probe_ask::Snippet<'_>| Err(String::from_str_in("no input", alloc));
        let version = super::ask_keyed("/run/bin/rustc", &["-vV"], Some(&answers), crate::probe::Release::Nightly, &mut no_input, alloc);
        assert_eq!((version.code, version.answered), (0, true), "rustc -vV is answered");
        assert!(version.stdout.as_str().contains("host: x86_64-unknown-linux-gnu\n"), "-vV names the host");
        let cargo = super::ask_keyed("cargo", &["-V"], Some(&answers), crate::probe::Release::Nightly, &mut no_input, alloc);
        assert_eq!((cargo.code, cargo.answered), (0, true), "cargo -V is answered");

        let anyhow = crate::pinned::TEMPO.iter().find(|known| known.probe.starts_with("anyhow")).expect("anyhow's pinned probe");
        let mut args = Vec::new_in(alloc);
        args.extend_from_slice(anyhow.args);
        args.push("-");
        let mut snippet = |_: crate::probe_ask::Snippet<'_>| {
            let mut bytes = Vec::new_in(alloc);
            bytes.extend_from_slice(anyhow.snippet.as_bytes());
            Ok(bytes)
        };
        let probed = super::ask_keyed("rustc", &args, Some(&answers), crate::probe::Release::Nightly, &mut snippet, alloc);
        assert!(anyhow.accepted, "anyhow's pinned probe is an accepted one");
        assert_eq!((probed.code, probed.answered), (0, true), "the pinned try-compile is answered");
        let empty = super::Answers { host, rows: Vec::new_in(alloc) };
        let unanswered = super::ask_keyed("rustc", &args, Some(&empty), crate::probe::Release::Nightly, &mut snippet, alloc);
        assert_eq!((unanswered.code, unanswered.answered), (REFUSED_CODE, false), "CONTROL: no rows, refused");
        println!("keyed: rustc -vV host {host}; anyhow probe {}, without rows {}", probed.code, unanswered.code);
    }

    /// `rustc --print target-features` is the pinned rustc's text whole: its first section, up to
    /// the blank line, holds the features rustc names (`avx2`) and none only its back end does
    /// (`fast-hops`), which is what cpufeatures 0.3.2's script reads from it. CONTROL: a target with no recorded list is refused by name.
    #[test]
    fn print_target_features_is_what_the_pinned_rustc_prints() {
        let alloc = blaze_own::testing::heap().alloc();
        let host = "x86_64-unknown-linux-gnu";
        let answers = super::Answers { host, rows: Vec::new_in(alloc) };
        let mut no_input = |_: crate::probe_ask::Snippet<'_>| Err(String::from_str_in("no input", alloc));
        let mut ask = |args: &[&str]| super::ask_keyed("rustc", args, Some(&answers), crate::probe::Release::Nightly, &mut no_input, alloc);
        let printed = ask(&["--print", "target-features", "--target", host]);
        assert!((printed.code, printed.answered) == (0, true), "{}", printed.stderr.as_str());
        let text = printed.stdout.as_str();
        assert!(text.starts_with("Features supported by rustc for this target:\n") && text.ends_with('\n'), "{text}");
        let named = |name: &str| {
            text.lines().skip(1).take_while(|line| !line.trim().is_empty()).filter_map(|line| line.split_whitespace().next()).any(|it| it == name)
        };
        assert!(named("avx2") && named("aes") && !named("fast-hops"), "{text}");
        assert!(text.contains("\n    fast-hops"), "a back end's own feature is in the second section: {text}");
        assert!(ask(&["--print", "target-features"]).stdout.as_str() == text, "with no `--target`, the host's");
        for target in ["wasm32-unknown-unknown", "riscv64gc-unknown-linux-gnu"] {
            let refused = ask(&["--print", "target-features", "--target", target]);
            assert!((refused.code, refused.answered) == (REFUSED_CODE, false), "CONTROL: {target} answered");
        }
    }

    /// `rustc --print cfg` is what the pinned rustc prints (its output on x86_64 Linux, quoted
    /// whole as captured on 2026-12-08), for the host when no `--target` is given and for the
    /// one named; `RUSTC_BOOTSTRAP=-1` prints a stable release's (no nightly-only cfg, no
    /// `overflow_checks` or `ub_checks`). CONTROL: a flag that moves the cfgs (`-C
    /// target-feature`, `--cfg`), another `--print`, and a target with no pinned row are each
    /// refused by name, never answered as the plain line.
    #[test]
    fn print_cfg_is_what_the_pinned_rustc_prints() {
        const HOST_CFG: &str = "debug_assertions\nfmt_debug=\"full\"\noverflow_checks\npanic=\"unwind\"\nrelocation_model=\"pic\"\n\
target_abi=\"\"\ntarget_arch=\"x86_64\"\ntarget_endian=\"little\"\ntarget_env=\"gnu\"\ntarget_family=\"unix\"\n\
target_feature=\"fxsr\"\ntarget_feature=\"sse\"\ntarget_feature=\"sse2\"\ntarget_feature=\"x87\"\n\
target_has_atomic\ntarget_has_atomic=\"16\"\ntarget_has_atomic=\"32\"\ntarget_has_atomic=\"64\"\ntarget_has_atomic=\"8\"\ntarget_has_atomic=\"ptr\"\n\
target_has_atomic_load_store\ntarget_has_atomic_load_store=\"16\"\ntarget_has_atomic_load_store=\"32\"\ntarget_has_atomic_load_store=\"64\"\ntarget_has_atomic_load_store=\"8\"\ntarget_has_atomic_load_store=\"ptr\"\n\
target_has_atomic_primitive_alignment=\"16\"\ntarget_has_atomic_primitive_alignment=\"32\"\ntarget_has_atomic_primitive_alignment=\"64\"\ntarget_has_atomic_primitive_alignment=\"8\"\ntarget_has_atomic_primitive_alignment=\"ptr\"\n\
target_has_reliable_f128\ntarget_has_reliable_f16\ntarget_has_reliable_f16_math\ntarget_has_threads\ntarget_object_format=\"elf\"\n\
target_os=\"linux\"\ntarget_pointer_width=\"64\"\ntarget_thread_local\ntarget_vendor=\"unknown\"\nub_checks\nunix\n";
        const HOST_CFG_STABLE: &str = "debug_assertions\npanic=\"unwind\"\n\
target_abi=\"\"\ntarget_arch=\"x86_64\"\ntarget_endian=\"little\"\ntarget_env=\"gnu\"\ntarget_family=\"unix\"\n\
target_feature=\"fxsr\"\ntarget_feature=\"sse\"\ntarget_feature=\"sse2\"\n\
target_has_atomic=\"16\"\ntarget_has_atomic=\"32\"\ntarget_has_atomic=\"64\"\ntarget_has_atomic=\"8\"\ntarget_has_atomic=\"ptr\"\n\
target_has_atomic_primitive_alignment=\"16\"\ntarget_has_atomic_primitive_alignment=\"32\"\ntarget_has_atomic_primitive_alignment=\"64\"\ntarget_has_atomic_primitive_alignment=\"8\"\ntarget_has_atomic_primitive_alignment=\"ptr\"\n\
target_os=\"linux\"\ntarget_pointer_width=\"64\"\ntarget_vendor=\"unknown\"\nunix\n";
        let alloc = blaze_own::testing::heap().alloc();
        let host = "x86_64-unknown-linux-gnu";
        let answers = super::Answers { host, rows: Vec::new_in(alloc) };
        let mut no_input = |_: crate::probe_ask::Snippet<'_>| Err(String::from_str_in("no input", alloc));
        use crate::probe::Release::{Nightly, Stable};
        let mut ask = |args: &[&str], release| super::ask_keyed("rustc", args, Some(&answers), release, &mut no_input, alloc);
        for args in [&["--print", "cfg"][..], &["--print=cfg"], &["--print", "cfg", "--target", host]] {
            let printed = ask(args, Nightly);
            assert!((printed.code, printed.answered) == (0, true), "{args:?}: {}", printed.stderr.as_str());
            assert!(printed.stdout.as_str() == HOST_CFG, "{args:?}:\n{}", printed.stdout.as_str());
        }
        let stable = ask(&["--print", "cfg"], Stable);
        assert!(stable.stdout.as_str() == HOST_CFG_STABLE, "RUSTC_BOOTSTRAP=-1:\n{}", stable.stdout.as_str());
        let wasm = ask(&["--print", "cfg", "--target", "wasm32-unknown-unknown"], Nightly);
        assert!(wasm.code == 0 && wasm.stdout.as_str().contains("panic=\"abort\"\n") && wasm.stdout.as_str().contains("target_arch=\"wasm32\"\n"));
        for args in [
            &["--print", "cfg", "-C", "target-feature=+avx2"][..],
            &["--print", "cfg", "--cfg", "foo"],
            &["--print", "sysroot"],
            &["--print", "cfg", "--target", "riscv64gc-unknown-linux-gnu"],
        ] {
            let refused = ask(args, Nightly);
            assert!((refused.code, refused.answered) == (REFUSED_CODE, false), "CONTROL: {args:?} answered:\n{}", refused.stdout.as_str());
        }
        println!("print cfg: {} lines, {} stable", HOST_CFG.lines().count(), HOST_CFG_STABLE.lines().count());
    }

    /// The shim's programs are the facts table's own: each is read as a question by
    /// `facts::question` in some form, and no C compiler is among them. Prints "shim programs:
    /// pkg-config pkgconf sw_vers".
    #[test]
    fn every_shim_program_is_a_facts_row() {
        assert!(PROGRAMS.is_sorted());
        for program in PROGRAMS {
            let asked = question(program, &["--version"]).or(question(program, &["-productVersion"]));
            assert!(asked.is_some(), "{program}: no form of it is a pinned fact");
        }
        for compiler in ["cc", "clang", "gcc"] {
            assert!(!PROGRAMS.contains(&compiler));
        }
        println!("shim programs: {}", PROGRAMS.join(" "));
    }
}
