//! The fixture capture against a fake `lightkey-api` relay: a real UDP socket that speaks the relay
//! protocol (`lightkey-api` docs/relay.md), with its clock a fixed offset ahead of ours, so the
//! clock-ping conversion is exercised too. The HTTP side is the same fake agent the cue-edge tests
//! use. Fixture OSC goes to an in-memory recorder; nothing is sent anywhere.

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, Utc};
use rosc::{encoder, OscBundle, OscMessage, OscPacket, OscTime, OscType};
use serde_json::json;
use stagepilot_core::bus::EventBus;
use stagepilot_core::config::{LightkeySettings, OscCueSource};
use stagepilot_core::events::{new_event, EventPayload, EventType, TimerPayload};
use stagepilot_core::state::Song;
use stagepilot_lights::lightkey::{FixtureLink, LightkeyLink as Link};
use stagepilot_lights::lightkey_fixtures::{FixtureArg, FixtureCommand};
use stagepilot_lights::lightkey_link::{
    Clock, LightkeyLink, LinkOptions, LinkSettings, LooksSink, SongLooks, SystemClock,
};

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

/// The Lightkey Mac's clock runs this far ahead of ours.
const OFFSET: f64 = 5.0;
const NTP: u64 = 2_208_988_800;
/// The save of a song with this title panics.
const PANICS: &str = "Panics";

/// A clock the test moves by hand: `wall` stands still until `advance` is called, `mono` is real
/// time (the relay's timeouts and the poll loops still need it to run). The link, the fake
/// relay and the fake HTTP agent all read the same one, so every time the link stamps is a time
/// the test chose, whatever the speed of the machine (a take with a drop and a seek counted its
/// seconds against two clocks read at different moments: see `take_with_a_drop_and_a_seek`).
struct StepClock {
    base: f64,
    elapsed: Mutex<f64>,
    started: Instant,
}

impl StepClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            base: SystemClock::default().wall().floor(),
            elapsed: Mutex::new(0.0),
            started: Instant::now(),
        })
    }

    fn advance(&self, seconds: f64) {
        *self.elapsed.lock().unwrap() += seconds;
    }

    /// Seconds since the clock was made, on the wall that stands still between `advance`s.
    fn now(&self) -> f64 {
        *self.elapsed.lock().unwrap()
    }
}

impl Clock for StepClock {
    fn wall(&self) -> f64 {
        self.base + *self.elapsed.lock().unwrap()
    }
    fn mono(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }
}

/// A Unix-seconds reading as the timestamp a timer event carries.
fn datetime_seconds(at: DateTime<Utc>) -> f64 {
    at.timestamp() as f64 + f64::from(at.timestamp_subsec_micros()) / 1e6
}

fn datetime(wall: f64) -> DateTime<Utc> {
    DateTime::from_timestamp_micros((wall * 1e6).round() as i64).expect("a representable time")
}

// ------------------------------------------------------------------------------ fake relay

struct FakeRelay {
    socket: Arc<UdpSocket>,
    port: u16,
    subscriber: Arc<Mutex<Option<SocketAddr>>>,
    seq: Arc<Mutex<i64>>,
    /// Everything it was asked for: "subscribe", "ping", "keyframe", "unsubscribe".
    log: Arc<Mutex<Vec<String>>>,
    state: Arc<Mutex<Vec<FixtureCommand>>>,
    answer_pings: Arc<Mutex<bool>>,
    /// While true the relay process is "frozen" (SIGSTOP): datagrams queue up unread, and are
    /// answered and stamped with the time they are finally processed after it thaws.
    frozen: Arc<Mutex<bool>>,
    /// The relay's clock is this one plus `OFFSET`.
    clock: Arc<dyn Clock>,
}

fn packet(time: f64, head: [OscType; 4], messages: Vec<OscMessage>) -> Vec<u8> {
    let tag = OscTime {
        seconds: (time.trunc() as u64 + NTP) as u32,
        fractional: (time.fract() * 4_294_967_296.0) as u32,
    };
    let mut content = vec![OscPacket::Message(OscMessage {
        addr: "/relay/seq".into(),
        args: head.to_vec(),
    })];
    content.extend(messages.into_iter().map(OscPacket::Message));
    encoder::encode(&OscPacket::Bundle(OscBundle {
        timetag: tag,
        content,
    }))
    .unwrap()
}

fn to_message(c: &FixtureCommand) -> OscMessage {
    OscMessage {
        addr: c.a.clone(),
        args: c
            .v
            .iter()
            .map(|a| match a {
                FixtureArg::Float(f) => OscType::Float(*f as f32),
                FixtureArg::Int(i) => OscType::Int(*i as i32),
                FixtureArg::Text(t) => OscType::String(t.clone()),
                FixtureArg::Bool(b) => OscType::Bool(*b),
            })
            .collect(),
    }
}

impl FakeRelay {
    async fn start(initial: Vec<FixtureCommand>, clock: Arc<dyn Clock>) -> Self {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let port = socket.local_addr().unwrap().port();
        let me = Self {
            socket: socket.clone(),
            port,
            subscriber: Arc::default(),
            seq: Arc::default(),
            log: Arc::default(),
            state: Arc::new(Mutex::new(initial)),
            answer_pings: Arc::new(Mutex::new(true)),
            frozen: Arc::new(Mutex::new(false)),
            clock: clock.clone(),
        };
        let frozen = me.frozen.clone();
        let (sub, seq, log, state, answer) = (
            me.subscriber.clone(),
            me.seq.clone(),
            me.log.clone(),
            me.state.clone(),
            me.answer_pings.clone(),
        );
        tokio::spawn(async move {
            let wall = move || clock.wall();
            let mut buf = vec![0u8; 2048];
            loop {
                let (n, from) = match socket.recv_from(&mut buf).await {
                    Ok(got) => got,
                    // Windows reports an earlier send_to a port nobody listens on any more (the
                    // link's socket, closed while its pongs or an event were on the way) as a
                    // WSAECONNRESET error of the NEXT recv_from on this socket. It says nothing
                    // about this relay: keep serving, as a real relay (a Mac's process) does.
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
                    Err(_) => break,
                };
                let Ok((_, OscPacket::Message(m))) = rosc::decoder::decode_udp(&buf[..n]) else {
                    continue;
                };
                if m.addr == "/relay/ping" {
                    log.lock().unwrap().push("ping".into());
                }
                while *frozen.lock().unwrap() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let t2 = wall() + OFFSET;
                match m.addr.as_str() {
                    "/relay/ping" => {
                        if !*answer.lock().unwrap() {
                            continue;
                        }
                        if let Some(OscType::Double(t1)) = m.args.first() {
                            let reply = encoder::encode(&OscPacket::Message(OscMessage {
                                addr: "/relay/pong".into(),
                                args: vec![
                                    OscType::Double(*t1),
                                    OscType::Double(t2),
                                    OscType::Double(wall() + OFFSET),
                                ],
                            }))
                            .unwrap();
                            let _ = socket.send_to(&reply, from).await;
                        }
                    }
                    "/relay/subscribe" => {
                        let new = sub.lock().unwrap().is_none();
                        log.lock().unwrap().push("subscribe".into());
                        *sub.lock().unwrap() = Some(from);
                        if new {
                            let hello = OscMessage {
                                addr: "/relay/hello".into(),
                                args: vec![
                                    OscType::Int(1),
                                    OscType::Int(777),
                                    OscType::String("Show".into()),
                                    OscType::Int(3),
                                    OscType::Int(1),
                                ],
                            };
                            let bytes = packet(
                                wall() + OFFSET,
                                [
                                    OscType::Int(0),
                                    OscType::String("hello".into()),
                                    OscType::Int(1),
                                    OscType::Int(1),
                                ],
                                vec![hello],
                            );
                            let _ = socket.send_to(&bytes, from).await;
                            let commands = state.lock().unwrap().clone();
                            let number = {
                                let mut s = seq.lock().unwrap();
                                *s += 1;
                                *s
                            };
                            let bytes = packet(
                                wall() + OFFSET,
                                [
                                    OscType::Int(number as i32),
                                    OscType::String("keyframe".into()),
                                    OscType::Int(1),
                                    OscType::Int(1),
                                ],
                                commands.iter().map(to_message).collect(),
                            );
                            let _ = socket.send_to(&bytes, from).await;
                        }
                    }
                    "/relay/keyframe" => {
                        log.lock().unwrap().push("keyframe".into());
                        let commands = state.lock().unwrap().clone();
                        let number = {
                            let mut s = seq.lock().unwrap();
                            *s += 1;
                            *s
                        };
                        let bytes = packet(
                            wall() + OFFSET,
                            [
                                OscType::Int(number as i32),
                                OscType::String("keyframe".into()),
                                OscType::Int(1),
                                OscType::Int(1),
                            ],
                            commands.iter().map(to_message).collect(),
                        );
                        let _ = socket.send_to(&bytes, from).await;
                    }
                    "/relay/unsubscribe" => {
                        log.lock().unwrap().push("unsubscribe".into());
                        *sub.lock().unwrap() = None;
                    }
                    _ => {}
                }
            }
        });
        me
    }

