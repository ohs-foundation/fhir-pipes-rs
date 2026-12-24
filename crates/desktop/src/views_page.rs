// ABOUTME: The page that lists the views by folder, with what is wrong with each, and opens and starts them.
// ABOUTME: Guides are linked here for their views. One is written in view_editor.rs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Div, Entity, EventEmitter, PathPromptOptions, SharedString, Subscription,
    Task, TestSupportExt as _, Window, div, px,
};
use serde_json::{Value, json};

use crate::cases::TestFile;
use crate::checks::{Checks, count_badge};
use crate::guides::{self, Guide};
use crate::jobs::local_time;
use crate::package::{newest, web_page};
use crate::process;
use crate::settings::make_private_dir;
use crate::tables::types_in;
use crate::trial;
use crate::ui::{
    Col, Message, Tone, badge, body, card, choose_path, header, header_under, labelled, list_head,
    list_row, muted, on_enter, page, section,
};
use crate::view_editor::{self, Origin, ViewEditor, short};
use crate::views::{
    View, Workbench, file_name, files_in, guide_not_used, own_folder, same_names, starters,
};

/// The person wants the table of the view with this name, from this export.
pub struct Build(pub String, pub Option<PathBuf>);

/// What the folder list has chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shelf {
    All,
    Folder(PathBuf),
    /// The guide with this package name.
    Guide(String),
    Included,
}

/// A view in the list.
struct Entry {
    shelf: Shelf,
    origin: Origin,
    name: String,
    json: String,
    view: Result<View, String>,
    /// Its tests, or why their file cannot be used. `None` when it has none.
    tests: Option<Result<Value, String>>,
}

/// The tests that passed and how many there are, or why they did not run.
type Tested = Result<(usize, usize), String>;

/// The fields of a view that is being started.
struct NewView {
    name: Entity<InputState>,
    resource: Entity<InputState>,
    folder: PathBuf,
    /// All that `fhir-pipes` knows, once it has said.
    types: Vec<String>,
    /// Those in the export that views are tried on.
    exported: Vec<String>,
    message: Message,
    _listing: Task<()>,
    _typed: Subscription,
}

/// How many types are offered at once.
const OFFERED: usize = 12;

/// The types to offer for what was typed: those the export has when nothing
/// was, or else those with it in their name, the ones that begin so first.
fn offered(typed: &str, types: &[String], exported: &[String]) -> Vec<String> {
    let typed = typed.trim().to_lowercase();
    if types.iter().any(|t| t.to_lowercase() == typed) {
        // Its case may still be wrong.
        let same = types.iter().find(|t| t.to_lowercase() == typed);
        return same.into_iter().cloned().collect();
    }
    if typed.is_empty() {
        return exported.iter().take(OFFERED).cloned().collect();
    }
    // `Patients` for Patient is a likely slip.
    let singular = typed.strip_suffix('s').unwrap_or(&typed);
    let mut found: Vec<&String> = types
        .iter()
        .filter(|t| t.to_lowercase().contains(singular))
        .collect();
    found.sort_by_key(|t| {
        (
            !t.to_lowercase().starts_with(singular),
            !exported.contains(t),
        )
    });
    found.into_iter().take(OFFERED).cloned().collect()
}

/// The field of a guide that is being linked.
struct NewGuide {
    from: Entity<InputState>,
    message: Message,
    _entered: Vec<Subscription>,
}

pub struct ViewsPage {
    settings: PathBuf,
    /// The person's folders, their own one first.
    folders: Vec<PathBuf>,
    guides: Vec<Guide>,
    entries: Vec<Entry>,
    shelf: Shelf,
    find: Option<Entity<InputState>>,
    checks: Option<Entity<Checks>>,
    /// How the tests of the view in each file went, with its text and the
    /// tests that were run.
    tested: HashMap<PathBuf, (String, Value, Tested)>,
    /// Runs the tests that were not yet.
    testing: Option<Task<()>>,
    new: Option<NewView>,
    new_guide: Option<NewGuide>,
    /// A guide is being fetched; dropping it gives up on that.
    fetching: Option<Task<()>>,
    editor: Option<(Entity<ViewEditor>, Subscription)>,
    problems: Vec<String>,
    message: Message,
}

impl EventEmitter<Build> for ViewsPage {}

/// The tests saved for the view in `path`.
fn tests_of(path: &Path) -> Option<Result<Value, String>> {
    match TestFile::of_view(path) {
        Ok(file) if file.tests().is_empty() => None,
        file => Some(file.map(|file| file.doc)),
    }
}

const COLS: [Col; 6] = [
    Col::new("Name", 0.24),
    Col::new("Title", 0.25),
    Col::new("Reads", 0.15),
    Col::number("Columns", 0.10),
    Col::new("Checks", 0.13),
    Col::new("Tests", 0.13),
];

