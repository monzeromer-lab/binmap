//! The window.
//!
//! Draws what [`Control`] holds, turns keys into actions, and does the few
//! things only a window can: the clipboard, the file dialog, opening another
//! project.

use crate::control::{Control, Effect};
use crate::dispatch::{Dispatch, Ui};
use crate::state::{Action, AtKeys, Overlay, Place};
use crate::theme::{SANS, fonts};
use crate::views;
use binmap_core::facade::Engine;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, Bounds, ClipboardItem, Context, FocusHandle, KeyBinding, KeyDownEvent,
    PathPromptOptions, Window, WindowBounds, WindowOptions, div, px, size,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Opens a project, however long that takes. The window calls it away from
/// the foreground.
pub type Opener = Arc<dyn Fn(&Path) -> Result<Arc<dyn Engine>, String> + Send + Sync>;

/// Projects opened before, newest first.
pub trait Recent: Send + Sync {
    fn list(&self) -> Vec<PathBuf>;
    fn add(&self, project: &Path);
}

gpui_kit::actions!(binmap, [Find, Dismiss, ToDo, Browse, Measure, Open, Export, Ask, Paste]);

pub fn bind_keys(cx: &mut App) {
    // Ctrl everywhere, and Cmd for whoever's hands know it.
    for modifier in ["ctrl", "cmd"] {
        let key = |key: &str| format!("{modifier}-{key}");
        cx.bind_keys([
            KeyBinding::new(&key("k"), Find, None),
            KeyBinding::new(&key("1"), ToDo, None),
            KeyBinding::new(&key("2"), Browse, None),
            KeyBinding::new(&key("r"), Measure, None),
            KeyBinding::new(&key("o"), Open, None),
            KeyBinding::new(&key("e"), Export, None),
            KeyBinding::new(&key("j"), Ask, None),
            KeyBinding::new(&key("v"), Paste, None),
        ]);
    }
    cx.bind_keys([KeyBinding::new("escape", Dismiss, None)]);
}

/// What the window is showing.
enum Showing {
    Nothing {
        refused: Option<String>,
        recent: Vec<PathBuf>,
        chosen: Option<usize>,
    },
    /// And what was open, to go back to if this cannot be.
    Opening(PathBuf, Option<Box<Control>>),
    Project(Box<Control>),
}

/// The page with no project. What was opened before is read once, here: each
/// of them is looked for on disk, and one may be on a disk that has gone.
fn nothing(refused: Option<String>, recent: &dyn Recent) -> Showing {
    Showing::Nothing { refused, recent: recent.list(), chosen: None }
}

struct NoRecent;

