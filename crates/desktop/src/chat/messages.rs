//! The message list: Markdown replies, prompts, the
//! reasoning block, selection and scrolling.

use std::rc::Rc;
use std::time::{Duration, Instant};

use winit::window::CursorIcon;

use super::stream::MAX_RETRIES;
use openrp_core::{CastMember, Player, Role, Usage};

use super::names::{self, Who};
use super::partner::{draw_intro, intro_height};
use super::tools::{self, Part};
use super::{Chat, Entry, Load, PRIMARY_KEY, ReasoningView, SelPos, Voice, model_name, turns, usage_caption};
use crate::app::Action;
use crate::doc::{Doc, INK_MUTED, INK_TEXT};
use crate::form::FIELD_PAD;
use crate::library::{Kind, LibraryView, portrait};
use crate::look::{Layout, Look};
use crate::paint::{Color, Painter, Rect, fade, mix};
use crate::text::TextLayout;
use crate::theme;
use crate::ui::{ButtonStyle, Ui, button, icon, icon_button, id};

/// Vertical space between messages.
const MESSAGE_GAP: f32 = 20.0;
/// Inner padding of boxed messages and bubbles.
const BOX_PAD: (f32, f32) = (14.0, 11.0);
/// Height of the caption row under a reply.
const META_H: f32 = 30.0;
/// Height of the "Reasoning" toggle above a reply.
const REASONING_ROW: f32 = 30.0;
/// Height of the retry status or Continue button under the messages.
const FOOTER_H: f32 = 44.0;
/// Height of the Save and Cancel row under replies being edited.
const EDIT_BAR: f32 = 46.0;
/// Smallest height of a reply being edited.
const EDIT_MIN_H: f32 = 60.0;
/// Smallest height of a character's bubble being edited.
const BUBBLE_EDIT_MIN_H: f32 = 44.0;
/// Size of a character's portrait beside their bubble.
const AVATAR: f32 = 44.0;
/// Space between a portrait and its bubble.
const AVATAR_GAP: f32 = 14.0;
/// Size of the portrait beside a name on a page set as a novel.
const MARK: f32 = 26.0;
/// How far a novel's text stays in from the column's edge, right of the
/// portraits.
const MARGIN: f32 = 40.0;
/// How much of the column a bubble leaves free on its far side, so who
/// speaks reads from where the bubble stands.
const FAR_SIDE: f32 = 58.0;
/// Height of the name row above a bubble.
const NAME_H: f32 = 24.0;
/// Vertical space between the parts of a story reply.
const PART_GAP: f32 = 16.0;
/// How far a scene card's text stays in from the column's edges.
const SCENE_INSET: f32 = 48.0;
/// Height of a scene card's ornament, above its text.
const SCENE_RULE: f32 = 24.0;
/// How long a frame may take to lay out messages out of view. A long story
/// takes several times as long, which would be felt when it opens and on
/// every frame of a window being resized.
const AHEAD: Duration = Duration::from_millis(4);
/// How far something new rises as it fades in.
const RISE: f32 = 8.0;

/// Where a laid-out document was drawn, for hit-testing after the frame.
struct Target {
    entry: usize,
    doc: usize,
    origin: (f32, f32),
    rect: Rect,
}

/// How far what characters say stays in from the column's left edge.
fn inset(layout: Layout) -> f32 {
    match layout {
        Layout::Bubbles => AVATAR + AVATAR_GAP,
        Layout::Novel => MARGIN,
    }
}

/// Space between a bubble's edge and its text; a novel has no bubbles.
fn padding(layout: Layout) -> (f32, f32) {
    if layout == Layout::Novel { (0.0, 0.0) } else { BOX_PAD }
}

/// The width what someone says is wrapped at, in a column `width` wide.
fn said_wrap(layout: Layout, width: f32) -> f32 {
    let far = if layout == Layout::Bubbles && width > 460.0 { FAR_SIDE } else { 0.0 };
    width - inset(layout) - far - 2.0 * padding(layout).0
}

/// Where the words laid out as `doc` stand, under the name at `(x, y)`: a
/// bubble as wide as they need, at the right for the user (`mine`).
fn bubble(layout: Layout, (x, y): (f32, f32), width: f32, doc: &Doc, mine: bool) -> Rect {
    let pad = padding(layout);
    let y = y + NAME_H;
    let height = doc.height + 2.0 * pad.1;
    if layout == Layout::Novel {
        return Rect::new(x + MARGIN, y, width - MARGIN, height);
    }
    // No wider than the column, but at least a bubble: in a window squeezed
    // to nothing the column is narrower than that.
    let w = (doc.content_width().ceil() + 2.0 * pad.0).min(said_wrap(layout, width) + 2.0 * pad.0).max(56.0);
    let left = if mine { x + width - inset(layout) - w } else { x + inset(layout) };
    Rect::new(left, y, w, height)
}

impl Entry {
    /// What the user said in a story: shown as their character's bubble,
    /// like the cast's.
    fn said(&self, story: bool) -> bool {
        story && self.message.role == Role::User && !self.message.failed
    }

    /// Waiting for the first words of a live reply.
    fn thinking(&self, live: bool) -> bool {
        live && self.display.is_empty()
    }

    /// Whether the reasoning header row is drawn: while a live reply
    /// thinks, and above a finished reply that reasoned.
    fn reasoning_row(&self, live: bool, view: ReasoningView) -> bool {
        view != ReasoningView::Hidden && (self.thinking(live) || !self.message.reasoning.is_empty())
    }

    /// Whether the entry shows as character bubbles and notes.
    fn bubbles(&self) -> bool {
        !self.parts.is_empty() && !self.boxed() && !self.message.compaction
    }

    /// About how high it is in a column `width` wide, without laying it out:
    /// as high as it was last, or as text of its length tends to be.
    fn guess_height(&self, width: f32) -> f32 {
        let written = |calls: &[openrp_core::ToolResult]| calls.iter().map(|r| r.call.arguments.len()).sum::<usize>();
        self.height.unwrap_or_else(|| {
            let letters = self.message.content.len() + written(&self.message.tool_calls);
            let lines = (letters as f32 * 8.0 / width.max(80.0)).ceil();
            lines * 26.0 + NAME_H + 2.0 * BOX_PAD.1
        })
    }

    /// Lays out stale parts at `width`; returns their height.
    fn measure_parts(&mut self, p: &Painter, width: f32, look: Look) -> f32 {
        self.part_docs.truncate(self.parts.len());
        let mut height = 0.0;
        for (k, part) in self.parts.iter().enumerate() {
            let wrap = match part {
                Part::Said { .. } => said_wrap(look.layout, width),
                Part::Scene(_) => width - 2.0 * SCENE_INSET,
                Part::Note(_) => width - inset(look.layout),
            };
            if !self.part_docs.get(k).is_some_and(|(built, doc)| built == part && doc.fits(wrap, p.scale)) {
                let previous = self.part_docs.get_mut(k).map(|(_, doc)| std::mem::take(doc));
                let doc = match part {
                    // While a reply streams, only its last bubble grows.
                    Part::Said { text, .. } => Doc::speech(p.fonts, text, look.prose(), (wrap, p.scale), previous),
                    Part::Scene(scene) => Doc::plain(p.fonts, scene, look.scene(), wrap, p.scale),
                    Part::Note(note) => Doc::plain(p.fonts, note, theme::SMALL, wrap, p.scale),
                };
                if k < self.part_docs.len() {
                    self.part_docs[k] = (part.clone(), doc);
                } else {
                    self.part_docs.push((part.clone(), doc));
                }
            }
            let gap = if k > 0 { PART_GAP } else { 0.0 };
            height += gap + part_height(part, &self.part_docs[k].1, look.layout);
        }
        height
    }

