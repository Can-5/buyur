# How Buyur works

    bar  --wish-->  agent  --window as text-->  claude
                      |   <--steps, one JSON object each--
                      +-- guard: go, ask the person, or never
                      +-- eyes / hands / kwin: do it, read the window again

Steps run while the answer still streams, so the first one starts about a second after the wish. After a turn the window is read until two readings agree, and the next turn begins. A task ends after 45 turns or when nothing changes any more.

## Choices

| Choice | Instead of | Why |
| --- | --- | --- |
| Accessibility tree | Screenshots | 25 to 30 ms for KWrite, exact names and places, far fewer tokens. Pictures only on request |
| `claude` kept open with its tools off | An API key | Uses the sign-in the person has; no key to store. Its tools would bypass `guard` |
| Not Codex | | It keeps offering its own computer tools even when plugins and shell are switched off |
| Key codes from the current keymap | Keysyms through the portal | KDE garbled capitals and `@ € “` |
| Presses through accessibility first | Always the pointer | Works when something lies over the button |
| Layer shell drawn with tiny-skia | A GTK or web window | Opens at once, takes no focus while working, no toolkit |
| Whisper on the computer | A service | The sound stays here |

## Safety

- `guard` judges every step on a fresh reading of the window when an earlier step of the same turn may have moved the focus.
- A step planned for one program is not carried out when another program has come to the front.
- The pointer moved by the person ends the task; answering the bar does not count.
- What a model could still do wrong: press a harmful button whose name is not in the list, or change a document in a way nobody wanted. Undo is the program's own.
- KWin runs a small script only while a task runs. It reports the front window and the pointer.
