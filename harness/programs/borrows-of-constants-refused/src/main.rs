// Borrows that are not promoted: each value may need dropping, may be changed through a shared
// reference, may panic or runs a function. A `'static` one would dangle.
use std::cell::Cell;
const TEXT: String = String::new();
const NONE: Option<String> = None;
const CELL: Cell<u8> = Cell::new(1);
const TEXTS: [String; 1] = [String::new()];
static KEPT: String = String::new();
const fn seven() -> u8 { 7 }
fn text() -> &'static String {
    &TEXT
}
fn cell() -> &'static Cell<u8> {
    &CELL
}
fn element() -> &'static String {
    &TEXTS[0]
}
fn quotient(z: i32) -> &'static i32 {
    &(1 / z)
}
fn called() -> &'static u8 {
    &seven()
}
fn exclusive() -> &'static mut i32 {
    &mut 5
}
fn none() -> &'static Option<String> {
    &NONE
}
fn kept() -> &'static String {
    &KEPT
}
fn main() {
    let _ = (text, cell, element, quotient, called, exclusive, none, kept);
}