    /// Send a change that "appeared on DMX" `ago` seconds ago. `skip` burns sequence numbers to
    /// fake a lost packet.
    async fn change(&self, commands: Vec<FixtureCommand>, ago: f64, skip: i64) {
        {
            let mut state = self.state.lock().unwrap();
            for c in &commands {
                match state.iter_mut().find(|e| e.a == c.a) {
                    Some(e) => *e = c.clone(),
                    None => state.push(c.clone()),
                }
            }
        }
        let Some(to) = *self.subscriber.lock().unwrap() else {
            return;
        };
        let seq = {
            let mut s = self.seq.lock().unwrap();
            *s += 1 + skip;
            *s
        };
        let bytes = packet(
            self.clock.wall() + OFFSET - ago,
            [
                OscType::Int(seq as i32),
                OscType::String("event".into()),
                OscType::Int(1),
                OscType::Int(1),
            ],
            commands.iter().map(to_message).collect(),
        );
        self.socket.send_to(&bytes, to).await.unwrap();
    }

    fn asked(&self, what: &str) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|w| *w == what)
            .count()
    }
}

// ---------------------------------------------------------------------------- fake http agent

type Active = Arc<Mutex<Vec<String>>>;

async fn serve_http(active: Active, clock: Arc<dyn Clock>) -> u16 {
    async fn time(State((_, clock)): State<(Active, Arc<dyn Clock>)>) -> Response {
        axum::Json(json!({"t": (clock.wall() + OFFSET) * 1000.0})).into_response()
    }
    async fn log(
        State((active, clock)): State<(Active, Arc<dyn Clock>)>,
        Query(_q): Query<BTreeMap<String, String>>,
    ) -> Response {
        axum::Json(json!({
            "events": [],
            "state": {
                "online": true,
                "active": *active.lock().unwrap(),
                "seq": 1,
                "server_time": (clock.wall() + OFFSET) * 1000.0,
            },
        }))
        .into_response()
    }
    let app = Router::new()
        .route("/time", get(time))
        .route("/log", get(log))
        .with_state((active, clock));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    port
}

// ---------------------------------------------------------------------------------------- rig

struct Rig {
    relay: FakeRelay,
    bus: EventBus,
    saved: Arc<Mutex<Vec<SongLooks>>>,
    attempts: Arc<Mutex<usize>>,
    settings: Arc<Mutex<LinkSettings>>,
    link: LightkeyLink,
    /// While true the timeline's save does not answer (a slow fit and save, F-H5).
    hold: Arc<std::sync::atomic::AtomicBool>,
    /// The titles whose save came back, in that order (`saved` has them when it begins).
    landed: Arc<Mutex<Vec<String>>>,
    /// The clock the link, the fake relay and the fake HTTP agent all read.
    clock: Arc<dyn Clock>,
}

fn cmd(a: &str, v: Vec<FixtureArg>) -> FixtureCommand {
    FixtureCommand::new(a, v)
}
fn f(x: f64) -> FixtureArg {
    FixtureArg::Float(x)
}
fn dim(name: &str, x: f64) -> FixtureCommand {
    cmd(&format!("/fixture/{name}/overrides/dimmer"), vec![f(x)])
}
fn color(name: &str, r: f64, g: f64, b: f64) -> FixtureCommand {
    cmd(
        &format!("/fixture/{name}/overrides/color"),
        vec![f(r), f(g), f(b)],
    )
}

impl Rig {
    async fn new(initial: Vec<FixtureCommand>) -> Self {
        Self::with_row_limit(initial, usize::MAX).await
    }

    /// A rig whose timeline refuses a song of more than `limit` rows (`LooksError::TooLarge`),
    /// as the real one does past its caps. Every attempt is counted in `attempts`.
    async fn with_row_limit(initial: Vec<FixtureCommand>, limit: usize) -> Self {
        Self::with_limits(initial, limit, limit).await
    }

    /// A rig whose link fits inside `caps_rows` rows while the timeline refuses more than
    /// `limit` (rows already in the song's timeline take room the link cannot see).
    async fn with_limits(initial: Vec<FixtureCommand>, limit: usize, caps_rows: usize) -> Self {
        Self::build(initial, limit, caps_rows, None, false).await
    }

    /// A rig whose link, relay and HTTP agent read `clock` instead of the system clock.
    async fn with_clock(initial: Vec<FixtureCommand>, clock: Arc<dyn Clock>) -> Self {
        Self::build_with_clock(initial, usize::MAX, usize::MAX, None, false, clock).await
    }

    /// The general rig: the timeline refuses more than `limit` rows (or, with `fail`, fails every
    /// save as a full disk would), the link fits inside `caps_rows` rows and keeps raw
    /// recordings in `recordings_dir`.
    async fn build(
        initial: Vec<FixtureCommand>,
        limit: usize,
        caps_rows: usize,
        recordings_dir: Option<std::path::PathBuf>,
        fail: bool,
    ) -> Self {
        Self::build_with_clock(
            initial,
            limit,
            caps_rows,
            recordings_dir,
            fail,
            Arc::new(SystemClock::default()),
        )
        .await
    }

    async fn build_with_clock(
        initial: Vec<FixtureCommand>,
        limit: usize,
        caps_rows: usize,
        recordings_dir: Option<std::path::PathBuf>,
        fail: bool,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let bus = EventBus::new();
        Self::build_on(bus, initial, limit, caps_rows, recordings_dir, fail, clock).await
    }