impl Recent for NoRecent {
    fn list(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn add(&self, _: &Path) {}
}

pub struct Binmap {
    showing: Showing,
    open: Opener,
    recent: Arc<dyn Recent>,
    focus: FocusHandle,
}

impl Binmap {
    pub fn new(
        open: Opener,
        recent: Arc<dyn Recent>,
        project: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let drained = view.update(cx, |this: &mut Binmap, cx| {
                    if let Showing::Project(control) = &mut this.showing
                        && control.drain()
                    {
                        cx.notify();
                    }
                });
                if drained.is_err() {
                    return;
                }
            }
        })
        .detach();

        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let showing = nothing(None, recent.as_ref());
        let mut this = Self { showing, open, recent, focus };
        if let Some(project) = project {
            this.open_project(project, cx);
        }
        this
    }

    fn open_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Showing::Project(control) = &mut self.showing
            && control.is_running()
        {
            control.state.warn("Stop what is running before opening another project.");
            cx.notify();
            return;
        }
        let before = match std::mem::replace(&mut self.showing, nothing(None, &NoRecent)) {
            Showing::Project(control) => Some(control),
            Showing::Opening(_, before) => before,
            Showing::Nothing { .. } => None,
        };
        self.showing = Showing::Opening(path.clone(), before);
        cx.notify();

        let open = Arc::clone(&self.open);
        let recent = Arc::clone(&self.recent);
        let asked = path.clone();
        // Reading a project runs cargo, and the first look at one reads back
        // everything measured before. Neither belongs on the foreground.
        let opened = cx.background_executor().spawn(async move {
            let path = path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))?;
            let engine = open(&path)?;
            recent.add(&path);
            let name = path.file_name().map(|name| name.to_string_lossy().into_owned());
            let mut control = Control::new(engine, name.unwrap_or_else(|| "/".into()));
            control.state.root = Some(path.display().to_string());
            Ok::<_, String>(Box::new(control))
        });
        cx.spawn(async move |view, cx| {
            let opened = opened.await;
            let _ = view.update(cx, |this: &mut Binmap, cx| {
                // The reader may have chosen another one meanwhile.
                let Showing::Opening(path, before) = &mut this.showing else { return };
                if *path != asked {
                    return;
                }
                this.showing = match opened {
                    Ok(control) => Showing::Project(control),
                    Err(reason) => match before.take() {
                        Some(mut control) => {
                            control.state.warn(reason);
                            Showing::Project(control)
                        }
                        None => nothing(Some(reason), this.recent.as_ref()),
                    },
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Everything the interface can ask for comes through here.
    pub fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        let effect = match (&mut self.showing, action) {
            (Showing::Project(control), action) => control.act(action),
            (_, Action::OpenProject(path)) => Some(Effect::OpenProject(path)),
            (Showing::Nothing { .. }, Action::ChooseFolder) => Some(Effect::ChooseFolder),
            (Showing::Nothing { .. }, Action::ChooseSession) => Some(Effect::ChooseSession),
            // Whatever it finds is ignored once nothing is waiting for it.
            (Showing::Opening(_, before), Action::Close) => {
                self.showing = match before.take() {
                    Some(control) => Showing::Project(control),
                    None => nothing(None, self.recent.as_ref()),
                };
                None
            }
            _ => None,
        };
        match effect {
            None => {}
            Some(Effect::Copy(text)) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Some(Effect::OpenProject(path)) => self.open_project(path, cx),
            Some(Effect::ChooseFolder) => {
                choose(cx, true, "Open this project", Action::OpenProject);
            }
            Some(Effect::ChooseSession) => {
                choose(cx, false, "Open this session", Action::OpenProject);
            }
            Some(Effect::ChooseCore) => {
                choose(cx, false, "Read this core dump", Action::CheckCrash);
            }
            Some(Effect::ChooseChange) => {
                choose(cx, false, "Read this change", Action::ReadChange);
            }
        }
        cx.notify();
    }

    /// Say why something could not be done, wherever the reader is.
    fn refuse(&mut self, reason: String, cx: &mut Context<Self>) {
        match &mut self.showing {
            Showing::Project(control) => control.state.warn(reason),
            Showing::Nothing { refused, .. } => *refused = Some(reason),
            Showing::Opening(..) => {}
        }
        cx.notify();
    }

    fn ui(&self, cx: &mut Context<Self>) -> Ui {
        let this = cx.entity().downgrade();
        let dispatch: Dispatch = std::rc::Rc::new(move |action, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |app: &mut Binmap, cx| app.act(action, cx));
        });
        let mut ui = Ui::new(dispatch);
        ui.reading = matches!(&self.showing, Showing::Project(c) if c.state.shared.is_some());
        ui
    }

    /// Into whatever is being typed, and nowhere otherwise.
    fn paste(&mut self, cx: &mut Context<Self>) {
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        // What is copied often ends with a line break, and Find has one line.
        let text = copied.map(|text| text.trim().replace(['\n', '\r'], " "));
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            self.act(Action::Type(text), cx);
        }
    }

    /// Plain keys: text while something is being typed, and the list otherwise.
    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if let Showing::Nothing { recent, chosen, .. } = &mut self.showing {
            let count = recent.len();
            match event.keystroke.key.as_str() {
                "down" if count > 0 => *chosen = Some(chosen.map_or(0, |at| (at + 1) % count)),
                "up" if count > 0 => {
                    *chosen = Some(chosen.map_or(count - 1, |at| (at + count - 1) % count));
                }
                "enter" => {
                    let path = chosen.and_then(|at| recent.get(at)).cloned();
                    self.act(path.map_or(Action::ChooseFolder, Action::OpenProject), cx);
                }
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let Showing::Project(control) = &self.showing else { return };
        let finding = matches!(control.state.overlay, Some(Overlay::Find { .. }));
        let keys = match &control.state.overlay {
            Some(Overlay::Keys(at)) => Some(at),
            _ => None,
        };
        let typing = finding || matches!(keys, Some(AtKeys::Typing { .. }));
        let confirming = matches!(keys, Some(at) if *at != AtKeys::List);
        let choosing = finding || matches!(control.state.overlay, Some(Overlay::Cores { .. }));
        let listing = control.state.overlay.is_none() && !control.state.is_browsing();
        let stroke = &event.keystroke;
        let held = stroke.modifiers.control || stroke.modifiers.platform || stroke.modifiers.alt;
        let action = match stroke.key.as_str() {
            _ if held => None,
            "up" if choosing => Some(Action::Move(-1)),
            "down" if choosing => Some(Action::Move(1)),
            "enter" if choosing || confirming => Some(Action::Confirm),
            "backspace" if typing => Some(Action::Backspace),
            "up" if listing => Some(Action::Step(-1)),
            "down" if listing => Some(Action::Step(1)),
            "left" if listing => control.state.moment_beside(-1).map(Action::Moment),
            "right" if listing => control.state.moment_beside(1).map(Action::Moment),
            _ if typing => stroke
                .key_char
                .clone()
                .filter(|text| !text.chars().any(char::is_control))
                .map(Action::Type),
            _ => None,
        };
        if let Some(action) = action {
            cx.stop_propagation();
            self.act(action, cx);
        }
    }
}

/// Ask for a path with the desktop's own dialog, then act on it.
fn choose(
    cx: &mut Context<Binmap>,
    folder: bool,
    prompt: &'static str,
    then: impl FnOnce(PathBuf) -> Action + 'static,
) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: !folder,
        directories: folder,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    cx.spawn(async move |view, cx| {
        match chosen.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let _ = view.update(cx, |this: &mut Binmap, cx| this.act(then(path), cx));
                }
            }
            // Put away by the reader.
            Ok(Ok(None)) | Err(_) => {}
            Ok(Err(error)) => {
                let _ = view.update(cx, |this: &mut Binmap, cx| {
                    this.refuse(format!("The file dialog could not be opened: {error}"), cx);
                });
            }
        }
    })
    .detach();
}

