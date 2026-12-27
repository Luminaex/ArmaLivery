//! Rapified (binarised) config files: `config.bin`.
//!
//! Class and entry names are matched without regard to case, as the game does.

use std::collections::{BTreeMap, HashSet};

use crate::reader::Reader;
use crate::{Error, Result};

const HEADER_LEN: usize = 16;
/// Real configs nest about ten deep; much deeper ones would overflow the stack.
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Class {
    /// The name as written.
    pub name: String,
    /// The class it inherits from.
    pub base: Option<String>,
    /// Keyed by lower-case name.
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Class(Class),
    Value(Value),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Number(f64),
    Array(Vec<Value>),
}

impl Value {
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(number) => Some(*number),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(values) => Some(values),
            _ => None,
        }
    }
}

impl Class {
    fn new(name: &str) -> Self {
        Self { name: name.to_owned(), ..Self::default() }
    }

    /// `name` must be lower case.
    pub fn class(&self, name: &str) -> Option<&Class> {
        match self.entries.get(name) {
            Some(Entry::Class(class)) => Some(class),
            _ => None,
        }
    }

    /// `name` must be lower case.
    pub fn value(&self, name: &str) -> Option<&Value> {
        match self.entries.get(name) {
            Some(Entry::Value(value)) => Some(value),
            _ => None,
        }
    }

    pub fn classes(&self) -> impl Iterator<Item = (&str, &Class)> {
        self.entries.iter().filter_map(|(key, entry)| match entry {
            Entry::Class(class) => Some((key.as_str(), class)),
            Entry::Value(_) => None,
        })
    }

    /// Adds a later config's version of this class: its values win, classes are merged.
    pub fn merge(&mut self, later: Class) {
        if later.base.is_some() {
            self.base = later.base;
        }
        for (key, entry) in later.entries {
            match (self.entries.get_mut(&key), entry) {
                (Some(Entry::Class(mine)), Entry::Class(theirs)) => mine.merge(theirs),
                (_, entry) => {
                    self.entries.insert(key, entry);
                }
            }
        }
    }
}

/// Reads a whole `config.bin`; the result is the nameless root class.
pub fn parse(data: &[u8]) -> Result<Class> {
    if !data.starts_with(b"\0raP") {
        return Err(Error::new("not a rapified config"));
    }
    class_body(data, HEADER_LEN, "", 0, &mut HashSet::new())
}

/// `read`: offsets of the bodies read so far. Without it a small file whose classes share bodies could unfold endlessly.
fn class_body(data: &[u8], offset: usize, name: &str, depth: usize, read: &mut HashSet<usize>) -> Result<Class> {
    if !read.insert(offset) {
        return Err(Error::new(format!("config class {name} uses the body of another class at offset {offset}")));
    }
    if depth > MAX_DEPTH {
        return Err(Error::new(format!("config classes nest deeper than {MAX_DEPTH} at offset {offset}")));
    }
    let mut r = Reader::new(data, offset);
    let mut class = Class::new(name);
    let base = text(&mut r)?;
    class.base = (!base.is_empty()).then_some(base);
    for _ in 0..compressed_int(&mut r)? {
        let at = r.pos();
        match r.u8()? {
            0 => {
                let name = text(&mut r)?;
                let body = r.u32()? as usize;
                let sub = class_body(data, body, &name, depth + 1, read)?;
                class.entries.insert(name.to_lowercase(), Entry::Class(sub));
            }
            1 => {
                let kind = r.u8()?;
                let name = text(&mut r)?;
                let value = match kind {
                    0 | 4 => Value::Text(text(&mut r)?),
                    1 => Value::Number(r.f32()?.into()),
                    2 => Value::Number(r.i32()?.into()),
                    6 => Value::Number(r.i64()? as f64),
                    other => return Err(Error::new(format!("unknown config value type {other} at offset {at}"))),
                };
                class.entries.insert(name.to_lowercase(), Entry::Value(value));
            }
            2 => {
                let name = text(&mut r)?;
                let value = array(&mut r, 0)?;
                class.entries.insert(name.to_lowercase(), Entry::Value(value));
            }
            // `class Name;`: declares that the class exists elsewhere
            3 => {
                let name = text(&mut r)?;
                class.entries.entry(name.to_lowercase()).or_insert_with(|| Entry::Class(Class::new(&name)));
            }
            // `delete Name;`
            4 => {
                text(&mut r)?;
            }
            // `name[] += {...}`: read as a plain array, as nothing ArmaLivery uses is written this way
            5 => {
                r.skip(4)?;
                let name = text(&mut r)?;
                let value = array(&mut r, 0)?;
                class.entries.insert(name.to_lowercase(), Entry::Value(value));
            }
            other => return Err(Error::new(format!("unknown config entry type {other} at offset {at}"))),
        }
    }
    Ok(class)
}