    /// Rebuilds stale documents and returns the entry's height at `width`;
    /// `voice`: how the conversation is told (see [`Voice`]); `caption`:
    /// it ends its reply, so the reply's caption row is under it.
    fn measure(
        &mut self,
        p: &Painter,
        width: f32,
        (live, caption): (bool, bool),
        voice: Voice<'_>,
        (view, look): (ReasoningView, Look),
    ) -> f32 {
        let (story, _, _) = voice;
        // Beside characters, everything stands in line with what they say.
        let indent = if story { inset(look.layout) } else { 0.0 };
        self.refresh_display(live, voice);
        let boxed = self.boxed();
        let summary = self.message.compaction && !boxed;
        let said = self.said(story);
        let wrap = if said {
            said_wrap(look.layout, width)
        } else if boxed {
            width - 2.0 * BOX_PAD.0
        } else if summary {
            width - 14.0
        } else {
            width
        };
        let key = (self.display.len(), boxed);
        let doc_h = if self.bubbles() {
            self.doc = None;
            self.measure_parts(p, width, look)
        } else {
            self.part_docs.clear();
            if self.doc.as_ref().is_none_or(|d| !d.fits(wrap, p.scale)) || self.doc_key != key {
                let previous = self.doc.take();
                self.doc = Some(if self.said(story) {
                    // The user's *actions* are muted, as the characters' are.
                    Doc::speech(p.fonts, &self.display, look.prose(), (wrap, p.scale), previous)
                } else if boxed {
                    Doc::plain(p.fonts, &self.display, theme::BODY, wrap, p.scale)
                } else {
                    Doc::markdown(p.fonts, &self.display, wrap, p.scale, INK_TEXT, previous)
                });
                self.doc_key = key;
            }
            self.doc.as_ref().map_or(0.0, |d| d.height)
        };
        if said {
            return said_height(doc_h, look.layout);
        }
        if boxed {
            return doc_h + 2.0 * BOX_PAD.1;
        }
        if summary {
            let open = !live && self.reasoning_open == Some(true);
            return REASONING_ROW + if open { doc_h + 12.0 } else { 0.0 };
        }

        let mut height = 0.0;
        let thinking = self.thinking(live);
        if self.reasoning_row(live, view) {
            height += REASONING_ROW;
            if self.reasoning_shown(view) {
                let rwrap = width - 14.0 - indent;
                if self.reasoning_doc.as_ref().is_none_or(|d| !d.fits(rwrap, p.scale))
                    || self.reasoning_len != self.message.reasoning.len()
                {
                    let previous = self.reasoning_doc.take();
                    self.reasoning_doc =
                        Some(Doc::markdown(p.fonts, &self.message.reasoning, rwrap, p.scale, INK_MUTED, previous));
                    self.reasoning_len = self.message.reasoning.len();
                }
                height += self.reasoning_doc.as_ref().map_or(0.0, |d| d.height) + 12.0;
            }
        } else if thinking {
            // The bare "thinking" dots.
            height += 18.0;
        }
        if !thinking {
            height += doc_h;
        }
        if !live && caption {
            height += META_H;
        }
        height
    }

    /// A finished step of a reply that shows nothing: a story's round that
    /// only called tools (made someone, remembered something).
    fn silent(&self, live: bool, view: ReasoningView) -> bool {
        let message = &self.message;
        !live
            && message.is_reply()
            && self.display.trim().is_empty()
            && self.parts.is_empty()
            && !self.reasoning_row(false, view)
    }
}

/// Which entries end a reply, under which its caption (model, tokens,
/// cost) is drawn for all its steps: the index of each such entry's first
/// step. A story's reply can take several requests (tool rounds); they read
/// as one reply, with one caption.
fn reply_ends(entries: &[Entry]) -> Vec<Option<usize>> {
    let mut ends = vec![None; entries.len()];
    let mut start = 0;
    for (index, entry) in entries.iter().enumerate() {
        if !entry.message.is_reply() {
            continue;
        }
        if index == 0 || !entries[index - 1].message.is_reply() {
            start = index;
        }
        if entries.get(index + 1).is_none_or(|next| !next.message.is_reply()) {
            ends[index] = Some(start);
        }
    }
    ends
}

