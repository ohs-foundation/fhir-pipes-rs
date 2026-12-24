// ABOUTME: The tables that a query can read: the choice of where they are from, and a list of them with their columns.
// ABOUTME: An export's are made when the page is shown, and again when its files or the views have changed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AsyncApp, Context, Div, Entity, EventEmitter, PathPromptOptions, SharedString, Subscription,
    Task, TestSupportExt as _, WeakEntity, Window, div, px,
};

use crate::checks::{Checks, count_badge};
use crate::codes;
use crate::jobs::precise_duration;
use crate::process;
use crate::progress::Progress;
use crate::queries::{self, From, Table, Tables, table_name};
use crate::ui::muted;
use crate::view_editor::{counted, export_to_try, exports, first};
use crate::views::{Library, View, Workbench, file_name};
use crate::warehouses::Warehouses;

/// The exports and the warehouses, with a name for each.
fn sources(settings: &Path) -> Vec<(String, From)> {
    let exports = exports(settings)
        .into_iter()
        .map(|(name, folder)| (name, From::Export(folder)));
    let warehouses = Warehouses::read(settings)
        .map(|w| w.warehouses)
        .unwrap_or_default()
        .into_iter()
        .map(|w| (format!("{} (warehouse)", w.name), From::Warehouse(w.id)));
    exports.chain(warehouses).collect()
}

/// The person clicked this table or column, to have it in the query.
pub struct Use(pub String, pub Kind);

/// The person wants to choose the value sets and concept maps.
pub struct ChooseCodes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Table,
    Column,
}

/// What the tables were made of. They are made again when it differs.
#[derive(Debug, Clone, PartialEq)]
struct Made {
    from: From,
    /// The views' text, for an export.
    views: Vec<String>,
    /// The export's files with their sizes and times, or the time of the
    /// warehouse's refresh.
    data: Vec<(String, u64, Option<SystemTime>)>,
}

enum State {
    /// Nothing is chosen.
    Empty,
    Making {
        since: Instant,
        progress: Progress,
        _task: Task<()>,
    },
    Ready(Tables),
    Failed(String),
}

pub struct QueryTables {
    settings: PathBuf,
    from: Option<From>,
    /// The exports and the warehouses, with a name for each. `None` until they
    /// are found.
    known: Option<Rc<[(String, From)]>>,
    finding: Option<Task<()>>,
    made: Option<Made>,
    state: State,
    /// The tables of value sets and concept maps, which are there whatever
    /// the others are from, and their folder.
    codes: (Option<PathBuf>, Vec<Table>),
    /// The text of the view that each table is of.
    texts: HashMap<String, String>,
    checks: Entity<Checks>,
    _quit: Subscription,
}

impl EventEmitter<Use> for QueryTables {}
impl EventEmitter<ChooseCodes> for QueryTables {}

impl QueryTables {
    pub fn new(settings: &Path, cx: &mut Context<Self>) -> Self {
        let checks = Checks::shared(cx);
        cx.observe(&checks, |_, _, cx| cx.notify()).detach();
        QueryTables {
            settings: settings.to_path_buf(),
            from: None,
            known: None,
            finding: None,
            made: None,
            state: State::Empty,
            codes: codes::tables(settings),
            texts: HashMap::new(),
            checks,
            // The tables of an export hold patients' data. Nothing is
            // dropped when the app ends.
            _quit: cx.on_app_quit(|this, _| {
                this.state = State::Empty;
                async {}
            }),
        }
    }

    /// Where the tables are from.
    pub fn from(&self) -> Option<&From> {
        self.from.as_ref()
    }

    /// Where queries read, once there are tables: the tables, and the codes.
    pub fn folders(&self) -> Vec<PathBuf> {
        let Some(folder) = self.folder() else {
            return Vec::new();
        };
        let codes = self.codes.0.iter().cloned();
        std::iter::once(folder.to_path_buf()).chain(codes).collect()
    }

    /// The folder of the tables, once there are any.
    pub fn folder(&self) -> Option<&Path> {
        match &self.state {
            State::Ready(tables) => Some(tables.folder()),
            _ => None,
        }
    }

