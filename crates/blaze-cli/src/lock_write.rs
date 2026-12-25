//! A workspace with no `Cargo.lock` (docs/v2/plan/design/lock-policy.md, rule 2): its versions
//! are chosen by blaze-resolve over crates.io's sparse index, `Cargo.lock` is written at its
//! root, and one line says so. The command then reads that lock as it reads any other, so
//! nothing past here knows it was made now.
//!
//! In CI (rule 1) a missing lock is refused instead: what a build there resolved would be known
//! to nobody. A workspace that reaches nothing outside itself needs no lock and gets none.
//!
//! The index is asked in rounds: blaze-resolve names every record it met and does not hold, they
//! are read together (a conditional request each, the last command's records under
//! `<home>/.blaze/v2/index` standing where the registry says they do), and it starts again.

#[cfg(feature = "fetch")]
use core::time::Duration;

use blaze_manifest::layout::{self, DepKind, Source};
use blaze_own::{Alloc, Vec};
use blaze_resolve::{Local, LocalDep, LocalFeature, Step, To, World};
use blaze_text::Writes as _;
use bstd::cx::Cx;
use bstd::fs::{Content, Dir, Durable, ReadWrite};
use bstd::mem::Frame;
use bstd::out::Out;
use bstd::path::Path;

use crate::CliError;
use crate::fetch::FetchEnv;

const LOCK: &str = "Cargo.lock";

/// Rounds one resolve may take: each goes at least one step deeper into the graph, whose depth
/// is far under this on any real workspace (rule 18).
const MOST_ROUNDS: usize = 256;

/// Why no lock was written, in words: the command's error.
type Words = blaze_own::String<blaze_own::SharedAlloc<'static>>;

fn refused(what: core::fmt::Arguments<'_>) -> CliError {
    let mut words: Words = blaze_own::String::new_in(blaze_own::SharedAlloc::global());
    let _ = core::fmt::Write::write_fmt(&mut words, what);
    CliError::LockUnresolved(words)
}

/// Whether `CI` or `TF_BUILD` says this is a CI job (lock-policy.md, rule 1).
pub(crate) fn in_ci(ci: Option<&str>, tf_build: Option<&str>) -> bool {
    ci.is_some_and(|it| !matches!(it, "" | "false" | "0")) || tf_build.is_some_and(|it| !it.is_empty())
}

/// Writes the workspace's `Cargo.lock` when it has none and needs one. With a lock there this is
/// one stat.
pub(crate) fn ensure(cx: &Cx, root: &Dir<ReadWrite>, env: &FetchEnv<'_>, ci: bool, err: &Out, frame: &Frame) -> Result<(), CliError> {
    let lock = Path::new(LOCK)?;
    if root.stat(cx, &lock)?.is_some() {
        return Ok(());
    }
    let cx = cx.span("lock: a workspace with no Cargo.lock");
    let erased = blaze_own::Erased::new(frame);
    let alloc = erased.handle();
    let mut rows = crate::sweep::Rows::new_in(frame);
    let stamps = crate::sweep::FromMeta::now(&env.clock);
    let mut root_text: &str = "";
    let laid = crate::units::read_layout(&cx, root, &stamps, &mut rows, frame, alloc, &mut |path, text| {
        if path == "Cargo.toml" {
            root_text = frame.alloc_str(text.unwrap_or(""));
        }
    })?;
    // What the layout refuses is a finding on the line it names, which the command itself gives.
    let Ok(units) = laid else { return Ok(()) };
    if !crate::graph::reaches_outside(&units) {
        return Ok(());
    }
    if ci {
        return Err(refused(format_args!("the workspace has no `Cargo.lock`, and in CI (`CI` or `TF_BUILD` is set) none is written: run blaze once outside CI and commit the file it writes")));
    }
    let crates_io_patched = patched(root_text, frame)?;
    let locals = locals_of(&units, crates_io_patched, frame)?;
    let rust = rust_of(&units, frame);
    let resolved = resolve(&cx, env, World { locals: locals.as_slice(), rust: rust.as_slice() }, frame)?;
    let text = blaze_resolve::lock_in(&resolved, alloc);
    root.publish(&cx, &lock, Content::bytes(text.as_str().as_bytes()), Durable::No)?;
    let newest = resolved.newest.unwrap_or("no known time");
    err.line(&cx, format_args!("blaze: wrote Cargo.lock: {} packages, index as of {newest} (commit it)", resolved.packages.len()))?;
    Ok(())
}

