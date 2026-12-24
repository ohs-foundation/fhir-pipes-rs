// ABOUTME: The SQL of a view in the view editor, for DuckDB or PostgreSQL, to read and to copy.
// ABOUTME: `fhir-pipes views sql` writes it, again whenever the view's text or the choice changes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Task, Window, div, px};

use crate::process::{self, Call, Outcome};
use crate::trial;
use crate::ui::muted;
use crate::view_editor::strip;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    DuckDb,
    Postgres,
}

impl Dialect {
    const ALL: [Dialect; 2] = [Dialect::DuckDb, Dialect::Postgres];

    fn title(self) -> &'static str {
        match self {
            Dialect::DuckDb => "DuckDB",
            Dialect::Postgres => "PostgreSQL",
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Dialect::DuckDb => "duckdb",
            Dialect::Postgres => "postgres",
        }
    }

    /// What the query reads.
    fn about(self) -> &'static str {
        match self {
            Dialect::DuckDb => {
                "Reads a table for each resource type, such as patient, with the columns resource, \
                 which is JSON, and status."
            }
            Dialect::Postgres => {
                "Reads a table for each resource type, such as patient, with the columns resource, \
                 which is JSONB, and status."
            }
        }
    }
}

pub struct SqlPane {
    /// The view's text, and what its SQL was made of.
    text: String,
    made: Option<(String, Dialect)>,
    dialect: Dialect,
    editor: Entity<EditorState>,
    /// The SQL, or why there is none.
    sql: Result<String, String>,
    making: Option<Task<()>>,
}

impl SqlPane {
    pub fn new(text: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        SqlPane {
            text,
            made: None,
            dialect: Dialect::DuckDb,
            editor: cx.new(|cx| EditorState::new(window, cx).language("sql").soft_wrap(true)),
            sql: Ok(String::new()),
            making: None,
        }
    }

    /// Makes the SQL of the view in `text`, unless it is there.
    pub fn show(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.text = text;
        let wanted = (self.text.clone(), self.dialect);
        if self.made.as_ref() == Some(&wanted) {
            return;
        }
        self.made = Some(wanted);
        let making = sql_of(process::program(), self.text.clone(), self.dialect);
        let making = cx.background_spawn(making);
        self.making = Some(cx.spawn_in(window, async move |this, cx| {
            let sql = making.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let text = sql.clone().unwrap_or_default();
                this.editor
                    .update(cx, |editor, cx| editor.set_value(text, window, cx));
                this.sql = sql;
                this.making = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

async fn sql_of(program: PathBuf, text: String, dialect: Dialect) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("Could not make a temporary file: {e}");
    let dir = Arc::new(tempfile::TempDir::new().map_err(failed)?);
    let file = dir.path().join("view.json");
    std::fs::write(&file, text).map_err(failed)?;
    let ended = trial::end(trial::start(&program, call(&file, dialect).keeping(&dir))?).await;
    match ended.outcome {
        Outcome::Succeeded => Ok(ended.out),
        _ => Err(ended.why()),
    }
}

fn call(file: &Path, dialect: Dialect) -> Call {
    let args = vec![
        "views".into(),
        "sql".into(),
        file.into(),
        "--dialect".into(),
        dialect.flag().into(),
    ];
    Call::new(args, Vec::new())
}

impl Render for SqlPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let at = Dialect::ALL.iter().position(|d| *d == self.dialect);
        let dialects = TabBar::new("dialect")
            .segmented()
            .selected_index(at.unwrap_or_default())
            .children(Dialect::ALL.map(|dialect| Tab::new().label(dialect.title())))
            .on_click(move |at, window, cx| {
                this.update(cx, |this, cx| {
                    this.dialect = Dialect::ALL[at.min(&(Dialect::ALL.len() - 1)).to_owned()];
                    this.show(this.text.clone(), window, cx);
                })
            });
        let copy = self.sql.as_ref().ok().filter(|sql| !sql.is_empty());
        let copy = copy.map(|sql| {
            Clipboard::new("copy-sql")
                .label("Copy SQL")
                .value(sql.clone())
        });
        let sql = match &self.sql {
            Ok(_) => div().flex_1().min_h(px(0.)).child(
                Editor::new(&self.editor)
                    .h_full()
                    .appearance(false)
                    .bordered(false)
                    .readonly(true)
                    .aria_label("The view's SQL"),
            ),
            Err(why) => div()
                .p(px(20.))
                .text_color(cx.theme().danger)
                .child(why.clone()),
        };
        div()
            .v_flex()
            .size_full()
            .child(
                strip(cx)
                    .child(dialects)
                    .child(
                        muted(self.dialect.about(), cx)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .children(copy),
            )
            .child(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::tests::script;
    use gpui_kit::block_on as wait;

    #[test]
    fn the_sql_is_what_the_program_writes() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            r#"test "$1 $2 $4 $5" = "views sql --dialect duckdb" || exit 2
               test "$(cat "$3")" = '{}' && echo "SELECT 1""#,
        );
        let sql = |text: &str| wait(sql_of(program.clone(), text.into(), Dialect::DuckDb));
        assert_eq!(sql("{}").as_deref().map(str::trim), Ok("SELECT 1"));
        assert!(sql("no").is_err());
    }
}
