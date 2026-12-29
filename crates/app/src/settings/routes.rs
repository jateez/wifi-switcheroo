//! The part of the settings window for the routing proxy.

use gpui::{AnyElement, ClipboardItem};
use switcheroo_core::proxy::{DATABASE_PORTS, HOTSPOT_ADDRESS};
use switcheroo_core::{Forward, PinnedPort, Route};

use super::*;

/// A text box in this part of the window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    NewRoute,
    Route(usize),
    PinnedPort(usize),
    NewForward,
    ForwardTo(usize),
    ForwardPort(usize),
    Clients,
}

/// Something that has a Wi-Fi network to choose.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Route(usize),
    Pinned(usize),
    Forward(usize),
    Default,
}

/// The text box being edited.
pub(super) struct Edit {
    field: Field,
    draft: String,
    error: Option<SharedString>,
}

const WINDOWS_CHOOSES: &str = "Windows decides";

impl Settings {
    fn start_edit(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.menu = None;
        let proxy = &self.config.proxy;
        let draft = match field {
            Field::NewRoute | Field::NewForward => String::new(),
            Field::Route(i) => proxy.routes.get(i).map(Route::targets).unwrap_or_default(),
            Field::PinnedPort(i) => {
                proxy.ports.get(i).map(|p| p.listen.port().to_string()).unwrap_or_default()
            }
            Field::ForwardTo(i) => proxy.forwards.get(i).map(|f| f.to.clone()).unwrap_or_default(),
            Field::ForwardPort(i) => {
                proxy.forwards.get(i).map(|f| f.listen.port().to_string()).unwrap_or_default()
            }
            Field::Clients => proxy.clients_text(),
        };
        self.edit = Some(Edit { field, draft, error: None });
        window.focus(&self.edit_focus, cx);
        cx.notify();
    }

