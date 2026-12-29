# Buyur

Say or type what you want done, and Buyur does it in the window in front of you. For KDE Plasma 6 on Wayland. The interface is Turkish.

![Buyur asks before it deletes b.txt in Dolphin](docs/confirm.png)

It is an independent program that does the kind of job OpenAI's Skydive does on macOS and Windows. It shares no code with it and has no connection to OpenAI or Anthropic.

## What it does

- Press the shortcut, write or say a wish: "bu notu özetle", "b.txt dosyasını sil", "hesap makinesinde 123 çarpı 45".
- It reads the controls of the window in front through the accessibility interface, asks Claude for the next steps, and clicks and types them. A ring shows what is being pressed.
- It stops when you press **Dur**, press the shortcut again, or move the mouse.
- It asks before it deletes, sends, buys, publishes, runs a terminal command or closes a window. A list in the program decides this, not the model.
- It never types into password fields and does not read password managers.

## What leaves the computer

The text of the window in front, the titles of the other windows and your wish go to Anthropic through Claude Code; a picture of the window goes too when the text is not enough. Buyur asks once before the first time. Speech is turned into text on your computer and the sound goes nowhere.

## Needs

- KDE Plasma 6 on Wayland. GNOME and X11 do not work.
- [Claude Code](https://code.claude.com), signed in. Each task uses your plan.
- For speech, a model of 190 MB, downloaded once with your yes. A processor with AVX2.

## Install

    sudo dnf install ./buyur-0.1.0-1.x86_64.rpm

Start **Buyur** from the menu. The desktop asks for two permissions: control of keyboard and mouse, and the shortcuts (Meta+Alt+Space opens the bar, Meta+Alt+D listens). `buyur --dinle` listens at once. To have the shortcuts after signing in, add Buyur under System Settings, Autostart.

## Settings

`~/.config/buyur/settings.json`, read at start:

| Key | Meaning |
| --- | --- |
| `model` | Claude model, `claude-sonnet-5-6` by default |
| `language` | Language of speech, `tr` by default |
| `fine_hearing` | `true` uses a larger speech model (574 MB): more accurate, 3 to 4 seconds instead of under one |

## Limits

- Programs that say nothing about their controls (many games, some Electron programs) are handled by picture, which is slower and less sure. Chrome and Electron programs may need `--force-renderer-accessibility`.
- It can misread a wish or a window. The confirmation list knows Turkish and English button names; a button in another language, or one without a name, is pressed without a question.
- The bar itself cannot be read by a screen reader.

## Build

Rust, cmake, a C++ compiler and libxkbcommon headers.

    cargo test
    tools/package.sh

MIT. The Rubik typeface is under the SIL Open Font License.
