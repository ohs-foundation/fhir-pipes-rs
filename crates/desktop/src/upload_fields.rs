// ABOUTME: The fields of the warehouse form that say which bucket it is uploaded to, and what goes there.
// ABOUTME: The form saves them; the secret key goes to the Keychain.

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{IndexPath, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Subscription, Window, div, px};

use crate::adopted::Push;
use crate::ui::{labelled, muted};
use crate::upload::{Service, Upload, What};
use crate::warehouse_form::WarehouseForm;

type Choice = Entity<SelectState<Vec<&'static str>>>;

pub struct UploadFields {
    service: Choice,
    place: Entity<InputState>,
    bucket: Entity<InputState>,
    path: Entity<InputState>,
    key_id: Entity<InputState>,
    pub secret: Entity<InputState>,
    what: Choice,
    _subscriptions: [Subscription; 2],
}

impl UploadFields {
    pub fn new(
        saved: Option<&Upload>,
        window: &mut Window,
        cx: &mut Context<WarehouseForm>,
    ) -> UploadFields {
        let has_secret = saved.is_some();
        let upload = saved.cloned().unwrap_or_default();
        let mut choice = |titles: Vec<&'static str>, row: Option<usize>| {
            let row = row.map(|row| IndexPath::default().row(row));
            cx.new(|cx| SelectState::new(titles, row, window, cx))
        };
        let service = choice(
            Service::ALL.map(Service::title).into(),
            Service::ALL.iter().position(|s| *s == upload.service),
        );
        let what = choice(
            What::ALL.map(What::title).into(),
            What::ALL.iter().position(|w| *w == upload.what),
        );
        let _subscriptions = [&service, &what].map(|choice| {
            cx.subscribe(choice, |_, _, _: &SelectEvent<Vec<&'static str>>, cx| {
                cx.notify()
            })
        });
        let mut field = |value: String, placeholder: &'static str, masked: bool| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
                    .default_value(value)
            })
        };
        UploadFields {
            service,
            place: field(upload.place, "", false),
            bucket: field(upload.bucket, "", false),
            path: field(
                upload.path,
                "Such as clinic; leave empty for the top of the bucket",
                false,
            ),
            key_id: field(upload.key_id, "", false),
            secret: field(
                String::new(),
                if has_secret {
                    "Saved in the Keychain; leave empty to keep it"
                } else {
                    ""
                },
                true,
            ),
            what,
            _subscriptions,
        }
    }

    /// Fills in the bucket of a settings file. It does not have the service or
    /// the key.
    pub fn take(&self, push: &Push, window: &mut Window, cx: &mut Context<WarehouseForm>) {
        for (field, text) in [(&self.bucket, &push.bucket), (&self.path, &push.path)] {
            field.update(cx, |field, cx| field.set_value(text.clone(), window, cx));
        }
        let what = match push.only_locations() {
            true => What::Locations,
            false => What::Everything,
        };
        let row = What::ALL.iter().position(|w| *w == what);
        let row = row.map(|row| IndexPath::default().row(row));
        self.what
            .update(cx, |choice, cx| choice.set_selected_index(row, window, cx));
    }

    /// The fields that Return saves the form from.
    pub fn inputs(&self) -> [&Entity<InputState>; 5] {
        [
            &self.place,
            &self.bucket,
            &self.path,
            &self.key_id,
            &self.secret,
        ]
    }

    fn service(&self, cx: &Context<WarehouseForm>) -> Service {
        let row = self.service.read(cx).selected_index(cx).map(|i| i.row);
        row.and_then(|row| Service::ALL.get(row).copied())
            .unwrap_or_default()
    }

    fn what(&self, cx: &Context<WarehouseForm>) -> What {
        let row = self.what.read(cx).selected_index(cx).map(|i| i.row);
        row.and_then(|row| What::ALL.get(row).copied())
            .unwrap_or_default()
    }

    /// What was entered, not checked yet and not started.
    pub fn entered(&self, cx: &Context<WarehouseForm>) -> Upload {
        let text = |field: &Entity<InputState>| field.read(cx).value().to_string();
        Upload {
            service: self.service(cx),
            place: text(&self.place),
            bucket: text(&self.bucket),
            path: text(&self.path),
            key_id: text(&self.key_id),
            what: self.what(cx),
            started: false,
        }
    }

    pub fn view(&self, busy: bool, cx: &Context<WarehouseForm>) -> impl IntoElement + use<> {
        let service = self.service(cx);
        let input = |field: &Entity<InputState>| Input::new(field).disabled(busy);
        let who = match self.what(cx) {
            What::Locations => {
                "Location files hold places, not patients. The other tables are not uploaded."
            }
            What::Everything | What::Tables => {
                "The tables can hold patients' data. Use a private bucket."
            }
        };
        div()
            .v_flex()
            .gap(px(14.))
            .pl(px(24.))
            .child(labelled(
                "What to upload",
                Select::new(&self.what).disabled(busy),
            ))
            .child(muted(who, cx))
            .child(labelled(
                "Service",
                Select::new(&self.service).disabled(busy),
            ))
            .child(labelled(service.place(), input(&self.place)))
            .child(labelled("Bucket", input(&self.bucket)))
            .child(labelled("Folder in the bucket", input(&self.path)))
            .child(labelled("Access key ID", input(&self.key_id)))
            .child(labelled("Secret access key", input(&self.secret)))
            .child(muted(
                "The key needs to read, write and delete in this bucket only. After saving, \
                 preview the first upload in the list of warehouses. Once that upload is made, \
                 each refresh ends with one. An upload replaces the warehouse's own folders in \
                 the bucket (parquet, tiles and views) and leaves the rest alone.",
                cx,
            ))
    }
}
