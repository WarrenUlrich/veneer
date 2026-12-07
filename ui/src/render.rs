//! A frame of the UI: each surface (each top-level element of a mounted tree, each window, a
//! select's open list) painted with egui's painter in an egui area of its own, as big as it is, so
//! egui says what the pointer does to each element (and the overlay knows when the pointer is over
//! the UI, keeping it from the game only there), and a text input is egui's own text box.
//!
//! A mounted tree's or a window's layout (taffy's, its text measured by egui) is kept from frame to
//! frame until the tree changes ([`crate::relayout`]), or it's given another size: painting it
//! again is all most frames do.
//!
//! An element's look is its kind's (the theme's) under its style, with its hover and active styles
//! from last frame's pointer (a frame late, unseen, so its text can be laid out once).

use std::{cell::RefCell, collections::HashMap, sync::Arc};

use egui::{
    pos2, text::LayoutJob, vec2, Align2, Color32, Context, Galley, Id as EguiId, Order, Rect, Sense, Stroke, StrokeKind, TextFormat,
    Ui, UiBuilder, Vec2,
};
use serde_json::{json, Value as Json};
use taffy::{AvailableSpace, NodeId, TaffyTree};

use crate::{
    changes, fonts,
    style::{self, Style},
    theme::{self, role},
    Event, Id, Tag, Tree, TREE,
};

/// A window's title bar's height, and its width when its style doesn't say.
const TITLE: f32 = 34.0;
const WINDOW_WIDTH: f32 = 320.0;
const OPTION_HEIGHT: f32 = 28.0;
/// A select's list is at most this tall, and scrolls past it.
const LIST_HEIGHT: f32 = 320.0;
/// Kept between a select's list and the frame's edge.
const LIST_MARGIN: f32 = 8.0;
/// Options a select's list opens downward for, if there's room below for this many (or all).
const LIST_ROWS_BELOW: usize = 5;

thread_local! {
    /// Each surface's layout, by its element (a mount's root, or a window).
    static LAID: RefCell<HashMap<Id, Laid>> = RefCell::default();
}

/// Lays out and paints the UI: each tree mounted by an owner in `mounts` over its rect (each of its
/// top-level elements a surface of its own, placed by its style), and every window, kept within
/// `game`; and keeps what the user does for [`crate::take_events`].
pub fn show(context: &Context, game: Rect, mounts: &[(&str, Rect)]) {
    if !fonts::install(context) {
        return;
    }
    TREE.with_borrow_mut(|tree| {
        let wheel = context.input(|input| input.smooth_scroll_delta.y);
        // A list is drawn over everything, after what's under it, which would take the wheel first.
        let pointer = context.input(|input| input.pointer.hover_pos());
        let over_list = pointer.is_some_and(|at| tree.nodes.values().any(|node| node.state.open && node.state.list.is_some_and(|list| list.contains(at))));
        let (wheel, list_wheel) = if over_list { (0.0, wheel) } else { (wheel, 0.0) };
        let mut surfaces = Surfaces { context, tree, selects: Vec::new(), wheel, list_wheel, kept: HashMap::new() };
        for (owner, rect) in mounts {
            if let Some(root) = surfaces.tree.roots.get(*owner).copied() {
                surfaces.mount(root, *rect);
            }
        }
        let mut windows: Vec<Id> = surfaces.tree.nodes.iter().filter(|(_, node)| node.tag == Tag::Window).map(|(&id, _)| id).collect();
        windows.sort_unstable();
        for (index, window) in windows.into_iter().enumerate() {
            if surfaces.tree.root_of(window).is_some() {
                surfaces.window(window, index, game);
            }
        }
        surfaces.lists(game);
        LAID.set(surfaces.kept);
    });
}

/// What a leaf of the layout is, for its size.
enum Leaf {
    Text(LayoutJob),
    Icon(f32),
    Toggle,
    Slider,
    Input,
    Select(LayoutJob),
    /// A game's element.
    Widget(u16, Id),
}

/// An element (or a run of text) laid out.
struct Item {
    element: Option<Id>,
    node: NodeId,
    children: Vec<Item>,
}

/// A surface's layout, and what it was laid out for: the tree's changes, the room it had (its
/// height infinite when it was as tall as it liked), and the scale.
struct Laid {
    key: (u64, [u32; 2], u32),
    taffy: TaffyTree<Leaf>,
    item: Item,
}

struct Surfaces<'a> {
    context: &'a Context,
    tree: &'a mut Tree,
    /// Each select on screen and where.
    selects: Vec<(Id, Rect)>,
    /// The wheel's turn not yet taken by a scrolling element.
    wheel: f32,
    /// The wheel's turn over an open select's list.
    list_wheel: f32,
    /// The layouts shown this frame, kept for the next.
    kept: HashMap<Id, Laid>,
}

