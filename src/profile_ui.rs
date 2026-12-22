//! Profiles in the window: the list under "Saved rules" (drag to change
//! which wins), the page to edit one, and what those do.

use std::path::Path;

use gpui::{
    Context, Div, FontWeight, IntoElement, PathPromptOptions, Render, SharedString, Stateful, Window, div, prelude::*,
    px, rgb,
};

use crate::config::{DEFAULT_PROFILE, Mode, Profile, Trigger};
use crate::{
    ACCENT, AffinityApp, BORDER, ERROR, HOVER, MUTED, OK, PANEL, ProcInfo, SELECTED, SURFACE, TEXT, button, chip,
    key_of, profiles, section, sys,
};

/// Where typed text goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Filter,
    /// The name of the profile open in the detail panel.
    ProfileName,
}

/// A profile being dragged in the list.
struct DraggedProfile {
    id: u32,
    name: SharedString,
}

/// What follows the pointer meanwhile.
struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(SELECTED))
            .border_1()
            .border_color(rgb(ACCENT))
            .text_sm()
            .text_color(rgb(TEXT))
            .font_family("Segoe UI")
            .child(self.0.clone())
    }
}

const MODES: [(&str, Mode); 3] = [("Auto", Mode::Auto), ("On", Mode::On), ("Off", Mode::Off)];

impl AffinityApp {
    // ---------- actions ----------

    /// Save after a profile changed, and bring every process in line now
    /// rather than on the next pass.
    fn profiles_changed(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.config.save() {
            self.set_status(format!("Couldn't save: {e}"), true);
        }
        self.enforce_all();
        self.refilter();
        self.sync_tray();
        cx.notify();
    }

    pub(crate) fn update_profiles(&mut self, procs: &[ProcInfo]) {
        let paths = &self.paths;
        let running = |t: &Trigger| {
            procs.iter().any(|p| t.matches(&p.name, paths.get(&key_of(p)).and_then(|path| path.as_deref())))
        };
        self.profile_changes.clear();
        for (id, on) in self.activity.update(&self.config.profiles, running, std::time::Instant::now()) {
            let name = self.config.profile_label(id).to_string();
            sys::log::write(&format!("profile {}: {name}", if on { "on" } else { "off" }));
            self.profile_changes.push((name, on));
        }
    }

    pub(crate) fn set_profile_mode(&mut self, id: u32, mode: Mode, cx: &mut Context<Self>) {
        let Some(p) = self.config.profile_mut(id) else { return };
        p.mode = mode;
        self.profiles_changed(cx);
    }

    pub(crate) fn add_profile(&mut self, cx: &mut Context<Self>) {
        let id = self.config.free_profile_id();
        self.config.profiles.insert(
            0,
            Profile { id, name: String::new(), mode: Mode::Auto, triggers: Vec::new(), rules: Vec::new() },
        );
        sys::log::write("profile added");
        self.open_profile(id, cx);
        self.typing = Field::ProfileName;
        self.profiles_changed(cx);
    }

