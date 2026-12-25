//! The resolver over index files written here in the registry's own format.
//!
//! The property test draws a registry of four crates in up to three versions, with requirements
//! and `links`, and compares the search with every assignment there is: what it resolves meets
//! each requirement, and what it refuses has no solution. That is the claim backjumping makes.

use std::collections::BTreeMap;
use std::format;
use std::string::{String, ToString};
use std::vec::Vec;

use blaze_fetch::index::{IndexLimits, IndexView, Validator, parse_in};
use blaze_sim::{Broke, Config, Tape};
use blaze_text::Writes as _;

use crate::search::{PLANT, Plant};
use crate::{Held, Local, LocalDep, LocalFeature, Records, Refused, Resolved, Step, To, World, lock_in, resolve_in};

fn alloc() -> blaze_own::Alloc<'static> {
    blaze_own::testing::heap().alloc()
}

/// Records by name; `None` is a name the registry has not.
struct Registry(BTreeMap<String, Option<Vec<u8>>>);

impl<'i> Records<'i> for &'i Registry {
    fn held(&self, name: &str) -> Held<'i> {
        let this: &'i Registry = self;
        match this.0.get(name) {
            None => Held::Unknown,
            Some(None) => Held::Absent,
            Some(Some(record)) => Held::Record(IndexView::open(record).expect("a record")),
        }
    }
}

