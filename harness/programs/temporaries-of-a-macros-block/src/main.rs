//! A block's tail temporaries end by the edition of the block's own braces. `format!`'s block is
//! alloc's, of edition 2024, so what its arguments own is dropped as it ends, in this body of
//! edition 2021 too: before the next argument is made, and before an `.await` of the statement.
//! A block written here keeps its tail's temporaries to the end of the statement.
use std::fmt;
use std::future::Future;
use std::pin::{pin, Pin};
use std::task::{Context, Poll, Waker};

struct Loud(&'static str);

impl fmt::Display for Loud {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl Drop for Loud {
    fn drop(&mut self) {
        println!("  drop {}", self.0);
    }
}

fn mark(text: &'static str) -> &'static str {
    println!("  {text}");
    text
}

fn text(loud: &Loud) -> String {
    loud.0.to_uppercase()
}

struct Yield(bool);

impl Future for Yield {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        println!("  pending");
        Poll::Pending
    }
}

async fn send(text: &str) -> Result<usize, String> {
    Yield(false).await;
    if text.contains("bad") {
        return Err(text.to_string());
    }
    Ok(text.len())
}

fn connect<'a>(options: &'a [String]) -> Pin<Box<dyn Future<Output = Result<usize, String>> + 'a>> {
    Box::pin(async move {
        let mut sent = 0;
        if !options.is_empty() {
            sent = send(&*format!("SET {};", options.join(","))).await?;
        }
        Ok(sent + send(&format!("{}", Loud("of the macro's block"))).await?)
    })
}

async fn kept() -> usize {
    send(&{ text(&Loud("of a block written here")) }).await.unwrap()
}

fn run<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = f.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

fn main() {
    println!("macro:");
    println!("{}", (format!("{}", Loud("a")).len(), mark("next")).0);
    println!("here:");
    let both = ({ text(&Loud("b")) }, mark("next"));
    println!("{}", both.0);
    println!("{:?}", run(connect(&["a=1".to_string(), "b=2".to_string()])));
    println!("{:?}", run(connect(&["bad".to_string()])));
    println!("{:?}", run(connect(&[])));
    println!("{}", run(kept()));
}
