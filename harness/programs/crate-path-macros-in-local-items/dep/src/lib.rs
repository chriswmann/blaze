pub struct Arr {
    pub v: [u16; 2],
    pub rest: u16,
}
impl Arr {
    pub const ZERO: Arr = Arr { v: [0; 2], rest: 7 };
}
#[macro_export]
macro_rules! arr_type {
    (for $l:expr) => { $crate::Arr };
}
#[macro_export]
macro_rules! arr {
    (const $e:expr) => {{
        const N: usize = 2;
        type Data = [u16; N];
        const DATA: Data = [$e, 2];
        type This = $crate::Arr;
        This { v: DATA, ..This::ZERO }
    }};
}
#[macro_export]
macro_rules! bits {
    (static $e:expr) => {{
        const BITS: usize = 3;
        static DATA: $crate::arr_type!(for BITS) = $crate::arr!(const $e);
        (&DATA, BITS)
    }};
}
#[macro_export]
macro_rules! sum {
    ($e:expr) => {{
        fn sum() -> u16 {
            let it = $crate::arr!(const $e);
            it.v[0] + it.v[1] + it.rest
        }
        sum()
    }};
}