    fn open_profile(&mut self, id: u32, cx: &mut Context<Self>) {
        self.selected = None;
        self.editing = None;
        self.edit_in_front = false;
        self.profile_open = Some(id);
        self.picking = false;
        self.confirm_delete = false;
        self.typing = Field::Filter;
        self.marked = None;
        self.status = None;
        self.detail_scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    fn close_profile(&mut self, cx: &mut Context<Self>) {
        self.profile_open = None;
        self.picking = false;
        self.typing = Field::Filter;
        self.marked = None;
        cx.notify();
    }

    /// Deletes a profile and its rules. One with rules asks first.
    fn delete_profile(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(p) = self.config.profile(id) else { return };
        if !p.rules.is_empty() && !self.confirm_delete {
            self.confirm_delete = true;
            cx.notify();
            return;
        }
        let name = p.label().to_string();
        self.close_profile(cx);
        self.config.profiles.retain(|p| p.id != id);
        sys::log::write(&format!("profile deleted: {name}"));
        self.set_status(format!("Deleted the profile {name}"), false);
        self.profiles_changed(cx);
    }

    fn move_profile(&mut self, from: u32, to: u32, cx: &mut Context<Self>) {
        if profiles::reorder(&mut self.config.profiles, from, to) {
            self.profiles_changed(cx);
        }
    }

    /// The process list was clicked while picking: that program turns the
    /// open profile on from now on.
    pub(crate) fn pick_trigger(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.picking = false;
        let Some(exe) = self.procs.get(ix).map(|p| p.name.clone()) else { return };
        if let Some(id) = self.profile_open {
            self.add_trigger(id, Trigger { exe, path: None }, cx);
        }
    }

    fn browse_trigger(&mut self, id: u32, cx: &mut Context<Self>) {
        self.picking = false;
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            let _ = this.update(cx, |this, cx| {
                for path in &paths {
                    this.add_trigger_file(id, path, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn add_trigger_file(&mut self, id: u32, path: &Path, cx: &mut Context<Self>) {
        let exe = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !exe.to_lowercase().ends_with(".exe") {
            self.set_status("Pick a program (an .exe file)", true);
            cx.notify();
            return;
        }
        self.add_trigger(id, Trigger { exe, path: Some(path.to_string_lossy().into_owned()) }, cx);
    }

    fn add_trigger(&mut self, id: u32, trigger: Trigger, cx: &mut Context<Self>) {
        let Some(p) = self.config.profile_mut(id) else { return };
        if !p.triggers.iter().any(|t| t.label().eq_ignore_ascii_case(trigger.label())) {
            p.triggers.push(trigger);
        }
        self.status = None;
        self.profiles_changed(cx);
    }

    fn remove_trigger(&mut self, id: u32, ix: usize, cx: &mut Context<Self>) {
        let Some(p) = self.config.profile_mut(id).filter(|p| ix < p.triggers.len()) else { return };
        p.triggers.remove(ix);
        self.profiles_changed(cx);
    }

    // ---------- view pieces ----------

    /// Whether a profile is on, and why or why not.
    fn profile_state(&self, p: &Profile) -> String {
        let programs = match p.triggers.as_slice() {
            [] => String::new(),
            [t] => t.exe.clone(),
            [t, rest @ ..] => format!("{} or {} more", t.exe, rest.len()),
        };
        match (self.activity.is_on(p.id), p.mode) {
            (true, Mode::Auto) => "On automatically".into(),
            (true, _) => "On".into(),
            (false, Mode::Auto) if p.triggers.is_empty() => "Off · no programs set".into(),
            (false, Mode::Auto) => format!("Off · waits for {programs}"),
            (false, _) => "Off".into(),
        }
    }

    fn mode_chips(&self, prefix: &'static str, p: &Profile, cx: &mut Context<Self>) -> Div {
        let (id, now) = (p.id, p.mode);
        div().flex().flex_none().gap_1().children(MODES.map(|(label, mode)| {
            chip(
                SharedString::from(format!("{prefix}-{id}-{label}")),
                label,
                now == mode,
                cx.listener(move |this, _, _, cx| {
                    // Not also a click on the row, which opens the profile.
                    cx.stop_propagation();
                    this.set_profile_mode(id, mode, cx);
                }),
            )
        }))
    }

    /// Chips to choose a profile, Default included.
    pub(crate) fn profile_chips(
        &self,
        prefix: &'static str,
        current: u32,
        pick: fn(&mut Self, u32),
        cx: &mut Context<Self>,
    ) -> Div {
        let ids = self.config.rule_sets().map(|(id, _)| id).collect::<Vec<_>>();
        div().flex().flex_wrap().gap_1().children(ids.into_iter().map(|id| {
            chip(
                SharedString::from(format!("{prefix}-{id}")),
                self.config.profile_label(id).to_string(),
                current == id,
                cx.listener(move |this, _, _, cx| {
                    pick(this, id);
                    cx.notify();
                }),
            )
            .max_w(px(200.))
            .truncate()
        }))
    }

    /// Every profile with its rules, strongest first. A profile's row can be
    /// dragged onto another to take its place.
    pub(crate) fn render_profile_list(&self, cx: &mut Context<Self>) -> Div {
        let row = |id: u32, cx: &mut Context<Self>| {
            div()
                .id(("profile", id))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(rgb(PANEL))
                .drag_over::<DraggedProfile>(|s, _, _, _| s.border_color(rgb(ACCENT)).bg(rgb(HOVER)))
                .on_drop(cx.listener(move |this, d: &DraggedProfile, _, cx| this.move_profile(d.id, id, cx)))
        };
        let title = |name: String, state: String, on: bool| {
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).truncate().child(name))
                .child(div().text_xs().text_color(rgb(if on { OK } else { MUTED })).truncate().child(state))
        };
        let mut col = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(rgb(MUTED)).child("Profiles higher up win. Drag one to move it."));
        for p in &self.config.profiles {
            let id = p.id;
            let name = SharedString::from(p.label().to_string());
            let header = row(id, cx)
                .cursor_pointer()
                .when(self.profile_open == Some(id), |d| d.bg(rgb(SELECTED)))
                .hover(|s| s.bg(rgb(HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| this.open_profile(id, cx)))
                .on_drag(DraggedProfile { id, name }, |d, _, _, cx| cx.new(|_| DragLabel(d.name.clone())))
                .child(div().text_color(rgb(MUTED)).child("≡"))
                .child(title(p.label().to_string(), self.profile_state(p), self.activity.is_on(id)))
                .child(self.mode_chips("mode", p, cx));
            col = col.child(header).child(self.render_rule_rows(id, &p.rules, cx).pl_4());
        }
        col.child(row(DEFAULT_PROFILE, cx).child(title("Default".into(), "Always on".into(), true)))
            .child(self.render_rule_rows(DEFAULT_PROFILE, &self.config.rules, cx).pl_4())
    }

    /// The page for the open profile.
    pub(crate) fn render_profile(&self, p: &Profile, cx: &mut Context<Self>) -> Div {
        let id = p.id;
        let small = |b: Stateful<Div>| b.px_2().py_1().text_xs();
        let muted = |text: &'static str| div().text_xs().text_color(rgb(MUTED)).child(text);
        let typing = self.typing == Field::ProfileName;
        let name = div()
            .id("profile-name")
            .relative()
            .flex()
            .items_center()
            .h(px(32.))
            .px_3()
            .rounded_md()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(if typing { ACCENT } else { BORDER }))
            .text_sm()
            .cursor_text()
            .on_click(cx.listener(|this, _, _, cx| {
                this.typing = Field::ProfileName;
                this.marked = None;
                cx.notify();
            }))
            .children(typing.then(|| self.text_input(cx)))
            .child(match (p.name.is_empty(), typing) {
                (true, false) => div().text_color(rgb(MUTED)).child("Click to name it"),
                (true, true) => div().text_color(rgb(MUTED)).child("▏Type a name"),
                (false, _) => {
                    div().truncate().child(format!("{}{}", p.name, if typing { "▏" } else { "" }))
                }
            });
        let on = self.activity.is_on(id);
        let state = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.mode_chips("page-mode", p, cx))
            .child(div().text_xs().text_color(rgb(if on { OK } else { MUTED })).child(self.profile_state(p)));
        let triggers = p.triggers.iter().enumerate().map(|(ix, t)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(SURFACE))
                .text_sm()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(t.exe.clone()))
                        .children(t.path.clone().map(|path| {
                            div().text_xs().text_color(rgb(MUTED)).truncate().child(path)
                        })),
                )
                .child(
                    div()
                        .id(("rm-trigger", ix))
                        .px_2()
                        .rounded_sm()
                        .text_color(rgb(MUTED))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(ERROR)))
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_trigger(id, ix, cx)))
                        .child("✕"),
                )
        });
        let add = div()
            .flex()
            .gap_2()
            .child(small(button(
                "pick-trigger",
                if self.picking { "Cancel" } else { "Pick from the list" },
                false,
                cx.listener(|this, _, _, cx| {
                    this.picking = !this.picking;
                    cx.notify();
                }),
            )))
            .child(small(button("browse-trigger", "Browse…", false, cx.listener(move |this, _, _, cx| {
                this.browse_trigger(id, cx)
            }))));
        let programs = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(muted("With Auto, the profile is on while any of these runs, and turns off about 10 seconds after the last one closes."))
            .child(div().flex().flex_col().gap_1().children(triggers))
            .child(add)
            .when(self.picking, |d| {
                d.child(div().text_xs().text_color(rgb(ACCENT)).child("Click a program in the process list."))
            });
        let delete = match (self.confirm_delete, p.rules.len()) {
            (true, 1) => "Delete it and its rule",
            (true, _) => "Delete it and all its rules",
            _ => "Delete profile",
        };
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(section("Profile".into(), name))
            .child(section("State".into(), state))
            .child(section("Turned on by".into(), programs))
            .child(section(
                "Rules".into(),
                muted("To add one, select a process, choose this profile under Remember in profile, and press Apply & remember. A saved rule can be moved here in its editor."),
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button("close-profile", "Done", true, cx.listener(|this, _, _, cx| this.close_profile(cx))))
                    .child(
                        button("delete-profile", delete, false, cx.listener(move |this, _, _, cx| {
                            this.delete_profile(id, cx)
                        }))
                        .text_color(rgb(ERROR)),
                    ),
            )
    }
}
