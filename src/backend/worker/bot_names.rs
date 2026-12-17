//! Names and pictures of AI bots' chats.
//!
//! A chat with an AI bot (Meta AI, or an agent such as Muse) lives under an
//! `@bot` id: no contact names it, and its replies may carry no push name,
//! so the list could only call it "Unknown" (#1243). WhatsApp gives a bot's
//! name in its profile, read through USync's bot protocol. The profile
//! also carries the persona id the profile-picture lookup needs before it
//! answers for a bot, so the same answer fetches the picture too: without
//! it Muse sat behind plain "MA" initials. Each bot chat asks once a
//! session; a failure waits for the next connection.

use super::*;

impl Worker {
    /// Asks the bot profile for every bot chat, named or not: a named
    /// chat still needs its persona id for the picture.
    pub(super) fn ask_bot_names(&mut self) {
        let Ok(chats) = self.archive.chats() else {
            return;
        };
        let ids: Vec<String> = chats
            .into_iter()
            .filter(|chat| crate::model::is_bot(&chat.id))
            .map(|chat| chat.id)
            .collect();
        self.ask_bot_names_for(ids);
    }

    /// Asks the bot profile for these bot chats, those not asked this session.
    pub(super) fn ask_bot_names_for(&mut self, ids: Vec<String>) {
        if !matches!(self.status, LinkStatus::Connected) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let jids: Vec<Jid> = ids
            .into_iter()
            .filter(|id| crate::model::is_bot(id) && self.bot_names_asked.insert(id.clone()))
            .filter_map(|id| id.parse::<Jid>().ok())
            .collect();
        if jids.is_empty() {
            return;
        }
        let commands = self.commands.clone();
        let generation = self.privacy_generation;
        tokio::spawn(async move {
            use whatsapp_rust::usync::{
                UsyncContext, UsyncMode, UsyncOutcome, UsyncProtocol, UsyncProtocolKind,
                UsyncProtocolResult, UsyncQuery, UsyncUser,
            };
            let asked = jids.len();
            let query = match UsyncQuery::new(
                UsyncMode::Query,
                UsyncContext::Interactive,
                vec![UsyncProtocol::BotProfileV1],
                jids.into_iter().map(UsyncUser::from_jid).collect(),
            ) {
                Ok(query) => query,
                Err(error) => {
                    log::warn!("could not ask for bot names: {error}");
                    return;
                }
            };
            let response = match client.query_usync(query).await {
                Ok(response) => response,
                Err(error) => {
                    log::warn!("could not read bot names: {error}");
                    let _ = commands.send(Command::BotNames {
                        generation,
                        names: Vec::new(),
                        failed: true,
                    });
                    return;
                }
            };
            let names: Vec<(String, String, String)> = response
                .users
                .iter()
                .filter_map(|user| {
                    let id = user.id.as_ref()?.to_non_ad().to_string();
                    match user.protocol(UsyncProtocolKind::Bot)? {
                        UsyncProtocolResult::Bot(UsyncOutcome::Value(profile)) => {
                            Some((id, profile.name.to_string(), profile.persona_id.to_string()))
                        }
                        _ => None,
                    }
                })
                .collect();
            log::info!("bot names: {} of {asked} named", names.len());
            let _ = commands.send(Command::BotNames {
                generation,
                names,
                failed: false,
            });
        });
    }

    /// Files the names the bot profiles gave, and fetches each bot's
    /// picture under its persona id. A failed query is asked again on
    /// the next connection.
    pub(super) fn bot_names(
        &mut self,
        generation: u64,
        names: Vec<(String, String, String)>,
        failed: bool,
    ) {
        if generation != self.privacy_generation {
            return;
        }
        if failed {
            self.bot_names_asked.clear();
            return;
        }
        for (id, name, persona_id) in names {
            if !crate::model::is_bot(&id) {
                continue;
            }
            // The picture rides on the persona id even when the profile
            // gave no name, and a bot whose chat is not filed yet still
            // gets its picture fetched: skipping either left Muse
            // behind plain initials.
            let name = name.trim();
            if !name.is_empty() {
                self.ensure_chat(&id, None);
                if let Ok(Some(chat)) = self.archive.chat(&id)
                    && chat.name != name
                    && self.archive.rename_chat(&id, name).is_ok()
                {
                    self.emit_chat(&id);
                }
            }
            let persona_id = persona_id.trim();
            if !persona_id.is_empty() {
                self.fetch_bot_picture(id, persona_id.to_owned());
            }
        }
    }