    async fn build_on(
        bus: EventBus,
        initial: Vec<FixtureCommand>,
        limit: usize,
        caps_rows: usize,
        recordings_dir: Option<std::path::PathBuf>,
        fail: bool,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let relay = FakeRelay::start(initial, clock.clone()).await;
        let active: Active = Arc::new(Mutex::new(vec!["Warm".into()]));
        let http_port = serve_http(active, clock.clone()).await;
        let settings = Arc::new(Mutex::new((
            true,
            true,
            "127.0.0.1".to_string(),
            LightkeySettings {
                api_url: format!("http://127.0.0.1:{http_port}"),
                replay: true,
                ..LightkeySettings::default()
            },
        )));
        let provider_settings = settings.clone();
        let provider: stagepilot_lights::lightkey_link::SettingsProvider =
            Arc::new(move || provider_settings.lock().unwrap().clone());
        let saved: Arc<Mutex<Vec<SongLooks>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_saved = saved.clone();
        let attempts = Arc::new(Mutex::new(0usize));
        let sink_attempts = attempts.clone();
        let hold = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sink_hold = hold.clone();
        let landed: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink_landed = landed.clone();
        let sink: LooksSink = Arc::new(move |looks| {
            assert_ne!(looks.song_title, PANICS, "the save of this song panics");
            *sink_attempts.lock().unwrap() += 1;
            let refused = looks.rows.len() > limit;
            let (landed, title) = (sink_landed.clone(), looks.song_title.clone());
            if !refused {
                sink_saved.lock().unwrap().push(looks);
            }
            let hold = sink_hold.clone();
            Box::pin(async move {
                while hold.load(std::sync::atomic::Ordering::SeqCst) {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                if fail {
                    Err(stagepilot_lights::lightkey_link::LooksError::Failed(
                        "disk full".into(),
                    ))
                } else if refused {
                    Err(stagepilot_lights::lightkey_link::LooksError::TooLarge)
                } else {
                    landed.lock().unwrap().push(title);
                    Ok(())
                }
            })
        });
        let link = LightkeyLink::new(
            bus.clone(),
            provider,
            LinkOptions {
                looks_sink: Some(sink),
                relay_port: relay.port,
                caps: stagepilot_lights::lightkey_fit::Caps {
                    rows: caps_rows,
                    ..stagepilot_lights::lightkey_fit::Caps::default()
                },
                recordings_dir,
                clock: clock.clone(),
                ..LinkOptions::default()
            },
        );
        Self {
            relay,
            bus,
            saved,
            attempts,
            settings,
            link,
            hold,
            landed,
            clock,
        }
    }

    async fn connect(&self) {
        self.link.start().await;
        wait_for(|| self.link.status().link == Link::Connected, 3.0).await;
        wait_for(
            || {
                self.link
                    .status()
                    .fixtures
                    .is_some_and(|s| s.link == FixtureLink::Live)
            },
            3.0,
        )
        .await;
    }

    /// Starts `song` now (on the rig's clock) and returns the moment its second 0 was stamped.
    async fn song_start(&self, song: &Song) -> DateTime<Utc> {
        let started_at = datetime(self.clock.wall());
        self.bus
            .publish(new_event(
                EventType::SongStarted,
                "t",
                EventPayload::Song {
                    song: song.clone(),
                    index: 0,
                    position_seconds: None,
                    observed_at: None,
                },
            ))
            .await;
        self.bus
            .publish(new_event(
                EventType::TimerStarted,
                "t",
                EventPayload::Timer(TimerPayload {
                    duration_seconds: song.duration_seconds.unwrap_or(0),
                    song: Some(song.clone()),
                    started_at: Some(started_at),
                    ..TimerPayload::default()
                }),
            ))
            .await;
        started_at
    }

    /// Makes the link read its connection now, at the clock's present time, instead of at its next
    /// poll (every 0.25 s of real time): the recorded stretch opens or closes at the second the
    /// test is at. Asking again for the decision of a song already started changes nothing else.
    fn settle(&self, song: &Song, started_at: DateTime<Utc>) {
        self.link.decide_for_start(song, Some(started_at));
    }

    async fn song_stop(&self, song: &Song, position: f64) {
        self.bus
            .publish(new_event(
                EventType::TimerStopped,
                "t",
                EventPayload::Timer(TimerPayload {
                    duration_seconds: 0,
                    song: Some(song.clone()),
                    position_seconds: Some(position),
                    remaining_seconds: Some(0),
                    ..TimerPayload::default()
                }),
            ))
            .await;
    }
}

async fn wait_for(check: impl Fn() -> bool, timeout: f64) {
    wait_until("condition", check, timeout).await;
}

/// `wait_for` that says which step it was waiting for when it gives up.
async fn wait_until(what: &str, check: impl Fn() -> bool, timeout: f64) {
    let end = Instant::now() + Duration::from_secs_f64(timeout);
    while Instant::now() < end {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{what} not reached in time");
}

async fn pause(seconds: f64) {
    tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
}

fn song(duration: u32) -> Song {
    Song {
        id: "item-1".into(),
        title: "Holy Forever".into(),
        duration_seconds: Some(duration),
        order: 1,
        service_sequence: None,
        is_generic: false,
        source_song_id: Some("song-1".into()),
        description: None,
        formatted_duration: None,
        key_name: None,
    }
}

// ----------------------------------------------------------------------------------- tests

#[tokio::test(flavor = "multi_thread")]
async fn subscribes_measures_the_clock_and_reports_live_fixtures() {
    let rig = Rig::new(vec![dim("P1", 0.0), color("P1", 0.0, 0.0, 0.0)]).await;
    rig.connect().await;
    let status = rig.link.status().fixtures.unwrap();
    assert_eq!(status.link, FixtureLink::Live);
    assert_eq!(status.fixtures, 3);
    assert_eq!(status.lost_packets, 0);
    wait_for(|| rig.relay.asked("ping") >= 12, 3.0).await;
    assert!(rig.relay.asked("subscribe") >= 1);
    rig.link.stop().await;
    wait_for(|| rig.relay.asked("unsubscribe") >= 1, 2.0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_that_never_answers_leaves_the_strip_as_before() {
    let rig = Rig::new(vec![]).await;
    // point the link at a UDP port nobody listens on
    drop(rig.relay.socket.clone());
    let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port();
    let link = {
        let settings = rig.settings.clone();
        let provider: stagepilot_lights::lightkey_link::SettingsProvider =
            Arc::new(move || settings.lock().unwrap().clone());
        LightkeyLink::new(
            rig.bus.clone(),
            provider,
            LinkOptions {
                relay_port: port,
                ..LinkOptions::default()
            },
        )
    };
    link.start().await;
    wait_for(|| link.status().link == Link::Connected, 3.0).await;
    pause(0.4).await;
    assert!(link.status().fixtures.is_none()); // nothing to show: cue recording is untouched
    link.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn records_fixture_changes_at_song_time_with_the_clock_offset_removed() {
    let rig = Rig::new(vec![
        dim("P1", 0.0),
        color("P1", 0.0, 0.0, 0.0),
        dim("P2", 0.5),
    ])
    .await;
    rig.connect().await;
    assert_eq!(
        rig.link.set_recording(true).await,
        "Recording starts with the next song."
    );
    let started = rig.song_start(&song(2)).await;
    // song seconds on the clock the link reads: sleeps run long on a loaded machine, and the
    // rows are stamped with the moment of each change, not with the length of the sleep
    let song_second = || rig.clock.wall() - datetime_seconds(started);
    assert_eq!(
        rig.link.status().message.as_deref(),
        Some("Recording Holy Forever.")
    );
    assert!(rig.link.status().fixtures.unwrap().recording);
    pause(0.5).await;
    let dimmer_at = song_second();
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 0).await;
    pause(0.6).await;
    let colour_at = song_second();
    rig.relay
        .change(vec![color("P1", 1.0, 0.0, 0.0)], 0.0, 0)
        .await;
    pause(1.2).await;
    rig.song_stop(&song(2), 2.0).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 3.0).await;
    let saved = rig.saved.lock().unwrap().remove(0);
    assert_eq!(saved.song_key, "song-1");
    assert_eq!(saved.song_title, "Holy Forever");
    assert!(saved
        .rows
        .iter()
        .all(|row| row.source == OscCueSource::Captured && row.color.is_none()));
    let dimmer = |row: &stagepilot_core::config::OscLightingCue| {
        row.messages
            .iter()
            .any(|m| m.address == "/fixture/P1/overrides/dimmer")
    };
    // the starting state at 0.0, then the dimmer and the colour at the song second each was sent,
    // on the 0.5 s grid (half a step, plus a little for the time between the reading and the
    // packet); the Lightkey clock is 5 s ahead and song times still come out right
    let times: Vec<f64> = saved.rows.iter().map(|r| r.at_seconds).collect();
    assert_eq!(times.len(), 3, "{times:?}");
    assert_eq!(times[0], 0.0);
    assert!(
        (times[1] - dimmer_at).abs() <= 0.3,
        "{times:?} sent at {dimmer_at}"
    );
    assert!(
        (times[2] - colour_at).abs() <= 0.3,
        "{times:?} sent at {colour_at}"
    );
    assert!(dimmer(&saved.rows[1]));
    assert_eq!(saved.rows[2].messages.len(), 1);
    assert_eq!(
        saved.rows[2].messages[0].address,
        "/fixture/P1/overrides/color"
    );
    // P2 never moved but is lit: it is in the starting look and nowhere else, and the capture
    // says it holds the starting look of both lights
    assert!(saved.rows[0]
        .messages
        .iter()
        .any(|m| m.address == "/fixture/P2/overrides/dimmer"));
    assert!(saved.rows[1..]
        .iter()
        .all(|r| r.messages.iter().all(|m| !m.address.contains("/P2/"))));
    assert_eq!(saved.rows[0].label, "Look - 2 fixtures");
    assert_eq!(saved.status.start_lights, Some(2));
    assert_eq!(
        rig.link.status().message.as_deref(),
        Some("Saved 3 looks to Holy Forever's timeline.")
    );
    assert_eq!(rig.link.status().captured.unwrap().looks, 3);
    rig.link.stop().await;
}

/// The relay's state of a fixture that never moves is the song's starting look: a lit house light
/// is stored in full, a dark one only as what keeps it dark.
#[tokio::test(flavor = "multi_thread")]
async fn the_starting_look_holds_lights_that_never_change_and_the_status_counts_them() {
    let rig = Rig::new(vec![
        dim("P1", 0.0),
        dim("H1", 0.7),
        color("H1", 1.0, 0.8, 0.6),
        dim("H2", 0.0),
        color("H2", 0.0, 0.0, 0.0),
        dim("H3", 0.0),
    ])
    .await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(2)).await;
    pause(0.5).await;
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 0).await;
    pause(1.8).await;
    rig.song_stop(&song(2), 2.0).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 3.0).await;
    let saved = rig.saved.lock().unwrap().remove(0);
    assert_eq!(saved.status.start_lights, Some(4));
    let first: Vec<&str> = saved.rows[0]
        .messages
        .iter()
        .map(|m| m.address.as_str())
        .collect();
    assert!(first.contains(&"/fixture/H1/overrides/dimmer"));
    assert!(first.contains(&"/fixture/H1/overrides/color"), "{first:?}");
    // H2 and H3 are dark: the dimmer that keeps them dark, not the colour
    assert!(first.contains(&"/fixture/H2/overrides/dimmer"));
    assert!(!first.contains(&"/fixture/H2/overrides/color"), "{first:?}");
    assert!(first.contains(&"/fixture/H3/overrides/dimmer"));
    assert!(first.contains(&"/fixture/P1/overrides/dimmer"));
    assert_eq!(saved.rows[0].at_seconds, 0.0);
    let text = rig.link.status().message.unwrap();
    assert!(text.starts_with("Saved "), "{text}");
    assert!(!text.contains("could not be read"), "{text}");
    rig.link.stop().await;
}

