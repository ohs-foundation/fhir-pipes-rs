// ABOUTME: The page that copies an export to another FHIR server, after a preview of what would be sent.
// ABOUTME: Nothing is sent before a preview of the same choices, and nothing is deleted unless that is chosen.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

use gpui_kit::component::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress as Bar;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Entity, SharedString, Subscription, Task, Window, div, px};

use crate::export_page::{note_problem, why_failed};
use crate::jobs::{precise_duration, thousands};
use crate::process::{self, Event, Outcome, Run};
use crate::server_form::saved_secret;
use crate::servers::Server;
use crate::settings::typed_folder;
use crate::transfer::{self, Found, Mode, Stamp, Tallies, Tally, Transfer, can_take, total};
use crate::ui::{
    Col, Message, Output, body, card, choose_path, follow, header, labelled, list_head, list_row,
    muted, on_enter, page,
};

const PREVIEW_COLS: [Col; 5] = [
    Col::new("Resource type", 0.36),
    Col::number("To send", 0.16),
    Col::number("Sent before", 0.16),
    Col::number("Gone from the export", 0.18),
    Col::number("To delete", 0.14),
];

const SENT_COLS: [Col; 5] = [
    Col::new("Resource type", 0.36),
    Col::number("Sent", 0.16),
    Col::number("Sent before", 0.16),
    Col::number("Deleted", 0.18),
    Col::number("Failed", 0.14),
];

/// The run that is going on.
struct Running {
    transfer: Transfer,
    mode: Mode,
    /// The files as they were just before it began.
    stamp: Stamp,
    /// `None` while the Keychain is read.
    run: Option<Run>,
    clock: Instant,
    tallies: Tallies,
    /// How many resources the server has taken, of how many.
    written: u64,
    of: u64,
    problem: Option<String>,
}

/// What a run that finished said.
struct Told {
    transfer: Transfer,
    mode: Mode,
    stamp: Stamp,
    tallies: Tallies,
}

pub struct TransferPage {
    servers: Vec<Server>,
    folder: Entity<InputState>,
    server: Entity<SelectState<Vec<SharedString>>>,
    /// What is in the folder; `None` until one is entered and read.
    found: Option<Result<Found, String>>,
    looking: Option<Task<()>>,
    left_out: BTreeSet<String>,
    full: bool,
    delete: bool,
    running: Option<Running>,
    told: Option<Told>,
    message: Message,
    output: Output,
    _subscriptions: Vec<Subscription>,
}

