//! engine_portion.rs's rule: a large plan runs in portions that only advance, each the scope of
//! one request, and the last runs the rest whole.

use super::*;
use blaze_drive::{Kind, Name};
use blaze_engine::{Phase, Planned, Scope, Stage};
use blaze_ids::ContentId;
use crate::engine_portion::{Portion, TASKS_A_REQUEST};

fn planned(kind: Kind, stage: Stage, at: usize) -> Planned {
    let name = Name::new(kind, ContentId::of("engine_portion_tests task", &at.to_le_bytes()));
    Planned { name, phase: Phase::new(stage, 0), source: ContentId::of("engine_portion_tests source", &at.to_le_bytes()), file: name }
}

/// A cold plan: some names, a head a body, and more than two portions of bodies. Each request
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
        assert!(ran.len() < 10, "the portions never end: {ran:?}");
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
