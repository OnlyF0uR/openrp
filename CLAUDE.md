# CLAUDE.md

OpenRP is a native desktop roleplay app for Anthropic's API or any OpenAI-compatible one. It is a Cargo workspace: `crates/core` (package `openrp-core`) is the API client and data model with no GUI deps; `crates/desktop` is the app (package and binary `openrp`). `README.md` describes every feature, the crate layout and the storage format: read it before changing behaviour, and keep it current when you do.

```sh
cargo run --release -p openrp
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

## Hard requirements

- **Rust-native, custom UI.** `winit` + `wgpu`, and we draw every pixel ourselves. No web views, no Tauri, no UI frameworks (egui, iced, …).
- **Beautiful and elegant, and fast.** It should look good and feel instant. Redraw only when something changes, do minimal work per frame, and keep the single-pipeline, single-draw-call renderer (`gpu.rs` + `shader.wgsl`). New visual effects go into that pipeline as new quad kinds, never as extra passes.
- **Cross-platform:** Windows, macOS and Linux.
- **Dependencies are costly.** Add one only if it is truly required and can't reasonably be written by hand. No `thiserror` (write error types by hand: `Display` + `std::error::Error`), no `anyhow`, no async runtimes, no convenience crates. Disable default features where possible. OS features go through the tools the platform ships with (`platform.rs`). Always use the latest versions of the dependencies we do use.
- **Code quality:** every public item has doc comments, `clippy::pedantic` stays clean, no `unwrap`s on fallible runtime paths, non-trivial logic gets a small unit test. Parsers survive hostile input (bounded recursion, no slicing off char boundaries).
- **Secrets:** never log the API key. Config files are written atomically, `0600` on Unix. A saved key is only sent to the address it was saved for.
- **Safety:** links from replies only open `http(s)` and `mailto`.
- **Testing:** the owner tests the GUI. Don't drive the app with computer use; `cargo build`, `clippy` and `test` are enough. To look at a visual change, render the screens offscreen instead: `OPENRP_SNAPSHOTS=<folder> cargo test -p openrp snapshots -- --ignored` saves each scene in `chat/snapshot.rs` as a PNG per scheme (add a scene there for a new surface). CI (`.github/workflows/ci.yml`) runs fmt, clippy and the tests on all three platforms for pushes to `main`; a push to `main` whose version has no tag yet (or a `v*` tag) publishes a signed release (packaging files in `packaging/`). Bump `[workspace.package] version` to release.

## Design

The goal is an app that looks good, is elegant, and feels instant: modern, quiet and uncluttered, with easy menus. Improve the look where it falls short (depth, motion, colour, type), as long as it stays cheap to draw.

- The shell: the app draws its own title bar (`titlebar.rs`, `theme::TITLE_HEIGHT`): the window is undecorated on Windows and Linux, whose buttons, drag strip and resize edges the app handles (`titlebar::grab` takes presses before the page sees them); macOS keeps its traffic lights over a transparent bar. Below it the sidebar and a docked cast panel sit on the window (`Palette::panel`); the page floats between them on a rounded canvas (`Palette::bg`, `theme::CANVAS_RADIUS`, inset by `theme::GAP`; `chat::canvas` and `chat::frame`, which rounds its corners over whatever was drawn into them). Floating surfaces (menus, dialogs, pickers, Spotlight) use `Palette::surface` with a soft shadow, over `Palette::scrim` when they take the whole screen; the settings are such a modal (`ui::modal`, opened over any page by `Chat::settings_open`), their rows `ui::row`, and so are a story's dialogs (Direction, Memories, the scene, a character: `draw_character_form`, drawn over the whole window after the canvas, blocking all beneath). Lists scroll with `ui::Scroll`, which eases and never overshoots. Edit in place rather than in a dialog where it is one field (the story's title in the header).
- Colours and sizes live in `theme.rs`. Colours come from the active `Palette` (`p.theme`), never hard-coded, so every scheme (Black default, White, Amber) keeps working. Retired scheme keys map to the nearest one (`Scheme::from_key`).
- Home (`chat/home.rs`) is what a new conversation shows: characters to chat with and worlds to play, as picture tiles. A click is the main action everywhere: a character chats (`Chat::chat_with`), a world plays; Edit shows on hover.
- The brand is the RP mark (`logo.rs`, drawn with `Painter::logo`), on its dark tile wherever it stands for the app (`ui::logo`: the title bar, the connect and empty screens). The app icon and `branding/` are drawn from it: `OPENRP_ICON=assets/icon cargo test -p openrp icon -- --ignored`.
- Icons come from the Lucide font (`FontId::ICON`): named in `ui::icon`, drawn with `icon::draw` or `ui::icon_button`. Add a glyph by its codepoint from `lucide-static`'s `font/lucide.css`; the icon test checks every one resolves.
- The story reads like a book: prose in Literata (`theme::PROSE`). Every character has a colour of their own (`theme::character_color`: the `#rrggbb` picked in `color.rs`, its lightness moved only as far as the scheme needs, `theme::legible`; or, when empty, an OKLCH hue from their name), on their name, portrait ring, bubble and initial.
- On dark schemes the world's picture washes softly over the top of the story's canvas, fading into it (`Painter::backdrop` under a `Painter::gradient`); light schemes skip it, as a tint only muddies a light page. Scrolled lists fade out at their edges rather than being cut. What a live reply adds fades in (`Ui::appear`). Text over pictures sits on `Palette::scrim`.
- Text never assumes a font covers it: layouts go through `Fonts::resolve`, which falls back to Twemoji and the system's CJK fonts.
- Glyphs and image thumbnails live in two 2048² atlases (`atlas.rs`, least recently drawn shelf evicted). Portraits are drawn with `library::portrait`, over `Painter::image`, which decodes on a worker on first use.

