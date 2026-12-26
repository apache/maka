//! How many pixels resvg holds at once to draw a tree: a conservative
//! estimate made before drawing, so that an SVG of a few hundred bytes
//! cannot make the renderer allocate gigabytes.
//!
//! It follows resvg 0.51 (`render.rs`, `mask.rs`, `clip.rs`, `filter.rs` and
//! `path.rs`). Every isolated group (opacity, a clip path, a mask, filters, a
//! blend mode) is drawn into a layer of its own, alive while its children
//! draw into it, so nested groups add up (usvg nests elements up to 1024
//! deep). The layer is the group's layer box at the drawing's scale. Without
//! filters it is 2 pixels wider each side and only the part that shows in the
//! layer around it (at most the canvas). With filters it is at most 5 × the
//! canvas each way and is drawn without its rotation and skew, which are
//! undone on that limit too: a rotated one may be larger, and so may what is
//! nested in it. Once the children are drawn, a filter allocates the buffers
//! filtra plans for it, each at most the layer, a clip path a layer-sized
//! pixmap and an alpha mask per level of clipping, a mask a layer-sized
//! pixmap and its alpha masks beside what its content draws.
//! A pattern draws its tile (the pattern's box at the path's scale, not
//! clamped) whenever a path fills or strokes with it. An inline raster image
//! takes a pixmap of its own decoded size while it is drawn; a GIF adds the
//! decoder's RGBA frame and indexed buffer to that pixmap. The estimate adds
//! up what is alive at once along every nesting path, takes the largest sum,
//! and rounds sizes up. A nested SVG image is refused by the parser's
//! resolver (it would hide its tree from this estimate), so it counts as
//! over budget if one ever reaches the walker.

use filtra::types::{Primitive, TransferFunction};
use resvg::{tiny_skia::Transform, usvg};

/// The most nodes the estimate visits, usvg's limit on a document's
/// elements: a drawing that visits more (shared patterns, masks and clip
/// paths count each time they are drawn) is refused, which also bounds the
/// time the estimate takes.
pub(super) const MAX_VISITS: u32 = 1_000_000;

/// The pixels resvg holds at most at once, beside the canvas, to draw
/// `tree` with `transform` into a canvas of `size` pixels; `None` when the
/// drawing visits more than [`MAX_VISITS`] nodes.
pub(super) fn peak(tree: &usvg::Tree, transform: Transform, size: (u32, u32)) -> Option<f64> {
    let size = (f64::from(size.0), f64::from(size.1));
    let clamp = Clamp {
        filtered: (5.0 * size.0, 5.0 * size.1),
        plain: size,
    };
    // resvg draws the root's children, not the root as a group.
    Walk { visits: 0 }.nodes(tree.root(), transform, clamp)
}

/// The largest a layer gets each way, in pixels (the sizes of resvg's
/// `Context`).
#[derive(Clone, Copy)]
struct Clamp {
    /// Of a group with filters (`max_bbox`).
    filtered: (f64, f64),
    /// Of a group without (`needed_bbox`): the layer it is drawn into.
    plain: (f64, f64),
}

impl Clamp {
    /// The limits in the space `ts` maps to: the box around each, rounded
    /// out.
    fn transform(self, ts: Transform) -> Self {
        let around = |size| {
            let (w, h) = extent(size, ts);
            (w.ceil() + 2.0, h.ceil() + 2.0)
        };
        Self {
            filtered: around(self.filtered),
            plain: around(self.plain),
        }
    }
}

/// How many regions, of two `f32`s, a filter's plan makes of a transfer
/// function.
fn regions(function: &TransferFunction) -> usize {
    match function {
        TransferFunction::Identity | TransferFunction::Linear { .. } => 1,
        TransferFunction::Table(values) | TransferFunction::Discrete(values) => values.len().max(1),
        TransferFunction::Gamma { .. } => 255,
    }
}

/// The size of the box around a box of `size` mapped by `ts`. Where the box
/// is does not count: at a large offset a thin one would round to nothing,
/// and resvg, which moves it to its layer first, draws it.
fn extent((w, h): (f64, f64), ts: Transform) -> (f64, f64) {
    let [sx, ky, kx, sy] = [ts.sx, ts.ky, ts.kx, ts.sy].map(|v| f64::from(v.abs()));
    (sx * w + kx * h, ky * w + sy * h)
}

