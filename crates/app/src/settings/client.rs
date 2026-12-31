//! The Hotspot Client (consumer) tab: automatically enables Windows proxy only while
//! connected to a paired hotspot Wi-Fi SSID, and restores direct access everywhere else.

use gpui::ClipboardItem;
use switcheroo_core::proxy::DEFAULT_HOTSPOT_PROXY;
use switcheroo_core::{ClientConfig, HotspotRule};

use super::routes::Field;
use super::*;

impl Settings {
    pub(super) fn paste_client_toml(&mut self, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.edit = None;
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.client_notice =
                Some((false, "Clipboard has no text. Copy a [client] TOML snippet first.".into()));
            cx.notify();
            return;
        };
        match ClientConfig::from_toml_snippet(&text) {
            Ok(imported) => {
                let count = imported.hotspots.len();
                let summary = format!(
                    "Applied client TOML: {count} hotspot{}.",
                    if count == 1 { "" } else { "s" }
                );
                self.config.client = imported;
                self.client_notice = Some((true, summary.into()));
                self.save(cx);
            }
            Err(error) => {
                self.client_notice = Some((false, error.into()));
                cx.notify();
            }
        }
    }

    pub(super) fn copy_client_toml(&mut self, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        match self.config.client.to_toml_snippet() {
            Ok(snippet) => {
                cx.write_to_clipboard(ClipboardItem::new_string(snippet));
                self.copied = Some("copy-client-toml".to_owned());
                self.client_notice =
                    Some((true, "Copied [client] TOML config to clipboard.".into()));
            }
            Err(error) => {
                self.client_notice =
                    Some((false, format!("Could not export TOML: {error}").into()));
            }
        }
        cx.notify();
    }

    pub(super) fn reset_client_config(&mut self, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.edit = None;
        self.menu = None;
        let had_cli = self.config.client.cli_env;
        self.config.client = ClientConfig::default();
        let _ = system::clear_hotspot_proxy(had_cli);
        self.client_notice =
            Some((true, "Cleared hotspot client settings and restored direct proxy.".into()));
        self.save(cx);
    }

    fn add_hotspot_ssid(&mut self, ssid: String, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.menu = None;
        match self.config.client.add_hotspot(ssid, DEFAULT_HOTSPOT_PROXY) {
            Ok(()) => {
                self.client_notice = None;
                self.save(cx);
            }
            Err(error) => {
                self.client_notice = Some((false, error.into()));
                cx.notify();
            }
        }
    }

    fn hotspot_picker_menu(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut choices: Vec<String> = self
            .networks
            .iter()
            .filter(|net| {
                !self.config.client.hotspots.iter().any(|h| h.ssid.eq_ignore_ascii_case(net))
            })
            .cloned()
            .collect();
        choices.sort_by_key(|name| !self.is_live_network(name));
        let empty = choices.is_empty();
        let items: Vec<_> = choices
            .into_iter()
            .enumerate()
            .map(|(i, ssid)| {
                let live = self.is_live_network(&ssid);
                let chosen = ssid.clone();
                menu_item(("hotspot-pick", i), theme)
                    .child(
                        div()
                            .size(px(7.))
                            .flex_none()
                            .rounded_full()
                            .when(live, |dot| dot.bg(theme.success)),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(ssid))
                    .when(live, |item| {
                        item.child(badge("Live", theme.success_bg, theme.success, theme.success))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_hotspot_ssid(chosen.clone(), cx);
                        window.focus(&this.focus, cx);
                    }))
            })
            .collect();
        popup(px(260.), theme).child(caption("PICK HOTSPOT WI-FI", theme)).child(
            div()
                .id("hotspot-network-list")
                .flex()
                .flex_col()
                .max_h(px(260.))
                .overflow_y_scroll()
                .when(empty, |list| {
                    list.child(div().px_2().py_2().text_xs().text_color(theme.muted).child(
                        if cfg!(target_os = "macos") {
                            "Join the hotspot Wi-Fi once in macOS so it appears here."
                        } else {
                            "Join the hotspot Wi-Fi once in Windows so it appears here."
                        },
                    ))
                })
                .children(items),
        )
    }

    fn hotspot_rows(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        let mut rows = Vec::new();
        for (i, hotspot) in self.config.client.hotspots.iter().enumerate() {
            let HotspotRule { ssid, proxy, use_pac } = hotspot;
            let is_live = self.is_live_network(ssid);
            let field = Field::ClientProxy(i);
            let use_pac = *use_pac;
            rows.push(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(theme.divider)
                    .child(
                        row(theme, true)
                            .flex_wrap()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .w(px(160.))
                                    .min_w_0()
                                    .child(
                                        div().size(px(7.)).flex_none().rounded_full().bg(
                                            if is_live { theme.success } else { theme.divider },
                                        ),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(ssid.clone()),
                                    ),
                            )
                            .child(self.text_box(
                                field,
                                proxy.clone(),
                                DEFAULT_HOTSPOT_PROXY,
                                "Host proxy address (host:port)",
                                theme,
                                cx,
                            ))
                            .child(
                                segmented_group(theme)
                                    .child(
                                        segment(("client-manual", i), "Manual", !use_pac, theme)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(h) =
                                                    this.config.client.hotspots.get_mut(i)
                                                {
                                                    h.use_pac = false;
                                                    this.save(cx);
                                                }
                                            })),
                                    )
                                    .child(
                                        segment(("client-pac", i), "PAC", use_pac, theme).on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(h) =
                                                    this.config.client.hotspots.get_mut(i)
                                                {
                                                    h.use_pac = true;
                                                    this.save(cx);
                                                }
                                            }),
                                        ),
                                    ),
                            )
                            .child(
                                plain_button(("remove-hotspot", i), theme)
                                    .flex_none()
                                    .border_color(theme.divider)
                                    .bg(theme.card)
                                    .text_color(theme.muted)
                                    .hover(move |s| {
                                        s.border_color(theme.error)
                                            .bg(theme.error_bg)
                                            .text_color(theme.error)
                                    })
                                    .child("Remove")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.commit_edit(cx);
                                        if i < this.config.client.hotspots.len() {
                                            this.config.client.hotspots.remove(i);
                                            this.save(cx);
                                        }
                                    })),
                            ),
                    )
                    .children(self.edit_error(&[field], theme)),
            );
        }
        rows
    }

    fn command_copy_row(
        &self,
        id: &'static str,
        title: &'static str,
        detail: &'static str,
        command: String,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let cmd = command.clone();
        let box_cmd = command.clone();
        let was_copied = self.copied.as_deref() == Some(id);
        let label = if was_copied { "Copied \u{2713}" } else { "Copy" };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme.divider)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(setting(title, detail, theme))
                    .child(
                        button(id, theme)
                            .flex_none()
                            .aria_label(format!("Copy {title} command"))
                            .when(was_copied, |b| {
                                b.border_color(theme.success).text_color(theme.success)
                            })
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                                this.copied = Some(id.to_owned());
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id((id, 1usize))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .px_3()
                    .py_2()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if was_copied { theme.success } else { theme.divider })
                    .bg(theme.subtle)
                    .hover(move |s| s.border_color(theme.border))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(theme.muted)
                    .child(command)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(box_cmd.clone()));
                        this.copied = Some(id.to_owned());
                        cx.notify();
                    })),
            )
    }

    pub(super) fn hotspot_client(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let client = &self.config.client;
        let has_config = !client.is_default();
        let copy_done = self.copied.as_deref() == Some("copy-client-toml");
        let matched = client.matching(&self.live);
        let picker_menu = (self.menu == Some(Menu::ClientHotspots))
            .then(|| floating(self.hotspot_picker_menu(theme, cx)));

        let section = div().flex_none().flex().flex_col().gap_3().child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .justify_between()
                .gap_3()
                .child(heading(
                    "Hotspot client (this device as consumer)",
                    if cfg!(target_os = "macos") {
                        "Turn macOS Wi-Fi proxy on automatically only while connected to a paired hotspot Wi-Fi, and restore direct internet everywhere else."
                    } else {
                        "Turn Windows proxy on automatically only while connected to a paired hotspot Wi-Fi, and restore direct internet everywhere else."
                    },
                    theme,
                ))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .when(has_config, |bar| {
                            bar.child(
                                plain_button("reset-client", theme)
                                    .border_color(theme.divider)
                                    .bg(theme.card)
                                    .text_color(theme.muted)
                                    .hover(move |s| {
                                        s.border_color(theme.error)
                                            .bg(theme.error_bg)
                                            .text_color(theme.error)
                                    })
                                    .child("Clear & disable")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reset_client_config(cx);
                                    })),
                            )
                        })
                        .child(
                            button("copy-client-toml", theme)
                                .when(copy_done, |b| {
                                    b.border_color(theme.success).text_color(theme.success)
                                })
                                .child(if copy_done {
                                    "Copied TOML \u{2713}"
                                } else {
                                    "Copy TOML"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.copy_client_toml(cx);
                                })),
                        )
                        .child(
                            highlighted_button("paste-client-toml", theme)
                                .child("Paste TOML")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.paste_client_toml(cx);
                                })),
                        ),
                ),
        );

        let notice = self.client_notice.as_ref().map(|(ok, msg)| {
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
                        .child(msg.clone()),
                )
                .child(
                    div()
                        .id("dismiss-client-notice")
                        .text_xs()
                        .text_color(fg)
                        .cursor_pointer()
                        .child("\u{00D7}")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.client_notice = None;
                            cx.notify();
                        })),
                )
        });

        let power_card = card(theme)
            .child(
                row(theme, true)
                    .child(setting(
                        if cfg!(target_os = "macos") {
                            "Auto-configure macOS proxy on hotspot"
                        } else {
                            "Auto-configure Windows proxy on hotspot"
                        },
                        "Manual mode works for browsers and desktop apps. Leaving the hotspot automatically restores direct access.",
                        theme,
                    ))
                    .child(switch("client-enabled", "Hotspot client", client.enabled, theme)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.commit_edit(cx);
                            this.config.client.enabled = !this.config.client.enabled;
                            if !this.config.client.enabled {
                                let _ = system::clear_hotspot_proxy(this.config.client.cli_env);
                            }
                            this.client_notice = None;
                            this.save(cx);
                        }))),
            )
            .when(client.enabled, |card| {
                let (status_text, status_color) = match matched {
                    Some(rule) => match self.client_proxy_reachable {
                        Some(true) => (
                            format!(
                                "Active on \"{}\" \u{2192} {} (host proxy reachable).",
                                rule.ssid, rule.proxy
                            ),
                            theme.success,
                        ),
                        Some(false) => (
                            format!(
                                "Joined \"{}\", but {} did not answer. Check Wi-Fi Switcheroo and Windows Firewall on the host PC.",
                                rule.ssid, rule.proxy
                            ),
                            theme.warning,
                        ),
                        None => (
                            format!("Joined \"{}\" \u{2014} checking {}...", rule.ssid, rule.proxy),
                            theme.muted,
                        ),
                    },
                    None => (
                        "Standing by \u{2014} direct internet active. Proxy enables automatically when you join a paired hotspot below."
                            .to_owned(),
                        theme.muted,
                    ),
                };
                card.child(
                    div()
                        .px_4()
                        .pb_3()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(status_color)
                        .child(status_text),
                )
                .child(
                    row(theme, false)
                        .child(setting(
                            "Also manage CLI environment variables",
                            "Sets user HTTP_PROXY, HTTPS_PROXY, and safe NO_PROXY (localhost,127.0.0.1) for new terminals while on the hotspot, and removes them on disconnect.",
                            theme,
                        ))
                        .child(
                            switch("client-cli-env", "CLI env vars", client.cli_env, theme)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.commit_edit(cx);
                                    this.config.client.cli_env = !this.config.client.cli_env;
                                    this.save(cx);
                                })),
                        ),
                )
            });

        if !client.enabled {
            return section.children(notice).child(power_card);
        }

        let unpaired_live = self
            .live
            .iter()
            .find(|live| !client.hotspots.iter().any(|h| h.ssid.eq_ignore_ascii_case(live)));
        let hotspots_card = card(theme)
            .child(
                row(theme, true)
                    .child(setting(
                        "Paired hotspot Wi-Fi networks",
                        "Add one or more hotspots (e.g. different offices or travel routers). Manual mode is recommended for all apps.",
                        theme,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                highlighted_button("add-hotspot", theme)
                                    .child("+ Add hotspot")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_menu(Menu::ClientHotspots, window, cx);
                                    })),
                            )
                            .children(picker_menu),
                    ),
            )
            .when_some(unpaired_live.cloned(), |card, current_ssid| {
                let ssid_for_click = current_ssid.clone();
                card.child(
                    row(theme, false)
                        .bg(theme.subtle)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(theme.muted)
                                .child(format!(
                                    "Currently connected to \"{current_ssid}\". Is that your host PC's hotspot?"
                                )),
                        )
                        .child(
                            highlighted_button("pair-current-wifi", theme)
                                .flex_none()
                                .child(format!("Pair \"{current_ssid}\""))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.add_hotspot_ssid(ssid_for_click.clone(), cx);
                                })),
                        ),
                )
            })
            .children(self.hotspot_rows(theme, cx))
            .when(client.hotspots.is_empty() && unpaired_live.is_none(), |card| {
                card.child(
                    div()
                        .px_4()
                        .pb_3()
                        .text_xs()
                        .text_color(theme.muted)
                        .child("No hotspots paired yet. Join your hotspot Wi-Fi or click \"+ Add hotspot\" above."),
                )
            });

        let active_proxy = matched
            .map(|r| r.proxy.as_str())
            .or_else(|| client.hotspots.first().map(|r| r.proxy.as_str()))
            .unwrap_or(DEFAULT_HOTSPOT_PROXY);
        let host = active_proxy
            .rsplit_once(':')
            .map(|(h, _)| h.trim_matches(['[', ']']))
            .unwrap_or("192.168.137.1");
        let bash_cmd = format!(
            "export HTTP_PROXY=\"http://{active_proxy}\" HTTPS_PROXY=\"http://{active_proxy}\" http_proxy=\"http://{active_proxy}\" https_proxy=\"http://{active_proxy}\" NO_PROXY=\"localhost,127.0.0.1,::1,{host}\" no_proxy=\"localhost,127.0.0.1,::1,{host}\""
        );
        let ps_cmd = format!(
            "$env:HTTP_PROXY=\"http://{active_proxy}\"; $env:HTTPS_PROXY=\"http://{active_proxy}\"; $env:NO_PROXY=\"localhost,127.0.0.1,::1,{host}\""
        );
        let cli_card = card(theme)
            .child(
                row(theme, true).child(setting(
                    "Current terminal quick-copy (optional)",
                    "For terminals already open before joining the hotspot (WSL, Git Bash, PowerShell).",
                    theme,
                )),
            )
            .child(self.command_copy_row(
                "copy-bash-proxy",
                "WSL / macOS / Bash",
                "Sets HTTP_PROXY, HTTPS_PROXY, and safe NO_PROXY for the current shell.",
                bash_cmd,
                theme,
                cx,
            ))
            .child(self.command_copy_row(
                "copy-ps-proxy",
                "Windows PowerShell",
                "Sets proxy env vars for the current PowerShell window.",
                ps_cmd,
                theme,
                cx,
            ));

        section.children(notice).child(power_card).child(hotspots_card).child(cli_card)
    }
}
