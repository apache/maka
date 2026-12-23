//! `asset!` and `assets!`: the files a crate ships in its `assets/`
//! directory, read at compile time (an image's natural size, a font's
//! family), as TS's imports of image and font files do.
//!
//! A crate's files are published under `asset:/@<package>/<path>` (`path`
//! relative to `<crate>/assets`), apart from the app's own files: `nsh run`
//! serves them and `nsh package` copies them into the app from the paths the
//! app's registry lists (`Registry::assets`).

use std::path::{Component, Path, PathBuf};

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::LitStr;

/// File types whose natural size an image asset carries (as the bundler's
/// image imports).
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "heic"];

/// SVG images: their natural size is their root's `width` and `height`
/// (else their `viewBox`'s), in points, at any density.
const SVG_EXTENSIONS: &[&str] = &["svg"];

/// File types registered as fonts.
const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "woff", "woff2"];

/// What a file is, by its extension.
enum Kind {
    Image,
    Svg,
    Font,
    File,
}

fn kind(path: &Path) -> Kind {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        Kind::Image
    } else if SVG_EXTENSIONS.contains(&ext.as_str()) {
        Kind::Svg
    } else if FONT_EXTENSIONS.contains(&ext.as_str()) {
        Kind::Font
    } else {
        Kind::File
    }
}

/// The calling crate's `assets/` directory and package name.
fn crate_assets(span: Span) -> syn::Result<(PathBuf, String)> {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .ok_or_else(|| syn::Error::new(span, "assets are read in crates built by Cargo"))?;
    let package = std::env::var("CARGO_PKG_NAME")
        .map_err(|_| syn::Error::new(span, "assets are read in crates built by Cargo"))?;
    // A crate `nsh` builds from a manifest it wrote for another version of
    // nsh (`nsh-cli` `rust_app.rs`) keeps its files where they are.
    let dir = PathBuf::from(dir);
    let dir = std::fs::read_to_string(dir.join("nsh-source-dir"))
        .map(PathBuf::from)
        .unwrap_or(dir);
    Ok((dir.join("assets"), package))
}

/// The density number in an `@<n>x` suffix, as `nsh_core` reads it:
/// ASCII digits with at most one decimal point (digits on both sides of
/// it), a positive finite `f32` whose division of the largest bitmap
/// dimension stays finite. Signs, exponents, hexadecimal numbers,
/// whitespace and the floating-point names are no density.
fn parse_density(text: &str) -> Option<f32> {
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    let decimal = !whole.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()));
    if !decimal {
        return None;
    }
    text.parse::<f32>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0 && (u32::MAX as f32 / *n).is_finite())
}

/// `logo@2x.png` -> 2.0: the pixel density encoded in the file name; 1
/// when the suffix is not one under the core's rule.
fn density(path: &Path) -> f64 {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    match stem.rsplit_once('@').and_then(|(_, d)| d.strip_suffix('x')) {
        Some(d) => parse_density(d).map(f64::from).unwrap_or(1.0),
        None => 1.0,
    }
}

/// The pixel densities an image can ship in besides 1x, as
/// `nsh_core::IMAGE_SCALES` lists them (a proc macro cannot read it).
const VARIANT_SCALES: [f32; 4] = [1.5, 2.0, 3.0, 4.0];

/// The pixel-density variants of image `file` (its siblings
/// `<stem>@<scale>x.<ext>`), when its name has no density suffix. Stat
/// calls only, as the bundler's image imports look for them.
fn variants(file: &Path) -> Vec<(f32, PathBuf)> {
    let (Some(stem), Some(ext)) = (
        file.file_stem().and_then(|s| s.to_str()),
        file.extension().and_then(|e| e.to_str()),
    ) else {
        return Vec::new();
    };
    let suffixed = stem
        .rsplit_once('@')
        .and_then(|(_, d)| d.strip_suffix('x'))
        .is_some_and(|d| parse_density(d).is_some());
    if suffixed {
        return Vec::new();
    }
    VARIANT_SCALES
        .into_iter()
        .map(|s| (s, file.with_file_name(format!("{stem}@{s}x.{ext}"))))
        .filter(|(_, p)| p.is_file())
        .collect()
}

/// Checks that the `scale` variant `file` of an image of `points` (its
/// size in points) is an image of the points times the scale (to the
/// pixel), as the bundler does for imports. The bundler warns about a
/// variant of another size; a proc macro has no warnings, so here it is
/// an error, as an unreadable variant is in both.
fn check_variant(file: &Path, points: (f64, f64), scale: f32) -> Result<(), String> {
    let dim =
        imagesize::size(file).map_err(|e| format!("cannot read image {}: {e}", file.display()))?;
    let scale = f64::from(scale);
    let expected = (points.0 * scale, points.1 * scale);
    let off = |want: f64, got: usize| (want - got as f64).abs() >= 1.0;
    if off(expected.0, dim.width) || off(expected.1, dim.height) {
        return Err(format!(
            "{}: {}x{} pixels, expected {}x{} ({}x{} points at @{scale}x)",
            file.display(),
            dim.width,
            dim.height,
            expected.0,
            expected.1,
            points.0,
            points.1
        ));
    }
    Ok(())
}

