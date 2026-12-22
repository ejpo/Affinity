//! Import and export in the window: the file dialogs, and the panel that
//! shows what an import changes before it's done.

use std::io::Read;
use std::path::{Path, PathBuf};

use gpui::{
    Context, Div, FontWeight, IntoElement, PathPromptOptions, SharedString, div, hsla, prelude::*, px, relative, rgb,
};

use crate::config::{Mode, Rule};
use crate::transfer::{self, Change, MAX_BYTES, RuleFile};
use crate::{
    ACCENT, AffinityApp, BORDER, MUTED, OK, PANEL, SURFACE, TEXT, WARN, button, capitalize, conditions, rule_summary, sys,
};

/// A file waiting for the user to confirm its import.
pub struct Import {
    file_name: String,
    file: RuleFile,
    changes: Vec<Change>,
    unchanged: usize,
}

fn read(path: &Path) -> Result<RuleFile, String> {
    let mut text = String::new();
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    // One byte over the limit is enough to know that it's too big.
    file.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidData => "it isn't an Affinity rules file".to_string(),
        _ => e.to_string(),
    })?;
    if text.len() as u64 > MAX_BYTES {
        return Err("it's too big to be an Affinity rules file".into());
    }
    transfer::parse(&text)
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl AffinityApp {
    pub(crate) fn export_rules(&mut self, cx: &mut Context<Self>) {
        self.menu_open = false;
        cx.notify();
        // No folder: the dialog opens where it was last used.
        let chosen = cx.prompt_for_new_path(Path::new(""), Some("affinity-rules.json"));
        cx.spawn(async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update(cx, |this, cx| {
                match chosen {
                    Ok(Ok(Some(path))) => this.write_export(path),
                    Ok(Err(e)) => this.set_status(format!("Couldn't open the save dialog: {e}"), true),
                    _ => return,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn write_export(&mut self, mut path: PathBuf) {
        // The dialog asked before replacing the file that was typed, not the
        // one this makes of it.
        let added = path.extension().is_none();
        if added {
            path.set_extension("json");
        }
        let name = file_name(&path);
        if added && path.exists() {
            self.set_status(format!("{name} already exists. Pick it in the dialog to replace it."), true);
            return;
        }
        let written = transfer::export(&self.config).and_then(|text| std::fs::write(&path, text).map_err(|e| e.to_string()));
        match written {
            Ok(()) => {
                sys::log::write(&format!("rules exported to {}", path.display()));
                self.set_status(format!("Exported your rules and profiles to {name}"), false);
            }
            Err(e) => self.set_status(format!("Couldn't write {name}: {e}"), true),
        }
    }

    pub(crate) fn choose_import(&mut self, cx: &mut Context<Self>) {
        self.menu_open = false;
        cx.notify();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update(cx, |this, cx| {
                match chosen {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            this.preview_import(path);
                        }
                    }
                    Ok(Err(e)) => this.set_status(format!("Couldn't open the file dialog: {e}"), true),
                    _ => return,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn preview_import(&mut self, path: &Path) {
        let file_name = file_name(path);
        match read(path) {
            Ok(file) => {
                let merged = transfer::merge(&self.config, &file);
                self.status = None;
                self.import = Some(Import { file_name, file, changes: merged.changes, unchanged: merged.unchanged });
            }
            Err(e) => self.set_status(format!("Couldn't import {file_name}: {e}"), true),
        }
    }

    pub(crate) fn cancel_import(&mut self, cx: &mut Context<Self>) {
        self.import = None;
        cx.notify();
    }

    fn do_import(&mut self, cx: &mut Context<Self>) {
        let Some(import) = self.import.take() else { return };
        // Not left showing settings that the import may replace.
        self.stop_editing(cx);
        let merged = transfer::merge(&self.config, &import.file);
        let before = (
            std::mem::replace(&mut self.config.rules, merged.rules),
            std::mem::replace(&mut self.config.profiles, merged.profiles),
        );
        if let Err(e) = self.config.save() {
            (self.config.rules, self.config.profiles) = before;
            self.set_status(format!("Couldn't save the imported rules: {e}"), true);
            cx.notify();
            return;
        }
        sys::log::write(&format!("rules imported from {}: {} change(s)", import.file_name, merged.changes.len()));
        self.set_status(format!("Imported {}", import.file_name), false);
        self.enforce_all();
        self.refilter();
        self.sync_tray();
        cx.notify();
    }

    /// A rule's settings on one line: "Cores 0-7 · High · in front: ...".
    fn rule_line(&self, rule: &Rule) -> String {
        let mut parts = Vec::new();
        if !rule.enabled {
            parts.push("disabled".to_string());
        }
        parts.push(rule_summary(rule, self.system_mask));
        parts.extend(conditions(rule, self.system_mask));
        parts.retain(|p| !p.is_empty());
        capitalize(&parts.join(" · "))
    }

    fn render_change(&self, change: &Change) -> Div {
        let muted = |text: String| div().text_xs().text_color(rgb(MUTED)).child(text);
        let (tag, color, title, profile, details) = match change {
            Change::AddProfile { name, mode, programs } => {
                let state = match mode {
                    Mode::On => "On".to_string(),
                    Mode::Off => "Off".to_string(),
                    Mode::Auto if programs.is_empty() => "Auto · no programs set".to_string(),
                    Mode::Auto => format!("On while {} runs", programs.join(" or ")),
                };
                ("New profile", ACCENT, name.clone(), None, vec![muted(state)])
            }
            Change::AddTrigger { profile, program } => {
                ("Add", OK, program.clone(), Some(profile), vec![muted(format!("Turns {profile} on while it runs"))])
            }
            Change::AddRule { profile, rule } => {
                ("Add", OK, rule.label().to_string(), Some(profile), vec![muted(self.rule_line(rule))])
            }
            Change::ReplaceRule { profile, old, new } => (
                "Replace",
                WARN,
                new.label().to_string(),
                Some(profile),
                vec![muted(format!("Now: {}", self.rule_line(old))), muted(format!("Then: {}", self.rule_line(new)))],
            ),
        };
        div()
            .flex()
            .gap_3()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(SURFACE))
            .child(div().w(px(76.)).flex_none().text_xs().text_color(rgb(color)).child(tag))
            .child(
                div().flex_1().min_w(px(0.)).flex().flex_col().gap_1().child(div().text_sm().child(title)).children(details),
            )
            .children(profile.map(|p| muted(p.clone()).flex_none().max_w(px(140.)).truncate()))
    }

    pub(crate) fn render_import(&self, import: &Import, cx: &mut Context<Self>) -> impl IntoElement {
        let nothing = import.changes.is_empty();
        let replaced = import.changes.iter().filter(|c| matches!(c, Change::ReplaceRule { .. })).count();
        let mut intro = match (nothing, replaced) {
            (true, _) => "Everything in this file is already in your rules.".to_string(),
            (false, 0) => "Nothing you have is replaced or removed.".to_string(),
            (false, 1) => "1 of your rules is replaced. Nothing is removed.".to_string(),
            (false, n) => format!("{n} of your rules are replaced. Nothing is removed."),
        };
        if !nothing && import.unchanged > 0 {
            intro += &format!(" {} already the same.", if import.unchanged == 1 { "1 rule is".into() } else { format!("{} rules are", import.unchanged) });
        }
        let lacks = |r: &Rule| [r.affinity, r.front.and_then(|f| f.affinity)].into_iter().flatten().any(|m| m & !(self.system_mask as u64) != 0);
        if import.changes.iter().any(|c| matches!(c, Change::AddRule { rule: r, .. } | Change::ReplaceRule { new: r, .. } if lacks(r))) {
            intro += " Some rules use cores this PC doesn't have; those cores are ignored.";
        }
        let buttons = div()
            .flex()
            .gap_2()
            .when(!nothing, |d| {
                d.child(button("import-go", "Import", true, cx.listener(|this, _, _, cx| this.do_import(cx))))
            })
            .child(button(
                "import-cancel",
                if nothing { "Close" } else { "Cancel" },
                nothing,
                cx.listener(|this, _, _, cx| this.cancel_import(cx)),
            ));
        // Full-window scrim that swallows mouse input to the app behind it.
        div()
            .id("import-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(hsla(0., 0., 0., 0.55))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(560.))
                    .max_w(relative(0.92))
                    .max_h(relative(0.88))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_5()
                    .rounded_lg()
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .truncate()
                                    .child(SharedString::from(format!("Import {}", import.file_name))),
                            )
                            .child(div().text_sm().text_color(rgb(MUTED)).child(intro)),
                    )
                    .when(!nothing, |d| {
                        d.child(
                            div()
                                .id("import-changes")
                                .flex_1()
                                .min_h(px(0.))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(import.changes.iter().map(|c| self.render_change(c).flex_none())),
                        )
                    })
                    .child(buttons),
            )
    }
}
