//! Process-local string interner — `docs/Dom.md` §1.
//!
//! `Atom` is a per-`Dom` symbol (u32). Deliberately not `string_cache` (wasm size,
//! global tables). Atoms never cross a durable or wasm boundary — everything
//! serializes as strings.

use rustc_hash::FxHashMap;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct Atom(u32);

#[derive(Default, Debug, Clone)]
pub struct Interner {
    map: FxHashMap<Box<str>, Atom>,
    strings: Vec<Box<str>>,
}

impl Interner {
    pub fn intern(&mut self, s: &str) -> Atom {
        if let Some(&a) = self.map.get(s) {
            return a;
        }
        let a = Atom(u32::try_from(self.strings.len()).expect("interner overflow"));
        let boxed: Box<str> = s.into();
        self.strings.push(boxed.clone());
        self.map.insert(boxed, a);
        a
    }

    pub fn resolve(&self, a: Atom) -> &str {
        &self.strings[a.0 as usize]
    }

    pub fn get(&self, s: &str) -> Option<Atom> {
        self.map.get(s).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_dedups_and_resolves() {
        let mut i = Interner::default();
        let a = i.intern("rect");
        let b = i.intern("rect");
        let c = i.intern("circle");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(i.resolve(a), "rect");
        assert_eq!(i.resolve(c), "circle");
        assert_eq!(i.get("rect"), Some(a));
        assert_eq!(i.get("nope"), None);
    }
}
