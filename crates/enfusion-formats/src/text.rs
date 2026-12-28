//! Prefabs (`.et`) and materials (`.emat`): text in nested blocks, which may take over the lines of a parent file.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail, ensure};

use crate::pak::GameFiles;

/// `Kind Name : "{GUID}Parent" { Key value ... }`
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Block {
    pub kind: String,
    pub name: String,
    /// The `{GUID}` that tells the block from others of its kind, or nothing.
    pub guid: String,
    /// The file that this block continues, or nothing.
    pub parent: String,
    /// Lines with a key and its values, without quotes.
    pub values: Vec<(String, Vec<String>)>,
    pub blocks: Vec<Block>,
}

impl Block {
    pub fn value(&self, key: &str) -> Option<&str> {
        self.values_of(key)?.first().map(String::as_str)
    }

    pub fn values_of(&self, key: &str) -> Option<&[String]> {
        self.values.iter().find(|(name, _)| name == key).map(|(_, values)| &values[..])
    }

    /// The path in a value such as `"{1234567890ABCDEF}Assets/Thing.xob"`.
    pub fn resource(&self, key: &str) -> Option<&str> {
        self.value(key).map(without_guid).filter(|path| !path.is_empty())
    }

    pub fn numbers<const N: usize>(&self, key: &str) -> Result<Option<[f32; N]>> {
        let Some(values) = self.values_of(key) else { return Ok(None) };
        let numbers: Vec<f32> = values
            .iter()
            .map(|value| value.parse())
            .collect::<Result<_, _>>()
            .with_context(|| format!("{key} is not a number: {}", values.join(" ")))?;
        let numbers = numbers.get(..N).with_context(|| format!("{key} has fewer than {N} numbers"))?;
        Ok(Some(numbers.try_into().expect("N numbers")))
    }

    pub fn number(&self, key: &str) -> Result<Option<f32>> {
        Ok(self.numbers::<1>(key)?.map(|[number]| number))
    }

    /// The first block of this kind directly in this one.
    pub fn block(&self, kind: &str) -> Option<&Block> {
        self.blocks.iter().find(|block| block.kind == kind)
    }

    /// This block and all blocks in it, at any depth.
    #[cfg(test)]
    fn all(&self) -> Vec<&Block> {
        let mut out = vec![self];
        for block in &self.blocks {
            out.extend(block.all());
        }
        out
    }
}

/// `{1234567890ABCDEF}Assets/Thing.xob` without the number in front.
pub fn without_guid(resource: &str) -> &str {
    match resource.strip_prefix('{').and_then(|rest| rest.split_once('}')) {
        Some((_, path)) => path,
        None => resource,
    }
}

/// The one block that a file holds.
pub fn parse(text: &str) -> Result<Block> {
    let mut open = vec![Block::default()];
    for (number, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line == "}" {
            let block = open.pop().expect("the outermost one is never closed");
            let outer = open.last_mut().with_context(|| format!("line {} closes a block too many", number + 1))?;
            outer.blocks.push(block);
        } else if let Some(head) = line.strip_suffix('{') {
            open.push(block_from(&words(head)));
        } else if let Some((key, values)) = words(line).split_first() {
            open.last_mut().expect("never empty").values.push((key.clone(), values.to_vec()));
        }
    }
    ensure!(open.len() == 1, "{} blocks are not closed", open.len() - 1);
    let mut blocks = open.remove(0).blocks;
    ensure!(blocks.len() == 1, "{} blocks where one was expected", blocks.len());
    Ok(blocks.remove(0))
}

fn block_from(head: &[String]) -> Block {
    let colon = head.iter().position(|word| word == ":").unwrap_or(head.len());
    let word = |at: usize| head[..colon].get(at).cloned().unwrap_or_default();
    let parent = head.get(colon + 1).map(|parent| without_guid(parent).to_owned()).unwrap_or_default();
    let guid = head[..colon].iter().find(|word| word.starts_with('{')).cloned().unwrap_or_default();
    Block { kind: word(0), name: word(1), guid, parent, ..Block::default() }
}

/// Splits at blanks, but not in quotes.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (number, part) in line.split('"').enumerate() {
        if number % 2 == 1 {
            out.push(part.to_owned());
        } else {
            out.extend(part.split_whitespace().map(str::to_owned));
        }
    }
    out
}

/// The one block of a file of the game. What it names has the paths that the files have now.
pub fn read(files: &GameFiles, path: &str) -> Result<Block> {
    let text = files.read_text(path)?;
    let parts: Vec<_> = text.split('"').map(|part| files.database().path_of(part)).collect();
    parse(&parts.join("\"")).with_context(|| format!("could not read {path}"))
}