/// Skips an XML declaration (`<!DOCTYPE ...>`, etc.) starting at `rest`,
/// respecting quoted literals, an internal subset (`[ ... ]`), and any
/// comments or processing instructions inside it.
fn skip_xml_declaration(rest: &str) -> Option<&str> {
    let mut rest = rest.strip_prefix("<!")?;
    let mut subset = false;
    loop {
        let at = rest.find(['"', '\'', '[', ']', '>', '<'])?;
        let byte = rest.as_bytes()[at];
        rest = &rest[at + 1..];
        match byte {
            b'"' | b'\'' => {
                let end = rest.find(byte as char)?;
                rest = &rest[end + 1..];
            }
            b'[' => subset = true,
            b']' => subset = false,
            b'>' if !subset => return Some(rest),
            b'<' if subset => {
                if let Some(after) = rest.strip_prefix("!--") {
                    rest = &after[after.find("-->")? + 3..];
                } else if let Some(after) = rest.strip_prefix('?') {
                    rest = &after[after.find("?>")? + 2..];
                }
            }
            _ => {}
        }
    }
}

/// Locates the root `<svg` start tag after any BOM, whitespace, XML comments,
/// processing instructions, CDATA sections, or `<!DOCTYPE ...>` declarations,
/// returning the slice immediately following `<svg`.
fn svg_root_rest(text: &str) -> Result<&str, String> {
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    loop {
        rest = rest.trim_ascii_start();
        let skipped = if let Some(after) = rest.strip_prefix("<?") {
            after.find("?>").map(|i| &after[i + 2..])
        } else if let Some(after) = rest.strip_prefix("<!--") {
            after.find("-->").map(|i| &after[i + 3..])
        } else if let Some(after) = rest.strip_prefix("<![CDATA[") {
            after.find("]]>").map(|i| &after[i + 3..])
        } else if rest.starts_with("<!") {
            skip_xml_declaration(rest)
        } else {
            break;
        };
        rest = skipped.ok_or("no <svg> element")?;
    }
    rest.strip_prefix("<svg")
        .filter(|r| r.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/'))
        .ok_or_else(|| "no <svg> element".into())
}

/// The sizing attributes read from a root `<svg ...>` start tag.
#[derive(Default)]
struct SvgRootAttrs<'a> {
    width: Option<&'a str>,
    height: Option<&'a str>,
    view_box: Option<&'a str>,
}

/// Parses the root `<svg ...>` start tag in a single quote-aware pass,
/// returning trimmed values of `width`, `height`, and `viewBox` if present.
fn parse_svg_root_attrs(mut rest: &str) -> Result<SvgRootAttrs<'_>, String> {
    let mut attrs = SvgRootAttrs::default();
    loop {
        let before_ws = rest.len();
        rest = rest.trim_ascii_start();
        if rest.starts_with('>') || rest.starts_with("/>") {
            return Ok(attrs);
        }
        if rest.is_empty() {
            return Err("an unterminated <svg> tag".into());
        }
        if rest.len() == before_ws {
            return Err("malformed <svg> tag".into());
        }
        let name_end = rest
            .find(|c: char| {
                c.is_ascii_whitespace() || matches!(c, '=' | '>' | '/' | '<' | '"' | '\'')
            })
            .ok_or("an unterminated <svg> tag")?;
        if name_end == 0 {
            return Err("malformed <svg> tag".into());
        }
        let (name, after_name) = rest.split_at(name_end);
        let after_name = after_name.trim_ascii_start();
        let Some(after_eq) = after_name.strip_prefix('=') else {
            return Err(if after_name.is_empty() {
                "an unterminated <svg> tag".into()
            } else {
                "malformed <svg> tag".into()
            });
        };
        let after_eq = after_eq.trim_ascii_start();
        let Some(quote) = after_eq.chars().next().filter(|&c| c == '"' || c == '\'') else {
            return Err(if after_eq.is_empty() {
                "an unterminated <svg> tag".into()
            } else {
                "malformed <svg> tag".into()
            });
        };
        let after_open = &after_eq[1..];
        let value_end = after_open.find(quote).ok_or("an unterminated <svg> tag")?;
        let value = after_open[..value_end].trim();
        rest = &after_open[value_end + 1..];
        match name {
            "width" if attrs.width.is_none() => attrs.width = Some(value),
            "height" if attrs.height.is_none() => attrs.height = Some(value),
            "viewBox" if attrs.view_box.is_none() => attrs.view_box = Some(value),
            _ => {}
        }
    }
}

