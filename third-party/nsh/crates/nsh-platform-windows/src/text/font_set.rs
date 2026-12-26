//! How the faces of a registered font file are listed, for `fontFamily` and
//! `fontWeight` to find them.
//!
//! DirectWrite's own listing of a file (`AddFontFile`) serves neither:
//!
//! - It names families by its weight-stretch-style model, whatever the file
//!   says: Inter's variable font becomes "Inter Variable Text" for its
//!   optical size, and Archivo Black becomes "Archivo". The name in the file,
//!   which apps set, then finds nothing.
//! - It takes the weights of a variable font from its `STAT` table. Without
//!   one there is a single weight, and bold is a widened regular.
//!
//! So NSH lists the faces itself, each with its family and weight spelled out.

use skrifa::raw::FileRef;
use windows::{
    Win32::{
        Foundation::E_INVALIDARG,
        Graphics::DirectWrite::{
            DWRITE_FONT_AXIS_RANGE, DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC, DWRITE_FONT_PROPERTY,
            DWRITE_FONT_PROPERTY_ID, DWRITE_FONT_PROPERTY_ID_STRETCH,
            DWRITE_FONT_PROPERTY_ID_STYLE, DWRITE_FONT_PROPERTY_ID_TYPOGRAPHIC_FAMILY_NAME,
            DWRITE_FONT_PROPERTY_ID_WEIGHT,
            DWRITE_FONT_PROPERTY_ID_WEIGHT_STRETCH_STYLE_FAMILY_NAME, DWRITE_FONT_SIMULATIONS_NONE,
            IDWriteFactory6, IDWriteFontFace3, IDWriteFontResource, IDWriteFontSet,
            IDWriteFontSet1, IDWriteFontSetBuilder1, IDWriteFontSetBuilder2,
        },
    },
    core::{Error, Result, w},
};

use super::*;

const WGHT: DWRITE_FONT_AXIS_TAG = DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(*b"wght"));
const WDTH: DWRITE_FONT_AXIS_TAG = DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(*b"wdth"));
const ITAL: DWRITE_FONT_AXIS_TAG = DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(*b"ital"));

/// The faces of registered fonts. Of two faces that match a style alike,
/// DirectWrite takes the first.
#[derive(Clone)]
pub(super) struct Faces {
    /// Those of the families they are in.
    exact: IDWriteFontSet,
    /// Those DirectWrite has in another family than the file names: a static
    /// "Minion Pro" for display sizes is "Minion Pro Display" to it, and must
    /// not take the place of the regular "Minion Pro".
    renamed: IDWriteFontSet,
}

/// A font of a file: what its faces have in common.
struct Font<'a> {
    file: &'a IDWriteFontFile,
    index: u32,
    /// How far each axis goes. A face takes `fontVariationSettings` within
    /// these only.
    ranges: Vec<DWRITE_FONT_AXIS_RANGE>,
}

/// One face of a [`Font`], and the font properties it is matched by.
struct Face {
    axes: Vec<DWRITE_FONT_AXIS_VALUE>,
    weight: HSTRING,
    stretch: HSTRING,
    style: HSTRING,
}

