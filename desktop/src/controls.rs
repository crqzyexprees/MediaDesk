use crate::{playback::Sample, Action};
use gtk::{glib, prelude::*};
use std::{cell::Cell, rc::Rc};
use tao::event_loop::EventLoopProxy;

#[derive(Debug, Clone, Copy)]
pub enum MediaCommand {
    PlayPause,
    Skip(f64),
    Seek(f64),
    Mute,
    Volume(f64),
    Captions,
    Speed,
    FullScreen,
    Float,
}

pub struct Controls {
    pub bar: gtk::Box,
    play: gtk::Button,
    seek: gtk::Scale,
    time: gtk::Label,
    mute: gtk::Button,
    volume: gtk::Scale,
    captions: gtk::Button,
    speed: gtk::Button,
    floating: gtk::Button,
    fullscreen: gtk::Button,
    dragging_seek: Rc<Cell<bool>>,
    dragging_vol: Rc<Cell<bool>>,
    last_duration: Cell<Option<f64>>,
}

fn icon_button(label: &str, tooltip: &str, class: &str) -> gtk::Button {
    let btn = gtk::Button::with_label(label);
    btn.set_tooltip_text(Some(tooltip));
    btn.style_context().add_class(class);
    btn
}

impl Controls {
    pub fn new(sender: &EventLoopProxy<Action>) -> Self {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bar.set_border_width(8);
        bar.style_context().add_class("md-player-bar");

        let play = icon_button("▶", "Play / Pause", "md-icon-btn");
        let back = icon_button("↺10", "Rewind 10 seconds", "md-pill-btn");
        let forward = icon_button("↻10", "Forward 10 seconds", "md-pill-btn");

        let seek = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
        seek.set_draw_value(false);
        seek.set_hexpand(true);
        seek.set_tooltip_text(Some("Seek"));
        seek.style_context().add_class("md-seek");

        let time = gtk::Label::new(Some("0:00"));
        time.style_context().add_class("md-time");

        let mute = icon_button("🔊", "Mute / Unmute", "md-icon-btn");
        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.05);
        volume.set_draw_value(false);
        volume.set_size_request(82, -1);
        volume.set_value(1.0);
        volume.set_tooltip_text(Some("Volume"));
        volume.style_context().add_class("md-volume");

        let captions = icon_button("CC", "Toggle subtitles / captions", "md-pill-btn");
        let speed = icon_button("1×", "Playback speed", "md-pill-btn");
        let floating = icon_button("⧉", "Float tab (Picture-in-Picture)", "md-icon-btn");
        let fullscreen = icon_button("⛶", "Full screen (F11)", "md-icon-btn");

        for (button, command) in [
            (&play, MediaCommand::PlayPause),
            (&back, MediaCommand::Skip(-10.0)),
            (&forward, MediaCommand::Skip(10.0)),
            (&mute, MediaCommand::Mute),
            (&captions, MediaCommand::Captions),
            (&speed, MediaCommand::Speed),
            (&floating, MediaCommand::Float),
            (&fullscreen, MediaCommand::FullScreen),
        ] {
            let sender = sender.clone();
            button.connect_clicked(move |_| {
                let _ = sender.send_event(Action::Media(command));
            });
        }

        let dragging_seek = Rc::new(Cell::new(false));
        let started = dragging_seek.clone();
        seek.connect_button_press_event(move |_, event| {
            if event.button() == 1 {
                started.set(true);
            }
            glib::Propagation::Proceed
        });
        let released = dragging_seek.clone();
        let seek_sender = sender.clone();
        seek.connect_button_release_event(move |scale, event| {
            if event.button() == 1 && released.replace(false) {
                let _ = seek_sender.send_event(Action::Media(MediaCommand::Seek(scale.value())));
            }
            glib::Propagation::Proceed
        });
        let seek_sender = sender.clone();
        let keyboard = dragging_seek.clone();
        seek.connect_change_value(move |_, _, value| {
            if !keyboard.get() {
                let _ = seek_sender.send_event(Action::Media(MediaCommand::Seek(value)));
            }
            glib::Propagation::Proceed
        });

