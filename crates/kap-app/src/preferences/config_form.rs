//! A plugin's settings, generated from the JSON Schema of its services.

use super::schema::{Kind, Property, color_value, display};
use crate::{
    state::AppState,
    ui::{
        catalog::Catalog,
        controls::{self, Item, Switch},
        icons::icon,
        shortcut_input::{ShortcutChanged, ShortcutInput},
        style::{Palette, palette},
        window::background,
    },
};
use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, Render, SharedString, Window, div,
    prelude::*, px, rgb, rgba,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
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
    /// The plugin's page on the web.
    homepage: Option<String>,
    /// The service whose settings show.
    selected: usize,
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
                this.mark_missing();
                this.loaded = true;
                cx.notify();
            },
        )
        .detach();
        Self {
            plugin: plugin.name.clone(),
            homepage: plugin
                .homepage
                .clone()
                .filter(|url| url.starts_with("https://") || url.starts_with("http://")),
            selected: 0,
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
                    let mut text = display(value);
                    // The colour field has its swatch in place of the `#`.
                    if property.kind == Kind::Color {
                        text = text.trim_start_matches('#').to_owned();
                    }
                    let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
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

    /// Required settings without a value are wrong from the start.
    fn mark_missing(&mut self) {
        for property in self.services.iter().flat_map(|service| &service.properties) {
            let value = self.values.get(&property.key).or(property.default.as_ref());
            if property.required && display(value).is_empty() {
                self.errors
                    .insert(property.key.clone(), "This is required".into());
            }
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

    fn choices(
        &self,
        property: &Property,
        choices: &[Value],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let key = property.key.clone();
        let value = self.values.get(&key).or(property.default.as_ref()).cloned();
        let (this, choices) = (cx.weak_entity(), choices.to_vec());
        let label = value
            .as_ref()
            .map_or("Select".to_owned(), |value| display(Some(value)));
        controls::select(SharedString::from(format!("config-{key}")), label, true, cx)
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
    }

    /// A one line field. Colours are a short one with a swatch.
    fn text_field(
        input: &Entity<InputState>,
        property: &Property,
        failed: bool,
        colors: &Palette,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let is_color = property.kind == Kind::Color;
        let border = if focused {
            colors.kap
        } else if failed {
            rgba(0xff3b3033)
        } else {
            colors.input_border
        };
        let field = Input::new(input)
            .appearance(false)
            .aria_label(property.title.clone())
            .p_0()
            .text_size(px(12.))
            .text_color(colors.title);
        let frame = div()
            .flex()
            .items_center()
            .px(px(8.))
            .border_1()
            .border_color(border)
            .bg(colors.input_bg)
            .shadow(colors.input_shadow());
        if is_color {
            let color = color_value(&input.read(cx).value());
            return frame
                .h(px(24.))
                .rounded(px(4.))
                .child(
                    div()
                        .size(px(10.))
                        .flex_shrink_0()
                        .mr(px(8.))
                        .rounded(px(2.))
                        .when_some(color, |swatch, color| swatch.bg(rgb(color))),
                )
                .child(div().w(px(60.)).child(field))
                .into_any_element();
        }
        frame
            .w_full()
            .h(px(32.))
            .rounded(px(3.))
            .when(failed, |frame| frame.bg(rgba(0xff3b301a)))
            .child(field)
            .into_any_element()
    }

    fn field(&self, property: &Property, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = palette(cx);
        let key = property.key.clone();
        let value = self.values.get(&key).or(property.default.as_ref()).cloned();
        let error = self.errors.get(&key).cloned();
        let horizontal = matches!(property.kind, Kind::Boolean | Kind::Color);
        let control = match (&property.kind, self.controls.get(&key)) {
            (Kind::Boolean, _) => Switch::new(
                SharedString::from(format!("config-{key}")),
                property.title.clone(),
            )
            .checked(value.as_ref().and_then(Value::as_bool) == Some(true))
            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                this.set(key.clone(), Value::Bool(*on), cx);
            }))
            .into_any_element(),
            (Kind::Choice(choices), _) => div()
                .mt(px(8.))
                .w_full()
                .child(self.choices(property, choices, cx))
                .into_any_element(),
            (_, Some(Control::Input(input))) => {
                let field = Self::text_field(input, property, error.is_some(), &colors, window, cx);
                if horizontal {
                    field
                } else {
                    div().mt(px(8.)).w_full().child(field).into_any_element()
                }
            }
            (_, Some(Control::Shortcut(input))) => {
                div().mt(px(8.)).child(input.clone()).into_any_element()
            }
            _ => div().into_any_element(),
        };
        let item = Item::new()
            .small()
            .vertical(!horizontal)
            .title(property.title.clone())
            .control(control);
        let item = match &property.description {
            Some(text) => item.subtitle(text.clone()),
            None => item,
        };
        match error {
            Some(error) => item.error(error),
            None => item,
        }
        .into_any_element()
    }

    /// One service: what it says about itself, its settings and two links.
    fn page(&self, index: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = palette(cx);
        let service = self.services.get(index);
        let fields: Vec<_> = service
            .iter()
            .flat_map(|service| &service.properties)
            .map(|property| self.field(property, window, cx))
            .collect();
        let link_icon = |name: &str, size: f32| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .child(icon(name, px(size)).text_color(colors.kap))
        };
        let plugins = AppState::global(cx).plugins.clone();
        let plugin = self.plugin.clone();
        let config_file = Item::new()
            .subtitle("Open config file")
            .control(link_icon("open-config", 24.))
            .on_click("config-file", move |_, _, cx| {
                cx.reveal_path(&plugins.config_file(&plugin))
            });
        let config_file = match self.homepage {
            Some(_) => config_file,
            None => config_file.last(),
        };
        let homepage = self.homepage.clone().map(|url| {
            Item::new()
                .last()
                .subtitle("View plugin on GitHub")
                .control(link_icon("open-on-github", 20.))
                .on_click("homepage", move |_, _, cx| cx.open_url(&url))
        });
        div()
            .id(("service", index))
            .size_full()
            .overflow_y_scroll()
            .children(
                service
                    .and_then(|service| service.description.clone())
                    .map(|text| {
                        div()
                            .px(px(16.))
                            .pt(px(16.))
                            .text_color(colors.subtitle)
                            .child(text)
                    }),
            )
            .children(self.load_error.clone().map(|error| {
                div()
                    .px(px(16.))
                    .pt(px(16.))
                    .text_color(colors.error)
                    .child(error)
            }))
            .children(fields)
            .child(config_file)
            .children(homepage)
            .into_any_element()
    }
}

impl Render for ConfigForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().flex().flex_col().size_full();
        // Its settings come in a moment; the original shows nothing until then.
        if !self.loaded {
            return root;
        }
        let colors = palette(cx);
        let count = self.services.len().max(1);
        let pages: Vec<_> = (0..count)
            .map(|index| self.page(index, window, cx))
            .collect();
        let pages = controls::slider("services", self.selected, pages, window, cx);
        let root = if count > 1 {
            let titles: Vec<_> = self
                .services
                .iter()
                .map(|service| service.title.clone())
                .collect();
            let this = cx.weak_entity();
            let nav = controls::tabs(
                "service",
                &titles,
                self.selected,
                36.,
                move |index, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.selected = index;
                        cx.notify();
                    });
                },
                cx,
            )
            .child(crate::ui::style::line(rgb(0xffffff)).absolute().top_0());
            root.child(nav).child(controls::tabs_edge(&colors))
        } else {
            root
        };
        root.child(pages)
    }
}
