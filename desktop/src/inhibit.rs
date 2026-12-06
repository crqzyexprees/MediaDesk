use gtk::{gio, glib, prelude::*};
use std::{sync::mpsc, thread};

const SERVICE: &str = "org.freedesktop.ScreenSaver";
const PATH: &str = "/org/freedesktop/ScreenSaver";

pub struct IdleInhibitor {
    requests: Option<mpsc::Sender<bool>>,
    active: bool,
}

impl IdleInhibitor {
    pub fn new() -> Self {
        Self {
            requests: None,
            active: false,
        }
    }

    pub fn set(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        if active && self.requests.is_none() {
            let (sender, receiver) = mpsc::channel();
            if thread::Builder::new()
                .name("mediadesk-inhibit".into())
                .spawn(move || worker(receiver))
                .is_ok()
            {
                self.requests = Some(sender);
            }
        }
        if let Some(sender) = &self.requests {
            if sender.send(active).is_err() {
                self.requests = None;
            }
        }
    }
}

struct Inhibition {
    bus: gio::DBusConnection,
    cookie: u32,
}

impl Drop for Inhibition {
    fn drop(&mut self) {
        let _ = call(&self.bus, "UnInhibit", &(self.cookie,).to_variant());
    }
}

fn call(
    bus: &gio::DBusConnection,
    method: &str,
    args: &glib::Variant,
) -> Result<glib::Variant, glib::Error> {
    bus.call_sync(
        Some(SERVICE),
        PATH,
        SERVICE,
        method,
        Some(args),
        None,
        gio::DBusCallFlags::NONE,
        1500,
        None::<&gio::Cancellable>,
    )
}

fn inhibit() -> Option<Inhibition> {
    let bus = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok()?;
    let args = ("MediaDesk", "Playing media").to_variant();
    let (cookie,) = call(&bus, "Inhibit", &args).ok()?.get::<(u32,)>()?;
    Some(Inhibition { bus, cookie })
}

fn worker(requests: mpsc::Receiver<bool>) {
    let mut inhibition = None;
    while let Ok(mut active) = requests.recv() {
        if let Some(latest) = requests.try_iter().last() {
            active = latest;
        }
        if active {
            if inhibition.is_none() {
                inhibition = inhibit();
            }
        } else {
            drop(inhibition.take());
        }
    }
}
