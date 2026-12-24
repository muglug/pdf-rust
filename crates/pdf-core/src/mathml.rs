//! Formulas in words, for screen readers. pdf.js hands MathML to the browser, which passes its
//! structure on to them. There is no such path from a native app, so this says it in text.

use unicode_normalization::UnicodeNormalization;

use crate::structure::{Child, Element};
use crate::text::PageText;

/// An element of a formula: from XML, or from a document that tags every part of its formulas.
struct Node {
    name: String,
    text: String,
    children: Vec<Node>,
}

const MAX_DEPTH: usize = 64;

/// Reads a MathML document out as text. `None` if it can't be parsed or says nothing.
pub(crate) fn speak(xml: &str) -> Option<String> {
    fn read(n: roxmltree::Node<'_, '_>, depth: usize) -> Node {
        let children = n.children().filter(|c| c.is_element() && depth < MAX_DEPTH);
        Node {
            name: n.tag_name().name().to_owned(),
            text: n.text().unwrap_or_default().to_owned(),
            children: children.map(|c| read(c, depth + 1)).collect(),
        }
    }
    let document = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}').trim()).ok()?;
    say(&read(document.root_element(), 0))
}

/// Does the same for a `Formula` with a `math` element in it.
pub(crate) fn speak_element(formula: &Element, text: &PageText) -> Option<String> {
    fn read(e: &Element, text: &PageText) -> Node {
        let mut node = Node {
            name: e.role.clone(),
            text: String::new(),
            children: Vec::new(),
        };
        for child in &e.children {
            match child {
                Child::Text(ranges) => node.text += &text.prose(ranges),
                Child::Element(e) => node.children.push(read(e, text)),
                Child::Annotation(_) => {}
            }
        }
        node
    }
    formula.children.iter().find_map(|child| match child {
        Child::Element(math) if math.role == "math" => say(&read(math, text)),
        _ => None,
    })
}

fn say(math: &Node) -> Option<String> {
    let mut words = String::new();
    node(math, &mut words);
    let words: Vec<&str> = words.split_whitespace().collect();
    let text = words.join(" ").replace(" ,", ",").replace(" ;", ";");
    (!text.is_empty()).then_some(text)
}

fn node(n: &Node, out: &mut String) {
    let children = &n.children;
    let say = |i: usize, out: &mut String| {
        if let Some(child) = children.get(i) {
            node(child, out);
        }
    };
    let bracketed = |i: usize, out: &mut String| group(children.get(i), out);
    match n.name.as_str() {
        "mi" | "mn" | "mo" | "mtext" | "ms" => {
            out.push(' ');
            out.push_str(&symbols(&n.text));
        }
        "mfrac" => {
            bracketed(0, out);
            out.push_str(" over ");
            bracketed(1, out);
        }
        "msqrt" => {
            out.push_str(" the square root of ");
            children.iter().for_each(|c| node(c, out));
            out.push_str(" , end root ");
        }
        "mroot" => {
            out.push_str(" the root of order ");
            say(1, out);
            out.push_str(" of ");
            say(0, out);
            out.push_str(" , end root ");
        }
        "msup" => {
            bracketed(0, out);
            power(children.get(1), out);
        }
        "msub" => {
            say(0, out);
            out.push_str(" sub ");
            bracketed(1, out);
        }
        "msubsup" if !is_large(children.first()) => {
            say(0, out);
            out.push_str(" sub ");
            bracketed(1, out);
            power(children.get(2), out);
        }
        "msubsup" | "munderover" => {
            say(0, out);
            out.push_str(" from ");
            say(1, out);
            out.push_str(" to ");
            say(2, out);
            out.push_str(" of ");
        }
        "munder" => {
            say(0, out);
            out.push_str(" over ");
            say(1, out);
        }
        "mover" => {
            say(0, out);
            out.push_str(" with ");
            say(1, out);
            out.push_str(" above ");
        }
        "mtable" => {
            for (i, row) in children.iter().enumerate() {
                out.push_str(if i == 0 { " " } else { " ; " });
                for (j, cell) in row.children.iter().enumerate() {
                    out.push_str(if j == 0 { " " } else { " , " });
                    node(cell, out);
                }
            }
        }
        // The first child is the formula, the others repeat it in other languages.
        "semantics" => say(0, out),
        "annotation" | "annotation-xml" | "mphantom" => {}
        _ => children.iter().for_each(|c| node(c, out)),
    }
}

/// Part of a formula, in brackets if it would be unclear where it ends.
fn group(n: Option<&Node>, out: &mut String) {
    let Some(n) = n else { return };
    let mut inner = String::new();
    node(n, &mut inner);
    if inner.split_whitespace().count() > 1 && !inner.trim_start().starts_with('(') {
        out.push_str(" ( ");
        out.push_str(&inner);
        out.push_str(" ) ");
    } else {
        out.push_str(&inner);
    }
}

fn power(n: Option<&Node>, out: &mut String) {
    let mut exponent = String::new();
    group(n, &mut exponent);
    match exponent.trim() {
        "2" => out.push_str(" squared "),
        "3" => out.push_str(" cubed "),
        "′" | "'" => out.push_str(" prime "),
        exponent => {
            out.push_str(" to the power ");
            out.push_str(exponent);
            out.push(' ');
        }
    }
}

/// Sums and integrals, which have limits rather than an index and a power.
fn is_large(n: Option<&Node>) -> bool {
    let text = n.map_or("", |n| n.text.as_str());
    matches!(
        text.trim().chars().next(),
        Some('∑' | '∏' | '∫'..='∳' | '⋂' | '⋃')
    )
}

/// Text in plain letters rather than those made for formulas, which can be read as such, and with
/// words for symbols that often aren't read at all.
fn symbols(text: &str) -> String {
    let mut out = String::new();
    for c in text.nfkc() {
        match c {
            '\u{2061}' => out.push_str(" of "),
            '\u{2062}'..='\u{2064}' => out.push(' '),
            '∑' => out.push_str("the sum"),
            '∏' => out.push_str("the product"),
            '∫' => out.push_str("the integral"),
            '−' => out.push_str("minus"),
            '±' => out.push_str("plus or minus"),
            '×' => out.push_str("times"),
            '≤' => out.push_str("is at most"),
            '≥' => out.push_str("is at least"),
            '≠' => out.push_str("is not equal to"),
            '→' => out.push_str("to"),
            '∞' => out.push_str("infinity"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::speak;

    #[test]
    fn formulas_are_read_in_order() {
        let say = |inner: &str| speak(&format!("<math>{inner}</math>")).unwrap();
        assert_eq!(
            say("<mi>𝑥</mi><mo>=</mo><mfrac><mrow><mo>−</mo><mi>b</mi></mrow><mn>2</mn></mfrac>"),
            "x = ( minus b ) over 2"
        );
        assert_eq!(
            say("<msup><mi>a</mi><mn>2</mn></msup><mo>+</mo><msub><mi>b</mi><mi>i</mi></msub>"),
            "a squared + b sub i"
        );
        assert_eq!(
            say("<munderover><mo>∑</mo><mi>i</mi><mi>n</mi></munderover><mi>i</mi>"),
            "the sum from i to n of i"
        );
        assert_eq!(speak("<math>"), None);
    }
}
