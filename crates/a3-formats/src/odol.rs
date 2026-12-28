//! Binarised Arma 3 models: ODOL v73 to v75.
//!
//! The layout follows the MIT-licensed Go port of BIS.P3D.ODOL in github.com/habitualdev/IntelPackage
//! (`armaformats/p3d/odol`), itself a port of T_D's C# BIS.P3D. No code is copied. See NOTICE.
//!
//! The format has no lengths or markers to resynchronise on, so a wrong guess anywhere shifts everything after it. Every
//! LOD is therefore read to its last array and must end exactly at the end address the file gives.

use std::ops::Range;

use crate::reader::Reader;
use crate::{Error, Result};

const VERSIONS: std::ops::RangeInclusive<i32> = 73..=75;
/// Bytes of a face in the game's memory; section ranges count in these.
const FACE_SIZE: u32 = 16;
const QUAD_EXTRA: u32 = 4;

pub struct Model<'a> {
    data: &'a [u8],
    pub version: i32,
    pub bones: Vec<Bone>,
    /// Where the origin of [`Lod::positions`] lies in the space the model was made in. Models that belong together, such
    /// as soldiers and backpacks, were made in the same space.
    pub centre: [f32; 3],
    pub animations: Vec<Animation>,
    /// What each LOD is for: below 1000 the lower the more detailed; the others serve another purpose.
    pub resolutions: Vec<f32>,
    lods: Vec<Range<usize>>,
}

pub struct Bone {
    pub name: String,
    /// Empty for a root bone.
    pub parent: String,
}

/// Moves, turns or hides a bone of the most detailed LOD as a value of the game changes, such as how far a door is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Animation {
    pub name: String,
    /// What the value comes from, by its name in the config or the engine.
    pub source: String,
    /// The values at which the animation begins and ends.
    pub min_value: f32,
    pub max_value: f32,
    /// Index into [`Model::bones`].
    pub bone: usize,
    pub effect: Effect,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Turns it around an axis, by radians from the beginning to the end.
    Turn { centre: [f32; 3], axis: [f32; 3], angles: [f32; 2] },
    /// Moves it along an axis, by multiples of the axis's length.
    Slide { axis: [f32; 3], offsets: [f32; 2] },
    /// Hides it from one share of the range on, and shows it again from another.
    Hide { hide_value: f32, unhide_value: f32 },
}

/// One level of detail.
pub struct Lod {
    pub proxies: Vec<String>,
    pub textures: Vec<String>,
    /// Vertex indices, three or four per face.
    pub faces: Vec<Vec<u32>>,
    pub sections: Vec<Section>,
    pub selections: Vec<Selection>,
    pub uvs: Vec<[f32; 2]>,
    pub positions: Vec<[f32; 3]>,
    /// Per vertex, the bone that holds at least half of its weight (index into [`Model::bones`]). Empty when the model
    /// is not skinned.
    pub main_bones: Vec<Option<usize>>,
}

/// A run of faces drawn with one texture and material.
pub struct Section {
    pub faces: Range<usize>,
    /// Index into [`Lod::textures`].
    pub texture: Option<usize>,
    /// Name of the `.rvmat`.
    pub material: String,
}

pub struct Selection {
    pub name: String,
    /// Indices into [`Lod::sections`].
    pub sections: Vec<usize>,
}

/// The version of an ODOL file from its first bytes (8 are enough), or `None` when it is not one this module reads.
pub fn supported_version(start: &[u8]) -> Option<i32> {
    let mut r = Reader::new(start.strip_prefix(b"ODOL")?, 0);
    r.i32().ok().filter(|version| VERSIONS.contains(version))
}

struct Odol<'a> {
    data: &'a [u8],
    r: Reader<'a>,
}

impl Animation {
    /// How far the animation is at a value: 0 at its beginning, 1 at its end, and beyond outside its range.
    pub fn share(&self, value: f32) -> f32 {
        let span = self.max_value - self.min_value;
        (value - self.min_value) / if span == 0.0 { 1.0 } else { span }
    }
}