fn array(r: &mut Reader<'_>, depth: usize) -> Result<Value> {
    if depth > MAX_DEPTH {
        return Err(Error::new(format!("config arrays nest deeper than {MAX_DEPTH} at offset {}", r.pos())));
    }
    let mut values = Vec::new();
    for _ in 0..compressed_int(r)? {
        let at = r.pos();
        values.push(match r.u8()? {
            0 | 4 => Value::Text(text(r)?),
            1 => Value::Number(r.f32()?.into()),
            2 => Value::Number(r.i32()?.into()),
            3 => array(r, depth + 1)?,
            other => return Err(Error::new(format!("unknown config array element type {other} at offset {at}"))),
        });
    }
    Ok(Value::Array(values))
}

/// 7 bits per byte, low bits first.
fn compressed_int(r: &mut Reader<'_>) -> Result<u32> {
    let at = r.pos();
    let mut value = 0;
    for shift in (0..32).step_by(7) {
        let byte = r.u8()?;
        value |= u32::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Error::new(format!("config number too long at offset {at}")))
}

fn text(r: &mut Reader<'_>) -> Result<String> {
    r.cstr_bytes().map(|bytes| String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `class CfgVehicles { class Car; class Hatchback: Car { scope = 2; hiddenSelections[] = {"camo", 1.5}; }; };`
    fn sample() -> Vec<u8> {
        let mut d = b"\0raP".to_vec();
        d.resize(HEADER_LEN, 0);
        d.extend(b"\0\x01\0CfgVehicles\0");
        let vehicles = d.len() as u32 + 4;
        d.extend(vehicles.to_le_bytes());
        d.extend(b"\0\x02\x03Car\0\0Hatchback\0");
        let hatchback = d.len() as u32 + 4;
        d.extend(hatchback.to_le_bytes());
        d.extend(b"Car\0\x02\x01\x02scope\0\x02\0\0\0\x02hiddenSelections\0\x02\0camo\0\x01");
        d.extend(1.5f32.to_le_bytes());
        d
    }

    #[test]
    fn reads_classes_values_and_arrays() {
        let root = parse(&sample()).unwrap();
        let vehicles = root.class("cfgvehicles").unwrap();
        assert_eq!(vehicles.class("car"), Some(&Class::new("Car")));
        let hatchback = vehicles.class("hatchback").unwrap();
        assert_eq!((hatchback.name.as_str(), hatchback.base.as_deref()), ("Hatchback", Some("Car")));
        assert_eq!(hatchback.value("scope").and_then(Value::as_number), Some(2.0));
        let selections = hatchback.value("hiddenselections").and_then(Value::as_array).unwrap();
        assert_eq!(selections, [Value::Text("camo".into()), Value::Number(1.5)]);
    }

    #[test]
    fn a_later_config_wins_and_an_extern_declaration_changes_nothing() {
        let number = |n| Entry::Value(Value::Number(n));
        let class = |base: Option<&str>, entries: &[(&str, f64)]| Class {
            name: "Car".into(),
            base: base.map(Into::into),
            entries: entries.iter().map(|&(k, v)| (k.to_owned(), number(v))).collect(),
        };
        let mut merged = class(Some("LandVehicle"), &[("a", 1.0), ("b", 2.0)]);
        merged.merge(class(None, &[("b", 3.0)]));
        merged.merge(Class::new("Car"));
        assert_eq!(merged, class(Some("LandVehicle"), &[("a", 1.0), ("b", 3.0)]));
    }

    #[test]
    fn a_class_that_contains_itself_is_an_error() {
        let mut d = b"\0raP".to_vec();
        d.resize(HEADER_LEN, 0);
        d.extend(b"\0\x01\0Loop\0");
        d.extend((HEADER_LEN as u32).to_le_bytes());
        assert!(parse(&d).unwrap_err().to_string().contains("body of another"));
    }

    #[test]
    fn a_cut_off_file_is_an_error() {
        let d = sample();
        assert!(parse(&d[..d.len() - 2]).is_err());
        assert!(parse(b"class A {};").is_err());
    }
}
