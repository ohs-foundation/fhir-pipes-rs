// ABOUTME: The page of a source of boundary and site files: which columns are used, and the import that makes Locations of them.
// ABOUTME: The files are read when their path changes, to offer their columns and to suggest which are which.

use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Div, Entity, EventEmitter, SharedString, Task, Window, div, px,
};
use jiff::Timestamp;

use crate::export_page::{note_problem, why_failed};
use crate::jobs::{duration, thousands};
use crate::places::{self, Found, Level, PlacesWork, issue_text};
use crate::process::{self, Event, Outcome, Run};
use crate::settings::typed_folder;
use crate::source_import::in_the_way_of;
use crate::source_page::Ask;
use crate::sources::{LastImport, Source};
use crate::ui::{
    self, Message, Output, Tone, badge, body, choose_path, follow, header_under, labelled, muted,
    page,
};

/// A file whose columns are offered.
struct File {
    path: Entity<InputState>,
    /// The path that was read last.
    read: PathBuf,
    found: Option<Result<Found, String>>,
    reading: Task<()>,
}

impl File {
    fn found(&self) -> Option<&Found> {
        self.found.as_ref()?.as_ref().ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Which {
    Boundaries,
    Sites,
}

/// The import that is running.
struct Started {
    work: PlacesWork,
    clock: Instant,
    /// Why it failed, as far as its standard error has said.
    problem: Option<String>,
    /// The sites are being read, and not the boundaries.
    sites: bool,
    stopping: bool,
}

pub struct PlacesPage {
    source: Source,
    boundaries: File,
    sites: File,
    country: Entity<InputState>,
    country_code: Entity<InputState>,
    site_type: Entity<InputState>,
    profile: Entity<InputState>,
    out: Entity<InputState>,
    started: Option<Started>,
    run: Option<Run>,
    message: Message,
    /// What the last import could not do.
    issues: Vec<String>,
    /// The folder of the import that finished last while the page was open.
    imported: Option<PathBuf>,
    output: Output,
}

impl EventEmitter<Ask> for PlacesPage {}

impl PlacesPage {
    pub fn new(source: Source, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |value: String, placeholder: &'static str| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let path = |path: &PathBuf| path.display().to_string();
        let file = |path: Entity<InputState>| File {
            path,
            read: PathBuf::new(),
            found: None,
            reading: Task::ready(()),
        };
        let places = &source.places;
        let mut this = PlacesPage {
            boundaries: file(field(path(&places.boundaries), "A GeoJSON file")),
            sites: file(field(path(&places.sites), "Optional: a CSV file")),
            country: field(places.country.clone(), "Such as Sierra Leone"),
            country_code: field(places.country_code.clone(), "Such as SLE"),
            site_type: field(places.site_type.clone(), "Such as facility"),
            profile: field(path(&places.profile), "Optional: a profile.toml"),
            out: field(path(&source.import.out), "Folder for the NDJSON files"),
            source,
            started: None,
            run: None,
            message: Message::None,
            issues: Vec::new(),
            imported: None,
            output: Output::new(cx),
        };
        for which in [Which::Boundaries, Which::Sites] {
            // Choosing a file sets the field without an event of its own.
            let path = this.file(which).path.clone();
            cx.observe(&path, move |this, _, cx| this.look(which, cx))
                .detach();
            this.look(which, cx);
        }
        this
    }

    fn file(&mut self, which: Which) -> &mut File {
        match which {
            Which::Boundaries => &mut self.boundaries,
            Which::Sites => &mut self.sites,
        }
    }

    pub fn running(&self) -> bool {
        self.started.is_some()
    }

    /// Reads the file if its path is another one now.
    fn look(&mut self, which: Which, cx: &mut Context<Self>) {
        let path = typed_folder(&self.file(which).path.read(cx).value());
        let file = self.file(which);
        if path == file.read {
            return;
        }
        file.read.clone_from(&path);
        file.found = None;
        file.reading = Task::ready(());
        cx.notify();
        if !path.is_file() {
            return;
        }
        let read = cx.background_executor().spawn(async move {
            match which {
                Which::Boundaries => places::read_boundaries(&path),
                Which::Sites => places::read_sites(&path),
            }
        });
        self.file(which).reading = cx.spawn(async move |this, cx| {
            let found = read.await;
            let _ = this.update(cx, |this, cx| {
                this.file(which).found = Some(found);
                this.suggest();
                cx.notify();
            });
        });
    }

    /// Chooses the columns that can be told by their names, and leaves out
    /// the ones the files do not have.
    fn suggest(&mut self) {
        let places = &mut self.source.places;
        let has = |found: &Found, name: &str| found.fields.iter().any(|f| f.name == name);
        if let Some(found) = self.boundaries.found() {
            let known = places.levels.iter().all(|level| has(found, &level.name));
            if places.levels.is_empty() || !known {
                places.levels = places::guess_levels(found);
            }
            if places.levels.is_empty() {
                places.levels.push(Level::default());
            }
        }
        if let Some(found) = self.sites.found() {
            let guess = places::guess_columns(found);
            let columns = &mut places.columns;
            for (column, guess) in [
                (&mut columns.id, guess.id),
                (&mut columns.name, guess.name),
                (&mut columns.latitude, guess.latitude),
                (&mut columns.longitude, guess.longitude),
            ] {
                if !has(found, column) {
                    *column = guess;
                }
            }
            for level in &mut places.levels {
                if !has(found, &level.site) {
                    level.site.clear();
                }
            }
            if let Some(units) = self.boundaries.found() {
                places::guess_site_levels(&mut places.levels, units, found);
            }
        }
    }

    /// Takes in what was typed.
    fn entered(&mut self, cx: &Context<Self>) {
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
        let path = |field: &Entity<InputState>| typed_folder(&text(field));
        let places = &mut self.source.places;
        places.boundaries = path(&self.boundaries.path);
        places.sites = path(&self.sites.path);
        places.country = text(&self.country);
        places.country_code = text(&self.country_code);
        places.site_type = text(&self.site_type);
        places.profile = path(&self.profile);
        self.source.import.out = path(&self.out);
    }

    fn problem(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.started = None;
        self.output.clear();
        self.message = Message::Problem(why.into());
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        self.entered(cx);
        let out = self.source.import.out.clone();
        if !out.is_absolute() {
            return self.problem("Choose an output folder.", cx);
        }
        let work = match PlacesWork::new(self.source.places.clone()) {
            Ok(work) => work,
            Err(why) => return self.problem(why, cx),
        };
        if let Some(file) = in_the_way_of(self.source.places.writes(), &out) {
            return self.problem(
                format!(
                    "The folder has a {file} that did not come from an import, and it would be \
                     replaced. Choose another folder."
                ),
                cx,
            );
        }
        cx.emit(Ask::Save(Box::new(self.source.clone())));
        self.imported = None;
        self.issues.clear();
        self.output.clear();
        let call = work.boundaries();
        self.started = Some(Started {
            work,
            clock: Instant::now(),
            problem: None,
            sites: false,
            stopping: false,
        });
        self.run_call("Reading the boundaries…", &call, cx);
    }

    fn run_call(&mut self, says: &'static str, call: &process::Call, cx: &mut Context<Self>) {
        match process::start(call) {
            Ok((run, events)) => {
                self.run = Some(run);
                self.message = Message::Info(says.into());
                follow(events, cx, |this, event, cx| this.on_event(event, cx));
            }
            Err(why) => self.problem(why, cx),
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let (Some(run), Some(started)) = (&self.run, &mut self.started) {
            run.stop();
            started.stopping = true;
            self.message = Message::Info(ui::STOPPING.into());
            cx.notify();
        }
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Out(line) => self.output.push(line),
            Event::Err(line) => {
                if let Some(started) = &mut self.started {
                    note_problem(&mut started.problem, &line);
                }
                self.output.push(line);
            }
            Event::Ended(outcome) => {
                self.run = None;
                self.ended(outcome, cx);
            }
        }
    }

    fn ended(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        let Some(mut started) = self.started.take() else {
            return;
        };
        if outcome == Outcome::Succeeded
            && !started.stopping
            && !started.sites
            && let Some(call) = started.work.sites()
        {
            started.sites = true;
            // What the boundaries had to say is not why the sites fail.
            started.problem = None;
            self.started = Some(started);
            return self.run_call("Reading the sites…", &call, cx);
        }
        let seconds = started.clock.elapsed().as_secs();
        let took = duration(seconds);
        self.message = match outcome {
            Outcome::Succeeded if !started.stopping => {
                let out = &self.source.import.out;
                match started.work.publish(out) {
                    Ok(counts) => {
                        let total = thousands(counts.values().sum());
                        self.imported = Some(out.clone());
                        let issues = started.work.issues().into_iter();
                        self.issues = issues.map(|(kind, n)| issue_text(&kind, n)).collect();
                        self.source.last = Some(LastImport {
                            at: Timestamp::now(),
                            seconds,
                            counts,
                        });
                        cx.emit(Ask::Save(Box::new(self.source.clone())));
                        Message::Good(format!("Imported {total} resources in {took}").into())
                    }
                    Err(why) => Message::Problem(why.into()),
                }
            }
            Outcome::Succeeded | Outcome::Stopped => {
                Message::Stopped(format!("Stopped after {took}. No resources were written.").into())
            }
            Outcome::Failed(why) => {
                let why = why_failed(started.problem, why);
                Message::Problem(format!("Failed after {took}: {why}").into())
            }
        };
    }

    /// A button that shows which of a file's columns is used, and offers the
    /// others. `none` is what an optional one says without a column.
    fn pick(
        &self,
        id: impl Into<SharedString>,
        which: Which,
        current: &str,
        none: Option<&'static str>,
        cx: &Context<Self>,
        set: impl Fn(&mut Source, String) + Clone + 'static,
    ) -> AnyElement {
        let file = match which {
            Which::Boundaries => &self.boundaries,
            Which::Sites => &self.sites,
        };
        let fields = file.found().map_or(&[][..], |found| &found.fields);
        let mut choices: Vec<(String, SharedString)> = Vec::new();
        choices.extend(none.map(|none| (String::new(), none.into())));
        choices.extend(fields.iter().map(|field| {
            let mut example: String = field.example.chars().take(30).collect();
            if example.len() < field.example.len() {
                example.push('…');
            }
            let shown = match example.is_empty() {
                true => field.name.clone(),
                false => format!("{}  ({example})", field.name),
            };
            (field.name.clone(), shown.into())
        }));
        let label = match current {
            "" => none.unwrap_or("Choose…").to_string(),
            name => name.to_string(),
        };
        let (this, checked) = (cx.entity(), current.to_string());
        Button::new(id.into())
            .label(label)
            .dropdown_caret(true)
            .disabled(self.running() || fields.is_empty())
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.scrollable(true).max_h(px(360.));
                choices.iter().fold(menu, |menu, (name, shown)| {
                    let (this, name, set) = (this.clone(), name.clone(), set.clone());
                    menu.item(
                        PopupMenuItem::new(shown.clone())
                            .checked(checked == name)
                            .on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| {
                                    set(&mut this.source, name.clone());
                                    cx.notify();
                                });
                            }),
                    )
                })
            })
            .into_any_element()
    }

    /// The path of a file, with what was found in it.
    fn file_field(
        &self,
        label: &'static str,
        id: &'static str,
        which: Which,
        about: &'static str,
        cx: &Context<Self>,
    ) -> Div {
        let (file, one) = match which {
            Which::Boundaries => (&self.boundaries, "features"),
            Which::Sites => (&self.sites, "rows"),
        };
        let found = match &file.found {
            Some(Ok(found)) => muted(format!("{} {one}.", thousands(found.count as u64)), cx),
            Some(Err(why)) => div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(why.clone()),
            None if file.read.is_file() => muted("Reading…", cx),
            None => muted(about, cx),
        };
        div()
            .v_flex()
            .gap(px(5.))
            .child(self.path_field(label, id, &file.path, false, cx))
            .child(found)
    }

    fn path_field(
        &self,
        label: &'static str,
        id: &'static str,
        field: &Entity<InputState>,
        folder: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let chosen = field.clone();
        let choose = Button::new(id)
            .label("Choose…")
            .disabled(self.running())
            .on_click(
                cx.listener(move |_, _, window, cx| choose_path(&chosen, folder, window, cx)),
            );
        labelled(
            label,
            div()
                .h_flex()
                .gap_2()
                .child(Input::new(field).disabled(self.running()))
                .child(choose),
        )
    }

    fn check(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        cx: &Context<Self>,
        set: fn(&mut Source, bool),
    ) -> impl IntoElement + use<> {
        Checkbox::new(id)
            .label(label)
            .checked(checked)
            .disabled(self.running())
            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                set(&mut this.source, *checked);
                cx.notify();
            }))
    }

    /// Which properties name the units of each level.
    fn levels(&self, cx: &Context<Self>) -> Div {
        let levels = &self.source.places.levels;
        let rows = levels.iter().enumerate().map(|(i, level)| {
            div()
                .h_flex()
                .gap_2()
                .child(div().w(px(56.)).text_sm().child(format!("Level {}", i + 1)))
                .child(self.pick(
                    format!("level-name-{i}"),
                    Which::Boundaries,
                    &level.name,
                    None,
                    cx,
                    move |source, name| source.places.levels[i].name = name,
                ))
                .child(muted("codes", cx))
                .child(self.pick(
                    format!("level-code-{i}"),
                    Which::Boundaries,
                    &level.code,
                    Some("None"),
                    cx,
                    move |source, code| source.places.levels[i].code = code,
                ))
        });
        let add = Button::new("add-level")
            .small()
            .label("Add level")
            .disabled(self.running())
            .on_click(cx.listener(|this, _, _, cx| {
                this.source.places.levels.push(Level::default());
                cx.notify();
            }));
        let remove = Button::new("remove-level")
            .small()
            .label("Remove last level")
            .disabled(self.running() || levels.len() < 2)
            .on_click(cx.listener(|this, _, _, cx| {
                this.source.places.levels.pop();
                cx.notify();
            }));
        div()
            .v_flex()
            .gap_2()
            .child(labelled(
                "Levels below the country, the highest first",
                div().v_flex().gap_2().children(rows),
            ))
            .child(div().h_flex().gap_2().child(add).child(remove))
            .child(muted(
                "Choose the property with the names of the units, and the one with their codes if \
                 there is one. The file has the boundaries of the last level.",
                cx,
            ))
    }

    /// Which columns of the sites are used.
    fn columns(&self, cx: &Context<Self>) -> Div {
        type Set = fn(&mut Source, String);
        let columns = &self.source.places.columns;
        let used: [(&'static str, &str, Set); 4] = [
            ("Id", &columns.id, |s, c| s.places.columns.id = c),
            ("Name", &columns.name, |s, c| s.places.columns.name = c),
            ("Latitude", &columns.latitude, |s, c| {
                s.places.columns.latitude = c
            }),
            ("Longitude", &columns.longitude, |s, c| {
                s.places.columns.longitude = c
            }),
        ];
        let used = used.map(|(label, current, set)| {
            let id = format!("column-{}", label.to_lowercase());
            labelled(label, self.pick(id, Which::Sites, current, None, cx, set))
        });
        let levels = self.source.places.levels.iter().enumerate();
        let levels = levels.map(|(i, level)| {
            div()
                .h_flex()
                .gap_2()
                .child(
                    div()
                        .min_w(px(120.))
                        .text_sm()
                        .child(match level.name.is_empty() {
                            true => format!("Level {}", i + 1),
                            false => level.name.clone(),
                        }),
                )
                .child(self.pick(
                    format!("site-level-{i}"),
                    Which::Sites,
                    &level.site,
                    Some("Not in the file"),
                    cx,
                    move |source, column| source.places.levels[i].site = column,
                ))
        });
        div()
            .v_flex()
            .gap(px(14.))
            .child(div().h_flex().flex_wrap().gap_4().children(used))
            .child(labelled(
                "Columns with the names of each site's units",
                div().v_flex().gap_2().children(levels),
            ))
            .child(
                div()
                    .v_flex()
                    .gap(px(5.))
                    .child(labelled(
                        "Type of the sites",
                        Input::new(&self.site_type).disabled(self.running()),
                    ))
                    .child(muted(
                        "The code in Location.type, such as facility, settlement or school.",
                        cx,
                    )),
            )
            .child(self.check(
                "organizations",
                "Also make an Organization of each site",
                self.source.places.organizations,
                cx,
                |source, checked| source.places.organizations = checked,
            ))
    }

    fn fields(&self, cx: &Context<Self>) -> Div {
        let running = self.running();
        div()
            .v_flex()
            .flex_none()
            .gap(px(14.))
            .max_w(px(720.))
            .child(self.file_field(
                "Boundaries",
                "choose-boundaries",
                Which::Boundaries,
                "GeoJSON in WGS 84, with one feature for each unit of the lowest level and the \
                 names of the units above it as properties.",
                cx,
            ))
            .child(
                div()
                    .h_flex()
                    .gap_4()
                    .child(div().flex_1().child(labelled(
                        "Country",
                        Input::new(&self.country).disabled(running),
                    )))
                    .child(div().w(px(180.)).child(labelled(
                        "Country code",
                        Input::new(&self.country_code).disabled(running),
                    ))),
            )
            .when(self.boundaries.found().is_some(), |this| {
                this.child(self.levels(cx)).child(self.check(
                    "dissolve",
                    "Also make boundaries for the units above the last level, from those in them",
                    self.source.places.dissolve,
                    cx,
                    |source, checked| source.places.dissolve = checked,
                ))
            })
            .child(self.file_field(
                "Sites",
                "choose-sites",
                Which::Sites,
                "A CSV file of facilities, settlements or schools, with their coordinates and the \
                 names of the units they are in. Leave it empty to import only the boundaries.",
                cx,
            ))
            .when(self.sites.found().is_some(), |this| {
                this.child(self.columns(cx))
            })
            .child(
                div()
                    .v_flex()
                    .gap(px(5.))
                    .child(self.path_field("Profile", "choose-profile", &self.profile, false, cx))
                    .child(muted(
                        "The codes and FHIR profiles that the resources get. Without a file they \
                         are those of the Integrated Campaign Registry (ICR).",
                        cx,
                    )),
            )
            .child(self.path_field("Output folder", "choose-out", &self.out, true, cx))
    }
}

