//! `file!()`, `line!()`, `include_str!` and a caller's `Location` in items a block declares
//! beside an `impl`, whose bodies blaze reads from the block's own module text.

struct Seen(u32);

macro_rules! here {
    () => {
        line!()
    };
}

fn main() {
    static NOTE: &str = include_str!("note.txt");
    static AT: (&str, u32, u32) = (file!(), line!(), column!());
    static BYTES: &[u8] = include_bytes!("note.txt");
    const VIA: u32 = here!();
    fn inner() -> (u32, &'static str) {
        (line!(), module_path!())
    }
    fn caller() -> u32 {
        std::panic::Location::caller().line()
    }
    impl Seen {
        fn at(&self) -> (&'static str, u32, &'static str, u32) {
            (file!(), line!(), include_str!("note.txt"), VIA)
        }
        fn nested(&self) -> (&'static str, u32) {
            impl Seen {
                fn deeper(&self) -> (&'static str, u32) {
                    (file!(), line!() + self.0)
                }
            }
            self.deeper()
        }
    }
    println!("{NOTE} {} {AT:?} {VIA}", BYTES.len());
    println!("{:?} {}", inner(), caller());
    println!("{:?} {:?}", Seen(1).at(), Seen(0).nested());
    println!("{}", env!("SERVER"));
}