impl<'a> Model<'a> {
    /// Reads the header; LODs are read one at a time with [`Model::read_lod`].
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if !data.starts_with(b"ODOL") {
            return Err(Error::new("not a binarised (ODOL) model"));
        }
        let mut r = Reader::new(data, 4);
        let version = r.i32()?;
        if !VERSIONS.contains(&version) {
            return Err(Error::new(format!("model version {version} is not supported, only 73 to 75")));
        }
        if version >= 75 && (r.u32()? != 0) | (r.u32()? != 0) {
            return Err(Error::new("the model is encrypted"));
        }
        r.skip(4)?; // app id
        r.latin1()?; // muzzle flash
        let lod_count = r.count()?;
        let resolutions = (0..lod_count).map(|_| r.f32()).collect::<Result<Vec<_>>>()?;
        let mut o = Odol { data, r };
        let (bones, centre) = o.model_info(lod_count)?;
        let animations = if o.r.bool()? { o.animations()? } else { Vec::new() };
        let starts = o.array(|o| o.r.u32(), lod_count)?;
        let ends = o.array(|o| o.r.u32(), lod_count)?;
        let lods = starts.into_iter().zip(ends).map(|(start, end)| start as usize..end as usize).collect();
        if let Some(bad) = animations.iter().find(|a| a.bone >= bones.len()) {
            return Err(Error::new(format!("animation {} moves a bone that does not exist", bad.name)));
        }
        Ok(Self { data, version, bones, centre, animations, resolutions, lods })
    }

    /// LOD 0 is the most detailed one.
    pub fn read_lod(&self, index: usize) -> Result<Lod> {
        let range = self.lods.get(index).ok_or_else(|| Error::new(format!("the model has no LOD {index}")))?;
        let mut o = Odol { data: self.data, r: Reader::new(self.data, range.start) };
        let lod = o.lod(self.bones.len()).map_err(|e| Error::new(format!("LOD {index}: {e}")))?;
        if o.r.pos() != range.end {
            let (got, want) = (o.r.pos(), range.end);
            return Err(Error::new(format!("LOD {index} was read up to offset {got}, but it ends at {want}")));
        }
        Ok(lod)
    }
}

