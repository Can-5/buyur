//! Keys and pointer through the desktop's own permission window (the RemoteDesktop portal).

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use ashpd::desktop::{
    PersistMode, Session,
    remote_desktop::{Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions},
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
};
use tokio::time::sleep;

use crate::layout::{Layout, Stroke};

struct Area {
    stream: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

pub struct Hands {
    portal: RemoteDesktop,
    session: Session<RemoteDesktop>,
    areas: Vec<Area>,
    layout: Layout,
    bus: zbus::Connection,
    /// Where and when the pointer was last put, to tell the person's moves from these.
    pub put: Mutex<((i32, i32), Instant)>,
}

const LEFT: i32 = 0x110;
const RIGHT: i32 = 0x111;

impl Hands {
    /// The token spares the person the question the next time.
    pub async fn ask(
        bus: &zbus::Connection,
        token: Option<&str>,
    ) -> Result<(Self, Option<String>)> {
        let portal = RemoteDesktop::new().await?;
        let screens = Screencast::new().await?;
        let session = portal.create_session(Default::default()).await?;
        portal
            .select_devices(
                &session,
                SelectDevicesOptions::default()
                    .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token),
            )
            .await?
            .response()?;
        screens
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(CursorMode::HIDDEN)
                    .set_sources(SourceType::MONITOR)
                    .set_multiple(true),
            )
            .await?
            .response()?;
        let got = portal
            .start(&session, None, Default::default())
            .await?
            .response()
            .context("izin verilmedi")?;
        let areas = got
            .streams()
            .iter()
            .map(|s| {
                let ((x, y), (w, h)) = (s.position().unwrap_or((0, 0)), s.size().unwrap_or((0, 0)));
                Area {
                    stream: s.pipe_wire_node_id(),
                    x,
                    y,
                    w,
                    h,
                }
            })
            .collect();
        let layout = tokio::task::spawn_blocking(Layout::current)
            .await?
            .context("klavye düzeni okunamadı")?;
        let token = got.restore_token().map(str::to_owned);
        Ok((
            Self {
                portal,
                session,
                areas,
                layout,
                bus: bus.clone(),
                put: Mutex::new(((0, 0), Instant::now() - Duration::from_secs(9))),
            },
            token,
        ))
    }

    /// All shared screens together, as x, y, width, height.
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        let a = &self.areas;
        let (x, y) = (
            a.iter().map(|a| a.x).min().unwrap_or(0),
            a.iter().map(|a| a.y).min().unwrap_or(0),
        );
        (
            x,
            y,
            a.iter().map(|a| a.x + a.w).max().unwrap_or(0) - x,
            a.iter().map(|a| a.y + a.h).max().unwrap_or(0) - y,
        )
    }

    pub async fn close(&self) {
        let _ = self.session.close().await;
    }

    pub async fn point(&self, x: i32, y: i32) -> Result<()> {
        let Some(a) = self
            .areas
            .iter()
            .find(|a| x >= a.x && y >= a.y && x < a.x + a.w && y < a.y + a.h)
        else {
            bail!("{x},{y} is on no shared screen")
        };
        *self.put.lock().unwrap() = ((x, y), Instant::now());
        self.portal
            .notify_pointer_motion_absolute(
                &self.session,
                a.stream,
                (x - a.x) as f64,
                (y - a.y) as f64,
                Default::default(),
            )
            .await?;
        Ok(())
    }

    pub async fn click(&self, x: i32, y: i32, double: bool, right: bool) -> Result<()> {
        self.point(x, y).await?;
        sleep(Duration::from_millis(40)).await;
        let button = if right { RIGHT } else { LEFT };
        for _ in 0..if double { 2 } else { 1 } {
            self.portal
                .notify_pointer_button(&self.session, button, KeyState::Pressed, Default::default())
                .await?;
            sleep(Duration::from_millis(25)).await;
            self.portal
                .notify_pointer_button(
                    &self.session,
                    button,
                    KeyState::Released,
                    Default::default(),
                )
                .await?;
            sleep(Duration::from_millis(45)).await;
        }
        Ok(())
    }

    pub async fn scroll(&self, down: i32) -> Result<()> {
        for _ in 0..down.unsigned_abs().min(30) {
            self.portal
                .notify_pointer_axis_discrete(
                    &self.session,
                    Axis::Vertical,
                    down.signum(),
                    Default::default(),
                )
                .await?;
            sleep(Duration::from_millis(12)).await;
        }
        Ok(())
    }

    async fn key(&self, key: i32, down: bool) -> Result<()> {
        self.portal
            .notify_keyboard_keycode(
                &self.session,
                key,
                if down {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                },
                Default::default(),
            )
            .await?;
        Ok(())
    }

    /// Lets go of every key that shapes others, after a stop in the middle of something.
    pub async fn release(&self) {
        for k in [SHIFT, ALTGR, 29, 56, 125] {
            let _ = self.key(k, false).await;
        }
    }

    pub async fn keys(&self, combo: &str) -> Result<()> {
        let group = self.group().await;
        let keys = combination(combo, |c| self.layout.find(c, group))
            .with_context(|| format!("unknown key: {combo}"))?;
        let mut result = Ok(());
        let mut held = vec![];
        for k in &keys {
            held.push(*k);
            result = self.key(*k, true).await;
            if result.is_err() {
                break;
            }
            sleep(Duration::from_millis(12)).await;
        }
        // Whatever happens, no key stays down.
        for k in held.iter().rev() {
            let _ = self.key(*k, false).await;
        }
        result
    }

    /// Types, and returns the letters which this keyboard does not have.
    pub async fn text(&self, text: &str) -> Result<String> {
        let group = self.group().await;
        let caps = caps_lock();
        if caps {
            self.tap(58).await?;
        }
        let mut missing = String::new();
        for c in text.chars() {
            let Some(s) = self
                .layout
                .find(c, group)
                .or_else(|| self.layout.find(plain(c), group))
            else {
                missing.push(c);
                continue;
            };
            if s.shift {
                self.key(SHIFT, true).await?;
            }
            if s.altgr {
                self.key(ALTGR, true).await?;
            }
            let done = self.tap(s.key).await;
            if s.altgr {
                self.key(ALTGR, false).await?;
            }
            if s.shift {
                self.key(SHIFT, false).await?;
            }
            done?;
            sleep(Duration::from_millis(3)).await;
        }
        if caps {
            self.tap(58).await?;
        }
        Ok(missing)
    }

    async fn tap(&self, key: i32) -> Result<()> {
        self.key(key, true).await?;
        self.key(key, false).await
    }

    /// Which of several layouts is on.
    async fn group(&self) -> usize {
        let Ok(r) = self
            .bus
            .call_method(
                Some("org.kde.keyboard"),
                "/Layouts",
                Some("org.kde.KeyboardLayouts"),
                "getLayout",
                &(),
            )
            .await
        else {
            return 0;
        };
        r.body().deserialize::<u32>().unwrap_or(0) as usize
    }
}