/// The faces of `file`, whose bytes are `data`, then those of `older`: under
/// the family names in the file, and under the ones DirectWrite derives,
/// which apps written for Windows may use.
pub(super) fn add_faces(
    factory: &IDWriteFactory6,
    file: &IDWriteFontFile,
    data: &[u8],
    older: Option<&Faces>,
) -> Result<Faces> {
    // SAFETY: COM calls on a live object.
    let (exact, renamed) = unsafe {
        (
            factory.CreateFontSetBuilder()?,
            factory.CreateFontSetBuilder()?,
        )
    };
    // SAFETY: COM calls on live objects.
    let (listed, count) = unsafe {
        let listed: IDWriteFontSetBuilder1 = factory.CreateFontSetBuilder()?.cast()?;
        listed.AddFontFile(file)?;
        let listed: IDWriteFontSet1 = listed.CreateFontSet()?.cast()?;
        let count = listed.GetFontCount();
        (listed, count)
    };
    let fonts = FileRef::new(data).map_err(|e| Error::new(E_INVALIDARG, e.to_string()))?;
    for (index, names) in fonts.fonts().enumerate() {
        let index = index as u32;
        let mut own: Vec<HSTRING> = Vec::new();
        for name in names.iter().flat_map(font_family_names) {
            if !has_name(&own, &name) {
                own.push(name.into());
            }
        }
        // SAFETY: a COM call on live objects.
        let resource = unsafe { factory.CreateFontResource(file, index)? };
        // SAFETY: COM calls on a live object, with a buffer of the size asked for.
        let ranges = unsafe {
            let mut ranges =
                vec![DWRITE_FONT_AXIS_RANGE::default(); resource.GetFontAxisCount() as usize];
            resource.GetFontAxisRanges(&mut ranges)?;
            ranges
        };
        let font = Font {
            file,
            index,
            ranges,
        };
        let variable = variable_faces(&resource, &font.ranges)?;
        for face in &variable {
            for name in &own {
                add_face(&exact, &font, face, name)?;
            }
        }
        for at in 0..count {
            // SAFETY: COM calls on a live set, with an index inside it and a
            // buffer of the size asked for.
            let (axes, face_index) = unsafe {
                let face = listed.GetFontFaceReference(at)?;
                let count = face.GetFontAxisValueCount() as usize;
                let mut axes = vec![DWRITE_FONT_AXIS_VALUE::default(); count];
                face.GetFontAxisValues(&mut axes)?;
                (axes, face.GetFontFaceIndex())
            };
            if face_index != index {
                continue;
            }
            let face = Face {
                axes,
                weight: property(&listed, at, DWRITE_FONT_PROPERTY_ID_WEIGHT)?,
                stretch: property(&listed, at, DWRITE_FONT_PROPERTY_ID_STRETCH)?,
                style: property(&listed, at, DWRITE_FONT_PROPERTY_ID_STYLE)?,
            };
            let family = DWRITE_FONT_PROPERTY_ID_WEIGHT_STRETCH_STYLE_FAMILY_NAME;
            let derived = property(&listed, at, family)?;
            if variable.is_empty() {
                for name in &own {
                    let same = has_name(std::slice::from_ref(name), &derived.to_string_lossy());
                    add_face(if same { &exact } else { &renamed }, &font, &face, name)?;
                }
            }
            if !derived.is_empty() && !has_name(&own, &derived.to_string_lossy()) {
                add_face(&exact, &font, &face, &derived)?;
            }
        }
    }
    // SAFETY: COM calls on live objects.
    unsafe {
        if let Some(older) = older {
            exact.AddFontSet(&older.exact)?;
            renamed.AddFontSet(&older.renamed)?;
        }
        Ok(Faces {
            exact: exact.CreateFontSet()?,
            renamed: renamed.CreateFontSet()?,
        })
    }
}

/// The families of `faces`.
pub(super) fn collection(
    factory: &IDWriteFactory6,
    faces: &Faces,
) -> Result<IDWriteFontCollection2> {
    // SAFETY: COM calls on live objects.
    unsafe {
        let all = factory.CreateFontSetBuilder()?;
        all.AddFontSet(&faces.exact)?;
        all.AddFontSet(&faces.renamed)?;
        // The other model would rename the families once more.
        factory.CreateFontCollectionFromFontSet(
            &all.CreateFontSet()?,
            DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC,
        )
    }
}

/// Family names are matched whatever their case, as DirectWrite does.
fn has_name(names: &[HSTRING], name: &str) -> bool {
    let name = name.to_lowercase();
    names
        .iter()
        .any(|n| n.to_string_lossy().to_lowercase() == name)
}