impl ViewsPage {
    pub fn new(settings: &Path) -> Self {
        ViewsPage {
            settings: settings.to_path_buf(),
            folders: Vec::new(),
            guides: Vec::new(),
            entries: Vec::new(),
            shelf: Shelf::All,
            find: None,
            checks: None,
            tested: HashMap::new(),
            testing: None,
            new: None,
            new_guide: None,
            fetching: None,
            editor: None,
            problems: Vec::new(),
            message: Message::None,
        }
    }

    /// The page was opened: files may have changed since.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.get_or_insert_with(|| {
            let find = cx.new(|cx| InputState::new(window, cx).placeholder("Find a view"));
            cx.observe(&find, |_, _, cx| cx.notify()).detach();
            find
        });
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.shown(window, cx));
        }
        self.look(cx);
    }

    /// Reads the folders again.
    fn look(&mut self, cx: &mut Context<Self>) {
        self.problems.clear();
        self.folders = vec![own_folder(&self.settings)];
        match Workbench::read(&self.settings) {
            Ok(workbench) => self.folders.extend(workbench.saved.folders),
            Err(why) => self.problems.push(why),
        }
        self.entries.clear();
        for folder in &self.folders {
            match files_in(folder) {
                Ok(files) => self.entries.extend(files.into_iter().map(|file| Entry {
                    shelf: Shelf::Folder(folder.clone()),
                    name: file.name(),
                    tests: tests_of(&file.path),
                    origin: Origin::File(file.path),
                    json: file.json,
                    view: file.view,
                })),
                Err(why) => self.problems.push(why),
            }
        }
        let views = self.entries.iter().filter_map(|entry| match &entry.origin {
            Origin::File(path) => Some((path.as_path(), entry.view.as_ref().ok()?.name.as_str())),
            _ => None,
        });
        self.problems.extend(same_names(views));
        let (guides, problems) = guides::linked(&self.settings);
        self.problems.extend(problems);
        self.guides = guides;
        let own = self.entries.len();
        for guide in &self.guides {
            for (json, view) in guide.parsed() {
                let name = guides::name_in(json);
                let same = |e: &Entry| e.name.eq_ignore_ascii_case(&name);
                if self.entries[..own].iter().any(same) {
                    continue;
                }
                let first = self.entries[own..].iter().find(|e| same(e));
                if let Some(Origin::Guide(first)) = first.map(|e| &e.origin) {
                    self.problems.push(guide_not_used(guide, &name, first));
                    continue;
                }
                self.entries.push(Entry {
                    shelf: Shelf::Guide(guide.name.clone()),
                    origin: Origin::Guide(guide.label()),
                    name,
                    json: json.clone(),
                    view,
                    tests: None,
                });
            }
        }
        let replaced = |view: &View| {
            let same = |e: &Entry| e.name.eq_ignore_ascii_case(&view.name);
            self.entries.iter().any(same)
        };
        let included: Vec<Entry> = starters()
            .into_iter()
            .filter(|view| !replaced(view))
            .map(|view| Entry {
                shelf: Shelf::Included,
                origin: Origin::Included,
                name: view.name.clone(),
                json: view.json.clone(),
                view: Ok(view),
                tests: None,
            })
            .collect();
        self.entries.extend(included);
        if let Shelf::Folder(folder) = &self.shelf
            && !self.folders.contains(folder)
        {
            self.shelf = Shelf::All;
        }
        if let Shelf::Guide(name) = &self.shelf
            && !self.guides.iter().any(|guide| guide.name == *name)
        {
            self.shelf = Shelf::All;
        }
        self.check(cx);
        cx.notify();
    }

    /// Checks the views and runs their tests, those that were not yet.
    fn check(&mut self, cx: &mut Context<Self>) {
        let checks = self.checks.get_or_insert_with(|| {
            let checks = Checks::shared(cx);
            cx.observe(&checks, |_, _, cx| cx.notify()).detach();
            checks
        });
        let texts: Vec<String> = self.entries.iter().map(|e| e.json.clone()).collect();
        checks.update(cx, |checks, cx| checks.check(texts, cx));
        let tests = |e: &Entry| match &e.origin {
            Origin::File(path) => Some((path.clone(), e.json.clone(), e.tests.clone()?.ok()?)),
            _ => None,
        };
        let mut tests: Vec<(PathBuf, String, Value)> =
            self.entries.iter().filter_map(tests).collect();
        self.tested.retain(|file, (text, doc, _)| {
            tests
                .iter()
                .any(|(f, t, d)| f == file && t == text && d == doc)
        });
        tests.retain(|(file, ..)| !self.tested.contains_key(file));
        self.testing = (!tests.is_empty()).then(|| {
            cx.spawn(async move |this, cx| {
                for (file, text, doc) in tests {
                    let test = trial::test(process::program(), text.clone(), doc.clone());
                    let test = cx.background_executor().spawn(test).await;
                    let went = test.map(|(ended, _)| {
                        let passed = ended.iter().filter(|test| test.passed).count();
                        (passed, ended.len())
                    });
                    let tested = this.update(cx, |this, cx| {
                        this.tested.insert(file, (text, doc, went));
                        cx.notify();
                    });
                    if tested.is_err() {
                        return;
                    }
                }
            })
        });
    }

    fn open(&mut self, origin: Origin, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.message = Message::None;
        let settings = self.settings.clone();
        let editor = cx.new(|cx| ViewEditor::new(&settings, origin, text, window, cx));
        let asks = cx.subscribe(&editor, |this, _, ask: &view_editor::Ask, cx| match ask {
            view_editor::Ask::Close => {
                this.editor = None;
                this.look(cx);
            }
            view_editor::Ask::Build(name, data) => cx.emit(Build(name.clone(), data.clone())),
        });
        self.editor = Some((editor, asks));
        cx.notify();
    }

    /// Saves the one that is open.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.save(|_, _, _| {}, window, cx));
        }
    }

    /// Does `then` once no edit would be lost by it.
    pub fn leave(
        &mut self,
        then: impl FnOnce(&mut Window, &mut gpui_kit::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &self.editor {
            Some((editor, _)) => editor.update(cx, |editor, cx| {
                editor.leave(|_, window, cx| then(window, cx), window, cx)
            }),
            None => then(window, cx),
        }
    }

    /// Whether a view has edits that are not saved.
    pub fn changed(&self, cx: &mut Context<Self>) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|(editor, _)| editor.update(cx, |editor, cx| editor.changed(cx)))
    }

    fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut field = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let (name, resource) = (field("BloodPressures"), field("Observation"));
        let tried = Workbench::read(&self.settings).ok();
        let exported = tried
            .and_then(|workbench| types_in(&workbench.saved.data?).ok())
            .unwrap_or_default();
        let listing = cx.spawn(async move |this, cx| {
            let types = trial::types(process::program());
            let Ok(types) = cx.background_executor().spawn(types).await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(new) = &mut this.new {
                    new.types = types;
                    cx.notify();
                }
            });
        });
        self.new = Some(NewView {
            name,
            _typed: cx.observe(&resource, |_, _, cx| cx.notify()),
            resource,
            types: Vec::new(),
            exported: exported.into_iter().collect(),
            _listing: listing,
            folder: match &self.shelf {
                Shelf::Folder(folder) => folder.clone(),
                Shelf::All | Shelf::Included | Shelf::Guide(_) => own_folder(&self.settings),
            },
            message: Message::None,
        });
        cx.notify();
    }

    /// Opens the view that the fields describe. Its file is made when it is
    /// saved.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = &mut self.new else {
            return;
        };
        let name = new.name.read(cx).value().trim().to_string();
        let resource = new.resource.read(cx).value().trim().to_string();
        let file = new.folder.join(format!("{name}.json"));
        let text = first_text(&name, &resource);
        let problem = if name.is_empty() {
            Some("Enter a name.".to_string())
        } else if resource.is_empty() {
            Some("Enter the type of resource it reads.".to_string())
        } else if !resource.starts_with(|c: char| c.is_ascii_uppercase()) {
            Some("FHIR's types begin with a capital, such as Patient or Observation.".into())
        } else if !new.types.is_empty() && !new.types.contains(&resource) {
            Some(format!("{resource} is not a type of FHIR resource."))
        } else if let Err(why) = View::parse(text.clone(), true) {
            Some(why)
        } else if file.exists() {
            Some(format!("{} is already there.", short(&file)))
        } else {
            None
        };
        if let Some(problem) = problem {
            new.message = Message::Problem(problem.into());
            cx.notify();
            return;
        }
        self.new = None;
        self.open(Origin::New(file), text, window, cx);
    }

    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.add(folder, cx));
            }
        })
        .detach();
    }

    fn add(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if !self.folders.contains(&folder) {
            let added = folder.clone();
            self.change(|folders| folders.push(added));
        }
        self.shelf = Shelf::Folder(folder);
        self.look(cx);
    }

    fn change(&mut self, change: impl FnOnce(&mut Vec<PathBuf>)) {
        let changed = Workbench::read(&self.settings)
            .and_then(|mut workbench| workbench.change(|saved| change(&mut saved.folders)));
        self.message = match changed {
            Ok(()) => Message::None,
            Err(why) => Message::Problem(why.into()),
        };
    }

    fn start_guide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://icr.healthcampaigns.org"));
        from.update(cx, |from, cx| from.focus(window, cx));
        self.new_guide = Some(NewGuide {
            _entered: on_enter(&[&from], window, cx, |this, _, cx| this.link(cx)),
            from,
            message: Message::None,
        });
        cx.notify();
    }

    /// Links the guide that the field names, and shows its views.
    fn link(&mut self, cx: &mut Context<Self>) {
        let Some(new) = self.new_guide.as_mut().filter(|_| self.fetching.is_none()) else {
            return;
        };
        let from = new.from.read(cx).value().trim().to_string();
        new.message = Message::Info("Getting the guide…".into());
        self.fetch(from, None, cx);
    }

    /// Fetches the guide again.
    fn get_newest(&mut self, guide: Guide, cx: &mut Context<Self>) {
        if self.fetching.is_none() {
            self.message = Message::Info(format!("Getting {}…", guide.name).into());
            self.fetch(newest(&guide.from), Some(guide), cx);
        }
    }

    fn fetch(&mut self, from: String, earlier: Option<Guide>, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        let fetched = cx.background_spawn(async move { Guide::fetch(&settings, &from) });
        self.fetching = Some(cx.spawn(async move |this, cx| {
            let fetched = fetched.await;
            let _ = this.update(cx, |this, cx| this.fetched(fetched, earlier, cx));
        }));
        cx.notify();
    }

    fn fetched(
        &mut self,
        fetched: Result<Guide, String>,
        earlier: Option<Guide>,
        cx: &mut Context<Self>,
    ) {
        self.fetching = None;
        let known = self.guides.iter();
        let kept = fetched.and_then(|guide| {
            let linked = { known }.find(|g| g.name == guide.name).cloned();
            match (&earlier, linked) {
                (Some(earlier), _) if earlier.name != guide.name => Err(format!(
                    "{} now has another guide, {}. Link it if you want that one.",
                    earlier.from, guide.name
                )),
                (None, Some(linked)) => Err(format!(
                    "{} is linked already, from {}.",
                    linked.name, linked.from
                )),
                _ => guide.save(&self.settings).map(|()| guide),
            }
        });
        let message = match (&kept, &earlier) {
            (Err(why), _) => Message::Problem(why.clone().into()),
            (Ok(guide), Some(earlier)) => {
                let changes = earlier.changes(guide);
                Message::Good(format!("Now {}. {changes}", guide.label()).into())
            }
            (Ok(guide), None) if guide.views.is_empty() => Message::Info(
                format!("Linked {}. It has no SQL-on-FHIR views.", guide.label()).into(),
            ),
            (Ok(guide), None) => Message::Good(format!("Linked {}", guide.label()).into()),
        };
        match (&mut self.new_guide, &kept) {
            (Some(new), Err(_)) => new.message = message,
            (_, Ok(guide)) => {
                self.new_guide = None;
                self.shelf = Shelf::Guide(guide.name.clone());
                self.message = message;
            }
            (None, Err(_)) => self.message = message,
        }
        self.look(cx);
    }

    fn unlink(&mut self, name: &str, cx: &mut Context<Self>) {
        self.message = match guides::unlink(&self.settings, name) {
            Ok(()) => Message::None,
            Err(why) => Message::Problem(why.into()),
        };
        self.look(cx);
    }

    fn open_folder(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let made = match folder == own_folder(&self.settings) {
            true => make_private_dir(folder),
            false => Ok(()),
        };
        match made {
            Ok(()) => cx.open_with_system(folder),
            Err(e) => {
                self.message = Message::Problem(format!("Could not make the folder: {e}").into())
            }
        }
        cx.notify();
    }

    fn folder_name(&self, folder: &Path) -> String {
        match folder == own_folder(&self.settings) {
            true => "Your views".to_string(),
            false => file_name(folder),
        }
    }

    fn shelves(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let count = |shelf: &Shelf| self.entries.iter().filter(|e| e.shelf == *shelf).count();
        let folders = self.folders.iter().map(|folder| {
            let shelf = Shelf::Folder(folder.clone());
            (self.folder_name(folder), count(&shelf), shelf)
        });
        let guides = self.guides.iter().map(|guide| {
            let shelf = Shelf::Guide(guide.name.clone());
            (guide.name.clone(), count(&shelf), shelf)
        });
        let shelves = std::iter::once(("All views".to_string(), self.entries.len(), Shelf::All))
            .chain(folders)
            .chain(guides)
            .chain([(
                "Included".to_string(),
                count(&Shelf::Included),
                Shelf::Included,
            )])
            .enumerate()
            .map(|(i, (name, count, shelf))| self.shelf_entry(i, name, count, shelf, cx));
        div()
            .id("folders")
            .v_flex()
            .flex_none()
            .w(px(204.))
            .h_full()
            .p(px(10.))
            .gap(px(2.))
            .border_r_1()
            .border_color(cx.theme().border)
            .overflow_y_scroll()
            .children(shelves)
            .child(
                div().h_flex().pt(px(6.)).child(
                    Button::new("add-folder")
                        .ghost()
                        .small()
                        .label("Add folder…")
                        .on_click(cx.listener(|this, _, window, cx| this.add_folder(window, cx))),
                ),
            )
            .child(
                div().h_flex().child(
                    Button::new("link-guide")
                        .ghost()
                        .small()
                        .label("Link a guide…")
                        .on_click(cx.listener(|this, _, window, cx| this.start_guide(window, cx))),
                ),
            )
    }

    fn shelf_entry(
        &self,
        i: usize,
        name: String,
        count: usize,
        shelf: Shelf,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let chosen = shelf == self.shelf;
        div()
            .id(("folder", i))
            .role(gpui_kit::Role::Tab)
            .aria_label(name.clone())
            .aria_selected(chosen)
            .h_flex()
            .px(px(10.))
            .py(px(6.))
            .rounded(theme.radius)
            .tab_index(0)
            .focus_visible(|this| this.bg(theme.list_hover))
            .when(chosen, |this| this.bg(theme.list_active).font_semibold())
            .when(!chosen, |this| this.hover(|this| this.bg(theme.list_hover)))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(muted(count.to_string(), cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.shelf = shelf.clone();
                cx.notify();
            }))
            .test_support()
    }

    /// The badge that says what a check found.
    fn checked(&self, entry: &Entry, cx: &Context<Self>) -> Div {
        let checks = self.checks.as_ref().map(|checks| checks.read(cx));
        match checks.and_then(|checks| checks.found(&entry.json)) {
            None => muted("Checking…", cx),
            Some(problems) => count_badge(problems, cx).unwrap_or_else(|| match entry.view {
                Ok(_) => badge("OK", Tone::Good, cx),
                Err(_) => badge("Can't be used", Tone::Problem, cx),
            }),
        }
    }

    /// How the view's tests went.
    fn tested(&self, entry: &Entry, cx: &Context<Self>) -> Div {
        let went = match &entry.origin {
            Origin::File(path) => self.tested.get(path).map(|(.., went)| went),
            _ => None,
        };
        match (&entry.tests, went) {
            (None, _) => muted("None", cx),
            (Some(Err(_)), _) | (_, Some(Err(_))) => badge("Can't run", Tone::Problem, cx),
            (_, None) => muted("Running…", cx),
            (_, Some(Ok((passed, all)))) if passed == all => {
                badge(format!("{all} passed"), Tone::Good, cx)
            }
            (_, Some(Ok((passed, all)))) => {
                badge(format!("{} failed", all - passed), Tone::Problem, cx)
            }
        }
    }

    fn row(&self, i: usize, entry: &Entry, cx: &Context<Self>) -> AnyElement {
        let (title, reads, columns) = match &entry.view {
            Ok(view) => (
                view.title.clone(),
                view.resource.clone(),
                view.columns.to_string(),
            ),
            Err(why) => (why.clone(), String::new(), String::new()),
        };
        let danger = cx.theme().danger;
        let hover = cx.theme().list_hover;
        let label = format!("Open {}", entry.name);
        list_row(
            &COLS,
            [
                div()
                    .font_semibold()
                    .truncate()
                    .child(entry.name.clone())
                    .into_any_element(),
                div()
                    .truncate()
                    .when(entry.view.is_err(), |this| this.text_color(danger))
                    .child(title)
                    .into_any_element(),
                div().truncate().child(reads).into_any_element(),
                columns.into_any_element(),
                div()
                    .h_flex()
                    .child(self.checked(entry, cx))
                    .into_any_element(),
                div()
                    .h_flex()
                    .child(self.tested(entry, cx))
                    .into_any_element(),
            ],
            cx,
        )
        .id(("view", i))
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .tab_index(0)
        .cursor_pointer()
        .hover(move |this| this.bg(hover))
        .focus_visible(move |this| this.bg(hover))
        .on_click(cx.listener({
            let (origin, json) = (entry.origin.clone(), entry.json.clone());
            move |this, _, window, cx| this.open(origin.clone(), json.clone(), window, cx)
        }))
        .test_support()
        .into_any_element()
    }

    fn list_page(&self, cx: &Context<Self>) -> Div {
        let wanted = self
            .find
            .as_ref()
            .map(|find| find.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let found = |entry: &&Entry| {
            let title = entry.view.as_ref().map(|v| (&v.title, &v.resource));
            (self.shelf == Shelf::All || entry.shelf == self.shelf)
                && (entry.name.to_lowercase().contains(&wanted)
                    || title.is_ok_and(|(title, resource)| {
                        title.to_lowercase().contains(&wanted)
                            || resource.to_lowercase().contains(&wanted)
                    }))
        };
        let rows: Vec<AnyElement> = self
            .entries
            .iter()
            .filter(found)
            .enumerate()
            .map(|(i, entry)| self.row(i, entry, cx))
            .collect();
        let about = match &self.shelf {
            Shelf::Folder(folder) => Some(self.about_folder(folder, cx)),
            Shelf::Guide(name) => {
                let guide = self.guides.iter().find(|guide| guide.name == *name);
                guide.map(|guide| self.about_guide(guide, cx))
            }
            Shelf::Included => Some(div().child(muted(
                "These come with the app. Open one to see it, or to edit a copy.",
                cx,
            ))),
            Shelf::All => None,
        };
        let danger = cx.theme().danger;
        let problems = self.problems.iter().map(|why| {
            div()
                .text_color(danger)
                .child(SharedString::from(why.clone()))
        });
        let list = if rows.is_empty() {
            let why = match wanted.is_empty() {
                true if matches!(self.shelf, Shelf::Guide(_)) => "There are no views to list.",
                true => "There are no views in this folder yet.",
                false => "No view has that in its name, title or resource type.",
            };
            muted(why, cx)
        } else {
            card(cx)
                .flex_none()
                .child(list_head(&COLS, cx))
                .children(rows)
        };
        page()
            .child(
                header("Views", "SQL-on-FHIR ViewDefinitions", cx)
                    .children(
                        self.find
                            .as_ref()
                            .map(|find| div().w(px(220.)).child(Input::new(find))),
                    )
                    .child(
                        Button::new("new-view")
                            .primary()
                            .label("New view…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.start_new(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .items_start()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.shelves(cx))
                    .child(
                        body()
                            .id("views")
                            .h_full()
                            .min_w_0()
                            .overflow_y_scroll()
                            .children(self.message.line(cx))
                            .children(problems)
                            .children(about)
                            .child(list),
                    ),
            )
    }

    /// Where a folder is, and what can be done with it.
    fn about_folder(&self, folder: &Path, cx: &Context<Self>) -> Div {
        let shown = folder.to_path_buf();
        let removed = folder.to_path_buf();
        div()
            .h_flex()
            .gap(px(8.))
            .child(muted(short(folder), cx).flex_1().min_w_0().truncate())
            .child(
                Button::new("open-folder")
                    .small()
                    .label("Show in Finder")
                    .on_click(cx.listener(move |this, _, _, cx| this.open_folder(&shown, cx))),
            )
            .when(folder != own_folder(&self.settings), |this| {
                this.child(
                    Button::new("remove-folder")
                        .small()
                        .label("Remove from list")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change(|folders| folders.retain(|f| *f != removed));
                            this.look(cx);
                        })),
                )
            })
    }

    /// Which guide it is, and what can be done with it.
    fn about_guide(&self, guide: &Guide, cx: &Context<Self>) -> Div {
        let fetching = self.fetching.is_some();
        let built = match guide.built.as_str() {
            "" => String::new(),
            day => format!(", built {day}"),
        };
        let copied: Vec<String> = guide
            .parsed()
            .map(|(json, _)| guides::name_in(json))
            .filter(|name| {
                let same = |e: &Entry| e.name.eq_ignore_ascii_case(name);
                let own = |e: &&Entry| matches!(e.shelf, Shelf::Folder(_));
                self.entries.iter().filter(own).any(same)
            })
            .collect();
        let (again, name) = (guide.clone(), guide.name.clone());
        let buttons = div()
            .h_flex()
            .gap(px(8.))
            .children(web_page(&guide.from).map(|page| {
                Button::new("open-guide")
                    .small()
                    .label("Open guide")
                    .on_click(move |_, _, cx| cx.open_url(&page))
            }))
            .child(
                Button::new("get-newest")
                    .small()
                    .label("Get newest")
                    .disabled(fetching)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.get_newest(again.clone(), cx);
                    })),
            )
            .child(
                Button::new("unlink-guide")
                    .small()
                    .label("Remove from list")
                    .disabled(fetching)
                    .on_click(cx.listener(move |this, _, _, cx| this.unlink(&name, cx))),
            );
        div()
            .v_flex()
            .gap(px(6.))
            .child(
                div()
                    .h_flex()
                    .gap(px(8.))
                    .child(section(guide.title.clone()).flex_1().min_w_0().truncate())
                    .child(buttons),
            )
            .child(muted(
                format!(
                    "Version {}{built}. From {}, {}.",
                    guide.version,
                    guide.from,
                    local_time(guide.fetched)
                ),
                cx,
            ))
            .when(!copied.is_empty(), |this| {
                this.child(muted(
                    format!("Not listed, as you have your own: {}", copied.join(", ")),
                    cx,
                ))
            })
    }

    fn guide_page(&self, new: &NewGuide, cx: &Context<Self>) -> Div {
        let fetching = self.fetching.is_some();
        let back = Button::new("close-new-guide")
            .link()
            .label("Views")
            .accessibility_label("Back to views")
            .on_click(cx.listener(|this, _, _, cx| {
                this.new_guide = None;
                this.fetching = None;
                cx.notify();
            }));
        let from = new.from.clone();
        page()
            .child(
                header_under(back, "Link a guide", "", cx).child(
                    Button::new("link-this-guide")
                        .primary()
                        .label("Link")
                        .disabled(fetching)
                        .on_click(cx.listener(|this, _, _, cx| this.link(cx))),
                ),
            )
            .child(
                body()
                    .max_w(px(620.))
                    .child(muted(
                        "A FHIR implementation guide can publish SQL-on-FHIR views. Link one to \
                         make tables from its views, or to edit copies of them.",
                        cx,
                    ))
                    .child(labelled(
                        "Address or package file",
                        div()
                            .h_flex()
                            .gap_2()
                            .child(Input::new(&new.from).disabled(fetching))
                            .child(
                                Button::new("choose-package")
                                    .label("Choose…")
                                    .disabled(fetching)
                                    .on_click(move |_, window, cx| {
                                        choose_path(&from, false, window, cx)
                                    }),
                            ),
                    ))
                    .child(muted(
                        "The address of the guide's site, its package.tgz, or a package of the \
                         FHIR registry as name#version, such as hl7.fhir.us.core#7.0.0.",
                        cx,
                    ))
                    .children(new.message.line(cx)),
            )
    }

    fn types_offered(&self, new: &NewView, cx: &Context<Self>) -> Option<Div> {
        let typed = new.resource.read(cx).value();
        let offered = offered(&typed, &new.types, &new.exported);
        if offered.is_empty() || offered == [typed.trim()] {
            return None;
        }
        let types = offered.into_iter().map(|name| {
            let chosen = name.clone();
            Button::new(SharedString::from(format!("type-{name}")))
                .small()
                .label(name)
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(new) = &this.new {
                        new.resource
                            .update(cx, |field, cx| field.set_value(chosen.clone(), window, cx));
                    }
                }))
        });
        Some(div().h_flex().flex_wrap().gap(px(6.)).children(types))
    }

    fn new_page(&self, new: &NewView, cx: &Context<Self>) -> Div {
        let close = cx.listener(|this, _, _, cx| {
            this.new = None;
            cx.notify();
        });
        let back = Button::new("close-new-view")
            .link()
            .label("Views")
            .accessibility_label("Back to views")
            .on_click(close);
        page()
            .child(
                header_under(back, "New view", "", cx).child(
                    Button::new("create-view")
                        .primary()
                        .label("Create")
                        .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                ),
            )
            .child(
                body()
                    .max_w(px(520.))
                    .child(labelled("Name", Input::new(&new.name)))
                    .child(muted(
                        "Letters, digits and _. It names the file and the table.",
                        cx,
                    ))
                    .child(labelled("One row per", Input::new(&new.resource)))
                    .child(muted(
                        "A FHIR resource type, such as Patient or Observation.",
                        cx,
                    ))
                    .children(self.types_offered(new, cx))
                    .when(self.folders.len() > 1, |this| {
                        this.child(labelled(
                            "Folder",
                            div().h_flex().flex_wrap().gap(px(6.)).children(
                                self.folders.iter().enumerate().map(|(i, folder)| {
                                    let chosen = folder.clone();
                                    Button::new(("new-in", i))
                                        .small()
                                        .label(self.folder_name(folder))
                                        .toggled(*folder == new.folder)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(new) = &mut this.new {
                                                new.folder = chosen.clone();
                                            }
                                            cx.notify();
                                        }))
                                }),
                            ),
                        ))
                    })
                    .children(new.message.line(cx)),
            )
    }
}

