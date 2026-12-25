//! A closure whose expected signature names the closure's own type (polars' `UnaryFnMut`), and one
//! whose written return type its body needs.

use rfold::str_width;
use std::marker::PhantomData;
pub trait UnaryFnMut<A1>: FnMut(A1) -> Self::Ret { type Ret; }
impl<A1, R, T: FnMut(A1) -> R> UnaryFnMut<A1> for T { type Ret = R; }
pub trait StaticArray: Clone + 'static {
    type ValueT<'a>: Clone; type ZeroableValueT<'a>: From<Self::ValueT<'a>>;
    fn vals<'a>(&'a self) -> std::vec::IntoIter<Self::ValueT<'a>>;
}
pub trait ArrayFromIter<T>: Sized { fn arr_from_iter<I: IntoIterator<Item = T>>(i: I) -> Self; }
pub trait DataType: Sized + 'static {
    type Physical<'a>: std::fmt::Debug + Clone;
    type ZeroablePhysical<'a>: From<Self::Physical<'a>>;
    type Array: for<'a> StaticArray<ValueT<'a> = Self::Physical<'a>, ZeroableValueT<'a> = Self::ZeroablePhysical<'a>>;
}
pub trait NumericType: 'static where Self: for<'a> DataType<Physical<'a> = Self::Native, ZeroablePhysical<'a> = Self::Native, Array = Prim<Self::Native>> { type Native: Native; }
pub trait FloatType: NumericType {}
pub trait Native: Copy + std::fmt::Debug + 'static {}
impl Native for f64 {} impl Native for u32 {}
#[derive(Clone)] pub struct Prim<T>(pub Vec<T>);
impl<T: Native> StaticArray for Prim<T> { type ValueT<'a> = T; type ZeroableValueT<'a> = T; fn vals<'a>(&'a self) -> std::vec::IntoIter<T> { self.0.clone().into_iter() } }
impl<T: Native> ArrayFromIter<T> for Prim<T> { fn arr_from_iter<I: IntoIterator<Item = T>>(i: I) -> Self { Prim(i.into_iter().collect()) } }
impl<T: Native> ArrayFromIter<Option<T>> for Prim<T> { fn arr_from_iter<I: IntoIterator<Item = Option<T>>>(i: I) -> Self { Prim(i.into_iter().flatten().collect()) } }
#[derive(Clone)] pub struct Bools(pub Vec<bool>);
impl StaticArray for Bools { type ValueT<'a> = bool; type ZeroableValueT<'a> = bool; fn vals<'a>(&'a self) -> std::vec::IntoIter<bool> { self.0.clone().into_iter() } }
impl ArrayFromIter<bool> for Bools { fn arr_from_iter<I: IntoIterator<Item = bool>>(i: I) -> Self { Bools(i.into_iter().collect()) } }
pub struct F64; pub struct U32; pub struct Bool;
impl DataType for F64 { type Physical<'a> = f64; type ZeroablePhysical<'a> = f64; type Array = Prim<f64>; } impl NumericType for F64 { type Native = f64; } impl FloatType for F64 {}
impl DataType for U32 { type Physical<'a> = u32; type ZeroablePhysical<'a> = u32; type Array = Prim<u32>; } impl NumericType for U32 { type Native = u32; }
impl DataType for Bool { type Physical<'a> = bool; type ZeroablePhysical<'a> = bool; type Array = Bools; }
pub struct Chunked<T: DataType> { pub a: T::Array, pub p: PhantomData<T> }
pub fn unary_elementwise_values<'a, T, V, F>(ca: &'a Chunked<T>, mut op: F) -> Chunked<V>
where T: DataType, V: DataType, F: UnaryFnMut<T::Physical<'a>>, V::Array: ArrayFromIter<<F as UnaryFnMut<T::Physical<'a>>>::Ret> {
    Chunked { a: V::Array::arr_from_iter(ca.a.vals().map(&mut op)), p: PhantomData }
}
pub trait Canonical { fn canonical(self) -> Self; }
impl Canonical for f64 { fn canonical(self) -> f64 { self + 0.5 } }
impl<T> Chunked<T> where T: FloatType, T::Native: Canonical {
    pub fn to_canonical(&self) -> Self { unary_elementwise_values(self, |v| v.canonical()) }
}
impl Chunked<Bool> {
    pub fn plus(&self, rhs: Option<bool>) -> Chunked<U32> { match rhs { Some(rhs) => unary_elementwise_values(self, |v| v as u32 + rhs as u32), None => panic!() } }
}
mod rfold {
    #[derive(Copy, Clone)] struct Info(u16);
    fn w(c: char, n: Info) -> (i8, Info) { (if c == 'a' { -1 } else { 2 }, Info(n.0 + 1)) }
    pub fn str_width(s: &str) -> usize {
        s.chars().rfold((0, Info(0)), |(sum, next), c| -> (usize, Info) { let (add, info) = w(c, next); (sum.wrapping_add_signed(isize::from(add)), info) }).0
    }
}
fn main() {
    println!("{:?}", Chunked::<F64> { a: Prim(vec![1.0, 2.0]), p: PhantomData }.to_canonical().a.0);
    println!("{:?}", Chunked::<Bool> { a: Bools(vec![true, false]), p: PhantomData }.plus(Some(true)).a.0);
    println!("{}", str_width("bab"));
}