impl Surfaces<'_> {
    /// `id`'s layout with `style` in `width` (and `height`, or as tall as it likes): last frame's
    /// if nothing it depends on changed.
    fn laid(&self, id: Id, style: &Style, width: f32, height: Option<f32>) -> Option<Laid> {
        let key = (changes(), [width.to_bits(), height.unwrap_or(f32::INFINITY).to_bits()], self.context.pixels_per_point().to_bits());
        if let Some(laid) = LAID.with_borrow_mut(|laid| laid.remove(&id)).filter(|laid| laid.key == key) {
            return Some(laid);
        }
        #[cfg(test)]
        tests::BUILDS.set(tests::BUILDS.get() + 1);
        let mut taffy = TaffyTree::new();
        let item = self.build(&mut taffy, id, style, &style::Text::default())?;
        self.layout(&mut taffy, item.node, width, height);
        Some(Laid { key, taffy, item })
    }

    /// The tree mounted at `root` laid over `area`: each of its top-level elements painted in an
    /// area of its own, so the game keeps the pointer everywhere else.
    fn mount(&mut self, root: Id, area: Rect) {
        let mut style = self.style(root);
        style.width = Some(style::Length::Pixels(area.width()));
        style.height = Some(style::Length::Pixels(area.height()));
        let Some(laid) = self.laid(root, &style, area.width(), Some(area.height())) else { return };
        for child in &laid.item.children {
            let (Some(id), Ok(layout)) = (child.element, laid.taffy.layout(child.node)) else { continue };
            let rect = Rect::from_min_size(area.min + vec2(layout.location.x, layout.location.y), vec2(layout.size.width, layout.size.height));
            let interactable = self.style(id).pointer_events.as_deref() != Some("none");
            let surface = egui::Area::new(EguiId::unique(("veneer-surface", id))).fixed_pos(rect.min).order(Order::Middle).constrain(false).interactable(interactable);
            surface.show(self.context, |ui| {
                ui.set_clip_rect(area);
                ui.allocate_rect(rect, Sense::hover());
                self.paint(ui, &laid.taffy, child, area.min.to_vec2(), area, 1.0);
            });
        }
        self.kept.insert(root, laid);
    }

    /// A window: a title bar to drag it by (to collapse it with, and to close it with if JS handles
    /// `close`) over its children, at its place in the game's view.
    fn window(&mut self, id: Id, index: usize, game: Rect) {
        let style = self.style(id);
        let width = match style.width {
            Some(style::Length::Pixels(width)) => width,
            _ => WINDOW_WIDTH,
        };
        let mut body = style.clone();
        body.width = Some(style::Length::Pixels(width));
        body.background = None;
        body.border_width = None;
        body.shadow = None;
        if body.padding.is_none() {
            body.padding = Some(style::Sides::Some(vec![4.0, 12.0, 12.0, 12.0]));
        }
        body.gap = body.gap.or(Some(8.0));
        let Some(laid) = self.laid(id, &body, width, None) else { return };
        let content = laid.taffy.layout(laid.item.node).map_or(0.0, |layout| layout.size.height);
        let Some(node) = self.tree.nodes.get(&id) else { return };
        let (title, closes, owner) = (node.props.title.clone().unwrap_or_default(), node.props.listens.contains("close"), node.owner.clone());
        // Where the user left it and whether it was folded, kept by its owner and title in egui's
        // memory, which outlives the element: a restart, or a reload (the app hands it over).
        let memory = EguiId::unique(("veneer-window-memory", &owner, &title));
        let remembered = match node.state.place {
            None => self.context.data_mut(|data| data.get_persisted::<(egui::Pos2, bool)>(memory)),
            Some(_) => None,
        };
        let collapsed = remembered.map_or(node.state.collapsed, |(_, collapsed)| collapsed);
        let height = if collapsed { TITLE } else { (TITLE + content).min(game.height() - 16.0).max(TITLE) };
        let start = node.state.place.or(remembered.map(|(place, _)| place)).unwrap_or_else(|| {
            let cascade = 28.0 * (index % 8) as f32;
            pos2(node.props.x.map_or(game.left() + 40.0 + cascade, |x| game.left() + x), node.props.y.map_or(game.top() + 60.0 + cascade, |y| game.top() + y))
        });
        let place = clamp_into(Rect::from_min_size(start, vec2(width, height)), game);
        let look = style.look(&style::Text::default());
        let heading = theme::element("title", None).text(&style::Text::default());
        let area = egui::Area::new(EguiId::unique(("veneer-window", id))).fixed_pos(place.min).order(Order::Middle).constrain(false);
        area.show(self.context, |ui| {
            ui.set_clip_rect(place.expand(24.0));
            let painter = ui.painter().clone();
            painter.add(egui::epaint::Shadow { offset: [0, 6], blur: 24, spread: 0, color: Color32::from_black_alpha(110) }.as_shape(place, look.radius));
            painter.rect(place, look.radius, look.background.unwrap_or(role("background")), Stroke::new(look.border.0, look.border.1), StrokeKind::Inside);
            let bar = Rect::from_min_size(place.min, vec2(width, TITLE));
            let dragging = ui.interact(bar, EguiId::unique(("veneer-window-bar", id)), Sense::drag());
            let chevron = Rect::from_center_size(bar.left_center() + vec2(18.0, 0.0), vec2(22.0, 22.0));
            let folding = ui.interact(chevron, EguiId::unique(("veneer-window-collapse", id)), Sense::click());
            if folding.hovered() {
                painter.rect_filled(chevron, 5.0, role("hover"));
            }
            let glyph = fonts::icon(if collapsed { "chevron-right" } else { "chevron-down" }).unwrap_or('>').to_string();
            painter.text(chevron.center(), Align2::CENTER_CENTER, glyph, fonts::icons(14.0), if folding.hovered() { role("text") } else { role("muted") });
            painter.text(bar.left_center() + vec2(34.0, 1.0), Align2::LEFT_CENTER, &title, fonts::text(heading.size, heading.weight, heading.family), heading.color);
            if closes {
                let close = Rect::from_center_size(bar.right_center() - vec2(18.0, 0.0), vec2(22.0, 22.0));
                let response = ui.interact(close, EguiId::unique(("veneer-window-close", id)), Sense::click());
                if response.hovered() {
                    painter.rect_filled(close, 5.0, role("hover"));
                }
                painter.text(close.center(), Align2::CENTER_CENTER, fonts::icon("x").unwrap_or('x').to_string(), fonts::icons(14.0), if response.hovered() { role("text") } else { role("muted") });
                if response.clicked() {
                    self.tree.events.push(Event { owner: owner.clone(), id, name: "close", detail: json!({}) });
                }
            }
            ui.allocate_rect(place, Sense::hover());
            if !collapsed {
                painter.hline(place.x_range(), bar.bottom(), Stroke { width: 1.0, color: role("border") });
                let inside = Rect::from_min_max(pos2(place.left(), bar.bottom()), place.max);
                let scroll = self.tree.nodes.get(&id).map_or(0.0, |node| node.state.scroll);
                self.paint_children(ui, &laid.taffy, &laid.item, inside.min.to_vec2() - vec2(0.0, scroll), inside.shrink2(vec2(1.0, 0.0)), style.opacity());
                self.scroll(id, inside, content - inside.height(), ui);
            }
            let moved = if dragging.dragged() { place.min + dragging.drag_delta() } else { place.min };
            let moved = clamp_into(Rect::from_min_size(moved, place.size()), game).min;
            let collapsed = collapsed ^ folding.clicked();
            if let Some(node) = self.tree.nodes.get_mut(&id) {
                node.state.place = Some(moved);
                node.state.collapsed = collapsed;
            }
            self.context.data_mut(|data| data.insert_persisted(memory, (moved, collapsed)));
        });
        self.kept.insert(id, laid);
    }

    /// The open selects' lists, over everything: below the select while [`LIST_ROWS_BELOW`] fit
    /// there, else on the roomier side, as tall as fits in `area` and [`LIST_HEIGHT`], and scrolled
    /// by the wheel past that.
    fn lists(&mut self, area: Rect) {
        let pressed = self.context.input(|input| input.pointer.any_pressed());
        let pointer = self.context.input(|input| input.pointer.interact_pos());
        let selects = std::mem::take(&mut self.selects);
        // A select not drawn this frame (its drawer folded) has its list shut.
        for (id, node) in self.tree.nodes.iter_mut() {
            if node.state.open && !selects.iter().any(|(shown, _)| shown == id) {
                node.state.open = false;
                node.state.list = None;
            }
        }
        for (id, rect) in selects {
            let Some(node) = self.tree.nodes.get(&id) else { continue };
            if !node.state.open {
                continue;
            }
            let options = node.props.options.clone();
            let (owner, current) = (node.owner.clone(), node.props.value.clone());
            let full = OPTION_HEIGHT * options.len() as f32 + 8.0;
            let below = area.bottom() - LIST_MARGIN - (rect.bottom() + 4.0);
            let above = rect.top() - 4.0 - (area.top() + LIST_MARGIN);
            let enough = OPTION_HEIGHT * options.len().min(LIST_ROWS_BELOW) as f32 + 8.0;
            let downward = below >= enough || below >= above;
            let height = full.min(LIST_HEIGHT).min(if downward { below } else { above }).max(OPTION_HEIGHT + 8.0);
            let top = if downward { rect.bottom() + 4.0 } else { rect.top() - 4.0 - height };
            let list = Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width().max(140.0), height));
            let overflow = (full - height).max(0.0);
            let opening = node.state.list.is_none();
            let mut scroll = node.state.scroll;
            if opening {
                // The current choice in sight, a row above it showing.
                let at = options.iter().position(|(value, _)| *value == current).unwrap_or(0);
                scroll = OPTION_HEIGHT * at.saturating_sub(1) as f32;
            }
            if pointer.is_some_and(|at| list.contains(at)) {
                scroll -= std::mem::take(&mut self.list_wheel);
            }
            let scroll = scroll.clamp(0.0, overflow);
            let inner = list.shrink(1.0);
            let mut chosen = None;
            egui::Area::new(EguiId::unique(("veneer-select-list", id))).fixed_pos(list.min).order(Order::Foreground).constrain(false).show(self.context, |ui| {
                let painter = ui.painter().clone();
                painter.add(egui::epaint::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(100) }.as_shape(list, 8.0));
                painter.rect(list, 8.0, role("surface"), Stroke { width: 1.0, color: role("border") }, StrokeKind::Inside);
                ui.allocate_rect(list, Sense::hover());
                let rows = painter.with_clip_rect(inner);
                for (index, (value, label)) in options.iter().enumerate() {
                    let row = Rect::from_min_size(list.min + vec2(4.0, 4.0 + OPTION_HEIGHT * index as f32 - scroll), vec2(list.width() - 12.0, OPTION_HEIGHT));
                    let shown = row.intersect(inner);
                    if !shown.is_positive() {
                        continue;
                    }
                    let response = ui.interact(shown, EguiId::unique(("veneer-select-option", id, index)), Sense::click());
                    if response.hovered() {
                        rows.rect_filled(row, 5.0, role("hover"));
                    }
                    let color = if *value == current { role("accent") } else { role("text") };
                    rows.text(row.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, label, fonts::text(13.0, 400, fonts::Family::Text), color);
                    if response.clicked() {
                        chosen = Some(value.clone());
                    }
                }
                if overflow > 0.0 {
                    let track = list.shrink2(vec2(0.0, 6.0));
                    let bar = (track.height() * height / full).max(16.0);
                    let thumb_top = track.top() + (track.height() - bar) * scroll / overflow;
                    let hovered = pointer.is_some_and(|at| list.contains(at));
                    painter.rect_filled(Rect::from_min_size(pos2(list.right() - 6.0, thumb_top), vec2(3.0, bar)), 2.0, if hovered { role("faint") } else { role("hover") });
                }
            });
            let outside = pressed && pointer.is_some_and(|at| !list.contains(at) && !rect.contains(at));
            if let Some(node) = self.tree.nodes.get_mut(&id) {
                node.state.scroll = scroll;
                node.state.list = Some(list);
                if let Some(value) = &chosen {
                    node.props.value = value.clone();
                    crate::relayout();
                }
                if chosen.is_some() || outside {
                    node.state.open = false;
                    node.state.list = None;
                }
            }
            if let Some(value) = chosen {
                self.tree.events.push(Event { owner, id, name: "change", detail: json!({ "value": value }) });
            }
        }
    }

    /// An element's style: its kind's look under its own, in its state as last frame left it.
    fn style(&self, id: Id) -> Style {
        let Some(node) = self.tree.nodes.get(&id) else { return Style::default() };
        let kind = match node.tag {
            Tag::Widget(_) => Style::default(),
            tag => theme::element(&tag.name(), node.props.variant.as_deref()),
        };
        kind.over(&node.props.style).state(node.state.hovered, node.state.pressed, node.props.disabled)
    }

    /// The layout of `id` and what's in it; none for an element that isn't shown.
    fn build(&self, taffy: &mut TaffyTree<Leaf>, id: Id, style: &Style, inherited: &style::Text) -> Option<Item> {
        let node = self.tree.nodes.get(&id)?;
        if style.hidden() {
            return None;
        }
        let text = style.text(inherited);
        let leaf = |taffy: &mut TaffyTree<Leaf>, leaf: Leaf| taffy.new_leaf_with_context(style.layout(), leaf).ok();
        let node_id = match node.tag {
            Tag::Text => {
                let mut job = LayoutJob::default();
                self.append(&mut job, id, &text);
                leaf(taffy, Leaf::Text(job))?
            }
            Tag::TextNode => {
                let mut job = LayoutJob::default();
                job.append(&node.text, 0.0, format(&text));
                leaf(taffy, Leaf::Text(job))?
            }
            Tag::Icon => leaf(taffy, Leaf::Icon(node.props.size.or(style.font_size).unwrap_or(16.0)))?,
            Tag::Toggle => leaf(taffy, Leaf::Toggle)?,
            Tag::Slider => leaf(taffy, Leaf::Slider)?,
            Tag::Input => leaf(taffy, Leaf::Input)?,
            Tag::Select => {
                let label = node.props.options.iter().find(|(value, _)| *value == node.props.value).map_or("", |(_, label)| label.as_str());
                let mut job = LayoutJob::default();
                job.append(label, 0.0, format(&text));
                leaf(taffy, Leaf::Select(job))?
            }
            Tag::Widget(index) => leaf(taffy, Leaf::Widget(index, id))?,
            _ => {
                let children = self.children(taffy, id, &text);
                let nodes: Vec<NodeId> = children.iter().map(|child| child.node).collect();
                let node_id = taffy.new_with_children(style.layout(), &nodes).ok()?;
                return Some(Item { element: Some(id), node: node_id, children });
            }
        };
        Some(Item { element: Some(id), node: node_id, children: Vec::new() })
    }

    /// The layout of an element's children: a run of text pieces is one leaf; windows aren't here
    /// (they float); a `panel` holds its owner's tree.
    fn children(&self, taffy: &mut TaffyTree<Leaf>, id: Id, text: &style::Text) -> Vec<Item> {
        let Some(node) = self.tree.nodes.get(&id) else { return Vec::new() };
        let ids: Vec<Id> = match (node.tag, &node.props.of) {
            (Tag::Panel, Some(owner)) => self.tree.roots.get(owner).and_then(|root| self.tree.nodes.get(root)).map(|root| root.children.clone()).unwrap_or_default(),
            _ => node.children.clone(),
        };
        let mut items = Vec::new();
        let mut run: Option<LayoutJob> = None;
        let flush = |taffy: &mut TaffyTree<Leaf>, run: &mut Option<LayoutJob>, items: &mut Vec<Item>| {
            if let Some(job) = run.take() {
                if let Ok(node) = taffy.new_leaf_with_context(taffy::Style::default(), Leaf::Text(job)) {
                    items.push(Item { element: None, node, children: Vec::new() });
                }
            }
        };
        for child in ids {
            let Some(node) = self.tree.nodes.get(&child) else { continue };
            match node.tag {
                Tag::TextNode if !node.text.is_empty() => run.get_or_insert_with(LayoutJob::default).append(&node.text, 0.0, format(text)),
                Tag::TextNode | Tag::Window => {}
                _ => {
                    flush(taffy, &mut run, &mut items);
                    let style = self.style(child);
                    items.extend(self.build(taffy, child, &style, text));
                }
            }
        }
        flush(taffy, &mut run, &mut items);
        items
    }

    /// The text in `id`, each piece in its nearest `text`'s style.
    fn append(&self, job: &mut LayoutJob, id: Id, text: &style::Text) {
        let Some(node) = self.tree.nodes.get(&id) else { return };
        for &child in &node.children {
            let Some(child_node) = self.tree.nodes.get(&child) else { continue };
            match child_node.tag {
                Tag::TextNode => job.append(&child_node.text, 0.0, format(text)),
                Tag::Text => self.append(job, child, &self.style(child).text(text)),
                _ => {}
            }
        }
    }

    fn layout(&self, taffy: &mut TaffyTree<Leaf>, root: NodeId, width: f32, height: Option<f32>) {
        let space = taffy::Size { width: AvailableSpace::Definite(width), height: height.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite) };
        let (context, tree) = (self.context, &*self.tree);
        let _ = taffy.compute_layout_with_measure(root, space, |inputs, _, leaf, style| {
            taffy::compute_leaf_layout(inputs, style, |_, _| 0.0, |known, available| measure(context, tree, leaf.as_deref(), known, available))
        });
    }

    /// Paints `item` and what's in it, its parent's corner at `origin`, within `clip`, at its
    /// parents' `opacity`.
    fn paint(&mut self, ui: &mut Ui, taffy: &TaffyTree<Leaf>, item: &Item, origin: Vec2, clip: Rect, opacity: f32) {
        let Ok(layout) = taffy.layout(item.node) else { return };
        let rect = Rect::from_min_size(pos2(origin.x + layout.location.x, origin.y + layout.location.y), vec2(layout.size.width, layout.size.height));
        let content = Rect::from_min_max(
            rect.min + vec2(layout.padding.left + layout.border.left, layout.padding.top + layout.border.top),
            rect.max - vec2(layout.padding.right + layout.border.right, layout.padding.bottom + layout.border.bottom),
        );
        if !rect.intersects(clip) {
            return;
        }
        let Some(id) = item.element else {
            // A run of text.
            if let Some(Leaf::Text(job)) = taffy.get_node_context(item.node) {
                let galley = galley(self.context, job, rect.width());
                let mut painter = ui.painter().with_clip_rect(clip);
                painter.multiply_opacity(opacity);
                painter.galley(rect.min, galley, role("text"));
            }
            return;
        };
        let Some(node) = self.tree.nodes.get(&id) else { return };
        let (tag, owner, disabled) = (node.tag, node.owner.clone(), node.props.disabled);
        let style = self.style(id);
        let look = style.look(&style::Text::default());
        let opacity = opacity * style.opacity();
        let mut painter = ui.painter().with_clip_rect(clip);
        painter.multiply_opacity(opacity);
        // What the pointer does to it.
        let listens_click = node.props.listens.contains("click");
        let sense = match tag {
            Tag::Button | Tag::Toggle | Tag::Select => Sense::click(),
            Tag::Slider => Sense::click_and_drag(),
            _ if listens_click => Sense::click(),
            _ => Sense::hover(),
        };
        let interactive = !matches!(tag, Tag::Root | Tag::View | Tag::Text | Tag::Icon | Tag::Panel | Tag::Input | Tag::Widget(_)) || listens_click || style.has_variants() || node.props.tooltip.is_some();
        let tooltip = node.props.tooltip.clone();
        let response = interactive.then(|| ui.interact(rect.intersect(clip), EguiId::unique(("veneer-element", id)), if disabled { Sense::hover() } else { sense }));
        if look.shadow {
            painter.add(egui::epaint::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(90) }.as_shape(rect, look.radius));
        }
        if look.background.is_some() || look.border.0 > 0.0 {
            painter.rect(rect, look.radius, look.background.unwrap_or(Color32::TRANSPARENT), Stroke::new(look.border.0, look.border.1), StrokeKind::Inside);
        }
        let text = look.text;
        match tag {
            Tag::Text => {
                if let Some(Leaf::Text(job)) = taffy.get_node_context(item.node) {
                    painter.galley(content.min, galley(self.context, job, content.width()), text.color);
                }
            }
            Tag::Icon => {
                let glyph = node.props.name.as_deref().and_then(fonts::icon).unwrap_or('?');
                painter.text(content.center(), Align2::CENTER_CENTER, glyph.to_string(), fonts::icons(content.height().max(1.0)), text.color);
            }
            Tag::Widget(index) => {
                if let Some(widget) = crate::widget(index) {
                    widget.paint(&painter, content, &node.props);
                }
            }
            Tag::Toggle => self.toggle(&painter, content, id, &owner, response.as_ref()),
            Tag::Slider => self.slider(&painter, content, id, &owner, response.as_ref()),
            Tag::Select => {
                if let Some(Leaf::Select(job)) = taffy.get_node_context(item.node) {
                    let label = galley(self.context, job, f32::INFINITY);
                    painter.galley(pos2(content.left(), content.center().y - label.size().y / 2.0), label, text.color);
                }
                let chevron = fonts::icon("chevron-down").unwrap_or('v').to_string();
                painter.text(content.right_center(), Align2::RIGHT_CENTER, chevron, fonts::icons(14.0), role("muted"));
                self.selects.push((id, rect));
                if response.as_ref().is_some_and(|response| response.clicked()) {
                    if let Some(node) = self.tree.nodes.get_mut(&id) {
                        node.state.open = !node.state.open;
                        node.state.list = None;
                    }
                }
            }
            Tag::Input => self.input(ui, content, clip, id, &owner, &text, rect, opacity),
            _ => {}
        }
        if let Some(response) = &response {
            if (tag == Tag::Button || listens_click) && response.clicked() {
                self.tree.events.push(Event { owner: owner.clone(), id, name: "click", detail: json!({}) });
            }
            if let Some(node) = self.tree.nodes.get_mut(&id) {
                // Over it or anything in it, as CSS's :hover: egui's own hover stops at the
                // topmost interactive widget.
                let (hovered, pressed) = (response.contains_pointer(), response.is_pointer_button_down_on());
                if (hovered, pressed) != (node.state.hovered, node.state.pressed) && style.has_variants() {
                    crate::relayout();
                }
                (node.state.hovered, node.state.pressed) = (hovered, pressed);
            }
            if let Some(tooltip) = tooltip {
                response.clone().on_hover_text(tooltip);
            }
        }
        if !item.children.is_empty() {
            let scrolls = style.scrolls();
            let inner = if style.clips() { clip.intersect(rect) } else { clip };
            let scroll = if scrolls { self.tree.nodes.get(&id).map_or(0.0, |node| node.state.scroll) } else { 0.0 };
            self.paint_children(ui, taffy, item, rect.min.to_vec2() - vec2(0.0, scroll), inner, opacity);
            if scrolls {
                let bottom = item.children.iter().filter_map(|child| taffy.layout(child.node).ok()).map(|child| child.location.y + child.size.height).fold(0.0, f32::max);
                self.scroll(id, rect, bottom + layout.padding.bottom - rect.height(), ui);
            }
        }
    }

    fn paint_children(&mut self, ui: &mut Ui, taffy: &TaffyTree<Leaf>, item: &Item, origin: Vec2, clip: Rect, opacity: f32) {
        for child in &item.children {
            self.paint(ui, taffy, child, origin, clip, opacity);
        }
    }

    /// Scrolls `id` by the wheel while the pointer's over `rect`, up to `overflow`; and its bar.
    fn scroll(&mut self, id: Id, rect: Rect, overflow: f32, ui: &mut Ui) {
        let overflow = overflow.max(0.0);
        let hovered = ui.rect_contains_pointer(rect);
        let Some(node) = self.tree.nodes.get_mut(&id) else { return };
        if hovered && self.wheel != 0.0 && overflow > 0.0 {
            node.state.scroll -= self.wheel;
            self.wheel = 0.0;
        }
        node.state.scroll = node.state.scroll.clamp(0.0, overflow);
        if overflow > 0.0 {
            let shown = rect.height() / (rect.height() + overflow);
            let bar = rect.height() * shown;
            let top = rect.top() + (rect.height() - bar) * node.state.scroll / overflow;
            let thumb = Rect::from_min_size(pos2(rect.right() - 5.0, top + 2.0), vec2(3.0, (bar - 4.0).max(12.0)));
            ui.painter().rect_filled(thumb, 2.0, if hovered { role("faint") } else { role("hover") });
        }
    }

    fn toggle(&mut self, painter: &egui::Painter, rect: Rect, id: Id, owner: &str, response: Option<&egui::Response>) {
        let Some(node) = self.tree.nodes.get_mut(&id) else { return };
        if response.is_some_and(|response| response.clicked()) {
            node.props.checked = !node.props.checked;
            self.tree.events.push(Event { owner: owner.to_owned(), id, name: "change", detail: json!({ "checked": node.props.checked }) });
        }
        let on = self.tree.nodes.get(&id).is_some_and(|node| node.props.checked);
        let track = Rect::from_center_size(rect.center(), vec2(34.0, 20.0));
        let hovered = response.is_some_and(|response| response.hovered());
        let color = match (on, hovered) {
            (true, true) => role("accentHover"),
            (true, false) => role("accent"),
            (false, true) => role("trackHover"),
            (false, false) => role("track"),
        };
        painter.rect_filled(track, 10.0, color);
        let knob = if on { track.right() - 10.0 } else { track.left() + 10.0 };
        painter.circle_filled(pos2(knob, track.center().y), 7.0, Color32::WHITE);
    }

    fn slider(&mut self, painter: &egui::Painter, rect: Rect, id: Id, owner: &str, response: Option<&egui::Response>) {
        let Some(node) = self.tree.nodes.get_mut(&id) else { return };
        let (min, max) = (node.props.min, node.props.max.max(node.props.min + f64::EPSILON));
        let track = Rect::from_center_size(rect.center(), vec2(rect.width() - 14.0, 4.0));
        if let Some(at) = response.filter(|response| response.dragged() || response.clicked()).and_then(|response| response.interact_pointer_pos()) {
            let fraction = f64::from(((at.x - track.left()) / track.width()).clamp(0.0, 1.0));
            let mut value = min + fraction * (max - min);
            if let Some(step) = node.props.step.filter(|step| *step > 0.0) {
                value = (min + ((value - min) / step).round() * step).clamp(min, max);
            }
            if node.props.value.as_f64() != Some(value) {
                node.props.value = json!(value);
                self.tree.events.push(Event { owner: owner.to_owned(), id, name: "change", detail: json!({ "value": value }) });
            }
        }
        let value = self.tree.nodes.get(&id).and_then(|node| node.props.value.as_f64()).unwrap_or(min);
        let fraction = (((value - min) / (max - min)).clamp(0.0, 1.0)) as f32;
        let at = track.left() + track.width() * fraction;
        painter.rect_filled(track, 2.0, role("track"));
        painter.rect_filled(Rect::from_min_max(track.min, pos2(at, track.max.y)), 2.0, role("accent"));
        let hovered = response.is_some_and(|response| response.hovered() || response.dragged());
        painter.circle_filled(pos2(at, track.center().y), if hovered { 8.0 } else { 7.0 }, Color32::WHITE);
    }

    /// A text input: egui's text box over the element, the text kept while it's typed in.
    #[allow(clippy::too_many_arguments)]
    fn input(&mut self, ui: &mut Ui, content: Rect, clip: Rect, id: Id, owner: &str, text: &style::Text, outline: Rect, opacity: f32) {
        let Some(node) = self.tree.nodes.get_mut(&id) else { return };
        let mut value = node.state.edit.clone().unwrap_or_else(|| match &node.props.value {
            Json::String(text) => text.clone(),
            Json::Null => String::new(),
            other => other.to_string(),
        });
        let hint = node.props.placeholder.clone().unwrap_or_default();
        let disabled = node.props.disabled;
        let mut edit = egui::TextEdit::singleline(&mut value)
            .password(node.props.password)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .font(fonts::text(text.size, text.weight, text.family))
            .text_color(text.color)
            .hint_text(egui::RichText::new(hint).color(role("faint")))
            .desired_width(content.width())
            .align(Align2::LEFT_CENTER)
            .id(EguiId::unique(("veneer-input", id)));
        if disabled {
            edit = edit.interactive(false);
        }
        let response = ui.scope_builder(UiBuilder::new().max_rect(content), |ui| {
            ui.set_clip_rect(clip.intersect(content.expand(1.0)));
            ui.multiply_opacity(opacity);
            ui.put(content, edit)
        });
        let response = response.inner;
        let focused = response.has_focus();
        if focused {
            ui.painter().with_clip_rect(clip).rect_stroke(outline, 6.0, Stroke { width: 1.0, color: role("accent") }, StrokeKind::Inside);
        }
        let entered = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let Some(node) = self.tree.nodes.get_mut(&id) else { return };
        if response.changed() {
            node.props.value = Json::String(value.clone());
            self.tree.events.push(Event { owner: owner.to_owned(), id, name: "input", detail: json!({ "value": value }) });
        }
        if entered {
            self.tree.events.push(Event { owner: owner.to_owned(), id, name: "submit", detail: json!({ "value": value }) });
        }
        let Some(node) = self.tree.nodes.get_mut(&id) else { return };
        node.state.edit = focused.then_some(value);
    }
}