/// A line of an index file: `deps` and `rest` are JSON, without their closing brace.
fn line(name: &str, vers: &str, deps: &str, rest: &str) -> String {
    let sum = "ab".repeat(32);
    let rest = if rest.is_empty() { r#""features":{}"# } else { rest };
    format!(r#"{{"name":"{name}","vers":"{vers}","deps":[{deps}],"cksum":"{sum}",{rest}}}"#)
}

fn dep(name: &str, req: &str) -> String {
    format!(r#"{{"name":"{name}","req":"{req}","features":[],"optional":false,"default_features":true,"target":null,"kind":"normal"}}"#)
}

fn registry(lines: &[String]) -> Registry {
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for line in lines {
        let name = line.split('"').nth(3).expect("a name").to_string();
        let file = files.entry(name).or_default();
        file.push_str(line);
        file.push('\n');
    }
    let made = files.into_iter().map(|(name, text)| {
        let record = parse_in(&name, text.as_bytes(), Validator::None, IndexLimits::REAL, alloc()).expect("an index file");
        (name, Some(record.as_slice().to_vec()))
    });
    Registry(made.collect())
}

const PLAIN: LocalDep<'static> =
    LocalDep { name: "", package: "", dev: false, optional: false, default_features: true, features: &[], to: To::Local(0) };

fn on<'i>(name: &'i str, req: &'i str) -> LocalDep<'i> {
    LocalDep { name, package: name, to: To::CratesIo { req }, ..PLAIN }
}

fn member<'i>(deps: &'i [LocalDep<'i>]) -> Local<'i> {
    Local { name: "app", version: "0.1.0", links: None, member: true, patches_crates_io: false, deps, features: &[] }
}

fn one<'i>(locals: &'i [Local<'i>], registry: &'i Registry) -> Result<Resolved<'i, 'static>, Refused<'i, 'static>> {
    match resolve_in(World { locals, rust: &[] }, &registry, alloc())? {
        Step::Resolved(resolved) => Ok(resolved),
        Step::Need(names) => panic!("needs {:?}", names.as_slice()),
    }
}

/// Why a member with `deps` alone is refused, in words.
fn refusal(deps: &[LocalDep<'_>], registry: &Registry) -> String {
    match one(&[member(deps)], registry) {
        Ok(resolved) => panic!("resolved: {}", said(&resolved)),
        Err(why) => shown(&why),
    }
}

fn said(resolved:&Resolved<'_, '_>) -> String {
    let all: Vec<String> = resolved.packages.iter().map(|it| format!("{} {}", it.name, it.version)).collect();
    all.join(", ")
}

fn shown(why: &Refused<'_, '_>) -> String {
    let mut out = blaze_own::String::new_in(alloc());
    out.show(why);
    out.as_str().to_string()
}

/// The highest admitted version that is not yanked; a second range of one crate is a second
/// package. Fails with the packages chosen, e.g. `left: "app 0.1.0, b 1.3.0", ..`.
#[test]
fn the_highest_admitted_version_is_chosen_once_per_range() {
    let registry = registry(&[
        line("a", "1.0.0", &dep("b", "^1.1"), ""),
        line("b", "0.9.0", "", ""),
        line("b", "1.1.0", "", ""),
        line("b", "1.2.0", "", ""),
        line("b", "1.3.0", "", r#""features":{},"yanked":true"#),
        line("b", "2.0.0", "", ""),
    ]);
    let deps = [on("a", "1"), on("b", "0.9")];
    assert_eq!(said(&one(&[member(&deps)], &registry).unwrap()), "a 1.0.0, app 0.1.0, b 0.9.0, b 1.2.0");
    let deps = [on("b", "=1.3.0")];
    let why = refusal(&deps, &registry);
    assert_eq!(why, "no version of `b` meets `=1.3.0`, which `app` 0.1.0 asks for (1 that would are yanked)");
}

/// A round names every record it lacks at once, and only those.
#[test]
fn a_round_names_what_it_lacks() {
    let registry = registry(&[line("a", "1.0.0", &format!("{},{}", dep("c", "1"), dep("d", "1")), "")]);
    let deps = [on("a", "1"), on("b", "1")];
    match resolve_in(World { locals: &[member(&deps)], rust: &[] }, &&registry, alloc()).unwrap() {
        Step::Need(names) => assert_eq!(names.as_slice(), ["b", "c", "d"]),
        Step::Resolved(resolved) => panic!("{}", said(&resolved)),
    }
}

/// `x` 1.2 needs `y` 2, which `links` what the pinned `z` does: the search goes back to `x` 1.1.
#[test]
fn a_dead_end_goes_back_to_an_older_version() {
    let registry = registry(&[
        line("x", "1.1.0", "", ""),
        line("x", "1.2.0", &dep("y", "2"), ""),
        line("y", "2.0.0", "", r#""features":{},"links":"native""#),
        line("z", "1.0.0", "", r#""features":{},"links":"native""#),
    ]);
    let deps = [on("x", "1"), on("z", "1")];
    assert_eq!(said(&one(&[member(&deps)], &registry).unwrap()), "app 0.1.0, x 1.1.0, z 1.0.0");
    let deps = [on("x", "1.2"), on("z", "1")];
    let why = refusal(&deps, &registry);
    assert!(why.contains("conflicts with"), "{why}");
}

/// Optional dependencies come with the features that name them (`dep:`, `d/f`, the weak `d?/f`),
/// and with none otherwise; dev dependencies come with members alone.
#[test]
fn features_bring_optional_dependencies() {
    let optional = |name: &str, kind: &str, optional: bool| {
        format!(r#"{{"name":"{name}","req":"1","features":[],"optional":{optional},"default_features":true,"target":null,"kind":"{kind}"}}"#)
    };
    let deps = [
        optional("p", "normal", true),
        optional("q", "normal", true),
        optional("r", "normal", true),
        optional("s", "normal", true),
        optional("t", "dev", false),
    ]
    .join(",");
    let registry = registry(&[
        line("a", "1.0.0", &deps, r#""features":{"fp":["dep:p"],"fq":["q/std"],"fr":["r?/std"],"default":["fp"]}"#),
        line("p", "1.0.0", "", ""),
        line("q", "1.0.0", "", r#""features":{"std":[]}"#),
        line("r", "1.0.0", "", r#""features":{"std":[]}"#),
        line("s", "1.0.0", "", ""),
    ]);
    let with = |features: &'static [&'static str], default_features: bool| {
        let deps = [LocalDep { features, default_features, ..on("a", "1") }];
        said(&one(&[member(&deps)], &registry).unwrap())
    };
    assert_eq!(with(&[], true), "a 1.0.0, app 0.1.0, p 1.0.0");
    assert_eq!(with(&[], false), "a 1.0.0, app 0.1.0");
    assert_eq!(with(&["fq"], false), "a 1.0.0, app 0.1.0, q 1.0.0");
    assert_eq!(with(&["fr"], false), "a 1.0.0, app 0.1.0, r 1.0.0");
    assert_eq!(with(&["s"], false), "a 1.0.0, app 0.1.0, s 1.0.0");
    let deps = [LocalDep { features: &["p"], ..on("a", "1") }];
    let why = refusal(&deps, &registry);
    assert_eq!(why, "no version of `a` that `app` 0.1.0 admits has the feature `p`");
}

/// A version the toolchain is too old for is tried after every other, and still chosen when it
/// is the only one.
#[test]
fn a_version_too_new_for_the_toolchain_comes_last() {
    let registry = registry(&[
        line("a", "1.0.0", "", r#""features":{},"rust_version":"1.60""#),
        line("a", "1.1.0", "", r#""features":{},"rust_version":"1.90""#),
    ]);
    let chosen = |req: &'static str| {
        let deps = [on("a", req)];
        let locals = [member(&deps)];
        match resolve_in(World { locals: &locals, rust: &[[1, 80, 0]] }, &&registry, alloc()).unwrap() {
            Step::Resolved(resolved) => said(&resolved),
            Step::Need(_) => panic!("needs a record"),
        }
    };
    assert_eq!(chosen("1"), "a 1.0.0, app 0.1.0");
    assert_eq!(chosen("1.1"), "a 1.1.0, app 0.1.0");
}

/// The text cargo writes, and what blaze's one reader of it reads back.
#[test]
fn the_lock_is_written_as_cargo_writes_it() {
    let registry = registry(&[
        line("a", "1.0.0", &format!("{},{}", dep("b", "1"), dep("c", "1")), ""),
        line("b", "1.0.0", "", ""),
        line("b", "2.0.0", "", ""),
        line("c", "1.0.0", "", ""),
    ]);
    let deps = [on("a", "1"), on("b", "2"), LocalDep { name: "util", package: "util", to: To::Local(1), ..PLAIN }];
    let features = [LocalFeature { name: "extra", enables: &["util/x"] }];
    let util = Local {
        name: "util",
        version: "0.0.0",
        member: false,
        features: &[LocalFeature { name: "x", enables: &[] }],
        ..member(&[])
    };
    let locals = [Local { features: &features, ..member(&deps) }, util];
    let text = lock_in(&one(&locals, &registry).unwrap(), alloc());
    let sum = "ab".repeat(32);
    let from = format!("source = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"{sum}\"\n");
    let want = format!(
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n\
         [[package]]\nname = \"a\"\nversion = \"1.0.0\"\n{from}dependencies = [\n \"b 1.0.0\",\n \"c\",\n]\n\n\
         [[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"a\",\n \"b 2.0.0\",\n \"util\",\n]\n\n\
         [[package]]\nname = \"b\"\nversion = \"1.0.0\"\n{from}\n\
         [[package]]\nname = \"b\"\nversion = \"2.0.0\"\n{from}\n\
         [[package]]\nname = \"c\"\nversion = \"1.0.0\"\n{from}\n\
         [[package]]\nname = \"util\"\nversion = \"0.0.0\"\n"
    );
    assert_eq!(text.as_str(), want);
    let lock = blaze_manifest::lock::Lock::read(text.as_str().as_bytes(), alloc()).unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(lock.packages.len(), 6);
}

const NAMES: [&str; 4] = ["a", "b", "c", "d"];
const VERSIONS: [&str; 3] = ["1.0.0", "1.1.0", "2.0.0"];
/// Each requirement and which of [`VERSIONS`] it admits.
const REQS: [(&str, [bool; 3]); 5] = [
    ("1", [true, true, false]),
    ("=1.0.0", [true, false, false]),
    ("1.1", [false, true, false]),
    ("2", [false, false, true]),
    (">=1.1", [false, true, true]),
];

/// A drawn version: its dependencies (crate, requirement), and which of two names it `links`
/// (0: neither).
type Drawn = (Vec<(usize, usize)>, usize);

/// Whether the packages `held` (a set of versions of each crate) can be the whole graph: one a
/// range, at most one that `links` a name, and each dependency of the roots and of each met.
fn is_solution(held: &[[bool; 3]; 4], roots: &[(usize, usize)], all: &[[Option<Drawn>; 3]; 4]) -> bool {
    let met = |deps: &[(usize, usize)]| deps.iter().all(|(krate, req)| (0..3).any(|v| held[*krate][v] && REQS[*req].1[v]));
    let mut links = [0; 3];
    for krate in 0..4 {
        if held[krate][0] && held[krate][1] {
            return false;
        }
        for v in 0..3 {
            match (held[krate][v], &all[krate][v]) {
                (false, _) => {}
                (true, None) => return false,
                (true, Some((deps, link))) => {
                    links[*link] += 1;
                    if !met(deps) {
                        return false;
                    }
                }
            }
        }
    }
    links[1] <= 1 && links[2] <= 1 && met(roots)
}

fn case(tape: &Tape, plant: Plant) -> Result<(), Broke> {
    PLANT.set(plant);
    let ended = case_inner(tape);
    PLANT.set(Plant::None);
    ended
}

fn case_inner(tape: &Tape) -> Result<(), Broke> {
    let draw = |most: u64| -> Vec<(usize, usize)> {
        (0..tape.below(most + 1, "deps")).map(|_| (tape.index(4, "crate"), tape.index(REQS.len(), "req"))).collect()
    };
    let all: [[Option<Drawn>; 3]; 4] = core::array::from_fn(|krate| {
        core::array::from_fn(|v| {
            // The first version is always there, so that every name has a file.
            (v == 0 || !tape.one_in(4, "absent")).then(|| {
                let mut deps = draw(2);
                deps.retain(|(to, _)| *to != krate);
                deps.sort_unstable();
                deps.dedup_by_key(|it| it.0);
                (deps, tape.index(3, "links"))
            })
        })
    });
    let mut roots = draw(4);
    roots.sort_unstable();
    roots.dedup_by_key(|it| it.0);

    let mut lines = Vec::new();
    for (krate, versions) in all.iter().enumerate() {
        for (v, drawn) in versions.iter().enumerate() {
            let Some((deps, links)) = drawn else { continue };
            let deps: Vec<String> = deps.iter().map(|(to, req)| dep(NAMES[*to], REQS[*req].0)).collect();
            let rest = ["", r#""features":{},"links":"m""#, r#""features":{},"links":"n""#][*links];
            lines.push(line(NAMES[krate], VERSIONS[v], &deps.join(","), rest));
        }
    }
    let registry = registry(&lines);
    let deps: Vec<LocalDep<'_>> = roots.iter().map(|(to, req)| on(NAMES[*to], REQS[*req].0)).collect();
    let locals = [member(&deps)];
    match one(&locals, &registry) {
        Ok(resolved) => {
            let mut held = [[false; 3]; 4];
            for it in resolved.packages.iter().filter(|it| it.cksum.is_some()) {
                let krate = NAMES.iter().position(|name| *name == it.name).expect("a crate");
                held[krate][VERSIONS.iter().position(|v| *v == it.version).expect("a version")] = true;
            }
            tape.reached("resolved");
            match is_solution(&held, &roots, &all) {
                true => Ok(()),
                false => Err(Broke::Oracle(format!("no solution: {}", said(&resolved)))),
            }
        }
        Err(why) => {
            tape.reached("refused");
            for bits in 0..1u32 << 12 {
                let held: [[bool; 3]; 4] = core::array::from_fn(|krate| core::array::from_fn(|v| bits >> (krate * 3 + v) & 1 == 1));
                if is_solution(&held, &roots, &all) {
                    return Err(Broke::Oracle(format!("a solution was missed: {held:?}: {}", shown(&why))));
                }
            }
            Ok(())
        }
    }
}

/// What is resolved is a solution, and what is refused has none.
#[test]
fn the_search_agrees_with_every_assignment() {
    blaze_sim::check(Config::cases(4000), |tape| case(tape, Plant::None));
}

/// Passes when the oracle catches the planted bug: a choice gone back to that forgets what the
/// dead end past it depended on gives up on a registry that has a solution.
#[test]
fn the_oracle_catches_a_search_that_forgets_why_it_went_back() {
    blaze_sim::control(Config::cases(4000), Plant::None, Plant::ForgetsWhy, "a solution was missed", case);
}
