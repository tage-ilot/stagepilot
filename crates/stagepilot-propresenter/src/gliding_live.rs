//! One explicitly armed set of stage screens. Never automatically engages a layout.
use crate::{
    gliding_api::Screen,
    gliding_feed::{Feed, Picture},
    gliding_guard::{Guard, Report},
    gliding_helper::Helper,
    gliding_layout::{Installed, Scene},
    link::api::HttpApi,
};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{watch, Notify},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};

pub const RESTORING: &str = "Waiting for ProPresenter to restore your stage layout. If it does not, choose the layout in ProPresenter.";
const NOT_READY: &str =
    "Stage Screen Animated Movement has no fresh picture. Your stage layout was not changed.";
const SWITCH_FAILED: &str =
    "ProPresenter did not confirm Stage Screen Animated Movement. Restoring your stage layout.";
/// ProPresenter tells of every change here at once; asking on a timer alone would show a line late.
const STREAMS: [&str; 3] = [
    "/v1/status/slide",
    "/v1/presentation/slide_index",
    "/v1/status/layers",
];
const MANUAL: &str = "The stage layout changed. Stage Screen Animated Movement is off.";

#[derive(Debug, Clone, Copy)]
pub enum State {
    Starting,
    On,
    Restoring(&'static str),
    Off(&'static str),
}

pub struct Live {
    pub status: watch::Receiver<State>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}
impl Drop for Live {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}
impl Live {
    pub fn request_stop(&self) {
        self.stop.send_replace(true);
    }
    /// It animates its screen or is about to, and nobody has asked it to stop.
    pub fn active(&self) -> bool {
        !*self.stop.borrow() && matches!(*self.status.borrow(), State::On | State::Starting)
    }

    /// `place`: which of the helpers `follow` was started with draws this lease.
    pub fn launch(lease: Lease, helper: &Helper, follow: &Arc<Follow>, place: usize) -> Self {
        let pipe = Pipe {
            backs: helper.back.clone(),
            report: helper.report.clone(),
            truth: follow.truth[place].clone(),
            follow: follow.clone(),
        };
        let (stop, stopped) = watch::channel(false);
        let (status_tx, status) = watch::channel(State::Starting);
        let task = tokio::spawn(run(lease, pipe, status_tx, stopped));
        Self { stop, task, status }
    }
    pub async fn stop(&mut self) {
        self.stop.send_replace(true);
        let _ = timeout(Duration::from_secs(5), &mut self.task).await;
    }
}

pub struct Lease {
    api: Arc<HttpApi>,
    screens: Vec<Screen>,
    original: String,
    gliding: String,
}
impl Lease {
    pub fn new(
        api: Arc<HttpApi>,
        screens: Vec<Screen>,
        installed: &Installed,
    ) -> Result<Self, &'static str> {
        if screens.is_empty()
            || screens
                .iter()
                .any(|s| !s.layout.eq_ignore_ascii_case(&installed.original_id))
        {
            return Err("Choose the original layout on each selected stage screen before turning on Stage Screen Animated Movement.");
        }
        Ok(Self {
            api,
            screens,
            original: installed.original_id.clone(),
            gliding: installed.copy_id.clone(),
        })
    }
    fn showing(&self, map: &[Screen], layout: &str) -> bool {
        self.screens.iter().all(|s| {
            map.iter()
                .any(|r| s.id == r.id && r.layout.eq_ignore_ascii_case(layout))
        })
    }
    /// The screens which still show the generated copy. Another layout there is a person's choice, and a
    /// screen which is gone needs nothing.
    fn ours(&self, map: &[Screen]) -> Vec<Screen> {
        let ours = |s: &&Screen| {
            map.iter()
                .any(|r| s.id == r.id && r.layout.eq_ignore_ascii_case(&self.gliding))
        };
        self.screens.iter().filter(ours).cloned().collect()
    }

    async fn select_screens(&self, screens: &[Screen], layout: &str) -> bool {
        let mut requests = JoinSet::new();
        for s in screens {
            let (api, id, layout) = (self.api.clone(), s.id.clone(), layout.to_owned());
            requests.spawn(async move { api.gliding_set_layout(&id, &layout).await });
        }
        let mut ok = true;
        while let Some(r) = requests.join_next().await {
            ok &= matches!(r, Ok(true));
        }
        ok
    }
}

struct Pipe {
    backs: watch::Sender<Vec<String>>,
    report: watch::Receiver<Option<Report>>,
    truth: watch::Receiver<Truth>,
    follow: Arc<Follow>,
}

/// The one reader of ProPresenter behind all screens which are on: they change together, and a second
/// screen costs ProPresenter no second set of questions. It ends with the last screen.
pub struct Follow {
    truth: Vec<watch::Receiver<Truth>>,
    pictures: Vec<watch::Sender<Option<Arc<Picture>>>>,
    task: JoinHandle<()>,
}
impl Drop for Follow {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Follow {
    pub fn start(api: Arc<HttpApi>, root: PathBuf, helpers: &[&Helper]) -> Arc<Self> {
        let (told, truth): (Vec<_>, Vec<_>) = helpers.iter().map(|_| watch::channel(None)).unzip();
        let pictures: Vec<_> = helpers.iter().map(|h| h.picture.clone()).collect();
        let scenes = helpers.iter().map(|h| h.scene.subscribe()).collect();
        let task = tokio::spawn(follow(api, root, scenes, pictures.clone(), told));
        Arc::new(Self {
            truth,
            pictures,
            task,
        })
    }
    async fn end(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
        for p in &self.pictures {
            p.send_replace(Some(Arc::new(Picture::blank("idle"))));
        }
    }
}

fn notation(scene: &watch::Receiver<Option<Arc<Scene>>>) -> u64 {
    let scene = scene.borrow();
    let mut boxes = scene.iter().flat_map(|s| &s.boxes);
    boxes
        .find_map(|b| b.chords.as_ref().map(|c| c.notation))
        .unwrap_or_default()
}

async fn follow(
    api: Arc<HttpApi>,
    root: PathBuf,
    scenes: Vec<watch::Receiver<Option<Arc<Scene>>>>,
    pictures: Vec<watch::Sender<Option<Arc<Picture>>>>,
    told: Vec<watch::Sender<Truth>>,
) {
    let start = Instant::now();
    let mut feed = Feed::default();
    let wake = Arc::new(Notify::new());
    let mut streams = JoinSet::new(); // ends with this task
    for path in STREAMS {
        let (api, wake) = (api.clone(), wake.clone());
        streams.spawn(async move { api.gliding_follow(path, &wake).await });
    }
    loop {
        feed.notation = scenes.first().map(notation).unwrap_or_default();
        let answer = timeout(
            Duration::from_millis(650),
            feed.poll(&api, &root, start.elapsed().as_secs_f64()),
        )
        .await;
        // In the middle of a change ProPresenter has no slide for some milliseconds.
        let pause = if matches!(answer, Ok(None)) { 25 } else { 85 };
        if let Ok(Some(p)) = answer {
            for ((scene, picture), truth) in scenes.iter().zip(&pictures).zip(&told) {
                let p = Arc::new(feed.spelled(&p, notation(scene)));
                picture.send_replace(Some(p.clone()));
                truth.send_replace((p.song != "closed").then(|| (p, Instant::now())));
            }
        }
        let _ = timeout(Duration::from_millis(pause), wake.notified()).await;
    }
}

type Truth = Option<(Arc<Picture>, Instant)>;
fn ready(truth: &Truth, report: Option<&Report>, since: Instant, watched: bool) -> bool {
    let Some((p, t)) = truth else { return false };
    t.elapsed() < Duration::from_millis(750)
        && report.is_some_and(|r| {
            (!watched || r.watched)
                && r.received >= since
                && r.received.elapsed() <= Duration::from_millis(500)
                && r.at == p.at
                && r.song == p.song
        })
}

async fn run(
    lease: Lease,
    pipe: Pipe,
    status: watch::Sender<State>,
    mut stop: watch::Receiver<bool>,
) {
    let seen = pipe.truth;
    let urls: Vec<String> = lease
        .screens
        .iter()
        .filter_map(|s| lease.api.gliding_return_url(&s.id, &lease.original).ok())
        .collect();
    let (answer, maps) = watch::channel(None);
    let layout_poll = {
        let api = lease.api.clone();
        tokio::spawn(async move {
            loop {
                if let Ok(rows) = api.gliding_screens().await {
                    answer.send_replace(Some((rows, Instant::now())));
                }
                sleep(Duration::from_millis(250)).await;
            }
        })
    };
    let since = Instant::now();
    let mut requested = false;
    let mut enabled = false;
    let reason = 'live: {
        loop {
            if *stop.borrow() {
                break 'live "Stage Screen Animated Movement is off.";
            }
            if ready(&seen.borrow(), pipe.report.borrow().as_ref(), since, false) {
                break;
            }
            if since.elapsed() > Duration::from_secs(3) {
                break 'live NOT_READY;
            }
            sleep(Duration::from_millis(50)).await;
        }
        // Another screen may be on with the same helper.
        pipe.backs.send_modify(|all| all.extend(urls.clone()));
        // Give the helper one keepalive cycle before touching the first screen.
        sleep(Duration::from_millis(180)).await;
        if *stop.borrow() {
            break 'live "Stage Screen Animated Movement is off.";
        }
        // The helper may have stopped while we waited.
        if !ready(&seen.borrow(), pipe.report.borrow().as_ref(), since, false) {
            break 'live NOT_READY;
        }
        requested = true;
        let switch = Instant::now();
        // Watched from the first request on: Off or a fault does not wait for ProPresenter's answer.
        let mut switching = std::pin::pin!(lease.select_screens(&lease.screens, &lease.gliding));
        let mut switched = false;
        let mut guard = Guard::default();
        let mut acknowledged = None;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = stop.changed() => break 'live "Stage Screen Animated Movement is off.",
                ok = &mut switching, if !switched => {
                    if !ok { break 'live SWITCH_FAILED; }
                    switched = true;
                }
                _ = tick.tick() => {}
            }
            if *stop.borrow() {
                break 'live "Stage Screen Animated Movement is off.";
            }
            let now = Instant::now();
            let map = maps.borrow();
            if let Some((rows, t)) = &*map {
                if acknowledged != Some(*t) {
                    acknowledged = Some(*t);
                    guard.answer(*t);
                    if enabled && !lease.showing(rows, &lease.gliding) {
                        break 'live MANUAL;
                    }
                }
            }
            let truth = seen.borrow();
            let report = pipe.report.borrow();
            let got_layout = map
                .as_ref()
                .is_some_and(|(rows, t)| *t >= switch && lease.showing(rows, &lease.gliding));
            let wanted = truth.as_ref().map(|(p, t)| (p.at, p.song.as_str(), *t));
            if let Some(fault) = guard.fault(now, report.as_ref(), wanted) {
                break 'live fault;
            }
            if !enabled {
                if got_layout && ready(&truth, report.as_ref(), switch, true) {
                    status.send_replace(State::On);
                    enabled = true;
                } else if switch.elapsed() > Duration::from_secs(2) {
                    break 'live SWITCH_FAILED;
                }
            }
        }
    };
    if requested {
        status.send_replace(State::Restoring(reason));
        // Ask first, even if layout_map is still reporting the old value. After that only a fresh map
        // decides, so that a layout which a person chose meanwhile stays.
        let put_at = Instant::now();
        // A fault cannot wait, but when the person asks there is time to look first.
        let asked_off = *stop.borrow();
        let now = match enabled && asked_off {
            true => lease.api.gliding_screens().await.ok(),
            false => None,
        };
        let known = now
            .or_else(|| maps.borrow().as_ref().map(|(rows, _)| rows.clone()))
            .filter(|_| enabled)
            .map(|rows| lease.ours(&rows));
        let mut targets = known.unwrap_or_else(|| lease.screens.clone());
        let mut asked = put_at;
        loop {
            if !targets.is_empty() {
                lease.select_screens(&targets, &lease.original).await;
                asked = Instant::now();
            }
            sleep(Duration::from_millis(350)).await;
            let fresh = maps
                .borrow()
                .as_ref()
                .filter(|(_, t)| *t > asked)
                .map(|(rows, _)| lease.ours(rows));
            let confirmed = fresh.is_some();
            targets = fresh.unwrap_or_default();
            // A switch which was still on its way may arrive after the first answer.
            if confirmed && targets.is_empty() && put_at.elapsed() >= Duration::from_millis(1300) {
                break;
            }
        }
    }
    layout_poll.abort();
    let _ = layout_poll.await;
    pipe.backs
        .send_modify(|all| all.retain(|u| !urls.contains(u)));
    if let Some(last) = Arc::into_inner(pipe.follow) {
        last.end().await;
    }
    status.send_replace(State::Off(reason));
}

#[cfg(all(test, unix))]
#[path = "gliding_live_tests.rs"]
mod tests;
