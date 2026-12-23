//! A plugin's settings, generated from the JSON Schema of its services.

use super::schema::{Kind, Property, color_value, display};
use crate::{
    state::AppState,
    ui::{
        catalog::Catalog,
        shortcut_input::{ShortcutChanged, ShortcutInput},
        window::background,
    },
};
use gpui::{Context, Entity, Render, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::{
    ActiveTheme, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    switch::Switch,
    v_flex,
};
use kap_plugins::PluginInfo;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};

struct Service {
    title: SharedString,
    description: Option<SharedString>,
    properties: Vec<Property>,
}

enum Control {
    Input(Entity<InputState>),
    Shortcut(Entity<ShortcutInput>),
    /// Drawn from the value alone.
    Plain,
}

pub struct ConfigForm {
    plugin: String,
    services: Vec<Service>,
    values: Map<String, Value>,
    controls: HashMap<String, Control>,
    errors: HashMap<String, SharedString>,
    load_error: Option<SharedString>,
    loaded: bool,
    /// Newest unsaved value per key. One writer at a time keeps the order.
    unsaved: BTreeMap<String, Value>,
    is_saving: bool,
}

impl ConfigForm {
    pub fn new(plugin: &PluginInfo, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = plugin
            .services
            .iter()
            .filter(|service| !service.config.is_empty())
            .map(|service| Service {
                title: service.title.clone().into(),
                description: service.config_description.clone().map(Into::into),
                properties: service
                    .config
                    .iter()
                    .map(|(key, schema)| Property::new(key, schema))
                    .collect(),
            })
            .collect();
        let plugins = AppState::global(cx).plugins.clone();
        let name = plugin.name.clone();
        background(
            window,
            cx,
            move || plugins.config(&name),
            |this: &mut Self, result, window, cx| {
                match result {
                    Ok(values) => this.values = values,
                    Err(error) => this.load_error = Some(error.to_string().into()),
                }
                this.build_controls(window, cx);
                this.loaded = true;
                cx.notify();
            },
        )
        .detach();
        Self {
            plugin: plugin.name.clone(),
            services,
            values: Map::new(),
            controls: HashMap::new(),
            errors: HashMap::new(),
            load_error: None,
            loaded: false,
            unsaved: BTreeMap::new(),
            is_saving: false,
        }
    }

