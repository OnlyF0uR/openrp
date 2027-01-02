# OpenRP

A native, GPU-rendered roleplay AI engine for Anthropic's API or any OpenAI-compatible one
(OpenRouter, Inworld, OpenAI, Ollama, ...). It runs on Windows, macOS and Linux, and it is pure Rust: no web view and no UI framework.

```sh
cargo run --release -p openrp     # binary name: openrp
cargo test --workspace
cargo clippy --workspace --all-targets
```

## What it does

- **Two ways to play**, both from **Home** (the **+** over the sidebar's list, or Ctrl/Cmd+N): a
  **chat** with one character, or a **story** in a world with a whole cast. Home shows your
  characters as portraits (starred ones, then those you chatted with lately) and your worlds as
  pictures; a click starts. Above them is the way back into whatever you played last: its picture,
  who is there and its last words, a click from where you left it.
- **Someone to start with**: until your library holds someone of your own, Home offers people to
  chat with (a lighthouse keeper, a vampire archivist, a smuggler, a detective, a hedge witch…) and
  worlds to play with their cast, written for the app. A click adds them to the library, portrait
  and all, where they are yours to edit, export or delete, and begins.
- **Chats with a character**: one-on-one, like Character.AI. Clicking a character (on Home, on the
  Characters page, or **Chat** in their form, or "Chat with …" in Spotlight) opens your latest chat
  with them, or starts one. It begins at once as your starred persona (or your only one), with their
  greeting and its alternates to swipe; without one it first asks who you are. They answer in plain
  text, streamed as they write it, in first person with their actions in *asterisks*: no tools and
  a short, plain prompt, so small local models (Gemma and the like) keep up. Only they speak, but
  the world around you is alive: their actions describe the place, its atmosphere and what is going
  on, and anyone else there (a waiter, a passer-by) is described in them too. What small models add
  around a reply (their own name in front, a line written for you) is cut away. Everything else
  works as in a story: bubbles in their colour, Edit, Regenerate, swipes, Write for me, OOC,
  memories (kept by the review every 8 messages, or `/memorize`), Direction, lore from their card,
  summaries, export. A chat opens with who it is with, atop its messages: their portrait, name and
  who they are, with **Edit** (this chat's copy of them). The header holds
  **Memories**, **Direction** (who you are in the chat first, then the model, creativity, length and
  note) and **New chat**, which starts another with them (in the same
  direction, model and thinking) and keeps this one.
  **Continue** (the arrow under their last reply, or `/continue`) has them carry on their last reply.
  The sidebar lists a chat under their face and name, with its latest words.
- **Any model** your provider offers, with per-reply token captions (and prices and
  costs, for a provider that lists them). A story's reply that took several requests (tool
  rounds) reads as one reply: one caption, its tokens and cost summed, under its last step; a
  step that only called tools shows nothing. Each story keeps its own model and reasoning effort,
  picked in its **Direction**. While a thinking model works, the reply
  shows "Thinking for 4s"; afterwards "Thought for 12s" expands to its reasoning (including
  what models like Gemma write inside `<thought>` or `<think>` tags). Settings
  choose whether reasoning is hidden, collapsed or expanded.
- **Markdown replies**: headings, lists and task lists, quotes, tables, links, inline code, and
  code blocks with syntax highlighting and a copy button. Code never wraps: wide blocks
  scroll sideways (trackpad, Shift+wheel, or the scrollbar). Text can be selected across
  messages (drag, double-click for a word, triple-click for a paragraph) and copied.
- **Worlds and characters**: the sidebar's Worlds and Characters pages show everything saved
  as a grid of picture cards (portraits stand tall, worlds lie wide), each with its name and
  comment over its foot and its first tag, starred ones first, then newest. A world is a setting to play in (Panem, a galaxy far away);
  a character is someone the AI plays, kept in one library to cast in any story. Each has a
  name, tags, a description and an optional portrait (PNG, JPEG or WebP), created and edited in a
  form (Ctrl/Cmd+S saves, Esc goes back), and a **comment** only you see (which version of a
  card it is, say): shown on its card and in pickers, never sent to the AI nor exported.
  Typing on a page filters it (names, tags, comments and descriptions; Esc clears it), the chips under the filter narrow it to tags or to the
  **★ Favorites**, and the star on a card sets one. A form with unsaved changes is kept as a
  draft when you look elsewhere, and reopens with its page; going back or Esc discards it only
  on a second press. Its **⋯** duplicates, exports (characters) or deletes. Clicking a world plays
  it and clicking a character chats with them; **Edit** shows on hover. A character's form
  has **Generate**: the AI writes a name and a short description from whatever name or idea you
  typed (or anyone, if blank), for you to review and save; **Chat**; and **Play**, which asks
  which world to meet them in. Pictures are yours to give: whatever has none is
  a plain card with its initial.
- **More than a description, out of sight until wanted**: under the description, sections open
  on click. A character's **Greetings**: their first message, which opens a story they are in
  before anyone writes, and alternates to swipe to with **‹ ›** (`{{user}}` and `{{char}}`
  stand for your character and theirs). Their **Example dialogue**: sample lines in their
  voice, which the AI learns from but never treats as events. And the **Lore** of worlds and
  characters: entries with keys (Lantern, the inn) that the AI reads only while the latest two
  turns mention one (as a whole word, plurals included), so a big setting costs context only
  where it matters, or always, when marked **Always**. A SillyTavern lorebook (world info) or a
  card's book can be imported into it.
- **Personas**: the Personas page keeps who you play (name, description, portrait, tags), like
  the other two pages. When a story asks who you are, your personas are cards to pick with a
  click, each showing its comment (or the start of its description), so several of the same
  name are told apart; the starred one is already filled in, and **All N personas…** opens the
  rest in a picker. What you type there can be kept with **Save as persona** (or **Update
  persona**, for one of that name). Your portrait shows under **You** in the cast panel.
- **Character cards**: **Import** on the Characters page reads the cards SillyTavern, Character
  Hub and most roleplay apps share (PNG with the card inside, or JSON; V1, V2 and V3), several
  at once. The image becomes the portrait; personality and scenario join the description; the
  first message and alternate greetings, example dialogue, tags and the embedded lorebook carry
  over. One card opens to review; several are listed first. **Export card** (in a character's ⋯)
  writes one back: a PNG made from the portrait, holding both the V2 and V3 card, or JSON when
  there is no portrait.
- **Stories**: Clicking a world (**Edit** opens its form) starts a session in it, which
  first asks who you play: your character's name, description and portrait, or one of your
  personas (**You** in the cast panel edits them later). **Begin** saves the story and lists it
  in the sidebar. The **cast panel** beside the story (over it, in a narrow window; the panel
  icon at the header's right shows and hides it) holds what the
  story is made of: the world's picture, the current scene (click it to change it yourself),
  **Memories** and **Direction**, who you play, and the cast, in the scene and
  elsewhere, each with a portrait and the first line of their description. Click a member to
  move them into the scene or out of it; their ⋯ menu edits, stores or deletes them. **+ Add characters** opens a picker of your library (the story keeps its own
  copy, so editing or deleting them in the library changes no story): every click adds one and
  it stays open for more, and its foot creates someone or has the AI generate one for you to
  review. Deleting a world deletes its stories: its Delete asks again and says how many.
- **No narrator**: the story is told only through its characters. Every reply must call a tool
  (the request sets `tool_choice: required`), and text written outside tool calls is dropped:
  there is no narration. `speak` holds the whole turn in one call, as messages in order: what
  a character does (action) and says (text, with short actions in *asterisks*), so several
  characters can answer and react to each other. Each message is a bubble with the
  character's portrait and name, their actions muted and their words in full colour, in a
  serif made for reading (Literata); someone who speaks again after another gets a new bubble,
  so the exchange keeps its order. Every character has a colour of their own: their name,
  portrait ring and bubble wear it, so a busy scene reads at a glance. It is picked from their
  name until you choose one: **Colour** beside the name in a character's or persona's form (and
  in a cast member's or your character's dialog) opens a picker with presets, a shade square,
  a hue strip and a hex field; **Auto** goes back to the name's. A colour too dark or too light
  to read on the scheme is shown lighter or deeper. Characters cast into a story, stored back
  into the library or played as a persona keep their colour. Your messages show as your
  character's bubble too, on the right. Bubbles fade in as they are written, and the
  portrait of whoever is speaking glows; a scene change shows as a centred scene card, and an
  arrival or departure as a small note between them. Newcomers come in only when your message
  refers to someone not cast yet, or when nobody is in the scene (then the one character the
  moment needs); they are introduced in the same `speak` call, each with a description. Names
  in your message of people not in the cast are pointed out to the model, last in the story
  state, so small models (Gemini Flash Lite) bring them in too. Every
  character is one person with a personal name ("Bram Holloway", never "Bartender" or "Guard
  2"): "the captain" or "your sister" means the cast member who fits, and a group or institution
  ("the guards", "the government") speaks through one person who stands for it. No
  one is cast without a description: if a model lets someone act without introducing them,
  the app makes it describe them next (`tool_choice` forced to `create_character`, once a
  reply). `create_character` also adds someone who matters but is not acting yet. When the
  place or ambiance changes (you walk into a house, night falls), `speak` sets the new scene,
  and members who stay behind or walk off go in its `leave`. One who dies, or leaves the story
  for good, goes in its `gone` and is taken out of the cast, so they stop filling the prompt
  (the memories and summaries keep what happened; their earlier bubbles keep their portrait and
  colour, and undoing the turn brings them back).
- **Your character is yours**: the model plays everyone else and never writes for you. The rule
  stands in the prompt beside your character, in the tool's schema, and as the last line of
  every story state, where models weigh it most. A `speak` call that writes for your character
  anyway (by name, a former name, part of it, or "You"/"User") is cut where it starts: what
  follows answers something you never said or did. The cut is what is saved, shown (even while
  it streams) and read back, so the model never sees itself having done it. A call cut to
  nothing shows nothing, and the model is asked again.
- **Minds of their own**: with what they say, characters may note what they feel and want just
  now and do not say. It comes back to the model every turn, so a grudge or a crush outlives the
  scene it began in. The cast panel shows it in italics by the name of everyone in the scene, one
  line each however many they are; hover to read it whole. A reply undone takes its changes of
  mind with it. Settings › Appearance › **Inner life** keeps them **Secret**, if you would
  rather find out, or turns them **Off**: the model is then neither asked for thoughts nor sent
  any, which leaves a small one less to juggle.
- **Steer**: in the composer's toolbar, ways to move a story on without writing for your
  character: **Carry on without me** (`/go`), **Let time pass** (`/skip`), **Something
  unexpected** (`/twist`), **Someone arrives** (`/arrive`, in a story). Each is sent as an
  instruction out of character. **Give me ideas** (`/ideas`) has the AI suggest three things you
  could do next, over the composer; one clicked is typed there, to change and send. **Roll dice**
  (`/roll 2d6+3 to climb the wall`): the app rolls, not the model, and decides what it means:
  critical failure, failure, partial success, success or critical success (on a d20: 1, 2–7, 8–12,
  13–19, 20; a bonus counts). The roll and that verdict show in your message, and the story follows them.
- **Branch**: from any of your turns, a copy of the story up to there, its cast, scene and
  memories as they stood, to see where else it could go.
- **Names that hold**: models are loose with names, so a name finds its character ignoring
  case and punctuation, by a name they had before, or by part of their name when only one
  character fits ("Rex" for "Captain Rex"); the model is then told the name to use. Letters of
  a script nobody's name is written in, glued onto a name (small Gemini models write
  "Lyra파트" for Lyra), are dropped when nothing else matches. A scene, words or action with a
  quarter or more of its letters in a script the story never uses (a small model that lost its
  way into a paragraph of Arabic in an English story) is dropped before it is saved, and the model told to keep to the
  story's language; a foreign word or name in a sentence stays. Renaming a
  character (yours, or a cast member, in its dialog) keeps the old name as an alias, so earlier
  turns still mean them and nobody is cast twice. The model renames or redescribes a member
  itself with `update_character` (they reveal their real name, their role changes), shown as a
  note in the reply and undone with it.
- **Prompt caching**: the system prompt holds what rarely changes (the rules, the world, your
  character and the whole cast, described, with their example dialogue, and the lore marked
  Always), so providers cache it with the history after it. It is taken once and kept until the
  next summary: someone who joins or is redescribed in between is described in the story state
  instead, and someone gone for good is named there, so a cast change never throws the cache
  away. What changes every turn (the
  scene, who is in it and who is elsewhere, the lore the latest turns mention, the memories and
  your direction, then one line on what to do now) is sent after your latest message as the
  story state, and never saved. A reply's calls go back together, then their results, as the
  model made them (Gemini refuses a step split by its results).
- **What the AI reads**: click the token count in the header to see what the next request is made
  of (rules, world and cast, conversation, memories, scene and direction) against the size at
  which the story is summarised, and how much of the last one the provider served from its cache.
- **Nothing is lost to a summary**: once turns are summarised, those that fit the moment (by the
  words they share with it, rare ones counting most) are quoted back to the model from the full
  history, so a stranger from chapter one is recognised in chapter nine. With many memories, only
  those that fit are sent. All of it is worked out in the app: no extra request, no embeddings.
- **No worn-out phrases**: words a character keeps coming back to ("a breath she didn't know she
  was holding") are counted over the latest replies, and the model is told which to let rest.
- **Arrow keys**: with nothing typed, ← and → swipe the last reply (or the greeting, before you
  write); → past the last one asks for a new one.
- **Edit, Regenerate, swipes, Delete**: hovering a turn (your message and everything that
  answered it) shows them left of Copy. **Edit** makes all of its replies editable at once, a
  box per character bubble under their portrait and name; saving rewrites their speech in the
  reply's `speak` call, so it stays bubbles and the model sees your edit (an emptied box drops
  that character from the reply). Replies edited by earlier versions, saved as text, are read
  back into bubbles. **Regenerate** sends the last prompt again and keeps the reply it had:
  **‹ 2/3 ›** on the last turn switches between every reply its prompt got. **Delete** removes
  the prompt and its replies. Each reply records what it changed in the
  story (who joined, moved or was renamed, the scene, memories), so regenerating, swiping or
  deleting the last turn rewinds that too (and swiping to a reply makes its changes again),
  except what you changed yourself since. Deleting an earlier turn only removes its messages.
  What swiped-away and removed replies cost stays counted.
- **Reliable replies**: dropped connections, rate limits and server errors are retried
  automatically (as long as the server's `Retry-After` asks, if it does); TLS and certificate
  failures are shown at once. When a conversation outgrows the model's context, the model
  summarises it (at three quarters of its window, and at 64k tokens at most unless
  Settings › Models › **Memory span** says otherwise, as a long history costs every reply and dilutes the model's attention), for a story as a story-so-far (events, where each character stands, how they
  speak, open threads), and carries on from the summary with the latest turns still word for
  word, so the characters keep their voices (the full history stays visible). A model that
  answers in plain text instead of through the characters is asked once more, then told to
  you plainly; some models (and some with reasoning on) don't follow the story's tools. A reply
  that stops early (an error, Esc or closing the app) shows a **Continue** button. Replies keep
  streaming in chats you switch away from.
- **Searchable pickers**: the lists that can grow long have a search at the top: type to
  narrow them by name, then comment, tags and description; the arrows and Enter pick. Choosing
  people and worlds (characters to add to a story, the world a character's Play starts in, your
  personas) opens a picker over the window: each row a portrait, a name, the comment (or tags)
  that tells look-alikes apart and the start of the description. Models stay a drop-down.
- **Spotlight** (Ctrl/Cmd+K): one search over commands, stories, worlds, characters, personas, models,
  themes and the full text of every saved message. A story also matches the name of its world,
  so typing a world lists the stories played in it; a world opens its page or starts a story
  (**Play**), and a character or persona opens its form. Library records match by their comment
  too (shown beside their name), and by description.
- **Memories**: the AI keeps what the story must not forget (promises, secrets, injuries,
  changed relationships) with a `remember` tool, shown as a small note in the reply. They are
  sent with every request, so they survive summarising; **Memories** in the cast panel lists
  them in a dialog where each can be edited or removed (×), and new ones added (Enter or
  **+ Add memory**). With four or more it opens on a search: as you type, only the memories that
  mention the words are listed, the matches highlighted and counted ("2 of 14"); Enter or ↓ jumps
  into the first, so a faulty one is found and removed in a few keys (Ctrl/Cmd+F returns to the
  search, Esc clears it). Regenerating or deleting the reply that remembered something forgets it
  again. Every 8 prompts a separate request reads the turns since the last time and revises the
  memories: it drops those the turns made outdated, merges related ones and adds what the story
  must not forget (Memories shows "…" while it works; it is billed with the next reply). One that fails or takes over three minutes leaves its turns for the next review.
  `/memorize` runs it at once.
- **Direction and OOC**: **Direction** in the cast panel (or `/note`) sets how the story is told:
  its **Model** and **Thinking** (reasoning effort; an effort the model does not take is its
  default), kept by the story: it takes the latest pick at its first prompt (a story from before
  stories kept a model, at its next), and uses the latest pick while the provider no longer offers
  its own. Then
  **Creativity** (Grounded, Balanced, Vivid, Wild), **Pace** (Slow burn, Natural, Eventful) and
  **Length** (Short, Medium, Long), each sent
  as an instruction, and a note with your guidance for the whole story (tone, pacing, limits), all
  sent last in every request. Creativity also sets the sampling temperature on providers that take
  one (Grounded 0.6, Vivid 1.1, Wild 1.25; Balanced leaves the model's own); Claude's current
  models refuse a temperature, so there it works through the instruction alone, and so it does for
  a model whose listed parameters leave temperature out. Above 1.0, a `min_p` of 0.05 goes with it
  where the model lists it (or the server is on this computer), which cuts the nonsense high
  temperatures bring. To speak out of character, press **OOC** in the
  composer's toolbar (out of character): everything you type or dictate after the caret from then on
  is your instruction, shown grey; pressed when nothing follows it (before you start, or
  after you finish), the whole message is. Text in parentheses is out of character too, anywhere
  in a message, as often as you like: type them, or select some text and press OOC, which puts it
  in parentheses. (Emoticons and `f(x)` are left alone; `\(` keeps a parenthesis as text.) The
  model is told these are your instructions, not your character speaking. In the story they show
  grey where they stand, without the parentheses or a label, and they show grey as you type. OOC stays on after you send (the next message is all out
  of character, so dictating and pressing send is enough) until you press it again. Your own `*actions*` are muted too, like the characters'.
- **Write for me**: in the composer's toolbar (or `/impersonate`), the AI writes your
  character's next message, streaming it into the composer to edit and send, or not. What you
  typed first is its starting point. Clicking again or Esc stops it. It reads the story as a
  reply would (so the provider's cache serves it) and is billed with the next reply.
- **Duplicate, export and delete**: a session's ⋯ in the sidebar deletes it,
  or (like `/duplicate` and `/frame`) copies it exactly, with every message, memory and the
  scene (replies are not billed twice), or as a **frame**: the world, your character, the cast
  and the direction, ready for a new story with nothing of the old one in it: the cast is as it was
  before the story changed it, so someone who died is back, a description or name the AI rewrote is
  as you had it (what you changed yourself stays), and those it brought in are as they first were
  (for a chat, **Start over**: the same setup, opened
  by their greeting again). **Export as text** saves a readable transcript.
  A notice then offers the folder it went to.
- **Pinned stories**: **Pin** in a session's ⋯ keeps it at the top of the sidebar, under
  **Pinned**, with the rest under **Recent** below (the heading follows as you scroll). Pinning
  doesn't count as activity, so a story keeps its place among the others when unpinned.
- **Clearing out**: Settings › Stories deletes every unpinned chat and story at once, keeping
  the pinned, or deletes everything. Each asks once more, as nothing brings them back; worlds,
  characters and personas stay either way.
- **Story files**: **Export story** in a session's ⋯ saves all of a story as one `.openrp` file,
  to back up or take to another computer: every message with its swipes, tool calls and costs,
  the scene, memories, direction, model, your character and the cast, the world it is played in
  with its lore, and their portraits. **Import stories** (the tray icon over the stories) reads
  one or several back in and opens the last. A world your library lacks comes with its story;
  one it has is left as it is, since you may have edited it since. A story you already have comes
  in as a copy (its replies are not billed twice), and a portrait you already have is not copied
  again. A world's private comment and star are not written into the file. A file from a newer
  version of the app is refused rather than half read.
- **Slash commands** in the composer, completed as you type (Tab completes, Enter runs, Esc
  dismisses): `/go`, `/skip`, `/twist`, `/arrive`, `/ideas`, `/roll`, `/continue` (in a chat), `/impersonate`, `/note`, `/memory`, `/memorize`,
  `/duplicate`, `/frame`, and `/clear`, which deletes the open story and starts it over in the
  same world, cast and note, as a frame does.
- **Emoji and CJK**: colour emoji (Twemoji), and Chinese, Japanese and Korean text through the
  operating system's fonts, with input-method (IME) support for typing them.
- **Looks**: the app draws its own title bar in the scheme's colours (drag it to move the
  window, double-click it to maximize; on Windows and Linux with its own minimize, maximize and
  close buttons, and the window's edges resize it; macOS keeps its traffic lights). Below it the
  sidebar and the cast panel sit on the window, and the page floats between them on a rounded
  canvas. Where you gave a world a picture, it fades into the top of the page behind its stories,
  only as strongly as leaves the text over it readable in every scheme; without one the page is plain,
  and **Backdrop** in the settings turns it off. The
  sidebar lists the library (Worlds, Characters, Personas) and under it every chat (their face)
  and story (its world's picture), the pinned first; import, search and Home are icons over them, the
  settings an icon at its foot. Five schemes:
  **Black** (the default), **Midnight** (deep blue), **Velvet** (plum), **White**, and **Amber**, a
  warm cream that is light but easy on the eyes, with little blue in it. A story shows as
  **bubbles**, or as a **novel**: a page of prose with each speaker's name in their colour. Its
  typeface (serif or sans) and size are yours too. Icons are Lucide's.
- **Story titles**: a story or chat is named after its first prompt; click its title in the header
  to type another (Enter or a click elsewhere keeps it, Esc drops it).
- **Settings**, a window over the page (Ctrl/Cmd+, or the cog; Esc, its cross or a click
  outside closes it) with a page per section: Appearance (the scheme; a story's
  layout, typeface, text size, backdrop and inner life; reasoning display),
  Models (a **background model** for memory reviews, summaries and generated characters: a
  cheaper one saves money, and summaries stay on the story's model when it holds less
  context; and the **memory span**, how many tokens of a story are sent word for word), Usage totals, Stories (deleting the unpinned ones, or all), and Provider (the saved providers, one in use; add, switch to or remove one, or forget the
  key in use; the data folder).
- **Anthropic or any OpenAI-compatible provider**: until one is set, the app asks for its base
  URL and API key (left empty for a local server that needs none), with presets for Anthropic,
  OpenRouter, Cloudflare (its `ACCOUNT_ID` selected, to paste over), Inworld, OpenAI, Gemini and Ollama.
  Every provider used before stays saved with its key and is listed above the form: **Use**
  switches to it, × forgets it. An address on `api.anthropic.com` is spoken to with
  Anthropic's Messages API, which caches the system prompt (for an hour, so a slow turn finds it
  still there) and the story so far, and shows
  Claude's summarized thinking when an effort is picked; every other one with Chat Completions.
  OpenRouter's prices are read from its list, reasoning is asked for in its own words (so it works
  for every model that thinks), and Claude's prompts are cached there as on Anthropic's own API.
  Cloudflare's AI Gateway (`https://api.cloudflare.com/client/v4/accounts/<account>/ai/v1`,
  with a Cloudflare API token as the key) takes any of its endpoints. Claude (`anthropic/…`
  models) always speaks Messages at `/ai/v1/messages`, with prompt caching; other models speak
  Chat Completions (`@cf/…` ones included), unless the address ends in `/messages`; requests go through the account's `default` gateway, and since
  Cloudflare lists no models, their names are typed in the model menu. Google's Gemini API
  (`https://generativelanguage.googleapis.com/v1beta/openai`, with a Gemini API key) speaks Chat
  Completions: its errors show in Google's own words, and the thought signatures its models attach
  to tool calls go back with them, as they require. Google numbers every call of a reply 0, so a
  new call id starts a new call. When the model you used last is not offered,
  the app picks one that can chat (not a speech, image or embedding model), stable before preview.
  For stories the model must support tool calls; chats need none. Requests to an `https` address
  offer the hybrid post-quantum key exchange (X25519 with ML-KEM-768), used wherever the
  provider takes it, so traffic recorded today is not readable by a later quantum computer.
- **The window remembers** its size and whether it was maximized.
- **Zoom** (Ctrl/Cmd + and -, Ctrl/Cmd+0 resets): everything grows or shrinks, from 50% to 200%,
  in steps of 10%; kept for the next start.
- **The keys and the mouse you know**: in every text field Ctrl/Cmd+C, X, V and A copy, cut,
  paste and select all (Ctrl+Insert, Shift+Insert and Shift+Delete too, on Windows and Linux);
  Ctrl/Cmd+Z undoes, a word typed, a run of deletions or a paste at a time, and Ctrl/Cmd+Y or
  Ctrl/Cmd+Shift+Z redoes. Text selected in the story is copied the same way. A copy with
  nothing selected leaves the clipboard as it was, and one that fails says so. Shortcuts sit on
  the same keys on a layout without Latin letters (Ctrl+С copies on a Russian one). **Page Up**
  and **Page Down** scroll what is on top (the story, a library page, a form, the settings)
  wherever the pointer is, and move the picked row a page at a time in Spotlight and the searched
  pickers; Ctrl/Cmd+Home and End go to a story's first and latest lines. A mouse's **back and
  forward** buttons (or Alt+← and Alt+→; Cmd+[ and Cmd+] on macOS) go between the pages you were
  on, as in a browser: stories, chats, Home, the library pages and a record's form. Back first
  closes whatever is open over the page (a menu, a dialog, the settings); a form left with
  unsaved changes keeps them as its draft, and a story deleted since is passed over.
- **Problems are shown, not lost**: a story that could not be saved or read shows as a notice
  under the header, with the data folder a click away; a model list that failed to load
  (retried by itself) says why in the model menu. Everything is also logged to `~/.openrp/desktop.log` (started anew past
  1 MiB, the previous kept as `desktop.log.old`): each start, and each failed reply with its
  model, the error and the shape of what was sent (who wrote each item, which tools were called
  and whether they were signed), never the story's words or the key. An error with a body the
  app cannot read shows the start of it. A crash writes
  `~/.openrp/desktop-crash.log` and says so; if the window cannot open, a dialog says why. A
  lost GPU (a driver update or reset) is set up again. Only one copy of the app runs at a time.
- **Updates, when you ask**: Settings › About shows the version and a **Check for updates**
  button; the app never looks by itself. A newer release is downloaded with **Update** and moved
  in with **Restart to update**. Each release carries `update-2.manifest`, the size and SHA-256
  of every file the app updates from, signed with ML-DSA-87 (FIPS 204), a post-quantum signature:
  no elliptic curve is trusted. The app believes only a manifest signed with the key compiled
  into it (`packaging/update-key-2.pub`), only for a newer version, and only a download with that
  size and digest. (`update.manifest`, signed with Ed25519, is there for 0.3.7 and earlier, which
  update through it.) It replaces itself where it runs, so a copy unpacked
  anywhere updates too: the executable on Windows (from the bare `openrp-windows-x86_64.exe`) and
  Linux (from its archive, unpacked with the system's `tar`), the whole `OpenRP.app` on macOS.
  The swap moves the old version aside and puts it back if the new one cannot be moved in; the
  new copy waits for the old one to close (`--after-update`) and clears what was left beside it.
  A folder the app cannot write to sends you to the download page instead.

## Layout

| Crate             | Purpose                                                                          |
|-------------------|----------------------------------------------------------------------------------|
| `crates/core` (`openrp-core`) | API client: models and streaming replies with tools (Chat Completions for any OpenAI-compatible provider, `messages.rs` for Anthropic), config, sessions, worlds and characters, character cards and lorebooks (`card.rs`), story files (`story.rs`), signed self-updates (`update.rs`) |
| `crates/desktop`  | The app (`openrp`): winit window, wgpu renderer, text engine, immediate-mode UI  |

`crates/desktop/src`:

- `gpu.rs` + `shader.wgsl`: a single instanced pipeline. Rounded rectangles, borders,
  soft shadows, gradients, glyphs and images are all quads, drawn with one draw call per frame.
  The same pipeline draws offscreen for `chat/snapshot.rs`, which saves screens in every scheme
  as PNGs to look at the design:
  `OPENRP_SNAPSHOTS=<folder> cargo test -p openrp snapshots -- --ignored`
  (`OPENRP_SCHEMES=black,white`, `OPENRP_SCENES=story,home` and `OPENRP_SCALE=2` narrow it down).
- `look.rs`: how a story is shown. `starters.rs`: who and where a new library starts with.
  `hash.rs`: the quick hash behind the glyph and label tables.
- `chat/bench.rs` times the frames of each screen, and of a story of 300 turns, on the processor:
  `cargo test --release -p openrp bench -- --ignored --nocapture` (`OPENRP_BENCH=long` for some of
  them). A label is laid out once and kept while it is drawn (`text.rs`, `Layouts`), and a long story
  lays out what is in view first and the rest in the frames after (`chat/messages.rs`), so it opens
  and resizes at once whatever its length.
- `logo.rs`: the app's mark, the letters RP, as an outline drawn through the glyph atlas at any
  size (`Painter::logo`). The app icon (`assets/icon/`) and the logo in `branding/` are that
  mark on a dark tile, drawn again with
  `OPENRP_ICON=assets/icon cargo test -p openrp icon -- --ignored`.
- `atlas.rs`: shelf packing for the glyph and image atlases, evicting the least recently
  drawn shelf when full.
- `image.rs`: thumbnails: PNG/JPEG/WebP decoding (with JPEG EXIF orientation) on worker threads,
  cover-cropping, and the image atlas, for portraits.
- `font.rs` + `raster.rs`: font faces (via `ttf-parser`), fallback to system fonts for other
  scripts, GPOS kerning, GSUB emoji ligatures, COLR colour layers, and an exact-area
  anti-aliasing rasteriser.
- `text.rs`: rich text layout (runs of fonts, sizes, colours, decorations and links), line
  breaking including CJK, hit-testing, and the glyph atlas.
- `markdown.rs` → `doc.rs`: a streaming-friendly Markdown parser, and laid-out documents with
  selection, links and incremental rebuilds while a reply streams. `highlight.rs` colours code.
- `paint.rs`, `ui.rs`, `editor.rs`: drawing API, widgets and input state (with the shortcuts
  every text field shares), text editing with its undo history. `color.rs`: the colour picker.
  `clipboard.rs`: the system clipboard (`arboard`; on Wayland the compositor's own, through
  `smithay-clipboard`, as an X11 clipboard never reaches a Wayland window's neighbours there).
- `chat/`: the main screen (sidebar, composer, messages, menus); `chat/home.rs` is Home;
  `chat/partner.rs` shows a chat's character (the introduction atop it, its header actions);
  `chat/stream.rs` streams replies, builds the story and chat prompts, retries failed requests and
  compacts long conversations.
- `spotlight.rs`, `settings.rs`, `login.rs`: the other surfaces; `provider.rs`: the provider
  form the connect screen and the settings share; `update.rs`: the About page and its updater;
  `titlebar.rs`: the window's own title bar.
- `library.rs`: the Worlds, Characters and Personas pages (a grid of picture cards; filter, tags, favourites, card import), their
  form with its sections (greetings, example dialogue, lore) and portraits.
- `chat/cast.rs`: Play and chats with a character (`Chat::chat_with`), a story's cast panel and
  the system prompt and state (built in `chat/stream.rs`); `chat/dialog.rs`: the form asking who you play, and the dialogs for cast
  members, the scene, the direction and memories; `chat/tools.rs`: the `speak`,
  `create_character`, `update_character` and `remember` tools, how they show, and parsing
  their arguments while they stream; `chat/names.rs`: telling characters apart by name;
  `chat/turns.rs`: editing, regenerating, swiping (replies and greetings) and deleting turns;
  `chat/impersonate.rs`: Write for me, and ideas; `chat/steer.rs`: Steer; `chat/dice.rs`: rolls;
  `chat/recall.rs`: finding what fits the moment (BM25); `chat/echo.rs`: worn-out phrases;
  `chat/context.rs`: what the AI reads; `chat/export.rs`: stories as text;
  `chat/notice.rs`: notices; `chat/history.rs`: the pages gone back and forward between.
- `form.rs`: text fields for forms (focus, selection, keys).
- `platform.rs`: OS integration (browser, file manager, the native open and save dialogs).
- `theme.rs`: the colour schemes, sizes and text styles.
- `app.rs`: event routing, worker threads and the frame loop.
- `log.rs`: the log file, the crash report and the panic hook.

The app redraws only when something changes: input, network events, animations, or the
caret blink timer. Network calls, reading saved files, searches and image decoding run on
worker threads and post results back to the event loop. Every file write goes through one
writer thread, in order, which finishes its queue before the app exits; the exceptions are
portraits copied in (picked, or from an imported card) under fresh names, and exports, which
the worker that asked where writes there.

CI (`.github/workflows/ci.yml`) runs fmt, clippy and the tests on Windows, macOS and Linux for
every push to `main` (not for pull requests). A push to `main` whose workspace version has no
`v<version>` tag yet publishes that release (as does pushing a `v*` tag): `openrp.exe` (icon
embedded) zipped and bare, `OpenRP.app` for macOS, and for Linux the binary with
`openrp.desktop`, its icon and `install.sh` (installs all three for the current user). The
release is signed by `packaging/manifest.sh` with the Actions secret `UPDATE_SIGNING_KEY` (never
in the repository; without it nothing is published). The ML-DSA-87 key is made from that
secret's seed each time (HKDF-SHA-256; `packaging/update-key-2.pub` is its public half, printed
by `cargo run -p openrp-core --example release-key`), so there is one secret to keep; the secret
itself, an Ed25519 key (`packaging/update-key.pub`), signs `update.manifest` for 0.3.7 and
earlier. The release is checked with the app's own code before it goes out:
`OPENRP_RELEASE=<folder> cargo test -p openrp-core update::tests::a_built_release_is_one_the_app_takes -- --ignored`.
The packaging files are in `packaging/`.

## Provider and storage

The first time the app starts, it asks for the provider's base URL and API key. Everything
lives in `~/.openrp/`:

- `config.toml`: the provider's base URL and key, the latest picked model and reasoning effort (for new stories), the background model, how reasoning shows, colour scheme,
  how stories look (`look`), the memory span (`memory_span`), the window's
  size and the zoom. Lines a newer version added are kept as they are, and so is a line edited
  by hand that cannot be read: only its setting falls back to the default, and the app says so.
- `sessions/<id>.json`: one file per story or chat (`mode`: a chat's cast is the one character
  it is with), with its world, your character, its cast (copies),
  its scene, memories, model and effort, whether it is pinned, and direction (creativity, pace, length, note), each reply's tool calls, and each reply's tokens and cost at the
  prices of the time. `.index.json` next to them holds titles, totals, pins, and who a chat is with and
  its latest words, so startup reads only the index; a session's messages load when it is opened.
- `worlds/<id>.json`, `characters/<id>.json` and `personas/<id>.json`: one file per world,
  character or persona, with its tags and star (and the lore of worlds and characters, and a
  character's greetings and example dialogue).
- `portraits/`: the app's copies of portrait images, shared by the library and the stories that
  copied a character; a sweep at startup deletes those nothing uses (after a day), and skips
  itself when a story could not be read.
- `desktop.log`, `desktop-crash.log`: problems and crashes; `desktop.lock`: held while the app
  runs, so a second copy refuses to start.

An update leaves nothing in `~/.openrp/`: what it writes sits beside the app (`<name>.download`,
`.new`, `.old`), and the next start removes it.

Stories, worlds and characters record the format version that wrote them: older ones are
upgraded as they are read, and one from a newer version is shown but never saved over (a
story from a newer version is listed but does not open).

On Unix these files have mode `0600`, and they are written atomically, through a temporary file
unique to each write. Forgetting the key (or the provider refusing it with a `401`) removes the
key and returns to the connect screen, which offers the same address again; sessions are kept.
A saved key is only ever sent to the address it was saved for.

## Known limits (deliberate, for now)

- No complex-script shaping (Arabic joining, Indic reordering) and no bidi.
- The world and character forms show input-method text only once it is committed.
- The API key field shows the key as it is typed (a saved key is never shown again).
- The window opens where the system places it: its position is not remembered.
- The file dialogs run the platform's helper (PowerShell, `osascript`, `zenity`/`kdialog`), so
  they take a moment to appear.
- Lore keys are plain words: SillyTavern's regex keys, secondary keys and recursion are not
  read, and the lore a story state carries is capped in characters, not tokens. Compressed PNG
  text chunks and CHARX (zip) cards are not read.
- Release builds are not code-signed (the macOS `.app` is ad-hoc signed only) and there are no
  installers; updates are signed with the release key instead. Copies older than 0.3 have no
  updater and are replaced by hand once.

## License

Copyright (c) 2026 Luvarly and the OpenRP contributors. OpenRP is licensed under either of

- Apache License, Version 2.0 ([`LICENSE-APACHE`](LICENSE-APACHE))
- MIT license ([`LICENSE-MIT`](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in OpenRP, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.

The bundled fonts keep their own licenses, below.

## Fonts

- Inter, © The Inter Project Authors, SIL Open Font License (`assets/Inter-LICENSE.txt`).
- Literata, © The Literata Project Authors, SIL Open Font License
  (`assets/Literata-LICENSE.txt`).
- JetBrains Mono, © The JetBrains Mono Project Authors, SIL Open Font License
  (`assets/JetBrainsMono-LICENSE.txt`).
- Twemoji Mozilla: code Apache 2.0, graphics © Twitter, Inc. and other contributors, CC-BY 4.0
  (`assets/Twemoji-LICENSE.txt`).
- Lucide (the icon font, `lucide-static` 1.70.0), © Lucide Icons and Contributors, ISC License
  (`assets/Lucide-LICENSE.txt`).
