//! The exports window.

use super::{
    manager::{Export, ExportManager},
    queue::{ExportId, Status},
};
use crate::{
    dialog,
    editor::widgets::{self, TITLE_HEIGHT, icons},
    host,
    ui::{platform, window::background},
};
use gpui::{
    Bounds, BoxShadow, ClipboardItem, Context, Entity, ExternalDragPayload, FileDragPaths,
    FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, Render, RenderImage, Rgba,
    SharedString, Window, div, img, linear_color_stop, linear_gradient, prelude::*, px, rgb, rgba,
};
use gpui_component::{ActiveTheme, h_flex, native_menu::NativeMenu, tooltip::Tooltip, v_flex};
use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc};

/// Kap 3's CSS variables.
struct Colors {
    background: Rgba,
    row_hover: Rgba,
    row_divider: Rgba,
    thumbnail_overlay: Rgba,
    title: Rgba,
    subtitle: Rgba,
    disabled: Rgba,
    header: (Rgba, Rgba),
    header_shadows: [(f32, Rgba, bool); 2],
}

impl Colors {
    fn new(is_dark: bool) -> Self {
        if is_dark {
            Self {
                background: rgb(0x222222),
                row_hover: rgba(0xffffff1a),
                row_divider: rgba(0x00000033),
                thumbnail_overlay: rgba(0x00000033),
                title: rgb(0xffffff),
                subtitle: rgba(0xffffff99),
                disabled: rgb(0x666666),
                header: (rgba(0x444444cc), rgba(0x333333cc)),
                header_shadows: [(-1., rgba(0x60606033), true), (1., rgb(0x000000), false)],
            }
        } else {
            Self {
                background: rgb(0xffffff),
                row_hover: rgb(0xf9f9f9),
                row_divider: rgb(0xf1f1f1),
                thumbnail_overlay: rgba(0x00000066),
                title: rgb(0x000000),
                subtitle: rgb(0x606060),
                disabled: rgb(0xcccccc),
                header: (rgb(0xf9f9f9), rgb(0xf1f1f1)),
                header_shadows: [(1., rgb(0xdddddd), false), (1., rgb(0xffffff), true)],
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Operation {
    Retry,
    Copy,
    OpenOriginal,
    CopyError,
    Remove,
    RemoveFinished,
}

/// Picked in one of a row's menus.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = kap_exports, no_json)]
struct Choose(ExportId, Operation);

pub struct Exports {
    manager: Entity<ExportManager>,
    focus: FocusHandle,
}

/// What one line shows, copied so drawing it doesn't keep the manager borrowed.
struct Row {
    id: ExportId,
    status: Status,
    title: SharedString,
    subtitle: SharedString,
    fraction: f32,
    error: Option<SharedString>,
    thumbnail: Option<Arc<RenderImage>>,
    file: Option<PathBuf>,
}

impl Row {
    fn new(export: &Export, status: Status) -> Self {
        Self {
            id: export.id,
            status,
            title: export.title_with_format(),
            subtitle: match &export.error {
                Some(error) => {
                    // One line only.
                    let error = error.split_whitespace().collect::<Vec<_>>().join(" ");
                    format!("{} - {error}", export.message).into()
                }
                None => export.message.clone(),
            },
            fraction: export.fraction.unwrap_or(0.),
            error: export.error.clone(),
            thumbnail: export.thumbnail.clone(),
            file: export.output.as_ref().map(|output| output.file.clone()),
        }
    }
}

/// Shown under the pointer while a file is dragged.
pub struct Dragged(pub SharedString);

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(self.0.clone())
    }
}

/// Lets a dragged file be dropped into other apps.
#[expect(clippy::ptr_arg, reason = "GPUI passes the dragged value as it is")]
pub fn dragged_file(
    file: &PathBuf,
    _: &mut Window,
    _: &mut gpui::App,
) -> Option<ExternalDragPayload> {
    Some(ExternalDragPayload::Files(FileDragPaths::new([(
        file.clone(),
        false,
    )])))
}

pub fn copy_file<V: 'static>(file: PathBuf, window: &Window, cx: &mut Context<V>) {
    background(
        window,
        cx,
        move || platform::copy_file(&file),
        |_, result, _, cx| match result {
            Ok(()) => host::notify("Kap", "The file has been copied to the clipboard", cx),
            Err(error) => dialog::error("Could not copy the file.", error.to_string(), cx),
        },
    )
    .detach();
}

impl Exports {
    pub fn new(
        manager: Entity<ExportManager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&manager, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { manager, focus }
    }

