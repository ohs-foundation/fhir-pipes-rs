// ABOUTME: The page that loads an OMOP vocabulary, says where to get one, and shows what is loaded and what is not.
// ABOUTME: vocabulary.rs does the loading. The app never comes with a vocabulary.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::progress::Progress as Bar;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, Entity, EventEmitter, Window, div, px};

use crate::jobs::{local_time, precise_duration, thousands};
use crate::process::Busy;
use crate::settings::typed_folder;
use crate::ui::{
    Col, Message, Tone, badge, body, card, choose_file_or_folder, header_under, labelled,
    list_head, list_row, muted, page, section,
};
use crate::vocabulary::{self, COMMON, Failure, Loaded};

const ATHENA: &str = "https://athena.ohdsi.org";
const UMLS: &str = "https://uts.nlm.nih.gov/uts/";

const COLS: [Col; 4] = [
    Col::new("Vocabulary", 0.2),
    Col::new("For", 0.4),
    Col::new("Version", 0.24),
    Col::number("Concepts", 0.16),
];

/// What the page asks of the OMOP page, which knows whether a conversion is
/// reading the vocabulary.
pub enum Ask {
    Back,
    Load,
    Remove,
}

struct Loading {
    /// Of 1.
    share: f32,
    stop: Arc<AtomicBool>,
    started: Instant,
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub struct VocabularyPage {
    settings: PathBuf,
    source: Entity<InputState>,
    loaded: Option<Loaded>,
    loading: Option<Loading>,
    /// Remove was clicked once.
    removing: bool,
    message: Message,
    /// The message is about what is loaded, and is shown there. Otherwise it is
    /// under the zip's field, which can be out of sight.
    message_on_top: bool,
}

impl EventEmitter<Ask> for VocabularyPage {}

impl VocabularyPage {
    /// `source` is a folder that was used without loading it, or empty.
    pub fn new(settings: &Path, source: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        vocabulary::clean_up(settings);
        VocabularyPage {
            settings: settings.to_path_buf(),
            source: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("The zip, or its unpacked folder")
                    .default_value(source.to_string())
            }),
            loaded: Loaded::read(settings),
            loading: None,
            removing: false,
            message: Message::None,
            message_on_top: false,
        }
    }

    /// Reads what is loaded again: another copy of the app can have changed it.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_none() {
            self.loaded = Loaded::read(&self.settings);
            cx.notify();
        }
    }

    pub fn loaded(&self) -> Option<&Loaded> {
        self.loaded.as_ref()
    }

    /// How much of a vocabulary is loaded, of 1, while one is loading.
    pub fn loading(&self) -> Option<f32> {
        self.loading.as_ref().map(|loading| loading.share)
    }

    /// Says why what was asked for is not done.
    pub fn refuse(&mut self, why: &'static str, cx: &mut Context<Self>) {
        self.message = Message::Problem(why.into());
        cx.notify();
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        self.removing = false;
        let from = typed_folder(&self.source.read(cx).value());
        if from.as_os_str().is_empty() {
            return self.refuse("Choose the zip or folder of a vocabulary.", cx);
        }
        self.message = Message::None;
        let stop = Arc::new(AtomicBool::new(false));
        self.loading = Some(Loading {
            share: 0.,
            stop: stop.clone(),
            started: Instant::now(),
        });
        let settings = self.settings.clone();
        // Quitting asks first, then waits until what was copied is removed.
        let busy = Busy::new();
        let (tell, shares) = async_channel::unbounded();
        let load = cx.background_spawn(async move {
            let _busy = busy;
            vocabulary::load(&from, &settings, &|share| {
                // It is only shown, so it does not matter if nobody hears it.
                let _ = tell.try_send(share);
                !stop.load(Ordering::Relaxed)
            })
        });
        cx.spawn(async move |this, cx| {
            while let Ok(share) = shares.recv().await {
                let shown = this.update(cx, |this, cx| {
                    if let Some(loading) = &mut this.loading {
                        loading.share = share;
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    return;
                }
            }
            let result = load.await;
            let _ = this.update(cx, |this, cx| this.ended(result, cx));
        })
        .detach();
        cx.notify();
    }

    fn ended(&mut self, result: Result<Loaded, Failure>, cx: &mut Context<Self>) {
        let took = self.loading.take().map(|l| l.started.elapsed());
        let took = precise_duration(took.unwrap_or_default());
        self.message = match result {
            Ok(loaded) => {
                // The first one pushes the field down.
                self.message_on_top = self.loaded.is_none();
                self.loaded = Some(loaded);
                Message::Good(
                    format!("Loaded in {took}. The zip or folder is not needed any more.").into(),
                )
            }
            Err(Failure::Stopped) => {
                Message::Stopped(format!("Stopped after {took}; nothing was changed").into())
            }
            Err(Failure::Because(why)) => Message::Problem(why.into()),
        };
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(loading) = &self.loading {
            loading.stop.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    /// Asks first, then removes what is loaded.
    pub fn remove(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        if !self.removing {
            self.removing = true;
            return cx.notify();
        }
        self.removing = false;
        self.message = match vocabulary::remove(&self.settings) {
            Ok(()) => {
                self.loaded = None;
                Message::Info("Removed.".into())
            }
            Err(why) => Message::Problem(why.into()),
        };
        cx.notify();
    }

    fn what_is_loaded(&self, loaded: &Loaded, cx: &Context<Self>) -> Div {
        let remove = Button::new("remove-vocabulary")
            .small()
            .when(self.removing, |this| this.danger())
            .label(if self.removing {
                "Remove this vocabulary"
            } else {
                "Remove"
            })
            .disabled(self.loading.is_some())
            .on_click(cx.listener(|this, _, _, cx| {
                this.message_on_top = true;
                cx.emit(Ask::Remove)
            }));
        let rows = COMMON.iter().map(|(id, what_for)| {
            let known = loaded.get(id);
            let cells = [
                div().child(*id).into_any_element(),
                muted(*what_for, cx).into_any_element(),
                match known {
                    Some(v) => div().truncate().child(v.version.clone()).into_any_element(),
                    None => div()
                        .h_flex()
                        .child(badge("Not loaded", Tone::Warning, cx))
                        .into_any_element(),
                },
                div()
                    .children(known.map(|v| thousands(v.concepts)))
                    .into_any_element(),
            ];
            list_row(&COLS, cells, cx)
        });
        let others: Vec<&str> = loaded.others().map(|v| v.id.as_str()).collect();
        div()
            .v_flex()
            .flex_none()
            .gap(px(8.))
            .child(
                div()
                    .h_flex()
                    .justify_between()
                    .child(section("Loaded"))
                    .child(remove),
            )
            .children(self.message_on_top.then(|| self.message.line(cx)).flatten())
            .child(div().child(about(loaded)))
            .child(muted(
                format!("From {}, {}", loaded.from, local_time(loaded.at)),
                cx,
            ))
            .children(loaded.cpt4_unfinished.then(|| cpt4(cx)))
            .child(card(cx).child(list_head(&COLS, cx)).children(rows))
            .when(!loaded.missing().is_empty(), |this| {
                this.child(muted(
                    "Codes of a vocabulary that is not loaded are kept, but get no concept. If \
                     your data has them, download again with it ticked.",
                    cx,
                ))
            })
            .when(!others.is_empty(), |this| {
                this.child(muted(format!("Also loaded: {}", others.join(", ")), cx))
            })
    }

    fn source_field(&self, cx: &Context<Self>) -> Div {
        let busy = self.loading.is_some();
        let source = self.source.clone();
        let button = if busy {
            Button::new("stop-vocabulary")
                .danger()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("load-vocabulary")
                .primary()
                .label("Load")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.message_on_top = false;
                    cx.emit(Ask::Load)
                }))
        };
        let field = div()
            .h_flex()
            .gap_2()
            .child(Input::new(&self.source).disabled(busy))
            .child(
                Button::new("choose-vocabulary")
                    .label("Choose…")
                    .disabled(busy)
                    .on_click(cx.listener(move |_, _, window, cx| {
                        choose_file_or_folder(&source, window, cx)
                    })),
            )
            .child(button);
        div()
            .v_flex()
            .flex_none()
            .max_w(px(720.))
            .gap(px(10.))
            .child(labelled("Zip or folder", field))
            .children(self.loading.as_ref().map(|loading| {
                let bar = Bar::new("vocabulary-progress")
                    .small()
                    .accessibility_label("Loading the vocabulary")
                    .value(loading.share * 100.);
                div()
                    .h_flex()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().child(bar))
                    .child(muted(format!("Loading… {:.0}%", loading.share * 100.), cx))
            }))
            .children(
                (!self.message_on_top || self.loaded.is_none())
                    .then(|| self.message.line(cx))
                    .flatten(),
            )
    }
}

