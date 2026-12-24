//! A copy of an encrypted document without its encryption, to hand to the system for printing.

use std::collections::{HashSet, VecDeque};
use std::io::Write as _;

use hayro::hayro_syntax::object::{Dict, MaybeRef, ObjRef, Object, ObjectIdentifier};

use crate::document::Document;

/// Parts of the catalog that printing has no use for.
const UNUSED: [&[u8]; 4] = [b"Names", b"StructTreeRoot", b"Metadata", b"OpenAction"];

pub(crate) fn copy(doc: &Document) -> Vec<u8> {
    let mut writer = Writer {
        file: b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec(),
        seen: HashSet::new(),
        queue: VecDeque::new(),
    };
    let root = doc.root_id();
    let root = ObjRef::new(root.obj_number, root.gen_number);
    writer.reference(root);
    let mut offsets = Vec::new();
    while let Some(r) = writer.queue.pop_front() {
        offsets.push((r, writer.file.len()));
        let _ = writeln!(writer.file, "{} {} obj", r.obj_number, r.gen_number);
        match doc.object::<Object<'_>>(ObjectIdentifier::from(r)) {
            Some(Object::Dict(catalog)) if r == root => writer.dict(&catalog, &UNUSED, 0),
            Some(object) => writer.object(&object, 0),
            None => writer.file.extend_from_slice(b"null"),
        }
        writer.file.extend_from_slice(b"\nendobj\n");
    }

    offsets.sort_unstable_by_key(|(r, _)| r.obj_number);
    offsets.dedup_by_key(|(r, _)| r.obj_number);
    let xref = writer.file.len();
    let size = offsets.last().map_or(0, |(r, _)| r.obj_number) + 1;
    let mut table = String::from("xref\n0 1\n0000000000 65535 f \n");
    for (r, offset) in offsets {
        table += &format!("{} 1\n{offset:010} {:05} n \n", r.obj_number, r.gen_number);
    }
    table += &format!(
        "trailer\n<< /Size {size} /Root {} {} R >>\nstartxref\n{xref}\n%%EOF\n",
        root.obj_number, root.gen_number
    );
    writer.file.extend_from_slice(table.as_bytes());
    writer.file
}

/// Writes the entries of a dictionary, apart from some, as they are when decrypted.
pub(crate) fn write_entries(file: &mut Vec<u8>, dict: &Dict<'_>, without: &[&[u8]]) {
    let mut writer = Writer {
        file: std::mem::take(file),
        seen: HashSet::new(),
        queue: VecDeque::new(),
    };
    writer.entries(dict, without, 0);
    *file = writer.file;
}

struct Writer {
    file: Vec<u8>,
    seen: HashSet<ObjRef>,
    queue: VecDeque<ObjRef>,
}

impl Writer {
    fn reference(&mut self, r: ObjRef) {
        if self.seen.insert(r) {
            self.queue.push_back(r);
        }
        let _ = write!(self.file, "{} {} R", r.obj_number, r.gen_number);
    }

    fn value(&mut self, value: &MaybeRef<'_>, depth: usize) {
        match value {
            MaybeRef::Ref(r) => self.reference(*r),
            MaybeRef::NotRef(object) => self.object(object, depth),
        }
    }

    fn name(&mut self, name: &[u8]) {
        self.file.push(b'/');
        for &b in name {
            if b.is_ascii_alphanumeric() || b"-_.+*".contains(&b) {
                self.file.push(b);
            } else {
                let _ = write!(self.file, "#{b:02x}");
            }
        }
    }

    fn dict(&mut self, dict: &Dict<'_>, without: &[&[u8]], depth: usize) {
        self.file.extend_from_slice(b"<<");
        self.entries(dict, without, depth);
        self.file.extend_from_slice(b">>");
    }

    fn entries(&mut self, dict: &Dict<'_>, without: &[&[u8]], depth: usize) {
        for (key, value) in dict.entries() {
            if !without.contains(&key.as_ref()) {
                self.name(key.as_ref());
                self.file.push(b' ');
                self.value(&value, depth + 1);
            }
        }
    }

    fn object(&mut self, object: &Object<'_>, depth: usize) {
        if depth > 64 {
            self.file.extend_from_slice(b"null");
            return;
        }
        match object {
            Object::Null(_) => self.file.extend_from_slice(b"null"),
            Object::Boolean(b) => _ = write!(self.file, "{b}"),
            Object::Number(n) => _ = write!(self.file, "{}", n.as_f64()),
            Object::String(s) => {
                self.file.push(b'<');
                for b in s.as_bytes() {
                    let _ = write!(self.file, "{b:02x}");
                }
                self.file.push(b'>');
            }
            Object::Name(name) => self.name(name.as_ref()),
            Object::Array(array) => {
                self.file.push(b'[');
                for item in array.raw_iter() {
                    self.value(&item, depth + 1);
                    self.file.push(b' ');
                }
                self.file.push(b']');
            }
            Object::Dict(dict) => self.dict(dict, &[], depth),
            Object::Stream(stream) => {
                let data = stream.raw_data();
                self.dict(stream.dict(), &[b"Length"], depth);
                // Put the length in, now that the padding of the encryption is gone.
                self.file.truncate(self.file.len() - 2);
                let _ = write!(self.file, "/Length {}>>\nstream\n", data.len());
                self.file.extend_from_slice(&data);
                self.file.extend_from_slice(b"\nendstream");
            }
        }
    }
}