    fn choose(
        &mut self,
        Choose(id, operation): &Choose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = *id;
        let find = |cx: &gpui::App| {
            let exports = self.manager.read(cx).exports();
            let export = exports.iter().find(|export| export.id == id)?;
            Some((
                export.request.options.input.clone(),
                export.request.title.clone(),
                export.output.as_ref().map(|output| output.file.clone()),
                export.error.clone(),
            ))
        };
        let Some((input, title, output, error)) = find(cx) else {
            return;
        };
        match operation {
            Operation::Retry => self.manager.update(cx, |manager, cx| manager.retry(id, cx)),
            Operation::Copy => {
                if let Some(file) = output {
                    copy_file(file, window, cx);
                }
            }
            Operation::OpenOriginal => crate::editor::open(input, Some(title), cx),
            Operation::CopyError => {
                if let Some(error) = error {
                    cx.write_to_clipboard(ClipboardItem::new_string(error.to_string()));
                }
            }
            Operation::Remove => self
                .manager
                .update(cx, |manager, cx| manager.remove(id, cx)),
            Operation::RemoveFinished => self.manager.update(cx, |manager, cx| {
                let ids: Vec<_> = manager.exports().iter().map(|export| export.id).collect();
                for id in ids {
                    // Running exports stay.
                    manager.remove(id, cx);
                }
            }),
        }
    }

    fn row(&self, data: Row, colors: &Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let Row {
            id,
            status,
            title,
            subtitle,
            fraction,
            error,
            thumbnail,
            file,
        } = data;
        let (can_copy, can_retry, has_error) =
            (file.is_some(), status.can_retry(), error.is_some());
        let row_hover = colors.row_hover;
        let icon_bounds = Rc::new(Cell::new(Bounds::default()));

        let middle = || h_flex().absolute().inset_0().justify_center();
        let icon = middle()
            .id(("icon", id))
            .invisible()
            .group_hover("export", |icon| icon.visible())
            .child(
                div()
                    .relative()
                    .size(px(24.))
                    .child(widgets::measure(icon_bounds.clone()))
                    .child(widgets::icon(
                        if status.is_active() {
                            icons::CANCEL
                        } else {
                            icons::MORE
                        },
                        24.,
                        gpui::white(),
                    )),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if status.is_active() {
                    this.manager
                        .update(cx, |manager, cx| manager.cancel(id, cx));
                } else {
                    row_menu(id, can_retry, can_copy).show(
                        icon_bounds.get().bottom_left(),
                        window,
                        cx,
                    );
                }
            }));
        let progress = middle()
            .group_hover("export", |progress| progress.invisible())
            .child(if fraction == 0. {
                widgets::spinner(("spinner", id), 24.).into_any_element()
            } else {
                widgets::progress_circle(24., fraction).into_any_element()
            });

