use nsh_dev::protocol::{ViewBoxShadow, ViewStyle};

pub(crate) fn snapshot(source: crate::screen::ViewStyle) -> ViewStyle {
    let mut style = ViewStyle::default();
    style.background_color = source.background_color;
    style.opacity = source.opacity;
    style.effective_opacity = source.effective_opacity;
    style.corner_radii = source.corner_radii.map(|radius| radius.0);
    style.border_widths = source.border_widths.map(|width| width.0);
    style.border_colors = source.border_colors;
    style
}

pub(crate) fn view_style(
    (source, shadows): (crate::screen::ViewStyle, &[nsh_core::BoxShadow]),
) -> ViewStyle {
    let mut style = snapshot(source);
    style.box_shadow = shadows
        .iter()
        .map(|shadow| {
            let mut layer = ViewBoxShadow::default();
            layer.x = shadow.offset_x.0;
            layer.y = shadow.offset_y.0;
            layer.blur = shadow.blur.0;
            layer.spread = shadow.spread.0;
            layer.color = shadow.color.0;
            layer.inset = shadow.inset;
            layer
        })
        .collect();
    style
}
