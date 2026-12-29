//! The bar at the bottom of the screen, and the ring around what is about to be clicked. Drawn
//! directly on Wayland layers, so that it is there at once and takes no window's place.

use std::{
    f32::consts::PI,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use cosmic_text::{
    Attrs, Buffer, Color as Ink, Family, FontSystem, Metrics, Shaping, SwashCache, Weight,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            EventLoop, LoopHandle, channel,
            timer::{TimeoutAction, Timer},
        },
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{
            BTN_LEFT, CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec,
            ThemedPointer,
        },
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform};
use tokio::sync::{Notify, mpsc};

use crate::agent::{Show, Wish};

pub enum Call {
    Show(Show),
    Open,
    Listen,
    Dark(bool),
    Quit,
}

const W: f32 = 600.;
/// Room around the card for its shadow.
const M: f32 = 18.;
const ROW: f32 = 60.;

struct Look {
    paper: Color,
    line: Color,
    ink: Ink,
    soft: Ink,
    field: Color,
    tea: Color,
    deep: Color,
    on_tea: Ink,
    glass: Color,
}
fn rgb(v: u32) -> Color {
    Color::from_rgba8((v >> 16) as u8, (v >> 8) as u8, v as u8, 255)
}
fn ink(v: u32) -> Ink {
    Ink::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}
