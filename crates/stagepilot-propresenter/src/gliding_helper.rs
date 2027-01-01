//! Supervise the bundled renderer. Nothing from lyrics or helper output is logged.
use crate::{gliding_feed::Picture, gliding_guard::Report, gliding_layout::Scene};
use serde::Serialize;
use std::{
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::watch,
    task::JoinHandle,
    time::{sleep, timeout},
};

pub struct Helper {
    task: JoinHandle<()>,
    stop: watch::Sender<bool>,
    pub scene: watch::Sender<Option<Arc<Scene>>>,
    pub picture: watch::Sender<Option<Arc<Picture>>>,
    pub seconds: watch::Sender<f64>,
    pub back: watch::Sender<Vec<String>>,
    pub report: watch::Receiver<Option<Report>>,
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Helper {
    pub async fn close(&mut self) {
        self.stop.send_replace(true);
        let _ = timeout(Duration::from_millis(1200), &mut self.task).await;
    }

    /// `state` belongs to this one source: two helpers never share it.
    pub fn start(
        exe: PathBuf,
        state: PathBuf,
        name: &'static str,
        scene: Arc<Scene>,
        seconds: f64,
    ) -> Self {
        let (scene, scenes) = watch::channel(Some(scene));
        let (picture, pictures) = watch::channel(Some(Arc::new(Picture::blank("idle"))));
        let (seconds, times) = watch::channel(seconds);
        let (back, urls) = watch::channel(vec![]);
        let (reports, report) = watch::channel(None);
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut wire = Wire {
                scenes,
                pictures,
                times,
                urls,
                reports,
                stopped,
            };
            loop {
                wire.run(&exe, &state, name).await;
                wire.reports.send_replace(None);
                if *wire.stopped.borrow() {
                    return;
                }
                sleep(Duration::from_secs(1)).await;
            }
        });
        Self {
            task,
            stop,
            scene,
            picture,
            seconds,
            back,
            report,
        }
    }
}

struct Wire {
    scenes: watch::Receiver<Option<Arc<Scene>>>,
    pictures: watch::Receiver<Option<Arc<Picture>>>,
    times: watch::Receiver<f64>,
    urls: watch::Receiver<Vec<String>>,
    reports: watch::Sender<Option<Report>>,
    stopped: watch::Receiver<bool>,
}

async fn send(w: &mut tokio::process::ChildStdin, value: &impl Serialize) -> Option<()> {
    let mut b = serde_json::to_vec(value).ok()?;
    b.push(b'\n');
    timeout(Duration::from_millis(350), w.write_all(&b))
        .await
        .ok()?
        .ok()
}

impl Wire {
    async fn run(&mut self, exe: &PathBuf, state: &PathBuf, name: &str) -> Option<()> {
        let mut child = Command::new(exe)
            .arg("--state")
            .arg(state)
            .args(["--name", name])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut input = child.stdin.take()?;
        let mut output = BufReader::new(child.stdout.take()?).lines();
        let mut heartbeat = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_millis(150));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let (mut sent_scene, mut sent_picture, mut sent_seconds) = (None, None, 0.);
        loop {
            if *self.stopped.borrow() {
                drop(input);
                let _ = timeout(Duration::from_secs(1), child.wait()).await;
                return None;
            }
            tokio::select! {
                _ = self.stopped.changed() => {},
                row = output.next_line() => {
                    let row = row.ok()??;
                    if row.len() <= 256 {
                        if let Some(r) = Report::parse(&row, Instant::now()) {
                            heartbeat = r.received;
                            self.reports.send_replace(Some(r));
                        }
                    }
                }
                _ = child.wait() => return None,
                // A new line goes out at once, not with the next tick.
                _ = self.pictures.changed(), if sent_scene.is_some() => {
                    let picture = self.pictures.borrow_and_update().clone();
                    if picture != sent_picture {
                        if let Some(p) = &picture { send(&mut input, p.as_ref()).await?; }
                        sent_picture = picture;
                    }
                }
                _ = tick.tick() => {
                    if heartbeat.elapsed() > Duration::from_secs(3) { return None }
                    let back = self.urls.borrow_and_update().clone();
                    #[derive(Serialize)]
                    struct Back<'a> { back: &'a [String] }
                    send(&mut input, &Back { back: &back }).await?;
                    let scene = self.scenes.borrow_and_update().clone()?;
                    let seconds = *self.times.borrow_and_update();
                    if sent_scene.as_ref() != Some(&scene.id) || seconds != sent_seconds {
                        #[derive(Serialize)]
                        struct NextScene<'a> { scene: &'a Scene, seconds: f64 }
                        send(&mut input, &NextScene { scene: &scene, seconds }).await?;
                        sent_scene = Some(scene.id.clone());
                        sent_seconds = seconds;
                    }
                    let picture = self.pictures.borrow_and_update().clone();
                    if picture != sent_picture {
                        if let Some(p) = &picture { send(&mut input, p.as_ref()).await?; }
                        sent_picture = picture;
                    }
                }
            }
        }
    }
}
