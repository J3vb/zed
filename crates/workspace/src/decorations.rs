use super::ui;
use gpui::{
    App, Bounds, Corners, CursorStyle, Decorations, HitboxBehavior, Hsla, MouseButton, Point,
    ResizeEdge, Size, Stateful, Tiling, canvas, point, size, transparent_black,
};
use ui::Window;
use ui::prelude::*;

/// Add client-side decorations (rounded corners, shadows, resize handling) when
/// appropriate.
pub fn client_side_decorations(
    element: impl IntoElement,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    client_side_decorations_with_rounded_corners(
        element,
        Corners {
            top_left: true,
            top_right: true,
            bottom_right: true,
            bottom_left: true,
        },
        window,
        cx,
    )
}

pub(crate) fn client_side_decorations_with_rounded_corners(
    element: impl IntoElement,
    rounded_corners: Corners<bool>,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let decorations = window.window_decorations();
    let is_resizable = window.is_resizable();
    let tiling = match decorations {
        Decorations::Server => Tiling::default(),
        Decorations::Client { tiling } => tiling,
    };
    let radius = |rounded| {
        if rounded {
            theme::CLIENT_SIDE_DECORATION_ROUNDING
        } else {
            px(0.0)
        }
    };
    let corner_radii = Corners {
        top_left: radius(rounded_corners.top_left && !tiling.top && !tiling.left),
        top_right: radius(rounded_corners.top_right && !tiling.top && !tiling.right),
        bottom_left: radius(rounded_corners.bottom_left && !tiling.bottom && !tiling.left),
        bottom_right: radius(rounded_corners.bottom_right && !tiling.bottom && !tiling.right),
    };

    match decorations {
        Decorations::Client { .. } => {
            window.set_client_inset(theme::CLIENT_SIDE_DECORATION_SHADOW);
            window.set_client_corner_radii(corner_radii);
        }
        Decorations::Server => {
            window.set_client_inset(px(0.0));
            window.set_client_corner_radii(Corners::default());
        }
    }

    div()
        .id("window-backdrop")
        .bg(transparent_black())
        .map(|div| match decorations {
            Decorations::Server => div,
            Decorations::Client { .. } => with_corner_radii(div, corner_radii)
                .when(!tiling.top, |div| {
                    div.pt(theme::CLIENT_SIDE_DECORATION_SHADOW)
                })
                .when(!tiling.bottom, |div| {
                    div.pb(theme::CLIENT_SIDE_DECORATION_SHADOW)
                })
                .when(!tiling.left, |div| {
                    div.pl(theme::CLIENT_SIDE_DECORATION_SHADOW)
                })
                .when(!tiling.right, |div| {
                    div.pr(theme::CLIENT_SIDE_DECORATION_SHADOW)
                })
                .when(is_resizable, |div| {
                    div.on_mouse_down(MouseButton::Left, move |e, window, _| {
                        let size = window.window_bounds().get_bounds().size;
                        let pos = e.position;

                        let edge = match resize_edge(
                            pos,
                            theme::CLIENT_SIDE_DECORATION_SHADOW,
                            size,
                            tiling,
                        ) {
                            Some(value) => value,
                            None => return,
                        };

                        window.start_window_resize(edge);
                    })
                }),
        })
        .size_full()
        .child(
            div()
                .cursor(CursorStyle::Arrow)
                .map(|div| match decorations {
                    Decorations::Server => div,
                    Decorations::Client { .. } => with_corner_radii(div, corner_radii)
                        .border_color(cx.theme().colors().border)
                        .when(!tiling.top, |div| {
                            div.border_t(theme::CLIENT_SIDE_DECORATION_BORDER)
                        })
                        .when(!tiling.bottom, |div| {
                            div.border_b(theme::CLIENT_SIDE_DECORATION_BORDER)
                        })
                        .when(!tiling.left, |div| {
                            div.border_l(theme::CLIENT_SIDE_DECORATION_BORDER)
                        })
                        .when(!tiling.right, |div| {
                            div.border_r(theme::CLIENT_SIDE_DECORATION_BORDER)
                        })
                        .when(!tiling.is_tiled(), |div| {
                            div.shadow(vec![
                                gpui::BoxShadow::new(
                                    px(0.),
                                    px(0.),
                                    Hsla {
                                        h: 0.,
                                        s: 0.,
                                        l: 0.,
                                        a: 0.4,
                                    },
                                )
                                .blur_radius(theme::CLIENT_SIDE_DECORATION_SHADOW / 2.),
                            ])
                        }),
                })
                .on_mouse_move(|_e, _, cx| {
                    cx.stop_propagation();
                })
                .size_full()
                .child(element),
        )
        .map(|div| match decorations {
            Decorations::Server => div,
            Decorations::Client { tiling, .. } if is_resizable => div.child(
                // Cursor requests are resolved against hitboxes on every mouse move, so each
                // resize region needs its own hitbox. Choosing one from the pointer position at
                // paint time leaves the cursor stale until the next frame, because moving the
                // pointer within the window does not necessarily invalidate it.
                canvas(
                    move |_bounds, window, _| {
                        let size = window.window_bounds().get_bounds().size;
                        resize_edge_regions(size, theme::CLIENT_SIDE_DECORATION_SHADOW, tiling)
                            .map(|(bounds, edge)| {
                                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                                (hitbox, resize_edge_cursor(edge))
                            })
                            .collect::<Vec<_>>()
                    },
                    |_bounds, resize_hitboxes, window, _| {
                        for (hitbox, cursor) in resize_hitboxes {
                            window.set_cursor_style(cursor, &hitbox);
                        }
                    },
                )
                .size_full()
                .absolute(),
            ),
            Decorations::Client { .. } => div,
        })
}

