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
use std::sync::{Arc, LazyLock};

static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = usvg::fontdb::Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
});

pub(super) fn image(svg: &str) -> Result<String, String> {
    let outlined = outline_with_fonts(svg, FONTS.clone())?;
    Ok(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(outlined)
    ))
}

fn outline_with_fonts(svg: &str, fonts: Arc<usvg::fontdb::Database>) -> Result<String, String> {
    if fonts.is_empty() {
        return Err("No local fonts are available for diagram labels".into());
    }
    let options = usvg::Options {
        font_family: fonts
            .family_name(&usvg::fontdb::Family::SansSerif)
            .to_owned(),
        font_size: 16.0,
        fontdb: fonts,
        // Diagram sources must never cause filesystem or network image reads.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(svg, &options).map_err(|error| error.to_string())?;
    Ok(tree.to_string(&usvg::WriteOptions::default()))
}
