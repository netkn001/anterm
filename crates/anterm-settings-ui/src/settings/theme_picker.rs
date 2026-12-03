//! Appearance's Theme group: the Light / Dark / System cards, one dropdown
//! per theme slot with a live preview of the theme under the pointer, and the
//! editor a duplicated theme opens.

use std::rc::Rc;

use super::kit::{self, BtnKind, Tk, fs};
use super::*;

fn rgb_of((r, g, b): (u8, u8, u8)) -> gpui::Rgba {
    rgb((r as u32) << 16 | (g as u32) << 8 | b as u32)
}

/// The colors a theme is recognised by at a glance.
struct Swatch {
    bg: gpui::Background,
    rail: gpui::Rgba,
    divider: gpui::Rgba,
    selection: gpui::Rgba,
    fg: gpui::Rgba,
    dim: gpui::Rgba,
    ansi: [gpui::Rgba; 16],
}

impl Swatch {
    fn of(p: &presets::Theme) -> Self {
        let n = p.neutrals();
        let ansi = std::array::from_fn(|i| rgb_of(p.ansi16[i]));
        let bg = anterm_ui_kit::theme::window_background_opaque(&presets::ActiveBackground {
            fill: p.background,
            opacity: None,
            image: None,
        });
        Self {
            bg,
            rail: rgb(n.rail),
            divider: rgb(n.divider),
            selection: rgb(n.selection),
            fg: rgb(n.foreground),
            dim: rgb(n.muted_foreground),
            ansi,
        }
    }
}

const THEME_SLOT_DARK_ID: &str = "theme-slot-dark";
const THEME_SLOT_LIGHT_ID: &str = "theme-slot-light";

impl SettingsWindow {
    fn slot_themes(cx: &App, dark_slot: bool, current_id: &str) -> Vec<presets::Theme> {
        let mut themes: Vec<presets::Theme> = presets::all(cx)
            .into_iter()
            .filter(|p| p.dark == dark_slot || p.id == current_id)
            .collect();
        themes.sort_by_key(|p| p.path.is_some());
        themes
    }

    fn slot_current_id(cx: &App, dark_slot: bool) -> String {
        let cfg = cx.global::<Config>();
        match (cfg.theme_follow_system, dark_slot) {
            (false, _) => cfg.theme_preset.clone(),
            (true, true) => cfg.theme_preset_dark.clone(),
            (true, false) => cfg.theme_preset_light.clone(),
        }
    }

    /// Live-previews `id` across open windows while browsing themes in the
    /// Settings popover without mutating `Config` or clobbering an unsaved
    /// custom-theme draft.
    pub(crate) fn preview_theme_preset(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.theme_draft_dirty() {
            return;
        }
        if self.state.theme_preview_id.as_deref() == Some(id) {
            return;
        }
        self.state.theme_preview_id = Some(id.to_string());
        anterm_ui_kit::theme::apply_preset_preview(Some(window), id, cx);
        cx.refresh_windows();
        cx.notify();
    }

