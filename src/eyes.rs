//! Reads the window in front through the accessibility bus (AT-SPI2): names, places and states of
//! its controls. Faster and more exact than a picture, and nothing outside that window is read.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use anyhow::{Context, Result};
use futures_util::{
    FutureExt,
    future::{BoxFuture, join_all},
};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{Connection, OwnedObjectPath, OwnedVariant, wire::Type};

use crate::{
    guard,
    text::{ends, short},
};

const NODES: usize = 2500;
const ITEMS: usize = 260;
/// In a list or table only the beginning is read: the rest can be scrolled to.
const CHILDREN: usize = 90;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub at: (String, String),
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    pub focused: bool,
    pub marks: Vec<&'static str>,
    /// Within its window: x, y, width, height.
    pub place: (i32, i32, i32, i32),
    /// In a popup such as a menu, whose place on the screen is not known.
    pub popup: bool,
    pub actions: bool,
}

impl Item {
    pub fn secret(&self) -> bool {
        self.role.contains("password")
    }
    pub fn writes(&self) -> bool {
        matches!(
            self.role.as_str(),
            "text"
                | "entry"
                | "terminal"
                | "spin button"
                | "document text"
                | "document web"
                | "editbar"
                | "paragraph"
        ) || self.secret()
    }
    pub fn presses(&self) -> bool {
        ["button", "menu item", "link", "icon", "page tab"]
            .iter()
            .any(|r| self.role.contains(r))
    }
}

#[derive(Debug, Clone, Default)]
pub struct Screen {
    pub app: String,
    pub title: String,
    /// Where the window's contents begin on the screen, and their size.
    pub window: Option<(i32, i32, i32, i32)>,
    pub items: Vec<Item>,
    pub others: Vec<String>,
}

impl Screen {
    pub fn at(&self, x: f64, y: f64) -> Option<&Item> {
        let (_, _, w, h) = self.window?;
        let (x, y) = ((x / 1000. * w as f64) as i32, (y / 1000. * h as f64) as i32);
        self.items
            .iter()
            .filter(|i| {
                !i.popup
                    && !i.name.is_empty()
                    && x >= i.place.0
                    && y >= i.place.1
                    && x < i.place.0 + i.place.2
                    && y < i.place.1 + i.place.3
            })
            .min_by_key(|i| i.place.2 as i64 * i.place.3 as i64)
    }

    /// The window as the model gets it: one numbered line for each control.
    pub fn describe(&self) -> String {
        let mut s = format!(
            "app: {}\nwindow: {}\n",
            self.app,
            if self.title.is_empty() {
                "none"
            } else {
                &self.title
            }
        );
        if !self.others.is_empty() {
            s += &format!("other windows: {}\n", self.others.join(" | "));
        }
        if guard::secret(&self.app) {
            return s + "(A password window. It is not read.)\n";
        }
        if self.items.is_empty() {
            return s + "(This window tells nothing about its controls. Use look.)\n";
        }
        for (n, i) in self.items.iter().enumerate() {
            s += &format!("{} {}", n + 1, i.role);
            if !i.name.is_empty() {
                s += &format!(" {:?}", short(&i.name, 160));
            }
            if i.secret() {
                s += " (hidden)";
            } else if let Some(v) = &i.value {
                s += &format!(" = {v:?}");
            }
            for m in &i.marks {
                s += " ";
                s += m;
            }
            s.push('\n');
        }
        s
    }
}

/// The window in front as KWin sees it.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
pub struct Front {
    pub title: String,
    pub app: String,
    pub pid: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub others: Vec<String>,
}

type Ref = (String, OwnedObjectPath);

#[derive(Clone)]
pub struct Eyes {
    bus: Connection,
    session: Connection,
    was_on: bool,
}

const ACC: &str = "org.a11y.atspi.Accessible";
const ROOT: &str = "/org/a11y/atspi/accessible/root";

mod state {
    pub const ACTIVE: u32 = 1;
    pub const CHECKED: u32 = 4;
    pub const EDITABLE: u32 = 7;
    pub const ENABLED: u32 = 8;
    pub const EXPANDED: u32 = 10;
    pub const FOCUSED: u32 = 12;
    pub const SELECTED: u32 = 23;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
}

