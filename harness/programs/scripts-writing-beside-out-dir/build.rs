//! A script that lays files beside the executable, three folders above `OUT_DIR`, as j4rs does.
use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = env::var("OUT_DIR").unwrap();
    let unit = Path::new(&out).parent().unwrap();
    let builds = unit.parent().unwrap();
    assert_eq!(builds.file_name().unwrap(), "build");
    assert!(unit.file_name().unwrap().to_str().unwrap().starts_with("scripts-writing-beside-out-dir-"));
    let beside = builds.parent().unwrap().join("beside");
    let found = beside.exists();
    fs::create_dir_all(&beside).unwrap();
    fs::write(beside.join("note.txt"), "laid").unwrap();
    let read = fs::read_to_string(beside.join("note.txt")).unwrap();
    // The folder is this run's own: nothing of an earlier run or of the machine is in it.
    fs::write(Path::new(&out).join("said.rs"), format!("pub const SAID: &str = \"{read}, found before: {found}\";\n")).unwrap();
}
