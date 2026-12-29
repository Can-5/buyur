//! Talks to Claude through the `claude` program, with the sign-in the person already has. One
//! process stays open for a task: starting it anew costs more time than thinking.
//!
//! Its own tools are switched off, so that everything goes through `act` and `guard`.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

pub const RULES: &str = include_str!("rules.md");

pub struct Brain {
    child: Child,
    input: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    waiting: bool,
}

pub enum Said {
    Text(String),
    End,
}

impl Brain {
    pub fn start(program: &str, model: &str, dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut child = Command::new(program)
            .args([
                "-p",
                "--model",
                model,
                "--effort",
                "low",
                "--tools",
                "",
                "--strict-mcp-config",
                "--setting-sources",
                "",
                "--no-session-persistence",
                "--system-prompt",
                RULES,
            ])
            .args([
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
                "--verbose",
            ])
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| {
                format!("`{program}` başlatılamadı. Claude Code kurulu ve oturumu açık olmalı.")
            })?;
        let (input, out) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        Ok(Self {
            child,
            input,
            lines: BufReader::new(out).lines(),
            waiting: false,
        })
    }

    pub async fn send(&mut self, text: &str, png: Option<&[u8]>) -> Result<()> {
        // What was left of an answer that nobody waited for.
        while self.waiting {
            if let Said::End = self.next().await? {
                break;
            }
        }
        let mut content = vec![];
        if let Some(p) = png {
            content.push(json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(p)}}));
        }
        content.push(json!({"type": "text", "text": text}));
        let mut line = serde_json::to_vec(
            &json!({"type": "user", "message": {"role": "user", "content": content}}),
        )?;
        line.push(b'\n');
        self.input
            .write_all(&line)
            .await
            .context("Claude kapandı")?;
        self.input.flush().await?;
        self.waiting = true;
        Ok(())
    }

    pub async fn next(&mut self) -> Result<Said> {
        loop {
            let line = timeout(Duration::from_secs(60), self.lines.next_line())
                .await
                .context("Claude 60 saniyedir yanıt vermiyor")??;
            let Some(line) = line else {
                self.waiting = false;
                bail!("Claude kapandı. Terminalde `claude` yazıp oturumunun açık olduğuna bak.")
            };
            let Ok(e) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match e["type"].as_str() {
                Some("stream_event") if e["event"]["delta"]["type"] == "text_delta" => {
                    return Ok(Said::Text(
                        e["event"]["delta"]["text"].as_str().unwrap_or("").into(),
                    ));
                }
                Some("result") => {
                    self.waiting = false;
                    if e["is_error"] == true {
                        bail!(
                            "Claude: {}",
                            crate::text::short(
                                e["result"].as_str().unwrap_or("bilinmeyen hata"),
                                200
                            )
                        );
                    }
                    return Ok(Said::End);
                }
                _ => {}
            }
        }
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}
