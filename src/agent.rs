//! Carries a wish out: shows the window to Claude, takes its steps as they come, and asks the
//! person where `guard` says so.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use tokio::{
    sync::{Notify, mpsc},
    time::{sleep, timeout},
};

use crate::{
    act::{Act, Reader},
    apps::{self, App},
    brain::{Brain, Said},
    ears::{self, Whisper},
    eyes::{Eyes, Item, Screen},
    guard::{self, Verdict},
    hands::Hands,
    kwin::KWin,
    settings::{self, Settings},
    text::short,
};

/// From the bar to here.
#[derive(Debug, Clone, PartialEq)]
pub enum Wish {
    Say(String),
    Yes,
    No,
    Listen,
}

/// From here to the bar.
#[derive(Debug, Clone, PartialEq)]
pub enum Show {
    Ready,
    Hearing(f32),
    Thinking,
    Step(String),
    Choice {
        text: String,
        yes: String,
        no: String,
    },
    Question(String),
    Done(String),
    Trouble(String),
    Loading(f32),
    Mark(Option<(i32, i32, i32, i32)>),
}

const TURNS: usize = 45;

pub struct Agent {
    pub tell: Box<dyn Fn(Show) + Send + Sync>,
    pub wishes: mpsc::UnboundedReceiver<Wish>,
    pub stop: Arc<Notify>,
    bus: zbus::Connection,
    kwin: KWin,
    eyes: Option<Eyes>,
    hands: Option<Arc<Hands>>,
    brain: Option<Brain>,
    used: Instant,
    whisper: Whisper,
    apps: Vec<App>,
    settings: Settings,
    claude: String,
    /// Until then the pointer belongs to the person: they are answering the bar.
    free: Arc<Mutex<Option<Instant>>>,
}