/// The walk over a tree, counting the nodes it visits.
struct Walk {
    visits: u32,
}

impl Walk {
    fn visit(&mut self) -> Option<()> {
        self.charge(1)
    }

    /// Counts work as slow as visiting `nodes` nodes.
    fn charge(&mut self, nodes: usize) -> Option<()> {
        let nodes = u32::try_from(nodes).unwrap_or(u32::MAX);
        self.visits = self.visits.saturating_add(nodes);
        (self.visits <= MAX_VISITS).then_some(())
    }

    /// The children of `parent`, drawn one after another.
    fn nodes(&mut self, parent: &usvg::Group, ts: Transform, clamp: Clamp) -> Option<f64> {
        let mut peak = 0.0f64;
        for node in parent.children() {
            self.visit()?;
            let cost = match node {
                usvg::Node::Group(group) => self.group(group, ts, clamp)?,
                usvg::Node::Path(path) => self.paints(path, ts, clamp)?,
                usvg::Node::Text(text) => self.group(text.flattened(), ts, clamp)?,
                usvg::Node::Image(image) => self.image(image)?,
            };
            peak = peak.max(cost);
        }
        Some(peak)
    }

    /// An image: its decoded pixmap while it is drawn. A nested SVG
    /// document is refused by the resolver; should one reach here, it is
    /// over budget (its own tree and layers were never walked).
    fn image(&mut self, image: &usvg::Image) -> Option<f64> {
        let area = match image.kind() {
            usvg::ImageKind::SVG(_) => f64::MAX,
            // resvg decodes a GIF's first frame at the frame's own size, which
            // may exceed the logical screen `imagesize` reports.
            usvg::ImageKind::GIF(data) => gif_area(data.as_slice()).unwrap_or(0.0),
            usvg::ImageKind::JPEG(data)
            | usvg::ImageKind::PNG(data)
            | usvg::ImageKind::WEBP(data) => imagesize::blob_size(data.as_slice())
                .map_or(0.0, |size| size.width as f64 * size.height as f64),
        };
        Some(area)
    }

    /// A group: its layer when it is isolated, beside its children and then
    /// its filters, clip path and mask, one after another.
    fn group(&mut self, group: &usvg::Group, ts: Transform, clamp: Clamp) -> Option<f64> {
        let ts = ts.pre_concat(group.transform());
        if !group.should_isolate() {
            return self.nodes(group, ts, clamp);
        }
        // A group with filters is drawn scaled only: resvg takes the rotation
        // and skew that remain out of the transform, and out of the limits.
        let filtered = !group.filters().is_empty();
        let (ts, clamp) = if filtered {
            let (sx, sy) = (ts.sx.hypot(ts.ky), ts.kx.hypot(ts.sy));
            let rest =
                Transform::from_row(ts.sx / sx, ts.ky / sx, ts.kx / sy, ts.sy / sy, 0.0, 0.0);
            let Some(back) = rest.invert() else {
                return Some(0.0);
            };
            (back.pre_concat(ts), clamp.transform(back))
        } else {
            (ts, clamp)
        };
        // resvg draws nothing of a group without a box.
        let Some(bbox) = group.layer_bounding_box() else {
            return Some(0.0);
        };
        let (w, h) = extent((f64::from(bbox.width()), f64::from(bbox.height())), ts);
        let limit = if filtered {
            clamp.filtered
        } else {
            clamp.plain
        };
        let size = ((w.ceil() + 4.0).min(limit.0), (h.ceil() + 4.0).min(limit.1));
        let clamp = Clamp {
            plain: size,
            ..clamp
        };
        let layer = size.0 * size.1;
        let mut after = self.nodes(group, ts, clamp)?;
        for filter in group.filters() {
            after = after.max(self.filter(filter, ts, size)?);
        }
        if let Some(clip) = group.clip_path() {
            after = after.max(self.clip(clip, ts, layer, clamp)?);
        }
        if let Some(mask) = group.mask() {
            after = after.max(self.mask(mask, ts, layer, clamp)?);
        }
        Some(layer + after)
    }

