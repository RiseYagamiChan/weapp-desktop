//! Sending a location: the spot the reader pastes, checked before it goes out.

use egui::{Align, Layout};

use crate::app::App;
use crate::geo;
use crate::model::Action;
use crate::theme::{self, Icon};

use super::widgets;

pub fn send(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        theme::icon(ui, Icon::MapPin, 20.0, palette.accent);
        theme::text(
            ui,
            crate::i18n::gettext(app.locale, "Send location"),
            theme::bold(18.0),
            palette.text,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                &crate::i18n::gettext(app.locale, "Close"),
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    ui.add_space(8.0);
    let hint = crate::i18n::gettext(app.locale, "Paste a map link or coordinates");
    ui.add(
        egui::TextEdit::singleline(&mut app.location_draft)
            .id_salt("send-location")
            .hint_text(hint.as_ref())
            .char_limit(2048)
            .font(theme::regular(14.0))
            .desired_width(f32::INFINITY),
    );
    ui.add_space(6.0);
    // The spot is read again here and shown before it is sent: a pair read the
    // wrong way round is visible in this dialog, not in someone else's chat.
    let here = geo::spot(&app.location_draft);
    match here {
        Some(here) => {
            theme::text(ui, here.text(), theme::regular(13.0), palette.text);
            let open = crate::i18n::gettext(app.locale, "Open in a map");
            if theme::link(ui, open.as_ref(), theme::regular(12.5), palette.link).clicked() {
                app.actions.push(Action::OpenUrl(geo::map_url(here)));
            }
        }
        None if app.location_draft.trim().is_empty() => {}
        // A short link names its spot only on the server it redirects
        // through, and ZapFast asks no server, so it asks for the full link.
        None if geo::is_short_link(&app.location_draft) => {
            theme::text(
                ui,
                crate::i18n::gettext(
                    app.locale,
                    "Short links only open online. Paste the full map link or the coordinates.",
                ),
                theme::regular(12.0),
                palette.dim,
            );
        }
        None => {
            theme::text(
                ui,
                crate::i18n::gettext(app.locale, "That is not a location."),
                theme::regular(12.0),
                palette.dim,
            );
        }
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let cancel = crate::i18n::gettext(app.locale, "Cancel");
        if theme::soft_button(ui, &palette, None, cancel.as_ref(), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
        ui.add_enabled_ui(here.is_some() && app.link.is_connected(), |ui| {
            let send = crate::i18n::gettext(app.locale, "Send");
            if theme::pill_button(ui, &palette, send.as_ref(), true).clicked()
                && let Some(here) = here
            {
                app.actions.push(Action::SendLocation {
                    chat: chat.to_owned(),
                    latitude: here.latitude,
                    longitude: here.longitude,
                    quoting: app.reply_to.clone(),
                });
            }
        });
    });
}

/// Sending a contact card: pick a known contact, or type a name and
/// number. The card goes out as WhatsApp's own contact message.
pub fn send_contact(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        theme::icon(ui, Icon::User, 20.0, palette.accent);
        theme::text(
            ui,
            crate::i18n::gettext(app.locale, "Send contact"),
            theme::bold(18.0),
            palette.text,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                &crate::i18n::gettext(app.locale, "Close"),
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    ui.add_space(8.0);
    let search_hint = crate::i18n::gettext(app.locale, "Search");
    ui.add(
        egui::TextEdit::singleline(&mut app.contact_search_draft)
            .id_salt("send-contact-search")
            .hint_text(search_hint.as_ref())
            .char_limit(80)
            .font(theme::regular(14.0))
            .desired_width(f32::INFINITY),
    );
    ui.add_space(8.0);
    let query = app.contact_search_draft.trim().to_lowercase();
    let query_digits: String = query.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut known: Vec<(String, String, String)> = app
        .contacts
        .values()
        .filter_map(|contact| {
            // The contact's name, never their username (`@handle`): fall
            // back to the name their chat carries when only a username
            // was filed for them.
            let name = contact
                .display_name()
                .map(str::to_owned)
                .or_else(|| {
                    app.chat(&contact.id).map(|chat| chat.name.clone()).filter(|name| {
                        !name.trim().is_empty()
                            && !crate::model::is_username_handle(name)
                            && !crate::model::is_number_only(name)
                    })
                })?;
            let phone: String = contact.id.chars().take_while(|c| c.is_ascii_digit()).collect();
            if phone.is_empty() {
                return None;
            }
            let matches = query.is_empty()
                || name.to_lowercase().contains(&query)
                || (!query_digits.is_empty() && phone.contains(&query_digits));
            matches.then_some((contact.id.clone(), name, phone))
        })
        .collect();
    known.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    known.dedup_by(|a, b| a.2 == b.2);
    if !known.is_empty() {
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .id_salt("send-contact-list")
            .show(ui, |ui| {
                for (id, name, phone) in known.iter().take(200) {
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 48.0),
                        egui::Sense::click(),
                    );
                    if response.hovered() {
                        ui.painter()
                            .rect_filled(rect, egui::CornerRadius::same(8), palette.surface_hover);
                    }
                    let picture = app.avatar(id);
                    let avatar = egui::Rect::from_center_size(
                        egui::pos2(rect.left() + 8.0 + 18.0, rect.center().y),
                        egui::Vec2::splat(36.0),
                    );
                    widgets::paint_avatar(ui, &palette, avatar, name, id, picture.as_deref());
                    ui.painter().text(
                        egui::pos2(avatar.right() + 10.0, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        name,
                        theme::semibold(13.5),
                        palette.text,
                    );
                    ui.painter().text(
                        rect.right_center() - egui::vec2(8.0, 0.0),
                        egui::Align2::RIGHT_CENTER,
                        format!("+{phone}"),
                        theme::regular(12.5),
                        palette.secondary,
                    );
                    if response.clicked() && app.link.is_connected() {
                        app.actions.push(Action::SendContact {
                            chat: chat.to_owned(),
                            name: name.clone(),
                            phone: phone.clone(),
                            quoting: app.reply_to.clone(),
                        });
                    }
                }
            });
        ui.add_space(8.0);
    }
    let name_hint = crate::i18n::gettext(app.locale, "Contact name");
    ui.add(
        egui::TextEdit::singleline(&mut app.contact_name_draft)
            .id_salt("send-contact-name")
            .hint_text(name_hint.as_ref())
            .char_limit(80)
            .font(theme::regular(14.0))
            .desired_width(f32::INFINITY),
    );
    ui.add_space(6.0);
    let phone_hint = crate::i18n::gettext(app.locale, "Phone number");
    ui.add(
        egui::TextEdit::singleline(&mut app.contact_phone_draft)
            .id_salt("send-contact-phone")
            .hint_text(phone_hint.as_ref())
            .char_limit(24)
            .font(theme::regular(14.0))
            .desired_width(f32::INFINITY),
    );
    ui.add_space(8.0);
    let digits = app
        .contact_phone_draft
        .chars()
        .filter(|c| c.is_ascii_digit())
        .count();
    ui.horizontal(|ui| {
        let cancel = crate::i18n::gettext(app.locale, "Cancel");
        if theme::soft_button(ui, &palette, None, cancel.as_ref(), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
        ui.add_enabled_ui(
            !app.contact_name_draft.trim().is_empty() && digits >= 6 && app.link.is_connected(),
            |ui| {
                let send = crate::i18n::gettext(app.locale, "Send");
                if theme::pill_button(ui, &palette, send.as_ref(), true).clicked() {
                    app.actions.push(Action::SendContact {
                        chat: chat.to_owned(),
                        name: app.contact_name_draft.trim().to_owned(),
                        phone: app.contact_phone_draft.trim().to_owned(),
                        quoting: app.reply_to.clone(),
                    });
                }
            },
        );
    });
}
