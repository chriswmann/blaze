//! What a `Deref` impl's bounds ask is owed only where the deref is made. `Bound<T>` derefs when
//! `T: DerefToAny`; coercing `&Bound<_>` to `&Bound<T>`, reading a field of its own, or calling a
//! method of its own, derefs nothing, so `T` need not hold it. The shape is pyo3's `downcast`.

use std::marker::PhantomData;
use std::ops::Deref;

pub struct Any(u32);
pub struct Bound<'py, T>(u32, PhantomData<(&'py (), T)>);
pub trait DerefToAny {}
impl<'py, T> Deref for Bound<'py, T>
where
    T: DerefToAny,
{
    type Target = Bound<'py, Any>;
    fn deref(&self) -> &Bound<'py, Any> {
        unsafe { &*(self as *const Bound<'py, T>).cast() }
    }
}
pub trait Check {
    const NAME: &'static str;
    fn type_check(object: &Bound<'_, Any>) -> bool;
}
pub trait AnyMethods<'py> {
    fn downcast<T>(&self) -> Result<&Bound<'py, T>, &'static str>
    where
        T: Check;
    unsafe fn downcast_unchecked<T>(&self) -> &Bound<'py, T>;
}
impl<'py> AnyMethods<'py> for Bound<'py, Any> {
    fn downcast<T>(&self) -> Result<&Bound<'py, T>, &'static str>
    where
        T: Check,
    {
        if T::type_check(self) {
            Ok(unsafe { self.downcast_unchecked() })
        } else {
            Err(T::NAME)
        }
    }
    unsafe fn downcast_unchecked<T>(&self) -> &Bound<'py, T> {
        &*(self as *const Bound<'py, Any>).cast()
    }
}
struct Seven;
impl Check for Seven {
    const NAME: &'static str = "seven";
    fn type_check(object: &Bound<'_, Any>) -> bool {
        object.0 == 7
    }
}
impl DerefToAny for Seven {}
/// The field is `Bound`'s own, its argument still open where it is read.
fn field_of<T>(make: impl Fn() -> Option<Bound<'static, T>>) -> u32 {
    let mut held = None;
    let first = match &held {
        Some(bound) => Bound::<_>::own(bound) + bound.0,
        None => 0,
    };
    held = make();
    first + held.map_or(0, |bound| bound.0)
}
impl<'py, T> Bound<'py, T> {
    fn own(&self) -> u32 {
        self.0
    }
}

fn main() {
    let any: Bound<'_, Any> = Bound(7, PhantomData);
    println!("{:?}", any.downcast::<Seven>().map(|b| b.0 + 1));
    let other: Bound<'_, Any> = Bound(8, PhantomData);
    println!("{:?}", other.downcast::<Seven>().map(|b| b.0));
    println!("{}", field_of::<u8>(|| Some(Bound(3, PhantomData))));
}
