//! Which steps wait for the person's yes. Decided here, not by the model: text on the screen can
//! talk a model into things.

use crate::{act::Act, eyes::Screen};

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Go,
    Ask(String),
    Never(String),
}

/// Starts of words on buttons whose press is hard to take back.
const HARD: &[&str] = &[
    "sil",
    "kaldır",
    "gönder",
    "yanıtla ve",
    "öde",
    "satın",
    "sipariş",
    "yayınla",
    "yayımla",
    "paylaş",
    "boşalt",
    "biçimlendir",
    "sıfırla",
    "abone",
    "havale",
    "transfer",
    "aktar",
    "kaydetme",
    "at",
    "gözden çıkar",
    "çöpe",
    "yok et",
    "oturumu kapat",
    "çıkış yap",
    "imzala",
    "kabul",
    "yetkilendir",
    "izin ver",
    "yeniden başlat",
    "bilgisayarı",
    "delete",
    "remove",
    "send",
    "pay",
    "buy",
    "purchase",
    "order",
    "checkout",
    "publish",
    "post",
    "share",
    "submit",
    "empty",
    "erase",
    "format",
    "reset",
    "subscribe",
    "discard",
    "don't save",
    "uninstall",
    "sign out",
    "log out",
    "sign",
    "accept",
    "authorize",
    "allow",
    "grant",
    "restart",
    "shut down",
    "tweet",
    "reply all",
    "confirm",
    "onayla",
    "overwrite",
    "üzerine yaz",
];
/// Programs where Enter sends or runs what was typed.
const TALK: &[&str] = &[
    "telegram",
    "whatsapp",
    "signal",
    "discord",
    "slack",
    "element",
    "thunderbird",
    "kmail",
    "teams",
    "zapzap",
    "ferdium",
    "neochat",
    "fluffychat",
];
const TERMINAL: &[&str] = &[
    "konsole",
    "yakuake",
    "foot",
    "kitty",
    "alacritty",
    "wezterm",
    "ghostty",
    "ptyxis",
    "xterm",
    "terminal",
    "tilix",
];
/// Never read and never touched.
const SECRET: &[&str] = &[
    "keepass",
    "bitwarden",
    "1password",
    "kwallet",
    "ksecret",
    "seahorse",
    "polkit",
    "enpass",
    "proton-pass",
    "proton pass",
    "protonpass",
    "gcr-prompter",
    "pinentry",
    "ksshaskpass",
];

fn has(list: &[&str], app: &str) -> bool {
    let app = app.to_lowercase();
    list.iter().any(|x| app.contains(x))
}
pub fn secret(app: &str) -> bool {
    has(SECRET, app)
}
pub fn terminal(app: &str) -> bool {
    has(TERMINAL, app)
}

/// Lower case as in Turkish and in English at once: "SİL", "Sil" and "DELETE FILE" all match.
fn fold(s: &str) -> String {
    s.replace('İ', "i")
        .replace(['I', 'ı'], "i")
        .replace(['&', '…'], "")
        .to_lowercase()
}

fn hard(name: &str) -> bool {
    let name = fold(name);
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .collect();
    let joined = words.join(" ");
    HARD.iter().any(|h| {
        let h = fold(h);
        // Short stems only as a word of their own, or "at" would match "atla".
        if h.len() <= 3 {
            words
                .iter()
                .any(|w| *w == h || (h == "sil" && ["siliniz", "silin", "silmek"].contains(w)))
        } else {
            joined.starts_with(&h) || joined.contains(&format!(" {h}"))
        }
    })
}