impl Render for Binmap {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = self.ui(cx);
        let c = ui.c;
        macro_rules! on {
            ($key:ty => $action:expr) => {
                cx.listener(|this: &mut Binmap, _: &$key, _, cx| this.act($action, cx))
            };
        }
        div()
            .id("binmap")
            .key_context("Binmap")
            .track_focus(&self.focus)
            .on_action(on!(Find => Action::Open(Overlay::Find { query: String::new(), index: 0 })))
            .on_action(on!(Dismiss => Action::Close))
            .on_action(on!(ToDo => Action::Go(Place::Summary)))
            .on_action(on!(Browse => Action::Go(Place::Map)))
            .on_action(on!(Measure => Action::MeasureAgain))
            .on_action(on!(Open => Action::ChooseFolder))
            .on_action(on!(Export => Action::Export))
            .on_action(on!(Ask => Action::ToggleAsk))
            .on_action(cx.listener(|this: &mut Binmap, _: &Paste, _, cx| this.paste(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.key(event, cx)))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(c.ground)
            .text_color(c.text)
            .font_family(SANS)
            .text_size(px(13.))
            .line_height(px(19.))
            .map(|frame| match &self.showing {
                Showing::Project(control) => frame
                    .child(views::frame::title_bar(&ui, &control.state))
                    .child(views::body(&ui, &control.state, window.viewport_size()))
                    .children(views::frame::strips(&ui, &control.state))
                    .children(views::overlays::overlay(&ui, &control.state)),
                Showing::Opening(path, _) => {
                    let path = path.display().to_string();
                    frame.child(views::start::page(&ui, Some(&path), None, &[], None))
                }
                Showing::Nothing { refused, recent, chosen } => {
                    frame.child(views::start::page(&ui, None, refused.as_deref(), recent, *chosen))
                }
            })
    }
}

/// Open the window, on `project` if there is one.
pub fn run(open: Opener, recent: Arc<dyn Recent>, project: Option<PathBuf>) {
    start(USUAL, move |window, cx| Binmap::new(open, recent, project, window, cx));
}

/// Open the window on a page as it stands, with nothing behind it to open
/// another project with. For looking at one, in a window as small as it can be
/// or as it opens.
pub fn show(control: Control, small: bool) {
    let open: Opener = Arc::new(|_| Err("there are no projects here".into()));
    let window = if small { SMALLEST } else { USUAL };
    start(window, move |window, cx| {
        let mut this = Binmap::new(open, Arc::new(NoRecent), None, window, cx);
        this.showing = Showing::Project(Box::new(control));
        this
    });
}

/// How wide and high a window is when it opens, and the least it can be.
const USUAL: (f32, f32) = (1440., 900.);
const SMALLEST: (f32, f32) = (1080., 640.);

fn start(
    opens: (f32, f32),
    view: impl FnOnce(&mut Window, &mut Context<Binmap>) -> Binmap + 'static,
) {
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx: &mut App| {
        gpui_kit::init(cx);
        if let Err(error) = cx.text_system().add_fonts(fonts()) {
            // It still works in whatever the machine has.
            eprintln!("binmap: its own fonts could not be loaded: {error}");
        }
        bind_keys(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(opens.0), px(opens.1)),
                cx,
            ))),
            window_min_size: Some(size(px(SMALLEST.0), px(SMALLEST.1))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("Binmap".into()),
                ..Default::default()
            }),
            app_id: Some("binmap".into()),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            let app = cx.new(|cx| view(window, cx));
            cx.new(|cx| gpui_kit::component::Root::new(AnyView::from(app), window, cx))
        });
        if let Err(error) = opened {
            eprintln!("binmap: could not open a window: {error}");
            std::process::exit(1);
        }
    });
}
