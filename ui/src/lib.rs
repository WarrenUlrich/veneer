//! UI in TSX over a game. Scripts' and plugins' TSX (`<api>/ui`, the JS runtime in `ui.js`) builds
//! an element tree here through the hidden `elements` namespace ([`NAMESPACE`]), making elements,
//! setting their props and moving them as its signals change; each frame [`show`] lays the tree
//! out with taffy, keeping each surface's layout until the tree changes, and paints it with egui;
//! what the user did comes back as [`Event`]s, which the host hands to the owner's handlers
//! ([`EVENT`]).
//!
//! The elements, by tag: `view` (a box: flexbox, padding, a background…), `text` (rich text: the
//! text in it, each piece in its nearest `text`'s style), `button`, `input`, `toggle`, `slider`,
//! `select`, `icon` (Lucide's, by name), `window` (floating over the game, wherever it is in the
//! tree), `panel` (another owner's tree, `of` it), and a game's own ([`add_widget`]). Text in an
//! element that isn't `text` is a run of its own. Every element takes `style` ([`style::Style`]),
//! `tooltip` and `disabled`. An element belongs to the runtime that made it (its owner, the
//! runtime's name); the host frees an owner's elements when it ends ([`retain`]), and the runtime
//! frees an element when the computation that made it is disposed.
//!
//! A host serves the JS ([`modules`]) and its types ([`dts`]) to every runtime, and two modules of
//! its own beside them: `<api>/ui/kit` (its components, exported by `<api>/ui` with the rest) and
//! `<api>/ui/host` (`log(text)`, and `get(key)` and `set(key, value)`, where `stored` keeps the
//! running script's values).

mod fonts;
mod render;
pub mod style;
mod theme;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use serde_json::Value as Json;

pub use fonts::{icon, icons as icon_font, text as text_font, Family};
pub use render::show;
pub use theme::{color, set_theme};

/// The global a host calls with each [`Event`]: `(id, name, detail)`, the detail as JSON.
pub const EVENT: &str = "__veneerUiEvent";
/// The global a host calls to read every `live` value again (as the game ticks, say).
pub const TICK: &str = "__veneerUiTick";
/// The global a host calls with a component to mount it as the runtime's tree.
pub const MOUNT: &str = "__veneerMount";

/// An element's number.
pub type Id = u32;

/// What an element is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tag {
    /// An owner's mount.
    Root,
    View,
    Text,
    /// A piece of text.
    TextNode,
    Button,
    Input,
    Toggle,
    Slider,
    Select,
    Icon,
    Window,
    /// Another owner's tree, inside this one.
    Panel,
    /// A game's own, by its number among [`add_widget`]'s.
    Widget(u16),
}

const TAGS: [(&str, Tag); 12] = [
    ("root", Tag::Root),
    ("view", Tag::View),
    ("text", Tag::Text),
    ("#text", Tag::TextNode),
    ("button", Tag::Button),
    ("input", Tag::Input),
    ("toggle", Tag::Toggle),
    ("slider", Tag::Slider),
    ("select", Tag::Select),
    ("icon", Tag::Icon),
    ("window", Tag::Window),
    ("panel", Tag::Panel),
];

impl Tag {
    fn parse(name: &str) -> Option<Self> {
        match TAGS.iter().find(|(own, tag)| *own == name && !matches!(tag, Tag::Root | Tag::TextNode)) {
            Some((_, tag)) => Some(*tag),
            None => WIDGETS.with_borrow(|widgets| widgets.iter().position(|(own, _)| own == name)).and_then(|index| u16::try_from(index).ok()).map(Tag::Widget),
        }
    }

    fn name(self) -> String {
        match self {
            Tag::Widget(index) => WIDGETS.with_borrow(|widgets| widgets.get(usize::from(index)).map(|(name, _)| name.clone())).unwrap_or_default(),
            tag => TAGS.iter().find(|(_, own)| *own == tag).map(|(name, _)| (*name).to_owned()).unwrap_or_default(),
        }
    }
}

