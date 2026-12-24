//! The structure of tagged PDFs: which text is a heading, a list or a table, in reading order,
//! with alternative text and languages. A port of `src/core/struct_tree.js`.
//!
//! The document has one tree for all pages. For each page, [`read`] keeps the elements with
//! content on it, which the document's "parent tree" leads to.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use hayro::hayro_syntax::content::TypedIter;
use hayro::hayro_syntax::content::ops::TypedInstruction;
use hayro::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, Number, ObjRef, Object, ObjectIdentifier, Rect as PdfRect, Stream,
    String as PdfString, dict_or_stream,
};
use hayro::hayro_syntax::page::Resources;

use crate::document::Document;
use crate::geom::Rect;
use crate::links;
use crate::text::PageText;
use crate::{mathml, strings, tree};

const MAX_DEPTH: usize = 64;

/// An object's number and generation, to tell annotations apart.
pub type Id = (u32, i32);

/// What the document says about the structure of one page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Structure {
    pub children: Vec<Child>,
    /// Text that is content but that no element claims.
    pub rest: Vec<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Child {
    Element(Element),
    /// Characters of the page's text.
    Text(Vec<Range<usize>>),
    /// A link, form field or other annotation.
    Annotation(Id),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Element {
    /// A standard structure type, such as `P`, `H1` or `Table`, unless the document uses its own
    /// without saying what it stands for.
    pub role: String,
    /// What to read instead of the content, such as the description of an image.
    pub alt: Option<String>,
    pub lang: Option<String>,
    pub children: Vec<Child>,
    /// Where it is on the page. Empty if that isn't known.
    pub rect: Rect,
    pub table: TableInfo,
}

/// What is only said about tables, their rows and cells.
#[derive(Clone, Debug, PartialEq)]
pub struct TableInfo {
    pub summary: Option<String>,
    pub row_span: usize,
    pub column_span: usize,
    pub scope: Option<Scope>,
    /// The text of the headers this cell names as its own.
    pub headers: Vec<String>,
    /// A row's place among all rows of its table, including those on other pages.
    pub row: usize,
    /// How many rows a table has on all pages.
    pub rows: usize,
}

impl Default for TableInfo {
    fn default() -> Self {
        Self {
            summary: None,
            row_span: 1,
            column_span: 1,
            scope: None,
            headers: Vec::new(),
            row: 0,
            rows: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Row,
    Column,
    Both,
}

/// The document's language, as a tag such as `en-US`.
pub(crate) fn language(doc: &Document) -> Option<String> {
    language_of(&doc.catalog()?)
}

fn language_of(dict: &Dict<'_>) -> Option<String> {
    text_of(dict, "Lang")
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
}

fn text_of(dict: &Dict<'_>, key: &str) -> Option<String> {
    let text = dict.get::<PdfString<'_>>(key)?;
    Some(strings::decode(text.as_bytes()).replace('\0', ""))
}

/// `None` if the page isn't tagged.
pub(crate) fn read(doc: &Document, page: usize, text: &PageText) -> Option<Structure> {
    let root = doc.catalog()?.get::<Dict<'_>>("StructTreeRoot")?;
    let forms = form_parents(doc, page);
    let mut reader = Reader {
        doc,
        page,
        roles: roles(&root),
        classes: root.get("ClassMap").unwrap_or_default(),
        content: content(doc, page, text, &forms),
        annotations: annotation_ids(doc, page),
        scoped: forms.keys().copied().collect(),
        wanted: None,
        seen: HashSet::new(),
        headers: HashMap::new(),
        text,
    };
    if let Some(parents) = root.get::<Dict<'_>>("ParentTree") {
        let mut wanted = HashSet::new();
        for id in elements_of_page(doc, page, &parents, &forms) {
            climb(doc, id, &mut wanted);
        }
        reader.wanted = Some(wanted);
    }
    let mut children = Vec::new();
    for kid in kids(&root) {
        children.extend(reader.kid(&kid, None, 0, false, false).child);
    }
    let headers = std::mem::take(&mut reader.headers);
    for child in &mut children {
        name_headers(child, &headers);
    }
    if children.is_empty() {
        return None;
    }
    let mut rest: Vec<Range<usize>> = reader.content.into_values().flat_map(|c| c.text).collect();
    let unmarked = text.marked_runs().into_iter();
    rest.extend(unmarked.filter(|(mark, _)| mark.is_none()).map(|(_, r)| r));
    rest.retain(|r| !text.prose(std::slice::from_ref(r)).is_empty());
    rest.sort_unstable_by_key(|r| r.start);
    Some(Structure { children, rest })
}

fn roles(root: &Dict<'_>) -> HashMap<String, String> {
    let Some(map) = root.get::<Dict<'_>>("RoleMap") else {
        return HashMap::new();
    };
    map.keys()
        .filter_map(|from| {
            let to = map.get::<Name<'_>>(from.as_ref())?;
            Some((name(&from), name(&to)))
        })
        .collect()
}

fn name(name: &Name<'_>) -> String {
    String::from_utf8_lossy(name.as_ref()).into_owned()
}

fn id_of(id: ObjectIdentifier) -> Id {
    (id.obj_number, id.gen_number)
}

fn id_of_ref(r: ObjRef) -> Id {
    (r.obj_number, r.gen_number)
}

fn object(doc: &Document, id: Id) -> Option<Object<'_>> {
    doc.object(ObjectIdentifier::new(id.0, id.1))
}