    pub fn tables(&self) -> Vec<Table> {
        match &self.state {
            State::Ready(tables) => tables.tables.iter().chain(&self.codes.1).cloned().collect(),
            _ => Vec::new(),
        }
    }

    pub fn views(&self) -> Vec<View> {
        Library::of(&self.settings).views
    }

    /// The page was opened: what the tables are of may have changed.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        self.look_at_codes(cx);
        self.find_sources(cx);
        // Such as the sample data, once it is removed.
        if matches!(&self.from, Some(From::Export(folder)) if !folder.is_dir()) {
            self.from = None;
            self.made = None;
            self.state = State::Empty;
            cx.notify();
        }
        if self.from.is_none() {
            let saved = Workbench::read(&self.settings).ok();
            self.from = saved
                .and_then(|w| w.saved.query)
                .filter(|from| match from {
                    From::Export(folder) => folder.is_dir(),
                    From::Warehouse(id) => self.warehouse(id).is_some(),
                })
                .or_else(|| export_to_try(&self.settings, None).map(From::Export));
        }
        self.look(cx);
    }

    /// Which value sets and concept maps are tables may have changed.
    pub fn look_at_codes(&mut self, cx: &mut Context<Self>) {
        self.codes = codes::tables(&self.settings);
        cx.notify();
    }

    /// The parquet folder of a warehouse that was refreshed.
    fn warehouse(&self, id: &str) -> Option<crate::warehouses::Warehouse> {
        let warehouses = Warehouses::read(&self.settings).ok()?;
        warehouses.get(id).cloned()
    }

    /// Makes or reads the tables, unless they are of what is there now.
    fn look(&mut self, cx: &mut Context<Self>) {
        let Some(from) = self.from.clone() else {
            return;
        };
        let views = match &from {
            From::Export(_) => self.views(),
            From::Warehouse(_) => Vec::new(),
        };
        let texts = views.iter().map(|view| view.json.clone());
        self.checks.update(cx, |checks, cx| checks.check(texts, cx));
        self.texts = views
            .iter()
            .map(|view| (table_name(&view.name), view.json.clone()))
            .collect();
        let contents = match &from {
            From::Export(_) => None,
            From::Warehouse(id) => self.warehouse(id).and_then(|w| {
                let contents = w.contents()?;
                Some((w.folder.join("parquet"), contents))
            }),
        };
        let made = Made {
            views: views.iter().map(|view| view.json.clone()).collect(),
            data: match (&from, &contents) {
                (From::Export(folder), _) => files_of(folder),
                (_, Some((_, contents))) => vec![(contents.refreshed_at.to_string(), 0, None)],
                _ => Vec::new(),
            },
            from: from.clone(),
        };
        if self.made.as_ref() == Some(&made) && !matches!(self.state, State::Failed(_)) {
            return;
        }
        self.made = Some(made);
        if matches!(from, From::Warehouse(_)) && contents.is_none() {
            self.state = State::Failed("The warehouse has no tables yet. Refresh it first.".into());
            cx.notify();
            return;
        }
        let since = Instant::now();
        let task = cx.spawn(async move |this, cx| {
            let program = process::program();
            let making = async {
                match (from, contents) {
                    (From::Export(folder), _) => {
                        let (this, mut cx) = (this.clone(), cx.clone());
                        let progress = move |line: &str| {
                            this.update(&mut cx, |this, cx| this.on_line(line, cx))
                                .unwrap_or(false)
                        };
                        queries::make(program, folder, views, progress).await
                    }
                    (_, Some((folder, contents))) => {
                        queries::read(&program, &folder, &contents.rows).await
                    }
                    (_, None) => Err("The warehouse has no tables yet.".to_string()),
                }
            };
            // The time goes on between the events.
            let made = first(making, tick(this.clone(), cx.clone())).await;
            let _ = this.update(cx, |this, cx| {
                this.state = match made {
                    Ok(tables) => State::Ready(tables),
                    Err(why) => State::Failed(why),
                };
                cx.notify();
            });
        });
        self.state = State::Making {
            since,
            progress: Progress::default(),
            _task: task,
        };
        cx.notify();
    }

    /// Whether the line was one of its progress.
    fn on_line(&mut self, line: &str, cx: &mut Context<Self>) -> bool {
        cx.notify();
        match &mut self.state {
            State::Making { progress, .. } => progress.take(line),
            _ => false,
        }
    }

    pub fn choose(&mut self, from: From, cx: &mut Context<Self>) {
        // Which is chosen is only a convenience, so a file that cannot be
        // written is no problem here.
        if let Ok(mut workbench) = Workbench::read(&self.settings) {
            let _ = workbench.change(|saved| saved.query = Some(from.clone()));
        }
        self.from = Some(from);
        self.look(cx);
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.choose(From::Export(folder), cx));
            }
        })
        .detach();
    }

    /// Looks for what can be chosen. A folder can be on a disk that is slow
    /// to answer, so not while the page is drawn.
    fn find_sources(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        let finding = cx.background_spawn(async move { sources(&settings) });
        self.finding = Some(cx.spawn(async move |this, cx| {
            let known = finding.await;
            let _ = this.update(cx, |this, cx| {
                this.known = Some(known.into());
                cx.notify();
            });
        }));
    }

    /// The button that chooses where the tables are from.
    pub fn source_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let known = self.known.clone();
        let current = self.from.clone();
        let label = match &current {
            None => "Choose an export".to_string(),
            Some(from) => known
                .iter()
                .flat_map(|known| known.iter())
                .find(|(_, other)| other == from)
                .map(|(name, _)| name.clone())
                .unwrap_or_else(|| match from {
                    From::Export(folder) => file_name(folder),
                    From::Warehouse(_) if known.is_none() => "Warehouse".to_string(),
                    From::Warehouse(_) => "A removed warehouse".to_string(),
                }),
        };
        let this = cx.entity();
        Button::new("tables-from")
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let known = known.iter().flat_map(|known| known.iter());
                let menu = known.fold(menu, |menu, (name, from)| {
                    let (this, chosen) = (this.clone(), from.clone());
                    menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(current.as_ref() == Some(from))
                            .on_click(move |_, _, cx| {
                                let from = chosen.clone();
                                this.update(cx, |this, cx| this.choose(from, cx));
                            }),
                    )
                });
                let this = this.clone();
                menu.item(PopupMenuItem::new("Choose an export's folder…").on_click(
                    move |_, window, cx| this.update(cx, |this, cx| this.choose_folder(window, cx)),
                ))
            })
    }

    /// How the making of the tables is going, or why there are none.
    pub fn status(&self, cx: &Context<Self>) -> Option<Div> {
        let box_ = div().v_flex().gap(px(10.)).p(px(20.));
        match &self.state {
            State::Ready(_) => None,
            State::Empty => Some(box_.child(muted(
                "Choose an export or a warehouse above. The tables of an export are made from \
                 your views.",
                cx,
            ))),
            State::Failed(why) => Some(
                box_.child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(SharedString::from(why.clone())),
                ),
            ),
            State::Making {
                since, progress, ..
            } => Some(
                box_.child(format!(
                    "Making the tables of your views… {}",
                    precise_duration(since.elapsed())
                ))
                .children(progress.bars("query-tables", cx)),
            ),
        }
    }

    /// What was made and how long it took.
    pub fn about(&self) -> Option<String> {
        let State::Ready(tables) = &self.state else {
            return None;
        };
        let count = counted(tables.tables.len() as u64, "table");
        Some(match self.from {
            Some(From::Export(_)) => {
                let took = precise_duration(tables.took);
                format!("{count}, made from your views in {took}")
            }
            _ => count,
        })
    }

    pub fn making(&self) -> bool {
        matches!(self.state, State::Making { .. })
    }

    fn table(&self, i: usize, table: &Table, cx: &Context<Self>) -> Div {
        let hover = cx.theme().list_hover;
        let text = self.texts.get(&table.name);
        let problems = text.and_then(|text| self.checks.read(cx).found(text));
        let entry = |id: (&'static str, usize), label: String, name: String, kind: Kind| {
            div()
                .id(id)
                .role(gpui_kit::Role::Button)
                .aria_label(label)
                .h_flex()
                .gap(px(8.))
                .px(px(8.))
                .py(px(2.))
                .rounded(cx.theme().radius)
                .tab_index(0)
                .cursor_pointer()
                .hover(move |this| this.bg(hover))
                .focus_visible(move |this| this.bg(hover))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(Use(name.clone(), kind))))
        };
        let head = entry(
            ("query-table", i),
            format!("Use {}", table.name),
            table.name.clone(),
            Kind::Table,
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_semibold()
                .child(table.name.clone()),
        )
        .children(problems.and_then(|problems| count_badge(problems, cx)))
        .children(table.rows.map(|rows| muted(counted(rows, "row"), cx)))
        .test_support();
        let columns = table.columns.iter().enumerate().map(|(j, (name, ty))| {
            entry(
                // No table has a thousand columns; ids must differ.
                ("query-column", i * 1_000 + j),
                format!("Use {}.{name}", table.name),
                name.clone(),
                Kind::Column,
            )
            .pl(px(18.))
            .text_size(px(12.))
            .child(div().flex_1().min_w_0().truncate().child(name.clone()))
            .child(
                muted(queries::short_type(ty), cx)
                    .max_w(px(110.))
                    .truncate(),
            )
            .test_support()
        });
        div().v_flex().child(head).children(columns)
    }
}

