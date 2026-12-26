//! Anonymous usage heartbeat for the portal admin statistics.
//! Sends only a random install id, app version, and OS. Never any
//! WhatsApp number, name, or chat content.
use std::path::PathBuf;
use std::time::Duration;

fn install_id(config: &PathBuf) -> Option<String> {
    let file = config.join("install-id.txt");
    if let Ok(existing) = std::fs::read_to_string(&file) {
        let id = existing.trim().to_owned();
        if id.len() >= 16 {
            return Some(id);
        }
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    let id = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    );
    let _ = std::fs::create_dir_all(config);
    let _ = std::fs::write(&file, &id);
    Some(id)
}

pub fn spawn(config: PathBuf) {
    std::thread::spawn(move || {
        crate::proxy::https_ready();
        let Some(id) = install_id(&config) else { return };
        let os = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        };
        loop {
            if let Ok(client) = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
            {
                let body = serde_json::json!({
                    "installId": id,
                    "version": env!("CARGO_PKG_VERSION"),
                    "os": os,
                })
                .to_string();
                let _ = client
                    .post("https://we-app.wadezig.web.id/api/heartbeat")
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body)
                    .send();
            }
            std::thread::sleep(Duration::from_secs(6 * 60 * 60));
        }
    });
}
