//! The worker side of the account status ("story") updates.
//!
//! Incoming posts are filed in the archive `statuses` table, with their own
//! protobuf so their media can be downloaded again. Pictures and videos
//! download into the media cache in the background on arrival (and on
//! reconnect for any still missing), without any viewed receipt: the
//! sender sees nothing until the post is actually opened. A downloaded
//! copy of a deleted post stays viewable, marked deleted, until its 24
//! hours from creation are up, when row and file are deleted together —
//! on the worker's tick while running, and at startup after the laptop
//! was off past the deadline. Outgoing posts go through the
//! protocol library status API, to the audience the phone's privacy setting
//! names, and never to a wider one.

use super::*;

use crate::model::{STATUS_LIFE_SECS, StatusUpdate, StatusViewer};

/// Why a status has nobody to go to.
#[derive(Debug, PartialEq, Eq)]
enum NoAudience {
    /// The audience resolves to nobody, or its mode is unknown.
    Nobody,
    /// The deny list names a privacy id whose number this account does not
    /// know, so the saved contact it is cannot be left out.
    Unmatched,
}

/// What a status post downloads: its picture or its video.
enum StatusMedia {
    Image(wa::message::ImageMessage),
    Video(wa::message::VideoMessage),
}

impl StatusMedia {
    /// The post's picture or video, if it has one. A round video (PTV) is a
    /// video too, as the worker classifies it.
    fn of(base: &wa::Message) -> Option<Self> {
        if let Some(image) = base.image_message.as_option() {
            Some(Self::Image(image.clone()))
        } else {
            base.video_message
                .as_option()
                .or(base.ptv_message.as_option())
                .map(|video| Self::Video(video.clone()))
        }
    }

    fn downloadable(&self) -> &dyn Downloadable {
        match self {
            Self::Image(image) => image,
            Self::Video(video) => video,
        }
    }

    fn mime(&self) -> String {
        match self {
            Self::Image(image) => image.mimetype.clone(),
            Self::Video(video) => video.mimetype.clone(),
        }
        .unwrap_or_default()
    }

    /// The limit when the person opens the post: a picture under the
    /// automatic limit, a video whole, like a clip clicked in a chat.
    /// Background downloads use the automatic limit for both.
    fn limit(&self) -> u64 {
        match self {
            Self::Image(_) => ATTACHMENT_DOWNLOAD_LIMIT,
            Self::Video(_) => u64::MAX,
        }
    }
}

/// The people a status goes to for one known audience mode: a restricted
/// audience that names no member is never widened to everyone. `canonical`
/// names a person as this account files them, so a privacy id and a phone
/// number compare equal.
fn status_audience(
    mode: wa::sync_action_value::status_privacy_action::StatusDistributionMode,
    saved: &[Jid],
    allowed: &[Jid],
    selected: &[Jid],
    canonical: impl Fn(&Jid) -> String,
) -> Result<Vec<Jid>, NoAudience> {
    use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
    let mut recipients = match mode {
        Mode::CONTACTS => saved.to_vec(),
        Mode::ALLOW_LIST => allowed.to_vec(),
        Mode::DENY_LIST => {
            if allowed
                .iter()
                .any(|jid| jid.is_lid() && canonical(jid).ends_with("@lid"))
            {
                return Err(NoAudience::Unmatched);
            }
            let excluded: Vec<String> = allowed.iter().map(&canonical).collect();
            saved
                .iter()
                .filter(|jid| !excluded.contains(&canonical(jid)))
                .cloned()
                .collect()
        }
        Mode::CLOSE_FRIENDS | Mode::CUSTOM_LIST => selected.to_vec(),
        _ => return Err(NoAudience::Nobody),
    };
    recipients.sort_by_key(|jid| canonical(jid));
    recipients.dedup_by(|left, right| canonical(left) == canonical(right));
    if recipients.is_empty() {
        Err(NoAudience::Nobody)
    } else {
        Ok(recipients)
    }
}

impl Worker {
    /// Reads the live statuses from the archive and hands them to the
    /// Updates page. Statuses older than their 24 hours are forgotten
    /// first, files and all.
    pub(super) fn emit_statuses(&mut self) {
        self.expire_statuses();
        let statuses = self.archive.statuses().unwrap_or_default();
        self.emit(Event::Statuses(statuses));
    }

    /// Deletes every status whose 24 hours from creation are up, with
    /// its downloaded file. Runs on the worker's tick (realtime while
    /// the app is open), at startup (the laptop may have been off past
    /// the deadline), and before statuses are handed to the window.
    /// Returns whether anything went, so the tick can refresh the feed.
    pub(super) fn expire_statuses(&mut self) -> bool {
        let before = crate::util::now() - STATUS_LIFE_SECS;
        match self.archive.prune_statuses(before) {
            Ok((gone, files)) => {
                let cache = self.dirs.media_cache_dir();
                for file in files {
                    // Only files this app downloaded into its own cache
                    // are deleted, never a path that points elsewhere.
                    if file.starts_with(&cache) {
                        let _ = std::fs::remove_file(&file);
                    }
                }
                gone > 0
            }
            Err(error) => {
                log::warn!("could not prune old statuses: {error}");
                false
            }
        }
    }

    /// Downloads every live status picture and video still missing its
    /// file, in the background and without any viewed receipt. Runs on
    /// reconnect, so a status that arrived while offline (or whose
    /// download failed then) is fetched once the app is online again.
    /// A deleted post with no file is settled unavailable, never
    /// fetched from dead media; one with a file keeps showing it.
    pub(super) fn sweep_status_media(&mut self) {
        if self.client.is_none() {
            return;
        }
        self.expire_statuses();
        let missing: Vec<String> = self
            .archive
            .statuses()
            .unwrap_or_default()
            .into_iter()
            .filter(|status| {
                !status.deleted
                    && matches!(
                        status.content.effective(),
                        Content::Image { .. } | Content::Video { .. }
                    )
                    && status.media_file().is_none()
            })
            .map(|status| status.id)
            .collect();
        for id in missing {
            self.fetch_status_media_limited(id, ATTACHMENT_DOWNLOAD_LIMIT);
        }
    }

    /// Marks a post deleted by its poster. Anti-delete keeps the post,
    /// and a downloaded file keeps showing; a picture or video that
    /// never downloaded is settled unavailable at once, because its
    /// media is gone from WhatsApp and retrying can only spin.
    fn mark_status_deleted(&mut self, id: &str) {
        let unavailable = self
            .archive
            .status(id)
            .ok()
            .flatten()
            .is_some_and(|status| {
                matches!(
                    status.content.effective(),
                    Content::Image { .. } | Content::Video { .. }
                ) && status.media_file().is_none()
            });
        let _ = self.archive.mark_status_deleted(id);
        if unavailable {
            let _ = self.archive.set_status_download_failed(id, true);
        }
    }

