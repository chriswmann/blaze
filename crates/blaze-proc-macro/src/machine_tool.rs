//! D240: a program of this machine that a build script run as a module may start:
//! pyo3-build-config's script asks `python3` for its version and its library.
//!
//! Such a script runs inside the compile of what depends on it (a proc macro, a host script),
//! so what the program answered is in the compiled module, and what the program read is an input
//! of it (rule 21). The module's key is made before the compile, when no script has run. So the
//! program has an identity of its own, [`MachineTool::id`]: every file its row's `question`
//! (`pins/clang.json` `host_tools`) makes it read, each with its digest. The question is asked
//! once and its reads kept in the store ([`MachineTool::known`]); a later command answers each
//! again from the machine, and asks the question again only when one of them moved.
//!
//! A script's own question ([`MachineTool::ask`]) runs the program as a native script's tools
//! run (bstd `procs::hermetic`: its folders read-only, no network, every read traced), in an
//! empty folder that is gone after it. A file it reads that the identity does not hold is
//! refused by name: the key would not cover it. So are a look at the script's own folders
//! (which are in the module's memory, not on the machine), a file it leaves behind, and an
//! answer that names the folder it ran in.

use core::time::Duration;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    string::String,
    vec::Vec,
};

use blaze_build_script::host_tools::{HostTool, Place};
use blaze_ids::ContentId;
use blaze_own::Alloc;

use crate::{
    host_reads::{self, OPENED},
    script_sandbox::Read,
};

/// The folder of the store the tools' reads are kept in, a folder a row ([`row_id`]).
const KEPT: &str = "build-script/machine-tools";

/// What one run of a tool may take.
const DEADLINE: Duration = Duration::from_secs(120);

/// The bytes kept of each of its output streams.
const MOST_STREAM: u32 = 1 << 22;

/// One program of this machine as a script run as a module may start it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MachineTool {
    name: String,
    /// The path of its row, as the program is told its own (`argv[0]`).
    path: String,
    /// The folders its row grants, read-only.
    folders: Vec<String>,
    /// The programs its row lets it start.
    runs: Vec<String>,
    /// What its question read on this machine, by subject: its identity.
    reads: Vec<Read>,
    /// Where its runs' folders are made: [`KEPT`] of the store.
    work: PathBuf,
}

/// Why a tool gave no answer: each names the tool.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MachineToolError {
    /// Its row says nothing it could be known by (`question`).
    NoQuestion { tool: String },
    /// A file or folder of the run could not be read or made.
    Files { tool: String, path: String, why: String },
    /// Its run was not made, or was stopped.
    Run { tool: String, why: String },
    /// Its question ended otherwise than with 0: its error output's end.
    Question { tool: String, exit: String, stderr: String },
    /// A signal ended it.
    Signal { tool: String, signal: i32 },
    /// It read a file its identity does not hold.
    Unheld { tool: String, subject: String },
    /// It looked at a folder of the script's, which only the module's memory holds.
    Guest { tool: String, path: String },
    /// It left a file in the folder it ran in.
    Left { tool: String, file: String },
    /// It printed the folder it ran in.
    NamedFolder { tool: String },
}

impl core::fmt::Display for MachineToolError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoQuestion { tool } => write!(f, "`{tool}` has no `question` in {}, so its reads are not known before a script starts it", blaze_pins::CLANG_PATH),
            Self::Files { tool, path, why } => write!(f, "`{tool}`: {path}: {why}"),
            Self::Run { tool, why } => write!(f, "`{tool}` did not run: {why}"),
            Self::Question { tool, exit, stderr } => write!(f, "`{tool}` ended with {exit} when asked the question it is known by: {stderr}"),
            Self::Signal { tool, signal } => write!(f, "`{tool}` was ended by signal {signal}"),
            Self::Unheld { tool, subject } => write!(f, "`{tool}` read `{subject}`, which the question it is known by ({}) does not make it read: no key would hold it", blaze_pins::CLANG_PATH),
            Self::Guest { tool, path } => write!(f, "`{tool}` looked at {path}, a folder of the script's that is not on the machine"),
            Self::Left { tool, file } => write!(f, "`{tool}` left the file {file} in the folder it ran in"),
            Self::NamedFolder { tool } => write!(f, "`{tool}` printed the folder it ran in, which another run has not"),
        }
    }
}