/// An element kind a game adds (`<item id={…}>`): its size and its paint. The element's props are
/// its own (`style`, `tooltip`, `name`…), the rest in [`Props::extra`].
pub trait Widget {
    /// Its size: `fixed` its width and height where its style fixes them, `room` the width there
    /// is (infinite when it's as wide as it likes).
    fn measure(&self, context: &egui::Context, props: &Props, fixed: [Option<f32>; 2], room: f32) -> egui::Vec2;
    /// Paints it filling `rect`. A widget whose size changed since it was measured (a picture
    /// loaded) calls [`relayout`].
    fn paint(&self, painter: &egui::Painter, rect: egui::Rect, props: &Props);
}

thread_local! {
    static WIDGETS: RefCell<Vec<(String, Rc<dyn Widget>)>> = const { RefCell::new(Vec::new()) };
}

/// Adds the element `<tag>`, drawn by `widget`, on this thread (the one that shows the UI).
pub fn add_widget(tag: &str, widget: impl Widget + 'static) {
    WIDGETS.with_borrow_mut(|widgets| {
        widgets.retain(|(own, _)| own != tag);
        widgets.push((tag.to_owned(), Rc::new(widget)));
    });
    relayout();
}

pub(crate) fn widget(index: u16) -> Option<Rc<dyn Widget>> {
    WIDGETS.with_borrow(|widgets| widgets.get(usize::from(index)).map(|(_, widget)| widget.clone()))
}

/// An element.
pub(crate) struct Node {
    pub owner: String,
    pub tag: Tag,
    pub parent: Option<Id>,
    pub children: Vec<Id>,
    /// A text node's text.
    pub text: String,
    pub props: Props,
    pub state: State,
}

/// What JS set on an element.
#[derive(Default)]
pub struct Props {
    pub style: style::Style,
    /// A button's look: `"primary"`, `"secondary"` (the default), `"ghost"`, `"danger"`, or one
    /// the theme has.
    pub variant: Option<String>,
    /// An input's text, a slider's number, a select's chosen option's value.
    pub value: Json,
    /// A toggle's state.
    pub checked: bool,
    pub disabled: bool,
    /// An input's hint while it's empty.
    pub placeholder: Option<String>,
    /// An input whose text is shown as dots.
    pub password: bool,
    /// A window's title.
    pub title: Option<String>,
    /// Shown while the pointer rests on it.
    pub tooltip: Option<String>,
    /// An icon's name.
    pub name: Option<String>,
    /// An icon's size.
    pub size: Option<f32>,
    pub min: f64,
    pub max: f64,
    pub step: Option<f64>,
    /// A select's options: value and label.
    pub options: Vec<(Json, String)>,
    /// Whose tree a `panel` shows.
    pub of: Option<String>,
    /// Where a window first shows, in the game's view.
    pub x: Option<f32>,
    pub y: Option<f32>,
    /// The events JS handles.
    pub listens: HashSet<String>,
    /// A game's element's own props.
    pub extra: serde_json::Map<String, Json>,
}

/// What an element keeps between frames.
#[derive(Clone, Default)]
pub(crate) struct State {
    pub scroll: f32,
    /// An input's text while it's being edited (egui's to change).
    pub edit: Option<String>,
    /// A window's place.
    pub place: Option<egui::Pos2>,
    /// A select's list is open.
    pub open: bool,
    /// Where a select's open list was drawn last frame: the wheel over it is the list's. Its
    /// scroll is the select's `scroll`.
    pub list: Option<egui::Rect>,
    /// A window shows only its title bar.
    pub collapsed: bool,
    /// The pointer was over it, and pressing it, last frame: its hover and active styles.
    pub hovered: bool,
    pub pressed: bool,
}

/// What the user did to an element, for its owner's handlers.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub owner: String,
    pub id: Id,
    /// `"click"`, `"input"`, `"submit"`, `"change"`, `"close"`.
    pub name: &'static str,
    pub detail: Json,
}

