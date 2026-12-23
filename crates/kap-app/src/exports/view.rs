//! The exports window.

use super::{
    manager::{Export, ExportManager},
    queue::{ExportId, Status},
};
use crate::ui::{
    format, platform,
    window::{TITLE_HEIGHT, background},
};
use gpui::{
    Context, Entity, ExternalDragPayload, FileDragPaths, FocusHandle, KeyDownEvent, ObjectFit,
    Render, RenderImage, SharedString, Window, div, img, prelude::*, px,
};
use gpui_component::{
    ActiveTheme, Disableable, IconName, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    menu::{DropdownMenu, PopupMenuItem},
    notification::Notification,
    progress::Progress,
    v_flex,
};
use std::{collections::HashSet, path::PathBuf, sync::Arc};

pub struct Exports {
    manager: Entity<ExportManager>,
    focus: FocusHandle,
    expanded: HashSet<ExportId>,
}

/// What one line shows, copied so drawing it doesn't keep the manager borrowed.
struct Row {
    id: ExportId,
    status: Status,
    name: SharedString,
    detail: SharedString,
    message: SharedString,
    fraction: Option<f32>,
    error: Option<SharedString>,
    thumbnail: Option<Arc<RenderImage>>,
    file: Option<PathBuf>,
    input: PathBuf,
    title: String,
}

impl Row {
    fn new(export: &Export, status: Status) -> Self {
        let options = &export.request.options;
        let mut detail = format!(
            "{} × {} at {} FPS",
            options.width, options.height, options.fps
        );
        if let Some(output) = &export.output {
            detail = format!("{} · {detail}", format::bytes(output.bytes));
        }
        Self {
            id: export.id,
            status,
            name: export.file_name().into(),
            detail: detail.into(),
            message: export.message.clone(),
            fraction: export.fraction,
            error: export.error.clone(),
            thumbnail: export.thumbnail.clone(),
            file: export.output.as_ref().map(|output| output.file.clone()),
            input: options.input.clone(),
            title: export.request.title.clone(),
        }
    }
}

/// Shown under the pointer while a file is dragged.
struct Dragged(SharedString);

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