impl core::error::Error for MachineToolError {}

/// What a run of a tool said.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Told {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The files it read, each held by the tool's identity.
    pub reads: Vec<Read>,
}

/// What a row makes its reads differ by: the program, what it may read and start, and the
/// question. Another row's records are not looked at.
fn row_id(row: &HostTool<'_>, question: &str) -> ContentId {
    let mut hash = blaze_ids::Hasher::new("blaze machine tool row 1");
    for part in [row.name, row.path, row.reads, row.runs, question] {
        hash.part(part.as_bytes());
    }
    hash.finish()
}

/// `reads` as a record holds them: `<digest, or - for nothing there> <subject>` a line.
fn written(reads: &[Read]) -> String {
    let mut out = String::new();
    for read in reads {
        match read.digest {
            Some(digest) => out.push_str(&blaze_hex::Hex(&digest.0).to_string()),
            None => out.push('-'),
        }
        out.push(' ');
        out.push_str(&read.subject);
        out.push('\n');
    }
    out
}

/// The reads of a record's `text`; `None` when a line is none [`written`] makes.
fn read_back(text: &str) -> Option<Vec<Read>> {
    text.lines()
        .map(|line| {
            let (digest, subject) = line.split_once(' ')?;
            let digest = match digest {
                "-" => None,
                hex => {
                    let mut bytes = [0u8; 32];
                    (hex.len() == 64 && blaze_hex::decode_into(hex.as_bytes(), &mut bytes) == Ok(32)).then_some(ContentId(bytes))
                        .map(Some)?
                }
            };
            Some(Read { subject: subject.to_owned(), digest })
        })
        .collect()
}

/// Whether every one of `reads` answers now what it answered then.
fn stand(reads: &[Read], alloc: Alloc<'_>) -> bool {
    reads.iter().all(|read| host_reads::answer(&read.subject, alloc).is_ok_and(|now| now == read.digest))
}

impl MachineTool {
    /// The tool of `row` as this machine has it now: from the store's records of its question's
    /// reads when one of them still stands whole, else its question asked and the reads kept.
    /// One this machine has not is known by that ([`MachineTool::is_there`]).
    pub fn known(row: &HostTool<'_>, store: &Path, alloc: Alloc<'_>) -> Result<MachineTool, MachineToolError> {
        let Some(question) = row.question.filter(|_| row.place == Place::Machine) else {
            return Err(MachineToolError::NoQuestion { tool: row.name.to_owned() });
        };
        let work = store.join(KEPT);
        let mut tool = MachineTool {
            name: row.name.to_owned(),
            path: row.path.to_owned(),
            folders: row.read_folders().map(str::to_owned).collect(),
            runs: row.run_paths().map(str::to_owned).collect(),
            reads: Vec::new(),
            work: work.clone(),
        };
        if !Path::new(row.path).exists() {
            tool.reads = Vec::from([Read { subject: [OPENED, row.path].concat(), digest: None }]);
            return Ok(tool);
        }
        let files = |path: &Path, why: &dyn core::fmt::Display| MachineToolError::Files { tool: row.name.to_owned(), path: path.display().to_string(), why: why.to_string() };
        let kept = work.join(blaze_hex::Hex(&row_id(row, question).0).to_string());
        let mut records: Vec<PathBuf> = match std::fs::read_dir(&kept) {
            Ok(entries) => entries.map(|entry| entry.map(|entry| entry.path())).collect::<Result<_, _>>().map_err(|why| files(&kept, &why))?,
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(why) => return Err(files(&kept, &why)),
        };
        records.retain(|path| path.extension().is_none());
        records.sort_unstable();
        for path in records {
            let text = std::fs::read_to_string(&path).map_err(|why| files(&path, &why))?;
            let reads = read_back(&text).ok_or_else(|| files(&path, &"not a record of a tool's reads"))?;
            if stand(&reads, alloc) {
                tool.reads = reads;
                return Ok(tool);
            }
        }
        let asked = tool.run(&[], &[], question.as_bytes(), &[], alloc)?;
        if asked.code != 0 {
            let stderr = String::from_utf8_lossy(&asked.stderr);
            let end: Vec<&str> = stderr.lines().rev().take(5).collect();
            return Err(MachineToolError::Question { tool: tool.name, exit: format!("exit {}", asked.code), stderr: end.into_iter().rev().collect::<Vec<_>>().join("; ") });
        }
        tool.reads = asked.reads;
        // Published by one rename under its own text's digest: two commands that ask at once
        // write the same file.
        let text = written(&tool.reads);
        let name = blaze_hex::Hex(&blaze_sha256::digest(text.as_bytes())).to_string();
        std::fs::create_dir_all(&kept).map_err(|why| files(&kept, &why))?;
        let staged = kept.join(format!("{name}.{}", std::process::id()));
        std::fs::write(&staged, &text).map_err(|why| files(&staged, &why))?;
        std::fs::rename(&staged, kept.join(name)).map_err(|why| files(&staged, &why))?;
        Ok(tool)
    }