    fn build_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Services of one plugin share a config, so the same key may appear twice.
        for property in self.services.iter().flat_map(|service| &service.properties) {
            let value = self.values.get(&property.key).or(property.default.as_ref());
            let property = property.clone();
            let control = match property.kind {
                Kind::Boolean | Kind::Choice(_) => Control::Plain,
                Kind::Hotkey => {
                    let input = cx.new(|cx| ShortcutInput::new(display(value), window, cx));
                    cx.subscribe(&input, {
                        let property = property.clone();
                        move |this, _, ShortcutChanged(value), cx| {
                            this.typed(&property, value, cx);
                        }
                    })
                    .detach();
                    Control::Shortcut(input)
                }
                Kind::Text | Kind::Number { .. } | Kind::Color => {
                    let placeholder = if property.kind == Kind::Color {
                        "#rrggbb"
                    } else {
                        ""
                    };
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(placeholder)
                            .default_value(display(value))
                    });
                    cx.subscribe(&input, {
                        let property = property.clone();
                        move |this, input, event, cx| {
                            if matches!(event, InputEvent::Change) {
                                let text = input.read(cx).value();
                                this.typed(&property, &text, cx);
                            }
                        }
                    })
                    .detach();
                    Control::Input(input)
                }
            };
            self.controls.insert(property.key, control);
        }
    }

    fn typed(&mut self, property: &Property, text: &str, cx: &mut Context<Self>) {
        match property.parse(text) {
            Ok(value) => self.set(property.key.clone(), value, cx),
            Err(error) => {
                // Don't let an older valid value be written after this.
                self.unsaved.remove(&property.key);
                self.errors.insert(property.key.clone(), error.into());
                cx.notify();
            }
        }
    }

    fn set(&mut self, key: String, value: Value, cx: &mut Context<Self>) {
        self.errors.remove(&key);
        self.values.insert(key.clone(), value.clone());
        self.unsaved.insert(key, value);
        self.save_next(cx);
        cx.notify();
    }

    fn save_next(&mut self, cx: &mut Context<Self>) {
        if self.is_saving {
            return;
        }
        let Some((key, value)) = self.unsaved.pop_first() else {
            Catalog::global(cx).update(cx, |catalog, cx| catalog.refresh(cx));
            return;
        };
        self.is_saving = true;
        let plugins = AppState::global(cx).plugins.clone();
        let (plugin, saved) = (self.plugin.clone(), key.clone());
        let work = cx.background_spawn(async move { plugins.set_config(&plugin, &saved, value) });
        // Holds the form until everything is written, even if its window closes.
        let form = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = work.await;
            form.update(cx, |this, cx| {
                this.is_saving = false;
                if let Err(error) = result
                    && !this.unsaved.contains_key(&key)
                {
                    this.errors.insert(key, error.to_string().into());
                }
                this.save_next(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn field(&self, property: &Property, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let key = property.key.clone();
        let value = self.values.get(&key).or(property.default.as_ref()).cloned();
        let error = self.errors.get(&key).cloned();
        let id: SharedString = format!("config-{key}").into();
        let control = match (&property.kind, self.controls.get(&key)) {
            (Kind::Boolean, _) => Switch::new(id)
                .checked(value.as_ref().and_then(Value::as_bool) == Some(true))
                .accessibility_label(property.title.clone())
                .on_change(cx.listener(move |this, on: &bool, _, cx| {
                    this.set(key.clone(), Value::Bool(*on), cx);
                }))
                .into_any_element(),
            (Kind::Choice(choices), _) => {
                let (this, choices) = (cx.weak_entity(), choices.clone());
                let label = value
                    .as_ref()
                    .map_or("Choose…".to_owned(), |value| display(Some(value)));
                Button::new(id)
                    .small()
                    .label(label)
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _, _| {
                        choices.iter().fold(menu, |menu, choice| {
                            let (this, key, choice) = (this.clone(), key.clone(), choice.clone());
                            menu.item(
                                PopupMenuItem::new(display(Some(&choice)))
                                    .checked(Some(&choice) == value.as_ref())
                                    .on_click(move |_, _, cx| {
                                        let _ = this.update(cx, |this, cx| {
                                            this.set(key.clone(), choice.clone(), cx);
                                        });
                                    }),
                            )
                        })
                    })
                    .into_any_element()
            }
            (kind, Some(Control::Input(input))) => {
                let color = (*kind == Kind::Color)
                    .then(|| color_value(&input.read(cx).value()))
                    .flatten();
                h_flex()
                    .gap_2()
                    .when(*kind == Kind::Color, |row| {
                        row.child(
                            div()
                                .size(px(24.))
                                .flex_shrink_0()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(cx.theme().border)
                                .when_some(color, |swatch, color| swatch.bg(rgb(color))),
                        )
                    })
                    .child(Input::new(input).small().aria_label(property.title.clone()))
                    .into_any_element()
            }
            (_, Some(Control::Shortcut(input))) => input.clone().into_any_element(),
            _ => div().into_any_element(),
        };
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .text_sm()
                    .child(property.title.clone())
                    .when(property.required, |title| {
                        title.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Required"),
                        )
                    }),
            )
            .children(property.description.clone().map(|text| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(text)
            }))
            .child(control)
            .children(error.map(|error| div().text_xs().text_color(cx.theme().danger).child(error)))
    }
}

impl Render for ConfigForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut form = v_flex().w_full().p_3().gap_4().rounded(cx.theme().radius);
        form = form.bg(cx.theme().muted.opacity(0.5));
        if !self.loaded {
            return form.child(div().text_sm().child("Loading…"));
        }
        if let Some(error) = &self.load_error {
            form = form.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(error.clone()),
            );
        }
        let show_titles = self.services.len() > 1;
        for service in &self.services {
            let fields: Vec<_> = service
                .properties
                .iter()
                .map(|property| self.field(property, cx))
                .collect();
            form = form.child(
                v_flex()
                    .gap_3()
                    .when(show_titles, |section| {
                        section.child(div().text_sm().font_semibold().child(service.title.clone()))
                    })
                    .children(service.description.clone().map(|text| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(text)
                    }))
                    .children(fields),
            );
        }
        let plugins = AppState::global(cx).plugins.clone();
        let plugin = self.plugin.clone();
        form.child(
            h_flex().child(
                Button::new("config-file")
                    .link()
                    .xsmall()
                    .label("Show config file")
                    .on_click(move |_, _, cx| cx.reveal_path(&plugins.config_file(&plugin))),
            ),
        )
    }
}