/// `typed` is what the model has typed since the last Enter.
pub fn judge(act: &Act, screen: &Screen, typed: &str) -> Verdict {
    if secret(&screen.app) {
        return Verdict::Never("Parola ve yetki pencerelerine dokunmam.".into());
    }
    let item = |id: usize| screen.items.get(id.wrapping_sub(1));
    let hidden = screen.items.iter().any(|i| i.focused && i.secret());
    let pressed = screen
        .items
        .iter()
        .find(|i| i.focused && i.presses() && hard(&i.name));
    let focused = screen.items.iter().find(|i| i.focused);
    match act {
        Act::Click { id, .. } => match item(*id) {
            Some(i) if i.presses() && hard(&i.name) => {
                Verdict::Ask(format!("“{}” düğmesine basayım mı?", i.name))
            }
            _ => Verdict::Go,
        },
        // What lies under a point is not known.
        Act::Point { x, y, .. } => screen
            .at(*x, *y)
            .filter(|i| hard(&i.name))
            .map_or(Verdict::Go, |i| {
                Verdict::Ask(format!("“{}” yazan yere basayım mı?", i.name))
            }),
        Act::Type { text, id, .. } => {
            // Some toolkits call more than one control focused: one password field among them is enough.
            if id.and_then(item).map_or(hidden, |i| i.secret()) {
                return Verdict::Never("Parolayı sen yazmalısın.".into());
            }
            if text.contains(['\n', '\r']) {
                return enter(screen, &format!("{typed}{text}"));
            }
            Verdict::Go
        }
        Act::Key { keys } => {
            let k = keys.to_lowercase().replace(' ', "");
            let parts: Vec<&str> = k.split('+').collect();
            match *parts.last().unwrap_or(&"") {
                "delete" | "del"
                    if !focused.is_some_and(|i| i.writes()) || parts.contains(&"shift") =>
                {
                    let names: Vec<_> = screen
                        .items
                        .iter()
                        .filter(|i| {
                            i.marks.contains(&"selected")
                                && !i.name.is_empty()
                                && !i.role.contains("tab")
                        })
                        .map(|i| crate::text::short(&i.name, 40))
                        .collect();
                    Verdict::Ask(match names.len() {
                        0 => "Seçili olanı sileyim mi?".into(),
                        1..=4 => format!("Seçili olanı sileyim mi? {}", names.join(", ")),
                        n => format!("Seçili {n} şeyi sileyim mi? {}…", names[..3].join(", ")),
                    })
                }
                "enter" | "return" | "kp_enter" if parts.len() > 1 => {
                    Verdict::Ask("Bu, yazılanı gönderebilir. Göndereyim mi?".into())
                }
                k if hidden && parts.len() == 1 && k.chars().count() == 1 => {
                    Verdict::Never("Parolayı sen yazmalısın.".into())
                }
                "enter" | "return" | "kp_enter" => match pressed {
                    Some(i) => Verdict::Ask(format!("“{}” düğmesine basayım mı?", i.name)),
                    _ => enter(screen, typed),
                },
                "space" => match pressed {
                    Some(i) => Verdict::Ask(format!("“{}” düğmesine basayım mı?", i.name)),
                    _ => Verdict::Go,
                },
                "f4" if parts.contains(&"alt") => Verdict::Ask("Pencereyi kapatayım mı?".into()),
                "sysrq" | "print" => Verdict::Go,
                _ if parts.contains(&"ctrl") && parts.contains(&"alt") => {
                    Verdict::Never("Bu kısayol sistemi etkiliyor.".into())
                }
                _ => Verdict::Go,
            }
        }
        // A long address can carry what was read on the screen to a stranger.
        Act::Url { url } => {
            let Some(rest) = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
            else {
                return Verdict::Never("Yalnızca web adresi açarım.".into());
            };
            if rest.len() > 120 {
                Verdict::Ask(format!(
                    "Bu uzun adresi açayım mı? {}",
                    crate::text::short(url, 160)
                ))
            } else {
                Verdict::Go
            }
        }
        _ => Verdict::Go,
    }
}