impl Odol<'_> {
    fn array<T>(&mut self, mut read: impl FnMut(&mut Self) -> Result<T>, count: usize) -> Result<Vec<T>> {
        (0..count).map(|_| read(self)).collect()
    }

    fn counted<T>(&mut self, read: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let count = self.r.count()?;
        self.array(read, count)
    }

    /// A block that is stored plain or LZO-compressed, as its flag byte says. `len` is the unpacked length.
    fn block(&mut self, len: usize) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        if !self.r.bool()? {
            return self.r.bytes(len).map(<[u8]>::to_vec);
        }
        let at = self.r.pos();
        let (out, used) = lzo1x::decompress_with_len(self.r.rest(), len)
            .map_err(|e| Error::new(format!("LZO block at offset {at}: {e}")))?;
        if out.len() != len {
            return Err(Error::new(format!("LZO block at offset {at} holds {} bytes, expected {len}", out.len())));
        }
        self.r.skip(used)?;
        Ok(out)
    }

    /// A counted array of fixed-size elements.
    fn packed<const N: usize>(&mut self) -> Result<Vec<[u8; N]>> {
        let count = self.r.count()?;
        self.packed_n(count)
    }

    fn packed_n<const N: usize>(&mut self, count: usize) -> Result<Vec<[u8; N]>> {
        let bytes = self.block(count.saturating_mul(N))?;
        Ok(bytes.as_chunks::<N>().0.to_vec())
    }

    /// A counted array that may be stored as one value for all elements.
    fn condensed<const N: usize>(&mut self) -> Result<Vec<[u8; N]>> {
        let count = self.r.count()?;
        self.condensed_n(count)
    }

    fn condensed_n<const N: usize>(&mut self, count: usize) -> Result<Vec<[u8; N]>> {
        if self.r.bool()? {
            // nothing after the count vouches for it; every vertex is in a face, which takes at least 4 bytes
            if count > self.data.len() {
                return Err(Error::new(format!("{count} equal elements are more than the file can be about")));
            }
            let value = self.r.bytes(N)?.try_into().expect("bytes(N) returns N bytes");
            return Ok(vec![value; count]);
        }
        self.packed_n(count)
    }

    fn indices(&mut self) -> Result<Vec<usize>> {
        Ok(self.packed::<4>()?.into_iter().map(|b| u32::from_le_bytes(b) as usize).collect())
    }

    /// Model-wide values; only the skeleton's bones and the bounding centre are kept.
    fn model_info(&mut self, lod_count: usize) -> Result<(Vec<Bone>, [f32; 3])> {
        let r = &mut self.r;
        r.skip(24)?; // special, bounding and geometry sphere, remarks, and / or hints
        r.skip(48)?; // aiming centre, colours, view density, bounding box
        r.skip(4 + 4)?; // LOD density coefficient, draw importance
        r.skip(24)?; // visual bounding box
        let centre = r.f32s()?; // bounding centre
        r.skip(24 + 36)?; // geometry centre, centre of mass, inverse inertia
        r.skip(4 + 1)?; // auto centre, lock, occlusion flags, AI cover
        r.skip(16 + 8 + 1 + 5 + 4)?; // thermal profile, forced not alpha, sb source, prefer shadow volume, shadow offset
        r.skip(1)?; // animated
        let mut bones = Vec::new();
        if !r.latin1()?.is_empty() {
            r.skip(1)?; // inherited
            bones = self.counted(|o| Ok(Bone { name: o.r.latin1()?, parent: o.r.latin1()? }))?;
            self.r.latin1()?; // pivots model
        }
        self.r.skip(1)?; // map type
        self.packed::<4>()?; // masses
        let r = &mut self.r;
        r.skip(16)?; // mass, inverse mass, armour, inverse armour
        r.skip(4 + 1 + 1)?; // explosion shielding, geometry and fire geometry simple
        r.skip(12 + 4 + 1)?; // special LOD indices, minimum shadow, can blend
        r.latin1()?; // class type
        r.latin1()?; // destruct type
        r.skip(1 + 4)?; // property frequent, always 0
        r.skip(lod_count.saturating_mul(12))?;
        Ok((bones, centre))
    }

    /// Those that do something in LOD 0.
    fn animations(&mut self) -> Result<Vec<Animation>> {
        const TURNS: Range<u32> = 0..4; // around any axis, x, y or z; the axis is stored for all of them
        const SLIDES: Range<u32> = 4..8;
        const DIRECT: u32 = 8;
        const HIDE: u32 = 9;
        let mut animations = self.counted(|o| {
            let r = &mut o.r;
            let kind = r.u32()?;
            let (name, source) = (r.latin1()?, r.latin1()?);
            let [_min_phase, _max_phase, min_value, max_value] = r.f32s()?;
            r.skip(8 + 4)?; // animation period, initial phase, source address
            let (centre, axis) = ([0.0; 3], [0.0; 3]); // of the first two, they follow later
            let effect = match kind {
                _ if TURNS.contains(&kind) => Effect::Turn { centre, axis, angles: r.f32s()? },
                _ if SLIDES.contains(&kind) => Effect::Slide { axis, offsets: r.f32s()? },
                DIRECT => {
                    r.skip(32)?; // both at once; none of the game's vehicles has one
                    return Ok((None, None));
                }
                HIDE => {
                    let [hide_value, unhide_value] = r.f32s()?;
                    Effect::Hide { hide_value, unhide_value }
                }
                _ => return Err(Error::new(format!("unknown animation type {kind}"))),
            };
            Ok((None, Some(Animation { name, source, min_value, max_value, bone: 0, effect })))
        })?;
        let lod_count = self.r.count()?;
        for _ in 0..lod_count {
            // per bone: the animations that move it
            self.counted(|o| {
                let n = o.r.count()?;
                o.r.skip(n.saturating_mul(4))
            })?;
        }
        for lod in 0..lod_count {
            for (lod0_bone, animation) in &mut animations {
                let bone = self.r.i32()?;
                if lod == 0 {
                    *lod0_bone = usize::try_from(bone).ok();
                }
                let Some(Animation { effect: effect @ (Effect::Turn { .. } | Effect::Slide { .. }), .. }) = animation
                else {
                    continue;
                };
                if bone == -1 {
                    continue;
                }
                let (place, direction) = (self.r.f32s()?, self.r.f32s()?);
                match effect {
                    Effect::Turn { centre, axis, .. } if lod == 0 => (*centre, *axis) = (place, direction),
                    Effect::Slide { axis, .. } if lod == 0 => *axis = direction,
                    _ => {}
                }
            }
        }
        Ok(animations.into_iter().filter_map(|(bone, found)| Some(Animation { bone: bone?, ..found? })).collect())
    }

    fn lod(&mut self, bone_count: usize) -> Result<Lod> {
        let proxies = self.counted(|o| {
            let name = o.r.latin1()?;
            o.r.skip(48 + 12 + 4)?; // transform, sequence, selection, bone and section
            Ok(name)
        })?;
        let lod_bones = self.counted(|o| o.r.i32())?; // the LOD's bones as skeleton bones
        self.counted(|o| {
            let n = o.r.count()?;
            o.r.skip(n.saturating_mul(4))
        })?;
        self.r.skip(4)?; // vertex count
        self.r.skip(4 + 4 + 4 + 36 + 4)?; // face area, hints, bounding box, centre and radius
        let textures = self.counted(|o| o.r.latin1())?;
        let materials = self.counted(Self::material)?;
        self.packed::<4>()?; // point to vertex
        self.packed::<4>()?; // vertex to point

        let face_count = self.r.count()?;
        self.r.skip(4 + 2)?; // allocation size, always 0
        let mut offset = 0;
        let mut offsets = Vec::new();
        let faces = self.array(
            |o| {
                let corners = o.r.u8()?;
                if !(3..=4).contains(&corners) {
                    return Err(Error::new(format!("a face has {corners} corners")));
                }
                offsets.push(offset);
                offset += FACE_SIZE + if corners == 4 { QUAD_EXTRA } else { 0 };
                o.array(|o| o.r.u32(), corners.into())
            },
            face_count,
        )?;

        let sections = self.counted(|o| {
            let (from, to) = (o.r.u32()?, o.r.u32()?);
            o.r.skip(12)?; // bone range, common point flags
            let texture = usize::try_from(o.r.i16()?).ok();
            o.r.skip(4)?; // special
            let material = o.r.i32()?;
            let material = match usize::try_from(material) {
                Ok(index) => materials.get(index).cloned().ok_or_else(|| Error::new(format!("no material {index}")))?,
                Err(_) => o.r.latin1()?,
            };
            if texture.is_some_and(|index| index >= textures.len()) {
                return Err(Error::new("a section uses a texture that does not exist"));
            }
            o.counted(|o| o.r.f32())?; // area over texture
            if o.r.i32()? >= 1 {
                o.r.skip(44)?;
            }
            let index = |offset| offsets.partition_point(|&o| o < offset);
            Ok(Section { faces: index(from)..index(to).max(index(from)), texture, material })
        })?;

        let selections = self.counted(|o| {
            let name = o.r.latin1()?;
            o.packed::<4>()?; // faces; Binarize leaves these empty
            o.r.skip(4 + 1)?; // always 0, is sectional
            let sections_of = o.indices()?;
            if sections_of.iter().any(|&index| index >= sections.len()) {
                return Err(Error::new(format!("selection {name} uses a section that does not exist")));
            }
            o.packed::<4>()?; // vertices
            o.packed::<1>()?; // vertex weights
            Ok(Selection { name, sections: sections_of })
        })?;

        self.counted(|o| Ok((o.r.latin1()?, o.r.latin1()?)))?; // named properties
        self.counted(|o| {
            o.r.skip(4)?; // keyframe time
            let n = o.r.count()?;
            o.r.skip(n.saturating_mul(12))
        })?;
        self.r.skip(12 + 1 + 4)?; // colours, special, simple bone references, size of the rest
        self.condensed::<4>()?; // clip flags

        let uvs = self.uv_set()?;
        for _ in 1..self.r.count()? {
            self.uv_set()?;
        }
        let positions = self.packed::<12>()?.iter().map(vec3).collect::<Vec<_>>();
        self.condensed::<4>()?; // normals
        self.packed::<8>()?; // tangents
        let main_bones =
            self.packed::<12>()?.iter().map(|refs| main_bone(refs, &lod_bones, bone_count)).collect::<Vec<_>>();
        self.packed::<32>()?; // bone references of the neighbours
        self.r.skip(4 + 1)?;

        if uvs.len() != positions.len() || !(main_bones.is_empty() || main_bones.len() == positions.len()) {
            let (p, u, b) = (positions.len(), uvs.len(), main_bones.len());
            return Err(Error::new(format!("{p} vertices, but {u} UVs and {b} bone references")));
        }
        if faces.iter().flatten().any(|&v| v as usize >= positions.len()) {
            return Err(Error::new("a face uses a vertex that does not exist"));
        }
        Ok(Lod { proxies, textures, faces, sections, selections, uvs, positions, main_bones })
    }

    /// Returns the material's name.
    fn material(&mut self) -> Result<String> {
        let name = self.r.latin1()?;
        let version = self.r.u32()?;
        self.r.skip(16 * 6 + 4 + 16)?; // colours, specular power, shader ids, main light, fog mode
        if version == 3 {
            self.r.skip(1)?;
        }
        if version >= 6 {
            self.r.latin1()?; // surface file
        }
        if version >= 4 {
            self.r.skip(8)?; // render flag count, render flags
        }
        let stages = if version > 6 { self.r.count()? } else { 0 };
        let transforms = if version > 8 { self.r.count()? } else { stages };
        let stage = |o: &mut Self| {
            if version >= 5 {
                o.r.skip(4)?; // filter
            }
            o.r.latin1()?; // texture
            if version >= 8 {
                o.r.skip(4)?; // stage id
            }
            if version >= 11 {
                o.r.skip(1)?; // use world environment map
            }
            Ok(())
        };
        const TRANSFORM: usize = 52;
        if version < 8 {
            for _ in 0..stages {
                self.r.skip(TRANSFORM)?;
                stage(self)?;
            }
        } else {
            self.array(stage, stages)?;
            self.r.skip(transforms.saturating_mul(TRANSFORM))?;
        }
        if version >= 10 {
            stage(self)?; // thermal image
        }
        Ok(name)
    }

    fn uv_set(&mut self) -> Result<Vec<[f32; 2]>> {
        const STEP: f32 = 1.0 / 65536.0;
        let [min_u, min_v, max_u, max_v] = self.r.f32s()?;
        let count = self.r.count()?;
        let scale = |bytes: [u8; 2], min: f32, max: f32| {
            (f32::from(i16::from_le_bytes(bytes)) + 32767.0) * STEP * (max - min) + min
        };
        let packed = self.condensed_n::<4>(count)?;
        Ok(packed.iter().map(|&[a, b, c, d]| [scale([a, b], min_u, max_u), scale([c, d], min_v, max_v)]).collect())
    }
}