/// Whether the root's `[patch.crates-io]` names path packages. A patch of another kind, and
/// `[replace]`, are refused by name: a lock written without them would be of another workspace.
fn patched(root_text: &str, frame: &Frame) -> Result<bool, CliError> {
    let doc = blaze_toml::Document::parse_in(root_text, blaze_toml::Limits::CARGO, frame)
        .map_err(|error| refused(format_args!("no Cargo.lock was made: the root `Cargo.toml`: {error}")))?;
    if doc.root().get("replace").is_some() {
        return Err(refused(format_args!("no Cargo.lock was made: blaze does not resolve a `[replace]` table yet")));
    }
    let Some(sources) = doc.root().get("patch") else { return Ok(false) };
    let mut crates_io = false;
    for source in sources.children() {
        for entry in source.children() {
            if entry.get("path").is_none() {
                let (source, name) = (source.key(), entry.key());
                return Err(refused(format_args!("no Cargo.lock was made: blaze does not resolve a patch with no `path` yet (`[patch.{source}] {name}`)")));
            }
        }
        crates_io |= source.key() == "crates-io";
    }
    Ok(crates_io)
}

/// What the versions' own `rust-version` are held against, by cargo's resolver 3 (the default
/// from edition 2024): the members' `rust-version`s, else the pinned toolchain's. Empty before it.
fn rust_of<'f>(units: &layout::Units<'_>, frame: &'f Frame) -> Vec<[u64; 3], &'f Frame> {
    let mut rust = Vec::new_in(frame);
    let looked_at = match (&units.resolver, &units.root_edition) {
        (Some((resolver, _)), _) => resolver.as_str() == "3",
        (None, Some(edition)) => crate::units::syntax_of(edition.syntax) >= blaze_surface::Edition::E2024,
        (None, None) => false,
    };
    if !looked_at {
        return rust;
    }
    rust.extend(units.members.iter().filter_map(|member| blaze_resolve::rust_version(member.meta.vars().rust_version)));
    if rust.is_empty() {
        let (major, minor, patch) = blaze_pins::RUSTC_RELEASE_TRIPLE;
        rust.push([u64::from(major), u64::from(minor), u64::from(patch)]);
    }
    rust
}

/// The members, then the path packages, as the resolver takes them.
fn locals_of<'f>(units: &'f layout::Units<'_>, crates_io_patched: bool, frame: &'f Frame) -> Result<Vec<Local<'f>, &'f Frame>, CliError> {
    let count = units.members.len();
    let mut locals = Vec::with_capacity_in(count + units.path_packages.len(), frame);
    for (at, package) in units.members.iter().chain(units.path_packages.iter()).enumerate() {
        let blaze = package.edition.blaze.is_some();
        let name = package.name.as_str();
        let mut deps: Vec<LocalDep<'f>, &'f Frame> = Vec::with_capacity_in(package.dependencies.len(), frame);
        for dep in package.dependencies.iter() {
            // The toolchain's own bstd: no package of a lock.
            if crate::graph::toolchain_line(blaze, dep.name.as_str(), dep.package.as_str()) {
                continue;
            }
            // A path package's dev dependencies are nobody's: only a member's are in a lock.
            if at >= count && dep.kind == DepKind::Dev {
                continue;
            }
            let cannot = |what: &str| refused(format_args!("no Cargo.lock was made: `{name}` depends on `{}` {what}", dep.name.as_str()));
            let to = match &dep.source {
                Source::Member(at) => To::Local(*at as u32),
                Source::Path(dir) => {
                    let found = units.path_packages.iter().position(|it| it.dir.as_str() == dir.as_str());
                    let Some(at) = found else { return Err(cannot("by a path that holds no package")) };
                    To::Local((count + at) as u32)
                }
                Source::Registry { registry: Some(_), .. } => return Err(cannot("from another registry than crates.io, which blaze does not resolve yet")),
                Source::Registry { req, registry: None } => To::CratesIo { req: req.as_ref().map_or("*", |it| it.as_str()) },
                Source::Git { .. } => return Err(cannot("from git, which blaze does not resolve yet")),
                Source::Outside(_) => return Err(cannot("by a path outside the checkout")),
            };
            deps.push(LocalDep {
                name: dep.name.as_str(),
                package: dep.package.as_str(),
                dev: dep.kind == DepKind::Dev,
                optional: dep.optional,
                default_features: dep.default_features,
                features: words(&dep.features, frame),
                to,
            });
        }
        let mut features: Vec<LocalFeature<'f>, &'f Frame> = Vec::with_capacity_in(package.features.len(), frame);
        features.extend(package.features.iter().map(|it| LocalFeature { name: it.name.as_str(), enables: words(&it.enables, frame) }));
        locals.push(Local {
            name,
            version: package.version.as_ref().map_or("0.0.0", |it| it.as_str()),
            links: package.links.as_ref().map(|it| it.as_str()),
            member: at < count,
            patches_crates_io: crates_io_patched && package.patched_from.iter().any(|it| it.as_str() == "crates-io"),
            deps: frame.alloc_slice_copy(deps.as_slice()),
            features: frame.alloc_slice_copy(features.as_slice()),
        });
    }
    Ok(locals)
}