impl Chat {
    /// Draws the open conversation's messages in `view`, scrolled, and
    /// handles what the pointer does to them: selecting text, links, and
    /// the buttons under a message.
    pub(super) fn draw_messages(&mut self, p: &mut Painter, ui: &mut Ui, view: Rect, actions: &mut Vec<Action>) {
        let t = p.theme;
        let (x, width) = Self::column(view);
        let copied = self.copied.filter(|(_, _, at)| ui.time - at < 1.5);
        if ui.pressed && !view.contains(ui.mouse) {
            self.selection = None;
        }
        let selection = self.selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let current = self.current;
        let (reasoning_view, look) = (self.reasoning_view, self.look);
        let shown = (reasoning_view, look);
        let models = &self.models;
        // A chat opens with who it is with, atop its messages.
        let intro = self.intro();
        let library = &self.library;
        let Some(conversation) = self.conversations.iter_mut().find(|c| c.id == current) else {
            return;
        };

        match &conversation.load {
            // Reading a file takes milliseconds; a spinner would only flash.
            Load::Summary | Load::Loading => return,
            Load::Failed(message) => {
                let layout = p.layout(message, theme::SMALL, Some(width));
                p.text_centered(&layout, x, view.y + view.h * 0.4, width, t.danger);
                return;
            }
            Load::Loaded if conversation.entries.is_empty() => {
                if let Some(intro) = intro {
                    // Nobody wrote yet: who it is with, in the middle, and an invitation.
                    let height = intro_height(p, width, &intro);
                    let top = (view.y + (view.h - height) * 0.42).max(view.y + 24.0).round();
                    let interactive = ui.hovered(view);
                    let edit = draw_intro(p, ui, (x, top, width), &intro, interactive);
                    let hint = p.layout("Say hello to start the chat.", theme::SMALL, None);
                    let hint_y = top + height - 36.0 + 18.0;
                    p.text(&hint, x + (width - hint.width()) * 0.5, hint_y, t.text_faint);
                    if edit {
                        self.edit_member(0);
                    }
                    return;
                }
                let Some(world) = conversation.world.as_deref().map(|id| self.library.get(Kind::World, id)) else {
                    self.draw_home(p, ui, view, actions);
                    return;
                };
                let path = world.and_then(|w| self.library.picture(w));
                draw_empty(p, view, (world.map_or("A deleted world", |w| w.name.as_str()), path.as_deref()));
                return;
            }
            Load::Loaded => {}
        }
        let live_entry = conversation.stream.as_ref().map(|s| s.entry);
        let story = conversation.roleplay();
        let partner = conversation.chat_partner().map(|m| m.name.clone());
        let partner = partner.as_deref();
        let (cast, player) = (&conversation.cast, conversation.player.as_ref());
        let user = |name: &str| tools::plays_user(cast, player, name);
        let intro_h = intro.as_ref().map_or(0.0, |intro| intro_height(p, width, intro));
        let started = conversation.stream.as_ref().map(|s| s.started);
        // Under the messages: a retry in progress, or the Continue button.
        let retry =
            conversation.retry.as_ref().map(|r| format!("Retrying ({} of {MAX_RETRIES}): {}", r.attempt, r.error));
        let resumable = conversation.resumable();
        let footer_h = if retry.is_some() || resumable { FOOTER_H } else { 0.0 };
        let busy = conversation.busy();

        // Each turn's actions sit under its anchor: entry index -> its turn.
        let mut anchors = vec![None; conversation.entries.len()];
        let ends = reply_ends(&conversation.entries);
        let mut next = 0;
        while next < conversation.entries.len() {
            let turn = turns::turn(&conversation.entries, next);
            anchors[turns::anchor(&conversation.entries, &turn)] = Some(turn.clone());
            next = turn.end.max(next + 1);
        }
        // Replies being edited show a field per character bubble (or one for
        // a reply without characters); the last reply has the buttons.
        let mut edit = self.turn_edit.as_mut().filter(|e| e.conversation == current);
        let slots: Vec<(u64, Option<String>)> =
            edit.as_ref().map_or_default(|e| e.slots.iter().map(|s| (s.entry, s.character.clone())).collect());
        let field_w = |character: &Option<String>| if character.is_some() { width - inset(look.layout) } else { width };
        let mut edit_layouts: Vec<Option<Rc<TextLayout>>> = edit.as_ref().map_or_default(|e| {
            slots
                .iter()
                .enumerate()
                .map(|(k, (_, character))| Some(e.fields.layout(p, k, field_w(character))))
                .collect()
        });
        let field_heights: Vec<f32> = edit_layouts
            .iter()
            .zip(&slots)
            .map(|(layout, (_, character))| {
                let min = if character.is_some() { BUBBLE_EDIT_MIN_H } else { EDIT_MIN_H };
                layout.as_ref().map_or(0.0, |l| l.height() + 2.0 * FIELD_PAD.1).max(min)
            })
            .collect();
        let last_edited = slots.last().map(|s| s.0);
        // An edited reply's height: its fields (under names), then the buttons.
        let edit_height = |id: u64| -> Option<f32> {
            let rows = slots.iter().zip(&field_heights).filter(|((entry, _), _)| *entry == id);
            let rows: Vec<f32> =
                rows.map(|((_, character), field)| field + if character.is_some() { NAME_H } else { 0.0 }).collect();
            let gaps = PART_GAP * rows.len().saturating_sub(1) as f32;
            (!rows.is_empty())
                .then(|| rows.iter().sum::<f32>() + gaps + if last_edited == Some(id) { EDIT_BAR } else { 0.0 })
        };
        // Regenerate sends the last prompt again: there must be one.
        let regen_ok = conversation.entries.iter().any(|e| e.message.role == Role::User);
        // The last prompt's replies, to swipe between: (shown, how many).
        // Or, before anyone wrote, the greetings the story can open with.
        let swipes = conversation
            .swipes()
            .map(|(_, shown, count)| (shown, count))
            .or_else(|| conversation.greetings())
            .filter(|(_, count)| *count > 1);
        let greeting = conversation.greetings().is_some();
        let more = conversation.extendable();
        let player = conversation.player.clone();

        // Everything's height, to know the scroll range. What is laid out for
        // this width is measured (which is quick); the rest counts as high as
        // it last was, or as a guess, until it is laid out below.
        let laid = (width, p.scale, reasoning_view);
        let measure = |index: usize, entry: &mut Entry| {
            let ends = (anchors[index].is_some(), ends[index].is_some());
            let live = live_entry == Some(entry.id);
            entry_height(entry, edit_height(entry.id), ends, p, width, live, (story, partner, &user), shown)
        };
        let entries = &mut conversation.entries;
        let mut stale: Vec<bool> = entries
            .iter()
            .map(|e| e.laid != Some(laid) && live_entry != Some(e.id) && edit_height(e.id).is_none())
            .collect();
        let mut heights: Vec<f32> = entries
            .iter_mut()
            .enumerate()
            .map(|(index, entry)| if stale[index] { entry.guess_height(width) } else { measure(index, entry) })
            .collect();
        let room = |height: f32| if height > 0.0 { height + MESSAGE_GAP } else { 0.0 };
        let above = 24.0 + intro_h;
        let total = |heights: &[f32]| above + footer_h + heights.iter().map(|h| room(*h)).sum::<f32>();
        // First what is in view, and a screen either way, until nothing there
        // is guessed; then the others, latest first, as far as time allows.
        // What stands above the view and turns out higher or lower moves the
        // scroll along, so nothing in view does.
        let started_layout = Instant::now();
        let mut in_view_done = false;
        while stale.contains(&true) && (!in_view_done || started_layout.elapsed() < AHEAD) {
            let at = self.scroll.min((total(&heights) - view.h).max(0.0));
            let (mut shift, mut found, mut bottom) = (0.0, false, total(&heights) - footer_h);
            for index in (0..entries.len()).rev() {
                let was = room(heights[index]);
                let top = bottom - was;
                let near = bottom >= at - view.h && top <= at + 2.0 * view.h;
                let due = if in_view_done { started_layout.elapsed() < AHEAD } else { near };
                if stale[index] && due {
                    heights[index] = measure(index, &mut entries[index]);
                    (stale[index], found) = (false, true);
                    if bottom <= at {
                        shift += room(heights[index]) - was;
                    }
                }
                bottom = top;
            }
            if !in_view_done && found && self.stick_to_bottom {
                self.scroll = f32::MAX;
            }
            if self.scroll < f32::MAX {
                self.scroll += shift;
                self.scroll_target += shift;
                self.bar_drag = self.bar_drag.map(|start| start + shift);
            }
            in_view_done |= !found;
        }
        ui.animating |= stale.contains(&true);
        let content_h = total(&heights);
        let max_scroll = (content_h - view.h).max(0.0);
        if self.scroll >= f32::MAX {
            self.scroll = max_scroll;
        }

        // The wheel over the messages, or Page Up and Down wherever the pointer is.
        let moved = if ui.hovered(view) { ui.scroll } else { 0.0 } + ui.paged(view);
        if moved != 0.0 {
            self.scroll_target = (self.scroll_target + moved).clamp(0.0, max_scroll);
            self.stick_to_bottom = self.scroll_target >= max_scroll - 1.0;
        }
        // Dragging a selection past the edges scrolls (not once the pointer
        // left the window, when it is at `f32::MIN`: hold still).
        if self.dragging && ui.down && ui.mouse.1 > f32::MIN {
            let over = if ui.mouse.1 < view.y {
                ui.mouse.1 - view.y
            } else if ui.mouse.1 > view.bottom() {
                ui.mouse.1 - view.bottom()
            } else {
                0.0
            };
            if over != 0.0 {
                self.scroll_target = (self.scroll_target + over.clamp(-40.0, 40.0) * 0.5).clamp(0.0, max_scroll);
                self.stick_to_bottom = false;
                ui.animating = true;
            }
        }
        // Scrollbar: drag the thumb, or press the track to jump there.
        let thumb_h = (view.h * view.h / content_h).max(32.0);
        let travel = (view.h - thumb_h).max(1.0);
        let track = Rect::new(view.right() - 12.0, view.y, 12.0, view.h);
        if max_scroll > 0.0 && ui.pressed && ui.hovered(track) {
            let thumb_y = view.y + travel * (self.scroll / max_scroll);
            if !(thumb_y..thumb_y + thumb_h).contains(&ui.mouse.1) {
                self.scroll = ((ui.mouse.1 - view.y - thumb_h * 0.5) / travel * max_scroll).clamp(0.0, max_scroll);
            }
            self.bar_drag = Some(self.scroll);
        }
        if let Some(start) = self.bar_drag {
            if !ui.down {
                self.bar_drag = None;
            } else if ui.mouse.1 > f32::MIN {
                // (`f32::MIN` means the pointer left the window: hold still.)
                self.scroll = (start + (ui.mouse.1 - ui.press_pos.1) * max_scroll / travel).clamp(0.0, max_scroll);
                self.scroll_target = self.scroll;
                self.stick_to_bottom = self.scroll >= max_scroll - 1.0;
            }
        }
        if self.stick_to_bottom {
            self.scroll_target = max_scroll;
        }
        self.scroll_target = self.scroll_target.min(max_scroll);
        self.scroll += (self.scroll_target - self.scroll) * (1.0 - (-ui.dt * 18.0).exp());
        if (self.scroll_target - self.scroll).abs() < 0.5 {
            self.scroll = self.scroll_target;
        } else {
            ui.animating = true;
        }

        // Widgets scrolled under the header must not react.
        let in_view = view.contains(ui.mouse) && ui.hovered(view);
        let clip = p.push_clip(view);
        let mut y = view.y + 24.0 - self.scroll.round();
        let mut edit_partner = false;
        if let Some(intro) = intro.as_ref().filter(|_| y + intro_h > view.y) {
            edit_partner = draw_intro(p, ui, (x, y, width), intro, in_view);
        }
        y += intro_h;
        // Of the many messages of a long story, only those in view are read.
        let mut bottom = y;
        let visible: Vec<bool> = heights
            .iter()
            .map(|height| {
                let top = bottom;
                bottom += room(*height);
                *height > 0.0 && top + height >= view.y && top <= view.bottom()
            })
            .collect();
        for (index, start) in ends.iter().enumerate().filter(|(index, _)| visible[*index]) {
            // Steps further up may not have been laid out yet.
            for entry in &mut conversation.entries[start.unwrap_or(index)..index] {
                entry.refresh_display(false, (story, partner, &user));
            }
        }
        // Each visible reply's caption, and what its Copy copies: all its steps.
        let captions: Vec<Option<(Option<String>, String)>> = ends
            .iter()
            .enumerate()
            .map(|(index, start)| {
                let steps = &conversation.entries[(*start).filter(|_| visible[index])?..=index];
                let usage = steps.iter().fold(Usage::default(), |sum, e| sum + e.message.usage);
                let spent = steps.iter().map(|e| e.message.cost).sum();
                let model = steps.iter().rev().find_map(|e| e.message.model.as_deref());
                let caption = model.map(|model| usage_caption(model_name(models, model), usage, spent));
                let shown: Vec<&str> = steps.iter().map(|e| e.display.trim()).filter(|d| !d.is_empty()).collect();
                Some((caption, shown.join("\n\n")))
            })
            .collect();
        let editable: Vec<bool> = anchors
            .iter()
            .zip(&visible)
            .map(|(turn, seen)| {
                turn.as_ref().is_some_and(|turn| *seen && turns::has_editable(&conversation.entries, turn))
            })
            .collect();
        let mut targets = Vec::new();
        let mut effects = Effects::default();
        let entry_count = conversation.entries.len();
        let mut turn_top = y;
        let indent = if story { inset(look.layout) } else { 0.0 };
        // Whom replies took out of the story: their earlier bubbles keep their faces.
        let departed = departed(&conversation.entries);
        for (index, entry) in conversation.entries.iter_mut().enumerate() {
            let live = live_entry == Some(entry.id);
            let editing = edit_height(entry.id);
            let anchor = anchors[index].clone();
            let height = heights[index];
            if height <= 0.0 {
                continue;
            }
            let area = Rect::new(x, y, width, height);
            y += height + MESSAGE_GAP;
            if entry.message.role == Role::User || index == 0 {
                turn_top = area.y;
            }
            if !visible[index] {
                continue;
            }
            // A turn's actions, while it is hovered and nothing is on its
            // way or being edited.
            let turn_hovered = in_view && ui.hovered(Rect::new(x, turn_top, width, area.bottom() - turn_top));
            let actions_for = anchor.filter(|_| !busy && slots.is_empty() && turn_hovered).map(|turn| TurnButtons {
                edit: editable[index],
                regen: turn.end == entry_count && regen_ok,
                more: more && turn.end == entry_count,
                swipes: swipes.filter(|_| turn.end == entry_count),
            });
            let sel = |doc: usize, d: &Doc| selected_range(selection, index, doc, d);
            if editing.is_some() {
                let mut top = area.y;
                for (k, (_, character)) in slots.iter().enumerate().filter(|(_, (id, _))| *id == entry.id) {
                    let field = if let Some(name) = character {
                        // Where the bubble was: under the name, beside the portrait.
                        let people = (&conversation.cast[..], player.as_ref(), library, &departed[..]);
                        speaker(p, people, name, (x, top), width, (look.layout, false, 0.0));
                        Rect::new(x + indent, top + NAME_H, width - indent, field_heights[k])
                    } else {
                        Rect::new(x, top, width, field_heights[k])
                    };
                    if let (Some(edit), Some(layout)) = (edit.as_deref_mut(), edit_layouts[k].take()) {
                        let hint = if character.is_some() {
                            "Empty: they say nothing in this reply"
                        } else {
                            "Empty: this reply is removed"
                        };
                        edit.fields.draw(k, p, ui, field, layout, hint, in_view);
                    }
                    top = field.bottom() + PART_GAP;
                }
                if last_edited == Some(entry.id) {
                    let bar_y = area.bottom() - EDIT_BAR + 10.0;
                    let save = Rect::new(area.right() - 90.0, bar_y, 90.0, 30.0);
                    effects.save_edit |= button(p, ui, save, "Save", ButtonStyle::Primary, in_view);
                    effects.cancel_edit |= button(
                        p,
                        ui,
                        Rect::new(save.x - 96.0, bar_y, 90.0, 30.0),
                        "Cancel",
                        ButtonStyle::Ghost,
                        in_view,
                    );
                    let tip = p.layout(&format!("{PRIMARY_KEY}+Enter to save, Esc to cancel"), theme::TINY, None);
                    p.text(&tip, x, bar_y + (30.0 - tip.height()) * 0.5, t.text_faint);
                }
                continue;
            }
            if entry.boxed() {
                let bottom = area.bottom() - if anchors[index].is_some() { META_H } else { 0.0 };
                let mut boxed = Rect::new(area.x, area.y, area.w, bottom - area.y);
                let mut pad = BOX_PAD;
                let (fill, border, color) = if entry.message.failed {
                    (fade(t.danger, 0.08), fade(t.danger, 0.4), t.danger)
                } else if entry.said(story) {
                    // Their character speaks, from the other side of the page.
                    let name = player.as_ref().map_or("You", |p| p.name.as_str());
                    let people = (&conversation.cast[..], player.as_ref(), library, &departed[..]);
                    let ink = speaker(p, people, name, (x, area.y), width, (look.layout, true, 0.0));
                    pad = padding(look.layout);
                    if let Some(doc) = &entry.doc {
                        boxed = bubble(look.layout, (x, area.y), width, doc, true);
                    }
                    if look.layout == Layout::Bubbles {
                        draw_bubble(p, boxed, ink, true, 1.0);
                    }
                    ([0.0; 4], [0.0; 4], t.text)
                } else {
                    (t.surface, t.border, t.text)
                };
                if border[3] > 0.0 {
                    p.bordered(boxed, fill, theme::RADIUS + 4.0, 1.0, border);
                }
                let origin = (boxed.x + pad.0, boxed.y + pad.1);
                if let Some(doc) = entry.doc.as_mut().filter(|_| !entry.display.is_empty()) {
                    if let Some((a, b)) = sel(1, doc) {
                        doc.draw_selection(p, origin, a, b);
                    }
                    doc.draw(p, ui, origin, color, in_view, None);
                    targets.push(Target {
                        entry: index,
                        doc: 1,
                        origin,
                        rect: Rect::new(origin.0, origin.1, boxed.w - 2.0 * pad.0, doc.height),
                    });
                }
                if let Some(buttons) = &actions_for {
                    let clicked = turn_buttons(p, ui, boxed.right(), bottom + 6.0, buttons).map(|c| (c, index));
                    effects.turn = effects.turn.take().or(clicked);
                }
                continue;
            }

            let mut top = area.y;
            if entry.message.compaction {
                // A summary replaced the messages above for the model; it
                // opens like a reasoning block.
                let open = !live && entry.reasoning_open == Some(true);
                let label = match (live, entry.message.kept) {
                    (true, _) => "Summarising the conversation to free up context",
                    (false, 0) => "Summarised the messages above to free up context",
                    // The latest turns above stay as they are.
                    (false, _) => "Summarised the earlier messages to free up context",
                };
                let row = Toggle { label, expandable: !live, open, pulse: live, key: id(("summary", entry.id)) };
                if toggle_row(p, ui, (x, top), &row, in_view) {
                    entry.reasoning_open = Some(!open);
                    ui.animating = true;
                }
                if let Some(doc) = entry.doc.as_mut().filter(|_| open) {
                    let origin = (x + 14.0, top + REASONING_ROW);
                    p.rect(Rect::new(x, origin.1, 2.0, doc.height), t.border_strong, 1.0);
                    if let Some((a, b)) = sel(1, doc) {
                        doc.draw_selection(p, origin, a, b);
                    }
                    let event = doc.draw(p, ui, origin, t.text_muted, in_view, None);
                    effects.link = effects.link.take().or(event.open_link);
                    targets.push(Target {
                        entry: index,
                        doc: 1,
                        origin,
                        rect: Rect::new(origin.0, origin.1, width - 14.0, doc.height),
                    });
                }
                continue;
            }
            let thinking = entry.thinking(live);
            if entry.reasoning_row(live, reasoning_view) {
                // "Thinking for 4s" while it thinks, "Thought for 12s" after.
                let open = entry.reasoning_shown(reasoning_view);
                let ms = if thinking {
                    started.map_or(0, |s| u64::try_from(s.elapsed().as_millis()).unwrap_or(u64::MAX))
                } else {
                    entry.message.reasoning_ms
                };
                let label = reasoning_label(thinking, ms);
                let row = Toggle {
                    label: &label,
                    expandable: !entry.message.reasoning.is_empty(),
                    open,
                    pulse: thinking,
                    key: id(("reasoning", entry.id)),
                };
                if toggle_row(p, ui, (x + indent, top), &row, in_view) {
                    entry.reasoning_open = Some(!open);
                    ui.animating = true;
                }
                top += REASONING_ROW;
                if let Some(doc) = entry.reasoning_doc.as_mut().filter(|_| open) {
                    let origin = (x + indent + 14.0, top);
                    p.rect(Rect::new(x + indent, top, 2.0, doc.height), t.border_strong, 1.0);
                    if let Some((a, b)) = sel(0, doc) {
                        doc.draw_selection(p, origin, a, b);
                    }
                    let event = doc.draw(p, ui, origin, t.text_muted, in_view, None);
                    effects.link = effects.link.take().or(event.open_link);
                    targets.push(Target {
                        entry: index,
                        doc: 0,
                        origin,
                        rect: Rect::new(origin.0, origin.1, width - 14.0 - indent, doc.height),
                    });
                    top += doc.height + 12.0;
                }
            }

            if thinking {
                if reasoning_view != ReasoningView::Hidden {
                    continue;
                }
                // Bare "thinking" dots when reasoning is hidden.
                for dot in 0..3 {
                    let phase = (ui.time * 5.0 - dot as f32 * 0.7).sin() * 0.5 + 0.5;
                    let dot_rect = Rect::new(x + indent + dot as f32 * 11.0, top + 9.0 - phase * 3.0, 6.0, 6.0);
                    p.rect(dot_rect, fade(t.text_muted, 0.3 + 0.7 * phase), 3.0);
                }
                ui.animating = true;
                continue;
            }
            if entry.bubbles() {
                let column = x + indent;
                // Whoever a live reply is giving voice to right now.
                let speaking = if live {
                    entry.part_docs.iter().rposition(|(part, _)| matches!(part, Part::Said { .. }))
                } else {
                    None
                };
                for (k, (part, doc)) in entry.part_docs.iter_mut().enumerate() {
                    let doc_id = k + 2;
                    if k > 0 {
                        top += PART_GAP;
                    }
                    let height = part_height(part, doc, look.layout);
                    if top > view.bottom() || top + height < view.y {
                        top += height;
                        continue;
                    }
                    // What a live reply adds fades in, rising into place.
                    let appear = if live { ui.appear(id(("part", entry.id, k))) } else { 1.0 };
                    let y = top + (1.0 - appear) * RISE;
                    let (origin, color, rect) = match part {
                        Part::Scene(_) => {
                            // A chapter break: an ornament, then where the story is now.
                            let cx = (x + width * 0.5).round();
                            let rule_y = (y + SCENE_RULE * 0.5 - 3.0).round();
                            let rule = fade(t.border_strong, 0.9);
                            p.rect(Rect::new(cx - 76.0, rule_y + 2.5, 60.0, 1.0), rule, 0.0);
                            p.rect(Rect::new(cx + 16.0, rule_y + 2.5, 60.0, 1.0), rule, 0.0);
                            p.rect(Rect::new(cx - 3.0, rule_y, 6.0, 6.0), fade(t.accent, 0.8), 1.5);
                            let text_w = doc.texts.first().map_or(0.0, |piece| piece.layout.width());
                            let origin = ((cx - text_w * 0.5).round(), y + SCENE_RULE);
                            (origin, t.text_muted, Rect::new(origin.0, origin.1, text_w, doc.height))
                        }
                        Part::Note(note) => {
                            // A change to the story: a dot in the portraits' column,
                            // in the colour of whoever it is about.
                            let mid = doc.texts.first().map_or(8.0, |piece| piece.layout.height() * 0.5);
                            let about = conversation
                                .cast
                                .iter()
                                .find(|m| note.strip_prefix(m.name.as_str()).is_some_and(|rest| rest.starts_with(' ')));
                            let ink = about.map_or(t.border_strong, |m| theme::character_color(&t, &m.name, &m.color));
                            let dot = (indent - AVATAR_GAP) * 0.5;
                            p.rect(Rect::new(x + dot - 3.0, y + mid - 3.0, 6.0, 6.0), ink, 3.0);
                            ((column, y), t.text_faint, Rect::new(column, y, width - indent, doc.height))
                        }
                        Part::Said { character, .. } => {
                            let glow = if speaking == Some(k) {
                                ui.animating = true;
                                (ui.time * 3.0).sin() * 0.5 + 0.5
                            } else {
                                0.0
                            };
                            let people = (&conversation.cast[..], player.as_ref(), library, &departed[..]);
                            let ink = speaker(p, people, character, (x, y), width, (look.layout, false, glow));
                            let bubble = bubble(look.layout, (x, y), width, doc, false);
                            if look.layout == Layout::Bubbles {
                                draw_bubble(p, bubble, ink, false, appear);
                            }
                            let pad = padding(look.layout);
                            let origin = (bubble.x + pad.0, bubble.y + pad.1);
                            let color = fade(t.text, appear);
                            (origin, color, Rect::new(origin.0, origin.1, bubble.w - 2.0 * pad.0, doc.height))
                        }
                    };
                    if let Some((a, b)) = sel(doc_id, doc) {
                        doc.draw_selection(p, origin, a, b);
                    }
                    if in_view && ui.hovered(rect) {
                        ui.cursor = CursorIcon::Text;
                    }
                    let event = doc.draw(p, ui, origin, color, in_view, None);
                    effects.link = effects.link.take().or(event.open_link);
                    targets.push(Target { entry: index, doc: doc_id, origin, rect });
                    top += height;
                }
            } else if let Some(doc) = &mut entry.doc {
                let origin = (x, top);
                if let Some((a, b)) = sel(1, doc) {
                    doc.draw_selection(p, origin, a, b);
                }
                if in_view && ui.hovered(Rect::new(x, top, width, doc.height)) {
                    ui.cursor = CursorIcon::Text;
                }
                let code_copied = copied.and_then(|(id, code, _)| (id == entry.id).then_some(code).flatten());
                let event = doc.draw(p, ui, origin, t.text, in_view, code_copied);
                if let Some(code) = event.copy_code.and_then(|i| doc.code(i).map(|c| (i, c.to_owned()))) {
                    effects.copy = Some((entry.id, Some(code.0), code.1));
                }
                effects.link = effects.link.take().or(event.open_link);
                targets.push(Target { entry: index, doc: 1, origin, rect: Rect::new(x, top, width, doc.height) });
                top += doc.height;
            }

            if live {
                continue;
            }
            // Caption and hover actions under a finished reply.
            let Some((caption, shown)) = &captions[index] else { continue };
            let meta_y = top + 6.0;
            if let Some(text) = caption {
                let caption = p.layout(text, theme::TINY, None);
                p.text(&caption, x + indent, meta_y + (24.0 - caption.height()) * 0.5, t.text_faint);
            }
            // Under the widest bubble's edge.
            let far =
                if story { width - indent - said_wrap(look.layout, width) - 2.0 * padding(look.layout).0 } else { 0.0 };
            let is_copied = copied.is_some_and(|(id, code, _)| id == entry.id && code.is_none());
            let has_copy = !shown.is_empty();
            let reply = Rect::new(x, turn_top, width, area.bottom() - turn_top);
            if has_copy && ((in_view && ui.hovered(reply)) || is_copied) {
                let glyph = if is_copied { icon::CHECK } else { icon::COPY };
                if icon_button(p, ui, Rect::new(area.right() - far - 28.0, meta_y, 28.0, 26.0), glyph, true) {
                    effects.copy = Some((entry.id, None, shown.clone()));
                }
            }
            // The turn's actions, left of Copy (which keeps its place).
            if let Some(buttons) = &actions_for {
                let right = area.right() - far - if has_copy { 30.0 } else { 0.0 };
                effects.turn = effects.turn.take().or(turn_buttons(p, ui, right, meta_y, buttons).map(|c| (c, index)));
            }
        }
        if let Some(status) = &retry {
            // A slow pulse: the run is waiting, not stuck.
            let pulse = (ui.time * 2.6).sin() * 0.5 + 0.5;
            p.rect(Rect::new(x, y + 12.0, 6.0, 6.0), fade(t.accent, 0.4 + 0.6 * pulse), 3.0);
            let text = p.line(status, theme::SMALL, width - 16.0);
            p.text(&text, x + 16.0, y + 15.0 - text.height() * 0.5, t.text_muted);
            ui.animating = true;
        } else if resumable {
            let enabled = in_view || !ui.hovered(Rect::new(x, y, 96.0, 30.0));
            if button(p, ui, Rect::new(x, y, 96.0, 30.0), "Continue", ButtonStyle::Primary, enabled) {
                effects.resume = true;
            }
            let hint = p.line("The reply stopped before it finished.", theme::SMALL, width - 110.0);
            p.text(&hint, x + 110.0, y + (30.0 - hint.height()) * 0.5, t.text_faint);
        }
        p.set_clip(clip);

        // Selection: press to start, drag to extend, double/triple click for
        // a word/paragraph. Shift+click extends an existing selection.
        let hit = |mouse: (f32, f32)| -> Option<SelPos> {
            let target = targets.iter().min_by(|a, b| {
                let gap = |r: Rect| (r.y - mouse.1).max(mouse.1 - r.bottom()).max(0.0);
                gap(a.rect).total_cmp(&gap(b.rect))
            })?;
            let entry = &conversation.entries[target.entry];
            let doc = entry.doc_by_id(target.doc)?;
            let (piece, byte) = doc.hit(mouse.0 - target.origin.0, mouse.1 - target.origin.1)?;
            Some((target.entry, target.doc, piece, byte))
        };
        let on_text = targets.iter().any(|t| t.rect.contains(ui.mouse));
        if ui.pressed && in_view && ui.cursor != CursorIcon::Pointer && self.bar_drag.is_none() {
            match hit(ui.mouse) {
                Some(pos) if on_text || ui.mods.shift_key() => {
                    let entry = &conversation.entries[pos.0];
                    let doc = entry.doc_by_id(pos.1);
                    self.selection = match (ui.clicks, doc) {
                        (2, Some(doc)) => {
                            let word = doc.word((pos.2, pos.3));
                            Some(((pos.0, pos.1, pos.2, word.start), (pos.0, pos.1, pos.2, word.end)))
                        }
                        (clicks, Some(doc)) if clicks >= 3 => {
                            let len = doc.texts.get(pos.2).map_or(0, |p| p.text.len());
                            Some(((pos.0, pos.1, pos.2, 0), (pos.0, pos.1, pos.2, len)))
                        }
                        _ if ui.mods.shift_key() => {
                            self.selection.map(|(anchor, _)| (anchor, pos)).or(Some((pos, pos)))
                        }
                        _ => Some((pos, pos)),
                    };
                    self.dragging = ui.clicks == 1;
                    // One selection at a time: a copy takes this one.
                    self.composer.set_cursor(self.composer.cursor(), false);
                }
                _ => self.selection = None,
            }
        }
        if self.dragging {
            if ui.down {
                if let (Some(pos), Some((anchor, _))) =
                    (hit(ui.mouse).filter(|_| ui.mouse.1 > f32::MIN), self.selection)
                {
                    self.selection = Some((anchor, pos));
                }
            } else {
                self.dragging = false;
            }
        }

        if let Some((id, code, text)) = effects.copy {
            self.copied = Some((id, code, ui.time));
            actions.push(Action::Copy(text));
        }
        if let Some(url) = effects.link {
            actions.push(Action::OpenLink(url));
        }
        if copied.is_some() {
            ui.animating = true;
        }
        if effects.resume {
            self.resume(current, actions);
        }
        if edit_partner {
            self.edit_member(0);
        }
        match effects.turn {
            Some((TurnClick::Edit, index)) => self.edit_turn(index),
            Some((TurnClick::Regen, ..)) => self.regenerate(actions),
            Some((TurnClick::More, ..)) => self.extend(actions),
            Some((TurnClick::Swipe(target), ..)) if greeting => self.swipe_greeting(target, actions),
            Some((TurnClick::Swipe(target), ..)) => self.swipe_to(target, actions),
            Some((TurnClick::Branch, index)) => self.branch(index, actions),
            Some((TurnClick::Delete, index)) => self.delete_turn(index, actions),
            None => {}
        }
        if effects.save_edit {
            self.save_turn_edit(actions);
        } else if effects.cancel_edit {
            self.turn_edit = None;
        }

        if max_scroll > 0.0 {
            // What is further down fades out above the composer.
            if self.scroll < max_scroll - 0.5 {
                let edge = Rect::new(view.x, view.bottom() - 24.0, view.w, 24.0);
                p.gradient(edge, fade(t.bg, 0.0), t.bg, 0.0);
            }
            let thumb_y = view.y + travel * (self.scroll / max_scroll);
            let active = self.bar_drag.is_some() || ui.hovered(track);
            if self.bar_drag.is_some() {
                ui.cursor = CursorIcon::Default;
            }
            let hover = ui.anim(id("scrollbar"), active);
            p.rect(Rect::new(view.right() - 9.0, thumb_y, 6.0, thumb_h), fade(t.text, 0.1 + 0.1 * hover), 3.0);
        }
    }
}

