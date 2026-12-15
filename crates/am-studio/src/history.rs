//! Undo and redo.
//!
//! Nothing has to announce that it edited something: the window asks, before
//! each repaint, whether what can be edited still matches the last state kept.
//! An edit added later is undoable without knowing this module exists.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use am_core::scene::Scene;
use am_import::save::Paste;
use am_media::MediaStore;

/// Steps kept each way.
const DEPTH: usize = 200;
/// Keystrokes closer together than this undo as one.
const TYPING: Duration = Duration::from_millis(1200);

/// Everything an edit can change.
#[derive(Clone)]
pub struct State {
    pub scene: Arc<Scene>,
    pub media: Arc<MediaStore>,
    pub replaced: BTreeMap<String, PathBuf>,
    pub pastes: Vec<Paste>,
    pub soundtrack: Option<PathBuf>,
    pub soundtrack_delay_ms: i64,
    /// What saving starts from. Adding or removing layers changes it.
    pub xml: Arc<String>,
}

pub struct History {
    now: State,
    undo: Vec<State>,
    redo: Vec<State>,
    typed: Option<Instant>,
}

impl History {
    pub fn new(opened: State) -> Self {
        Self {
            now: opened,
            undo: Vec::new(),
            redo: Vec::new(),
            typed: None,
        }
    }

    pub fn now(&self) -> &State {
        &self.now
    }

    /// Whether the editor has moved on from the last state kept.
    pub fn differs(
        &self,
        scene: &Scene,
        media: &Arc<MediaStore>,
        replaced: &BTreeMap<String, PathBuf>,
        pastes: usize,
        xml: &Arc<String>,
    ) -> bool {
        !Arc::ptr_eq(&self.now.media, media)
            || !Arc::ptr_eq(&self.now.xml, xml)
            || self.now.pastes.len() != pastes
            || self.now.replaced != *replaced
            || *self.now.scene != *scene
    }

    /// Keeps `next` as a new step, or folds it into the last one when it is
    /// more typing in the same breath.
    pub fn record(&mut self, next: State, typing: bool) {
        let folds = typing && self.typed.is_some_and(|at| at.elapsed() < TYPING);
        let before = std::mem::replace(&mut self.now, next);
        if !folds {
            self.undo.push(before);
            if self.undo.len() > DEPTH {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.typed = typing.then(Instant::now);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Steps back, returning the state to put into the editor.
    pub fn undo(&mut self) -> Option<State> {
        let to = self.undo.pop()?;
        self.redo.push(std::mem::replace(&mut self.now, to));
        self.typed = None;
        Some(self.now.clone())
    }

    pub fn redo(&mut self) -> Option<State> {
        let to = self.redo.pop()?;
        self.undo.push(std::mem::replace(&mut self.now, to));
        self.typed = None;
        Some(self.now.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(total: i64, media: &Arc<MediaStore>) -> State {
        let xml = format!(r#"<scene width="10" height="10" totalTime="{total}"></scene>"#);
        State {
            scene: Arc::new(am_import::parse_scene(&xml).expect("parses")),
            media: media.clone(),
            replaced: Default::default(),
            pastes: Vec::new(),
            soundtrack: None,
            soundtrack_delay_ms: 0,
            xml: blank(),
        }
    }

    /// One shared copy, so two states of an unchanged project compare equal.
    fn blank() -> Arc<String> {
        static XML: std::sync::OnceLock<Arc<String>> = std::sync::OnceLock::new();
        XML.get_or_init(Default::default).clone()
    }

    #[test]
    fn steps_go_back_and_forward_again() {
        let media = Arc::new(MediaStore::new());
        let mut h = History::new(state(1, &media));
        assert!(h.undo().is_none());
        h.record(state(2, &media), false);
        h.record(state(3, &media), false);
        assert_eq!(h.undo().unwrap().scene.total_time_ms, 2);
        assert_eq!(h.undo().unwrap().scene.total_time_ms, 1);
        assert_eq!(h.redo().unwrap().scene.total_time_ms, 2);
        // A new edit drops what had been undone.
        h.record(state(4, &media), false);
        assert!(!h.can_redo());
        assert_eq!(h.undo().unwrap().scene.total_time_ms, 2);
    }

    #[test]
    fn a_run_of_typing_is_one_step() {
        let media = Arc::new(MediaStore::new());
        let mut h = History::new(state(1, &media));
        for n in 2..6 {
            h.record(state(n, &media), true);
        }
        assert_eq!(h.undo().unwrap().scene.total_time_ms, 1);
        assert!(!h.can_undo());
    }

    #[test]
    fn swapped_media_counts_as_a_change() {
        let media = Arc::new(MediaStore::new());
        let h = History::new(state(1, &media));
        let same = state(1, &media);
        assert!(!h.differs(&same.scene, &media, &same.replaced, 0, &same.xml));
        let other = Arc::new(MediaStore::new());
        assert!(h.differs(&same.scene, &other, &same.replaced, 0, &same.xml));
        assert!(h.differs(&same.scene, &media, &same.replaced, 0, &Arc::default()));
    }
}
