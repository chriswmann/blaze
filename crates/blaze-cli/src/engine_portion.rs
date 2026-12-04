//! How much of its plan one engine request runs: a check whose plan is larger than
//! [`TASKS_A_REQUEST`] runs a portion of it, commits that portion's rows as an answer (the rows
//! form, read in place by the next request), owes the rest, and the command starts the next
//! request at once (engine_check.rs `check_live`). A request's arena then holds one portion's
//! rows and cells, never the workspace's (docs/v2/plan/design/request-rows-spill.md).
//!
//! THE RULE, from the plan alone (the planned tasks the last answer holds no row of under today's
//! key, and the owed ones), never from memory (rule 50). A reader entered because a cell it read
//! moved is not counted: an edit that moves a cell every body reads runs as one request.
//! - at most [`TASKS_A_REQUEST`] tasks planned, at most [`BODIES_A_REQUEST`] of them bodies: the
//!   whole plan ([`Portion::All`]);
//! - else, the earliest stage with work at or before Names: Units through Names, the Names
//!   tasks of the lowest waves only while more than [`CRATES_A_REQUEST`] are left (a wave is a
//!   crate's depth, so a crate runs in the portion of its last dependency or a later one);
//! - else, Heads with work: through Heads, the Heads tasks of the first packages only while more
//!   than [`TASKS_A_REQUEST`] are left ([`HeadGroups`]: a head reads its own package's heads in
//!   its stage and a dependency's through its names record, so a package's heads run together;
//!   split by file, a cold check of blaze lost 4 of its 118 errors), the impl tables last;
//! - else, the first [`BODIES_A_REQUEST`] bodies by name, and nothing of Lints, while more than
//!   that many bodies are planned; then the whole plan.
//!
//! Each portion counts only what the one before it did not run, so the portions only advance.
//!
//! A portion is a [`Scope`] with its [`HeadGroups`] ([`Scoped`]): what it does not run is planned, compared and owed (blaze-engine
//! engine.rs invariant 5), so the next request enters it. The last request is [`Portion::All`]
//! and prints the whole answer; the ones before print nothing (`Shown::quiet`).

use blaze_drive::Name;
use blaze_engine::{Planned, Scope, Stage};

/// The most tasks one request plans before the check runs its plan in portions. A cold check
/// of blaze-emit keeps about 132 KB a body (the design's table): 40,000 bodies are about 5 GB.
pub(crate) const TASKS_A_REQUEST: usize = 40_000;

/// The most bodies one Bodies portion runs while more are left: a cold check of blaze in
/// portions of 40,000 peaked at 9.25 GB resident in its body requests (3.2 GB of request arena
/// each, the rest the frames, chunks and records the bodies read).
pub(crate) const BODIES_A_REQUEST: usize = 20_000;

/// The most Names tasks (crates) one portion runs while more are left: a cold Names request of
/// blaze's 1,437 crates held 7.9 GB of request arena (`Api`) at its end and peaked the check
/// (docs/v2/plan/design/request-rows-spill.md).
pub(crate) const CRATES_A_REQUEST: usize = 500;

/// The part of its plan a request runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Portion {
    /// Every task.
    All,
    /// Every task of this stage and the ones before it.
    Through(Stage),
    /// Every task before Names, and the Names tasks of waves at most `last_wave`.
    Names { last_wave: u16 },
    /// Every task before Heads, and the Heads tasks of the packages ranked at most `last_group`
    /// ([`HeadGroups`]).
    Heads { last_group: u32 },
    /// Every task before Bodies, and the bodies named at most `last`.
    Bodies { last: Name },
}

/// Each Heads task's file's package rank, by file, sorted (engine_check.rs: from the outlined
/// files' paths, [`package_of`]); a file not in it (an impl tables task's) has none and runs in
/// the last Heads portion.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HeadGroups<'g> {
    pub(crate) by_file: &'g [(Name, u32)],
}

impl HeadGroups<'_> {
    /// The package rank of `file`, if it is an outlined file's.
    pub(crate) fn of(&self, file: Name) -> Option<u32> {
        self.by_file.binary_search_by_key(&file, |(one, _)| *one).ok().map(|at| self.by_file[at].1)
    }
}

/// The package a checkout path's file is of: the path before its first `src`, `tests`, `benches`
/// or `examples` directory, else its directory.
pub(crate) fn package_of(path: &[u8]) -> &[u8] {
    let mut at = 0usize;
    for part in path.split(|byte| *byte == b'/') {
        if matches!(part, b"src" | b"tests" | b"benches" | b"examples") {
            return &path[..at.saturating_sub(1)];
        }
        at = at.saturating_add(part.len()).saturating_add(1);
    }
    match path.iter().rposition(|byte| *byte == b'/') {
        Some(slash) => &path[..slash],
        None => &[],
    }
}

/// A portion with the Heads groups it reads: the engine's scope.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scoped<'g> {
    pub(crate) portion: Portion,
    pub(crate) groups: HeadGroups<'g>,
}

impl Scope for Scoped<'_> {
    fn runs(&self, task: &Planned) -> bool {
        self.portion.runs(task, self.groups)
    }
}