/// The view that a new file starts with.
fn first_text(name: &str, resource: &str) -> String {
    let view = json!({
        "resourceType": "ViewDefinition",
        // A saved query names the views it reads by it.
        "url": format!("https://example.org/fhir/ViewDefinition/{name}"),
        "name": name,
        "status": "draft",
        "resource": resource,
        "select": [{"column": [
            {"name": "id", "path": "getResourceKey()", "type": "string"}
        ]}]
    });
    format!("{view:#}\n")
}

impl Render for ViewsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match (&self.editor, &self.new, &self.new_guide) {
            (Some((editor, _)), ..) => editor.clone().into_any_element(),
            (None, Some(new), _) => self.new_page(new, cx).into_any_element(),
            (None, None, Some(new)) => self.guide_page(new, cx).into_any_element(),
            (None, None, None) => self.list_page(cx).into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[test]
    fn types_are_offered_for_what_was_typed() {
        let list = |types: &[&str]| types.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let types = list(&["Encounter", "InpatientStay", "Patient", "PatientLink"]);
        let exported = list(&["Patient"]);
        assert_eq!(offered("", &types, &exported), ["Patient"]);
        assert_eq!(
            offered("patients", &types, &exported),
            ["Patient", "PatientLink", "InpatientStay"]
        );
        assert_eq!(offered("patient", &types, &exported), ["Patient"]);
        assert!(offered("x", &types, &exported).is_empty());
    }