impl Agent {
    pub async fn new(
        bus: zbus::Connection,
        tell: Box<dyn Fn(Show) + Send + Sync>,
        wishes: mpsc::UnboundedReceiver<Wish>,
        stop: Arc<Notify>,
    ) -> Result<Self> {
        let kwin = KWin::open(&bus).await?;
        let claude = std::env::var("BUYUR_CLAUDE").unwrap_or_else(|_| {
            // A program started by the desktop does not have the PATH of a shell.
            let own = PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".local/bin/claude");
            if own.exists() {
                own.to_string_lossy().into_owned()
            } else {
                "claude".into()
            }
        });
        Ok(Self {
            tell,
            wishes,
            stop,
            bus,
            kwin,
            eyes: None,
            hands: None,
            brain: None,
            used: Instant::now(),
            whisper: Whisper::default(),
            apps: vec![],
            settings: Settings::load(),
            claude,
            free: Arc::new(Mutex::new(None)),
        })
    }

    pub async fn run(mut self) {
        loop {
            let wish = match timeout(Duration::from_secs(60), self.wishes.recv()).await {
                Ok(Some(w)) => w,
                Ok(None) => break,
                Err(_) => {
                    self.whisper.forget_after(Duration::from_secs(300));
                    if self.used.elapsed() > Duration::from_secs(300) {
                        self.brain = None;
                    }
                    continue;
                }
            };
            let stop = self.stop.clone();
            // A stop from before does not count.
            let _ = timeout(Duration::ZERO, stop.notified()).await;
            let result = tokio::select! {
                r = self.follow(wish) => r,
                _ = stop.notified() => { self.brain = None; Ok(Show::Done("Durdum.".into())) }
            };
            (self.tell)(Show::Mark(None));
            if let Some(h) = &self.hands {
                h.release().await;
            }
            self.kwin.rest().await;
            self.used = Instant::now();
            match result {
                Ok(s) => (self.tell)(s),
                Err(e) => {
                    self.brain = None;
                    (self.tell)(Show::Trouble(format!("{e:#}")));
                }
            }
        }
        if let Some(e) = &self.eyes {
            e.close().await;
        }
        if let Some(h) = &self.hands {
            h.close().await;
        }
    }

    async fn follow(&mut self, wish: Wish) -> Result<Show> {
        let text = match wish {
            Wish::Say(t) => t,
            Wish::Listen => match self.listen().await? {
                Some(t) => t,
                None => return Ok(Show::Ready),
            },
            Wish::Yes | Wish::No => return Ok(Show::Ready),
        };
        if text.trim().is_empty() {
            return Ok(Show::Ready);
        }
        if !self.settings.agreed {
            let ok = self.choose("Öndeki pencerenin yazılarını okuyup Claude'a göndereceğim, gerekince resmini de. Parola pencerelerini okumam. Göndermeden, silmeden, satın almadan önce sana sorarım. Olur mu?", "Olur", "Olmaz").await?;
            if !ok {
                return Ok(Show::Done("Peki, hiçbir şey göndermedim.".into()));
            }
            self.settings.agreed = true;
            self.settings.save()?;
        }
        self.work(&text).await
    }

    async fn choose(&mut self, text: &str, yes: &str, no: &str) -> Result<bool> {
        // Answers to earlier questions do not count for this one.
        while self.wishes.try_recv().is_ok() {}
        (self.tell)(Show::Choice {
            text: text.into(),
            yes: yes.into(),
            no: no.into(),
        });
        self.lend(3600.);
        let yes = loop {
            match self.wishes.recv().await.context("kapandı")? {
                Wish::Yes => break true,
                Wish::No => break false,
                _ => {}
            }
        };
        self.lend(0.9);
        Ok(yes)
    }

    fn lend(&self, seconds: f32) {
        *self.free.lock().unwrap() = Some(Instant::now() + Duration::from_secs_f32(seconds));
    }

    async fn listen(&mut self) -> Result<Option<String>> {
        let model = if self.settings.fine_hearing {
            &ears::LARGE
        } else {
            &ears::SMALL
        };
        let dir = settings::data();
        if !dir.join(model.file).exists() {
            let text = format!(
                "Sesini yazıya çevirmek için bir kez {} MB'lık bir model inecek. Sesin bu bilgisayardan çıkmaz.",
                model.size / 1_000_000
            );
            if !self.choose(&text, "İndir", "Şimdi değil").await? {
                return Ok(None);
            }
            let (tx, mut rx) = mpsc::unbounded_channel();
            let to = dir.clone();
            let mut job = tokio::task::spawn_blocking(move || {
                ears::fetch(model, &to, |n| tx.send(n).is_ok())
            });
            loop {
                tokio::select! {
                    Some(n) = rx.recv() => { let mut n = n; while let Ok(m) = rx.try_recv() { n = m; } (self.tell)(Show::Loading(n as f32 / model.size as f32)); sleep(Duration::from_millis(60)).await; }
                    r = &mut job => { r??; break; }
                }
            }
        }
        (self.tell)(Show::Hearing(0.));
        let tell = &self.tell;
        let Some(sound) = ears::microphone(|l| tell(Show::Hearing(l))).await? else {
            return Ok(None);
        };
        (self.tell)(Show::Thinking);
        let text = self
            .whisper
            .write(dir.join(model.file), self.settings.language.clone(), sound)
            .await?;
        if text.is_empty() {
            bail!("Seni duydum ama sözleri anlayamadım.");
        }
        Ok(Some(text))
    }

    async fn work(&mut self, wish: &str) -> Result<Show> {
        (self.tell)(Show::Step(short(wish, 90)));
        if self.brain.as_mut().is_none_or(|b| !b.alive()) {
            self.brain = Some(Brain::start(
                &self.claude,
                &self.settings.model,
                &settings::state().join("empty"),
            )?);
        }
        self.lend(0.9);
        sleep(Duration::from_millis(60)).await;
        self.kwin
            .watch()
            .await
            .context("KWin ile konuşulamadı. Buyur, KDE Plasma ister")?;
        if self.eyes.is_none() {
            self.eyes = Some(Eyes::open(&self.bus).await?);
            sleep(Duration::from_millis(350)).await;
        }
        if self.hands.is_none() {
            let (hands, token) = Hands::ask(&self.bus, self.settings.token.as_deref())
                .await
                .context("Klavye ve fare izni olmadan bir şey yapamam")?;
            if token.is_some() && token != self.settings.token {
                self.settings.token = token;
                self.settings.save()?;
            }
            self.hands = Some(Arc::new(hands));
        }
        self.apps = tokio::task::spawn_blocking(apps::installed).await?;
        // The one who moves the pointer takes over.
        let away = taken(
            self.hands.clone().unwrap(),
            self.kwin.clone(),
            self.free.clone(),
        );
        let steps = self.steps(wish);
        tokio::select! { r = steps => r, _ = away => { self.brain = None; Ok(Show::Done("Fareyi oynattın, bıraktım.".into())) } }
    }

    async fn steps(&mut self, wish: &str) -> Result<Show> {
        let hands = self.hands.clone().unwrap();
        let mut message = format!("WISH: {wish}\n\n");
        let (mut picture, mut typed, mut before, mut same) =
            (None::<Vec<u8>>, String::new(), String::new(), 0);
        let mut screen = self.settled(false).await?;
        for _ in 0..TURNS {
            let seen = screen.describe();
            message += &format!("WINDOW:\n{seen}");
            self.brain
                .as_mut()
                .unwrap()
                .send(&message, picture.take().as_deref())
                .await?;
            message.clear();
            let (mut reader, mut notes, mut started, mut did) =
                (Reader::default(), vec![], false, 0);
            let mut end = None;
            let mut broken = false;
            loop {
                let said = self.brain.as_mut().unwrap().next().await?;
                let Said::Text(t) = said else { break };
                for act in reader.push(&t) {
                    // After a failure the rest was written for a window that is no longer there.
                    if broken || end.is_some() {
                        continue;
                    }
                    let act = match act {
                        Ok(a) => a,
                        Err(e) => {
                            notes.push(format!("not understood: {}", short(&e, 200)));
                            broken = true;
                            continue;
                        }
                    };
                    match &act {
                        Act::Done { say } => {
                            end = Some(Show::Done(say.clone()));
                            continue;
                        }
                        Act::Ask { say } => {
                            end = Some(Show::Question(say.clone()));
                            continue;
                        }
                        Act::Note { say } => {
                            (self.tell)(Show::Step(say.clone()));
                            continue;
                        }
                        Act::Look {} => {
                            if guard::secret(&screen.app) {
                                notes.push("refused: password window".into());
                            } else {
                                match self.picture(&screen, &hands).await {
                                    Ok(p) => picture = Some(p),
                                    Err(e) => notes.push(format!("no picture: {e:#}")),
                                }
                            }
                            continue;
                        }
                        _ => {}
                    }
                    // Keys go to what has the focus now, which an earlier step of this turn may have moved.
                    let fresh =
                        if did > 0 && matches!(act, Act::Key { .. } | Act::Type { id: None, .. }) {
                            sleep(Duration::from_millis(70)).await;
                            let front = self.kwin.front.borrow().clone();
                            Some(self.eyes.as_ref().unwrap().read(&front).await?)
                        } else {
                            None
                        };
                    match guard::judge(&act, fresh.as_ref().unwrap_or(&screen), &typed) {
                        Verdict::Go => {}
                        Verdict::Never(why) => {
                            notes.push(format!("refused by the program: {why}"));
                            broken = true;
                            continue;
                        }
                        Verdict::Ask(question) => {
                            (self.tell)(Show::Mark(self.place(&act, &screen).await));
                            if !self.choose(&question, "Yap", "Yapma").await? {
                                (self.tell)(Show::Mark(None));
                                notes.push(format!(
                                    "the person said no to: {}",
                                    title(&act, &screen)
                                ));
                                broken = true;
                                continue;
                            }
                            // The bar had the pointer: give the window its focus back.
                            sleep(Duration::from_millis(150)).await;
                        }
                    }
                    (self.tell)(Show::Step(title(&act, &screen)));
                    (self.tell)(Show::Mark(self.place(&act, &screen).await));
                    // Another program's window may have come up since: nothing may land in it.
                    let front = self.kwin.front.borrow().app.clone();
                    if front != screen.app
                        && !matches!(
                            act,
                            Act::Open { .. }
                                | Act::Url { .. }
                                | Act::Wait { .. }
                                | Act::Window { .. }
                        )
                    {
                        notes.push(format!(
                            "not done, another window came to the front: {}",
                            title(&act, &screen)
                        ));
                        broken = true;
                        continue;
                    }
                    match self.perform(&act, &screen, &hands).await {
                        Ok(None) => {}
                        Ok(Some(n)) => notes.push(n),
                        Err(e) => {
                            notes.push(format!("failed: {}: {e:#}", title(&act, &screen)));
                            broken = true;
                        }
                    }
                    match &act {
                        Act::Type { text, .. } => typed += text,
                        Act::Key { keys } if keys.to_lowercase().contains("enter") => typed.clear(),
                        Act::Click { .. } => typed.clear(),
                        _ => {}
                    }
                    did += 1;
                    started |= matches!(act, Act::Open { .. } | Act::Url { .. });
                }
            }
            (self.tell)(Show::Mark(None));
            match end {
                Some(Show::Question(q)) => {
                    while self.wishes.try_recv().is_ok() {}
                    (self.tell)(Show::Question(q));
                    self.lend(3600.);
                    let answer = loop {
                        match self.wishes.recv().await.context("kapandı")? {
                            Wish::Say(t) => break t,
                            Wish::Listen => {
                                if let Some(t) = self.listen().await? {
                                    break t;
                                }
                            }
                            _ => {}
                        }
                    };
                    message = format!("ANSWER: {answer}\n\n");
                    (self.tell)(Show::Thinking);
                    self.lend(0.9);
                    // The bar had the keyboard: hand it back to the window.
                    sleep(Duration::from_millis(60)).await;
                    self.kwin.watch().await?;
                    screen = self.settled(false).await?;
                    continue;
                }
                Some(s) => return Ok(s),
                None => {}
            }
            if did == 0 && notes.is_empty() && picture.is_none() {
                let said = short(reader.text(), 300);
                if !said.is_empty() && !said.contains('{') {
                    return Ok(Show::Done(said));
                }
                notes.push("no step was found in your answer".into());
            }
            (self.tell)(Show::Thinking);
            screen = self.settled(started).await?;
            let now = screen.describe();
            same = if now == before && now == seen {
                same + 1
            } else {
                0
            };
            before = now;
            if same >= 6 {
                return Ok(Show::Trouble("Aynı yerde takıldım, bıraktım.".into()));
            }
            if same >= 2 {
                notes.push("the window has not changed for several turns; try something else or stop with done".into());
            }
            if !notes.is_empty() {
                message = format!("RESULT:\n{}\n\n", notes.join("\n"));
            }
        }
        Ok(Show::Trouble(format!(
            "{TURNS} turda bitiremedim, bıraktım."
        )))
    }

    /// Reads the window once it has stopped changing.
    async fn settled(&mut self, started: bool) -> Result<Screen> {
        let eyes = self.eyes.as_ref().unwrap();
        let begun = Instant::now();
        let first = self.kwin.front.borrow().clone();
        if started {
            while begun.elapsed() < Duration::from_secs(5) {
                let f = self.kwin.front.borrow().clone();
                if f.pid != 0 && (f.pid, &f.title) != (first.pid, &first.title) {
                    break;
                }
                sleep(Duration::from_millis(80)).await;
            }
        }
        let mut last = None::<Screen>;
        let limit = begun.elapsed() + Duration::from_millis(if started { 2500 } else { 1300 });
        loop {
            sleep(Duration::from_millis(90)).await;
            let front = self.kwin.front.borrow().clone();
            let now = eyes.read(&front).await?;
            let still = last
                .as_ref()
                .is_some_and(|l| l.items == now.items && l.title == now.title);
            // A program that has just started may not have said anything yet.
            if still && !(started && now.items.is_empty()) || begun.elapsed() > limit {
                return Ok(now);
            }
            last = Some(now);
        }
    }

    async fn place(&self, act: &Act, screen: &Screen) -> Option<(i32, i32, i32, i32)> {
        let w = screen.window?;
        let i = match act {
            Act::Click { id, .. }
            | Act::Type { id: Some(id), .. }
            | Act::Scroll { id: Some(id), .. } => screen.items.get(id.wrapping_sub(1))?,
            Act::Point { x, y, .. } => {
                let (x, y) = (
                    w.0 + (x / 1000. * w.2 as f64) as i32,
                    w.1 + (y / 1000. * w.3 as f64) as i32,
                );
                return Some((x - 14, y - 14, 28, 28));
            }
            _ => return None,
        };
        (!i.popup && i.place.2 > 0)
            .then(|| (w.0 + i.place.0, w.1 + i.place.1, i.place.2, i.place.3))
    }

    async fn click(
        &self,
        i: &Item,
        screen: &Screen,
        hands: &Hands,
        double: bool,
        right: bool,
    ) -> Result<()> {
        let eyes = self.eyes.as_ref().unwrap();
        if !eyes.still(i).await {
            bail!("it is no longer there");
        }
        if i.marks.contains(&"disabled") {
            bail!("it is disabled");
        }
        let place = eyes.place(i).await;
        let spot = screen
            .window
            .filter(|_| !i.popup && place.2 > 0)
            .and_then(|w| {
                let (x, y) = (place.0 + place.2 / 2, place.1 + place.3 / 2);
                (x >= 0 && y >= 0 && x < w.2 && y < w.3).then_some((w.0 + x, w.1 + y))
            });
        let plain = !double && !right;
        // Buttons are pressed directly, which works also when something lies over them.
        if plain
            && i.actions
            && !i.writes()
            && !["list item", "tree item", "table cell", "table row", "icon"]
                .contains(&i.role.as_str())
            && eyes.press(i).await
        {
            return Ok(());
        }
        if let Some((x, y)) = spot {
            return hands.click(x, y, double, right).await;
        }
        if plain && (eyes.press(i).await || eyes.focus(i).await) {
            return Ok(());
        }
        bail!("it is out of sight; scroll first")
    }

    async fn perform(&self, act: &Act, screen: &Screen, hands: &Hands) -> Result<Option<String>> {
        let item = |id: usize| {
            screen
                .items
                .get(id.wrapping_sub(1))
                .with_context(|| format!("there is no control {id}"))
        };
        match act {
            Act::Click { id, double, right } => {
                self.click(item(*id)?, screen, hands, *double, *right)
                    .await?;
            }
            Act::Point {
                x,
                y,
                double,
                right,
            } => {
                let w = screen.window.context("no window in front")?;
                hands
                    .click(
                        w.0 + (x.clamp(0., 999.) / 1000. * w.2 as f64) as i32,
                        w.1 + (y.clamp(0., 999.) / 1000. * w.3 as f64) as i32,
                        *double,
                        *right,
                    )
                    .await?;
            }
            Act::Type { text, id, replace } => {
                if let Some(id) = id {
                    let i = item(*id)?;
                    if !i.focused {
                        self.click(i, screen, hands, false, false).await?;
                        sleep(Duration::from_millis(80)).await;
                    }
                }
                if *replace {
                    hands.keys("ctrl+a").await?;
                }
                let missing = hands.text(text).await?;
                if !missing.is_empty() {
                    return Ok(Some(format!(
                        "these letters are not on the keyboard and were left out: {missing}"
                    )));
                }
            }
            Act::Key { keys } => hands.keys(keys).await?,
            Act::Scroll { down, id } => {
                let w = screen.window.context("no window in front")?;
                let (x, y) = match id {
                    Some(id) => {
                        let p = item(*id)?.place;
                        (w.0 + p.0 + p.2 / 2, w.1 + p.1 + p.3 / 2)
                    }
                    None => (w.0 + w.2 / 2, w.1 + w.3 / 2),
                };
                hands.point(x, y).await?;
                sleep(Duration::from_millis(30)).await;
                hands.scroll(*down).await?;
            }
            Act::Open { app } => {
                let Some(a) = apps::find(&self.apps, app) else {
                    bail!("no such program is installed")
                };
                launch("gio", &["launch", &a.file.to_string_lossy()])?;
            }
            Act::Url { url } => launch("xdg-open", &[url])?,
            Act::Window { title } => {
                self.kwin.raise(title).await?;
            }
            Act::Wait { ms } => sleep(Duration::from_millis((*ms).min(5000))).await,
            Act::Look {} | Act::Note { .. } | Act::Ask { .. } | Act::Done { .. } => {}
        }
        Ok(None)
    }

    /// A picture of the window in front only, small enough to send fast.
    async fn picture(&self, screen: &Screen, hands: &Hands) -> Result<Vec<u8>> {
        let shot = ashpd::desktop::screenshot::Screenshot::request()
            .interactive(false)
            .modal(false)
            .send()
            .await?
            .response()?;
        let path = PathBuf::from(percent(
            shot.uri()
                .to_string()
                .strip_prefix("file://")
                .context("no file")?,
        ));
        let whole = tiny_skia::Pixmap::load_png(&path);
        // The desktop saved it for this call alone.
        let _ = std::fs::remove_file(&path);
        let (whole, all) = (whole?, hands.bounds());
        let (wx, wy, ww, wh) = screen.window.unwrap_or(all);
        let k = whole.width() as f32 / all.2.max(1) as f32;
        let small = (1280. / ww.max(1) as f32).min(k);
        let mut out =
            tiny_skia::Pixmap::new((ww as f32 * small) as u32, (wh as f32 * small) as u32)
                .context("empty window")?;
        let paint = tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Bilinear,
            ..Default::default()
        };
        out.draw_pixmap(
            0,
            0,
            whole.as_ref(),
            &paint,
            tiny_skia::Transform::from_scale(small / k, small / k)
                .pre_translate(-(wx - all.0) as f32 * k, -(wy - all.1) as f32 * k),
            None,
        );
        Ok(out.encode_png()?)
    }
}

