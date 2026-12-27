//! `stringtable.xml`: the English text of each key.

use std::collections::HashMap;

/// English texts by lower-case key. Keys without an English text are left out.
pub fn english(xml: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for element in xml.split("<Key ID=\"").skip(1) {
        let Some((id, body)) = element.split_once('"') else { continue };
        let body = body.split_once("</Key>").map_or(body, |(body, _)| body);
        if let Some(text) = between(body, "<English>", "</English>") {
            out.insert(id.to_lowercase(), unescape(text.trim()));
        }
    }
    out
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let (_, after) = text.split_once(open)?;
    after.split_once(close).map(|(inside, _)| inside)
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_english_text_of_each_key() {
        let xml = r#"<Project><Package>
            <Key ID="STR_A"><Original>x</Original><English>Hatchback &amp; Co</English><French>y</French></Key>
            <Key ID="STR_B"><Original>only the original</Original></Key>
            <Key ID="STR_C"><English> SUV </English></Key>
        </Package></Project>"#;
        let table = english(xml);
        assert_eq!(table.len(), 2);
        assert_eq!(table["str_a"], "Hatchback & Co");
        assert_eq!(table["str_c"], "SUV");
    }
}
