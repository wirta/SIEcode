// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a data file too large to index whole holds: the shape of its JSON with the names in it,
//! a document's headings, or how the file begins.
use crate::source_tools;
use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use std::fmt::{self, Write as _};

/// An outline is kept up to this many bytes.
pub const MAX_OUTLINE: usize = 32 * 1024;
/// An object with more keys than this is a collection: its keys are names of like things.
const KEYS: usize = 64;
/// Names kept of one field or collection, since they are what a file is searched for.
const NAMES: usize = 400;
/// Example values kept of any other field.
const EXAMPLES: usize = 5;
const DEPTH: usize = 6;
const FIRST_LINES: usize = 20;

pub fn outline(path: &str, text: &str) -> String {
    let mut out = format!(
        "Outline of a large file: {} bytes, {} lines.\n",
        text.len(),
        text.lines().count()
    );
    let start = out.len();
    let extension = path.rsplit_once('.').map_or("", |(_, extension)| extension);
    if extension.to_ascii_lowercase().starts_with("json") {
        json(text, &mut out);
    }
    if out.len() == start {
        for symbol in source_tools::outline(path, text).0 {
            let indent = "  ".repeat(symbol.depth);
            let _ = writeln!(out, "{indent}{} (line {})", symbol.name, symbol.start_line);
        }
    }
    if out.len() == start {
        out.push_str("It begins:\n");
        for line in text.lines().take(FIRST_LINES) {
            out.extend(line.chars().take(200));
            out.push('\n');
        }
    }
    if out.len() > MAX_OUTLINE {
        let mut end = MAX_OUTLINE;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out
}

/// The shape of a JSON file, or of one with a value on each line. Nothing when it is neither.
fn json(text: &str, out: &mut String) {
    let mut reader = serde_json::Deserializer::from_str(text.trim_start_matches('\u{feff}'));
    let mut shape = Shape::default();
    while reader.end().is_err() {
        if shape.deserialize(&mut reader).is_err() {
            break;
        }
    }
    shape.write("", 0, out);
}

/// What the values seen in one place have in common.
#[derive(Default)]
struct Shape {
    kinds: Vec<&'static str>,
    /// Text seen here, each once.
    texts: Vec<String>,
    /// Whether this place holds names, of which more are kept.
    names: bool,
    keys: Vec<(String, Shape)>,
    /// The names of an object's keys past the first `KEYS`, and what they hold.
    more_keys: Vec<String>,
    more: Option<Box<Shape>>,
    /// The longest list seen here, and what the lists hold.
    longest: usize,
    item: Option<Box<Shape>>,
}

impl Shape {
    fn field(name: &str) -> Self {
        let name = name.to_ascii_lowercase();
        Self {
            names: ["id", "name", "title", "label", "key"]
                .iter()
                .any(|end| name.ends_with(end)),
            ..Self::default()
        }
    }

    fn saw(&mut self, kind: &'static str) {
        if !self.kinds.contains(&kind) {
            self.kinds.push(kind);
        }
    }

    fn key(&mut self, name: String) -> &mut Self {
        if let Some(at) = self.keys.iter().position(|(key, _)| *key == name) {
            return &mut self.keys[at].1;
        }
        if self.keys.len() < KEYS {
            let shape = Self::field(&name);
            self.keys.push((name, shape));
            let last = self.keys.len() - 1;
            return &mut self.keys[last].1;
        }
        if self.more_keys.len() < NAMES && !self.more_keys.contains(&name) {
            self.more_keys.push(name);
        }
        self.more.get_or_insert_with(Box::default)
    }

    fn write(&self, name: &str, depth: usize, out: &mut String) {
        if self.kinds.is_empty() || depth > DEPTH || out.len() > MAX_OUTLINE {
            return;
        }
        let indent = "  ".repeat(depth);
        let _ = write!(out, "{indent}{name}");
        if !name.is_empty() {
            out.push_str(": ");
        }
        out.push_str(&self.kinds.join(" or "));
        if self.item.is_some() {
            let _ = write!(out, " of up to {}", self.longest);
        }
        if !self.texts.is_empty() {
            let _ = write!(out, " such as {}", self.texts.join(", "));
        }
        out.push('\n');
        if let Some(more) = &self.more {
            let names: Vec<_> = self
                .keys
                .iter()
                .map(|(key, _)| key.as_str())
                .chain(self.more_keys.iter().map(String::as_str))
                .collect();
            let _ = writeln!(out, "{indent}  named {}", names.join(", "));
            more.write("each", depth + 1, out);
        } else {
            for (key, shape) in &self.keys {
                shape.write(key, depth + 1, out);
            }
        }
        if let Some(item) = &self.item {
            item.write("each", depth + 1, out);
        }
    }
}

impl<'de> DeserializeSeed<'de> for &mut Shape {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, reader: D) -> Result<(), D::Error> {
        reader.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for &mut Shape {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        self.saw("true or false");
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        self.saw("number");
        Ok(())
    }

    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        self.saw("number");
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        self.saw("number");
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        self.saw("null");
        Ok(())
    }

    fn visit_str<E>(self, text: &str) -> Result<(), E> {
        self.saw("text");
        let room = if self.names { NAMES } else { EXAMPLES };
        if self.texts.len() < room
            && !text.trim().is_empty()
            && text.len() <= 80
            && !self.texts.iter().any(|seen| seen == text)
        {
            self.texts.push(text.to_owned());
        }
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<(), A::Error> {
        self.saw("list");
        let item = self.item.get_or_insert_with(Box::default);
        let mut length = 0;
        while list.next_element_seed(&mut **item)?.is_some() {
            length += 1;
        }
        self.longest = self.longest.max(length);
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        self.saw("object");
        while let Some(name) = map.next_key::<String>()? {
            map.next_value_seed(self.key(name))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_outlined_by_its_shape_and_names() {
        let tiles: Vec<_> = (0..5_000)
            .map(
                |x| serde_json::json!({"X":x, "Kind":(if x % 2 == 0 { "grass" } else { "stone" })}),
            )
            .collect();
        let items: serde_json::Map<_, _> = (0..90)
            .map(|at| (format!("sword_{at}"), serde_json::json!({"Weight":at})))
            .collect();
        let text = serde_json::json!({"Name":"Harbour", "Tiles":tiles, "Items":items}).to_string();
        let told = outline("area.json", &text);
        for part in [
            "Name: text such as Harbour\n",
            "Tiles: list of up to 5000\n",
            "Kind: text such as grass, stone\n",
            "sword_89",
            "Weight: number",
        ] {
            assert!(told.contains(part), "{part}: {told}");
        }
        assert!(told.len() < 2_000, "{told}");
        let lines = "{\"event\":\"start\"}\n{\"event\":\"stop\"}\n";
        assert!(outline("log.jsonl", lines).contains("event: text such as start, stop"));
    }

    #[test]
    fn other_files_give_their_headings_or_beginning() {
        let told = outline("notes.md", "# Harbour\ntext\n## Ships\n");
        assert!(told.contains("Harbour"), "{told}");
        assert!(told.contains("Ships (line 3)"), "{told}");
        assert!(outline("a.csv", "ship,port\n1,2\n").contains("It begins:\nship,port"));
        assert!(outline("broken.json", "not json").contains("It begins:\nnot json"));
        let long = format!("# {}\n", "ä".repeat(90)).repeat(400);
        assert!(outline("a.md", &long).len() <= MAX_OUTLINE);
    }
}