    /// A filter on a layer of `size`: the buffers filtra plans for the
    /// results its primitives read later, none larger than the layer, beside
    /// what one primitive works in, and the plan itself.
    fn filter(
        &mut self,
        filter: &usvg::filter::Filter,
        ts: Transform,
        size: (f64, f64),
    ) -> Option<f64> {
        // Every use plans the filter anew, here and in resvg: it copies the
        // inputs, matrices and transfer functions, and looks for a buffer for
        // each node among those of the others.
        let nodes = filter.nodes();
        self.charge(nodes.len().saturating_mul(1 + nodes.len() / 256))?;
        // The plan lives while an `feImage` in it draws, so nested ones add
        // up: at most a KiB of steps for a node.
        let mut plan = 256.0 * nodes.len() as f64;
        for node in nodes {
            self.charge(node.inputs.len())?;
            // Its id, and what a merge borrows of it.
            plan += 16.0 * node.inputs.len() as f64;
            match &node.primitive {
                Primitive::ConvolveMatrix(matrix) => {
                    self.charge(matrix.kernel.len())?;
                    plan += matrix.kernel.len() as f64;
                }
                Primitive::ComponentTransfer(transfer) => {
                    for function in [
                        &transfer.red,
                        &transfer.green,
                        &transfer.blue,
                        &transfer.alpha,
                    ] {
                        let regions = regions(function);
                        self.charge(regions / 16)?;
                        plan += 2.0 * regions as f64;
                    }
                }
                _ => {}
            }
        }
        let (w, h) = size;
        let (sx, sy) = ts.get_scale();
        // Where the region falls does not change how many buffers there are.
        // The plan is dropped here, before the walk goes on into an `feImage`.
        let buffers = filtra::Plan::new(
            filter,
            filtra::Transform::new(sx, sy, 0.0, 0.0),
            w as u32,
            h as u32,
        )
        .buffer_count() as f64;
        // A buffer that grows is alive beside the one it replaces.
        let mut scratch = w * h;
        let bordered = (w + 64.0) * (h + 64.0);
        let blur = |x: f32, y: f32| {
            // Two planes. Along an axis of a small deviation they are not
            // shrunk; with one deviation both are a quarter or less.
            let (x, y) = (x * sx, y * sy);
            let even = (x - y).abs() <= 0.001 * x.max(y);
            let planes = if even { 1.0 } else { 2.0 };
            planes * bordered
        };
        let mut content = 0.0f64;
        for node in nodes {
            match &node.primitive {
                // `feImage` draws its content into its buffer, its layers
                // clamped to it.
                Primitive::Image(root) => {
                    let clamp = Clamp {
                        filtered: size,
                        plain: size,
                    };
                    let ts = Transform::from_scale(sx, sy);
                    content = content.max(self.nodes(root, ts, clamp)?);
                }
                Primitive::GaussianBlur(b) => {
                    scratch = scratch.max(blur(b.std_dev_x, b.std_dev_y));
                }
                Primitive::DropShadow(b) => {
                    scratch = scratch.max(blur(b.std_dev_x, b.std_dev_y));
                }
                // The image after its vertical pass, and a window of rows as
                // high as the image, which may be copied as it grows.
                Primitive::Morphology(_) => scratch = scratch.max(2.5 * bordered),
                // A row of `f32` channels for each row of the matrix. One of
                // another size than its order is ignored.
                Primitive::ConvolveMatrix(matrix) => {
                    let (columns, rows) = (f64::from(matrix.order_x), f64::from(matrix.order_y));
                    if columns * rows == matrix.kernel.len() as f64 {
                        scratch = scratch.max(rows * 4.0 * (w + columns + 64.0));
                    }
                }
                _ => {}
            }
        }
        Some(buffers * w * h + scratch + plan + content)
    }

    /// A clip path on a layer: a layer-sized pixmap and the alpha mask made
    /// of it, beside what its children take and then its own clip path.
    fn clip(
        &mut self,
        clip: &usvg::ClipPath,
        ts: Transform,
        layer: f64,
        clamp: Clamp,
    ) -> Option<f64> {
        let children = self.clipped(clip.root(), ts.pre_concat(clip.transform()), layer, clamp)?;
        let nested = match clip.clip_path() {
            Some(clip) => self.clip(clip, ts, layer, clamp)?,
            None => 0.0,
        };
        Some(1.25 * layer + children.max(nested))
    }

