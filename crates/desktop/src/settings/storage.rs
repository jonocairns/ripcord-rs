use super::*;
use ripcord_client::protocol::{
    StorageOverflowAction::{self, DeleteOldFiles, Prevent, Unknown},
    StorageSettings,
    methods::{GetStorageSettings, UpdateStorageParams, UpdateStorageSettings},
};

#[derive(Default)]
pub(super) struct Storage {
    editor: Option<Editor>,
    // Dropping this on permission loss also discards a late response.
    pending: Option<gpui::Task<()>>,
    error: Option<String>,
}

struct Editor {
    saved: StorageSettings,
    uploads: bool,
    overflow: StorageOverflowAction,
    limits: [Entity<InputState>; 3],
}

const UNITS: [(&str, i64); 5] = [
    ("TiB", 1 << 40),
    ("GiB", 1 << 30),
    ("MiB", 1 << 20),
    ("KiB", 1 << 10),
    ("B", 1),
];

// Never round an editable limit, including odd byte counts from older servers.
fn limit_text(bytes: i64) -> String {
    if bytes == 0 {
        return "0".into();
    }
    let (unit, scale) = UNITS.into_iter().find(|(_, n)| bytes % n == 0).unwrap();
    format!("{} {unit}", bytes / scale)
}

fn parse_limit(text: &str) -> Option<i64> {
    if text == "0" {
        return Some(0);
    }
    let (number, unit) = text.split_at(text.find(|c: char| !c.is_ascii_digit())?);
    let (_, scale) = UNITS
        .into_iter()
        .find(|(u, _)| u.eq_ignore_ascii_case(unit.trim()))?;
    number.parse::<i64>().ok()?.checked_mul(scale)
}

fn usage_size(bytes: i64) -> String {
    let (unit, scale) = UNITS
        .into_iter()
        .find(|(_, n)| bytes >= *n)
        .unwrap_or(("B", 1));
    let amount = format!("{:.2}", bytes as f64 / scale as f64);
    format!(
        "{} {unit}",
        amount.trim_end_matches('0').trim_end_matches('.')
    )
}

fn usage_text(saved: StorageSettings) -> String {
    let Some(used) = saved.used_bytes else {
        return "This server doesn’t report storage usage.".into();
    };
    let remaining = if saved.quota == 0 {
        "Unlimited quota".into()
    } else if used > saved.quota {
        format!(
            "0 B remaining · {} over quota",
            usage_size(used - saved.quota)
        )
    } else {
        format!("{} remaining", usage_size(saved.quota - used))
    };
    format!("{} used · {remaining}", usage_size(used))
}

fn deletion_warning(quota: i64, used: Option<i64>) -> String {
    let limit = limit_text(quota);
    let trigger = match used {
        None => "This server doesn’t report usage. On older servers, even a text-only message sent while over quota can trigger deletion.".into(),
        Some(_) if quota == 0 => "The quota is unlimited. Deletion can start if a limit is set later.".into(),
        Some(used) if used > quota => {
            let over = usage_size(used - quota);
            let approx = if over == limit_text(used - quota) { "" } else { "about " };
            return format!(
                "Last reported usage is {approx}{over} over the proposed {limit} quota. Even a small upload could permanently delete that much or more of the server’s oldest message attachments if enough are available. Saving alone deletes nothing."
            );
        }
        Some(_) => format!("An upload that would take the server over {limit} can trigger deletion."),
    };
    format!(
        "{trigger} Ripcord permanently deletes the oldest message attachments across the server to make room. Saving alone deletes nothing."
    )
}

impl Editor {
    fn new(saved: StorageSettings, window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let limits = [saved.max_file_size, saved.quota, saved.quota_per_user].map(|bytes| {
            let field = input("", false, window, cx);
            field.update(cx, |i, cx| i.set_value(limit_text(bytes), window, cx));
            cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            field
        });
        Self {
            saved,
            uploads: saved.uploads_enabled,
            overflow: saved.overflow_action,
            limits,
        }
    }

    fn changes(&self, cx: &gpui::App) -> Option<UpdateStorageParams> {
        let [file, server, user] = self.limits.each_ref().map(|i| parse_limit(&value(i, cx)));
        let (file, server, user) = (file?, server?, user?);
        let s = self.saved;
        Some(UpdateStorageParams {
            uploads_enabled: (self.uploads != s.uploads_enabled).then_some(self.uploads),
            max_file_size: (file != s.max_file_size).then_some(file),
            quota: (server != s.quota).then_some(server),
            quota_per_user: (user != s.quota_per_user).then_some(user),
            overflow_action: (self.overflow != s.overflow_action).then_some(self.overflow),
        })
    }
}

