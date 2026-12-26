//! A scalar joined from several branches (`?`, `match`, `if`, `&&`, a labelled block) that waits
//! while a later operand of the same expression awaits; and a value that waits while a later operand
//! awaits on some of its paths only.

use std::future::Future;
use std::pin::{Pin, pin};
use std::task::{Context, Poll, Waker};

/// Pending once, then `n`; `Err` when `n` is 0.
struct Later(u32, bool);

impl Future for Later {
    type Output = Result<u32, String>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if !self.1 {
            self.1 = true;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(if self.0 == 0 { Err("zero".into()) } else { Ok(self.0) })
    }
}

fn later(n: u32) -> Later {
    Later(n, false)
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

async fn tried(a: u32, b: u32) -> Result<(u32, u32, Vec<u32>), String> {
    Ok((later(a).await?, later(b).await?, vec![later(a + b).await?]))
}

async fn matched(a: u32) -> Result<(u32, u32), String> {
    let plus = |x: u32, y: u32| (x, y);
    Ok(plus(match a { 1 => 10, 2 => 20, n => n * 100 }, later(a).await?))
}

async fn chosen(a: u32) -> Result<(u32, u32), String> {
    Ok((if a > 1 { a * 7 } else { 3 }, later(a).await?))
}

async fn both(a: u32, b: u32) -> Result<(bool, bool, u32), String> {
    Ok((later(a).await? > 1 && b > 1, a > 5 || later(b).await? > 5, later(a).await?))
}

async fn labelled(a: u32) -> Result<(u32, u32), String> {
    let held = 'found: {
        if a > 1 {
            break 'found a * 2;
        }
        1
    };
    Ok((
        'found: {
            if held > 1 {
                break 'found held + 1;
            }
            0
        },
        later(a).await?,
    ))
}

async fn on_one_path(a: u32) -> Result<(u32, u32, String, u32), String> {
    Ok((later(a).await?, if a > 1 { later(9).await? } else { 0 }, format!("{a}"), match a { 1 => 5, _ => later(8).await? }))
}

async fn lazily(a: u32) -> Result<(u32, bool, bool), String> {
    Ok((later(a).await?, a > 1 || later(9).await? > 10, a > 1 && later(9).await? > 1))
}

async fn leaving(a: u32, b: Result<u32, u32>) -> Result<(u32, u32), String> {
    Ok((later(a).await?, match b { Ok(n) => n, Err(n) => return Err(later(n).await?.to_string()) }))
}

async fn nested(a: u32) -> Result<(u32, (u32, u32)), String> {
    Ok((later(a).await?, if a > 1 { (later(3).await?, if a > 2 { later(a).await? } else { 7 }) } else { (0, 0) }))
}

async fn around_a_loop(a: u32) -> Result<(u32, u32, u32), String> {
    let mut n = 0;
    Ok((
        later(a).await?,
        loop {
            if n > a {
                break n;
            }
            n += later(1).await?;
        },
        {
            let Some(m) = a.checked_sub(1) else {
                return Err(later(7).await?.to_string());
            };
            m
        },
    ))
}

fn main() {
    println!("{:?} {:?}", block_on(tried(1, 2)), block_on(tried(1, 0)));
    println!("{:?} {:?}", block_on(matched(2)), block_on(matched(4)));
    println!("{:?} {:?}", block_on(chosen(1)), block_on(chosen(2)));
    println!("{:?} {:?}", block_on(both(2, 2)), block_on(both(6, 1)));
    println!("{:?} {:?}", block_on(labelled(1)), block_on(labelled(2)));
    println!("{:?} {:?}", block_on(on_one_path(1)), block_on(on_one_path(2)));
    println!("{:?} {:?}", block_on(lazily(1)), block_on(lazily(2)));
    println!("{:?} {:?}", block_on(leaving(3, Ok(4))), block_on(leaving(3, Err(5))));
    println!("{:?} {:?} {:?}", block_on(nested(1)), block_on(nested(2)), block_on(nested(4)));
    println!("{:?} {:?}", block_on(around_a_loop(1)), block_on(around_a_loop(3)));
}
