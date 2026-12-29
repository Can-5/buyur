//! Plays the person in a hidden desktop: `drive text "…" key enter click 600 700 wait 500 shot a.png`.
use buyur::hands::Hands;
use std::time::Duration;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let bus = zbus::Connection::session().await?;
    ashpd::register_host_app("io.github.can5.buyur".parse()?).await?;
    let (hands, _) = Hands::ask(&bus, None).await?;
    let mut a = std::env::args().skip(1);
    while let Some(what) = a.next() {
        let mut next = || a.next().unwrap();
        match what.as_str() {
            "text" => {
                hands.text(&next()).await?;
            }
            "key" => hands.keys(&next()).await?,
            "click" => {
                hands
                    .click(next().parse()?, next().parse()?, false, false)
                    .await?
            }
            "move" => hands.point(next().parse()?, next().parse()?).await?,
            "wait" => tokio::time::sleep(Duration::from_millis(next().parse()?)).await,
            "shot" => {
                let s = ashpd::desktop::screenshot::Screenshot::request()
                    .interactive(false)
                    .modal(false)
                    .send()
                    .await?
                    .response()?;
                let from = s
                    .uri()
                    .to_string()
                    .replace("file://", "")
                    .replace("%20", " ");
                std::fs::copy(&from, next())?;
                std::fs::remove_file(from)?;
            }
            w => anyhow::bail!("{w}"),
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    hands.close().await;
    Ok(())
}
