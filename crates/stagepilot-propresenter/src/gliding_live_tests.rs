use super::*;
use axum::{
    extract::{Request, State as AxumState},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::json;
use std::{os::unix::fs::PermissionsExt, sync::Mutex};

const SCREEN: &str = "12345678-0000-4000-8000-000000000000";
const OTHER: &str = "12345678-0000-4000-8000-000000000001";
const ORIGINAL: &str = "12345678-0000-4000-8000-000000000002";
const COPY: &str = "12345678-0000-4000-8000-000000000003";

struct Fake {
    layout: String,
    other: String,
    switches: Vec<(String, Instant)>,
    no_news: bool,
    hung: bool,
    screen_gone: bool,
}
async fn pp(AxumState(fake): AxumState<Arc<Mutex<Fake>>>, r: Request) -> Response {
    if fake.lock().unwrap().hung {
        sleep(Duration::from_secs(5)).await;
    }
    let mut f = fake.lock().unwrap();
    let path = r.uri().path();
    let prefix = format!("/v1/stage/screen/{SCREEN}/layout/");
    let other = format!("/v1/stage/screen/{OTHER}/layout/");
    if let Some(layout) = path.strip_prefix(&other) {
        f.other = layout.into();
        return StatusCode::NO_CONTENT.into_response();
    }
    if let Some(layout) = path.strip_prefix(&prefix) {
        f.layout = layout.into();
        f.switches.push((layout.into(), Instant::now()));
        return StatusCode::NO_CONTENT.into_response();
    }
    Json(match path {
        "/v1/stage/layout_map" if f.screen_gone => json!([
            {"screen":{"uuid":OTHER,"name":"Second"},"layout":{"uuid":f.other}}
        ]),
        "/v1/stage/layout_map" => json!([
            {"screen":{"uuid":SCREEN,"name":"First"},"layout":{"uuid":f.layout}},
            {"screen":{"uuid":OTHER,"name":"Second"},"layout":{"uuid":f.other}}
        ]),
        "/v1/status/layers" => json!({"slide":true}),
        "/v1/status/slide" if !f.no_news => json!({"current":{"uuid":"fixture","text":"Fixture"}}),
        "/v1/status/slide"
        | "/v1/presentation/slide_index"
        | "/v1/presentation/active"
        | "/v1/playlist/active" => {
            json!({})
        }
        _ => panic!("Unexpected request {path}"),
    })
    .into_response()
}

const FAKE_HELPER: &str = r#"#!/usr/bin/env python3
import json, pathlib, select, sys, time
mode = pathlib.Path(sys.argv[2]) / 'mode'
seen = pathlib.Path(sys.argv[2]) / 'started'
with seen.open('a') as f: f.write('start\n')
song, at, scene, due = 'none', 0, False, 0
while True:
    if select.select([sys.stdin], [], [], .03)[0]:
        raw = sys.stdin.readline()
        if not raw: break
        row = json.loads(raw)
        if 'scene' in row: scene = True
        if 'song' in row: song, at = row['song'], row['at']
    now = time.monotonic()
    if scene and now >= due:
        due = now + .15
        how = mode.read_text() if mode.exists() else 'ok'
        if how == 'killed': sys.exit(3)
        if how == 'silent': continue
        print('watched', 0 if how == 'unwatched' else 1, 'at', at+1 if how == 'wrong' else at, song, flush=True)
"#;

struct Rig {
    temp: tempfile::TempDir,
    helper: Helper,
    fake: Arc<Mutex<Fake>>,
    live: Live,
    server: JoinHandle<()>,
}
fn helper(dir: &std::path::Path) -> Helper {
    std::fs::create_dir_all(dir).unwrap();
    let exe = dir.join("stagepilot-stage");
    std::fs::write(&exe, FAKE_HELPER).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
    Helper::start(
        exe,
        dir.into(),
        "Fixture",
        Arc::new(crate::gliding_layout::Scene {
            id: "fixture".into(),
            canvas: [1920., 1080.],
            frame: [0., 0., 1920., 1080.],
            boxes: vec![],
        }),
        1.,
    )
}
async fn presenter() -> (Arc<Mutex<Fake>>, Arc<HttpApi>, JoinHandle<()>) {
    let fake = Arc::new(Mutex::new(Fake {
        layout: ORIGINAL.into(),
        other: ORIGINAL.into(),
        switches: vec![],
        no_news: false,
        hung: false,
        screen_gone: false,
    }));
    let router = Router::new().fallback(get(pp)).with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Arc::new(HttpApi::at(&format!(
        "http://{}",
        listener.local_addr().unwrap()
    )));
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (fake, api, server)
}
fn installed(original: &str, copy: &str, slot: usize) -> Installed {
    Installed {
        original_id: original.into(),
        copy_id: copy.into(),
        input_id: "input".into(),
        other_design: String::new(),
        copy_design: String::new(),
        slot,
    }
}
async fn wait_on(live: &mut Live) {
    timeout(
        Duration::from_secs(4),
        live.status.wait_for(|s| matches!(s, State::On)),
    )
    .await
    .unwrap()
    .unwrap();
}

async fn switched_on() -> Rig {
    let temp = tempfile::tempdir().unwrap();
    let helper = helper(temp.path());
    let (fake, api, server) = presenter().await;
    let mut screens = api.gliding_screens().await.unwrap();
    screens.truncate(1);
    let follow = Follow::start(api.clone(), temp.path().into(), &[&helper]);
    let mut live = Live::launch(
        Lease::new(api, screens, &installed(ORIGINAL, COPY, 0)).unwrap(),
        &helper,
        &follow,
        0,
    );
    drop(follow);
    wait_on(&mut live).await;
    assert_eq!(fake.lock().unwrap().layout, COPY);
    Rig {
        temp,
        helper,
        fake,
        live,
        server,
    }
}

/// Each screen falls back alone: with layouts of their own, and with one helper for both.
#[tokio::test]
async fn two_screens_are_on_at_once_and_a_fault_or_a_choice_on_one_leaves_the_other() {
    const OTHER_ORIGINAL: &str = "12345678-0000-4000-8000-000000000012";
    const OTHER_COPY: &str = "12345678-0000-4000-8000-000000000013";
    for own in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let (a, b) = (temp.path().join("a"), temp.path().join("b"));
        let first = helper(&a);
        let second = own.then(|| helper(&b));
        let (fake, api, server) = presenter().await;
        let other = if own {
            fake.lock().unwrap().other = OTHER_ORIGINAL.into();
            installed(OTHER_ORIGINAL, OTHER_COPY, 1)
        } else {
            installed(ORIGINAL, COPY, 0)
        };
        let screens = api.gliding_screens().await.unwrap();
        let helpers: Vec<_> = [Some(&first), second.as_ref()]
            .into_iter()
            .flatten()
            .collect();
        let follow = Follow::start(api.clone(), temp.path().into(), &helpers);
        let lease =
            |n: usize, i: &Installed| Lease::new(api.clone(), vec![screens[n].clone()], i).unwrap();
        let mut one = Live::launch(lease(0, &installed(ORIGINAL, COPY, 0)), &first, &follow, 0);
        let last = helpers.len() - 1;
        let mut two = Live::launch(lease(1, &other), helpers[last], &follow, last);
        drop(follow);
        wait_on(&mut one).await;
        wait_on(&mut two).await;
        {
            let f = fake.lock().unwrap();
            assert_eq!((&*f.layout, &*f.other), (COPY, &*other.copy_id));
        }
        if own {
            std::fs::write(a.join("mode"), "killed").unwrap();
            let why = off(&mut one, Duration::from_secs(4)).await;
            assert_eq!(why, crate::gliding_guard::STOPPED);
            sleep(Duration::from_secs(1)).await;
            assert!(matches!(*two.status.borrow(), State::On));
            {
                let f = fake.lock().unwrap();
                assert_eq!((&*f.layout, &*f.other), (ORIGINAL, OTHER_COPY));
            }
            // The helper which is still in use keeps the way back for its screen.
            assert_eq!(helpers[1].back.borrow().len(), 1);
            two.request_stop();
            off(&mut two, Duration::from_secs(4)).await;
            assert_eq!(fake.lock().unwrap().other, OTHER_ORIGINAL);
        } else {
            assert_eq!(first.back.borrow().len(), 2);
            fake.lock().unwrap().other = OTHER_ORIGINAL.into(); // by hand
            assert_eq!(off(&mut two, Duration::from_secs(4)).await, MANUAL);
            sleep(Duration::from_secs(1)).await;
            assert!(matches!(*one.status.borrow(), State::On));
            assert_eq!(first.back.borrow().len(), 1);
            assert_eq!(fake.lock().unwrap().other, OTHER_ORIGINAL);
            one.request_stop();
            off(&mut one, Duration::from_secs(4)).await;
            assert_eq!(fake.lock().unwrap().layout, ORIGINAL);
        }
        assert!(helpers.iter().all(|h| h.back.borrow().is_empty()));
        let idle = |h: &&Helper| h.picture.borrow().as_ref().unwrap().song == "idle";
        assert!(helpers.iter().all(idle));
        server.abort();
    }
}

