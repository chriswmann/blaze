//! The search: choices made one at a time, each undone by a trail when a dead end goes back past
//! it.
//!
//! A choice settles one dependency of one frame (the dependencies one activation of a package
//! brought). What a dead end depended on is a set of earlier choices: the one that made its
//! frame, and each one whose package kept a candidate out. Going back to the latest of them
//! undoes every later choice, and hands the rest of the set to it, so a choice that runs out in
//! turn names everything both failures needed. No solution is passed over by that: every
//! combination skipped holds the same set, so it ends the same way.

use blaze_fetch::index::{DepKind, IndexView, Status};
use blaze_own::{Alloc, BTreeMap, BTreeSet, Vec};
use blaze_semver::{Limits, Version, VersionReq};
use blaze_text::Writes as _;

use crate::{Chosen, Held, Local, MOST_CHOICES, Records, Refused, Resolved, Step, Text, To, World};

/// A bug planted by a test, to show its oracle catches it: only ever in this crate's tests.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Plant {
    #[cfg(test)]
    None,
    /// A choice gone back to is not told what else the dead end depended on.
    ForgetsWhy,
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static PLANT: core::cell::Cell<Plant> = const { core::cell::Cell::new(Plant::None) };
}

/// Whether `plant` is planted: only ever in this crate's tests.
#[cfg(test)]
fn planted(plant: Plant) -> bool {
    PLANT.get() == plant
}

/// Whether `plant` is planted: never, outside tests.
#[cfg(not(test))]
#[inline(always)]
fn planted(_plant: Plant) -> bool {
    false
}

/// A package: a local one, or a version of a crate, by index in [`Search::crates`] and in its
/// record.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Pkg {
    Local(u32),
    Crate { krate: u32, ver: u32 },
}

/// What only one package of a graph may be: a crate in one semver-compatible range (`major`, else
/// `minor`, else `patch`, the rest zero), or a local package.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Slot {
    Local(u32),
    Crate { krate: u32, range: [u64; 3] },
}

/// One version of a crate that may be chosen.
struct Candidate<'a> {
    ver: u32,
    version: Version<Alloc<'a>>,
    yanked: bool,
    /// How many of [`World::rust`] are not older than it asks for.
    fits_rust: usize,
}

/// A crate of the registry met so far.
struct Crate<'i, 'a> {
    view: Option<IndexView<'i>>,
    /// In the order they are tried in.
    candidates: Vec<Candidate<'a>, Alloc<'a>>,
}

#[derive(Clone, Copy)]
struct Dep<'i> {
    name: &'i str,
    package: &'i str,
    dev: bool,
    optional: bool,
    default_features: bool,
    to: To<'i>,
    /// Its own features: `first..first + count` of the summary's `dep_features`.
    features: (u32, u32),
}

/// What a package asks for, whichever kind it is.
struct Summary<'i, 'a> {
    deps: Vec<Dep<'i>, Alloc<'a>>,
    dep_features: Vec<&'i str, Alloc<'a>>,
    /// Each feature and one thing it turns on, sorted; a feature that turns on nothing has one
    /// row of `None`.
    features: BTreeSet<(&'i str, Option<Value<'i>>), Alloc<'a>>,
}