/// The natural size in points of the SVG document `text`, as the core's
/// `svg::size` reads it: the root's `width` and `height` (absolute units:
/// `px`, `pt`, `pc`, `mm`, `cm`, `in`; a percentage of the `viewBox`), one
/// alone taking the other from the `viewBox`'s aspect ratio, else the
/// `viewBox`'s size.
fn svg_size(text: &str) -> Result<(f64, f64), String> {
    let rest = svg_root_rest(text)?;
    let attrs = parse_svg_root_attrs(rest)?;
    let view_box = attrs.view_box.and_then(|v| {
        let n: Vec<f64> = v
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?;
        (n.len() == 4 && n.iter().all(|v| v.is_finite()) && n[2] > 0.0 && n[3] > 0.0)
            .then(|| (n[2], n[3]))
    });
    let length = |value: Option<&str>, of: Option<f64>| -> Result<Option<f64>, String> {
        let Some(value) = value else { return Ok(None) };
        if let Some(percent) = value.strip_suffix('%') {
            let p: f64 = percent
                .parse()
                .ok()
                .filter(|n: &f64| n.is_finite())
                .ok_or_else(|| format!("bad length `{value}`"))?;
            if p <= 0.0 {
                return Err("an empty size".into());
            }
            return Ok(of.map(|of| of * p / 100.0));
        }
        let split = value
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .len();
        let (number, unit) = value.split_at(split);
        let n: f64 = number
            .parse()
            .ok()
            .filter(|n: &f64| n.is_finite())
            .ok_or_else(|| format!("bad length `{value}`"))?;
        let scale = match unit {
            "" | "px" => 1.0,
            "pt" => 4.0 / 3.0,
            "pc" => 16.0,
            "mm" => 96.0 / 25.4,
            "cm" => 96.0 / 2.54,
            "in" => 96.0,
            "em" | "ex" => {
                return Err(format!(
                    "length `{value}`: a size in em or ex depends on a font"
                ));
            }
            _ => return Err(format!("bad length `{value}`")),
        };
        let points = n * scale;
        if !points.is_finite() {
            return Err(format!("bad length `{value}`"));
        }
        if points <= 0.0 {
            return Err("an empty size".into());
        }
        Ok(Some(points))
    };
    let width = length(attrs.width, view_box.map(|v| v.0))?;
    let height = length(attrs.height, view_box.map(|v| v.1))?;
    let size = match (width, height, view_box) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((vw, vh))) => (w, w * vh / vw),
        (None, Some(h), Some((vw, vh))) => (h * vw / vh, h),
        (None, None, Some(v)) => v,
        _ => return Err("no width and height or viewBox: its size is what it draws".into()),
    };
    if !size.0.is_finite()
        || !size.1.is_finite()
        || !(size.0 as f32).is_finite()
        || !(size.1 as f32).is_finite()
    {
        return Err("a non-finite size".into());
    }
    if size.0 > 0.0 && size.1 > 0.0 && (size.0 as f32) > 0.0 && (size.1 as f32) > 0.0 {
        Ok(size)
    } else {
        Err("an empty size".into())
    }
}

/// The family name of a font file (a WOFF or WOFF2 font's, of what it
/// holds). It reads the formats `nsh_core::font_data` does, which this
/// crate cannot call (nsh-core depends on it): a format one reads, both do.
fn font_family(data: &[u8]) -> Result<String, String> {
    let unwrapped = match data.get(..4) {
        Some(b"wOFF") => wuff::decompress_woff1(data),
        Some(b"wOF2") => wuff::decompress_woff2(data),
        _ => Ok(data.to_vec()),
    }
    .map_err(|e| format!("the WOFF font does not decompress: {e:?}"))?;
    let font = parse_font(&unwrapped)?;
    font_name(&font, skrifa::raw::types::NameId::TYPOGRAPHIC_FAMILY_NAME)
        .or_else(|| font_name(&font, skrifa::raw::types::NameId::FAMILY_NAME))
        .ok_or_else(|| "the font has no family name".to_owned())
}

/// `data`'s first font, if it has the tables every font does.
fn parse_font(data: &[u8]) -> Result<skrifa::FontRef<'_>, String> {
    use skrifa::raw::TableProvider as _;
    let font = skrifa::FontRef::from_index(data, 0).map_err(|e| e.to_string())?;
    font.head().map_err(|e| e.to_string())?;
    Ok(font)
}

/// A font's first name `id` in a Unicode encoding (the Unicode platform, or
/// Windows' symbol or BMP encoding), the ones a family name is read from.
fn font_name(font: &skrifa::FontRef<'_>, id: skrifa::raw::types::NameId) -> Option<String> {
    use skrifa::raw::TableProvider as _;
    let name = font.name().ok()?;
    name.name_record()
        .iter()
        .filter(|r| {
            r.name_id() == id && matches!((r.platform_id(), r.encoding_id()), (0, _) | (3, 0 | 1))
        })
        .find_map(|r| r.string(name.string_data()).ok())
        .map(|s| s.chars().collect())
}

