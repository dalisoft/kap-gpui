//! The original Kap's switch, button, select, row and tabs.

use super::{
    icons::icon,
    style::{Palette, palette},
};
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ClickEvent, Div, ElementId, FontWeight,
    InteractiveElement, Interactivity, Role, SharedString, Stateful, StyleRefinement, Toggled,
    Transformation, Window, div, percentage, prelude::*, px, relative,
};
use gpui_component::{Selectable, menu::DropdownMenu, tooltip::Tooltip};
use std::{rc::Rc, time::Duration};

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type OnToggle = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// How often a value changed since the element appeared, so only changes are animated.
fn changes<T: PartialEq + Clone + 'static>(
    key: ElementId,
    value: &T,
    window: &mut Window,
    cx: &mut App,
) -> (usize, T) {
    let state = window.use_keyed_state(key, cx, |_, _| (value.clone(), 0, value.clone()));
    state.update(cx, |(current, count, previous), _| {
        if current != value {
            *previous = std::mem::replace(current, value.clone());
            *count += 1;
        }
        (*count, previous.clone())
    })
}

fn ease_in_out(duration: u64) -> Animation {
    Animation::new(Duration::from_millis(duration)).with_easing(gpui::ease_in_out)
}

#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
    loading: bool,
    on_change: Option<OnToggle>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked: false,
            disabled: false,
            loading: false,
            on_change: None,
        }
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

/// Turns of the loading switch: two in the first half of 3 s, one in the second.
fn spin(t: f32) -> f32 {
    if t < 0.5 { t * 4. } else { 2. + (t - 0.5) * 2. }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = palette(cx);
        let (count, _) = changes(self.id.clone(), &self.checked, window, cx);
        // Offsets inside the border.
        let (on, off) = (px(27.), px(3.));
        let knob = div().absolute().size(px(16.)).rounded_full();
        let knob = if self.disabled {
            knob.top(px(2.))
                .border_1()
                .border_color(colors.switch_disabled)
        } else {
            knob.top(px(3.)).bg(if self.checked {
                colors.kap
            } else {
                colors.switch_off
            })
        };
        let knob = if self.loading {
            div().absolute().size(px(16.)).top(px(3.)).child(
                icon("spinner", px(16.))
                    .text_color(colors.kap)
                    .with_animation(
                        "spin",
                        Animation::new(Duration::from_secs(3)).repeat(),
                        |icon, t| {
                            icon.with_transformation(Transformation::rotate(percentage(
                                spin(t).fract(),
                            )))
                        },
                    ),
            )
        } else {
            knob
        };
        let target = if self.checked { on } else { off };
        let knob = if count == 0 {
            knob.left(target).into_any_element()
        } else {
            let from = if self.checked { off } else { on };
            knob.with_animation(("knob", count), ease_in_out(120), move |knob, t| {
                knob.left(from + (target - from) * t)
            })
            .into_any_element()
        };
        let (checked, disabled) = (self.checked, self.disabled);
        div()
            .id(self.id)
            .role(Role::Switch)
            .aria_label(self.label)
            .aria_toggled(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
            .relative()
            .flex_shrink_0()
            .w(px(48.))
            .h(px(24.))
            .rounded_full()
            .border_1()
            .border_color(colors.input_border)
            .bg(colors.input_bg)
            .shadow(colors.switch_shadow())
            .child(knob)
            .map(|switch| {
                if disabled {
                    switch.cursor_not_allowed()
                } else {
                    switch
                        .tab_index(0)
                        .focus(move |style| style.border_color(colors.kap))
                        .when_some(self.on_change, |switch, change| {
                            switch.on_click(move |_, window, cx| change(&!checked, window, cx))
                        })
                }
            })
    }
}

/// The small bordered button, such as "Choose".
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    disabled: bool,
    on_click: Option<OnClick>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: false,
            on_click: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = palette(cx);
        let disabled = self.disabled;
        div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.label.clone())
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .h(px(24.))
            .px(px(8.))
            .rounded(px(4.))
            .border_1()
            .border_color(colors.input_border)
            .bg(colors.input_bg)
            .text_size(px(12.))
            .line_height(px(22.))
            .font_weight(FontWeight::NORMAL)
            .text_color(colors.title)
            .whitespace_nowrap()
            .child(self.label)
            .map(|button| {
                if disabled {
                    button.opacity(0.5)
                } else {
                    button
                        .tab_index(0)
                        .hover(move |style| style.border_color(colors.input_hover))
                        .focus(move |style| style.border_color(colors.kap))
                        .when_some(self.on_click, |button, click| {
                            button.on_click(move |event, window, cx| click(event, window, cx))
                        })
                }
            })
    }
}