/// A file and all it continues, itself first.
pub fn with_parents(files: &GameFiles, path: &str) -> Result<Vec<Block>> {
    let mut out: Vec<Block> = Vec::new();
    let mut seen = HashSet::new();
    let mut next = path.to_owned();
    while !next.is_empty() {
        if !seen.insert(next.to_lowercase()) {
            bail!("{path} continues itself, through {next}");
        }
        let block = read(files, &next)?;
        next = block.parent.clone();
        out.push(block);
    }
    Ok(out)
}

/// A material with the lines it takes over from its parents.
pub fn material(files: &GameFiles, path: &str) -> Result<Block> {
    Ok(merged(with_parents(files, path)?))
}

/// The texts of a language (`Language/localization.*.conf`) by their names: a list of names, then one of texts.
pub fn string_table(text: &str) -> Result<HashMap<String, String>> {
    let (mut lists, mut open, mut goes_on) = ([const { Vec::<String>::new() }; 2], None, false);
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        match line {
            "Ids {" => open = Some(0),
            "Texts {" => open = Some(1),
            "}" => open = None,
            _ => {
                let Some(list) = open.map(|number: usize| &mut lists[number]) else { continue };
                // a backslash behind a text says that its next line follows
                let (line, more) = line.strip_suffix('\\').map_or((line, false), |line| (line, true));
                let text = line.trim().trim_matches('"').to_owned();
                match list.last_mut().filter(|_| goes_on) {
                    Some(last) => last.extend(["\n", text.as_str()]),
                    None => list.push(text),
                }
                goes_on = more;
            }
        }
    }
    let [names, texts] = lists;
    ensure!(names.len() == texts.len(), "there are {} names for {} texts", names.len(), texts.len());
    Ok(names.into_iter().zip(texts).collect())
}

/// A block with what the ones behind it have and it lacks.
fn merged(chain: Vec<Block>) -> Block {
    let mut chain = chain.into_iter();
    let mut out = chain.next().expect("the file itself");
    for parent in chain {
        for (key, values) in parent.values {
            // a line without a value takes the parent's away
            if out.values_of(&key).is_none() {
                out.values.push((key, values));
            }
        }
        for block in parent.blocks {
            if out.block(&block.kind).is_none() {
                out.blocks.push(block);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFAB: &str = r#"Vehicle : "{0123456789ABCDEF}Prefabs/Base Car.et" {
 ID "12"
 components {
  MeshObject "{AAAA}" {
   Object "{0123456789ABCDEF}Assets/Car body.xob"
   Offset 0 -1.5 2
  }
 }
}"#;

    #[test]
    fn reads_nested_blocks() {
        let block = parse(PREFAB).unwrap();
        assert_eq!((block.kind.as_str(), block.parent.as_str()), ("Vehicle", "Prefabs/Base Car.et"));
        let mesh = block.all().into_iter().find(|block| block.kind == "MeshObject").unwrap();
        assert_eq!((mesh.guid.as_str(), block.guid.as_str()), ("{AAAA}", ""));
        assert_eq!(mesh.resource("Object"), Some("Assets/Car body.xob"));
        assert_eq!(mesh.numbers("Offset").unwrap(), Some([0.0, -1.5, 2.0]));
        assert!(mesh.numbers::<4>("Offset").is_err() && mesh.number("Object").is_err());
        assert_eq!(mesh.number("Missing").unwrap(), None);
    }

    #[test]
    fn texts_have_names_and_may_go_on_in_the_next_line() {
        let text =
            "StringTableRuntime {\n Ids {\n  \"A\"\n  \"B\"\n }\n Texts {\n  \"One\"\\\n  \"two\"\n  \"Three\"\n }\n}";
        let table = string_table(text).unwrap();
        assert_eq!((table["A"].as_str(), table["B"].as_str()), ("One\ntwo", "Three"));
        assert!(string_table(&text.replace("  \"B\"\n", "")).is_err());
    }

    #[test]
    fn a_material_keeps_its_own_lines_even_empty_ones() {
        let child = parse("MatPBRMulti : \"{0}Base.emat\" {\n BCR_1 \n Color_1 1 0 0 1\n}").unwrap();
        let base = "MatPBRMulti {\n BCR_1 \"a\"\n NMO_1 \"b\"\n Color_1 0 0 0 1\n UVTransform_1 T \"{1}\" {\n TilingU 2\n }\n}";
        let merged = merged(vec![child, parse(base).unwrap()]);
        assert_eq!((merged.value("BCR_1"), merged.value("NMO_1")), (None, Some("b")));
        assert_eq!(merged.numbers("Color_1").unwrap(), Some([1.0, 0.0, 0.0]));
        assert_eq!(merged.block("UVTransform_1").unwrap().number("TilingU").unwrap(), Some(2.0));
    }

    #[test]
    fn unbalanced_blocks_are_errors() {
        assert!(parse(&PREFAB[..PREFAB.len() - 2]).is_err());
        assert!(parse(&format!("{PREFAB}\n}}")).is_err());
    }
}