/// The faces of a variable font: one for each hundred of its weight axis and
/// one for its default weight, upright and, with an italic axis, italic. The
/// width is the normal one if the font has it, the other axes are at their
/// defaults. None if the font has no axes.
fn variable_faces(
    resource: &IDWriteFontResource,
    ranges: &[DWRITE_FONT_AXIS_RANGE],
) -> Result<Vec<Face>> {
    let mut axes = vec![DWRITE_FONT_AXIS_VALUE::default(); ranges.len()];
    // SAFETY: COM calls on a live object, with a buffer of an entry per axis.
    unsafe {
        if !resource.HasVariations().as_bool() {
            return Ok(Vec::new());
        }
        resource.GetDefaultFontAxisValues(&mut axes)?;
    }
    let reaches = |tag, value| {
        ranges
            .iter()
            .any(|r| r.axisTag == tag && (r.minValue..=r.maxValue).contains(&value))
    };
    let set = |axes: &mut [DWRITE_FONT_AXIS_VALUE], tag, value| {
        for axis in axes.iter_mut().filter(|a| a.axisTag == tag) {
            axis.value = value;
        }
    };
    if reaches(WDTH, 100.0) {
        set(&mut axes, WDTH, 100.0);
    }
    // The upright design, and the italic one with its style: the file says the
    // style of its default face only.
    let mut designs = vec![(axes, None)];
    if reaches(ITAL, 0.0) && reaches(ITAL, 1.0) {
        set(&mut designs[0].0, ITAL, 0.0);
        let mut italic = designs[0].0.clone();
        set(&mut italic, ITAL, 1.0);
        designs.push((italic, Some(DWRITE_FONT_STYLE_ITALIC)));
    }
    let mut faces = Vec::new();
    for (axes, style) in designs {
        // SAFETY: COM calls on live objects.
        let (weight, stretch, own) = unsafe {
            let face: IDWriteFontFace3 = resource
                .CreateFontFace(DWRITE_FONT_SIMULATIONS_NONE, &axes)?
                .cast()?;
            (face.GetWeight(), face.GetStretch(), face.GetStyle())
        };
        let mut add = |axes, weight: String| {
            faces.push(Face {
                axes,
                weight: weight.into(),
                stretch: stretch.0.to_string().into(),
                style: style.unwrap_or(own).0.to_string().into(),
            });
        };
        let default = axes.iter().find(|a| a.axisTag == WGHT).map(|a| a.value);
        let Some(default) = default.filter(|_| {
            ranges
                .iter()
                .any(|r| r.axisTag == WGHT && r.minValue < r.maxValue)
        }) else {
            add(axes, weight.0.to_string());
            continue;
        };
        let mut weights: Vec<f32> = (1..=9).map(|w| w as f32 * 100.0).collect();
        weights.retain(|&w| reaches(WGHT, w));
        if !weights.contains(&default) {
            weights.push(default);
        }
        for weight in weights {
            let mut axes = axes.clone();
            set(&mut axes, WGHT, weight);
            add(axes, weight.round().to_string());
        }
    }
    Ok(faces)
}

/// Lists `face` of `font` in the family `name`.
fn add_face(
    builder: &IDWriteFontSetBuilder2,
    font: &Font<'_>,
    face: &Face,
    name: &HSTRING,
) -> Result<()> {
    let family = DWRITE_FONT_PROPERTY_ID_TYPOGRAPHIC_FAMILY_NAME;
    let properties = [
        (family, name, w!("en-us")),
        (DWRITE_FONT_PROPERTY_ID_WEIGHT, &face.weight, w!("")),
        (DWRITE_FONT_PROPERTY_ID_STRETCH, &face.stretch, w!("")),
        (DWRITE_FONT_PROPERTY_ID_STYLE, &face.style, w!("")),
    ]
    .map(|(id, value, locale)| DWRITE_FONT_PROPERTY {
        propertyId: id,
        propertyValue: PCWSTR(value.as_ptr()),
        localeName: locale,
    });
    // SAFETY: a COM call on live objects; the strings outlive it.
    unsafe {
        builder.AddFont(
            font.file,
            font.index,
            DWRITE_FONT_SIMULATIONS_NONE,
            &face.axes,
            &font.ranges,
            &properties,
        )
    }
}

/// The property `id` of font `at` of `set`, empty if it has none.
fn property(set: &IDWriteFontSet1, at: u32, id: DWRITE_FONT_PROPERTY_ID) -> Result<HSTRING> {
    let (mut exists, mut values) = (BOOL(0), None);
    // SAFETY: a COM call on a live set with local out values.
    unsafe { set.GetPropertyValues3(at, id, &mut exists, &mut values)? };
    let value = values.as_ref().and_then(localized_name);
    Ok(value.unwrap_or_default().into())
}
