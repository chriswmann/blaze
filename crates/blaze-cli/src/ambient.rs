//! The environment a command was started in, as its workspace's own crates read it at compile
//! time: `env!("DATABASE_URL")` where neither cargo's variables nor a build script sets it (core
//! `env!`: "Inspects an environment variable at compile time"; cargo passes its own environment
//! to the compiler).
//!
//! One home for three things:
//! - WHO reads it: a workspace member's crate alone (`CrateEnv::with_ambient`). A dependency's
//!   record is kept in the home and shared by every checkout, so its crate sees none
//!   (agents/feature-requests.md, 2026-12-26);
//! - WHAT a read is (rule 21): a file of the runner's fact mount, [`ENV_FILES`]`<name>`, read as
//!   data (job_texts.rs `data`), its cell a `Given` one (engine_script_reads.rs `file_read`) and
//!   its answer the value's digest, `NONE` when unset. The sweep answers it again from the
//!   command's own environment each time (sweep.rs `FactFiles`), so exactly the tasks that asked
//!   for a changed variable run again;
//! - WHERE the reads are kept until the answer's leaf rows are written ([`AmbientVars::asked`]).
//!
//! The command's environment never changes while it runs, so an answer asked twice is one.

use blaze_ids::ContentId;
use std::alloc::Global;
use blaze_scope::crate_env::{Ambient, EnvUnknown};
use bstd::env::{Env, VarName};

use crate::engine_script_reads::{NONE, ReadKind};

/// Where a variable's read is in the runner's fact mount (sweep.rs `FACT_MOUNT`).
pub(crate) const ENV_FILES: &str = "/blaze/facts/env/";

/// The command's environment and which of its variables were asked for: one table, whichever
/// copy of this handle a crate's environment holds.
#[derive(Clone)] // clone: two refcounts, for a job's frame
pub(crate) struct AmbientVars {
    env: Env,
    asked: std::sync::Arc<blaze_core::lock::Lock<blaze_own::Vec<(blaze_own::String<Global>, ContentId), Global>>>,
}

impl AmbientVars {
    pub(crate) fn new(env: &Env) -> AmbientVars {
        // clone: a refcount, once a command.
        AmbientVars { env: env.clone(), asked: std::sync::Arc::new(blaze_core::lock::Lock::new("ambient variables asked", blaze_own::Vec::new_in(Global))) }
    }

    /// The answer of the read `path` (an [`ENV_FILES`] one): what the sweep compares.
    pub(crate) fn answer(&self, path: &str) -> Option<ContentId> {
        let value = self.value(path.strip_prefix(ENV_FILES)?).ok()?;
        Some(value.map_or(NONE, |value| blaze_proc_macro::script_sandbox::file_answer(value.as_bytes())))
    }

    fn value(&self, name: &str) -> Result<Option<&str>, EnvUnknown> {
        // No variable's name (empty, holding `=` or a zero byte): never set.
        let Ok(name) = VarName::new(name) else { return Ok(None) };
        self.env.get(&name).map_err(|_| EnvUnknown)
    }

    /// Notes that a task read `path`, so its leaf row is kept while a row of the answer reads it.
    fn note(&self, path: &str) {
        let Some(answer) = self.answer(path) else { return };
        let mut asked = self.asked.lock();
        if !asked.iter().any(|(held, _)| held.as_str() == path) {
            asked.push((blaze_own::String::from_str_in(path, Global), answer));
        }
    }

    /// Each read noted, once, sorted by its path.
    pub(crate) fn asked(&self) -> blaze_own::Vec<(blaze_own::String<Global>, ContentId), Global> {
        let mut all = blaze_own::Vec::new_in(Global);
        all.extend(self.asked.lock().iter().map(|(path, answer)| (blaze_own::String::from_str_in(path.as_str(), Global), *answer)));
        all.sort_unstable();
        all
    }
}

/// [`AmbientVars::asked`]'s reads as leaf rows' (engine_script_reads.rs `keep_rows_with`).
pub(crate) fn rows(asked: &[(blaze_own::String<Global>, ContentId)]) -> impl Iterator<Item = (ReadKind, &str, ContentId)> {
    asked.iter().map(|(path, answer)| (ReadKind::File, path.as_str(), *answer))
}

impl Ambient for AmbientVars {
    fn var(&self, name: &str) -> Result<Option<&str>, EnvUnknown> {
        self.note(blaze_own::format_in!(Global, "{ENV_FILES}{name}").as_str());
        self.value(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A variable's answer is its value's, an unset one's `NONE`, and a read is kept once.
    #[test]
    fn an_answer_is_the_values_and_a_read_is_kept_once() {
        let env = Env::from_vars(bstd::env::Vars::from_pairs_in(&[("A", "1"), ("B", "1"), ("C", "2")], blaze_own::testing::heap().shared()));
        let vars = AmbientVars::new(&env);
        let answer = |name: &str| vars.answer(&std::format!("{ENV_FILES}{name}")).expect("a variable's read");
        assert_eq!(answer("A"), answer("B"));
        assert_ne!(answer("A"), answer("C"));
        assert_eq!(answer("UNSET"), NONE);
        assert_eq!(vars.answer("/blaze/facts/pins"), None, "another file of the mount is no variable's");
        for name in ["C", "UNSET", "C"] {
            vars.note(&std::format!("{ENV_FILES}{name}"));
        }
        let asked = vars.asked();
        assert_eq!(asked.len(), 2);
        assert_eq!(rows(&asked).map(|(_, path, _)| path).collect::<std::vec::Vec<_>>(), ["/blaze/facts/env/C", "/blaze/facts/env/UNSET"]);
    }
}