/// Such as `v5.0 29-AUG-26: 6,492,084 concepts in 24 vocabularies`.
pub fn about(loaded: &Loaded) -> String {
    let release = match loaded.release.as_str() {
        "" => "Unknown release",
        release => release,
    };
    let count = COMMON.len() - loaded.missing().len() + loaded.others().count();
    let vocabularies = match count {
        1 => "1 vocabulary".to_string(),
        n => format!("{n} vocabularies"),
    };
    format!(
        "{release}: {} concepts in {vocabularies}",
        thousands(loaded.concepts())
    )
}

/// A link to the site most people get a vocabulary from.
pub fn athena_link(id: &'static str) -> Button {
    Button::new(id)
        .link()
        .label("athena.ohdsi.org")
        .on_click(|_, _, cx| cx.open_url(ATHENA))
}

/// How the names of CPT4's codes are added.
fn cpt4(cx: &App) -> Div {
    card(cx)
        .p(px(14.))
        .gap(px(6.))
        .child(section("CPT4 needs one more step"))
        .child(
            "The download has CPT4 without the names of its codes. Everything else is ready to \
             use.",
        )
        .child(
            "To add them, unzip the download, and run this in its folder with a key of your own \
             from the UMLS. Then load the folder here.",
        )
        .child(
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(12.))
                .child("java -Dumls-apikey=YOUR_KEY -jar cpt4.jar 5"),
        )
        .child(
            div().h_flex().child(
                Button::new("open-umls")
                    .link()
                    .label("uts.nlm.nih.gov")
                    .on_click(|_, _, cx| cx.open_url(UMLS)),
            ),
        )
}

