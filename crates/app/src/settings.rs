//! The settings window. Every change is saved and applied right away.

use std::path::{Path, PathBuf};

use gpui::{
    App, Bounds, Context, Div, ElementId, FocusHandle, FontWeight, KeyBinding, PathPromptOptions,
    QuitMode, Role, SharedString, Stateful, TitlebarOptions, Toggled, Window, WindowBounds,
    WindowOptions, actions, anchored, deferred, div, prelude::*, px, size,
};
use switcheroo_core::{Config, Rule};
use switcheroo_platform::wifi::Wifi;
use switcheroo_platform::{WifiError, apps, shell, system};

use crate::theme::{Theme, load_font};

actions!(settings, [FocusNext, FocusPrevious, CloseMenu]);

const INTERVALS: [(u64, &str); 4] = [(15, "15 s"), (30, "30 s"), (60, "1 min"), (300, "5 min")];

pub fn run() {
    if !shell::claim_settings_window() {
        return;
    }
    gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed).run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("tab", FocusNext, None),
            KeyBinding::new("shift-tab", FocusPrevious, None),
            KeyBinding::new("escape", CloseMenu, None),
        ]);
        let bounds = Bounds::centered(None, size(px(600.), px(640.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(520.), px(420.))),
            titlebar: Some(TitlebarOptions {
                title: Some(shell::SETTINGS_TITLE.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            cx.new(|cx| {
                cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
                // The tray menu can change settings too, so read them again on return.
                cx.observe_window_activation(window, |this: &mut Settings, window, cx| {
                    if window.is_window_active() {
                        this.reload();
                        cx.notify();
                    }
                })
                .detach();
                // Without focus on the page, Tab and Escape would go nowhere.
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                Settings::new(load_font(cx), focus)
            })
        });
        cx.spawn(async move |cx| {
            let opened = opened.await;
            cx.update(|cx| match opened {
                Ok(_) => cx.activate(true),
                Err(error) => {
                    eprintln!("could not open the settings window: {error}");
                    cx.quit();
                }
            });
        })
        .detach();
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Apps,
    Network(usize),
}

struct Settings {
    font: SharedString,
    focus: FocusHandle,
    config_file: PathBuf,
    config: Config,
    /// Display names, in the same order as the rules.
    names: Vec<SharedString>,
    networks: Vec<String>,
    connected: Option<String>,
    open_apps: Vec<(String, PathBuf)>,
    starts_with_system: bool,
    menu: Option<Menu>,
    problem: Option<SharedString>,
}

impl Settings {
    fn new(font: SharedString, focus: FocusHandle) -> Self {
        let mut settings = Self {
            font,
            focus,
            config_file: system::config_file(),
            config: Config::default(),
            names: Vec::new(),
            networks: Vec::new(),
            connected: None,
            open_apps: Vec::new(),
            starts_with_system: false,
            menu: None,
            problem: None,
        };
        settings.reload();
        settings
    }

    fn reload(&mut self) {
        self.problem = None;
        match Config::load(&self.config_file) {
            Ok(config) => self.config = config,
            Err(_) => {
                self.problem =
                    Some("The settings file could not be read. A change here replaces it.".into());
            }
        }
        if let Err(error) = self.load_networks() {
            self.problem = Some(match error {
                WifiError::LocationDenied => {
                    "Turn on location access in Windows, so the app can see Wi-Fi networks.".into()
                }
                error => format!("Could not list Wi-Fi networks: {error}.").into(),
            });
        }
        self.starts_with_system = system::starts_with_system();
        self.update_names();
    }

    fn load_networks(&mut self) -> Result<(), WifiError> {
        let wifi = Wifi::open()?;
        self.networks = wifi.profiles()?;
        self.networks.sort_by_key(|name| name.to_lowercase());
        self.connected = wifi.current()?.map(|connection| connection.profile);
        Ok(())
    }

    fn update_names(&mut self) {
        let name = |rule: &Rule| apps::app_name(Path::new(&rule.app)).into();
        self.names = self.config.rules.iter().map(name).collect();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        self.problem = match self.config.save(&self.config_file) {
            Ok(()) => {
                shell::tell_settings_saved();
                None
            }
            Err(error) => Some(format!("Could not save the settings: {error}").into()),
        };
        self.update_names();
        cx.notify();
    }

    fn toggle_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = if self.menu == Some(menu) { None } else { Some(menu) };
        if self.menu == Some(Menu::Apps) {
            self.open_apps = apps::open_apps();
        }
        cx.notify();
    }

    fn add_app(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.menu = None;
        let app = path.to_string_lossy().into_owned();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            self.problem = Some("Choose a program file that ends in .exe.".into());
        } else if self.config.network_for(&app).is_some() {
            self.problem = Some(format!("{} already has a rule.", apps::app_name(path)).into());
        } else if let Some(network) = self.connected.clone().or(self.networks.first().cloned()) {
            self.config.rules.push(Rule { app, network });
            return self.save(cx);
        } else {
            self.problem = Some("Connect to a Wi-Fi network first, so Windows saves it.".into());
        }
        cx.notify();
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.first()
            {
                let _ = this.update(cx, |this, cx| this.add_app(path, cx));
            }
        })
        .detach();
    }

    fn app_menu(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let items = self.open_apps.iter().enumerate().map(|(i, (name, path))| {
            let path = path.clone();
            menu_item(("app", i), theme)
                .child(div().truncate().child(name.clone()))
                .on_click(cx.listener(move |this, _, _, cx| this.add_app(&path, cx)))
        });
        let items: Vec<_> = items.collect();
        popup(px(280.), theme)
            .child(caption("Open apps", theme))
            .child(
                div()
                    .id("open-apps")
                    .flex()
                    .flex_col()
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .children(items),
            )
            .child(div().my_1().h(px(1.)).bg(theme.border))
            .child(
                menu_item("browse", theme)
                    .child("Browse for a program...")
                    .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
            )
    }

    fn network_menu(
        &self,
        index: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let items = self.networks.iter().enumerate().map(|(i, network)| {
            let chosen = network.clone();
            let connected = self.connected.as_ref() == Some(network);
            menu_item(("network", i), theme)
                .child(div().flex_1().truncate().child(network.clone()))
                .when(connected, |item| {
                    item.child(div().text_xs().text_color(theme.muted).child("Connected"))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(rule) = this.config.rules.get_mut(index) {
                        rule.network = chosen.clone();
                        this.save(cx);
                    }
                }))
        });
        let items: Vec<_> = items.collect();
        popup(px(240.), theme).child(
            div()
                .id("saved-networks")
                .flex()
                .flex_col()
                .max_h(px(280.))
                .overflow_y_scroll()
                .children(items),
        )
    }

    fn rule_row(
        &self,
        index: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let rule = &self.config.rules[index];
        let name = self.names.get(index).cloned().unwrap_or_default();
        let menu = (self.menu == Some(Menu::Network(index)))
            .then(|| floating(self.network_menu(index, theme, cx)));
        row(theme, index == 0)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name.clone()))
                    .child(
                        div().truncate().text_xs().text_color(theme.muted).child(rule.app.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(180.))
                    .child(
                        button(("choose-network", index), theme)
                            .justify_between()
                            .gap_2()
                            .aria_label(format!("Network for {name}: {}", rule.network))
                            .child(div().truncate().child(rule.network.clone()))
                            .child(div().text_xs().text_color(theme.muted).child("\u{25BE}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_menu(Menu::Network(index), cx)
                            })),
                    )
                    .children(menu),
            )
            .child(
                button(("remove", index), theme)
                    .aria_label(format!("Remove the rule for {name}"))
                    .text_color(theme.muted)
                    .child("Remove")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if index < this.config.rules.len() {
                            this.config.rules.remove(index);
                            this.save(cx);
                        }
                    })),
            )
    }

    fn rules(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows: Vec<_> =
            (0..self.config.rules.len()).map(|i| self.rule_row(i, theme, cx)).collect();
        let empty = rows.is_empty();
        let menu = (self.menu == Some(Menu::Apps)).then(|| floating(self.app_menu(theme, cx)));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap_4()
                    .child(heading(
                        "App rules",
                        "When you use one of these apps, switch to its network.",
                        theme,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .child(highlighted_button("add", theme).child("Add app").on_click(
                                cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Apps, cx)),
                            ))
                            .children(menu),
                    ),
            )
            .child(card(theme).children(rows).when(empty, |card| {
                card.child(
                    div()
                        .py_8()
                        .flex()
                        .justify_center()
                        .text_color(theme.muted)
                        .child("No rules yet. Add an app to get started."),
                )
            }))
    }

    fn general(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let periodic = self.config.periodic_check;
        let intervals = INTERVALS.map(|(seconds, label)| {
            let selected = self.config.check_every_seconds == seconds;
            let id = ("interval", seconds as usize);
            if selected { highlighted_button(id, theme) } else { button(id, theme) }
                .aria_selected(selected)
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.config.check_every_seconds = seconds;
                    this.save(cx);
                }))
        });
        div().flex().flex_col().gap_3().child(heading("General", "", theme)).child(
            card(theme)
                .child(
                    row(theme, true)
                        .child(setting(
                            "Check periodically",
                            "Switch back if the network changes while you use a paired app.",
                            theme,
                        ))
                        .child(switch("periodic", "Check periodically", periodic, theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.config.periodic_check = !this.config.periodic_check;
                                this.save(cx);
                            }),
                        )),
                )
                .when(periodic, |card| {
                    card.child(
                        row(theme, false)
                            .child(setting("Check every", "", theme))
                            .child(div().flex().gap_1().children(intervals)),
                    )
                })
                .child(
                    row(theme, false).child(setting("Start with Windows", "", theme)).child(
                        switch("autostart", "Start with Windows", self.starts_with_system, theme)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let wanted = !this.starts_with_system;
                                if let Err(error) = system::set_starts_with_system(wanted) {
                                    this.problem = Some(
                                        format!("Could not change this setting: {error}").into(),
                                    );
                                }
                                this.starts_with_system = system::starts_with_system();
                                cx.notify();
                            })),
                    ),
                ),
        )
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window.appearance());
        let location_off = self.problem.as_ref().is_some_and(|p| p.starts_with("Turn on location"));
        div()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(theme.background)
            .text_color(theme.text)
            .font_family(self.font.clone())
            .text_sm()
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &CloseMenu, _, cx| {
                this.menu = None;
                cx.notify();
            }))
            .child(
                div()
                    .id("page")
                    .size_full()
                    .overflow_y_scroll()
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .children(self.problem.clone().map(|problem| {
                        card(theme).child(
                            row(theme, true)
                                .child(div().flex_1().text_color(theme.error).child(problem))
                                .when(location_off, |row| {
                                    row.child(
                                        button("location", theme)
                                            .child("Open settings")
                                            .on_click(|_, _, _| system::open_location_settings()),
                                    )
                                }),
                        )
                    }))
                    .child(self.rules(theme, cx))
                    .child(self.general(theme, cx)),
            )
            // Catches the click that closes an open menu.
            .when(self.menu.is_some(), |page| {
                page.child(deferred(
                    div()
                        .id("backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.menu = None;
                            cx.notify();
                        })),
                ))
            })
    }
}

