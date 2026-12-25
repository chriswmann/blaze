pub struct ConstructorSet(pub usize);
impl ConstructorSet { pub const S: usize = 1; pub const V: usize = 2; pub fn empty() -> Self { ConstructorSet(0) } pub fn union(self, o: usize) -> Self { ConstructorSet(self.0 | o) } }
macro_rules! constructor_set {
    ( $( $constr:ident )|* ) => {
        {
            use $crate::proc::overloads::constructor_set::ConstructorSet;
            ConstructorSet::empty() $( .union(ConstructorSet::$constr) )*
        }
    }
}
pub(in crate::proc::overloads) use constructor_set;
