pub struct Name<const N: usize>([u8; N]);
impl<const N: usize> Name<N> {
    pub const fn new(text: &str) -> Self {
        let mut bytes = [0; N];
        let mut i = 0;
        while i < N {
            bytes[i] = text.as_bytes()[i];
            i += 1;
        }
        Name(bytes)
    }
    pub const fn as_str(&self) -> &str {
        match core::str::from_utf8(&self.0) {
            Ok(text) => text,
            Err(_) => "",
        }
    }
}
impl Name<0> {
    pub const fn len(text: &str) -> usize {
        text.len()
    }
}
pub mod support {
    pub use crate::Name;
    pub use core::stringify;
}
#[macro_export]
macro_rules! name {
    ($($k:ident).+) => {{
        const NAME: $crate::support::Name<{ $crate::support::Name::len($crate::support::stringify!($($k).+)) }> =
            $crate::support::Name::new($crate::support::stringify!($($k).+));
        NAME.as_str()
    }};
}
#[macro_export]
macro_rules! event {
    ($($k:ident).+ = $v:expr) => {{
        static NAME: &str = $crate::name!($($k).+);
        (NAME, $v)
    }};
}
