//! Name trees and number trees.

use std::collections::{BTreeSet, HashMap, HashSet};

use hayro::hayro_syntax::object::{
    Array, Dict, FromObject, MaybeRef, Object, ObjectIdentifier, String as PdfString,
};

const MAX_DEPTH: usize = 32;

/// Visits every `(key, value)` pair, in tree order. `leaf` is `Names` or `Nums`.
fn walk<'a, K: FromObject<'a>>(
    node: &Dict<'a>,
    leaf: &str,
    depth: usize,
    seen: &mut HashSet<ObjectIdentifier>,
    visit: &mut impl FnMut(K, Object<'a>),
) {
    if depth > MAX_DEPTH {
        return;
    }
    if let Some(kids) = node.get::<Array<'_>>("Kids") {
        for kid in kids.filter_iter::<Dict<'_>>() {
            // A tree that loops back on itself could otherwise take for ever.
            if kid.obj_id().is_none_or(|id| seen.insert(id)) {
                walk(&kid, leaf, depth + 1, seen, visit);
            }
        }
    }
    if let Some(entries) = node.get::<Array<'_>>(leaf) {
        let mut iter = entries.raw_iter();
        while let Some(key) = iter.next_as::<Object<'_>>() {
            let Some(value) = iter.next_as::<Object<'_>>() else {
                break;
            };
            if let Some(key) = key.cast::<K>() {
                visit(key, value);
            }
        }
    }
}

pub(crate) fn walk_names<'a>(root: &Dict<'a>, mut visit: impl FnMut(PdfString<'a>, Object<'a>)) {
    walk(root, "Names", 0, &mut HashSet::new(), &mut visit);
}

pub(crate) fn walk_numbers<'a>(root: &Dict<'a>, mut visit: impl FnMut(i32, Object<'a>)) {
    walk(root, "Nums", 0, &mut HashSet::new(), &mut visit);
}

/// Looks up some keys of a number tree. All at once, as going through the tree means parsing it.
pub(crate) fn find_numbers<'a>(
    root: &Dict<'a>,
    keys: &BTreeSet<i32>,
) -> HashMap<i32, MaybeRef<'a>> {
    fn find<'a>(
        node: &Dict<'a>,
        keys: &BTreeSet<i32>,
        depth: usize,
        out: &mut HashMap<i32, MaybeRef<'a>>,
    ) {
        if let Some(entries) = node.get::<Array<'a>>("Nums") {
            let mut iter = entries.raw_iter();
            while let (Some(entry), Some(value)) = (iter.next(), iter.next()) {
                if let MaybeRef::NotRef(Object::Number(n)) = entry
                    && let Ok(key) = i32::try_from(n.as_i64())
                    && keys.contains(&key)
                {
                    out.entry(key).or_insert(value);
                }
            }
        }
        let kids = node.get::<Array<'a>>("Kids").filter(|_| depth < MAX_DEPTH);
        for kid in kids.iter().flat_map(|k| k.filter_iter::<Dict<'a>>()) {
            if out.len() == keys.len() {
                return;
            }
            let limits: Vec<i32> = kid
                .get::<Array<'_>>("Limits")
                .map(|l| l.iter::<i32>().collect())
                .unwrap_or_default();
            let inside = match limits[..] {
                [low, high] => low <= high && keys.range(low..=high).next().is_some(),
                _ => true,
            };
            if inside {
                find(&kid, keys, depth + 1, out);
            }
        }
    }
    let mut out = HashMap::new();
    find(root, keys, 0, &mut out);
    out
}