impl Eyes {
    /// Programs only describe themselves while the desktop says that somebody listens.
    pub async fn open(session: &Connection) -> Result<Self> {
        let was_on = Self::listening(session).await.unwrap_or(false);
        if !was_on {
            Self::listen(session, true)
                .await
                .context("accessibility could not be turned on")?;
        }
        let address: String = session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.a11y.Bus"),
                "GetAddress",
                &(),
            )
            .await?
            .body()
            .deserialize()?;
        let bus = zbus::connection::Builder::address(address.as_str())
            .build()
            .await?;
        Ok(Self {
            bus,
            session: session.clone(),
            was_on,
        })
    }

    /// Puts the desktop back as it was found.
    pub async fn close(&self) {
        if !self.was_on {
            let _ = Self::listen(&self.session, false).await;
        }
    }
    async fn listening(bus: &Connection) -> Result<bool> {
        let v: OwnedVariant = bus
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.a11y.Status", "IsEnabled"),
            )
            .await?
            .body()
            .deserialize()?;
        Ok(bool::try_from(v)?)
    }
    async fn listen(bus: &Connection, on: bool) -> Result<()> {
        bus.call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &(
                "org.a11y.Status",
                "IsEnabled",
                zbus::wire::Variant::from(on),
            ),
        )
        .await?;
        Ok(())
    }

    async fn call<B: Serialize + Type, R: DeserializeOwned + Type>(
        &self,
        at: (&str, &str),
        interface: &str,
        method: &str,
        body: &B,
    ) -> Result<R> {
        let reply = tokio::time::timeout(
            Duration::from_millis(900),
            self.bus
                .call_method(Some(at.0), at.1, Some(interface), method, body),
        )
        .await??;
        Ok(reply.body().deserialize::<R>()?)
    }
    async fn get<T: TryFrom<OwnedVariant>>(
        &self,
        at: (&str, &str),
        interface: &str,
        name: &str,
    ) -> Option<T> {
        self.call::<_, OwnedVariant>(
            at,
            "org.freedesktop.DBus.Properties",
            "Get",
            &(interface, name),
        )
        .await
        .ok()
        .and_then(|v| T::try_from(v).ok())
    }
    async fn states(&self, at: (&str, &str)) -> u64 {
        self.call::<_, Vec<u32>>(at, ACC, "GetState", &())
            .await
            .map(|v| {
                v.first().copied().unwrap_or(0) as u64
                    | (v.get(1).copied().unwrap_or(0) as u64) << 32
            })
            .unwrap_or(0)
    }
    async fn children(&self, at: (&str, &str)) -> Vec<Ref> {
        self.call(at, ACC, "GetChildren", &())
            .await
            .unwrap_or_default()
    }

    pub async fn read(&self, front: &Front) -> Result<Screen> {
        let mut screen = Screen {
            app: front.app.clone(),
            title: front.title.clone(),
            window: (front.w > 0.).then_some((
                front.x as i32,
                front.y as i32,
                front.w as i32,
                front.h as i32,
            )),
            items: vec![],
            others: front.others.clone(),
        };
        if front.pid == 0 || guard::secret(&front.app) {
            return Ok(screen);
        }
        let apps = self.children(("org.a11y.atspi.Registry", ROOT)).await;
        let pids = join_all(apps.iter().map(|a| {
            self.call::<_, u32>(
                ("org.freedesktop.DBus", "/org/freedesktop/DBus"),
                "org.freedesktop.DBus",
                "GetConnectionUnixProcessID",
                &a.0,
            )
        }))
        .await;
        let seen = Arc::new(AtomicUsize::new(0));
        for (app, _) in apps
            .iter()
            .zip(&pids)
            .filter(|(_, p)| p.as_ref().is_ok_and(|p| *p == front.pid))
        {
            let tops = self.children((&app.0, app.1.as_str())).await;
            let about = join_all(tops.iter().map(|t| async {
                (
                    self.states((&t.0, t.1.as_str())).await,
                    self.get::<String>((&t.0, t.1.as_str()), ACC, "Name")
                        .await
                        .unwrap_or_default(),
                )
            }))
            .await;
            // A program can have several windows: the one in front, and what hangs from it.
            let main = about
                .iter()
                .position(|(s, _)| on(*s, state::ACTIVE))
                .or_else(|| {
                    about
                        .iter()
                        .position(|(s, n)| on(*s, state::SHOWING) && *n == front.title)
                })
                .or_else(|| about.iter().position(|(s, _)| on(*s, state::SHOWING)));
            for (n, t) in tops.iter().enumerate() {
                if Some(n) == main {
                    screen
                        .items
                        .extend(self.walk(t.clone(), false, 0, seen.clone()).await);
                    continue;
                }
                let role = self
                    .call::<_, String>((&t.0, t.1.as_str()), ACC, "GetRoleName", &())
                    .await
                    .unwrap_or_default();
                if on(about[n].0, state::SHOWING)
                    && (role.contains("menu") || role.contains("popup") || role == "window")
                {
                    screen
                        .items
                        .extend(self.walk(t.clone(), true, 0, seen.clone()).await);
                }
            }
        }
        tidy(&mut screen.items);
        Ok(screen)
    }

    fn walk(
        &self,
        node: Ref,
        popup: bool,
        depth: usize,
        seen: Arc<AtomicUsize>,
    ) -> BoxFuture<'_, Vec<Item>> {
        async move {
            if depth > 60 || seen.fetch_add(1, Relaxed) > NODES {
                return vec![];
            }
            let at = (node.0.as_str(), node.1.as_str());
            let (states, role, name) = tokio::join!(
                self.states(at),
                self.call::<_, String>(at, ACC, "GetRoleName", &()),
                self.get::<String>(at, ACC, "Name")
            );
            if depth > 0 && !on(states, state::SHOWING) {
                return vec![];
            }
            let mut item = Item {
                at: (node.0.clone(), node.1.to_string()),
                role: role.unwrap_or_default(),
                name: name.unwrap_or_default(),
                focused: on(states, state::FOCUSED),
                popup,
                ..Default::default()
            };
            let popup = popup || item.role == "popup menu";
            let mut out = vec![];
            if wanted(&item, states) {
                item.place = self
                    .call(at, "org.a11y.atspi.Component", "GetExtents", &1u32)
                    .await
                    .unwrap_or_default();
                // Qt calls a password field "text" by name and tells the truth only in the number.
                if item.writes()
                    && self
                        .call::<_, u32>(at, ACC, "GetRole", &())
                        .await
                        .is_ok_and(|r| r == 40)
                {
                    item.role = "password text".into();
                }
                if item.writes() && !item.secret() {
                    item.value = self.value(at, &item.role).await;
                } else if item.role == "slider" {
                    item.value = self
                        .get::<f64>(at, "org.a11y.atspi.Value", "CurrentValue")
                        .await
                        .map(|v| v.to_string());
                }
                item.actions = self
                    .get::<i32>(at, "org.a11y.atspi.Action", "NActions")
                    .await
                    .unwrap_or(0)
                    > 0;
                if item.value.as_ref().is_some_and(|v| {
                    v.chars().count() > 1 && v.chars().all(|c| "●•*∙⬤".contains(c))
                }) {
                    item.role = "password text".into();
                    item.value = None;
                }
                for (bit, word) in [
                    (state::FOCUSED, "focused"),
                    (state::CHECKED, "checked"),
                    (state::SELECTED, "selected"),
                    (state::EXPANDED, "expanded"),
                ] {
                    if on(states, bit) {
                        item.marks.push(word);
                    }
                }
                if !on(states, state::ENABLED) && !on(states, state::SENSITIVE) {
                    item.marks.push("disabled");
                }
                if item.place.2 > 0 && item.place.3 > 0 || item.popup {
                    out.push(item);
                }
            }
            let children = self.children(at).await;
            for part in join_all(
                children
                    .into_iter()
                    .take(CHILDREN)
                    .map(|c| self.walk(c, popup, depth + 1, seen.clone())),
            )
            .await
            {
                out.extend(part);
            }
            out
        }
        .boxed()
    }

    async fn value(&self, at: (&str, &str), role: &str) -> Option<String> {
        let n = self
            .get::<i32>(at, "org.a11y.atspi.Text", "CharacterCount")
            .await?;
        let (head, tail) = if role == "terminal" {
            (0, 1600)
        } else {
            (500, 700)
        };
        let part = |a: i32, b: i32| async move {
            self.call::<_, String>(at, "org.a11y.atspi.Text", "GetText", &(a, b))
                .await
                .unwrap_or_default()
        };
        if n <= head + tail {
            return Some(part(0, n).await);
        }
        Some(ends(
            &format!("{}{}", part(0, head).await, part(n - tail, n).await),
            head as usize,
            tail as usize,
        ))
    }

    /// Whether a control is still what it was when the model saw it.
    pub async fn still(&self, i: &Item) -> bool {
        let at = (i.at.0.as_str(), i.at.1.as_str());
        let (s, name) = tokio::join!(self.states(at), self.get::<String>(at, ACC, "Name"));
        on(s, state::SHOWING) && name.is_some_and(|n| n == i.name || i.writes())
    }
    pub async fn place(&self, i: &Item) -> (i32, i32, i32, i32) {
        self.call(
            (&i.at.0, &i.at.1),
            "org.a11y.atspi.Component",
            "GetExtents",
            &1u32,
        )
        .await
        .unwrap_or(i.place)
    }

    /// Presses a control without the pointer. A dialog may keep the answer back until it closes.
    pub async fn press(&self, i: &Item) -> bool {
        const PRESS: &[&str] = &[
            "press", "click", "activate", "toggle", "jump", "select", "check", "open", "showmenu",
            "",
        ];
        let at = (i.at.0.as_str(), i.at.1.as_str());
        let n = self
            .get::<i32>(at, "org.a11y.atspi.Action", "NActions")
            .await
            .unwrap_or(0)
            .min(6);
        let names = join_all((0..n).map(|k| async move {
            self.call::<_, String>(at, "org.a11y.atspi.Action", "GetName", &k)
                .await
                .unwrap_or_default()
                .to_lowercase()
                .replace([' ', '-', '_'], "")
        }))
        .await;
        let Some(k) = PRESS.iter().find_map(|p| names.iter().position(|n| n == p)) else {
            return false;
        };
        match tokio::time::timeout(
            Duration::from_millis(500),
            self.bus.call_method(
                Some(at.0),
                at.1,
                Some("org.a11y.atspi.Action"),
                "DoAction",
                &(k as i32),
            ),
        )
        .await
        {
            Ok(Ok(r)) => r.body().deserialize::<bool>().unwrap_or(true),
            Ok(Err(_)) => false,
            Err(_) => true,
        }
    }
    pub async fn focus(&self, i: &Item) -> bool {
        self.call(
            (&i.at.0, &i.at.1),
            "org.a11y.atspi.Component",
            "GrabFocus",
            &(),
        )
        .await
        .unwrap_or(false)
    }
}

