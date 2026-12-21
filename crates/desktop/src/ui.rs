//! Per-frame input state, animation bookkeeping and shared widgets.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::clipboard::Clipboard;
use winit::event::KeyEvent;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::CursorIcon;

use crate::editor::Editor;
use crate::paint::{Color, Painter, Rect, fade, hex, mix};
use crate::text::TextLayout;
use crate::theme;

/// Input and bookkeeping shared by every widget during a frame.
#[derive(Default)]
pub struct Ui {
    /// Mouse position in logical pixels.
    pub mouse: (f32, f32),
    /// Where the left button last went down.
    pub press_pos: (f32, f32),
    /// Left button held.
    pub down: bool,
    /// Left button went down this frame.
    pub pressed: bool,
    /// Clicks in the current burst: 1 single, 2 double, 3 triple…
    pub clicks: u32,
    /// When the last press happened (for click bursts).
    last_press: f32,
    /// Left button went up this frame.
    pub released: bool,
    /// Accumulated wheel movement in logical pixels; positive scrolls down.
    pub scroll: f32,
    /// Accumulated sideways wheel movement; positive scrolls right.
    pub scroll_x: f32,
    /// Pages the keyboard asked to scroll by (Page Up and Down), negative
    /// up; the view that holds the keys takes them with [`Ui::paged`].
    pub page: f32,
    /// Keyboard modifiers.
    pub mods: ModifiersState,
    /// Seconds since the previous frame.
    pub dt: f32,
    /// Seconds since startup.
    pub time: f32,
    /// Moment of the last text edit, used to restart the caret blink.
    pub last_edit: f32,
    /// Whether the window has keyboard focus.
    pub focused: bool,
    /// Cursor requested by whatever the mouse is over.
    pub cursor: CursorIcon,
    /// An overlay covering this area swallows hover for widgets beneath it.
    pub blocker: Option<Rect>,
    /// Set when something is mid-animation and needs another frame.
    pub animating: bool,
    /// Animated values with the frame they were last used in.
    anims: HashMap<u64, (f32, u64)>,
    frame: u64,
}

impl Ui {
    /// Prepares for a new frame.
    pub fn begin(&mut self, dt: f32, time: f32) {
        self.dt = dt;
        self.time = time;
        self.cursor = CursorIcon::Default;
        self.animating = false;
        // Forget widgets that were not drawn last frame so the map stays small.
        let frame = self.frame;
        self.anims.retain(|_, (_, used)| *used == frame);
        self.frame += 1;
    }

    /// Records a left-button press at the current mouse position, counting
    /// quick presses in the same spot as one burst (double/triple click).
    pub fn press(&mut self, now: f32) {
        let near = (self.mouse.0 - self.press_pos.0).abs() < 4.0 && (self.mouse.1 - self.press_pos.1).abs() < 4.0;
        self.clicks = if near && now - self.last_press < 0.4 { self.clicks + 1 } else { 1 };
        self.last_press = now;
        self.down = true;
        self.pressed = true;
        self.press_pos = self.mouse;
    }

    /// Clears one-shot input once a frame has consumed it.
    pub fn end(&mut self) {
        self.pressed = false;
        self.released = false;
        self.scroll = 0.0;
        self.scroll_x = 0.0;
        self.page = 0.0;
    }

    /// How far the keyboard asked the view in `rect` to scroll: most of
    /// its height for each Page Up or Down. Taken once a frame, by the
    /// first view to ask that no overlay covers, so the topmost page gets
    /// it wherever the pointer is.
    pub fn paged(&mut self, rect: Rect) -> f32 {
        let middle = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
        if self.page == 0.0 || self.blocker.is_some_and(|b| b.contains(middle)) {
            return 0.0;
        }
        std::mem::take(&mut self.page) * (rect.h * 0.85).max(40.0)
    }

    /// Whether the mouse is over `rect` and not over an overlay.
    #[must_use]
    pub fn hovered(&self, rect: Rect) -> bool {
        rect.contains(self.mouse) && !self.blocker.is_some_and(|b| b.contains(self.mouse))
    }

    /// Whether `rect` was clicked (pressed and released inside) this frame.
    #[must_use]
    pub fn clicked(&self, rect: Rect) -> bool {
        self.released && self.hovered(rect) && rect.contains(self.press_pos)
    }

    /// Eases the value stored under `id` towards 1 while `on` and towards 0
    /// otherwise, and returns it: a hover or a selection that fades.
    pub fn anim(&mut self, id: u64, on: bool) -> f32 {
        let target = f32::from(u8::from(on));
        self.ease(id, target, target)
    }

    /// Eases from 0 to 1 from the first frame `id` is drawn in: something
    /// arriving fades in. Drawn again after a frame without it, it arrives
    /// again, so callers use it only for what is new.
    pub fn appear(&mut self, id: u64) -> f32 {
        self.ease(id, 1.0, 0.0)
    }

    /// Eases the value under `id` (starting at `initial`) towards `target`.
    fn ease(&mut self, id: u64, target: f32, initial: f32) -> f32 {
        let (value, used) = self.anims.entry(id).or_insert((initial, self.frame));
        *used = self.frame;
        let t = 1.0 - (-self.dt * 16.0).exp();
        *value += (target - *value) * t;
        if (target - *value).abs() < 0.002 {
            *value = target;
        } else {
            self.animating = true;
        }
        *value
    }