    /// The group gets a notice when someone mentions it in their
    /// status; the status itself may carry no group mention we can
    /// read. Tag that sender's status near the notice (or remember
    /// it for a status still on its way), so it never reads as a
    /// personal status.
    pub(super) fn note_group_status_mention(&mut self, info: &MessageInfo, group: &str) {
        let sender = self.canonical(&info.source.sender);
        let name = self
            .archive
            .chat(group)
            .ok()
            .flatten()
            .map(|chat| chat.name)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| group.to_owned());
        let at = info.timestamp.as_secs().max(0) as u64;
        let mut pending: Vec<(String, String, u64)> = self
            .archive
            .meta("group_status_mention_pending")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        pending.retain(|(_, _, when)| at.abs_diff(*when) < 86_400);
        pending.push((sender.clone(), name.clone(), at));
        if let Ok(raw) = serde_json::to_string(&pending) {
            let _ = self.archive.set_meta("group_status_mention_pending", &raw);
        }
        for mut status in self.archive.statuses().unwrap_or_default() {
            if status.sender == sender
                && status.group.is_none()
                && status.timestamp.abs_diff(at as i64) < 900
                && !status.tagged_groups.contains(&name)
            {
                status.tagged_groups.push(name.clone());
                let _ = self.archive.put_status(&status);
            }
        }
        self.emit_statuses();
    }

    fn pending_group_mentions(&self, sender: &str, at: u64) -> Vec<String> {
        let pending: Vec<(String, String, u64)> = self
            .archive
            .meta("group_status_mention_pending")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        pending
            .into_iter()
            .filter(|(who, _, when)| who == sender && at.abs_diff(*when) < 900)
            .map(|(_, name, _)| name)
            .collect()
    }

    /// Files one incoming (or phone-sent) status post.
    pub(super) fn ingest_status(&mut self, message: &Arc<wa::Message>, info: &MessageInfo) {
        let sender = if info.source.is_from_me {
            self.me()
        } else {
            self.canonical(&info.source.sender)
        };
        self.file_status(message, info, sender, None);
    }

    /// Files one group status: the content inside `groupStatusMessageV2`,
    /// under its group in the Updates feed. The poster stays on the post,
    /// so the viewer can name who in the group posted it.
    pub(super) fn ingest_group_status(
        &mut self,
        message: &Arc<wa::Message>,
        info: &MessageInfo,
        group: &str,
    ) {
        let Some(inner) = group_status_inner(message) else {
            return;
        };
        let sender = if info.source.is_from_me {
            self.me()
        } else {
            self.canonical(&info.source.sender)
        };
        let inner = Arc::new(inner.clone());
        self.file_status(&inner, info, sender, Some(group.to_owned()));
    }

    /// Files a status post whose content is `message` itself: an ordinary
    /// status, or a group status's inner content with its `group`.
    fn file_status(
        &mut self,
        message: &Arc<wa::Message>,
        info: &MessageInfo,
        sender: String,
        group: Option<String>,
    ) {
        let from_me = info.source.is_from_me || self.is_me(&sender);
        let base = message.get_base_message();
        // Anti-delete status (We-App only): a revoke marks the post
        // deleted but keeps it in the feed until its 24 hours are up;
        // a reaction is not part of the feed.
        if let Some(protocol) = base.protocol_message.as_option() {
            if protocol.r#type == Some(wa::message::protocol_message::Type::REVOKE)
                && let Some(target) = protocol.key.as_option().and_then(|key| key.id.clone())
            {
                self.mark_status_deleted(&target);
                self.emit_statuses();
            }
            // An edit made on the phone changes the post's words in place.
            // (This device has no protocol edit of its own to send: see
            // `edit_status_caption`.)
            if protocol.r#type == Some(wa::message::protocol_message::Type::MESSAGE_EDIT)
                && let Some(target) = protocol.key.as_option().and_then(|key| key.id.clone())
                && let Some(edited) = protocol.edited_message.as_option()
                && let Some(content) = classify(edited)
            {
                let content = match content {
                    Content::Text { text, .. } => Content::Text {
                        text,
                        preview: None,
                    },
                    other => other,
                };
                if matches!(self.archive.set_status_content(&target, &content), Ok(true)) {
                    let _ = self
                        .archive
                        .set_status_raw(&target, &edited.encode_to_vec());
                    self.emit_statuses();
                }
            }
            return;
        }
        if base.reaction_message.is_set() || base.enc_reaction_message.is_set() {
            return;
        }
        let background = base
            .extended_text_message
            .as_option()
            .and_then(|text| text.background_argb);
        let Some(content) = classify(message) else {
            return;
        };
        // The feed shows text, pictures and clips; anything else WhatsApp
        // adds later is kept as its user-facing description.
        let content = match content {
            Content::Text { text, .. } => Content::Text {
                text,
                preview: None,
            },
            other => other,
        };
        // The picture already in the archive stays, however this copy came.
        let existing = self.archive.status(&info.id).ok().flatten();
        let already_downloaded = existing
            .as_ref()
            .is_some_and(|stored| stored.media_file().is_some());
        let deleted = existing.as_ref().is_some_and(|stored| stored.deleted);
        let sender_name = (!info.push_name.is_empty())
            .then(|| info.push_name.to_string())
            .or_else(|| self.name_for(&sender));
        // A personal status tagging groups names them in its context
        // (`groupMentions`); a group status names its group instead.
        let tagged_groups: Vec<String> = if group.is_some() {
            Vec::new()
        } else {
            context_of(message.base_message())
                .map(|context| {
                    context
                        .group_mentions
                        .iter()
                        .filter_map(|mention| {
                            mention
                                .group_subject
                                .clone()
                                .filter(|subject| !subject.trim().is_empty())
                                .or_else(|| {
                                    mention.group_jid.clone().map(|jid| {
                                        self.archive
                                            .chat(&jid)
                                            .ok()
                                            .flatten()
                                            .map(|chat| chat.name)
                                            .filter(|name| !name.trim().is_empty())
                                            .unwrap_or(jid)
                                    })
                                })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        // Fallback: some clients tag the group only in mentioned_jid,
        // or send a group mention with no subject/jid we can name.
        // Either way it is a group-tagged status, never personal.
        let tagged_groups: Vec<String> = if group.is_some() || !tagged_groups.is_empty() {
            tagged_groups
        } else if let Some(context) = context_of(message.base_message()) {
            let mut names: Vec<String> = context
                .mentioned_jid
                .iter()
                .filter(|jid| jid.ends_with("@g.us"))
                .map(|jid| {
                    self.archive
                        .chat(jid)
                        .ok()
                        .flatten()
                        .map(|chat| chat.name)
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| jid.clone())
                })
                .collect();
            if names.is_empty() && !context.group_mentions.is_empty() {
                names.push("Grup".to_owned());
            }
            names
        } else {
            Vec::new()
        };
        let mut tagged_groups = tagged_groups;
        if group.is_none() {
            for name in self.pending_group_mentions(&sender, info.timestamp.as_secs().max(0) as u64)
            {
                if !tagged_groups.contains(&name) {
                    tagged_groups.push(name);
                }
            }
        }
        let status = StatusUpdate {
            id: info.id.to_string(),
            sender: sender.clone(),
            sender_name,
            timestamp: info.timestamp.as_secs(),
            from_me,
            content,
            background,
            viewed: from_me,
            download_failed: false,
            group,
            viewers: Vec::new(),
            deleted: false,
            tagged_groups,
            liked: false,
        };
        if let Err(error) = self.archive.put_status(&status) {
            log::warn!("could not store a status update: {error}");
            return;
        }
        if let Err(error) = self
            .archive
            .set_status_raw(&status.id, &message.encode_to_vec())
        {
            log::warn!("could not store a status update's raw message: {error}");
        }
        // A status picture or video downloads in the background, into
        // the cache, under the automatic limit and with no viewed
        // receipt: a deleted post's local copy then stays viewable,
        // marked deleted, for its 24 hours.
        if deleted && !already_downloaded {
            // A redelivery after the revoke: the media is gone, so the
            // post settles unavailable instead of downloading again.
            let _ = self.archive.set_status_download_failed(&status.id, true);
        } else if !already_downloaded && let Some(media) = StatusMedia::of(base) {
            self.download_status_media(&status.id, &sender, media, ATTACHMENT_DOWNLOAD_LIMIT);
        }
        self.emit_statuses();
    }

    /// Files a group status we posted, so it shows under its group in the
    /// Updates feed like one that arrived.
    pub(super) fn group_status_posted(
        &mut self,
        group: String,
        id: String,
        content: Content,
        background: Option<u32>,
    ) {
        let status = StatusUpdate {
            id,
            sender: self.me(),
            sender_name: self.me_name.clone(),
            timestamp: crate::util::now(),
            from_me: true,
            content,
            background,
            viewed: true,
            download_failed: false,
            group: Some(group),
            viewers: Vec::new(),
            deleted: false,
            tagged_groups: Vec::new(),
            liked: false,
        };
        if let Err(error) = self.archive.put_status(&status) {
            log::warn!("could not store our group status update: {error}");
        }
        self.emit_statuses();
    }

    /// Downloads a status picture or video into the media cache, once at a
    /// time per status.
    fn download_status_media(&mut self, id: &str, sender: &str, media: StatusMedia, limit: u64) {
        if !self.status_downloads.insert(id.to_owned()) {
            // Already in flight: say so with the current state rather
            // than dropping the ask silently.
            self.emit_statuses();
            return;
        }
        let Some(client) = self.client.clone() else {
            // Offline: the viewer offers Try again, as for a failed download.
            self.status_downloads.remove(id);
            let _ = self.archive.set_status_download_failed(id, true);
            self.emit_statuses();
            return;
        };
        let dir = self.dirs.media_cache_dir();
        let commands = self.commands.clone();
        let id = id.to_owned();
        let sender = sender.to_owned();
        let session = self.account_session;
        tokio::spawn(async move {
            let path = media_path(&dir, &sender, &id, &media.mime(), None);
            let result = with_attachment_deadline(
                attachment_deadline(media.downloadable().file_length()),
                download_attachment(&client, media.downloadable(), &dir, &path, limit),
            )
            .await;
            let _ = commands.send(Command::StatusDownloaded {
                session,
                id,
                result,
            });
        });
    }

    /// Downloads a status's picture or video from the post's stored
    /// protobuf: either one once the viewer or preview shows it, and
    /// either one again after a failed download or one the media cache
    /// has lost. A deleted post whose file never arrived is settled
    /// unavailable, never fetched from dead media.
    pub(super) fn fetch_status_media(&mut self, id: String) {
        self.fetch_status_media_limited(id, u64::MAX);
    }

    fn fetch_status_media_limited(&mut self, id: String, limit: u64) {
        let Some(status) = self.archive.status(&id).ok().flatten() else {
            // Gone (expired or pruned): hand the window the current
            // list so an open viewer closes instead of waiting.
            self.emit_statuses();
            return;
        };
        if status.deleted && status.media_file().is_none() {
            let _ = self.archive.set_status_download_failed(&id, true);
            self.emit_statuses();
            return;
        }
        if status.media_file().is_some() {
            let _ = self.archive.set_status_download_failed(&id, false);
            self.emit_statuses();
            return;
        }
        let media = self
            .archive
            .status_raw(&id)
            .ok()
            .flatten()
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
            .and_then(|message| StatusMedia::of(message.get_base_message()));
        let Some(media) = media else {
            // A post whose media cannot be read now offers Try again rather
            // than waiting on a download that never started.
            let _ = self.archive.set_status_download_failed(&id, true);
            self.emit_statuses();
            return;
        };
        let sender = status.sender.clone();
        let limit = limit.min(media.limit());
        self.download_status_media(&id, &sender, media, limit);
    }

    /// Files a downloaded status picture or video, or records that it failed.
    pub(super) fn status_downloaded(&mut self, id: String, result: Result<PathBuf, String>) {
        self.status_downloads.remove(&id);
        match result {
            Ok(path) => {
                // A file the archive does not name is not downloaded: the viewer
                // would wait on it forever, so it offers Try again instead.
                let filed = self.archive.set_status_media_path(&id, &path).is_ok();
                let _ = self.archive.set_status_download_failed(&id, !filed);
            }
            Err(error) => {
                log::debug!("status media not downloaded: {error}");
                let _ = self.archive.set_status_download_failed(&id, true);
            }
        }
        self.emit_statuses();
    }

    /// The saved contacts a status goes to, from the phone's audience
    /// setting, and the privacy setting that names that audience. A
    /// restricted audience that resolves to nobody is an error, never a
    /// reason to send to everyone.
    fn status_recipients(
        &self,
        client: &Client,
    ) -> Result<(Vec<Jid>, whatsapp_rust::StatusPrivacySetting), String> {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        use whatsapp_rust::StatusPrivacySetting;
        let locale = self.locale;
        let unsynced = || {
            crate::i18n::gettext(
                locale,
                "Your status audience has not reached this device yet",
            )
            .into_owned()
        };
        let none =
            || crate::i18n::gettext(locale, "No contacts to share the status with").into_owned();
        let Some(audience) = client.status().audience() else {
            return Err(unsynced());
        };
        // An unknown mode is not permission to use everyone.
        let Some(mode) = audience.mode.and_then(|mode| mode.as_known()) else {
            return Err(unsynced());
        };
        let user = |id: &str| {
            id.parse::<Jid>()
                .ok()
                .filter(|jid| jid.is_pn() || jid.is_lid())
        };
        let listed = |ids: &[String]| ids.iter().filter_map(|id| user(id)).collect::<Vec<_>>();
        let saved: Vec<Jid> = self
            .contacts
            .values()
            .filter(|contact| contact.saved)
            .filter_map(|contact| user(&contact.id))
            .collect();
        let selected = |lists: &[wa::sync_action_value::status_privacy_action::CustomList]| {
            lists
                .iter()
                .filter(|list| list.is_selected == Some(true))
                .flat_map(|list| listed(&list.user_jid))
                .collect::<Vec<_>>()
        };
        let recipients = status_audience(
            mode,
            &saved,
            &listed(&audience.user_jid),
            &selected(&audience.custom_lists),
            |jid| self.canonical(jid),
        )
        .map_err(|reason| match reason {
            NoAudience::Nobody => none(),
            // A person the phone excludes by privacy id could still receive
            // the post, so it waits until their number is known.
            NoAudience::Unmatched => crate::i18n::gettext(
                locale,
                "Your status audience names someone this device does not know yet",
            )
            .into_owned(),
        })?;
        let privacy = match mode {
            Mode::CONTACTS => StatusPrivacySetting::Contacts,
            Mode::DENY_LIST => StatusPrivacySetting::DenyList,
            _ => StatusPrivacySetting::AllowList,
        };
        Ok((recipients, privacy))
    }

    /// The client and audience for a post, or the post's failure told to
    /// the window.
    fn status_send_target(
        &mut self,
        attempt: u64,
    ) -> Option<(Arc<Client>, Vec<Jid>, whatsapp_rust::StatusPrivacySetting)> {
        let target = match self.client.clone() {
            Some(client) => self
                .status_recipients(&client)
                .map(|(recipients, privacy)| (client, recipients, privacy)),
            None => {
                Err(crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned())
            }
        };
        match target {
            Ok(target) => Some(target),
            Err(error) => {
                self.emit(Event::StatusFailed { attempt, error });
                None
            }
        }
    }

    pub(super) fn send_status_text(&mut self, attempt: u64, text: String, background: u32) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt) else {
            return;
        };
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
        let session = self.account_session;
        let commands = self.commands.clone();
        let text_for_file = text.clone();
        tokio::spawn(async move {
            let result = client
                .status()
                .send_text(
                    &text,
                    background,
                    wa::message::extended_text_message::FontType::SYSTEM,
                    &recipients,
                    options,
                )
                .await;
            let command = match result {
                Ok(sent) => Command::StatusPosted {
                    session,
                    attempt,
                    id: sent.message_id.to_string(),
                    content: Content::Text {
                        text: text_for_file,
                        preview: None,
                    },
                    background: Some(background),
                },
                Err(error) => Command::StatusFailed {
                    session,
                    attempt,
                    error: error.to_string(),
                },
            };
            let _ = commands.send(command);
        });
    }

    pub(super) fn send_status_image(
        &mut self,
        attempt: u64,
        path: PathBuf,
        caption: Option<String>,
    ) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt) else {
            return;
        };
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
        let session = self.account_session;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let send = async {
                let data = tokio::fs::read(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let picture = image::load_from_memory(&data).map_err(|error| error.to_string())?;
                let thumbnail = encode_jpeg(&picture.thumbnail(320, 320), 70)?;
                // The wire declares image/jpeg, so the upload is a JPEG
                // whatever the picked file was.
                let jpeg = encode_jpeg(&picture, 90)?;
                let (width, height) = (picture.width(), picture.height());
                let upload = client
                    .upload(jpeg, MediaType::Image, UploadOptions::default())
                    .await
                    .map_err(|error| error.to_string())?;
                let sent = client
                    .status()
                    .send_image(upload, thumbnail, caption.as_deref(), &recipients, options)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok::<_, String>((sent, width, height))
            }
            .await;
            let command = match send {
                Ok((sent, width, height)) => {
                    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    Command::StatusPosted {
                        session,
                        attempt,
                        id: sent.message_id.to_string(),
                        content: Content::Image {
                            caption,
                            media: Media {
                                mime: "image/jpeg".to_owned(),
                                size,
                                width: Some(width),
                                height: Some(height),
                                album: None,
                                path: Some(path),
                                state: Default::default(),
                            },
                            motion: None,
                        },
                        background: None,
                    }
                }
                Err(error) => Command::StatusFailed {
                    session,
                    attempt,
                    error,
                },
            };
            let _ = commands.send(command);
        });
    }

    pub(super) fn send_status_video(
        &mut self,
        attempt: u64,
        path: PathBuf,
        caption: Option<String>,
        seconds: u32,
    ) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt) else {
            return;
        };
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
        let session = self.account_session;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let send = async {
                let data = tokio::fs::read(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let upload = client
                    .upload(data, MediaType::Video, UploadOptions::default())
                    .await
                    .map_err(|error| error.to_string())?;
                client
                    .status()
                    .send_video(
                        upload,
                        Vec::new(),
                        seconds,
                        caption.as_deref(),
                        &recipients,
                        options,
                    )
                    .await
                    .map_err(|error| error.to_string())
            }
            .await;
            let command = match send {
                Ok(sent) => Command::StatusPosted {
                    session,
                    attempt,
                    id: sent.message_id.to_string(),
                    content: Content::Video {
                        caption,
                        media: Media {
                            mime: "video/mp4".to_owned(),
                            size: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                            width: None,
                            height: None,
                            album: None,
                            path: Some(path),
                            state: Default::default(),
                        },
                        seconds: Some(seconds),
                        gif: false,
                        note: false,
                    },
                    background: None,
                },
                Err(error) => Command::StatusFailed {
                    session,
                    attempt,
                    error,
                },
            };
            let _ = commands.send(command);
        });
    }

    /// Files a status we posted, so it shows among our own updates.
    pub(super) fn status_posted(
        &mut self,
        attempt: u64,
        id: String,
        content: Content,
        background: Option<u32>,
    ) {
        let status = StatusUpdate {
            id,
            sender: self.me(),
            sender_name: self.me_name.clone(),
            timestamp: crate::util::now(),
            from_me: true,
            content,
            background,
            viewed: true,
            download_failed: false,
            group: None,
            viewers: Vec::new(),
            deleted: false,
            tagged_groups: Vec::new(),
            liked: false,
        };
        if let Err(error) = self.archive.put_status(&status) {
            log::warn!("could not store our status update: {error}");
        }
        self.emit(Event::StatusPosted { attempt });
        self.emit_statuses();
    }

    /// Marks one status viewed here and, when read receipts are on and the
    /// account privacy allows them, tells WhatsApp so its poster sees it.
    pub(super) fn mark_status_viewed(&mut self, id: String, sender: String, receipts: bool) {
        let _ = self.archive.mark_status_viewed(&id);
        // A group status has no `status@broadcast` receipt: it is marked
        // viewed here only, never told to the broadcast audience.
        if self
            .archive
            .status(&id)
            .ok()
            .flatten()
            .is_some_and(|status| status.group.is_some())
        {
            self.emit_statuses();
            return;
        }
        if let (Some(client), Ok(jid)) = (self.client.clone(), sender.parse::<Jid>()) {
            let commands = self.commands.clone();
            tokio::spawn(async move {
                let status = Jid::status_broadcast();
                if !receipts || !receipts_allowed(&client, &status, &commands).await {
                    return;
                }
                let ids = [id.as_str()];
                if let Err(error) = client.mark_as_read(&status, Some(&jid), &ids).await {
                    log::debug!("status read receipt not sent: {error}");
                }
            });
        }
        self.emit_statuses();
    }

    /// Files a read receipt for one of our own status posts: who saw it.
    /// WhatsApp addresses these to `status@broadcast` with the viewer as
    /// the receipt's sender and the post ids it names. Called from
    /// `on_receipt` for that chat only; every other receipt is a chat's.
    pub(super) fn on_status_receipt(&mut self, receipt: &wa_events::Receipt) {
        if receipt.source.is_from_me
            || !matches!(receipt.r#type, ReceiptType::Read | ReceiptType::Played)
        {
            return;
        }
        let viewer = self.canonical(&receipt.source.sender);
        if self.is_me(&viewer) {
            return;
        }
        let seen_by = StatusViewer {
            name: self.contact_name(&viewer),
            id: viewer,
            at: receipt.timestamp.as_secs(),
            views: 1,
        };
        let mut filed = false;
        for id in &receipt.message_ids {
            match self.archive.add_status_viewer(id, &seen_by) {
                Ok(true) => filed = true,
                // A post this device does not hold (not yet filed, or
                // already expired) has nowhere to file its viewers.
                Ok(false) => {}
                Err(error) => log::warn!("could not file a status viewer: {error}"),
            }
        }
        if filed {
            self.emit_statuses();
        }
    }

    /// The stored post `id` when it is ours to delete or edit, or the
    /// refusal told to the window.
    fn own_status(&mut self, id: &str) -> Option<StatusUpdate> {
        match self.archive.status(id).ok().flatten() {
            Some(status) if status.from_me => Some(status),
            _ => {
                self.emit(Event::Error(
                    crate::i18n::gettext(self.locale, "That status is no longer here").into_owned(),
                ));
                None
            }
        }
    }

    /// Deletes our own status post for everyone: a protocol revoke to the
    /// audience the post went to (the phone's current audience setting,
    /// the best this device knows), or to its group for a group status.
    /// The post stays in the feed until WhatsApp accepts the revoke.
    pub(super) fn delete_status(&mut self, id: String) {
        let Some(status) = self.own_status(&id) else {
            return;
        };
        let Some(client) = self.connected_client() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        let commands = self.commands.clone();
        let session = self.account_session;
        if let Some(group) = &status.group {
            let Some(jid) = Self::jid_of(group) else {
                return;
            };
            tokio::spawn(async move {
                let error = client
                    .revoke_message_raw(jid, id.clone(), RevokeType::Sender)
                    .await
                    .err()
                    .map(|error| error.to_string());
                let _ = commands.send(Command::StatusDeleteSettled { session, id, error });
            });
            return;
        }
        let (recipients, privacy) = match self.status_recipients(&client) {
            Ok(target) => target,
            Err(error) => {
                self.emit(Event::Error(error));
                return;
            }
        };
        let target = match whatsapp_rust::MessageId::new(&id) {
            Ok(target) => target,
            Err(error) => {
                self.emit(Event::Error(error.to_string()));
                return;
            }
        };
        tokio::spawn(async move {
            let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
            let error = client
                .status()
                .revoke(target, &recipients, options)
                .await
                .err()
                .map(|error| error.to_string());
            let _ = commands.send(Command::StatusDeleteSettled { session, id, error });
        });
    }

    /// A status delete settled: WhatsApp took the post back, or refused
    /// and it stands. Anti-delete keeps the local copy either way,
    /// marked deleted once WhatsApp accepts.
    pub(super) fn status_delete_settled(&mut self, id: String, error: Option<String>) {
        match error {
            None => {
                self.mark_status_deleted(&id);
                self.emit(Event::Info(
                    crate::i18n::gettext(self.locale, "Status deleted").into_owned(),
                ));
                self.emit_statuses();
            }
            Some(error) => self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Could not delete the status: {error}")
                    .replace("{error}", &error),
            )),
        }
    }

    /// Changes our own status post's words. The protocol library has no
    /// status edit to send (only the phone's edits arrive, handled in
    /// `file_status`), so this posts the corrected post to the same
    /// audience and then revokes the old one. The viewer tells the person
    /// first: the replacement is a new post, with a new 24 hours and no
    /// viewers yet. If the revoke is refused both posts stand and the
    /// person is told, so they can delete the old one by hand.
    pub(super) fn edit_status_caption(&mut self, id: String, caption: String) {
        let Some(status) = self.own_status(&id) else {
            return;
        };
        let caption = caption.trim().to_owned();
        if matches!(status.content, Content::Text { .. }) && caption.is_empty() {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "A text status cannot be empty").into_owned(),
            ));
            return;
        }
        if !status.editable() {
            self.emit(Event::Error(
                crate::i18n::gettext(
                    self.locale,
                    "This status cannot be edited here: its picture or video is not on this device",
                )
                .into_owned(),
            ));
            return;
        }
        let Some(client) = self.connected_client() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        // The replacement as it will be filed: the old post with its words
        // changed, so its picture, size and background carry over.
        let mut content = status.content.clone();
        match &mut content {
            Content::Text { text, .. } => *text = caption.clone(),
            Content::Image { caption: slot, .. } | Content::Video { caption: slot, .. } => {
                *slot = (!caption.is_empty()).then(|| caption.clone())
            }
            _ => {}
        }
        let background = status.background;
        let group = status.group.clone();
        // A video's thumbnail rides in its stored protobuf; the repost
        // carries the same one.
        let thumbnail = self
            .archive
            .status_raw(&id)
            .ok()
            .flatten()
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
            .and_then(|message| {
                message
                    .get_base_message()
                    .video_message
                    .as_option()
                    .and_then(|video| video.jpeg_thumbnail.clone())
            })
            .unwrap_or_default();
        let audience = if group.is_none() {
            match self.status_recipients(&client) {
                Ok(target) => Some(target),
                Err(error) => {
                    self.emit(Event::Error(error));
                    return;
                }
            }
        } else {
            None
        };
        let commands = self.commands.clone();
        let session = self.account_session;
        let locale = self.locale;
        tokio::spawn(async move {
            let failed = |error: String| Command::StatusActionFailed { session, error };
            let repost = async {
                let new_id = match (&group, &content) {
                    (Some(group), _) => {
                        let jid = group.parse::<Jid>().map_err(|error| error.to_string())?;
                        let inner =
                            group_status_inner_message(&client, &content, &caption, background)
                                .await?;
                        let sent = client
                            .send(whatsapp_rust::SendRequest::new(
                                &jid,
                                group_status_message(inner),
                            ))
                            .await
                            .map_err(|error| error.to_string())?;
                        sent.message_id.to_string()
                    }
                    (None, Content::Text { text, .. }) => {
                        let (recipients, privacy) = audience.as_ref().expect("audience");
                        let options =
                            whatsapp_rust::StatusSendOptions::default().with_privacy(*privacy);
                        let sent = client
                            .status()
                            .send_text(
                                text,
                                background.unwrap_or(0xFF1E6E4F),
                                wa::message::extended_text_message::FontType::SYSTEM,
                                recipients,
                                options,
                            )
                            .await
                            .map_err(|error| error.to_string())?;
                        sent.message_id.to_string()
                    }
                    (None, Content::Image { media, .. }) => {
                        let (recipients, privacy) = audience.as_ref().expect("audience");
                        let path = media.path.clone().expect("editable checked the file");
                        let data = tokio::fs::read(&path)
                            .await
                            .map_err(|error| error.to_string())?;
                        let picture =
                            image::load_from_memory(&data).map_err(|error| error.to_string())?;
                        let thumb = encode_jpeg(&picture.thumbnail(320, 320), 70)?;
                        let jpeg = encode_jpeg(&picture, 90)?;
                        let upload = client
                            .upload(jpeg, MediaType::Image, UploadOptions::default())
                            .await
                            .map_err(|error| error.to_string())?;
                        let options =
                            whatsapp_rust::StatusSendOptions::default().with_privacy(*privacy);
                        let sent = client
                            .status()
                            .send_image(
                                upload,
                                thumb,
                                (!caption.is_empty()).then_some(caption.as_str()),
                                recipients,
                                options,
                            )
                            .await
                            .map_err(|error| error.to_string())?;
                        sent.message_id.to_string()
                    }
                    (None, Content::Video { media, seconds, .. }) => {
                        let (recipients, privacy) = audience.as_ref().expect("audience");
                        let path = media.path.clone().expect("editable checked the file");
                        let data = tokio::fs::read(&path)
                            .await
                            .map_err(|error| error.to_string())?;
                        let upload = client
                            .upload(data, MediaType::Video, UploadOptions::default())
                            .await
                            .map_err(|error| error.to_string())?;
                        let options =
                            whatsapp_rust::StatusSendOptions::default().with_privacy(*privacy);
                        let sent = client
                            .status()
                            .send_video(
                                upload,
                                thumbnail,
                                seconds.unwrap_or(0),
                                (!caption.is_empty()).then_some(caption.as_str()),
                                recipients,
                                options,
                            )
                            .await
                            .map_err(|error| error.to_string())?;
                        sent.message_id.to_string()
                    }
                    (None, _) => {
                        return Err(crate::i18n::gettext(
                            locale,
                            "This status cannot be edited here",
                        )
                        .into_owned());
                    }
                };
                Ok::<String, String>(new_id)
            }
            .await;
            let new_id = match repost {
                Ok(new_id) => new_id,
                Err(error) => {
                    let _ = commands.send(failed(
                        crate::i18n::gettext(locale, "Could not edit the status: {error}")
                            .replace("{error}", &error),
                    ));
                    return;
                }
            };
            // The replacement stands; now take the old post back.
            let revoke_error = match (&group, &audience) {
                (Some(group), _) => match group.parse::<Jid>() {
                    Ok(jid) => client
                        .revoke_message_raw(jid, id.clone(), RevokeType::Sender)
                        .await
                        .err()
                        .map(|error| error.to_string()),
                    Err(error) => Some(error.to_string()),
                },
                (None, Some((recipients, privacy))) => match whatsapp_rust::MessageId::new(&id) {
                    Ok(target) => {
                        let options =
                            whatsapp_rust::StatusSendOptions::default().with_privacy(*privacy);
                        client
                            .status()
                            .revoke(target, recipients, options)
                            .await
                            .err()
                            .map(|error| error.to_string())
                    }
                    Err(error) => Some(error.to_string()),
                },
                (None, None) => None,
            };
            let _ = commands.send(Command::StatusReposted {
                session,
                old_id: id,
                id: new_id,
                content,
                background,
                group,
                revoke_error,
            });
        });
    }

    /// A status edit's replacement went out: file it, forget the old post
    /// when its revoke landed, and say plainly when both stand.
    pub(super) fn status_reposted(
        &mut self,
        old_id: String,
        id: String,
        content: Content,
        background: Option<u32>,
        group: Option<String>,
        revoke_error: Option<String>,
    ) {
        let status = StatusUpdate {
            id,
            sender: self.me(),
            sender_name: self.me_name.clone(),
            timestamp: crate::util::now(),
            from_me: true,
            content,
            background,
            viewed: true,
            download_failed: false,
            group,
            viewers: Vec::new(),
            deleted: false,
            tagged_groups: Vec::new(),
            liked: false,
        };
        if let Err(error) = self.archive.put_status(&status) {
            log::warn!("could not store our edited status update: {error}");
        }
        match revoke_error {
            None => {
                let _ = self.archive.remove_status(&old_id);
                self.emit(Event::Info(
                    crate::i18n::gettext(self.locale, "Status edited").into_owned(),
                ));
            }
            Some(error) => self.emit(Event::Error(
                crate::i18n::gettext(
                    self.locale,
                    "The edited status is posted, but the old one could not be deleted: {error}",
                )
                .replace("{error}", &error),
            )),
        }
        self.emit_statuses();
    }

    /// Replies to somebody else's status: a direct message to its poster
    /// quoting the post, as on the phone. The quote names
    /// `status@broadcast` (or the group, for a group status) as where the
    /// post lives, and carries the post itself, so the poster's phone
    /// draws it as a status reply. Filed in the chat with the poster like
    /// any message sent here.
    /// Likes somebody else's ordinary status with a heart, or removes
    /// the like: WhatsApp carries it as a reaction on the post, fanned
    /// out to the poster's devices (the library's status reaction path).
    pub(super) fn like_status(&mut self, id: String, sender: String, liked: bool) {
        let Some(status) = self.archive.status(&id).ok().flatten() else {
            return;
        };
        if status.from_me || status.deleted || status.group.is_some() {
            return;
        }
        let _ = self.archive.set_status_liked(&id, liked);
        let Some(client) = self.connected_client() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        let mut key = wa::MessageKey::default();
        key.remote_jid = Some("status@broadcast".to_owned());
        key.from_me = Some(false);
        key.id = Some(id);
        key.participant = Some(status.sender.clone());
        let _ = sender;
        tokio::spawn(async move {
            let emoji = if liked { "\u{2764}\u{fe0f}" } else { "" };
            if client
                .send_reaction_raw(Jid::status_broadcast(), key, emoji)
                .await
                .is_err()
            {
                log::warn!("could not send a status like");
            }
        });
    }

    pub(super) fn reply_to_status(&mut self, id: String, sender: String, text: String) {
        let text = text.trim().to_owned();
        let Some(status) = self.archive.status(&id).ok().flatten() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "That status is no longer here").into_owned(),
            ));
            return;
        };
        if status.from_me || status.deleted || text.is_empty() {
            return;
        }
        let chat = self.canonical_str(&sender);
        let (Some(client), Some(jid), Some(poster)) = (
            self.connected_client(),
            Self::jid_of(&chat),
            Self::jid_of(&status.sender),
        ) else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        let Some(original) = self
            .archive
            .status_raw(&id)
            .ok()
            .flatten()
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
        else {
            self.emit(Event::Error(
                crate::i18n::gettext(
                    self.locale,
                    "This status cannot be replied to here: the post itself is not on this device",
                )
                .into_owned(),
            ));
            return;
        };
        let source = match &status.group {
            Some(group) => match Self::jid_of(group) {
                Some(jid) => jid,
                None => return,
            },
            None => Jid::status_broadcast(),
        };
        let context = whatsapp_rust::wacore::proto_helpers::build_quote_context_with_info(
            status.id.clone(),
            &poster,
            &source,
            &jid,
            &original,
        );
        let shown = Quoted {
            labelled: Some(status.content.labelled()),
            chat: Some(source.to_string()),
            mentions: Vec::new(),
            id: status.id.clone(),
            sender_name: status
                .sender_name
                .clone()
                .or_else(|| self.contact_name(&status.sender)),
            sender: status.sender.clone(),
            summary: status.content.summary(),
        };
        let mut message = outgoing_text(text.clone(), Some(context), &[]);
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let row_id = client.generate_message_id().into_string();
        let row = Message {
            id: row_id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content: Content::text(text),
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: Some(shown),
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            forwarded_channel: None,
            thumbnail: None,
        };
        self.store_message(row, Some(message.encode_to_vec()), None);
        tokio::spawn(send_outgoing(
            client,
            self.commands.clone(),
            chat,
            jid,
            row_id,
            message,
            expiration,
            None,
        ));
        self.emit(Event::Info(
            crate::i18n::gettext(self.locale, "Reply sent").into_owned(),
        ));
    }

    /// Picks a picture for a status post with the desktop picker.
    pub(super) fn pick_status_image(&self, token: u64) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        let locale = self.locale;
        tokio::task::spawn_blocking(move || {
            let path = rfd::FileDialog::new()
                .set_title(crate::i18n::gettext(
                    locale,
                    "Choose a picture for your status",
                ))
                .add_filter(
                    crate::i18n::gettext(locale, "Images"),
                    &["jpg", "jpeg", "png", "webp", "gif"],
                )
                .pick_file();
            let _ = events.send(Event::StatusImagePicked { token, path });
            waker.wake();
        });
    }
}

