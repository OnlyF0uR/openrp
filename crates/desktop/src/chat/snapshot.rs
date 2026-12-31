//! Screens drawn offscreen and saved as PNGs, to look at the design in
//! every scheme without opening the app. Run by hand:
//! `OPENRP_SNAPSHOTS=<folder> cargo test -p openrp snapshots -- --ignored`
//! `OPENRP_SCHEMES=black,white` and `OPENRP_SCENES=story,home` draw only
//! those (several runs side by side finish sooner), `OPENRP_SCALE=2` as a
//! display that dense would show them.

use std::path::{Path, PathBuf};

use openrp_core::{
    CastMember, Character, Mode, Persona, Player, Portraits, Role, Session, StoredMessage, ToolCall, ToolResult, Usage,
    World,
};
use serde_json::json;

use super::{Chat, Entry, Menu, Page, Reasoning, tools};
use crate::gpu::Offscreen;
use crate::image::ImageAtlas;
use crate::library::Kind;
use crate::login::Login;
use crate::paint::{Painter, Rect};
use crate::starters;
use crate::text::{Fonts, GlyphAtlas};
use crate::theme::Scheme;
use crate::ui::Ui;

/// Logical size of every snapshot.
const SIZE: (u32, u32) = (1440, 900);

/// A fractional display scale (Windows' 125 %), at which shapes, clips and
/// text fall between pixels: `story-125` is drawn at it.
const FRACTIONAL: f32 = 1.25;