/// The reasoning header: `Thinking` (then `Thinking for 4s`) while a reply
/// thinks, `Thought for 12s` once it answered, or `Reasoning` when the time
/// is unknown (replies saved by older versions).
fn reasoning_label(thinking: bool, ms: u64) -> String {
    let secs = (ms + 500) / 1000;
    let time = if secs < 60 { format!("{}s", secs.max(1)) } else { format!("{}m {}s", secs / 60, secs % 60) };
    match (thinking, ms) {
        (true, 0..1000) => "Thinking".to_owned(),
        (true, _) => format!("Thinking for {time}"),
        (false, 0) => "Reasoning".to_owned(),
        (false, _) => format!("Thought for {time}"),
    }
}

/// Things the message loop asks for once drawing is done.
#[derive(Default)]
struct Effects {
    /// Entry id, code block (or whole message) and the text to copy.
    copy: Option<(u64, Option<usize>, String)>,
    link: Option<String>,
    /// The Continue button was clicked.
    resume: bool,
    /// A turn's button: what, and an entry of the turn.
    turn: Option<(TurnClick, usize)>,
    /// The edited replies' Save or Cancel was clicked.
    save_edit: bool,
    cancel_edit: bool,
}

/// What a turn offers under its last reply.
struct TurnButtons {
    /// It has replies to edit.
    edit: bool,
    /// It is the last turn: its prompt can be sent again.
    regen: bool,
    /// It ends a chat in its character's words: they can say more.
    more: bool,
    /// The last turn's replies (or the greetings) to swipe between:
    /// (shown, how many).
    swipes: Option<(usize, usize)>,
}