    /// Whether the caret should be drawn right now.
    #[must_use]
    pub fn caret_visible(&self) -> bool {
        self.focused && (self.time - self.last_edit).rem_euclid(1.0) < 0.55
    }

    /// Seconds until the caret blink state next flips.
    #[must_use]
    pub fn next_blink(&self) -> f32 {
        let phase = (self.time - self.last_edit).rem_euclid(1.0);
        if phase < 0.55 { 0.55 - phase } else { 1.0 - phase }
    }
}

/// Stable widget identity from any hashable key.
#[must_use]
pub fn id(key: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

/// Glyphs of the icon font ([`theme::icon`]), Lucide's, by name, and
/// [`icon::draw`] to draw one.
pub mod icon {
    use crate::paint::{Color, Painter};
    use crate::theme;

    /// Draws `glyph`, `size` pixels square, centred on `(cx, cy)`.
    pub fn draw(p: &mut Painter, glyph: char, (cx, cy): (f32, f32), size: f32, color: Color) {
        let mut bytes = [0; 4];
        let layout = p.layout(glyph.encode_utf8(&mut bytes), theme::icon(size), None);
        // Lucide draws an em up from the baseline, which the layout puts
        // 0.85 em down: the glyph's middle is 0.35 em below the top.
        p.text(&layout, (cx - layout.width() * 0.5).round(), (cy - size * 0.35).round(), color);
    }

    /// Arrow pointing up: send.
    pub const ARROW_UP: char = '\u{e04a}';
    /// A speech bubble (`message-circle`): a chat with a character.
    pub const MESSAGE: char = '\u{e116}';
    /// An open book (`book-open`): a story in a world.
    pub const BOOK: char = '\u{e05f}';
    /// An arrow on (`forward`): more of a reply.
    pub const FORWARD: char = '\u{e229}';
    /// Sliders (`sliders-horizontal`): how a chat is told.
    pub const SLIDERS: char = '\u{e29a}';
    /// A speech bubble with a plus (`message-circle-plus`): a new chat.
    pub const NEW_CHAT: char = '\u{e567}';
    /// An eye: what is shown or kept hidden.
    pub const EYE: char = '\u{e0ba}';
    /// A brain: reasoning.
    pub const BRAIN: char = '\u{e3c6}';
    /// A tick.
    pub const CHECK: char = '\u{e06c}';
    /// Chevron pointing down.
    pub const CHEVRON_DOWN: char = '\u{e06d}';
    /// Chevron pointing right.
    pub const CHEVRON_RIGHT: char = '\u{e06f}';
    /// Chevron pointing left.
    pub const CHEVRON_LEFT: char = '\u{e06e}';
    /// A pen on a square: edit.
    pub const PEN: char = '\u{e172}';
    /// A circle of arrows: regenerate.
    pub const REFRESH: char = '\u{e145}';
    /// A bin: delete.
    pub const TRASH: char = '\u{e18e}';
    /// Two sheets: copy.
    pub const COPY: char = '\u{e09e}';
    /// Two masks: personas.
    pub const DRAMA: char = '\u{e521}';
    /// Three dots: more.
    pub const ELLIPSIS: char = '\u{e0b6}';
    /// A globe: worlds.
    pub const GLOBE: char = '\u{e0e8}';
    /// A plus: new.
    pub const PLUS: char = '\u{e13d}';
    /// A magnifier: search.
    pub const SEARCH: char = '\u{e151}';
    /// A cog: settings.
    pub const SETTINGS: char = '\u{e154}';
    /// A panel on the right with an arrow in: hide the cast panel.
    pub const PANEL_CLOSE: char = '\u{e432}';
    /// A panel on the right with an arrow out: show the cast panel.
    pub const PANEL_OPEN: char = '\u{e434}';
    /// Two people: characters.
    pub const USERS: char = '\u{e1a4}';
    /// A cross: close.
    pub const X: char = '\u{e1b2}';
    /// A wand with sparkles: the AI writes it.
    pub const WAND: char = '\u{e357}';
    /// An arrow into a tray: import.
    pub const IMPORT: char = '\u{e22f}';
    /// Parentheses: out of character, as roleplayers write `((…))`.
    pub const PARENTHESES: char = '\u{e444}';
    /// A painter's palette: how the app looks.
    pub const PALETTE: char = '\u{e1dd}';
    /// Sparkles: the models.
    pub const SPARKLES: char = '\u{e412}';
    /// A bar chart: usage.
    pub const CHART: char = '\u{e2a3}';
    /// A plug: the provider.
    pub const PLUG: char = '\u{e37f}';
    /// A folder: where the data is.
    pub const FOLDER: char = '\u{e0d7}';
    /// An `i` in a circle (`info`): about the app.
    pub const INFO: char = '\u{e0f9}';
    /// An arrow into a tray (`download`): an update.
    pub const DOWNLOAD: char = '\u{e0b2}';
    /// A tick in a badge (`badge-check`): the newest version.
    pub const BADGE_CHECK: char = '\u{e241}';
    /// A scroll with lines (`scroll-text`): release notes.
    pub const SCROLL: char = '\u{e45f}';
    /// A pushpin (`pin`): a story kept at the top.
    pub const PIN: char = '\u{e259}';
    /// A box with a lid (`archive`): the stories kept on this device.
    pub const ARCHIVE: char = '\u{e041}';
    /// A letter (`type`): how the story is set.
    pub const TYPE: char = '\u{e198}';
    /// A cloud with rain: the weather behind a story.
    pub const CLOUD_RAIN: char = '\u{e08e}';
    /// A clock turning back (`history`): what is remembered.
    pub const HISTORY: char = '\u{e1f5}';
    /// A branch (`git-branch`): another way a story could go.
    pub const BRANCH: char = '\u{e0e2}';
    /// Two dice: chance.
    pub const DICES: char = '\u{e2c5}';
    /// A light bulb (`lightbulb`): ideas for what to do next.
    pub const IDEA: char = '\u{e1c2}';
    /// A triangle (`play`): go on.
    pub const PLAY: char = '\u{e13c}';
    /// An hourglass: time goes by.
    pub const HOURGLASS: char = '\u{e296}';
    /// Crossing arrows (`shuffle`): a turn of events.
    pub const SHUFFLE: char = '\u{e15e}';
    /// An open door: someone arrives.
    pub const DOOR: char = '\u{e3d6}';
    /// An arrow on (`arrow-right`).
    pub const ARROW_RIGHT: char = '\u{e049}';
}

/// A square ghost button showing `glyph`, faint until hovered. Returns
/// whether it was clicked.
pub fn icon_button(p: &mut Painter, ui: &mut Ui, rect: Rect, glyph: char, enabled: bool) -> bool {
    let t = p.theme;
    let hovered = enabled && ui.hovered(rect);
    let hover = ui.anim(id(("icon-button", rect.x.to_bits(), rect.y.to_bits())), hovered);
    p.rect(rect, fade(t.hover, hover), theme::RADIUS_SM);
    let color = if enabled { mix(t.text_muted, t.text, hover) } else { fade(t.text_faint, 0.6) };
    icon::draw(p, glyph, (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5), 15.0, color);
    if hovered {
        ui.cursor = CursorIcon::Pointer;
    }
    hovered && ui.clicked(rect)
}

/// Visual weight of a button.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    /// Accent-filled call to action.
    Primary,
    /// Outlined neutral.
    Secondary,
    /// Text only until hovered.
    Ghost,
    /// Outlined in the danger colour, for destructive actions.
    Danger,
}