impl Storage {
    pub(super) fn dirty(&self, cx: &gpui::App) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|e| e.changes(cx) != Some(UpdateStorageParams::default()))
    }
}

impl SettingsView {
    pub(super) fn request_storage(
        &mut self,
        changes: Option<UpdateStorageParams>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.storage.pending.is_some() || !self.pages().contains(&Page::Storage) {
            return;
        }
        self.storage.error = None;
        self.focus.focus(window, cx);
        let client = self.client.clone();
        let response = net::spawn(cx, async move {
            match changes {
                Some(p) => client.request::<UpdateStorageSettings>(p).await,
                None => client.request::<GetStorageSettings>(Empty {}).await,
            }
        });
        self.storage.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let result = response.await;
            this.update_in(cx, |this, window, cx| {
                let storage = &mut this.storage;
                storage.pending = None;
                match result {
                    Ok(saved) => storage.editor = Some(Editor::new(saved, window, cx)),
                    Err(error) => storage.error = Some(crate::connect::describe(&error)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn save_storage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.storage.editor else {
            return;
        };
        let Some(changes) = editor.changes(cx) else {
            return;
        };
        // A previously dormant policy can become destructive when the operator
        // sets a finite quota or turns uploads back on.
        let confirm_deletion = editor.overflow == DeleteOldFiles
            && (changes.overflow_action.is_some()
                || changes.quota.is_some_and(|q| q > 0)
                || changes.uploads_enabled == Some(true));
        if !confirm_deletion {
            return self.request_storage(Some(changes), window, cx);
        }
        let warning = deletion_warning(
            changes.quota.unwrap_or(editor.saved.quota),
            editor.saved.used_bytes,
        );
        admin::confirm(
            &cx.weak_entity(),
            "Allow automatic deletion?".into(),
            warning,
            "Allow deletion",
            window,
            cx,
            move |this, window, cx| this.request_storage(Some(changes), window, cx),
        );
    }

    pub(super) fn render_storage(&self, stacked: bool, cx: &Context<Self>) -> gpui::AnyElement {
        let colors = palette(cx);
        let busy = self.storage.pending.is_some();
        let dirty = self.storage.dirty(cx);
        let refresh = widgets::button("refresh-storage")
            .outline()
            .small()
            .label(if busy && !dirty {
                "Loading…"
            } else {
                "Refresh"
            })
            .when(busy || dirty, widgets::disable)
            .on_click(cx.listener(|this, _, window, cx| this.request_storage(None, window, cx)));
        let error = self
            .storage
            .error
            .as_ref()
            .map(|e| div().text_color(colors.danger).child(e.clone()));
        let Some(editor) = &self.storage.editor else {
            return v_flex()
                .items_start()
                .gap(space::MD)
                .children(error)
                .child(refresh)
                .into_any_element();
        };
        let saved = editor.saved;
        let usage = usage_text(saved);
        let full = saved.quota > 0 && saved.used_bytes.is_some_and(|used| used >= saved.quota);
        let fields = [
            ("Maximum file size", "file-limit"),
            ("Server quota", "server-quota"),
            ("Per-user quota", "user-quota"),
        ]
        .into_iter()
        .zip(&editor.limits)
        .map(|((label, id), input)| {
            let parsed = parse_limit(&value(input, cx));
            v_flex()
                .min_w_0()
                .when(!stacked, |el| el.flex_1())
                .gap(space::XS)
                .child(labelled_input(
                    label,
                    div()
                        .debug_selector(move || id.into())
                        .child(Input::new(input).aria_label(label).disabled(busy)),
                ))
                .when(parsed.is_none(), |el| {
                    el.child(
                        div()
                            .type_role(Type::Caption)
                            .text_color(colors.danger)
                            .child("Use a whole size like 20 MiB, or 0."),
                    )
                })
                .when(parsed == Some(0), |el| {
                    el.child(
                        div()
                            .type_role(Type::Caption)
                            .text_color(colors.secondary)
                            .child(if id == "file-limit" {
                                "Only empty files"
                            } else {
                                "Unlimited"
                            }),
                    )
                })
        });
        let overflow = |id, label, detail, action| {
            controls::choice(id, None, label, detail, editor.overflow == action, cx)
                .when(busy, widgets::disable)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(e) = &mut this.storage.editor {
                        e.overflow = action;
                    }
                    cx.notify();
                }))
        };
        let meter = saved.used_bytes.filter(|_| saved.quota > 0).map(|used| {
            let fraction = (used as f32 / saved.quota as f32).clamp(0., 1.);
            div()
                .mt(space::MD)
                .h(ui(16.))
                .rounded_full()
                .bg(colors.control_highlight)
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(gpui::relative(fraction))
                        .bg(if full { colors.danger } else { colors.accent }),
                )
        });
        let uploads = widgets::switch("allow-uploads")
            .accessibility_label("Allow uploads")
            .checked(editor.uploads)
            .when(busy, widgets::disable)
            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                if let Some(e) = &mut this.storage.editor {
                    e.uploads = *checked;
                }
                cx.notify();
            }));
        let warning = match editor.overflow {
            Prevent => None,
            Unknown => Some("This server uses an unknown policy. Leave it unselected to keep it."),
            DeleteOldFiles if saved.used_bytes.is_none() => Some(
                "On older servers, even a text-only message sent while over quota can permanently delete the oldest message attachments.",
            ),
            DeleteOldFiles => Some(
                "New uploads can permanently delete the oldest message attachments across the server. If that won’t free enough space, the upload is refused.",
            ),
        };
        let quota = if saved.quota == 0 {
            "Unlimited".into()
        } else {
            limit_text(saved.quota)
        };
        v_flex()
            .child(h_flex().gap(space::MD).flex_wrap()
                .child(div().id("storage-usage").role(gpui::Role::Label).aria_label(usage.clone())
                    .flex_1().min_w(ui(175.)).type_role(Type::Heading).text_color(if full { colors.danger } else { colors.heading }).child(usage))
                .child(refresh))
            .children(meter)
            .child(div().mt(space::SM).type_role(Type::Caption).text_color(colors.secondary).child(format!("Server quota: {quota}. Remaining quota isn’t free disk space.")))
            .child(section_break(cx))
            .child(setting_row("Allow uploads", "Includes attachments, profile images, emoji and the server logo.", cx)
                .child(div().debug_selector(|| "allow-uploads".into()).child(uploads)))
            .child(section_title("Limits", "Enter whole sizes in B, KiB, MiB, GiB or TiB. Set a quota to 0 for unlimited storage.", cx).mt(space::LG))
            .child(h_flex().items_start().gap(space::MD).when(stacked, |row| row.flex_col().items_stretch()).children(fields))
            .child(section_break(cx))
            .child(section_title("When the server quota is full", "Exceeding a per-user quota always blocks the upload.", cx))
            .child(h_flex().id("overflow").role(gpui::Role::Group).aria_label("Server quota overflow").items_stretch().flex_wrap().gap(space::MD)
                .child(overflow("prevent", "Refuse uploads", "Keep existing files until someone frees up space.", Prevent))
                .child(overflow("delete-oldest", "Delete oldest attachments", "Remove old attachments to make room.", DeleteOldFiles)))
            .when_some(warning, |el, text| el.child(div().mt(space::SM).text_color(colors.danger).child(text)))
            .children(error)
            .into_any_element()
    }

    pub(super) fn storage_actions(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        let editor = self.storage.editor.as_ref()?;
        let saved = editor.saved;
        let busy = self.storage.pending.is_some();
        self.storage.dirty(cx).then(|| {
            controls::save_bar(
                widgets::button("cancel-storage")
                    .label("Cancel")
                    .when(busy, widgets::disable)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.storage.editor = Some(Editor::new(saved, window, cx));
                        this.storage.error = None;
                        cx.notify();
                    })),
                widgets::button("save-storage")
                    .label(if busy { "Saving…" } else { "Save storage" })
                    .debug_selector(|| "save-storage".into())
                    .when(busy || editor.changes(cx).is_none(), widgets::disable)
                    .on_click(cx.listener(|this, _, window, cx| this.save_storage(window, cx))),
                cx,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_round_trip_without_rounding_or_wrapping() {
        for bytes in [0, 500, 1025, 1 << 40, i64::MAX] {
            assert_eq!(parse_limit(&limit_text(bytes)), Some(bytes));
        }
        for invalid in ["", "-1 B", "1.5 MiB", "12", "8388608 TiB"] {
            assert_eq!(parse_limit(invalid), None);
        }
    }

    #[test]
    fn missing_usage_is_not_zero_and_headroom_cannot_be_negative() {
        let mut settings: StorageSettings = serde_json::from_value(serde_json::json!({
            "uploadsEnabled": true, "maxFileSize": 20, "quota": 10, "quotaPerUser": 0,
            "overflowAction": "prevent"
        }))
        .unwrap();
        assert!(usage_text(settings).contains("doesn’t report"));
        assert!(deletion_warning(10, settings.used_bytes).contains("text-only message"));
        let warning = deletion_warning(1025, Some(1026 + (30 << 30)));
        assert!(warning.contains("about 30 GiB over the proposed 1025 B quota"));
        settings.used_bytes = Some(13);
        assert_eq!(
            usage_text(settings),
            "13 B used · 0 B remaining · 3 B over quota"
        );
    }
}