        h_flex()
            .id(("export", id))
            .group("export")
            .h(px(80.))
            .flex_shrink_0()
            .p(px(16.))
            .border_b_1()
            .border_color(colors.row_divider)
            .hover(move |row| row.bg(row_hover))
            .child(
                div()
                    .relative()
                    .size(px(48.))
                    .flex_shrink_0()
                    .mr(px(16.))
                    .rounded(px(4.))
                    .overflow_hidden()
                    .children(thumbnail.map(|image| {
                        img(image)
                            .size_full()
                            .rounded(px(4.))
                            .object_fit(ObjectFit::Cover)
                    }))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(4.))
                            .bg(colors.thumbnail_overlay),
                    )
                    .when(status.is_active(), |thumbnail| thumbnail.child(progress))
                    .child(icon),
            )
            .child(
                v_flex()
                    .id(("details", id))
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .line_height(px(15.))
                    .child(
                        div()
                            .truncate()
                            .text_color(if can_copy {
                                colors.title
                            } else {
                                colors.disabled
                            })
                            .child(title.clone()),
                    )
                    .child(div().truncate().text_color(colors.subtitle).child(subtitle))
                    .when_some(error, |details, error| {
                        details.tooltip(move |window, cx| {
                            Tooltip::new(error.clone()).build(window, cx)
                        })
                    }),
            )
            // What Kap 3 has no place for, so its own menu stays as it was.
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, window, cx| {
                    more_menu(id, status.is_active(), has_error).show(event.position, window, cx);
                },
            )
            .when_some(file, |row, file| {
                let reveal = file.clone();
                row.on_click(move |_, _, cx| cx.reveal_path(&reveal))
                    .on_drag(file, move |_, _, _, cx| {
                        let title = title.clone();
                        cx.new(|_| Dragged(title))
                    })
                    .external_drag_payload(dragged_file)
            })
    }
}

fn row_menu(id: ExportId, can_retry: bool, can_copy: bool) -> NativeMenu {
    let item = |operation| Box::new(Choose(id, operation));
    let mut menu = NativeMenu::new();
    if can_retry {
        menu = menu.menu("Retry", item(Operation::Retry)).separator();
    }
    if can_copy {
        menu = menu.menu("Copy", item(Operation::Copy)).separator();
    }
    menu.menu("Open Original", item(Operation::OpenOriginal))
}

fn more_menu(id: ExportId, is_active: bool, has_error: bool) -> NativeMenu {
    let item = |operation| Box::new(Choose(id, operation));
    let mut menu = NativeMenu::new();
    if has_error {
        menu = menu
            .menu("Copy Error", item(Operation::CopyError))
            .separator();
    }
    menu.menu_with_disabled("Remove from List", is_active, item(Operation::Remove))
        .menu("Remove All Finished", item(Operation::RemoveFinished))
}

impl Render for Exports {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx.theme().is_dark());
        let manager = self.manager.read(cx);
        let rows: Vec<Row> = manager
            .exports()
            .iter()
            .map(|export| Row::new(export, manager.status(export.id)))
            .collect();
        let is_empty = rows.is_empty();
        let rows: Vec<_> = rows
            .into_iter()
            .map(|row| self.row(row, &colors, cx))
            .collect();
        let shadows = colors.header_shadows.map(|(y, color, inset)| {
            let shadow = BoxShadow::new(px(0.), px(y), color.into());
            if inset { shadow.inset() } else { shadow }
        });
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::choose))
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .bg(colors.background)
            .child(
                v_flex()
                    .id("list")
                    .absolute()
                    .top(TITLE_HEIGHT)
                    .bottom_0()
                    .w_full()
                    .overflow_y_scroll()
                    .children(rows)
                    // Kap 3 doesn't open this window before the first export.
                    .when(is_empty, |list| {
                        list.child(
                            h_flex()
                                .size_full()
                                .justify_center()
                                .text_size(px(12.))
                                .text_color(colors.subtitle)
                                .child("Nothing exported yet"),
                        )
                    }),
            )
            // After the list, which its shadow falls on.
            .child(
                h_flex()
                    .absolute()
                    .top_0()
                    .w_full()
                    .h(TITLE_HEIGHT)
                    .justify_center()
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(colors.header.0, 0.),
                        linear_color_stop(colors.header.1, 1.),
                    ))
                    .shadow(shadows.to_vec())
                    .text_size(px(14.))
                    .line_height(TITLE_HEIGHT)
                    .text_color(colors.subtitle)
                    .child("Exports"),
            )
    }
}
