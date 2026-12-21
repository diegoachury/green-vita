mod catalog;
mod media;
mod mkv;
mod playback;
pub(crate) mod share;
use crate::{InputCommand as Key, i18n::I18n, streaming::audio::AudioRenderer};
use catalog::Item;
use egui::{Context, TextureHandle, TextureOptions};
use media::Job;
use std::{
    collections::HashMap,
    thread::{self, JoinHandle},
};

pub const PAGE: usize = 8;
#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Exit,
    Filter(usize),
    Open(usize),
    Step(bool),
    Page(bool),
    Toggle,
    Share,
    Allow,
    Controls,
}
pub struct Gallery {
    pub items: Vec<Item>,
    pub visible: Vec<usize>,
    pub cursor: usize,
    pub filter: usize,
    pub tabs: bool,
    pub previews: HashMap<usize, Option<TextureHandle>>,
    pub durations: HashMap<usize, u64>,
    pub detail: bool,
    pub poster: Option<TextureHandle>,
    pub ms: u64,
    pub paused: bool,
    pub focus_share: bool,
    pub controls: bool,
    pub err: bool,
    pub sending: Option<share::Share>,
    pub offline: bool,
    scan: Option<JoinHandle<std::io::Result<Vec<Item>>>>,
    job: Option<Job>,
    audio_reset: bool,
    address_check: Option<std::time::Instant>,
}
impl Gallery {
    pub fn new(filter: usize) -> Self {
        let scan = thread::Builder::new()
            .name("gv-media".into())
            .stack_size(256 * 1024)
            .spawn(|| {
                let dir = std::path::Path::new(crate::identity::data_path!("/recordings"));
                // Vita can report an unclassified error when opening a missing directory.
                std::fs::create_dir_all(dir)?;
                catalog::scan(dir, crate::identity::NAME)
            })
            .ok();
        Self {
            items: vec![],
            visible: vec![],
            cursor: 0,
            filter,
            tabs: false,
            previews: HashMap::new(),
            durations: HashMap::new(),
            detail: false,
            poster: None,
            ms: 0,
            paused: false,
            focus_share: false,
            controls: true,
            err: scan.is_none(),
            sending: None,
            offline: false,
            scan,
            job: None,
            audio_reset: true,
            address_check: None,
        }
    }
    pub fn loading(&self) -> bool {
        self.scan.is_some()
    }
    pub fn running(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.play)
    }
    pub fn page(&self) -> &[usize] {
        let start = self.cursor / PAGE * PAGE;
        &self.visible[start..(start + PAGE).min(self.visible.len())]
    }
    pub fn current(&self) -> usize {
        self.visible[self.cursor]
    }
    fn refresh(&mut self) {
        self.cursor = 0;
        self.visible = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, x)| self.filter == 0 || x.video == (self.filter == 2))
            .map(|(i, _)| i)
            .collect();
        self.tabs = self.visible.is_empty();
    }
    fn stop(&mut self) {
        self.job = None;
        self.paused = false;
        self.audio_reset = true;
        self.controls = true;
    }
    pub fn suspend(&mut self) {
        self.sending = None;
        self.offline = false;
        if self.running() {
            self.pause(true);
        } else {
            self.audio_reset = true;
        }
    }
    fn pause(&mut self, paused: bool) {
        if let Some(job) = self.job.as_ref().filter(|j| j.play) {
            job.pause(paused);
            self.paused = paused;
            self.controls = true;
            self.focus_share = false;
        }
    }
    fn select(&mut self, pos: usize) {
        self.stop();
        self.detail = true;
        self.err = false;
        self.cursor = pos;
        self.ms = 0;
        let id = self.current();
        let item = self.items[id].clone();
        self.focus_share = !item.video;
        self.poster = None;
        self.job = Some(Job::start(id, item, true, false));
    }
    pub fn key(&mut self, k: Key) -> Option<Action> {
        if k == Key::Back {
            return Some(Action::Exit);
        }
        if let Some(s) = &self.sending {
            if k != Key::Confirm {
                return None;
            }
            return match s.status() {
                share::REQUEST => Some(Action::Allow),
                share::DONE.. => Some(Action::Exit),
                _ => None,
            };
        }
        if self.offline {
            return Some(Action::Exit);
        }
        if self.detail {
            return match k {
                Key::MoveLeft | Key::MoveRight => Some(Action::Step(k == Key::MoveRight)),
                Key::MoveUp | Key::MoveDown => {
                    self.controls = true;
                    self.focus_share = k == Key::MoveDown || !self.items[self.current()].video;
                    None
                }
                Key::Confirm => Some(if self.focus_share {
                    Action::Share
                } else {
                    Action::Toggle
                }),
                _ => None,
            };
        }
        if self.tabs {
            match k {
                Key::MoveLeft | Key::MoveRight => {
                    self.filter = (self.filter + if k == Key::MoveLeft { 2 } else { 1 }) % 3;
                    self.refresh();
                    self.tabs = true
                }
                Key::MoveDown | Key::Confirm if !self.visible.is_empty() => self.tabs = false,
                _ => {}
            }
            return None;
        }
        if self.visible.is_empty() {
            return None;
        }
        let last = self.visible.len() - 1;
        match k {
            Key::MoveLeft => self.cursor = self.cursor.saturating_sub(1),
            Key::MoveRight => self.cursor = (self.cursor + 1).min(last),
            Key::MoveUp if self.cursor < 4 => self.tabs = true,
            Key::MoveUp => self.cursor -= 4,
            Key::MoveDown => self.cursor = (self.cursor + 4).min(last),
            Key::Confirm => return Some(Action::Open(self.cursor)),
            _ => {}
        }
        None
    }
    pub fn act(&mut self, a: Action, i: &I18n) -> bool {
        if self.sending.is_some() || self.offline {
            match a {
                Action::Exit => {
                    self.sending = None;
                    self.offline = false
                }
                Action::Allow => {
                    if let Some(s) = &self.sending {
                        s.allow()
                    }
                }
                _ => {}
            }
            return false;
        }
        match a {
            Action::Exit if self.detail => {
                self.stop();
                self.poster = None;
                self.detail = false;
                self.err = false;
            }
            Action::Exit => return true,
            Action::Filter(n) if !self.detail && n < 3 => {
                self.filter = n;
                self.refresh()
            }
            Action::Page(right) if !self.detail && !self.visible.is_empty() => {
                self.cursor = if right {
                    (self.cursor / PAGE * PAGE + PAGE).min(self.visible.len() - 1)
                } else {
                    (self.cursor / PAGE * PAGE).saturating_sub(PAGE)
                };
                self.tabs = false;
            }
            Action::Open(n) if n < self.visible.len() => self.select(n),
            Action::Step(next) if self.detail => {
                let count = self.visible.len();
                let n = if next {
                    (self.cursor + 1) % count
                } else {
                    (self.cursor + count - 1) % count
                };
                self.select(n)
            }
            Action::Controls => self.controls = !self.controls,
            Action::Toggle if self.detail && self.items[self.current()].video => {
                if self.running() {
                    self.pause(!self.paused);
                } else {
                    self.stop();
                    self.ms = 0;
                    self.err = false;
                    let id = self.current();
                    self.job = Some(Job::start(id, self.items[id].clone(), true, true));
                }
            }
            Action::Share if self.detail => {
                self.stop();
                self.sending = crate::shell::netctl::local_ip()
                    .and_then(|s| s.parse().ok())
                    .and_then(|ip| {
                        share::Share::open(
                            ip,
                            &self.items[self.current()],
                            uuid::Uuid::new_v4().simple().to_string(),
                            &i.text("gallery-download"),
                        )
                        .ok()
                    });
                self.offline = self.sending.is_none();
            }
            _ => {}
        }
        false
    }
    pub fn tick(&mut self, ctx: &Context, audio: &mut AudioRenderer) {
        if self.scan.as_ref().is_some_and(|s| s.is_finished()) {
            if let Ok(Ok(files)) = self.scan.take().unwrap().join() {
                self.items = files;
                self.refresh()
            } else {
                self.err = true
            }
        }
        if let Some(s) = &self.sending
            && s.status() < share::DONE
            && self
                .address_check
                .is_none_or(|t| t.elapsed().as_millis() >= 750)
        {
            self.address_check = Some(std::time::Instant::now());
            if crate::shell::netctl::local_ip().and_then(|ip| ip.parse().ok()) != Some(s.ip) {
                self.sending = None;
                self.offline = true;
            }
        }
        if self.audio_reset {
            audio.clip(vec![], true, true);
            self.audio_reset = false
        }
        if let Some(j) = &self.job {
            // Keep pending pixels, PCM and even EOF in the worker while paused.
            // A decode already underway must not advance the visible frame.
            if j.play && self.paused {
                audio.clip(vec![], true, false);
                return;
            }
            let id = j.id;
            let out = j.poll();
            if let Some(d) = out.duration {
                self.durations.insert(id, d);
            }
            if j.play {
                self.ms = self.ms.max(out.ms);
                audio.clip(out.sound, false, false)
            }
            if let Some(image) = out.image {
                if self.detail {
                    if let Some(tex) = self.poster.as_mut().filter(|t| t.size() == image.size) {
                        tex.set_partial([0, 0], image, TextureOptions::LINEAR);
                    } else {
                        self.poster =
                            Some(ctx.load_texture("gv-media", image, TextureOptions::LINEAR))
                    }
                } else if self.page().contains(&id) {
                    self.previews.insert(
                        id,
                        Some(ctx.load_texture("gv-thumb", image, TextureOptions::LINEAR)),
                    );
                }
            }
            if out.finished {
                if self.detail {
                    self.err = out.error;
                    self.controls = true;
                    self.paused = false
                } else if out.error {
                    self.previews.insert(id, None);
                }
                self.job = None;
            }
        }
        if !self.detail && self.job.is_none() {
            let ids = self.page().to_vec();
            self.previews.retain(|i, _| ids.contains(i));
            if let Some(&id) = ids.iter().find(|id| !self.previews.contains_key(id)) {
                self.job = Some(Job::start(id, self.items[id].clone(), false, false));
            }
        }
    }
}