    /// Saves the open text box. If its text is not valid it stays open and says why.
    pub(super) fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.take() else { return };
        let is_new = matches!(edit.field, Field::NewRoute | Field::NewForward);
        if is_new && edit.draft.trim().is_empty() {
            return cx.notify();
        }
        let network = self.network_for_new_rule();
        let mut proxy = self.config.proxy.clone();
        let result = match (edit.field, network) {
            (Field::NewRoute | Field::NewForward, None) => {
                Err("Connect to a Wi-Fi network first, so Windows saves it.".to_owned())
            }
            (Field::NewRoute, Some(network)) => {
                Route::new(&edit.draft, network).map(|route| proxy.routes.insert(0, route))
            }
            (Field::NewForward, Some(network)) => proxy.add_forward(&edit.draft, network),
            (Field::Route(i), _) => match proxy.routes.get_mut(i) {
                Some(route) => route.set_targets(&edit.draft),
                None => Ok(()),
            },
            (Field::PinnedPort(i), _) => proxy.set_pinned_port(i, &edit.draft),
            (Field::ForwardTo(i), _) => match proxy.forwards.get_mut(i) {
                Some(forward) => forward.set_target(&edit.draft),
                None => Ok(()),
            },
            (Field::ForwardPort(i), _) => proxy.set_forward_port(i, &edit.draft),
            (Field::Clients, _) => proxy.set_clients(&edit.draft),
        };
        match result {
            Err(error) => self.edit = Some(Edit { error: Some(error.into()), ..edit }),
            Ok(()) if proxy != self.config.proxy => {
                self.config.proxy = proxy;
                self.save(cx);
            }
            Ok(()) => {}
        }
        cx.notify();
    }

    fn handle_edit_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        // Alt together with Ctrl is how some keyboards type characters such as `@`.
        if modifiers.platform || (modifiers.alt && !modifiers.control) {
            return;
        }
        let Some(edit) = &mut self.edit else { return };
        match event.keystroke.key.as_str() {
            "enter" => {
                self.commit_edit(cx);
                if self.edit.is_none() {
                    window.focus(&self.focus, cx);
                }
            }
            "escape" => {
                self.edit = None;
                window.focus(&self.focus, cx);
            }
            "backspace" if modifiers.control => edit.draft.clear(),
            "backspace" => {
                edit.draft.pop();
            }
            "c" if modifiers.control => {
                if !edit.draft.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(edit.draft.clone()));
                }
            }
            "v" if modifiers.control => {
                let text = cx.read_from_clipboard().and_then(|item| item.text());
                // A list copied from elsewhere often has one entry per line.
                let line = text.unwrap_or_default().trim().replace(['\r', '\n', '\t'], " ");
                edit.draft.extend(line.chars().filter(|c| !c.is_control()));
            }
            _ => match &event.keystroke.key_char {
                Some(text) if !text.is_empty() && !text.chars().any(char::is_control) => {
                    edit.draft.push_str(text);
                }
                _ => return,
            },
        }
        if let Some(edit) = &mut self.edit
            && event.keystroke.key != "enter"
        {
            edit.error = None;
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Two adapters are the point of the proxy, so prefer the network that is used less.
    fn network_for_new_rule(&self) -> Option<String> {
        let uses = |name: &String| {
            self.config.proxy.routes.iter().filter(|route| route.network == *name).count()
        };
        self.live.iter().min_by_key(|name| uses(name)).or(self.networks.first()).cloned()
    }

    /// Changes the proxy settings. An open text box is saved first, because the change
    /// can move the item it belongs to.
    fn change_proxy(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut switcheroo_core::ProxyConfig),
    ) {
        self.commit_edit(cx);
        self.edit = None;
        change(&mut self.config.proxy);
        self.save(cx);
    }

    fn choose_network(&mut self, choice: Choice, name: Option<String>, cx: &mut Context<Self>) {
        self.change_proxy(cx, |proxy| match (choice, name) {
            (Choice::Route(i), Some(name)) => {
                if let Some(route) = proxy.routes.get_mut(i) {
                    route.network = name;
                }
            }
            (Choice::Pinned(i), Some(name)) => {
                if let Some(pinned) = proxy.ports.get_mut(i) {
                    pinned.network = name;
                }
            }
            (Choice::Route(_) | Choice::Pinned(_), None) => {}
            (Choice::Forward(i), name) => {
                if let Some(forward) = proxy.forwards.get_mut(i) {
                    forward.network = name;
                }
            }
            (Choice::Default, name) => proxy.default_network = name,
        });
    }

    fn text_box(
        &self,
        field: Field,
        value: String,
        hint: &'static str,
        label: &'static str,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id: ElementId = match field {
            Field::NewRoute => "new-route".into(),
            Field::Route(i) => ("route", i).into(),
            Field::PinnedPort(i) => ("pinned-port", i).into(),
            Field::NewForward => "new-forward".into(),
            Field::ForwardTo(i) => ("forward-to", i).into(),
            Field::ForwardPort(i) => ("forward-port", i).into(),
            Field::Clients => "clients".into(),
        };
        let base = div()
            .id(id)
            .role(Role::TextInput)
            .aria_label(label)
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .px(px(8.))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(px(5.))
            .border_1()
            .cursor_text();
        let Some(edit) = self.edit.as_ref().filter(|edit| edit.field == field) else {
            let is_empty = value.is_empty();
            return base
                .border_color(theme.divider)
                .bg(theme.subtle)
                .hover(move |style| style.border_color(theme.border))
                .focus_visible(move |style| style.border_color(theme.text))
                .when(is_empty, |text| text.text_color(theme.muted))
                .child(div().truncate().child(if is_empty { hint.to_owned() } else { value }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start_edit(field, window, cx);
                }))
                .into_any_element();
        };
        let is_empty = edit.draft.is_empty();
        base.track_focus(&self.edit_focus)
            .on_key_down(cx.listener(Self::handle_edit_key))
            .on_click(cx.listener(|this, _, window, cx| window.focus(&this.edit_focus, cx)))
            // Keeps the end visible, which is where typing happens.
            .when(edit.draft.chars().count() > 34, |text| text.justify_end())
            .border_color(if edit.error.is_some() { theme.error } else { theme.accent })
            .bg(theme.card)
            .text_color(if is_empty { theme.muted } else { theme.text })
            .child(div().flex_none().whitespace_nowrap().child(if is_empty {
                format!("|{hint}")
            } else {
                format!("{}|", edit.draft)
            }))
            .into_any_element()
    }

    /// The problem with the text in `fields`, if one of them is open.
    fn edit_error(&self, fields: &[Field], theme: Theme) -> Option<Div> {
        let edit = self.edit.as_ref().filter(|edit| fields.contains(&edit.field))?;
        let error = edit.error.clone()?;
        Some(div().px_4().pb_3().text_xs().text_color(theme.error).child(error))
    }

    fn network_choice(
        &self,
        choice: Choice,
        current: Option<&str>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = match choice {
            Choice::Route(i) => ("route-network", i),
            Choice::Pinned(i) => ("pinned-network", i),
            Choice::Forward(i) => ("forward-network", i),
            Choice::Default => ("default-network", 0),
        };
        let is_live = |name: &str| self.live.iter().any(|live| live == name);
        let dot = move |on: bool| {
            div().size(px(7.)).flex_none().rounded_full().when(on, |dot| dot.bg(theme.success))
        };
        let is_missing = current.is_some_and(|name| !self.networks.iter().any(|n| n == name));
        let menu = (self.menu == Some(Menu::ProxyNetwork(choice))).then(|| {
            let choices = (!matches!(choice, Choice::Route(_) | Choice::Pinned(_)))
                .then_some(None)
                .into_iter()
                .chain(self.networks.iter().cloned().map(Some));
            let mut choices: Vec<_> = choices.collect();
            // Connected networks are the likely choice, and there can be dozens of saved ones.
            choices.sort_by_key(|name| name.as_deref().is_some_and(|name| !is_live(name)));
            let items = choices.into_iter().enumerate().map(|(i, name)| {
                let live = name.as_deref().is_some_and(is_live);
                let label = name.clone().unwrap_or_else(|| self.no_network(choice).to_owned());
                menu_item(("proxy-network-item", i), theme)
                    .child(dot(live))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(name.as_deref() == current, |item| item.child("\u{2713}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_network(choice, name.clone(), cx);
                        window.focus(&this.focus, cx);
                    }))
            });
            let items: Vec<_> = items.collect();
            floating(
                popup(px(240.), theme).child(
                    div()
                        .id("proxy-network-list")
                        .flex()
                        .flex_col()
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .children(items),
                ),
            )
        });
        let label = current.unwrap_or(self.no_network(choice)).to_owned();
        div()
            .flex_none()
            .w(px(190.))
            .flex()
            .flex_col()
            .child(
                button(id, theme)
                    .justify_between()
                    .gap(px(6.))
                    .aria_label(format!("Wi-Fi network: {label}"))
                    .when(is_missing, |button| button.border_color(theme.warning))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(6.))
                            .when(current.is_some_and(is_live), |text| text.child(dot(true)))
                            .child(div().truncate().child(label)),
                    )
                    .child(div().text_xs().text_color(theme.muted).child("\u{25BE}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.commit_edit(cx);
                        this.toggle_menu(Menu::ProxyNetwork(choice), window, cx);
                    })),
            )
            .children(menu)
    }

    fn no_network(&self, choice: Choice) -> &'static str {
        if matches!(choice, Choice::Forward(_)) { "Follow the routes" } else { WINDOWS_CHOOSES }
    }

    fn remove_button(
        &self,
        id: (&'static str, usize),
        theme: Theme,
        cx: &mut Context<Self>,
        remove: impl Fn(&mut switcheroo_core::ProxyConfig) + 'static,
    ) -> Stateful<Div> {
        plain_button(id, theme)
            .flex_none()
            .aria_label("Remove")
            .border_color(theme.divider)
            .bg(theme.card)
            .text_color(theme.muted)
            .hover(move |style| {
                style.border_color(theme.error).bg(theme.error_bg).text_color(theme.error)
            })
            .child("Remove")
            .on_click(cx.listener(move |this, _, _, cx| this.change_proxy(cx, &remove)))
    }

    fn route_rows(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        const HINT: &str = "Sites, IPs or ports: app.example.com, 10.0.0.0/8, :5432";
        const LABEL: &str = "Sites, IP addresses or ports, separated by commas";
        let mut rows = Vec::new();
        // At the top, next to the button that opens it.
        if self.is_editing(Field::NewRoute) {
            rows.push(self.new_row(Field::NewRoute, HINT, LABEL, theme, cx));
        }
        for (i, route) in self.config.proxy.routes.iter().enumerate() {
            let field = Field::Route(i);
            let targets = if self.is_editing(field) {
                self.text_box(field, String::new(), HINT, LABEL, theme, cx)
            } else {
                self.target_chips(i, route, theme, cx)
            };
            rows.push(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(theme.divider)
                    .child(
                        row(theme, true)
                            .items_start()
                            .child(targets)
                            .child(self.network_choice(
                                Choice::Route(i),
                                Some(&route.network),
                                theme,
                                cx,
                            ))
                            .child(self.remove_button(
                                ("remove-route", i),
                                theme,
                                cx,
                                move |proxy| {
                                    if i < proxy.routes.len() {
                                        proxy.routes.remove(i);
                                    }
                                },
                            )),
                    )
                    .children(self.edit_error(&[field], theme))
                    .children(self.missing_note(&[&route.network], theme)),
            );
        }
        rows
    }

    /// Shows everything a route matches. Clicking next to an item edits all of them as text.
    fn target_chips(
        &self,
        index: usize,
        route: &Route,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let targets = route.target_list();
        let can_remove = targets.len() > 1;
        let chips: Vec<_> = targets
            .into_iter()
            .enumerate()
            .map(|(item, target)| {
                let label =
                    if target == "whatsapp" { "WhatsApp (all sites)".to_owned() } else { target };
                div()
                    .flex()
                    .items_center()
                    .max_w_full()
                    .h(px(24.))
                    .pl(px(8.))
                    .pr(px(if can_remove { 2. } else { 8. }))
                    .gap_1()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.subtle)
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .child(div().min_w_0().truncate().child(label.clone()))
                    .when(can_remove, |chip| {
                        chip.child(
                            div()
                                .id(("remove-target", index * 1000 + item))
                                .role(Role::Button)
                                .aria_label(format!("Remove {label}"))
                                .tab_index(0)
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(18.))
                                .rounded(px(3.))
                                .text_color(theme.muted)
                                .cursor_pointer()
                                .hover(move |s| s.bg(theme.error_bg).text_color(theme.error))
                                .focus_visible(move |s| s.bg(theme.hover).text_color(theme.text))
                                .child("\u{00D7}")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    // Not also a click on the box around it.
                                    cx.stop_propagation();
                                    this.change_proxy(cx, |proxy| {
                                        if let Some(route) = proxy.routes.get_mut(index) {
                                            route.remove_target(item);
                                        }
                                    });
                                })),
                        )
                    })
            })
            .collect();
        div()
            .id(("route-targets", index))
            .role(Role::Button)
            .aria_label("Edit what this route matches")
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .min_h(px(32.))
            .p(px(3.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .rounded(px(5.))
            .border_1()
            .border_color(theme.divider)
            .cursor_text()
            .hover(move |style| style.border_color(theme.border))
            .focus_visible(move |style| style.border_color(theme.text))
            .children(chips)
            .child(div().px_1().text_xs().text_color(theme.muted).child("+ Add"))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.start_edit(Field::Route(index), window, cx);
            }))
            .into_any_element()
    }

    /// Explains the orange border around a network.
    fn missing_note(&self, networks: &[&str], theme: Theme) -> Option<Div> {
        let missing = networks.iter().find(|name| !self.networks.iter().any(|n| n == *name))?;
        let text =
            format!("\"{missing}\" is not saved in Windows, so these connections will fail.");
        Some(div().px_4().pb_3().text_xs().text_color(theme.warning).child(text))
    }

    fn pinned_rows(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        let host_label = if self.config.proxy.is_shared() {
            format!("{HOTSPOT_ADDRESS}:")
        } else {
            "127.0.0.1:".to_owned()
        };
        let mut rows = Vec::new();
        for (i, pinned) in self.config.proxy.ports.iter().enumerate() {
            let PinnedPort { listen, network } = pinned;
            let field = Field::PinnedPort(i);
            let port_text = listen.port().to_string();
            let copy_addr = format!("{host_label}{port_text}");
            let copy_key = format!("copy-pinned-{i}");
            let was_copied = self.copied.as_deref() == Some(copy_key.as_str());
            rows.push(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(theme.divider)
                    .child(
                        row(theme, true)
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted)
                                            .child(host_label.clone()),
                                    )
                                    .child(div().flex().w(px(64.)).child(self.text_box(
                                        field,
                                        port_text,
                                        "8900",
                                        "Dedicated proxy port",
                                        theme,
                                        cx,
                                    )))
                                    .child(caption_text("\u{2192}", theme)),
                            )
                            .child(self.network_choice(Choice::Pinned(i), Some(network), theme, cx))
                            .child(div().flex_1())
                            .child(
                                button(("copy-pinned", i), theme)
                                    .flex_none()
                                    .aria_label(format!("Copy {copy_addr}"))
                                    .when(was_copied, |b| {
                                        b.border_color(theme.success).text_color(theme.success)
                                    })
                                    .child(if was_copied { "Copied \u{2713}" } else { "Copy" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_addr.clone(),
                                        ));
                                        this.copied = Some(copy_key.clone());
                                        cx.notify();
                                    })),
                            )
                            .child(self.remove_button(
                                ("remove-pinned", i),
                                theme,
                                cx,
                                move |proxy| {
                                    if i < proxy.ports.len() {
                                        proxy.ports.remove(i);
                                    }
                                },
                            )),
                    )
                    .children(self.edit_error(&[field], theme))
                    .children(self.missing_note(&[network.as_str()], theme)),
            );
        }
        rows
    }

    fn forward_rows(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        const HINT: &str = "db.example.com:5432";
        const LABEL: &str = "Server and port to connect to";
        let host_label = if self.config.proxy.is_shared() {
            format!("{HOTSPOT_ADDRESS}:")
        } else {
            "127.0.0.1:".to_owned()
        };
        let mut rows = Vec::new();
        if self.is_editing(Field::NewForward) {
            rows.push(self.new_row(Field::NewForward, HINT, LABEL, theme, cx));
        }
        for (i, forward) in self.config.proxy.forwards.iter().enumerate() {
            let (port, to) = (Field::ForwardPort(i), Field::ForwardTo(i));
            let Forward { listen, network, .. } = forward;
            let port_text = listen.port().to_string();
            let copy_addr = format!("{host_label}{port_text}");
            let copy_key = format!("copy-forward-{i}");
            let was_copied = self.copied.as_deref() == Some(copy_key.as_str());
            rows.push(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(theme.divider)
                    .child(
                        row(theme, true)
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted)
                                            .child(host_label.clone()),
                                    )
                                    .child(div().flex().w(px(64.)).child(self.text_box(
                                        port,
                                        port_text,
                                        "15432",
                                        "Port on this PC",
                                        theme,
                                        cx,
                                    )))
                                    .child(caption_text("\u{2192}", theme)),
                            )
                            .child(self.text_box(to, forward.to.clone(), HINT, LABEL, theme, cx))
                            .child(self.remove_button(
                                ("remove-forward", i),
                                theme,
                                cx,
                                move |proxy| {
                                    if i < proxy.forwards.len() {
                                        proxy.forwards.remove(i);
                                    }
                                },
                            )),
                    )
                    .children(self.edit_error(&[port, to], theme))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_4()
                            .pb_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(caption_text("through", theme))
                                    .child(self.network_choice(
                                        Choice::Forward(i),
                                        network.as_deref(),
                                        theme,
                                        cx,
                                    )),
                            )
                            .child(
                                button(("copy-forward", i), theme)
                                    .flex_none()
                                    .aria_label(format!("Copy {copy_addr}"))
                                    .when(was_copied, |b| {
                                        b.border_color(theme.success).text_color(theme.success)
                                    })
                                    .child(if was_copied {
                                        "Copied \u{2713}".to_owned()
                                    } else {
                                        format!("Copy {copy_addr}")
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_addr.clone(),
                                        ));
                                        this.copied = Some(copy_key.clone());
                                        cx.notify();
                                    })),
                            ),
                    )
                    .children(
                        self.missing_note(
                            &network.as_deref().into_iter().collect::<Vec<_>>(),
                            theme,
                        ),
                    ),
            );
        }
        rows
    }

    fn is_editing(&self, field: Field) -> bool {
        self.edit.as_ref().is_some_and(|edit| edit.field == field)
    }

    fn new_row(
        &self,
        field: Field,
        hint: &'static str,
        label: &'static str,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(theme.divider)
            .child(
                row(theme, true)
                    .child(self.text_box(field, String::new(), hint, label, theme, cx))
                    .child(
                        highlighted_button("save-new", theme).flex_none().child("Add").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.commit_edit(cx);
                                if this.edit.is_none() {
                                    window.focus(&this.focus, cx);
                                }
                            }),
                        ),
                    ),
            )
            .children(self.edit_error(&[field], theme))
    }

    fn copy_row(
        &self,
        id: &'static str,
        title: &'static str,
        detail: &'static str,
        text: String,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let copied = text.clone();
        let was_copied = self.copied.as_deref() == Some(id);
        let label = if was_copied { "Copied \u{2713}" } else { "Copy" };
        row(theme, false).child(setting(title, detail, theme)).child(
            button(id, theme)
                .flex_none()
                .aria_label(format!("Copy {text}"))
                .when(was_copied, |b| b.border_color(theme.success))
                .child(text)
                .child(
                    div()
                        .ml_2()
                        .text_color(if was_copied { theme.success } else { theme.muted })
                        .child(label),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                    this.copied = Some(id.to_owned());
                    cx.notify();
                })),
        )
    }

    pub(super) fn routing(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let proxy = &self.config.proxy;
        let port = proxy.listen.port();
        let is_shared = proxy.is_shared();
        let has_whatsapp =
            proxy.routes.iter().any(|r| r.hosts.iter().any(|h| h.eq_ignore_ascii_case("whatsapp")));
        let has_databases = proxy.routes.iter().any(|r| !r.ports.is_empty());
        let section = div().flex_none().flex().flex_col().gap_3().child(heading(
            "Two Wi-Fi networks at once",
            "Use two Wi-Fi adapters simultaneously and route each site, app, or port to the right network.",
            theme,
        ));
        let switch_row = row(theme, true)
            .child(setting(
                "Routing proxy",
                "Runs an HTTP + SOCKS5 (TCP/UDP) proxy that binds each connection to its chosen Wi-Fi adapter.",
                theme,
            ))
            .child(switch("proxy", "Routing proxy", proxy.enabled, theme).on_click(cx.listener(
                |this, _, _, cx| this.change_proxy(cx, |proxy| proxy.enabled = !proxy.enabled),
            )));
        if !proxy.enabled {
            return section.child(card(theme).child(switch_row));
        }
        let warning = (self.adapters < 2).then(|| {
            div().px_4().pb_3().text_xs().text_color(theme.warning).child(
                "Only one Wi-Fi adapter found. Plug in a second one to use two networks at once.",
            )
        });
        // Presets add a complete rule, which can be edited like any other.
        let preset =
            |id: &'static str, label: &'static str, targets: String, cx: &mut Context<Self>| {
                button(id, theme).child(label).on_click(cx.listener(move |this, _, _, cx| {
                    let Some(network) = this.network_for_new_rule() else { return };
                    if let Ok(route) = Route::new(&targets, network) {
                        this.change_proxy(cx, |proxy| proxy.routes.insert(0, route));
                    }
                }))
            };
        let ports: Vec<String> = DATABASE_PORTS.iter().map(|port| format!(":{port}")).collect();
        let routes = card(theme)
            .child(
                row(theme, true)
                    .flex_wrap()
                    .child(setting(
                        "Routes",
                        "The most specific domain, IP, CIDR, or port wins.",
                        theme,
                    ))
                    .when(!has_whatsapp, |row| {
                        row.child(preset("add-whatsapp", "+ WhatsApp", "whatsapp".into(), cx))
                    })
                    .when(!has_databases, |row| {
                        row.child(preset("add-databases", "+ Databases", ports.join(", "), cx))
                    })
                    .child(highlighted_button("add-route", theme).child("+ Add route").on_click(
                        cx.listener(|this, _, window, cx| {
                            this.start_edit(Field::NewRoute, window, cx);
                        }),
                    )),
            )
            .children(self.route_rows(theme, cx))
            .child(
                row(theme, false)
                    .child(setting(
                        "Everything else",
                        "Default Wi-Fi for traffic without a route.",
                        theme,
                    ))
                    .child(self.network_choice(
                        Choice::Default,
                        proxy.default_network.as_deref(),
                        theme,
                        cx,
                    )),
            );
        let pinned_ports = card(theme)
            .child(
                row(theme, true)
                    .child(setting(
                        "Dedicated network ports",
                        "Pin an extra HTTP/SOCKS5 port to one Wi-Fi — ideal for API clients or apps on other devices.",
                        theme,
                    ))
                    .child(button("add-pinned", theme).child("+ Pin network").on_click(
                        cx.listener(|this, _, _, cx| {
                            let Some(network) = this.network_for_new_rule() else {
                                this.problem = Some(
                                    "Connect to a Wi-Fi network first, so Windows saves it.".into(),
                                );
                                cx.notify();
                                return;
                            };
                            this.change_proxy(cx, |proxy| {
                                let _ = proxy.add_pinned_port(network);
                            });
                        }),
                    )),
            )
            .children(self.pinned_rows(theme, cx));
        let forwards = card(theme)
            .child(
                row(theme, true)
                    .child(setting(
                        "Port forwards",
                        "Direct TCP ports for database tools and apps that cannot use a proxy.",
                        theme,
                    ))
                    .child(button("add-forward", theme).child("+ Add port").on_click(cx.listener(
                        |this, _, window, cx| this.start_edit(Field::NewForward, window, cx),
                    ))),
            )
            .children(self.forward_rows(theme, cx));
        let devices = card(theme)
            .child(
                self.copy_row(
                    "copy-local",
                    "This PC (PAC script)",
                    "Paste as the setup script in Windows Proxy settings.",
                    format!("http://127.0.0.1:{port}/proxy.pac"),
                    theme,
                    cx,
                )
                .border_t_0(),
            )
            .child(self.copy_row(
                "copy-local-proxy",
                "This PC (HTTP / SOCKS5)",
                "Use directly inside apps, browsers, or CLI tools.",
                format!("127.0.0.1:{port}"),
                theme,
                cx,
            ))
            .child(
                div().flex().flex_wrap().gap_2().px_4().pb_3().child(
                    button("open-proxy", theme)
                        .child("Open Windows proxy settings")
                        .on_click(|_, _, _| system::open_proxy_settings()),
                ),
            )
            .child(
                row(theme, false)
                    .child(setting(
                        "Share with other devices",
                        "Allow phones and laptops (iOS, Android, macOS, Windows) on this PC's hotspot to use the proxy, pinned ports, and forwards.",
                        theme,
                    ))
                    .child(switch("share", "Share with other devices", is_shared, theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.change_proxy(cx, |proxy| proxy.set_shared(!is_shared));
                        }),
                    )),
            )
            .when(is_shared, |card| {
                card.child(
                    row(theme, false)
                        .child(
                            div()
                                .flex_none()
                                .w(px(150.))
                                .font_weight(FontWeight::MEDIUM)
                                .child("Allowed devices"),
                        )
                        .child(self.text_box(
                            Field::Clients,
                            proxy.clients_text(),
                            "Nobody. Add an IP or a range",
                            "IP addresses or ranges of allowed devices",
                            theme,
                            cx,
                        )),
                )
                .children(self.edit_error(&[Field::Clients], theme))
                .child(self.copy_row(
                    "copy-setup-page",
                    "Device setup page",
                    "Open this in Safari or Chrome on a connected phone or laptop for 1-tap copy and OS steps.",
                    format!("http://{HOTSPOT_ADDRESS}:{port}"),
                    theme,
                    cx,
                ))
                .child(self.copy_row(
                    "copy-hotspot",
                    "Hotspot PAC URL",
                    "Paste as the automatic proxy URL of the hotspot Wi-Fi.",
                    format!("http://{HOTSPOT_ADDRESS}:{port}/proxy.pac"),
                    theme,
                    cx,
                ))
                .child(self.copy_row(
                    "copy-hotspot-proxy",
                    "Hotspot HTTP / SOCKS5",
                    "For manual proxy, API clients, or SOCKS5-UDP call tunnels.",
                    format!("{HOTSPOT_ADDRESS}:{port}"),
                    theme,
                    cx,
                ))
                .child(
                    div().flex().flex_wrap().gap_2().px_4().pb_3().child(
                        button("open-hotspot", theme)
                            .child("Open Mobile hotspot settings")
                            .on_click(|_, _, _| system::open_hotspot_settings()),
                    ),
                )
            });
        section
            .child(card(theme).child(switch_row).children(warning))
            .child(routes)
            .child(pinned_ports)
            .child(forwards)
            .child(devices)
    }
}