async fn off(live: &mut Live, limit: Duration) -> &'static str {
    let end = timeout(limit, live.status.wait_for(|s| matches!(s, State::Off(_))))
        .await
        .unwrap()
        .unwrap();
    match *end {
        State::Off(why) => why,
        _ => unreachable!(),
    }
}

/// A frozen ProPresenter cannot be switched, but it must not go on with Gliding lyrics when it wakes up.
#[tokio::test]
async fn a_propresenter_that_stops_answering_comes_back_to_the_own_layout() {
    let mut r = switched_on().await;
    r.fake.lock().unwrap().hung = true;
    timeout(
        Duration::from_secs(6),
        r.live.status.wait_for(|s| matches!(s, State::Restoring(_))),
    )
    .await
    .expect("still on without any answer")
    .unwrap();
    assert_eq!(r.fake.lock().unwrap().layout, COPY);
    r.fake.lock().unwrap().hung = false;
    let why = off(&mut r.live, Duration::from_secs(9)).await;
    assert_eq!(why, crate::gliding_guard::NO_NEWS);
    assert_eq!(r.fake.lock().unwrap().layout, ORIGINAL);
    r.server.abort();
}

#[tokio::test]
async fn a_layout_chosen_by_hand_during_the_way_back_stays_and_a_removed_screen_ends_it() {
    let by_hand = "12345678-0000-4000-8000-000000000004";
    let mut r = switched_on().await;
    r.live.request_stop();
    timeout(Duration::from_secs(1), async {
        while r.fake.lock().unwrap().layout != ORIGINAL {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    r.fake.lock().unwrap().layout = by_hand.into();
    off(&mut r.live, Duration::from_secs(4)).await;
    assert_eq!(r.fake.lock().unwrap().layout, by_hand);
    r.server.abort();

    // Chosen just before Off, which no look at the screens has seen yet.
    let mut r = switched_on().await;
    r.fake.lock().unwrap().layout = by_hand.into();
    r.live.request_stop();
    off(&mut r.live, Duration::from_secs(4)).await;
    assert_eq!(r.fake.lock().unwrap().layout, by_hand);
    r.server.abort();

    let mut r = switched_on().await;
    r.fake.lock().unwrap().screen_gone = true;
    off(&mut r.live, Duration::from_secs(4)).await;
    r.server.abort();
}

async fn check(mode: &str, limit: Duration, why: &'static str) {
    let Rig {
        temp,
        mut helper,
        fake,
        mut live,
        server,
    } = switched_on().await;
    let failure = Instant::now();
    match mode {
        "no_news" => fake.lock().unwrap().no_news = true,
        "quit" => live.request_stop(),
        _ => std::fs::write(temp.path().join("mode"), mode).unwrap(),
    }
    let end = timeout(
        limit + Duration::from_secs(4),
        live.status.wait_for(|s| matches!(s, State::Off(_))),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        matches!(*end, State::Off(reason) if reason == why),
        "{mode}: {end:?}"
    );
    drop(end);
    {
        let f = fake.lock().unwrap();
        assert_eq!(f.layout, ORIGINAL);
        assert!(
            f.switches[1].1.duration_since(failure) <= limit,
            "{mode}: {:?}",
            f.switches
        );
        assert_eq!(
            f.switches
                .iter()
                .filter(|(layout, _)| layout == COPY)
                .count(),
            1
        );
    }
    if matches!(mode, "killed" | "silent") {
        timeout(Duration::from_secs(6), async {
            while std::fs::read_to_string(temp.path().join("started"))
                .unwrap()
                .lines()
                .count()
                < 2
            {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("supervisor did not restart the failed helper");
        std::fs::remove_file(temp.path().join("mode")).unwrap();
        timeout(
            Duration::from_secs(6),
            helper
                .report
                .wait_for(|r| r.as_ref().is_some_and(|r| r.song == "idle")),
        )
        .await
        .unwrap()
        .unwrap();
    }
    live.stop().await;
    assert_eq!(fake.lock().unwrap().layout, ORIGINAL);
    helper.close().await;
    server.abort();
}

#[tokio::test]
async fn gliding_live_fallbacks_restore_and_stay_off() {
    use crate::gliding_guard::*;
    tokio::join!(
        check("killed", Duration::from_millis(850), STOPPED),
        check("silent", Duration::from_secs(1), SILENT),
        check("wrong", Duration::from_secs(1), WRONG_LINE),
        check("unwatched", Duration::from_millis(1200), NOT_TAKEN),
        check("no_news", Duration::from_millis(2600), NO_NEWS),
        check(
            "quit",
            Duration::from_millis(450),
            "Stage Screen Animated Movement is off."
        ),
    );
}