/// Ends when the person moves the pointer far from where it was put.
async fn taken(hands: Arc<Hands>, mut kwin: KWin, free: Arc<Mutex<Option<Instant>>>) {
    let mut rest = (Instant::now(), *kwin.pointer.borrow_and_update());
    loop {
        if kwin.pointer.changed().await.is_err() {
            return std::future::pending().await;
        }
        let now = *kwin.pointer.borrow_and_update();
        if free.lock().unwrap().is_some_and(|t| t > Instant::now()) {
            rest = (Instant::now(), now);
            continue;
        }
        let (put, when) = *hands.put.lock().unwrap();
        let from = if when > rest.0 { put } else { rest.1 };
        if from == (0, 0) {
            rest = (Instant::now(), now);
            continue;
        }
        if when.elapsed() > Duration::from_millis(350)
            && (now.0 - from.0).abs() + (now.1 - from.1).abs() > 90
        {
            return;
        }
    }
}

fn launch(program: &str, args: &[&str]) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn percent(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        if b[i] == b'%'
            && let Some(n) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(n);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A step in words, for the bar.
fn title(act: &Act, screen: &Screen) -> String {
    let name = |id: &usize| {
        screen
            .items
            .get(id.wrapping_sub(1))
            .map(|i| {
                if i.name.is_empty() {
                    i.role.clone()
                } else {
                    short(&i.name, 50)
                }
            })
            .unwrap_or_default()
    };
    match act {
        Act::Click { id, .. } => format!("Tıklıyorum: {}", name(id)),
        Act::Point { .. } => "Tıklıyorum".into(),
        Act::Type { text, .. } => format!("Yazıyorum: {}", short(text, 60)),
        Act::Key { keys } => format!("Tuş: {keys}"),
        Act::Scroll { down, .. } => {
            if *down < 0 {
                "Yukarı kaydırıyorum".into()
            } else {
                "Aşağı kaydırıyorum".into()
            }
        }
        Act::Open { app } => format!("Açıyorum: {app}"),
        Act::Url { url } => format!("Açıyorum: {}", short(url, 70)),
        Act::Window { title } => format!("Geçiyorum: {}", short(title, 60)),
        Act::Look {} => "Ekrana bakıyorum".into(),
        Act::Wait { .. } => "Bekliyorum".into(),
        Act::Note { say } | Act::Ask { say } | Act::Done { say } => say.clone(),
    }
}