fn how_to_get_one(title: &'static str, cx: &App) -> Div {
    let step = |number: &'static str, text: &'static str| {
        div()
            .h_flex()
            .items_start()
            .gap(px(10.))
            .child(muted(number, cx).flex_none().w(px(12.)))
            .child(div().flex_1().min_w_0().child(text))
    };
    div()
        .v_flex()
        .flex_none()
        .max_w(px(720.))
        .gap(px(8.))
        .child(section(title))
        .child(
            div()
                .h_flex()
                .gap_1()
                .child("The usual source is OHDSI's site, free of charge:")
                .child(athena_link("open-athena")),
        )
        .child(step(
            "1",
            "Register there and sign in. The download needs an account of your own, as parts of \
             it are licensed.",
        ))
        .child(step(
            "2",
            "Open Download. Leave SNOMED, LOINC, RxNorm and RxNorm Extension ticked, and tick \
             the others your data uses, such as CVX for vaccines.",
        ))
        .child(step(
            "3",
            "Untick CPT4 unless your data has its codes. It needs an extra step with a key from \
             the UMLS.",
        ))
        .child(step(
            "4",
            "Athena sends an email when the zip is ready. Download it, and load it here.",
        ))
        .child(muted(
            "Any other zip or folder in the OMOP format works too, such as one your organisation \
             shares. It must have CONCEPT.csv, CONCEPT_RELATIONSHIP.csv and VOCABULARY.csv, \
             separated by tabs.",
            cx,
        ))
}

impl Render for VocabularyPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let back = Button::new("back-to-omop")
            .link()
            .label("OMOP")
            .accessibility_label("Back to OMOP")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Back)));
        let note = "The standard concepts that codes are converted to";
        page()
            .child(header_under(back, "Vocabulary", note, cx))
            .child(
                body()
                    .id("vocabulary")
                    .overflow_y_scroll()
                    .gap(px(22.))
                    .children(self.loaded.as_ref().map(|l| self.what_is_loaded(l, cx)))
                    .child(how_to_get_one(
                        if self.loaded.is_some() {
                            "Replace it"
                        } else {
                            "Get a vocabulary"
                        },
                        cx,
                    ))
                    .child(self.source_field(cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn a_folder_is_loaded_and_removed_when_asked_twice(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/omop/tests/sample/vocabulary");
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| VocabularyPage::new(dir.path(), "", window, cx));
        window
            .update(cx, |page, window, cx| {
                page.load(cx);
                assert!(page.message.problem().contains("Choose the zip or folder"));
                let sample = sample.display().to_string();
                page.source
                    .update(cx, |field, cx| field.set_value(sample, window, cx));
                page.load(cx);
                assert_eq!(page.loading(), Some(0.));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, _, cx| {
                assert!(page.loading().is_none(), "{}", page.message.problem());
                let loaded = page.loaded().unwrap();
                assert!(about(loaded).starts_with("example 1: "));
                page.remove(cx);
                assert!(page.loaded().is_some());
                page.remove(cx);
                assert!(page.loaded().is_none());
            })
            .unwrap();
    }
}
