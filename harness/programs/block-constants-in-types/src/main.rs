struct S(u32);
struct Buf<const N: usize>([u8; N]);
impl S {
    const K: usize = 2;
    fn id(&self) -> u32 { self.0 }
    fn method(&self, x: Option<u32>) -> u32 {
        match x {
            Some(k) => {
                const VEC_LENGTH: u8 = 4;
                let parts: [_; VEC_LENGTH as usize] = core::array::from_fn(|i| self.id() + i as u32 + k);
                let more: [u32; { VEC_LENGTH as usize + Self::K }] = [1; VEC_LENGTH as usize + Self::K];
                parts.iter().sum::<u32>() + more.len() as u32
            }
            None => 0,
        }
    }
}
const N: u8 = 9;
fn plain() -> usize {
    const N: u8 = 3;
    let a: [u8; N as usize] = [1; N as usize];
    let b: Buf<{ N as usize * 2 }> = Buf([0; 6]);
    fn inner(v: &[u8; N as usize + 1]) -> usize { v.len() }
    { const N: usize = 5; let c: [u8; N + 1] = [0; 6]; a.len() * 1000 + b.0.len() * 100 + c.len() * 10 + inner(&[0; 4]) }
}
fn main() { let d: [u8; N as usize] = [0; 9]; println!("{} {} {}", S(10).method(Some(1)), plain(), d.len()); }
