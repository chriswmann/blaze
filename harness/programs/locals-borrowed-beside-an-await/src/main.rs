//! A local reassigned after an `.await` in one arm of a loop, and borrowed in the arm that leaves
//! it: nothing suspends after the borrow, so it stays on the stack of the poll. And its
//! neighbours, where a suspension does follow the borrow and the local is kept across it.

use std::cell::RefCell;
use std::future::Future;
use std::pin::{Pin, pin};
use std::task::{Context, Poll, Waker};

/// Pending once, then ready.
struct Once(bool);

impl Future for Once {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

fn run<F: Future>(future: F) -> (F::Output, u32) {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    let mut pending = 0;
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return (out, pending),
            Poll::Pending => pending += 1,
        }
    }
}

/// Overwrites stack the last poll used, so a local wrongly left there reads as something else.
#[inline(never)]
fn scribble(seed: u64) -> u64 {
    let mut waste = [seed; 256];
    for (i, w) in waste.iter_mut().enumerate() {
        *w = w.wrapping_mul(i as u64 + 0x9e37_79b9);
    }
    std::hint::black_box(&waste).iter().fold(0, |a, b| a ^ b)
}

async fn step(log: &RefCell<Vec<String>>, what: &str) {
    log.borrow_mut().push(format!("before {what}"));
    Once(false).await;
    std::hint::black_box(scribble(what.len() as u64));
    log.borrow_mut().push(format!("after {what}"));
}

/// The borrow is in the arm that breaks.
async fn borrowed_on_the_way_out(lists: Vec<Vec<u32>>) -> String {
    let mut at = 0;
    let mut list = &lists[at];
    loop {
        if list.len() > 1 {
            Once(false).await;
            scribble(7);
            at += 1;
            list = &lists[at];
        } else {
            let shown = (&list, at);
            return format!("{shown:?}");
        }
    }
}

/// The borrow is held across the suspension.
async fn borrowed_across(lists: Vec<Vec<u32>>) -> usize {
    let mut list = &lists[0];
    let mut total = 0;
    for next in &lists[1..] {
        let held = &list;
        Once(false).await;
        scribble(11);
        total += held.len();
        list = next;
    }
    total + list.len()
}

/// The local keeps its value over the suspension, and is borrowed on the way out.
async fn kept_then_borrowed(words: Vec<String>) -> String {
    let mut longest = &words[0];
    for word in &words {
        Once(false).await;
        scribble(13);
        if word.len() > longest.len() {
            longest = word;
        }
    }
    let shown = (&longest,);
    format!("{shown:?}")
}

struct Reply {
    calls: Option<Vec<u32>>,
    text: Option<String>,
}

async fn ask(log: &RefCell<Vec<String>>, sent: usize) -> Result<Vec<Reply>, String> {
    step(log, "ask").await;
    match sent {
        0..3 => Ok(vec![Reply { calls: Some(vec![sent as u32, 40]), text: None }]),
        3 => Ok(vec![Reply { calls: None, text: Some("done".to_owned()) }]),
        _ => Ok(Vec::new()),
    }
}

/// Both the reply and a reference into it are made again after each `.await`.
async fn converse(log: &RefCell<Vec<String>>, mut sent: usize) -> Result<String, String> {
    let mut replies = ask(log, sent).await?;
    let mut reply = replies.first().ok_or("no reply")?;
    loop {
        if let Some(ref calls) = reply.calls {
            for call in calls.clone() {
                step(log, &format!("call {call}")).await;
            }
            sent += 1;
            replies = ask(log, sent).await?;
            reply = replies.first().ok_or("no reply")?;
        } else if let Some(text) = &reply.text {
            let shown = (&text, &sent);
            return Ok(format!("{shown:?}"));
        }
    }
}

/// The same round an outer loop that awaits again: the borrowed local is out of scope by then.
async fn converse_in_turns(log: &RefCell<Vec<String>>, turns: Vec<usize>) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for mut sent in turns {
        step(log, "turn").await;
        let mut replies = ask(log, sent).await?;
        let mut reply = replies.first().ok_or("no reply")?;
        loop {
            if let Some(ref calls) = reply.calls {
                sent += calls.len();
                replies = ask(log, sent.min(3)).await?;
                reply = replies.first().ok_or("no reply")?;
            } else {
                let shown = (&reply.text, &reply, sent);
                out.push(format!("{:?} {}", shown.0, shown.2 + shown.1.calls.iter().len()));
                break;
            }
        }
    }
    Ok(out)
}

fn main() {
    println!("{:?}", run(borrowed_on_the_way_out(vec![vec![1, 2, 3], vec![4, 5], vec![6]])));
    println!("{:?}", run(borrowed_across(vec![vec![1, 2, 3], vec![4, 5], vec![6]])));
    println!("{:?}", run(kept_then_borrowed(["a", "ccc", "bb"].map(String::from).to_vec())));
    for sent in [1, 4] {
        let log = RefCell::new(Vec::new());
        println!("{:?}", run(converse(&log, sent)));
        println!("{}", log.borrow().join(", "));
    }
    let log = RefCell::new(Vec::new());
    println!("{:?} {}", run(converse_in_turns(&log, vec![0, 3, 2])), log.borrow().len());
}