/// The inner message of a group status being reposted with new words: the
/// text alone, or the picture or video at its local file uploaded again
/// with `caption`, as `send_group_status` builds a first post.
async fn group_status_inner_message(
    client: &Client,
    content: &Content,
    caption: &str,
    background: Option<u32>,
) -> Result<wa::Message, String> {
    match content {
        Content::Text { text, .. } => {
            let mut inner = wa::Message::default();
            inner.extended_text_message = MessageField::some({
                let mut proto = wa::message::ExtendedTextMessage::default();
                proto.text = Some(text.clone());
                proto.background_argb = Some(background.unwrap_or(0xFF1E6E4F));
                proto.font = Some(wa::message::extended_text_message::FontType::SYSTEM);
                proto
            });
            Ok(inner)
        }
        Content::Image { media, .. } | Content::Video { media, .. } => {
            let path = media.path.clone().expect("editable checked the file");
            let bytes = tokio::fs::read(&path)
                .await
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let mime = mime_guess2::from_path(&path)
                .first_or_octet_stream()
                .to_string();
            let file_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            let mut prepared = prepare_media(
                client,
                bytes,
                &mime,
                file_name.as_deref(),
                false,
                false,
                None,
                false,
            )
            .await?;
            if !caption.is_empty() && !caption_group_status_media(&mut prepared.message, caption) {
                return Err(
                    "A group status photo or video must be a picture or an MP4 video".to_owned(),
                );
            }
            Ok(prepared.message)
        }
        _ => Err("This status cannot be edited here".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A post's picture downloads under the automatic limit and its video
    /// as one the person asked for; a text post has nothing to download.
    #[test]
    fn a_status_downloads_its_picture_or_video() {
        let mut image = wa::message::ImageMessage::default();
        image.mimetype = Some("image/jpeg".into());
        let mut picture = wa::Message::default();
        picture.image_message = MessageField::some(image);
        let media = StatusMedia::of(&picture).expect("a picture");
        assert_eq!(media.mime(), "image/jpeg");
        assert_eq!(media.limit(), ATTACHMENT_DOWNLOAD_LIMIT);

        let mut clip = wa::message::VideoMessage::default();
        clip.mimetype = Some("video/mp4".into());
        let mut video = wa::Message::default();
        video.video_message = MessageField::some(clip);
        let media = StatusMedia::of(&video).expect("a video");
        assert_eq!(media.mime(), "video/mp4");
        assert_eq!(media.limit(), u64::MAX);

        // A round video is classified as a video, so it downloads as one.
        let mut round = wa::message::VideoMessage::default();
        round.mimetype = Some("video/mp4".into());
        let mut note = wa::Message::default();
        note.ptv_message = MessageField::some(round);
        let media = StatusMedia::of(&note).expect("a round video");
        assert!(matches!(media, StatusMedia::Video(_)));

        assert!(StatusMedia::of(&wa::Message::default()).is_none());
    }

    /// A post whose stored protobuf cannot be read offers Try again, instead
    /// of leaving the viewer on a download that never started.
    #[test]
    fn a_status_whose_media_cannot_be_read_offers_try_again() {
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        let status = StatusUpdate {
            id: "status-video".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: None,
            timestamp: crate::util::now(),
            from_me: false,
            content: crate::model::Content::Video {
                caption: None,
                media: crate::model::Media {
                    mime: "video/mp4".into(),
                    size: 10,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: Default::default(),
                },
                seconds: Some(4),
                gif: false,
                note: false,
            },
            background: None,
            viewed: false,
            download_failed: false,
            group: None,
            viewers: Vec::new(),
            deleted: false,
            tagged_groups: Vec::new(),
            liked: false,
        };
        // Filed without its protobuf, so there is nothing to download from.
        worker.archive.put_status(&status).expect("stored");
        worker.fetch_status_media("status-video".into());
        let stored = worker
            .archive
            .status("status-video")
            .expect("read")
            .expect("there");
        assert!(stored.download_failed, "the viewer offers Try again");
        let told = events.try_iter().any(|event| {
            matches!(&event, Event::Statuses(statuses)
                if statuses.iter().any(|status| status.id == "status-video" && status.download_failed))
        });
        assert!(told, "the window hears it");
        assert!(worker.status_downloads.is_empty(), "nothing is in flight");
    }

    /// A status deleted before its picture downloaded settles
    /// unavailable: fetching it starts no download and offers no
    /// endless spinner.
    #[test]
    fn a_deleted_status_without_its_file_settles_unavailable() {
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        let status = StatusUpdate {
            id: "status-gone".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: None,
            timestamp: crate::util::now(),
            from_me: false,
            content: crate::model::Content::Image {
                caption: None,
                media: crate::model::Media {
                    mime: "image/jpeg".into(),
                    size: 10,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: Default::default(),
                },
                motion: None,
            },
            background: None,
            viewed: false,
            download_failed: false,
            group: None,
            viewers: Vec::new(),
            deleted: false,
            tagged_groups: Vec::new(),
            liked: false,
        };
        worker.archive.put_status(&status).expect("stored");
        worker.mark_status_deleted("status-gone");
        let stored = worker
            .archive
            .status("status-gone")
            .expect("read")
            .expect("there");
        assert!(stored.deleted);
        assert!(stored.download_failed, "settled, not spinning");
        assert!(stored.media_unavailable());
        assert!(stored.renderable(), "the unavailable notice can show");
        worker.fetch_status_media("status-gone".into());
        assert!(
            worker.status_downloads.is_empty(),
            "dead media is never fetched"
        );
        let told = events.try_iter().any(|event| {
            matches!(&event, Event::Statuses(statuses)
            if statuses.iter().any(|status| {
                status.id == "status-gone" && status.deleted && status.download_failed
            }))
        });
        assert!(told, "the window hears it");
    }

    fn jid(id: &str) -> Jid {
        id.parse().expect("a jid")
    }

    #[test]
    fn a_restricted_audience_never_widens_to_everyone() {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        let saved = [
            jid("15550000001@s.whatsapp.net"),
            jid("15550000002@s.whatsapp.net"),
        ];
        let same = |jid: &Jid| jid.user.to_string();
        // A restricted list that selects nobody is nobody, not everyone.
        for mode in [Mode::CLOSE_FRIENDS, Mode::CUSTOM_LIST] {
            assert_eq!(
                status_audience(mode, &saved, &[], &[], same),
                Err(NoAudience::Nobody)
            );
        }
        // An allow list with no entry is nobody either.
        assert_eq!(
            status_audience(Mode::ALLOW_LIST, &saved, &[], &[], same),
            Err(NoAudience::Nobody)
        );
        // Contacts with nothing saved is nobody.
        assert_eq!(
            status_audience(Mode::CONTACTS, &[], &[], &[], same),
            Err(NoAudience::Nobody)
        );
        // A selected list keeps exactly its members.
        let selected = [jid("15550000003@s.whatsapp.net")];
        assert_eq!(
            status_audience(Mode::CUSTOM_LIST, &saved, &[], &selected, same).unwrap(),
            selected
        );
    }

    #[test]
    fn a_deny_list_excludes_by_canonical_identity() {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        let saved = [
            jid("15550000001@s.whatsapp.net"),
            jid("15550000002@s.whatsapp.net"),
        ];
        // The excluded entry is the privacy id of the second saved contact.
        let excluded = [jid("42@lid")];
        let canonical = |jid: &Jid| match jid.user.as_str() {
            "42" => "15550000002".to_owned(),
            user => user.to_owned(),
        };
        let recipients =
            status_audience(Mode::DENY_LIST, &saved, &excluded, &[], canonical).unwrap();
        assert_eq!(recipients, [jid("15550000001@s.whatsapp.net")]);
    }

    /// A deny list naming a privacy id with no known number refuses the
    /// post: the saved contact it is could otherwise receive it.
    #[test]
    fn a_deny_list_with_an_unknown_privacy_id_refuses() {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        let saved = [jid("15550000002@s.whatsapp.net")];
        let excluded = [jid("42@lid")];
        let unmapped = |jid: &Jid| jid.to_string();
        assert_eq!(
            status_audience(Mode::DENY_LIST, &saved, &excluded, &[], unmapped),
            Err(NoAudience::Unmatched)
        );
    }
}
