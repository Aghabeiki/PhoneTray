use super::jobs::Job;
use super::*;
use super::{About, ScreenChange};
pub(super) fn coordinator() -> (Coordinator, crate::test_scratch::Scratch) {
    let scratch = crate::test_scratch::Scratch::new("phone-tray-tagged-open");
    let root = scratch.path().to_path_buf();
    let paths = AppPaths {
        config_file: root.join("config/config.toml"),
        history_file: root.join("state/history.json"),
        cache_dir: root.join("cache"),
    };
    let (views, _) = watch::channel(Arc::new(View::default()));
    let coordinator = Coordinator::new(
        paths,
        Programs {
            adb: "/definitely-not-adb".into(),
            scrcpy: "/definitely-not-scrcpy".into(),
            helper: root.join("helper.jar"),
            update: None,
        },
        views,
    );
    (coordinator, scratch)
}

fn install_catalog(
    coordinator: &mut Coordinator,
    serial: &str,
    user: u32,
    generation: u64,
) -> RequestTag {
    let tag = RequestTag {
        serial: serial.into(),
        user: UserId(user),
        generation: Generation(generation),
    };
    coordinator.view.ready = true;
    coordinator.view.selected = Some(serial.into());
    coordinator.view.devices = vec![Device {
        serial: serial.into(),
        state: DeviceState::Authorized,
        model: Some(serial.into()),
        product: None,
        device: None,
        transport_id: None,
        hardware_id: None,
        connections: vec![serial.into()],
    }];
    coordinator.view.catalog = Some(Arc::new(CatalogResult {
        tag: tag.clone(),
        apps: vec![AppEntry {
            // Deliberately identical in every catalog below: package alone
            // must never make a delayed Open safe for another identity.
            package: "com.example.same".into(),
            label: "Same app".into(),
            version_code: 1,
            last_update_time: 1,
            icon_png: None,
            orientation: Orientation::Any,
            target_sdk: 0,
            is_game: false,
        }],
        skipped_records: 0,
        icons: Default::default(),
    }));
    coordinator.view.catalog_current = true;
    tag
}

fn assert_no_launch(coordinator: &Coordinator) {
    assert!(
        coordinator.jobs.is_empty(),
        "stale command created a launch job"
    );
    assert!(!coordinator.streams.is_active("phone1"));
    assert!(!coordinator.streams.is_active("phone2"));
    assert!(coordinator.view.history.entries.is_empty());
    assert!(!coordinator.view.problems.is_empty());
}

#[tokio::test]
async fn queued_open_rejects_selection_change() {
    let (mut coordinator, _scratch) = coordinator();
    let old_tag = install_catalog(&mut coordinator, "phone1", 0, 1);
    let paused = Command::OpenTagged {
        tag: old_tag,
        package: "com.example.same".into(),
    };

    // Dispatch selection while the already accepted Open is paused, then
    // model the completed replacement catalog on the other same-package phone.
    assert!(!coordinator.consume_command(Command::Select("phone2".into())));
    install_catalog(&mut coordinator, "phone2", 0, 2);
    assert!(!coordinator.consume_command(paused));

    assert_no_launch(&coordinator);
}

#[tokio::test]
async fn queued_open_rejects_catalog_change() {
    let (mut coordinator, _scratch) = coordinator();
    let old_tag = install_catalog(&mut coordinator, "phone1", 0, 1);
    let paused = Command::OpenTagged {
        tag: old_tag,
        package: "com.example.same".into(),
    };

    // Refresh invalidates the old identity; the replacement has the same
    // serial, user, and package but a newer catalog generation.
    assert!(!coordinator.consume_command(Command::Refresh));
    install_catalog(&mut coordinator, "phone1", 0, 2);
    assert!(!coordinator.consume_command(paused));

    assert_no_launch(&coordinator);
}

