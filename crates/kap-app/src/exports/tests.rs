use super::{
    pipeline::tests::{FakeEngine, options},
    queue::Status,
    *,
};
use crate::state;
use gpui::TestAppContext;

fn setup(engine: FakeEngine, cx: &mut TestAppContext) -> (Arc<FakeEngine>, Entity<ExportManager>) {
    let engine = Arc::new(engine);
    let manager = cx.update(|cx| {
        cx.set_app_identity("test", "Kap");
        gpui_component::init(cx);
        state::init_for_test(cx);
        let dir = cx.global::<state::TestFolder>().0.path().join("Kaptures");
        state::update_settings(cx, |settings| settings.kaptures_dir = dir);
        set_engine(engine.clone(), cx);
        manager(cx).unwrap()
    });
    (engine, manager)
}

fn request(title: &str) -> ExportRequest {
    ExportRequest {
        title: title.into(),
        options: options(std::path::Path::new("missing.mp4")),
        target: Target::SaveToDisk,
    }
}

#[gpui::test]
fn exports_finish_after_their_window_closed(cx: &mut TestAppContext) {
    let (engine, manager) = setup(FakeEngine::default(), cx);
    cx.update(open);
    cx.run_until_parked();
    let ids = cx.update(|cx| ["One", "Two"].map(|title| add(request(title), cx).unwrap()));
    assert!(cx.update(|cx| has_running(cx)));
    let window = cx.windows()[0];
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(engine.calls().len(), 2);
    cx.update(|cx| {
        assert!(!has_running(cx));
        let manager = manager.read(cx);
        for id in ids {
            assert_eq!(manager.status(id), Status::Completed);
        }
        for export in manager.exports() {
            assert!(export.output.as_ref().unwrap().file.is_file());
        }
    });
    assert_eq!(cx.shown_system_notifications().len(), 2);
}

#[gpui::test]
fn canceled_export_can_be_retried(cx: &mut TestAppContext) {
    let (_, manager) = setup(FakeEngine::default(), cx);
    let id = cx.update(|cx| {
        let id = add(request("One"), cx).unwrap();
        manager.update(cx, |manager, cx| manager.cancel(id, cx));
        id
    });
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(manager.read(cx).status(id), Status::Canceled);
        assert!(manager.read(cx).exports()[0].output.is_none());
        manager.update(cx, |manager, cx| manager.retry(id, cx));
    });
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(manager.read(cx).status(id), Status::Completed));
}

#[gpui::test]
fn failure_keeps_its_details_and_is_drawn(cx: &mut TestAppContext) {
    let engine = FakeEngine {
        fail_convert: true,
        ..Default::default()
    };
    let (_, manager) = setup(engine, cx);
    let id = cx.update(|cx| {
        open(cx);
        add(request("One"), cx).unwrap()
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let manager = manager.read(cx);
        assert_eq!(manager.status(id), Status::Failed);
        assert_eq!(manager.exports()[0].error.as_deref(), Some("no encoder"));
    });
}