    /// The tool's identity on this machine: its path and everything its question read.
    pub fn id(&self) -> ContentId {
        let mut hash = blaze_ids::Hasher::new("blaze machine tool 1");
        hash.part(self.name.as_bytes()).part(self.path.as_bytes()).part(written(&self.reads).as_bytes());
        hash.finish()
    }

    /// Its name, as a script starts it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether this machine has it. A script that starts one it has not is told that no program
    /// of the name is found, as the system tells it.
    pub fn is_there(&self) -> bool {
        !self.reads.iter().any(|read| read.digest.is_none() && read.subject.strip_prefix(OPENED) == Some(&self.path))
    }

    /// What it was known by, as reads of the script that looked for it.
    pub(crate) fn reads(&self) -> &[Read] {
        &self.reads
    }

    /// Whether a script that starts `program` starts this tool: its name, found by `PATH`, or
    /// its path.
    pub fn is(&self, program: &str) -> bool {
        program == self.name || program == self.path
    }

    /// What it answers a script that starts it with `args`, `env` (the child's whole
    /// environment, but for `PATH`, `HOME` and `TMPDIR`, which are the run's) and `stdin`;
    /// `guest` are the script's own folders.
    pub fn ask(&self, args: &[&str], env: &[(String, String)], stdin: &[u8], guest: &[&str], alloc: Alloc<'_>) -> Result<Told, MachineToolError> {
        let told = self.run(args, env, stdin, guest, alloc)?;
        match told.reads.iter().find(|read| self.reads.binary_search_by(|held| held.subject.as_str().cmp(&read.subject)).ok().is_none_or(|at| self.reads[at].digest != read.digest)) {
            Some(read) => Err(MachineToolError::Unheld { tool: self.name.clone(), subject: read.subject.clone() }),
            None => Ok(told),
        }
    }

    /// One run in a folder of its own, removed after it.
    fn run(&self, args: &[&str], env: &[(String, String)], stdin: &[u8], guest: &[&str], alloc: Alloc<'_>) -> Result<Told, MachineToolError> {
        let real = std::fs::canonicalize(&self.path).map_err(|why| self.files(&self.path, &why))?;
        let real = real.to_str().ok_or_else(|| self.files(&self.path, &"it leads to a path that is not UTF-8"))?;
        let folder = RunFolder::make(self)?;
        let at = folder.at.join("run");
        let at = at.to_str().ok_or_else(|| self.files(&"the store", &"its path is not UTF-8"))?;
        let input = folder.at.join("stdin");
        std::fs::write(&input, stdin).map_err(|why| self.files(&input.display(), &why))?;
        let input = std::fs::File::open(&input).map_err(|why| self.files(&input.display(), &why))?;
        let mut whole: BTreeMap<&str, &str> = env.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
        let beside = Path::new(&self.path).parent().and_then(Path::to_str).unwrap_or("/");
        whole.extend([("PATH", beside), ("HOME", at), ("TMPDIR", at)]);
        let env: Vec<(&str, &str)> = whole.into_iter().collect();
        confined(self, real, args, &env, &input, at, alloc, |ran| self.told(ran, real, at, guest, alloc))?
    }