/// A relay with nothing to read at the start: the capture is saved as today, without a starting
/// look, and the status says so in plain words.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_state_that_cannot_be_read_saves_the_capture_and_says_so() {
    let rig = Rig::new(vec![]).await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(2)).await;
    pause(0.5).await;
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 0).await;
    pause(0.4).await;
    rig.relay.change(vec![dim("P1", 0.2)], 0.0, 0).await;
    pause(1.2).await;
    rig.song_stop(&song(2), 2.0).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 3.0).await;
    let saved = rig.saved.lock().unwrap().remove(0);
    assert_eq!(saved.status.start_lights, Some(0));
    assert!(!saved.rows.is_empty(), "the capture is not discarded");
    let text = rig.link.status().message.unwrap();
    assert!(
        text.starts_with("Saved ")
            && text.contains("The starting look of the other lights could not be read."),
        "{text}"
    );
    rig.link.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_pause_does_not_end_or_save_the_recording() {
    // R-01: pause at 70 % of the song, resume in place, finish: one save covering the whole song.
    let rig = Rig::new(vec![dim("P1", 0.0)]).await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(10)).await;
    pause(0.3).await;
    rig.relay.change(vec![dim("P1", 0.4)], 0.0, 0).await;
    // The operator pauses at 7 s: a stop request with the position, then the timer's own event.
    for kind in [EventType::TimerStopRequested, EventType::TimerStopped] {
        rig.bus
            .publish(new_event(
                kind,
                "t",
                EventPayload::Timer(TimerPayload {
                    duration_seconds: 3,
                    song: Some(song(10)),
                    position_seconds: (kind == EventType::TimerStopRequested).then_some(7.0),
                    remaining_seconds: Some(3),
                    ..TimerPayload::default()
                }),
            ))
            .await;
    }
    pause(0.6).await;
    assert!(
        rig.saved.lock().unwrap().is_empty(),
        "a pause is not the end of the song"
    );
    // Resume in place, change the light, and let the song end.
    rig.bus
        .publish(new_event(
            EventType::TimerResumed,
            "t",
            EventPayload::Timer(TimerPayload {
                duration_seconds: 3,
                song: Some(song(10)),
                started_at: Some(Utc::now()),
                position_seconds: Some(7.0),
                remaining_seconds: Some(3),
                running: true,
                ..TimerPayload::default()
            }),
        ))
        .await;
    pause(0.3).await;
    rig.relay.change(vec![dim("P1", 0.9)], 0.0, 0).await;
    pause(0.3).await;
    rig.song_stop(&song(10), 10.0).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 3.0).await;
    assert_eq!(rig.saved.lock().unwrap().len(), 1, "exactly one save");
    let saved = rig.saved.lock().unwrap().remove(0);
    let values: Vec<f64> = saved
        .rows
        .iter()
        .flat_map(|r| r.messages.iter())
        .filter_map(|m| match m.args.first() {
            Some(stagepilot_core::config::OscArgument::Float(x)) => Some(*x),
            _ => None,
        })
        .collect();
    let has = |x: f64| values.iter().any(|v| (v - x).abs() < 0.001);
    assert!(has(0.4) && has(0.9), "{values:?}");
    rig.link.stop().await;
}

/// The ProPresenter timer keeps counting into overrun, so no stop ever arrives: the capture
/// finishes by itself 5 s after the song's length, is saved once as complete, and changes in the
/// overrun neither add to it nor start another pass.
#[tokio::test(flavor = "multi_thread")]
async fn the_capture_finishes_by_itself_at_the_natural_end_of_the_song() {
    let rig = Rig::new(vec![dim("P1", 0.0)]).await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(2)).await;
    pause(0.3).await;
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 0).await;
    pause(0.5).await;
    assert!(rig.saved.lock().unwrap().is_empty(), "not before the end");
    // No stop event at all. Length 2 s + 5 s grace = 7 s after the start.
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 12.0).await;
    assert!(rig.link.status().recording_song.is_none());
    let message = rig.link.status().message.unwrap_or_default();
    assert!(message.starts_with("Saved "), "{message}");
    assert!(!message.contains("Incomplete"), "{message}");
    // Later changes in the overrun are not recorded and do not reopen the song.
    rig.relay.change(vec![dim("P1", 0.2)], 0.0, 0).await;
    pause(1.0).await;
    assert_eq!(rig.saved.lock().unwrap().len(), 1, "saved exactly once");
    assert!(rig.link.status().recording_song.is_none());
    let late = rig.saved.lock().unwrap()[0]
        .rows
        .iter()
        .any(|r| r.at_seconds > 2.0);
    assert!(!late);
    rig.link.stop().await;
}

/// "It should always save the captures": a short pass with a change is saved, as incomplete.
#[tokio::test(flavor = "multi_thread")]
async fn a_short_capture_is_saved_as_incomplete() {
    let rig = Rig::new(vec![dim("P1", 0.0)]).await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(300)).await;
    pause(0.3).await;
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 0).await;
    pause(0.3).await;
    let message = rig.link.set_recording(false).await;
    assert!(message.starts_with("Saved "), "{message}");
    assert!(
        message.contains(
            "Incomplete capture: 1 of 300 seconds recorded; it captures again next time."
        ),
        "{message}"
    );
    {
        let saved = rig.saved.lock().unwrap();
        assert_eq!(saved.len(), 1);
        assert!(!saved[0].status.complete);
    }
    rig.link.stop().await;
}

/// Quitting StagePilot mid-pass saves what was captured, as incomplete.
#[tokio::test(flavor = "multi_thread")]
async fn shutting_down_mid_pass_saves_the_capture_as_incomplete() {
    let rig = Rig::new(vec![dim("P1", 0.0)]).await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(300)).await;
    pause(0.3).await;
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 0).await;
    pause(0.3).await;
    rig.link.stop().await;
    let saved = rig.saved.lock().unwrap();
    assert_eq!(saved.len(), 1);
    assert!(!saved[0].status.complete);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_packet_is_repaired_by_asking_for_a_keyframe() {
    let rig = Rig::new(vec![dim("P1", 0.0)]).await;
    rig.connect().await;
    rig.relay.change(vec![dim("P1", 0.5)], 0.0, 0).await;
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 3).await; // three packets never arrive
    wait_for(
        || rig.link.status().fixtures.unwrap().lost_packets == 1,
        2.0,
    )
    .await;
    wait_for(|| rig.relay.asked("keyframe") >= 1, 2.0).await;
    rig.link.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recording_stores_fixture_data_only() {
    let rig = Rig::new(vec![dim("P1", 0.0)]).await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(2)).await;
    pause(0.4).await;
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 0).await;
    pause(1.8).await;
    rig.song_stop(&song(2), 2.0).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 3.0).await;
    let saved = rig.saved.lock().unwrap().remove(0);
    let json = format!("{:?}", saved.rows);
    assert!(!json.contains("Warm"), "cue names were stored: {json}");
    assert!(saved.rows.iter().all(|r| r
        .messages
        .iter()
        .all(|m| m.address.starts_with("/fixture/"))));
    rig.link.stop().await;
}

/// A recording that runs on past the song's scheduled length (events after the end) used to
/// pile into one oversize event and lose the whole capture on the rig.
#[tokio::test(flavor = "multi_thread")]
async fn a_recording_past_the_song_end_with_a_huge_change_still_saves() {
    let rig = Rig::new(vec![dim("P1", 0.0)]).await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(2)).await;
    pause(0.3).await;
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 0).await;
    pause(1.9).await; // past the 2 s the song was scheduled for
                      // 2500 distinct addresses change after the end
    for batch in 0..50 {
        let late: Vec<FixtureCommand> = (0..50)
            .map(|n| dim(&format!("L{batch}x{n}"), 0.7))
            .collect();
        rig.relay.change(late, 0.0, 0).await;
    }
    pause(0.3).await;
    rig.song_stop(&song(2), 2.2).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 3.0).await;
    let saved = rig.saved.lock().unwrap().remove(0);
    assert!(saved.rows.iter().any(|r| r
        .messages
        .iter()
        .any(|m| m.address == "/fixture/P1/overrides/dimmer")));
    assert!(saved.rows.iter().all(|r| r.at_seconds <= 2.0));
    // R-02 (late changes folded into the final row) is covered exactly by the `thin` and
    // `LookRecorder` unit tests; over UDP the relay may lose some or all of the burst, so this
    // test only checks that the capture survives it.
    rig.link.stop().await;
}

