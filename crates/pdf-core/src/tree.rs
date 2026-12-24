//! Name trees and number trees.

use hayro::hayro_syntax::object::{Array, Dict, FromObject, Object, String as PdfString};

const MAX_DEPTH: usize = 32;

/// Visits every `(key, value)` pair, in tree order. `leaf` is `Names` or `Nums`.
fn walk<'a, K: FromObject<'a>>(
    node: &Dict<'a>,
    leaf: &str,
    depth: usize,
    visit: &mut impl FnMut(K, Object<'a>),
) {
    if depth > MAX_DEPTH {
        return;
    }
    if let Some(kids) = node.get::<Array<'_>>("Kids") {
        for kid in kids.filter_iter::<Dict<'_>>() {
            walk(&kid, leaf, depth + 1, visit);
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
    walk(root, "Names", 0, &mut visit);
}

pub(crate) fn walk_numbers<'a>(root: &Dict<'a>, mut visit: impl FnMut(i32, Object<'a>)) {
    walk(root, "Nums", 0, &mut visit);
}
