//! SF Symbols exist only on macOS: on Linux `mask` is always None and
//! every caller draws its text mark instead (the same path as a symbol an
//! older macOS lacks).

use std::sync::Arc;

use crate::engine::scene::Mask;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
}

/// A symbol name read at runtime, kept for good (see macOS `symbols.rs`).
pub fn intern(name: &str) -> &'static str {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let set = names.get_or_insert_with(HashSet::new);
    if let Some(n) = set.get(name) {
        return n;
    }
    let n: &'static str = Box::leak(name.to_string().into_boxed_str());
    set.insert(n);
    n
}

pub fn mask(_name: &'static str, _px: usize, _weight: Weight) -> Option<Arc<Mask>> {
    None
}