#[derive(Default)]
pub(crate) struct Tree {
    pub nodes: HashMap<Id, Node>,
    next: Id,
    /// Each owner's mount.
    pub roots: HashMap<String, Id>,
    pub events: Vec<Event>,
}

thread_local! {
    pub(crate) static TREE: RefCell<Tree> = RefCell::default();
    /// Counts the changes that move or resize anything: a surface's layout is kept until it does.
    static CHANGES: Cell<u64> = const { Cell::new(0) };
}

/// Lays the UI out again next frame: what a widget calls when its size changed.
pub fn relayout() {
    CHANGES.set(CHANGES.get() + 1);
}

pub(crate) fn changes() -> u64 {
    CHANGES.get()
}

impl Tree {
    fn create(&mut self, owner: String, tag: Tag, text: String) -> Id {
        self.next += 1;
        let id = self.next;
        let props = Props { max: 1.0, ..Props::default() };
        self.nodes.insert(id, Node { owner, tag, parent: None, children: Vec::new(), text, props, state: State::default() });
        relayout();
        id
    }

    fn detach(&mut self, id: Id) {
        let Some(parent) = self.nodes.get_mut(&id).and_then(|node| node.parent.take()) else { return };
        if let Some(parent) = self.nodes.get_mut(&parent) {
            parent.children.retain(|&child| child != id);
        }
        relayout();
    }

    fn insert(&mut self, parent: Id, child: Id, before: Option<Id>) {
        if parent == child || !self.nodes.contains_key(&parent) || !self.nodes.contains_key(&child) || self.is_above(child, parent) {
            return;
        }
        self.detach(child);
        let Some(node) = self.nodes.get_mut(&parent) else { return };
        let at = before.and_then(|before| node.children.iter().position(|&sibling| sibling == before)).unwrap_or(node.children.len());
        node.children.insert(at, child);
        if let Some(child) = self.nodes.get_mut(&child) {
            child.parent = Some(parent);
        }
        relayout();
    }

    /// Whether `above` is `id` or one of its parents.
    fn is_above(&self, above: Id, mut id: Id) -> bool {
        loop {
            if id == above {
                return true;
            }
            match self.nodes.get(&id).and_then(|node| node.parent) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    fn free(&mut self, id: Id) {
        self.detach(id);
        if let Some(node) = self.nodes.remove(&id) {
            for child in node.children {
                if let Some(child) = self.nodes.get_mut(&child) {
                    child.parent = None;
                }
            }
            self.roots.retain(|_, root| *root != id);
        }
        relayout();
    }

    fn set_text(&mut self, id: Id, text: String) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.text = text;
            relayout();
        }
    }

