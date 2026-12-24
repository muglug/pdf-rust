//! What screen readers find on a page: headings, lists, tables, figures, links and form fields,
//! in reading order. The counterpart of pdf.js's `web/struct_tree_layer_builder.js`.
//!
//! None of it is drawn. The elements lie over the page's image, where the things they stand for
//! are, so that a screen reader can point at them.

use pdf_core::{Child, Element, Field, FieldKind, Link, Note, PageText, Rect, Scope, TableInfo};
use rune::TextEdit;

use crate::worker::Contents;

/// Everything on a page for assistive technology.
#[derive(Default)]
pub struct Page {
    pub nodes: Vec<Node>,
    /// Whether the document says how the page is structured. If not, `nodes` are only its form
    /// fields, and the text layer is what gets read.
    pub tagged: bool,
    /// The links that are among `nodes`, by index.
    pub links: Vec<bool>,
    pub notes: Vec<bool>,
}

#[derive(Default)]
pub struct Node {
    pub role: Role,
    /// What it's called, or for [`Role::Text`], what it says.
    pub label: String,
    pub description: String,
    pub lang: Option<String>,
    /// Where it is on the page. Empty if that isn't known.
    pub rect: Rect,
    /// Place in the table, for rows and cells, counting from 1.
    pub row: usize,
    pub column: usize,
    pub row_span: usize,
    pub column_span: usize,
    pub children: Vec<Node>,
}

#[derive(Default)]
pub enum Role {
    #[default]
    Text,
    Paragraph,
    Heading(u32),
    List,
    ListItem,
    Table {
        rows: usize,
        columns: usize,
    },
    Row,
    Cell,
    ColumnHeader,
    RowHeader,
    /// A picture with a description.
    Image,
    /// A picture made of things that can be read.
    Figure,
    Quote,
    Code,
    /// A footnote or aside.
    Note,
    /// By index.
    Link(usize),
    Field(Box<Control>),
}

pub struct Control {
    pub kind: FieldKind,
    pub value: TextEdit,
    pub required: bool,
}

pub fn read(contents: &Contents) -> Page {
    let mut reader = Reader {
        text: &contents.text,
        links: &contents.links,
        notes: &contents.notes,
        fields: &contents.fields,
        used_links: vec![false; contents.links.len()],
        used_notes: vec![false; contents.notes.len()],
        used_fields: vec![false; contents.fields.len()],
        sections: 0,
    };
    let mut nodes = Vec::new();
    if let Some(structure) = &contents.structure {
        nodes = reader.children(&structure.children, None);
        for range in &structure.rest {
            let ranges = std::slice::from_ref(range);
            nodes.push(Node {
                label: contents.text.prose(ranges),
                rect: reader.area(ranges),
                ..Node::default()
            });
        }
    }
    for (i, field) in contents.fields.iter().enumerate() {
        if !reader.used_fields[i] {
            nodes.push(control(field));
        }
    }
    Page {
        nodes,
        tagged: contents.structure.is_some(),
        links: reader.used_links,
        notes: reader.used_notes,
    }
}

struct Reader<'a> {
    text: &'a PageText,
    links: &'a [Link],
    notes: &'a [Note],
    fields: &'a [Field],
    used_links: Vec<bool>,
    used_notes: Vec<bool>,
    used_fields: Vec<bool>,
    /// How many sections deep this is, for headings that don't give their level.
    sections: u32,
}

/// Text being put together. Emphasis and the like don't matter to a screen reader, which would
/// stop at every change if each piece were an element of its own.
#[derive(Default)]
struct Run {
    words: String,
    ranges: Vec<std::ops::Range<usize>>,
    rect: Rect,
}

impl Run {
    fn say(&mut self, words: &str, rect: &Rect) {
        let words = words.trim();
        if words.is_empty() {
            return;
        }
        let closes = words.starts_with(['.', ',', ';', ':', ')', ']', '!', '?', '’', '”']);
        if !self.words.is_empty() && !closes {
            self.words.push(' ');
        }
        self.words.push_str(words);
        self.rect = cover(&self.rect, rect);
    }

    /// Takes in the text collected so far, which is joined as a whole to get its spaces right.
    fn settle(&mut self, reader: &Reader<'_>) {
        let ranges = std::mem::take(&mut self.ranges);
        if !ranges.is_empty() {
            self.say(&reader.text.prose(&ranges), &reader.area(&ranges));
        }
    }

    fn end(&mut self, reader: &Reader<'_>, out: &mut Vec<Node>) {
        self.settle(reader);
        let run = std::mem::take(self);
        if !run.words.is_empty() {
            out.push(Node {
                label: run.words,
                rect: run.rect,
                ..Node::default()
            });
        }
    }
}