/// Lets any box open a menu.
#[derive(IntoElement)]
pub struct MenuTrigger {
    base: Stateful<Div>,
    selected: bool,
}

impl MenuTrigger {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: div().id(id),
            selected: false,
        }
    }

    /// What screen readers say about it.
    pub fn accessible(mut self, role: Role, label: impl Into<SharedString>) -> Self {
        self.base = self.base.role(role).aria_label(label.into());
        self
    }
}

impl Styled for MenuTrigger {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for MenuTrigger {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl ParentElement for MenuTrigger {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements);
    }
}

impl Selectable for MenuTrigger {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl DropdownMenu for MenuTrigger {}

impl RenderOnce for MenuTrigger {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.base
    }
}

/// The closed select: its value and an arrow. Add `.dropdown_menu(…)`. `full` is the wide one
/// of plugin settings.
pub fn select(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    full: bool,
    cx: &App,
) -> MenuTrigger {
    let colors = palette(cx);
    let label = label.into();
    MenuTrigger::new(id)
        .accessible(Role::ComboBox, label.clone())
        .tab_index(0)
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(if full { 32. } else { 24. }))
        .map(|select| {
            if full {
                select.w_full()
            } else {
                select.w(px(92.))
            }
        })
        .pr(px(32.))
        .rounded(px(4.))
        .border_1()
        .border_color(colors.input_border)
        .bg(colors.input_bg)
        .shadow(colors.input_shadow())
        .text_color(colors.title)
        .hover(move |style| style.border_color(colors.input_hover))
        .focus(move |style| style.border_color(colors.kap))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pl(px(8.))
                .text_size(px(12.))
                .line_height(px(22.))
                .truncate()
                .child(label),
        )
        .child(
            icon("dropdown-arrow", px(15.))
                .absolute()
                .right(px(8.))
                .top(relative(0.5))
                .mt(px(-9.5))
                .text_color(colors.icon),
        )
}

pub fn tooltip<E: StatefulInteractiveElement>(element: E, text: impl Into<SharedString>) -> E {
    let text = text.into();
    element.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
}

/// A settings row: title and description on the left, the control on the right.
#[derive(IntoElement, Default)]
pub struct Item {
    title: Option<AnyElement>,
    subtitle: Vec<AnyElement>,
    /// Followed by rows that belong to it: the divider is inset.
    parent: bool,
    small: bool,
    vertical: bool,
    last: bool,
    warning: Option<AnyElement>,
    control: Option<AnyElement>,
    errors: Vec<SharedString>,
    on_click: Option<(ElementId, OnClick)>,
}

impl Item {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl IntoElement) -> Self {
        self.title = Some(title.into_any_element());
        self
    }

    /// One line of the description; may be called again.
    pub fn subtitle(mut self, line: impl IntoElement) -> Self {
        self.subtitle.push(line.into_any_element());
        self
    }

    pub fn parent(mut self) -> Self {
        self.parent = true;
        self
    }

    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    pub fn vertical(mut self, vertical: bool) -> Self {
        self.vertical = vertical;
        self
    }

    pub fn last(mut self) -> Self {
        self.last = true;
        self
    }

    pub fn warning(mut self, warning: impl IntoElement) -> Self {
        self.warning = Some(warning.into_any_element());
        self
    }

    pub fn control(mut self, control: impl IntoElement) -> Self {
        self.control = Some(control.into_any_element());
        self
    }

    pub fn error(mut self, error: impl Into<SharedString>) -> Self {
        self.errors.push(error.into());
        self
    }

    /// Makes the whole row a link.
    pub fn on_click(
        mut self,
        id: impl Into<ElementId>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some((id.into(), Rc::new(handler)));
        self
    }
}

/// The text of a row's title.
pub fn row_title(colors: &Palette) -> Div {
    div()
        .flex()
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(colors.title)
}