    #[gpui_kit::test]
    fn views_are_listed_by_folder_and_new_ones_are_checked(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let added = dir.path().join("team");
        std::fs::create_dir(&added).unwrap();
        std::fs::write(added.join("a.json"), first_text("Patients", "Patient")).unwrap();
        std::fs::write(added.join("b.json"), r#"{"resourceType": "ViewDefinition""#).unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|_, _| ViewsPage::new(dir.path()));
        window
            .update(cx, |page, window, cx| {
                page.shown(window, cx);
                assert_eq!(page.entries.len(), starters().len());
                page.add(added.clone(), cx);
                assert_eq!(page.shelf, Shelf::Folder(added.clone()));
                let names: Vec<&str> = page.entries.iter().map(|e| e.name.as_str()).collect();
                assert_eq!(names[..2], ["Patients", "b.json"]);
                assert!(page.entries[0].tests.is_none());
                let tests = added.join("tests");
                std::fs::create_dir(&tests).unwrap();
                std::fs::write(tests.join("a.json"), r#"{"tests": [{"title": "t"}]}"#).unwrap();
                std::fs::write(tests.join("b.json"), "{").unwrap();
                page.look(cx);
                assert!(matches!(page.entries[0].tests, Some(Ok(_))));
                assert!(matches!(page.entries[1].tests, Some(Err(_))));
                // The person's is listed in place of the included one.
                assert_eq!(page.entries.len(), starters().len() + 1);

                page.start_new(window, cx);
                let fill = |page: &ViewsPage,
                            name: &str,
                            window: &mut Window,
                            cx: &mut Context<ViewsPage>| {
                    let new = page.new.as_ref().unwrap();
                    for (field, value) in [(&new.name, name), (&new.resource, "Observation")] {
                        let value = value.to_string();
                        field.update(cx, |f, cx| f.set_value(value, window, cx));
                    }
                };
                for (name, why) in [
                    ("", "Enter a name"),
                    ("a b", "only letters"),
                    ("a", "already there"),
                ] {
                    fill(page, name, window, cx);
                    page.create(window, cx);
                    let problem = page.new.as_ref().unwrap().message.problem();
                    assert!(problem.contains(why), "{problem}");
                }
                fill(page, "Pressures", window, cx);
                page.create(window, cx);
                assert!(page.new.is_none() && page.editor.is_some());
                assert!(page.changed(cx));
                assert!(!added.join("Pressures.json").exists());

                page.change(|folders| folders.clear());
                page.look(cx);
                assert_eq!(page.shelf, Shelf::All);
                assert!(added.join("a.json").exists());
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_guide_is_linked_fetched_again_and_removed(cx: &mut TestAppContext) {
        use crate::guides::tests::{guide, view};
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings");
        cx.update(gpui_kit::init);
        let (page, cx) = cx.add_window_view(|_, _| ViewsPage::new(&settings));
        let from = guide(dir.path(), "1.0.0", &[view("A", "id"), view("B", "id")]);
        let link = |cx: &mut gpui_kit::VisualTestContext| {
            page.update_in(cx, |page, window, cx| {
                page.shown(window, cx);
                page.start_guide(window, cx);
                let field = page.new_guide.as_ref().unwrap().from.clone();
                field.update(cx, |field, cx| field.set_value(from.clone(), window, cx));
                page.link(cx);
            });
            cx.run_until_parked();
        };
        let listed = |page: &ViewsPage| -> Vec<String> {
            let of_guide = |e: &&Entry| matches!(e.shelf, Shelf::Guide(_));
            let entries = page.entries.iter().filter(of_guide);
            entries.map(|e| e.name.clone()).collect()
        };
        link(cx);
        page.update(cx, |page, _| {
            assert!(page.new_guide.is_none());
            assert_eq!(page.shelf, Shelf::Guide("org.example.guide".into()));
            assert_eq!(listed(page), ["A", "B"]);
        });
        // Not twice.
        link(cx);
        page.update(cx, |page, _| {
            let new = page.new_guide.take().unwrap();
            assert!(matches!(new.message, Message::Problem(_)));
        });

        // A view of the person's own is used in place of the guide's.
        let own = own_folder(&settings);
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("A.json"), first_text("A", "Patient")).unwrap();
        guide(dir.path(), "1.1.0", &[view("A", "id"), view("C", "id")]);
        page.update(cx, |page, cx| {
            let linked = page.guides[0].clone();
            page.get_newest(linked, cx)
        });
        cx.run_until_parked();
        page.update(cx, |page, cx| {
            assert_eq!(listed(page), ["C"]);
            assert_eq!(page.guides[0].version, "1.1.0");
            let Message::Good(said) = &page.message else {
                panic!("not fetched");
            };
            assert!(said.contains("Added: C. Removed: B."), "{said}");
            let library = crate::views::Library::of(&settings);
            let guide = |name: &str| {
                let view = library.views.iter().find(|view| view.name == name);
                view.unwrap().guide.clone()
            };
            assert_eq!(guide("A"), None);
            assert_eq!(guide("C").as_deref(), Some("org.example.guide 1.1.0"));
            page.unlink("org.example.guide", cx);
            assert!(listed(page).is_empty() && page.shelf == Shelf::All);
        });
    }
}
