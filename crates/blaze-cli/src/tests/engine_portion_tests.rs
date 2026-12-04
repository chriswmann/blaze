//! engine_portion.rs's rule: a large plan runs in portions that only advance, each the scope of
//! one request, and the last runs the rest whole.

use super::*;
use blaze_drive::{Kind, Name};
use blaze_engine::{Phase, Planned, Scope, Stage};
use blaze_ids::ContentId;
use crate::engine_portion::{CRATES_A_REQUEST, Portion, TASKS_A_REQUEST};

fn planned(kind: Kind, stage: Stage, at: usize) -> Planned {
    planned_at(kind, stage, 0, at)
}

fn planned_at(kind: Kind, stage: Stage, wave: u16, at: usize) -> Planned {
    let name = Name::new(kind, ContentId::of("engine_portion_tests task", &at.to_le_bytes()));
    Planned { name, phase: Phase::new(stage, wave), source: ContentId::of("engine_portion_tests source", &at.to_le_bytes()), file: name }
}

/// A cold plan: some names, a head a body (each head its own file), and more than two portions
/// of heads and of bodies. Each request
/// runs its portion; what it did not run stays planned (owed), and the next portion is taken
/// from it. The portions advance and end in `All`, and every task runs in one of them.
#[test]
fn a_large_plan_runs_in_portions_that_advance_and_end_whole() {
    let io = Io::simulated(SimWorld::new(11, Limits::USUAL));
    let heap = super::engine_check_tests::opts(&io, 2, false).heap;
    let bodies = TASKS_A_REQUEST * 2 + 7;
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
        let portion = Portion::of(left, after, heap.shared());
        for (task, n) in plan.iter().zip(runs.iter_mut()) {
            // A task run stands: the next request's plan holds only what is left.
            if *n == 0 && portion.runs(task) {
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
    assert_eq!(ran[0], Portion::Through(Stage::Names));
    assert!(matches!(ran[1], Portion::Heads { .. }) && matches!(ran[2], Portion::Heads { .. }), "{ran:?}");
    assert_eq!(ran[3], Portion::Through(Stage::Heads));
    assert!(matches!(ran[4], Portion::Bodies { .. }) && matches!(ran[5], Portion::Bodies { .. }), "{ran:?}");
    assert_eq!(ran.len(), 7, "two portions of heads and of bodies, then the rest whole: {ran:?}");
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
    assert_eq!(Portion::of(plan.iter(), None, heap.shared()), Portion::Through(Stage::Names));
    assert_eq!(Portion::of(plan.iter(), Some(Portion::Through(Stage::Names)), heap.shared()), Portion::Through(Stage::Heads));
}

/// A small plan is one request: no portion.
#[test]
fn a_small_plan_runs_whole() {
    let io = Io::simulated(SimWorld::new(11, Limits::USUAL));
    let heap = super::engine_check_tests::opts(&io, 2, false).heap;
    let plan: std::vec::Vec<Planned> = (0..TASKS_A_REQUEST).map(|at| planned(Kind::BodyCheck, Stage::Bodies, at)).collect();
    assert_eq!(Portion::of(plan.iter(), None, heap.shared()), Portion::All);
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
        let portion = Portion::of(left, after, heap.shared());
        let mut this = 0usize;
        let mut waves: std::vec::Vec<u16> = std::vec::Vec::new();
        for (task, n) in plan.iter().zip(runs.iter_mut()) {
            if *n == 0 && portion.runs(task) {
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

/// More heads than a portion holds: Heads runs in portions of whole files, each past the one
/// before, no portion past the bound, and every head runs.
#[test]
fn many_heads_run_in_portions_of_whole_files() {
    let io = Io::simulated(SimWorld::new(11, Limits::USUAL));
    let heap = super::engine_check_tests::opts(&io, 2, false).heap;
    let per_file = 7;
    let files = (TASKS_A_REQUEST * 2) / per_file + 3;
    let mut plan: std::vec::Vec<Planned> = std::vec::Vec::new();
    for file in 0..files {
        let file_name = Name::new(Kind::FileItems, ContentId::of("engine_portion_tests file", &file.to_le_bytes()));
        plan.extend((0..per_file).map(|at| Planned { file: file_name, ..planned(Kind::Signature, Stage::Heads, 100 + file * per_file + at) }));
    }
    let mut runs = vec![0u32; plan.len()];
    let mut after = None;
    let mut heads_portions = 0;
    loop {
        let left = plan.iter().zip(runs.iter()).filter(|(_, n)| **n == 0).map(|(task, _)| task);
        let portion = Portion::of(left, after, heap.shared());
        let mut this = 0usize;
        for (task, n) in plan.iter().zip(runs.iter_mut()) {
            if *n == 0 && portion.runs(task) {
                *n = 1;
                this += 1;
            }
        }
        if let Portion::Heads { last_file } = portion {
            heads_portions += 1;
            assert!(this <= TASKS_A_REQUEST, "{portion:?} ran {this} heads");
            assert!(plan.iter().all(|task| task.file > last_file || portion.runs(task)), "{portion:?} split a file");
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