fn words<'f>(texts: &'f Vec<layout::Text<'_>, Alloc<'_>>, frame: &'f Frame) -> &'f [&'f str] {
    let mut out: Vec<&'f str, &'f Frame> = Vec::with_capacity_in(texts.len(), frame);
    out.extend(texts.iter().map(|it| it.as_str()));
    frame.alloc_slice_copy(out.as_slice())
}

#[cfg(not(feature = "fetch"))]
fn resolve<'f>(_cx: &Cx, _env: &FetchEnv<'_>, _world: World<'f>, _frame: &'f Frame) -> Result<blaze_resolve::Resolved<'f, 'static>, CliError> {
    Err(refused(format_args!("the workspace has no `Cargo.lock`, and this build cannot ask crates.io for one (built without `fetch`)")))
}

/// Rounds of blaze-resolve and the index until every package is chosen.
#[cfg(feature = "fetch")]
fn resolve<'f>(cx: &Cx, env: &FetchEnv<'_>, world: World<'f>, frame: &'f Frame) -> Result<blaze_resolve::Resolved<'f, 'static>, CliError> {
    let mut held = index::Records::new(env, cx, frame)?;
    for _ in 0..MOST_ROUNDS {
        // Every round's lists go when it ends: they are on the heap, the records in the frame.
        let step = blaze_resolve::resolve_in(world, &held, env.heap.alloc()).map_err(|why| {
            let mut words = blaze_own::String::new_in(env.heap.alloc());
            words.show(&why);
            refused(format_args!("no Cargo.lock was made: {}", words.as_str()))
        })?;
        match step {
            Step::Resolved(resolved) => return Ok(resolved),
            Step::Need(names) => held.fetch(cx, names.as_slice())?,
        }
    }
    Err(refused(format_args!("no Cargo.lock was made: the resolve asked the index in more than {MOST_ROUNDS} rounds")))
}

#[cfg(feature = "fetch")]
mod index {
    //! The driver of blaze-fetch's index machine: its records under the home, its requests
    //! through blaze-http.

    use blaze_fetch::index::request::{CRATES_IO_INDEX, cache_path_in, header};
    use blaze_fetch::index::{FileAsk, FileEnd, Index, IndexAsk, IndexEffect, IndexLimits, IndexReply, IndexView, QueryKind, Update};
    use blaze_fetch::{Limits, NetFailure, StoreFailure};
    use blaze_http::driver::{Fetched, Handle};
    use blaze_own::BTreeMap;
    use blaze_resolve::Held;
    use bstd::fs::FsKind;
    use bstd::mem::Bytes;

    use super::*;

    /// blaze's folder under the home, which the records' own path (`index/<registry>/..`) is
    /// beneath.
    const HOME_FOLDER: &str = ".blaze/v2";
    /// Steps of the machine for one round, a bound past any (rule 18): each file takes four.
    const STEPS_MOST: u32 = 1 << 22;