/// A turn button that was clicked.
#[derive(Clone, Copy)]
enum TurnClick {
    Edit,
    Regen,
    /// Have a chat's character carry on their last reply.
    More,
    /// Copy the story up to here.
    Branch,
    Delete,
    /// Show this reply (from 0) of the last prompt's.
    Swipe(usize),
}

/// Draws a turn's swipe arrows and its Edit, Regenerate and Delete buttons,
/// ending at `right`, on the row at `y`. Returns the one clicked.
fn turn_buttons(p: &mut Painter, ui: &mut Ui, right: f32, y: f32, buttons: &TurnButtons) -> Option<TurnClick> {
    let mut right = right;
    let mut clicked = None;
    let row = [
        (true, TurnClick::Delete, icon::TRASH),
        (true, TurnClick::Branch, icon::BRANCH),
        (buttons.regen, TurnClick::Regen, icon::REFRESH),
        (buttons.more, TurnClick::More, icon::FORWARD),
        (buttons.edit, TurnClick::Edit, icon::PEN),
    ];
    for (shown, click, glyph) in row {
        if !shown {
            continue;
        }
        right -= 28.0;
        if icon_button(p, ui, Rect::new(right, y, 28.0, 26.0), glyph, true) {
            clicked = Some(click);
        }
        right -= 2.0;
    }
    // ‹ 2/3 › between the replies the last prompt got.
    if let Some((shown, count)) = buttons.swipes {
        let t = p.theme;
        right -= 8.0;
        let next = Rect::new(right - 26.0, y, 26.0, 26.0);
        if icon_button(p, ui, next, icon::CHEVRON_RIGHT, shown + 1 < count) {
            clicked = Some(TurnClick::Swipe(shown + 1));
        }
        let position = p.layout(&format!("{}/{count}", shown + 1), theme::TINY, None);
        let label_x = next.x - 2.0 - position.width();
        p.text(&position, label_x, y + (26.0 - position.height()) * 0.5, t.text_faint);
        let previous = Rect::new(label_x - 28.0, y, 26.0, 26.0);
        if icon_button(p, ui, previous, icon::CHEVRON_LEFT, shown > 0) {
            clicked = Some(TurnClick::Swipe(shown - 1));
        }
    }
    clicked
}