#[tokio::test]
async fn queued_open_rejects_user_change() {
    let (mut coordinator, _scratch) = coordinator();
    let old_tag = install_catalog(&mut coordinator, "phone1", 0, 1);
    let paused = Command::OpenTagged {
        tag: old_tag,
        package: "com.example.same".into(),
    };

    // A current-user refresh can retain serial/package and still replace
    // the catalog identity.
    install_catalog(&mut coordinator, "phone1", 10, 1);
    assert!(!coordinator.consume_command(paused));

    assert_no_launch(&coordinator);
}

#[tokio::test]
async fn coordinator_failed_job_prevents_stopped() {
    let (mut coordinator, _scratch) = coordinator();
    coordinator.inject_test_join_failure(false);
    coordinator.inject_test_join_failure(true);
    let (commands, rx) = mpsc::channel(1);
    let mut views = coordinator.views.subscribe();
    let runner = tokio::spawn(coordinator.run(rx));

    commands.send(Command::Quit).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let view = views.borrow_and_update().clone();
            if view.shutdown_error.is_some() {
                assert!(!view.stopped);
                assert!(view
                    .shutdown_error
                    .as_deref()
                    .unwrap()
                    .contains("cancelled"));
                break;
            }
            views.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    runner.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn coordinator_cleanup_timeout_prevents_stopped() {
    let (mut coordinator, _scratch) = coordinator();
    coordinator.inject_test_hanging_job();
    let (commands, rx) = mpsc::channel(1);
    let views = coordinator.views.subscribe();
    let runner = tokio::spawn(coordinator.run(rx));

    commands.send(Command::Quit).await.unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(COORDINATOR_CLEANUP_TIMEOUT + Duration::from_millis(1)).await;
    runner.await.unwrap();

    let view = views.borrow();
    assert!(!view.stopped);
    assert!(view
        .shutdown_error
        .as_deref()
        .is_some_and(|error| error.contains("cleanup timed out after 12 seconds")));
}

#[test]
fn learning_a_hardware_id_migrates_history_to_the_phone_key() {
    let (mut coordinator, _scratch) = coordinator();
    for (serial, package, at) in [("S1", "com.a", 1), ("S1", "com.b", 2), ("HW1", "com.a", 3)] {
        coordinator.view.history.record_launch(HistoryEntry {
            serial: serial.into(),
            user: UserId(0),
            package: package.into(),
            launched_at_ms: at,
        });
    }
    coordinator.adopt_hardware_ids(&[("S1".into(), "HW1".into())]);
    let entries = &coordinator.view.history.entries;
    assert!(entries.iter().all(|e| e.serial == "HW1"));
    assert_eq!(entries.len(), 2, "duplicate com.a collapsed");
    // The id equal to the serial (USB fallback) changes nothing.
    coordinator.adopt_hardware_ids(&[("HW1".into(), "HW1".into())]);
    assert_eq!(coordinator.view.history.entries.len(), 2);
}

#[test]
fn cancelled_discovery_is_not_a_failure_and_refresh_polls_at_once() {
    let (mut coordinator, _scratch) = coordinator();
    coordinator.view.ready = true;
    let now = tokio::time::Instant::now().into_std();
    assert!(coordinator.poll.try_begin(now));
    coordinator.invalidate();
    coordinator.complete(Job::Devices(
        coordinator.epoch - 1,
        Err("cancelled".into()),
        vec![],
        None,
    ));
    assert!(!coordinator.poll.in_flight());
    assert!(coordinator.poll.try_begin(now), "no backoff after cancel");
    coordinator.poll.finish(false, now);
    assert!(!coordinator.poll.try_begin(now));
    coordinator.consume_command(Command::Refresh);
    assert!(coordinator.poll.try_begin(now), "Refresh resets backoff");
}

#[test]
fn publish_skips_an_unchanged_view() {
    let (mut coordinator, _scratch) = coordinator();
    let mut rx = coordinator.views.subscribe();
    rx.borrow_and_update();
    coordinator.publish();
    assert!(
        !rx.has_changed().unwrap(),
        "identical view must not publish"
    );
    coordinator.view.status = "first".into();
    coordinator.publish();
    assert!(rx.has_changed().unwrap(), "first change is published");
    rx.borrow_and_update();
    coordinator.publish();
    assert!(
        !rx.has_changed().unwrap(),
        "identical view must not publish"
    );
    coordinator.view.status = "changed".into();
    coordinator.publish();
    assert!(rx.has_changed().unwrap());
}

#[tokio::test]
async fn current_tagged_open_enters_revalidation() {
    let (mut coordinator, _scratch) = coordinator();
    // The installed scrcpy supports the options the default launch uses.
    coordinator.scrcpy_flags = ["--keep-active".to_owned(), "--turn-screen-off".to_owned()].into();
    let tag = install_catalog(&mut coordinator, "phone1", 0, 1);
    assert!(!coordinator.consume_command(Command::OpenTagged {
        tag,
        package: "com.example.same".into(),
    }));

    // A valid tagged command only enters the existing asynchronous device /
    // user revalidation path; it has not launched a stream or written history.
    assert!(coordinator.view.launching);
    assert_eq!(coordinator.jobs.len(), 1);
    assert!(!coordinator.streams.is_active("phone1"));
    assert!(coordinator.view.history.entries.is_empty());
    coordinator.jobs.abort_all();
}

#[tokio::test(start_paused = true)]
async fn a_failing_load_is_retried_with_growing_delays_and_then_left_alone() {
    let (mut coordinator, _scratch) = coordinator();
    install_catalog(&mut coordinator, "phone1", 0, 1);
    coordinator.view.catalog_current = false;
    let fail = |c: &mut Coordinator| {
        c.complete(Job::Catalog(c.epoch, Err(CatalogError::Timeout)));
        c.load
            .due
            .map(|due| (due - tokio::time::Instant::now()).as_secs())
    };
    let delays: Vec<_> = (0..6).map(|_| fail(&mut coordinator)).collect();
    assert_eq!(
        delays,
        [Some(2), Some(4), Some(8), Some(16), Some(30), None]
    );
    assert!(coordinator.view.catalog.is_some() && !coordinator.view.catalog_current);
    // Refresh, like another phone or user, starts afresh.
    coordinator.consume_command(Command::Refresh);
    assert_eq!(coordinator.load.failures, 0);
    assert!(coordinator.load.due.is_some());
    // A result for what was replaced counts for nothing.
    coordinator.complete(Job::Catalog(
        coordinator.epoch - 1,
        Err(CatalogError::Timeout),
    ));
    assert_eq!(coordinator.load.failures, 0);
}

/// A coordinator whose load for "phone1" has had its user check answered
/// (user 0); the app list itself is still to come.
fn loading() -> (Coordinator, crate::test_scratch::Scratch) {
    let (mut coordinator, scratch) = coordinator();
    install_catalog(&mut coordinator, "phone1", 0, 0);
    coordinator.view.catalog = None;
    coordinator.view.catalog_current = false;
    coordinator.complete(Job::User(coordinator.epoch, Ok(UserId(0))));
    (coordinator, scratch)
}
fn fail_load(c: &mut Coordinator) {
    c.complete(Job::Catalog(c.epoch, Err(CatalogError::Timeout)));
}
fn listed_with_user(c: &mut Coordinator, user: u32) {
    let devices = c.view.devices.clone();
    c.complete(Job::Devices(
        c.epoch,
        Ok(devices),
        vec![],
        Some(Ok(UserId(user))),
    ));
}

#[tokio::test]
async fn another_user_restarts_a_load_that_has_no_list_yet() {
    // While it runs, between retries, and after the last one.
    for failures in [0, 1, 6] {
        let (mut coordinator, _scratch) = loading();
        (0..failures).for_each(|_| fail_load(&mut coordinator));
        let epoch = coordinator.epoch;
        listed_with_user(&mut coordinator, 0);
        assert_eq!(coordinator.epoch, epoch, "same user: nothing new");
        listed_with_user(&mut coordinator, 10);
        assert_eq!(coordinator.epoch, epoch + 1, "after {failures} failures");
        assert_eq!(coordinator.load.failures, 0);
        assert!(coordinator.load.due.is_some());
        coordinator.jobs.abort_all();
    }
}

#[tokio::test]
async fn a_retry_that_finds_another_user_starts_that_users_load_afresh() {
    let (mut coordinator, _scratch) = loading();
    let generation = coordinator.epoch;
    let list = install_catalog(&mut coordinator, "phone1", 0, generation);
    assert_eq!(list.user, UserId(0));
    coordinator.view.catalog_current = false;
    (0..5).for_each(|_| fail_load(&mut coordinator));
    let epoch = coordinator.epoch;
    coordinator.complete(Job::User(epoch, Ok(UserId(10))));
    assert_eq!(coordinator.epoch, epoch + 1);
    assert!(coordinator.view.catalog.is_none());
    assert_eq!(coordinator.load.failures, 0);
    coordinator.jobs.abort_all();
}

#[tokio::test(start_paused = true)]
async fn a_failed_user_check_of_a_load_is_retried_too() {
    let (mut coordinator, _scratch) = coordinator();
    install_catalog(&mut coordinator, "phone1", 0, 0);
    coordinator.complete(Job::User(coordinator.epoch, Err("no answer".into())));
    assert_eq!(coordinator.load.failures, 1);
    assert!(coordinator.load.due.is_some());
    assert!(coordinator.view.catalog.is_some(), "the list stays");
}

#[tokio::test]
async fn a_cached_list_stays_through_retries_and_cannot_be_launched_from() {
    let (mut coordinator, _scratch) = loading();
    let generation = coordinator.epoch;
    let tag = install_catalog(&mut coordinator, "phone1", 0, generation);
    let cached = coordinator.view.catalog.as_deref().cloned();
    coordinator.view.catalog = None;
    coordinator.view.catalog_current = false;
    coordinator.complete(Job::Cached(coordinator.epoch, cached));
    fail_load(&mut coordinator);
    assert!(coordinator.view.catalog.is_some());
    let jobs = coordinator.jobs.len();
    coordinator.consume_command(Command::OpenTagged {
        tag,
        package: "com.example.same".into(),
    });
    assert_eq!(coordinator.jobs.len(), jobs);
    assert!(!coordinator.view.problems.is_empty());
    coordinator.jobs.abort_all();
}

#[test]
fn routine_status_never_replaces_a_problem_and_retries_are_not_news() {
    let mut view = View::default();
    view.report(About::Apps, "Could not load the app list.");
    let first = view.problems[&About::Apps].clone();
    view.status = "14 apps".into();
    view.report(About::Apps, "Could not load the app list.");
    assert_eq!(view.problems[&About::Apps], first, "same retry, same id");
    // The same request failing again is shown again.
    view.report(About::Action, "No.");
    let second = view.problems[&About::Action].id;
    view.report(About::Action, "No.");
    assert!(view.problems[&About::Action].id > second);
}

#[test]
fn a_passing_listing_failure_leaves_the_stream_error_alone() {
    let mut view = View::default();
    view.report(About::Action, "The app stopped with an error.");
    view.report(About::Listing, "The phone did not answer in time.");
    view.report(About::Startup, "Could not run scrcpy.");
    view.resolve(About::Listing);
    let kinds: Vec<_> = view.problems.keys().copied().collect();
    assert_eq!(kinds, [About::Startup, About::Action]);
}

#[test]
fn a_screen_problem_is_not_news_twice_and_each_direction_is_its_own() {
    let off = About::Screen(ScreenChange::Off);
    let on = About::Screen(ScreenChange::On);
    let mut view = View::default();
    view.report(on, "Could not switch the phone's screen on: no.");
    let first = view.problems[&on].id;
    view.report(on, "Could not switch the phone's screen on: no.");
    assert_eq!(view.problems[&on].id, first);
    view.resolve(off);
    assert!(view.problems.contains_key(&on));
    view.resolve(on);
    assert!(view.problems.is_empty());
}
