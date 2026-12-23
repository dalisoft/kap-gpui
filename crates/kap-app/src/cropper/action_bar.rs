//! The floating bar with the record button, laid out like the one of Kap 3.
use super::{
    choose_app,
    geometry::{Area, Pos, RATIOS, Ratio, pos},
    overlay::Overlay,
    widgets::{ICON_SIZE, Palette, icon_button, icons, record_button},
};
use crate::commands::{self, Command, Entry};
use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, Focusable as _, MouseButton, MouseDownEvent,
    SharedString, Window, div, point, prelude::*, px, svg,
};
use gpui_component::input::{Input, InputState};

pub const SIZE: Area = Area {
    width: 464.,
    height: 64.,
};
/// The free space on each side of the record button.
const SIDE: f32 = 200.;
/// Where the icons are in their side of the bar.
const CROP_X: f32 = 32.;
const APPS_X: f32 = 120.;
const FULLSCREEN_X: f32 = 56.;
const MORE_X: f32 = 144.;
const ICON_Y: f32 = 20.;

pub fn default_position(screen: Area) -> Pos {
    pos(
        ((screen.width - SIZE.width) / 2.).max(0.).round(),
        (screen.height * 0.8)
            .ceil()
            .min(screen.height - SIZE.height)
            .max(0.),
    )
}