/// Draws a button and returns whether it was clicked.
pub fn button(p: &mut Painter, ui: &mut Ui, rect: Rect, label: &str, style: ButtonStyle, enabled: bool) -> bool {
    let t = p.theme;
    let hovered = enabled && ui.hovered(rect);
    let hover = ui.anim(id((label, "button", rect.x.to_bits(), rect.y.to_bits())), hovered);
    let radius = theme::RADIUS_SM;
    let text_color = match style {
        _ if !enabled => t.text_faint,
        ButtonStyle::Primary => t.on_accent,
        ButtonStyle::Secondary => t.text,
        ButtonStyle::Ghost => mix(t.text_muted, t.text, hover),
        ButtonStyle::Danger => t.danger,
    };
    match style {
        ButtonStyle::Primary if enabled => p.rect(rect, fade(t.accent, 1.0 - 0.12 * hover), radius),
        ButtonStyle::Primary => p.rect(rect, t.hover, radius),
        ButtonStyle::Secondary => p.bordered(rect, mix(t.surface, t.hover, hover), radius, 1.0, t.border_strong),
        ButtonStyle::Ghost => p.rect(rect, fade(t.hover, hover), radius),
        ButtonStyle::Danger => {
            p.bordered(rect, fade(t.danger, 0.1 * hover), radius, 1.0, fade(t.danger, 0.45 + 0.3 * hover));
        }
    }
    p.label_centered(label, theme::LABEL, rect, text_color);
    if hovered {
        ui.cursor = CursorIcon::Pointer;
    }
    enabled && ui.clicked(rect)
}

/// Draws the brand: the app's icon in small, its mark on a dark tile, the
/// same in every scheme.
pub fn logo(p: &mut Painter, rect: Rect) {
    let radius = rect.w * 0.225;
    p.gradient(rect, hex(0x24_2428), hex(0x0C_0C0E), radius);
    p.bordered(rect, [0.0; 4], radius, 1.0, fade(p.theme.border_strong, 0.7));
    p.logo((rect.x + rect.w * 0.5, rect.y + rect.h * 0.5), rect.w, hex(0xF2_EEE6));
}

/// A small chevron in a 7-pixel box whose top-left is `(x, y)`, pointing
/// down when `open`, right otherwise.
pub fn chevron(p: &mut Painter, x: f32, y: f32, open: bool, color: Color) {
    let glyph = if open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT };
    icon::draw(p, glyph, (x + 3.5, y + 3.5), 14.0, color);
}

