use std::sync::Arc;

use anyhow::Result;
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use buyur::{
    agent::{Agent, Show, Wish},
    bar::{self, Call},
};
use futures_util::StreamExt;
use smithay_client_toolkit::reexports::calloop::channel;
use tokio::sync::{Notify, mpsc};

const ID: &str = "io.github.can5.buyur";
const PATH: &str = "/io/github/can5/buyur";

/// What a second start asks of the first one.
struct Door(channel::Sender<Call>);
#[zbus::interface(name = "io.github.can5.buyur")]
impl Door {
    fn open(&self) {
        let _ = self.0.send(Call::Open);
    }
    fn listen(&self) {
        let _ = self.0.send(Call::Listen);
    }
}

fn main() -> Result<()> {
    let mut method = "Open";
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--dinle" | "--listen" => method = "Listen",
            "--version" => {
                println!("buyur {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            _ => {
                println!(
                    "Kullanım: buyur [--dinle]\n\nÇalışıyorsa çubuğu açar, iş yapıyorsa durdurur. --dinle hemen dinlemeye başlar."
                );
                return Ok(());
            }
        }
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()?;
    let (calls, inbox) = channel::channel();
    let door = Door(calls.clone());
    let bus = runtime.block_on(async {
        let bus = zbus::connection::Builder::session()
            .serve_at(PATH, door)
            .build()
            .await?;
        let first = bus
            .request_name_with_flags(ID, zbus::fdo::RequestNameFlags::DO_NOT_QUEUE)
            .await
            .is_ok();
        if !first {
            bus.call_method(Some(ID), PATH, Some(ID), method, &())
                .await?;
        }
        anyhow::Ok(first.then_some(bus))
    })?;
    let Some(bus) = bus else { return Ok(()) };

    let (wish, wishes) = mpsc::unbounded_channel::<Wish>();
    let stop = Arc::new(Notify::new());
    let _ = calls.send(if method == "Listen" {
        Call::Listen
    } else {
        Call::Open
    });
    let (to, halt) = (calls.clone(), stop.clone());
    let work = runtime.spawn(async move {
        let _ = ashpd::register_host_app(ID.parse().unwrap()).await;
        let (a, b) = (to.clone(), to.clone());
        tokio::spawn(theme(bus.clone(), a));
        tokio::spawn(async move {
            if let Err(e) = shortcut(b).await {
                eprintln!("buyur: no shortcut: {e:#}");
            }
        });
        let tell = to.clone();
        match Agent::new(
            bus,
            Box::new(move |s| {
                let _ = tell.send(Call::Show(s));
            }),
            wishes,
            halt,
        )
        .await
        {
            Ok(a) => a.run().await,
            Err(e) => {
                let _ = to.send(Call::Show(Show::Trouble(format!("{e:#}"))));
            }
        }
    });
    runtime.spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut a), Ok(mut b)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) else {
            return;
        };
        tokio::select! { _ = a.recv() => {}, _ = b.recv() => {} }
        let _ = calls.send(Call::Quit);
    });
    // Ends the wishes too, so that the desktop is put back as it was.
    let result = bar::run(inbox, wish, stop.clone());
    stop.notify_one();
    let _ = runtime
        .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(2), work).await });
    result
}

async fn theme(bus: zbus::Connection, to: channel::Sender<Call>) {
    let dark = |v: u32| Call::Dark(v == 1);
    if let Ok(r) = bus
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Settings"),
            "ReadOne",
            &("org.freedesktop.appearance", "color-scheme"),
        )
        .await
        && let Ok(v) = r.body().deserialize::<zbus::OwnedVariant>()
        && let Ok(v) = u32::try_from(v)
    {
        let _ = to.send(dark(v));
    }
    let Ok(p) = zbus::Proxy::new(
        &bus,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )
    .await
    else {
        return;
    };
    let Ok(mut changes) = p.receive_signal("SettingChanged").await else {
        return;
    };
    while let Some(m) = changes.next().await {
        if let Ok((space, key, v)) = m
            .body()
            .deserialize::<(String, String, zbus::OwnedVariant)>()
            && space == "org.freedesktop.appearance"
            && key == "color-scheme"
            && let Ok(v) = u32::try_from(v)
        {
            let _ = to.send(dark(v));
        }
    }
}

async fn shortcut(to: channel::Sender<Call>) -> Result<()> {
    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session(Default::default()).await?;
    let mut pressed = portal.receive_activated().await?;
    let wanted = [
        NewShortcut::new("open", "Çubuğu aç, çalışırken durdur")
            .preferred_trigger("LOGO+ALT+space"),
        NewShortcut::new("listen", "Dinlemeye başla, çalışırken durdur")
            .preferred_trigger("LOGO+ALT+d"),
    ];
    portal
        .bind_shortcuts(&session, &wanted, None, Default::default())
        .await?
        .response()?;
    while let Some(p) = pressed.next().await {
        let _ = to.send(if p.shortcut_id() == "listen" {
            Call::Listen
        } else {
            Call::Open
        });
    }
    Ok(())
}
