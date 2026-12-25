//! [`MachineTool`] over this machine's `sh`, `cat` and `python3`. The first two are on every
//! Linux machine; the row's own tool is asked only where it is installed.

use std::{path::PathBuf, string::String, vec::Vec};

use blaze_build_script::host_tools::{HostTool, Place};

use super::{MachineTool, MachineToolError, written, read_back};

/// A store folder of its own a test, removed with it.
struct Store(PathBuf);

impl Store {
    fn new(name: &str) -> Store {
        let at = std::env::temp_dir().join(format!("blaze-machine-tool-{name}-{}", std::process::id()));
        // One a stopped run of the test left.
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).expect("the test's store folder");
        Store(at)
    }

    fn file(&self, name: &str, text: &str) -> String {
        let at = self.0.join(name);
        std::fs::write(&at, text).expect("the test's file");
        at.to_str().expect("a UTF-8 folder").to_owned()
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sh<'t>(folder: &'t str, question: &'t str) -> HostTool<'t> {
    HostTool {
        name: "sh",
        path: "/bin/sh",
        place: Place::Machine,
        env: None,
        reads: folder,
        runs: "/usr/bin/cat /bin/cat",
        needed_by: "",
        used_through: "",
        links_followed: true,
        question: Some(question),
        runs_out_dir: false,
    }
}

/// The identity moves with a file the question reads and with nothing else, and a tool whose
/// record stands is not asked again (its question here would fail the second time).
#[test]
fn a_tool_is_known_by_what_its_question_reads() {
    let store = Store::new("known");
    let folder = store.0.to_str().expect("UTF-8").to_owned();
    let held = store.file("held", "one");
    let other = store.file("other", "one");
    let question = format!("while read -r line; do :; done < {held}; exit 0");
    let row = sh(&folder, &question);
    let alloc = blaze_own::testing::heap().alloc();
    let first = MachineTool::known(&row, &store.0, alloc).expect("the first question");
    assert!(first.reads.iter().any(|read| read.subject == format!("host:{held}")), "{:?}", first.reads);
    std::fs::write(&other, "two").expect("the file the question does not read");
    assert_eq!(MachineTool::known(&row, &store.0, alloc).expect("standing").id(), first.id());
    std::fs::write(&held, "two").expect("the file the question reads");
    let moved = MachineTool::known(&row, &store.0, alloc).expect("asked again");
    assert_ne!(moved.id(), first.id());
    std::fs::write(&held, "one").expect("the file the question reads");
    assert_eq!(MachineTool::known(&row, &store.0, alloc).expect("the first record stands again").id(), first.id());
}

/// What a script's run says reaches it, its standard input included; a file its question did
/// not read, a file left behind, the folder it ran in and a script's folder are each refused.
#[test]
fn a_run_outside_the_identity_is_refused() {
    let store = Store::new("asked");
    let folder = store.0.to_str().expect("UTF-8").to_owned();
    let unheld = store.file("unheld", "text");
    let row = sh(&folder, "exit 0");
    let alloc = blaze_own::testing::heap().alloc();
    let tool = MachineTool::known(&row, &store.0, alloc).expect("the question");
    let ask = |script: &str, stdin: &[u8]| tool.ask(&["-c", script], &[], stdin, &["/package"], alloc);
    let told = ask("read -r line; echo \"$line\"; echo no >&2; exit 3", b"yes\n").expect("an answer");
    assert_eq!((told.code, told.stdout.as_slice(), told.stderr.as_slice()), (3, &b"yes\n"[..], &b"no\n"[..]));
    let refused = |script: &str| ask(script, b"").expect_err("refused");
    assert!(matches!(refused(&format!("read -r line < {unheld}")), MachineToolError::Unheld { subject, .. } if subject == format!("host:{unheld}")));
    assert!(matches!(refused("echo x > left"), MachineToolError::Left { file, .. } if file == "left"));
    assert!(matches!(refused("pwd"), MachineToolError::NamedFolder { .. }));
    assert!(matches!(refused("test -e /package/build.rs"), MachineToolError::Guest { .. }));
    assert!(matches!(refused("kill -9 $$"), MachineToolError::Signal { signal: 9, .. }));
}

/// A tool the machine has not is known by that, and by another identity once it is there.
#[test]
fn a_tool_that_is_not_there_is_known_by_that() {
    let store = Store::new("absent");
    let folder = store.0.to_str().expect("UTF-8").to_owned();
    let path = store.0.join("tool");
    let path = path.to_str().expect("UTF-8");
    let alloc = blaze_own::testing::heap().alloc();
    let row = HostTool { path, ..sh(&folder, "exit 0") };
    let absent = MachineTool::known(&row, &store.0, alloc).expect("known as absent");
    assert!(!absent.is_there());
    std::fs::copy("/bin/sh", path).expect("the tool");
    let there = MachineTool::known(&row, &store.0, alloc).expect("asked");
    assert!(there.is_there());
    assert_ne!(there.id(), absent.id());
}

#[test]
fn a_record_reads_back_as_written() {
    let reads: Vec<super::Read> = vec![
        super::Read { subject: "host-list:/etc/a folder".to_owned(), digest: Some(blaze_ids::ContentId([0xab; 32])) },
        super::Read { subject: "host:/nothing here".to_owned(), digest: None },
    ];
    assert_eq!(read_back(&written(&reads)), Some(reads));
    for torn in ["host:/x", "ab host:/x", "-"] {
        assert_eq!(read_back(torn), None, "{torn}");
    }
}

/// pyo3-build-config's own question (0.21 to 0.27 ask the same) is held by the row's, where
/// this machine has the interpreter.
#[test]
fn the_row_of_python3_holds_what_pyo3_asks() {
    if !std::path::Path::new("/usr/bin/python3").exists() {
        eprintln!("not checked: this machine has no /usr/bin/python3");
        return;
    }
    let store = Store::new("python3");
    let alloc = blaze_own::testing::heap().alloc();
    let table = blaze_build_script::host_tools::host_tools(blaze_pins::CLANG_JSON, "x86_64-unknown-linux-gnu", alloc).expect("the pinned table");
    let row = table.iter().find(|row| row.name == "python3").expect("python3's row");
    let tool = MachineTool::known(row, &store.0, alloc).expect("the question");
    let script = b"import os.path\nimport platform\nimport struct\nimport sys\nfrom sysconfig import get_config_var, get_platform\n\
print(os.path.exists(os.path.join(sys.base_prefix, 'conda-meta')), platform.python_implementation(), platform.system(), \
get_config_var('LIBDIR'), get_config_var('EXT_SUFFIX'), struct.calcsize('P'), get_platform(), sys.executable, sys.version_info[:2])\n";
    let env = [("PYTHONIOENCODING".to_owned(), "utf-8".to_owned())];
    let told = tool.ask(&["-"], &env, script, &["/package"], alloc).expect("pyo3's question");
    let said = String::from_utf8_lossy(&told.stdout);
    assert_eq!(told.code, 0, "{}", String::from_utf8_lossy(&told.stderr));
    assert!(said.contains("/usr/bin/python3"), "{said}");
}