    /// What the ended run `ran` of the program at `real` in the folder `at` said, once it is
    /// seen to have been one a key can cover.
    fn told(&self, ran: Ran<'_>, real: &str, at: &str, guest: &[&str], alloc: Alloc<'_>) -> Result<Told, MachineToolError> {
        let Ran { exit, stdout, stderr, traced } = ran;
        let code = match exit {
            bstd::procs::Exit::Exited(code) => code,
            bstd::procs::Exit::Signaled(signal) => return Err(MachineToolError::Signal { tool: self.name.clone(), signal }),
        };
        if let Some(path) = traced.iter().map(|read| read.path.as_str()).find(|path| guest.iter().any(|root| host_reads::under(path, root))) {
            return Err(MachineToolError::Guest { tool: self.name.clone(), path: path.to_owned() });
        }
        if let Some(left) = std::fs::read_dir(at).map_err(|why| self.files(&at, &why))?.next() {
            let file = left.map_err(|why| self.files(&at, &why))?.file_name().to_string_lossy().into_owned();
            return Err(MachineToolError::Left { tool: self.name.clone(), file });
        }
        if [stdout, stderr].into_iter().any(|said| said.windows(at.len()).any(|here| here == at.as_bytes())) {
            return Err(MachineToolError::NamedFolder { tool: self.name.clone() });
        }
        let mut reads: Vec<Read> = Vec::new();
        host_reads::host_reads(traced, &[at], &mut reads, alloc).map_err(|(path, why)| self.files(&path, &why.0))?;
        // The program itself, which the kernel opens and no traced call names.
        for path in [self.path.as_str(), real] {
            let subject = [OPENED, path].concat();
            let digest = host_reads::answer(&subject, alloc).map_err(|why| self.files(&path, &why.0))?;
            reads.push(Read { subject, digest });
        }
        reads.sort_unstable_by(|a, b| a.subject.cmp(&b.subject));
        reads.dedup_by(|a, b| a.subject == b.subject);
        if let Some(read) = reads.iter().find(|read| read.subject.contains('\n')) {
            return Err(self.files(&read.subject, &"a path with a line end, which no record of reads holds"));
        }
        Ok(Told { code, stdout: stdout.to_vec(), stderr: stderr.to_vec(), reads })
    }

    fn files(&self, path: &dyn core::fmt::Display, why: &dyn core::fmt::Display) -> MachineToolError {
        MachineToolError::Files { tool: self.name.clone(), path: path.to_string(), why: why.to_string() }
    }
}

/// The folder of one run: `stdin`, and the empty `run` the program starts in. Removed with it.
struct RunFolder {
    at: PathBuf,
}

impl RunFolder {
    fn make(tool: &MachineTool) -> Result<RunFolder, MachineToolError> {
        static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        // One name a run of this process; another process has another id.
        let at = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let at = tool.work.join(format!("run-{}-{at}", std::process::id()));
        let folder = RunFolder { at };
        let run = folder.at.join("run");
        // An ended process of the same id may have been stopped before it removed its own.
        match std::fs::remove_dir_all(&folder.at) {
            Ok(()) => {}
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => {}
            Err(why) => return Err(tool.files(&folder.at.display(), &why)),
        }
        std::fs::create_dir_all(&run).map_err(|why| tool.files(&run.display(), &why))?;
        Ok(folder)
    }
}

impl Drop for RunFolder {
    fn drop(&mut self) {
        // What a failed removal leaves is scratch no key or record names; the next run of this
        // name removes it, and says so when it cannot.
        let _ = std::fs::remove_dir_all(&self.at);
    }
}

/// An ended run.
struct Ran<'r> {
    exit: bstd::procs::Exit,
    stdout: &'r [u8],
    stderr: &'r [u8],
    traced: &'r [bstd::procs::hermetic::TracedRead<'r>],
}

