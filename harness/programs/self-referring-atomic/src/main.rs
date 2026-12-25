use core::sync::atomic::AtomicPtr;
struct D { a: u8, next: AtomicPtr<D> }
fn sync<T: Sync>(_: &T) {}
fn sized<T>() {}
fn a(d: &D) { sync(d) }
fn b() { sized::<D>() }
fn c(d: &D) { sized::<D>(); sync(d) }
fn d(d: &D) { sync(d); sized::<D>() }
static X: D = D { a: 1, next: AtomicPtr::new(core::ptr::null_mut()) };
fn main() { a(&X); b(); c(&X); d(&X); println!("{}", X.a); let _ = &X.next; }