impl TransferPage {
    pub fn new(servers: &[Server], window: &mut Window, cx: &mut Context<Self>) -> Self {
        let servers = takers(servers);
        // None is chosen at first: it is written to.
        let server = cx.new(|cx| SelectState::new(names(&servers), None, window, cx));
        let folder = cx.new(|cx| InputState::new(window, cx).placeholder("Folder of an export"));
        let mut subscriptions = on_enter(&[&folder], window, cx, |this, _, cx| this.preview(cx));
        subscriptions.push(cx.subscribe(&folder, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.found = None;
                this.look(cx);
            }
        }));
        subscriptions.push(cx.subscribe(
            &server,
            |this, _, _: &SelectEvent<Vec<SharedString>>, cx| this.changed(cx),
        ));
        TransferPage {
            servers,
            folder,
            server,
            found: None,
            looking: None,
            left_out: BTreeSet::new(),
            full: false,
            delete: false,
            running: None,
            told: None,
            message: Message::None,
            output: Output::new(cx),
            _subscriptions: subscriptions,
        }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub fn set_servers(&mut self, servers: &[Server], window: &mut Window, cx: &mut Context<Self>) {
        let before = self.selected(cx).map(|s| s.id.clone());
        self.servers = takers(servers);
        let row = self
            .servers
            .iter()
            .position(|s| Some(&s.id) == before.as_ref())
            .map(|row| IndexPath::default().row(row));
        let names = names(&self.servers);
        self.server.update(cx, |server, cx| {
            server.set_items(names, window, cx);
            server.set_selected_index(row, window, cx);
        });
        cx.notify();
    }

    /// Fills in the export in `dir`.
    pub fn use_export(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let dir = dir.display().to_string();
        self.folder
            .update(cx, |field, cx| field.set_value(dir, window, cx));
        self.left_out.clear();
        self.found = None;
        self.changed(cx);
        self.look(cx);
    }

    fn selected(&self, cx: &Context<Self>) -> Option<&Server> {
        let row = self.server.read(cx).selected_index(cx)?.row;
        self.servers.get(row)
    }

    /// Something was chosen anew, so what was said of the earlier choice goes.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if !self.busy() {
            self.message = Message::None;
            self.output.clear();
        }
        cx.notify();
    }

    /// Reads which types the folder has. It can be on a disk that does not
    /// answer, so not while the page is drawn.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        let typed = self.folder.read(cx).value();
        if typed.trim().is_empty() {
            self.found = None;
            self.looking = None;
            return cx.notify();
        }
        let folder = typed_folder(&typed);
        let reading = cx.background_spawn(async move { Found::read(&folder) });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let found = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.found = Some(found);
                cx.notify();
            });
        }));
    }

    /// The copy that is chosen, or what is missing from it.
    fn chosen(&self, cx: &Context<Self>) -> Result<Transfer, String> {
        let typed = self.folder.read(cx).value();
        if typed.trim().is_empty() {
            return Err("Choose the folder of an export.".into());
        }
        let found = match &self.found {
            None => return Err("The folder is still being read.".into()),
            Some(found) => found.as_ref().map_err(Clone::clone)?,
        };
        if found.types.is_empty() {
            return Err("The folder has no files such as Patient.ndjson.".into());
        }
        let server = self.selected(cx).ok_or("Choose the server to copy to.")?;
        let types = found.types.iter().filter(|t| !self.left_out.contains(*t));
        let transfer = Transfer {
            folder: typed_folder(&typed),
            server: server.clone(),
            types: types.cloned().collect(),
            full: self.full,
            delete: self.delete,
        };
        match transfer.problem(found) {
            Some(why) => Err(why),
            None => Ok(transfer),
        }
    }

    /// The preview of what is chosen now, if there is one.
    fn previewed(&self, cx: &Context<Self>) -> Option<&Told> {
        let told = self.told.as_ref().filter(|t| t.mode == Mode::Preview)?;
        (self.chosen(cx).as_ref() == Ok(&told.transfer)).then_some(told)
    }

    fn preview(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        match self.chosen(cx) {
            Ok(transfer) => self.start(transfer, Mode::Preview, None, cx),
            Err(why) => {
                self.message = Message::Problem(why.into());
                cx.notify();
            }
        }
    }

    /// Does what the preview said.
    fn send(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(told) = self.previewed(cx) else {
            return;
        };
        let sum = total(&told.tallies);
        let shown = (told.stamp.clone(), sum.sent + sum.deleted);
        self.start(told.transfer.clone(), Mode::Send, Some(shown), cx);
    }

    /// `shown` is the files a preview was made from, and how many resources
    /// it said would be written.
    fn start(
        &mut self,
        transfer: Transfer,
        mode: Mode,
        shown: Option<(Stamp, u64)>,
        cx: &mut Context<Self>,
    ) {
        let secret = saved_secret(&transfer.server, cx);
        let read = transfer.clone();
        let stamp = cx.background_spawn(async move { read.stamp() });
        self.message = Message::Info("Reading the Keychain…".into());
        self.output.clear();
        if mode == Mode::Preview {
            self.told = None;
        }
        // Set before anything is awaited, so that a second click does nothing.
        self.running = Some(Running {
            transfer,
            mode,
            stamp: Stamp::default(),
            run: None,
            clock: Instant::now(),
            tallies: Tallies::new(),
            written: 0,
            of: shown.as_ref().map_or(0, |(_, of)| *of),
            problem: None,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let secret = secret.await;
            let stamp = stamp.await;
            let _ = this.update(cx, |this, cx| {
                let Some(running) = &mut this.running else {
                    return;
                };
                let started = secret.and_then(|secret| {
                    if shown.is_some_and(|(before, _)| before != stamp) {
                        this.told = None;
                        return Err("The export has changed since the preview, so nothing was \
                                    sent. Preview it again."
                            .into());
                    }
                    process::start(&running.transfer.call(secret.as_deref(), mode))
                });
                match started {
                    Ok((run, events)) => {
                        running.run = Some(run);
                        running.stamp = stamp;
                        running.clock = Instant::now();
                        this.message = Message::Info(match mode {
                            Mode::Preview => {
                                "Comparing the export with what was sent before…".into()
                            }
                            Mode::Send => {
                                format!("Copying to {}…", running.transfer.server.name).into()
                            }
                        });
                        follow(events, cx, |this, event, cx| this.on_event(event, cx));
                    }
                    Err(why) => {
                        this.running = None;
                        this.message = Message::Problem(why.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        let Some(running) = &mut self.running else {
            return;
        };
        match event {
            Event::Out(line) => {
                running.tallies.extend(transfer::tally(&line));
                self.output.push(line);
            }
            Event::Err(line) => {
                match transfer::written(&line) {
                    Some(n) => running.written += n,
                    None => note_problem(&mut running.problem, &line),
                }
                self.output.push(line);
            }
            Event::Ended(outcome) => {
                if let Some(running) = self.running.take() {
                    self.ended(running, outcome, cx);
                }
            }
        }
    }

    fn ended(&mut self, running: Running, outcome: Outcome, cx: &mut Context<Self>) {
        let took = precise_duration(running.clock.elapsed());
        let server = &running.transfer.server.name;
        // Without a count for each type, what it would do is not known.
        let complete = running.tallies.len() == running.transfer.types.len();
        let usable = complete && (running.mode == Mode::Send || outcome == Outcome::Succeeded);
        self.message = match (running.mode, outcome) {
            (Mode::Preview, Outcome::Succeeded) if complete => {
                previewed(&running.transfer, &running.tallies)
            }
            (Mode::Preview, Outcome::Succeeded) => {
                Message::Problem("fhir-pipes did not say what it would send.".into())
            }
            (Mode::Preview, Outcome::Stopped) => Message::Stopped("Stopped".into()),
            (Mode::Send, Outcome::Succeeded) => {
                Message::Good(format!("Copied to {server} in {took}").into())
            }
            (Mode::Send, Outcome::Stopped) => Message::Stopped(
                format!(
                    "Stopped after {took}. What was sent stays on {server}. The next copy sends \
                     the rest, and may send some again."
                )
                .into(),
            ),
            // Everything else was done.
            (Mode::Send, Outcome::Failed(_))
                if running
                    .problem
                    .as_ref()
                    .is_some_and(|why| why.contains(": deletions refused for ")) =>
            {
                Message::Stopped(
                    format!(
                        "Copied to {server} in {took}, but not every resource that is gone from \
                         the export was deleted. The output says why."
                    )
                    .into(),
                )
            }
            (Mode::Send, Outcome::Failed(why)) => {
                let why = why_failed(running.problem, why);
                Message::Problem(format!("Failed after {took}: {why}").into())
            }
            (Mode::Preview, Outcome::Failed(why)) => {
                Message::Problem(why_failed(running.problem, why).into())
            }
        };
        self.told = usable.then_some(Told {
            transfer: running.transfer,
            mode: running.mode,
            stamp: running.stamp,
            tallies: running.tallies,
        });
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = self.running.as_ref().and_then(|r| r.run.as_ref()) {
            run.stop();
            self.message = Message::Info("Stopping…".into());
            cx.notify();
        }
    }

    /// The types in the folder, each with a checkbox, and the counts of the
    /// last run of these choices.
    fn types(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let found = match self.found.as_ref()? {
            Err(why) => {
                let why = div().text_color(cx.theme().danger).child(why.clone());
                return Some(why.into_any_element());
            }
            Ok(found) if found.types.is_empty() => {
                let none = "This folder has no files such as Patient.ndjson. Choose the folder \
                            an export was written to.";
                return Some(muted(none, cx).into_any_element());
            }
            Ok(found) => found,
        };
        let chosen = self.chosen(cx).ok();
        let told = self
            .told
            .as_ref()
            .filter(|told| chosen.as_ref() == Some(&told.transfer));
        let sent = told.is_some_and(|told| told.mode == Mode::Send);
        let cols = if sent { &SENT_COLS } else { &PREVIEW_COLS };
        let rows = found.types.iter().map(|name| {
            let tally = told.and_then(|told| told.tallies.get(name));
            let count = |of: fn(&Tally) -> u64| {
                let text = tally.map_or(String::new(), |t| thousands(of(t)));
                text.into_any_element()
            };
            let id = SharedString::from(format!("copy-{name}"));
            let check = Checkbox::new(id)
                .label(name.clone())
                .checked(!self.left_out.contains(name))
                .disabled(self.busy())
                .on_change(cx.listener({
                    let name = name.clone();
                    move |this, checked: &bool, _, cx| {
                        if *checked {
                            this.left_out.remove(&name);
                        } else {
                            this.left_out.insert(name.clone());
                        }
                        this.changed(cx);
                    }
                }));
            let cells = [
                check.into_any_element(),
                count(|t| t.sent),
                count(|t| t.unchanged),
                count(if sent {
                    |t| t.deleted
                } else {
                    |t| t.gone + t.deleted
                }),
                count(if sent { |t| t.failed } else { |t| t.deleted }),
            ];
            list_row(cols, cells, cx)
        });
        let from = found.from.as_ref();
        let list = div()
            .v_flex()
            .flex_none()
            .gap_2()
            .children(from.map(|from| muted(format!("Exported from {from}"), cx)))
            .child(card(cx).child(list_head(cols, cx)).children(rows))
            .child(muted(
                "The types are sent in this order, so that a resource comes after the ones it \
                 refers to.",
                cx,
            ));
        Some(list.into_any_element())
    }

    /// The button that does what the preview said, if there is anything to do.
    fn send_button(&self, cx: &Context<Self>) -> Option<Button> {
        let told = self.previewed(cx).filter(|_| !self.busy())?;
        let sum = total(&told.tallies);
        let label = doing(sum, &told.transfer.server.name)?;
        let button = Button::new("send")
            .label(label)
            .on_click(cx.listener(|this, _, _, cx| this.send(cx)));
        Some(if sum.deleted > 0 {
            button.danger()
        } else {
            button.primary()
        })
    }

    fn check(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        cx: &Context<Self>,
        set: fn(&mut Self, bool),
    ) -> Checkbox {
        Checkbox::new(id)
            .label(label)
            .checked(checked)
            .disabled(self.busy())
            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                set(this, *checked);
                this.changed(cx);
            }))
    }
}

/// Such as `Send 1,200 resources to Clinic`, or `None` when there is nothing
/// to do.
fn doing(sum: Tally, server: &str) -> Option<String> {
    let resources = |n: u64| match n {
        1 => "1 resource".to_string(),
        n => format!("{} resources", thousands(n)),
    };
    match (sum.sent, sum.deleted) {
        (0, 0) => None,
        (sent, 0) => Some(format!("Send {} to {server}", resources(sent))),
        (0, deleted) => Some(format!("Delete {} from {server}", resources(deleted))),
        (sent, deleted) => Some(format!(
            "Send {} to {server} and delete {}",
            resources(sent),
            thousands(deleted)
        )),
    }
}

/// What a preview comes to.
fn previewed(transfer: &Transfer, tallies: &Tallies) -> Message {
    let sum = total(tallies);
    let server = &transfer.server.name;
    if transfer.delete && sum.gone > 0 {
        // The share is the default of `--max-delete-share`.
        return Message::Stopped(
            format!(
                "Nothing was sent yet. {} resources are gone from the export and will not be \
                 deleted: they are more than 20% of what was sent of their type. Check that the \
                 export is complete.",
                thousands(sum.gone)
            )
            .into(),
        );
    }
    Message::Info(if doing(sum, server).is_none() {
        format!("There is nothing to send: these resources were all sent to {server} before.")
            .into()
    } else {
        "This is a preview. Nothing was sent yet.".into()
    })
}

fn takers(servers: &[Server]) -> Vec<Server> {
    servers.iter().filter(|s| can_take(s)).cloned().collect()
}

fn names(servers: &[Server]) -> Vec<SharedString> {
    servers.iter().map(|s| s.name.clone().into()).collect()
}

impl Render for TransferPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy();
        let send = self.send_button(cx);
        let stoppable = self.running.as_ref().is_some_and(|r| r.run.is_some());
        let ready = send.is_some();
        let button = if stoppable {
            Button::new("stop")
                .danger()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("preview")
                .label("Preview")
                .when(!ready, |this| this.primary())
                .disabled(busy)
                .on_click(cx.listener(|this, _, _, cx| this.preview(cx)))
        };
        let to = self.selected(cx).map(|server| {
            muted(
                format!(
                    "{}. A resource there with the same type and id as one that is sent is \
                     replaced.",
                    server.url
                ),
                cx,
            )
        });
        let fields = div()
            .v_flex()
            .flex_none()
            .gap(px(14.))
            .max_w(px(720.))
            .child(labelled(
                "Export",
                div()
                    .h_flex()
                    .gap_2()
                    .child(Input::new(&self.folder).disabled(busy))
                    .child(
                        Button::new("choose-export")
                            .label("Choose…")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                choose_path(&this.folder, true, window, cx)
                            })),
                    ),
            ))
            .child(labelled(
                "Copy to",
                div()
                    .v_flex()
                    .gap_2()
                    .child(
                        Select::new(&self.server)
                            .placeholder(if self.servers.is_empty() {
                                "No servers yet. Add one on the Servers page."
                            } else {
                                "Choose a server"
                            })
                            .disabled(busy || self.servers.is_empty()),
                    )
                    .children(to),
            ))
            .child(self.check(
                "copy-full",
                "Send everything again, not only what changed since the last copy",
                self.full,
                cx,
                |this, checked| this.full = checked,
            ))
            .child(self.check(
                "copy-delete",
                "Delete from the server what was copied before and is gone from the export",
                self.delete,
                cx,
                |this, checked| this.delete = checked,
            ));
        let sending = self.running.as_ref().filter(|r| r.mode == Mode::Send);
        let bar = sending.filter(|r| r.of > 0).map(|r| {
            let so_far = format!("{} of {}", thousands(r.written), thousands(r.of));
            div()
                .h_flex()
                .flex_none()
                .gap(px(12.))
                .child(
                    div().flex_1().min_w_0().child(
                        Bar::new("copy-progress")
                            .small()
                            .accessibility_label("Copied")
                            .value(r.written as f32 / r.of as f32 * 100.),
                    ),
                )
                .child(muted(so_far, cx).flex_none())
        });
        let ending = div()
            .h_flex()
            .flex_none()
            .gap_3()
            .children(self.message.line(cx))
            .child(div().flex_1())
            // Not in the header: a double click on Preview would press it.
            .children(send)
            .children(self.output.copy_button());
        page()
            .child(
                header(
                    "Copy to a server",
                    "Send an export to another FHIR server",
                    cx,
                )
                .child(button),
            )
            .child(
                body()
                    .id("copy")
                    .overflow_y_scroll()
                    .child(fields)
                    .child(ending)
                    .children(bar)
                    .children(self.types(cx))
                    .children(
                        self.output
                            .show("copy-output", cx)
                            .map(|output| output.min_h(px(120.))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    /// The page on an export of two types, with two servers to choose from.
    fn with_page(
        cx: &mut TestAppContext,
        test: impl FnOnce(&mut TransferPage, &Path, &mut Window, &mut Context<TransferPage>),
    ) {
        let dir = tempfile::tempdir().unwrap();
        for name in ["Patient", "Organization"] {
            std::fs::write(dir.path().join(format!("{name}.ndjson")), "").unwrap();
        }
        let state = r#"{"server": "https://a.example.org/fhir"}"#;
        std::fs::write(dir.path().join(".export-state.json"), state).unwrap();
        let server = |id: &str| Server {
            id: id.into(),
            name: format!("Server {id}"),
            url: format!("https://{id}.example.org/fhir"),
            ..Server::default()
        };
        cx.update(gpui_kit::init);
        let servers = [server("a"), server("b")];
        let window = cx.add_window(|window, cx| TransferPage::new(&servers, window, cx));
        window
            .update(cx, |page, window, cx| {
                page.use_export(dir.path(), window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, window, cx| test(page, dir.path(), window, cx))
            .unwrap();
    }

    fn choose(
        page: &TransferPage,
        row: usize,
        window: &mut Window,
        cx: &mut Context<TransferPage>,
    ) {
        let row = IndexPath::default().row(row);
        page.server
            .update(cx, |s, cx| s.set_selected_index(Some(row), window, cx));
    }

    fn running(transfer: Transfer, mode: Mode) -> Running {
        Running {
            stamp: transfer.stamp(),
            transfer,
            mode,
            run: None,
            clock: Instant::now(),
            tallies: Tallies::new(),
            written: 0,
            of: 0,
            problem: None,
        }
    }

    /// Stands for a run that printed `lines` and ended.
    fn ran(
        page: &mut TransferPage,
        mode: Mode,
        lines: &[&str],
        outcome: Outcome,
        cx: &mut Context<TransferPage>,
    ) {
        let transfer = page.chosen(cx).unwrap();
        page.running = Some(running(transfer, mode));
        for line in lines {
            page.on_event(Event::Out(line.to_string()), cx);
        }
        page.on_event(Event::Ended(outcome), cx);
    }

    const PLAN: [&str; 3] = [
        "Dry run: nothing sent to https://b.example.org/fhir",
        "Organization: 0 to send, 2 unchanged",
        "Patient: 1200 to send, 0 unchanged",
    ];

    #[gpui_kit::test]
    fn a_server_is_chosen_and_is_not_the_one_exported_from(cx: &mut TestAppContext) {
        with_page(cx, |page, _, window, cx| {
            page.preview(cx);
            assert!(page.message.problem().contains("Choose the server"));
            choose(page, 0, window, cx);
            page.preview(cx);
            assert!(page.message.problem().contains("came from Server a"));
            choose(page, 1, window, cx);
            assert_eq!(page.chosen(cx).unwrap().types, ["Organization", "Patient"]);
        });
    }

    #[gpui_kit::test]
    fn nothing_is_sent_without_a_preview_of_the_same_choices(cx: &mut TestAppContext) {
        with_page(cx, |page, _, window, cx| {
            choose(page, 1, window, cx);
            page.send(cx);
            assert!(!page.busy());
            ran(page, Mode::Preview, &PLAN, Outcome::Succeeded, cx);
            assert!(page.send_button(cx).is_some());
            for change in [
                |page: &mut TransferPage| page.delete = !page.delete,
                |page: &mut TransferPage| page.full = !page.full,
            ] {
                change(page);
                assert!(page.previewed(cx).is_none());
                page.send(cx);
                assert!(!page.busy());
                change(page);
                assert!(page.previewed(cx).is_some());
            }
            choose(page, 0, window, cx);
            assert!(page.previewed(cx).is_none());
            choose(page, 1, window, cx);
            page.left_out.insert("Patient".into());
            assert!(page.previewed(cx).is_none());
            page.left_out.clear();
            page.send(cx);
            assert!(page.busy());
        });
    }

    #[gpui_kit::test]
    fn an_export_that_changed_after_the_preview_is_not_sent(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Patient.ndjson"), "").unwrap();
        let server = Server {
            url: "https://b.example.org/fhir".into(),
            ..Server::default()
        };
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| TransferPage::new(&[server], window, cx));
        window
            .update(cx, |page, window, cx| {
                page.use_export(dir.path(), window, cx);
                choose(page, 0, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, _, cx| {
                ran(page, Mode::Preview, &PLAN[2..], Outcome::Succeeded, cx);
                std::fs::write(dir.path().join("Patient.ndjson"), "{}").unwrap();
                page.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, _, cx| {
                assert!(page.previewed(cx).is_none());
                assert!(page.message.problem().contains("changed since the preview"));
                assert!(!page.busy());
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_preview_that_failed_or_is_incomplete_cannot_be_sent(cx: &mut TestAppContext) {
        with_page(cx, |page, _, window, cx| {
            choose(page, 1, window, cx);
            ran(page, Mode::Preview, &PLAN[..2], Outcome::Succeeded, cx);
            assert!(page.message.problem().contains("did not say"));
            assert!(page.previewed(cx).is_none());
            let failed = Outcome::Failed("exit status: 1".into());
            ran(page, Mode::Preview, &PLAN, failed, cx);
            assert!(page.previewed(cx).is_none());
        });
    }

    #[gpui_kit::test]
    fn refused_deletions_are_not_a_failed_copy(cx: &mut TestAppContext) {
        with_page(cx, |page, _, window, cx| {
            choose(page, 1, window, cx);
            page.delete = true;
            let mut end = |why: &str| {
                let mut running = running(page.chosen(cx).unwrap(), Mode::Send);
                running.problem = Some(why.into());
                page.running = Some(running);
                let failed = Outcome::Failed("exit status: 2".into());
                page.on_event(Event::Ended(failed), cx);
                page.message.problem().to_string()
            };
            let refused = "fhir-pipes: sync to https://b.example.org/fhir: deletions refused for \
                           Patient; see above";
            assert_eq!(end(refused), "");
            assert!(end("fhir-pipes: HTTP 401").ends_with(": HTTP 401"));
        });
    }

    #[test]
    fn the_button_says_what_is_done_and_to_which_server() {
        let sum = |sent, deleted| Tally {
            sent,
            deleted,
            ..Tally::default()
        };
        assert_eq!(doing(sum(0, 0), "B"), None);
        assert_eq!(
            doing(sum(1200, 0), "B").unwrap(),
            "Send 1,200 resources to B"
        );
        assert_eq!(doing(sum(0, 1), "B").unwrap(), "Delete 1 resource from B");
        assert_eq!(
            doing(sum(1, 2), "B").unwrap(),
            "Send 1 resource to B and delete 2"
        );
    }
}
