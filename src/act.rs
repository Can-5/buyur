//! What the model may do: a short, closed list. There is no way to run a command.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
pub enum Act {
    Click {
        id: usize,
        #[serde(default)]
        double: bool,
        #[serde(default)]
        right: bool,
    },
    /// A point in the last picture, from 0 to 1000 in both directions.
    Point {
        x: f64,
        y: f64,
        #[serde(default)]
        double: bool,
        #[serde(default)]
        right: bool,
    },
    Type {
        text: String,
        id: Option<usize>,
        #[serde(default)]
        replace: bool,
    },
    Key {
        keys: String,
    },
    Scroll {
        down: i32,
        id: Option<usize>,
    },
    Open {
        app: String,
    },
    Url {
        url: String,
    },
    Window {
        title: String,
    },
    Look {},
    Wait {
        ms: u64,
    },
    Note {
        say: String,
    },
    /// Asks the person something and waits for the answer.
    Ask {
        say: String,
    },
    Done {
        say: String,
    },
}

/// Cuts whole JSON objects out of text that arrives in pieces, so that the first step can start
/// while the model is still writing the second.
#[derive(Default)]
pub struct Reader {
    text: String,
    at: usize,
    depth: usize,
    start: usize,
    quoted: bool,
    escaped: bool,
}

impl Reader {
    pub fn push(&mut self, piece: &str) -> Vec<Result<Act, String>> {
        self.text.push_str(piece);
        let mut out = vec![];
        let bytes = self.text.as_bytes();
        while self.at < bytes.len() {
            let b = bytes[self.at];
            if self.quoted {
                match b {
                    _ if self.escaped => self.escaped = false,
                    b'\\' => self.escaped = true,
                    b'"' => self.quoted = false,
                    _ => {}
                }
            } else if b == b'{' {
                if self.depth == 0 {
                    self.start = self.at;
                }
                self.depth += 1;
            } else if self.depth > 0 && b == b'"' {
                self.quoted = true;
            } else if self.depth > 0 && b == b'}' {
                self.depth -= 1;
                if self.depth == 0 {
                    let one = &self.text[self.start..=self.at];
                    out.push(serde_json::from_str(one).map_err(|e| format!("{one}: {e}")));
                }
            }
            self.at += 1;
        }
        out
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_come_out_as_soon_as_they_are_whole() {
        let mut r = Reader::default();
        assert!(r.push("```json\n{\"do\":\"cli").is_empty());
        assert_eq!(
            r.push("ck\",\"id\":3}\n{\"do\":\"type\",\"te"),
            [Ok(Act::Click {
                id: 3,
                double: false,
                right: false
            })]
        );
        assert_eq!(
            r.push("xt\":\"a } \\\" { ğ\"}"),
            [Ok(Act::Type {
                text: "a } \" { ğ".into(),
                id: None,
                replace: false
            })]
        );
        assert_eq!(r.push("\n{\"do\":\"look\"}```"), [Ok(Act::Look {})]);
    }

    #[test]
    fn unknown_steps_are_refused() {
        for bad in [
            r#"{"do":"shell","text":"id"}"#,
            r#"{"do":"click","id":-1}"#,
            r#"{"do":"click","id":1,"force":true}"#,
            r#"{"id":1}"#,
        ] {
            assert!(Reader::default().push(bad)[0].is_err(), "{bad}");
        }
    }
}