fn with_corner_radii<E: Styled>(element: E, corner_radii: Corners<Pixels>) -> E {
    element
        .rounded_tl(corner_radii.top_left)
        .rounded_tr(corner_radii.top_right)
        .rounded_bl(corner_radii.bottom_left)
        .rounded_br(corner_radii.bottom_right)
}

pub(super) fn resize_edge(
    pos: Point<Pixels>,
    shadow_size: Pixels,
    window_size: Size<Pixels>,
    tiling: Tiling,
) -> Option<ResizeEdge> {
    resize_edge_regions(window_size, shadow_size, tiling)
        .rfind(|(bounds, _)| bounds.contains(&pos))
        .map(|(_, edge)| edge)
}

fn resize_edge_cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// Regions are in hitbox registration order: the last match wins for both hover and drag.
fn resize_edge_regions(
    window_size: Size<Pixels>,
    shadow_size: Pixels,
    tiling: Tiling,
) -> impl DoubleEndedIterator<Item = (Bounds<Pixels>, ResizeEdge)> {
    [
        (ResizeEdge::Top, !tiling.top),
        (ResizeEdge::Bottom, !tiling.bottom),
        (ResizeEdge::Left, !tiling.left),
        (ResizeEdge::Right, !tiling.right),
        (ResizeEdge::TopLeft, !tiling.top),
        (ResizeEdge::TopRight, !tiling.top),
        (ResizeEdge::BottomLeft, !tiling.bottom),
        (ResizeEdge::BottomRight, !tiling.bottom),
    ]
    .into_iter()
    .filter(|(_, enabled)| *enabled)
    .map(move |(edge, _)| (resize_edge_bounds(edge, window_size, shadow_size), edge))
}

fn resize_edge_bounds(
    edge: ResizeEdge,
    window_size: Size<Pixels>,
    shadow_size: Pixels,
) -> Bounds<Pixels> {
    let corner_size = size(shadow_size * 1.5, shadow_size * 1.5);
    match edge {
        ResizeEdge::Top => Bounds::new(Point::default(), size(window_size.width, shadow_size)),
        ResizeEdge::Bottom => Bounds::new(
            point(px(0.), window_size.height - shadow_size),
            size(window_size.width, shadow_size),
        ),
        ResizeEdge::Left => Bounds::new(Point::default(), size(shadow_size, window_size.height)),
        ResizeEdge::Right => Bounds::new(
            point(window_size.width - shadow_size, px(0.)),
            size(shadow_size, window_size.height),
        ),
        ResizeEdge::TopLeft => Bounds::new(Point::default(), corner_size),
        ResizeEdge::TopRight => Bounds::new(
            point(window_size.width - corner_size.width, px(0.)),
            corner_size,
        ),
        ResizeEdge::BottomLeft => Bounds::new(
            point(px(0.), window_size.height - corner_size.height),
            corner_size,
        ),
        ResizeEdge::BottomRight => Bounds::new(
            point(
                window_size.width - corner_size.width,
                window_size.height - corner_size.height,
            ),
            corner_size,
        ),
    }
}