/// `tool`'s program at `real` run confined and traced in the folder `at`, its standard input
/// the open file `input`; what `ended` makes of it.
#[cfg(target_os = "linux")]
#[expect(clippy::too_many_arguments, reason = "one run: the program, its arguments, environment and input, its folder, and what is made of it")]
fn confined<T>(
    tool: &MachineTool,
    real: &str,
    args: &[&str],
    env: &[(&str, &str)],
    input: &std::fs::File,
    at: &str,
    alloc: Alloc<'_>,
    ended: impl FnOnce(Ran<'_>) -> T,
) -> Result<T, MachineToolError> {
    use blaze_core::wait::Deadline;
    use blaze_roots::{Digest, Mount, Root, RootId, RootKind, Roots};
    use bstd::mem::TASK_FRAME;
    use bstd::procs::hermetic::{Capture, ClockSpec, Hermetic, HermeticCapOpts, HermeticOpts, HermeticSpec, HermeticStreams, Level, Program, ReportSpec};
    use std::os::fd::AsRawFd as _;

    use crate::native_script::{NATIVE_BUDGET, OutDir};

    let failed = |why: String| MachineToolError::Run { tool: tool.name.clone(), why };
    let digest = Digest(tool.id().0);
    let mut roots: Vec<Root<'_>> = Vec::new();
    let mut spellings: Vec<&str> = Vec::new();
    for folder in tool.folders.iter().filter(|folder| Path::new(folder.as_str()).is_dir()) {
        roots.push(Root { name: "a folder a machine's tool reads", kind: RootKind::Tree { tree: digest } });
        spellings.push(folder);
    }
    roots.push(Root { name: "the folder a machine's tool runs in", kind: RootKind::Output });
    spellings.push(at);
    let number = |at: usize| u8::try_from(at).map(RootId).map_err(|_| failed("more than 255 folders read".to_owned()));
    let output = number(roots.len() - 1)?;
    let mut mounts: Vec<Mount<'_>> = Vec::new();
    for (at, spelling) in spellings.iter().enumerate() {
        mounts.push(Mount { spelling: spelling.as_bytes(), root: number(at)? });
    }
    let roots = Roots::new(&roots).map_err(|why| failed(format!("its folders: {why:?}")))?;
    let mut started: Vec<String> = Vec::new();
    for program in &tool.runs {
        // One this machine has not, the tool finds none of either.
        if let Ok(real) = std::fs::canonicalize(program) {
            started.push(real.to_str().ok_or_else(|| tool.files(program, &"it leads to a path that is not UTF-8"))?.to_owned());
        }
    }
    started.sort_unstable();
    started.dedup();
    let helpers: Vec<&str> = started.iter().map(String::as_str).collect();
    let (world, _) = crate::record::native_world(Path::new(at)).map_err(|why| tool.files(&at, &why))?;
    let no_host = |missing: bstd::io::Missing| failed(format!("this machine gives no {}", missing.capability));
    let spawner = world.need_host().and_then(|host| host.spawner()).map_err(no_host)?;
    let clock = world.need_clock().map_err(no_host)?;
    let deadline = Deadline::after(clock.now().since_start(), DEADLINE);
    let cx = world.cx(DEADLINE.saturating_add(Duration::from_secs(60)), TASK_FRAME).map_err(|_| failed("its world stopped".to_owned()))?;
    let keep = Capture::Keep { most: MOST_STREAM };
    let spec = HermeticSpec::new(HermeticOpts {
        program: Program::Stored { name: &tool.name, digest, path: real },
        args,
        env,
        roots,
        mounts: &mounts,
        cwd: at,
        helpers: &helpers,
        helper_folders: &[],
        channels: &[],
        clock: ClockSpec::NeverAsks,
        seed: 0,
        budget: NATIVE_BUDGET.of(DEADLINE),
        deadline,
        streams: HermeticStreams { stdout: keep, stderr: keep },
        level: Level::Inputs,
        report: ReportSpec::WholeRoots,
    })
    .map_err(|error| failed(error.to_string()))?
    // It is told the path it was started by, as a search of `PATH` gives it: python3 finds its
    // library from it.
    .with_arg0(&tool.path)
    .with_stdin(blaze_sys::Fd::new(input.as_raw_fd()));
    let files = OutDir { root: output, folder: at, package_root: None };
    let ran = Hermetic::new(HermeticCapOpts { spawner, clock }).run_traced(&cx, &spec, &files, alloc).map_err(|error| failed(error.to_string()))?;
    Ok(ended(Ran { exit: ran.exit, stdout: &ran.stdout, stderr: &ran.stderr, traced: &ran.traced }))
}

/// No tracer here (macOS), so what the program read would be in no key: refused.
#[cfg(not(target_os = "linux"))]
fn confined<T>(tool: &MachineTool, _: &str, _: &[&str], _: &[(&str, &str)], _: &std::fs::File, _: &str, _: Alloc<'_>, _: impl FnOnce(Ran<'_>) -> T) -> Result<T, MachineToolError> {
    Err(MachineToolError::Run { tool: tool.name.clone(), why: "only Linux traces what a program reads (D235)".to_owned() })
}

#[cfg(all(test, target_os = "linux"))]
#[path = "machine_tool_tests.rs"]
mod tests;