/// One entry of a feature's list.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Value<'i> {
    Feature(&'i str),
    Dep(&'i str),
    DepFeature { dep: &'i str, feature: &'i str, weak: bool },
}

impl<'i> Value<'i> {
    fn of(text: &'i str) -> Value<'i> {
        match text.split_once('/') {
            Some((dep, feature)) => match dep.strip_suffix('?') {
                Some(dep) => Value::DepFeature { dep, feature, weak: true },
                None => Value::DepFeature { dep, feature, weak: false },
            },
            None => match text.strip_prefix("dep:") {
                Some(dep) => Value::Dep(dep),
                None => Value::Feature(text),
            },
        }
    }
}

/// A dependency to settle: what it is, its candidates in order, and the features it asks for.
struct Wanted<'i, 'a> {
    dep: Dep<'i>,
    candidates: Vec<Pkg, Alloc<'a>>,
    features: Vec<&'i str, Alloc<'a>>,
}

struct Frame<'i, 'a> {
    parent: Pkg,
    /// The choice that made it; `None` for a member's own.
    made: Option<u32>,
    /// Fewest candidates first.
    wanted: Vec<Wanted<'i, 'a>, Alloc<'a>>,
    next: u32,
}

/// A change to undo.
enum Undo<'i> {
    Active(Slot),
    Links(&'i str),
    Feature(Pkg, &'i str),
    /// The queue's entry of `frame` was `was`.
    Queue { frame: u32, was: u32 },
}

/// A dependency settled, or being settled.
struct Choice<'a> {
    frame: u32,
    /// The next candidate to try.
    next: u32,
    trail: u32,
    edges: u32,
    frames: u32,
    /// The earlier choices its failures depended on, sorted.
    because: Vec<u32, Alloc<'a>>,
}

struct Search<'i, 'a, 'r> {
    world: World<'i>,
    records: &'r dyn Records<'i>,
    alloc: Alloc<'a>,
    crates: Vec<Crate<'i, 'a>, Alloc<'a>>,
    by_name: BTreeMap<&'i str, u32, Alloc<'a>>,
    summaries: BTreeMap<Pkg, Summary<'i, 'a>, Alloc<'a>>,
    needed: BTreeSet<&'i str, Alloc<'a>>,
    frames: Vec<Frame<'i, 'a>, Alloc<'a>>,
    /// `(candidates of its next dependency, frame)`, for each frame with one left.
    queue: BTreeSet<(u32, u32), Alloc<'a>>,
    /// Each slot's package and the choice that filled it (`None`: a member).
    active: BTreeMap<Slot, (Pkg, Option<u32>), Alloc<'a>>,
    links: BTreeMap<&'i str, (Pkg, Option<u32>), Alloc<'a>>,
    features: BTreeSet<(Pkg, &'i str), Alloc<'a>>,
    edges: Vec<(Pkg, Pkg), Alloc<'a>>,
    trail: Vec<Undo<'i>, Alloc<'a>>,
    choices: Vec<Choice<'a>, Alloc<'a>>,
}

/// Why a candidate was not activated.
enum Kept<'i> {
    /// A package chosen by the choice named holds its slot or its `links`.
    By(Pkg, Option<u32>),
    NoFeature(&'i str),
}

/// One round over the records `records` holds: every package chosen, or the names it met whose
/// records it needs.
pub fn resolve_in<'i, 'a>(world: World<'i>, records: &dyn Records<'i>, alloc: Alloc<'a>) -> Result<Step<'i, 'a>, Refused<'i, 'a>> {
    let mut search = Search {
        world,
        records,
        alloc,
        crates: Vec::new_in(alloc),
        by_name: BTreeMap::new_in(alloc),
        summaries: BTreeMap::new_in(alloc),
        needed: BTreeSet::new_in(alloc),
        frames: Vec::new_in(alloc),
        queue: BTreeSet::new_in(alloc),
        active: BTreeMap::new_in(alloc),
        links: BTreeMap::new_in(alloc),
        features: BTreeSet::new_in(alloc),
        edges: Vec::new_in(alloc),
        trail: Vec::new_in(alloc),
        choices: Vec::new_in(alloc),
    };
    let ended = search.run();
    // A dead end met without every record is no dead end: the records may hold a way past it.
    if !search.needed.is_empty() {
        let mut names = Vec::with_capacity_in(search.needed.len(), alloc);
        names.extend(search.needed.iter().copied());
        return Ok(Step::Need(names));
    }
    ended?;
    search.resolved().map(Step::Resolved)
}

/// `version`'s semver-compatible range.
fn range_of(version: &Version<Alloc<'_>>) -> [u64; 3] {
    match (version.major, version.minor, version.patch) {
        (0, 0, patch) => [0, 0, patch],
        (0, minor, _) => [0, minor, 0],
        (major, _, _) => [major, 0, 0],
    }
}

/// `1.70`, `1.70.0` or `1`: what a manifest's `rust-version` may be.
pub fn rust_version(text: &str) -> Option<[u64; 3]> {
    let mut out = [0; 3];
    let mut parts = text.split(['-', '+']).next()?.split('.');
    out[0] = parts.next()?.parse().ok()?;
    for slot in &mut out[1..] {
        let Some(part) = parts.next() else { break };
        *slot = part.parse().ok()?;
    }
    Some(out)
}

/// Adds `value` to the sorted set `set`.
fn add_sorted(set: &mut Vec<u32, Alloc<'_>>, value: u32) {
    if let Err(at) = set.as_slice().binary_search(&value) {
        set.insert_shift(at, value);
    }
}

impl<'i, 'a> Search<'i, 'a, '_> {
    fn run(&mut self) -> Result<(), Refused<'i, 'a>> {
        let locals = self.world.locals;
        for (at, _) in locals.iter().enumerate().filter(|(_, it)| it.member) {
            let pkg = Pkg::Local(at as u32);
            // Every member is active before any is asked for by another.
            self.activate(pkg, None, None)?.map_err(|kept| self.member_kept(pkg, &kept))?;
        }
        let mut made = 0;
        while let Some((_, frame)) = self.queue.first().copied() {
            made += 1;
            if made > MOST_CHOICES {
                return Err(Refused::TooManyChoices);
            }
            let choice = Choice {
                frame,
                next: 0,
                trail: self.trail.len() as u32,
                edges: self.edges.len() as u32,
                frames: self.frames.len() as u32,
                because: Vec::new_in(self.alloc),
            };
            self.choices.push(choice);
            let mut at = self.choices.len() as u32 - 1;
            let mut first: Option<Refused<'i, 'a>> = None;
            while let Err(why) = self.settle(at)? {
                // The first dead end is the one to tell: the later ones are of choices only
                // reached for because of it.
                first.get_or_insert(why);
                made += 1;
                if made > MOST_CHOICES {
                    return Err(Refused::TooManyChoices);
                }
                match self.go_back(at) {
                    Some(to) => at = to,
                    None => return Err(first.unwrap_or(Refused::TooManyChoices)),
                }
            }
        }
        Ok(())
    }

    /// Tries the candidates choice `at` has left: `Ok(Ok)` once one is activated, `Ok(Err)` when
    /// none is, with what kept them out in the choice's `because`.
    fn settle(&mut self, at: u32) -> Result<Result<(), Refused<'i, 'a>>, Refused<'i, 'a>> {
        let frame = self.choices[at as usize].frame;
        let (wanted_at, parent, made) = {
            let frame = &self.frames[frame as usize];
            (frame.next as usize, frame.parent, frame.made)
        };
        self.advance(frame);
        let mut last = None;
        loop {
            let next = self.choices[at as usize].next as usize;
            let Some(pkg) = self.frames[frame as usize].wanted[wanted_at].candidates.get(next).copied() else { break };
            self.choices[at as usize].next += 1;
            match self.activate(pkg, Some((frame, wanted_at as u32)), Some(at))? {
                Ok(()) => {
                    self.edges.push((parent, pkg));
                    return Ok(Ok(()));
                }
                Err(kept) => {
                    if let Kept::By(_, Some(choice)) = &kept {
                        add_sorted(&mut self.choices[at as usize].because, *choice);
                    }
                    last = Some(kept);
                }
            }
        }
        if let Some(made) = made {
            add_sorted(&mut self.choices[at as usize].because, made);
        }
        Ok(Err(self.dead_end(frame, wanted_at, last)))
    }

    /// Undoes everything back to the latest choice that `from`'s dead end depended on, which takes
    /// the rest of what it depended on; `None` when it depended on none.
    fn go_back(&mut self, from: u32) -> Option<u32> {
        let because = core::mem::replace(&mut self.choices[from as usize].because, Vec::new_in(self.alloc));
        let to = *because.last()?;
        self.choices.truncate(to as usize + 1);
        for earlier in because.iter().copied().filter(|it| *it != to && !planted(Plant::ForgetsWhy)) {
            add_sorted(&mut self.choices[to as usize].because, earlier);
        }
        let (trail, edges, frames) = {
            let choice = &self.choices[to as usize];
            (choice.trail as usize, choice.edges as usize, choice.frames as usize)
        };
        while self.trail.len() > trail {
            match self.trail.pop() {
                Some(Undo::Active(slot)) => drop(self.active.remove(&slot)),
                Some(Undo::Links(name)) => drop(self.links.remove(name)),
                Some(Undo::Feature(pkg, name)) => {
                    self.features.remove(&(pkg, name));
                }
                Some(Undo::Queue { frame, was }) => {
                    if let Some(key) = self.key(frame) {
                        self.queue.remove(&key);
                    }
                    self.frames[frame as usize].next = was;
                    if let Some(key) = self.key(frame) {
                        self.queue.insert(key);
                    }
                }
                None => break,
            }
        }
        for frame in frames..self.frames.len() {
            if let Some(key) = self.key(frame as u32) {
                self.queue.remove(&key);
            }
        }
        self.frames.truncate(frames);
        self.edges.truncate(edges);
        Some(to)
    }

    /// `frame`'s place in the queue; `None` when it has nothing left.
    fn key(&self, frame: u32) -> Option<(u32, u32)> {
        let it = &self.frames[frame as usize];
        it.wanted.get(it.next as usize).map(|wanted| (wanted.candidates.len() as u32, frame))
    }

    /// `frame`'s next dependency is taken.
    fn advance(&mut self, frame: u32) {
        if let Some(key) = self.key(frame) {
            self.queue.remove(&key);
        }
        let was = self.frames[frame as usize].next;
        self.trail.push(Undo::Queue { frame, was });
        self.frames[frame as usize].next = was + 1;
        if let Some(key) = self.key(frame) {
            self.queue.insert(key);
        }
    }

    /// Makes `pkg` active for the dependency `by` (`None`: a member, with its every feature and
    /// its dev dependencies), its own dependencies a new frame unless it already had all that is
    /// asked. The outer error ends the search; the inner one is of this candidate, with nothing
    /// changed.
    fn activate(&mut self, pkg: Pkg, by: Option<(u32, u32)>, choice: Option<u32>) -> Result<Result<(), Kept<'i>>, Refused<'i, 'a>> {
        self.summarise(pkg)?;
        let slot = self.slot_of(pkg);
        let held = self.active.get(&slot).copied();
        if let Some((other, by)) = held
            && other != pkg
        {
            return Ok(Err(Kept::By(other, by)));
        }
        let links = self.links_of(pkg);
        if held.is_none()
            && let Some((other, by)) = links.and_then(|name| self.links.get(name).copied())
        {
            return Ok(Err(Kept::By(other, by)));
        }

        // The features turned on, and what they ask of each dependency.
        let alloc = self.alloc;
        let mut on: BTreeSet<&'i str, Alloc<'a>> = BTreeSet::new_in(alloc);
        let mut asked: BTreeSet<(&'i str, Option<&'i str>), Alloc<'a>> = BTreeSet::new_in(alloc);
        let mut todo: Vec<Value<'i>, Alloc<'a>> = Vec::new_in(alloc);
        let Some(summary) = self.summaries.get(&pkg) else { return Ok(Ok(())) };
        let has = |name: &'i str| summary.features.range((name, None)..).next().is_some_and(|(it, _)| *it == name);
        match by {
            None => todo.extend(summary.features.iter().map(|(name, _)| Value::Feature(name))),
            Some((frame, wanted)) => {
                let wanted = &self.frames[frame as usize].wanted[wanted as usize];
                todo.extend(wanted.features.iter().map(|name| Value::Feature(name)));
                if wanted.dep.default_features && has("default") {
                    todo.push(Value::Feature("default"));
                }
            }
        }
        if held.is_some() && todo.iter().all(|it| matches!(it, Value::Feature(name) if self.features.contains(&(pkg, *name)))) {
            return Ok(Ok(()));
        }
        while let Some(value) = todo.pop() {
            match value {
                Value::Feature(name) => {
                    if !on.insert(name) {
                        continue;
                    }
                    if !has(name) {
                        return Ok(Err(Kept::NoFeature(name)));
                    }
                    let values = summary.features.range((name, None)..).take_while(|(it, _)| *it == name);
                    todo.extend(values.filter_map(|(_, value)| *value));
                }
                Value::Dep(dep) => {
                    asked.insert((dep, None));
                }
                Value::DepFeature { dep, feature, weak } => {
                    // An optional dependency's own feature comes on with it, when it has one.
                    if !weak && has(dep) && summary.deps.iter().any(|it| it.name == dep && it.optional) {
                        todo.push(Value::Feature(dep));
                    }
                    asked.insert((dep, None));
                    asked.insert((dep, Some(feature)));
                }
            }
        }

        let mut wanted: Vec<(Dep<'i>, Vec<&'i str, Alloc<'a>>), Alloc<'a>> = Vec::new_in(alloc);
        for dep in summary.deps.iter().filter(|dep| !dep.dev || by.is_none()) {
            if dep.optional && !asked.contains(&(dep.name, None)) {
                continue;
            }
            let (first, count) = (dep.features.0 as usize, dep.features.1 as usize);
            let mut features = Vec::new_in(alloc);
            features.extend_from_slice(&summary.dep_features.as_slice()[first..first + count]);
            features.extend(asked.range((dep.name, None)..).take_while(|(it, _)| *it == dep.name).filter_map(|(_, it)| *it));
            features.sort_unstable();
            features.dedup();
            wanted.push((*dep, features));
        }

        if held.is_none() {
            self.active.insert(slot, (pkg, choice));
            self.trail.push(Undo::Active(slot));
            if let Some(name) = links {
                self.links.insert(name, (pkg, choice));
                self.trail.push(Undo::Links(name));
            }
        }
        for name in on.iter().copied() {
            if self.features.insert((pkg, name)) {
                self.trail.push(Undo::Feature(pkg, name));
            }
        }
        let mut frame = Vec::with_capacity_in(wanted.len(), alloc);
        for (dep, features) in wanted.iter_mut() {
            let features = core::mem::replace(features, Vec::new_in(alloc));
            if let Some(candidates) = self.candidates(pkg, dep)? {
                frame.push(Wanted { dep: *dep, candidates, features });
            }
        }
        frame.sort_stable_by(|a, b| a.candidates.len().cmp(&b.candidates.len()), alloc);
        if !frame.is_empty() {
            let at = self.frames.len() as u32;
            self.frames.push(Frame { parent: pkg, made: choice, wanted: frame, next: 0 });
            if let Some(key) = self.key(at) {
                self.queue.insert(key);
            }
        }
        Ok(Ok(()))
    }

    /// The packages that may be `dep`, in the order they are tried in; `None` when its record is
    /// not held (`needed` then names it).
    fn candidates(&mut self, parent: Pkg, dep: &Dep<'i>) -> Result<Option<Vec<Pkg, Alloc<'a>>>, Refused<'i, 'a>> {
        let alloc = self.alloc;
        let mut out = Vec::new_in(alloc);
        let text = match dep.to {
            To::Local(at) => {
                out.push(Pkg::Local(at));
                return Ok(Some(out));
            }
            To::CratesIo { req } => req,
        };
        let req = match VersionReq::parse_in(text, Limits::CARGO, alloc) {
            Ok(req) => req,
            Err(why) => match parent {
                Pkg::Local(_) => return Err(Refused::Unread { package: dep.package, text, why }),
                // A published version nothing can meet: a dead end for whoever chose it.
                Pkg::Crate { .. } => return Ok(Some(out)),
            },
        };
        for (at, local) in self.world.locals.iter().enumerate() {
            if local.patches_crates_io && local.name == dep.package {
                let version = Version::parse_in(local.version, Limits::CARGO, alloc)
                    .map_err(|why| Refused::Unread { package: local.name, text: local.version, why })?;
                if req.matches(&version) {
                    out.push(Pkg::Local(at as u32));
                }
            }
        }
        let Some(krate) = self.crate_of(dep.package) else { return Ok(None) };
        let admitted = self.crates[krate as usize].candidates.iter().filter(|it| !it.yanked && req.matches(&it.version));
        out.extend(admitted.map(|it| Pkg::Crate { krate, ver: it.ver }));
        Ok(Some(out))
    }

    /// The crate `name`, its versions read the first time; `None` when its record is not held.
    fn crate_of(&mut self, name: &'i str) -> Option<u32> {
        if let Some(at) = self.by_name.get(name) {
            return Some(*at);
        }
        let alloc = self.alloc;
        let view = match self.records.held(name) {
            Held::Unknown => {
                self.needed.insert(name);
                return None;
            }
            Held::Absent => None,
            Held::Record(view) => Some(view),
        };
        let mut candidates: Vec<Candidate<'a>, Alloc<'a>> = Vec::new_in(alloc);
        for (ver, row) in view.iter().flat_map(|view| view.versions()).enumerate() {
            let yanked = match row.status() {
                Status::Candidate => false,
                Status::Yanked => true,
                Status::Unsupported(_) | Status::Invalid(_) => continue,
            };
            // Another crate's file (a name in another case), or a dependency this reader cannot
            // follow: never a candidate.
            if row.name() != name || row.deps().any(|dep| dep.artifact() || dep.registry().is_some()) {
                continue;
            }
            let Ok(version) = Version::parse_in(row.vers(), Limits::CARGO, alloc) else { continue };
            let asks = row.rust_version().and_then(rust_version);
            let fits_rust = self.world.rust.iter().filter(|rust| asks.is_none_or(|asks| asks <= **rust)).count();
            candidates.push(Candidate { ver: ver as u32, version, yanked, fits_rust });
        }
        candidates.sort_unstable_by(|a, b| b.fits_rust.cmp(&a.fits_rust).then_with(|| b.version.cmp(&a.version)));
        let at = self.crates.len() as u32;
        self.crates.push(Crate { view, candidates });
        self.by_name.insert(name, at);
        Some(at)
    }

    /// Reads what `pkg` asks for, once.
    fn summarise(&mut self, pkg: Pkg) -> Result<(), Refused<'i, 'a>> {
        if self.summaries.contains_key(&pkg) {
            return Ok(());
        }
        let alloc = self.alloc;
        let mut summary =
            Summary { deps: Vec::new_in(alloc), dep_features: Vec::new_in(alloc), features: BTreeSet::new_in(alloc) };
        let feature = |name: &'i str, value: Option<&'i str>, summary: &mut Summary<'i, 'a>| {
            summary.features.insert((name, None));
            if let Some(value) = value {
                summary.features.insert((name, Some(Value::of(value))));
            }
        };
        match pkg {
            Pkg::Local(at) => {
                let local: &'i Local<'i> = &self.world.locals[at as usize];
                for dep in local.deps {
                    let first = summary.dep_features.len() as u32;
                    summary.dep_features.extend_from_slice(dep.features);
                    summary.deps.push(Dep {
                        name: dep.name,
                        package: dep.package,
                        dev: dep.dev,
                        optional: dep.optional,
                        default_features: dep.default_features,
                        to: dep.to,
                        features: (first, dep.features.len() as u32),
                    });
                }
                for it in local.features {
                    feature(it.name, None, &mut summary);
                    for value in it.enables {
                        feature(it.name, Some(value), &mut summary);
                    }
                }
            }
            Pkg::Crate { krate, ver } => {
                let Some(row) = self.crates[krate as usize].view.map(|view| view.version(ver as usize)) else { return Ok(()) };
                for dep in row.deps() {
                    let first = summary.dep_features.len() as u32;
                    summary.dep_features.extend(dep.features());
                    summary.deps.push(Dep {
                        name: dep.name_in_toml(),
                        package: dep.package(),
                        dev: dep.kind() == DepKind::Development,
                        optional: dep.optional(),
                        default_features: dep.default_features(),
                        to: To::CratesIo { req: dep.req() },
                        features: (first, summary.dep_features.len() as u32 - first),
                    });
                }
                for it in row.features() {
                    feature(it.name(), None, &mut summary);
                    for value in it.values() {
                        feature(it.name(), Some(value), &mut summary);
                    }
                }
            }
        }
        // An optional dependency is a feature of its name, unless a `dep:` names it.
        for dep in summary.deps.iter().filter(|dep| dep.optional) {
            let named = summary.features.iter().any(|(name, value)| *name == dep.name || *value == Some(Value::Dep(dep.name)));
            if !named {
                summary.features.insert((dep.name, None));
                summary.features.insert((dep.name, Some(Value::Dep(dep.name))));
            }
        }
        self.summaries.insert(pkg, summary);
        Ok(())
    }

    fn slot_of(&self, pkg: Pkg) -> Slot {
        match pkg {
            Pkg::Local(at) => Slot::Local(at),
            Pkg::Crate { krate, ver } => {
                let range = self.crates[krate as usize].candidates.iter().find(|it| it.ver == ver).map_or([0; 3], |it| range_of(&it.version));
                Slot::Crate { krate, range }
            }
        }
    }

    fn links_of(&self, pkg: Pkg) -> Option<&'i str> {
        match pkg {
            Pkg::Local(at) => self.world.locals[at as usize].links,
            Pkg::Crate { krate, ver } => self.crates[krate as usize].view.and_then(|view| view.version(ver as usize).links()),
        }
    }

    fn chosen(&self, pkg: Pkg) -> Chosen<'i> {
        let local = |at: u32| {
            let local = &self.world.locals[at as usize];
            Chosen { name: local.name, version: local.version, cksum: None }
        };
        match pkg {
            Pkg::Local(at) => local(at),
            Pkg::Crate { krate, ver } => match self.crates[krate as usize].view {
                Some(view) => {
                    let row = view.version(ver as usize);
                    Chosen { name: row.name(), version: row.vers(), cksum: Some(row.cksum()) }
                }
                None => Chosen { name: "", version: "", cksum: None },
            },
        }
    }

    /// `pkg` in a refusal's words: "`name` 1.2.3".
    fn words(&self, pkg: Pkg) -> Text<'a> {
        let it = self.chosen(pkg);
        let mut out = Text::new_in(self.alloc);
        out.str("`").str(it.name).str("` ").str(it.version);
        out
    }

    fn member_kept(&self, pkg: Pkg, kept: &Kept<'i>) -> Refused<'i, 'a> {
        let package = self.chosen(pkg).name;
        let parent = self.words(pkg);
        match kept {
            Kept::By(other, _) => Refused::Conflict { parent, package, req: "*", with: self.words(*other) },
            Kept::NoFeature(feature) => Refused::NoFeature { parent, package, feature },
        }
    }

    /// Why dependency `wanted` of `frame` has no candidate left, `last` being what kept the last
    /// one out.
    fn dead_end(&self, frame: u32, wanted: usize, last: Option<Kept<'i>>) -> Refused<'i, 'a> {
        let frame = &self.frames[frame as usize];
        let dep = &frame.wanted[wanted].dep;
        let (parent, package) = (self.words(frame.parent), dep.package);
        let req = match dep.to {
            To::Local(_) => "*",
            To::CratesIo { req } => req,
        };
        match last {
            Some(Kept::By(other, _)) => Refused::Conflict { parent, package, req, with: self.words(other) },
            Some(Kept::NoFeature(feature)) => Refused::NoFeature { parent, package, feature },
            None => {
                let krate = self.by_name.get(package).map(|at| &self.crates[*at as usize]);
                if krate.is_some_and(|it| it.view.is_none()) {
                    return Refused::NoCrate { parent, package };
                }
                let yanked = match VersionReq::parse_in(req, Limits::CARGO, self.alloc) {
                    Ok(req) => krate.map_or(0, |it| it.candidates.iter().filter(|it| it.yanked && req.matches(&it.version)).count()),
                    Err(_) => 0,
                };
                Refused::NoVersion { parent, package, req, yanked: yanked as u32 }
            }
        }
    }

    /// The active packages and the edges between them, in the lock's order.
    fn resolved(&self) -> Result<Resolved<'i, 'a>, Refused<'i, 'a>> {
        let alloc = self.alloc;
        let mut order: Vec<(Chosen<'i>, Version<Alloc<'a>>, Pkg), Alloc<'a>> = Vec::new_in(alloc);
        let mut newest: Option<&'i str> = None;
        for (pkg, _) in self.active.values() {
            let it = self.chosen(*pkg);
            let version = Version::parse_in(it.version, Limits::CARGO, alloc)
                .map_err(|why| Refused::Unread { package: it.name, text: it.version, why })?;
            if let Pkg::Crate { krate, ver } = *pkg {
                let time = self.crates[krate as usize].view.and_then(|view| view.version(ver as usize).pubtime());
                newest = newest.max(time);
            }
            order.push((it, version, *pkg));
        }
        order.sort_unstable_by(|(a, a_version, a_pkg), (b, b_version, b_pkg)| {
            a.name.cmp(b.name).then_with(|| a_version.cmp(b_version)).then_with(|| a_pkg.cmp(b_pkg))
        });
        let mut at_of: BTreeMap<Pkg, u32, Alloc<'a>> = BTreeMap::new_in(alloc);
        let mut packages = Vec::with_capacity_in(order.len(), alloc);
        for (at, (it, _, pkg)) in order.iter().enumerate() {
            at_of.insert(*pkg, at as u32);
            packages.push(*it);
        }
        let mut edges = Vec::with_capacity_in(self.edges.len(), alloc);
        edges.extend(self.edges.iter().filter_map(|(from, to)| Some((*at_of.get(from)?, *at_of.get(to)?))));
        edges.sort_unstable();
        edges.dedup();
        Ok(Resolved { packages, edges, newest })
    }
}