        let dragging_vol = Rc::new(Cell::new(false));
        let vol_started = dragging_vol.clone();
        volume.connect_button_press_event(move |_, event| {
            if event.button() == 1 {
                vol_started.set(true);
            }
            glib::Propagation::Proceed
        });
        let vol_released = dragging_vol.clone();
        let vol_sender = sender.clone();
        volume.connect_button_release_event(move |scale, event| {
            if event.button() == 1 && vol_released.replace(false) {
                let _ = vol_sender.send_event(Action::Media(MediaCommand::Volume(scale.value())));
            }
            glib::Propagation::Proceed
        });
        let vol_sender = sender.clone();
        volume.connect_change_value(move |_, _, value| {
            let _ =
                vol_sender.send_event(Action::Media(MediaCommand::Volume(value.clamp(0.0, 1.0))));
            glib::Propagation::Proceed
        });

        bar.pack_start(&play, false, false, 0);
        bar.pack_start(&back, false, false, 0);
        bar.pack_start(&forward, false, false, 0);
        bar.pack_start(&seek, true, true, 4);
        bar.pack_start(&time, false, false, 4);
        bar.pack_start(&mute, false, false, 0);
        bar.pack_start(&volume, false, false, 0);
        bar.pack_start(&captions, false, false, 0);
        bar.pack_start(&speed, false, false, 0);
        bar.pack_start(&floating, false, false, 0);
        bar.pack_start(&fullscreen, false, false, 0);

        Self {
            bar,
            play,
            seek,
            time,
            mute,
            volume,
            captions,
            speed,
            floating,
            fullscreen,
            dragging_seek,
            dragging_vol,
            last_duration: Cell::new(None),
        }
    }

    pub fn fixture_click(&self, command: MediaCommand) {
        match command {
            MediaCommand::PlayPause => self.play.emit_clicked(),
            MediaCommand::Mute => self.mute.emit_clicked(),
            MediaCommand::Speed => self.speed.emit_clicked(),
            MediaCommand::Float => self.floating.emit_clicked(),
            _ => {}
        }
    }

    pub fn update(&self, sample: Option<Sample>, fullscreen: bool, floating: bool) {
        self.floating.set_tooltip_text(Some(if floating {
            "Dock tab back into window"
        } else {
            "Float tab (Picture-in-Picture)"
        }));
        if let Some(sample) = sample {
            self.bar.show();
            self.play.set_label(if sample.paused || sample.ended {
                "▶"
            } else {
                "⏸"
            });
            self.mute
                .set_label(if sample.muted || sample.volume <= 0.01 {
                    "🔇"
                } else if sample.volume < 0.5 {
                    "🔉"
                } else {
                    "🔊"
                });
            if !self.dragging_vol.get() {
                let level = if sample.muted {
                    0.0
                } else {
                    sample.volume.clamp(0.0, 1.0)
                };
                self.volume.set_value(level);
            }
            if sample.captions {
                self.captions.style_context().add_class("md-active");
            } else {
                self.captions.style_context().remove_class("md-active");
            }
            self.speed.set_label(&format!("{}×", sample.rate));
            self.fullscreen
                .set_label(if fullscreen { "⤡" } else { "⛶" });
            self.fullscreen.set_tooltip_text(Some(if fullscreen {
                "Exit full screen (F11)"
            } else {
                "Full screen (F11)"
            }));
            if let Some(duration) = sample
                .duration
                .filter(|duration| *duration > 0.0 && sample.seekable)
            {
                self.seek.set_sensitive(true);
                if self.last_duration.get() != Some(duration) {
                    self.seek.set_range(0.0, duration);
                    self.last_duration.set(Some(duration));
                }
                if !self.dragging_seek.get() {
                    self.seek.set_value(sample.position.clamp(0.0, duration));
                }
                self.time.set_text(&format!(
                    "{} / {}",
                    timestamp(sample.position),
                    timestamp(duration)
                ));
            } else {
                self.seek.set_sensitive(false);
                self.last_duration.set(None);
                self.time.set_text(&timestamp(sample.position));
            }
        } else {
            self.dragging_seek.set(false);
            self.dragging_vol.set(false);
            self.last_duration.set(None);
            self.bar.hide();
        }
    }
}

fn timestamp(seconds: f64) -> String {
    let seconds = seconds.max(0.0).floor() as u64;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_timestamps() {
        assert_eq!(timestamp(-5.0), "0:00");
        assert_eq!(timestamp(0.0), "0:00");
        assert_eq!(timestamp(65.9), "1:05");
        assert_eq!(timestamp(3661.0), "1:01:01");
    }
}
