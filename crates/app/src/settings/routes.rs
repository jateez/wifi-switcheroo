//! The part of the settings window for the routing proxy.

use gpui::{AnyElement, ClipboardItem, img};
use switcheroo_core::audit::{
    clear_devices, clear_logs, format_bytes, log_signature, read_recent_devices,
    read_recent_entries, total_log_bytes,
};
use switcheroo_core::proxy::{DATABASE_PORTS, HOTSPOT_ADDRESS};
use switcheroo_core::{Forward, PinnedPort, ProxyConfig, ProxyProfile, Route};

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
    BlockedHosts,
    NewProfile,
    ClientProxy(usize),
}

/// Quick filter for the live audit activity viewer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AuditFilter {
    All,
    RemoteOnly,
    IssuesOnly,
}

/// Something that has a Wi-Fi network to choose.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Adapter(usize),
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

const WINDOWS_CHOOSES: &str =
    if cfg!(target_os = "macos") { "macOS decides" } else { "Windows decides" };

impl Settings {
    fn start_edit(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.menu = None;
        let proxy = &self.config.proxy;
        let draft = match field {
            Field::NewRoute | Field::NewForward | Field::NewProfile => String::new(),
            Field::Route(i) => proxy.routes.get(i).map(Route::targets).unwrap_or_default(),
            Field::PinnedPort(i) => {
                proxy.ports.get(i).map(|p| p.listen.port().to_string()).unwrap_or_default()
            }
            Field::ForwardTo(i) => proxy.forwards.get(i).map(|f| f.to.clone()).unwrap_or_default(),
            Field::ForwardPort(i) => {
                proxy.forwards.get(i).map(|f| f.listen.port().to_string()).unwrap_or_default()
            }
            Field::Clients => proxy.clients_text(),
            Field::BlockedHosts => proxy.blocked_text(),
            Field::ClientProxy(i) => {
                self.config.client.hotspots.get(i).map(|h| h.proxy.clone()).unwrap_or_default()
            }
        };
        self.edit = Some(Edit { field, draft, error: None });
        window.focus(&self.edit_focus, cx);
        cx.notify();
    }

    /// Saves the open text box. If its text is not valid it stays open and says why.
    pub(super) fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.take() else { return };
        let is_new = matches!(edit.field, Field::NewRoute | Field::NewForward | Field::NewProfile);
        if is_new && edit.draft.trim().is_empty() {
            return cx.notify();
        }
        if edit.field == Field::NewProfile {
            let name = edit.draft.trim().to_owned();
            let snapshot = self.config.proxy.clone();
            if let Some(existing) =
                self.config.proxy_profiles.iter_mut().find(|p| p.name.eq_ignore_ascii_case(&name))
            {
                existing.proxy = snapshot;
            } else {
                self.config
                    .proxy_profiles
                    .push(ProxyProfile { name: name.clone(), proxy: snapshot });
            }
            self.toml_notice = Some((true, format!("Saved location profile \"{name}\".").into()));
            self.save(cx);
            return;
        }
        if let Field::ClientProxy(i) = edit.field {
            match self.config.client.set_hotspot_proxy(i, &edit.draft) {
                Ok(()) => self.save(cx),
                Err(error) => {
                    self.edit = Some(Edit { error: Some(error.into()), ..edit });
                    cx.notify();
                }
            }
            return;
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
            (Field::BlockedHosts, _) => proxy.set_blocked(&edit.draft),
            (Field::NewProfile | Field::ClientProxy(_), _) => Ok(()),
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
        self.toml_notice = None;
        change(&mut self.config.proxy);
        self.save(cx);
    }