/// The smallest rectangle with both in it, where an empty one is nowhere.
fn cover(a: &Rect, b: &Rect) -> Rect {
    if a.is_empty() {
        *b
    } else if b.is_empty() {
        *a
    } else {
        a.union(b)
    }
}

impl Reader<'_> {
    fn area(&self, ranges: &[std::ops::Range<usize>]) -> Rect {
        ranges
            .iter()
            .flat_map(|r| self.text.range_rects(r.clone()))
            .fold(Rect::default(), |a, b| cover(&a, &b))
    }

    /// `lang` is the language of what they are in, if it isn't the document's.
    fn children(&mut self, children: &[Child], lang: Option<&str>) -> Vec<Node> {
        let mut out = Vec::new();
        let mut run = Run::default();
        self.collect(children, lang, &mut run, &mut out);
        run.end(self, &mut out);
        out
    }

    fn collect(
        &mut self,
        children: &[Child],
        lang: Option<&str>,
        run: &mut Run,
        out: &mut Vec<Node>,
    ) {
        for child in children {
            match child {
                Child::Text(ranges) => run.ranges.extend(ranges.iter().cloned()),
                Child::Annotation(id) => {
                    if let Some(node) = self.annotation(*id) {
                        run.end(self, out);
                        out.push(node);
                    }
                }
                Child::Element(e) => self.element(e, lang, run, out),
            }
        }
    }

    fn element(&mut self, e: &Element, lang: Option<&str>, run: &mut Run, out: &mut Vec<Node>) {
        let own_lang = e.lang.as_deref().or(lang);
        let foreign = own_lang != lang;
        let alt = e.alt.as_deref().map(str::trim).filter(|a| !a.is_empty());
        let node = match e.role.as_str() {
            "H" => self.block(Role::Heading(self.sections.clamp(1, 6)), e, own_lang),
            "Title" => self.block(Role::Heading(1), e, own_lang),
            role if heading_level(role).is_some() => {
                let level = heading_level(role).unwrap_or(1);
                self.block(Role::Heading(level), e, own_lang)
            }
            "P" | "Caption" => self.block(Role::Paragraph, e, own_lang),
            "L" | "TOC" | "Index" => self.block(Role::List, e, own_lang),
            "LI" | "TOCI" => self.item(e, own_lang),
            "Table" => self.table(e, own_lang),
            "BlockQuote" => self.block(Role::Quote, e, own_lang),
            "Code" => self.block(Role::Code, e, own_lang),
            "Note" | "FENote" | "Aside" => self.block(Role::Note, e, own_lang),
            "Figure" => self.figure(e, own_lang),
            "Link" => match self.link(e, own_lang) {
                Some(node) => node,
                // Not a link after all, so only its text matters.
                None => return self.collect(&e.children, own_lang, run, out),
            },
            "Artifact" => return,
            _ if alt.is_some() && !foreign => {
                run.settle(self);
                return run.say(alt.unwrap_or_default(), &e.rect);
            }
            role => {
                // Part of the text around it, or only a box around other elements.
                let is_box = matches!(
                    role,
                    "Document" | "DocumentFragment" | "Part" | "Art" | "Sect" | "Div"
                );
                if !is_box && !foreign {
                    return self.collect(&e.children, own_lang, run, out);
                }
                run.end(self, out);
                self.sections += u32::from(role == "Sect");
                let mut nodes = match alt {
                    Some(alt) => vec![Node {
                        label: alt.to_owned(),
                        rect: e.rect,
                        ..Node::default()
                    }],
                    None => self.children(&e.children, own_lang),
                };
                self.sections -= u32::from(role == "Sect");
                if foreign {
                    for node in &mut nodes {
                        node.lang
                            .get_or_insert_with(|| own_lang.unwrap_or_default().into());
                    }
                }
                return out.extend(nodes);
            }
        };
        run.end(self, out);
        out.push(Node {
            lang: e.lang.clone(),
            ..node
        });
    }

    /// An element with a role of its own.
    fn block(&mut self, role: Role, e: &Element, lang: Option<&str>) -> Node {
        let alt = e.alt.as_deref().map(str::trim).filter(|a| !a.is_empty());
        let children = match alt {
            Some(alt) => vec![Node {
                label: alt.to_owned(),
                rect: e.rect,
                ..Node::default()
            }],
            None => self.children(&e.children, lang),
        };
        // Headings are listed by name, away from their content.
        let label = match role {
            Role::Heading(_) => words(&children),
            _ => String::new(),
        };
        Node {
            role,
            label,
            rect: extent(&e.rect, &children),
            children,
            ..Node::default()
        }
    }

    /// A list item, whose bullet or number is a part of its text.
    fn item(&mut self, e: &Element, lang: Option<&str>) -> Node {
        let mut node = self.block(Role::ListItem, e, lang);
        if let [bullet, body, ..] = &mut node.children[..]
            && let (Role::Text, Role::Paragraph) = (&bullet.role, &body.role)
            && let Some(first) = body.children.first_mut()
            && matches!(first.role, Role::Text)
            && first.lang.is_none()
        {
            first.label = format!("{} {}", bullet.label, first.label);
            node.children.remove(0);
        }
        unwrap(&mut node);
        node
    }

    fn figure(&mut self, e: &Element, lang: Option<&str>) -> Node {
        let mut node = self.block(Role::Figure, e, lang);
        let described = e.alt.as_deref().is_some_and(|a| !a.trim().is_empty());
        if described || node.children.is_empty() {
            node.role = Role::Image;
            node.label = node.children.pop().map_or("Image".into(), |c| c.label);
        }
        node
    }

    fn link(&mut self, e: &Element, lang: Option<&str>) -> Option<Node> {
        let annotation = e.children.iter().find_map(|child| match child {
            Child::Annotation(id) => self.links.iter().position(|l| l.id == Some(*id)),
            _ => None,
        });
        let covers = |link: &Link| {
            let rects = link.rects.iter();
            rects.fold(0.0, |sum, r| sum + shared_area(r, &e.rect)) > 0.0
        };
        let index = annotation.or_else(|| self.links.iter().position(covers))?;
        if std::mem::replace(&mut self.used_links[index], true) {
            // The rest of a link that was interrupted, or a second one to the same annotation.
            return None;
        }
        let mut node = self.block(Role::Link(index), e, lang);
        node.label = words(&node.children);
        if node.label.is_empty() {
            node.label = self.under(&self.links[index].rects);
        }
        // All there is to say is in the label.
        node.children.clear();
        Some(node)
    }

    /// The text in some part of the page.
    fn under(&self, areas: &[Rect]) -> String {
        let inside = |r: &Rect| {
            let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            !r.is_empty() && areas.iter().any(|a| a.contains(x, y))
        };
        let rects = self.text.rects().iter().enumerate();
        let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
        for (i, _) in rects.filter(|(_, r)| inside(r)) {
            match ranges.last_mut() {
                Some(last) if last.end == i => last.end += 1,
                _ => ranges.push(i..i + 1),
            }
        }
        self.text.prose(&ranges)
    }

    fn annotation(&mut self, id: (u32, i32)) -> Option<Node> {
        if let Some(i) = self.fields.iter().position(|f| f.id == Some(id)) {
            let used = std::mem::replace(&mut self.used_fields[i], true);
            return (!used).then(|| control(&self.fields[i]));
        }
        if let Some(i) = self.notes.iter().position(|n| n.id == Some(id)) {
            let note = &self.notes[i];
            let used = std::mem::replace(&mut self.used_notes[i], true);
            let [x, y, w, h] = note.rect.map(|v| v as f32);
            return (!used).then(|| Node {
                role: Role::Note,
                label: note_text(note),
                rect: Rect::new(x, y, w, h),
                ..Node::default()
            });
        }
        let i = self.links.iter().position(|l| l.id == Some(id))?;
        let label = self.under(&self.links[i].rects);
        if label.is_empty() || self.used_links[i] {
            return None;
        }
        self.used_links[i] = true;
        Some(Node {
            role: Role::Link(i),
            label,
            rect: *self.links[i].rects.first()?,
            ..Node::default()
        })
    }

    fn table(&mut self, e: &Element, lang: Option<&str>) -> Node {
        let mut node = Node {
            label: e.table.summary.clone().unwrap_or_default(),
            ..Node::default()
        };
        let mut rows = Vec::new();
        self.rows(&e.children, lang, &mut rows, &mut node.children);
        // Which columns cells of earlier rows still reach into, and for how many rows.
        let mut reaches: Vec<usize> = Vec::new();
        let mut columns = 0;
        for (row, _) in &mut rows {
            let mut column = 0;
            for cell in &mut row.children {
                while reaches.get(column).is_some_and(|r| *r > 0) {
                    column += 1;
                }
                (cell.row, cell.column) = (row.row, column + 1);
                let end = column + cell.column_span;
                reaches.resize(reaches.len().max(end), 0);
                reaches[column..end].fill(cell.row_span);
                column = end;
            }
            columns = columns.max(reaches.len());
            reaches.iter_mut().for_each(|r| *r = r.saturating_sub(1));
        }
        // Header cells don't always say what they head. The first in a row with other cells
        // heads the row.
        for (row, unsure) in &mut rows {
            let mixed = row.children.iter().any(|c| matches!(c.role, Role::Cell));
            if let Some(first) = row.children.first_mut()
                && mixed
                && *unsure
                && matches!(first.role, Role::ColumnHeader)
            {
                first.role = Role::RowHeader;
            }
        }
        let last = rows.last().map_or(0, |(r, _)| r.row);
        node.role = Role::Table {
            rows: e.table.rows.max(last),
            columns,
        };
        node.children.extend(rows.into_iter().map(|(row, _)| row));
        node.rect = extent(&e.rect, &node.children);
        node
    }

    /// The rows of a table, each with whether it's unclear what its first cell heads.
    fn rows(
        &mut self,
        children: &[Child],
        lang: Option<&str>,
        rows: &mut Vec<(Node, bool)>,
        others: &mut Vec<Node>,
    ) {
        for child in children {
            let Child::Element(e) = child else { continue };
            match e.role.as_str() {
                "TR" => {
                    let place = rows.last().map_or(0, |(r, _)| r.row) + 1;
                    let cells = e.children.iter().filter_map(|c| match c {
                        Child::Element(e) if matches!(e.role.as_str(), "TD" | "TH") => Some(e),
                        _ => None,
                    });
                    let cells: Vec<_> = cells.collect();
                    let unsure = cells
                        .first()
                        .is_some_and(|c| c.role == "TH" && c.table.scope.is_none());
                    let children: Vec<Node> = cells.iter().map(|c| self.cell(c, lang)).collect();
                    let row = Node {
                        role: Role::Row,
                        row: if e.table.row > 0 { e.table.row } else { place },
                        rect: extent(&e.rect, &children),
                        children,
                        ..Node::default()
                    };
                    rows.push((row, unsure));
                }
                "THead" | "TBody" | "TFoot" => self.rows(&e.children, lang, rows, others),
                _ => {
                    let mut run = Run::default();
                    self.element(e, lang, &mut run, others);
                    run.end(self, others);
                }
            }
        }
    }

    fn cell(&mut self, e: &Element, lang: Option<&str>) -> Node {
        let TableInfo {
            row_span,
            column_span,
            ref headers,
            ..
        } = e.table;
        let role = match (e.role.as_str(), e.table.scope) {
            ("TH", Some(Scope::Row)) => Role::RowHeader,
            ("TH", _) => Role::ColumnHeader,
            _ => Role::Cell,
        };
        let mut node = self.block(role, e, e.lang.as_deref().or(lang));
        unwrap(&mut node);
        Node {
            lang: e.lang.clone(),
            // One header each for the row and column is what screen readers work out themselves.
            description: if headers.len() > 2 {
                headers.join(", ")
            } else {
                String::new()
            },
            row_span: row_span.clamp(1, 1000),
            column_span: column_span.clamp(1, 1000),
            ..node
        }
    }
}

