//! engine_portion.rs's rule: a large plan runs in portions that only advance, each the scope of
//! one request, and the last runs the rest whole.

use super::*;
use blaze_drive::{Kind, Name};
use blaze_engine::{Phase, Planned, Scope, Stage};
use blaze_ids::ContentId;
use crate::engine_portion::{BODIES_A_REQUEST, CRATES_A_REQUEST, HeadGroups, Portion, TASKS_A_REQUEST, package_of};

/// No outlined files: every Heads task an impl tables task's, run in the last Heads portion.
const NO_GROUPS: HeadGroups<'static> = HeadGroups { by_file: &[] };

fn planned(kind: Kind, stage: Stage, at: usize) -> Planned {
    planned_at(kind, stage, 0, at)
}

fn planned_at(kind: Kind, stage: Stage, wave: u16, at: usize) -> Planned {
    let name = Name::new(kind, ContentId::of("engine_portion_tests task", &at.to_le_bytes()));
    Planned { name, phase: Phase::new(stage, wave), source: ContentId::of("engine_portion_tests source", &at.to_le_bytes()), file: name }
}

/// A cold plan: some names, a head a body (no head in an outlined file: all in one Heads
/// portion), and more than two portions of bodies. Each request
/// runs its portion; what it did not run stays planned (owed), and the next portion is taken
/// from it. The portions advance and end in `All`, and every task runs in one of them.
#[test]
fn a_large_plan_runs_in_portions_that_advance_and_end_whole() {
    let io = Io::simulated(SimWorld::new(11, Limits::USUAL));
    let heap = super::engine_check_tests::opts(&io, 2, false).heap;
    let bodies = TASKS_A_REQUEST.max(BODIES_A_REQUEST * 2) + 7;
    let mut plan: std::vec::Vec<Planned> = std::vec::Vec::new();
    plan.extend((0..10).map(|at| planned(Kind::Signature, Stage::Names, at)));
    plan.extend((0..bodies).map(|at| planned(Kind::Signature, Stage::Heads, 100 + at)));
    plan.extend((0..bodies).map(|at| planned(Kind::BodyCheck, Stage::Bodies, 1_000_000 + at)));
    plan.extend((0..3).map(|at| planned(Kind::Lint, Stage::Lints, 9_000_000 + at)));
    let mut ran: std::vec::Vec<Portion> = std::vec::Vec::new();
    let mut after = None;
    let mut runs = vec![0u32; plan.len()];
    loop {
        let left = plan.iter().zip(runs.iter()).filter(|(_, n)| **n == 0).map(|(task, _)| task);
        let portion = Portion::of(left, after, NO_GROUPS, heap.shared());
        for (task, n) in plan.iter().zip(runs.iter_mut()) {
            // A task run stands: the next request's plan holds only what is left.
            if *n == 0 && portion.runs(task, NO_GROUPS) {
                *n = 1;
            }
        }
        ran.push(portion);
        if portion == Portion::All {
            break;
        }
        assert!(ran.len() < 12, "the portions never end: {ran:?}");
        after = Some(portion);
    }
    assert_eq!(&ran[..2], &[Portion::Through(Stage::Names), Portion::Through(Stage::Heads)]);
    assert!(matches!(ran[2], Portion::Bodies { .. }) && matches!(ran[3], Portion::Bodies { .. }), "{ran:?}");
    assert_eq!(ran.len(), 5, "two portions of bodies, then the rest whole: {ran:?}");
    assert!(runs.iter().all(|n| *n == 1), "every task runs in some portion");
}

/// A task owed again by every request (a build script that cannot start) holds no portion back:
/// the portion after `Through(Names)` is `Through(Heads)` while it is still planned.
#[test]
fn a_task_owed_again_holds_no_portion_back() {
    let io = Io::simulated(SimWorld::new(11, Limits::USUAL));
    let heap = super::engine_check_tests::opts(&io, 2, false).heap;
    let mut plan: std::vec::Vec<Planned> = std::vec::Vec::new();
    plan.push(planned(Kind::Script, Stage::Scripts, 0));
    plan.extend((0..TASKS_A_REQUEST + 1).map(|at| planned(Kind::Signature, Stage::Heads, 100 + at)));
    assert_eq!(Portion::of(plan.iter(), None, NO_GROUPS, heap.shared()), Portion::Through(Stage::Names));
    assert_eq!(Portion::of(plan.iter(), Some(Portion::Through(Stage::Names)), NO_GROUPS, heap.shared()), Portion::Through(Stage::Heads));
}

/// A small plan is one request: no portion.
#[test]
fn a_small_plan_runs_whole() {
    let io = Io::simulated(SimWorld::new(11, Limits::USUAL));
    let heap = super::engine_check_tests::opts(&io, 2, false).heap;
    let plan: std::vec::Vec<Planned> = (0..BODIES_A_REQUEST).map(|at| planned(Kind::BodyCheck, Stage::Bodies, at)).collect();
    assert_eq!(Portion::of(plan.iter(), None, NO_GROUPS, heap.shared()), Portion::All);
}

