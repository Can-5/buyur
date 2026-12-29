//! Which physical keys give which letters in the keyboard layout in use. Sending key symbols
//! instead mixes up capitals and signs such as @ and € on KDE.

use std::{collections::HashMap, os::fd::OwnedFd};

use anyhow::{Context as _, Result};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum,
    protocol::{
        wl_keyboard::{self, WlKeyboard},
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
    },
};
use xkbcommon::xkb;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stroke {
    pub key: i32,
    pub shift: bool,
    pub altgr: bool,
}

#[derive(Default, Clone)]
pub struct Layout {
    groups: Vec<HashMap<char, Stroke>>,
}

impl Layout {
    pub fn parse(keymap: &str) -> Result<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let map = xkb::Keymap::new_from_string(
            &context,
            keymap.into(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .context("bad keymap")?;
        let bit = |name: &str| {
            let i = map.mod_get_index(name);
            if i == xkb::MOD_INVALID { 0 } else { 1u32 << i }
        };
        let (shift, altgr) = (bit("Shift"), bit("Mod5"));
        let groups = (0..map.num_layouts())
            .map(|group| {
                let mut out = HashMap::new();
                let mut state = xkb::State::new(&map);
                for (s, a) in [(false, false), (true, false), (false, true), (true, true)] {
                    if a && altgr == 0 {
                        continue;
                    }
                    state.update_mask(
                        if s { shift } else { 0 } | if a { altgr } else { 0 },
                        0,
                        0,
                        0,
                        0,
                        group,
                    );
                    // Only the main block: the number pad gives digits only while Num Lock is on.
                    for code in 9..=94u32 {
                        if (71..=91).contains(&code) || code == 63 {
                            continue;
                        }
                        let text = state.key_get_utf8(code.into());
                        let mut chars = text.chars();
                        if let (Some(c), None) = (chars.next(), chars.next())
                            && !c.is_control()
                        {
                            out.entry(c).or_insert(Stroke {
                                key: code as i32 - 8,
                                shift: s,
                                altgr: a,
                            });
                        }
                    }
                }
                out.insert(
                    '\n',
                    Stroke {
                        key: 28,
                        shift: false,
                        altgr: false,
                    },
                );
                out.insert(
                    '\t',
                    Stroke {
                        key: 15,
                        shift: false,
                        altgr: false,
                    },
                );
                out
            })
            .collect();
        Ok(Self { groups })
    }

    pub fn find(&self, c: char, group: usize) -> Option<Stroke> {
        self.groups
            .get(group)
            .or(self.groups.first())?
            .get(&c)
            .copied()
    }

    /// Asks the compositor. Blocks for a moment.
    pub fn current() -> Result<Self> {
        let conn = Connection::connect_to_env()?;
        let mut queue = conn.new_event_queue();
        let mut ask = Ask::default();
        conn.display().get_registry(&queue.handle(), ());
        for _ in 0..3 {
            queue.roundtrip(&mut ask)?;
        }
        Self::parse(&ask.keymap.context("the desktop named no keyboard layout")?)
    }
}

#[derive(Default)]
struct Ask {
    keymap: Option<String>,
}

impl Dispatch<WlRegistry, ()> for Ask {
    fn event(
        _: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == "wl_seat"
        {
            registry.bind::<WlSeat, _, _>(name, version.min(5), qh, ());
        }
    }
}
impl Dispatch<WlSeat, ()> for Ask {
    fn event(
        _: &mut Self,
        seat: &WlSeat,
        event: <WlSeat as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_seat::{Capability, Event};
        if let Event::Capabilities {
            capabilities: WEnum::Value(c),
        } = event
            && c.contains(Capability::Keyboard)
        {
            seat.get_keyboard(qh, ());
        }
    }
}
impl Dispatch<WlKeyboard, ()> for Ask {
    fn event(
        me: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap { fd, size, .. } = event {
            me.keymap = read(fd, size as usize).ok();
        }
    }
}

fn read(fd: OwnedFd, size: usize) -> Result<String> {
    use std::os::unix::fs::FileExt;
    let mut bytes = vec![0; size];
    std::fs::File::from(fd).read_exact_at(&mut bytes, 0)?;
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    Ok(String::from_utf8(bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(layout: &str) -> Layout {
        let c = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let m =
            xkb::Keymap::new_from_names(&c, "", "", layout, "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
                .unwrap();
        Layout::parse(&m.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)).unwrap()
    }

    #[test]
    fn turkish_and_american_keys() {
        let l = named("tr,us");
        let at = |c, g| l.find(c, g).map(|s| (s.key, s.shift, s.altgr));
        assert_eq!(at('i', 0), Some((40, false, false)));
        assert_eq!(at('İ', 0), Some((40, true, false)));
        assert_eq!(at('ı', 0), Some((23, false, false)));
        assert_eq!(at('@', 0), Some((16, false, true)));
        assert_eq!(at('€', 0).map(|s| s.2), Some(true));
        assert_eq!(at('i', 1), Some((23, false, false)));
        assert_eq!(at('@', 1), Some((3, true, false)));
        assert_eq!(at('ğ', 1), None);
        for c in "abcçdefgğhıijklmnoöprsştuüvyzABCÇDEFGĞHIİJKLMNOÖPRSŞTUÜVYZ0123456789.,;:!?'\"()[]{}+-*/=<>#$%&_\\|~@ \n".chars() { assert!(l.find(c, 0).is_some(), "{c:?}"); }
    }
}