/// `rel` as a published path: `/`-separated, inside the directory.
fn published(rel: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The file's path as a string literal (`include_bytes!` makes Cargo build
/// the crate again when the file changes).
fn source(file: &Path, span: Span) -> syn::Result<String> {
    file.to_str()
        .map(str::to_owned)
        .ok_or_else(|| syn::Error::new(span, "the asset's path is not UTF-8"))
}

/// `asset!("logo@2x.png")`.
pub(crate) fn asset(lit: LitStr) -> syn::Result<TokenStream> {
    let (dir, package) = crate_assets(lit.span())?;
    asset_in(&dir, &package, lit)
}

/// `asset!` of package `package`, whose files are in `dir`.
fn asset_in(dir: &Path, package: &str, lit: LitStr) -> syn::Result<TokenStream> {
    let span = lit.span();
    let rel = lit.value();
    let path = published(Path::new(&rel)).ok_or_else(|| {
        syn::Error::new(
            span,
            "an asset is a path inside the crate's `assets/` directory",
        )
    })?;
    let file = dir.join(&rel);
    if !file.is_file() {
        return Err(syn::Error::new(
            span,
            format!(
                "no asset {} (assets are in the crate's `assets/` directory)",
                file.display()
            ),
        ));
    }
    let uri = format!("asset:/@{package}/{path}");
    let source = source(&file, span)?;
    let ui = quote!(::nsh_core::element);
    Ok(match kind(&file) {
        Kind::Image => {
            let dim = imagesize::size(&file).map_err(|e| {
                syn::Error::new(span, format!("cannot read image {}: {e}", file.display()))
            })?;
            let scale = density(&file);
            let (w, h) = (dim.width as f64 / scale, dim.height as f64 / scale);
            let (width, height) = (w as f32, h as f32);
            let variants = variants(&file);
            for (scale, variant) in &variants {
                check_variant(variant, (w, h), *scale)
                    .map_err(|message| syn::Error::new(span, message))?;
            }
            let scales: Vec<f32> = if variants.is_empty() {
                Vec::new()
            } else {
                std::iter::once(1.0)
                    .chain(variants.iter().map(|(s, _)| *s))
                    .collect()
            };
            // Cargo builds the crate again when a variant changes.
            let variant_sources = variants
                .iter()
                .map(|(_, p)| self::source(p, span))
                .collect::<syn::Result<Vec<_>>>()?;
            quote! {{
                const _: &[u8] = ::core::include_bytes!(#source);
                #(const _: &[u8] = ::core::include_bytes!(#variant_sources);)*
                #ui::ImageAsset {
                    url: #uri,
                    size: ::nsh_core::geometry::size(
                        ::nsh_core::geometry::Points(#width),
                        ::nsh_core::geometry::Points(#height),
                    ),
                    scales: &[#(#scales),*],
                }
            }}
        }
        Kind::Svg => {
            let text =
                std::fs::read_to_string(&file).map_err(|e| syn::Error::new(span, e.to_string()))?;
            let (w, h) = svg_size(&text).map_err(|e| {
                syn::Error::new(span, format!("cannot read SVG {}: {e}", file.display()))
            })?;
            let (width, height) = (w as f32, h as f32);
            quote! {{
                ::nsh_core::__require_svg!();
                const _: &[u8] = ::core::include_bytes!(#source);
                #ui::ImageAsset {
                    url: #uri,
                    size: ::nsh_core::geometry::size(
                        ::nsh_core::geometry::Points(#width),
                        ::nsh_core::geometry::Points(#height),
                    ),
                    scales: &[],
                }
            }}
        }
        Kind::Font => {
            let data = std::fs::read(&file).map_err(|e| syn::Error::new(span, e.to_string()))?;
            let family = font_family(&data).map_err(|e| {
                syn::Error::new(span, format!("cannot read font {}: {e}", file.display()))
            })?;
            quote! {{
                const _: &[u8] = ::core::include_bytes!(#source);
                #ui::FontAsset { uri: #uri, family: #family }
            }}
        }
        Kind::File => quote!(#ui::FileAsset { uri: #uri }),
    })
}

/// Every file under `dir`, sorted; hidden files (`.DS_Store`) left out.
fn files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// `assets!()`.
pub(crate) fn assets(span: Span) -> syn::Result<TokenStream> {
    let (dir, package) = crate_assets(span)?;
    assets_in(&dir, &package, span)
}

/// `assets!()` of package `package`, whose files are in `dir`.
fn assets_in(dir: &Path, package: &str, span: Span) -> syn::Result<TokenStream> {
    if !dir.is_dir() {
        return Err(syn::Error::new(
            span,
            format!(
                "the crate has no assets directory at {} (`assets!()` lists \
                 the crate's `assets/` directory)",
                dir.display()
            ),
        ));
    }
    let mut found = Vec::new();
    files(dir, &mut found).map_err(|e| syn::Error::new(span, format!("{}: {e}", dir.display())))?;
    let ui = quote!(::nsh_core::element);
    let mut entries = Vec::new();
    // Cargo builds the crate again when a shipped file changes (`asset!`
    // tracks its one file the same way).
    let mut tracked = Vec::new();
    for file in &found {
        let rel = file.strip_prefix(dir).expect("listed under the directory");
        let Some(path) = published(rel) else {
            return Err(syn::Error::new(
                span,
                format!("{}: the asset's path is not UTF-8", file.display()),
            ));
        };
        let uri = format!("asset:/@{package}/{path}");
        let source = source(file, span)?;
        tracked.push(quote!(
            const _: &[u8] = ::core::include_bytes!(#source);
        ));
        let variant = match kind(file) {
            Kind::Image | Kind::Svg => quote!(Image),
            Kind::Font => quote!(Font),
            Kind::File => quote!(File),
        };
        // The path in development builds and where the build describes
        // the set, never in a packaged app's binary
        // (`nsh_core::__asset_source!`).
        entries.push(quote! {
            #ui::AssetFile {
                uri: #uri,
                source: ::nsh_core::__asset_source!(#source),
                kind: #ui::AssetKind::#variant,
            }
        });
    }
    let require_svg = found
        .iter()
        .any(|f| matches!(kind(f), Kind::Svg))
        .then(|| quote!(::nsh_core::__require_svg!();));
    Ok(quote! {{
        #require_svg
        #(#tracked)*
        const FILES: &[#ui::AssetFile] = &[#(#entries),*];
        FILES
    }})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of a PNG of `width` × `height` pixels: what is read of it.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        data.extend(width.to_be_bytes());
        data.extend(height.to_be_bytes());
        data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        data
    }

    /// The start of a GIF of `width` × `height` pixels.
    fn gif(width: u16, height: u16) -> Vec<u8> {
        let mut data = b"GIF89a".to_vec();
        data.extend(width.to_le_bytes());
        data.extend(height.to_le_bytes());
        data.extend([0, 0, 0]);
        data
    }

    /// A crate's `assets/` directory of its own, under the temporary
    /// directory: a 2× logo, a GIF, a font and its licence in `fonts/`,
    /// and a file the system left there.
    fn crate_assets(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nsh-macros-assets-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        for (path, data) in [
            ("logo@2x.png", png(128, 64)),
            ("bounce.gif", gif(96, 96)),
            ("fonts/Script.ttf", b"not a font".to_vec()),
            ("fonts/OFL.txt", b"license".to_vec()),
            (".DS_Store", Vec::new()),
        ] {
            std::fs::write(dir.join(path), data).unwrap();
        }
        dir
    }

    fn lit(path: &str) -> LitStr {
        LitStr::new(path, Span::call_site())
    }

    /// The code's text without the spaces tokens print between them.
    fn code(tokens: TokenStream) -> String {
        tokens.to_string().replace(' ', "")
    }

    /// An `assets/` directory with `files` (name, pixel size).
    fn dir(name: &str, files: &[(&str, (u32, u32))]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nsh-asset-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, (w, h)) in files {
            std::fs::write(dir.join(file), png(*w, *h)).unwrap();
        }
        dir
    }

    fn expand_or_fail(dir: &Path, rel: &str) -> syn::Result<String> {
        asset_in(dir, "demo", LitStr::new(rel, Span::call_site())).map(|t| t.to_string())
    }

    fn expand(dir: &Path, rel: &str) -> String {
        expand_or_fail(dir, rel).unwrap()
    }

    /// The `size` field the macro writes for `w`×`h` points.
    fn size(w: &str, h: &str) -> String {
        format!(
            "size : :: nsh_core :: geometry :: size (:: nsh_core :: geometry :: Points ({w}) , \
             :: nsh_core :: geometry :: Points ({h}) ,)"
        )
    }

    #[test]
    fn density_suffixes_are_strict_positive_decimals() {
        for (suffix, want) in [
            ("0.5", 0.5),
            ("1.5", 1.5),
            ("2", 2.0),
            ("2.5", 2.5),
            ("3", 3.0),
        ] {
            assert_eq!(density(Path::new(&format!("logo@{suffix}x.png"))), want);
        }
        for suffix in [
            "",
            ".",
            ".5",
            "2.",
            "0",
            "-2",
            "+2",
            "nan",
            "inf",
            "infinity",
            "1e40",
            "1e-45",
            "1e-308",
            "0x10",
            " 2 ",
            "1..2",
            "999999999999999999999999999999999999999999",
            "0.000000000000000000000000000001",
        ] {
            assert_eq!(
                density(Path::new(&format!("logo@{suffix}x.png"))),
                1.0,
                "@{suffix}x"
            );
        }
    }

    #[test]
    fn fractional_density_suffixes_size_an_image_in_points() {
        let dir = dir(
            "fractional-densities",
            &[("half@0.5x.png", (40, 30)), ("wide@2.5x.png", (40, 30))],
        );
        let half = expand(&dir, "half@0.5x.png");
        assert!(half.contains(&size("80f32", "60f32")), "{half}");
        let wide = expand(&dir, "wide@2.5x.png");
        assert!(wide.contains(&size("16f32", "12f32")), "{wide}");
    }

    #[test]
    fn invalid_density_suffixes_leave_an_images_size_in_pixels() {
        let dir = dir("invalid-densities", &[]);
        let suffixes = [
            "0",
            "-2",
            "+2",
            "nan",
            "inf",
            "infinity",
            "1e40",
            "1e-40",
            "1e-45",
            "1e-308",
            "0x10",
            " 2 ",
            "999999999999999999999999999999999999999999",
            "0.000000000000000000000000000001",
        ];
        for suffix in suffixes {
            let file = format!("logo@{suffix}x.png");
            std::fs::write(dir.join(&file), png(40, 30)).unwrap();
            let out = expand(&dir, &file);
            assert!(out.contains(&size("40f32", "30f32")), "@{suffix}x: {out}");
        }
    }

    #[test]
    fn an_invalid_density_suffix_does_not_hide_density_variants() {
        let dir = dir(
            "invalid-suffix-variants",
            &[("odd@infx.png", (40, 30)), ("odd@infx@2x.png", (80, 60))],
        );
        let out = expand(&dir, "odd@infx.png");
        assert!(out.contains(&size("40f32", "30f32")), "{out}");
        assert!(out.contains("scales : & [1f32 , 2f32]"), "{out}");
    }

    #[test]
    fn an_image_carries_its_natural_size_in_points() {
        let dir = crate_assets("image");
        // Two pixels per point: 128 × 64 pixels are 64 × 32 points.
        let logo = code(asset_in(&dir, "app", lit("logo@2x.png")).unwrap());
        assert!(
            logo.contains("ImageAsset{url:\"asset:/@app/logo@2x.png\""),
            "{logo}"
        );
        assert!(
            logo.contains("Points(64f32)") && logo.contains("Points(32f32)"),
            "{logo}"
        );
        let bounce = code(asset_in(&dir, "app", lit("bounce.gif")).unwrap());
        assert!(bounce.contains("Points(96f32)"), "{bounce}");
        // A file of another kind is only its URI.
        let license = code(asset_in(&dir, "app", lit("fonts/OFL.txt")).unwrap());
        assert!(
            license.contains("FileAsset{uri:\"asset:/@app/fonts/OFL.txt\"}"),
            "{license}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_svg_carries_its_size_in_points_at_any_density() {
        let size = |text: &str| svg_size(text);
        let svg = |attrs: &str| {
            format!(
                r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" {attrs}><path d="M0 0"/></svg>"#
            )
        };
        assert_eq!(size(&svg(r#"width="48" height="24""#)), Ok((48.0, 24.0)));
        assert_eq!(size(&svg(r#"viewBox="0 0 24 12""#)), Ok((24.0, 12.0)));
        // One side alone keeps the viewBox's aspect ratio.
        assert_eq!(
            size(&svg(r#"width="48px" viewBox="0,0,24,12""#)),
            Ok((48.0, 24.0))
        );
        assert_eq!(
            size(&svg(r#"height='50%' viewBox="0 0 24 12""#)),
            Ok((12.0, 6.0))
        );
        assert_eq!(size(&svg(r#"width="3pt" height="1in""#)), Ok((4.0, 96.0)));
        // `stroke-width` is not `width`.
        assert_eq!(
            size(&svg(r#"stroke-width="2" viewBox="0 0 10 10""#)),
            Ok((10.0, 10.0))
        );
        assert!(size(&svg("")).is_err(), "its size is what it draws");
        assert!(size(&svg(r#"width="2em" height="2em""#)).is_err());
        assert!(size("<html/>").is_err());
        // The macro's image of it: a size, no variants.
        let dir = crate_assets("svg");
        std::fs::write(dir.join("icon@2x.svg"), svg(r#"viewBox="0 0 24 24""#)).unwrap();
        let icon = code(asset_in(&dir, "app", lit("icon@2x.svg")).unwrap());
        assert!(
            icon.contains("Points(24f32)") && icon.contains("scales:&[]"),
            "{icon}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn svg_size_skips_prolog_and_rejects_non_svg_root_tags() {
        assert_eq!(
            svg_size(
                "<!-- <svg> icon -->\n<svg width=\"24\" height=\"24\"><path d=\"M0 0\"/></svg>"
            ),
            Ok((24.0, 24.0))
        );
        assert_eq!(
            svg_size(
                "<?xml version=\"1.0\"?>\n\
                 <!-- <svg width=\"1\" height=\"1\"> -->\n\
                 <!DOCTYPE svg [ <!ENTITY a \"b>\"> <!ENTITY b \"<svg>\"> ]>\n\
                 <svg width=\"32\" height=\"16\"/>"
            ),
            Ok((32.0, 16.0))
        );
        assert_eq!(
            svg_size("\u{feff}<!-- comment --><svg width=\"12\" height=\"8\"/>"),
            Ok((12.0, 8.0))
        );
        assert_eq!(
            svg_size(
                "<![CDATA[<svg width=\"1\" height=\"1\"/>]]><svg width=\"20\" height=\"10\"/>"
            ),
            Ok((20.0, 10.0))
        );
        assert!(svg_size(r#"<svg-icon width="24" height="24"/>"#).is_err());
        assert!(svg_size(r#"<html><svg width="24" height="24"/></html>"#).is_err());
        assert!(svg_size(r#"<!-- <svg width="24" height="24"/>"#).is_err());
    }

    #[test]
    fn svg_size_parses_quoted_attributes_accurately() {
        assert_eq!(
            svg_size(r#"<svg aria-label="a > b" width="24" height="24"/>"#),
            Ok((24.0, 24.0))
        );
        assert_eq!(
            svg_size(r#"<svg aria-label='a > "b"' width = "16" height = '8'/>"#),
            Ok((16.0, 8.0))
        );
        assert_eq!(
            svg_size(r#"<svg data-note="width='1'" width="24" height="24"/>"#),
            Ok((24.0, 24.0))
        );
        assert_eq!(
            svg_size(
                r#"<svg data-width="1" svg:width="2" WIDTH="3" viewbox="0 0 1 1" width="24" height="12"/>"#
            ),
            Ok((24.0, 12.0))
        );
        assert!(svg_size(r#"<svg aria-label="unterminated width="24" height="24">"#).is_err());
    }

    #[test]
    fn svg_size_supports_scientific_notation_and_rejects_non_finite_lengths() {
        let svg = |attrs: &str| format!(r#"<svg xmlns="http://www.w3.org/2000/svg" {attrs}/>"#);
        assert_eq!(
            svg_size(&svg(r#"width="1e2" height="2.5e1px""#)),
            Ok((100.0, 25.0))
        );
        assert_eq!(
            svg_size(&svg(r#"width="1E2pt" height="5e-1in""#)),
            Ok((100.0 * (4.0 / 3.0), 48.0))
        );
        assert_eq!(
            svg_size(&svg(r#"width="1e2" viewBox="0 0 2e1 1e1""#)),
            Ok((100.0, 50.0))
        );
        for invalid in [
            r#"viewBox="0 0 inf 10""#,
            r#"viewBox="inf 0 10 10""#,
            r#"viewBox="0 0 NaN 10""#,
            r#"width="inf" height="10""#,
            r#"width="NaN" height="10""#,
            r#"width="infpx" height="10""#,
            r#"width="1e308in" height="10""#,
            r#"width="inf%" viewBox="0 0 24 12""#,
            r#"width="10%" height="10%""#,
            r#"width="0" height="10""#,
            r#"width="-10px" height="10""#,
            r#"width="10vw" height="10""#,
            r#"width="10 px" height="10""#,
        ] {
            assert!(
                svg_size(&svg(invalid)).is_err(),
                "expected Err for {invalid}"
            );
        }
    }

    #[test]
    fn what_cannot_be_read_fails_the_build() {
        let dir = crate_assets("errors");
        let error = |path: &str| asset_in(&dir, "app", lit(path)).unwrap_err().to_string();
        assert!(error("../logo@2x.png").contains("inside the crate's `assets/`"));
        assert!(error("missing.png").starts_with("no asset"));
        assert!(error("fonts/Script.ttf").starts_with("cannot read font"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_crate_ships_its_files_sorted_by_path_with_their_kinds() {
        let dir = crate_assets("list");
        let files = code(assets_in(&dir, "app", Span::call_site()).unwrap());
        let listed: Vec<(&str, &str)> = files
            .split("AssetFile{uri:\"asset:/@app/")
            .skip(1)
            .map(|entry| {
                let path = &entry[..entry.find('"').unwrap()];
                let kind = entry.split("AssetKind::").nth(1).unwrap();
                (path, &kind[..kind.find([',', '}']).unwrap()])
            })
            .collect();
        // The system's hidden file is left out.
        assert_eq!(
            listed,
            [
                ("bounce.gif", "Image"),
                ("fonts/OFL.txt", "File"),
                ("fonts/Script.ttf", "Font"),
                ("logo@2x.png", "Image"),
            ]
        );
        // Each one's source is the file on this system (`Some`), except in a release
        // build without nsh-core's `declarations`: a packaged app's binary
        // carries no path of the machine that built it.
        let source = dir.join("logo@2x.png");
        assert!(
            files.contains(
                &format!(
                    "source:::nsh_core::__asset_source!({:?})",
                    source.to_str().unwrap()
                )
                .replace(' ', "")
            ),
            "{files}"
        );
        let source = format!("{:?}", source.to_str().unwrap()).replace(' ', "");
        for (at, _) in files.match_indices(&source) {
            assert!(
                files[..at].ends_with("__asset_source!(")
                    || files[..at].ends_with("include_bytes!("),
                "a path outside `__asset_source!` and `include_bytes!`: {files}"
            );
        }
        // Cargo builds the crate again when a shipped file changes.
        for name in [
            "bounce.gif",
            "fonts/OFL.txt",
            "fonts/Script.ttf",
            "logo@2x.png",
        ] {
            // The walk names the file with this platform's separators.
            let mut path = dir.clone();
            for part in name.split('/') {
                path = path.join(part);
            }
            assert!(
                files.contains(
                    &format!("include_bytes ! ({:?})", path.to_str().unwrap()).replace(' ', "")
                ),
                "{name}: {files}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `assets!()` of a crate without the directory fails the build, naming
    /// the path (silently listing none ships no files, however many the
    /// crate keeps elsewhere). An empty directory still lists nothing.
    #[test]
    fn assets_of_a_crate_without_the_directory_fail_the_build() {
        let dir = std::env::temp_dir().join(format!("nsh-asset-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let error = assets_in(&dir, "app", Span::call_site())
            .unwrap_err()
            .to_string();
        assert!(error.contains("no assets directory"), "{error}");
        assert!(
            error.contains(&dir.to_string_lossy().to_string()),
            "{error}"
        );
        std::fs::create_dir_all(&dir).unwrap();
        let out = code(assets_in(&dir, "app", Span::call_site()).unwrap());
        assert!(out.contains("&[]"), "{out}");
        assert!(!out.contains("include_bytes"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn asset_variants_are_listed_and_tracked() {
        let dir = dir(
            "variants",
            &[
                ("logo.png", (40, 30)),
                ("logo@2x.png", (80, 60)),
                ("logo@3x.png", (120, 90)),
                ("other@4x.png", (4, 4)),
            ],
        );
        let out = expand(&dir, "logo.png");
        assert!(out.contains("url : \"asset:/@demo/logo.png\""), "{out}");
        assert!(out.contains(&size("40f32", "30f32")), "{out}");
        assert!(out.contains("scales : & [1f32 , 2f32 , 3f32]"), "{out}");
        // Cargo builds again when a variant changes.
        for file in ["logo.png", "logo@2x.png", "logo@3x.png"] {
            let path = dir.join(file).to_string_lossy().into_owned();
            assert!(
                out.contains(&format!("include_bytes ! ({path:?})")),
                "{file}: {out}"
            );
        }
        let scales: Vec<f32> = variants(&dir.join("logo.png"))
            .iter()
            .map(|(s, _)| *s)
            .collect();
        assert_eq!(scales, [2.0, 3.0]);
    }

    #[test]
    fn asset_variants_none_for_a_single_file_or_a_suffixed_name() {
        let dir = dir(
            "single",
            &[
                ("one.png", (10, 10)),
                ("logo@2x.png", (80, 60)),
                ("logo@3x.png", (120, 90)),
            ],
        );
        let one = expand(&dir, "one.png");
        assert!(one.contains("scales : & []"), "{one}");
        let suffixed = expand(&dir, "logo@2x.png");
        assert!(suffixed.contains(&size("40f32", "30f32")), "{suffixed}");
        assert!(suffixed.contains("scales : & []"), "{suffixed}");
        assert!(!suffixed.contains("logo@3x.png"), "{suffixed}");
    }

    /// A variant that is no image, or an image of another size than its
    /// scale says, fails the build, naming the file.
    #[test]
    fn asset_variants_that_do_not_fit_fail_the_build() {
        let dir = dir("broken", &[("a.png", (40, 30)), ("b.png", (41, 31))]);
        std::fs::write(dir.join("a@2x.png"), b"not an image").unwrap();
        let error = expand_or_fail(&dir, "a.png").unwrap_err().to_string();
        assert!(error.starts_with("cannot read image "), "{error}");
        assert!(error.contains("a@2x.png"), "{error}");

        std::fs::write(dir.join("a@2x.png"), png(120, 90)).unwrap();
        let error = expand_or_fail(&dir, "a.png").unwrap_err().to_string();
        assert!(
            error.ends_with("a@2x.png: 120x90 pixels, expected 80x60 (40x30 points at @2x)"),
            "{error}"
        );

        // 1.5x of an odd size: either rounding fits.
        for pixels in [(61, 46), (62, 47)] {
            std::fs::write(dir.join("b@1.5x.png"), png(pixels.0, pixels.1)).unwrap();
            let out = expand(&dir, "b.png");
            assert!(out.contains("scales : & [1f32 , 1.5f32]"), "{out}");
        }
        std::fs::write(dir.join("b@1.5x.png"), png(60, 46)).unwrap();
        assert!(expand_or_fail(&dir, "b.png").is_err());
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn a_woff_or_woff2_font_names_the_family_it_holds() {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/compat/cases/layout/fonts");
        for name in ["Pacifico-Regular.woff", "Pacifico-Regular.woff2"] {
            let data = std::fs::read(dir.join(name)).expect("OFL font fixture");
            assert_eq!(font_family(&data).as_deref(), Ok("Pacifico"));
        }
        assert!(matches!(kind(Path::new("fonts/Inter.woff2")), Kind::Font));
    }
}