/// Draws the portrait of whoever `name` means in the story (a cast member,
/// the user's character, or someone `departed`, with the library that
/// holds the images) at the top of the column at `(x, top)`, `width` wide,
/// and their name beside it in their colour: their name now, even when the
/// reply used an older or shorter one. Bubbles have the user (`mine`) at
/// the right. `glow` (0 to 1) brightens the ring while they speak. Returns
/// their colour.
fn speaker(
    p: &mut Painter,
    (cast, player, library, departed): (&[CastMember], Option<&Player>, &LibraryView, &[CastMember]),
    name: &str,
    (x, top): (f32, f32),
    width: f32,
    (layout, mine, glow): (Layout, bool, f32),
) -> Color {
    let (shown, image, color) = match names::resolve(cast, player, name) {
        Some(Who::Member(index)) => {
            (cast[index].name.as_str(), cast[index].portrait.as_str(), cast[index].color.as_str())
        }
        Some(Who::Player) => {
            player.map_or((name, "", ""), |p| (p.name.as_str(), p.portrait.as_str(), p.color.as_str()))
        }
        None => match names::resolve(departed, None, name) {
            Some(Who::Member(index)) => {
                let m = &departed[index];
                (m.name.as_str(), m.portrait.as_str(), m.color.as_str())
            }
            _ => (name, "", ""),
        },
    };
    let ink = theme::character_color(&p.theme, shown, color);
    let novel = layout == Layout::Novel;
    let right = mine && !novel;
    let side = if novel { MARK } else { AVATAR };
    let face = Rect::new(if right { x + width - side } else { x }, top, side, side);
    let path = library.portrait_path(image);
    if glow > 0.0 {
        // Light in their colour falls around whoever is speaking.
        p.shadow(face, fade(ink, 0.35 * glow), side * 0.5, 14.0);
    }
    portrait(p, path.as_deref(), (shown, color), face, side * 0.5);
    let gap = if novel { 2.0 } else { 3.0 };
    let ring = Rect::new(face.x - gap, face.y - gap, face.w + 2.0 * gap, face.h + 2.0 * gap);
    p.bordered(ring, [0.0; 4], ring.w * 0.5, 1.5 + glow * 0.5, fade(ink, 0.45 + 0.55 * glow));
    let label = p.line(shown, theme::LABEL, width - 2.0 * inset(layout));
    let left = if right {
        x + width - inset(layout) - 2.0 - label.width()
    } else {
        x + inset(layout) + if novel { 0.0 } else { 2.0 }
    };
    p.text(&label, left, top + (NAME_H - 4.0 - label.height()) * 0.5, ink);
    ink
}