const SHIFT: i32 = 42;
const ALTGR: i32 = 100;

fn caps_lock() -> bool {
    std::fs::read_dir("/sys/class/leds")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with("capslock"))
        .any(|e| {
            std::fs::read_to_string(e.path().join("brightness")).is_ok_and(|b| b.trim() != "0")
        })
}

/// Signs of typesetting as the ones on a keyboard.
fn plain(c: char) -> char {
    match c {
        '“' | '”' | '„' | '«' | '»' => '"',
        '‘' | '’' => '\'',
        '–' | '—' | '‑' => '-',
        '\u{a0}' | '\u{202f}' => ' ',
        '×' => 'x',
        '\r' => '\n',
        c => c,
    }
}

/// "ctrl+shift+s" as key codes, in the order in which they go down.
pub fn combination(combo: &str, find: impl Fn(char) -> Option<Stroke>) -> Option<Vec<i32>> {
    let combo = combo.trim();
    let parts: Vec<&str> = if combo == "+" {
        vec!["+"]
    } else if let Some(c) = combo.strip_suffix("++") {
        c.split('+').chain(["+"]).collect()
    } else {
        combo.split('+').collect()
    };
    let mut out = vec![];
    for p in &parts {
        let p = p.trim();
        let mut one = p.chars();
        if let (Some(c), None) = (one.next(), one.next()) {
            // In a combination "S" means the key, not the capital.
            let s = find(if parts.len() > 1 && c.is_alphabetic() {
                c.to_lowercase().next()?
            } else {
                c
            })?;
            if s.shift && !out.contains(&SHIFT) {
                out.push(SHIFT);
            }
            if s.altgr {
                out.push(ALTGR);
            }
            out.push(s.key);
            continue;
        }
        out.push(match p.to_lowercase().as_str() {
            "ctrl" | "control" => 29,
            "shift" => SHIFT,
            "alt" => 56,
            "meta" | "super" | "win" => 125,
            "altgr" => ALTGR,
            "enter" | "return" => 28,
            "tab" => 15,
            "esc" | "escape" => 1,
            "space" => 57,
            "backspace" => 14,
            "delete" | "del" => 111,
            "insert" => 110,
            "home" => 102,
            "left" => 105,
            "up" => 103,
            "right" => 106,
            "down" => 108,
            "pageup" | "page_up" => 104,
            "pagedown" | "page_down" => 109,
            "end" => 107,
            "menu" => 127,
            "plus" => find('+')?.key,
            "minus" => find('-')?.key,
            f => match f.strip_prefix('f')?.parse::<i32>().ok()? {
                n @ 1..=10 => 58 + n,
                n @ 11..=12 => 76 + n,
                _ => return None,
            },
        });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combinations() {
        let find = |c| {
            Some(match c {
                's' => Stroke {
                    key: 31,
                    shift: false,
                    altgr: false,
                },
                '+' => Stroke {
                    key: 5,
                    shift: true,
                    altgr: false,
                },
                _ => return None,
            })
        };
        let c = |s| combination(s, find);
        assert_eq!(c("ctrl+S"), Some(vec![29, 31]));
        assert_eq!(c("Ctrl+Shift+Tab"), Some(vec![29, 42, 15]));
        assert_eq!(c("ctrl++"), Some(vec![29, 42, 5]));
        assert_eq!(
            (c("f5"), c("F10"), c("f12")),
            (Some(vec![63]), Some(vec![68]), Some(vec![88]))
        );
        assert_eq!((c("ctrl+nothing"), c("f13"), c("")), (None, None, None));
    }
}
