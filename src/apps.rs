//! Finds an installed program by the name a person would say.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub names: Vec<String>,
    pub file: PathBuf,
}

fn dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        });
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share:/var/lib/flatpak/exports/share".into());
    std::iter::once(home)
        .chain(system.split(':').map(PathBuf::from))
        .map(|d| d.join("applications"))
        .collect()
}

pub fn installed() -> Vec<App> {
    let mut seen: HashMap<String, Option<App>> = HashMap::new();
    for d in dirs() {
        gather(&d, &d, &mut seen);
    }
    let mut all: Vec<App> = seen.into_values().flatten().collect();
    all.sort_by(|a, b| a.file.cmp(&b.file));
    all
}

fn gather(root: &Path, dir: &Path, seen: &mut HashMap<String, Option<App>>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            gather(root, &p, seen);
            continue;
        }
        if p.extension().is_none_or(|x| x != "desktop") {
            continue;
        }
        // The first folder wins, also when it hides an entry.
        let id = p
            .strip_prefix(root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('/', "-");
        seen.entry(id)
            .or_insert_with(|| std::fs::read_to_string(&p).ok().and_then(|t| parse(&t, &p)));
    }
}

fn parse(text: &str, file: &Path) -> Option<App> {
    let main = text.split("\n[").next()?;
    let get = |k: &str| {
        main.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    if get("Type")? != "Application"
        || get("NoDisplay").is_some_and(|v| v == "true")
        || get("Hidden").is_some_and(|v| v == "true")
    {
        return None;
    }
    let mut names: Vec<String> = ["Name[tr]", "Name", "GenericName[tr]", "GenericName"]
        .iter()
        .filter_map(|k| get(k))
        .collect();
    names.push(
        file.file_stem()?
            .to_string_lossy()
            .rsplit('.')
            .next()?
            .to_owned(),
    );
    if let Some(k) = get("Keywords[tr]") {
        names.extend(k.split(';').filter(|s| !s.is_empty()).map(str::to_owned));
    }
    Some(App {
        names,
        file: file.into(),
    })
}

fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| match c {
            'ı' => 'i',
            'ş' => 's',
            'ğ' => 'g',
            'ç' => 'c',
            'ö' => 'o',
            'ü' => 'u',
            c => c,
        })
        .collect()
}

pub fn find<'a>(all: &'a [App], said: &str) -> Option<&'a App> {
    let want = fold(said);
    if want.is_empty() {
        return None;
    }
    let score = |a: &App| {
        a.names
            .iter()
            .enumerate()
            .filter_map(|(n, name)| {
                let name = fold(name);
                // Better matches first, then the name proper before the description.
                let how = if name == want {
                    0
                } else if name.starts_with(&want) {
                    1
                } else if want.len() >= 4 && name.contains(&want) {
                    2
                } else if name.len() >= 4 && want.contains(&name) {
                    3
                } else {
                    return None;
                };
                Some((how, n, name.len()))
            })
            .min()
    };
    all.iter()
        .filter_map(|a| Some((score(a)?, a)))
        .min_by_key(|(s, _)| *s)
        .map(|(_, a)| a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_any_of_its_names() {
        let app = |f: &str, t: &str| {
            parse(
                &format!("[Desktop Entry]\nType=Application\n{t}\n[Desktop Action x]\nName=Other"),
                Path::new(f),
            )
        };
        let all: Vec<App> = [
            app(
                "/a/org.kde.dolphin.desktop",
                "Name=Dolphin\nGenericName[tr]=Dosya Yöneticisi",
            ),
            app(
                "/a/org.mozilla.firefox.desktop",
                "Name=Firefox\nGenericName[tr]=Web Tarayıcısı",
            ),
            app(
                "/a/org.kde.kwrite.desktop",
                "Name=KWrite\nGenericName[tr]=Metin Düzenleyici",
            ),
            app("/a/hid.desktop", "Name=Dolphin Hidden\nNoDisplay=true"),
        ]
        .into_iter()
        .flatten()
        .collect();
        assert_eq!(all.len(), 3);
        for (said, file) in [
            ("dolphin", "dolphin"),
            ("Dosya yöneticisi", "dolphin"),
            ("DOSYA", "dolphin"),
            ("web tarayıcı", "firefox"),
            ("Firefox tarayıcısı", "firefox"),
            ("kwrite", "kwrite"),
        ] {
            assert!(
                find(&all, said)
                    .unwrap()
                    .file
                    .to_string_lossy()
                    .contains(file),
                "{said}"
            );
        }
        assert_eq!((find(&all, "photoshop"), find(&all, "")), (None, None));
    }
}
