//! glibc defines `atexit`, `at_quick_exit` and `pthread_atfork` in no shared object: `cc` links
//! each image its own from `libc_nonshared.a`. A program that imported one did not start.

use std::ffi::c_int;
use std::io::Write;

unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> c_int;
    fn at_quick_exit(f: extern "C" fn()) -> c_int;
    fn pthread_atfork(prepare: Option<extern "C" fn()>, parent: Option<extern "C" fn()>, child: Option<extern "C" fn()>) -> c_int;
    fn fork() -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn quick_exit(status: c_int) -> !;
}

fn say(text: &str) {
    println!("{text}");
    std::io::stdout().flush().unwrap();
}

extern "C" fn first() {
    say("atexit: first registered, last run");
}
extern "C" fn second() {
    say("atexit: second registered, first run");
}
extern "C" fn quick() {
    say("at_quick_exit, in the child");
}
extern "C" fn prepare() {
    say("before the fork");
}
extern "C" fn parent() {
    // The child's lines come first: this process says nothing until it has ended.
}
extern "C" fn child() {
    say("in the child");
}

fn main() {
    unsafe {
        assert_eq!(atexit(first), 0);
        assert_eq!(atexit(second), 0);
        assert_eq!(at_quick_exit(quick), 0);
        assert_eq!(pthread_atfork(Some(prepare), Some(parent), Some(child)), 0);
        let pid = fork();
        if pid == 0 {
            quick_exit(3);
        }
        let mut status = 0;
        assert_eq!(waitpid(pid, &mut status, 0), pid);
        say(&format!("the child exited {}", (status >> 8) & 0xff));
    }
}