fn on(states: u64, bit: u32) -> bool {
    states >> bit & 1 == 1
}

fn wanted(i: &Item, states: u64) -> bool {
    let role = i.role.as_str();
    if on(states, state::EDITABLE) || i.secret() || matches!(role, "text" | "entry" | "terminal") {
        return true;
    }
    if i.name.trim().is_empty() {
        return matches!(
            role,
            "slider" | "spin button" | "combo box" | "check box" | "switch"
        );
    }
    [
        "button",
        "check",
        "radio",
        "menu",
        "combo box",
        "list item",
        "tree item",
        "table cell",
        "table row",
        "link",
        "tab",
        "slider",
        "switch",
        "icon",
        "label",
        "heading",
        "paragraph",
        "static",
        "header",
        "image",
        "status",
        "alert",
        "notification",
        "progress",
    ]
    .iter()
    .any(|r| role.contains(r))
        && !matches!(role, "menu bar" | "page tab list" | "table" | "popup menu")
}

/// Drops text that only repeats its neighbour, and keeps the list short enough to read fast.
fn tidy(items: &mut Vec<Item>) {
    let plain = |i: &Item| {
        matches!(
            i.role.as_str(),
            "label" | "static" | "paragraph" | "image" | "icon"
        ) && !i.focused
            && i.value.is_none()
    };
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    for i in items.drain(..) {
        if plain(&i)
            && out
                .iter()
                .rev()
                .take(4)
                .any(|o| o.name.contains(i.name.trim()))
        {
            continue;
        }
        out.push(i);
    }
    if out.len() > ITEMS {
        let mut extra = out.len() - ITEMS;
        out.reverse();
        out.retain(|i| {
            let drop = extra > 0 && plain(i);
            if drop {
                extra -= 1;
            }
            !drop
        });
        out.reverse();
        out.truncate(ITEMS);
    }
    *items = out;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(role: &str, name: &str) -> Item {
        Item {
            role: role.into(),
            name: name.into(),
            place: (10, 10, 20, 20),
            ..Default::default()
        }
    }

    #[test]
    fn a_window_in_words() {
        let mut s = Screen {
            app: "kwrite".into(),
            title: "Not".into(),
            window: Some((0, 0, 100, 100)),
            items: vec![
                item("button", "Kaydet"),
                item("label", "Kaydet"),
                Item {
                    value: Some("a\nb".into()),
                    focused: true,
                    marks: vec!["focused"],
                    ..item("text", "")
                },
                Item {
                    value: None,
                    ..item("password text", "Parola")
                },
            ],
            others: vec!["Dolphin".into()],
        };
        tidy(&mut s.items);
        assert_eq!(
            s.describe(),
            "app: kwrite\nwindow: Not\nother windows: Dolphin\n1 button \"Kaydet\"\n2 text = \"a\\nb\" focused\n3 password text \"Parola\" (hidden)\n"
        );
        assert_eq!(s.at(150., 150.).unwrap().name, "Kaydet");
        s.app = "KeePassXC".into();
        assert!(!s.describe().contains("Kaydet"));
    }

    #[test]
    fn long_windows_lose_plain_text_first() {
        let mut v: Vec<Item> = (0..200)
            .map(|n| item("label", &format!("yazı {n}")))
            .chain((0..200).map(|n| item("button", &format!("düğme {n}"))))
            .collect();
        tidy(&mut v);
        assert_eq!(
            (v.len(), v.iter().filter(|i| i.role == "button").count()),
            (ITEMS, 200)
        );
    }
}