/// Draws the page again while something runs, for the time it shows. Never
/// ends by itself.
pub async fn tick<T: 'static, R>(this: WeakEntity<T>, mut cx: AsyncApp) -> R {
    loop {
        let pause = Duration::from_millis(100);
        cx.background_executor().timer(pause).await;
        if this.update(&mut cx, |_, cx| cx.notify()).is_err() {
            return std::future::pending().await;
        }
    }
}

/// The NDJSON files of an export.
fn files_of(folder: &Path) -> Vec<(String, u64, Option<SystemTime>)> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut files: Vec<_> = entries
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "ndjson"))
        .filter_map(|entry| {
            let about = entry.path().metadata().ok()?;
            Some((file_name(&entry.path()), about.len(), about.modified().ok()))
        })
        .collect();
    files.sort();
    files
}

impl Render for QueryTables {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (tables, failed) = match &self.state {
            State::Ready(tables) => (tables.tables.as_slice(), tables.failed.as_slice()),
            _ => (&[][..], &[][..]),
        };
        let danger = cx.theme().danger;
        let failed = failed.iter().map(|(view, why)| {
            div()
                .px(px(8.))
                .text_size(px(12.))
                .text_color(danger)
                .child(format!("{view} has no table: {why}"))
        });
        let list = div()
            .id("query-tables")
            .v_flex()
            .flex_1()
            .min_h_0()
            .p(px(10.))
            .gap(px(12.))
            .overflow_y_scroll()
            .children(failed)
            .children(
                tables
                    .iter()
                    .enumerate()
                    .map(|(i, table)| self.table(i, table, cx)),
            )
            .children(
                self.codes
                    .1
                    .iter()
                    .enumerate()
                    .map(|(i, table)| self.table(tables.len() + i, table, cx)),
            );
        // Under the list, as the codes are at the end of a long one.
        let codes = match self.codes.1.len() as u64 {
            0 => "Value sets, concept maps".to_string(),
            1 => "1 table of codes".to_string(),
            n => format!("{n} tables of codes"),
        };
        div().v_flex().size_full().child(list).child(
            div()
                .h_flex()
                .flex_none()
                .justify_between()
                .px(px(18.))
                .py(px(8.))
                .border_t_1()
                .border_color(cx.theme().border)
                .child(muted(codes, cx))
                .child(
                    Button::new("choose-codes")
                        .small()
                        .label("Codes…")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChooseCodes))),
                ),
        )
    }
}