impl Portion {
    /// Whether this portion runs `task` (`groups`: the Heads tasks' packages).
    pub(crate) fn runs(&self, task: &Planned, groups: HeadGroups<'_>) -> bool {
        match *self {
            Portion::All => true,
            Portion::Through(stage) => task.phase.stage <= stage,
            Portion::Heads { last_group } => task.phase.stage < Stage::Heads || (task.phase.stage == Stage::Heads && groups.of(task.file).is_some_and(|group| group <= last_group)),
            Portion::Names { last_wave } => task.phase.stage < Stage::Names || (task.phase.stage == Stage::Names && task.phase.wave <= last_wave),
            Portion::Bodies { last } => task.phase.stage < Stage::Bodies || (task.phase.stage == Stage::Bodies && task.name <= last),
        }
    }

    /// The portion of a plan whose `planned` tasks are to be entered (a task both planned and
    /// owed counted twice: an upper bound), by THE RULE, over the tasks the check's last portion
    /// (`after`) did not run: each portion runs past the one before, so a task owed again by
    /// every request (a build script that cannot start) holds no portion back, and the check
    /// ends after its Names portions (one a [`CRATES_A_REQUEST`] crates, by wave), Heads, and one
    /// a [`BODIES_A_REQUEST`] bodies.
    pub(crate) fn of<'p, I: Iterator<Item = &'p Planned> + Clone>(planned: I, after: Option<Portion>, groups: HeadGroups<'_>, alloc: blaze_own::SharedAlloc<'_>) -> Portion {
        let left = planned.filter(move |task| after.is_none_or(|after| !after.runs(task, groups)));
        if left.clone().count() <= TASKS_A_REQUEST && left.clone().filter(|task| task.phase.stage == Stage::Bodies).count() <= BODIES_A_REQUEST {
            return Portion::All;
        }
        match left.clone().map(|task| task.phase.stage).min() {
            Some(stage) if stage <= Stage::Names => return Self::names(left, alloc),
            Some(Stage::Heads) => return Self::heads(left, groups, alloc),
            Some(Stage::Bodies) => {}
            Some(_) | None => return Portion::All,
        }
        let mut bodies: blaze_engine::SVec<'_, Name> = blaze_engine::SVec::new_in(alloc);
        bodies.extend(left.filter(|task| task.phase.stage == Stage::Bodies).map(|task| task.name));
        bodies.sort_unstable();
        bodies.dedup();
        match bodies.get(BODIES_A_REQUEST) {
            Some(_) => Portion::Bodies { last: bodies[BODIES_A_REQUEST - 1] },
            None => Portion::All,
        }
    }

    /// Units through Names over `left` (the tasks no earlier portion ran): every Names task while
    /// at most [`CRATES_A_REQUEST`] are left, else those of the lowest waves whose count is at
    /// most that (at least the lowest wave's, however many).
    fn names<'p>(left: impl Iterator<Item = &'p Planned>, alloc: blaze_own::SharedAlloc<'_>) -> Portion {
        let mut waves: blaze_engine::SVec<'_, u16> = blaze_engine::SVec::new_in(alloc);
        waves.extend(left.filter(|task| task.phase.stage == Stage::Names).map(|task| task.phase.wave));
        if waves.len() <= CRATES_A_REQUEST {
            return Portion::Through(Stage::Names);
        }
        waves.sort_unstable();
        let lowest = waves[0];
        // The wave of the last task within the bound; its wave is taken only if every task of it
        // fits, else the wave before it (never below the lowest).
        let at_bound = waves[CRATES_A_REQUEST];
        let last_wave = match waves[CRATES_A_REQUEST - 1] == at_bound {
            true => at_bound.saturating_sub(1).max(lowest),
            false => waves[CRATES_A_REQUEST - 1],
        };
        Portion::Names { last_wave }
    }

    /// Through Heads over `left`: every Heads task while at most [`TASKS_A_REQUEST`] are left,
    /// else those of the first packages by rank (whole packages) whose count is at most that (at
    /// least the first package's, however many); the impl tables (no package) in the last.
    fn heads<'p>(left: impl Iterator<Item = &'p Planned>, groups: HeadGroups<'_>, alloc: blaze_own::SharedAlloc<'_>) -> Portion {
        let mut ranks: blaze_engine::SVec<'_, u32> = blaze_engine::SVec::new_in(alloc);
        let mut all = 0usize;
        for task in left.filter(|task| task.phase.stage == Stage::Heads) {
            all += 1;
            if let Some(rank) = groups.of(task.file) {
                ranks.push(rank);
            }
        }
        if all <= TASKS_A_REQUEST || ranks.is_empty() {
            return Portion::Through(Stage::Heads);
        }
        ranks.sort_unstable();
        let Some(&at_bound) = ranks.get(TASKS_A_REQUEST) else {
            // Every package fits; the impl tables run in the next portion.
            return Portion::Heads { last_group: ranks[ranks.len() - 1] };
        };
        // The last package wholly within the bound: the one before the package the bound cuts.
        let cut = ranks.partition_point(|rank| *rank < at_bound);
        let last_group = match cut {
            0 => ranks[0],
            _ => ranks[cut - 1],
        };
        Portion::Heads { last_group }
    }
}