    /// Restores the committed theme if a Settings theme popover preview is active.
    pub(crate) fn cancel_theme_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.theme_preview_id.take().is_some() {
            anterm_ui_kit::theme::apply_theme(Some(window), cx);
            cx.refresh_windows();
            cx.notify();
        }
    }

    /// Drops preview tracking right before committing a selection so closing
    /// the menu does not flash back to the previous theme for one frame.
    pub(crate) fn clear_theme_preview_without_restore(&mut self) {
        self.state.theme_preview_id = None;
    }

    /// Keeps live preview aligned with the first visible match as the user
    /// filters the open theme slot menu.
    pub(crate) fn sync_theme_menu_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dark_slot = match self.state.menu.as_deref() {
            Some(THEME_SLOT_DARK_ID) => true,
            Some(THEME_SLOT_LIGHT_ID) => false,
            _ => return,
        };
        let query = self.state.menu_query.read(cx).value().trim().to_lowercase();
        let current_id = Self::slot_current_id(cx, dark_slot);
        let visible: Vec<presets::Theme> = Self::slot_themes(cx, dark_slot, &current_id)
            .into_iter()
            .filter(|p| query.is_empty() || p.name.to_lowercase().contains(&query))
            .collect();
        if let Some(theme) = visible.get(self.state.menu_hi.min(visible.len().saturating_sub(1))) {
            let id = theme.id.clone();
            self.preview_theme_preset(&id, window, cx);
        }
    }

    fn theme_mode(cx: &App) -> ThemeMode {
        let cfg = cx.global::<Config>();
        if cfg.theme_follow_system {
            ThemeMode::System
        } else if presets::by_id(cx, &cfg.theme_preset).dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        }
    }

    pub fn render_theme_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let tk = Tk::of(cx);
        let mode = Self::theme_mode(cx);
        let cfg = cx.global::<Config>();
        let (light_id, dark_id) = (
            cfg.theme_preset_light.clone(),
            cfg.theme_preset_dark.clone(),
        );
        let legible = cfg.theme_legible_palette;
        let light = Swatch::of(&presets::by_id(cx, &light_id));
        let dark = Swatch::of(&presets::by_id(cx, &dark_id));

        let modes = [
            (ThemeMode::Light, t(L10nKey::SettingsLight), vec![&light]),
            (ThemeMode::Dark, t(L10nKey::SettingsDark), vec![&dark]),
            (
                ThemeMode::System,
                t(L10nKey::SettingsThemeModeSystem),
                vec![&light, &dark],
            ),
        ];
        let mode_cards = h_flex()
            .gap(gpui::rems(14. / 16.))
            .children(modes.into_iter().map(|(m, label, halves)| {
                let on = m == mode;
                let bar = |w: f32, c: gpui::Rgba| div().w(px(w)).h(px(3.)).rounded(px(1.)).bg(c);
                v_flex()
                    .id(SharedString::from(format!("theme-mode-{m:?}")))
                    .items_center()
                    .gap(gpui::rems(7. / 16.))
                    .cursor_pointer()
                    .child(
                        h_flex()
                            .w(px(76.))
                            .h(px(50.))
                            .rounded_md()
                            .overflow_hidden()
                            .shadow(if on {
                                vec![kit::ring(tk.page, 1., false), kit::ring(tk.fg, 2.5, false)]
                            } else {
                                vec![kit::ring(tk.k15, 0.5, false)]
                            })
                            .children(halves.into_iter().map(|s| {
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .bg(s.bg)
                                    .justify_center()
                                    .gap(gpui::rems(5. / 16.))
                                    .px(gpui::rems(9. / 16.))
                                    .overflow_hidden()
                                    .child(
                                        h_flex()
                                            .gap(gpui::rems(3. / 16.))
                                            .child(bar(4., s.ansi[2]))
                                            .child(bar(26., s.fg)),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(gpui::rems(3. / 16.))
                                            .child(bar(10., s.ansi[4]))
                                            .child(bar(16., s.dim)),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(gpui::rems(3. / 16.))
                                            .child(bar(6., s.ansi[3]))
                                            .child(bar(20., s.dim)),
                                    )
                            })),
                    )
                    .child(
                        div()
                            .text_size(fs(12.))
                            .text_color(if on { tk.fg } else { tk.k5 })
                            .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                            .child(label),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.set_theme_mode(m, window, cx)),
                    )
            }))
            .into_any_element();
        let mode_desc = match mode {
            ThemeMode::System => t(L10nKey::SettingsThemeModeSystemDesc),
            ThemeMode::Light => t(L10nKey::SettingsThemeModeLightDesc),
            ThemeMode::Dark => t(L10nKey::SettingsThemeModeDarkDesc),
        };

        let mut rows = vec![
            self.settings_row(
                t(L10nKey::SettingsSyncWithSystem),
                mode_desc,
                mode_cards,
                cx,
            )
            .into_any_element(),
        ];
        let slots: Vec<bool> = match mode {
            ThemeMode::System => vec![false, true],
            ThemeMode::Light => vec![false],
            ThemeMode::Dark => vec![true],
        };
        for dark_slot in slots {
            let desc = match (mode, dark_slot) {
                (ThemeMode::System, false) => t(L10nKey::SettingsThemeSlotLightDesc),
                (ThemeMode::System, true) => t(L10nKey::SettingsThemeSlotDarkDesc),
                _ => t(L10nKey::SettingsThemeSlotDesc),
            };
            let label = if dark_slot {
                t(L10nKey::SettingsDarkThemeLabel)
            } else {
                t(L10nKey::SettingsLightThemeLabel)
            };
            let control = self.theme_slot_dropdown(dark_slot, cx);
            rows.push(
                h_flex()
                    .min_h(px(52.))
                    .py_3()
                    .gap_8()
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_size(fs(13.)).child(label))
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .line_height(px(17.))
                                    .text_color(tk.k5)
                                    .child(desc),
                            ),
                    )
                    .child(control)
                    .into_any_element(),
            );
        }
        let legible = self.settings_switch(
            "theme-legible-palette",
            legible,
            cx,
            |this, on, window, cx| this.set_theme_legible_palette(on, window, cx),
        );
        rows.push(
            self.settings_row(
                t(L10nKey::SettingsLegiblePalette),
                t(L10nKey::SettingsLegiblePaletteDesc),
                legible,
                cx,
            )
            .into_any_element(),
        );
        self.settings_group(Some(t(L10nKey::SettingsThemeIntroTitle)), None, rows, cx)
    }

    fn theme_slot_dropdown(&self, dark_slot: bool, cx: &mut Context<Self>) -> AnyElement {
        let tk = Tk::of(cx);
        let current_id = Self::slot_current_id(cx, dark_slot);
        let current = presets::by_id(cx, &current_id);
        let id: SharedString = if dark_slot {
            THEME_SLOT_DARK_ID
        } else {
            THEME_SLOT_LIGHT_ID
        }
        .into();
        let open = self.settings_menu_open(&id);

        let themes = Self::slot_themes(cx, dark_slot, &current_id);
        let start = themes.iter().position(|p| p.id == current_id).unwrap_or(0);

        let sw = Swatch::of(&current);
        let leading = div()
            .w(px(16.))
            .h(px(12.))
            .flex_shrink_0()
            .rounded_sm()
            .bg(sw.bg)
            .shadow(vec![kit::ring(tk.k15, 0.5, true)])
            .flex()
            .items_center()
            .px(gpui::rems(3. / 16.))
            .child(div().w(px(6.)).h(px(2.)).rounded(px(1.)).bg(sw.fg))
            .into_any_element();
        let toggle = id.clone();
        let trigger = kit::select_trigger(
            ElementId::Name(SharedString::from(format!("{id}-trigger"))),
            current.name.clone(),
            Some(leading),
            open,
            &tk,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.toggle_settings_menu(toggle.clone(), start, true, window, cx)
        }));

        let popover = open.then(|| self.theme_popover(&id, dark_slot, &current_id, themes, cx));
        div()
            .relative()
            .flex_shrink_0()
            .child(trigger)
            .when_some(popover, |d, p| d.child(kit::popover_below(true, 6., p)))
            .into_any_element()
    }

    fn theme_popover(
        &self,
        id: &SharedString,
        dark_slot: bool,
        current_id: &str,
        themes: Vec<presets::Theme>,
        cx: &mut Context<Self>,
    ) -> Div {
        let tk = Tk::of(cx);
        let Some(s) = self.active_settings() else {
            return div();
        };
        let query = s.menu_query.read(cx).value().trim().to_lowercase();
        let visible: Vec<presets::Theme> = themes
            .into_iter()
            .filter(|p| query.is_empty() || p.name.to_lowercase().contains(&query))
            .collect();
        let hi = s.menu_hi.min(visible.len().saturating_sub(1));
        let preview_theme = visible
            .get(hi)
            .cloned()
            .unwrap_or_else(|| presets::by_id(cx, current_id));
        let pv = Swatch::of(&preview_theme);

        // Mini workspace preview: left rail surface + terminal pane with ANSI
        // tokens and a selection wash so hierarchy reads at a glance.
        let (fg, dim) = (pv.fg, pv.dim);
        let [_, r, g, y, b, m, c, ..] = pv.ansi;
        let rail_preview = v_flex()
            .w(px(30.))
            .flex_shrink_0()
            .bg(pv.rail)
            .border_r_1()
            .border_color(pv.divider)
            .px(px(5.))
            .py(px(8.))
            .gap(px(5.))
            .child(
                div()
                    .h(px(4.))
                    .w(px(18.))
                    .rounded(px(1.5))
                    .bg(pv.selection),
            )
            .child(div().h(px(3.)).w(px(14.)).rounded(px(1.)).bg(pv.dim))
            .child(div().h(px(3.)).w(px(16.)).rounded(px(1.)).bg(pv.dim));

        let lines: [Vec<(&str, gpui::Rgba, bool)>; 5] = [
            vec![
                ("~/code/orbit ", b, false),
                ("main ", m, false),
                ("❯ ", g, false),
                ("git status -s", fg, false),
            ],
            vec![
                (" M ", y, false),
                ("src/theme.rs", fg, true),
                ("  ", fg, false),
                ("+18", g, false),
            ],
            vec![("?? ", r, false), ("presets/kanagawa.yaml", c, false)],
            vec![
                ("~/code/orbit ", b, false),
                ("main ", m, false),
                ("❯ ", g, false),
                ("cargo test", fg, false),
            ],
            vec![
                ("✓ 42 passed", g, false),
                ("   ", fg, false),
                ("✗ 1 failed", r, false),
                ("   0.8s", dim, false),
            ],
        ];
        let preview = div().p_2().child(
            h_flex()
                .rounded_md()
                .overflow_hidden()
                .bg(pv.bg)
                .shadow(vec![kit::ring(tk.k08, 0.5, true)])
                .child(rail_preview)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .px(gpui::rems(10. / 16.))
                        .py(gpui::rems(8. / 16.))
                        .font_family(Tk::mono(cx))
                        .text_size(fs(10.5))
                        .line_height(px(16.))
                        .children(lines.into_iter().map(|spans| {
                            h_flex().whitespace_nowrap().overflow_hidden().children(
                                spans.into_iter().map(|(text, col, selected)| {
                                    div()
                                        .text_color(col)
                                        .when(selected, |d| {
                                            d.bg(pv.selection)
                                                .rounded(px(2.))
                                                .px(px(2.))
                                        })
                                        .child(text)
                                }),
                            )
                        })),
                ),
        );

        let picks: Rc<Vec<String>> = Rc::new(visible.iter().map(|p| p.id.clone()).collect());
        let mut list = v_flex()
            .id(ElementId::Name(SharedString::from(format!("{id}-list"))))
            .max_h(px(256.))
            .overflow_y_scroll()
            .track_scroll(&s.menu_scroll)
            .px_1p5()
            .py_1()
            .gap(px(1.));
        for (row, p) in visible.iter().enumerate() {
            let sw = Swatch::of(p);
            let pick = p.id.clone();
            let hover_pick = p.id.clone();
            list = list.child(
                h_flex()
                    .id(ElementId::Name(SharedString::from(format!(
                        "theme-pick-{}",
                        p.id
                    ))))
                    .h(px(28.))
                    .flex_shrink_0()
                    .px_2()
                    .gap(gpui::rems(9. / 16.))
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .when(row == hi, |r| r.bg(tk.k06))
                    .child(kit::check_mark(p.id == current_id, &tk))
                    .child(div().flex_1().min_w_0().truncate().child(p.name.clone()))
                    .when(p.path.is_some(), |r| {
                        r.child(
                            div()
                                .text_size(fs(11.))
                                .text_color(tk.k4)
                                .child(t(L10nKey::SettingsCustom)),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_0p5()
                            .px_1()
                            .py(gpui::rems(3. / 16.))
                            .rounded_sm()
                            .bg(sw.bg)
                            .shadow(vec![kit::ring(tk.k08, 0.5, true)])
                            .children(
                                (1..=6).map(|i| div().size(px(5.)).rounded_full().bg(sw.ansi[i])),
                            ),
                    )
                    .on_mouse_move(cx.listener(move |this, _, window, cx| {
                        let changed = this.active_settings_mut().is_some_and(|s| {
                            if s.menu_hi != row {
                                s.menu_hi = row;
                                true
                            } else {
                                false
                            }
                        });
                        if changed {
                            this.preview_theme_preset(&hover_pick, window, cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.clear_theme_preview_without_restore();
                        this.close_settings_menu(window, cx);
                        this.pick_slot_theme(dark_slot, &pick, window, cx);
                    })),
            );
        }
        if visible.is_empty() {
            list = list.child(
                div()
                    .h(px(28.))
                    .px_2()
                    .flex()
                    .items_center()
                    .text_color(tk.k35)
                    .child(t(L10nKey::SettingsNoThemesMatch)),
            );
        }
        // A theme file that fails to parse used to just not be in the list.
        // This is a folder the user drops files into; "it isn't there" needs a
        // reason attached.
        let rejected = presets::rejected(cx);
        let rejected_note = (!rejected.is_empty() && query.is_empty()).then(|| {
            v_flex()
                .px(gpui::rems(14. / 16.))
                .py_2()
                .gap_1()
                .border_t_1()
                .border_color(tk.k08)
                .text_size(fs(11.5))
                .child(
                    div()
                        .text_color(tk.fg)
                        .child(t(L10nKey::SettingsThemesRejected)),
                )
                .children(rejected.into_iter().map(|(name, why)| {
                    v_flex()
                        .child(div().text_color(tk.danger).child(name))
                        .child(div().text_color(tk.k45).child(why))
                }))
        });
        let fork_from = current_id.to_string();
        let key_picks = picks.clone();

        kit::menu_panel(&tk)
            .w(px(328.))
            .p_0()
            .gap_0()
            .overflow_hidden()
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.as_str();
                let len = key_picks.len();
                match key {
                    "down" | "up" => {
                        let next_hi = this.active_settings_mut().map(|s| {
                            let hi = s.menu_hi.min(len.saturating_sub(1));
                            s.menu_hi = if key == "down" {
                                (hi + 1).min(len.saturating_sub(1))
                            } else {
                                hi.saturating_sub(1)
                            };
                            s.menu_scroll.scroll_to_item(s.menu_hi);
                            s.menu_hi
                        });
                        if let Some(hi) = next_hi
                            && let Some(pick) = key_picks.get(hi).cloned()
                        {
                            this.preview_theme_preset(&pick, window, cx);
                        } else {
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "enter" => {
                        let hi = this.active_settings().map(|s| s.menu_hi).unwrap_or(0);
                        if let Some(pick) = key_picks.get(hi.min(len.saturating_sub(1))).cloned() {
                            this.clear_theme_preview_without_restore();
                            this.close_settings_menu(window, cx);
                            this.pick_slot_theme(dark_slot, &pick, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    "escape" => {
                        this.close_settings_menu(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(preview)
            .child(
                h_flex()
                    .h(px(32.))
                    .px(gpui::rems(14. / 16.))
                    .gap(gpui::rems(7. / 16.))
                    .items_center()
                    .border_t_1()
                    .border_b_1()
                    .border_color(tk.k08)
                    .child(kit::search_glass(11., &tk))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&s.menu_query)
                                .appearance(false)
                                .px_0()
                                .py_0()
                                .h(px(28.)),
                        ),
                    )
                    .child(div().text_size(fs(11.)).text_color(tk.k35).child("↑↓ ↵")),
            )
            .child(list)
            .children(rejected_note)
            .child(
                h_flex()
                    .h(px(34.))
                    .px(gpui::rems(14. / 16.))
                    .gap(gpui::rems(14. / 16.))
                    .items_center()
                    .border_t_1()
                    .border_color(tk.k08)
                    .child(
                        kit::button(
                            "theme-duplicate",
                            t(L10nKey::SettingsDuplicateToEdit),
                            BtnKind::Link,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.close_settings_menu(window, cx);
                                this.fork_slot_theme(dark_slot, &fork_from, window, cx);
                            },
                        )),
                    )
                    .child(
                        kit::button(
                            "theme-open-folder",
                            t(L10nKey::SettingsOpenThemesFolder),
                            BtnKind::Link,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_settings_menu(window, cx);
                            this.open_themes_folder(window, cx);
                        })),
                    ),
            )
    }

    /// Copies a slot's theme to a file of its own and puts the copy in the
    /// slot, where the editor below picks it up.
    fn fork_slot_theme(
        &mut self,
        dark_slot: bool,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let theme = presets::by_id(cx, id);
        match presets::fork_to_file(&theme) {
            Ok(new_id) => {
                presets::load_registry(cx);
                self.pick_slot_theme(dark_slot, &new_id, window, cx);
            }
            Err(e) => {
                log::warn!("failed to duplicate theme: {e}");
                anterm_ui_kit::host_ops::HostOps::notify_err(
                    window,
                    cx,
                    t(L10nKey::ThemeDuplicateFailed),
                    &e,
                );
            }
        }
    }

    /// The editor a custom theme opens: its colors, its background image, and
    /// the sixteen ANSI colors.
    pub fn render_theme_editor_group(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tk = Tk::of(cx);
        let editor = self
            .active_settings()
            .and_then(|s| s.theme_editor.as_ref())?;
        let seed: Vec<(String, Entity<ColorPickerState>)> = editor
            .seed
            .iter()
            .map(|(edit, state)| {
                (
                    anterm_ui_kit::intent::theme_edit_label(*edit).to_string(),
                    state.clone(),
                )
            })
            .collect();
        let ansi: Vec<Entity<ColorPickerState>> =
            editor.ansi.iter().map(|(_, s)| s.clone()).collect();

        let theme = presets::by_id(cx, &anterm_ui_kit::theme::effective_preset_id(cx));
        let image = theme.image.clone();
        let image_name = image.as_ref().map(|i| {
            i.path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| i.path.display().to_string())
        });

        let mut rows: Vec<AnyElement> = seed
            .into_iter()
            .map(|(label, state)| {
                self.settings_row(
                    label,
                    "",
                    ColorPicker::new(&state).small().into_any_element(),
                    cx,
                )
                .into_any_element()
            })
            .collect();

        let image_control = h_flex()
            .gap_3()
            .items_center()
            .when_some(image_name.clone(), |r, name| {
                r.child(
                    div()
                        .max_w(px(160.))
                        .truncate()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(name),
                )
                .child(
                    kit::button(
                        "remove-theme-image",
                        t(L10nKey::SettingsRemoveThemeImage),
                        BtnKind::Link,
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.remove_theme_image(window, cx)),
                    ),
                )
            })
            .child(
                kit::button(
                    "pick-theme-image",
                    if image.is_some() {
                        t(L10nKey::SettingsChangeThemeImage)
                    } else {
                        t(L10nKey::SettingsChooseThemeImage)
                    },
                    BtnKind::Secondary,
                )
                .on_click(cx.listener(|this, _, _w, cx| this.pick_theme_image(cx))),
            )
            .into_any_element();
        rows.push(
            self.settings_row(
                t(L10nKey::SettingsBackgroundImage),
                t(L10nKey::SettingsBackgroundImageDesc),
                image_control,
                cx,
            )
            .into_any_element(),
        );
        if let Some(img) = image {
            let app = cx.entity().downgrade();
            let control = kit::slider(
                "theme-image-opacity",
                img.opacity,
                format!("{:.0}%", img.opacity * 100.),
                &tk,
                Rc::new(move |f, window, cx| {
                    let v = (f * 100.).round() / 100.;
                    let _ = app.update(cx, |this, cx| this.set_theme_image_opacity(v, window, cx));
                }),
                Rc::new(|_, _| {}),
            );
            rows.push(
                self.settings_row(
                    t(L10nKey::SettingsImageOpacity),
                    t(L10nKey::SettingsImageOpacityDesc),
                    control,
                    cx,
                )
                .into_any_element(),
            );
        }
        let ansi_grid = v_flex()
            .gap_1p5()
            .children(ansi.chunks(8).map(|chunk| {
                h_flex()
                    .gap_1p5()
                    .children(chunk.iter().map(|state| ColorPicker::new(state).small()))
            }))
            .into_any_element();
        rows.push(
            self.settings_row(t(L10nKey::SettingsAnsiColors), "", ansi_grid, cx)
                .into_any_element(),
        );
        rows.push(
            h_flex()
                .pt_1()
                .child(
                    kit::button(
                        "open-themes-folder",
                        t(L10nKey::SettingsOpenThemesFolder),
                        BtnKind::Link,
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.open_themes_folder(w, cx))),
                )
                .into_any_element(),
        );
        Some(self.settings_group(
            Some(t(L10nKey::SettingsEditTheme)),
            Some(t(L10nKey::SettingsEditThemeIntro).to_string()),
            rows,
            cx,
        ))
    }
}
