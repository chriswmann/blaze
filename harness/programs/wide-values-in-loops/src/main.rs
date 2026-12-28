//! A loop carrying a 128-bit value beside more words than there are registers: the back edge
//! writes the new 128-bit value where the old one was, and another carried word may be held
//! there by then.

#[inline(never)]
fn rounds(n: u64, mut wide: u128, start: u64) -> (u128, [u64; 16]) {
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = [start; 8];
    let [mut i, mut j, mut k, mut l, mut m, mut o, mut p, mut q] = [start; 8];
    let mut left = n;
    while left != 0 {
        wide = wide.wrapping_add(wide);
        a ^= left;
        b = b.wrapping_add(a);
        c ^= b;
        d = d.wrapping_add(c);
        e ^= d;
        f = f.wrapping_add(e);
        g ^= f;
        h = h.wrapping_add(g);
        i ^= h;
        j = j.wrapping_add(i);
        k ^= j;
        l = l.wrapping_add(k);
        m ^= l;
        o = o.wrapping_add(m);
        p ^= o;
        q = q.wrapping_add(p);
        left -= 1;
    }
    (wide, [a, b, c, d, e, f, g, h, i, j, k, l, m, o, p, q])
}

/// The same rounds over an array, one word at a time.
#[inline(never)]
fn by_array(n: u64, wide: u128, start: u64) -> (u128, [u64; 16]) {
    let mut words = [start; 16];
    for left in (1..=n).rev() {
        words[0] ^= left;
        for at in 1..16 {
            words[at] = if at % 2 == 1 { words[at].wrapping_add(words[at - 1]) } else { words[at] ^ words[at - 1] };
        }
    }
    (wide << n, words)
}

fn main() {
    let first = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
    for n in [1, 2, 5, 17] {
        for start in [0, 3, u64::MAX] {
            assert_eq!(rounds(n, first, start), by_array(n, first, start), "{n} rounds from {start}");
        }
    }
    let (wide, words) = rounds(5, first, 3);
    println!("{wide:x} {:x}", words[15]);
}
