use super::*;
use crate::pro_file::synthetic::SyntheticSong;
use axum::{
    extract::{Request, State},
    routing::get,
    Json, Router,
};
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Clone)]
struct Fake {
    slide: Value,
    index: Value,
    active: Value,
    lit: bool,
    requests: Vec<String>,
}
async fn reply(State(s): State<Arc<Mutex<Fake>>>, r: Request) -> Json<Value> {
    let mut s = s.lock().unwrap();
    let path = r.uri().path();
    s.requests.push(path.into());
    Json(match path {
        "/v1/status/layers" => json!({"slide":s.lit}),
        "/v1/status/slide" => s.slide.clone(),
        "/v1/presentation/slide_index" => s.index.clone(),
        "/v1/presentation/active" => s.active.clone(),
        _ => panic!("unexpected API request: {path}"),
    })
}

#[tokio::test]
async fn real_poll_uses_the_active_file_survives_early_next_short_clear_edit_and_restart() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("test.pro");
    let song = || {
        SyntheticSong::new("Fixture")
            .group("A", &["Fixture A"])
            .group("B", &["Fixture B"])
            .group("C", &["Fixture C"])
    };
    let bytes = song().build();
    std::fs::write(&path, &bytes).unwrap();
    let p = Song::read(&bytes).unwrap();
    let pid = p.uuid;
    let ids: Vec<_> = p.groups.into_iter().flat_map(|g| g.cue_ids).collect();
    let text = ["Fixture A\nRow 2", "Fixture B", "Fixture C"];
    let slide = |i: usize, j: usize| json!({"current":{"uuid":ids[i],"text":text[i]},"next":{"uuid":ids[j],"text":text[j]}});
    let index = |i| json!({"presentation_index":{"index":i,"presentation_id":{"uuid":pid}}});
    let active = json!({"presentation":{"id":{"uuid":pid},"presentation_path":"test.pro","groups":text.iter().map(|t|json!({"slides":[{"text":t}]})).collect::<Vec<_>>()}});
    let s = Arc::new(Mutex::new(Fake {
        slide: slide(0, 1),
        index: index(0),
        active,
        lit: true,
        requests: vec![],
    }));
    let app = Router::new().fallback(get(reply)).with_state(s.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let serve = |l| {
        let app = app.clone();
        tokio::spawn(async move {
            axum::serve(l, app).await.unwrap();
        })
    };
    let listener = serve(l);
    let api = HttpApi::at(&format!("http://{addr}"));
    let mut feed = Feed::default();
    let begin = feed.poll(&api, d.path(), 0.).await.unwrap();
    assert_eq!(begin.lines[0].text, text[0]);
    assert_eq!(begin.lines[1].text, text[1]);
    s.lock().unwrap().slide = slide(0, 2);
    assert_eq!(feed.poll(&api, d.path(), 0.1).await.unwrap(), begin);
    s.lock().unwrap().lit = false;
    assert!(feed.poll(&api, d.path(), 0.2).await.is_none());
    {
        let mut s = s.lock().unwrap();
        s.lit = true;
        s.slide = slide(1, 2);
    }
    let newer = feed.poll(&api, d.path(), 0.206).await.unwrap();
    assert_eq!(newer.at, 1);
    assert!(!newer.dark);
    s.lock().unwrap().index = index(1);
    assert_eq!(feed.poll(&api, d.path(), 0.4).await.unwrap(), newer);
    assert_eq!(
        s.lock()
            .unwrap()
            .requests
            .iter()
            .filter(|p| *p == "/v1/presentation/active")
            .count(),
        1
    );
    // Saving a new arrangement changes the sequence without waiting for that index.
    tokio::time::sleep(Duration::from_millis(20)).await;
    std::fs::write(
        &path,
        song()
            .arrangement("Different", &[1, 0, 2])
            .selected(0)
            .build(),
    )
    .unwrap();
    let changed = feed.poll(&api, d.path(), 2.5).await.unwrap();
    assert_eq!(changed.at, 0);
    assert_eq!(changed.lines[1].text, text[0]);
    listener.abort();
    let _ = listener.await;
    assert_eq!(
        feed.poll(&api, d.path(), 2.8).await.unwrap(),
        Picture::blank("closed")
    );
    let listener = serve(tokio::net::TcpListener::bind(addr).await.unwrap());
    let returned = feed.poll(&api, d.path(), 3.2).await.unwrap();
    assert_eq!(returned, changed);
    listener.abort();
}

#[tokio::test]
async fn a_status_stream_wakes_the_feed_for_every_change_and_connects_again() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = HttpApi::at(&format!("http://{}", listener.local_addr().unwrap()));
    let wake = Arc::new(tokio::sync::Notify::new());
    let follow = {
        let wake = wake.clone();
        tokio::spawn(async move { api.gliding_follow("/v1/status/slide", &wake).await })
    };
    let woken = || tokio::time::timeout(Duration::from_secs(10), wake.notified());
    for _ in 0..2 {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut b = [0; 1024];
        let n = s.read(&mut b).await.unwrap();
        assert!(b[..n].starts_with(b"GET /v1/status/slide?chunked=true "));
        s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
            .await
            .unwrap();
        for _ in 0..2 {
            s.write_all(b"4\r\n{}\r\n\r\n").await.unwrap();
            woken().await.expect("a change must wake the feed");
        }
    }
    follow.abort();
}
