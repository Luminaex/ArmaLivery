//! Unbinarised Arma 3 models: MLOD, as Object Builder and the add-ons for Blender save them.
//!
//! The layout is that of the community wiki's page "P3D File Format - MLOD" and of the MIT-licensed Go port of BIS.P3D in
//! github.com/habitualdev/IntelPackage (`armaformats/p3d/mlod`). No code is copied. See NOTICE.
//!
//! The axes are those of binarised models, but the corners of a face go round the other way. [`Lod`] has them as binarised
//! models do.

use std::collections::HashMap;

use crate::reader::Reader;
use crate::{Error, Result};

const VERSION: u32 = 257;
const LOD_VERSION: [u32; 2] = [28, 256];
/// Starts the names of the selections that mark where another model is attached.
const PROXY: &str = "proxy:";
const END: &str = "#EndOfFile#";

/// One level of detail.
#[derive(Debug, Default)]
pub struct Lod {
    pub resolution: f32,
    /// One per vertex. Faces only share a vertex where they have the same place, UV and normal there.
    pub positions: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Without those that only mark where another model is attached.
    pub faces: Vec<Face>,
    /// Those that have faces, except for the ones of proxies.
    pub selections: Vec<Selection>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    /// Three or four vertices.
    pub corners: Vec<u32>,
    pub texture: String,
    /// Name of the `.rvmat`.
    pub material: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub name: String,
    /// Indices into [`Lod::faces`].
    pub faces: Vec<usize>,
}

/// Whether a file starts as an unbinarised model does.
pub fn is_mlod(data: &[u8]) -> bool {
    data.starts_with(b"MLOD")
}

/// Every LOD, in the order of the file.
pub fn parse(data: &[u8]) -> Result<Vec<Lod>> {
    if !is_mlod(data) {
        return Err(Error::new("not an unbinarised (MLOD) model"));
    }
    let mut r = Reader::new(data, 4);
    let version = r.u32()?;
    if version != VERSION {
        return Err(Error::new(format!("MLOD version {version} is not supported, only {VERSION}")));
    }
    let count = r.count()?;
    (0..count).map(|index| lod(&mut r).map_err(|e| Error::new(format!("LOD {index}: {e}")))).collect()
}

fn lod(r: &mut Reader<'_>) -> Result<Lod> {
    match r.bytes(4)? {
        b"P3DM" => {}
        b"SP3X" | b"SP3D" => return Err(Error::new("it is of the kind made for Operation Flashpoint; save it anew")),
        _ => return Err(Error::new("it does not begin as a LOD should")),
    }
    let version = [r.u32()?, r.u32()?];
    if version != LOD_VERSION {
        return Err(Error::new(format!("LOD version {}.{} is not supported", version[0], version[1])));
    }
    let (point_count, normal_count, face_count) = (r.count()?, r.count()?, r.count()?);
    r.skip(4)?; // flags
    let point = |r: &mut Reader<'_>| {
        let place = r.f32s::<3>()?;
        r.skip(4)?; // flags
        Ok(place)
    };
    let points = (0..point_count).map(|_| point(r)).collect::<Result<Vec<_>>>()?;
    let normals = (0..normal_count).map(|_| r.f32s::<3>()).collect::<Result<Vec<_>>>()?;

    let mut out = Lod::default();
    let mut vertices = HashMap::new();
    let mut faces = Vec::new();
    for _ in 0..face_count {
        let corner_count = r.count()?;
        if !(3..=4).contains(&corner_count) {
            return Err(Error::new(format!("a face has {corner_count} corners")));
        }
        let mut corners = Vec::new();
        for corner in 0..4 {
            let (point, normal, uv) = (r.u32()?, r.u32()?, r.f32s::<2>()?);
            if corner >= corner_count {
                continue; // there is always room for four
            }
            let place = points.get(point as usize);
            let place = place.ok_or_else(|| Error::new("a face uses a point that does not exist"))?;
            let normal = normals.get(normal as usize);
            let normal = normal.ok_or_else(|| Error::new("a face uses a normal that does not exist"))?;
            // programs work normals out for each face, so that equal ones differ a little
            let normal = normal.map(|part| (part * 1000.0).round() as i32);
            let vertex = *vertices.entry((point, normal, uv.map(f32::to_bits))).or_insert_with(|| {
                out.positions.push(*place);
                out.uvs.push(uv);
                out.positions.len() as u32 - 1
            });
            corners.push(vertex);
        }
        corners.reverse();
        r.skip(4)?; // flags
        faces.push(Face { corners, texture: r.latin1()?, material: r.latin1()? });
    }

    if r.bytes(4)? != b"TAGG" {
        return Err(Error::new("the selections do not follow the faces"));
    }
    let mut selections = Vec::new();
    let mut is_proxy = vec![false; faces.len()];
    loop {
        r.skip(1)?; // always active
        let name = r.latin1()?;
        let size = r.count()?;
        let data = r.bytes(size)?;
        if name == END {
            break;
        }
        // the others hold what an editor or the game's physics want
        if name.starts_with('#') && name.ends_with('#') {
            continue;
        }
        if size != points.len() + faces.len() {
            return Err(Error::new(format!("selection {name} has the wrong size")));
        }
        let of_faces = data[points.len()..].iter().enumerate().filter(|(_, is_in)| **is_in != 0).map(|(face, _)| face);
        if name.to_lowercase().starts_with(PROXY) {
            of_faces.for_each(|face| is_proxy[face] = true);
        } else {
            selections.push(Selection { name, faces: of_faces.collect() });
        }
    }
    out.resolution = r.f32()?;

    // the numbers of those that stay
    let mut numbers = Vec::new();
    for (face, is_proxy) in faces.into_iter().zip(is_proxy) {
        numbers.push((!is_proxy).then_some(out.faces.len()));
        out.faces.extend((!is_proxy).then_some(face));
    }
    for selection in &mut selections {
        selection.faces = selection.faces.iter().filter_map(|&face| numbers[face]).collect();
    }
    selections.retain(|selection| !selection.faces.is_empty());
    out.selections = selections;
    Ok(out)
}