/// Draws a keyboard shortcut in a key cap whose right edge is at `right`.
/// Returns the cap's width.
pub fn keycap(p: &mut Painter, keys: &str, right: f32, y: f32) -> f32 {
    let t = p.theme;
    let text = p.layout(keys, theme::TINY, None);
    let cap = Rect::new(right - text.width() - 12.0, y, text.width() + 12.0, 20.0);
    p.bordered(cap, t.surface, 5.0, 1.0, t.border_strong);
    p.text(&text, cap.x + 6.0, cap.y + (cap.h - text.height()) * 0.5, t.text_muted);
    cap.w
}

/// A scrolled view: where it is, where it is going, and how far it can go.
///
/// The wheel moves the target, never past the ends known from the last
/// frame, and the position eases after it: nothing is ever drawn beyond the
/// content and snapped back.
#[derive(Debug, Clone, Copy, Default)]
pub struct Scroll {
    pos: f32,
    target: f32,
    max: f32,
}

impl Scroll {
    /// Takes the keyboard's Page Up and Down for the view in `rect`.
    pub fn page(&mut self, ui: &mut Ui, rect: Rect) {
        let by = ui.paged(rect);
        if by != 0.0 {
            self.target = (self.target + by).clamp(0.0, self.max);
        }
    }

    /// Takes the wheel (when `hovered`) and returns the offset to draw at.
    pub fn update(&mut self, ui: &mut Ui, hovered: bool) -> f32 {
        if hovered && ui.scroll != 0.0 {
            self.target = (self.target + ui.scroll).clamp(0.0, self.max);
        }
        let gap = self.target - self.pos;
        if gap.abs() < 0.5 {
            self.pos = self.target;
        } else {
            self.pos += gap * (1.0 - (-ui.dt * 22.0).exp());
            ui.animating = true;
        }
        self.pos.round()
    }

    /// Tells it how tall the content turned out to be in a view `view` tall.
    pub fn finish(&mut self, ui: &mut Ui, content: f32, view: f32) {
        self.max = (content - view).max(0.0);
        self.target = self.target.min(self.max);
        if self.pos > self.max {
            // Content shrank under the view: draw again where it ends.
            self.pos = self.max;
            ui.animating = true;
        }
    }

    /// Back to the top, at once.
    pub fn reset(&mut self) {
        (self.pos, self.target) = (0.0, 0.0);
    }

    /// A thin bar at the right edge of `area` showing where the view is,
    /// when there is anything to scroll.
    pub fn bar(&self, p: &mut Painter, area: Rect, content: f32) {
        if self.max <= 0.0 {
            return;
        }
        let track = area.h - 16.0;
        // Not `clamp`, which panics where a window too small leaves the track no room.
        let thumb = (track * area.h / content.max(1.0)).max(28.0).min(track.max(0.0));
        let at = area.y + 8.0 + (track - thumb) * (self.pos / self.max).clamp(0.0, 1.0);
        p.rect(Rect::new(area.right() - 7.0, at, 3.0, thumb), fade(p.theme.text_faint, 0.35), 1.5);
    }
}

/// Dims `view` and draws a centred card of at most `size` over it: a modal.
/// Returns the card and whether a click landed outside it.
pub fn modal(p: &mut Painter, ui: &mut Ui, view: Rect, size: (f32, f32), key: &str) -> (Rect, bool) {
    let t = p.theme;
    let appear = ui.appear(id(("modal", key)));
    p.rect(view, fade(t.scrim, appear), 0.0);
    let (w, h) = (size.0.min(view.w - 48.0), size.1.min(view.h - 64.0));
    let card = Rect::new(
        (view.x + (view.w - w) * 0.5).round(),
        (view.y + (view.h - h) * 0.5 + 10.0 * (1.0 - appear)).round(),
        w,
        h,
    );
    p.shadow(Rect::new(card.x, card.y + 16.0, card.w, card.h), fade(t.shadow, appear), theme::RADIUS + 4.0, 48.0);
    p.bordered(card, t.bg, theme::RADIUS + 4.0, 1.0, t.border_strong);
    let outside = ui.released && !card.contains(ui.mouse) && !card.contains(ui.press_pos);
    (card, outside)
}

/// A row of a settings list: a card `rect` with `glyph` on a badge, a
/// title and a line under it, both cut to leave `room` at the right for
/// what the caller draws there.
pub fn row(p: &mut Painter, rect: Rect, glyph: char, title: &str, detail: &str, room: f32) {
    let t = p.theme;
    p.bordered(rect, t.surface, theme::RADIUS, 1.0, t.border);
    let badge = Rect::new(rect.x + 12.0, rect.y + (rect.h - 34.0) * 0.5, 34.0, 34.0);
    p.bordered(badge, t.hover, 9.5, 1.0, t.border_strong);
    icon::draw(p, glyph, (badge.x + 17.0, badge.y + 17.0), 16.0, t.text);
    let width = rect.w - 70.0 - room;
    let mut title = p.layout(title, theme::LABEL, None);
    title.truncate(p.fonts, width);
    let mut detail = p.layout(detail, theme::TINY, None);
    detail.truncate(p.fonts, width);
    p.text(&title, rect.x + 58.0, rect.y + rect.h * 0.5 - 17.0, t.text);
    p.text(&detail, rect.x + 58.0, rect.y + rect.h * 0.5 + 3.0, t.text_faint);
}

