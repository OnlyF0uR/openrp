//! How long the app takes to put a frame together, screen by screen, on the
//! processor: everything but the GPU's own work. Run by hand, in release:
//! `cargo test --release -p openrp bench -- --ignored --nocapture`
//! `OPENRP_FRAMES=2000` draws more frames of each, `OPENRP_BENCH=long` only
//! the screens with that in their name. Every line is a screen,
//! the median and the slowest-but-one-in-a-hundred frame in microseconds, and
//! how many quads the GPU is given.

use std::path::Path;
use std::time::Instant;

use openrp_core::{Role, StoredMessage, StreamEvent, ToolCall, ToolResult};
use serde_json::json;

use super::{ActiveStream, Chat, Conversation, Entry, Page, snapshot, tools};
use crate::gpu::Offscreen;
use crate::image::ImageAtlas;
use crate::library::Kind;
use crate::paint::{Painter, Rect};
use crate::text::{Fonts, GlyphAtlas};
use crate::theme::Scheme;
use crate::ui::Ui;

/// Turns in the long story: a few evenings of play.
const TURNS: usize = 300;
/// Stories in the full sidebar.
const STORIES: usize = 300;

/// What a frame is drawn with, kept from one to the next as the app does.
struct Stage {
    fonts: Fonts,
    atlas: GlyphAtlas,
    images: ImageAtlas,
    ui: Ui,
    instances: Vec<crate::gpu::Instance>,
    time: f32,
    /// How much narrower the window is than usual.
    narrower: f32,
    /// It gets a little narrower every frame, then wide again.
    resizing: bool,
}

impl Stage {
    fn new() -> Self {
        let mut ui = Ui::default();
        (ui.focused, ui.mouse) = (true, (-1.0, -1.0));
        let (atlas, images) = (GlyphAtlas::default(), ImageAtlas::default());
        Self {
            fonts: Fonts::load(),
            atlas,
            images,
            ui,
            instances: Vec::new(),
            time: 0.0,
            narrower: 0.0,
            resizing: false,
        }
    }

    /// Draws one frame of `chat`; returns how long it took, in microseconds.
    fn frame(&mut self, chat: &mut Chat) -> f64 {
        if self.resizing {
            self.narrower = (self.narrower + 5.0) % 500.0;
        }
        let view = Rect::new(0.0, 0.0, 1440.0 - self.narrower, 900.0);
        let palette = Scheme::Black.palette();
        let started = Instant::now();
        self.time += 1.0 / 60.0;
        self.ui.begin(1.0 / 60.0, self.time);
        self.images.now = self.time;
        let images = (&mut self.atlas, &mut self.images);
        let mut p = Painter::new(&self.fonts, images, &mut self.instances, 1.0, view, palette);
        chat.draw(&mut p, &mut self.ui, view, Scheme::Black, &mut Vec::new());
        crate::titlebar::draw(&mut p, &mut self.ui, view, false);
        self.ui.end();
        let took = started.elapsed().as_secs_f64() * 1e6;
        // What the GPU and the workers take from a frame.
        self.atlas.uploads.clear();
        self.images.uploads.clear();
        for file in self.images.take_wanted() {
            crate::image::thumbnails(file, |key, pixels| self.images.insert(key, pixels));
        }
        took
    }
}

/// Whether the screen called `name` was asked for.
fn wanted(name: &str) -> bool {
    std::env::var("OPENRP_BENCH").map_or(true, |part| name.contains(&part))
}