impl Look {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                paper: rgb(0x2a1310),
                line: rgb(0x57302a),
                ink: ink(0xfff1ee),
                soft: ink(0xd0aca6),
                field: rgb(0x3d1e1a),
                tea: rgb(0xd0402c),
                deep: rgb(0x8f2114),
                on_tea: ink(0xffffff),
                glass: rgb(0xf3dcd8),
            }
        } else {
            Self {
                paper: rgb(0xffffff),
                line: rgb(0xe3cdc9),
                ink: ink(0x2b0f0b),
                soft: ink(0x7a5650),
                field: rgb(0xf7edeb),
                tea: rgb(0xb52a19),
                deep: rgb(0x7c180c),
                on_tea: ink(0xffffff),
                glass: rgb(0x7a4a42),
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Do {
    Send,
    Listen,
    Stop,
    Yes,
    No,
    Hide,
    Field,
}

pub struct Bar {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    layers: LayerShell,
    shm: Shm,
    pool: SlotPool,
    qh: QueueHandle<Bar>,
    handle: LoopHandle<'static, Bar>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<ThemedPointer>,
    modifiers: Modifiers,
    card: Option<LayerSurface>,
    ring: Option<(LayerSurface, (i32, i32, i32, i32))>,
    ready: bool,
    scale: i32,
    fonts: FontSystem,
    cache: SwashCache,
    look: Look,
    show: Show,
    text: Vec<char>,
    caret: usize,
    past: Vec<String>,
    buttons: Vec<(Rect, Do)>,
    hover: Option<Do>,
    focused: bool,
    taken: Instant,
    begun: Instant,
    shown: Instant,
    level: f32,
    ticking: bool,
    steps: usize,
    quit: bool,
    wishes: mpsc::UnboundedSender<Wish>,
    stop: Arc<Notify>,
}

pub fn run(
    calls: channel::Channel<Call>,
    wishes: mpsc::UnboundedSender<Wish>,
    stop: Arc<Notify>,
) -> Result<()> {
    let conn = Connection::connect_to_env().context("Buyur bir Wayland oturumu ister")?;
    let (globals, queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let mut events: EventLoop<'static, Bar> = EventLoop::try_new()?;
    let handle = events.handle();
    WaylandSource::new(conn, queue)
        .insert(handle.clone())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let shm = Shm::bind(&globals, &qh)?;
    let mut fonts = FontSystem::new();
    for f in [
        &include_bytes!("../assets/fonts/Rubik-400.ttf")[..],
        include_bytes!("../assets/fonts/Rubik-500.ttf"),
        include_bytes!("../assets/fonts/Rubik-700.ttf"),
    ] {
        fonts.db_mut().load_font_data(f.to_vec());
    }
    let mut bar = Bar {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layers: LayerShell::bind(&globals, &qh)
            .context("Bu masaüstünde layer-shell yok. Buyur, KDE Plasma ister")?,
        pool: SlotPool::new(1 << 20, &shm)?,
        shm,
        qh,
        handle: handle.clone(),
        keyboard: None,
        pointer: None,
        modifiers: Modifiers::default(),
        card: None,
        ring: None,
        ready: false,
        scale: 1,
        fonts,
        cache: SwashCache::new(),
        look: Look::new(false),
        show: Show::Ready,
        text: vec![],
        caret: 0,
        past: vec![],
        buttons: vec![],
        hover: None,
        focused: false,
        taken: Instant::now(),
        begun: Instant::now(),
        shown: Instant::now(),
        level: 0.,
        ticking: false,
        steps: 0,
        quit: false,
        wishes,
        stop,
    };
    handle
        .insert_source(calls, |event, _, bar| {
            if let channel::Event::Msg(c) = event {
                bar.call(c)
            } else {
                bar.quit = true
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    while !bar.quit {
        events.dispatch(None, &mut bar)?;
    }
    Ok(())
}

impl Bar {
    fn call(&mut self, call: Call) {
        match call {
            Call::Dark(d) => {
                self.look = Look::new(d);
                self.draw();
            }
            Call::Quit => self.quit = true,
            // The same shortcut opens the bar, and stops the work.
            Call::Open => {
                if self.busy() {
                    self.act(Do::Stop)
                } else if self.card.is_some() && matches!(self.show, Show::Ready) {
                    self.hide()
                } else {
                    self.set(Show::Ready)
                }
            }
            Call::Listen => {
                if self.busy() {
                    self.act(Do::Stop)
                } else {
                    self.act(Do::Listen)
                }
            }
            Call::Show(Show::Mark(m)) => self.mark(m),
            // Nothing was heard, or nothing was meant.
            Call::Show(s) => self.set(s),
        }
    }

    fn busy(&self) -> bool {
        matches!(
            self.show,
            Show::Hearing(_)
                | Show::Thinking
                | Show::Step(_)
                | Show::Choice { .. }
                | Show::Loading(_)
        ) && self.card.is_some()
    }
    fn writes(&self) -> bool {
        matches!(
            self.show,
            Show::Ready | Show::Question(_) | Show::Done(_) | Show::Trouble(_)
        )
    }

    fn set(&mut self, show: Show) {
        match &show {
            Show::Hearing(l) => self.level = self.level * 0.6 + l * 0.4,
            Show::Step(_) => self.steps += 1,
            Show::Ready | Show::Question(_) => self.steps = 0,
            _ => {}
        }
        if std::mem::discriminant(&show) != std::mem::discriminant(&self.show)
            || self.card.is_none()
        {
            self.shown = Instant::now();
        }
        self.show = show;
        if self.card.is_none() {
            self.begun = Instant::now();
        }
        let keys = match self.show {
            Show::Ready | Show::Question(_) => KeyboardInteractivity::Exclusive,
            Show::Done(_) | Show::Trouble(_) => KeyboardInteractivity::OnDemand,
            _ => KeyboardInteractivity::None,
        };
        let h = self.height();
        if self.card.is_none() {
            let surface = self.compositor.create_surface(&self.qh);
            let l = self.layers.create_layer_surface(
                &self.qh,
                surface,
                Layer::Overlay,
                Some("buyur"),
                None,
            );
            l.set_anchor(Anchor::BOTTOM);
            l.set_margin(0, 0, 30, 0);
            self.ready = false;
            self.card = Some(l);
        }
        let l = self.card.as_ref().unwrap();
        l.set_size((W + 2. * M) as u32, (h + 2. * M) as u32);
        l.set_keyboard_interactivity(keys);
        if let Ok(r) = Region::new(&self.compositor) {
            r.add(M as i32, M as i32, W as i32, h as i32);
            l.wl_surface().set_input_region(Some(r.wl_region()));
        }
        l.commit();
        self.draw();
        self.tick();
    }

    fn hide(&mut self) {
        self.card = None;
        self.ring = None;
        self.buttons.clear();
        self.hover = None;
        self.show = Show::Ready;
        self.text.clear();
        self.caret = 0;
    }

    fn mark(&mut self, place: Option<(i32, i32, i32, i32)>) {
        self.ring = place.map(|(x, y, w, h)| {
            // On the screen where the thing is.
            let on = self.outputs.outputs().find_map(|o| {
                let i = self.outputs.info(&o)?;
                let ((ox, oy), (ow, oh)) = (i.logical_position?, i.logical_size?);
                (x + w / 2 >= ox && x + w / 2 < ox + ow && y + h / 2 >= oy && y + h / 2 < oy + oh)
                    .then_some((o, ox, oy))
            });
            let (ox, oy) = on.as_ref().map_or((0, 0), |o| (o.1, o.2));
            let surface = self.compositor.create_surface(&self.qh);
            let l = self.layers.create_layer_surface(
                &self.qh,
                surface,
                Layer::Overlay,
                Some("buyur-ring"),
                on.as_ref().map(|o| &o.0),
            );
            l.set_anchor(Anchor::TOP | Anchor::LEFT);
            l.set_exclusive_zone(-1);
            l.set_margin(y - oy - 7, 0, 0, x - ox - 7);
            l.set_size((w + 14) as u32, (h + 14) as u32);
            if let Ok(r) = Region::new(&self.compositor) {
                l.wl_surface().set_input_region(Some(r.wl_region()));
            }
            l.commit();
            (l, (x, y, w, h))
        });
    }

    /// Runs only while something moves, or to put the bar away.
    fn tick(&mut self) {
        if self.ticking || self.card.is_none() {
            return;
        }
        self.ticking = true;
        let _ = self.handle.insert_source(
            Timer::from_duration(Duration::from_millis(40)),
            |_, _, bar: &mut Bar| {
                let over = matches!(bar.show, Show::Done(_))
                    && bar.shown.elapsed() > Duration::from_secs(9)
                    && bar.hover.is_none()
                    && bar.text.is_empty();
                if over {
                    bar.hide();
                }
                if bar.card.is_none() {
                    bar.ticking = false;
                    return TimeoutAction::Drop;
                }
                match bar.show {
                    Show::Hearing(_) | Show::Thinking | Show::Step(_) => {
                        bar.draw();
                        TimeoutAction::ToDuration(Duration::from_millis(40))
                    }
                    Show::Done(_) => TimeoutAction::ToDuration(Duration::from_millis(500)),
                    _ => {
                        bar.ticking = false;
                        TimeoutAction::Drop
                    }
                }
            },
        );
    }

    fn act(&mut self, what: Do) {
        match what {
            Do::Send => {
                let t: String = std::mem::take(&mut self.text).into_iter().collect();
                self.caret = 0;
                if t.trim().is_empty() {
                    return;
                }
                self.past.retain(|p| *p != t);
                self.past.push(t.clone());
                self.set(Show::Thinking);
                let _ = self.wishes.send(Wish::Say(t));
            }
            Do::Listen => {
                self.level = 0.;
                self.set(Show::Thinking);
                let _ = self.wishes.send(Wish::Listen);
            }
            Do::Stop => self.stop.notify_one(),
            Do::Yes | Do::No => {
                let w = if what == Do::Yes { Wish::Yes } else { Wish::No };
                self.set(Show::Thinking);
                let _ = self.wishes.send(w);
            }
            // An open question goes away together with its task.
            Do::Hide => {
                if matches!(self.show, Show::Question(_)) {
                    self.stop.notify_one();
                }
                self.hide();
            }
            Do::Field => {}
        }
    }

    fn key(&mut self, e: KeyEvent) {
        if !self.writes() {
            return;
        }
        let ctrl = self.modifiers.ctrl;
        let word = |t: &[char], mut i: usize| {
            while i > 0 && t[i - 1] == ' ' {
                i -= 1;
            }
            while i > 0 && t[i - 1] != ' ' {
                i -= 1;
            }
            i
        };
        match e.keysym {
            Keysym::Return | Keysym::KP_Enter => return self.act(Do::Send),
            Keysym::Escape => return self.act(Do::Hide),
            Keysym::BackSpace => {
                let to = if ctrl {
                    word(&self.text, self.caret)
                } else {
                    self.caret.saturating_sub(1)
                };
                self.text.drain(to..self.caret);
                self.caret = to;
            }
            Keysym::Delete => {
                if self.caret < self.text.len() {
                    self.text.remove(self.caret);
                }
            }
            Keysym::Left => {
                self.caret = if ctrl {
                    word(&self.text, self.caret)
                } else {
                    self.caret.saturating_sub(1)
                }
            }
            Keysym::Right => self.caret = (self.caret + 1).min(self.text.len()),
            Keysym::Home => self.caret = 0,
            Keysym::End => self.caret = self.text.len(),
            Keysym::Up => {
                if let Some(p) = self.past.last() {
                    self.text = p.chars().collect();
                    self.caret = self.text.len();
                }
            }
            _ if ctrl && matches!(e.keysym, Keysym::u | Keysym::U) => {
                self.text.clear();
                self.caret = 0;
            }
            _ if ctrl || self.modifiers.alt || self.modifiers.logo => return,
            _ => {
                for c in e
                    .utf8
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_control())
                {
                    if self.text.len() < 2000 {
                        self.text.insert(self.caret, c);
                        self.caret += 1;
                    }
                }
            }
        }
        self.draw();
    }

    fn words(&self) -> Option<&str> {
        match &self.show {
            Show::Choice { text, .. } => Some(text),
            Show::Question(t) | Show::Done(t) | Show::Trouble(t) => Some(t),
            _ => None,
        }
    }

    fn height(&mut self) -> f32 {
        let Some(t) = self.words().map(str::to_owned) else {
            return ROW;
        };
        let (_, h) = self.measure(&t, 16., 500, W - 40.);
        h.min(9. * 23.) + 18. + ROW
    }

    fn shape(&mut self, text: &str, size: f32, weight: u16, width: Option<f32>) -> Buffer {
        let mut b = Buffer::new(&mut self.fonts, Metrics::new(size, (size * 1.42).round()));
        b.set_size(width, None);
        b.set_text(
            text,
            &Attrs::new()
                .family(Family::Name("Rubik"))
                .weight(Weight(weight)),
            Shaping::Advanced,
            None,
        );
        b.shape_until_scroll(&mut self.fonts, false);
        b
    }
    fn measure(&mut self, text: &str, size: f32, weight: u16, width: f32) -> (f32, f32) {
        let b = self.shape(text, size, weight, Some(width));
        let lines: Vec<_> = b.layout_runs().map(|r| (r.line_w, r.line_height)).collect();
        (
            lines.iter().map(|l| l.0).fold(0., f32::max),
            lines.iter().map(|l| l.1).sum(),
        )
    }

    /// Writes one line or a paragraph; `room` is the part of the picture it may touch.
    #[allow(clippy::too_many_arguments)]
    fn write(
        &mut self,
        pix: &mut Pixmap,
        text: &str,
        x: f32,
        y: f32,
        room: Rect,
        size: f32,
        weight: u16,
        color: Ink,
        wrap: bool,
    ) {
        let s = self.scale as f32;
        let mut b = self.shape(text, size * s, weight, wrap.then_some(room.width() * s));
        let (w, (l, t, r, d)) = (
            pix.width() as i32,
            (
                (room.left() * s) as i32,
                (room.top() * s) as i32,
                (room.right() * s) as i32,
                (room.bottom() * s) as i32,
            ),
        );
        let (ox, oy) = ((x * s).round() as i32, (y * s).round() as i32);
        let to = pix.data_mut();
        b.draw(
            &mut self.fonts,
            &mut self.cache,
            color,
            |px, py, pw, ph, c| {
                let a = c.a() as u32;
                if a == 0 {
                    return;
                }
                for yy in py + oy..py + oy + ph as i32 {
                    for xx in px + ox..px + ox + pw as i32 {
                        if xx < l || xx >= r || yy < t || yy >= d {
                            continue;
                        }
                        let i = ((yy * w + xx) * 4) as usize;
                        if i + 4 > to.len() {
                            continue;
                        }
                        for (k, v) in [c.r(), c.g(), c.b(), 255].into_iter().enumerate() {
                            to[i + k] = ((v as u32 * a + to[i + k] as u32 * (255 - a)) / 255) as u8;
                        }
                    }
                }
            },
        );
    }

    fn button(
        &mut self,
        pix: &mut Pixmap,
        right: f32,
        y: f32,
        text: &str,
        main: bool,
        what: Do,
    ) -> f32 {
        let (tw, _) = self.measure(text, 15., 700, 999.);
        let w = tw + 34.;
        let r = Rect::from_xywh(right - w, y, w, 40.).unwrap();
        let hot = self.hover == Some(what);
        let c = match (main, hot) {
            (true, false) => self.look.tea,
            (true, true) => self.look.deep,
            (false, false) => self.look.field,
            (false, true) => self.look.line,
        };
        fill(pix, &round(r, 10.), c, self.scale);
        let color = if main {
            self.look.on_tea
        } else {
            self.look.ink
        };
        self.write(pix, text, r.x() + 17., y + 9., r, 15., 700, color, false);
        self.buttons.push((r, what));
        r.x() - 8.
    }

    fn draw(&mut self) {
        if self.card.is_none() || !self.ready {
            return;
        }
        let h = self.height();
        let s = self.scale;
        let Some(mut pix) = Pixmap::new(
            ((W + 2. * M) as i32 * s) as u32,
            ((h + 2. * M) as i32 * s) as u32,
        ) else {
            return;
        };
        self.buttons.clear();
        for (grow, a) in [(9., 0.03), (6., 0.05), (3., 0.07), (1., 0.10)] {
            fill(
                &mut pix,
                &round(
                    Rect::from_xywh(M - grow, M - grow + 4., W + 2. * grow, h + 2. * grow).unwrap(),
                    18. + grow,
                ),
                Color::from_rgba(0.16, 0.03, 0.02, a).unwrap(),
                s,
            );
        }
        let card = Rect::from_xywh(M, M, W, h).unwrap();
        fill(&mut pix, &round(card, 18.), self.look.line, s);
        fill(
            &mut pix,
            &round(card.inset(1., 1.).unwrap(), 17.),
            self.look.paper,
            s,
        );
        let row = M + h - ROW;
        if let Some(t) = self.words().map(str::to_owned) {
            let room = Rect::from_xywh(M + 20., M + 16., W - 40., h - ROW - 14.).unwrap();
            self.write(
                &mut pix,
                &t,
                room.x(),
                room.y(),
                room,
                16.,
                500,
                self.look.ink,
                true,
            );
        }
        let mid = row + 10.;
        let mut right = M + W - 12.;
        match self.show.clone() {
            Show::Choice { yes, no, .. } => {
                right = self.button(&mut pix, right, mid, &yes, true, Do::Yes);
                self.button(&mut pix, right, mid, &no, false, Do::No);
            }
            Show::Hearing(_) => {
                right = self.button(&mut pix, right, mid, "Vazgeç", false, Do::Stop);
                self.line(&mut pix, "Dinliyorum", row, right, 500);
                self.wave(&mut pix, M + 180., right - 12., row + ROW / 2.);
            }
            Show::Thinking | Show::Step(_) => {
                right = self.button(&mut pix, right, mid, "Dur", true, Do::Stop);
                let t = if let Show::Step(t) = &self.show {
                    t.clone()
                } else {
                    "Bakıyorum".into()
                };
                self.line(&mut pix, &t, row, right, 500);
            }
            Show::Loading(k) => {
                right = self.button(&mut pix, right, mid, "Vazgeç", false, Do::Stop);
                self.line(
                    &mut pix,
                    &format!("Ses modeli iniyor, yüzde {}", (k * 100.) as i32),
                    row,
                    right,
                    500,
                );
                let (x, w) = (M + 60., right - M - 76.);
                fill(
                    &mut pix,
                    &round(Rect::from_xywh(x, row + 45., w, 4.).unwrap(), 2.),
                    self.look.field,
                    s,
                );
                if let Some(r) = Rect::from_xywh(x, row + 45., (w * k.clamp(0., 1.)).max(4.), 4.) {
                    fill(&mut pix, &round(r, 2.), self.look.tea, s);
                }
            }
            _ => {
                right = self.button(&mut pix, right, mid, "Konuş", true, Do::Listen);
                self.field(
                    &mut pix,
                    Rect::from_xywh(M + 56., mid, right - M - 56., 40.).unwrap(),
                );
            }
        }
        if !matches!(self.show, Show::Choice { .. }) {
            self.glass(&mut pix, M + 30., row + ROW / 2.);
        }
        let l = self.card.as_ref().unwrap();
        present(&mut self.pool, l.wl_surface(), &pix, s);
    }

    fn line(&mut self, pix: &mut Pixmap, text: &str, row: f32, right: f32, weight: u16) {
        let room = Rect::from_xywh(M + 60., row + 8., (right - M - 64.).max(1.), 44.).unwrap();
        let mut t = text.to_owned();
        // Cut to one line by its width.
        while self.measure(&t, 16., weight, 9999.).0 > room.width() {
            let keep: String = t
                .trim_end_matches('…')
                .chars()
                .collect::<Vec<_>>()
                .split_last()
                .map(|(_, r)| r.iter().collect())
                .unwrap_or_default();
            if keep.is_empty() {
                break;
            }
            t = format!("{}…", keep.trim_end());
        }
        self.write(
            pix,
            &t,
            room.x(),
            row + 18.,
            room,
            16.,
            weight,
            self.look.ink,
            false,
        );
    }

    fn field(&mut self, pix: &mut Pixmap, r: Rect) {
        self.buttons.push((r, Do::Field));
        fill(pix, &round(r, 10.), self.look.field, self.scale);
        let room = r.inset(14., 2.).unwrap();
        if self.text.is_empty() {
            let hint = match self.show {
                Show::Question(_) => "Yanıtını yaz",
                Show::Ready => "Ne yapayım?",
                _ => "Başka bir şey?",
            };
            self.write(
                pix,
                hint,
                room.x(),
                r.y() + 8.,
                room,
                16.,
                400,
                self.look.soft,
                false,
            );
        }
        let all: String = self.text.iter().collect();
        let before: String = self.text[..self.caret].iter().collect();
        // A space at the end has no width of its own.
        let w = if before.is_empty() {
            0.
        } else {
            self.measure(&format!("{before}|"), 16., 400, 1e6).0
                - self.measure("|", 16., 400, 1e6).0
        };
        let shift = (w - room.width() + 6.).max(0.);
        if !all.is_empty() {
            self.write(
                pix,
                &all,
                room.x() - shift,
                r.y() + 8.,
                room,
                16.,
                400,
                self.look.ink,
                false,
            );
        }
        if self.focused {
            fill(
                pix,
                &PathBuilder::from_rect(
                    Rect::from_xywh(room.x() + w - shift, r.y() + 10., 2., 20.).unwrap(),
                ),
                self.look.tea,
                self.scale,
            );
        }
    }

    fn wave(&mut self, pix: &mut Pixmap, from: f32, to: f32, y: f32) {
        let t = self.begun.elapsed().as_secs_f32();
        let mut x = from;
        while x < to {
            let k = (x - from) / (to - from) * PI;
            let h = 3. + 26. * self.level * k.sin() * (0.55 + 0.45 * (x * 0.21 + t * 9.).sin());
            fill(
                pix,
                &round(Rect::from_xywh(x, y - h / 2., 3., h.max(3.)).unwrap(), 1.5),
                self.look.tea,
                self.scale,
            );
            x += 7.;
        }
    }

    /// A tulip glass of tea: it fills while the program listens and sways while it works.
    fn glass(&mut self, pix: &mut Pixmap, cx: f32, cy: f32) {
        let t = self.begun.elapsed().as_secs_f32();
        let (level, sway) = match self.show {
            Show::Hearing(_) => (0.35 + 0.6 * self.level, 1.),
            Show::Thinking | Show::Step(_) => (0.62, 2.),
            Show::Done(_) => (0.9, 0.),
            Show::Trouble(_) => (0.12, 0.),
            Show::Loading(k) => (k, 1.),
            _ => (0.62, 0.),
        };
        let body = |i: f32| {
            let mut p = PathBuilder::new();
            p.move_to(cx - 9. + i, cy - 16. + i);
            p.cubic_to(
                cx - 10. + i,
                cy - 8.,
                cx - 4.5 + i,
                cy - 4.,
                cx - 5.5 + i,
                cy + 1.,
            );
            p.cubic_to(
                cx - 7. + i,
                cy + 6.,
                cx - 10.5 + i,
                cy + 7.,
                cx - 7. + i,
                cy + 12. - i,
            );
            p.line_to(cx + 7. - i, cy + 12. - i);
            p.cubic_to(
                cx + 10.5 - i,
                cy + 7.,
                cx + 7. - i,
                cy + 6.,
                cx + 5.5 - i,
                cy + 1.,
            );
            p.cubic_to(
                cx + 4.5 - i,
                cy - 4.,
                cx + 10. - i,
                cy - 8.,
                cx + 9. - i,
                cy - 16. + i,
            );
            p.close();
            p.finish().unwrap()
        };
        let s = self.scale;
        if let Some(mut mask) = tiny_skia::Mask::new(pix.width(), pix.height()) {
            mask.fill_path(
                &body(1.6),
                FillRule::Winding,
                true,
                Transform::from_scale(s as f32, s as f32),
            );
            let top = cy + 12. - 26. * level;
            let mut p = PathBuilder::new();
            p.move_to(cx - 12., top + (t * 5.).sin() * sway);
            p.quad_to(
                cx,
                top - (t * 5.).sin() * sway * 1.6,
                cx + 12.,
                top + (t * 5. + 2.).sin() * sway,
            );
            p.line_to(cx + 12., cy + 14.);
            p.line_to(cx - 12., cy + 14.);
            p.close();
            let mut paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color(self.look.tea);
            pix.fill_path(
                &p.finish().unwrap(),
                &paint,
                FillRule::Winding,
                Transform::from_scale(s as f32, s as f32),
                Some(&mask),
            );
        }
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color(self.look.glass);
        pix.stroke_path(
            &body(0.),
            &paint,
            &Stroke {
                width: 1.6,
                ..Default::default()
            },
            Transform::from_scale(s as f32, s as f32),
            None,
        );
        fill(
            pix,
            &PathBuilder::from_oval(Rect::from_xywh(cx - 15., cy + 13.5, 30., 5.).unwrap())
                .unwrap(),
            self.look.glass,
            s,
        );
    }

    fn draw_ring(&mut self) {
        let Some((l, (_, _, w, h))) = &self.ring else {
            return;
        };
        let s = self.scale;
        let Some(mut pix) = Pixmap::new(((w + 14) * s) as u32, ((h + 14) * s) as u32) else {
            return;
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        for (width, color) in [(6., rgb(0xffffff)), (3., rgb(0xd0402c))] {
            paint.set_color(color);
            pix.stroke_path(
                &round(
                    Rect::from_xywh(4., 4., *w as f32 + 6., *h as f32 + 6.).unwrap(),
                    8.,
                ),
                &paint,
                &Stroke {
                    width,
                    ..Default::default()
                },
                Transform::from_scale(s as f32, s as f32),
                None,
            );
        }
        present(&mut self.pool, l.wl_surface(), &pix, s);
    }
}

fn round(r: Rect, radius: f32) -> Path {
    let k = radius.min(r.width() / 2.).min(r.height() / 2.);
    let c = k * 0.4477;
    let (l, t, rr, b) = (r.left(), r.top(), r.right(), r.bottom());
    let mut p = PathBuilder::new();
    p.move_to(l + k, t);
    p.line_to(rr - k, t);
    p.cubic_to(rr - c, t, rr, t + c, rr, t + k);
    p.line_to(rr, b - k);
    p.cubic_to(rr, b - c, rr - c, b, rr - k, b);
    p.line_to(l + k, b);
    p.cubic_to(l + c, b, l, b - c, l, b - k);
    p.line_to(l, t + k);
    p.cubic_to(l, t + c, l + c, t, l + k, t);
    p.close();
    p.finish().unwrap()
}

fn fill(pix: &mut Pixmap, path: &Path, color: Color, scale: i32) {
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color(color);
    pix.fill_path(
        path,
        &paint,
        FillRule::Winding,
        Transform::from_scale(scale as f32, scale as f32),
        None,
    );
}

fn present(pool: &mut SlotPool, surface: &wl_surface::WlSurface, pix: &Pixmap, scale: i32) {
    let (w, h) = (pix.width() as i32, pix.height() as i32);
    let Ok((buffer, canvas)) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else {
        return;
    };
    for (to, from) in canvas
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(pix.data().as_chunks::<4>().0)
    {
        to.copy_from_slice(&[from[2], from[1], from[0], from[3]]);
    }
    surface.set_buffer_scale(scale);
    surface.damage_buffer(0, 0, w, h);
    if buffer.attach_to(surface).is_ok() {
        surface.commit();
    }
}

impl CompositorHandler for Bar {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        new: i32,
    ) {
        if new != self.scale {
            self.scale = new.max(1);
            self.draw();
            self.draw_ring();
        }
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}
impl OutputHandler for Bar {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}
impl LayerShellHandler for Bar {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, l: &LayerSurface) {
        if self.card.as_ref() == Some(l) {
            self.hide();
        } else {
            self.ring = None;
        }
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        l: &LayerSurface,
        _: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self.card.as_ref() == Some(l) {
            self.ready = true;
            self.draw();
        } else {
            self.draw_ring();
        }
    }
}
impl SeatHandler for Bar {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        c: Capability,
    ) {
        if c == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self
                .seats
                .get_keyboard_with_repeat(
                    qh,
                    &seat,
                    None,
                    self.handle.clone(),
                    Box::new(|bar: &mut Bar, _, e| bar.key(e)),
                )
                .ok();
        }
        if c == Capability::Pointer && self.pointer.is_none() {
            let surface = self.compositor.create_surface(qh);
            self.pointer = self
                .seats
                .get_pointer_with_theme::<Self, ()>(
                    qh,
                    &seat,
                    self.shm.wl_shm(),
                    surface,
                    ThemeSpec::default(),
                )
                .ok();
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        c: Capability,
    ) {
        if c == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
        }
        if c == Capability::Pointer {
            self.pointer = None;
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}
impl KeyboardHandler for Bar {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.focused = true;
        self.draw();
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.focused = false;
        // A notification can take the keyboard away in the middle of a word, and the rest would
        // land in another window. Asking anew brings it back; not without end, though.
        if matches!(self.show, Show::Ready | Show::Question(_))
            && self.taken.elapsed() > Duration::from_millis(300)
            && let Some(l) = &self.card
        {
            self.taken = Instant::now();
            for k in [
                KeyboardInteractivity::None,
                KeyboardInteractivity::Exclusive,
            ] {
                l.set_keyboard_interactivity(k);
                l.commit();
            }
        }
        self.draw();
    }
    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        e: KeyEvent,
    ) {
        self.key(e);
    }
    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        e: KeyEvent,
    ) {
        self.key(e);
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        m: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.modifiers = m;
    }
}
impl PointerHandler for Bar {
    fn pointer_frame(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            if self
                .card
                .as_ref()
                .is_none_or(|c| c.wl_surface() != &e.surface)
            {
                continue;
            }
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            let under = self
                .buttons
                .iter()
                .find(|(r, _)| x >= r.left() && x < r.right() && y >= r.top() && y < r.bottom())
                .map(|b| b.1);
            let old = self.hover;
            match e.kind {
                PointerEventKind::Leave { .. } => self.hover = None,
                PointerEventKind::Press {
                    button: BTN_LEFT, ..
                } => {
                    if let Some(b) = under {
                        self.act(b)
                    }
                }
                _ => self.hover = under,
            }
            if let Some(p) = &self.pointer {
                let _ = p.set_cursor(
                    conn,
                    match under {
                        Some(Do::Field) => CursorIcon::Text,
                        Some(_) => CursorIcon::Pointer,
                        None => CursorIcon::Default,
                    },
                );
            }
            if old != self.hover {
                self.draw();
            }
        }
    }
}
impl ShmHandler for Bar {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}
impl ProvidesRegistryState for Bar {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}
delegate_registry!(Bar);
smithay_client_toolkit::delegate_dispatch2!(Bar);