/// A song too large for the caps is fitted again at a looser tolerance, not dropped, and the
/// status message says so. (The Detail setting no longer changes the result.)
#[tokio::test(flavor = "multi_thread")]
async fn a_song_too_large_for_the_caps_is_fitted_at_twice_the_tolerance_and_says_so() {
    use stagepilot_core::config::LightkeyDetail;
    let rig = Rig::with_row_limit(vec![dim("P1", 0.0)], 5).await;
    rig.settings.lock().unwrap().3.detail = LightkeyDetail::Fine; // ignored
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(2)).await;
    pause(2.0).await;
    // a 5 % zigzag in 60 ms steps (more rows than the cap at 3 %, one ramp at 6 %), delivered with the song time it happened at
    for k in 0..30u32 {
        let at = 1.9 - f64::from(k) * 0.06;
        rig.relay
            .change(vec![dim("P1", 0.1 + f64::from(k % 2) * 0.05)], at, 0)
            .await;
    }
    pause(0.2).await;
    rig.song_stop(&song(2), 2.0).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 3.0).await;
    let saved = rig.saved.lock().unwrap().remove(0);
    assert!(saved.rows.len() <= 5, "{} rows", saved.rows.len());
    let message = rig.link.status().message.unwrap_or_default();
    assert!(*rig.attempts.lock().unwrap() >= 1);
    assert!(message.contains("fitted loosely"), "message: {message}");
    assert!(message.starts_with("Saved "), "message: {message}");
    rig.link.stop().await;
}

/// One short recording: a ramp and a step, delivered with the song time they happened at.
async fn record_a_short_song(rig: &Rig) {
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(2)).await;
    pause(2.0).await;
    for k in 0..10u32 {
        let at = 1.9 - f64::from(k) * 0.06;
        rig.relay
            .change(vec![dim("P1", 0.1 + f64::from(k % 2) * 0.5)], at, 0)
            .await;
    }
    pause(0.2).await;
    rig.song_stop(&song(2), 2.0).await;
}

/// The raw recording of every finished song is kept next to the settings, before the fit.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_song_leaves_its_raw_recording_in_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("lightkey-recordings");
    let rig = Rig::build(
        vec![dim("P1", 0.0)],
        usize::MAX,
        usize::MAX,
        Some(folder.clone()),
        false,
    )
    .await;
    record_a_short_song(&rig).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 5.0).await;
    let files: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let recording = stagepilot_lights::lightkey_recording::load(&files[0]).unwrap();
    assert!(recording.changes.len() >= 5);
    assert_eq!(recording.duration_seconds, 2.0);
    rig.link.stop().await;
}

/// A folder that cannot be written (here: under a file) never stops the save.
#[tokio::test(flavor = "multi_thread")]
async fn an_unwritable_recordings_folder_does_not_stop_the_save() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("a-file");
    std::fs::write(&blocker, b"x").unwrap();
    let rig = Rig::build(
        vec![dim("P1", 0.0)],
        usize::MAX,
        usize::MAX,
        Some(blocker.join("lightkey-recordings")),
        false,
    )
    .await;
    record_a_short_song(&rig).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 5.0).await;
    let message = rig.link.status().message.unwrap_or_default();
    assert!(message.starts_with("Saved "), "message: {message}");
    rig.link.stop().await;
}

/// A real storage failure is the only way a song is lost, and the operator is told where the
/// raw recording is.
#[tokio::test(flavor = "multi_thread")]
async fn a_storage_failure_says_where_the_raw_recording_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("lightkey-recordings");
    let rig = Rig::build(
        vec![dim("P1", 0.0)],
        usize::MAX,
        usize::MAX,
        Some(folder.clone()),
        true,
    )
    .await;
    record_a_short_song(&rig).await;
    wait_for(
        || {
            rig.link
                .status()
                .message
                .is_some_and(|m| m.starts_with("Could not save"))
        },
        5.0,
    )
    .await;
    let message = rig.link.status().message.unwrap_or_default();
    assert_eq!(
        message,
        format!(
            "Could not save the looks to the timeline. The raw recording is kept in {}.",
            folder.display()
        )
    );
    assert!(!message.contains("too many rows"));
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    rig.link.stop().await;
}

/// The timeline has less room than the link knew of (manual rows are already in the song): the
/// capture is trimmed further and saved, never dropped, and the status says it was simplified.
#[tokio::test(flavor = "multi_thread")]
async fn a_timeline_with_less_room_than_the_caps_still_gets_the_capture_trimmed() {
    let rig = Rig::with_limits(vec![dim("P1", 0.0)], 5, usize::MAX).await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(2)).await;
    pause(2.0).await;
    for k in 0..30u32 {
        let at = 1.9 - f64::from(k) * 0.06;
        rig.relay
            .change(vec![dim("P1", 0.1 + f64::from(k % 2) * 0.5)], at, 0)
            .await;
    }
    pause(0.2).await;
    rig.song_stop(&song(2), 2.0).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 5.0).await;
    let saved = rig.saved.lock().unwrap().remove(0);
    assert!(saved.rows.len() <= 5, "{} rows", saved.rows.len());
    assert!(
        *rig.attempts.lock().unwrap() >= 2,
        "the first try was refused"
    );
    let message = rig.link.status().message.unwrap_or_default();
    assert!(message.starts_with("Saved "), "message: {message}");
    assert!(message.contains("simplified"), "message: {message}");
    assert_eq!(
        saved.status.simplified.as_ref().map(|s| s.stage.as_str()),
        Some("trimmed")
    );
    rig.link.stop().await;
}

/// Rig finding 7: the relay was frozen when a clock-ping burst was sent, so the answers carried
/// the time they were finally processed and the offset came out wrong by half the freeze. The
/// changes recorded after it were stored early until the next burst. The stored times must come
/// out right: the burst is repeated soon, the better estimate wins, and the changes dated with
/// the poor one are moved.
#[tokio::test(flavor = "multi_thread")]
async fn a_frozen_relay_during_the_clock_burst_does_not_leave_a_wrong_offset_in_the_take() {
    let rig = Rig::new(vec![dim("P1", 0.0), dim("P2", 0.0)]).await;
    rig.connect().await;
    assert_eq!(
        rig.link.set_recording(true).await,
        "Recording starts with the next song."
    );
    let started = rig.song_start(&song(30)).await;
    // song seconds, read on the clock the link reads, from the moment the song was stamped
    let song_second = || rig.clock.wall() - datetime_seconds(started);
    pause(0.5).await;
    // the relay session restarts (a new burst) while the relay process is frozen
    *rig.relay.frozen.lock().unwrap() = true;
    rig.settings.lock().unwrap().1 = false;
    pause(0.3).await;
    rig.settings.lock().unwrap().1 = true;
    // the link restarts its relay session within 2 s; the freeze outlasts that and the burst
    pause(3.0).await;
    *rig.relay.frozen.lock().unwrap() = false;
    pause(1.0).await;
    wait_for(
        || {
            rig.link
                .status()
                .fixtures
                .is_some_and(|s| s.link == FixtureLink::Live)
        },
        5.0,
    )
    .await;
    pause(0.3).await;
    let first = song_second();
    rig.relay.change(vec![dim("P1", 1.0)], 0.0, 0).await;
    // the clock is asked again soon after a poor answer; the second change comes after that
    pause(4.0).await;
    let second = song_second();
    rig.relay.change(vec![dim("P2", 1.0)], 0.0, 0).await;
    pause(0.5).await;
    // a stop at the song's end finishes the pass
    rig.song_stop(&song(30), 30.0).await;
    wait_for(|| !rig.saved.lock().unwrap().is_empty(), 3.0).await;
    let saved = rig.saved.lock().unwrap().remove(0);
    let at = |fixture: &str| -> f64 {
        saved
            .rows
            .iter()
            .find(|r| {
                r.messages
                    .iter()
                    .any(|m| m.address == format!("/fixture/{fixture}/overrides/dimmer"))
                    && r.at_seconds > 0.0
            })
            .unwrap_or_else(|| panic!("no row for {fixture}: {:?}", saved.rows))
            .at_seconds
    };
    assert!(
        (at("P1") - first).abs() <= 0.15,
        "change after the freeze stored at {} but happened at {first}",
        at("P1")
    );
    assert!(
        (at("P2") - second).abs() <= 0.15,
        "later change stored at {} but happened at {second}",
        at("P2")
    );
    rig.link.stop().await;
}

/// What one take with a link drop and a seek left behind, and the song seconds the test put it
/// through. Every second here is a time on the rig's `StepClock`, the one the link stamps with.
struct Take {
    saved: SongLooks,
    message: String,
    /// The song second the stream was dropped at.
    dropped: f64,
    /// The song second the stream was back, with a snapshot of every property.
    reopened: f64,
    /// The song second the seek left.
    left: f64,
    /// The song second the seek jumped to.
    target: f64,
}

impl Take {
    /// The seconds the link was recording: from the start to the drop, from the reconnection to
    /// the seek, and from the seek's target to the song's end.
    fn recorded(&self, duration: u32) -> f64 {
        self.dropped + (self.left - self.reopened) + (f64::from(duration) - self.target)
    }
}

