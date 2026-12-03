// SPDX-License-Identifier: GPL-3.0-only
//! Desktop notifications, watched (not owned): the notification daemon keeps
//! showing them as usual, the island drops each one down from the pill too.
//!
//! The island becomes a D-Bus monitor for `Notify` calls on the session bus.
//! A monitor connection only listens; it never sends anything back.

use std::collections::HashMap;
use std::time::Duration;

use cosmic::iced::futures::{SinkExt, Stream, StreamExt, channel::mpsc};
use zbus::zvariant::OwnedValue;

use crate::modules::phone::Notification;

type NotifyArgs = (
    String,                      // app_name
    u32,                         // replaces_id
    String,                      // app_icon
    String,                      // summary
    String,                      // body
    Vec<String>,                 // actions
    HashMap<String, OwnedValue>, // hints
    i32,                         // expire_timeout
);

pub fn watch() -> impl Stream<Item = Notification> {
    cosmic::iced::stream::channel(16, |mut output: mpsc::Sender<Notification>| async move {
        loop {
            if let Err(err) = run(&mut output).await {
                tracing::debug!(?err, "notification monitor stopped");
            }
            if output.is_closed() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        std::future::pending().await
    })
}

async fn run(output: &mut mpsc::Sender<Notification>) -> zbus::Result<()> {
    let conn = zbus::connection::Builder::session()?.build().await?;
    let rule = "type='method_call',interface='org.freedesktop.Notifications',member='Notify'";
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus.Monitoring"),
        "BecomeMonitor",
        &(vec![rule], 0u32),
    )
    .await?;
    let mut stream = zbus::MessageStream::from(&conn);
    while let Some(msg) = stream.next().await {
        let Ok(msg) = msg else { continue };
        let header = msg.header();
        if header.member().is_none_or(|m| m.as_str() != "Notify") {
            continue;
        }
        let Ok((app, _, app_icon, summary, body, _, hints, _)) = msg.body().deserialize::<NotifyArgs>() else {
            continue;
        };
        // Transient chatter (volume OSD feedback and the like) stays quiet.
        if hints.get("transient").is_some_and(|v| bool::try_from(v).unwrap_or(false)) {
            continue;
        }
        let notification = Notification {
            app: app.trim().to_string(),
            title: strip_markup(&summary),
            text: strip_markup(&body),
            at: chrono::Local::now(),
            icon: icon_for(&app_icon, &hints, &app),
        };
        if notification.title.is_empty() && notification.text.is_empty() {
            continue;
        }
        if output.send(notification).await.is_err() {
            return Ok(());
        }
    }
    Ok(())
}

/// Notification bodies may carry a little HTML: `<b>`, `<a href>`, entities.
fn strip_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The sender's icon: what it named, else its desktop entry, else its name.
fn icon_for(app_icon: &str, hints: &HashMap<String, OwnedValue>, _app: &str) -> Option<String> {
    let hint = |key: &str| {
        hints
            .get(key)
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
            .filter(|s| !s.is_empty())
    };
    let icon = app_icon.trim();
    if !icon.is_empty() {
        return Some(icon.trim_start_matches("file://").to_string());
    }
    hint("image-path")
        .map(|p| p.trim_start_matches("file://").to_string())
        .or_else(|| hint("desktop-entry"))
}