/// Equal-width options in one outlined control, the selected one filled.
/// Returns a newly clicked option.
pub fn segmented(p: &mut Painter, ui: &mut Ui, rect: Rect, labels: &[&str], selected: usize) -> Option<usize> {
    let t = p.theme;
    p.bordered(rect, t.surface, theme::RADIUS_SM, 1.0, t.border_strong);
    let w = rect.w / labels.len() as f32;
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let cell = Rect::new((rect.x + i as f32 * w).round(), rect.y, w.round(), rect.h);
        let inner = Rect::new(cell.x + 3.0, cell.y + 3.0, cell.w - 6.0, cell.h - 6.0);
        let hovered = ui.hovered(cell) && i != selected;
        let hover = ui.anim(id(("segment", label, rect.y.to_bits())), hovered);
        if i == selected {
            p.rect(inner, t.active, theme::RADIUS_SM - 1.0);
        } else {
            p.rect(inner, fade(t.hover, hover), theme::RADIUS_SM - 1.0);
        }
        let color = if i == selected { t.text } else { mix(t.text_muted, t.text, hover) };
        p.label_centered(label, theme::LABEL, cell, color);
        if hovered {
            ui.cursor = CursorIcon::Pointer;
            if ui.clicked(cell) {
                clicked = Some(i);
            }
        }
    }
    clicked
}

/// Moves `editor`'s caret one visual line up or down in `layout` (its text
/// as drawn), to the start or end past the first or last line.
pub fn move_line(editor: &mut Editor, layout: &TextLayout, up: bool, select: bool) {
    let (x, y) = layout.caret(editor.cursor());
    let line = layout.line_height();
    let target = if up { y - line * 0.5 } else { y + line * 1.5 };
    let byte = if target < 0.0 {
        0
    } else if target > layout.height() {
        editor.text().len()
    } else {
        layout.hit(x, target)
    };
    editor.set_cursor(byte, select);
}

/// Whether the modifier of the platform's shortcuts is held: Cmd on macOS,
/// Ctrl elsewhere.
#[must_use]
pub fn primary(mods: ModifiersState) -> bool {
    if cfg!(target_os = "macos") { mods.super_key() } else { mods.control_key() }
}

/// What a key press asks of a text, beyond typing in it and moving about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    /// Copy the selection.
    Copy,
    /// Copy the selection and delete it.
    Cut,
    /// Insert the clipboard's text.
    Paste,
    /// Select everything.
    SelectAll,
    /// Take back the last change.
    Undo,
    /// Make the change last undone again.
    Redo,
}

