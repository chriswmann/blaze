pub(in crate::proc::overloads) struct Regular { pub arity: usize, pub c: super::constructor_set::ConstructorSet }
impl super::Set for Regular { fn n(&self) -> usize { self.arity * 10 + self.c.0 } }
macro_rules! regular {
    ( $arity:literal , $( $constr:ident )|* ) => {
        {
            use $crate::proc::overloads;
            use overloads::constructor_set::constructor_set;
            use overloads::regular::Regular;
            Regular { arity: $arity, c: constructor_set!( $( $constr )|* ) }
        }
    };
}
pub(in crate::proc::overloads) use regular;