    /// The children of a clip path: a group with a clip path of its own is
    /// drawn into a layer-sized pixmap and clipped there.
    fn clipped(
        &mut self,
        parent: &usvg::Group,
        ts: Transform,
        layer: f64,
        clamp: Clamp,
    ) -> Option<f64> {
        let mut peak = 0.0f64;
        for node in parent.children() {
            self.visit()?;
            let cost = match node {
                usvg::Node::Group(group) => {
                    let ts = ts.pre_concat(group.transform());
                    let children = self.clipped(group, ts, layer, clamp)?;
                    match group.clip_path() {
                        Some(clip) => layer + children.max(self.clip(clip, ts, layer, clamp)?),
                        None => children,
                    }
                }
                usvg::Node::Path(path) => self.paints(path, ts, clamp)?,
                usvg::Node::Text(text) => self.clipped(text.flattened(), ts, layer, clamp)?,
                usvg::Node::Image(image) => self.image(image)?,
            };
            peak = peak.max(cost);
        }
        Some(peak)
    }

    /// A mask on a layer: a layer-sized pixmap, beside an alpha mask while
    /// its content draws into it, then its own mask, then the mask made of
    /// it.
    fn mask(&mut self, mask: &usvg::Mask, ts: Transform, layer: f64, clamp: Clamp) -> Option<f64> {
        if !mask.root().has_children() {
            return Some(0.0);
        }
        let content = self.nodes(mask.root(), ts, clamp)?;
        let nested = match mask.mask() {
            Some(mask) => self.mask(mask, ts, layer, clamp)?,
            None => 0.0,
        };
        Some(1.25 * layer + content.max(nested))
    }

    /// A path's fill and stroke: a pattern draws its content into a tile of
    /// its own, the pattern's box at the path's scale, and a gradient copies
    /// its stops.
    fn paints(&mut self, path: &usvg::Path, ts: Transform, clamp: Clamp) -> Option<f64> {
        let fill = path.fill().map(|fill| fill.paint());
        let stroke = path.stroke().map(|stroke| stroke.paint());
        let mut peak = 0.0f64;
        for paint in [fill, stroke].into_iter().flatten() {
            let pattern = match paint {
                usvg::Paint::Pattern(pattern) => pattern,
                usvg::Paint::LinearGradient(gradient) => {
                    peak = peak.max(self.stops(gradient)?);
                    continue;
                }
                usvg::Paint::RadialGradient(gradient) => {
                    peak = peak.max(self.stops(gradient)?);
                    continue;
                }
                usvg::Paint::Color(_) => continue,
            };
            let (sx, sy) = ts.pre_concat(pattern.transform()).get_scale();
            let rect = pattern.rect();
            let (w, h) = ((rect.width() * sx).round(), (rect.height() * sy).round());
            // resvg draws nothing of a tile smaller than a pixel.
            if w < 1.0 || h < 1.0 {
                continue;
            }
            let ts = Transform::from_scale(w / rect.width(), h / rect.height());
            let size = (f64::from(w), f64::from(h));
            let tile = size.0 * size.1;
            let clamp = Clamp {
                plain: size,
                ..clamp
            };
            let content = self.nodes(pattern.root(), ts, clamp)?;
            peak = peak.max(tile + content);
        }
        Some(peak)
    }

    /// A gradient's stops, copied a few times. In linear RGB resvg puts up to
    /// 255 more between two of them.
    fn stops(&mut self, gradient: &usvg::BaseGradient) -> Option<f64> {
        let stops = gradient.stops().len();
        let (work, pixels) = match gradient.color_interpolation() {
            usvg::ColorInterpolation::SRGB => (0, 64.0),
            usvg::ColorInterpolation::LinearRGB => (4, 4096.0),
        };
        self.charge(stops.saturating_mul(work))?;
        Some(stops as f64 * pixels)
    }
}

/// A GIF's first frame as resvg decodes it: the frame's Image Descriptor size
/// (not the logical screen `imagesize` reads), whose RGBA frame, indexed
/// buffer and resvg's pixmap are alive together (9 bytes a pixel, 2.25 layer
/// pixels).
fn gif_area(data: &[u8]) -> Option<f64> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options.read_info(std::io::Cursor::new(data)).ok()?;
    let frame = decoder.next_frame_info().ok()??;
    Some(f64::from(frame.width) * f64::from(frame.height) * 9.0 / 4.0)
}