    /// The index's records read this command, by the name asked for.
    pub(super) struct Records<'e, 'f> {
        env: &'e FetchEnv<'e>,
        home: Dir<ReadWrite>,
        frame: &'f Frame,
        client: Option<Handle>,
        held: BTreeMap<&'f str, Option<IndexView<'f>>, &'f Frame>,
    }

    impl<'f> blaze_resolve::Records<'f> for Records<'_, 'f> {
        fn held(&self, name: &str) -> Held<'f> {
            match self.held.get(name) {
                None => Held::Unknown,
                Some(None) => Held::Absent,
                Some(Some(view)) => Held::Record(*view),
            }
        }
    }

    impl<'e, 'f> Records<'e, 'f> {
        pub(super) fn new(env: &'e FetchEnv<'e>, cx: &Cx, frame: &'f Frame) -> Result<Records<'e, 'f>, CliError> {
            let Some(home) = env.home else {
                return Err(refused(format_args!("no Cargo.lock was made: HOME is not set, and the index's records are kept beneath it")));
            };
            let home = env.fs.home(cx, home, &Path::new(HOME_FOLDER)?).map_err(crate::fetch::SourcesDirError::Home)?;
            Ok(Records { env, home, frame, client: None, held: BTreeMap::new_in(frame) })
        }

        fn now(&self) -> u64 {
            self.env.clock.now().since_start().as_nanos() as u64
        }

        /// Reads the record of each of `names` from the registry, or from the last command where
        /// the registry says it stands.
        pub(super) fn fetch(&mut self, cx: &Cx, names: &[&'f str]) -> Result<(), CliError> {
            let cx = &cx.span("lock: one round of the index");
            let alloc = self.env.heap.alloc();
            let mut asks = blaze_own::Vec::with_capacity_in(names.len(), alloc);
            asks.extend(names.iter().map(|name| IndexAsk { name, kind: QueryKind::Exact }));
            let mut index = Index::new(CRATES_IO_INDEX, asks.as_slice(), Update::Check, Limits::REAL, IndexLimits::REAL, alloc)
                .map_err(|why| {
                    let mut words = blaze_own::String::new_in(alloc);
                    words.show(&why);
                    refused(format_args!("no Cargo.lock was made: {}", words.as_str()))
                })?;
            // Each file's bytes: the record read, replaced by the one written.
            let mut records: blaze_own::Vec<Option<&'f [u8]>, Alloc<'static>> = blaze_own::Vec::new_in(alloc);
            records.extend((0..index.files()).map(|_| None));
            let (to, answers) = blaze_core::chan::unbounded::<(u64, Fetched<'static>)>();
            let mut steps = 0;
            while !index.is_done() {
                steps += 1;
                if steps > STEPS_MOST {
                    return Err(CliError::Text { what: "the index machine did not settle a round within its steps (rule 18)" });
                }
                match index.poll(self.now()) {
                    Some(IndexEffect::Read { file }) => {
                        let path = self.record_path(&index, file)?;
                        let mut bytes = Bytes::new_in(self.frame, "a record of the registry's index");
                        let found = match self.home.read_all(cx, &path, &mut bytes) {
                            Ok(_) => Some(&*self.frame.alloc_slice_copy(bytes.as_slice())),
                            Err(error) if matches!(error.kind, FsKind::NotFound | FsKind::NotADirectory) => None,
                            Err(error) => return Err(error.into()),
                        };
                        records[file as usize] = found;
                        index.read(file, found);
                    }
                    Some(IndexEffect::Write { file, record }) => {
                        let path = self.record_path(&index, file)?;
                        let kept = match self.home.publish(cx, &path, Content::bytes(record.as_slice()), Durable::No) {
                            Ok(_) => Ok(()),
                            Err(error) if matches!(error.kind, FsKind::OverQuota(_)) => Err(StoreFailure::Full),
                            Err(_) => Err(StoreFailure::Io),
                        };
                        records[file as usize] = Some(self.frame.alloc_slice_copy(record.as_slice()));
                        index.written(file, kept);
                    }
                    Some(IndexEffect::Http { ask, url, headers, condition, most, deadline_ns }) => {
                        let shared = self.env.heap.shared();
                        let mut fields = blaze_own::Vec::new_in(shared);
                        let condition = condition.as_ref().map(|(name, value)| (*name, value.as_str()));
                        for (name, value) in headers.iter().copied().chain(condition) {
                            fields.push((blaze_own::String::from_str_in(name, shared), blaze_own::String::from_str_in(value, shared)));
                        }
                        let request = blaze_http::Request {
                            method: blaze_http::Method::Get,
                            url: blaze_own::String::from_str_in(url.as_str(), shared),
                            headers: fields,
                            body: blaze_own::Vec::new_in(shared),
                            gzip: true,
                            most,
                            https_only: true,
                            range: None,
                        };
                        let within = Duration::from_nanos(deadline_ns.saturating_sub(self.now()));
                        let key = u64::from(ask.file) << 32 | u64::from(ask.seq);
                        self.client()?.fetch(request, within, key, &to);
                    }
                    None => {
                        let until = index.next_deadline().unwrap_or_else(|| self.now().saturating_add(crate::fetch::STEP_MOST_NS));
                        let wait = Duration::from_nanos(until.saturating_sub(self.now()));
                        let Ok(Some((key, fetched))) = blaze_http::mailbox::answer("an index file's HTTPS answer", &answers, wait) else {
                            continue;
                        };
                        let ask = FileAsk { file: (key >> 32) as u32, seq: key as u32 };
                        match &fetched {
                            Fetched::Answered { status, headers, body, .. } => index.answered(
                                ask,
                                IndexReply::Body {
                                    status: *status,
                                    etag: header(headers.as_slice(), "etag"),
                                    last_modified: header(headers.as_slice(), "last-modified"),
                                    bytes: body.as_slice(),
                                },
                            ),
                            Fetched::Failed(error) => index.answered(ask, IndexReply::Failed(crate::fetch::failure(&error.kind))),
                            Fetched::TimedOut => index.answered(ask, IndexReply::Failed(NetFailure::Timeout)),
                        }
                    }
                }
            }
            for (ask, name) in names.iter().enumerate() {
                if let Some((_, why)) = index.failure(ask as u32) {
                    let mut words = blaze_own::String::new_in(alloc);
                    words.show(why);
                    return Err(refused(format_args!("no Cargo.lock was made: crates.io's index file of `{name}`: {}; the next command asks again", words.as_str())));
                }
                let Some(file) = index.files_of(ask as u32).first().copied() else { continue };
                let view = match (index.end(file), records[file as usize]) {
                    (FileEnd::Cached | FileEnd::Fetched, Some(bytes)) => Some(IndexView::open(bytes).map_err(|why| {
                        let mut words = blaze_own::String::new_in(alloc);
                        words.show(&why);
                        refused(format_args!("no Cargo.lock was made: the index record of `{name}`: {}", words.as_str()))
                    })?),
                    _ => None,
                };
                self.held.insert(name, view);
            }
            Ok(())
        }

        /// Where the record of `file` is, under blaze's folder of the home.
        fn record_path(&self, index: &Index<'_>, file: u32) -> Result<Path, CliError> {
            let mut path = blaze_own::String::new_in(self.env.heap.alloc());
            cache_path_in(&index.registry(), index.path(file), &mut path);
            Ok(Path::new(path.as_str())?)
        }

        /// The HTTPS client, made at the first request.
        fn client(&mut self) -> Result<&Handle, CliError> {
            if self.client.is_none() {
                let made = crate::fetch::https_client(self.env)
                    .map_err(|why| refused(format_args!("no Cargo.lock was made: crates.io cannot be asked: {why}")))?;
                self.client = Some(made);
            }
            self.client.as_ref().ok_or(CliError::Text { what: "the index's HTTPS client was made and not kept (lock_write.rs)" })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::in_ci;

    /// lock-policy.md, rule 1: `CI` set and not empty, `false` or `0`, or `TF_BUILD` set.
    #[test]
    fn a_ci_job_is_told_by_its_variables() {
        for (ci, tf_build, said) in [
            (None, None, false),
            (Some(""), None, false),
            (Some("false"), None, false),
            (Some("0"), None, false),
            (Some("true"), None, true),
            (Some("1"), None, true),
            (None, Some("True"), true),
        ] {
            assert_eq!(in_ci(ci, tf_build), said, "{ci:?} {tf_build:?}");
        }
    }
}