/// The `/K` of an element: one child or an array of them.
fn kids<'a>(dict: &Dict<'a>) -> Vec<MaybeRef<'a>> {
    match dict.get::<Array<'a>>("K") {
        Some(kids) => kids.raw_iter().collect(),
        None => dict.get_raw("K").into_iter().collect(),
    }
}

fn annotation_ids(doc: &Document, page: usize) -> HashSet<Id> {
    links::annotations(doc, page)
        .iter()
        .filter_map(|a| a.obj_id().map(id_of))
        .collect()
}

/// The elements that the parent tree lists for a page's content and annotations.
fn elements_of_page(
    doc: &Document,
    page: usize,
    parents: &Dict<'_>,
    forms: &HashMap<Id, i32>,
) -> Vec<Id> {
    let content = doc
        .page_dict(page)
        .and_then(|p| p.get::<i32>("StructParents"));
    let annotations = links::annotations(doc, page);
    let annotations = annotations
        .iter()
        .filter_map(|a| a.get::<i32>("StructParent"));
    let keys: BTreeSet<i32> = content
        .into_iter()
        .chain(forms.values().copied())
        .chain(annotations)
        .collect();
    let mut out = Vec::new();
    // Content has a list of elements, and an annotation just one.
    let refs = |list: &Array<'_>| -> Vec<Id> {
        let refs = list.raw_iter().filter_map(|i| i.as_obj_ref());
        refs.map(id_of_ref).collect()
    };
    for value in tree::find_numbers(parents, &keys).into_values() {
        match value {
            MaybeRef::Ref(r) => match object(doc, id_of_ref(r)) {
                Some(Object::Array(list)) => out.extend(refs(&list)),
                _ => out.push(id_of_ref(r)),
            },
            MaybeRef::NotRef(Object::Array(list)) => out.extend(refs(&list)),
            MaybeRef::NotRef(Object::Dict(dict)) => out.extend(dict.obj_id().map(id_of)),
            MaybeRef::NotRef(_) => {}
        }
    }
    out
}

/// Adds an element and all it is inside of.
fn climb(doc: &Document, mut id: Id, wanted: &mut HashSet<Id>) {
    while wanted.insert(id) {
        let parent = match object(doc, id) {
            Some(Object::Dict(element)) => element.get_ref("P"),
            _ => None,
        };
        match parent {
            Some(parent) => id = id_of_ref(parent),
            None => break,
        }
    }
}

/// The nested content streams ("form XObjects") of a page that number their marked content
/// themselves, with their keys in the parent tree.
fn form_parents(doc: &Document, page: usize) -> HashMap<Id, i32> {
    fn visit(objects: &Dict<'_>, depth: usize, seen: &mut HashSet<Id>, out: &mut HashMap<Id, i32>) {
        for key in objects.keys() {
            let Some(id) = objects.get_ref(key.as_ref()).map(id_of_ref) else {
                continue;
            };
            if depth > MAX_DEPTH || !seen.insert(id) {
                continue;
            }
            let Some(form) = objects.get::<Stream<'_>>(key.as_ref()) else {
                continue;
            };
            if form
                .dict()
                .get::<Name<'_>>("Subtype")
                .is_none_or(|s| s.as_ref() != b"Form")
            {
                continue;
            }
            if let Some(parents) = form.dict().get::<i32>("StructParents") {
                out.insert(id, parents);
            }
            let nested = form
                .dict()
                .get::<Dict<'_>>("Resources")
                .and_then(|r| r.get::<Dict<'_>>("XObject"));
            if let Some(nested) = nested {
                visit(&nested, depth + 1, seen, out);
            }
        }
    }
    let mut out = HashMap::new();
    if let Some(page) = doc.raw_page(page) {
        visit(
            &page.resources().x_objects,
            0,
            &mut HashSet::new(),
            &mut out,
        );
    }
    out
}