/// A paragraph that is all there is of a list item or cell only adds a step on the way to it.
fn unwrap(node: &mut Node) {
    if let [only] = &mut node.children[..]
        && matches!(only.role, Role::Paragraph)
        && only.lang.is_none()
    {
        node.children = std::mem::take(&mut only.children);
    }
}

fn heading_level(role: &str) -> Option<u32> {
    role.strip_prefix('H')?.parse().ok().filter(|n| *n > 0)
}

fn shared_area(a: &Rect, b: &Rect) -> f32 {
    let w = a.right().min(b.right()) - a.x.max(b.x);
    let h = a.bottom().min(b.bottom()) - a.y.max(b.y);
    w.max(0.0) * h.max(0.0)
}

fn extent(own: &Rect, children: &[Node]) -> Rect {
    let all = children.iter().map(|c| &c.rect);
    all.fold(*own, |a, b| cover(&a, b))
}

/// Everything some elements say.
fn words(nodes: &[Node]) -> String {
    let mut run = Run::default();
    fn add(nodes: &[Node], run: &mut Run) {
        for node in nodes {
            if node.children.is_empty() {
                run.say(&node.label, &node.rect);
            } else {
                add(&node.children, run);
            }
        }
    }
    add(nodes, &mut run);
    run.words
}

pub fn note_text(note: &Note) -> String {
    if note.author.is_empty() {
        note.text.clone()
    } else {
        format!("{}: {}", note.author, note.text)
    }
}

fn control(field: &Field) -> Node {
    let label = match (&field.kind, field.name.is_empty(), field.value.is_empty()) {
        // The buttons of a group share its name.
        (FieldKind::Radio { .. }, false, false) => format!("{}: {}", field.name, field.value),
        (_, false, _) => field.name.clone(),
        _ => "Unnamed field".into(),
    };
    let value = match field.kind {
        FieldKind::Signature { signed: true } => "Signed".into(),
        FieldKind::Signature { signed: false } => "Not signed".into(),
        FieldKind::Radio { .. } => String::new(),
        _ => field.value.clone(),
    };
    Node {
        role: Role::Field(Box::new(Control {
            kind: field.kind,
            value: TextEdit::new(value),
            required: field.required,
        })),
        label,
        rect: field.rect,
        ..Node::default()
    }
}
