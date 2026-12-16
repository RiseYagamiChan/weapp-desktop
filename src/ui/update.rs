use egui::{Align, CornerRadius, Frame, Layout, Margin, RichText, Stroke};

use crate::app::App;
use crate::model::Action;
use crate::theme::{self, Icon};
use crate::updates::DownloadState;

/// How long the popup takes to glide in.
const ENTRANCE_SECONDS: f64 = 0.38;

fn entrance_id() -> egui::Id {
    egui::Id::unique("zapfast-update-entrance")
}

/// 0 when the popup just opened, easing to 1 as it settles. The clock
/// restarts whenever the popup was missing from the previous pass, so
/// every opening animates, not only the first.
fn entrance(ctx: &egui::Context) -> f32 {
    let now = ctx.input(|input| input.time);
    let pass = ctx.cumulative_pass_nr();
    let opened = ctx.data_mut(|data| {
        let (opened, seen) = data.get_temp_mut_or(entrance_id(), (now, pass));
        if *seen + 1 < pass {
            *opened = now;
        }
        *seen = pass;
        *opened
    });
    let t = ((now - opened) / ENTRANCE_SECONDS).clamp(0.0, 1.0) as f32;
    if t < 1.0 {
        crate::motion::request_frame_after(ctx, std::time::Duration::from_millis(16));
    }
    t
}

/// This build's own release notes, embedded from `RELEASE_NOTES.md` —
/// the one file the coordinator edits per release, and the same file
/// the release workflow publishes as the GitHub release body. There
/// is no second, hand-copied list in the code to drift out of date.
const BUNDLED_NOTES: &str = include_str!("../../RELEASE_NOTES.md");

/// The version `RELEASE_NOTES.md` declares in its "Yang baru" heading
/// (`Yang baru di We-App v0.23.9:`), when it declares one.
fn bundled_notes_version(notes: &str) -> Option<String> {
    notes
        .lines()
        .find(|line| {
            line.trim()
                .trim_start_matches('#')
                .trim()
                .to_lowercase()
                .starts_with("yang baru")
        })?
        .split_whitespace()
        .find_map(|word| {
            let version = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
            let version = version.strip_prefix('v').unwrap_or(version);
            (version.chars().next().is_some_and(|c| c.is_ascii_digit()) && version.contains('.'))
                .then(|| version.to_owned())
        })
}