    fn handle_test_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.platform || (modifiers.alt && !modifiers.control) {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                if !self.test_input.is_empty() {
                    self.test_input.clear();
                } else {
                    window.focus(&self.focus, cx);
                }
            }
            "backspace" if modifiers.control => self.test_input.clear(),
            "backspace" => {
                self.test_input.pop();
            }
            "c" if modifiers.control => {
                if !self.test_input.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.test_input.clone()));
                }
            }
            "v" if modifiers.control => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let cleaned: String = text
                        .trim()
                        .chars()
                        .filter(|c| !c.is_control() && !c.is_whitespace())
                        .collect();
                    self.test_input.push_str(&cleaned);
                }
            }
            _ => match &event.keystroke.key_char {
                Some(text)
                    if !text.is_empty()
                        && !text.chars().any(|c| c.is_control() || c.is_whitespace()) =>
                {
                    self.test_input.push_str(text);
                }
                _ => return,
            },
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn paste_toml_config(&mut self, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.edit = None;
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.toml_notice =
                Some((false, "Clipboard has no text. Copy a [proxy] TOML snippet first.".into()));
            cx.notify();
            return;
        };
        match ProxyConfig::from_toml_snippet(&text) {
            Ok(imported) => {
                let summary = format!(
                    "Applied TOML: {} route{}, {} pinned port{}, {} forward{}.",
                    imported.routes.len(),
                    if imported.routes.len() == 1 { "" } else { "s" },
                    imported.ports.len(),
                    if imported.ports.len() == 1 { "" } else { "s" },
                    imported.forwards.len(),
                    if imported.forwards.len() == 1 { "" } else { "s" },
                );
                self.config.proxy = imported;
                self.toml_notice = Some((true, summary.into()));
                self.save(cx);
            }
            Err(error) => {
                self.toml_notice = Some((false, error.into()));
                cx.notify();
            }
        }
    }

    fn copy_toml_config(&mut self, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        match self.config.proxy.to_toml_snippet() {
            Ok(snippet) => {
                cx.write_to_clipboard(ClipboardItem::new_string(snippet));
                self.copied = Some("copy-toml".to_owned());
                self.toml_notice = Some((true, "Copied [proxy] TOML config to clipboard.".into()));
            }
            Err(error) => {
                self.toml_notice = Some((false, format!("Could not export TOML: {error}").into()));
            }
        }
        cx.notify();
    }

    fn reset_proxy_config(&mut self, cx: &mut Context<Self>) {
        self.edit = None;
        self.menu = None;
        self.test_input.clear();
        self.config.proxy = ProxyConfig::default();
        self.toml_notice = Some((true, "Cleared and disabled proxy configuration.".into()));
        self.save(cx);
    }

    fn choose_network(&mut self, choice: Choice, name: Option<String>, cx: &mut Context<Self>) {
        if let Choice::Adapter(i) = choice {
            if let Some(name) = name {
                self.connect_adapter(i, name, cx);
            }
            return;
        }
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
            (Choice::Adapter(_), _) | (Choice::Route(_) | Choice::Pinned(_), None) => {}
            (Choice::Forward(i), name) => {
                if let Some(forward) = proxy.forwards.get_mut(i) {
                    forward.network = name;
                }
            }
            (Choice::Default, name) => proxy.default_network = name,
        });
    }

    pub(super) fn text_box(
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
            Field::BlockedHosts => "blocked-hosts".into(),
            Field::NewProfile => "new-profile".into(),
            Field::ClientProxy(i) => ("client-proxy", i).into(),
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
    pub(super) fn edit_error(&self, fields: &[Field], theme: Theme) -> Option<Div> {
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
            Choice::Adapter(i) => ("adapter-network", i),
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
            let choices =
                (!matches!(choice, Choice::Adapter(_) | Choice::Route(_) | Choice::Pinned(_)))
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
        match choice {
            Choice::Adapter(_) => "Connect to Wi-Fi...",
            Choice::Forward(_) => "Follow the routes",
            Choice::Route(_) | Choice::Pinned(_) | Choice::Default => WINDOWS_CHOOSES,
        }
    }

    fn adapters_card(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let total = self.adapter_list.len();
        let connected = self.adapter_list.iter().filter(|a| a.network.is_some()).count();
        let count_label = format!(
            "{total} adapter{} \u{00B7} {connected} live",
            if total == 1 { "" } else { "s" }
        );
        let rows: Vec<_> = self
            .adapter_list
            .iter()
            .enumerate()
            .map(|(i, adapter)| {
                let detail = match (&adapter.address, adapter.description.is_empty()) {
                    (Some(ip), false) => format!("{} \u{00B7} {ip}", adapter.description),
                    (Some(ip), true) => ip.clone(),
                    (None, false) => adapter.description.clone(),
                    (None, true) => "Disconnected".to_owned(),
                };
                row(theme, false)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().size(px(7.)).flex_none().rounded_full().bg(
                                        if adapter.network.is_some() {
                                            theme.success
                                        } else {
                                            theme.divider
                                        },
                                    ))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(adapter.label.clone()),
                                    ),
                            )
                            .child(
                                div().truncate().text_xs().text_color(theme.muted).child(detail),
                            ),
                    )
                    .child(self.network_choice(
                        Choice::Adapter(i),
                        adapter.network.as_deref(),
                        theme,
                        cx,
                    ))
            })
            .collect();
        card(theme)
            .child(
                row(theme, true)
                    .child(setting(
                        "Wi-Fi adapters",
                        "Plug in as many USB Wi-Fi adapters as you need and assign each one a different saved network.",
                        theme,
                    ))
                    .child(badge(count_label, theme.subtle, theme.border, theme.text)),
            )
            .children(rows)
            .when(total == 0, |card| {
                card.child(
                    div()
                        .px_4()
                        .pb_3()
                        .text_xs()
                        .text_color(theme.muted)
                        .child("No Wi-Fi adapters detected yet. Plug in a Wi-Fi adapter and click Refresh."),
                )
            })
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

    pub(super) fn copy_row(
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
        row(theme, false).flex_wrap().child(setting(title, detail, theme)).child(
            button(id, theme)
                .flex_none()
                .max_w_full()
                .aria_label(format!("Copy {text}"))
                .when(was_copied, |b| b.border_color(theme.success))
                .child(div().min_w_0().truncate().child(text))
                .child(
                    div()
                        .flex_none()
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

    fn route_tester(&self, theme: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let focused = self.test_focus.is_focused(window);
        let empty = self.test_input.is_empty();
        let matched = self.config.proxy.explain(&self.test_input);
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(theme.divider)
            .px_4()
            .py_3()
            .bg(theme.subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted)
                            .child("TEST A DESTINATION"),
                    )
                    .when(!empty, |row| {
                        row.child(
                            div()
                                .id("clear-test")
                                .text_xs()
                                .text_color(theme.muted)
                                .cursor_pointer()
                                .hover(move |s| s.text_color(theme.text))
                                .child("Clear")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.test_input.clear();
                                    window.focus(&this.test_focus, cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("route-tester")
                            .role(Role::TextInput)
                            .aria_label("Test a destination URL, domain, IP or host:port")
                            .tab_index(0)
                            .track_focus(&self.test_focus)
                            .on_key_down(cx.listener(Self::handle_test_key))
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.test_focus, cx);
                                cx.notify();
                            }))
                            .flex_1()
                            .min_w(px(220.))
                            .h(px(32.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(if focused { theme.accent } else { theme.border })
                            .bg(theme.card)
                            .text_xs()
                            .cursor_text()
                            .text_color(if empty { theme.muted } else { theme.text })
                            .child(div().truncate().child(if empty {
                                if focused {
                                    "|Try https://api.dev.example.com or 10.20.1.7:5432".to_owned()
                                } else {
                                    "Try https://api.dev.example.com or 10.20.1.7:5432".to_owned()
                                }
                            } else if focused {
                                format!("{}|", self.test_input)
                            } else {
                                self.test_input.clone()
                            })),
                    )
                    .children(matched.map(|result| {
                        let (label, bg, border, fg) = match &result.network {
                            Some(net) if self.is_live_network(net) => (
                                format!("\u{2192} {net}"),
                                theme.success_bg,
                                theme.success,
                                theme.success,
                            ),
                            Some(net)
                                if !self.networks.is_empty() && !self.networks.contains(net) =>
                            {
                                (
                                    format!("\u{2192} {net} (missing)"),
                                    theme.warning_bg,
                                    theme.warning,
                                    theme.warning,
                                )
                            }
                            Some(net) => {
                                (format!("\u{2192} {net}"), theme.card, theme.border, theme.text)
                            }
                            None => (
                                "\u{2192} Windows decides".to_owned(),
                                theme.card,
                                theme.divider,
                                theme.muted,
                            ),
                        };
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(badge(label, bg, border, fg))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted)
                                    .whitespace_nowrap()
                                    .child(result.reason),
                            )
                    })),
            )
    }

    fn profiles_card(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let profiles = &self.config.proxy_profiles;
        let adding = self.is_editing(Field::NewProfile);
        let chips: Vec<_> = profiles
            .iter()
            .enumerate()
            .map(|(i, profile)| {
                let name = profile.name.clone();
                let is_active = profile.proxy.routes == self.config.proxy.routes
                    && profile.proxy.default_network == self.config.proxy.default_network
                    && profile.proxy.ports == self.config.proxy.ports;
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(28.))
                    .pl(px(10.))
                    .pr(px(4.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if is_active { theme.accent } else { theme.border })
                    .bg(if is_active { theme.accent } else { theme.card })
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if is_active { theme.on_accent } else { theme.text })
                    .child(
                        div()
                            .id(("load-profile", i))
                            .cursor_pointer()
                            .child(name.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.commit_edit(cx);
                                if let Some(saved) = this.config.proxy_profiles.get(i).cloned() {
                                    let was_enabled = this.config.proxy.enabled;
                                    this.config.proxy = saved.proxy;
                                    this.config.proxy.enabled = was_enabled;
                                    this.toml_notice = Some((
                                        true,
                                        format!("Switched to profile \"{}\".", saved.name).into(),
                                    ));
                                    this.save(cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .id(("del-profile", i))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(theme.error_bg).text_color(theme.error))
                            .child("\u{00D7}")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.config.proxy_profiles.len() {
                                    this.config.proxy_profiles.remove(i);
                                    this.save(cx);
                                }
                            })),
                    )
            })
            .collect();

        // Find any configured network not currently live so the user can remap it in 1 click.
        let mut stale_networks: Vec<String> = self
            .config
            .proxy
            .routes
            .iter()
            .map(|r| r.network.clone())
            .chain(self.config.proxy.ports.iter().map(|p| p.network.clone()))
            .chain(self.config.proxy.forwards.iter().filter_map(|f| f.network.clone()))
            .chain(self.config.proxy.default_network.clone())
            .filter(|name| !self.is_live_network(name))
            .collect();
        stale_networks.sort();
        stale_networks.dedup();
        let remap_strip = if !stale_networks.is_empty() && !self.live.is_empty() {
            let live_targets = self.live.clone();
            let mut rows = Vec::new();
            for (si, missing) in stale_networks.into_iter().enumerate() {
                let mut buttons = Vec::new();
                for (li, live) in live_targets.iter().enumerate() {
                    let from = missing.clone();
                    let to = live.clone();
                    buttons.push(
                        button(("remap", si * 100 + li), theme)
                            .h(px(26.))
                            .px_2()
                            .text_xs()
                            .child(format!("\u{2192} {live}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let from = from.clone();
                                let to = to.clone();
                                let mut count = 0;
                                this.change_proxy(cx, |proxy| {
                                    count = proxy.remap_network(&from, &to);
                                });
                                this.toml_notice = Some((
                                    true,
                                    format!(
                                        "Remapped \"{from}\" \u{2192} \"{to}\" ({count} updated)."
                                    )
                                    .into(),
                                ));
                                cx.notify();
                            })),
                    );
                }
                rows.push(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(badge(missing, theme.warning_bg, theme.warning, theme.warning))
                        .children(buttons),
                );
            }
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.divider)
                    .px_4()
                    .py_3()
                    .bg(theme.subtle)
                    .child(caption_text(
                        "Moved to another area? Remap disconnected SSIDs across all routes, ports, and forwards in 1 click:",
                        theme,
                    ))
                    .children(rows),
            )
        } else {
            None
        };

        card(theme)
            .child(
                row(theme, true)
                    .flex_wrap()
                    .child(setting(
                        "Location profiles",
                        "Save reusable setups for different offices, branches, or travel areas.",
                        theme,
                    ))
                    .child(button("save-profile", theme).child("+ Save profile").on_click(
                        cx.listener(|this, _, window, cx| {
                            this.start_edit(Field::NewProfile, window, cx);
                        }),
                    )),
            )
            .when(adding, |card| {
                card.child(self.new_row(
                    Field::NewProfile,
                    "Profile name (e.g. Office A, Home + 5G)",
                    "Location profile name",
                    theme,
                    cx,
                ))
            })
            .when(!chips.is_empty(), |card| {
                card.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .border_t_1()
                        .border_color(theme.divider)
                        .px_4()
                        .py_3()
                        .children(chips),
                )
            })
            .children(remap_strip)
    }

    fn apply_transparent_routing(&mut self, cx: &mut Context<Self>) {
        let plans = self.config.proxy.transparent_plan();
        let specs: Vec<system::TransparentRouteSpec<'_>> = plans
            .iter()
            .map(|p| system::TransparentRouteSpec {
                network: p.network.as_str(),
                prefixes: p.prefixes.as_slice(),
                namespaces: p.nrpt_namespaces.as_slice(),
                exact_hosts: p.exact_hosts.as_slice(),
            })
            .collect();
        self.toml_notice = match system::apply_transparent_routing(&specs) {
            Ok(()) => Some((
                true,
                "Requested UAC to apply volatile L3 routes & Split-DNS. Click Refresh after approving."
                    .into(),
            )),
            Err(err) => Some((false, err.to_string().into())),
        };
        cx.notify();
    }

    fn rollback_transparent_routing(&mut self, cx: &mut Context<Self>) {
        self.toml_notice = match system::rollback_transparent_routing() {
            Ok(()) => Some((
                true,
                "Requested UAC to remove transparent L3 routes & Split-DNS. Click Refresh after approving."
                    .into(),
            )),
            Err(err) => Some((false, err.to_string().into())),
        };
        cx.notify();
    }

    fn transparent_routing_row(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let plans = self.config.proxy.transparent_plan();
        let active = system::transparent_routing_active();
        let prefix_count: usize = plans.iter().map(|p| p.prefixes.len()).sum();
        let dns_count: usize = plans.iter().map(|p| p.nrpt_namespaces.len()).sum();
        let has_targets = !plans.is_empty();
        let summary = if has_targets {
            format!(
                "From your routes: {prefix_count} CIDR/IP route{} + {dns_count} Split-DNS domain{} across {} secondary network{}.",
                if prefix_count == 1 { "" } else { "s" },
                if dns_count == 1 { "" } else { "s" },
                plans.len(),
                if plans.len() == 1 { "" } else { "s" },
            )
        } else {
            "Add routes for a secondary Wi-Fi network (different from Default network) to enable transparent L3 routing."
                .to_owned()
        };

        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(theme.divider)
            .px_4()
            .py_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(setting(
                        "Transparent hotspot routing (no-proxy L3 + Split-DNS)",
                        "Applies volatile Windows IPv4 routes, secondary-adapter forwarding, and NRPT Split-DNS from your routes so raw TCP apps (DB tools, WSL2, mobile apps) route automatically without proxy setup.",
                        theme,
                    ))
                    .child(if active {
                        badge("Active", theme.success_bg, theme.success, theme.success)
                    } else {
                        badge("Off", theme.subtle, theme.divider, theme.muted)
                    }),
            )
            .child(div().text_xs().text_color(theme.muted).child(summary))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(has_targets, |bar| {
                        let label = if active {
                            "Re-apply L3 routing (UAC)"
                        } else {
                            "Apply L3 routing (UAC)"
                        };
                        bar.child(
                            button("apply-transparent-routing", theme).child(label).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.apply_transparent_routing(cx);
                                }),
                            ),
                        )
                    })
                    .when(active, |bar| {
                        bar.child(
                            plain_button("rollback-transparent-routing", theme)
                                .border_color(theme.divider)
                                .bg(theme.card)
                                .text_color(theme.muted)
                                .hover(move |s| {
                                    s.border_color(theme.error)
                                        .bg(theme.error_bg)
                                        .text_color(theme.error)
                                })
                                .child("Rollback / Remove (UAC)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.rollback_transparent_routing(cx);
                                })),
                        )
                    }),
            )
    }

    fn toggle_audit_viewer(&mut self, cx: &mut Context<Self>) {
        self.audit_viewer_open = !self.audit_viewer_open;
        if self.audit_viewer_open {
            self.audit_viewer_paused = false;
            self.refresh_audit_viewer(cx);
            self.audit_poll_gen = self.audit_poll_gen.wrapping_add(1);
            let poll_gen = self.audit_poll_gen;
            self.schedule_audit_poll(poll_gen, cx);
        } else {
            self.audit_poll_gen = self.audit_poll_gen.wrapping_add(1);
            self.audit_entries.clear();
            self.audit_sig = (0, 0);
            cx.notify();
        }
    }

    fn toggle_audit_pause(&mut self, cx: &mut Context<Self>) {
        self.audit_viewer_paused = !self.audit_viewer_paused;
        self.audit_poll_gen = self.audit_poll_gen.wrapping_add(1);
        if self.audit_viewer_open && !self.audit_viewer_paused {
            self.refresh_audit_viewer(cx);
            let poll_gen = self.audit_poll_gen;
            self.schedule_audit_poll(poll_gen, cx);
        } else {
            cx.notify();
        }
    }

    fn refresh_audit_viewer(&mut self, cx: &mut Context<Self>) {
        let path = system::audit_log_file();
        self.audit_sig = log_signature(&path);
        self.audit_entries = read_recent_entries(&path, 50);
        cx.notify();
    }

    fn schedule_audit_poll(&mut self, poll_gen: u64, cx: &mut Context<Self>) {
        let log_path = system::audit_log_file();
        let prev = self.audit_sig;
        let job = cx.background_spawn(async move {
            std::thread::sleep(Duration::from_secs(2));
            let sig = log_signature(&log_path);
            if sig != prev { Some((sig, read_recent_entries(&log_path, 50))) } else { None }
        });
        cx.spawn(async move |this, cx| {
            let changed = job.await;
            let _ = this.update(cx, |this, cx| {
                if this.audit_poll_gen != poll_gen
                    || !this.audit_viewer_open
                    || this.audit_viewer_paused
                {
                    return;
                }
                if let Some((sig, entries)) = changed {
                    this.audit_sig = sig;
                    this.audit_entries = entries;
                    cx.notify();
                }
                this.schedule_audit_poll(poll_gen, cx);
            });
        })
        .detach();
    }

    fn live_audit_panel(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let filter = self.audit_filter;
        let paused = self.audit_viewer_paused;
        let filter_group = segmented_group(theme)
            .child(segment("audit-filter-all", "All", filter == AuditFilter::All, theme).on_click(
                cx.listener(|this, _, _, cx| {
                    this.audit_filter = AuditFilter::All;
                    cx.notify();
                }),
            ))
            .child(
                segment(
                    "audit-filter-remote",
                    "Remote only",
                    filter == AuditFilter::RemoteOnly,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.audit_filter = AuditFilter::RemoteOnly;
                    cx.notify();
                })),
            )
            .child(
                segment(
                    "audit-filter-issues",
                    "Blocked / Failed",
                    filter == AuditFilter::IssuesOnly,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.audit_filter = AuditFilter::IssuesOnly;
                    cx.notify();
                })),
            );

        let rows: Vec<Div> = self
            .audit_entries
            .iter()
            .filter(|e| match filter {
                AuditFilter::All => true,
                AuditFilter::RemoteOnly => !e.is_local(),
                AuditFilter::IssuesOnly => e.is_issue(),
            })
            .take(35)
            .map(|entry| {
                let (bg, border, fg) = match entry.action.as_str() {
                    "allow" => (theme.success_bg, theme.success, theme.success),
                    "block" => (theme.error_bg, theme.error, theme.error),
                    _ => (theme.warning_bg, theme.warning, theme.warning),
                };
                let target = if entry.port > 0 {
                    format!("{}:{}", entry.host, entry.port)
                } else {
                    entry.host.clone()
                };
                let detail =
                    entry.reason.as_deref().or(entry.network.as_deref()).unwrap_or("").to_owned();
                let who = entry
                    .hostname
                    .as_deref()
                    .map(|name| format!("{name} ({})", entry.ip))
                    .unwrap_or_else(|| entry.ip.clone());
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .py(px(3.))
                    .border_t_1()
                    .border_color(theme.divider)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme.muted)
                                    .child(entry.short_time().to_owned()),
                            )
                            .child(badge(entry.action.clone(), bg, border, fg))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(target),
                            )
                            .when(!detail.is_empty(), |row| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(if entry.is_issue() { fg } else { theme.muted })
                                        .truncate()
                                        .child(detail),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted)
                            .child(format!("{who}  \u{2022}  {}", entry.device)),
                    )
            })
            .collect();

        let empty = rows.is_empty();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(theme.divider)
            .px_4()
            .py_3()
            .bg(theme.subtle)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().size(px(7.)).flex_none().rounded_full().bg(if paused {
                                    theme.warning
                                } else {
                                    theme.success
                                }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(if paused {
                                        "LIVE ACTIVITY (PAUSED)"
                                    } else {
                                        "LIVE ACTIVITY (2s)"
                                    }),
                            ),
                    )
                    .child(filter_group)
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .child(
                                button("audit-viewer-pause", theme)
                                    .h(px(26.))
                                    .px_2()
                                    .text_xs()
                                    .child(if paused { "Resume" } else { "Pause" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_audit_pause(cx);
                                    })),
                            )
                            .child(
                                button("audit-viewer-refresh", theme)
                                    .h(px(26.))
                                    .px_2()
                                    .text_xs()
                                    .child("Refresh")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_audit_viewer(cx);
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .id("live-audit-scroll")
                    .flex()
                    .flex_col()
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .px_3()
                    .py_1()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(theme.divider)
                    .bg(theme.card)
                    .when(empty, |box_div| {
                        box_div.child(
                            div()
                                .py_2()
                                .text_xs()
                                .text_color(theme.muted)
                                .child("No matching connections yet. New entries appear here automatically every 2 seconds."),
                        )
                    })
                    .children(rows),
            )
    }

    fn audit_card(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let proxy = &self.config.proxy;
        let audit_on = proxy.audit_log;
        let cap_mb = proxy.audit_max_mb.clamp(1, 50);
        let log_path = system::audit_log_file();
        let used = total_log_bytes(&log_path);
        let log_exists = log_path.exists();
        let recent = read_recent_devices(&log_path, 6);

        let cap_presets = [(2u32, "2 MB"), (5, "5 MB"), (10, "10 MB"), (20, "20 MB")];
        let mut cap_group = segmented_group(theme);
        for (mb, label) in cap_presets {
            cap_group = cap_group.child(
                segment(("audit-cap", mb as usize), label, cap_mb == mb, theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.change_proxy(cx, |proxy| proxy.audit_max_mb = mb);
                    }),
                ),
            );
        }

        let open_log_path = log_path.clone();
        let clear_log_path = log_path.clone();
        let clear_devices_path = log_path.clone();
        let audit_folder = system::data_folder();
        let device_rows: Vec<Div> = recent
            .into_iter()
            .map(|dev| {
                let mut meta = dev.ip.clone();
                if let Some(mac) = &dev.mac {
                    meta.push_str("  \u{2022}  ");
                    meta.push_str(mac);
                }
                if let Some(name) = &dev.hostname {
                    meta.push_str("  \u{2022}  ");
                    meta.push_str(name);
                }
                let req_label =
                    format!("{} req{}", dev.requests, if dev.requests == 1 { "" } else { "s" });
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .py_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(badge(dev.id, theme.subtle, theme.divider, theme.text))
                            .child(div().text_xs().text_color(theme.muted).truncate().child(meta)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .child(badge(req_label, theme.subtle, theme.divider, theme.muted))
                            .when(dev.blocked > 0, |row| {
                                row.child(badge(
                                    format!("{} blocked", dev.blocked),
                                    theme.error_bg,
                                    theme.error,
                                    theme.error,
                                ))
                            }),
                    )
            })
            .collect();

        card(theme)
            .child(
                row(theme, true)
                    .child(setting(
                        "5. Security, audit log & device tracking",
                        "Log proxied destinations with connected device fingerprints (ID, IP, MAC, hostname, User-Agent) in a disk-capped JSONL log, and block restricted sites.",
                        theme,
                    ))
                    .child(
                        switch("audit-log", "Enable access audit log", audit_on, theme).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.change_proxy(cx, |proxy| proxy.audit_log = !audit_on);
                            }),
                        ),
                    ),
            )
            .child(
                row(theme, false)
                    .flex_wrap()
                    .child(
                        div()
                            .flex_none()
                            .w(px(150.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Block restricted sites"),
                    )
                    .child(self.text_box(
                        Field::BlockedHosts,
                        proxy.blocked_text(),
                        "e.g. *.restricted.example, 203.0.113.0/24",
                        "Blocked domains, wildcards, or IP ranges",
                        theme,
                        cx,
                    )),
            )
            .children(self.edit_error(&[Field::BlockedHosts], theme))
            .when(audit_on || used > 0, |card| {
                card.child(
                    row(theme, false)
                        .flex_wrap()
                        .child(setting(
                            "Max log disk space",
                            "Rotates with 1 backup (.1) so total log size never exceeds this cap.",
                            theme,
                        ))
                        .child(cap_group),
                )
                .child(
                    row(theme, false)
                        .flex_wrap()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(theme.muted)
                                .child(format!(
                                    "Audit log usage: {} / {} MB  \u{2022}  proxy-audit.jsonl",
                                    format_bytes(used),
                                    cap_mb
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    button("toggle-live-audit", theme)
                                        .when(self.audit_viewer_open, |b| {
                                            b.border_color(theme.success).text_color(theme.success)
                                        })
                                        .child(if self.audit_viewer_open {
                                            "Hide live log"
                                        } else {
                                            "Live log"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_audit_viewer(cx);
                                        })),
                                )
                                .when(log_exists, |bar| {
                                    let target = open_log_path.clone();
                                    bar.child(
                                        button("open-audit-log", theme)
                                            .child("Open log")
                                            .on_click(move |_, _, _| system::open_path(&target)),
                                    )
                                })
                                .child(
                                    button("open-audit-folder", theme)
                                        .child("Open folder")
                                        .on_click(move |_, _, _| system::open_path(&audit_folder)),
                                )
                                .when(used > 0, |bar| {
                                    let target = clear_log_path.clone();
                                    bar.child(
                                        plain_button("clear-audit-log", theme)
                                            .border_color(theme.divider)
                                            .bg(theme.card)
                                            .text_color(theme.muted)
                                            .hover(move |s| {
                                                s.border_color(theme.error)
                                                    .bg(theme.error_bg)
                                                    .text_color(theme.error)
                                            })
                                            .child("Clear log")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.toml_notice = match clear_logs(&target) {
                                                    Ok(()) => {
                                                        this.audit_entries.clear();
                                                        this.audit_sig = (0, 0);
                                                        Some((
                                                            true,
                                                            "Cleared audit log history (kept tracked devices)."
                                                                .into(),
                                                        ))
                                                    }
                                                    Err(err) => Some((
                                                        false,
                                                        format!("Could not clear log: {err}")
                                                            .into(),
                                                    )),
                                                };
                                                cx.notify();
                                            })),
                                    )
                                }),
                        ),
                )
            })
            .when(self.audit_viewer_open, |card| card.child(self.live_audit_panel(theme, cx)))
            .when(!device_rows.is_empty(), |card| {
                let target = clear_devices_path.clone();
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .border_t_1()
                        .border_color(theme.divider)
                        .px_4()
                        .py_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.muted)
                                        .child("RECENT CONNECTED DEVICES (FINGERPRINTS)"),
                                )
                                .child(
                                    plain_button("clear-audit-devices", theme)
                                        .h(px(24.))
                                        .px_2()
                                        .text_xs()
                                        .border_color(theme.divider)
                                        .bg(theme.card)
                                        .text_color(theme.muted)
                                        .hover(move |s| {
                                            s.border_color(theme.error)
                                                .bg(theme.error_bg)
                                                .text_color(theme.error)
                                        })
                                        .child("Clear devices")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toml_notice = match clear_devices(&target) {
                                                Ok(()) => Some((
                                                    true,
                                                    "Cleared tracked connected devices.".into(),
                                                )),
                                                Err(err) => Some((
                                                    false,
                                                    format!("Could not clear devices: {err}")
                                                        .into(),
                                                )),
                                            };
                                            cx.notify();
                                        })),
                                ),
                        )
                        .children(device_rows),
                )
            })
    }

    pub(super) fn routing(&self, theme: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let proxy = &self.config.proxy;
        let port = proxy.listen.port();
        let is_shared = proxy.is_shared();
        let has_whatsapp =
            proxy.routes.iter().any(|r| r.hosts.iter().any(|h| h.eq_ignore_ascii_case("whatsapp")));
        let has_databases = proxy.routes.iter().any(|r| !r.ports.is_empty());
        let has_proxy_config = *proxy != ProxyConfig::default();
        let copy_toml_done = self.copied.as_deref() == Some("copy-toml");

        let section = div().flex_none().flex().flex_col().gap_3().child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .justify_between()
                .gap_3()
                .child(heading(
                    "Multiple Wi-Fi networks at once",
                    "Keep any number of Wi-Fi adapters connected simultaneously and route each site, app, or port cleanly.",
                    theme,
                ))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .when(has_proxy_config, |bar| {
                            bar.child(
                                plain_button("reset-proxy", theme)
                                    .border_color(theme.divider)
                                    .bg(theme.card)
                                    .text_color(theme.muted)
                                    .hover(move |style| {
                                        style
                                            .border_color(theme.error)
                                            .bg(theme.error_bg)
                                            .text_color(theme.error)
                                    })
                                    .child("Clear & disable")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reset_proxy_config(cx);
                                    })),
                            )
                        })
                        .child(
                            button("copy-toml", theme)
                                .when(copy_toml_done, |b| {
                                    b.border_color(theme.success).text_color(theme.success)
                                })
                                .child(if copy_toml_done {
                                    "Copied TOML \u{2713}"
                                } else {
                                    "Copy TOML"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.copy_toml_config(cx);
                                })),
                        )
                        .child(
                            highlighted_button("paste-toml", theme).child("Paste TOML").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.paste_toml_config(cx);
                                }),
                            ),
                        ),
                ),
        );

        let toml_banner = self.toml_notice.as_ref().map(|(ok, message)| {
            let (bg, border, fg) = if *ok {
                (theme.success_bg, theme.success, theme.success)
            } else {
                (theme.error_bg, theme.error, theme.error)
            };
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_4()
                .py_2()
                .rounded(px(6.))
                .border_1()
                .border_color(border)
                .bg(bg)
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(message.clone()),
                )
                .child(
                    div()
                        .id("dismiss-toml")
                        .text_xs()
                        .text_color(fg)
                        .cursor_pointer()
                        .child("\u{00D7}")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toml_notice = None;
                            cx.notify();
                        })),
                )
        });

        let health_line = proxy.enabled.then(|| {
            let (text, color) = match self.proxy_health {
                ProxyHealth::Running => (
                    format!(
                        "Proxy is live on {}{}",
                        proxy.listen,
                        if is_shared { " (accepting hotspot devices)" } else { " (this PC only)" }
                    ),
                    theme.success,
                ),
                ProxyHealth::Checking => ("Checking proxy status...".to_owned(), theme.muted),
                ProxyHealth::PortInUse => (
                    format!(
                        "Port {port} is already used by another program. Change the port or close the other app."
                    ),
                    theme.error,
                ),
                ProxyHealth::Stopped => (
                    "Proxy is enabled in settings, but not listening yet. Start Wi-Fi Switcheroo in the system tray."
                        .to_owned(),
                    theme.warning,
                ),
                ProxyHealth::Off => (String::new(), theme.muted),
            };
            div()
                .px_4()
                .pb_3()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(text)
        });

        let switch_row = row(theme, true)
            .child(setting(
                "Routing proxy",
                "Runs an HTTP + SOCKS5 (TCP/UDP) proxy that binds each connection to its Wi-Fi adapter.",
                theme,
            ))
            .child(switch("proxy", "Routing proxy", proxy.enabled, theme).on_click(cx.listener(
                |this, _, _, cx| {
                    let default_net =
                        this.live.first().cloned().or_else(|| this.networks.first().cloned());
                    this.change_proxy(cx, |proxy| {
                        proxy.enabled = !proxy.enabled;
                        if proxy.enabled && proxy.default_network.is_none() {
                            proxy.default_network = default_net;
                        }
                    });
                },
            )));
        if !proxy.enabled {
            return section.children(toml_banner).child(card(theme).child(switch_row));
        }
        let warning = (self.adapters < 2).then(|| {
            div().px_4().pb_3().text_xs().text_color(theme.warning).child(
                "Only one Wi-Fi adapter found. Plug in additional USB Wi-Fi adapters to use multiple networks at once.",
            )
        });
        let quickstart = (proxy.routes.is_empty()
            && proxy.ports.is_empty()
            && proxy.forwards.is_empty())
        .then(|| {
            card(theme).child(
                div()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .bg(theme.subtle)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("QUICK START EXAMPLE"),
                    )
                    .child(caption_text(
                        "1. Connect each Wi-Fi adapter below to a different network (e.g. Office + Dev + Guest — no limit).",
                        theme,
                    ))
                    .child(caption_text(
                        "2. Add routes below — e.g. whatsapp -> Office, *.dev.example.com -> Dev — or click Paste TOML above.",
                        theme,
                    ))
                    .child(caption_text(
                        "3. Connect this PC with the PAC script, or turn on Share with other devices and scan the QR code on your phone.",
                        theme,
                    )),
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
                        "1. Route by site, IP, or port",
                        "Most specific rule wins. Example: *.dev.example.com, 10.20.0.0/16, :5432",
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
                        "Default Wi-Fi for sites without a matching route.",
                        theme,
                    ))
                    .child(self.network_choice(
                        Choice::Default,
                        proxy.default_network.as_deref(),
                        theme,
                        cx,
                    )),
            )
            .child(self.route_tester(theme, window, cx));

        let pinned_ports = card(theme)
            .child(
                row(theme, true)
                    .child(setting(
                        "2. Pin a port to one Wi-Fi (optional)",
                        "All traffic sent to a pinned port uses that Wi-Fi — ideal for API clients (Bruno, Postman, curl) on another laptop.",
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
                        "3. Direct port forwards (optional)",
                        "For database tools without proxy support. Example: forward db.dev.example.com:5432, then connect to :15432.",
                        theme,
                    ))
                    .child(button("add-forward", theme).child("+ Add port").on_click(cx.listener(
                        |this, _, window, cx| this.start_edit(Field::NewForward, window, cx),
                    ))),
            )
            .children(self.forward_rows(theme, cx));

        let readiness_panel = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(theme.divider)
            .px_4()
            .py_3()
            .bg(theme.subtle)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child("HOTSPOT READINESS"),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(if cfg!(target_os = "macos") {
                                        "macOS Internet Sharing (bridge100)"
                                    } else {
                                        "Windows Mobile hotspot (192.168.137.1)"
                                    }),
                            )
                            .child(if self.hotspot_active {
                                badge("Active", theme.success_bg, theme.success, theme.success)
                            } else {
                                badge("Off", theme.warning_bg, theme.warning, theme.warning)
                            }),
                    )
                    .when(!self.hotspot_active, |row| {
                        row.child(
                            button("open-hotspot-ready", theme)
                                .child(if cfg!(target_os = "macos") {
                                    "Open Internet Sharing"
                                } else {
                                    "Turn on Mobile hotspot"
                                })
                                .on_click(|_, _, _| system::open_hotspot_settings()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(if cfg!(target_os = "macos") {
                                        "macOS Application Firewall"
                                    } else {
                                        "Windows Firewall (Private & Public)"
                                    }),
                            )
                            .child(match self.firewall_state {
                                system::FirewallState::Allowed => {
                                    badge("Allowed", theme.success_bg, theme.success, theme.success)
                                }
                                system::FirewallState::Missing => badge(
                                    "Blocked on Public/Private",
                                    theme.warning_bg,
                                    theme.warning,
                                    theme.warning,
                                ),
                                system::FirewallState::Unknown => badge(
                                    "Checking...",
                                    theme.card,
                                    theme.divider,
                                    theme.muted,
                                ),
                            }),
                    )
                    .when(self.firewall_state == system::FirewallState::Allowed, |row| {
                        row.child(
                            plain_button("remove-firewall", theme)
                                .border_color(theme.divider)
                                .bg(theme.card)
                                .text_color(theme.muted)
                                .hover(move |style| {
                                    style
                                        .border_color(theme.error)
                                        .bg(theme.error_bg)
                                        .text_color(theme.error)
                                })
                                .child("Remove rule")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.remove_firewall(cx);
                                })),
                        )
                    })
                    .when(self.firewall_state == system::FirewallState::Missing, |row| {
                        row.child(
                            highlighted_button("allow-firewall", theme)
                                .child(if cfg!(target_os = "macos") {
                                    "Allow in macOS Firewall"
                                } else {
                                    "Allow in Windows Firewall"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.allow_firewall(cx);
                                })),
                        )
                    }),
            )
            .when(self.firewall_state == system::FirewallState::Missing, |panel| {
                panel.child(caption_text(
                    if cfg!(target_os = "macos") {
                        "Allow Wi-Fi Switcheroo in macOS Firewall so phones and laptops on your hotspot can reach the proxy and setup page."
                    } else {
                        "Windows marks Mobile hotspot as a Public network. Allow Wi-Fi Switcheroo so phones and laptops can reach the proxy and setup page."
                    },
                    theme,
                ))
            });

        let qr_panel = self.qr_cache.as_ref().map(|(url, qr_img)| {
            let copy_url = url.clone();
            let copied_qr = self.copied.as_deref() == Some("copy-qr-url");
            row(theme, false)
                .items_center()
                .bg(theme.subtle)
                .child(
                    div()
                        .flex_none()
                        .p(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(gpui::rgb(0xffffff))
                        .child(img(qr_img.clone()).size(px(116.))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Scan on iPhone or Android"),
                        )
                        .child(caption_text(
                            "1. Join this PC's Mobile hotspot.\n2. Point your camera here to open the offline 1-tap setup page (iOS, Android, macOS, Windows).",
                            theme,
                        ))
                        .child(
                            div().flex().child(
                                button("copy-qr-url", theme)
                                    .when(copied_qr, |b| {
                                        b.border_color(theme.success).text_color(theme.success)
                                    })
                                    .child(copy_url.clone())
                                    .child(
                                        div()
                                            .ml_2()
                                            .text_color(if copied_qr {
                                                theme.success
                                            } else {
                                                theme.muted
                                            })
                                            .child(if copied_qr {
                                                "Copied \u{2713}"
                                            } else {
                                                "Copy"
                                            }),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_url.clone(),
                                        ));
                                        this.copied = Some("copy-qr-url".to_owned());
                                        cx.notify();
                                    })),
                            ),
                        ),
                )
        });

        let devices = card(theme)
            .child(
                row(theme, true).child(setting(
                    "4. Connect this PC & other devices",
                    "Use the PAC script for automatic site routing, or HTTP/SOCKS5 for manual apps and UDP calls.",
                    theme,
                )),
            )
            .child(self.copy_row(
                "copy-local",
                "This device (PAC script)",
                if cfg!(target_os = "macos") {
                    "Paste as the Automatic Proxy Configuration URL in macOS Network settings."
                } else {
                    "Paste as the setup script in Windows Proxy settings."
                },
                format!("http://127.0.0.1:{port}/proxy.pac"),
                theme,
                cx,
            ))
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
                        .child(if cfg!(target_os = "macos") {
                            "Open macOS proxy settings"
                        } else {
                            "Open Windows proxy settings"
                        })
                        .on_click(|_, _, _| system::open_proxy_settings()),
                ),
            )
            .child(
                row(theme, false)
                    .child(setting(
                        "Share with other devices",
                        "Allow iOS, Android, macOS, and Windows devices on this PC's hotspot to use the proxy, pinned ports, and forwards.",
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
                .child(readiness_panel)
                .children(qr_panel)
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
                            .child(if cfg!(target_os = "macos") {
                                "Open Internet Sharing settings"
                            } else {
                                "Open Mobile hotspot settings"
                            })
                            .on_click(|_, _, _| system::open_hotspot_settings()),
                    ),
                )
                .when(cfg!(windows), |card| card.child(self.transparent_routing_row(theme, cx)))
            });

        section
            .children(toml_banner)
            .child(card(theme).child(switch_row).children(health_line).children(warning))
            .child(self.profiles_card(theme, cx))
            .child(self.adapters_card(theme, cx))
            .children(quickstart)
            .child(routes)
            .child(pinned_ports)
            .child(forwards)
            .child(devices)
            .child(self.audit_card(theme, cx))
    }
}