    fn set(&mut self, id: Id, name: &str, value: Json) -> Result<(), String> {
        let Some(node) = self.nodes.get_mut(&id) else { return Ok(()) };
        relayout();
        let props = &mut node.props;
        let text = |value: &Json| value.as_str().map(str::to_owned).or_else(|| (!value.is_null()).then(|| value.to_string()));
        match name {
            "style" => props.style = if value.is_null() { style::Style::default() } else { serde_json::from_value(value).map_err(|error| format!("style: {error}"))? },
            "variant" => props.variant = text(&value),
            "value" => {
                // Not while it's being typed in: the user's text wins until they're done.
                if node.state.edit.is_none() || node.tag != Tag::Input {
                    props.value = value;
                }
            }
            "checked" => props.checked = value.as_bool().unwrap_or(false),
            "disabled" => props.disabled = value.as_bool().unwrap_or(false),
            "placeholder" => props.placeholder = text(&value),
            "password" => props.password = value.as_bool().unwrap_or(false),
            "title" => props.title = text(&value),
            "tooltip" => props.tooltip = text(&value),
            "name" => props.name = text(&value),
            "size" => props.size = value.as_f64().map(|size| size as f32),
            "min" => props.min = value.as_f64().unwrap_or(0.0),
            "max" => props.max = value.as_f64().unwrap_or(1.0),
            "step" => props.step = value.as_f64(),
            "x" => props.x = value.as_f64().map(|x| x as f32),
            "y" => props.y = value.as_f64().map(|y| y as f32),
            "of" => props.of = text(&value),
            "options" => {
                props.options = value
                    .as_array()
                    .map(|options| {
                        options
                            .iter()
                            .map(|option| match option {
                                Json::Object(option) => {
                                    let value = option.get("value").cloned().unwrap_or(Json::Null);
                                    let label = option.get("label").and_then(text).or_else(|| text(&value)).unwrap_or_default();
                                    (value, label)
                                }
                                other => (other.clone(), text(other).unwrap_or_default()),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            other if matches!(node.tag, Tag::Widget(_)) => {
                props.extra.insert(other.to_owned(), value);
            }
            other => return Err(format!("<{}> has no prop {other:?}", node.tag.name())),
        }
        Ok(())
    }

    /// Frees every element whose owner isn't in `owners`.
    fn retain(&mut self, owners: &[String]) {
        let gone: Vec<Id> = self.nodes.iter().filter(|(_, node)| !owners.contains(&node.owner)).map(|(&id, _)| id).collect();
        for id in gone {
            self.free(id);
        }
        self.events.retain(|event| owners.contains(&event.owner));
    }

    /// The root `id` is under, if it's on a mounted tree.
    pub fn root_of(&self, mut id: Id) -> Option<Id> {
        loop {
            let node = self.nodes.get(&id)?;
            match node.parent {
                Some(parent) => id = parent,
                None => return (node.tag == Tag::Root).then_some(id),
            }
        }
    }
}

/// What the user did since this was last called, in order.
pub fn take_events() -> Vec<Event> {
    TREE.with_borrow_mut(|tree| std::mem::take(&mut tree.events))
}

/// Frees the elements of every owner but `owners` (runtimes that ended).
pub fn retain(owners: &[String]) {
    TREE.with_borrow_mut(|tree| tree.retain(owners));
}

/// Whether `owner` has mounted a tree.
pub fn mounted(owner: &str) -> bool {
    TREE.with_borrow(|tree| tree.roots.contains_key(owner))
}

/// The UI's JS for an API named `api`, as a host serves it to every runtime: `<api>/ui/core`
/// (signals, control flow and the JSX runtime), `<api>/ui/jsx-runtime` (what TSX imports) and
/// `<api>/ui` (both, and the host's kit).
pub fn modules(api: &str) -> Vec<(String, String)> {
    vec![
        (format!("{api}/ui"), "export * from \"./ui/core\";\nexport * from \"./ui/kit\";\n".to_owned()),
        (format!("{api}/ui/core"), include_str!("ui.js").to_owned()),
        (format!("{api}/ui/jsx-runtime"), "export { jsx, jsxs, Fragment } from \"./core\";\n".to_owned()),
    ]
}

/// The TypeScript declarations of `<api>/ui` and `<api>/ui/jsx-runtime`, for the API's `.d.ts`. A
/// game declares its kit's components and its own elements beside them, in the same modules.
pub fn dts(api: &str) -> String {
    include_str!("ui.d.ts").replace("$api", api)
}

/// The namespace `<api>/elements` that the UI's JS makes its tree with, which a host gives every
/// runtime.
pub const NAMESPACE: js::Namespace = js::namespace::<plumbing::js_elements>();

/// The element ops the UI's JS makes its tree with; not for scripts.
#[doc(hidden)]
pub mod plumbing {
    use js::{function::Opt, Ctx, Exception, Result, Value};

    use super::*;

    #[js::module(functions, rename_vars = "camelCase")]
    pub mod elements {
        use super::*;

        /// A new element of `tag`.
        #[js::function]
        pub fn create(ctx: Ctx<'_>, tag: String) -> Result<u32> {
            let Some(kind) = Tag::parse(&tag) else { return Err(Exception::throw_message(&ctx, &format!("there's no element <{tag}>"))) };
            Ok(TREE.with_borrow_mut(|tree| tree.create(ctx.runtime_name(), kind, String::new())))
        }

        /// A new piece of text.
        #[js::function]
        pub fn text(ctx: Ctx<'_>, content: String) -> u32 {
            TREE.with_borrow_mut(|tree| tree.create(ctx.runtime_name(), Tag::TextNode, content))
        }

        /// Changes a piece of text.
        #[js::function]
        pub fn set_text(id: u32, content: String) {
            TREE.with_borrow_mut(|tree| tree.set_text(id, content));
        }

        /// Sets a prop.
        #[js::function]
        pub fn set<'js>(ctx: Ctx<'js>, id: u32, name: String, value: Value<'js>) -> Result<()> {
            let json = if value.is_undefined() { None } else { ctx.json_stringify(value)? };
            let json = match json {
                Some(text) => serde_json::from_str(&text.to_string()?).unwrap_or(Json::Null),
                None => Json::Null,
            };
            TREE.with_borrow_mut(|tree| tree.set(id, &name, json)).map_err(|error| Exception::throw_message(&ctx, &error))
        }

        /// Whether JS handles `event` on the element.
        #[js::function]
        pub fn listen(id: u32, event: String, on: bool) {
            TREE.with_borrow_mut(|tree| {
                if let Some(node) = tree.nodes.get_mut(&id) {
                    if on {
                        node.props.listens.insert(event);
                    } else {
                        node.props.listens.remove(&event);
                    }
                }
            });
        }

        /// Puts `child` in `parent`, before `before` or last.
        #[js::function]
        pub fn insert(parent: u32, child: u32, before: Opt<u32>) {
            TREE.with_borrow_mut(|tree| tree.insert(parent, child, before.0));
        }

        /// Takes `child` out of its parent.
        #[js::function]
        pub fn remove(child: u32) {
            TREE.with_borrow_mut(|tree| tree.detach(child));
        }

        /// Frees an element its runtime is done with.
        #[js::function]
        pub fn free(id: u32) {
            TREE.with_borrow_mut(|tree| tree.free(id));
        }

        /// The running owner's mount, made afresh.
        #[js::function]
        pub fn mount(ctx: Ctx<'_>) -> u32 {
            let owner = ctx.runtime_name();
            TREE.with_borrow_mut(|tree| {
                if let Some(old) = tree.roots.get(&owner).copied() {
                    tree.free(old);
                }
                let root = tree.create(owner.clone(), Tag::Root, String::new());
                tree.roots.insert(owner, root);
                root
            })
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tree with `owner`'s root holding a view holding the text `text`.
    pub(crate) fn sample(owner: &str, text: &str) -> (Id, Id, Id) {
        TREE.with_borrow_mut(|tree| {
            let root = tree.create(owner.into(), Tag::Root, String::new());
            tree.roots.insert(owner.into(), root);
            let view = tree.create(owner.into(), Tag::View, String::new());
            let piece = tree.create(owner.into(), Tag::TextNode, text.into());
            tree.insert(root, view, None);
            tree.insert(view, piece, None);
            (root, view, piece)
        })
    }

    #[test]
    fn elements_move_free_and_go_with_their_owner() {
        let (root, view, piece) = sample("a", "hi");
        TREE.with_borrow_mut(|tree| {
            let other = tree.create("a".into(), Tag::Button, String::new());
            tree.insert(root, other, Some(view));
            assert_eq!(tree.nodes[&root].children, vec![other, view]);
            // A parent can't go into its own child.
            tree.insert(piece, root, None);
            assert_eq!(tree.nodes[&root].parent, None);
            tree.insert(root, view, Some(other));
            assert_eq!(tree.nodes[&root].children, vec![view, other]);
            assert!(tree.set(other, "style", serde_json::json!({ "padding": 4 })).is_ok());
            assert!(tree.set(other, "bogus", Json::Null).is_err());
            tree.free(view);
            assert_eq!(tree.nodes[&root].children, vec![other]);
            assert_eq!(tree.nodes[&piece].parent, None);
            assert_eq!(tree.root_of(other), Some(root));
            tree.retain(&[]);
            assert!(tree.nodes.is_empty() && tree.roots.is_empty());
        });
    }
}
