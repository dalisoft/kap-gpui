use super::{config_form::ConfigForm, *};
use crate::state;
use gpui::{AnyWindowHandle, TestAppContext, VisualTestContext};
use gpui_component::Root;
use kap_plugins::{PluginInfo, ServiceInfo, ServiceKind};

fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        state::init_for_test(cx);
    });
}

#[gpui::test]
fn opens_once_and_closes_with_escape(cx: &mut TestAppContext) {
    setup(cx);
    for _ in 0..2 {
        cx.update(open);
        cx.run_until_parked();
    }
    assert_eq!(cx.windows().len(), 1);
    let window = cx.windows()[0];
    let mut cx = VisualTestContext::from_window(window, cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui::test]
fn can_be_closed_from_elsewhere(cx: &mut TestAppContext) {
    setup(cx);
    cx.update(close);
    for _ in 0..2 {
        cx.update(open);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        cx.update(close);
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }
}

#[gpui::test]
fn draws_every_kind_of_setting(cx: &mut TestAppContext) {
    setup(cx);
    let schema = serde_json::json!([
        ["text", {"type": "string", "title": "Text"}],
        ["count", {"type": "number", "minimum": 1}],
        ["on", {"type": "boolean", "default": true}],
        ["choice", {"type": "string", "enum": ["a", "b"]}],
        ["color", {"type": "string", "customType": "hexColor"}],
        ["key", {"type": "string", "customType": "hotkey"}],
        ["broken", 5],
    ]);
    let config = serde_json::from_value(schema).unwrap();
    let plugin = PluginInfo {
        name: "kap-x".into(),
        pretty_name: "X".into(),
        version: "1.0.0".into(),
        description: String::new(),
        homepage: None,
        installed: true,
        latest_version: None,
        services: vec![ServiceInfo {
            kind: ServiceKind::Share,
            title: "Share".into(),
            formats: Vec::new(),
            config_description: None,
            config,
        }],
        problem: None,
    };
    let window = cx.add_window(|window, cx| {
        let form = cx.new(|cx| ConfigForm::new(&plugin, window, cx));
        Root::new(form, window, cx)
    });
    cx.run_until_parked();
    AnyWindowHandle::from(window)
        .update(cx, |_, window, _| window.refresh())
        .unwrap();
    cx.run_until_parked();
}