/// Which content stream each numbered marked-content sequence is in, in the order they're drawn.
/// The page's own is `None`.
fn mark_streams(doc: &Document, page: usize, forms: &HashMap<Id, i32>) -> Vec<(Option<Id>, i32)> {
    fn visit(
        mut ops: TypedIter<'_>,
        resources: &Resources<'_>,
        stream: Option<Id>,
        forms: &HashMap<Id, i32>,
        depth: usize,
        out: &mut Vec<(Option<Id>, i32)>,
    ) {
        while let Some(op) = ops.next() {
            match op {
                TypedInstruction::BeginMarkedContentWithProperties(begin) => {
                    let mcid = match begin.1 {
                        Object::Name(name) => resources
                            .properties
                            .get::<Dict<'_>>(name.as_ref())
                            .and_then(|d| d.get::<i32>("MCID")),
                        other => dict_or_stream(other).and_then(|(d, _)| d.get::<i32>("MCID")),
                    };
                    out.extend(mcid.filter(|m| *m >= 0).map(|m| (stream, m)));
                }
                TypedInstruction::XObject(draw) if depth < 16 => {
                    let Some(form) = resources.get_x_object(draw.0) else {
                        continue;
                    };
                    let is_form = form
                        .dict()
                        .get::<Name<'_>>("Subtype")
                        .is_some_and(|s| s.as_ref() == b"Form");
                    let Some(data) = is_form.then(|| form.decoded_data().ok()).flatten() else {
                        continue;
                    };
                    let id = id_of(form.obj_id());
                    let stream = if forms.contains_key(&id) {
                        Some(id)
                    } else {
                        stream
                    };
                    let own = form.dict().get::<Dict<'_>>("Resources").map(Resources::new);
                    let resources = own.as_ref().unwrap_or(resources);
                    visit(
                        TypedIter::new(&data),
                        resources,
                        stream,
                        forms,
                        depth + 1,
                        out,
                    );
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    if let Some(page) = doc.raw_page(page) {
        let ops = page.typed_operations();
        visit(ops, page.resources(), None, forms, 0, &mut out);
    }
    out
}

/// Whether an entry of `/K` refers to content or an annotation, rather than being an element.
fn is_content(kid: &Object<'_>) -> bool {
    match kid {
        Object::Number(_) => true,
        Object::Dict(dict) => dict
            .get::<Name<'_>>("Type")
            .is_some_and(|t| matches!(t.as_ref(), b"MCR" | b"OBJR")),
        _ => false,
    }
}

/// What a marked-content sequence shows.
#[derive(Default)]
struct Content {
    text: Vec<Range<usize>>,
    area: Rect,
}

fn content(
    doc: &Document,
    page: usize,
    text: &PageText,
    forms: &HashMap<Id, i32>,
) -> HashMap<(Option<Id>, i32), Content> {
    let marks = text.marks();
    let streams: Vec<Option<Id>> = if forms.is_empty() {
        vec![None; marks.len()]
    } else {
        // Hidden content may be missing from the marks, but the order is the same.
        let mut all = mark_streams(doc, page, forms).into_iter();
        marks
            .iter()
            .map(|mark| all.find(|(_, mcid)| *mcid == mark.mcid)?.0)
            .collect()
    };
    let mut out: HashMap<_, Content> = HashMap::new();
    for (mark, stream) in marks.iter().zip(&streams) {
        let content = out.entry((*stream, mark.mcid)).or_default();
        content.area = content.area.union(&mark.area);
    }
    for (mark, range) in text.marked_runs() {
        if let Some(mark) = mark
            && let Some(content) = out.get_mut(&(streams[mark], marks[mark].mcid))
        {
            for rect in text.range_rects(range.clone()) {
                content.area = content.area.union(&rect);
            }
            content.text.push(range);
        }
    }
    out
}

struct Reader<'a> {
    doc: &'a Document,
    page: usize,
    roles: HashMap<String, String>,
    classes: Dict<'a>,
    content: HashMap<(Option<Id>, i32), Content>,
    annotations: HashSet<Id>,
    /// The streams with marked-content numbers of their own.
    scoped: HashSet<Id>,
    /// The elements with content on this page, or `None` if only looking will tell.
    wanted: Option<HashSet<Id>>,
    seen: HashSet<Id>,
    /// The text of table headers that have an ID.
    headers: HashMap<Vec<u8>, String>,
    text: &'a PageText,
}

/// What a `/K` entry turned out to be.
#[derive(Default)]
struct Kid {
    child: Option<Child>,
    area: Rect,
    /// It has content on this page, even if that has no text.
    present: bool,
}

impl<'a> Reader<'a> {
    /// Reads one entry of `/K`. `page` is the one the parent's content is on. With `always`, reads
    /// elements even if they have nothing on this page. With `peek`, looks whether objects that
    /// aren't known to be elements of this page are references to its content.
    fn kid(
        &mut self,
        kid: &MaybeRef<'a>,
        page: Option<ObjRef>,
        depth: usize,
        always: bool,
        peek: bool,
    ) -> Kid {
        let id = kid.as_obj_ref().map(id_of_ref);
        let loaded;
        let value = match kid {
            MaybeRef::NotRef(value) => value,
            MaybeRef::Ref(_) => {
                let id = id.unwrap_or_default();
                let elsewhere = self.wanted.as_ref().is_some_and(|w| !w.contains(&id));
                if !always && elsewhere && !peek {
                    return Kid::default();
                }
                let Some(object) = object(self.doc, id) else {
                    return Kid::default();
                };
                if !always && elsewhere && !is_content(&object) {
                    return Kid::default();
                }
                loaded = object;
                &loaded
            }
        };
        match value {
            Object::Number(mcid) => self.content_kid(page, None, mcid),
            Object::Dict(dict) => {
                let page = dict.get_ref("Pg").or(page);
                match dict.get::<Name<'_>>("Type").as_ref().map(AsRef::as_ref) {
                    Some(b"MCR") => match dict.get::<Number>("MCID") {
                        Some(mcid) => self.content_kid(page, dict.get_ref("Stm"), &mcid),
                        None => Kid::default(),
                    },
                    Some(b"OBJR") => self.annotation_kid(page, dict),
                    _ if depth > MAX_DEPTH || id.is_some_and(|id| !self.seen.insert(id)) => {
                        Kid::default()
                    }
                    _ => self.element(dict, page, depth, always),
                }
            }
            _ => Kid::default(),
        }
    }

    fn on_this_page(&self, page: Option<ObjRef>) -> bool {
        let page = page.and_then(|p| self.doc.page_index(ObjectIdentifier::from(p)));
        page == Some(self.page)
    }

    fn content_kid(&mut self, page: Option<ObjRef>, stream: Option<ObjRef>, mcid: &Number) -> Kid {
        if !self.on_this_page(page) {
            return Kid::default();
        }
        let stream = stream.map(id_of_ref).filter(|id| self.scoped.contains(id));
        // Taken, not copied: nothing should be read twice.
        let found = self.content.remove(&(stream, mcid.as_i64() as i32));
        let Content { mut text, area } = found.unwrap_or_default();
        if self.text.prose(&text).is_empty() {
            text.clear();
        }
        Kid {
            child: (!text.is_empty()).then_some(Child::Text(text)),
            area,
            present: true,
        }
    }

    fn annotation_kid(&self, page: Option<ObjRef>, dict: &Dict<'_>) -> Kid {
        let id = dict.get_ref("Obj").map(id_of_ref);
        match id.filter(|id| self.on_this_page(page) && self.annotations.contains(id)) {
            Some(id) => {
                let rect = match object(self.doc, id) {
                    Some(Object::Dict(annotation)) => annotation.get::<PdfRect>("Rect"),
                    _ => None,
                };
                Kid {
                    child: Some(Child::Annotation(id)),
                    area: rect
                        .and_then(|r| links::view_rect(self.doc, self.page, r))
                        .unwrap_or_default(),
                    present: true,
                }
            }
            None => Kid::default(),
        }
    }

    fn element(
        &mut self,
        dict: &Dict<'a>,
        page: Option<ObjRef>,
        depth: usize,
        always: bool,
    ) -> Kid {
        let role = self.role(dict);
        let attributes = self.attributes(dict);
        let mut element = Element {
            alt: text_of(dict, "Alt").or_else(|| text_of(dict, "ActualText")),
            lang: language_of(dict),
            ..Element::default()
        };
        // Empty cells matter to a table. Rows and list items with nothing here are dropped below.
        let whole = matches!(
            role.as_str(),
            "L" | "LI" | "Table" | "THead" | "TBody" | "TFoot" | "TR"
        );
        let mut present = false;
        let kids = kids(dict);
        // An element with this many children is a whole document, whose children are elements.
        let peek = kids.len() < 1000;
        for kid in kids {
            let always = whole || always && role != "TD";
            let kid = self.kid(&kid, page, depth + 1, always, peek);
            present |= kid.present;
            element.rect = element.rect.union(&kid.area);
            match (kid.child, element.children.last_mut()) {
                (Some(Child::Text(more)), Some(Child::Text(text))) => text.extend(more),
                (child, _) => element.children.extend(child),
            }
        }

        if role == "Formula" && element.alt.as_deref().is_none_or(|a| a.trim().is_empty()) {
            element.alt = match math(dict, &attributes) {
                Some(math) => mathml::speak(&math),
                // Some tag every part of the formula instead.
                None => mathml::speak_element(&element, self.text),
            };
        }
        for a in &attributes {
            if let Some(bbox) = a.get::<PdfRect>("BBox")
                && let Some(rect) = links::view_rect(self.doc, self.page, bbox)
            {
                element.rect = rect;
            }
        }
        match role.as_str() {
            "Table" | "TH" | "TD" => element.table = self.table_info(&role, &attributes),
            _ => {}
        }
        if role == "Table" {
            let mut row = 0;
            number_rows(&mut element.children, &mut row);
            element.table.rows = row;
        }
        if role == "TH"
            && let Some(id) = dict.get::<PdfString<'_>>("ID")
        {
            let short = attributes
                .iter()
                .filter_map(|a| text_of(a, "Short"))
                .rfind(|s| !s.is_empty());
            let label = short.unwrap_or_else(|| self.label(&element));
            self.headers.entry(id.as_bytes().to_vec()).or_insert(label);
        }

        element.role = role;
        let is_cell = matches!(element.role.as_str(), "TD" | "TH");
        let is_row = element.role == "TR";
        let says_nothing = element.children.is_empty()
            && element.alt.as_deref().is_none_or(|a| a.trim().is_empty())
            && element.role != "Figure";
        let keep = if always && is_cell || is_row {
            // Whether a row is worth keeping is for the table to say, once it's numbered.
            true
        } else {
            present && !says_nothing
        };
        Kid {
            area: element.rect,
            child: keep.then_some(Child::Element(element)),
            present,
        }
    }

    fn role(&self, dict: &Dict<'_>) -> String {
        let mut role = dict
            .get::<Name<'_>>("S")
            .map(|n| name(&n))
            .unwrap_or_default();
        // A role can stand for another that stands for a third, but don't go round in circles.
        for _ in 0..8 {
            match self.roles.get(&role) {
                Some(next) if *next != role => role.clone_from(next),
                _ => break,
            }
        }
        role
    }

    /// An element's attributes, the most important last.
    fn attributes(&self, dict: &Dict<'a>) -> Vec<Dict<'a>> {
        let mut out = Vec::new();
        let classes = match dict.get::<Array<'_>>("C") {
            Some(classes) => classes.iter::<Object<'_>>().collect(),
            None => dict.get::<Object<'_>>("C").into_iter().collect::<Vec<_>>(),
        };
        for class in classes {
            if let Object::Name(class) = class {
                collect_attributes(self.classes.get(class.as_ref()), 0, &mut out);
            }
        }
        collect_attributes(dict.get("A"), 0, &mut out);
        out
    }

    fn table_info(&self, role: &str, attributes: &[Dict<'_>]) -> TableInfo {
        let mut out = TableInfo::default();
        for a in attributes {
            if a.get::<Name<'_>>("O")
                .is_none_or(|o| o.as_ref() != b"Table")
            {
                continue;
            }
            if role == "Table" {
                out.summary = text_of(a, "Summary").or(out.summary);
                continue;
            }
            let span = |key: &str| a.get::<i32>(key).map(|n| n.max(1) as usize);
            out.row_span = span("RowSpan").unwrap_or(out.row_span);
            out.column_span = span("ColSpan").unwrap_or(out.column_span);
            if let Some(ids) = a.get::<Array<'_>>("Headers") {
                // Exchanged for their text once all are known.
                out.headers = ids
                    .iter::<PdfString<'_>>()
                    .map(|id| key_of(id.as_bytes()))
                    .collect();
            }
            if role == "TH"
                && let Some(scope) = a.get::<Name<'_>>("Scope")
            {
                out.scope = match scope.as_ref() {
                    b"Row" => Some(Scope::Row),
                    b"Column" => Some(Scope::Column),
                    b"Both" => Some(Scope::Both),
                    _ => None,
                };
            }
        }
        out.summary = out.summary.filter(|s| !s.trim().is_empty());
        out
    }

    fn label(&self, element: &Element) -> String {
        match &element.alt {
            Some(alt) => alt.clone(),
            None => element.prose(self.text),
        }
    }
}

impl Element {
    /// All its text, as one would read it aloud, without that of its parts with an `alt`.
    pub fn prose(&self, text: &PageText) -> String {
        fn collect(element: &Element, text: &PageText, out: &mut Vec<String>) {
            for child in &element.children {
                match child {
                    Child::Text(ranges) => out.push(text.prose(ranges)),
                    Child::Element(Element { alt: Some(alt), .. }) => out.push(alt.clone()),
                    Child::Element(element) => collect(element, text, out),
                    Child::Annotation(_) => {}
                }
            }
        }
        let mut out = Vec::new();
        collect(self, text, &mut out);
        out.retain(|s| !s.is_empty());
        out.join(" ")
    }
}

/// Header IDs are bytes, kept as text of the same length until they're looked up.
fn key_of(id: &[u8]) -> String {
    id.iter().map(|b| char::from(*b)).collect()
}

fn name_headers(child: &mut Child, headers: &HashMap<Vec<u8>, String>) {
    let Child::Element(element) = child else {
        return;
    };
    element.table.headers = std::mem::take(&mut element.table.headers)
        .into_iter()
        .filter_map(|id| {
            let id: Vec<u8> = id.chars().map(|c| c as u8).collect();
            headers.get(&id).filter(|h| !h.is_empty()).cloned()
        })
        .collect();
    for child in &mut element.children {
        name_headers(child, headers);
    }
}

/// Numbers the rows of a table, from 1, and then drops those with nothing on this page.
fn number_rows(children: &mut Vec<Child>, row: &mut usize) {
    children.retain_mut(|child| {
        let Child::Element(element) = child else {
            return true;
        };
        match element.role.as_str() {
            "THead" | "TBody" | "TFoot" => {
                number_rows(&mut element.children, row);
                !element.children.is_empty()
            }
            "TR" => {
                *row += 1;
                element.table.row = *row;
                element.children.iter().any(|cell| match cell {
                    Child::Element(cell) => !cell.children.is_empty() || cell.alt.is_some(),
                    _ => true,
                })
            }
            _ => true,
        }
    });
}

fn collect_attributes<'a>(value: Option<Object<'a>>, depth: usize, out: &mut Vec<Dict<'a>>) {
    match value {
        Some(Object::Dict(dict)) => out.push(dict),
        Some(Object::Stream(stream)) => out.push(stream.dict().clone()),
        // May have revision numbers in between.
        Some(Object::Array(list)) if depth < 8 => {
            for item in list.iter::<Object<'_>>() {
                collect_attributes(Some(item), depth + 1, out);
            }
        }
        _ => {}
    }
}

/// The MathML of a formula: from an attached file, or where Microsoft Office puts it.
fn math(dict: &Dict<'_>, attributes: &[Dict<'_>]) -> Option<String> {
    let files = match dict.get::<Array<'_>>("AF") {
        Some(files) => files.iter::<Dict<'_>>().collect(),
        None => dict.get::<Dict<'_>>("AF").into_iter().collect::<Vec<_>>(),
    };
    let is = |d: &Dict<'_>, key: &str, value: &[u8]| {
        d.get::<Name<'_>>(key).is_some_and(|n| n.as_ref() == value)
    };
    for file in files {
        if !is(&file, "AFRelationship", b"Supplement") {
            continue;
        }
        let stream = file
            .get::<Dict<'_>>("EF")
            .and_then(|ef| ["UF", "F"].iter().find_map(|k| ef.get::<Stream<'_>>(k)));
        if let Some(stream) = stream
            && is(stream.dict(), "Subtype", b"application/mathml+xml")
            && let Ok(data) = stream.decoded()
        {
            return Some(String::from_utf8_lossy(&data).into_owned());
        }
    }
    attributes
        .iter()
        .filter(|a| is(a, "O", b"MSFT_Office"))
        .find_map(|a| text_of(a, "MSFT_MathML"))
}