pub fn render(this: &Overlay, window: &mut Window, cx: &mut Context<Overlay>) -> impl IntoElement {
    let palette = Palette::of(window);
    let (left, right) = if this.advanced {
        size_controls(this, palette, window, cx)
    } else {
        main_controls(this, palette, cx)
    };
    div()
        .id("action-bar")
        .absolute()
        .left(px(this.bar.x as f32))
        .top(px(this.bar.y as f32))
        .w(px(SIZE.width as f32))
        .h(px(SIZE.height as f32))
        .rounded(px(4.))
        .bg(palette.bar)
        .shadow(palette.shadow())
        .text_color(palette.text)
        .text_size(px(12.))
        // Keeps the overlay below from starting a selection.
        .occlude()
        .cursor_default()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.grab_bar(event);
                cx.stop_propagation();
            }),
        )
        // On top of the background, so the contents keep their places.
        .children(palette.bar_border.map(|color| {
            div()
                .absolute()
                .inset_0()
                .rounded(px(4.))
                .border_1()
                .border_color(color)
        }))
        .child(
            div()
                .size_full()
                .flex()
                .items_center()
                .child(left)
                .child(
                    div()
                        .size(px(64.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(record_button(
                            this.selection.rect.is_some(),
                            cx.listener(|this, _, _, cx| this.record(cx)),
                        )),
                )
                .child(right),
        )
}

fn side() -> Div {
    div().relative().flex_none().w(px(SIDE)).h_full()
}

fn icon_at(x: f32, button: impl IntoElement) -> Div {
    div().absolute().left(px(x)).top(px(ICON_Y)).child(button)
}

fn main_controls(this: &Overlay, palette: Palette, cx: &mut Context<Overlay>) -> (Div, Div) {
    let fullscreen = this.selection.is_fullscreen();
    let selected = this.selected_app.clone();
    // Below the icon, wherever it was clicked.
    let below_apps = point(
        px(this.bar.x as f32 + APPS_X),
        px(this.bar.y as f32 + ICON_Y + ICON_SIZE),
    );
    let left = side()
        .child(icon_at(
            CROP_X,
            icon_button(
                "size",
                icons::CROP,
                false,
                palette,
                cx.listener(|this, _, window, cx| {
                    if !this.selection.is_fullscreen() {
                        this.toggle_advanced(window, cx);
                    }
                }),
            ),
        ))
        .child(icon_at(
            APPS_X,
            icon_button(
                "apps",
                icons::APPLICATIONS,
                selected.is_some(),
                palette,
                move |_, window, cx| choose_app(selected.clone(), below_apps, window, cx),
            ),
        ));
    let right = side()
        .child(icon_at(
            FULLSCREEN_X,
            icon_button(
                "fullscreen",
                if fullscreen {
                    icons::EXIT_FULLSCREEN
                } else {
                    icons::FULLSCREEN
                },
                fullscreen,
                palette,
                cx.listener(|this, _, window, cx| {
                    this.edit(window, cx, |selection| selection.toggle_fullscreen());
                }),
            ),
        ))
        .child(icon_at(MORE_X, more_button(palette)));
    (left, right)
}

/// Opens the same menu as the tray icon.
pub fn more_button(palette: Palette) -> impl IntoElement {
    icon_button(
        "more",
        icons::MORE,
        false,
        palette,
        |event: &ClickEvent, window, cx| {
            let menu = commands::settings_menu(cx);
            commands::show_menu(menu, None, event.position(), window, cx);
        },
    )
}

fn ratio_menu(ratio: Ratio) -> (Vec<Entry>, usize) {
    let selected = RATIOS.iter().position(|preset| *preset == ratio);
    let mut entries: Vec<_> = RATIOS
        .into_iter()
        .map(|preset| {
            Entry::check(
                preset.to_string(),
                preset == ratio,
                Command::SetRatio(preset.0, preset.1),
            )
        })
        .collect();
    entries.push(match selected {
        Some(_) => Entry::Status("Custom".into()),
        None => Entry::check(
            format!("Custom {ratio}"),
            true,
            Command::SetRatio(ratio.0, ratio.1),
        ),
    });
    (entries, selected.unwrap_or(RATIOS.len()))
}

fn size_controls(
    this: &Overlay,
    palette: Palette,
    window: &Window,
    cx: &mut Context<Overlay>,
) -> (Div, Div) {
    let ratio = this.selection.ratio;
    let locked = this.selection.locked;
    let over_select = point(px(this.bar.x as f32 + 56.), px(this.bar.y as f32 + 22.));
    let row = || side().flex().items_center().px(px(8.));
    let boxed = |button: AnyElement, active: bool| {
        div()
            .flex_none()
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .border_color(palette.field_border)
            .bg(if active {
                palette.button_active
            } else {
                palette.button
            })
            .child(button)
    };
    let left = row()
        .child(div().px(px(8.)).child(icon_button(
            "back",
            icons::BACK,
            false,
            palette,
            cx.listener(|this, _, window, cx| this.toggle_advanced(window, cx)),
        )))
        .child(
            div()
                .id("ratio")
                .flex_none()
                .w(px(96.))
                .h(px(32.))
                .mx(px(8.))
                .px(px(7.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .bg(palette.field)
                .border_1()
                .border_color(palette.field_border)
                .hover(|style| style.border_color(palette.field_border_hover))
                .child(
                    div()
                        .flex_none()
                        .w(px(64.))
                        .line_height(px(16.))
                        .child(SharedString::from(ratio.to_string())),
                )
                .child(
                    svg()
                        .flex_none()
                        .data(icons::DROPDOWN)
                        .size(px(18.))
                        .text_color(palette.icon),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    let (entries, selected) = ratio_menu(ratio);
                    commands::show_menu(entries, Some(selected), over_select, window, cx);
                }),
        )
        .child(boxed(
            icon_button(
                "lock",
                icons::LINK,
                locked,
                palette,
                cx.listener(|this, _, window, cx| {
                    this.edit(window, cx, |selection| selection.toggle_lock());
                }),
            )
            .into_any_element(),
            locked,
        ));
    let field = |input: &Entity<InputState>, id: &'static str| {
        let focused = input.focus_handle(cx).is_focused(window);
        div()
            .id(id)
            .flex_none()
            .w(px(64.))
            .h(px(32.))
            .mr(px(8.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .bg(palette.field)
            .border_1()
            .border_color(if focused {
                palette.field_border_focus
            } else {
                palette.field_border
            })
            .when(!focused, |field| {
                field.hover(|style| style.border_color(palette.field_border_hover))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Input::new(input)
                    .appearance(false)
                    .px(px(7.))
                    .text_size(px(12.))
                    .text_color(palette.text),
            )
    };
    let right = row()
        .child(field(&this.width, "width"))
        .child(
            boxed(
                icon_button(
                    "swap",
                    icons::SWAP,
                    false,
                    palette,
                    cx.listener(|this, _, window, cx| {
                        this.edit(window, cx, |selection| selection.swap());
                    }),
                )
                .into_any_element(),
                false,
            )
            .mr(px(8.)),
        )
        .child(field(&this.height, "height"));
    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unusual_ratios_are_listed_as_custom() {
        let (entries, selected) = ratio_menu(Ratio(4, 3));
        assert_eq!((entries.len(), selected), (7, 3));
        assert_eq!(entries[6], Entry::Status("Custom".into()));
        let (entries, selected) = ratio_menu(Ratio(7, 3));
        assert_eq!(selected, 6);
        assert_eq!(
            entries[6],
            Entry::check("Custom 7:3", true, Command::SetRatio(7, 3))
        );
    }
}