/// One take with a link drop and a seek forward, on a clock that moves only when the test moves
/// it. The song second of every step (the drop, the reconnection, the seek) is chosen here and is
/// the second the link stamps: how fast the machine runs changes how long the test waits for
/// the link to answer, never the seconds it records. (It used to read the real clock around real
/// sleeps and compare the result with what the link counted from its own polls, which fall
/// at other moments: on a slow runner they came apart by more than the allowed second.)
async fn take_with_a_drop_and_a_seek(duration: u32, skip: f64) -> Take {
    // far above any real wait: these only fail a hang, not a slow machine
    const WAIT: f64 = 60.0;
    let clock = StepClock::new();
    let rig = Rig::with_clock(vec![dim("P1", 0.0), dim("P2", 0.0)], clock.clone()).await;
    rig.connect().await;
    rig.link.set_recording(true).await;
    let s = song(duration);
    let started = rig.song_start(&s).await;
    rig.settle(&s, started);
    // the relay sends single-precision floats
    let is = |name: &str, x: f64| {
        rig.link
            .fixture_value(&format!("/fixture/{name}/overrides/dimmer"))
            .is_some_and(|v| (v - x).abs() < 0.001)
    };
    // song second 0.4: P1 moves
    clock.advance(0.4);
    rig.relay.change(vec![dim("P1", 0.3)], 0.0, 0).await;
    wait_until("the first change of P1", || is("P1", 0.3), WAIT).await;
    // song second 0.8: the stream drops; P1 moves while nobody is listening
    clock.advance(0.4);
    let dropped = clock.now();
    rig.settings.lock().unwrap().1 = false;
    rig.settle(&s, started);
    wait_until(
        "the stream to drop",
        || {
            rig.link
                .status()
                .fixtures
                .is_none_or(|s| s.link != FixtureLink::Live)
        },
        WAIT,
    )
    .await;
    // The link has only SENT its unsubscribe by now. Wait until the relay has read it: otherwise
    // the relay still has a subscriber and sends the next change to the link's closed socket,
    // which Windows answers with a connection reset on the relay's next read.
    wait_until(
        "the relay to read the unsubscribe",
        || rig.relay.asked("unsubscribe") >= 1,
        WAIT,
    )
    .await;
    // song second 2.3: the stream is back
    clock.advance(1.5);
    rig.relay.change(vec![dim("P1", 0.6)], 0.0, 0).await;
    rig.settings.lock().unwrap().1 = true;
    // the new keyframe carries P1 = 0.6: the link is live again and has read it
    wait_until("the keyframe with P1 = 0.6", || is("P1", 0.6), WAIT).await;
    wait_until(
        "the link to be live again",
        || {
            rig.link
                .status()
                .fixtures
                .is_some_and(|s| s.link == FixtureLink::Live)
        },
        WAIT,
    )
    .await;
    let reopened = clock.now();
    rig.settle(&s, started);
    // song second 3.1: the operator seeks forward `skip` seconds, the song keeps running
    clock.advance(0.8);
    let left = clock.now();
    let target = left + skip;
    rig.bus
        .publish(new_event(
            EventType::TimerSeeked,
            "t",
            EventPayload::Timer(TimerPayload {
                duration_seconds: duration,
                song: Some(s.clone()),
                position_seconds: Some(target),
                running: true,
                started_at: Some(datetime(clock.wall())),
                ..TimerPayload::default()
            }),
        ))
        .await;
    clock.advance(0.5);
    rig.relay.change(vec![dim("P2", 0.9)], 0.0, 0).await;
    wait_until("the change of P2 after the seek", || is("P2", 0.9), WAIT).await;
    clock.advance(0.5);
    rig.song_stop(&s, f64::from(duration)).await;
    wait_until(
        "the take to be saved",
        || !rig.saved.lock().unwrap().is_empty(),
        WAIT,
    )
    .await;
    assert_eq!(rig.saved.lock().unwrap().len(), 1, "saved exactly once");
    let saved = rig.saved.lock().unwrap().remove(0);
    let message = rig.link.status().message.unwrap_or_default();
    rig.link.stop().await;
    Take {
        saved,
        message,
        dropped,
        reopened,
        left,
        target,
    }
}

fn dimmer_rows(saved: &SongLooks, fixture: &str, value: f64) -> Vec<f64> {
    saved
        .rows
        .iter()
        .filter(|r| {
            r.messages.iter().any(|m| {
                m.address == format!("/fixture/{fixture}/overrides/dimmer")
                    && matches!(m.args.first(), Some(stagepilot_core::config::OscArgument::Float(x)) if (x - value).abs() < 0.001)
            })
        })
        .map(|r| r.at_seconds)
        .collect()
}

/// Hunter, 2026-11-06: a capture is complete even when it misses a few seconds anywhere (a drop,
/// a seek forward). The link drop does not end the pass, the seek does not discard it, the
/// stretch after each gap starts with the value the property has by then, and the status counts
/// the seconds recorded in total.
#[tokio::test(flavor = "multi_thread")]
async fn a_take_with_a_drop_and_a_seek_is_saved_once_complete_with_the_gaps_counted() {
    let take = take_with_a_drop_and_a_seek(12, 3.0).await;
    let Take {
        saved,
        message,
        reopened,
        target,
        ..
    } = &take;
    // the link counts exactly the stretches it recorded: 0.8 + 0.8 + 5.9 song seconds
    let expected = take.recorded(12);
    assert!(
        (saved.status.coverage_seconds - expected).abs() < 0.01,
        "recorded {} s, expected {expected} (dropped at {}, back at {reopened}, left at {}, target {target})",
        saved.status.coverage_seconds,
        take.dropped,
        take.left
    );
    assert!(saved.status.complete, "{:?} {message:?}", saved.status);
    assert!(
        message.contains("s of the song were not captured"),
        "{message:?}"
    );
    // P1 moved to 0.6 while the stream was down: the stretch after the drop starts with it, at
    // the second the stream was back
    let at = dimmer_rows(saved, "P1", 0.6);
    assert!(
        at.iter().any(|t| (*t - reopened).abs() < 0.01),
        "no row of P1 = 0.6 at the reconnection at {reopened}: {at:?} {:?}",
        saved.rows
    );
    // the change made after the seek is at the new position, not before it
    let after = dimmer_rows(saved, "P2", 0.9);
    assert!(
        after.iter().any(|t| *t >= target - 0.01),
        "{after:?} target {target}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_seek_that_skips_more_than_ten_seconds_saves_an_incomplete_capture() {
    let Take { saved, message, .. } = take_with_a_drop_and_a_seek(30, 18.0).await;
    assert!(!saved.status.complete, "{:?}", saved.status);
    assert!(saved.status.coverage_seconds < 20.0);
    assert!(message.contains("Incomplete capture"), "{message:?}");
    assert!(message.contains("seconds recorded"), "{message:?}");
}

// ------------------------------------------------------------------ F-H5: "Saving the recording of X..."

/// A long, busy song takes 35-45 s to fit and save after it ends and the Lighting card showed
/// nothing: it looked as if the recording was lost. `saving` is set while the fit and save run
/// and gone when the closing message is up.
///
/// The song's end is delivered on the event bus and waits for the save, so the held save is
/// watched from a second future while the recording runs.
#[tokio::test(flavor = "multi_thread")]
async fn the_status_says_saving_from_the_end_of_the_recording_until_it_is_saved() {
    let rig = Rig::new(vec![dim("P1", 0.0)]).await;
    assert!(
        rig.link.status().saving.is_none(),
        "nothing before a recording"
    );
    rig.hold.store(true, std::sync::atomic::Ordering::SeqCst);
    let watch = async {
        wait_for(|| rig.link.status().saving.is_some(), 15.0).await;
        let status = rig.link.status();
        let saving = status.saving.expect("saving");
        assert_eq!(saving.song, "Holy Forever");
        assert!(
            chrono::DateTime::parse_from_rfc3339(&saving.started_at).is_ok(),
            "{}",
            saving.started_at
        );
        assert!(
            rig.link.status().captured.is_none(),
            "still being saved: not saved yet"
        );
        // it stays while the save takes its time
        pause(0.3).await;
        assert!(rig.link.status().saving.is_some());
        // the field is in the API answer only while it is set
        let json = serde_json::to_value(rig.link.status()).unwrap();
        assert_eq!(json["saving"]["song"], "Holy Forever");
        rig.hold.store(false, std::sync::atomic::Ordering::SeqCst);
    };
    tokio::join!(record_a_short_song(&rig), watch);
    wait_for(|| rig.link.status().saving.is_none(), 15.0).await;
    let done = rig.link.status();
    let message = done.message.clone().unwrap_or_default();
    assert!(
        message.starts_with("Saved "),
        "the closing message is already up when saving clears: {message}"
    );
    assert!(done.captured.is_some());
    let json = serde_json::to_value(&done).unwrap();
    assert!(json.get("saving").is_none(), "left out when not saving");
    rig.link.stop().await;
}

/// A save that fails clears `saving` too, and the "Could not save" message stays as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_save_clears_saving_and_keeps_its_message() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("lightkey-recordings");
    let rig = Rig::build(
        vec![dim("P1", 0.0)],
        usize::MAX,
        usize::MAX,
        Some(folder.clone()),
        true,
    )
    .await;
    rig.hold.store(true, std::sync::atomic::Ordering::SeqCst);
    let watch = async {
        wait_for(|| rig.link.status().saving.is_some(), 15.0).await;
        rig.hold.store(false, std::sync::atomic::Ordering::SeqCst);
    };
    tokio::join!(record_a_short_song(&rig), watch);
    wait_for(|| rig.link.status().saving.is_none(), 15.0).await;
    let message = rig.link.status().message.unwrap_or_default();
    assert_eq!(
        message,
        format!(
            "Could not save the looks to the timeline. The raw recording is kept in {}.",
            folder.display()
        )
    );
    rig.link.stop().await;
}