/// Draws a number of frames of `chat`, `before` each doing what the user or
/// the model does, and prints how long they took.
fn run(stage: &mut Stage, name: &str, chat: &mut Chat, mut before: impl FnMut(&mut Chat, &mut Ui, usize)) {
    if !wanted(name) {
        return;
    }
    let frames = std::env::var("OPENRP_FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(400);
    let first = stage.frame(chat);
    for _ in 0..30 {
        stage.frame(chat);
    }
    let mut took: Vec<f64> = (0..frames)
        .map(|i| {
            before(chat, &mut stage.ui, i);
            stage.frame(chat)
        })
        .collect();
    took.sort_by(f64::total_cmp);
    let at = |part: f64| took[((took.len() - 1) as f64 * part) as usize];
    println!(
        "{name:<26} median {:>8.1}  p99 {:>8.1}  first {first:>9.1}  quads {:>5}",
        at(0.5),
        at(0.99),
        stage.instances.len()
    );
}

/// Has the GPU (or what stands in for one: a processor drawing in
/// software, where it is plainest what a frame costs to fill) draw `chat`,
/// and prints how long that took. Reading the picture back is part of it.
fn draw(stage: &mut Stage, name: &str, chat: &mut Chat) {
    let Some(mut gpu) = Offscreen::new().filter(|_| wanted(name)) else { return };
    for _ in 0..3 {
        stage.frame(chat);
    }
    let mut took: Vec<f64> = (0..25)
        .map(|_| {
            let started = Instant::now();
            let uploads = (&mut stage.atlas.uploads, &mut stage.images.uploads);
            gpu.render((1440, 900), &stage.instances, uploads, 1.0, [0.0; 4]);
            started.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    took.sort_by(f64::total_cmp);
    println!("{name:<26} median {:>8.1}", took[took.len() / 2]);
}

/// The snapshots' story, [`TURNS`] turns in.
fn long(dir: &Path) -> Chat {
    let mut chat = snapshot::story(dir);
    for turn in 0..TURNS {
        let said =
            format!("\"What happened to the {turn}th lantern?\" *I turn it over in my hands, looking for a mark.*");
        let mut reply = StoredMessage::new(Role::Assistant, String::new());
        let messages = json!([
            { "character": "Mira Vale", "action": "wipes her hands on her apron",
              "text": format!("It burned, like the {turn} before it. *She doesn't look up.* Paper does that. You learn to fold the next one before the last has stopped smoking, and you don't ask whose name was on it.") },
            { "character": "Tobin Ashe", "action": "",
              "text": "What she means is that somebody lit it on purpose, and she'd rather you didn't go looking for them tonight. *He pours a third cup without being asked.* Sit. Drink. It'll still be a mystery in the morning." }
        ]);
        reply.tool_calls = vec![ToolResult {
            call: ToolCall {
                call_id: format!("c{turn}"),
                name: tools::SPEAK.into(),
                arguments: json!({ "scene": "", "introduce": [], "messages": messages }).to_string(),
                extra: String::new(),
            },
            output: String::new(),
        }];
        reply.model = Some("claude-opus-5-5".into());
        let ids = (chat.next_id(), chat.next_id());
        let entries = &mut chat.current().entries;
        entries.push(Entry::new(ids.0, StoredMessage::new(Role::User, said)));
        entries.push(Entry::new(ids.1, reply));
    }
    chat
}

/// What the measured frames rely on: a long story opens at its latest
/// message without laying out all of it first, and laying out the rest, or
/// the window changing size, moves nothing the reader is looking at.
#[test]
fn a_long_story_opens_at_its_end_and_holds_still() {
    let mut stage = Stage::new();
    let mut chat = long(&std::env::temp_dir());
    let id = chat.current;
    chat.select(id);
    stage.frame(&mut chat);
    let settle = |stage: &mut Stage, chat: &mut Chat| {
        for _ in 0..5000 {
            stage.frame(chat);
            let entries = &chat.current().entries;
            let latest = entries.last().and_then(|e| e.laid);
            if latest.is_some() && entries.iter().all(|e| e.laid == latest) {
                return;
            }
        }
        panic!("some messages were never laid out");
    };
    let at_end = |chat: &Chat| (chat.scroll - chat.scroll_target).abs() < 0.1;
    assert!(at_end(&chat), "at once");
    let guessed = chat.scroll;
    settle(&mut stage, &mut chat);
    stage.frame(&mut chat);
    assert!(chat.stick_to_bottom && at_end(&chat));
    assert!((chat.scroll - guessed).abs() > 1.0, "nothing was guessed: is the story long enough?");

    // Somewhere in the middle, with a narrower window, then all laid out:
    // the message at the top of the view is still the one there.
    chat.stick_to_bottom = false;
    (chat.scroll, chat.scroll_target) = (guessed * 0.5, guessed * 0.5);
    stage.frame(&mut chat);
    let first = |chat: &mut Chat| {
        let scroll = chat.scroll;
        let mut bottom = 24.0;
        chat.current().entries.iter().position(|e| {
            bottom += e.height.filter(|h| *h > 0.0).map_or(0.0, |h| h + 20.0);
            bottom > scroll
        })
    };
    let before = first(&mut chat);
    stage.narrower = 300.0;
    settle(&mut stage, &mut chat);
    assert_eq!(first(&mut chat), before);
}

#[test]
#[ignore = "measures; run by hand, in release"]
fn bench() {
    let dir = std::env::temp_dir().join("openrp-bench");
    std::fs::create_dir_all(&dir).expect("a folder for the pictures");
    let mut stage = Stage::new();
    let stage = &mut stage;
    let still = |_: &mut Chat, _: &mut Ui, _: usize| {};
    let mut fonts: Vec<f64> = (0..9)
        .map(|_| {
            let started = Instant::now();
            let _ = Fonts::load();
            started.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    fonts.sort_by(f64::total_cmp);
    println!("{:<26} median {:>8.1}", "reading the fonts", fonts[4]);

    run(stage, "story, still", &mut snapshot::story(&dir), still);
    draw(stage, "story, drawing", &mut snapshot::story(&dir));
    let mut home = Chat::new(None, super::Reasoning::Auto, Vec::new());
    snapshot::library(&mut home, &dir);
    run(stage, "home, still", &mut home, still);
    home.page = Page::Library(Kind::World);
    run(stage, "library, still", &mut home, still);
    let mut settings = snapshot::story(&dir);
    settings.settings_open = true;
    run(stage, "settings, still", &mut settings, still);

    let mut full = snapshot::story(&dir);
    for i in 0..STORIES {
        let summary = openrp_core::SessionSummary {
            id: format!("extra{i}"),
            title: format!("The lantern that burned {i} times"),
            updated: 1,
            world: Some("w".into()),
            ..openrp_core::SessionSummary::default()
        };
        let id = full.next_id();
        full.conversations.push(Conversation::from_summary(id, summary));
    }
    run(stage, "300 stories, still", &mut full, still);
    full.open_spotlight();
    run(stage, "300 stories, spotlight", &mut full, still);

    let mut story = long(&dir);
    run(stage, "long story, still", &mut story, still);
    run(stage, "long story, mouse moving", &mut story, |_, ui, i| {
        ui.mouse = (700.0 + (i % 200) as f32, 200.0 + (i % 400) as f32);
    });
    run(stage, "long story, scrolling", &mut story, |_, ui, i| {
        ui.mouse = (700.0, 400.0);
        ui.scroll = if i % 400 < 200 { -90.0 } else { 90.0 };
    });
    stage.ui.mouse = (-1.0, -1.0);
    stage.resizing = true;
    run(stage, "long story, resizing", &mut story, still);
    (stage.resizing, stage.narrower) = (false, 0.0);

    // A reply coming in: a few letters a frame.
    let (entry, conversation) = (story.next_id(), story.current);
    let now = Instant::now();
    story.current().entries.push(Entry::new(entry, StoredMessage::new(Role::Assistant, String::new())));
    story.current().stream = Some(ActiveStream {
        id: 1,
        cancel: std::sync::Arc::default(),
        model: "claude-opus-5-5".into(),
        started: now,
        entry,
        attempt: 0,
        last_event: now,
        incomplete: None,
        wrote_text: false,
        extends: None,
    });
    story.stick_to_bottom = true;
    story.stream_event(conversation, 1, StreamEvent::ToolCallStarted { index: 0, name: tools::SPEAK.into() });
    let words = "The harbour bell rang twice and nobody on the quay looked up. ";
    let mut delta = r#"{"plan":"","messages":[{"character":"Mira Vale","action":"","text":""#.to_owned();
    run(stage, "long story, reply coming in", &mut story, |chat, _, i| {
        delta.push_str(&words[i * 6 % 60..i * 6 % 60 + 6]);
        let delta = std::mem::take(&mut delta);
        chat.stream_event(conversation, 1, StreamEvent::ToolCallDelta { index: 0, delta });
    });
}