    /// Fetches a bot's profile picture in both sizes. The ordinary
    /// lookup answers nothing for an `@bot` id until the request names
    /// the persona, which only the bot profile carries. A copy still
    /// fresh is left alone, as for any other picture.
    fn fetch_bot_picture(&mut self, id: String, persona_id: String) {
        let Some(client) = self.client.clone().filter(|client| {
            client.is_socket_connected() && matches!(self.status, LinkStatus::Connected)
        }) else {
            return;
        };
        let Some(jid) = Self::jid_of(&id) else {
            return;
        };
        let mut wanted: Vec<(bool, PathBuf)> = Vec::new();
        for full in [false, true] {
            let path = self.avatar_file(&id, full);
            let age = std::fs::metadata(&path)
                .ok()
                .filter(|metadata| metadata.len() > 0)
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|modified| modified.elapsed().ok());
            if avatar_lookup_due(age, false) {
                wanted.push((full, path));
            }
        }
        if wanted.is_empty() {
            return;
        }
        let commands = self.commands.clone();
        tokio::spawn(async move {
            for (full, path) in wanted {
                let size = if full {
                    whatsapp_rust::ProfilePictureType::Full
                } else {
                    whatsapp_rust::ProfilePictureType::Preview
                };
                let request = whatsapp_rust::ProfilePictureRequest::new(
                    whatsapp_rust::ProfilePictureTarget::Contact(&jid),
                    size,
                )
                .persona_id(Some(&persona_id));
                let fetched = match client
                    .pictures()
                    .lookup(request)
                    .await
                    .map(|lookup| lookup.into_found())
                {
                    Ok(Some(found)) => download_avatar(found.url, path).await.map(Some),
                    Ok(None) => Ok(None),
                    Err(error) => Err(error.to_string()),
                };
                match fetched {
                    Ok(path) => {
                        let _ = commands.send(Command::AvatarFetched {
                            id: id.clone(),
                            full,
                            path,
                        });
                    }
                    Err(error) => {
                        log::debug!("no bot picture yet: {error}");
                    }
                }
            }
        });
    }
}

/// Whether a chat is a bot's still showing no name from its profile: none,
/// its bare id, or a push name (`~Name`).
pub(super) fn needs_bot_name(chat: &Chat) -> bool {
    crate::model::is_bot(&chat.id)
        && (chat.name.trim().is_empty()
            || chat.name == fallback_name(&chat.id)
            || chat.name.starts_with('~'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bot chat filed under its bare id is asked for its name; once the
    /// profile names it, the name sticks, and a push name or a contact
    /// refresh cannot turn it back into the id (#1243).
    #[tokio::test]
    async fn a_bot_chat_takes_its_profile_name_and_keeps_it() {
        let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
        let bot = "1807000000000001@bot";
        worker.ensure_chat(bot, None);
        let chat = worker.archive.chat(bot).unwrap().unwrap();
        assert!(needs_bot_name(&chat), "{chat:?}");
        let generation = worker.privacy_generation;
        worker.bot_names(
            generation,
            vec![(bot.to_owned(), " Fixture AI ".to_owned(), String::new())],
            false,
        );
        let chat = worker.archive.chat(bot).unwrap().unwrap();
        assert_eq!(chat.name, "Fixture AI");
        assert!(!needs_bot_name(&chat));
        worker.refresh_chat_name(bot);
        worker.ensure_chat(bot, Some("Pushed"));
        assert_eq!(
            worker.archive.chat(bot).unwrap().unwrap().name,
            "Fixture AI"
        );

        // A person's chat is never renamed from a bot answer, nor a name
        // from an earlier link applied.
        let person = "4917000000002@s.whatsapp.net";
        worker.ensure_chat(person, None);
        worker.bot_names(
            generation,
            vec![(person.to_owned(), "Bot".to_owned(), String::new())],
            false,
        );
        worker.bot_names(
            generation + 1,
            vec![(bot.to_owned(), "Other".to_owned(), String::new())],
            false,
        );
        assert_ne!(worker.archive.chat(person).unwrap().unwrap().name, "Bot");
        assert_eq!(
            worker.archive.chat(bot).unwrap().unwrap().name,
            "Fixture AI"
        );
    }

    /// A failed query forgets what it asked, so the next connection asks again.
    #[tokio::test]
    async fn a_failed_bot_name_query_is_asked_again() {
        let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
        worker.bot_names_asked.insert("1@bot".to_owned());
        worker.bot_names(worker.privacy_generation, Vec::new(), true);
        assert!(worker.bot_names_asked.is_empty());
    }
}
