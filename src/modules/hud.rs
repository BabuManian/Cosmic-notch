// SPDX-License-Identifier: GPL-3.0-only
//! Live HUD: volume, screen brightness and charger changes, shown below the
//! compact island for a moment (like a phone's on-screen indicators).
//!
//! Volume follows `pactl subscribe` (PipeWire's Pulse server), so nothing is
//! polled while the sound is untouched. Brightness and the charger are read
//! from `/sys`, which costs microseconds a read.

use cosmic::iced::futures::{SinkExt, Stream, channel::mpsc};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hud {
    /// 0–1 (may go above 1 when boosted), and whether the output is muted.
    Volume { level: f32, muted: bool },
    /// 0–1.
    Brightness(f32),
    /// The charger was plugged in or out; battery level in percent.
    Power { charging: bool, level: u8 },
}

pub fn watch() -> impl Stream<Item = Hud> {
    cosmic::iced::stream::channel(16, |mut output: mpsc::Sender<Hud>| async move {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = std::thread::Builder::new().name("hud-volume".into()).spawn({
            let tx = tx.clone();
            move || watch_volume(&tx)
        });
        let _ = std::thread::Builder::new().name("hud-sysfs".into()).spawn(move || watch_sysfs(&tx));
        while let Some(event) = rx.recv().await {
            if output.send(event).await.is_err() {
                break;
            }
        }
        std::future::pending().await
    })
}

type Tx = tokio::sync::mpsc::UnboundedSender<Hud>;

fn watch_volume(tx: &Tx) {
    let mut last = read_volume();
    loop {
        let Ok(mut child) = Command::new("pactl")
            .arg("subscribe")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        let Some(stdout) = child.stdout.take() else { return };
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            // "Event 'change' on sink #57" — server changes catch a new default sink.
            if !(line.contains("on sink #") || line.contains("on server")) {
                continue;
            }
            let now = read_volume();
            if now.is_some() && now != last {
                if let Some((level, muted)) = now {
                    if tx.send(Hud::Volume { level, muted }).is_err() {
                        let _ = child.kill();
                        return;
                    }
                }
                last = now;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        // pactl went away (PipeWire restarted): try again shortly.
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn read_volume() -> Option<(f32, bool)> {
    let out = Command::new("pactl").args(["get-sink-volume", "@DEFAULT_SINK@"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    // "Volume: front-left: 26214 /  40% / -23.88 dB,   front-right: ..."
    let percent: f32 = text
        .split('/')
        .nth(1)?
        .trim()
        .trim_end_matches('%')
        .trim()
        .parse()
        .ok()?;
    let mute = Command::new("pactl").args(["get-sink-mute", "@DEFAULT_SINK@"]).output().ok()?;
    let muted = String::from_utf8_lossy(&mute.stdout).contains("yes");
    Some((percent / 100.0, muted))
}

fn watch_sysfs(tx: &Tx) {
    let backlight = first_dir("/sys/class/backlight");
    let max = backlight.as_ref().and_then(|d| read_num(&d.join("max_brightness"))).filter(|m| *m > 0.0);
    let ac = power_supply("Mains");
    let battery = power_supply("Battery");

    let mut last_bright = backlight.as_ref().and_then(|d| read_num(&d.join("brightness")));
    let mut last_ac = ac.as_ref().and_then(|d| read_num(&d.join("online")));
    let mut ticks = 0u32;
    let mut warned = 0u8;
    loop {
        std::thread::sleep(Duration::from_millis(120));
        ticks = ticks.wrapping_add(1);
        if let (Some(dir), Some(max)) = (&backlight, max) {
            let now = read_num(&dir.join("brightness"));
            if now.is_some() && now != last_bright {
                last_bright = now;
                if tx.send(Hud::Brightness((now.unwrap_or(0.0) / max).clamp(0.0, 1.0))).is_err() {
                    return;
                }
            }
        }
        // Battery running low (unplugged): warn once at 20 % and again at 10 %.
        if ticks % 40 == 0 {
            let charging = ac.as_ref().and_then(|d| read_num(&d.join("online"))).unwrap_or(0.0) > 0.0;
            let level = battery.as_ref().and_then(|b| read_num(&b.join("capacity")));
            if let Some(level) = level {
                let level = level as u8;
                let step = if level <= 10 { 2 } else if level <= 20 { 1 } else { 0 };
                if charging || step == 0 {
                    warned = 0;
                } else if step > warned {
                    warned = step;
                    if tx.send(Hud::Power { charging: false, level }).is_err() {
                        return;
                    }
                }
            }
        }
        // The charger once a second is plenty.
        if ticks % 8 == 0 {
            if let Some(dir) = &ac {
                let now = read_num(&dir.join("online"));
                if now.is_some() && now != last_ac {
                    last_ac = now;
                    let level = battery
                        .as_ref()
                        .and_then(|b| read_num(&b.join("capacity")))
                        .unwrap_or(0.0) as u8;
                    let charging = now.unwrap_or(0.0) > 0.0;
                    if tx.send(Hud::Power { charging, level }).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

fn read_num(path: &Path) -> Option<f32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn first_dir(dir: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).next()
}

/// The first power supply of a type ("Mains" for the charger, "Battery").
fn power_supply(kind: &str) -> Option<PathBuf> {
    std::fs::read_dir("/sys/class/power_supply").ok()?.flatten().map(|e| e.path()).find(|p| {
        std::fs::read_to_string(p.join("type")).is_ok_and(|t| t.trim() == kind)
            && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("ucsi"))
    })
}
