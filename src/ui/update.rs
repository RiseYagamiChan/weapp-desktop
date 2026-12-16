use egui::{Align, CornerRadius, Frame, Layout, Margin, RichText, Stroke};

use crate::app::App;
use crate::model::Action;
use crate::theme::{self, Icon};
use crate::updates::DownloadState;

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
    let frame = Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 4))
        .inner_margin(Margin::same(22))
        .shadow(palette.modal_shadow());
    egui::Window::new(crate::i18n::gettext(locale, "Update We-App"))
        .id(egui::Id::unique("zapfast-update"))
        .title_bar(false)
        .resizable(false)
        .auto_sized()
        .frame(frame)
        .default_width(420.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_width(420.0_f32.min((ctx.content_rect().width() - 64.0).max(240.0)));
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
            for line in [
                "Tulisan © WE-APP crafted with love by Wynne sekarang di Info, hatinya berdenyut",
                "Popup update sekarang langsung muncul pas aplikasi dibuka",
                "Foto sekarang kelihatan beneran di preview chat, lengkap sama captionnya",
                "Status grup masuk tab Pembaruan, cincin status di avatar bisa diklik dan warnanya ngikutin tema",
                "Chat yang dipin bisa digeser urutannya, 3 teratas sinkron ke WhatsApp sisanya lokal",
                "Tema Discord sekarang hitam pekat, teksnya lebih gede dan jelas, ada pemisah hari kayak Discord asli",
                "Update sekarang beneran bisa langsung dari dalam aplikasi, nggak download ulang lagi",
                "Tema spesial ngubah ikon, warna, dan tampilan ngikutin aplikasi aslinya",
                "Preview chat full dan jelas, nggak ada yang diringkas",
                "Status grup bisa foto/video plus caption",
                "Bullet list tampil titik tebel, bukan garis",
                "Klik tahan profil buat intip isi chat full, bisa scroll, tanpa ketahuan udah dibaca",
                "Klik kanan chat bisa dibuka di jendela sendiri, ukurannya bebas diatur",
                "Format teks langsung jadi pas ngetik, bintangnya transparan",
                "List otomatis: ketik 1. terus Shift+Enter, nomornya lanjut sendiri",
                "Desain web beneran jalan: panel bento glass, rail melayang, baris pill",
                "Desain web warnanya ngikutin tema yang dipilih, nggak maksa hijau",
                "Saluran pindah ke paling bawah, dan admin bisa kirim pesan di salurannya sendiri",
                "Logo We-App yang asli di semua tempat",
                "Video diputar di dalam aplikasi, ada volume + layar penuh",
                "Ikon nav baru: yang aktif jadi solid di lingkaran, badge ngikutin tema",
                "Bahasa Indonesia sekarang lengkap di semua layar, Sunda/Jawa nggak lagi nyampur Inggris",
                "Di paling atas sekarang ada logo + nama We-App, biar jelas ini aplikasi apa",
                "Pin pesan bisa selamanya, atau 24 jam / 7 hari / 30 hari",
                "Status grup bisa diposting dari Info grup, cuma anggota grup itu yang bisa lihat",
                "Video GIF dan yang ditarik pengirim diputar di dalam aplikasi",
                "Jendela chat sendiri sekarang scroll-nya stabil",
                "Tema baru: WhatsApp, LINE, Telegram, Discord, dan Instagram",
                "List bullet: ketik - terus Shift+Enter, bullet-nya lanjut sendiri",
                "Kualitas original buat foto, tanpa kompres",
                "Kirim teks sekali lihat dari tombol di samping kirim",
            ] {
                ui.horizontal(|ui| {
                    theme::text(ui, "•", theme::regular(13.0), palette.accent);
                    ui.add(
                        egui::Label::new(
                            RichText::new(crate::i18n::gettext(locale, line))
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
                        ui.add(
                            egui::ProgressBar::new(*received as f32 / *total as f32)
                                .fill(palette.accent)
                                .desired_height(6.0),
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
                        theme::spinner(ui, 16.0, palette.accent);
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