impl Render for PlacesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = if self.running() {
            Button::new("stop-import")
                .danger()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("start-import")
                .primary()
                .label("Import")
                .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
        };
        let back = Button::new("back-to-sources")
            .link()
            .label("External sources")
            .accessibility_label("Back to external sources")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Back)));
        let header = header_under(back, self.source.name.clone(), "", cx).child(button);
        let counts = self.imported.is_some().then(|| self.source.last.iter());
        let counts = counts.into_iter().flatten().flat_map(|last| &last.counts);
        let ending = div()
            .h_flex()
            .flex_none()
            .flex_wrap()
            .gap(px(8.))
            .children(self.message.line(cx))
            .children(
                counts.map(|(name, n)| badge(format!("{name} {}", thousands(*n)), Tone::Plain, cx)),
            )
            .child(div().flex_1())
            .children(self.imported.clone().map(|out| {
                Button::new("make-tables")
                    .label("Make tables…")
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Tables(out.clone()))))
            }))
            .children(self.output.copy_button());
        let issues = self.issues.iter().map(|issue| muted(issue.clone(), cx));
        let output = self.output.show("import-output", cx);
        let output = output.map(|output| output.flex_none().h(px(110.)));
        // How the import went stays in view over the fields, which are long.
        let said = !matches!(self.message, Message::None);
        page()
            .child(header)
            .when(said, |this| {
                let how = body().flex_none().pb_0().gap(px(8.));
                this.child(how.child(ending).children(issues).children(output))
            })
            .child(
                body()
                    .id("places")
                    .overflow_y_scroll()
                    .child(self.fields(cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::tests::files;
    use crate::sources::Kind;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn choosing_the_files_suggests_their_columns(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (boundaries, sites) = files(dir.path());
        cx.update(gpui_kit::init);
        let source = Source {
            name: "Nigeria".into(),
            kind: Kind::Places,
            ..Source::default()
        };
        let window = cx.add_window(|window, cx| PlacesPage::new(source, window, cx));
        window
            .update(cx, |page, window, cx| {
                let path = boundaries.display().to_string();
                let field = page.boundaries.path.clone();
                field.update(cx, |field, cx| field.set_value(path, window, cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, window, cx| {
                assert_eq!(page.source.places.levels.len(), 3);
                for (field, path) in [
                    (page.sites.path.clone(), &sites),
                    (page.out.clone(), &dir.path().join("out")),
                ] {
                    let path = path.display().to_string();
                    field.update(cx, |field, cx| field.set_value(path, window, cx));
                }
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, window, cx| {
                let levels = &page.source.places.levels;
                let sites: Vec<&str> = levels.iter().map(|l| l.site.as_str()).collect();
                assert_eq!(sites, ["State", "LGA", "Ward"]);
                assert_eq!(page.source.places.columns.id, "globalid");
                // One that was chosen stays when a file is read again.
                page.source.places.columns.name = "code".into();
                page.suggest();
                assert_eq!(page.source.places.columns.name, "code");

                page.start(cx);
                assert!(page.message.problem().contains("country"));
                for (field, text) in [(&page.country, "Nigeria"), (&page.country_code, "NGA")] {
                    field.update(cx, |field, cx| field.set_value(text, window, cx));
                }
                page.start(cx);
                // Tests have no program to run.
                assert!(page.message.problem().contains("Could not run"));
                assert!(!page.running());
                assert_eq!(page.source.places.country_code, "NGA");
            })
            .unwrap();
    }
}