fn format(text: &style::Text) -> TextFormat {
    TextFormat { font_id: fonts::text(text.size, text.weight, text.family), color: text.color, extra_letter_spacing: text.spacing, ..TextFormat::default() }
}

fn galley(context: &Context, job: &LayoutJob, width: f32) -> Arc<Galley> {
    let mut job = job.clone();
    job.wrap.max_width = width + 0.5;
    context.fonts_mut(|fonts| fonts.layout_job(job))
}

/// A leaf's size, `known` as taffy knows it and wrapping into the width `available`.
fn measure(context: &Context, tree: &Tree, leaf: Option<&Leaf>, known: taffy::Size<Option<f32>>, available: taffy::Size<AvailableSpace>) -> taffy::Size<f32> {
    let room = known.width.unwrap_or(match available.width {
        AvailableSpace::Definite(width) => width,
        AvailableSpace::MinContent => 0.0,
        AvailableSpace::MaxContent => f32::INFINITY,
    });
    let size = |width: f32, height: f32| taffy::Size { width: known.width.unwrap_or(width), height: known.height.unwrap_or(height) };
    match leaf {
        Some(Leaf::Text(job)) => {
            let galley = galley(context, job, room);
            size(galley.size().x.ceil(), galley.size().y.ceil())
        }
        Some(Leaf::Icon(icon)) => size(*icon, *icon),
        Some(Leaf::Toggle) => size(34.0, 20.0),
        Some(Leaf::Slider) => size(if room.is_finite() { room } else { 140.0 }, 20.0),
        Some(Leaf::Input) => size(if room.is_finite() { room.min(400.0) } else { 160.0 }, 16.0),
        Some(Leaf::Select(job)) => size(galley(context, job, f32::INFINITY).size().x.ceil() + 22.0, 16.0),
        Some(Leaf::Widget(index, id)) => match (crate::widget(*index), tree.nodes.get(id)) {
            (Some(widget), Some(node)) => {
                let natural = widget.measure(context, &node.props, [known.width, known.height], room);
                size(natural.x, natural.y)
            }
            _ => size(0.0, 0.0),
        },
        None => size(0.0, 0.0),
    }
}