/// The shortcut `key` is while `mods` are held: the platform's
/// shortcuts (with Cmd on macOS, Ctrl elsewhere: A, C, X, V, Z, and Y or
/// Shift+Z to redo), the keys Windows and Linux had before them
/// (Ctrl+Insert, Shift+Insert, Shift+Delete), and a keyboard's own Copy,
/// Cut, Paste, Undo and Redo keys.
#[must_use]
pub fn shortcut(key: &Key, mods: ModifiersState) -> Option<Shortcut> {
    let (primary, shift) = (primary(mods), mods.shift_key());
    let pc = !cfg!(target_os = "macos");
    match key {
        Key::Named(NamedKey::Copy) => Some(Shortcut::Copy),
        Key::Named(NamedKey::Cut) => Some(Shortcut::Cut),
        Key::Named(NamedKey::Paste) => Some(Shortcut::Paste),
        Key::Named(NamedKey::Undo) => Some(Shortcut::Undo),
        Key::Named(NamedKey::Redo) => Some(Shortcut::Redo),
        Key::Named(NamedKey::Insert) if pc && primary && !shift => Some(Shortcut::Copy),
        Key::Named(NamedKey::Insert) if pc && shift && !primary => Some(Shortcut::Paste),
        Key::Named(NamedKey::Delete) if pc && shift && !primary => Some(Shortcut::Cut),
        Key::Character(c) if primary => match c.to_ascii_lowercase().as_str() {
            "a" => Some(Shortcut::SelectAll),
            "c" => Some(Shortcut::Copy),
            "x" => Some(Shortcut::Cut),
            "v" => Some(Shortcut::Paste),
            "z" if shift => Some(Shortcut::Redo),
            "z" => Some(Shortcut::Undo),
            "y" => Some(Shortcut::Redo),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `key` goes back (`false`) or forward (`true`) between pages:
/// Alt+Left and Alt+Right (Cmd+[ and Cmd+] on macOS, where Alt and an
/// arrow move by words), or a keyboard's own Back and Forward keys.
#[must_use]
pub fn travel(key: &Key, mods: ModifiersState) -> Option<bool> {
    let mac = cfg!(target_os = "macos");
    let alt = mods.alt_key() && !mods.control_key() && !mods.shift_key() && !mods.super_key();
    match key {
        Key::Named(NamedKey::BrowserBack) => Some(false),
        Key::Named(NamedKey::BrowserForward) => Some(true),
        Key::Named(NamedKey::ArrowLeft) if !mac && alt => Some(false),
        Key::Named(NamedKey::ArrowRight) if !mac && alt => Some(true),
        Key::Character(c) if mac && mods.super_key() && c == "[" => Some(false),
        Key::Character(c) if mac && mods.super_key() && c == "]" => Some(true),
        _ => None,
    }
}

/// The key a shortcut means on a layout that types no Latin letters: the
/// one a US keyboard has there (`c` for Ctrl+С on a Russian layout), as
/// browsers read it. `None` when what the layout types is ASCII already,
/// which is then the shortcut: Dvorak and AZERTY keep their own places.
#[must_use]
pub fn latin(key: &Key, physical: PhysicalKey) -> Option<Key> {
    let Key::Character(typed) = key else {
        return None;
    };
    if typed.is_empty() || typed.chars().any(|c| c.is_ascii()) {
        return None;
    }
    let PhysicalKey::Code(code) = physical else {
        return None;
    };
    let latin = match code {
        KeyCode::KeyA => "a",
        KeyCode::KeyB => "b",
        KeyCode::KeyC => "c",
        KeyCode::KeyD => "d",
        KeyCode::KeyE => "e",
        KeyCode::KeyF => "f",
        KeyCode::KeyG => "g",
        KeyCode::KeyH => "h",
        KeyCode::KeyI => "i",
        KeyCode::KeyJ => "j",
        KeyCode::KeyK => "k",
        KeyCode::KeyL => "l",
        KeyCode::KeyM => "m",
        KeyCode::KeyN => "n",
        KeyCode::KeyO => "o",
        KeyCode::KeyP => "p",
        KeyCode::KeyQ => "q",
        KeyCode::KeyR => "r",
        KeyCode::KeyS => "s",
        KeyCode::KeyT => "t",
        KeyCode::KeyU => "u",
        KeyCode::KeyV => "v",
        KeyCode::KeyW => "w",
        KeyCode::KeyX => "x",
        KeyCode::KeyY => "y",
        KeyCode::KeyZ => "z",
        KeyCode::Digit0 => "0",
        KeyCode::Minus => "-",
        KeyCode::Equal => "=",
        KeyCode::Comma => ",",
        KeyCode::BracketLeft => "[",
        KeyCode::BracketRight => "]",
        _ => return None,
    };
    Some(Key::Character(latin.into()))
}

/// Applies standard text-editing keys to `editor`. Returns `false` when the
/// key is not an editing key, so the caller may handle it.
///
/// Enter is never handled here; callers decide between submit and newline.
pub fn edit_key(editor: &mut Editor, event: &KeyEvent, mods: ModifiersState, cb: &mut Clipboard) -> bool {
    edit(editor, &event.logical_key, event.text.as_deref(), mods, cb)
}

/// [`edit_key`], by what it reads of the key press: the key and the text
/// it types.
pub fn edit(editor: &mut Editor, key: &Key, text: Option<&str>, mods: ModifiersState, cb: &mut Clipboard) -> bool {
    let mac = cfg!(target_os = "macos");
    let primary = primary(mods);
    let word = if mac { mods.alt_key() } else { mods.control_key() };
    let shift = mods.shift_key();
    // Shift+Delete cuts a selection; with none it deletes, as Delete does.
    let deletes = *key == Key::Named(NamedKey::Delete) && editor.selection().is_empty();
    if let Some(shortcut) = shortcut(key, mods).filter(|_| !deletes) {
        match shortcut {
            Shortcut::SelectAll => editor.select_all(),
            Shortcut::Copy => cb.copy(editor.selected_text()),
            Shortcut::Cut => {
                cb.copy(editor.selected_text());
                editor.insert("");
            }
            Shortcut::Paste => {
                if let Some(text) = cb.paste() {
                    editor.insert(&text);
                }
            }
            Shortcut::Undo => _ = editor.undo(),
            Shortcut::Redo => _ = editor.redo(),
        }
        return true;
    }
    match key {
        Key::Named(NamedKey::Enter) => return false,
        Key::Named(NamedKey::Backspace) => editor.backspace(word),
        Key::Named(NamedKey::Delete) => editor.delete(word),
        Key::Named(NamedKey::ArrowLeft) if mac && primary => editor.home(shift),
        Key::Named(NamedKey::ArrowRight) if mac && primary => editor.end(shift),
        Key::Named(NamedKey::ArrowLeft) => editor.left(word, shift),
        Key::Named(NamedKey::ArrowRight) => editor.right(word, shift),
        Key::Named(NamedKey::Home) => editor.home(shift),
        Key::Named(NamedKey::End) => editor.end(shift),
        _ => match text {
            // Ctrl+Alt is AltGr on Windows/Linux and produces real characters.
            Some(text) if !primary || mods.alt_key() => editor.insert(text),
            _ => return false,
        },
    }
    true
}

#[cfg(test)]
mod tests {
    use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

    use super::{Scroll, Shortcut, Ui, edit, icon, latin, shortcut, travel};
    use crate::clipboard::Clipboard;
    use crate::editor::Editor;
    use crate::paint::Rect;
    use crate::text::{FontId, Fonts, TextLayout};
    use crate::theme;

    #[test]
    fn scrolling_stays_inside_the_content_and_eases() {
        let mut ui = Ui::default();
        let mut scroll = Scroll::default();
        ui.begin(0.016, 0.0);
        scroll.finish(&mut ui, 1000.0, 400.0);
        // A big spin of the wheel cannot go past the end.
        ui.scroll = 5000.0;
        let first = scroll.update(&mut ui, true);
        assert!(first > 0.0 && first < 600.0 && ui.animating, "eases towards the end: {first}");
        ui.scroll = 0.0;
        for _ in 0..200 {
            scroll.update(&mut ui, true);
        }
        assert!((scroll.update(&mut ui, true) - 600.0).abs() < f32::EPSILON);
        // Content that shrinks takes the view with it; the wheel elsewhere is ignored.
        scroll.finish(&mut ui, 500.0, 400.0);
        assert!((scroll.update(&mut ui, false) - 100.0).abs() < f32::EPSILON);
        ui.scroll = -5000.0;
        assert!((scroll.update(&mut ui, false) - 100.0).abs() < f32::EPSILON, "not hovered");
    }

    #[test]
    fn icons_are_square_glyphs_of_the_icon_font() {
        let fonts = Fonts::load();
        // Read from this file, so an icon added later is checked as well.
        let all: Vec<char> = include_str!("ui.rs")
            .lines()
            .filter_map(|line| line.trim().strip_prefix("pub const ")?.split_once(": char = '\\u{")?.1.split_once('}'))
            .filter_map(|(hex, _)| char::from_u32(u32::from_str_radix(hex, 16).ok()?))
            .collect();
        assert!(all.len() >= 37 && all.contains(&icon::X), "the icons are found");
        for glyph in all {
            assert_eq!(fonts.resolve(FontId::ICON, glyph, None).0, FontId::ICON, "{:x}", u32::from(glyph));
            // `icon::draw` centres on the advance: it must be the em.
            let layout = TextLayout::new(&fonts, &glyph.to_string(), theme::icon(16.0), None, 1.0);
            assert!((layout.width() - 16.0).abs() < 0.5, "{:x}: {}", u32::from(glyph), layout.width());
        }
    }

    /// The modifier of the platform's shortcuts.
    const PRIMARY: ModifiersState =
        if cfg!(target_os = "macos") { ModifiersState::SUPER } else { ModifiersState::CONTROL };

    fn letter(c: &str) -> Key {
        Key::Character(c.into())
    }

    #[test]
    fn shortcuts_copy_paste_undo_and_redo() {
        let none = ModifiersState::empty();
        let shift = ModifiersState::SHIFT;
        for (key, mods, expected) in [
            ("c", PRIMARY, Some(Shortcut::Copy)),
            ("C", PRIMARY, Some(Shortcut::Copy)),
            ("x", PRIMARY, Some(Shortcut::Cut)),
            ("v", PRIMARY, Some(Shortcut::Paste)),
            ("a", PRIMARY, Some(Shortcut::SelectAll)),
            ("z", PRIMARY, Some(Shortcut::Undo)),
            ("y", PRIMARY, Some(Shortcut::Redo)),
            ("Z", PRIMARY | shift, Some(Shortcut::Redo)),
            ("c", none, None),
            ("y", shift, None),
            ("k", PRIMARY, None),
        ] {
            assert_eq!(shortcut(&letter(key), mods), expected, "{key} with {mods:?}");
        }
        assert_eq!(shortcut(&Key::Named(NamedKey::Copy), none), Some(Shortcut::Copy), "a keyboard's Copy key");
        if !cfg!(target_os = "macos") {
            let insert = Key::Named(NamedKey::Insert);
            assert_eq!(shortcut(&insert, PRIMARY), Some(Shortcut::Copy));
            assert_eq!(shortcut(&insert, shift), Some(Shortcut::Paste));
            assert_eq!(shortcut(&Key::Named(NamedKey::Delete), shift), Some(Shortcut::Cut));
            assert_eq!(shortcut(&insert, none), None);
        }
    }

    #[test]
    fn shortcuts_are_found_on_layouts_without_latin_letters() {
        let key = |code| PhysicalKey::Code(code);
        // Russian: the C key types a Cyrillic es, the Z key a ya.
        assert_eq!(latin(&letter("с"), key(KeyCode::KeyC)), Some(letter("c")));
        assert_eq!(latin(&letter("Я"), key(KeyCode::KeyZ)), Some(letter("z")));
        assert_eq!(latin(&letter("х"), key(KeyCode::BracketLeft)), Some(letter("[")));
        // A layout that types ASCII keeps its own places: Dvorak's J is on the C key.
        assert_eq!(latin(&letter("j"), key(KeyCode::KeyC)), None);
        assert_eq!(latin(&Key::Named(NamedKey::Enter), key(KeyCode::Enter)), None);
        assert_eq!(latin(&letter("с"), key(KeyCode::F1)), None);
    }

    #[test]
    fn back_and_forward_keys() {
        let (left, right) = (Key::Named(NamedKey::ArrowLeft), Key::Named(NamedKey::ArrowRight));
        assert_eq!(travel(&Key::Named(NamedKey::BrowserBack), ModifiersState::empty()), Some(false));
        assert_eq!(travel(&Key::Named(NamedKey::BrowserForward), ModifiersState::empty()), Some(true));
        assert_eq!(travel(&left, ModifiersState::empty()), None);
        if cfg!(target_os = "macos") {
            assert_eq!(travel(&letter("["), ModifiersState::SUPER), Some(false));
            assert_eq!(travel(&letter("]"), ModifiersState::SUPER), Some(true));
            assert_eq!(travel(&left, ModifiersState::ALT), None, "Alt and an arrow move by words there");
        } else {
            assert_eq!(travel(&left, ModifiersState::ALT), Some(false));
            assert_eq!(travel(&right, ModifiersState::ALT), Some(true));
            assert_eq!(travel(&left, ModifiersState::ALT | ModifiersState::SHIFT), None);
            assert_eq!(travel(&left, ModifiersState::CONTROL), None, "that moves by words");
        }
    }

    #[test]
    fn editing_keys_reach_the_clipboard_and_the_history() {
        let none = ModifiersState::empty();
        let mut cb = Clipboard::default();
        let mut editor = Editor::default();
        for c in ["I", " ", "k", "n", "o", "c", "k"] {
            assert!(edit(&mut editor, &letter(c), Some(c), none, &mut cb));
        }
        // Copying with nothing selected keeps what the clipboard held.
        cb.copy("kept");
        assert!(edit(&mut editor, &letter("c"), None, PRIMARY, &mut cb));
        assert!(edit(&mut editor, &letter("x"), None, PRIMARY, &mut cb));
        assert_eq!((cb.paste().as_deref(), editor.text()), (Some("kept"), "I knock"));
        // Select all, cut, paste twice, then undo and redo it.
        assert!(edit(&mut editor, &letter("a"), None, PRIMARY, &mut cb));
        assert!(edit(&mut editor, &letter("x"), None, PRIMARY, &mut cb));
        assert_eq!((cb.paste().as_deref(), editor.text()), (Some("I knock"), ""));
        assert!(edit(&mut editor, &letter("v"), None, PRIMARY, &mut cb));
        assert!(edit(&mut editor, &letter("v"), None, PRIMARY, &mut cb));
        assert_eq!(editor.text(), "I knockI knock");
        assert!(edit(&mut editor, &letter("z"), None, PRIMARY, &mut cb));
        assert_eq!(editor.text(), "I knock");
        assert!(edit(&mut editor, &letter("y"), None, PRIMARY, &mut cb));
        assert_eq!(editor.text(), "I knockI knock");
        assert!(edit(&mut editor, &letter("z"), None, PRIMARY, &mut cb));
        assert!(edit(&mut editor, &letter("Z"), None, PRIMARY | ModifiersState::SHIFT, &mut cb));
        assert_eq!(editor.text(), "I knockI knock");
        // A shortcut's own text is never typed, and other keys are the caller's.
        assert!(!edit(&mut editor, &letter("k"), Some("k"), PRIMARY, &mut cb));
        assert!(!edit(&mut editor, &Key::Named(NamedKey::Enter), None, none, &mut cb));
        assert_eq!(editor.text(), "I knockI knock");
        if !cfg!(target_os = "macos") {
            // Shift+Delete cuts a selection, and deletes a character without one.
            editor.home(false);
            let delete = Key::Named(NamedKey::Delete);
            assert!(edit(&mut editor, &delete, None, ModifiersState::SHIFT, &mut cb));
            assert_eq!((cb.paste().as_deref(), editor.text()), (Some("I knock"), " knockI knock"));
            editor.select_all();
            assert!(edit(&mut editor, &delete, None, ModifiersState::SHIFT, &mut cb));
            assert_eq!((cb.paste().as_deref(), editor.text()), (Some(" knockI knock"), ""));
        }
    }

    #[test]
    fn page_keys_go_to_the_view_no_overlay_covers() {
        let mut ui = Ui::default();
        let (page, modal) = (Rect::new(0.0, 0.0, 400.0, 600.0), Rect::new(100.0, 100.0, 200.0, 200.0));
        assert!(ui.paged(page).abs() < f32::EPSILON, "no key was pressed");
        ui.page = 1.0;
        ui.blocker = Some(page);
        assert!(ui.paged(page).abs() < f32::EPSILON, "covered: the keys are not its");
        ui.blocker = None;
        assert!((ui.paged(modal) - 170.0).abs() < f32::EPSILON, "most of its height");
        assert!(ui.paged(page).abs() < f32::EPSILON, "taken once");
        // A scrolled view eases to it, never past its end.
        let mut scroll = Scroll::default();
        ui.begin(0.016, 0.0);
        scroll.finish(&mut ui, 1000.0, 600.0);
        ui.page = 2.0;
        scroll.page(&mut ui, page);
        for _ in 0..200 {
            scroll.update(&mut ui, false);
        }
        assert!((scroll.update(&mut ui, false) - 400.0).abs() < f32::EPSILON);
        ui.end();
        assert!(ui.page.abs() < f32::EPSILON);
    }
}
