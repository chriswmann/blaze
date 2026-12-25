"""Writes src/main.rs and expected.txt: the operations in Rust, and the same rows from Python's
exact integers. Run as `uv run --frozen python harness/programs/integer-operations/generate.py`."""
from pathlib import Path
V={}
T=[(b,s) for b in (8,16,32,64,128) for s in (0,1)]
nm=lambda t:('i' if t[1] else 'u')+str(t[0])
lo=lambda t:-(1<<(t[0]-1)) if t[1] else 0
hi=lambda t:(1<<(t[0]-1))-1 if t[1] else (1<<t[0])-1
def wrap(x,t):
    x&=(1<<t[0])-1
    return x-(1<<t[0]) if t[1] and x>>(t[0]-1) else x
def vals(t):
    b=t[0]; r={0,1,2,3,7,10,hi(t),hi(t)-1,lo(t),lo(t)+1,1<<(b//2),(1<<(b//2))-1,(1<<(b//2))+1, wrap(0x123456789abcdef0fedcba9876543210,t),wrap(0xdeadbeefcafebabe0badf00d8badf00d,t),wrap(1<<(b-2),t)}
    if t[1]: r|={-1,-2,-7}
    return sorted(wrap(x,t) for x in r)
P=(1<<61)-1
def H(h,x): return (h*1000003 + (x% (1<<128))%P)%P
def tdiv(a,b): q=abs(a)//abs(b); return q if (a<0)==(b<0) else -q
def trem(a,b): return a-b*tdiv(a,b)
rs=[]; ex=[]
rs.append('''use std::hint::black_box as bb;
const P: u128 = (1 << 61) - 1;
fn h(h: &mut u128, x: u128) { *h = (*h * 1000003 + x % P) % P; }
trait O { fn o(self) -> u128; }
impl O for bool { fn o(self) -> u128 { self as u128 } }
impl<T: O> O for Option<T> { fn o(self) -> u128 { match self { Some(x) => x.o(), None => 77 } } }
impl<T: O, U: O> O for (T, U) { fn o(self) -> u128 { self.0.o().wrapping_mul(3).wrapping_add(self.1.o()) } }
''')
for t in T: rs.append(f"impl O for {nm(t)} {{ fn o(self) -> u128 {{ self as i128 as u128 }} }}" if t[1] else f"impl O for {nm(t)} {{ fn o(self) -> u128 {{ self as u128 }} }}")
def chk(x,t): return x if lo(t)<=x<=hi(t) else None
def sat(x,t): return max(lo(t),min(hi(t),x))
def bits(x,t): return x&((1<<t[0])-1)
def O(x):
    if x is None: return 77
    if isinstance(x,tuple): return (O(x[0])*3+O(x[1]))%(1<<128)
    return int(x)%(1<<128)
main=[]
for t in T:
    n=nm(t); b=t[0]; vs=vals(t); ut=(b,0)
    def shl(a,k): return wrap(a<<k,t)
    def rotl(a,k): u=bits(a,t); k%=b; return wrap((u<<k)|(u>>(b-k)),t)
    bi=[("wrapping_add",lambda a,c:wrap(a+c,t)),("wrapping_sub",lambda a,c:wrap(a-c,t)),("wrapping_mul",lambda a,c:wrap(a*c,t)),
     ("checked_add",lambda a,c:chk(a+c,t)),("checked_sub",lambda a,c:chk(a-c,t)),("checked_mul",lambda a,c:chk(a*c,t)),
     ("saturating_add",lambda a,c:sat(a+c,t)),("saturating_sub",lambda a,c:sat(a-c,t)),("saturating_mul",lambda a,c:sat(a*c,t)),
     ("overflowing_mul",lambda a,c:(wrap(a*c,t),chk(a*c,t) is None)),("overflowing_add",lambda a,c:(wrap(a+c,t),chk(a+c,t) is None)),
     ("checked_div",lambda a,c:None if c==0 else chk(tdiv(a,c),t)),("checked_rem",lambda a,c:None if c==0 or chk(tdiv(a,c),t) is None else trem(a,c)),
     ("checked_div_euclid",lambda a,c:None if c==0 else chk((a-(a%abs(c)))//c,t)),("checked_rem_euclid",lambda a,c:None if c==0 or chk(tdiv(a,c),t) is None else a%abs(c)),
     ("abs_diff",lambda a,c:abs(a-c)),("min",min),("max",max)]
    for name,f in bi:
        h=7
        for a in vs:
            for c in vs: h=H(h,O(f(a,c)))
        ex.append(f"{n} {name} {h}"); main.append(f'{{ let mut s = 7; for &a in {n.upper()}V {{ for &c in {n.upper()}V {{ h(&mut s, bb(a).{name}(bb(c)).o()); }} }} println!("{n} {name} {{s}}"); }}')
    for name,f in [("a < c",lambda a,c:a<c),("a <= c",lambda a,c:a<=c),("a == c",lambda a,c:a==c),("a & c",lambda a,c:a&c),("a | c",lambda a,c:a|c),("a ^ c",lambda a,c:a^c),("if a > c { a } else { !c }",lambda a,c:a if a>c else wrap(~c,t))]:
        h=7
        for a in vs:
            for c in vs: h=H(h,O(f(a,c)))
        ex.append(f"{n} {name} {h}"); main.append(f'{{ let mut s = 7; for &a in {n.upper()}V {{ for &c in {n.upper()}V {{ let (a, c) = (bb(a), bb(c)); h(&mut s, ({name}).o()); }} }} println!("{n} {{}} {{s}}", "{name}"); }}')
    for name,f in [("wrapping_shl",lambda a,k:wrap(a<<(k%b),t)),("wrapping_shr",lambda a,k:a>>(k%b)),("checked_shl",lambda a,k:None if k>=b else wrap(a<<k,t)),("rotate_left",rotl),("rotate_right",lambda a,k:rotl(a,(b-k%b)%b)),("wrapping_pow",lambda a,k:wrap(pow(a,k),t)),("checked_pow",lambda a,k:chk(a**k,t))]:
        h=7
        for a in vs:
            for k in range(0,b+3): h=H(h,O(f(a,k)))
        ex.append(f"{n} {name} {h}"); main.append(f'{{ let mut s = 7; for &a in {n.upper()}V {{ for k in 0..{b+3}u32 {{ h(&mut s, bb(a).{name}(bb(k)).o()); }} }} println!("{n} {name} {{s}}"); }}')
    un=[("leading_zeros",lambda a:b-bits(a,t).bit_length()),("trailing_zeros",lambda a:b if a==0 else (bits(a,t)&-bits(a,t)).bit_length()-1),("count_ones",lambda a:bin(bits(a,t)).count('1')),("swap_bytes",lambda a:wrap(int.from_bytes(bits(a,t).to_bytes(b//8,'big'),'little'),t)),("reverse_bits",lambda a:wrap(int(bin(bits(a,t))[2:].zfill(b)[::-1],2),t)),("wrapping_neg",lambda a:wrap(-a,t)),("leading_ones",lambda a:b-(bits(~a,t)).bit_length())]
    if t[1]: un+=[("wrapping_abs",lambda a:wrap(abs(a),t)),("signum",lambda a:(a>0)-(a<0)),("unsigned_abs",abs)]
    else:
        import math
        un+=[("isqrt",math.isqrt),("checked_next_power_of_two",lambda a:chk(1 if a<=1 else 1<<((a-1).bit_length()),t)),("is_power_of_two",lambda a:a>0 and a&(a-1)==0)]
    for name,f in un:
        h=7
        for a in vs: h=H(h,O(f(a)))
        ex.append(f"{n} {name} {h}"); main.append(f'{{ let mut s = 7; for &a in {n.upper()}V {{ h(&mut s, bb(a).{name}().o()); }} println!("{n} {name} {{s}}"); }}')
    for d in (1,2,3,5,7,10,16,100,127)+(() if b<16 else (1000,10007))+(() if b<64 else (1000000007,(1<<61)-1)):
        h=7
        for a in vs: h=H(h,O((tdiv(a,d),trem(a,d))))
        ex.append(f"{n} by {d} {h}"); main.append(f'{{ let mut s = 7; for &a in {n.upper()}V {{ let a = bb(a); h(&mut s, (a / {d}, a % {d}).o()); }} println!("{n} by {d} {{s}}"); }}')
    for t2 in T:
        h=7
        for a in vs: h=H(h,O(wrap(a,t2)))
        ex.append(f"{n} as {nm(t2)} {h}"); main.append(f'{{ let mut s = 7; for &a in {n.upper()}V {{ h(&mut s, (bb(a) as {nm(t2)}).o()); }} println!("{n} as {nm(t2)} {{s}}"); }}')
    import struct
    from fractions import Fraction
    def tof(x,p,emax,w):
        if x==0: return 0
        s=x<0; x=abs(x); e=x.bit_length()-1
        if e>p-1:
            sh=e-(p-1); q,r=divmod(x,1<<sh); hf=1<<(sh-1)
            if r>hf or (r==hf and q&1): q+=1
            if q>>p: q>>=1; e+=1
        else: q=x<<(p-1-e)
        if e>emax: return (s<<(w-1))|((2*emax+1)<<(p-1))
        return (s<<(w-1))|((e+emax)<<(p-1))|(q&((1<<(p-1))-1))
    for fn,p,em,w in (("f32",24,127,32),("f64",53,1023,64)):
        h=7
        for a in vs: h=H(h,tof(a,p,em,w))
        ex.append(f"{n} as {fn} {h}"); main.append(f'{{ let mut s = 7; for &a in {n.upper()}V {{ h(&mut s, (bb(a) as {fn}).to_bits().o()); }} println!("{n} as {fn} {{s}}"); }}')
        fv=[0.0,0.5,-0.5,0.99999994,1.0,-1.0,1.5,-1.5,2.5,127.5,128.0,-128.5,-129.0,255.5,256.0,32767.5,65535.5,65536.0,2147483520.0,2147483648.0,-2147483648.0,4294967296.0,9.2233715e18,2.0**63,-2.0**63,1.8446743e19,2.0**64,2.0**65,3e38,-3e38,float('inf'),float('-inf'),float('nan')]
        fv=[struct.unpack('f',struct.pack('f',x))[0] for x in fv]
        h=7
        for x in fv:
            y=0 if x!=x else (hi(t) if x>0 else lo(t)) if abs(x)==float('inf') else sat(int(x),t)
            h=H(h,O(y))
        ex.append(f"{fn} as {n} {h}"); main.append(f'{{ let mut s = 7; for &a in {fn.upper()}V {{ h(&mut s, (bb(a) as {n}).o()); }} println!("{fn} as {n} {{s}}"); }}')
    rs.append(f"static {n.upper()}V: &[{n}] = &[{', '.join(map(str,vs))}];")
for fn in ("f32","f64"):
    rs.append(f"static {fn.upper()}V: &[{fn}] = &[{', '.join(fn+'::INFINITY' if x==float('inf') else fn+'::NEG_INFINITY' if x==-float('inf') else fn+'::NAN' if x!=x else repr(x) for x in fv)}];")
k=60
fs=[main[i:i+k] for i in range(0,len(main),k)]
for i,f in enumerate(fs): rs.append(f"fn m{i}() {{\n"+"\n".join(f)+"\n}")
rs.append("fn main() { "+" ".join(f"m{i}();" for i in range(len(fs)))+" }")

here = Path(__file__).parent
doc = ["//! Every integer type's operations and casts over its edge values, each row a hash of its results.", "//! This file and `expected.txt` are written by `generate.py`, whose integers are exact."]
(here / "src" / "main.rs").write_text("\n".join(doc + rs) + "\n")
(here / "expected.txt").write_text("\n".join(ex) + "\n")
