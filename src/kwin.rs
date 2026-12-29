//! Asks KWin which window is in front, and hears when the person moves the pointer. A small script
//! runs inside KWin only while a task runs.

use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use tokio::sync::watch;
use zbus::{Connection, OwnedObjectPath};

use crate::eyes::Front;

const PATH: &str = "/io/github/can5/buyur/kwin";
const NAME: &str = "buyur";
const SCRIPT: &str = r#"
const send = (m, t) => callDBus("@TO@", "@PATH@", "io.github.can5.buyur.KWin", m, t);
// Bars, notifications and this program's own surfaces lie on layers from 6 up; they are no windows.
const usual = (w) => w && w.pid !== @PID@ && !(w.layer >= 6) && (w.normalWindow || w.dialog || w.utility) && !w.deleted;
let last = null;
function front() {
  const w = workspace.activeWindow;
  if (usual(w)) last = w; else if (w) return;
  const l = usual(w) ? w : null, g = l ? l.clientGeometry : null;
  send("Window", JSON.stringify({
    title: l ? l.caption : "", app: l ? String(l.resourceClass) : "", pid: l ? l.pid : 0,
    x: g ? g.x : 0, y: g ? g.y : 0, w: g ? g.width : 0, h: g ? g.height : 0,
    others: workspace.windowList().filter((o) => usual(o) && o !== l && !o.skipTaskbar).map((o) => o.caption).slice(0, 12),
  }));
}
workspace.windowActivated.connect((w) => { front(); if (usual(w) && !w.buyur) { w.buyur = true; w.captionChanged.connect(front); w.clientGeometryChanged.connect(front); } });
workspace.windowAdded.connect(front); workspace.windowRemoved.connect(front);
workspace.cursorPosChanged.connect(() => send("Pointer", Math.round(workspace.cursorPos.x) + "," + Math.round(workspace.cursorPos.y)));
// The bar has the keyboard when the person has just typed a wish: the window below gets it back.
if (!usual(workspace.activeWindow)) { const under = workspace.stackingOrder.filter((w) => usual(w) && !w.minimized && !w.skipTaskbar).pop(); if (under) workspace.activeWindow = under; }
front();
"#;
const RAISE: &str = r#"
const want = "@WANT@".toLowerCase();
const all = workspace.windowList().filter((w) => w.normalWindow || w.dialog);
const hit = all.find((w) => w.caption.toLowerCase() === want) || all.find((w) => w.caption.toLowerCase().includes(want)) || all.find((w) => String(w.resourceClass).toLowerCase().includes(want));
if (hit) { hit.minimized = false; workspace.activeWindow = hit; }
"#;

struct Ear {
    front: watch::Sender<Front>,
    pointer: watch::Sender<(i32, i32)>,
}

#[zbus::interface(name = "io.github.can5.buyur.KWin")]
impl Ear {
    fn window(&self, json: &str) {
        if let Ok(f) = serde_json::from_str(json) {
            self.front.send_replace(f);
        }
    }
    fn pointer(&self, at: &str) {
        if let Some((x, y)) = at.split_once(',')
            && let (Ok(x), Ok(y)) = (x.parse(), y.parse())
        {
            self.pointer.send_replace((x, y));
        }
    }
}

#[derive(Clone)]
pub struct KWin {
    bus: Connection,
    pub front: watch::Receiver<Front>,
    pub pointer: watch::Receiver<(i32, i32)>,
    file: Arc<Mutex<Option<std::path::PathBuf>>>,
}

impl KWin {
    pub async fn open(bus: &Connection) -> Result<Self> {
        let (front, f) = watch::channel(Front::default());
        let (pointer, p) = watch::channel((0, 0));
        bus.object_server().at(PATH, Ear { front, pointer }).await?;
        Ok(Self {
            bus: bus.clone(),
            front: f,
            pointer: p,
            file: Default::default(),
        })
    }

    async fn load(&self, name: &str, text: &str) -> Result<()> {
        use std::io::Write;
        let _ = self.unload(name).await;
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let path = dir.join(format!("{name}-{}.js", std::process::id()));
        std::fs::File::create(&path)?.write_all(text.as_bytes())?;
        let id: i32 = self
            .bus
            .call_method(
                Some("org.kde.KWin"),
                "/Scripting",
                Some("org.kde.kwin.Scripting"),
                "loadScript",
                &(path.to_string_lossy(), name),
            )
            .await?
            .body()
            .deserialize()?;
        ensure!(id >= 0, "KWin did not take the script");
        let at = OwnedObjectPath::try_from(format!("/Scripting/Script{id}"))?;
        self.bus
            .call_method(
                Some("org.kde.KWin"),
                &at,
                Some("org.kde.kwin.Script"),
                "run",
                &(),
            )
            .await?;
        if let Some(old) = self.file.lock().unwrap().replace(path) {
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    }
    async fn unload(&self, name: &str) -> Result<()> {
        self.bus
            .call_method(
                Some("org.kde.KWin"),
                "/Scripting",
                Some("org.kde.kwin.Scripting"),
                "unloadScript",
                &name,
            )
            .await?;
        Ok(())
    }

    pub async fn watch(&mut self) -> Result<()> {
        self.front.mark_unchanged();
        let me = self
            .bus
            .unique_name()
            .map(|n| n.to_string())
            .unwrap_or_default();
        self.load(
            NAME,
            &SCRIPT
                .replace("@TO@", &me)
                .replace("@PATH@", PATH)
                .replace("@PID@", &std::process::id().to_string()),
        )
        .await?;
        let _ =
            tokio::time::timeout(std::time::Duration::from_millis(800), self.front.changed()).await;
        Ok(())
    }
    pub async fn rest(&self) {
        let _ = self.unload(NAME).await;
        if let Some(f) = self.file.lock().unwrap().take() {
            let _ = std::fs::remove_file(f);
        }
    }

    pub async fn raise(&self, title: &str) -> Result<()> {
        // The title comes from the model: only as a JSON string does it go into a script.
        let quoted = serde_json::to_string(title)?;
        self.load("buyur-raise", &RAISE.replace("\"@WANT@\"", &quoted))
            .await?;
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        self.unload("buyur-raise").await
    }
}