/// The members the replies in `entries` took out of the story for good, as
/// they were then, latest first: their earlier bubbles keep their portrait
/// and colour. Empty (and nothing allocated) in a story nobody left.
fn departed(entries: &[Entry]) -> Vec<CastMember> {
    let removed = entries.iter().rev().filter_map(|e| e.message.change.as_ref()).flat_map(|c| &c.removed);
    removed.map(|(_, member)| member.clone()).collect()
}

/// Draws a speaker's bubble, tinted with their colour `ink` and lit from
/// above; the user's (`mine`) stands out more. `appear` fades it in.
fn draw_bubble(p: &mut Painter, rect: Rect, ink: Color, mine: bool, appear: f32) {
    let t = p.theme;
    let (top, bottom, edge) = if mine { (0.17, 0.1, 0.34) } else { (0.085, 0.035, 0.2) };
    let radius = theme::RADIUS + 5.0;
    p.gradient(rect, fade(mix(t.surface, ink, top), appear), fade(mix(t.surface, ink, bottom), appear), radius);
    p.bordered(rect, [0.0; 4], radius, 1.0, fade(mix(t.border, ink, edge), appear));
}

/// Height of a story reply's `part`, laid out as `doc`: a note's text, a
/// scene card, or a character's name and words beside their portrait.
fn part_height(part: &Part, doc: &Doc, layout: Layout) -> f32 {
    match part {
        Part::Note(_) => doc.height,
        Part::Scene(_) => SCENE_RULE + doc.height + 6.0,
        Part::Said { .. } => said_height(doc.height, layout),
    }
}