## Architecture rules

- Screens never touch disk or network: they push `Action`s, the app runs them (on worker threads when slow) and reports back with `WorkerEvent`. Never block the UI thread.
- Every file the app writes goes through the `Writer` thread in `app.rs`, in order. The only exceptions: a picked portrait (or an imported PNG card's image) is copied in by the picker's worker under a fresh name; an export is written by the worker that asked the user where; an imported story's portraits are copied in by the worker that read its file; the startup sweep deletes unreferenced portraits older than a day (and skips itself when any story is unreadable); `log.rs` appends to `desktop.log` on its own thread; the panic hook writes `desktop-crash.log`.
- A failed reply is logged with `chat::request_shape` (item kinds, tools, signed or not), never the story's text.
- **Updates** (`core/src/update.rs`, Settings › About in `update.rs`) run only when the user clicks, never at start or on a timer. A release is believed by `update.manifest`, signed with Ed25519 against `packaging/update-key.pub` (its private half is the Actions secret `UPDATE_SIGNING_KEY`, never committed); only a newer version, only a download of the listed size and SHA-256. The swap is the executable (Windows, Linux) or `OpenRP.app` (macOS), with rollback; the new copy starts with `--after-update`, waits for the lock and sweeps. A release asset's name or layout is a contract with every installed copy: change `ASSETS`/`payload` and `packaging/manifest.sh` together, and never rename one without keeping the old.
- Failures the user should know about never go only to stderr (Windows release builds have no console): `log::error` them and show them (`Chat::notify`, or `WorkerEvent::Problem` from a worker). Startup failures show a native dialog (`platform::alert`).
- Deliberate shortcuts are marked `ponytail:` with their limit and upgrade path; `grep -rn "ponytail:" crates` lists them.

## Data

Everything lives in `~/.openrp/`: `config.toml`, `sessions/<id>.json` + `sessions/.index.json`, `worlds/`, `characters/`, `personas/`, `portraits/`, `desktop.log`, `desktop-crash.log`, `desktop.lock` (one running copy).

- A session's `mode` is `story` (default: a world and a cast; without a world, a plain chat from before worlds) or `chat` (one character, `cast[0]`; the index keeps them as `partner` for the sidebar). `Conversation::roleplay()` means told through characters (bubbles), `is_story()` means the tool protocol.
- Sessions, worlds and characters carry a format `version`: bump it (and upgrade older files in `Session::upgrade`) when the meaning of a field changes. Files from a newer version are never saved over.
- Unknown config lines are kept and written back. Old `token`/`provider` lines (a sign-in that is gone) are dropped.
- Another app also uses `~/.openrp/`: keep file names distinct from its.
- A session stores copies of its cast; the prompt reads the world and its lore from the library at send time, and greetings come from the library character a member was cast from.
- A record's `comment` is private: shown on cards and in pickers, never sent in a prompt or written into an exported card or story file.
- A story file (`.openrp`, `core/src/story.rs`: `write_story`/`read_story`) is a story to back up or move: its `Session`, the `World` it is played in and their portraits in base64. Reading one trusts nothing (ids and images are checked, a newer file refused); the app adds the world only if the library lacks it, and a story already here comes in as an unbilled copy (`Chat::stories_imported`).

## Providers

- Config `base_url` and optional `api_key` (local servers need none). Without one the app shows the connect screen (`login.rs`); Settings › Provider edits it (`provider.rs`). Past providers are kept with their keys in config `providers` (`Config::use_provider`, latest first), listed by address only.
- Default: Chat Completions (`core/src/completions.rs`), models from `GET /models`.
- `api.anthropic.com`: the Messages API (`core/src/messages.rs`): cache breakpoints on the system prompt and on the block before the latest (the story state rides on the latest), `tool_choice` never forced, adaptive thinking only when an effort is picked, and thinking blocks never sent back so edited history stays valid.
- `generativelanguage.googleapis.com` (Gemini, at `…/v1beta/openai`): Chat Completions. Its errors come as an array with the name in `status` (`parse_error_body`). Each tool call keeps what Google attached to it (`ToolCall::extra`, its `extra_content` with the thought signature) and sends it back; a step's first call without one gets the documented skip value (Gemini refuses calls of the current turn without one, 400), later calls of the step none, as Google sends them. Google streams every call of a reply at index 0: a new id is a new call (`Chunks::data`).
- When the model picked last is not offered, the fallback skips models that cannot chat (`Model::chats`: speech, image, embedding…) and prefers stable ones (`Model::trial`).
- `api.cloudflare.com`: AI Gateway. Requests go to `…/ai/v1`, Messages for `anthropic/…` models or a pasted `/messages` URL (`Client::speaks_messages`), else Chat Completions; bearer key and `cf-aig-gateway-id: default`; no model list.
- A `401` (`Error::is_unauthorized`) forgets the key and returns to the connect screen with the address filled in. `WorkerEvent::Models` carries the connection it was asked for, so a stale list is dropped. The provider can't change while a reply streams.
- Temperature: only Chat Completions gets one, from the story's creativity (`stream::temperature`), and not when the model's listed `supported_parameters` leave it out. Never send one on the Messages API: current Claude models answer 400.
- Costs show only when non-zero (few providers list prices in the shape `Model` reads).

## How a chat works

- **Built for small models.** Chats run on weak local models (Gemma-class) as well as Claude, so everything the model must do is kept to the minimum: no tools, plain text replies, a short rule list in second person (`stream::CHAT`), the character's description and example dialogue, the user's persona, then constant lore. Never add a tool, JSON or a required format to a chat; put new behaviour in the app instead.
- The notes sent after the latest message (`stream::chat_state`: lore in play, memories, direction) end with one line saying what to do now (`CHAT_TURN`), last, where small models weigh it most. Without notes, only that line is sent.
- One speaker. Others present (a waiter) are described inside the character's actions, never given lines or bubbles of their own; the rules also ask the actions to describe the place and what is going on, so the chat never shrinks to two people in a void.
- A reply is cleaned at stream end (`tools::chat_text`): a leading `Name:` for the partner is dropped from any line, and it ends where it starts writing the user's lines. Display goes through the same function, so old or streaming text shows the same way.
- No side panel: the character is introduced atop the messages (`partner.rs`), and Memories, Direction and New chat sit in the header. Continue (`Chat::extend`, `stream::Ask::More`) streams more into the last reply; a failure puts it back as it was.
- Greetings are plain assistant messages (a story's are speak calls). Memories come only from the review (no `remember` tool); summaries use `COMPACT_CHAT`.
- A new chat begins at once as the starred persona (or the only one); otherwise it asks who the user is. Opening a character's chat resumes the latest one with them; **New chat** starts another.

## How a story works

- **No narrator.** Every reply must call tools (`tool_choice: required`); text outside tool calls is dropped. `speak` carries a required private `plan` (written first, never shown: what each present character wants and does about it), everything characters say and do as ordered `messages` (character, action, text), a required `scene` (empty unless it changed), optional `leave` and required `introduce` (newcomers with descriptions). Other tools: `create_character`, `update_character` (a rename adds the old name to `aliases`), `remember`. All live in `chat/tools.rs`.
- **The user's character is never the model's.** A `speak` call is cut at its first message for them (`tools::plays_user`: their name, aliases, a partial name, or a stand-in like "You"/"User", `names::STAND_INS`), in what is saved, shown (the live preview too) and read back; cut to nothing, the call is an error and the model carries on. The prompt says so beside the player, in the schema, and in `STORY_TURN`, the last line of the story state.
- **Newcomers.** The user's latest message is read for names of people not in the cast (`names::unknown`: capitalised runs without sentence openers and titles, none that names someone cast); the story state lists them in `# Someone new` (`NEWCOMERS`), just before `STORY_TURN`, as small models (Gemini Flash Lite) otherwise rarely introduce anyone.
- No one is cast without a description: someone who acts uninvited forces one `create_character` repair round (a failed repair is not repaired again). A reply that only called tools continues on its own, at most 3 times. A reply's steps read as one: a step that shows nothing takes no room, and one caption under the last sums them (`messages::reply_ends`). A story reply written as plain text is retried once, then shown as an error.
- Names in calls are matched by `chat/names.rs` (folded case and punctuation, then aliases, then a unique partial name; failing that, again without letters of scripts no name in the story uses, which small Gemini models glue on), and the model is told the name to use. A `speak` scene or message mostly in scripts the story never uses (its user's messages, cast and player) is dropped before it runs (`tools::drop_garbled`, `Scripts`), and the result says so.
- **Prompt layout.** The system prompt (world, player, whole cast with example dialogue, constant lore) stays stable so providers cache it. The story state (scene, who is present, lore whose keys the latest two turns mention, memories, the user's direction: creativity and length as instructions, then their note) is appended to the latest prompt or call result at send time and never saved (`stream::story_state`, `attach_state`, `lore_in_play`), ending with `STORY_TURN`. A reply's calls are sent together, then their results (`input_items`): Gemini refuses a step split by its results. Out of character: text in parentheses in a user's message is an aside (`tools::asides`, sent as `(OOC: …)`), and the composer's OOC button (`Editor::mark`, `tools::with_ooc`) stores an instruction as a trailing `/ooc` line (`tools::split_ooc`), marked for the model; both show grey without their marks (`tools::user_display`, `markdown::ASIDE`).
- **Undo.** Each reply saves its tool calls and results plus a `change` record (cast and scene before/after). Regenerating, swiping or deleting the last turn undoes its changes unless they were changed since (`chat/turns.rs`). Editing a bubble rewrites the `speak` call (`tools::respeak`).
- **Greeting.** A story nobody wrote in opens with the greeting of the first present member whose library character has one (`Chat::greet`); the other greetings are its swipes, sent after a user `(The story begins.)`.
- **Memories.** `remember` appends facts. Every 8 prompts, or on `/memorize`, a background request revises them (`tools::revise`); one that fails or takes over 3 minutes leaves its turns for the next.
- **Compaction.** A summary keeps the latest turns word for word after it; its `kept` counts the messages before it the model still reads (`stream::summary_cut`).
- **Model.** Each story keeps its model and effort (`Session::model`/`effort`, picked in its Direction form; `Chat::story_model`), pinned when it begins from the latest pick (config `model`/`reasoning`), which also serves a story without one or whose model is no longer offered.
- Background work (memory reviews, summaries, character generation) uses the background model setting; summaries fall back to the story model when it has the larger context window.
