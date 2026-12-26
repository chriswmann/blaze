//! A crate of the workspace reads the environment the build was started in: `env!` and
//! `option_env!` where neither cargo nor a build script sets the name, in a body, an item a macro
//! wrote and a type's length. The harness builds it again with another value.

macro_rules! wrap {
    ($($item:tt)*) => { $($item)* };
}

wrap! {
    fn in_a_macro() -> &'static str {
        env!("BLAZE_PROGRAM")
    }
}

const LEN: usize = match option_env!("BLAZE_PROGRAM") {
    Some(value) => value.len(),
    None => 0,
};

static SIZED: [u8; LEN] = [7; LEN];

fn main() {
    println!("{} {}", env!("BLAZE_PROGRAM"), in_a_macro());
    println!("{}", SIZED.len());
    println!("{:?}", option_env!("BLAZE_PROGRAM_UNSET"));
    println!("{}", env!("CARGO_PKG_NAME"));
}