/// Height of what someone says, their name included, whose words are
/// `words` tall.
fn said_height(words: f32, layout: Layout) -> f32 {
    let face = if layout == Layout::Novel { MARK } else { AVATAR };
    (NAME_H + words + 2.0 * padding(layout).1).max(face)
}

/// Height of `entry`: `edit_h` while it is being edited, otherwise its
/// laid-out height, plus the actions row when it is a boxed turn anchor;
/// nothing for a step that shows nothing (unless its reply's caption is
/// under it). `caption`: it ends a reply.
#[allow(clippy::too_many_arguments, reason = "layout inputs; a struct would only rename them")]
fn entry_height(
    entry: &mut Entry,
    edit_h: Option<f32>,
    (anchor, caption): (bool, bool),
    p: &Painter,
    width: f32,
    live: bool,
    voice: Voice<'_>,
    shown: (ReasoningView, Look),
) -> f32 {
    if let Some(height) = edit_h {
        return height;
    }
    let mut height = entry.measure(p, width, (live, caption), voice, shown);
    if !caption && entry.silent(live, shown.0) {
        height = 0.0;
    } else if anchor && entry.boxed() {
        height += META_H;
    }
    (entry.laid, entry.height) = (Some((width, p.scale, shown.0)), Some(height));
    height
}

/// A row that opens and closes a block, like "Thought for 12s".
struct Toggle<'a> {
    label: &'a str,
    /// Has something to open; otherwise a dot replaces the chevron.
    expandable: bool,
    open: bool,
    /// Breathes while waiting for the model.
    pulse: bool,
    /// Animation key.
    key: u64,
}

/// Draws `row` at `origin`; returns whether it was clicked.
fn toggle_row(p: &mut Painter, ui: &mut Ui, origin: (f32, f32), row: &Toggle<'_>, interactive: bool) -> bool {
    let t = p.theme;
    let label = p.layout(row.label, theme::SMALL, None);
    let toggle = Rect::new(origin.0 - 6.0, origin.1, label.width() + 34.0, 26.0);
    let hovered = interactive && row.expandable && ui.hovered(toggle);
    let hover = ui.anim(row.key, hovered);
    p.rect(toggle, fade(t.hover, hover), theme::RADIUS_SM);
    let color = if row.pulse {
        ui.animating = true;
        mix(t.text_faint, t.text, ((ui.time * 2.6).sin() * 0.5 + 0.5) * 0.75)
    } else {
        mix(t.text_muted, t.text, hover)
    };
    if row.expandable {
        let glyph = if row.open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT };
        icon::draw(p, glyph, (toggle.x + 12.0, toggle.y + 13.0), 14.0, color);
    } else {
        p.rect(Rect::new(toggle.x + 9.0, toggle.y + 10.0, 6.0, 6.0), color, 3.0);
    }
    p.text(&label, toggle.x + 24.0, toggle.y + (26.0 - label.height()) * 0.5, color);
    if hovered {
        ui.cursor = CursorIcon::Pointer;
        return ui.clicked(toggle);
    }
    false
}

/// The part of `doc` (entry `entry`, document `doc_id`) inside the selection.
fn selected_range(
    selection: Option<(SelPos, SelPos)>,
    entry: usize,
    doc_id: usize,
    doc: &Doc,
) -> Option<((usize, usize), (usize, usize))> {
    let (a, b) = selection?;
    if a == b || (entry, doc_id) < (a.0, a.1) || (entry, doc_id) > (b.0, b.1) {
        return None;
    }
    let from = if (entry, doc_id) == (a.0, a.1) { (a.2, a.3) } else { (0, 0) };
    let to = if (entry, doc_id) == (b.0, b.1) { (b.2, b.3) } else { doc.end() };
    (from != to).then_some((from, to))
}

/// The opening of a story in a world nobody wrote in yet: the world's
/// `name` and picture (at `path`), and how a story begins.
fn draw_empty(p: &mut Painter, view: Rect, (name, path): (&str, Option<&str>)) {
    let t = p.theme;
    let cx = view.x + view.w * 0.5;
    let lift = if path.is_some() { 200.0 } else { 120.0 };
    let top = view.y + (view.h * 0.5 - lift).max(24.0);
    let wrap = Some((view.w - 64.0).min(520.0));
    // The world's picture, large, sets the mood; without one, its initial.
    let side = if path.is_some() { ((view.w - 64.0).min(380.0), 212.0) } else { (88.0, 88.0) };
    let picture = Rect::new((cx - side.0 * 0.5).round(), top, side.0, side.1);
    portrait(p, path, (name, ""), picture, theme::RADIUS + 4.0);
    p.bordered(picture, [0.0; 4], theme::RADIUS + 4.0, 1.0, fade(t.border_strong, 0.7));
    let mut y = picture.bottom() + 22.0;
    let title = p.layout(name, theme::DISPLAY, wrap);
    p.text_centered(&title, cx - title.width() * 0.5, y, title.width(), t.text);
    y += title.height() + 8.0;
    let subtitle = "Your story begins here. Say where you are and who you meet: the characters answer, and anyone not cast yet is created.";
    let subtitle = p.layout(subtitle, theme::SMALL, wrap);
    p.text_centered(&subtitle, cx - subtitle.width() * 0.5, y, subtitle.width(), t.text_muted);
}

#[cfg(test)]
mod tests {
    use openrp_core::{Role, StoredMessage};

    use super::{Entry, reasoning_label, reply_ends};

    #[test]
    fn a_replys_steps_share_one_caption() {
        let entry = |role: Role, failed: bool, compaction: bool| {
            let mut message = StoredMessage::new(role, String::new());
            (message.failed, message.compaction) = (failed, compaction);
            Entry::new(0, message)
        };
        let (user, step) = (|| entry(Role::User, false, false), || entry(Role::Assistant, false, false));
        let entries = [
            user(),
            step(),
            step(),
            step(),
            user(),
            step(),
            entry(Role::Assistant, true, false),
            entry(Role::Assistant, false, true),
            step(),
        ];
        assert_eq!(
            reply_ends(&entries),
            [None, None, None, Some(1), None, Some(5), None, None, Some(8)],
            "the last step of each run, which an error or a summary ends"
        );
    }

    #[test]
    fn reasoning_labels() {
        assert_eq!(reasoning_label(true, 400), "Thinking");
        assert_eq!(reasoning_label(true, 4_200), "Thinking for 4s");
        assert_eq!(reasoning_label(false, 0), "Reasoning");
        assert_eq!(reasoning_label(false, 300), "Thought for 1s");
        assert_eq!(reasoning_label(false, 125_000), "Thought for 2m 5s");
    }
}
