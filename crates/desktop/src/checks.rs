// ABOUTME: What `fhir-pipes views lint` finds in each view, kept for every page that lists or uses views.
// ABOUTME: A page asks with `check`, shows `found` as a badge, and calls `agreed` before it makes tables.

use std::collections::{HashMap, VecDeque};

use gpui_kit::prelude::*;
use gpui_kit::{App, AsyncWindowContext, Context, Div, Entity, Global, PromptLevel, Task};

use crate::process;
use crate::trial::{self, Data, Problem};
use crate::ui::{Tone, badge};
use crate::views::View;

#[derive(Default)]
pub struct Checks {
    /// By the view's text, so that one which was changed is checked again.
    found: HashMap<String, Vec<Problem>>,
    waiting: VecDeque<String>,
    running: Option<Task<()>>,
}

struct Shared(Entity<Checks>);

impl Global for Shared {}

impl Checks {
    /// The one that all pages use.
    pub fn shared(cx: &mut App) -> Entity<Checks> {
        if let Some(shared) = cx.try_global::<Shared>() {
            return shared.0.clone();
        }
        let checks = cx.new(|_| Checks::default());
        cx.set_global(Shared(checks.clone()));
        checks
    }

    /// What is wrong with the view that has this text, once it was checked.
    pub fn found(&self, text: &str) -> Option<&[Problem]> {
        self.found.get(text).map(Vec::as_slice)
    }

    /// Checks the views that were not yet, one after another.
    pub fn check(&mut self, texts: impl IntoIterator<Item = String>, cx: &mut Context<Self>) {
        for text in texts {
            if !self.found.contains_key(&text) && !self.waiting.contains(&text) {
                self.waiting.push_back(text);
            }
        }
        if self.running.is_some() || self.waiting.is_empty() {
            return;
        }
        self.running = Some(cx.spawn(async move |this, cx| {
            while let Ok(Some(text)) = this.update(cx, |this, _| this.waiting.front().cloned()) {
                let problems = check_one(&text, cx).await;
                let _ = this.update(cx, |this, cx| {
                    this.waiting.pop_front();
                    this.found.insert(text, problems);
                    cx.notify();
                });
            }
            let _ = this.update(cx, |this, _| this.running = None);
        }));
    }
}

async fn check_one(text: &str, cx: &gpui_kit::AsyncApp) -> Vec<Problem> {
    let trial = trial::run(process::program(), text.to_string(), Data::None, None);
    cx.background_executor().spawn(trial).await.problems
}

/// How many mistakes were found, or else how many warnings.
pub fn count_badge(problems: &[Problem], cx: &App) -> Option<Div> {
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let errors = problems.iter().filter(|p| p.error).count();
    match (errors, problems.len() - errors) {
        (0, 0) => None,
        (0, warnings) => Some(badge(count(warnings, "warning"), Tone::Warning, cx)),
        (errors, _) => Some(badge(count(errors, "error"), Tone::Problem, cx)),
    }
}

/// Whether to go on with `views`: at once when they have no mistakes, or
/// after asking. A column with a mistake would be empty without a word.
pub async fn agreed(views: &[View], go_on: &str, cx: &mut AsyncWindowContext) -> bool {
    let Ok(checks) = cx.update(|_, cx| Checks::shared(cx)) else {
        return false;
    };
    let mut wrong = Vec::new();
    for view in views {
        let known = checks.read_with(cx, |checks, _| {
            checks.found(&view.json).map(<[Problem]>::to_vec)
        });
        let problems = match known {
            Some(problems) => problems,
            None => check_one(&view.json, cx).await,
        };
        if let Some(problem) = problems.into_iter().find(|p| p.error) {
            wrong.push(format!("{}: {}", view.name, problem.message));
        }
    }
    let title = match wrong.as_slice() {
        [] => return true,
        [_] => "A view has a mistake".to_string(),
        many => format!("{} views have mistakes", many.len()),
    };
    let detail = format!(
        "{}\n\nA column with a mistake can be empty in the table.",
        wrong.join("\n")
    );
    let answer = cx.prompt(
        PromptLevel::Warning,
        &title,
        Some(&detail),
        &[go_on, "Cancel"],
    );
    answer.await == Ok(0)
}
