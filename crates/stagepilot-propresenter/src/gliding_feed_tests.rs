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

const LIST: &str = "12345678-0000-4000-8000-00000000000a";
const ROW: &str = "12345678-0000-4000-8000-00000000000b";

#[derive(Clone)]
struct Fake {
    slide: Value,
    index: Value,
    active: Value,
    row: Value,
    item: &'static str,
    lit: bool,
    slow_row: bool,
    requests: Vec<String>,
}
async fn reply(State(s): State<Arc<Mutex<Fake>>>, r: Request) -> Json<Value> {
    if r.uri().path().starts_with("/v1/playlist") && s.lock().unwrap().slow_row {
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let mut s = s.lock().unwrap();
    let path = r.uri().path();
    s.requests.push(path.into());
    Json(match path {
        "/v1/status/layers" => json!({"slide":s.lit}),
        "/v1/status/slide" => s.slide.clone(),
        "/v1/presentation/slide_index" => s.index.clone(),
        "/v1/presentation/active" => s.active.clone(),
        "/v1/playlist/active" => {
            json!({"presentation":{"playlist":{"uuid":LIST},"item":{"uuid":s.item}}})
        }
        p if p == format!("/v1/playlist/{LIST}") => {
            json!({"items":[{"id":{"uuid":"none"}},{"id":{"uuid":s.item},"presentation_info":s.row}]})
        }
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
        row: json!({}),
        item: ROW,
        lit: true,
        slow_row: false,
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
    let api = Arc::new(HttpApi::at(&format!("http://{addr}")));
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
    // A connection that was still open can break off first; the next question finds nobody there.
    let mut closed = None;
    for _ in 0..50 {
        closed = feed.poll(&api, d.path(), 2.8).await;
        if closed.as_ref().is_some_and(|p| p.song == "closed") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(closed, Some(Picture::blank("closed")));
    let listener = serve(tokio::net::TcpListener::bind(addr).await.unwrap());
    let returned = feed.poll(&api, d.path(), 3.2).await.unwrap();
    assert_eq!(returned, changed);
    listener.abort();
}

#[tokio::test]
async fn the_playlist_row_and_what_propresenter_shows_win_over_the_arrangement_in_the_file() {
    let d = tempfile::tempdir().unwrap();
    let text = ["Fixture A", "Fixture B", "Fixture C", "Fixture D"];
    let bytes = SyntheticSong::new("Fixture")
        .group("A", &text[..1])
        .group("B", &text[1..2])
        .group("C", &text[2..3])
        .group("D", &text[3..])
        .arrangement("File", &[0, 1, 2])
        .arrangement("Row", &[0, 1, 3])
        .selected(0)
        .build();
    std::fs::write(d.path().join("test.pro"), &bytes).unwrap();
    let p = Song::read(&bytes).unwrap();
    let ids: Vec<_> = p.groups.into_iter().flat_map(|g| g.cue_ids).collect();
    let slide = |i: usize, j: usize| json!({"current":{"uuid":ids[i],"text":text[i]},"next":{"uuid":ids[j],"text":text[j]}});
    let s = Arc::new(Mutex::new(Fake {
        slide: slide(0, 1),
        index: json!({"presentation_index":{"index":0,"presentation_id":{"uuid":p.uuid}}}),
        active: json!({"presentation":{"id":{"uuid":p.uuid},"presentation_path":"test.pro","groups":text.map(|t|json!({"slides":[{"text":t}]}))}}),
        row: json!({"presentation_uuid":p.uuid,"arrangement_name":"Row"}),
        item: ROW,
        lit: true,
        slow_row: false,
        requests: vec![],
    }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Arc::new(HttpApi::at(&format!("http://{}", l.local_addr().unwrap())));
    let app = Router::new().fallback(get(reply)).with_state(s.clone());
    let server = tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let words = |p: &Picture| p.lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>();

    let mut feed = Feed::default();
    let first = feed.poll(&api, d.path(), 0.).await.unwrap();
    assert_eq!(words(&first), [text[0], text[1], text[3]]);

    // The same song in another row with another arrangement.
    {
        let mut s = s.lock().unwrap();
        s.row = json!({"presentation_uuid":p.uuid,"arrangement_name":"File"});
        s.item = LIST;
    }
    feed.poll(&api, d.path(), 1.1).await.unwrap(); // asks; the answer may come with the next one
    tokio::time::sleep(Duration::from_millis(200)).await;
    let other = feed.poll(&api, d.path(), 1.2).await.unwrap();
    assert_eq!(words(&other), [text[0], text[1], text[2]]);
    s.lock().unwrap().item = ROW;

    // A row that is slow to answer does not hold up the line for long, and is used when it comes.
    let index =
        |i: usize| json!({"presentation_index":{"index":i,"presentation_id":{"uuid":p.uuid}}});
    {
        let mut s = s.lock().unwrap();
        s.slow_row = true;
        s.slide = slide(1, 2);
        s.index = index(1);
    }
    let mut late = Feed::default();
    assert!(late.poll(&api, d.path(), 0.).await.is_none());
    let shown = late.poll(&api, d.path(), 0.31).await.unwrap();
    assert_eq!((shown.at, shown.lines), (1, other.lines));
    {
        let mut s = s.lock().unwrap();
        s.slow_row = false;
        s.slide = slide(0, 1);
        s.index = index(0);
    }

    // The same place of the same song in another row: what comes next differs, so the row is asked at once.
    let row =
        |arrangement: &str| json!({"presentation_uuid":p.uuid,"arrangement_name":arrangement});
    {
        let mut s = s.lock().unwrap();
        s.slide = slide(1, 2);
        s.index = index(1);
        s.row = row("File");
    }
    let mut twice = Feed::default();
    let file = twice.poll(&api, d.path(), 0.).await.unwrap();
    assert_eq!(words(&file)[2], text[2]);
    {
        let mut s = s.lock().unwrap();
        s.item = LIST;
        s.row = row("Row");
        s.slide = slide(1, 3);
    }
    twice.poll(&api, d.path(), 0.1).await;
    twice.poll(&api, d.path(), 0.21).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let other = twice.poll(&api, d.path(), 0.3).await.unwrap();
    assert_eq!(words(&other)[2], text[3]);
    {
        let mut s = s.lock().unwrap();
        s.item = ROW;
        s.slide = slide(0, 1);
        s.index = index(0);
    }

    // A row of another song says nothing about this one.
    s.lock().unwrap().row = json!({"presentation_uuid":LIST,"arrangement_name":"Row"});
    let first = Feed::default().poll(&api, d.path(), 0.).await.unwrap();
    assert_eq!(words(&first), [text[0], text[1], text[2]]);

    // Something no arrangement of the file has: ProPresenter's own next line, and not the file again.
    // One early report of it changes nothing.
    s.lock().unwrap().slide = slide(0, 3);
    for t in [5., 5.9] {
        assert_eq!(feed.poll(&api, d.path(), t).await.unwrap().song, p.uuid);
    }
    for (t, lines) in [(6.1, 1), (6.7, 2), (15., 2)] {
        let own = feed.poll(&api, d.path(), t).await.unwrap();
        assert!(own.song.starts_with("loose-"), "{t}: {}", own.song);
        assert_eq!(words(&own), [text[0], text[3]][..lines]);
    }

    // Only until another song has been on: what was wrong then can be over.
    let mut bytes = SyntheticSong::new("Other").group("A", &["Other A"]).build();
    // Ids of its own: the first digit of every one.
    for i in 36..=bytes.len() {
        let id =
            std::str::from_utf8(&bytes[i - 36..i]).is_ok_and(|s| uuid::Uuid::parse_str(s).is_ok());
        if id {
            bytes[i - 36] = if bytes[i - 36] == b'F' { b'E' } else { b'F' };
        }
    }
    std::fs::write(d.path().join("other.pro"), &bytes).unwrap();
    let o = Song::read(&bytes).unwrap();
    assert_ne!(o.uuid, p.uuid);
    assert!(!ids.contains(&o.groups[0].cue_ids[0]));
    let known = s.lock().unwrap().active.clone();
    {
        let mut s = s.lock().unwrap();
        s.slide = json!({"current":{"uuid":o.groups[0].cue_ids[0],"text":"Other A"}});
        s.active = json!({"presentation":{"id":{"uuid":o.uuid},"presentation_path":"other.pro","groups":[{"slides":[{"text":"Other A"}]}]}});
    }
    feed.poll(&api, d.path(), 20.).await;
    assert_eq!(feed.poll(&api, d.path(), 20.4).await.unwrap().song, o.uuid);
    {
        let mut s = s.lock().unwrap();
        s.slide = slide(0, 1);
        s.active = known;
    }
    // Not before ProPresenter and the file agree, though: no known wrong line in between. Also when another
    // song was given up since.
    feed.distrusted = Some((d.path().join("third.pro"), SystemTime::UNIX_EPOCH));
    s.lock().unwrap().slide = slide(0, 3);
    for t in [30., 30.4, 31.] {
        let own = feed.poll(&api, d.path(), t).await.unwrap();
        assert!(own.song.starts_with("loose-"), "{t}: {}", own.song);
        assert!(!words(&own).contains(&text[1].to_owned()));
    }
    s.lock().unwrap().slide = slide(0, 1);
    feed.poll(&api, d.path(), 31.2).await;
    assert_eq!(feed.poll(&api, d.path(), 31.8).await.unwrap().song, p.uuid);
    server.abort();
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
