// SPDX-License-Identifier: GPL-3.0-only

//! Quick actions on the home page: a screenshot, lock, open the terminal or
//! files, keep the computer awake, mute the microphone, silence the island.
//! The toggles that stay on show a small icon in the compact island.

use std::process::{Child, Command, Stdio};

use cosmic::app::Task;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::{self, button};
use cosmic::Element;

use super::view::{button_class, secondary_text};
use super::{Island, Message};
use crate::icons;
use crate::island::font;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickAction {
    Screenshot,
    Lock,
    Terminal,
    Files,
    Settings,
    Awake,
    MuteMic,
    Silence,
}

/// State of the toggles.
#[derive(Default)]
pub struct Quick {
    /// `systemd-inhibit` holding off sleep and the screen blanking.
    awake: Option<Child>,
    pub mic_muted: bool,
    /// Notifications are listed but no longer drop down.
    pub silenced: bool,
}

impl Quick {
    pub fn awake(&self) -> bool {
        self.awake.is_some()
    }
}

impl Drop for Quick {
    fn drop(&mut self) {
        if let Some(mut child) = self.awake.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run(program: &str, args: &[&str]) {
    if let Err(err) = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        tracing::warn!(?err, program, "quick action failed");
    }
}

fn mic_muted() -> bool {
    Command::new("pactl")
        .args(["get-source-mute", "@DEFAULT_SOURCE@"])
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("yes"))
}

impl Island {
    pub(super) fn quick_action(&mut self, action: QuickAction) -> Task<Message> {
        match action {
            QuickAction::Screenshot => {
                // Give the island a moment to fold away first.
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(350));
                    run("cosmic-screenshot", &[]);
                });
                return self.collapse_all();
            }
            QuickAction::Lock => run("loginctl", &["lock-session"]),
            QuickAction::Terminal => run("kitty", &[]),
            QuickAction::Files => run("cosmic-files", &[]),
            QuickAction::Settings => run("cosmic-settings", &[]),
            QuickAction::Awake => match self.quick.awake.take() {
                Some(mut child) => {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                None => {
                    self.quick.awake = Command::new("systemd-inhibit")
                        .args([
                            "--what=idle:sleep",
                            "--who=Dynamic Island",
                            "--why=Keep awake is on",
                            "sleep",
                            "infinity",
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .ok();
                }
            },
            QuickAction::MuteMic => {
                let _ = Command::new("pactl")
                    .args(["set-source-mute", "@DEFAULT_SOURCE@", "toggle"])
                    .status();
                self.quick.mic_muted = mic_muted();
            }
            QuickAction::Silence => self.quick.silenced = !self.quick.silenced,
        }
        if matches!(
            action,
            QuickAction::Lock | QuickAction::Terminal | QuickAction::Files | QuickAction::Settings
        ) {
            return self.collapse_all();
        }
        Task::none()
    }

    /// Read the toggles the island does not own (the microphone) again.
    pub(super) fn refresh_quick(&mut self) {
        self.quick.mic_muted = mic_muted();
    }

    pub(super) fn quick_actions(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let tile = |icon: &'static str, label: &'static str, on: bool, action: QuickAction| {
            button::custom(
                widget::Column::new()
                    .push(widget::icon(icons::named(icon)).size(20))
                    .push(font::caption(label).class(cosmic::theme::Text::Custom(secondary_text)))
                    .spacing(2)
                    .align_x(Alignment::Center)
                    .width(Length::Fill),
            )
            .padding([spacing.space_xxs, 0])
            .width(Length::Fill)
            .class(button_class(on))
            .on_press(Message::Quick(action))
        };
        widget::Row::new()
            .push(tile("applets-screenshooter-symbolic", "Screenshot", false, QuickAction::Screenshot))
            .push(tile("utilities-terminal-symbolic", "Terminal", false, QuickAction::Terminal))
            .push(tile("system-file-manager-symbolic", "Files", false, QuickAction::Files))
            .push(tile("emblem-system-symbolic", "Settings", false, QuickAction::Settings))
            .push(tile("weather-clear-symbolic", "Awake", self.quick.awake(), QuickAction::Awake))
            .push(tile(
                "microphone-sensitivity-muted-symbolic",
                "Mic off",
                self.quick.mic_muted,
                QuickAction::MuteMic,
            ))
            .push(tile("notifications-disabled-symbolic", "Silent", self.quick.silenced, QuickAction::Silence))
            .push(tile("system-lock-screen-symbolic", "Lock", false, QuickAction::Lock))
            .spacing(spacing.space_xxs)
            .width(Length::Fill)
            .into()
    }

    /// Small icons in the compact island for toggles that are on.
    pub(super) fn quick_indicators(&self, size: u16) -> Option<Element<'_, Message>> {
        let mut row = widget::Row::new().spacing(4).align_y(Alignment::Center);
        let mut any = false;
        for (on, icon) in [
            (self.quick.awake(), "weather-clear-symbolic"),
            (self.quick.mic_muted, "microphone-sensitivity-muted-symbolic"),
            (self.quick.silenced, "notifications-disabled-symbolic"),
        ] {
            if on {
                row = row.push(widget::icon(icons::named(icon)).size(size));
                any = true;
            }
        }
        any.then(|| row.into())
    }
}
