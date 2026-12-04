//! How much of its plan one engine request runs: a check whose plan is larger than
//! [`TASKS_A_REQUEST`] runs a portion of it, commits that portion's rows as an answer (the rows
//! form, read in place by the next request), owes the rest, and the command starts the next
//! request at once (engine_check.rs `check_live`). A request's arena then holds one portion's
//! rows and cells, never the workspace's (docs/v2/plan/design/request-rows-spill.md).
//!
//! THE RULE, from the plan alone (the planned tasks the last answer holds no row of under today's
//! key, and the owed ones), never from memory (rule 50). A reader entered because a cell it read
//! moved is not counted: an edit that moves a cell every body reads runs as one request.
//! - at most [`TASKS_A_REQUEST`] tasks planned: the whole plan ([`Portion::All`]);
//! - else, the earliest stage with work at or before Names: Units through Names;
//! - else, Heads with work: through Heads;
//! - else, the first [`TASKS_A_REQUEST`] bodies by name, and nothing of Lints, while more than
//!   that many bodies are planned; then the whole plan.
//!
//! Each portion counts only what the one before it did not run, so the portions only advance.
//!
//! A portion is a [`Scope`]: what it does not run is planned, compared and owed (blaze-engine
//! engine.rs invariant 5), so the next request enters it. The last request is [`Portion::All`]
//! and prints the whole answer; the ones before print nothing (`Shown::quiet`).

use blaze_drive::Name;
use blaze_engine::{Planned, Scope, Stage};

/// The most tasks one request plans before the check runs its plan in portions. A cold check
/// of blaze-emit keeps about 132 KB a body (the design's table): 40,000 bodies are about 5 GB.
pub(crate) const TASKS_A_REQUEST: usize = 40_000;

/// The part of its plan a request runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Portion {
    /// Every task.
    All,
    /// Every task of this stage and the ones before it.
    Through(Stage),
    /// Every task before Bodies, and the bodies named at most `last`.
    Bodies { last: Name },
}

impl Scope for Portion {
    fn runs(&self, task: &Planned) -> bool {
        match *self {
            Portion::All => true,
            Portion::Through(stage) => task.phase.stage <= stage,
            Portion::Bodies { last } => task.phase.stage < Stage::Bodies || (task.phase.stage == Stage::Bodies && task.name <= last),
        }
    }
}

impl Portion {
    /// The portion of a plan whose `planned` tasks are to be entered (a task both planned and
    /// owed counted twice: an upper bound), by THE RULE, over the tasks the check's last portion
    /// (`after`) did not run: each portion runs past the one before, so a task owed again by
    /// every request (a build script that cannot start) holds no portion back, and the check
    /// ends after at most two portions and one a [`TASKS_A_REQUEST`] bodies.
    pub(crate) fn of<'p, I: Iterator<Item = &'p Planned> + Clone>(planned: I, after: Option<Portion>, alloc: blaze_own::SharedAlloc<'_>) -> Portion {
        let left = planned.filter(move |task| after.is_none_or(|after| !after.runs(task)));
        if left.clone().count() <= TASKS_A_REQUEST {
            return Portion::All;
        }
        match left.clone().map(|task| task.phase.stage).min() {
            Some(stage) if stage <= Stage::Names => return Portion::Through(Stage::Names),
            Some(Stage::Heads) => return Portion::Through(Stage::Heads),
            Some(Stage::Bodies) => {}
            Some(_) | None => return Portion::All,
        }
        let mut bodies: blaze_engine::SVec<'_, Name> = blaze_engine::SVec::new_in(alloc);
        bodies.extend(left.filter(|task| task.phase.stage == Stage::Bodies).map(|task| task.name));
        bodies.sort_unstable();
        bodies.dedup();
        match bodies.get(TASKS_A_REQUEST) {
            Some(_) => Portion::Bodies { last: bodies[TASKS_A_REQUEST - 1] },
            None => Portion::All,
        }
    }
}