impl Exports {
    pub fn new(
        manager: Entity<ExportManager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&manager, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            manager,
            focus,
            expanded: HashSet::new(),
        }
    }

    fn copy(&mut self, file: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        background(
            window,
            cx,
            move || platform::copy_file(&file),
            |_, result, window, cx| {
                window.push_notification(
                    match result {
                        Ok(()) => Notification::success("Copied to the clipboard"),
                        Err(error) => Notification::error(error.to_string()),
                    },
                    cx,
                );
            },
        )
        .detach();
    }

    fn menu(&self, row: &Row, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (id, status) = (row.id, row.status);
        let (this, manager) = (cx.weak_entity(), self.manager.clone());
        let (file, input, title) = (row.file.clone(), row.input.clone(), row.title.clone());
        Button::new(("menu", id))
            .ghost()
            .small()
            .icon(IconName::Ellipsis)
            .accessibility_label("Actions")
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
                if status.can_retry() {
                    let manager = manager.clone();
                    menu = menu.item(PopupMenuItem::new("Retry").on_click(move |_, _, cx| {
                        manager.update(cx, |manager, cx| manager.retry(id, cx));
                    }));
                }
                if let Some(file) = &file {
                    let (reveal, copy, this) = (file.clone(), file.clone(), this.clone());
                    menu = menu
                        .item(
                            PopupMenuItem::new("Show in Folder")
                                .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                        )
                        .item(
                            PopupMenuItem::new("Copy File").on_click(move |_, window, cx| {
                                let _ =
                                    this.update(cx, |this, cx| this.copy(copy.clone(), window, cx));
                            }),
                        );
                }
                let (input, title, manager) = (input.clone(), title.clone(), manager.clone());
                menu = menu.item(
                    PopupMenuItem::new("Open in Editor").on_click(move |_, _, cx| {
                        crate::editor::open(input.clone(), Some(title.clone()), cx)
                    }),
                );
                if !status.is_active() {
                    menu = menu
                        .separator()
                        .item(
                            PopupMenuItem::new("Remove from List").on_click(move |_, _, cx| {
                                manager.update(cx, |manager, cx| manager.remove(id, cx));
                            }),
                        );
                }
                menu
            })
    }

    fn row(&self, data: Row, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let menu = self.menu(&data, cx);
        let Row {
            id,
            status,
            name,
            detail,
            message,
            fraction,
            error,
            thumbnail,
            file,
            ..
        } = data;
        let expanded = self.expanded.contains(&id);
        let theme = cx.theme();
        let failed = status == Status::Failed;

        v_flex()
            .id(("export", id))
            .px_3()
            .py_2()
            .gap_1p5()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .id(("file", id))
                            .flex_1()
                            .min_w_0()
                            .gap_3()
                            .child(
                                div()
                                    .w(px(72.))
                                    .h(px(48.))
                                    .flex_shrink_0()
                                    .rounded(px(4.))
                                    .overflow_hidden()
                                    .bg(theme.muted)
                                    .children(thumbnail.map(|image| {
                                        img(image).size_full().object_fit(ObjectFit::Cover)
                                    })),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(div().text_sm().truncate().child(name.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(if failed {
                                                theme.danger
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .child(message),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(theme.muted_foreground)
                                            .child(detail),
                                    ),
                            )
                            // The whole file area can be dragged into other apps or clicked.
                            .when_some(file, |row, file| {
                                let reveal = file.clone();
                                row.cursor_pointer()
                                    .on_click(move |_, _, cx| cx.reveal_path(&reveal))
                                    .on_drag(file, move |_, _, _, cx| {
                                        let name = name.clone();
                                        cx.new(|_| Dragged(name))
                                    })
                                    .external_drag_payload(|file: &PathBuf, _, _| {
                                        Some(ExternalDragPayload::Files(FileDragPaths::new([(
                                            file.clone(),
                                            false,
                                        )])))
                                    })
                            }),
                    )
                    .when(status.is_active(), |row| {
                        row.child(
                            Button::new(("cancel", id))
                                .ghost()
                                .small()
                                .icon(IconName::Close)
                                .tooltip("Cancel")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.manager
                                        .update(cx, |manager, cx| manager.cancel(id, cx));
                                })),
                        )
                    })
                    .child(menu),
            )
            .when(status == Status::Running, |row| {
                row.child(match fraction {
                    Some(fraction) => Progress::new(("progress", id)).value(fraction * 100.),
                    None => Progress::new(("progress", id)).loading(true),
                })
            })
            .when_some(error, |row, error| {
                let copied = error.clone();
                row.child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new(("details", id))
                                .link()
                                .xsmall()
                                .label(if expanded {
                                    "Hide details"
                                } else {
                                    "Show details"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.expanded.remove(&id) {
                                        this.expanded.insert(id);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(("copy-error", id))
                                .link()
                                .xsmall()
                                .label("Copy details")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        copied.to_string(),
                                    ));
                                }),
                        )
                        .child(
                            Button::new(("retry", id))
                                .link()
                                .xsmall()
                                .label("Retry")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.manager.update(cx, |manager, cx| manager.retry(id, cx));
                                })),
                        ),
                )
                .when(expanded, |row| {
                    row.child(
                        div()
                            .id(("error", id))
                            .max_h(px(160.))
                            .overflow_y_scroll()
                            .p_2()
                            .rounded(px(4.))
                            .bg(cx.theme().muted)
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(error),
                    )
                })
            })
    }
}

impl Render for Exports {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let manager = self.manager.read(cx);
        let rows: Vec<Row> = manager
            .exports()
            .iter()
            .map(|export| Row::new(export, manager.status(export.id)))
            .collect();
        let finished: Vec<ExportId> = rows
            .iter()
            .filter(|row| !row.status.is_active())
            .map(|row| row.id)
            .collect();
        let is_empty = rows.is_empty();
        let rows: Vec<_> = rows.into_iter().map(|row| self.row(row, cx)).collect();
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                h_flex()
                    .h(TITLE_HEIGHT)
                    .flex_shrink_0()
                    .px_3()
                    .when(cfg!(target_os = "macos"), |bar| bar.pl(px(76.)))
                    .justify_between()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().text_sm().font_semibold().child("Exports"))
                    .child(
                        Button::new("clear")
                            .ghost()
                            .xsmall()
                            .label("Clear Finished")
                            .disabled(finished.is_empty())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.manager.update(cx, |manager, cx| {
                                    for id in &finished {
                                        manager.remove(*id, cx);
                                    }
                                });
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    .when(is_empty, |list| {
                        list.child(
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child("Nothing exported yet"),
                        )
                    }),
            )
    }
}