fn vec3(bytes: &[u8; 12]) -> [f32; 3] {
    std::array::from_fn(|i| f32::from_le_bytes(bytes[i * 4..][..4].try_into().expect("4 bytes")))
}

/// `refs`: a count, then up to four pairs of LOD bone index and weight (255 = all of it).
fn main_bone(refs: &[u8; 12], lod_bones: &[i32], bone_count: usize) -> Option<usize> {
    let count = u32::from_le_bytes([refs[0], refs[1], refs[2], refs[3]]).min(4) as usize;
    let pairs = refs[4..].as_chunks::<2>().0;
    let [bone, _] = pairs[..count].iter().find(|[_, weight]| *weight >= 128)?;
    let bone = *lod_bones.get(usize::from(*bone))?;
    usize::try_from(bone).ok().filter(|&bone| bone < bone_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Writer(Vec<u8>);

    impl Writer {
        fn zeros(&mut self, n: usize) -> &mut Self {
            self.0.resize(self.0.len() + n, 0);
            self
        }
        fn ints(&mut self, values: &[i32]) -> &mut Self {
            values.iter().for_each(|v| self.0.extend(v.to_le_bytes()));
            self
        }
        fn floats(&mut self, values: &[f32]) -> &mut Self {
            values.iter().for_each(|v| self.0.extend(v.to_le_bytes()));
            self
        }
        fn raw(&mut self, bytes: &[u8]) -> &mut Self {
            self.0.extend(bytes);
            self
        }
        fn text(&mut self, text: &str) -> &mut Self {
            self.raw(text.as_bytes()).raw(&[0])
        }
        /// A counted, uncompressed array.
        fn plain(&mut self, count: i32, bytes: &[u8]) -> &mut Self {
            self.ints(&[count]);
            if count > 0 {
                self.raw(&[0]).raw(bytes);
            }
            self
        }
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// A square (one quad) and a triangle in two sections; the triangle is skinned to a bone that an animation hides.
    fn sample() -> Vec<u8> {
        let mut w = Writer::default();
        w.raw(b"ODOL").ints(&[73, 0]).text("").ints(&[1]).floats(&[1.0]);
        w.zeros(24 + 48 + 8 + 24).floats(&[0.0, 1.5, -0.25]).zeros(60 + 5 + 34 + 1).text("skeleton").zeros(1);
        w.ints(&[2]).text("body").text("").text("Door").text("body").text("");
        w.zeros(1).ints(&[0]).zeros(16 + 6 + 17).text("").text("").zeros(5 + 12);
        // bone 1 is hidden by one animation and turned by another
        w.raw(&[1])
            .ints(&[2, 9])
            .text("hide_door")
            .text("doors")
            .floats(&[0.0, 1.0, 0.0, 1.0])
            .zeros(12)
            .floats(&[0.5, -1.0]);
        w.ints(&[0]).text("open_door").text("doors").floats(&[0.0, 1.0, 0.0, 1.0]).zeros(12).floats(&[0.0, 1.5]);
        w.ints(&[1, 0]).ints(&[1]).ints(&[1]).floats(&[1.0, 2.0, 3.0]).floats(&[0.0, 1.0, 0.0]);
        let start = w.0.len() as i32 + 8;
        let end_at = w.0.len() + 4;
        w.ints(&[start, 0]);

        w.ints(&[0]).ints(&[1, 1]).ints(&[0]).ints(&[5]).zeros(52); // no proxies; LOD bone 0 = skeleton bone 1
        w.ints(&[1]).text("a3\\thing\\body_co.paa");
        w.ints(&[1])
            .text("a3\\thing\\body.rvmat")
            .ints(&[11])
            .zeros(116)
            .text("")
            .zeros(8)
            .ints(&[0, 0])
            .zeros(4)
            .text("")
            .zeros(5);
        w.ints(&[0, 0]);
        w.ints(&[2]).zeros(6).raw(&[4]).ints(&[0, 1, 2, 3]).raw(&[3]).ints(&[2, 3, 4]);
        w.ints(&[2]);
        for (from, to, texture, material) in [(0, 20, 0i16, 0), (20, 36, -1, -1)] {
            w.ints(&[from, to]).zeros(12).raw(&texture.to_le_bytes()).zeros(4).ints(&[material]);
            if material == -1 {
                w.text("#default");
            }
            w.ints(&[0, 0]);
        }
        w.ints(&[1]).text("Camo").ints(&[0]).zeros(5).plain(1, &0i32.to_le_bytes()).ints(&[0, 0]);
        w.ints(&[0, 0]).zeros(17).ints(&[5]).raw(&[1]).zeros(4);
        let uvs: Vec<u8> = [[-32767i16, -32767], [1, 1], [1, 1], [1, 1], [1, 1]]
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        w.floats(&[0.0, 0.0, 2.0, 1.0]).ints(&[5]).raw(&[0, 0]).raw(&uvs).ints(&[1]);
        let positions = floats(&[0., 0., 0., 1., 0., 0., 1., 1., 0., 0., 1., 0., 0., 2., 0.]);
        let packed = lzo1x::compress(&positions);
        w.ints(&[5]).raw(&[1]).raw(&packed);
        w.ints(&[5]).raw(&[1]).zeros(4).ints(&[0]);
        let mut refs = vec![0; 60];
        refs[48..54].copy_from_slice(&[1, 0, 0, 0, 0, 255]);
        w.plain(5, &refs).ints(&[0]).zeros(5);
        let end = w.0.len() as i32;
        w.0[end_at..end_at + 4].copy_from_slice(&end.to_le_bytes());
        w.0
    }

    #[test]
    fn reads_a_model() {
        let data = sample();
        assert_eq!(supported_version(&data[..8]), Some(73));
        let model = Model::parse(&data).unwrap();
        assert_eq!((model.bones[1].parent.as_str(), model.centre), ("body", [0.0, 1.5, -0.25]));
        assert_eq!(model.resolutions, [1.0]);
        assert_eq!(model.animations.iter().map(|animation| animation.bone).collect::<Vec<_>>(), [1, 1]);
        assert_eq!(model.animations[0].effect, Effect::Hide { hide_value: 0.5, unhide_value: -1.0 });
        let (centre, axis) = ([1.0, 2.0, 3.0], [0.0, 1.0, 0.0]);
        assert_eq!(model.animations[1].effect, Effect::Turn { centre, axis, angles: [0.0, 1.5] });

        let lod = model.read_lod(0).unwrap();
        assert_eq!(lod.faces, [vec![0, 1, 2, 3], vec![2, 3, 4]]);
        assert_eq!((lod.sections[0].faces.clone(), lod.sections[0].texture), (0..1, Some(0)));
        assert_eq!(lod.sections[0].material, "a3\\thing\\body.rvmat");
        assert_eq!((lod.sections[1].faces.clone(), lod.sections[1].texture), (1..2, None));
        assert_eq!(lod.sections[1].material, "#default");
        assert_eq!((lod.selections[0].name.as_str(), lod.selections[0].sections.as_slice()), ("Camo", &[0][..]));
        assert_eq!(lod.uvs[..2], [[0.0, 0.0], [1.0, 0.5]]);
        assert_eq!(lod.positions[4], [0.0, 2.0, 0.0]);
        assert_eq!(lod.main_bones, [None, None, None, None, Some(1)]);
    }

    #[test]
    fn a_lod_that_does_not_end_where_the_file_says_is_an_error() {
        let mut data = sample();
        let model = Model::parse(&data).unwrap();
        let (start, end) = (model.lods[0].start, model.lods[0].end);
        data[start - 4..start].copy_from_slice(&(end as u32 + 1).to_le_bytes());
        data.push(0);
        let error = Model::parse(&data).unwrap().read_lod(0).err().unwrap();
        assert!(error.to_string().contains("ends at"), "{error}");
    }

    #[test]
    fn a_huge_count_of_equal_elements_is_an_error() {
        let mut data = sample();
        // the clip flags: five equal elements, right before the UV limits
        let flags = [&5i32.to_le_bytes()[..], &[1, 0, 0, 0, 0], &floats(&[0.0, 0.0, 2.0, 1.0])].concat();
        let at = data.windows(flags.len()).position(|w| w == flags).unwrap();
        data[at..at + 4].copy_from_slice(&i32::MAX.to_le_bytes());
        let error = Model::parse(&data).unwrap().read_lod(0).err().unwrap();
        assert!(error.to_string().contains("equal elements"), "{error}");
    }

    #[test]
    fn other_files_and_versions_are_errors() {
        assert!(Model::parse(b"MLOD").is_err());
        let mut data = sample();
        data[4] = 72;
        assert!(Model::parse(&data).err().unwrap().to_string().contains("version 72"));
        assert_eq!(supported_version(&data[..8]), None);
        data[4] = 73;
        data.truncate(data.len() / 2);
        assert!(Model::parse(&data).and_then(|m| m.read_lod(0).map(|_| ())).is_err());
    }
}
