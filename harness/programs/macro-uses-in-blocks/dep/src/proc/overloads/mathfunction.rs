use crate::proc::overloads::regular::regular;
use crate::proc::overloads::Set;
impl crate::Mf {
    pub fn overloads(self) -> impl Set {
        use crate::Mf;
        match self { Mf::A => regular!(1, S|V), Mf::B => regular!(2, S) }
    }
}
