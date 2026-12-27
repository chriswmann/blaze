mod helpers {
    pub fn widest(a: u32, b: u32) -> u32 {
        a.max(b) + 100
    }
    pub fn only_here() -> u32 {
        5
    }
}
pub mod functions {
    mod horizontal {
        pub fn widest(a: u32, b: u32) -> u32 {
            a.max(b)
        }
    }
    pub use horizontal::*;
    use crate::helpers::*;

    pub fn uses_the_private_glob() -> u32 {
        only_here()
    }
}
