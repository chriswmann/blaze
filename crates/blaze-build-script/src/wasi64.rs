//! WASI preview 1 as a `wasm64-blaze-wasip1` guest imports it: each function with the types of its
//! parameters at 64-bit pointers. blaze-ladder's link (`run/wasm64.rs`) takes an import's module
//! and signature from here, and blaze-proc-macro's tests hold the hosts to it.
//!
//! A program may declare the same names otherwise. The `wasi` crate 0.9 and 0.11 (mio, tokio)
//! declares each pointer an `i32`, right on wasm32 alone: its calls name no function a wasm64
//! host has.

/// The module a wasm64 guest imports preview 1 from.
pub const WASI64_MODULE: &str = "wasi_snapshot_preview1_64";

/// Every function of preview 1, sorted by name, with its parameters: `i` for an `i32`, `l` for an
/// `i64` (a pointer or a size among them). Each answers one `i32`, `proc_exit` nothing.
pub const PREVIEW1: [(&str, &str); 46] = [
    ("args_get", "ll"),
    ("args_sizes_get", "ll"),
    ("clock_res_get", "il"),
    ("clock_time_get", "ill"),
    ("environ_get", "ll"),
    ("environ_sizes_get", "ll"),
    ("fd_advise", "illi"),
    ("fd_allocate", "ill"),
    ("fd_close", "i"),
    ("fd_datasync", "i"),
    ("fd_fdstat_get", "il"),
    ("fd_fdstat_set_flags", "ii"),
    ("fd_fdstat_set_rights", "ill"),
    ("fd_filestat_get", "il"),
    ("fd_filestat_set_size", "il"),
    ("fd_filestat_set_times", "illi"),
    ("fd_pread", "illll"),
    ("fd_prestat_dir_name", "ill"),
    ("fd_prestat_get", "il"),
    ("fd_pwrite", "illll"),
    ("fd_read", "illl"),
    ("fd_readdir", "illll"),
    ("fd_renumber", "ii"),
    ("fd_seek", "ilil"),
    ("fd_sync", "i"),
    ("fd_tell", "il"),
    ("fd_write", "illl"),
    ("path_create_directory", "ill"),
    ("path_filestat_get", "iilll"),
    ("path_filestat_set_times", "iilllli"),
    ("path_link", "iillill"),
    ("path_open", "iillillil"),
    ("path_readlink", "illlll"),
    ("path_remove_directory", "ill"),
    ("path_rename", "illill"),
    ("path_symlink", "llill"),
    ("path_unlink_file", "ill"),
    ("poll_oneoff", "llll"),
    ("proc_exit", "i"),
    ("proc_raise", "i"),
    ("random_get", "ll"),
    ("sched_yield", ""),
    ("sock_accept", "iil"),
    ("sock_recv", "illill"),
    ("sock_send", "illil"),
    ("sock_shutdown", "ii"),
];

/// `name`'s place in [`PREVIEW1`]'s own strings, with its parameters.
pub fn preview1(name: &str) -> Option<(&'static str, &'static str)> {
    let at = PREVIEW1.binary_search_by_key(&name, |(name, _)| name).ok()?;
    PREVIEW1.get(at).copied()
}

/// How many values `name` answers.
pub fn answers(name: &str) -> usize {
    usize::from(name != "proc_exit")
}

#[cfg(test)]
mod tests {
    use super::{PREVIEW1, answers, preview1};

    #[test]
    fn the_table_is_sorted_and_found_by_name() {
        assert!(PREVIEW1.windows(2).all(|pair| pair[0].0 < pair[1].0), "sorted, each name once");
        assert!(PREVIEW1.iter().all(|(name, _)| preview1(name).is_some_and(|(found, _)| found == *name)));
        assert_eq!(preview1("poll_oneoff"), Some(("poll_oneoff", "llll")));
        assert_eq!(preview1("poll"), None);
        assert_eq!((answers("proc_exit"), answers("fd_close")), (0, 1));
    }
}
