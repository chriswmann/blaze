//! A script whose bodies hold blocks with an `impl` and a `static` with an initialiser of its
//! own body: the shape of the `cc` crate's jobserver, compiled for the host by blaze itself.

use std::sync::OnceLock;

struct Server(u32);

impl Server {
    fn get() -> &'static Self {
        static SERVER: OnceLock<Server> = OnceLock::new();
        impl Server {
            fn made() -> Option<u32> {
                SERVER.get().map(|s| s.0)
            }
        }
        let before = Server::made();
        let server = SERVER.get_or_init(|| Server(41));
        assert_eq!((before, Server::made()), (None, Some(41)));
        server
    }
}

fn main() {
    println!("cargo::rustc-env=SERVER={}", Server::get().0 + 1);
    println!("cargo::rerun-if-changed=build.rs");
}
