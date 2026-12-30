/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicBool, Ordering},
};

static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = usvg::fontdb::Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
});

pub(super) fn image(svg: &str, reject_omitted_images: bool) -> Result<String, String> {
    if FONTS.is_empty() {
        return Err("No local fonts are available for diagram labels".into());
    }
    let outlined = outline_with_fonts(svg, FONTS.clone(), reject_omitted_images)?;
    Ok(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(outlined)
    ))
}

fn outline_with_fonts(
    svg: &str,
    fonts: Arc<usvg::fontdb::Database>,
    reject_omitted_images: bool,
) -> Result<String, String> {
    let omitted_image = AtomicBool::new(false);
    let omit_image = || {
        omitted_image.store(true, Ordering::Relaxed);
        None
    };
    let options = usvg::Options {
        font_family: fonts
            .family_name(&usvg::fontdb::Family::SansSerif)
            .to_owned(),
        font_size: 16.0,
        fontdb: fonts,
        // Diagram sources must never cause filesystem or network image reads.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| omit_image()),
            resolve_string: Box::new(|_, _| omit_image()),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(svg, &options).map_err(|error| error.to_string())?;
    if reject_omitted_images && omitted_image.load(Ordering::Relaxed) {
        return Err("svg_image_omitted".into());
    }
    Ok(tree.to_string(&usvg::WriteOptions::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_preview_rejects_images_dropped_by_the_offline_renderer() {
        let fonts = Arc::new(usvg::fontdb::Database::new());
        let render = |body: &str, reject_omitted_images| {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">{body}</svg>"#
            );
            outline_with_fonts(&svg, Arc::clone(&fonts), reject_omitted_images)
        };
        let png = r#"<image width="64" height="64" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"/>"#;
        let rect = r#"<rect width="20" height="20"/>"#;
        let linked = r#"<image width="64" height="64" href="logo.png"/>"#;
        let mixed = format!("{rect}{png}");
        for body in [png, &mixed, linked] {
            assert_eq!(render(body, true).unwrap_err(), "svg_image_omitted");
        }
        let vector = render(rect, true).unwrap();
        let tree = usvg::Tree::from_str(&vector, &usvg::Options::default()).unwrap();
        assert!(tree.root().has_children());
        assert_eq!(render(&mixed, false).unwrap(), vector);
        assert_eq!(
            render(&format!("<defs>{linked}</defs>{rect}"), true).unwrap(),
            vector
        );
        assert_ne!(render("<g>", true).unwrap_err(), "svg_image_omitted");
    }
}