/// Writes models, for tests: there must be none of anybody else's in the repository.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    /// A flat, four-cornered face. `corners`: as seen from outside, clockwise, with their UVs. Files have them
    /// the other way round.
    pub struct Quad {
        pub corners: [([f32; 3], [f32; 2]); 4],
        pub texture: String,
        pub material: String,
        pub selections: Vec<String>,
    }

    /// The sides of a box whose bottom is on the ground, in the order left, right, front, rear, top. Each has a texture
    /// of its own or shares one, and shows all of it. Its left side is that of the model's left, at +x.
    pub fn sides_of_box([width, height, length]: [f32; 3], textures: [&str; 5]) -> Vec<Quad> {
        let (x, y, z) = (width / 2.0, height, length / 2.0);
        // from the top left, as seen from outside; the front is at -z
        let sides = [
            [[x, y, -z], [x, y, z], [x, 0.0, z], [x, 0.0, -z]],
            [[-x, y, z], [-x, y, -z], [-x, 0.0, -z], [-x, 0.0, z]],
            [[-x, y, -z], [x, y, -z], [x, 0.0, -z], [-x, 0.0, -z]],
            [[x, y, z], [-x, y, z], [-x, 0.0, z], [x, 0.0, z]],
            [[x, y, -z], [-x, y, -z], [-x, y, z], [x, y, z]],
        ];
        const UVS: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let quad = |(corners, texture): ([[f32; 3]; 4], &str)| Quad {
            corners: std::array::from_fn(|i| (corners[i], UVS[i])),
            texture: texture.into(),
            material: String::new(),
            selections: Vec::new(),
        };
        sides.into_iter().zip(textures).map(quad).collect()
    }

    /// A model with these LODs, each with its resolution.
    pub fn write(lods: &[(f32, Vec<Quad>)]) -> Vec<u8> {
        fn ints(out: &mut Vec<u8>, values: &[usize]) {
            values.iter().for_each(|value| out.extend((*value as u32).to_le_bytes()));
        }
        fn floats(out: &mut Vec<u8>, values: &[f32]) {
            values.iter().for_each(|value| out.extend(value.to_le_bytes()));
        }
        fn text(out: &mut Vec<u8>, text: &str) {
            out.extend(text.bytes().chain([0]));
        }
        let mut out = b"MLOD".to_vec();
        ints(&mut out, &[257, lods.len()]);
        for (resolution, quads) in lods {
            out.extend(b"P3DM");
            ints(&mut out, &[28, 256, quads.len() * 4, quads.len(), quads.len(), 0]);
            for (place, _) in quads.iter().flat_map(|quad| quad.corners) {
                floats(&mut out, &place);
                ints(&mut out, &[0]);
            }
            for quad in quads {
                let [a, b, c] = [3, 2, 1].map(|i| quad.corners[i].0);
                let [u, v]: [[f32; 3]; 2] = [b, c].map(|to| std::array::from_fn(|i| to[i] - a[i]));
                let cross = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
                let length = cross.iter().map(|part| part * part).sum::<f32>().sqrt();
                floats(&mut out, &cross.map(|part| part / length));
            }
            for (number, quad) in quads.iter().enumerate() {
                ints(&mut out, &[4]);
                for (corner, (_, uv)) in quad.corners.iter().enumerate().rev() {
                    ints(&mut out, &[number * 4 + corner, number]);
                    floats(&mut out, uv);
                }
                ints(&mut out, &[0]);
                text(&mut out, &quad.texture);
                text(&mut out, &quad.material);
            }
            out.extend(b"TAGG");
            let mut names: Vec<_> = quads.iter().flat_map(|quad| &quad.selections).collect();
            names.sort();
            names.dedup();
            for name in names {
                out.push(1);
                text(&mut out, name);
                ints(&mut out, &[quads.len() * 5]);
                let is_in = |quad: &Quad| u8::from(quad.selections.contains(name));
                out.extend(quads.iter().flat_map(|quad| [is_in(quad); 4]));
                out.extend(quads.iter().map(is_in));
            }
            out.push(1);
            text(&mut out, super::END);
            ints(&mut out, &[0]);
            floats(&mut out, &[*resolution]);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{sides_of_box, write};
    use super::*;

    fn sample() -> Vec<u8> {
        let mut sides = sides_of_box([2.0, 1.0, 4.0], ["my\\body_co.paa", "my\\body_co.paa", "", "", "my\\top_co.paa"]);
        sides[0].selections = vec!["camo1".into(), "door".into()];
        sides[1].selections = vec!["camo1".into()];
        sides[2].selections = vec!["proxy:\\a3\\data_f\\flag.001".into(), "door".into()];
        sides[4].material = "my\\top.rvmat".into();
        write(&[(1.0, sides), (1e13, Vec::new())])
    }

    #[test]
    fn reads_a_model() {
        let lods = parse(&sample()).unwrap();
        assert_eq!(lods.iter().map(|lod| lod.resolution).collect::<Vec<_>>(), [1.0, 1e13]);
        let lod = &lods[0];
        assert_eq!((lod.faces.len(), lod.positions.len(), lod.uvs.len()), (4, 20, 20), "the proxy is not a face");
        assert_eq!(
            (lod.faces[3].texture.as_str(), lod.faces[3].material.as_str()),
            ("my\\top_co.paa", "my\\top.rvmat")
        );
        let selections: Vec<_> = lod.selections.iter().map(|s| (s.name.as_str(), s.faces.as_slice())).collect();
        assert_eq!(selections, [("camo1", &[0, 1][..]), ("door", &[0])]);
        // clockwise from outside, as binarised models have it
        let first = lod.faces[0].corners[0] as usize;
        assert_eq!((lod.positions[first], lod.uvs[first]), ([1.0, 1.0, -2.0], [0.0, 0.0]));
    }

    #[test]
    fn faces_share_vertices_only_where_they_are_smooth() {
        let mut sides = sides_of_box([2.0, 1.0, 4.0], [""; 5]);
        sides.truncate(2);
        sides[1].corners = sides[0].corners;
        let data = write(&[(1.0, sides)]);
        // both quads have points of their own; let the second use those of the first
        let mut same = data.clone();
        let faces = data.windows(8).position(|w| w == [4, 0, 0, 0, 3, 0, 0, 0]).unwrap();
        let second = faces + 4 + 64 + 4 + 2;
        for corner in 0..4 {
            same[second + 4 + corner * 16] = 3 - corner as u8;
        }
        assert_eq!(parse(&data).unwrap()[0].positions.len(), 8);
        assert_eq!(parse(&same).unwrap()[0].positions.len(), 4);
    }

    #[test]
    fn damaged_and_other_files_are_errors() {
        let data = sample();
        let error = |data: &[u8]| parse(data).err().unwrap().to_string();
        assert!(error(b"ODOL").contains("MLOD"));
        for length in 0..data.len() {
            assert!(parse(&data[..length]).is_err(), "cut at {length}");
        }
        let mut other = data.clone();
        other[4] = 9;
        assert!(error(&other).contains("version"));
        let mut old = data.clone();
        old[12..16].copy_from_slice(b"SP3X");
        assert!(error(&old).contains("Flashpoint"));
        let mut huge = data.clone();
        huge[24..28].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(error(&huge).contains("ends early"));
        let mut nowhere = data;
        let faces = nowhere.windows(8).position(|w| w == [4, 0, 0, 0, 3, 0, 0, 0]).unwrap();
        nowhere[faces + 4] = 200;
        assert!(error(&nowhere).contains("point that does not exist"));
    }
}