/// A recording that is thrown away before any fit (nothing changed) never says "saving", and the
/// "Not saved" message is the same as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_recording_with_no_changes_never_says_saving() {
    let rig = Rig::new(vec![dim("P1", 0.0)]).await;
    rig.hold.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.connect().await;
    rig.link.set_recording(true).await;
    rig.song_start(&song(2)).await;
    pause(2.0).await;
    rig.song_stop(&song(2), 2.0).await;
    wait_for(
        || {
            rig.link
                .status()
                .message
                .is_some_and(|m| m.starts_with("Not saved"))
        },
        5.0,
    )
    .await;
    assert!(rig.link.status().saving.is_none());
    assert_eq!(
        rig.link.status().message.as_deref(),
        Some("Not saved: no fixture changes were recorded for Holy Forever.")
    );
    rig.link.stop().await;
}

// ------------------------------------------------------------------ songs played back to back

/// A rig on a clock the test moves, with Record on and every save held until the test lets go
/// (`release`): the save of a long song, without the wait.
struct Service {
    rig: Rig,
    clock: Arc<StepClock>,
}

const AT_ONCE: Duration = Duration::from_secs(5);

fn titled(title: &str, duration: u32) -> Song {
    Song {
        id: format!("item-{title}"),
        title: title.into(),
        source_song_id: Some(format!("song-{title}")),
        ..song(duration)
    }
}

impl Service {
    async fn new(initial: Vec<FixtureCommand>) -> Self {
        Self::with(initial, EventBus::new(), None, false).await
    }

    async fn with(
        initial: Vec<FixtureCommand>,
        bus: EventBus,
        recordings: Option<std::path::PathBuf>,
        fail: bool,
    ) -> Self {
        let clock = StepClock::new();
        let max = usize::MAX;
        let rig = Rig::build_on(bus, initial, max, max, recordings, fail, clock.clone()).await;
        rig.connect().await;
        rig.link.set_recording(true).await;
        rig.hold.store(true, std::sync::atomic::Ordering::SeqCst);
        Self { rig, clock }
    }

    fn release(&self) {
        self.rig
            .hold
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// `seconds` later the dimmer of `fixture` goes to `value`.
    async fn change_after(&self, seconds: f64, fixture: &str, value: f64) {
        self.clock.advance(seconds);
        self.rig
            .relay
            .change(vec![dim(fixture, value)], 0.0, 0)
            .await;
        let address = format!("/fixture/{fixture}/overrides/dimmer");
        let there = || {
            self.rig
                .link
                .fixture_value(&address)
                .is_some_and(|v| (v - value).abs() < 1e-6)
        };
        wait_until("the change", there, 3.0).await;
        pause(0.05).await; // the recorder hears of it right after the relay's state
    }

    async fn saving(&self, title: &str) {
        let is = || {
            self.rig
                .link
                .status()
                .saving
                .is_some_and(|s| s.song == title)
        };
        wait_until("saving", is, 5.0).await;
    }

    async fn landed(&self, titles: &[&str]) {
        let all = || self.rig.landed.lock().unwrap().len() >= titles.len();
        wait_until("the saves", all, 5.0).await;
        assert_eq!(*self.rig.landed.lock().unwrap(), titles);
    }

    fn saved(&self, title: &str) -> SongLooks {
        let saved = self.rig.saved.lock().unwrap();
        saved
            .iter()
            .find(|s| s.song_title == title)
            .unwrap_or_else(|| panic!("{title} was not saved"))
            .clone()
    }

    /// The countdown of `song` starts now, for a song that began `ago` seconds earlier.
    async fn start_late(&self, song: &Song, ago: f64) {
        self.publish(
            EventType::TimerStarted,
            TimerPayload {
                duration_seconds: song.duration_seconds.unwrap_or(0),
                song: Some(song.clone()),
                started_at: Some(datetime(self.clock.wall() - ago)),
                ..TimerPayload::default()
            },
        )
        .await;
    }

    async fn publish(&self, kind: EventType, payload: TimerPayload) {
        self.rig
            .bus
            .publish(new_event(kind, "t", EventPayload::Timer(payload)))
            .await;
    }
}

fn near(times: &[f64], at: f64) -> bool {
    times.iter().any(|t| (t - at).abs() < 0.11)
}

/// The next song is recorded from its own start while the song before it is still being saved.
#[tokio::test(flavor = "multi_thread")]
async fn a_song_right_after_another_is_recorded_from_its_start_while_the_first_is_saved() {
    let s = Service::new(vec![dim("P1", 0.0), dim("P2", 0.3)]).await;
    let (first, second) = (titled("First", 10), titled("Second", 20));
    s.rig.song_start(&first).await;
    s.change_after(1.0, "P1", 0.5).await;
    s.clock.advance(9.0);
    let during = async {
        s.saving("First").await;
        s.change_after(1.0, "P1", 0.9).await;
        s.change_after(2.0, "P2", 0.8).await;
        s.release();
    };
    tokio::join!(s.rig.song_start(&second), during);
    s.change_after(7.0, "P1", 0.1).await;
    s.clock.advance(10.0);
    s.rig.song_stop(&second, 20.0).await;
    s.landed(&["First", "Second"]).await;
    let saved = s.saved("Second");
    assert!(
        near(&dimmer_rows(&saved, "P1", 0.9), 1.0),
        "{:?}",
        saved.rows
    );
    assert!(
        near(&dimmer_rows(&saved, "P2", 0.8), 3.0),
        "{:?}",
        saved.rows
    );
    // The starting look is the one the song started with.
    assert!(
        near(&dimmer_rows(&saved, "P1", 0.5), 0.0),
        "{:?}",
        saved.rows
    );
    assert!(
        near(&dimmer_rows(&saved, "P2", 0.3), 0.0),
        "{:?}",
        saved.rows
    );
    assert!(saved.status.complete);
    assert!((saved.status.coverage_seconds - 20.0).abs() < 0.01);
    // And nothing of it is in the song before.
    assert!(dimmer_rows(&s.saved("First"), "P1", 0.9).is_empty());
    s.rig.link.stop().await;
}

/// Three songs in a row, with a stop, a pause and a resume, all while the first is still being
/// saved: every event is handled at once and the songs are saved one at a time, in order.
#[tokio::test(flavor = "multi_thread")]
async fn no_timer_event_waits_for_a_save_and_three_songs_are_saved_in_order() {
    let s = Service::new(vec![dim("P1", 0.0)]).await;
    let songs = [titled("One", 10), titled("Two", 10), titled("Three", 10)];
    let service = async {
        s.rig.song_start(&songs[0]).await;
        s.change_after(1.0, "P1", 0.5).await;
        s.clock.advance(9.0);
        s.rig.song_stop(&songs[0], 10.0).await;
        s.saving("One").await;
        s.rig.song_start(&songs[1]).await;
        s.change_after(1.0, "P1", 0.6).await;
        s.rig.song_stop(&songs[1], 1.0).await; // a pause
        let resumed = TimerPayload {
            duration_seconds: 9,
            song: Some(songs[1].clone()),
            started_at: Some(datetime(s.clock.wall())),
            position_seconds: Some(1.0),
            remaining_seconds: Some(9),
            running: true,
            ..TimerPayload::default()
        };
        s.publish(EventType::TimerResumed, resumed).await;
        s.clock.advance(9.0);
        s.rig.song_start(&songs[2]).await;
        s.change_after(1.0, "P1", 0.7).await;
    };
    tokio::time::timeout(AT_ONCE, service)
        .await
        .expect("an event waited for the save");
    let status = s.rig.link.status();
    assert_eq!(status.recording_song.as_deref(), Some("Three"));
    assert_eq!(status.saving.expect("saving").song, "One");
    assert_eq!(*s.rig.attempts.lock().unwrap(), 1, "one at a time");
    s.release();
    s.clock.advance(9.0);
    s.rig.song_stop(&songs[2], 10.0).await;
    s.landed(&["One", "Two", "Three"]).await;
    for (title, value) in [("One", 0.5), ("Two", 0.6), ("Three", 0.7)] {
        let saved = s.saved(title);
        assert!(saved.status.complete, "{title}: {:?}", saved.status);
        assert!(near(&dimmer_rows(&saved, "P1", value), 1.0), "{title}");
    }
    s.rig.link.stop().await;
}

/// The bus gives up on a handler after 30 s (here 0.2 s). A save may take longer: the song is
/// still saved, and the next one is recorded.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_longer_than_the_handler_timeout_still_lands() {
    let bus = EventBus::with_handler_timeout(Duration::from_millis(200));
    let s = Service::with(vec![dim("P1", 0.0)], bus, None, false).await;
    s.rig.song_start(&titled("First", 10)).await;
    s.change_after(1.0, "P1", 0.5).await;
    s.clock.advance(9.0);
    s.rig.song_start(&titled("Second", 10)).await;
    pause(0.5).await;
    let recording = s.rig.link.status().recording_song;
    s.release();
    pause(0.5).await;
    let landed = s.rig.landed.lock().unwrap().clone();
    assert_eq!(
        (recording.as_deref(), landed),
        (Some("Second"), vec!["First".to_string()])
    );
    s.rig.link.stop().await;
}