#[test]
#[ignore = "draws on the GPU; run by hand to look at the design"]
fn snapshots() {
    let Some(dir) = std::env::var_os("OPENRP_SNAPSHOTS").map(PathBuf::from) else { return };
    let Some(mut gpu) = Offscreen::new() else { return };
    std::fs::create_dir_all(&dir).expect("snapshot folder");
    let only = |name: &str| std::env::var(name).map(|v| v.split(',').map(str::to_owned).collect::<Vec<_>>());
    let (schemes, scenes) = (only("OPENRP_SCHEMES"), only("OPENRP_SCENES"));
    let wanted = |list: &Result<Vec<String>, _>, name: &str| list.as_ref().is_ok_and(|l| l.iter().any(|n| n == name));
    let scale = std::env::var("OPENRP_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    // Runs side by side share the folder.
    let missing = |name: &str| Some(dir.join(format!("{name}.png"))).filter(|path| !path.exists());
    for (name, color) in PEOPLE {
        if let Some(path) = missing(name) {
            write_png(&path, (480, 640), &person(color));
        }
    }
    if let Some(path) = missing("harbour") {
        write_png(&path, (1280, 720), &harbour());
    }
    let fonts = Fonts::load();
    for scheme in Scheme::ALL.into_iter().filter(|s| schemes.is_err() || wanted(&schemes, s.key())) {
        for (name, mut chat) in screens(&dir) {
            if scenes.is_ok() && !wanted(&scenes, name) {
                continue;
            }
            let (pixels, size) = frame(&mut gpu, &fonts, scheme, scale, &mut |p, ui, view| {
                if name == "crowd" {
                    // Reading the second mind.
                    ui.mouse = (view.right() - 200.0, 567.0);
                }
                chat.draw(p, ui, view, scheme, &mut Vec::new());
            });
            write_png(&dir.join(format!("{name}-{}.png", scheme.key())), size, &pixels);
        }
        if scenes.is_ok() {
            continue;
        }
        let mut scaled = story(&dir);
        let (pixels, size) = frame(&mut gpu, &fonts, scheme, FRACTIONAL, &mut |p, ui, view| {
            scaled.draw(p, ui, view, scheme, &mut Vec::new());
        });
        write_png(&dir.join(format!("story-125-{}.png", scheme.key())), size, &pixels);
        let mut login = Login::new(None, "", vec!["https://api.anthropic.com/v1".into()]);
        let (pixels, size) =
            frame(&mut gpu, &fonts, scheme, 1.0, &mut |p, ui, view| login.draw(p, ui, view, &mut Vec::new()));
        write_png(&dir.join(format!("login-{}.png", scheme.key())), size, &pixels);
    }
}

/// Every screen worth a look, by name: pages, menus, dialogs and stories,
/// with the pictures in `dir`.
fn screens(dir: &Path) -> Vec<(&'static str, Chat)> {
    let mut settings = story(dir);
    settings.settings_open = true;
    let mut about = story(dir);
    about.settings_open = true;
    about.settings.show_about();
    // The sidebar with stories pinned above the rest, beside the
    // Stories page asking to confirm deleting the rest.
    let mut stories = story(dir);
    stories.current().pinned = true;
    for (i, (title, pinned)) in
        [("Lanterns at low tide", true), ("The duel at Ashe's stall", false), ("Smugglers' bells", false)]
            .into_iter()
            .enumerate()
    {
        let summary = openrp_core::SessionSummary {
            id: format!("extra{i}"),
            title: title.into(),
            updated: 1,
            pinned,
            world: Some("w".into()),
            ..openrp_core::SessionSummary::default()
        };
        let id = stories.next_id();
        stories.conversations.push(super::Conversation::from_summary(id, summary));
    }
    stories.settings_open = true;
    stories.settings.show_stories(true);
    let mut worlds = home(dir);
    worlds.page = Page::Library(Kind::World);
    // The thinking menu, open from its button in the Direction form.
    let mut menu = story(dir);
    menu.edit_direction();
    menu.menu = Some(Menu::Reasoning);
    menu.menu_anchor = Rect::new(808.0, 290.0, 168.0, 32.0);
    // A story's menu, open under its row in the sidebar.
    let mut session = story(dir);
    session.menu = Some(Menu::Session(session.current));
    session.menu_anchor = Rect::new(8.0, 216.0, 244.0, 46.0);
    let mut picker = story(dir);
    picker.menu = Some(Menu::CastLibrary);
    let mut spotlight = story(dir);
    spotlight.open_spotlight();
    let mut dialog = story(dir);
    dialog.edit_scene();
    // The memories, searched.
    let mut recall = story(dir);
    recall.current().memories = vec![
        "Mira owes the harbourmaster for the lantern oil.".into(),
        "Wren carries a letter sealed with a heron.".into(),
        "Tobin lost a duel to the heron's courier, years ago.".into(),
        "The market closes when the bells ring twice.".into(),
        "Oren suspects Mira of smuggling.".into(),
    ];
    recall.edit_memories();
    if let Some(form) = recall.character_form() {
        form.insert("heron");
    }
    let mut direction = story(dir);
    direction.edit_direction();
    // A chat's direction leads to who the user is.
    let mut steer = chat(dir);
    steer.edit_direction();
    let mut rename = story(dir);
    let mut editor = crate::editor::Editor::default();
    editor.insert("The heron letter");
    rename.title_edit = Some((rename.current, editor));
    let mut ooc = story(dir);
    if let Some(said) = ooc.current().entries.iter_mut().rev().find(|e| e.message.role == Role::User) {
        said.message.content =
            "\"I'm staying.\" (She shouldn't trust me yet.) \"I have a letter for you, Mira.\"\n/ooc Keep it tense."
                .into();
    }
    ooc.composer.insert("I slide the letter (the heron side up) across the table.");
    ooc.composer.set_mark(Some(ooc.composer.cursor()));
    ooc.composer.insert(" Have Mira notice the broken seal, but say nothing yet.");
    let mut form = story(dir);
    form.page = Page::Library(Kind::World);
    form.library.open_form(Kind::World, "w");
    let mut characters = home(dir);
    characters.show(Page::Library(Kind::Character));
    let mut hello = home(dir);
    hello.chat_with("tobin", true, &mut Vec::new());
    let mut dice = story(dir);
    let mut fall = [13, 4, 1].into_iter();
    let rolled = super::dice::roll_with("I crouch by the lock.\n/roll d20 pick it quietly\n/roll 2d6+3", || {
        fall.next().unwrap_or_default()
    });
    let id = dice.next_id();
    dice.current().entries.push(Entry::new(id, StoredMessage::new(Role::User, rolled)));
    let mut nudge = story(dir);
    nudge.menu = Some(Menu::Steer);
    let mut ideas = tale(dir, 0, "The lamp room of the lighthouse; mist against the glass, a bell below.");
    ideas.ideas = Some(super::steer::Ideas {
        conversation: ideas.current,
        after: ideas.current().entries.last().map(|e| e.id),
        lines: vec![
            "*I take the boathook from the wall.* \"Then we go down together.\"".into(),
            "\"Three times. It rang three times, Wren. Whose name was it?\"".into(),
            "*I say nothing, and turn the lamp towards the water.*".into(),
        ],
    });
    let mut context = story(dir);
    context.menu = Some(Menu::Context);
    let mut novel = tale(dir, 0, "The lamp room of the lighthouse; fog against the glass, a bell below.");
    novel.set_look(crate::look::Look { layout: crate::look::Layout::Novel, ..crate::look::Look::default() });
    // The same story in a world without a picture: a plain page.
    let mut plain = story(dir);
    plain.library_loaded(
        vec![World { portrait: String::new(), ..lanternfall() }],
        Vec::new(),
        Vec::new(),
        Portraits::at(dir.to_path_buf()),
    );
    // A starter picked on Home, just begun.
    let mut greeting = empty(dir);
    let mut persona = Persona { id: "p".into(), name: "Robin".into(), favorite: true, ..Persona::default() };
    persona.description = "A courier who asks too many questions.".into();
    persona.portrait = "robin.png".into();
    greeting.library_loaded(Vec::new(), Vec::new(), vec![persona], Portraits::at(dir.to_path_buf()));
    let juno = starters::offered().nth(2).expect("a third starter");
    greeting.begin_starter(starters::Pick::Person(juno), &mut Vec::new());
    // Six in one scene, each with something on their mind.
    let mut crowd = story(dir);
    for (i, (name, mind)) in [
        ("Mira Vale", "The heron is her father's seal, and he has been dead nine years."),
        ("Tobin Ashe", "Knows that seal. Hopes nobody asks him how, least of all Mira."),
        ("Oren", "Counting the exits, and who has already used them."),
        ("Sefa Lind", "Wants the letter more than she wants to be forgiven for taking it."),
        ("Robin", "Sure they were followed here, and afraid to say so."),
        ("Pell", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let cast = &mut crowd.current().cast;
        if i >= cast.len() {
            let description = "A stranger at the market, dripping on the good rug.".into();
            cast.push(CastMember { id: name.into(), name: name.into(), description, ..CastMember::default() });
        }
        (cast[i].present, cast[i].mind) = (true, mind.into());
    }
    vec![
        ("empty", empty(dir)),
        ("home", home(dir)),
        ("characters", characters),
        ("chat", chat(dir)),
        ("hello", hello),
        ("story", story(dir)),
        ("settings", settings),
        ("about", about),
        ("stories", stories),
        ("worlds", worlds),
        ("menu", menu),
        ("session", session),
        ("picker", picker),
        ("spotlight", spotlight),
        ("dialog", dialog),
        ("memories", recall),
        ("direction", direction),
        ("steer", steer),
        ("form", form),
        ("rename", rename),
        ("ooc", ooc),
        ("nudge", nudge),
        ("dice", dice),
        ("ideas", ideas),
        ("context", context),
        ("novel", novel),
        ("plain", plain),
        ("noir", tale(dir, 1, "Oskar's office over the noodle bar, four in the morning; rain on the window.")),
        ("greeting", greeting),
        ("crowd", crowd),
    ]
}

/// A window can be any size: minimized on Windows it is 160 by 28, and a
/// tiling window manager asks nobody. No screen may take the app down.
#[test]
fn every_screen_survives_any_window() {
    let fonts = Fonts::load();
    let (mut atlas, mut images) = (GlyphAtlas::default(), ImageAtlas::default());
    let dir = std::env::temp_dir();
    let mut all = screens(&dir);
    for layout in [crate::look::Layout::Bubbles, crate::look::Layout::Novel] {
        for (_, chat) in &mut all {
            chat.set_look(crate::look::Look { layout, ..crate::look::Look::default() });
        }
        for (w, h) in [(0.0, 0.0), (145.0, 25.0), (260.0, 90.0), (380.0, 260.0), (640.0, 40.0), (760.0, 520.0)] {
            for (_, chat) in &mut all {
                let (mut ui, mut instances) = (Ui::default(), Vec::new());
                chat.stick_to_bottom = true;
                // From an ordinary window to this one while the page eases
                // to its new place, as it does when one is minimized, then
                // scrolled up from there.
                let small = Rect::new(0.0, 0.0, w, h);
                let frames = [(Rect::new(0.0, 0.0, 1309.0, 818.0), 0.0); 2].into_iter();
                for (view, scroll) in frames.chain([(small, 0.0); 12]).chain([(small, -90.0); 4]) {
                    ui.begin(1.0 / 60.0, 10.0);
                    (ui.mouse, ui.scroll) = ((view.w * 0.5, view.h * 0.5), scroll);
                    let palette = Scheme::Black.palette();
                    let mut p = Painter::new(&fonts, (&mut atlas, &mut images), &mut instances, 1.1, view, palette);
                    chat.draw(&mut p, &mut ui, view, Scheme::Black, &mut Vec::new());
                    crate::titlebar::draw(&mut p, &mut ui, view, false);
                    ui.end();
                }
            }
        }
    }
}

/// Draws a screen with `draw` at `scale` until its pictures have decoded
/// and its animations settled, then renders the last frame: its pixels and
/// physical size.
fn frame(
    gpu: &mut Offscreen,
    fonts: &Fonts,
    scheme: Scheme,
    scale: f32,
    draw: &mut dyn FnMut(&mut Painter, &mut Ui, Rect),
) -> (Vec<u8>, (u32, u32)) {
    let (mut atlas, mut images) = (GlyphAtlas::default(), ImageAtlas::default());
    let mut ui = Ui::default();
    (ui.focused, ui.mouse) = (true, (-1.0, -1.0));
    let view = Rect::new(0.0, 0.0, SIZE.0 as f32, SIZE.1 as f32);
    let palette = scheme.palette();
    let mut instances = Vec::new();
    let mut time = 10.0;
    for _ in 0..4 {
        // A long frame: every ease lands at once.
        time += 1.0;
        ui.begin(1.0, time);
        images.now = time;
        let mut p = Painter::new(fonts, (&mut atlas, &mut images), &mut instances, scale, view, palette);
        draw(&mut p, &mut ui, view);
        crate::titlebar::draw(&mut p, &mut ui, view, false);
        ui.end();
        // Pictures asked for decode here, as the app's workers would.
        for file in images.take_wanted() {
            crate::image::thumbnails(file, |key, pixels| images.insert(key, pixels));
        }
    }
    let size = (SIZE.0 as f32 * scale).round() as u32;
    let physical = (size, (SIZE.1 as f32 * scale).round() as u32);
    (gpu.render(physical, &instances, (&mut atlas.uploads, &mut images.uploads), scale, palette.bg), physical)
}

/// A story two turns in: a world with a picture, a cast of three (one
/// elsewhere), the user's character and a scene.
pub(super) fn story(dir: &Path) -> Chat {
    let speak = |id: &str, messages: serde_json::Value| ToolResult {
        call: ToolCall {
            call_id: id.into(),
            name: tools::SPEAK.into(),
            arguments: json!({ "scene": "", "introduce": [], "messages": messages }).to_string(),
            extra: String::new(),
        },
        output: String::new(),
    };
    let reply = |call: ToolResult| {
        let mut message = StoredMessage::new(Role::Assistant, String::new());
        message.tool_calls = vec![call];
        message.model = Some("claude-opus-5-5".into());
        message.usage = Usage::new(1_240, 312);
        message
    };
    let face = |id: &str| PEOPLE.iter().find(|(name, _)| name.starts_with(id)).copied().unwrap_or_default();
    let member = |id: &str, name: &str, description: &str, present| CastMember {
        id: id.into(),
        portrait: format!("{}.png", face(id).0),
        color: face(id).1.into(),
        name: name.into(),
        description: description.into(),
        present,
        ..CastMember::default()
    };
    let session = Session {
        version: Session::VERSION,
        id: "s".into(),
        title: "The heron letter".into(),
        created: 1,
        updated: 2,
        pinned: false,
        mode: Mode::Story,
        world: Some("w".into()),
        cast: vec![
            CastMember {
                mind: "The heron is her father's seal, and he has been dead nine years.".into(),
                ..member("m", "Mira Vale", "A lantern-maker with ink-stained hands.", true)
            },
            member("t", "Tobin Ashe", "A retired duellist who keeps the tea stall.", true),
            member("o", "Oren", "The harbourmaster.", false),
        ],
        player: Some(Player {
            name: "Wren".into(),
            description: "A courier new to the city.".into(),
            portrait: "wren.png".into(),
            color: face("wren").1.into(),
            ..Player::default()
        }),
        scene: "The night market under the old aqueduct; paper lanterns, rain on canvas awnings.".into(),
        memories: vec!["Wren carries a letter sealed with a heron.".into()],
        model: "claude-opus-5-5".into(),
        effort: "high".into(),
        note: String::new(),
        direction: openrp_core::Direction::default(),
        reviewed: 0,
        messages: vec![
            StoredMessage::new(
                Role::User,
                "I shake the rain off my coat and step under the awning. \"Is this where I find the lantern-maker?\""
                    .into(),
            ),
            reply(speak(
                "a",
                json!([
                    { "character": "Mira Vale", "action": "looks up from a half-folded lantern",
                      "text": "Depends who's asking. *She sets the paper down.* You've got courier's boots." },
                    { "character": "Tobin Ashe", "action": "",
                      "text": "She means welcome. Tea's on me if you're staying." }
                ]),
            )),
            StoredMessage::new(
                Role::User,
                "\"I'm staying. I have a letter for you, Mira. It's sealed with a heron.\"".into(),
            ),
            reply(speak(
                "b",
                json!([{ "character": "Mira Vale", "action": "goes very still",
                         "text": "A heron. *Her voice drops.* Close the flap behind you, Wren." }]),
            )),
        ],
    };
    let mut chat = Chat::new(Some("claude-opus-5-5".into()), Reasoning::Auto, vec![session.summary()]);
    chat.library_loaded(vec![lanternfall()], Vec::new(), Vec::new(), Portraits::at(dir.to_path_buf()));
    let id = chat.conversations.iter().find(|c| c.session_id == "s").map(|c| c.id).expect("the story is listed");
    chat.open(id, &mut Vec::new());
    chat.session_loaded(id, Ok(session), &mut Vec::new());
    chat
}

/// Portraits made for the snapshots: a file name and a colour.
const PEOPLE: [(&str, &str); 6] = [
    ("robin", "#9db7e8"),
    ("mira", "#e8a56a"),
    ("tobin", "#6fc0ae"),
    ("sefa", "#8f96f2"),
    ("wren", "#d9bd6c"),
    ("oren", "#7fa9c9"),
];

/// A stand-in for a portrait, 480 by 640: a figure against `color`.
fn person(color: &str) -> Vec<u8> {
    let color = crate::theme::parse_hex(color).expect("a colour");
    let pixel = |x: f32, y: f32| {
        let head = (x - 0.5).hypot((y - 0.38) * 1.33) < 0.17;
        let body = ((x - 0.5) / 0.36).hypot((y - 1.05) / 0.42) < 1.0;
        let light = if head || body { 0.22 + 0.2 * x } else { 0.95 - 0.5 * y };
        color.map(|c| c * light)
    };
    picture((480, 640), pixel)
}

/// A stand-in for a picture a user gives a world, 1280 by 720, and a hard
/// one to read over: a low white sun, a bright sky, black hills and a
/// glittering sea.
fn harbour() -> Vec<u8> {
    let pixel = |x: f32, y: f32| {
        let hills = 0.52 + 0.09 * (x * 7.0).sin() * (x * 3.1 + 1.0).cos() + 0.02 * (x * 41.0).sin();
        let sun = (x - 0.68).hypot((y - 0.34) * 0.5625);
        if y > 0.62 {
            let glitter = if (y * 90.0 + (x * 60.0).sin() * 1.5).sin() > 0.55 { 0.5 } else { 0.0 };
            [0.08 + glitter, 0.16 + glitter * 0.8, 0.3 + glitter * 0.5]
        } else if y > hills {
            [0.05, 0.06, 0.1]
        } else if sun < 0.05 {
            [1.0, 0.98, 0.9]
        } else {
            let glow = (-sun * 4.0).exp();
            [0.25 + 0.75 * glow + 0.3 * y, 0.35 + 0.45 * glow, 0.62 - 0.2 * y]
        }
    };
    picture((1280, 720), pixel)
}

/// RGBA of a picture whose colour at (0–1 across, 0–1 down) is `pixel`'s.
fn picture((w, h): (u32, u32), pixel: impl Fn(f32, f32) -> [f32; 3]) -> Vec<u8> {
    let at = |i: u32| {
        let rgb = pixel((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
        [rgb[0], rgb[1], rgb[2], 1.0].map(|part| (part.min(1.0) * 255.0) as u8)
    };
    (0..w * h).flat_map(at).collect()
}

/// The world most snapshots are played in, with a picture.
fn lanternfall() -> World {
    World {
        id: "w".into(),
        name: "Lanternfall".into(),
        description: LANTERNFALL.into(),
        portrait: "harbour.png".into(),
        ..World::default()
    }
}

/// What the snapshots' world is about.
const LANTERNFALL: &str = "A harbour city of canals and paper lanterns, where every debt is folded into a flame and set \
    on the tide.";

/// The library the chat snapshots draw from: characters with portraits
/// (one starred), a world and a starred persona.
pub(super) fn library(chat: &mut Chat, dir: &Path) {
    let character = |id: &str, name: &str, description: &str, portrait: &str, favorite| Character {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        portrait: portrait.into(),
        favorite,
        ..Character::default()
    };
    let characters = vec![
        character(
            "mira",
            "Mira Vale",
            "A lantern-maker with ink-stained hands and a sharp tongue, who keeps the city's secrets folded into paper.",
            "mira.png",
            true,
        ),
        character(
            "tobin",
            "Tobin Ashe",
            "A retired duellist who keeps the tea stall and pretends not to listen.",
            "tobin.png",
            false,
        ),
        character("sefa", "Sefa Lind", "A star-chart thief with a conscience she resents.", "sefa.png", false),
        character("oren", "Oren", "The harbourmaster, who counts ships the way others count sins.", "", false),
    ];
    let worlds = vec![
        lanternfall(),
        World {
            id: "v".into(),
            name: "The Glass Steppe".into(),
            description: "A desert of fused sand under two moons, crossed only by caravans of the stubborn.".into(),
            ..World::default()
        },
        World {
            id: "u".into(),
            name: "Meridian Station".into(),
            description: "The last port before the dark: a space station in orbit of a ringed planet.".into(),
            ..World::default()
        },
        World {
            id: "x".into(),
            name: "Hollowmere".into(),
            description: "A village the forest has been trying to take back for three hundred years.".into(),
            ..World::default()
        },
    ];
    let wren = Persona {
        id: "p".into(),
        name: "Wren".into(),
        description: "A courier new to the city.".into(),
        portrait: "wren.png".into(),
        favorite: true,
        ..Persona::default()
    };
    chat.library_loaded(worlds, characters, vec![wren], Portraits::at(dir.to_path_buf()));
}

/// The home screen before anything was made: the starters.
fn empty(dir: &Path) -> Chat {
    let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
    chat.library_loaded(Vec::new(), Vec::new(), Vec::new(), Portraits::at(dir.to_path_buf()));
    chat
}

/// A story in starter world `index` with its own cast, a few lines in, at
/// `scene`: the first member's greeting, then an exchange.
fn tale(dir: &Path, index: usize, scene: &str) -> Chat {
    let mut chat = empty(dir);
    let place = &starters::PLACES[index];
    chat.begin_starter(starters::Pick::Place(place), &mut Vec::new());
    let player = Player {
        name: "Robin".into(),
        description: "A courier who asks too many questions.".into(),
        portrait: "robin.png".into(),
        color: "#9db7e8".into(),
        ..Player::default()
    };
    let conversation = chat.current();
    conversation.player = Some(player);
    conversation.scene = scene.into();
    conversation.title = place.line.into();
    chat.greet(&mut Vec::new());
    let (said, answers) = match index {
        0 => (
            "*I wrap the blanket tight and look past her, down the stairwell.* \"It just knocked again, didn't it?\"",
            [
                (
                    "Wren Alder",
                    "sets the kettle down without a sound",
                    "\"It did.\" *She turns the lamp up one notch.* \"It only does that when somebody answers.\"",
                    "Robin heard it too. She is not mad, then. That is worse.",
                ),
                (
                    "Corin Hale",
                    "",
                    "\"Funny thing,\" *says Corin, who is not laughing.* \"That's the bell I brought up on Thursday. It's in my boat. It hasn't got a clapper.\"",
                    "Wants to confess about the bell before Maud finds it.",
                ),
                (
                    "Magistrate Maud Pell",
                    "opens the ledger on the windowsill",
                    "\"Then I shall need the date, Mr. Hale. And the hour.\" *Her pen hesitates.* \"And what it said.\"",
                    "Afraid the debt has come due under her own name.",
                ),
            ],
        ),
        1 => (
            "\"My sister. She rang me from this street, and then she didn't know who I was.\"",
            [
                (
                    "Oskar Finch",
                    "takes his hat off the desk and puts it back",
                    "\"Not lost, then. Emptied.\" *He reaches past the bottle for the soup.* \"Eat. When did she last remember your birthday?\"",
                    "He has seen this once before, and paid for it.",
                ),
                (
                    "Mei Castellan",
                    "is somehow already in the doorway, shaking out an umbrella",
                    "\"Oskar, darling, you've a client. How retro.\" *Her smile finds Robin and softens by a degree.* \"There's a reel for sale tonight. Somebody's whole spring.\"",
                    "She knows who is selling the reel, and it is somebody she owes.",
                ),
                (
                    "Seven",
                    "",
                    "\"I have a recording of a woman laughing,\" *says Seven.* \"I did not know it was somebody's. I am sorry. I liked it.\"",
                    "Hopes that nobody will ask it to give the laugh back.",
                ),
            ],
        ),
        2 => (
            "*I lean in until the static raises the hair on my arms.* \"That's not noise. That's a breath.\"",
            [
                (
                    "Dr. Edda Voll",
                    "grips the edge of the desk with both hands",
                    "\"Yes. Yes! Six years, and it breathes in.\" *She laughs, and it comes out wrong.* \"What do you suppose it's about to say?\"",
                    "It said her name last week. She has told no one.",
                ),
                (
                    "Juno Tak",
                    "",
                    "\"Whatever it is, it can say it to the ship's lawyer.\" *Juno hasn't looked away from the window.* \"Doc. How many stars were there an hour ago?\"",
                    "Counting exits, and seats, and who gets one.",
                ),
                ("Brick", "starts, very quietly, to hum", "", "The engine is in tune with it."),
            ],
        ),
        _ => (
            "\"I'm not here for the crown,\" *I say, and the candles all lean towards me anyway.*",
            [
                (
                    "Ser Rowan Thale",
                    "steps between you and the throne, as gently as a man in mail can",
                    "\"Nobody ever is. Mind the third stair. It's loyal.\"",
                    "The candles never did that for anyone else. He is praying.",
                ),
                (
                    "Ilsabet Voss",
                    "turns a page she is no longer reading",
                    "\"Three hundred years I have watched those candles, Ser Rowan, and they have never once been polite.\" *She looks at Robin properly for the first time.* \"How very inconvenient for you.\"",
                    "Delighted. Finally, something she has not read.",
                ),
                (
                    "Bramble",
                    "",
                    "\"Don't sit down,\" *says Bramble.* \"Don't lean on anything. Don't even look tired.\"",
                    "Knows what the crown costs, and wrote it down somewhere.",
                ),
            ],
        ),
    };
    let messages: Vec<serde_json::Value> = answers
        .iter()
        .filter(|(_, action, text, _)| !(action.is_empty() && text.is_empty()))
        .map(|(who, action, text, _)| json!({ "character": who, "action": action, "text": text }))
        .collect();
    let mut reply = StoredMessage::new(Role::Assistant, String::new());
    reply.tool_calls = vec![ToolResult {
        call: ToolCall {
            call_id: "t".into(),
            name: tools::SPEAK.into(),
            arguments: json!({ "scene": "", "introduce": [], "messages": messages }).to_string(),
            extra: String::new(),
        },
        output: String::new(),
    }];
    reply.model = Some("claude-opus-5-5".into());
    reply.usage = Usage::new(2_310, 284);
    let ids = (chat.next_id(), chat.next_id());
    let conversation = chat.current();
    conversation.entries.push(super::Entry::new(ids.0, StoredMessage::new(Role::User, said.into())));
    conversation.entries.push(super::Entry::new(ids.1, reply));
    for (who, .., mind) in answers {
        if let Some(member) = conversation.cast.iter_mut().find(|m| m.name == who) {
            member.mind = mind.into();
        }
    }
    chat
}

/// The home screen, with a library to choose from and a chat behind it.
fn home(dir: &Path) -> Chat {
    let mut chat = Chat::new(Some("claude-opus-5-5".into()), Reasoning::Auto, vec![chat_session().summary()]);
    library(&mut chat, dir);
    chat
}

/// A chat with Mira, a few messages in.
fn chat_session() -> Session {
    let reply = |text: &str| {
        let mut message = StoredMessage::new(Role::Assistant, text.into());
        message.model = Some("gemma-4".into());
        message.usage = Usage::new(980, 140);
        message
    };
    Session {
        version: Session::VERSION,
        id: "c".into(),
        title: "You fixed the blue one?".into(),
        created: 1,
        updated: 3,
        mode: Mode::Chat,
        cast: vec![CastMember {
            id: "mira".into(),
            name: "Mira Vale".into(),
            description: "A lantern-maker with ink-stained hands and a sharp tongue, who keeps the city's secrets folded into paper.".into(),
            portrait: "mira.png".into(),
            present: true,
            ..CastMember::default()
        }],
        player: Some(Player { name: "Wren".into(), portrait: "wren.png".into(), ..Player::default() }),
        memories: vec!["Wren promised to bring Mira a heron feather.".into()],
        model: "gemma-4".into(),
        messages: vec![
            reply("*glances up from a half-folded lantern, a smudge of ink on her cheek* Back again, Wren? The rain usually keeps couriers away."),
            StoredMessage::new(Role::User, "\"You fixed the blue one?\" *I nod at the lantern by the door.* (keep her a little guarded)".into()),
            reply("*follows your gaze and her mouth twitches* Fixed is a strong word. I convinced it to stop sulking.\n\n*She sets the paper down.* You didn't come out in this weather to admire my repairs. What do you need?"),
        ],
        ..Session::default()
    }
}

/// A chat with one character, open.
fn chat(dir: &Path) -> Chat {
    let mut chat = home(dir);
    let id = chat.conversations.iter().find(|c| c.session_id == "c").map(|c| c.id).expect("the chat is listed");
    chat.open(id, &mut Vec::new());
    chat.session_loaded(id, Ok(chat_session()), &mut Vec::new());
    chat
}

fn write_png(path: &Path, (w, h): (u32, u32), rgba: &[u8]) {
    let file = std::io::BufWriter::new(std::fs::File::create(path).expect("snapshot file"));
    let mut encoder = png::Encoder::new(file, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().and_then(|mut writer| writer.write_image_data(rgba)).expect("snapshot written");
}

/// Draws the app's icon (its mark on a dark tile) at every size the
/// platforms want, into the folder `OPENRP_ICON` names (the test runs in
/// `crates/desktop`, so a relative path starts there):
/// `OPENRP_ICON=assets/icon cargo test -p openrp icon -- --ignored`
/// It also draws the logo for use outside the app into `branding/` at the
/// workspace's root: square to its corners, as whoever shows it rounds it.
#[test]
#[ignore = "draws on the GPU; run by hand to make the icon again"]
fn icon() {
    let Some(dir) = std::env::var_os("OPENRP_ICON").map(PathBuf::from) else { return };
    let Some(mut gpu) = Offscreen::new() else { return };
    let fonts = Fonts::load();
    let branding = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../branding");
    std::fs::create_dir_all(&branding).expect("branding folder");
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 256, 1024].map(|size| (size, false));
    for (size, square) in sizes.into_iter().chain([(500, true), (2000, true)]) {
        let (mut atlas, mut images) = (GlyphAtlas::default(), ImageAtlas::default());
        let side = size as f32;
        let view = Rect::new(0.0, 0.0, side, side);
        let mut instances = Vec::new();
        let palette = Scheme::Black.palette();
        let mut p = Painter::new(&fonts, (&mut atlas, &mut images), &mut instances, 1.0, view, palette);
        // macOS wants air around the tile; the others fill the square.
        let inset = if size == 1024 { side * 0.1 } else { 0.0 };
        let tile = Rect::new(inset, inset, side - 2.0 * inset, side - 2.0 * inset);
        // The square one keeps its mark clear of a round crop.
        let (radius, mark) = if square { (0.0, tile.w * 0.85) } else { (tile.w * 0.225, tile.w) };
        p.gradient(tile, crate::paint::hex(0x24_2428), crate::paint::hex(0x0C_0C0E), radius);
        p.logo((side * 0.5, side * 0.5), mark, crate::paint::hex(0xF2_EEE6));
        let pixels = gpu.render((size, size), &instances, (&mut atlas.uploads, &mut images.uploads), 1.0, [0.0; 4]);
        let path = match size {
            _ if square => branding.join(format!("openrp-{size}.png")),
            1024 => dir.join("macos.png"),
            _ => dir.join(format!("{size}.png")),
        };
        write_png(&path, (size, size), &pixels);
    }
}