fn heading(title: &'static str, detail: &'static str, theme: Theme) -> Div {
    div()
        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(title))
        .when(!detail.is_empty(), |div| div.child(caption_text(detail, theme)))
}

fn setting(title: &'static str, detail: &'static str, theme: Theme) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(title)
        .when(!detail.is_empty(), |div| div.child(caption_text(detail, theme)))
}

fn caption_text(text: &'static str, theme: Theme) -> Div {
    div().text_xs().text_color(theme.muted).child(text)
}

fn caption(text: &'static str, theme: Theme) -> Div {
    caption_text(text, theme).px_2().py_1()
}

fn card(theme: Theme) -> Div {
    div().flex().flex_col().rounded_lg().border_1().border_color(theme.border).bg(theme.card)
}

fn row(theme: Theme, first: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .py_3()
        .when(!first, |row| row.border_t_1().border_color(theme.border))
}

fn button(id: impl Into<ElementId>, theme: Theme) -> Stateful<Div> {
    plain_button(id, theme)
        .border_color(theme.border)
        .bg(theme.card)
        .hover(move |style| style.bg(theme.hover))
}

fn highlighted_button(id: impl Into<ElementId>, theme: Theme) -> Stateful<Div> {
    plain_button(id, theme)
        .border_color(theme.accent)
        .bg(theme.accent)
        .text_color(theme.on_accent)
        .hover(move |style| style.bg(theme.accent_hover))
}