impl RenderOnce for Item {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = palette(cx);
        let link = self.on_click.is_some();
        let vertical = self.vertical;
        let row = div()
            .flex()
            .map(|row| {
                if vertical {
                    row.flex_col()
                } else {
                    row.flex_row()
                }
            })
            .children(self.warning)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .map(|content| {
                        if vertical {
                            content
                        } else {
                            content.flex_1().min_w_0()
                        }
                    })
                    .children(self.title.map(|title| row_title(&colors).child(title)))
                    .child(
                        div()
                            .mt(px(4.))
                            .pr(px(16.))
                            .w_full()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(if link { colors.link } else { colors.subtitle })
                            .when(link, |text| text.font_weight(FontWeight::MEDIUM))
                            .children(self.subtitle),
                    ),
            )
            .children(self.control.map(|control| {
                div()
                    .flex()
                    .map(|input| {
                        if vertical {
                            input.flex_col().w_full()
                        } else {
                            input.items_center().ml(px(8.))
                        }
                    })
                    .child(control)
            }));
        let padding = if self.small || link { 16. } else { 32. };
        let container = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .py(px(padding))
            .map(|container| {
                if self.parent {
                    container.mx(px(16.))
                } else {
                    container.px(px(16.))
                }
            })
            .when(self.last, |container| container.mb(px(16.)))
            .border_b_1()
            .border_color(colors.divider)
            .child(row)
            .when(!self.errors.is_empty(), |container| {
                container.child(
                    div()
                        .pt(px(8.))
                        .text_size(px(12.))
                        .line_height(px(12.))
                        .text_color(colors.error)
                        .children(self.errors),
                )
            });
        match self.on_click {
            Some((id, click)) => container
                .id(id)
                .role(Role::Link)
                .cursor_pointer()
                .on_click(move |event, window, cx| click(event, window, cx))
                .into_any_element(),
            None => container.into_any_element(),
        }
    }
}

/// Underlined tabs, 64 px each. `height` is the whole strip.
pub fn tabs(
    id: impl Into<SharedString>,
    labels: &[SharedString],
    selected: usize,
    height: f32,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let colors = palette(cx);
    let on_select = Rc::new(on_select);
    let id = id.into();
    div()
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(height))
        .px(px(16.))
        .children(labels.iter().enumerate().map(|(index, label)| {
            let on_select = on_select.clone();
            let active = index == selected;
            div()
                .id(SharedString::from(format!("{id}:{index}")))
                .role(Role::Tab)
                .aria_label(label.clone())
                .aria_selected(active)
                .tab_index(0)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .w(px(64.))
                .h_full()
                .mr(px(16.))
                .border_b_2()
                .border_color(if active {
                    colors.kap.into()
                } else {
                    gpui::transparent_black()
                })
                .when(!active, |tab| {
                    tab.focus(|style| style.border_color(gpui::black().opacity(0.3)))
                })
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(colors.kap)
                .child(label.clone())
                .on_click(move |_, window, cx| on_select(index, window, cx))
        }))
}

/// The line under a row of tabs: a divider below and a highlight above.
pub fn tabs_edge(colors: &Palette) -> Div {
    div()
        .relative()
        .h(px(0.))
        .flex_shrink_0()
        .child(super::style::line(colors.divider).absolute().top_0())
}

/// Pages side by side, of which `selected` shows; changing it slides over in 0.3 s.
pub fn slider(
    id: impl Into<SharedString>,
    selected: usize,
    pages: Vec<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let id = id.into();
    let (count, previous) = changes(id.clone().into(), &selected, window, cx);
    let amount = pages.len() as f32;
    let strip = div()
        .absolute()
        .top_0()
        .bottom_0()
        .flex()
        .w(relative(amount))
        .children(pages.into_iter().map(|page| {
            div()
                .flex()
                .flex_col()
                .w(relative(1. / amount))
                .h_full()
                .min_h_0()
                .child(page)
        }));
    let target = selected as f32;
    let strip = if count == 0 {
        strip.left(relative(-target)).into_any_element()
    } else {
        let from = previous as f32;
        strip
            .with_animation(
                (SharedString::from(format!("{id}:slide")), count),
                ease_in_out(300),
                move |strip, t| strip.left(relative(-(from + (target - from) * t))),
            )
            .into_any_element()
    };
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(strip)
}