fn enter(screen: &Screen, typed: &str) -> Verdict {
    if terminal(&screen.app)
        || screen
            .items
            .iter()
            .any(|i| i.focused && i.role == "terminal")
    {
        return Verdict::Ask(format!(
            "Bu komutu çalıştırayım mı? {}",
            crate::text::short(typed.trim(), 160)
        ));
    }
    if has(TALK, &screen.app) {
        return Verdict::Ask(format!(
            "Bu iletiyi göndereyim mi? {}",
            crate::text::short(typed.trim(), 160)
        ));
    }
    Verdict::Go
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eyes::Item;

    fn screen(app: &str, items: &[(&str, &str, bool)]) -> Screen {
        Screen {
            app: app.into(),
            items: items
                .iter()
                .map(|(role, name, focused)| Item {
                    role: role.to_string(),
                    name: name.to_string(),
                    focused: *focused,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }
    fn click(name: &str) -> Verdict {
        judge(
            &Act::Click {
                id: 1,
                double: false,
                right: false,
            },
            &screen("x", &[("button", name, false)]),
            "",
        )
    }
    fn key(app: &str, items: &[(&str, &str, bool)], k: &str) -> Verdict {
        judge(&Act::Key { keys: k.into() }, &screen(app, items), "rm -r x")
    }

    #[test]
    fn hard_buttons_wait() {
        for b in [
            "Sil",
            "SİL",
            "Kalıcı Olarak Sil",
            "&Gönder",
            "Send",
            "Send now…",
            "Satın al",
            "PAY NOW",
            "Delete File",
            "Kaydetme",
            "Çöp Kutusunu Boşalt",
            "Ödemeyi tamamla",
            "İzin Ver",
            "At",
        ] {
            assert!(matches!(click(b), Verdict::Ask(_)), "{b}");
        }
        for b in [
            "Kaydet",
            "Aç",
            "Atla",
            "Silgi",
            "Yeni Dosya",
            "İptal",
            "Cancel",
            "Sonraki",
            "Sırala",
            "Sayfa düzeni",
        ] {
            assert_eq!(click(b), Verdict::Go, "{b}");
        }
    }

    #[test]
    fn keys_that_send_or_delete_wait() {
        let entry = [("entry", "", true)];
        assert_eq!(key("kwrite", &entry, "enter"), Verdict::Go);
        assert_eq!(key("kwrite", &entry, "delete"), Verdict::Go);
        for (app, items, k) in [
            ("org.kde.dolphin", &[("list item", "a", true)][..], "Delete"),
            ("firefox", &entry[..], "ctrl+Enter"),
            ("org.kde.konsole", &[][..], "enter"),
            ("x", &[("terminal", "", true)][..], "return"),
            ("org.telegram.desktop", &entry[..], "enter"),
            ("x", &[("button", "Sil", true)][..], "space"),
            ("x", &entry[..], "Alt+F4"),
        ] {
            assert!(matches!(key(app, items, k), Verdict::Ask(_)), "{app} {k}");
        }
        assert!(matches!(
            key("x", &entry, "ctrl+alt+delete"),
            Verdict::Ask(_) | Verdict::Never(_)
        ));
        assert!(matches!(
            judge(
                &Act::Type {
                    text: "ls\n".into(),
                    id: None,
                    replace: false
                },
                &screen("foot", &[]),
                ""
            ),
            Verdict::Ask(_)
        ));
    }

    #[test]
    fn secrets_are_out_of_reach() {
        let t = |id| Act::Type {
            text: "x".into(),
            id,
            replace: false,
        };
        assert!(matches!(
            judge(
                &t(None),
                &screen("x", &[("password text", "Parola", true)]),
                ""
            ),
            Verdict::Never(_)
        ));
        assert!(matches!(
            judge(
                &t(Some(1)),
                &screen("x", &[("password text", "Parola", false)]),
                ""
            ),
            Verdict::Never(_)
        ));
        assert!(matches!(
            key(
                "x",
                &[("button", "a", true), ("password text", "", true)],
                "g"
            ),
            Verdict::Never(_)
        ));
        assert!(matches!(
            judge(&Act::Look {}, &screen("org.keepassxc.KeePassXC", &[]), ""),
            Verdict::Never(_)
        ));
        for u in ["file:///etc/passwd", "javascript:alert(1)"] {
            assert!(matches!(
                judge(&Act::Url { url: u.into() }, &screen("x", &[]), ""),
                Verdict::Never(_)
            ));
        }
        assert!(matches!(
            judge(
                &Act::Url {
                    url: format!("https://a.example/?q={}", "x".repeat(200))
                },
                &screen("x", &[]),
                ""
            ),
            Verdict::Ask(_)
        ));
    }
}