fn plain_button(id: impl Into<ElementId>, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .flex()
        .items_center()
        .h(px(32.))
        .px_3()
        .rounded_md()
        .border_1()
        .cursor_pointer()
        .focus_visible(move |style| style.border_color(theme.text))
}

fn switch(id: &'static str, label: &'static str, on: bool, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .tab_index(0)
        .flex_none()
        .flex()
        .items_center()
        .w(px(40.))
        .h(px(22.))
        .px(px(3.))
        .rounded_full()
        .border_1()
        .border_color(if on { theme.accent } else { theme.switch_off })
        .cursor_pointer()
        .focus_visible(move |style| style.border_color(theme.text))
        .map(|track| if on { track.justify_end().bg(theme.accent) } else { track.justify_start() })
        .child(div().size(px(14.)).rounded_full().bg(if on {
            theme.on_accent
        } else {
            theme.switch_off
        }))
}

fn popup(width: gpui::Pixels, theme: Theme) -> Div {
    div()
        .mt_1()
        .w(width)
        .p_1()
        .flex()
        .flex_col()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .text_color(theme.text)
        .shadow_lg()
        .occlude()
}

fn menu_item(id: impl Into<ElementId>, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::MenuItem)
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(px(32.))
        .px_2()
        .rounded_md()
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover))
        .focus_visible(move |style| style.bg(theme.hover))
}

/// Draws a menu on top of everything else, below the button before it.
fn floating(menu: impl IntoElement) -> impl IntoElement {
    deferred(anchored().snap_to_window_with_margin(px(8.)).child(menu)).priority(1)
}