/// The bundled fallback lines for the release being offered, when the
/// GitHub release body carried no "Yang baru" bullets of its own.
///
/// The fallback shows only when the bundled notes declare the very
/// version being offered. A running build's bundled notes describe
/// its own version, so showing them for a newer release would present
/// the old list as the new one — the stale-notes bug this guards.
/// When they do not match, the popup says so plainly and points at
/// the release notes link instead of inventing a list.
fn fallback_lines(release_version: &str) -> Vec<String> {
    if bundled_notes_version(BUNDLED_NOTES).as_deref() == Some(release_version) {
        crate::updates::notes_from_body(BUNDLED_NOTES)
    } else {
        Vec::new()
    }
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.show_update {
        return;
    }
    let Some(release) = app.update.clone() else {
        app.actions.push(Action::CloseUpdate);
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let mut close = false;
    // A subtle entrance: fade in while rising a few points and growing
    // from 96% width, with a whisper of overshoot so it feels alive,
    // not stiff. Everything is settled well under half a second.
    let t = entrance(ctx);
    let eased = 1.0 - (1.0 - t).powi(3);
    let back = {
        let u = t - 1.0;
        1.0 + 2.2 * u * u * u + 1.2 * u * u
    };
    let rise = (1.0 - eased) * 18.0;
    let grow = 0.96 + 0.04 * back.min(1.02);
    let mut shadow = palette.modal_shadow();
    shadow.color = shadow.color.gamma_multiply(eased);
    let frame = Frame::new()
        .fill(palette.overlay.gamma_multiply(eased))
        .stroke(Stroke::new(1.0, palette.outline.gamma_multiply(eased)))
        .corner_radius(CornerRadius::same(theme::RADIUS + 4))
        .inner_margin(Margin::same(22))
        .shadow(shadow);
    egui::Window::new(crate::i18n::gettext(locale, "Update We-App"))
        .id(egui::Id::unique("zapfast-update"))
        .title_bar(false)
        .resizable(false)
        .auto_sized()
        .frame(frame)
        .default_width(420.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, rise))
        .show(ctx, |ui| {
            ui.set_opacity(eased);
            ui.set_width(
                420.0_f32.min((ctx.content_rect().width() - 64.0).max(240.0)) * grow,
            );
            ui.horizontal(|ui| {
                theme::text(
                    ui,
                    crate::i18n::gettext(locale, "Update We-App"),
                    theme::bold(20.0),
                    palette.text,
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close |= theme::icon_button(
                        ui,
                        Icon::X,
                        18.0,
                        palette.secondary,
                        palette.text,
                        &crate::i18n::gettext(locale, "Close update"),
                    )
                    .clicked();
                });
            });
            ui.add_space(4.0);
            theme::text(
                ui,
                format!("{} → {}", env!("CARGO_PKG_VERSION"), release.version),
                theme::regular(14.0),
                palette.secondary,
            );
            ui.add_space(12.0);
            // What this release brings, in the popup itself: Wynne asked
            // every update to say what is new here (only "Yang baru", no
            // fixed list in the app), not only behind the release-notes
            // link. Update this list with each release.
            theme::text(
                ui,
                crate::i18n::gettext(locale, "What's new"),
                theme::semibold(14.0),
                palette.text,
            );
            // The list scrolls inside the popup, capped to the window,
            // so a long changelog never overlaps the app or pushes the
            // buttons off screen.
            let list_height = (ctx.content_rect().height() - 320.0).clamp(120.0, 360.0);
            egui::ScrollArea::vertical()
                .id_salt("update-changelog")
                .max_height(list_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
            // This release's notes come from its GitHub release body,
            // so each update shows only its own "Yang baru". When the
            // body has no bullets yet, the bundled fallback for this
            // version shows (see `fallback_lines`); never an older
            // version's list dressed as this one's.
            let fallback = fallback_lines(&release.version);
            let lines: Vec<String> = if release.notes.is_empty() {
                if fallback.is_empty() {
                    vec![crate::i18n::gettext(
                        locale,
                        "See the release notes on GitHub for what is new in this version.",
                    )
                    .into_owned()]
                } else {
                    fallback
                }
            } else {
                release.notes.clone()
            };
            for line in lines {
                ui.horizontal(|ui| {
                    theme::text(ui, "•", theme::regular(13.0), palette.accent);
                    ui.add(
                        egui::Label::new(
                            RichText::new(line.to_owned())
                                .font(theme::regular(13.0))
                                .color(palette.secondary),
                        )
                        .wrap(),
                    );
                });
            }
                });
            ui.add_space(20.0);
            let mut action = None;
            let mut release_link = crate::i18n::gettext(locale, "Release notes");
            match &app.update_download {
                DownloadState::Downloading { received, total } => {
                    let checking = *total > 0 && received == total;
                    theme::text(
                        ui,
                        if checking {
                            crate::i18n::gettext(locale, "Checking download…")
                        } else {
                            crate::i18n::gettext(locale, "Downloading update…")
                        },
                        theme::medium(14.0),
                        palette.text,
                    );
                    ui.add_space(8.0);
                    if *total > 0 {
                        super::widgets::shimmer_bar(
                            ui,
                            &palette,
                            Some(*received as f32 / *total as f32),
                        );
                        ui.add_space(6.0);
                        let progress_text = crate::i18n::gettext(locale, "{received} of {total} MB")
                            .replace(
                                "{received}",
                                &format!("{:.1}", *received as f64 / 1_000_000.0),
                            )
                            .replace("{total}", &format!("{:.1}", *total as f64 / 1_000_000.0));
                        theme::text(
                            ui,
                            progress_text,
                            theme::regular(12.0),
                            palette.secondary,
                        );
                    } else {
                        // Size not known yet: the shine travels the
                        // whole track until real progress lands.
                        super::widgets::shimmer_bar(ui, &palette, None);
                    }
                }
                DownloadState::Ready(_) => {
                    theme::text(
                        ui,
                        crate::i18n::gettext(locale, "Ready to install"),
                        theme::semibold(14.0),
                        palette.text,
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(crate::i18n::gettext(
                                locale,
                                "Finish any unsent messages or recordings before restarting. We-App will briefly disconnect, then reconnect automatically.",
                            ))
                            .font(theme::regular(14.0))
                            .color(palette.secondary),
                        )
                        .wrap(),
                    );
                    action = Some((
                        crate::i18n::gettext(locale, "Restart to update"),
                        Action::InstallUpdate,
                    ));
                }
                DownloadState::Installing => {
                    ui.horizontal(|ui| {
                        theme::spinner(ui, 16.0, palette.accent);
                        theme::text(
                            ui,
                            crate::i18n::gettext(locale, "Preparing to restart…"),
                            theme::regular(14.0),
                            palette.text,
                        );
                    });
                }
                // Idle, failed, or a state this build does not know.
                _ => {
                    if let DownloadState::Failed(error) = &app.update_download {
                        message(ui, error, palette.danger);
                        ui.add_space(8.0);
                    }
                    match &app.update_support {
                        None => {
                            theme::spinner(ui, 16.0, palette.accent);
                        }
                        Some(Err(reason)) => {
                            message(ui, reason, palette.secondary);
                            release_link = crate::i18n::gettext(locale, "Download from GitHub");
                        }
                        Some(Ok(_)) => {
                            action = Some((
                                if matches!(app.update_download, DownloadState::Failed(_)) {
                                    crate::i18n::gettext(locale, "Retry download")
                                } else {
                                    crate::i18n::gettext(locale, "Download update")
                                },
                                Action::DownloadUpdate,
                            ));
                        }
                    }
                }
            }
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some((label, action)) = action
                        && theme::soft_button(ui, &palette, None, &label, true).clicked()
                    {
                        app.actions.push(action);
                    }
                    ui.add_space(8.0);
                    ui.add(egui::Hyperlink::from_label_and_url(
                        RichText::new(release_link)
                            .font(theme::medium(13.0))
                            .color(palette.secondary),
                        &release.url,
                    ));
                });
            });
        });
    if close {
        app.actions.push(Action::CloseUpdate);
    }
}

fn message(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    let line = super::widgets::line(
        ui,
        text,
        theme::regular(14.0),
        color,
        ui.available_width(),
        usize::MAX,
    );
    let (rect, _) = ui.allocate_exact_size(line.size(), egui::Sense::hover());
    line.paint(ui, rect.min, color);
}

#[cfg(test)]
mod tests {
    use super::{bundled_notes_version, fallback_lines};

    #[test]
    fn the_bundled_notes_declare_their_version() {
        assert_eq!(
            bundled_notes_version("Yang baru di We-App v0.24.0:\n\n- Satu\n").as_deref(),
            Some("0.24.0")
        );
        assert_eq!(
            bundled_notes_version("Yang baru di versi ini:\n\n- Satu\n"),
            None
        );
    }

    /// The fallback is this build's own list: it may only stand in for
    /// the version it declares, never for a different release.
    #[test]
    fn the_fallback_never_shows_another_versions_list() {
        assert!(fallback_lines("99.0.0").is_empty());
        let own = fallback_lines(env!("CARGO_PKG_VERSION"));
        assert!(!own.is_empty(), "RELEASE_NOTES.md names this version");
    }
}