/// The song ends by itself (no event at all): the link goes on watching the helper meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn the_link_is_still_watched_while_a_song_that_ran_out_is_saved() {
    let s = Service::new(vec![dim("P1", 0.0)]).await;
    s.rig.song_start(&titled("First", 10)).await;
    s.change_after(1.0, "P1", 0.5).await;
    s.clock.advance(15.0);
    s.saving("First").await;
    s.rig.settings.lock().unwrap().0 = false; // Lighting off
    pause(1.0).await;
    s.rig.settings.lock().unwrap().0 = true;
    // Only the poll loop sets the link state: it saw Lighting go off.
    assert_eq!(s.rig.link.link_state(), Link::Off);
    s.release();
    s.landed(&["First"]).await;
    s.rig.link.stop().await;
}

/// Quitting waits for a save that is running, and for the song that was still being recorded.
#[tokio::test(flavor = "multi_thread")]
async fn quitting_during_a_save_finishes_it_and_the_song_in_progress() {
    for in_progress in [false, true] {
        let s = Service::new(vec![dim("P1", 0.0)]).await;
        s.rig.song_start(&titled("First", 10)).await;
        s.change_after(1.0, "P1", 0.5).await;
        s.clock.advance(15.0);
        s.saving("First").await;
        if in_progress {
            s.rig.song_start(&titled("Second", 100)).await;
            s.change_after(1.0, "P1", 0.6).await;
        }
        let release = async {
            pause(0.3).await;
            s.release();
        };
        tokio::join!(s.rig.link.stop(), release);
        if in_progress {
            assert_eq!(*s.rig.landed.lock().unwrap(), ["First", "Second"]);
            assert!(!s.saved("Second").status.complete);
        } else {
            assert_eq!(*s.rig.landed.lock().unwrap(), ["First"]);
        }
    }
}

/// A save that does not end never holds up the quit, writes nothing afterwards, and the raw
/// recordings of both songs are on disk.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_that_hangs_does_not_hold_up_the_quit_and_the_raw_recordings_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_path_buf();
    let initial = vec![dim("P1", 0.0)];
    let s = Service::with(initial, EventBus::new(), Some(folder.clone()), false).await;
    s.rig.song_start(&titled("First", 10)).await;
    s.change_after(1.0, "P1", 0.5).await;
    s.clock.advance(15.0);
    s.saving("First").await;
    s.rig.song_start(&titled("Second", 100)).await;
    s.change_after(1.0, "P1", 0.6).await;
    let began = Instant::now();
    s.rig.link.stop().await;
    assert!(
        began.elapsed() < Duration::from_secs(6),
        "{:?}",
        began.elapsed()
    );
    assert!(s.rig.link.status().saving.is_none());
    s.release();
    pause(0.3).await;
    assert!(
        s.rig.landed.lock().unwrap().is_empty(),
        "saved after the quit"
    );
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
}

/// The countdown starts long after the song did: the missed start is a gap, not "recorded".
#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_was_missed_is_not_counted_as_recorded() {
    let s = Service::new(vec![dim("P1", 0.2)]).await;
    s.release();
    let late = titled("Late", 40);
    s.start_late(&late, 20.0).await;
    s.change_after(5.0, "P1", 0.5).await;
    s.clock.advance(15.0);
    s.rig.song_stop(&late, 40.0).await;
    // A moment late is normal: the look is still the song's first, and the second is counted.
    let normal = titled("Normal", 40);
    s.start_late(&normal, 1.0).await;
    s.change_after(5.0, "P1", 0.8).await;
    s.clock.advance(34.0);
    s.rig.song_stop(&normal, 40.0).await;
    s.landed(&["Late", "Normal"]).await;
    let saved = s.saved("Late");
    assert!(!saved.status.complete);
    assert!((saved.status.coverage_seconds - 20.0).abs() < 0.01);
    assert!(
        near(&dimmer_rows(&saved, "P1", 0.2), 20.0),
        "{:?}",
        saved.rows
    );
    let saved = s.saved("Normal");
    assert!(saved.status.complete);
    assert!((saved.status.coverage_seconds - 39.0).abs() < 0.01);
    assert!(
        near(&dimmer_rows(&saved, "P1", 0.5), 0.0),
        "{:?}",
        saved.rows
    );
    s.rig.link.stop().await;
}

/// The same song again while its own save runs, then a reset, a settings change and Record off:
/// only the new recording is dropped, and the finished one is saved once.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_a_reset_and_record_off_do_not_touch_the_save_that_runs() {
    let s = Service::new(vec![dim("P1", 0.0)]).await;
    let same = titled("Same", 10);
    let events = async {
        s.rig.song_start(&same).await;
        s.change_after(1.0, "P1", 0.5).await;
        s.clock.advance(9.0);
        s.rig.song_start(&same).await;
        s.saving("Same").await;
        s.change_after(1.0, "P1", 0.9).await;
        assert_eq!(s.rig.link.status().recording_song.as_deref(), Some("Same"));
        s.publish(EventType::TimerResetRequested, TimerPayload::default())
            .await;
        assert!(s.rig.link.status().recording_song.is_none());
        s.rig.link.settings_changed();
        assert_eq!(s.rig.link.set_recording(false).await, "Recording is off.");
    };
    tokio::time::timeout(AT_ONCE, events)
        .await
        .expect("something waited for the save");
    assert_eq!(s.rig.link.status().saving.expect("saving").song, "Same");
    s.release();
    s.landed(&["Same"]).await;
    let saved = s.saved("Same");
    assert!(saved.status.complete);
    assert!(
        near(&dimmer_rows(&saved, "P1", 0.5), 1.0),
        "{:?}",
        saved.rows
    );
    assert!(
        dimmer_rows(&saved, "P1", 0.9).is_empty(),
        "{:?}",
        saved.rows
    );
    s.rig.link.stop().await;
    assert_eq!(s.rig.saved.lock().unwrap().len(), 1);
}

/// A save that panics costs only its own song: the next one is still saved.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_that_panics_does_not_stop_the_next_one() {
    let s = Service::new(vec![dim("P1", 0.0)]).await;
    s.release();
    for (title, value) in [(PANICS, 0.5), ("Next", 0.6)] {
        s.rig.song_start(&titled(title, 10)).await;
        s.change_after(1.0, "P1", value).await;
        s.clock.advance(9.0);
        s.rig.song_stop(&titled(title, 10), 10.0).await;
    }
    s.landed(&["Next"]).await;
    let done = || s.rig.link.status().saving.is_none();
    wait_until("the end of the save", done, 5.0).await;
    s.rig.link.stop().await;
}

/// A save that fails while the next song plays says which song it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_save_names_its_song_when_another_one_plays() {
    let s = Service::with(vec![dim("P1", 0.0)], EventBus::new(), None, true).await;
    s.rig.song_start(&titled("First", 10)).await;
    s.change_after(1.0, "P1", 0.5).await;
    s.clock.advance(9.0);
    let second = titled("Second", 10);
    tokio::time::timeout(AT_ONCE, s.rig.song_start(&second))
        .await
        .expect("the start waited for the save");
    s.saving("First").await;
    s.release();
    wait_until(
        "the end of the save",
        || s.rig.link.status().saving.is_none(),
        5.0,
    )
    .await;
    assert_eq!(
        s.rig.link.status().message.as_deref(),
        Some("First: Could not save the looks to the timeline.")
    );
    s.rig.link.stop().await;
}