/// `rect` moved into `area` as far as it fits.
fn clamp_into(rect: Rect, area: Rect) -> Rect {
    let x = rect.left().clamp(area.left(), (area.right() - rect.width()).max(area.left()));
    let y = rect.top().clamp(area.top(), (area.bottom() - rect.height()).max(area.top()));
    Rect::from_min_size(pos2(x, y), rect.size())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use egui::Pos2;
    use js::{Function, Runtime, RuntimeOptions};

    use super::*;

    thread_local! {
        pub(super) static BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    fn frame(context: &Context, mounts: &[(&str, Rect)], events: Vec<egui::Event>) {
        let area = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0));
        let mut output = context.run_ui(egui::RawInput { screen_rect: Some(area), events, ..Default::default() }, |ui| show(ui.ctx(), Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 720.0)), mounts));
        output.textures_delta.clear();
    }

    fn texts(owner: &str) -> Vec<String> {
        TREE.with_borrow(|tree| tree.nodes.values().filter(|node| node.owner == owner && node.tag == Tag::TextNode && !node.text.is_empty()).map(|node| node.text.clone()).collect())
    }

    /// A runtime named `owner` with the UI's JS, a host's `ui/host` and an empty kit, and `code` as
    /// `panel.tsx`, its `Panel` mounted.
    fn mounted(owner: &str, code: &str) -> Runtime {
        let host = "const kept = {};\nexport const log = (text) => { throw new Error(text); };\nexport const get = (key) => kept[key];\nexport const set = (key, value) => { kept[key] = value; };\n";
        let mut sources = crate::modules("app");
        sources.extend([("app/ui/host".to_owned(), host.to_owned()), ("app/ui/kit".to_owned(), "export {};\n".to_owned()), ("panel.tsx".to_owned(), code.to_owned())]);
        let mut runtime = Runtime::new(RuntimeOptions { api: "app", name: owner.to_owned(), namespaces: vec![crate::NAMESPACE], sources, root: None, heap_limit: 64 << 20 }).unwrap();
        runtime.evaluate("main", "import { mount } from \"app/ui\";\nimport { Panel } from \"panel.tsx\";\nmount(Panel);\n").unwrap();
        runtime
    }

    #[test]
    fn a_tsx_panel_mounts_and_its_handlers_change_it() {
        let code = "import { createSignal, For, stored } from \"app/ui\";\n\
            export function Panel() {\n\
              const [count, setCount] = stored(\"count\", 0);\n\
              const [names] = createSignal([\"oak\", \"willow\"]);\n\
              return <view style={{ padding: 8, gap: 4 }}>\n\
                <text>Chopped {count()}</text>\n\
                <For each={names()}>{(name) => <text>{name}</text>}</For>\n\
                <button onClick={() => setCount((n) => n + 1)}>Chop</button>\n\
              </view>;\n\
            }\n";
        let mut runtime = mounted("tsx-test", code);
        let context = Context::default();
        let panel = [("tsx-test", Rect::from_min_size(pos2(1000.0, 0.0), vec2(280.0, 720.0)))];
        for _ in 0..3 {
            frame(&context, &panel, Vec::new());
        }
        let shown = texts("tsx-test");
        for text in ["Chopped ", "0", "oak", "willow", "Chop"] {
            assert!(shown.iter().any(|shown| shown == text), "{text:?} isn't shown: {shown:?}");
        }
        let button = TREE.with_borrow(|tree| tree.nodes.iter().find(|(_, node)| node.tag == Tag::Button).map(|(&id, _)| id)).unwrap();
        let at = LAID.with_borrow(|laid| laid.values().next().map(|laid| laid.key));
        assert!(at.is_some(), "the panel's layout is kept");
        runtime.with(|ctx| ctx.globals().get::<_, Function>(crate::EVENT).unwrap().call::<_, ()>((button.to_string(), "click", "{}")).unwrap());
        runtime.poll().unwrap();
        assert!(texts("tsx-test").iter().any(|text| text == "1"), "{:?}", texts("tsx-test"));
        crate::retain(&[]);
    }

    #[test]
    fn layouts_are_kept_until_the_tree_changes_or_the_pointer_restyles() {
        let (_, view, piece) = crate::tests::sample("kept-test", "Divines: 5");
        let button = TREE.with_borrow_mut(|tree| {
            let button = tree.create("kept-test".into(), Tag::Button, String::new());
            let label = tree.create("kept-test".into(), Tag::TextNode, "+1".into());
            tree.insert(view, button, None);
            tree.insert(button, label, None);
            button
        });
        let context = Context::default();
        let panel = [("kept-test", Rect::from_min_size(pos2(1000.0, 0.0), vec2(280.0, 720.0)))];
        frame(&context, &panel, Vec::new());
        frame(&context, &panel, Vec::new());
        let builds = BUILDS.get();
        for _ in 0..5 {
            frame(&context, &panel, Vec::new());
        }
        assert_eq!(BUILDS.get(), builds, "nothing changed: no layout");
        TREE.with_borrow_mut(|tree| tree.set_text(piece, "Divines: 6".into()));
        frame(&context, &panel, Vec::new());
        assert_eq!(BUILDS.get(), builds + 1, "the text changed: laid out again");
        let at = LAID.with_borrow(|laid| {
            let laid = laid.values().next().unwrap();
            let find = |item: &Item| -> Option<NodeId> { item.children.iter().find_map(|child| child.children.iter().find(|item| item.element == Some(button)).map(|item| item.node)) };
            let node = find(&laid.item).unwrap();
            let layout = laid.taffy.layout(node).unwrap();
            pos2(1000.0 + layout.location.x + 8.0, layout.location.y + 30.0)
        });
        frame(&context, &panel, vec![egui::Event::PointerMoved(at)]);
        frame(&context, &panel, Vec::new());
        assert!(TREE.with_borrow(|tree| tree.nodes[&button].state.hovered), "the button is hovered");
        assert_eq!(BUILDS.get(), builds + 2, "its hover style: laid out again, once");
        frame(&context, &panel, Vec::new());
        assert_eq!(BUILDS.get(), builds + 2);
        crate::retain(&[]);
    }

    struct Dot;

    impl crate::Widget for Dot {
        fn measure(&self, _: &Context, props: &crate::Props, fixed: [Option<f32>; 2], _: f32) -> Vec2 {
            let size = props.extra.get("diameter").and_then(Json::as_f64).unwrap_or(4.0) as f32;
            vec2(fixed[0].unwrap_or(size), fixed[1].unwrap_or(size))
        }

        fn paint(&self, painter: &egui::Painter, rect: Rect, _: &crate::Props) {
            painter.circle_filled(rect.center(), rect.width() / 2.0, Color32::RED);
        }
    }

    #[test]
    fn a_games_own_element_is_measured_and_painted_by_its_widget() {
        crate::add_widget("dot", Dot);
        let mut runtime = mounted("widget-test", "export function Panel() { return <view style={{ flexDirection: \"row\", alignItems: \"center\" }}><dot diameter={12} /><text>red</text></view>; }\n");
        runtime.poll().unwrap();
        let context = Context::default();
        let panel = [("widget-test", Rect::from_min_size(Pos2::ZERO, vec2(280.0, 720.0)))];
        for _ in 0..3 {
            frame(&context, &panel, Vec::new());
        }
        let dot = TREE.with_borrow(|tree| tree.nodes.iter().find(|(_, node)| matches!(node.tag, Tag::Widget(_))).map(|(&id, node)| (id, node.props.extra.get("diameter").cloned()))).unwrap();
        assert_eq!(dot.1, Some(json!(12)));
        let size = LAID.with_borrow(|laid| {
            let laid = laid.values().next().unwrap();
            let row = &laid.item.children[0];
            let node = row.children.iter().find(|item| item.element == Some(dot.0)).unwrap().node;
            laid.taffy.layout(node).unwrap().size
        });
        assert_eq!((size.width, size.height), (12.0, 12.0));
        crate::retain(&[]);
    }

    #[test]
    fn a_window_lays_out_paints_and_collapses() {
        TREE.with_borrow_mut(|tree| {
            let root = tree.create("render-test".into(), Tag::Root, String::new());
            tree.roots.insert("render-test".into(), root);
            let window = tree.create("render-test".into(), Tag::Window, String::new());
            tree.set(window, "title", json!("Loot")).unwrap();
            let view = tree.create("render-test".into(), Tag::View, String::new());
            tree.set(view, "style", json!({ "padding": 8, "gap": 4 })).unwrap();
            let piece = tree.create("render-test".into(), Tag::TextNode, "Divines: 5".into());
            let button = tree.create("render-test".into(), Tag::Button, String::new());
            let label = tree.create("render-test".into(), Tag::TextNode, "+1".into());
            tree.insert(root, window, None);
            tree.insert(window, view, None);
            tree.insert(view, piece, None);
            tree.insert(view, button, None);
            tree.insert(button, label, None);
        });
        let context = Context::default();
        for _ in 0..3 {
            frame(&context, &[], Vec::new());
        }
        let window = TREE.with_borrow(|tree| {
            assert!(tree.events.is_empty());
            let (&id, window) = tree.nodes.iter().find(|(_, node)| node.tag == Tag::Window).unwrap();
            assert!(window.state.place.is_some(), "the window was placed");
            id
        });
        // Dragged by its title bar and folded by its chevron, it stays so when it's made again.
        let at = TREE.with_borrow(|tree| tree.nodes[&window].state.place.unwrap());
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        for event in [egui::Event::PointerMoved(at + vec2(120.0, 10.0)), button(at + vec2(120.0, 10.0), true), egui::Event::PointerMoved(at + vec2(220.0, 60.0)), button(at + vec2(220.0, 60.0), false)] {
            frame(&context, &[], vec![event]);
        }
        let moved = TREE.with_borrow(|tree| tree.nodes[&window].state.place.unwrap());
        assert!(moved.x > at.x + 50.0 && moved.y > at.y + 25.0, "{at:?} to {moved:?}");
        let chevron = moved + vec2(18.0, TITLE / 2.0);
        for event in [egui::Event::PointerMoved(chevron), button(chevron, true), button(chevron, false)] {
            frame(&context, &[], vec![event]);
        }
        assert!(TREE.with_borrow(|tree| tree.nodes[&window].state.collapsed));
        TREE.with_borrow_mut(|tree| {
            let again = tree.create("render-test".into(), Tag::Window, String::new());
            tree.set(again, "title", json!("Loot")).unwrap();
            let root = tree.roots["render-test"];
            tree.free(window);
            tree.insert(root, again, None);
        });
        frame(&context, &[], Vec::new());
        TREE.with_borrow(|tree| {
            let again = tree.nodes.values().find(|node| node.tag == Tag::Window).unwrap();
            assert_eq!(again.state.place, Some(moved));
            assert!(again.state.collapsed);
        });
        crate::retain(&[]);
    }

    /// A panel of 483 elements, as long as a list of scripts: what a frame costs when its layout is
    /// kept, and when the tree changes every frame.
    #[test]
    #[ignore]
    fn bench_panel_frame() {
        let (_, view, _) = crate::tests::sample("bench", "Scripts");
        TREE.with_borrow_mut(|tree| {
            tree.set(view, "style", json!({ "padding": 8, "gap": 6, "overflow": "scroll", "height": "100%" })).unwrap();
            for n in 0..60 {
                let make = |tree: &mut Tree, tag, text: String| tree.create("bench".into(), tag, text);
                let row = make(tree, Tag::View, String::new());
                tree.set(row, "style", json!({ "flexDirection": "row", "padding": 6, "gap": 6, "background": "surface", "borderRadius": 6, "alignItems": "center" })).unwrap();
                let icon = make(tree, Tag::Icon, String::new());
                tree.set(icon, "name", json!("play")).unwrap();
                let column = make(tree, Tag::View, String::new());
                tree.set(column, "style", json!({ "flex": 1 })).unwrap();
                let title = make(tree, Tag::Text, String::new());
                let title_text = make(tree, Tag::TextNode, format!("Script number {n}"));
                let about = make(tree, Tag::TextNode, "Trains a skill somewhere with a long description that wraps".into());
                let button = make(tree, Tag::Button, String::new());
                let label = make(tree, Tag::TextNode, "Run".into());
                for (parent, child) in [(view, row), (row, icon), (row, column), (column, title), (title, title_text), (column, about), (row, button), (button, label)] {
                    tree.insert(parent, child, None);
                }
            }
        });
        let context = Context::default();
        let panel = [("bench", Rect::from_min_size(pos2(1000.0, 0.0), vec2(280.0, 720.0)))];
        let time = |changing: bool| {
            for _ in 0..50 {
                frame(&context, &panel, Vec::new());
            }
            let mut spent = Duration::ZERO;
            for _ in 0..1000 {
                if changing {
                    crate::relayout();
                }
                let area = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0));
                let start = Instant::now();
                let output = context.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |ui| show(ui.ctx(), Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 720.0)), &panel));
                let _ = context.tessellate(output.shapes, output.pixels_per_point);
                spent += start.elapsed();
            }
            spent.as_secs_f64()
        };
        let (kept, changing) = (time(false), time(true));
        println!("per frame, shown and tessellated: {kept:.3} ms with its layout kept, {changing:.3} ms laid out each frame");
        crate::retain(&[]);
    }
}