/// More crates than a portion holds: Names runs in portions by wave, each after the waves of the
/// one before, no portion past the bound but a single wave's, and no wave split between two.
#[test]
fn many_crates_run_names_in_portions_by_wave() {
    let io = Io::simulated(SimWorld::new(11, Limits::USUAL));
    let heap = super::engine_check_tests::opts(&io, 2, false).heap;
    let per_wave = CRATES_A_REQUEST / 3;
    let mut plan: std::vec::Vec<Planned> = std::vec::Vec::new();
    for wave in 0..7u16 {
        plan.extend((0..per_wave).map(|at| planned_at(Kind::Signature, Stage::Names, wave, usize::from(wave) * 10_000 + at)));
    }
    plan.extend((0..TASKS_A_REQUEST).map(|at| planned(Kind::BodyCheck, Stage::Bodies, 1_000_000 + at)));
    let mut runs = vec![0u32; plan.len()];
    let mut after = None;
    let mut names_portions = 0;
    loop {
        let left = plan.iter().zip(runs.iter()).filter(|(_, n)| **n == 0).map(|(task, _)| task);
        let portion = Portion::of(left, after, NO_GROUPS, heap.shared());
        let mut this = 0usize;
        let mut waves: std::vec::Vec<u16> = std::vec::Vec::new();
        for (task, n) in plan.iter().zip(runs.iter_mut()) {
            if *n == 0 && portion.runs(task, NO_GROUPS) {
                *n = 1;
                if task.phase.stage == Stage::Names {
                    this += 1;
                    waves.push(task.phase.wave);
                }
            }
        }
        if matches!(portion, Portion::Names { .. }) {
            names_portions += 1;
            assert!(this <= CRATES_A_REQUEST, "{portion:?} ran {this} crates");
            // Every task of each wave it ran: none of those waves is left.
            assert!(plan.iter().zip(runs.iter()).all(|(task, n)| *n == 1 || task.phase.stage != Stage::Names || !waves.contains(&task.phase.wave)), "{portion:?} split a wave");
        }
        if portion == Portion::All {
            break;
        }
        assert!(names_portions < 10, "the portions never end");
        after = Some(portion);
    }
    assert!(names_portions >= 2, "the crates ran in {names_portions} Names portions");
    assert!(runs.iter().all(|n| *n == 1), "every task runs in some portion");
}

/// More heads than a portion holds: Heads runs in portions of whole packages, each past the one
/// before, no portion past the bound, the heads of no package (impl tables) in the last, and
/// every head runs.
#[test]
fn many_heads_run_in_portions_of_whole_packages() {
    let io = Io::simulated(SimWorld::new(11, Limits::USUAL));
    let heap = super::engine_check_tests::opts(&io, 2, false).heap;
    let per_file = 7;
    let files = (TASKS_A_REQUEST * 2) / per_file + 3;
    let packages = 40usize;
    let mut plan: std::vec::Vec<Planned> = std::vec::Vec::new();
    let mut by_file: std::vec::Vec<(Name, u32)> = std::vec::Vec::new();
    for file in 0..files {
        let file_name = Name::new(Kind::FileItems, ContentId::of("engine_portion_tests file", &file.to_le_bytes()));
        by_file.push((file_name, u32::try_from(file % packages).unwrap()));
        plan.extend((0..per_file).map(|at| Planned { file: file_name, ..planned(Kind::Signature, Stage::Heads, 100 + file * per_file + at) }));
    }
    plan.extend((0..5).map(|at| planned(Kind::ImplBucket, Stage::Heads, 9_000_000 + at)));
    by_file.sort_unstable_by_key(|(file, _)| *file);
    let groups = HeadGroups { by_file: &by_file };
    let mut runs = vec![0u32; plan.len()];
    let mut after = None;
    let mut heads_portions = 0;
    loop {
        let left = plan.iter().zip(runs.iter()).filter(|(_, n)| **n == 0).map(|(task, _)| task);
        let portion = Portion::of(left, after, groups, heap.shared());
        let mut this = 0usize;
        for (task, n) in plan.iter().zip(runs.iter_mut()) {
            if *n == 0 && portion.runs(task, groups) {
                *n = 1;
                this += 1;
            }
        }
        if let Portion::Heads { last_group } = portion {
            heads_portions += 1;
            assert!(this <= TASKS_A_REQUEST, "{portion:?} ran {this} heads");
            assert!(plan.iter().all(|task| groups.of(task.file).is_none_or(|group| group > last_group) || portion.runs(task, groups)), "{portion:?} split a package");
            assert!(plan.iter().filter(|task| task.name.kind == Kind::ImplBucket).all(|task| !portion.runs(task, groups)), "{portion:?} ran an impl tables task before the last");
        }
        if portion == Portion::All || portion == Portion::Through(Stage::Heads) {
            break;
        }
        assert!(heads_portions < 10, "the portions never end");
        after = Some(portion);
    }
    assert!(heads_portions >= 2, "the heads ran in {heads_portions} portions");
    assert!(runs.iter().all(|n| *n == 1), "every head runs in some portion");
}

/// A file's package is its path before `src`, `tests`, `benches` or `examples`.
#[test]
fn a_files_package_is_its_path_before_its_source_directory() {
    assert_eq!(package_of(b"crates/blaze-std/src/procs/req.rs"), b"crates/blaze-std");
    assert_eq!(package_of(b"crates/blaze-std/tests/unfinished.rs"), b"crates/blaze-std");
    assert_eq!(package_of(b"src/main.rs"), b"");
    assert_eq!(package_of(b"tools/x/build.rs"), b"tools/x");
}
